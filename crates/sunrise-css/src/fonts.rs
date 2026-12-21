use std::error::Error;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

use sunrise_abi::css::FontFaceSpec;
use ttf_parser::{Face, name_id};

use crate::error::CssError;

pub const MAX_DECOMPRESSED_FONT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontFormat {
    Ttf,
    Otf,
    Woff1,
    Woff2,
}

pub fn detect_font_format(bytes: &[u8]) -> Option<FontFormat> {
    if bytes.len() < 4 {
        return None;
    }
    match &bytes[0..4] {
        b"wOFF" => Some(FontFormat::Woff1),
        b"wOF2" => Some(FontFormat::Woff2),
        b"OTTO" => Some(FontFormat::Otf),
        b"\x00\x01\x00\x00" | b"true" | b"typ1" => Some(FontFormat::Ttf),
        _ => None,
    }
}

pub fn decode_font_to_sfnt(bytes: &[u8]) -> Result<(FontFormat, Vec<u8>), CssError> {
    let format = detect_font_format(bytes)
        .ok_or_else(|| CssError::FontDecode("unrecognized font magic header".to_owned()))?;

    let sfnt = match format {
        FontFormat::Woff1 => {
            if bytes.len() < 44 {
                return Err(CssError::FontDecode("truncated WOFF1 header".to_owned()));
            }
            let declared_size = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as usize;
            if declared_size == 0 || declared_size > MAX_DECOMPRESSED_FONT_BYTES {
                return Err(CssError::FontDecode(format!("invalid WOFF1 totalSfntSize: {declared_size}")));
            }
            wuff::decompress_woff1(bytes)
                .map_err(|e| CssError::FontDecode(format!("WOFF1 decode failed: {e}")))?
        }
        FontFormat::Woff2 => {
            if bytes.len() < 48 {
                return Err(CssError::FontDecode("truncated WOFF2 header".to_owned()));
            }
            let declared_size = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as usize;
            if declared_size == 0 || declared_size > MAX_DECOMPRESSED_FONT_BYTES {
                return Err(CssError::FontDecode(format!("invalid WOFF2 totalSfntSize: {declared_size}")));
            }
            wuff::decompress_woff2_with_custom_brotli(bytes, &mut decompress_brotli_bounded)
                .map_err(|e| CssError::FontDecode(format!("WOFF2 decode failed: {e}")))?
        }
        FontFormat::Ttf | FontFormat::Otf => {
            if bytes.len() > MAX_DECOMPRESSED_FONT_BYTES {
                return Err(CssError::FontDecode("font exceeds maximum size".to_owned()));
            }
            bytes.to_vec()
        }
    };

    if sfnt.len() > MAX_DECOMPRESSED_FONT_BYTES {
        return Err(CssError::FontDecode("decoded SFNT exceeds maximum size".to_owned()));
    }

    let face = Face::parse(&sfnt, 0)
        .map_err(|e| CssError::FontDecode(format!("invalid SFNT structure: {e}")))?;
    if face.number_of_glyphs() == 0 {
        return Err(CssError::FontDecode("decoded font contains zero glyphs".to_owned()));
    }

    Ok((format, sfnt))
}

pub fn decode_font_spec(
    bytes: &[u8],
    family_hint: Option<&str>,
    weight_hint: Option<u16>,
    italic_hint: Option<bool>,
) -> Result<FontFaceSpec, CssError> {
    let (_format, sfnt) = decode_font_to_sfnt(bytes)?;
    let face = Face::parse(&sfnt, 0)
        .map_err(|e| CssError::FontDecode(format!("invalid SFNT structure: {e}")))?;

    let extracted_family = face
        .names()
        .into_iter()
        .find(|n| n.name_id == name_id::TYPOGRAPHIC_FAMILY || n.name_id == name_id::FAMILY)
        .and_then(|n| n.to_string());

    let family = family_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(extracted_family)
        .unwrap_or_else(|| "SunriseCustomFont".to_owned());

    let weight = weight_hint.unwrap_or_else(|| face.weight().to_number());
    let italic = italic_hint.unwrap_or_else(|| face.is_italic() || face.is_oblique());

    Ok(FontFaceSpec {
        family,
        ttf_bytes: Arc::from(sfnt),
        weight,
        italic,
    })
}

