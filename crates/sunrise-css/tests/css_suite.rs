use std::fs;
use std::hint::black_box;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use smallvec::SmallVec;
use sunrise_abi::css::{
    AlignValue, DisplayValue, JustifyValue, LayerOrder, LengthValue, OverflowValue, PositionValue,
};
use sunrise_abi::ui::{ColorValue, Edges, FlexDir};
use sunrise_css::{
    AliasMap, CompileOptions, CssError, FontFormat, INFINITE_ITERATIONS,
    MAX_DECOMPRESSED_FONT_BYTES, MatchNode, SelectorIndex, StylesheetWatcher, WatchSource,
    compile_stylesheet, compile_stylesheet_with_options, decode_font_spec, decode_font_to_sfnt,
    eval_calc, eval_color_mix, extract_theme_metadata, import_legacy_theme, is_variable_used,
    load_font_src, merge_stylesheets, page_variables, parse_nth_child, parse_stylesheet,
    state_flags, what_does_nothing,
};
use tempfile::TempDir;
use ttf_parser::Face;

fn sum_u32_be(bytes: &[u8]) -> u32 {
    let mut sum = 0u32;
    let mut iter = bytes.chunks_exact(4);
    for chunk in &mut iter {
        sum = sum.wrapping_add(u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    let rem = iter.remainder();
    if !rem.is_empty() {
        let mut tail = [0u8; 4];
        tail[..rem.len()].copy_from_slice(rem);
        sum = sum.wrapping_add(u32::from_be_bytes(tail));
    }
    sum
}

fn pad4(v: &mut Vec<u8>) {
    while !v.len().is_multiple_of(4) {
        v.push(0);
    }
}

fn build_minimal_ttf() -> (Vec<u8>, Vec<([u8; 4], Vec<u8>)>) {
    let head = {
        let mut b = vec![0u8; 54];
        b[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        b[4..8].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        b[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        b[16..18].copy_from_slice(&0x000Bu16.to_be_bytes());
        b[18..20].copy_from_slice(&1000u16.to_be_bytes());
        b[36..38].copy_from_slice(&0i16.to_be_bytes());
        b[38..40].copy_from_slice(&0i16.to_be_bytes());
        b[40..42].copy_from_slice(&500i16.to_be_bytes());
        b[42..44].copy_from_slice(&700i16.to_be_bytes());
        b[44..46].copy_from_slice(&0u16.to_be_bytes());
        b[46..48].copy_from_slice(&8u16.to_be_bytes());
        b[48..50].copy_from_slice(&2i16.to_be_bytes());
        b[50..52].copy_from_slice(&0i16.to_be_bytes());
        b[52..54].copy_from_slice(&0i16.to_be_bytes());
        b
    };

    let hhea = {
        let mut b = vec![0u8; 36];
        b[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        b[4..6].copy_from_slice(&800i16.to_be_bytes());
        b[6..8].copy_from_slice(&(-200i16).to_be_bytes());
        b[10..12].copy_from_slice(&600u16.to_be_bytes());
        b[34..36].copy_from_slice(&1u16.to_be_bytes());
        b
    };

    let maxp = {
        let mut b = vec![0u8; 32];
        b[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        b[4..6].copy_from_slice(&1u16.to_be_bytes());
        b
    };

    let hmtx = {
        let mut b = Vec::new();
        b.extend_from_slice(&600u16.to_be_bytes());
        b.extend_from_slice(&0i16.to_be_bytes());
        b
    };

    let loca = vec![0u8, 0u8, 0u8, 0u8];
    let glyf = vec![0u8; 4];

    let family_utf16: Vec<u8> = "SunriseTest"
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect();
    let name = {
        let mut b = Vec::new();
        b.extend_from_slice(&0u16.to_be_bytes());
        b.extend_from_slice(&1u16.to_be_bytes());
        b.extend_from_slice(&18u16.to_be_bytes());
        b.extend_from_slice(&3u16.to_be_bytes());
        b.extend_from_slice(&1u16.to_be_bytes());
        b.extend_from_slice(&0x0409u16.to_be_bytes());
        b.extend_from_slice(&1u16.to_be_bytes());
        b.extend_from_slice(&(family_utf16.len() as u16).to_be_bytes());
        b.extend_from_slice(&0u16.to_be_bytes());
        b.extend_from_slice(&family_utf16);
        b
    };

    let os2 = {
        let mut b = vec![0u8; 86];
        b[0..2].copy_from_slice(&1u16.to_be_bytes());
        b[2..4].copy_from_slice(&500i16.to_be_bytes());
        b[4..6].copy_from_slice(&700u16.to_be_bytes());
        b[6..8].copy_from_slice(&5u16.to_be_bytes());
        b[62..64].copy_from_slice(&0x0040u16.to_be_bytes());
        b[68..70].copy_from_slice(&800i16.to_be_bytes());
        b[70..72].copy_from_slice(&(-200i16).to_be_bytes());
        b[74..76].copy_from_slice(&800u16.to_be_bytes());
        b[76..78].copy_from_slice(&200u16.to_be_bytes());
        b
    };

    let post = {
        let mut b = vec![0u8; 32];
        b[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());
        b
    };

    let cmap = {
        let mut b = Vec::new();
        b.extend_from_slice(&0u16.to_be_bytes());
        b.extend_from_slice(&1u16.to_be_bytes());
        b.extend_from_slice(&3u16.to_be_bytes());
        b.extend_from_slice(&1u16.to_be_bytes());
        b.extend_from_slice(&12u32.to_be_bytes());
        b.extend_from_slice(&4u16.to_be_bytes());
        b.extend_from_slice(&32u16.to_be_bytes());
        b.extend_from_slice(&0u16.to_be_bytes());
        b.extend_from_slice(&2u16.to_be_bytes());
        b.extend_from_slice(&2u16.to_be_bytes());
        b.extend_from_slice(&0u16.to_be_bytes());
        b.extend_from_slice(&0u16.to_be_bytes());
        b.extend_from_slice(&0xFFFFu16.to_be_bytes());
        b.extend_from_slice(&0u16.to_be_bytes());
        b.extend_from_slice(&0xFFFFu16.to_be_bytes());
        b.extend_from_slice(&1i16.to_be_bytes());
        b.extend_from_slice(&0u16.to_be_bytes());
        b
    };

    let mut tables = vec![
        (*b"OS/2", os2),
        (*b"cmap", cmap),
        (*b"glyf", glyf),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"loca", loca),
        (*b"maxp", maxp),
        (*b"name", name),
        (*b"post", post),
    ];
    tables.sort_by_key(|(tag, _)| *tag);

    let num_tables = tables.len() as u16;
    let mut out = Vec::new();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&num_tables.to_be_bytes());
    let mut max_pow2 = 0u16;
    while (1u32 << (max_pow2 + 1)) <= num_tables as u32 {
        max_pow2 += 1;
    }
    let search_range = (1u16 << max_pow2) << 4;
    let range_shift = (num_tables << 4) - search_range;
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&max_pow2.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    let dir_start = out.len();
    out.resize(dir_start + tables.len() * 16, 0);

    let mut head_offset = 0usize;
    for (idx, (tag, data)) in tables.iter().enumerate() {
        let offset = out.len();
        if tag == b"head" {
            head_offset = offset;
        }
        let checksum = sum_u32_be(data);
        out.extend_from_slice(data);
        pad4(&mut out);

        let entry = dir_start + idx * 16;
        out[entry..entry + 4].copy_from_slice(tag);
        out[entry + 4..entry + 8].copy_from_slice(&checksum.to_be_bytes());
        out[entry + 8..entry + 12].copy_from_slice(&(offset as u32).to_be_bytes());
        out[entry + 12..entry + 16].copy_from_slice(&(data.len() as u32).to_be_bytes());
    }

    let total_sum = sum_u32_be(&out);
    let adjust = 0xB1B0_AFBAu32.wrapping_sub(total_sum);
    out[head_offset + 8..head_offset + 12].copy_from_slice(&adjust.to_be_bytes());

    (out, tables)
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 11);
    out.push(0x78);
    out.push(0x01);
    out.push(0x01);
    let len = data.len() as u16;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&(!len).to_le_bytes());
    out.extend_from_slice(data);
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn pack_woff1(tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let header_size = 44usize;
    let dir_size = tables.len() * 20;
    let mut data_section = Vec::new();
    let mut entries = Vec::new();
    let mut total_sfnt = 12 + tables.len() * 16;

    for (tag, raw) in tables {
        let comp = zlib_stored(raw);
        let (stored, comp_len) = if comp.len() < raw.len() {
            (comp, true)
        } else {
            (raw.clone(), false)
        };
        let _ = comp_len;
        let offset = (header_size + dir_size + data_section.len()) as u32;
        let orig_checksum = sum_u32_be(raw);
        entries.push((*tag, offset, stored.len() as u32, raw.len() as u32, orig_checksum));
        data_section.extend_from_slice(&stored);
        pad4(&mut data_section);
        total_sfnt += (raw.len() + 3) & !3;
    }

    let total_len = (header_size + dir_size + data_section.len()) as u32;
    let mut out = Vec::with_capacity(total_len as usize);
    out.extend_from_slice(b"wOFF");
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&total_len.to_be_bytes());
    out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(total_sfnt as u32).to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());

    for (tag, off, comp_len, orig_len, checksum) in entries {
        out.extend_from_slice(&tag);
        out.extend_from_slice(&off.to_be_bytes());
        out.extend_from_slice(&comp_len.to_be_bytes());
        out.extend_from_slice(&orig_len.to_be_bytes());
        out.extend_from_slice(&checksum.to_be_bytes());
    }
    out.extend_from_slice(&data_section);
    out
}

fn push_uint_base128(out: &mut Vec<u8>, mut val: u32) {
    let mut bytes = [0u8; 5];
    let mut count = 0usize;
    loop {
        bytes[count] = (val & 0x7F) as u8;
        val >>= 7;
        count += 1;
        if val == 0 {
            break;
        }
    }
    for i in (0..count).rev() {
        let mut b = bytes[i];
        if i != 0 {
            b |= 0x80;
        }
        out.push(b);
    }
}

fn pack_woff2(tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut dir = Vec::new();
    let mut stream = Vec::new();
    let mut total_sfnt = 12 + tables.len() * 16;

    for (tag, raw) in tables {
        let flags = if tag == b"glyf" || tag == b"loca" {
            (3u8 << 6) | 63u8
        } else {
            63u8
        };
        dir.push(flags);
        dir.extend_from_slice(tag);
        push_uint_base128(&mut dir, raw.len() as u32);
        stream.extend_from_slice(raw);
        total_sfnt += (raw.len() + 3) & !3;
    }

    let mut compressed = Vec::new();
    let params = brotli::enc::BrotliEncoderParams::default();
    brotli::BrotliCompress(&mut stream.as_slice(), &mut compressed, &params).unwrap();

    let mut pad_len = (4 - ((48 + dir.len() + compressed.len()) % 4)) % 4;
    if pad_len == 4 {
        pad_len = 0;
    }
    let total_len = (48 + dir.len() + compressed.len() + pad_len) as u32;

    let mut out = Vec::with_capacity(total_len as usize);
    out.extend_from_slice(b"wOF2");
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&total_len.to_be_bytes());
    out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(total_sfnt as u32).to_be_bytes());
    out.extend_from_slice(&(compressed.len() as u32).to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&dir);
    out.extend_from_slice(&compressed);
    out.resize(out.len() + pad_len, 0);
    out
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[test]
fn parses_and_compiles_full_sunrisess_features() {
    let css = r#"
        @layer theme, plugin, user;

        @wallpaper {
            url: "wallpapers/nebula.gif";
            opacity: 0.45;
            blur: 14px;
        }

        @keyframes pulse-border {
            from { opacity: 0.3; padding: 4px; }
            50% { opacity: 1.0; padding: 8px; }
            to { opacity: 0.3; padding: 4px; }
        }

        @layer theme {
            :root {
                --brand: #5865f2;
                --panel-gap: 8px;
                --surface: color-mix(in srgb, var(--brand) 20%, #101218 80%);
            }
            #channel-sidebar-resize {
                width: 2px;
                background: var(--brand);
            }
        }

        @layer plugin {
            [id^="message-row-"] {
                display: flex;
                flex-direction: column;
                padding: 4px 12px;
                margin-bottom: var(--missing-margin, 6px);
                width: calc(100% - 24px);
                background: var(--surface);
            }
            [id$="-pinned"][id*="message"] {
                border: 2px solid var(--brand);
                border-radius: 10px 6px;
            }
        }

        @layer user {
            #app-shell:has(view(voice-connected)) #user-area {
                border-top: 2px solid #23a55a;
                animation: pulse-border 2s ease-in-out infinite;
            }
            view(member-list) {
                display: none;
            }
            leyline(modal) {
                position: absolute;
                overflow: hidden;
                align-items: center;
                justify-content: space-between;
                gap: var(--panel-gap);
                backdrop-filter: blur(18px) saturate(1.4);
                background: rgba(20, 22, 30, 0.72);
                box-shadow: 0 4px 12px rgba(0, 0, 0, 0.5);
                transition: opacity 140ms ease-out 20ms, background 200ms linear;
            }
            [role="button"][label="Send Message"]:not([disabled]):hover {
                opacity: 0.9;
                background: color-mix(in srgb, #5865f2 50%, #ffffff 50%);
            }
            [id^="message-row-"]:nth-child(2n+1) {
                background: #1a1b24;
            }
            [data-compact="true"] > .row-item + .row-item:first-child {
                order: 2;
            }
        }
    "#;

    let dir = TempDir::new().expect("temp dir");
    let wp_dir = dir.path().join("wallpapers");
    fs::create_dir_all(&wp_dir).expect("create wallpapers dir");
    let wp_file = wp_dir.join("nebula.gif");
    fs::write(&wp_file, b"GIF89a").expect("write wallpaper fixture");

    let sheet = compile_stylesheet_with_options(
        css,
        &CompileOptions {
            base_dir: Some(dir.path()),
            ..CompileOptions::default()
        },
    );
    assert!(sheet.diagnostics.is_empty(), "unexpected diagnostics: {:?}", sheet.diagnostics);
    assert_eq!(sheet.rules.len(), 9);

    let wp = sheet.wallpaper.as_ref().expect("wallpaper parsed");
    assert_eq!(
        fs::canonicalize(&wp.url_or_path).expect("wallpaper file"),
        fs::canonicalize(&wp_file).expect("canonical wallpaper")
    );
    assert!((wp.opacity - 0.45).abs() < 1e-4);
    assert!((wp.blur_px - 14.0).abs() < 1e-4);
    assert!(wp.animated);

    let kf = sheet.keyframes.get("pulse-border").expect("keyframes parsed");
    assert_eq!(kf.stops.len(), 3);
    assert!((kf.stops[1].offset - 0.5).abs() < 1e-4);
    assert_eq!(kf.stops[1].visual.opacity, Some(1.0));

    let msg_rule = &sheet.rules[1];
    assert_eq!(msg_rule.layer, LayerOrder::Plugin);
    assert_eq!(msg_rule.taffy.display, Some(DisplayValue::Flex));
    assert_eq!(msg_rule.taffy.flex_direction, Some(FlexDir::Column));
    assert_eq!(msg_rule.taffy.width, Some(LengthValue::Calc { percent: 100.0, px: -24.0 }));
    assert_eq!(
        msg_rule.taffy.padding,
        Some([
            Some(LengthValue::Px(4.0)),
            Some(LengthValue::Px(12.0)),
            Some(LengthValue::Px(4.0)),
            Some(LengthValue::Px(12.0)),
        ])
    );
    assert_eq!(
        msg_rule.taffy.margin,
        Some([None, None, Some(LengthValue::Px(6.0)), None])
    );
    assert_eq!(msg_rule.visual.background, Some(ColorValue::Rgba(30, 35, 68, 255)));

    let pinned_rule = &sheet.rules[2];
    assert_eq!(pinned_rule.visual.border_widths, Some(Edges::all(2.0)));
    assert_eq!(
        pinned_rule.visual.corner_radii,
        Some(Edges { top: 10.0, right: 6.0, bottom: 10.0, left: 6.0 })
    );

    let pulse_rule = &sheet.rules[3];
    assert_eq!(pulse_rule.effect.animation_name.as_deref(), Some("pulse-border"));
    assert_eq!(pulse_rule.effect.animation_duration_ms, Some(2000.0));
    assert_eq!(pulse_rule.effect.animation_iterations, Some(INFINITE_ITERATIONS));

    let modal_rule = &sheet.rules[5];
    assert_eq!(modal_rule.taffy.position, Some(PositionValue::Absolute));
    assert_eq!(modal_rule.taffy.overflow_x, Some(OverflowValue::Hidden));
    assert_eq!(modal_rule.taffy.align_items, Some(AlignValue::Center));
    assert_eq!(modal_rule.taffy.justify_content, Some(JustifyValue::SpaceBetween));
    assert_eq!(modal_rule.taffy.gap_x, Some(LengthValue::Px(8.0)));
    assert_eq!(modal_rule.effect.backdrop_blur_px, Some(18.0));
    assert_eq!(modal_rule.effect.transitions.len(), 2);
    assert_eq!(modal_rule.effect.transitions[0].delay_ms, 20.0);
    assert_eq!(modal_rule.visual.box_shadow.as_ref().unwrap().len(), 1);

    let json = serde_json::to_string(&sheet).expect("json serialize");
    let decoded: sunrise_abi::css::CompiledStylesheet =
        serde_json::from_str(&json).expect("json deserialize");
    assert_eq!(decoded.rules.len(), sheet.rules.len());
    assert_eq!(decoded.wallpaper, sheet.wallpaper);
    assert_eq!(decoded.keyframes, sheet.keyframes);
}

