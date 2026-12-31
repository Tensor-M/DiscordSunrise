//! Wall-clock benchmark for `Bindings::places_for`, `DiscordColors::paint`, and
//! `Painter::copy_for` using realistic 753-slot, 4-theme palettes and 34 CSS
//! variables matching built-in themes.
//!
//! Run explicitly with:
//! `cargo bench -p sunrise-gpui --bench theme_colors_bench`

use std::alloc::Layout;
use std::collections::HashMap;
use std::ffi::c_void;
use std::hint::black_box;
use std::sync::OnceLock;
use std::time::Instant;

use sunrise_gpui::theme_colors::{ThemeBenchHarness, ThemeColors};

const SLOT_COUNT: usize = 753;
const COLOR_SIZE: usize = 4;
const PALETTE_SIZE: usize = SLOT_COUNT * COLOR_SIZE;
const THEME_HEADER: usize = 0x60;
const THEME_SIZE: usize = THEME_HEADER + PALETTE_SIZE;
const THEME_COUNT: usize = 4;
const ARC_HEADER: usize = 0x10;

const MIDNIGHT_CSS: &str = r#"
:root {
  --background-primary: #0e1322;
  --background-secondary: #0b101c;
  --background-secondary-alt: #0a0e19;
  --background-tertiary: #070a12;
  --background-floating: #161c30;
  --background-accent: #1f2946;
  --background-modifier-hover: rgba(136, 172, 255, 0.1);
  --background-modifier-active: rgba(136, 172, 255, 0.18);
  --background-modifier-selected: rgba(110, 150, 255, 0.24);
  --background-modifier-accent: rgba(160, 190, 255, 0.14);
  --input-background: #0f1423;
  --channeltextarea-background: #141a2c;
  --modal-background: #10162a;
  --text-normal: #eef2ff;
  --text-muted: #98a8cc;
  --text-link: #7cc4ff;
  --header-primary: #f8faff;
  --header-secondary: #b4c2e0;
  --channels-default: #a2b2d4;
  --text-positive: #5ce6a0;
  --text-warning: #ffd166;
  --text-danger: #ff6b81;
  --brand-500: #7aa2f7;
  --brand-560: #8fb4ff;
  --brand-600: #5f89e6;
  --interactive-normal: #bac8e8;
  --interactive-hover: #f0f4ff;
  --interactive-active: #ffffff;
  --interactive-muted: #5b6a8c;
  --status-positive: #41d18a;
  --status-warning: #ffd166;
  --status-danger: #f7768e;
  --scrollbar-thin-thumb: #2c3a5c;
  --scrollbar-auto-thumb: #2c3a5c;
}
"#;

const NAMED_TOKENS: [&str; 42] = [
    "background-base-lower",
    "background-base-low",
    "background-secondary-alt",
    "background-base-lowest",
    "background-surface-high",
    "background-accent",
    "interactive-background-hover",
    "message-background-hover",
    "interactive-background-active",
    "interactive-background-selected",
    "border-subtle",
    "input-background-default",
    "channeltextarea-background",
    "modal-background",
    "modal-footer-background",
    "text-default",
    "text-muted",
    "text-link",
    "text-strong",
    "text-subtle",
    "channels-default",
    "channel-icon",
    "text-feedback-positive",
    "text-feedback-warning",
    "text-feedback-critical",
    "control-primary-background-default",
    "control-primary-text-default",
    "control-primary-icon-default",
    "control-primary-background-hover",
    "control-primary-text-hover",
    "control-primary-icon-hover",
    "control-primary-background-active",
    "control-primary-text-active",
    "control-primary-icon-active",
    "badge-primary-background",
    "badge-primary-text",
    "background-brand",
    "interactive-text-default",
    "interactive-icon-default",
    "interactive-text-hover",
    "interactive-icon-hover",
    "status-positive",
];

