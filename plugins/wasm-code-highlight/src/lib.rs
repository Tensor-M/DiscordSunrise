pub mod json;
pub mod lexer;
pub mod render;

use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

pub use json::{spans_to_json, transform_payload_json, ui_op_to_json};
pub use lexer::{extract_fenced_blocks, tokenize, FencedBlock, Language, Token, TokenType};
pub use render::{
    build_highlight_tree, highlight_spans, token_class, token_rgba, ColorValue, ColoredSpan, Edges,
    FlexDir, PaletteName, StyleProps, UiNode, UiOp, WidgetType,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub ok: bool,
    pub reply_text: Option<String>,
    pub send_content: Option<String>,
}

static STARTED: AtomicBool = AtomicBool::new(false);
static SHOW_LINE_NUMBERS: AtomicBool = AtomicBool::new(true);
static PALETTE_ID: AtomicU8 = AtomicU8::new(0);

fn current_palette() -> PaletteName {
    match PALETTE_ID.load(Ordering::Relaxed) {
        1 => PaletteName::Gruvbox,
        2 => PaletteName::Monokai,
        _ => PaletteName::Midnight,
    }
}

pub fn describe() -> PluginInfo {
    PluginInfo {
        id: "code-highlight".to_owned(),
        name: "Code Highlight".to_owned(),
        version: "0.1.0".to_owned(),
        description: "Highlights fenced code blocks for Rust, JS/TS, JSON, Python, CSS, and Bash into colored UiNode spans."
            .to_owned(),
    }
}

pub fn on_start() -> Result<(), String> {
    STARTED.store(true, Ordering::Relaxed);
    Ok(())
}

pub fn on_stop() {
    STARTED.store(false, Ordering::Relaxed);
}

pub fn is_started() -> bool {
    STARTED.load(Ordering::Relaxed)
}

pub fn on_setting_change(key: &str, value_json: &str) -> Result<(), String> {
    match key {
        "showLineNumbers" => {
            let trimmed = value_json.trim();
            if trimmed == "true" {
                SHOW_LINE_NUMBERS.store(true, Ordering::Relaxed);
                Ok(())
            } else if trimmed == "false" {
                SHOW_LINE_NUMBERS.store(false, Ordering::Relaxed);
                Ok(())
            } else {
                Err("expected boolean JSON".to_owned())
            }
        }
        "palette" => {
            let cleaned = value_json.trim().trim_matches('"').to_ascii_lowercase();
            let id = match cleaned.as_str() {
                "midnight" => 0,
                "gruvbox" => 1,
                "monokai" => 2,
                _ => return Err("unknown palette".to_owned()),
            };
            PALETTE_ID.store(id, Ordering::Relaxed);
            Ok(())
        }
        _ => Err(format!("unknown setting: {key}")),
    }
}

pub fn transform_code_block(language: &str, code: &str) -> Option<String> {
    if code.is_empty() {
        return None;
    }
    let palette = current_palette();
    let show_lines = SHOW_LINE_NUMBERS.load(Ordering::Relaxed);
    let spans = highlight_spans(language, code, palette);
    let op = build_highlight_tree(language, code, palette, show_lines, 1);
    Some(transform_payload_json(language, code, &spans, &op))
}

pub fn highlight_markdown(markdown: &str) -> Vec<(FencedBlock, UiOp)> {
    let palette = current_palette();
    let show_lines = SHOW_LINE_NUMBERS.load(Ordering::Relaxed);
    let mut next_id = 1u32;
    extract_fenced_blocks(markdown)
        .into_iter()
        .map(|block| {
            let op = build_highlight_tree(&block.language, &block.code, palette, show_lines, next_id);
            let UiOp::ReplaceTree { ref nodes, .. } = op;
            next_id = next_id.saturating_add(nodes.len() as u32 + 1);
            (block, op)
        })
        .collect()
}

pub fn commands_json() -> String {
    let languages = [
        Language::Rust,
        Language::JavaScript,
        Language::TypeScript,
        Language::Json,
        Language::Python,
        Language::Css,
        Language::Bash,
    ];
    let choices = languages.map(|language| {
        let name = language.display_name();
        json!({ "name": name, "value": name.to_ascii_lowercase() })
    });
    json!([{
        "name": "highlight",
        "description": "Highlight code",
        "options": [
            {
                "name": "code",
                "description": "Code, or text with code blocks",
                "option_type": "String",
                "required": true,
            },
            {
                "name": "language",
                "description": "Language of code outside a code block",
                "option_type": "String",
                "required": false,
                "choices": choices,
            },
        ],
    }])
    .to_string()
}