#[test]
fn functions_calc_color_mix_nth_child_and_cycles() {
    assert_eq!(eval_calc("100% - 12px"), Some(LengthValue::Calc { percent: 100.0, px: -12.0 }));
    assert_eq!(eval_calc("(100% - 24px) / 2"), Some(LengthValue::Calc { percent: 50.0, px: -12.0 }));
    assert_eq!(eval_calc("2 * (10% + 4px)"), Some(LengthValue::Calc { percent: 20.0, px: 8.0 }));
    assert_eq!(eval_calc("16px + 1rem"), Some(LengthValue::Px(32.0)));
    assert_eq!(eval_calc("40% + 60%"), Some(LengthValue::Percent(100.0)));

    let vars = Default::default();
    assert_eq!(eval_color_mix("in srgb, #ff0000 50%, #0000ff 50%", &vars), Some([128, 0, 128, 255]));
    assert_eq!(eval_color_mix("in srgb, #ffffff 25%, #000000", &vars), Some([64, 64, 64, 255]));
    assert_eq!(eval_color_mix("in srgb, #ff0000 50%, transparent", &vars), Some([255, 0, 0, 128]));

    assert_eq!(parse_nth_child("odd"), Some((2, 1)));
    assert_eq!(parse_nth_child("even"), Some((2, 0)));
    assert_eq!(parse_nth_child("2n+1"), Some((2, 1)));
    assert_eq!(parse_nth_child("3n - 2"), Some((3, -2)));
    assert_eq!(parse_nth_child("-n+3"), Some((-1, 3)));
    assert_eq!(parse_nth_child("5"), Some((0, 5)));

    let cyclic = compile_stylesheet(":root { --a: var(--b); --b: var(--a); } #x { color: var(--a); }");
    assert!(cyclic.diagnostics.iter().any(|d| d.message.contains("cycle")));
}