pub fn load_font_src(
    src: &str,
    base_dir: Option<&Path>,
    family_hint: Option<&str>,
    weight_hint: Option<u16>,
    italic_hint: Option<bool>,
) -> Result<FontFaceSpec, CssError> {
    let trimmed = src.trim();
    if trimmed.len() >= 5 && trimmed[..5].eq_ignore_ascii_case("data:") {
        let bytes = decode_data_uri(trimmed)?;
        return decode_font_spec(&bytes, family_hint, weight_hint, italic_hint);
    }

    let path = if Path::new(trimmed).is_absolute() {
        Path::new(trimmed).to_path_buf()
    } else if let Some(dir) = base_dir {
        dir.join(trimmed)
    } else {
        Path::new(trimmed).to_path_buf()
    };

    let bytes = fs::read(&path)
        .map_err(|e| CssError::Io(format!("failed to read font '{}': {e}", path.display())))?;
    decode_font_spec(&bytes, family_hint, weight_hint, italic_hint)
}

pub fn decode_data_uri(uri: &str) -> Result<Vec<u8>, CssError> {
    let rest = uri
        .get(5..)
        .ok_or_else(|| CssError::FontDecode("invalid data URI".to_owned()))?;
    let (meta, payload) = rest
        .split_once(',')
        .ok_or_else(|| CssError::FontDecode("data URI missing comma delimiter".to_owned()))?;

    let is_base64 = meta
        .split(';')
        .any(|part| part.trim().eq_ignore_ascii_case("base64"));

    if is_base64 {
        decode_base64(payload)
    } else {
        decode_percent(payload)
    }
}

fn decode_base64(input: &str) -> Result<Vec<u8>, CssError> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = [0u8; 4];
    let mut count = 0usize;
    let mut pad = 0usize;

    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                pad += 1;
                0
            }
            _ => {
                return Err(CssError::FontDecode(format!("invalid base64 byte: 0x{b:02x}")));
            }
        };
        buf[count] = val;
        count += 1;
        if count == 4 {
            out.push((buf[0] << 2) | (buf[1] >> 4));
            if pad < 2 {
                out.push((buf[1] << 4) | (buf[2] >> 2));
            }
            if pad == 0 {
                out.push((buf[2] << 6) | buf[3]);
            }
            count = 0;
            pad = 0;
        }
    }

    if count == 2 {
        out.push((buf[0] << 2) | (buf[1] >> 4));
    } else if count == 3 {
        out.push((buf[0] << 2) | (buf[1] >> 4));
        out.push((buf[1] << 4) | (buf[2] >> 2));
    } else if count == 1 {
        return Err(CssError::FontDecode("truncated base64 sequence".to_owned()));
    }

    Ok(out)
}

fn decode_percent(input: &str) -> Result<Vec<u8>, CssError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = hex_nibble(bytes[i + 1])
                .ok_or_else(|| CssError::FontDecode("invalid percent escape".to_owned()))?;
            let lo = hex_nibble(bytes[i + 2])
                .ok_or_else(|| CssError::FontDecode("invalid percent escape".to_owned()))?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(out)
}

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

struct BoundedWriter {
    buf: Vec<u8>,
    limit: usize,
}

impl Write for BoundedWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.buf.len().saturating_add(data.len()) > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "decompressed font exceeds byte limit",
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn decompress_brotli_bounded(
    compressed: &[u8],
    size_hint: usize,
) -> Result<Vec<u8>, Box<dyn Error>> {
    if size_hint > MAX_DECOMPRESSED_FONT_BYTES {
        return Err(Box::new(io::Error::new(
            io::ErrorKind::InvalidData,
            "declared WOFF2 stream exceeds byte limit",
        )));
    }
    let mut writer = BoundedWriter {
        buf: Vec::with_capacity(size_hint.min(MAX_DECOMPRESSED_FONT_BYTES)),
        limit: MAX_DECOMPRESSED_FONT_BYTES,
    };
    let mut reader = compressed;
    brotli::BrotliDecompress(&mut reader, &mut writer)?;
    Ok(writer.buf)
}