fn token_map() -> &'static HashMap<&'static [u8], usize> {
    static MAP: OnceLock<HashMap<&'static [u8], usize>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = HashMap::with_capacity(NAMED_TOKENS.len());
        for (idx, name) in NAMED_TOKENS.iter().enumerate() {
            map.insert(name.as_bytes(), idx);
        }
        map
    })
}

fn built_in_themes() -> &'static Vec<u32> {
    static THEMES: OnceLock<Vec<u32>> = OnceLock::new();
    THEMES.get_or_init(|| {
        // 4 built-in themes: Light, Dark, Darker, Midnight
        let chat_bgs: [u32; THEME_COUNT] = [0xfbfb_fbff, 0x3133_38ff, 0x1a1a_1eff, 0x0b0b_0eff];
        let low_bgs: [u32; THEME_COUNT] = [0xf3f3_f4ff, 0x2b2d_31ff, 0x1414_17ff, 0x0808_0aff];
        let lowest_bgs: [u32; THEME_COUNT] = [0xe8e8_eaff, 0x1e1f_22ff, 0x0c0c_0eff, 0x0505_07ff];
        let high_bgs: [u32; THEME_COUNT] = [0xffff_ffff, 0x383a_40ff, 0x2424_29ff, 0x1414_18ff];
        let texts: [u32; THEME_COUNT] = [0x2e2e_34ff, 0xdbde_e1ff, 0xefef_f1ff, 0xf2f3_f5ff];
        let muted: [u32; THEME_COUNT] = [0x5c5e_66ff, 0x949b_a4ff, 0x9697_9eff, 0x8e92_97ff];
        let brand: [u32; THEME_COUNT] = [0x5865_f2ff, 0x5865_f2ff, 0x5865_f2ff, 0x5865_f2ff];
        let green: [u32; THEME_COUNT] = [0x23a5_5aff, 0x23a5_5aff, 0x23a5_5aff, 0x23a5_5aff];

        let mut all = Vec::with_capacity(THEME_COUNT * (THEME_SIZE / 4));
        for t in 0..THEME_COUNT {
            all.extend_from_slice(&[0u32; THEME_HEADER / 4]);
            for slot in 0..SLOT_COUNT {
                let color = match slot {
                    0 => chat_bgs[t],
                    1 | 2 => low_bgs[t],
                    3 => lowest_bgs[t],
                    4 | 5 => high_bgs[t],
                    6..=10 => (0x9797_9f00) | (0x1f + (t as u32) * 0x08),
                    11..=14 => low_bgs[t],
                    15 | 18 | 19 => texts[t],
                    16 | 20 | 21 => muted[t],
                    17 => 0x00a8_fcff,
                    22..=24 => green[t],
                    25 | 28 | 31 | 34 | 36 => brand[t],
                    26 | 27 | 29 | 30 | 32 | 33 | 35 => 0xffff_ffff,
                    37..=40 => texts[t],
                    41 => green[t],
                    _ => match slot % 10 {
                        // Followers of chat/low/lowest/high backgrounds
                        0 => chat_bgs[t],
                        1 => low_bgs[t],
                        2 => brand[t],
                        // Translucent tints of brand & green
                        3 => (brand[t] & 0xffff_ff00) | 0x29,
                        4 => (green[t] & 0xffff_ff00) | 0x33,
                        // Distinct background shades (gray)
                        5 => {
                            let base_l = if t == 0 {
                                0xd8u32 + ((slot as u32 * 3) % 36)
                            } else {
                                0x0cu32 + ((slot as u32 * 5) % 44)
                            };
                            (base_l << 24) | (base_l << 16) | (base_l << 8) | 0xff
                        }
                        // Distinct text shades (gray)
                        6 => {
                            let base_l = if t == 0 {
                                0x20u32 + ((slot as u32 * 7) % 60)
                            } else {
                                0xb0u32 + ((slot as u32 * 7) % 72)
                            };
                            (base_l << 24) | (base_l << 16) | (base_l << 8) | 0xff
                        }
                        // Translucent gray borders
                        7 => 0x8080_8824,
                        // Accent colors
                        8 => {
                            let r = (0x40 + ((slot * 17) % 180)) as u32;
                            let g = (0x30 + ((slot * 29) % 180)) as u32;
                            let b = (0x50 + ((slot * 43) % 180)) as u32;
                            (r << 24) | (g << 16) | (b << 8) | 0xff
                        }
                        _ => high_bgs[t],
                    },
                };
                all.push(color);
            }
        }
        all
    })
}