#[test]
fn layer_cascade_and_selector_matching_semantics() {
    let theme_css = compile_stylesheet_with_options(
        "#target { padding: 4px; color: #111111; }",
        &CompileOptions {
            id: "theme",
            default_layer: LayerOrder::Theme,
            ..CompileOptions::default()
        },
    );
    let plugin_css = compile_stylesheet_with_options(
        "#target { padding: 8px; } [id^=\"message-row-\"] { margin-top: 2px; }",
        &CompileOptions {
            id: "plugin",
            default_layer: LayerOrder::Plugin,
            ..CompileOptions::default()
        },
    );
    let user_css = compile_stylesheet_with_options(
        "#target { padding: 12px; }
         #shell:has(view(voice-connected)) > #footer { border-top: 2px solid #23a55a; }
         #shell > #first + #second:nth-child(2):last-child:not([disabled]):hover { opacity: 0.75; }
         #shell:has(> #direct-child) { width: 800px; }",
        &CompileOptions {
            id: "user",
            default_layer: LayerOrder::User,
            ..CompileOptions::default()
        },
    );
    let merged = merge_stylesheets(&[user_css, theme_css, plugin_css], "bundle");
    let index = SelectorIndex::build(&merged);

    let sym = |s: &str| index.lookup_symbol(s);
    let nodes = [
        MatchNode {
            id_sym: sym("target"),
            id_str: "target",
            ..MatchNode::default()
        },
        MatchNode {
            id_sym: sym("shell"),
            id_str: "shell",
            children: &[2, 3, 4],
            ..MatchNode::default()
        },
        MatchNode {
            id_sym: sym("first"),
            id_str: "first",
            sibling_index: 1,
            sibling_count: 3,
            children: &[5],
            ..MatchNode::default()
        },
        MatchNode {
            id_sym: sym("second"),
            id_str: "second",
            sibling_index: 2,
            sibling_count: 2,
            state_flags: state_flags::HOVER,
            ..MatchNode::default()
        },
        MatchNode {
            id_sym: sym("footer"),
            id_str: "footer",
            sibling_index: 3,
            sibling_count: 3,
            ..MatchNode::default()
        },
        MatchNode {
            view_tag: sym("voice-connected"),
            ..MatchNode::default()
        },
    ];

    let mut out = SmallVec::new();
    index.match_node_in_tree(&nodes, &[], None, 0, &mut out);
    let (taffy, visual, _) = index.resolve_cascade(&out);
    assert_eq!(taffy.padding, Some([Some(LengthValue::Px(12.0)); 4]));
    assert_eq!(visual.text_color, Some(ColorValue::Rgba(0x11, 0x11, 0x11, 0xFF)));

    index.match_node_in_tree(&nodes, &[1], None, 4, &mut out);
    let (_, visual, _) = index.resolve_cascade(&out);
    assert_eq!(visual.border_widths.unwrap().top, 2.0);
    assert_eq!(visual.border_color, Some(ColorValue::Rgba(0x23, 0xa5, 0x5a, 0xFF)));

    index.match_node_in_tree(&nodes, &[1], Some(2), 3, &mut out);
    let (_, visual, _) = index.resolve_cascade(&out);
    assert_eq!(visual.opacity, Some(0.75));

    index.match_node_in_tree(&nodes, &[], None, 1, &mut out);
    let (taffy, _, _) = index.resolve_cascade(&out);
    assert_eq!(taffy.width, None);
}

#[test]
fn selector_automaton_200_rules_benchmark() {
    let mut css = String::with_capacity(16_384);
    for i in 0..60 {
        css.push_str(&format!("#exact-node-{i} {{ padding: {}px; }}\n", i % 16));
    }
    for i in 0..40 {
        css.push_str(&format!("[id^=\"widget-prefix-{i}-\"] {{ margin-left: {}px; }}\n", i % 8));
    }
    for i in 0..30 {
        css.push_str(&format!("view(panel-{i}) {{ gap: {}px; }}\n", i % 12));
    }
    for i in 0..25 {
        css.push_str(&format!("leyline(ctrl-{i}) {{ width: {}px; }}\n", 100 + i));
    }
    for i in 0..25 {
        css.push_str(&format!(".cls-{i} {{ opacity: 0.9; }}\n"));
    }
    for i in 0..10 {
        css.push_str(&format!("[role=\"role-{i}\"] {{ border-radius: {}px; }}\n", i + 2));
    }
    css.push_str("[id^=\"message-row-\"] { padding: 4px 12px; }\n");
    css.push_str("[id^=\"message-header-\"]:hover { background: #222430; }\n");
    css.push_str("[id^=\"message-time-\"] { margin-right: 48px; }\n");
    css.push_str("[id^=\"member-row-\"] { height: 42px; }\n");
    css.push_str("#channel-sidebar-resize { width: 2px; }\n");
    css.push_str("view(member-list) { display: none; }\n");
    css.push_str("view(server-list) { width: 56px; }\n");
    css.push_str("leyline(modal) { backdrop-filter: blur(18px); }\n");
    css.push_str("[role=\"button\"][label=\"Send Message\"] { background: #5865f2; }\n");
    css.push_str("[id^=\"message-header-\"] > [id^=\"message-time-\"] { opacity: 0.85; }\n");
    assert_eq!(compile_stylesheet(&css).rules.len(), 200);

    let sheet = compile_stylesheet(&css);
    let index = SelectorIndex::build(&sheet);

    let view_ml = index.lookup_symbol("member-list");
    let view_chat = index.lookup_symbol("chat-pane");
    let role_btn = index.lookup_symbol("button");
    let label_send = index.lookup_symbol("Send Message");
    let exact_id = index.lookup_symbol("channel-sidebar-resize");
    let leyline_modal = index.lookup_symbol("modal");
    let cls_custom = [index.lookup_symbol("cls-7").unwrap()];

    let stack_msg_time = [
        MatchNode { view_tag: view_chat, ..MatchNode::default() },
        MatchNode { id_str: "message-row-123456789012345", ..MatchNode::default() },
        MatchNode { id_str: "message-header-123456789012345", state_flags: state_flags::HOVER, ..MatchNode::default() },
        MatchNode { id_str: "message-time-123456789012345", ..MatchNode::default() },
    ];
    let stack_member = [
        MatchNode { view_tag: view_ml, ..MatchNode::default() },
        MatchNode { id_str: "member-row-987654321098765", ..MatchNode::default() },
    ];
    let stack_button = [
        MatchNode { leyline_tag: leyline_modal, ..MatchNode::default() },
        MatchNode { role: role_btn, label: label_send, classes: &cls_custom, ..MatchNode::default() },
    ];
    let stack_anon = [
        MatchNode { view_tag: view_chat, ..MatchNode::default() },
        MatchNode::default(),
    ];
    let stack_exact = [
        MatchNode { id_sym: exact_id, id_str: "channel-sidebar-resize", ..MatchNode::default() },
    ];

    let samples: [&[MatchNode<'_>]; 8] = [
        &stack_msg_time,
        &stack_member,
        &stack_button,
        &stack_anon,
        &stack_exact,
        &stack_anon,
        &stack_msg_time,
        &stack_anon,
    ];

    let mut out = SmallVec::<[u32; 16]>::new();
    for _ in 0..10_000 {
        for s in samples {
            index.match_stack(black_box(s), &mut out);
            black_box(out.len());
        }
    }

    let rounds = 50_000usize;
    let total_nodes = (rounds * samples.len()) as f64;
    let start = Instant::now();
    let mut matched_total = 0usize;
    for _ in 0..rounds {
        for s in samples {
            index.match_stack(black_box(s), &mut out);
            matched_total += out.len();
        }
    }
    let elapsed = start.elapsed();
    let ns_per_node = elapsed.as_nanos() as f64 / total_nodes;
    eprintln!("selector_benchmark: {total_nodes} nodes in {elapsed:?} => {ns_per_node:.2} ns/node (matches={matched_total})");
    assert!(matched_total > 0);
    #[cfg(not(debug_assertions))]
    assert!(ns_per_node < 80.0, "expected <80 ns/node in release, got {ns_per_node:.2} ns/node");
}

#[test]
fn legacy_theme_import_and_alias_map() {
    let legacy_css = r#"
        /**
         * @name Frosted Dusk
         * @author SunriseThemes
         * @description Legacy BetterDiscord theme fixture
         * @version 1.2.0
         * @source example.invalid/frosted-dusk
         */
        :root {
            --background-primary: #1a1b26;
            --background-secondary: #16161e;
            --background-tertiary: #111218;
            --text-normal: #c0caf5;
            --text-muted: #787c99;
            --brand-experiment: #7aa2f7;
            --interactive-normal: #a9b1d6;
            --channeltextarea-background: #24283b;
            --font-primary: "Inter";
            --app-bg: url("assets/dusk.png");
            --backdrop-blur: 16px;
            --background-opacity: 0.6;
        }
        .chatContent_abc123 {
            background: transparent;
        }
        .theme-dark .container__2637a {
            padding: 6px;
        }
        div > span {
            color: var(--text-normal);
        }
    "#;

    let meta = extract_theme_metadata(legacy_css);
    assert_eq!(meta.name.as_deref(), Some("Frosted Dusk"));
    assert_eq!(meta.author.as_deref(), Some("SunriseThemes"));
    assert_eq!(meta.version.as_deref(), Some("1.2.0"));

    let dir = TempDir::new().expect("temp dir");
    let assets_dir = dir.path().join("assets");
    fs::create_dir_all(&assets_dir).expect("create assets dir");
    let dusk_file = assets_dir.join("dusk.png");
    fs::write(&dusk_file, b"\x89PNG").expect("write dusk fixture");

    let imported = import_legacy_theme(legacy_css, "frosted-dusk", None, Some(dir.path()));
    assert_eq!(imported.metadata.name.as_deref(), Some("Frosted Dusk"));
    assert_eq!(imported.tokens.get("bg.primary").map(String::as_str), Some("#1a1b26"));
    assert_eq!(imported.tokens.get("bg.secondary").map(String::as_str), Some("#16161e"));
    assert_eq!(imported.tokens.get("text.primary").map(String::as_str), Some("#c0caf5"));
    assert_eq!(imported.tokens.get("brand.primary").map(String::as_str), Some("#7aa2f7"));
    assert_eq!(imported.tokens.get("interactive.normal").map(String::as_str), Some("#a9b1d6"));
    assert_eq!(imported.tokens.get("bg.channel_textarea").map(String::as_str), Some("#24283b"));
    assert_eq!(imported.tokens.get("font.primary").map(String::as_str), Some("\"Inter\""));

    let wp = imported.wallpaper.as_ref().expect("wallpaper imported");
    assert_eq!(
        fs::canonicalize(&wp.url_or_path).expect("wallpaper file"),
        fs::canonicalize(&dusk_file).expect("canonical dusk")
    );
    assert!((wp.blur_px - 16.0).abs() < 1e-4);
    assert!((wp.opacity - 0.6).abs() < 1e-4);

    let warnings: Vec<_> = imported
        .diagnostics
        .iter()
        .filter(|d| d.severity == "warning")
        .collect();
    assert!(warnings.len() >= 3, "expected chromium selector warnings, got {:?}", imported.diagnostics);
    assert!(imported.rules.is_empty());

    let alias = AliasMap::from_json(
        r#"{
            "name": "phoenix-compat",
            "version": "1.0.0",
            "tokens": { "--brand-experiment": "accent.custom" },
            "selectors": {
                ".chatContent_abc123": "view(chat-pane)",
                ".theme-dark .container__2637a": "[id^=\"message-row-\"]"
            }
        }"#,
    )
    .expect("alias json parses");

    let aliased = import_legacy_theme(legacy_css, "frosted-dusk-aliased", Some(&alias), None);
    assert_eq!(aliased.rules.len(), 2);
    assert_eq!(aliased.tokens.get("accent.custom").map(String::as_str), Some("#7aa2f7"));
}

