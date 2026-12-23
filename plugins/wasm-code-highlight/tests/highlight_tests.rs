use sunrise_wasm_code_highlight::{
    build_highlight_tree, describe, extract_fenced_blocks, highlight_markdown, highlight_spans,
    on_command, on_setting_change, on_start, on_stop, tokenize, transform_code_block, Language,
    PaletteName, TokenType, UiOp, WidgetType,
};

#[test]
fn highlights_rust_tokens_and_raw_strings() {
    let code = "pub fn main() {\n    let s = r#\"hi\"#;\n    println!(\"{}\", 42);\n}";
    let tokens = tokenize(Language::Rust, code);
    assert!(tokens.iter().any(|t| t.token_type == TokenType::Keyword && t.text == "pub"));
    assert!(tokens.iter().any(|t| t.token_type == TokenType::Keyword && t.text == "fn"));
    assert!(tokens.iter().any(|t| t.token_type == TokenType::Function && t.text == "main"));
    assert!(tokens.iter().any(|t| t.token_type == TokenType::StringLit && t.text == "r#\"hi\"#"));
    assert!(tokens.iter().any(|t| t.token_type == TokenType::Macro && t.text == "println!"));
    assert!(tokens.iter().any(|t| t.token_type == TokenType::NumberLit && t.text == "42"));
}

#[test]
fn highlights_ts_js_json_python_css_bash() {
    let ts = tokenize(Language::TypeScript, "export interface User { id: string; ok: boolean; }");
    assert!(ts.iter().any(|t| t.token_type == TokenType::Keyword && t.text == "interface"));
    assert!(ts.iter().any(|t| t.token_type == TokenType::TypeName && t.text == "User"));
    assert!(ts.iter().any(|t| t.token_type == TokenType::TypeName && t.text == "string"));

    let js = tokenize(Language::JavaScript, "const x = fetch('/api');");
    assert!(js.iter().any(|t| t.token_type == TokenType::Keyword && t.text == "const"));
    assert!(js.iter().any(|t| t.token_type == TokenType::Function && t.text == "fetch"));

    let json = tokenize(Language::Json, "{\"count\": -12, \"active\": true}");
    assert!(json.iter().any(|t| t.token_type == TokenType::Property && t.text == "\"count\""));
    assert!(json.iter().any(|t| t.token_type == TokenType::NumberLit && t.text == "-12"));
    assert!(json.iter().any(|t| t.token_type == TokenType::Boolean && t.text == "true"));

    let py = tokenize(Language::Python, "@cache\ndef run(name: str):\n    return f\"hi {name}\"");
    assert!(py.iter().any(|t| t.token_type == TokenType::Attribute && t.text == "@cache"));
    assert!(py.iter().any(|t| t.token_type == TokenType::Keyword && t.text == "def"));
    assert!(py.iter().any(|t| t.token_type == TokenType::StringLit && t.text.starts_with("f\"")));

    let css = tokenize(Language::Css, "view(chat) { color: #5865f2; gap: 8px; --bg: var(--x); }");
    assert!(css.iter().any(|t| t.token_type == TokenType::NumberLit && t.text == "#5865f2"));
    assert!(css.iter().any(|t| t.token_type == TokenType::NumberLit && t.text == "8px"));
    assert!(css.iter().any(|t| t.token_type == TokenType::Variable && t.text == "--bg"));
    assert!(css.iter().any(|t| t.token_type == TokenType::Function && t.text == "var"));

    let sh = tokenize(Language::Bash, "export PATH=\"$HOME/bin\"\ncargo test --release");
    assert!(sh.iter().any(|t| t.token_type == TokenType::Keyword && t.text == "export"));
    assert!(sh.iter().any(|t| t.token_type == TokenType::Flag && t.text == "--release"));
    assert!(sh.iter().any(|t| t.token_type == TokenType::Function && t.text == "cargo"));
}

#[test]
fn extracts_fenced_blocks_and_emits_ui_nodes() {
    let md = "intro\n```rust\nlet x = 1;\n```\ntext\n```json\n{\"ok\":true}\n```";
    let blocks = extract_fenced_blocks(md);
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].language, "rust");
    assert_eq!(blocks[1].language, "json");

    let rendered = highlight_markdown(md);
    assert_eq!(rendered.len(), 2);
    let UiOp::ReplaceTree { root, nodes } = &rendered[0].1;
    assert!(root.is_some());
    assert!(nodes.iter().any(|n| matches!(&n.widget_type, WidgetType::CodeBlock { language, .. } if language == "rust")));
    assert!(nodes.iter().any(|n| matches!(&n.widget_type, WidgetType::Text(t) if t == "let")));
    assert!(nodes.iter().any(|n| matches!(&n.widget_type, WidgetType::Badge(t) if t == "Rust")));
}

#[test]
fn lifecycle_settings_and_json_contract() {
    assert_eq!(describe().id, "code-highlight");
    assert!(on_start().is_ok());
    assert!(on_setting_change("palette", "\"gruvbox\"").is_ok());
    assert!(on_setting_change("showLineNumbers", "false").is_ok());
    assert!(on_setting_change("palette", "\"unknown\"").is_err());

    let payload = transform_code_block("ts", "const ok = true;").expect("payload");
    assert!(payload.contains("\"ReplaceTree\""));
    assert!(payload.contains("\"CodeBlock\""));
    assert!(payload.contains("\"Rgba\":["));
    assert!(payload.contains("\"tok-keyword\""));

    let spans = highlight_spans("rust", "fn a() {}", PaletteName::Monokai);
    assert!(!spans.is_empty());

    let op = build_highlight_tree("py", "def f(): pass", PaletteName::Midnight, false, 10);
    let UiOp::ReplaceTree { root, .. } = op;
    assert_eq!(root, Some(10));

    let cmd = on_command("highlight", r#"{"code":"```bash\necho hi\n```"}"#);
    assert!(cmd.ok);
    assert!(cmd.reply_text.unwrap_or_default().contains("Bash"));
    let cmd = on_command("highlight", r#"{"code":"let x = 1;","language":"rust"}"#);
    assert_eq!(cmd.reply_text.as_deref(), Some("highlighted 1 block(s) (Rust: 10 chars)"));
    assert!(!on_command("highlight", r#"{"code":"let x = 1;"}"#).ok);
    assert!(!on_command("highlight", "").ok);
    assert!(!on_command("other", "{}").ok);
    on_stop();
}