unsafe extern "C" fn get_token(palette: *const c_void, name: *const u8, len: usize) -> *const u32 {
    let name = unsafe { std::slice::from_raw_parts(name, len) };
    match token_map().get(name) {
        Some(&slot) => unsafe { palette.cast::<u32>().add(slot) },
        None => std::ptr::null(),
    }
}

unsafe extern "C" fn built_in(which: u8) -> *const u8 {
    let base = built_in_themes().as_ptr() as usize;
    (base + usize::from(which) * THEME_SIZE) as *const u8
}

unsafe extern "C" fn alloc(size: usize, align: usize) -> *mut u8 {
    unsafe { std::alloc::alloc(Layout::from_size_align(size, align).unwrap()) }
}

unsafe extern "C" fn dealloc(at: *mut u8, size: usize, align: usize) {
    unsafe { std::alloc::dealloc(at, Layout::from_size_align(size, align).unwrap()) }
}

unsafe extern "C" fn noop_theme(_: *mut u8) -> *mut u8 {
    std::ptr::null_mut()
}
unsafe extern "C" fn noop_setter(_: *mut c_void, _: *const f32) {}
unsafe extern "C" fn noop_finish(_: *mut c_void) {}
unsafe extern "C" fn noop_drop(_: *const c_void) {}

fn median_us(samples: &mut [f64]) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    samples[samples.len() / 2]
}