#[test]
fn decodes_woff1_woff2_and_data_uri_fonts() {
    let (ttf, tables) = build_minimal_ttf();
    let face_orig = Face::parse(&ttf, 0).expect("synthetic TTF valid");
    assert_eq!(face_orig.number_of_glyphs(), 1);

    let (fmt_ttf, out_ttf) = decode_font_to_sfnt(&ttf).expect("ttf passthrough");
    assert_eq!(fmt_ttf, FontFormat::Ttf);
    assert!(Face::parse(&out_ttf, 0).is_ok());

    let woff1 = pack_woff1(&tables);
    let (fmt1, decoded1) = decode_font_to_sfnt(&woff1).expect("woff1 decode");
    assert_eq!(fmt1, FontFormat::Woff1);
    let face1 = Face::parse(&decoded1, 0).expect("decoded woff1 SFNT valid");
    assert_eq!(face1.number_of_glyphs(), 1);

    let woff2 = pack_woff2(&tables);
    let spec2 = decode_font_spec(&woff2, None, None, None).expect("woff2 decode");
    assert_eq!(spec2.family, "SunriseTest");
    assert_eq!(spec2.weight, 700);
    let face2 = Face::parse(&spec2.ttf_bytes, 0).expect("decoded woff2 SFNT valid");
    assert_eq!(face2.number_of_glyphs(), 1);

    let data_uri = format!("data:font/woff2;base64,{}", encode_base64(&woff2));
    let css = format!(
        "@font-face {{ font-family: \"EmbeddedSunrise\"; font-weight: 600; src: url(\"{data_uri}\") format(\"woff2\"); }}"
    );
    let sheet = compile_stylesheet(&css);
    assert_eq!(sheet.fonts.len(), 1, "diagnostics: {:?}", sheet.diagnostics);
    assert_eq!(sheet.fonts[0].family, "EmbeddedSunrise");
    assert_eq!(sheet.fonts[0].weight, 600);
    assert!(Face::parse(&sheet.fonts[0].ttf_bytes, 0).is_ok());

    let mut bomb = woff2.clone();
    bomb[16..20].copy_from_slice(&(64u32 * 1024 * 1024).to_be_bytes());
    assert!(matches!(decode_font_to_sfnt(&bomb), Err(CssError::FontDecode(_))));
    assert!(matches!(decode_font_to_sfnt(b"bad"), Err(CssError::FontDecode(_))));
}

#[test]
fn hot_reload_watcher_debounces_and_swaps_atomically() {
    let dir = TempDir::new().expect("temp dir");
    let css_path = dir.path().join("quick.sunrise.css");
    fs::write(&css_path, "#target { padding: 4px; }\n").expect("seed css");

    let reload_count = Arc::new(AtomicUsize::new(0));
    let count_cb = Arc::clone(&reload_count);
    let watcher = StylesheetWatcher::start(
        vec![WatchSource {
            id: "quick".to_owned(),
            path: css_path.clone(),
            layer: LayerOrder::User,
            is_legacy_theme: false,
            alias_map: None,
        }],
        Duration::from_millis(60),
        Some(Arc::new(move |_evt| {
            count_cb.fetch_add(1, Ordering::Relaxed);
        })),
    )
    .expect("start watcher");

    assert_eq!(watcher.generation(), 1);
    assert_eq!(
        watcher.snapshot().rules[0].taffy.padding,
        Some([Some(LengthValue::Px(4.0)); 4])
    );

    for px in [6, 8, 10, 12, 16] {
        let mut file = fs::File::create(&css_path).expect("write burst");
        writeln!(file, "#target {{ padding: {px}px; }}").expect("writeln");
        file.flush().expect("flush");
        drop(file);
        std::thread::sleep(Duration::from_millis(5));
    }

    let wait_deadline = Instant::now() + Duration::from_secs(2);
    while watcher.generation() < 2 && Instant::now() < wait_deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(watcher.generation() >= 2, "watcher did not pick up modification");
    assert_eq!(
        watcher.snapshot().rules[0].taffy.padding,
        Some([Some(LengthValue::Px(16.0)); 4])
    );
    assert!(
        reload_count.load(Ordering::Relaxed) <= 2,
        "debounce failed, reloads={}",
        reload_count.load(Ordering::Relaxed)
    );

    let evt = watcher.reload_now().expect("manual reload");
    assert!(evt.error.is_none());
    assert!(evt.compile_us < 10_000, "compile_us too slow: {}", evt.compile_us);
    assert_eq!(watcher.index().rule_count(), 1);
}

#[test]
fn font_face_files_only_load_from_base_dir() {
    let root = TempDir::new().expect("temp root");
    let themes_dir = root.path().join("themes");
    let nested_dir = themes_dir.join("fonts");
    let outside_dir = root.path().join("outside");
    fs::create_dir_all(&nested_dir).expect("create themes/fonts dir");
    fs::create_dir_all(&outside_dir).expect("create outside dir");

    let canary_abs = outside_dir.join("canary.txt");
    fs::write(&canary_abs, b"TOP_SECRET_CANARY_PAYLOAD").expect("write canary");

    let (ttf, tables) = build_minimal_ttf();
    let woff2 = pack_woff2(&tables);
    let inside_font = nested_dir.join("valid.ttf");
    fs::write(&inside_font, &ttf).expect("write valid font inside base_dir");

    let outside_font = outside_dir.join("escaped.ttf");
    fs::write(&outside_font, &ttf).expect("write valid font outside base_dir");

    let oversized_font = themes_dir.join("oversized.ttf");
    {
        let f = fs::File::create(&oversized_font).expect("create oversized file");
        f.set_len((MAX_DECOMPRESSED_FONT_BYTES as u64) + 1)
            .expect("set oversized len");
    }

    // 1. import_legacy_theme must not read outside files (traversal or absolute)
    let rel_css = "@font-face { font-family: \"CanaryRel\"; src: url(\"../outside/canary.txt\"); }";
    let rel_sheet = import_legacy_theme(rel_css, "traversal-rel", None, Some(&themes_dir));
    assert!(rel_sheet.fonts.is_empty());
    assert!(
        !rel_sheet
            .diagnostics
            .iter()
            .any(|d| d.message.contains("unrecognized font magic header")),
        "relative traversal unexpectedly read canary file: {:?}",
        rel_sheet.diagnostics
    );

    let abs_css = format!(
        "@font-face {{ font-family: \"CanaryAbs\"; src: url(\"{}\"); }}",
        canary_abs.display()
    );
    let abs_sheet = import_legacy_theme(&abs_css, "traversal-abs", None, Some(&themes_dir));
    assert!(abs_sheet.fonts.is_empty());
    assert!(
        !abs_sheet
            .diagnostics
            .iter()
            .any(|d| d.message.contains("unrecognized font magic header")),
        "absolute path unexpectedly read canary file: {:?}",
        abs_sheet.diagnostics
    );

    // Embedded data: URI font still works in import_legacy_theme and compile_stylesheet
    let data_uri = format!("data:font/woff2;base64,{}", encode_base64(&woff2));
    let data_css = format!(
        "@font-face {{ font-family: \"EmbeddedLegacy\"; src: url(\"{data_uri}\"); }}"
    );
    let legacy_data_sheet = import_legacy_theme(&data_css, "legacy-data", None, Some(&themes_dir));
    assert_eq!(legacy_data_sheet.fonts.len(), 1);
    assert_eq!(legacy_data_sheet.fonts[0].family, "EmbeddedLegacy");

    // 2. StylesheetWatcher::start must not read outside files for legacy or non-legacy sources
    let watched_legacy = themes_dir.join("evil.theme.css");
    fs::write(&watched_legacy, format!("{rel_css}\n{abs_css}\n")).expect("write watched legacy");
    let watched_modern = themes_dir.join("evil.sunrise.css");
    fs::write(&watched_modern, format!("{rel_css}\n{abs_css}\n{data_css}\n"))
        .expect("write watched modern");

    let watcher = StylesheetWatcher::start(
        vec![
            WatchSource {
                id: "evil-legacy".to_owned(),
                path: watched_legacy,
                layer: LayerOrder::Theme,
                is_legacy_theme: true,
                alias_map: None,
            },
            WatchSource {
                id: "evil-modern".to_owned(),
                path: watched_modern,
                layer: LayerOrder::User,
                is_legacy_theme: false,
                alias_map: None,
            },
        ],
        Duration::from_millis(50),
        None,
    )
    .expect("start watcher");
    let snap = watcher.snapshot();
    assert_eq!(snap.fonts.len(), 1, "only embedded data: URI font should load");
    assert_eq!(snap.fonts[0].family, "EmbeddedLegacy");
    assert!(
        !snap
            .diagnostics
            .iter()
            .any(|d| d.message.contains("unrecognized font magic header")),
        "watcher unexpectedly read canary file: {:?}",
        snap.diagnostics
    );
    drop(watcher);

    // 3. Direct load_font_src confinement and bounds checks
    let assert_generic_io_err = |res: Result<_, CssError>, label: &str| {
        match res {
            Err(CssError::Io(msg)) => {
                assert!(
                    !msg.contains("canary.txt")
                        && !msg.contains("escaped.ttf")
                        && !msg.contains(&root.path().display().to_string()),
                    "{label}: error message leaked path: {msg}"
                );
            }
            other => panic!("{label}: expected Err(CssError::Io(_)), got {other:?}"),
        }
    };

    // base_dir = None rejected for filesystem paths, allowed for data: URIs
    assert_generic_io_err(
        load_font_src("fonts/valid.ttf", None, None, None, None),
        "none base_dir",
    );
    let data_spec = load_font_src(&data_uri, None, Some("DataDirect"), None, None)
        .expect("data: URI succeeds with base_dir=None");
    assert_eq!(data_spec.family, "DataDirect");

    // Traversal, absolute, UNC, and drive-prefixed paths rejected
    assert_generic_io_err(
        load_font_src("../outside/canary.txt", Some(&themes_dir), None, None, None),
        "unix traversal",
    );
    assert_generic_io_err(
        load_font_src("..\\outside\\canary.txt", Some(&themes_dir), None, None, None),
        "windows backslash traversal",
    );
    assert_generic_io_err(
        load_font_src("fonts/../../outside/canary.txt", Some(&themes_dir), None, None, None),
        "nested traversal",
    );
    assert_generic_io_err(
        load_font_src(&canary_abs.display().to_string(), Some(&themes_dir), None, None, None),
        "absolute path",
    );
    assert_generic_io_err(
        load_font_src(r"\\host\share\font.ttf", Some(&themes_dir), None, None, None),
        "windows UNC path",
    );
    assert_generic_io_err(
        load_font_src(r"C:\Windows\Fonts\arial.ttf", Some(&themes_dir), None, None, None),
        "windows drive path",
    );

    // Non-regular file (directory) and oversized file rejected
    assert_generic_io_err(
        load_font_src("fonts", Some(&themes_dir), None, None, None),
        "directory as font",
    );
    assert_generic_io_err(
        load_font_src("oversized.ttf", Some(&themes_dir), None, None, None),
        "oversized font file",
    );

    // Symlink escaping base_dir rejected
    #[cfg(unix)]
    {
        let escape_link = themes_dir.join("escape_link.ttf");
        std::os::unix::fs::symlink(&outside_font, &escape_link).expect("create escaping symlink");
        assert_generic_io_err(
            load_font_src("escape_link.ttf", Some(&themes_dir), None, None, None),
            "escaping symlink",
        );
    }

    // Valid regular font inside base_dir succeeds via load_font_src and opt-in CompileOptions
    let loaded = load_font_src("fonts/valid.ttf", Some(&themes_dir), Some("LocalValid"), None, None)
        .expect("regular font inside base_dir loads");
    assert_eq!(loaded.family, "LocalValid");
    assert!(Face::parse(&loaded.ttf_bytes, 0).is_ok());

    let local_css = "@font-face { font-family: \"OptInFont\"; src: url(\"fonts/valid.ttf\"); }";
    let disabled_sheet = compile_stylesheet_with_options(
        local_css,
        &CompileOptions {
            base_dir: Some(&themes_dir),
            load_fonts: false,
            ..CompileOptions::default()
        },
    );
    assert!(disabled_sheet.fonts.is_empty());

    let legacy_sheet = import_legacy_theme(local_css, "legacy-local", None, Some(&themes_dir));
    assert_eq!(legacy_sheet.fonts.len(), 1, "diagnostics: {:?}", legacy_sheet.diagnostics);

    let non_ascii = "@font-face { font-family: \"X\"; src: url(\"fonté.ttf\"); }";
    assert!(import_legacy_theme(non_ascii, "non-ascii", None, Some(&themes_dir)).fonts.is_empty());

    let protocol_relative = "@font-face { font-family: \"X\"; src: url(//host/share/f.ttf); }";
    let sheet = import_legacy_theme(protocol_relative, "unc", None, Some(&themes_dir));
    assert!(sheet.diagnostics.iter().any(|d| d.message.contains("invalid font path")), "{:?}", sheet.diagnostics);

    let enabled_sheet = compile_stylesheet_with_options(
        local_css,
        &CompileOptions {
            base_dir: Some(&themes_dir),
            load_fonts: true,
            ..CompileOptions::default()
        },
    );
    assert_eq!(enabled_sheet.fonts.len(), 1, "diagnostics: {:?}", enabled_sheet.diagnostics);
    assert_eq!(enabled_sheet.fonts[0].family, "OptInFont");

    // Opt-in load_fonts: true still blocks traversal and absolute paths via load_font_src
    let enabled_traversal = compile_stylesheet_with_options(
        &format!("{rel_css}\n{abs_css}\n"),
        &CompileOptions {
            base_dir: Some(&themes_dir),
            load_fonts: true,
            ..CompileOptions::default()
        },
    );
    assert!(enabled_traversal.fonts.is_empty());
    assert!(
        !enabled_traversal
            .diagnostics
            .iter()
            .any(|d| d.message.contains("unrecognized font magic header")),
        "opt-in load_fonts unexpectedly read canary file: {:?}",
        enabled_traversal.diagnostics
    );
}

