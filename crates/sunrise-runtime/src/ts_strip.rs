use crate::error::RuntimeError;

pub fn is_ts_strip_enabled() -> bool {
    cfg!(feature = "ts-strip")
}

pub fn is_typescript_filename(filename: &str) -> bool {
    let lower = filename.to_ascii_lowercase();
    lower.ends_with(".ts")
        || lower.ends_with(".tsx")
        || lower.ends_with(".mts")
        || lower.ends_with(".cts")
}

#[cfg(feature = "ts-strip")]
pub fn strip_typescript(source: &str, filename: &str) -> Result<String, RuntimeError> {
    use oxc_allocator::Allocator;
    use oxc_codegen::Codegen;
    use oxc_parser::Parser;
    use oxc_semantic::SemanticBuilder;
    use oxc_span::SourceType;
    use oxc_transformer::{JsxRuntime, TransformOptions, Transformer};
    use std::path::Path;

    let allocator = Allocator::default();
    let source_type = SourceType::from_path(filename).unwrap_or_else(|_| SourceType::ts());
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if !parsed.diagnostics.is_empty() {
        let msgs: Vec<String> = parsed.diagnostics.iter().map(|e| e.to_string()).collect();
        return Err(RuntimeError::TsStrip(msgs.join("; ")));
    }

    let mut program = parsed.program;
    let semantic = SemanticBuilder::new().build(&program);
    if !semantic.diagnostics.is_empty() {
        let msgs: Vec<String> = semantic.diagnostics.iter().map(|e| e.to_string()).collect();
        return Err(RuntimeError::TsStrip(msgs.join("; ")));
    }
    let scoping = semantic.semantic.into_scoping();

    let mut options = TransformOptions::default();
    options.jsx.jsx_plugin = source_type.is_jsx();
    options.jsx.runtime = JsxRuntime::Automatic;
    options.jsx.import_source = Some("@sunrise/sdk".to_owned());
    options.jsx.pragma = None;
    options.jsx.pragma_frag = None;

    let transformed = Transformer::new(&allocator, Path::new(filename), &options)
        .build_with_scoping(scoping, &mut program);
    if !transformed.diagnostics.is_empty() {
        let msgs: Vec<String> = transformed
            .diagnostics
            .iter()
            .map(|e| e.to_string())
            .collect();
        return Err(RuntimeError::TsStrip(msgs.join("; ")));
    }

    let output = Codegen::new()
        .with_source_text(source)
        .with_source_type(source_type)
        .build(&program);
    Ok(output.code)
}

#[cfg(not(feature = "ts-strip"))]
pub fn strip_typescript(_source: &str, _filename: &str) -> Result<String, RuntimeError> {
    Err(RuntimeError::TsStripDisabled)
}