pub fn on_command(command_name: &str, args_json: &str) -> CommandResult {
    let failed = |message: String| CommandResult {
        ok: false,
        reply_text: Some(message),
        send_content: None,
    };
    if command_name != "highlight" {
        return failed(format!("unknown command: {command_name}"));
    }
    let args: Value = match serde_json::from_str(args_json) {
        Ok(args) => args,
        Err(err) => return failed(format!("bad options: {err}")),
    };
    let code = args["code"].as_str().unwrap_or_default();
    let mut blocks = extract_fenced_blocks(code);
    if blocks.is_empty() {
        let Some(language) = args["language"].as_str() else {
            return failed("Choose a language or use a code block".to_owned());
        };
        blocks.push(FencedBlock {
            language: language.to_owned(),
            code: code.to_owned(),
            start_byte: 0,
            end_byte: code.len(),
        });
    }
    let summary = blocks
        .iter()
        .map(|b| format!("{}: {} chars", Language::from_tag(&b.language).display_name(), b.code.len()))
        .collect::<Vec<_>>()
        .join(", ");
    CommandResult {
        ok: true,
        reply_text: Some(format!("highlighted {} block(s) ({summary})", blocks.len())),
        send_content: None,
    }
}

#[no_mangle]
pub extern "C" fn sunrise_alloc(len: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(len);
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

#[no_mangle]
pub unsafe extern "C" fn sunrise_dealloc(ptr: *mut u8, len: usize) {
    if !ptr.is_null() {
        drop(Vec::from_raw_parts(ptr, 0, len));
    }
}

#[no_mangle]
pub extern "C" fn sunrise_on_start() -> u32 {
    if on_start().is_ok() { 0 } else { 1 }
}

#[no_mangle]
pub extern "C" fn sunrise_on_stop() {
    on_stop();
}

#[no_mangle]
pub extern "C" fn sunrise_describe() -> u64 {
    let info = describe();
    let mut out = String::from("{\"id\":");
    json::push_escaped_str(&mut out, &info.id);
    out.push_str(",\"name\":");
    json::push_escaped_str(&mut out, &info.name);
    out.push_str(",\"version\":");
    json::push_escaped_str(&mut out, &info.version);
    out.push_str(",\"description\":");
    json::push_escaped_str(&mut out, &info.description);
    out.push('}');
    pack_string(out)
}

#[no_mangle]
pub unsafe extern "C" fn sunrise_transform_code_block(
    lang_ptr: *const u8,
    lang_len: usize,
    code_ptr: *const u8,
    code_len: usize,
) -> u64 {
    if lang_ptr.is_null() || code_ptr.is_null() {
        return 0;
    }
    let lang = std::str::from_utf8(std::slice::from_raw_parts(lang_ptr, lang_len)).unwrap_or("");
    let code = std::str::from_utf8(std::slice::from_raw_parts(code_ptr, code_len)).unwrap_or("");
    match transform_code_block(lang, code) {
        Some(json_str) => pack_string(json_str),
        None => 0,
    }
}

#[no_mangle]
pub unsafe extern "C" fn sunrise_on_setting_change(
    key_ptr: *const u8,
    key_len: usize,
    val_ptr: *const u8,
    val_len: usize,
) -> u32 {
    if key_ptr.is_null() || val_ptr.is_null() {
        return 1;
    }
    let key = std::str::from_utf8(std::slice::from_raw_parts(key_ptr, key_len)).unwrap_or("");
    let val = std::str::from_utf8(std::slice::from_raw_parts(val_ptr, val_len)).unwrap_or("");
    if on_setting_change(key, val).is_ok() { 0 } else { 1 }
}

#[no_mangle]
pub extern "C" fn sunrise_commands() -> u64 {
    pack_string(commands_json())
}

#[no_mangle]
pub unsafe extern "C" fn sunrise_on_command(
    name_ptr: *const u8,
    name_len: usize,
    args_ptr: *const u8,
    args_len: usize,
    _channel_id: u64,
    _guild_id: u64,
) -> u64 {
    if name_ptr.is_null() || args_ptr.is_null() {
        return 0;
    }
    let name = std::str::from_utf8(std::slice::from_raw_parts(name_ptr, name_len)).unwrap_or("");
    let args = std::str::from_utf8(std::slice::from_raw_parts(args_ptr, args_len)).unwrap_or("");
    let result = on_command(name, args);
    pack_string(
        json!({
            "ok": result.ok,
            "reply_text": result.reply_text,
            "send_content": result.send_content,
        })
        .to_string(),
    )
}

fn pack_string(value: String) -> u64 {
    let mut bytes = value.into_bytes().into_boxed_slice();
    let len = bytes.len() as u64;
    let ptr = bytes.as_mut_ptr() as u64;
    std::mem::forget(bytes);
    (ptr << 32) | len
}