#[test]
fn layered_var_scope_lookup_shadowing_overrides_cycles_and_root_wallpaper() {
    // 1. Root lookup, local shadowing (including indirect chain), and duplicate local overrides
    let css = r#"
        :root {
            --accent: #112233;
            --derived: var(--accent);
            --pad: 6px;
            --bg-file: "wallpapers/root-bg.png";
            background-image: url(var(--bg-file));
        }

        #uses-root {
            color: var(--accent);
            padding: var(--pad);
        }

        #shadows-local {
            --accent: #445566;
            --pad: 10px;
            --pad: 14px;
            color: var(--derived);
            padding: var(--pad);
        }

        #after-shadow {
            color: var(--accent);
            padding: var(--pad);
        }
    "#;

    let dir = TempDir::new().expect("temp dir");
    let wp_dir = dir.path().join("wallpapers");
    fs::create_dir_all(&wp_dir).expect("create wallpapers dir");
    let root_bg_file = wp_dir.join("root-bg.png");
    let second_gif_file = wp_dir.join("second.gif");
    fs::write(&root_bg_file, b"\x89PNG").expect("write root-bg fixture");
    fs::write(&second_gif_file, b"GIF89a").expect("write second.gif fixture");

    let sheet = compile_stylesheet_with_options(
        css,
        &CompileOptions {
            base_dir: Some(dir.path()),
            ..CompileOptions::default()
        },
    );
    assert!(sheet.diagnostics.is_empty(), "unexpected diagnostics: {:?}", sheet.diagnostics);

    // :root background-image: url(var(--bg-file)) must resolve and update sheet.wallpaper
    let wp = sheet.wallpaper.as_ref().expect("root wallpaper extracted");
    assert_eq!(
        fs::canonicalize(&wp.url_or_path).expect("wallpaper file"),
        fs::canonicalize(&root_bg_file).expect("canonical root-bg")
    );

    // 3 non-root rules + 1 :root rule (which has background-image non-var decl)
    // Find rules by expected values in declaration order:
    // rules[0]: #uses-root, rules[1]: #shadows-local, rules[2]: #after-shadow
    // (Note: :root has background-image which yields empty visual/taffy/effect patches, so skipped)
    assert_eq!(sheet.rules.len(), 3);

    assert_eq!(sheet.rules[0].visual.text_color, Some(ColorValue::Rgba(0x11, 0x22, 0x33, 0xFF)));
    assert_eq!(sheet.rules[0].taffy.padding, Some([Some(LengthValue::Px(6.0)); 4]));

    // Local shadowing updates --accent (including through --derived) and duplicate --pad keeps last value (14px)
    assert_eq!(sheet.rules[1].visual.text_color, Some(ColorValue::Rgba(0x44, 0x55, 0x66, 0xFF)));
    assert_eq!(sheet.rules[1].taffy.padding, Some([Some(LengthValue::Px(14.0)); 4]));

    // Subsequent rules still see the original root values without mutation
    assert_eq!(sheet.rules[2].visual.text_color, Some(ColorValue::Rgba(0x11, 0x22, 0x33, 0xFF)));
    assert_eq!(sheet.rules[2].taffy.padding, Some([Some(LengthValue::Px(6.0)); 4]));

    // 2. Self-referential local variable cycle
    let self_cycle = compile_stylesheet("#self-cycle { --loop: var(--loop); color: var(--loop); }");
    assert!(
        self_cycle.diagnostics.iter().any(|d| d.message.contains("cycle") && d.message.contains("--loop")),
        "expected self-referential cycle diagnostic, got {:?}",
        self_cycle.diagnostics
    );

    // 3. Mutually recursive local variable cycle (including across root and local scope)
    let mutual_cycle = compile_stylesheet(
        ":root { --a: var(--b); } #mutual { --b: var(--a); color: var(--a); }",
    );
    assert!(
        mutual_cycle.diagnostics.iter().any(|d| d.message.contains("cycle")),
        "expected mutual cycle diagnostic, got {:?}",
        mutual_cycle.diagnostics
    );

    // 4. :root with local override before background-image: url(...)
    let root_override_bg = compile_stylesheet_with_options(
        r#"
        :root {
            --img: "wallpapers/first.png";
            --img: "wallpapers/second.gif";
            background-image: url(var(--img));
        }
        "#,
        &CompileOptions {
            base_dir: Some(dir.path()),
            ..CompileOptions::default()
        },
    );
    let wp2 = root_override_bg.wallpaper.as_ref().expect("root wallpaper extracted");
    assert_eq!(
        fs::canonicalize(&wp2.url_or_path).expect("wallpaper file"),
        fs::canonicalize(&second_gif_file).expect("canonical second.gif")
    );
    assert!(wp2.animated);
}

#[test]
fn compile_ast_1000_rules_300_root_vars_benchmark() {
    use sunrise_css::{compile_ast, parse_stylesheet_with_options, ParseOptions};

    let mut css = String::with_capacity(64 * 1024);
    css.push_str(":root {\n");
    for v in 0..300 {
        css.push_str(&format!("  --token-{v}: #{:02x}{:02x}{:02x};\n", (v * 3) % 256, (v * 7) % 256, (v * 11) % 256));
    }
    css.push_str("}\n");

    for r in 0..1000 {
        let var_idx = r % 300;
        if r % 20 == 0 {
            css.push_str(&format!(
                "#rule-{r} {{ --local-pad: {}px; color: var(--token-{var_idx}); padding: var(--local-pad); }}\n",
                (r % 16) + 2
            ));
        } else {
            css.push_str(&format!(
                "#rule-{r} {{ color: var(--token-{var_idx}); padding: {}px; }}\n",
                (r % 16) + 2
            ));
        }
    }

    let ast = parse_stylesheet_with_options(&css, ParseOptions::default());
    let options = CompileOptions::default();

    // Warmup
    let warmed = compile_ast(black_box(&ast), &options);
    assert_eq!(warmed.rules.len(), 1000);
    assert_eq!(warmed.tokens.len(), 300);
    assert!(warmed.diagnostics.is_empty());

    let iterations = 25usize;
    let start = Instant::now();
    for _ in 0..iterations {
        let sheet = compile_ast(black_box(&ast), &options);
        black_box(sheet.rules.len());
    }
    let elapsed = start.elapsed();
    let ms_per_compile = elapsed.as_secs_f64() * 1000.0 / iterations as f64;
    eprintln!(
        "compile_ast_1000_rules_300_vars: {iterations} runs in {elapsed:?} => {ms_per_compile:.3} ms/compile"
    );
}