fn main() {
    let sheet = sunrise_css::compile_stylesheet(MIDNIGHT_CSS);
    let theme_colors = ThemeColors::of(&sheet);
    assert_eq!(theme_colors.dark.len(), 34, "expected 34 CSS variables");

    let mut harness = ThemeBenchHarness::new(
        PALETTE_SIZE,
        THEME_HEADER,
        THEME_SIZE,
        THEME_COUNT,
        get_token,
        built_in,
        alloc,
        dealloc,
        noop_theme,
        noop_setter,
        noop_finish,
        noop_drop,
    );

    let discord = harness.discord_colors().expect("discord colors");
    let set = harness.places_for(&theme_colors.dark);
    assert!(!set.is_empty());

    // 1. Benchmark Bindings::places_for
    const PLACES_ITERS: usize = 200;
    const PLACES_BATCH: usize = 50;
    let mut places_samples = Vec::with_capacity(PLACES_ITERS);
    for _ in 0..10 {
        let _ = black_box(harness.places_for(black_box(&theme_colors.dark)));
    }
    for _ in 0..PLACES_ITERS {
        let start = Instant::now();
        for _ in 0..PLACES_BATCH {
            let _ = black_box(harness.places_for(black_box(&theme_colors.dark)));
        }
        places_samples.push(start.elapsed().as_secs_f64() * 1_000_000.0 / PLACES_BATCH as f64);
    }

    // 2. Benchmark DiscordColors::paint (753 slots, 4 themes)
    const PAINT_ITERS: usize = 100;
    const PAINT_BATCH: usize = 20;
    let original_dark = discord.themes[2].clone();
    let mut paint_samples = Vec::with_capacity(PAINT_ITERS);
    for _ in 0..5 {
        let _ = black_box(discord.paint(black_box(&original_dark), black_box(&set)));
    }
    for _ in 0..PAINT_ITERS {
        let start = Instant::now();
        for _ in 0..PAINT_BATCH {
            let _ = black_box(discord.paint(black_box(&original_dark), black_box(&set)));
        }
        paint_samples.push(start.elapsed().as_secs_f64() * 1_000_000.0 / PAINT_BATCH as f64);
    }

    // 3. Benchmark Painter::copy_for (cache hit on 8th cached copy, pointer hit, and cache miss)
    harness.set_colors(theme_colors.clone());
    let mut raw_palettes: Vec<Vec<u32>> = (0..8)
        .map(|i| {
            let base = (built_in_themes().as_ptr() as usize
                + (i % THEME_COUNT) * THEME_SIZE
                + THEME_HEADER) as *const u32;
            let mut copy = unsafe { std::slice::from_raw_parts(base, SLOT_COUNT) }.to_vec();
            // Slightly vary one slot so all 8 palettes are distinct in cache
            copy[SLOT_COUNT - 1] = copy[SLOT_COUNT - 1].wrapping_add(i as u32 + 1);
            copy
        })
        .collect();
    let mut cached_arcs = Vec::with_capacity(8);
    for palette in &raw_palettes {
        let arc = unsafe { harness.copy_for(palette.as_ptr().cast()) }.expect("cache fill");
        cached_arcs.push(arc);
    }
    // Clone the oldest entry's bytes into a separate buffer so it triggers a content-match hit
    // against all 8 entries (worst-case scan).
    let content_hit_buf = raw_palettes[0].clone();
    let ptr_hit_colors = (cached_arcs[7] + ARC_HEADER) as *const u8;

    const HIT_ITERS: usize = 200;
    const HIT_BATCH: usize = 200;
    let mut content_hit_samples = Vec::with_capacity(HIT_ITERS);
    let mut ptr_hit_samples = Vec::with_capacity(HIT_ITERS);
    for _ in 0..HIT_ITERS {
        // Re-seed order by touching entries 1..8 so content_hit_buf stays at index 0
        for palette in &raw_palettes[1..] {
            let _ = unsafe { harness.copy_for(palette.as_ptr().cast()) };
        }
        let start = Instant::now();
        for _ in 0..HIT_BATCH {
            let _ =
                black_box(unsafe { harness.copy_for(black_box(content_hit_buf.as_ptr().cast())) });
        }
        content_hit_samples.push(start.elapsed().as_secs_f64() * 1_000_000.0 / HIT_BATCH as f64);

        let start = Instant::now();
        for _ in 0..HIT_BATCH {
            let _ = black_box(unsafe { harness.copy_for(black_box(ptr_hit_colors)) });
        }
        ptr_hit_samples.push(start.elapsed().as_secs_f64() * 1_000_000.0 / HIT_BATCH as f64);
    }

    // Cache miss benchmark (clear cache each time)
    const MISS_ITERS: usize = 50;
    let mut miss_samples = Vec::with_capacity(MISS_ITERS);
    for i in 0..MISS_ITERS {
        harness.forget_copies();
        raw_palettes[0][SLOT_COUNT - 2] = 0x1111_11ffu32.wrapping_add(i as u32);
        let start = Instant::now();
        let _ = black_box(unsafe { harness.copy_for(black_box(raw_palettes[0].as_ptr().cast())) });
        miss_samples.push(start.elapsed().as_secs_f64() * 1_000_000.0);
    }

    eprintln!(
        "theme_colors_bench (753 slots, 4 themes, 34 CSS vars):\n  \
         places_for:              median {:8.2} us\n  \
         DiscordColors::paint:    median {:8.2} us\n  \
         Painter::copy_for (hit): median {:8.2} us (content) / {:6.2} us (ptr)\n  \
         Painter::copy_for (miss):median {:8.2} us",
        median_us(&mut places_samples),
        median_us(&mut paint_samples),
        median_us(&mut content_hit_samples),
        median_us(&mut ptr_hit_samples),
        median_us(&mut miss_samples),
    );
}
