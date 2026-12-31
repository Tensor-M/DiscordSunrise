pub mod compiler;
pub mod error;
pub mod fonts;
pub mod legacy_theme;
pub mod lexer;
pub mod matcher;
pub mod parser;
pub mod unused;
pub mod watcher;

pub use compiler::{
    CompileOptions, ID_CONTAINS_ATTR_KEY, INFINITE_ITERATIONS, compile_ast, compile_declarations,
    compile_stylesheet, compile_stylesheet_call_count, compile_stylesheet_with_options, eval_calc,
    eval_color_mix, extract_url_arg, merge_effect_patch, merge_stylesheets, merge_taffy_patch,
    merge_visual_patch, parse_color_value, parse_length, parse_px, parse_rgba, resolve_vars,
    resolve_wallpaper_path,
};
pub use error::CssError;
pub use fonts::{
    FontFormat, MAX_DECOMPRESSED_FONT_BYTES, decode_data_uri, decode_font_spec,
    decode_font_to_sfnt, detect_font_format, load_font_src,
};
pub use legacy_theme::{
    AliasMap, discord_colors_for, extract_theme_metadata, import_legacy_theme, map_legacy_token,
};
pub use matcher::{MatchNode, SelectorIndex, state_flags};
pub use parser::{
    AstItem, CompoundAst, DeclarationAst, FontFaceAst, KeyframeStopAst, KeyframesAst, ParseOptions,
    PredicateAst, RuleAst, SelectorAst, StylesheetAst, WallpaperAst, parse_nth_child,
    parse_single_selector, parse_stylesheet, parse_stylesheet_with_options,
};
pub use unused::{is_variable_used, page_variables, what_does_nothing};
pub use watcher::{
    FolderWatcher, MAX_STYLESHEET_BYTES, ReloadEvent, StylesheetWatcher, WatchSource,
    read_stylesheet_bytes, read_stylesheet_string, watch_folder,
};

pub fn crate_name() -> &'static str {
    "sunrise-css"
}