#[test]
fn wallpaper_paths_confined_to_base_dir_and_block_unc() {
    let root = TempDir::new().expect("temp root");
    let themes_dir = root.path().join("themes");
    let assets_dir = themes_dir.join("assets");
    let outside_dir = root.path().join("outside");
    fs::create_dir_all(&assets_dir).expect("create themes/assets");
    fs::create_dir_all(&outside_dir).expect("create outside");

    let valid_bg = assets_dir.join("valid.png");
    fs::write(&valid_bg, b"\x89PNG\r\n\x1a\n").expect("write valid wallpaper");
    let outside_bg = outside_dir.join("secret.png");
    fs::write(&outside_bg, b"\x89PNG\r\n\x1a\n").expect("write outside wallpaper");

    // 1. Plugin stylesheets (base_dir: None) reject UNC and local filesystem wallpaper paths
    let plugin_unc_css =
        r#":root { background-image: url("\\192.0.2.1\share\sunrise-wallpaper-marker.png"); }"#;
    let sheet = compile_stylesheet_with_options(
        plugin_unc_css,
        &CompileOptions {
            id: "plugin:untrusted:unc",
            default_layer: LayerOrder::Plugin,
            base_dir: None,
            load_fonts: false,
            ..CompileOptions::default()
        },
    );
    assert!(sheet.wallpaper.is_none());
    assert!(
        sheet.diagnostics.iter().any(|d| d.severity == "warning"),
        "expected warning diagnostic for rejected plugin UNC wallpaper: {:?}",
        sheet.diagnostics
    );

    for (label, css) in [
        ("plugin @wallpaper local", r#"@wallpaper { url: "assets/valid.png"; }"#),
        ("plugin --app-bg local", r#":root { --app-bg: url("assets/valid.png"); }"#),
        ("plugin :root bg local", r#":root { background-image: url("assets/valid.png"); }"#),
    ] {
        let plugin_sheet = compile_stylesheet_with_options(
            css,
            &CompileOptions {
                id: "plugin:untrusted:local",
                default_layer: LayerOrder::Plugin,
                base_dir: None,
                load_fonts: false,
                ..CompileOptions::default()
            },
        );
        assert!(
            plugin_sheet.wallpaper.is_none(),
            "{label}: plugin stylesheet must not allow local wallpaper paths"
        );
        assert!(
            plugin_sheet.diagnostics.iter().any(|d| d.severity == "warning"),
            "{label}: expected warning diagnostic"
        );
    }

    // 2. Theme stylesheets (base_dir: Some) reject UNC, device, drive-relative, rooted, traversal,
    //    mixed-slash, NUL, URI-scheme, and directory paths across all 3 CSS entry points
    let bad_paths = [
        r"\\192.0.2.1\share\sunrise-wallpaper-marker.png",
        "//192.0.2.1/share/sunrise-wallpaper-marker.png",
        r"\\?\C:\Windows\bg.png",
        r"\\.\pipe\sunrise",
        r"\??\C:\Windows\bg.png",
        r"C:\Windows\..\bg.png",
        r"C:\Windows\bg.png:stream",
        "C:bg.png",
        "/etc/passwd",
        "../outside/secret.png",
        "assets/../../outside/secret.png",
        r"..\outside\secret.png",
        r"assets\sub/valid.png",
        "assets/valid.png\0.jpg",
        "file:///etc/passwd",
        "https://example.invalid/wallpaper.png",
        "assets",
    ];

    for bad in bad_paths {
        let block_css = format!("@wallpaper {{ url: \"{bad}\"; opacity: 0.5; }}");
        let var_css = format!(":root {{ --app-bg: url(\"{bad}\"); }}");
        let root_css = format!(":root {{ background-image: url(\"{bad}\"); }}");

        for (kind, css) in [
            ("@wallpaper", &block_css),
            ("--app-bg", &var_css),
            (":root background-image", &root_css),
        ] {
            let compiled = compile_stylesheet_with_options(
                css,
                &CompileOptions {
                    id: "theme:untrusted",
                    default_layer: LayerOrder::Theme,
                    base_dir: Some(&themes_dir),
                    load_fonts: false,
                    ..CompileOptions::default()
                },
            );
            assert!(
                compiled.wallpaper.is_none(),
                "compile_stylesheet_with_options ({kind}) must reject '{bad}', got {:?}",
                compiled.wallpaper
            );
            assert!(
                compiled.diagnostics.iter().any(|d| d.severity == "warning"),
                "compile_stylesheet_with_options ({kind}) must warn on '{bad}'"
            );

            let legacy = import_legacy_theme(css, "legacy:untrusted", None, Some(&themes_dir));
            assert!(
                legacy.wallpaper.is_none(),
                "import_legacy_theme ({kind}) must reject '{bad}', got {:?}",
                legacy.wallpaper
            );
        }
    }

    // 3. Symlinks escaping base_dir (both file and intermediate directory) are rejected
    #[cfg(unix)]
    {
        let escape_file_link = themes_dir.join("escape.png");
        std::os::unix::fs::symlink(&outside_bg, &escape_file_link)
            .expect("create escaping file symlink");
        let escape_dir_link = themes_dir.join("escape_dir");
        std::os::unix::fs::symlink(&outside_dir, &escape_dir_link)
            .expect("create escaping dir symlink");

        for sym_rel in ["escape.png", "escape_dir/secret.png", "escape_dir/nonexistent.png"] {
            let css = format!("@wallpaper {{ url: \"{sym_rel}\"; }}");
            let compiled = compile_stylesheet_with_options(
                &css,
                &CompileOptions {
                    id: "theme:symlink",
                    default_layer: LayerOrder::Theme,
                    base_dir: Some(&themes_dir),
                    load_fonts: false,
                    ..CompileOptions::default()
                },
            );
            assert!(
                compiled.wallpaper.is_none(),
                "escaping symlink '{sym_rel}' must be rejected, got {:?}",
                compiled.wallpaper
            );
        }
    }

    // 4. Valid relative wallpapers inside base_dir succeed and resolve inside canonical base_dir
    let canonical_base = fs::canonicalize(&themes_dir).expect("canonical themes_dir");
    let canonical_valid = fs::canonicalize(&valid_bg).expect("canonical valid.png");

    for (kind, css) in [
        ("@wallpaper", r#"@wallpaper { url: "assets/valid.png"; opacity: 0.7; blur: 8px; }"#),
        ("--app-bg", r#":root { --app-bg: url("assets/valid.png"); --wallpaper-opacity: 0.7; }"#),
        (":root background-image", r#":root { background-image: url("assets/valid.png"); }"#),
    ] {
        let compiled = compile_stylesheet_with_options(
            css,
            &CompileOptions {
                id: "theme:valid",
                default_layer: LayerOrder::Theme,
                base_dir: Some(&themes_dir),
                load_fonts: false,
                ..CompileOptions::default()
            },
        );
        let wp = compiled
            .wallpaper
            .as_ref()
            .unwrap_or_else(|| panic!("{kind}: expected valid wallpaper, diagnostics={:?}", compiled.diagnostics));
        assert_eq!(fs::canonicalize(&wp.url_or_path).expect("wallpaper file"), canonical_valid);
        assert!(fs::canonicalize(&wp.url_or_path).expect("wallpaper file").starts_with(&canonical_base));
    }

    let legacy_valid = import_legacy_theme(
        r#":root { --app-bg: url("assets/valid.png"); }"#,
        "legacy:valid",
        None,
        Some(&themes_dir),
    );
    let legacy_wp = legacy_valid
        .wallpaper
        .as_ref()
        .expect("legacy valid wallpaper");
    assert_eq!(fs::canonicalize(&legacy_wp.url_or_path).expect("wallpaper file"), canonical_valid);
}

#[test]
fn themes_can_use_a_wallpaper_from_a_local_drive() {
    let dir = TempDir::new().expect("temp dir");
    for path in [r"C:\Users\me\Pictures\bg.gif", "C:/Users/me/Pictures/bg.gif", r"C:\Users\me/Pictures/bg.gif"] {
        for css in [
            format!("@wallpaper {{ url: \"{path}\"; }}"),
            format!(":root {{ --app-bg: url(\"{path}\"); }}"),
            format!(":root {{ background-image: url(\"{path}\"); }}"),
        ] {
            let compile = |base_dir| {
                compile_stylesheet_with_options(&css, &CompileOptions { base_dir, ..CompileOptions::default() })
            };
            let wp = compile(Some(dir.path())).wallpaper.expect("absolute wallpaper kept");
            assert_eq!(wp.url_or_path, r"C:\Users\me\Pictures\bg.gif");
            assert!(wp.animated);
            assert!(compile(None).wallpaper.is_none(), "plugins must not read local files");
        }
    }
}

#[test]
fn merge_stylesheets_2000_tokens_and_symbols_benchmark() {
    let layers = [
        ("theme-base", LayerOrder::Theme),
        ("plugin-a", LayerOrder::Plugin),
        ("plugin-b", LayerOrder::Plugin),
        ("user-overrides", LayerOrder::User),
    ];

    let tokens_per_sheet = 600usize;
    let symbols_per_sheet = 600usize;
    let mut sheets = Vec::with_capacity(layers.len());

    for (sheet_idx, (id, layer)) in layers.iter().enumerate() {
        let mut css = String::with_capacity(64 * 1024);
        css.push_str(":root {\n");
        for t in 0..tokens_per_sheet {
            let global_t = sheet_idx * tokens_per_sheet + t;
            css.push_str(&format!(
                "  --token-{global_t}: #{:02x}{:02x}{:02x};\n",
                (global_t * 3) % 256,
                (global_t * 7) % 256,
                (global_t * 11) % 256
            ));
        }
        // Include alias overrides across layers
        match sheet_idx {
            0 => css.push_str("  --background-primary: #101010;\n"),
            1 => css.push_str("  --bg-primary: #202020;\n"),
            2 => css.push_str("  --text-normal: #eeeeee;\n"),
            _ => css.push_str("  --text-primary: #ffffff;\n"),
        }
        css.push_str("}\n");

        for s in 0..symbols_per_sheet {
            let global_s = sheet_idx * symbols_per_sheet + s;
            css.push_str(&format!(
                "#node-{global_s}.cls-{global_s} {{ padding: {}px; }}\n",
                (s % 16) + 1
            ));
        }

        let compiled = compile_stylesheet_with_options(
            &css,
            &CompileOptions {
                id,
                default_layer: *layer,
                load_fonts: false,
                ..CompileOptions::default()
            },
        );
        sheets.push(compiled);
    }

    let start = Instant::now();
    let merged = merge_stylesheets(black_box(&sheets), "bench-merged");
    let elapsed = start.elapsed();

    println!(
        "merge_stylesheets_2000_tokens_and_symbols_benchmark: tokens={}, symbols={}, rules={}, elapsed={:?}",
        merged.tokens.len(),
        merged.interner.symbols.len(),
        merged.rules.len(),
        elapsed
    );

    assert_eq!(merged.tokens.len(), layers.len() * tokens_per_sheet + 2);
    assert_eq!(merged.tokens.get("--bg-primary").map(String::as_str), Some("#202020"));
    assert!(!merged.tokens.contains_key("--background-primary"));
    assert_eq!(merged.tokens.get("--text-primary").map(String::as_str), Some("#ffffff"));
    assert!(!merged.tokens.contains_key("--text-normal"));
    assert_eq!(merged.interner.symbols.len(), layers.len() * symbols_per_sheet * 2);
    assert_eq!(merged.rules.len(), layers.len() * symbols_per_sheet);
}

#[test]
fn has_multi_step_combinators_nested_and_anchor_boundaries() {
    let css = r#"
        #r-child-ok:has(.a > .b > .c) { opacity: 0.1; }
        #r-child-skip:has(.a > .b > .c) { opacity: 0.1; }
        #r-anchor-boundary:has(.a > .b) { opacity: 0.2; }
        #r-anchor-desc-boundary:has(.a .b) { opacity: 0.2; }
        #r-outer-boundary:has(.outer .b) { opacity: 0.2; }
        #r-desc-ok:has(.a .b .c) { opacity: 0.3; }
        #r-desc-sibling:has(.a .b .c) { opacity: 0.3; }
        #r-mixed-dc-ok:has(.a .b > .c) { opacity: 0.4; }
        #r-mixed-dc-no:has(.a .b > .c) { opacity: 0.4; }
        #r-mixed-cd-ok:has(.a > .b .c) { opacity: 0.5; }
        #r-mixed-cd-no:has(.a > .b .c) { opacity: 0.5; }
        #r-nested-ok:has(.group:has(.inner > .leaf)) { opacity: 0.6; }
        #r-nested-no:has(.group:has(.inner > .leaf)) { opacity: 0.6; }
        #r-adj-no:has(.first + .second) { opacity: 0.7; }
        #r-empty:has(.a > .b) { opacity: 0.8; }
        #r-deep:has(.mid .leaf) { opacity: 0.9; }
        #r-deep:has(.mid > .leaf) { width: 999px; }
    "#;
    let sheet = compile_stylesheet(css);
    let index = SelectorIndex::build(&sheet);

    let sym = |s: &str| index.lookup_symbol(s);
    let cls = |s: &str| [index.lookup_symbol(s).unwrap()];
    let cls_a = cls("a");
    let cls_b = cls("b");
    let cls_c = cls("c");
    let cls_outer = cls("outer");
    let cls_group = cls("group");
    let cls_inner = cls("inner");
    let cls_leaf = cls("leaf");
    let cls_first = cls("first");
    let cls_second = cls("second");
    let cls_mid = cls("mid");

    let mut out = SmallVec::new();

    // 1. Multi-step child chain: matches a > b > c, rejects a > x > b > c
    {
        let nodes = [
            MatchNode { id_sym: sym("r-child-ok"), id_str: "r-child-ok", children: &[1], ..MatchNode::default() },
            MatchNode { classes: &cls_a, children: &[2], ..MatchNode::default() },
            MatchNode { classes: &cls_b, children: &[3], ..MatchNode::default() },
            MatchNode { classes: &cls_c, ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes, &[], None, 0, &mut out);
        let (_, visual, _) = index.resolve_cascade(&out);
        assert_eq!(visual.opacity, Some(0.1));

        let nodes_skip = [
            MatchNode { id_sym: sym("r-child-skip"), id_str: "r-child-skip", children: &[1], ..MatchNode::default() },
            MatchNode { classes: &cls_a, children: &[2], ..MatchNode::default() },
            MatchNode { children: &[3], ..MatchNode::default() },
            MatchNode { classes: &cls_b, children: &[4], ..MatchNode::default() },
            MatchNode { classes: &cls_c, ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes_skip, &[], None, 0, &mut out);
        let (_, visual, _) = index.resolve_cascade(&out);
        assert_eq!(visual.opacity, None);
    }

    // 2. Anchor boundary: neither anchor itself nor outer ancestors may satisfy :has() chain steps
    {
        // Anchor itself has .a, direct child has .b -> must NOT match :has(.a > .b) or :has(.a .b)
        let nodes_child = [
            MatchNode { id_sym: sym("r-anchor-boundary"), id_str: "r-anchor-boundary", classes: &cls_a, children: &[1], ..MatchNode::default() },
            MatchNode { classes: &cls_b, ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes_child, &[], None, 0, &mut out);
        let (_, visual, _) = index.resolve_cascade(&out);
        assert_eq!(visual.opacity, None);

        let nodes_desc = [
            MatchNode { id_sym: sym("r-anchor-desc-boundary"), id_str: "r-anchor-desc-boundary", classes: &cls_a, children: &[1], ..MatchNode::default() },
            MatchNode { children: &[2], ..MatchNode::default() },
            MatchNode { classes: &cls_b, ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes_desc, &[], None, 0, &mut out);
        let (_, visual, _) = index.resolve_cascade(&out);
        assert_eq!(visual.opacity, None);

        // Outer ancestor above anchor has .outer, child of anchor has .b -> must NOT match :has(.outer .b)
        let nodes_outer = [
            MatchNode { classes: &cls_outer, children: &[1], ..MatchNode::default() },
            MatchNode { id_sym: sym("r-outer-boundary"), id_str: "r-outer-boundary", children: &[2], ..MatchNode::default() },
            MatchNode { classes: &cls_b, ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes_outer, &[0], None, 1, &mut out);
        let (_, visual, _) = index.resolve_cascade(&out);
        assert_eq!(visual.opacity, None);
    }

    // 3. Multi-step descendant chain + sibling branch backtracking
    {
        let nodes_ok = [
            MatchNode { id_sym: sym("r-desc-ok"), id_str: "r-desc-ok", children: &[1], ..MatchNode::default() },
            MatchNode { children: &[2], ..MatchNode::default() },
            MatchNode { classes: &cls_a, children: &[3], ..MatchNode::default() },
            MatchNode { children: &[4], ..MatchNode::default() },
            MatchNode { classes: &cls_b, children: &[5], ..MatchNode::default() },
            MatchNode { children: &[6], ..MatchNode::default() },
            MatchNode { classes: &cls_c, ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes_ok, &[], None, 0, &mut out);
        let (_, visual, _) = index.resolve_cascade(&out);
        assert_eq!(visual.opacity, Some(0.3));

        // .a is in first branch, .b -> .c is in second sibling branch -> must NOT match
        let nodes_sibling = [
            MatchNode { id_sym: sym("r-desc-sibling"), id_str: "r-desc-sibling", children: &[1, 3], ..MatchNode::default() },
            MatchNode { classes: &cls_a, children: &[2], ..MatchNode::default() },
            MatchNode { ..MatchNode::default() },
            MatchNode { classes: &cls_b, children: &[4], ..MatchNode::default() },
            MatchNode { classes: &cls_c, ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes_sibling, &[], None, 0, &mut out);
        let (_, visual, _) = index.resolve_cascade(&out);
        assert_eq!(visual.opacity, None);
    }

    // 4. Mixed combinators: (.a .b > .c) and (.a > .b .c)
    {
        let nodes_dc_ok = [
            MatchNode { id_sym: sym("r-mixed-dc-ok"), id_str: "r-mixed-dc-ok", children: &[1], ..MatchNode::default() },
            MatchNode { classes: &cls_a, children: &[2], ..MatchNode::default() },
            MatchNode { children: &[3], ..MatchNode::default() },
            MatchNode { classes: &cls_b, children: &[4], ..MatchNode::default() },
            MatchNode { classes: &cls_c, ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes_dc_ok, &[], None, 0, &mut out);
        assert_eq!(index.resolve_cascade(&out).1.opacity, Some(0.4));

        let nodes_dc_no = [
            MatchNode { id_sym: sym("r-mixed-dc-no"), id_str: "r-mixed-dc-no", children: &[1], ..MatchNode::default() },
            MatchNode { classes: &cls_a, children: &[2], ..MatchNode::default() },
            MatchNode { classes: &cls_b, children: &[3], ..MatchNode::default() },
            MatchNode { children: &[4], ..MatchNode::default() },
            MatchNode { classes: &cls_c, ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes_dc_no, &[], None, 0, &mut out);
        assert_eq!(index.resolve_cascade(&out).1.opacity, None);

        let nodes_cd_ok = [
            MatchNode { id_sym: sym("r-mixed-cd-ok"), id_str: "r-mixed-cd-ok", children: &[1], ..MatchNode::default() },
            MatchNode { classes: &cls_a, children: &[2], ..MatchNode::default() },
            MatchNode { classes: &cls_b, children: &[3], ..MatchNode::default() },
            MatchNode { children: &[4], ..MatchNode::default() },
            MatchNode { classes: &cls_c, ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes_cd_ok, &[], None, 0, &mut out);
        assert_eq!(index.resolve_cascade(&out).1.opacity, Some(0.5));

        let nodes_cd_no = [
            MatchNode { id_sym: sym("r-mixed-cd-no"), id_str: "r-mixed-cd-no", children: &[1], ..MatchNode::default() },
            MatchNode { classes: &cls_a, children: &[2], ..MatchNode::default() },
            MatchNode { children: &[3], ..MatchNode::default() },
            MatchNode { classes: &cls_b, children: &[4], ..MatchNode::default() },
            MatchNode { classes: &cls_c, ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes_cd_no, &[], None, 0, &mut out);
        assert_eq!(index.resolve_cascade(&out).1.opacity, None);
    }

    // 5. Nested :has()
    {
        let nodes_nested_ok = [
            MatchNode { id_sym: sym("r-nested-ok"), id_str: "r-nested-ok", children: &[1], ..MatchNode::default() },
            MatchNode { classes: &cls_group, children: &[2], ..MatchNode::default() },
            MatchNode { classes: &cls_inner, children: &[3], ..MatchNode::default() },
            MatchNode { classes: &cls_leaf, ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes_nested_ok, &[], None, 0, &mut out);
        assert_eq!(index.resolve_cascade(&out).1.opacity, Some(0.6));

        let nodes_nested_no = [
            MatchNode { id_sym: sym("r-nested-no"), id_str: "r-nested-no", children: &[1, 2], ..MatchNode::default() },
            MatchNode { classes: &cls_group, ..MatchNode::default() },
            MatchNode { classes: &cls_inner, children: &[3], ..MatchNode::default() },
            MatchNode { classes: &cls_leaf, ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes_nested_no, &[], None, 0, &mut out);
        assert_eq!(index.resolve_cascade(&out).1.opacity, None);
    }

    // 6. Adjacent combinator inside :has() and empty anchor children
    {
        let nodes_adj = [
            MatchNode { id_sym: sym("r-adj-no"), id_str: "r-adj-no", children: &[1, 2], ..MatchNode::default() },
            MatchNode { classes: &cls_first, ..MatchNode::default() },
            MatchNode { classes: &cls_second, ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes_adj, &[], None, 0, &mut out);
        assert_eq!(index.resolve_cascade(&out).1.opacity, None);

        let nodes_empty = [
            MatchNode { id_sym: sym("r-empty"), id_str: "r-empty", ..MatchNode::default() },
        ];
        index.match_node_in_tree(&nodes_empty, &[], None, 0, &mut out);
        assert_eq!(index.resolve_cascade(&out).1.opacity, None);
    }

    // 7. Deep subtree (> 32 levels) spilling SmallVec safely
    {
        let depth = 64usize;
        let child_slots: Vec<[u32; 1]> = (1..=depth).map(|i| [i as u32]).collect();
        let mut nodes = Vec::with_capacity(depth + 1);
        nodes.push(MatchNode {
            id_sym: sym("r-deep"),
            id_str: "r-deep",
            children: &child_slots[0],
            ..MatchNode::default()
        });
        for i in 1..=depth {
            let classes: &[sunrise_abi::css::SymbolId] = if i == 35 {
                &cls_mid
            } else if i == depth {
                &cls_leaf
            } else {
                &[]
            };
            let children: &[u32] = child_slots.get(i).map_or(&[], <[u32; 1]>::as_slice);
            nodes.push(MatchNode {
                classes,
                children,
                ..MatchNode::default()
            });
        }
        index.match_node_in_tree(&nodes, &[], None, 0, &mut out);
        let (taffy, visual, _) = index.resolve_cascade(&out);
        assert_eq!(visual.opacity, Some(0.9));
        assert_eq!(taffy.width, None);
    }
}

#[test]
fn has_large_subtree_linear_scaling_benchmark() {
    let css = r#"
        #anchor:has(.missing-group > .middle > .item) { opacity: 0.5; }
        #anchor:has(.target-group > .middle > .item) { width: 320px; }
    "#;
    let sheet = compile_stylesheet(css);
    let index = SelectorIndex::build(&sheet);

    let anchor_id = index.lookup_symbol("anchor");
    let cls_group = [index.lookup_symbol("target-group").unwrap()];
    let cls_middle = [index.lookup_symbol("middle").unwrap()];
    let cls_item = [index.lookup_symbol("item").unwrap()];

    let run_bench = |groups: usize, iters: usize| -> std::time::Duration {
        // Tree layout:
        //   0: #anchor -> children = [1, 4, 7, ..., 1 + 3*(groups-1)]
        //   For each g in 0..groups:
        //     base = 1 + 3*g
        //     base:     group node (only the last group has .target-group) -> children = [base + 1]
        //     base + 1: .middle -> children = [base + 2]
        //     base + 2: .item (leaf)
        let root_children: Vec<u32> = (0..groups).map(|g| (1 + 3 * g) as u32).collect();
        let single_children: Vec<[u32; 1]> = (0..groups)
            .flat_map(|g| {
                let base = (1 + 3 * g) as u32;
                [[base + 1], [base + 2]]
            })
            .collect();

        let mut nodes = Vec::with_capacity(1 + 3 * groups);
        nodes.push(MatchNode {
            id_sym: anchor_id,
            id_str: "anchor",
            children: &root_children,
            ..MatchNode::default()
        });
        for g in 0..groups {
            let group_classes: &[sunrise_abi::css::SymbolId] = if g + 1 == groups { &cls_group } else { &[] };
            nodes.push(MatchNode {
                classes: group_classes,
                children: &single_children[2 * g],
                ..MatchNode::default()
            });
            nodes.push(MatchNode {
                classes: &cls_middle,
                children: &single_children[2 * g + 1],
                ..MatchNode::default()
            });
            nodes.push(MatchNode {
                classes: &cls_item,
                ..MatchNode::default()
            });
        }

        let mut out = SmallVec::new();
        // Warmup & correctness check
        index.match_node_in_tree(&nodes, &[], None, 0, &mut out);
        let (taffy, visual, _) = index.resolve_cascade(&out);
        assert_eq!(visual.opacity, None);
        assert_eq!(taffy.width, Some(LengthValue::Px(320.0)));

        let start = Instant::now();
        for _ in 0..iters {
            index.match_node_in_tree(black_box(&nodes), &[], None, 0, &mut out);
            black_box(out.len());
        }
        start.elapsed()
    };

    let iters = 200;
    let small_elapsed = run_bench(400, iters); // 1,200 descendants
    let large_elapsed = run_bench(1600, iters); // 4,800 descendants (4x size)
    let ratio = large_elapsed.as_secs_f64() / small_elapsed.as_secs_f64().max(1e-9);

    eprintln!(
        "has_large_subtree_linear_scaling_benchmark: 1200_desc={small_elapsed:?}, 4800_desc={large_elapsed:?}, ratio={ratio:.2}x (iters={iters})"
    );

    #[cfg(not(debug_assertions))]
    assert!(
        ratio < 8.0,
        "expected roughly linear scaling (<8x for 4x nodes), got {ratio:.2}x (1200={small_elapsed:?}, 4800={large_elapsed:?})"
    );
}




#[test]
fn dark_and_light_colors_and_the_page_font_are_kept_apart() {
    let css = r#":root { --both: #111111; --accent: var(--both); font-family: "Inter", sans-serif; }
        .theme-dark { --background-primary: #222222; }
        .theme-light { --background-primary: #eeeeee; --both: #333333; }"#;
    let sheet = compile_stylesheet(css);
    let light = sheet.light_tokens.as_ref().expect("two modes");
    assert_eq!(sheet.tokens["--background-primary"], "#222222");
    assert_eq!(light["--background-primary"], "#eeeeee");
    assert_eq!((&*sheet.tokens["--accent"], &*light["--accent"]), ("#111111", "#333333"));
    assert_eq!(sheet.root_font.as_deref(), Some(r#""Inter", sans-serif"#));

    let plain = compile_stylesheet(".theme-dark, .theme-light { --background-primary: #444444; }");
    assert!(plain.light_tokens.is_none());
    let merged = merge_stylesheets(&[sheet, plain], "merged");
    let light = merged.light_tokens.expect("one of them has two modes");
    assert_eq!(merged.tokens["--background-primary"], "#444444");
    assert_eq!((&*light["--background-primary"], &*light["--both"]), ("#444444", "#333333"));
}

#[test]
fn what_does_nothing_is_said_with_its_line() {
    let css = r#":root { --a: #111111; --b: var(--a); --c: 1; --ab: #222222; color: red; }
#title-bar { height: 40px; order: 2; width: 10vw; border: 1px solid var(--b); }
#rail:hover { height: 1px; }
#rail #home, .chat { height: 1px; }
#rail { display: none; }
#home { display: flex; padding: 4px calc(100% - 4px); --d: 4px; margin: var(--d); }
[id^="msg-"], .chat { padding-top: 0; transition: all 1s; }
@keyframes spin { from { opacity: 0; } }"#;
    let ast = parse_stylesheet(css);
    let sheet = compile_stylesheet(css);
    let notes: Vec<(usize, String)> = what_does_nothing(&ast, &sheet.tokens)
        .into_iter()
        .map(|note| (note.line, note.message))
        .collect();
    let single = |selector: &str| {
        format!("\"{selector}\" does nothing, only single names like #title-bar work")
    };
    let nothing = |style: &str| format!("\"{style}\" does nothing");
    assert_eq!(
        notes,
        [
            (1, "\"color\" does nothing here, set a color variable instead".to_owned()),
            (2, nothing("order: 2")),
            (2, nothing("width: 10vw")),
            (3, single("#rail:hover")),
            (4, single("#rail #home")),
            (4, single(".chat")),
            (6, nothing("display: flex")),
            (6, nothing("padding: 4px calc(100% - 4px)")),
            (7, single(".chat")),
            (7, nothing("transition: all 1s")),
            (8, "Animations do not work yet".to_owned()),
        ]
    );
    let names: Vec<&str> = page_variables(&ast).iter().map(|decl| decl.name.as_str()).collect();
    assert_eq!(names, ["--a", "--b", "--c", "--ab"]);
    let used: Vec<&str> =
        names.into_iter().filter(|name| is_variable_used(&ast, name)).collect();
    assert_eq!(used, ["--a", "--b"]);
}
