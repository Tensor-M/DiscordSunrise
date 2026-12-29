use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::ui::{ColorValue, Edges, FlexDir};

pub type SymbolId = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum LayerOrder {
    Theme = 0,
    Plugin = 1,
    User = 2,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WallpaperSpec {
    pub url_or_path: String,
    pub opacity: f32,
    pub blur_px: f32,
    pub animated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontFaceSpec {
    pub family: String,
    #[serde(default)]
    pub own_name: String,
    pub ttf_bytes: Arc<[u8]>,
    pub weight: u16,
    pub italic: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Combinator {
    Descendant,
    Child,
    Adjacent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SelectorPredicate {
    Any,
    IdExact(SymbolId),
    IdPrefix(SymbolId),
    IdSuffix(SymbolId),
    Class(SymbolId),
    Role(SymbolId),
    Label(SymbolId),
    ViewTag(SymbolId),
    LeylineTag(SymbolId),
    DataAttr { key: SymbolId, value: Option<SymbolId> },
    PseudoHover,
    PseudoActive,
    PseudoFocus,
    PseudoChecked,
    PseudoDisabled,
    PseudoFirstChild,
    PseudoLastChild,
    NthChild { a: i32, b: i32 },
    Not(Box<SelectorPredicate>),
    Has(Box<CompiledSelector>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectorCompound {
    pub predicates: Vec<SelectorPredicate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledSelector {
    pub head: SelectorCompound,
    pub chain: Vec<(Combinator, SelectorCompound)>,
    pub specificity: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum LengthValue {
    Auto,
    Px(f32),
    Percent(f32),
    Calc { percent: f32, px: f32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayValue {
    Block,
    Flex,
    Grid,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PositionValue {
    Relative,
    Absolute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OverflowValue {
    Visible,
    Hidden,
    Scroll,
    Clip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlignValue {
    Start,
    End,
    Center,
    Stretch,
    Baseline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JustifyValue {
    Start,
    End,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaffyPatch {
    pub display: Option<DisplayValue>,
    pub position: Option<PositionValue>,
    pub overflow_x: Option<OverflowValue>,
    pub overflow_y: Option<OverflowValue>,
    pub flex_direction: Option<FlexDir>,
    pub flex_grow: Option<f32>,
    pub flex_shrink: Option<f32>,
    pub order: Option<i32>,
    pub align_items: Option<AlignValue>,
    pub justify_content: Option<JustifyValue>,
    pub gap_x: Option<LengthValue>,
    pub gap_y: Option<LengthValue>,
    pub width: Option<LengthValue>,
    pub height: Option<LengthValue>,
    pub min_width: Option<LengthValue>,
    pub min_height: Option<LengthValue>,
    pub max_width: Option<LengthValue>,
    pub max_height: Option<LengthValue>,
    pub padding: Option<[Option<LengthValue>; 4]>,
    pub margin: Option<[Option<LengthValue>; 4]>,
    pub inset: Option<[Option<LengthValue>; 4]>,
    pub aspect_ratio: Option<f32>,
    pub scrollbar_width: Option<f32>,
}

impl TaffyPatch {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ShadowSpec {
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur_radius: f32,
    pub spread_radius: f32,
    pub color: Option<ColorValue>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VisualStylePatch {
    pub background: Option<ColorValue>,
    pub text_color: Option<ColorValue>,
    pub border_color: Option<ColorValue>,
    pub border_widths: Option<Edges>,
    pub corner_radii: Option<Edges>,
    pub opacity: Option<f32>,
    pub visibility_hidden: Option<bool>,
    pub font_family: Option<String>,
    pub font_size: Option<f32>,
    pub font_weight: Option<u16>,
    pub line_height: Option<f32>,
    pub box_shadow: Option<Vec<ShadowSpec>>,
}

impl VisualStylePatch {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransitionSpec {
    pub property: String,
    pub duration_ms: f32,
    pub delay_ms: f32,
    pub timing_function: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyframeStop {
    pub offset: f32,
    pub visual: VisualStylePatch,
    pub taffy: TaffyPatch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyframeDef {
    pub name: String,
    pub stops: Vec<KeyframeStop>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EffectPatch {
    pub backdrop_blur_px: Option<f32>,
    pub transitions: Vec<TransitionSpec>,
    pub animation_name: Option<String>,
    pub animation_duration_ms: Option<f32>,
    pub animation_iterations: Option<f32>,
}

impl EffectPatch {
    pub fn is_empty(&self) -> bool {
        self.backdrop_blur_px.is_none()
            && self.transitions.is_empty()
            && self.animation_name.is_none()
            && self.animation_duration_ms.is_none()
            && self.animation_iterations.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompiledRule {
    pub id: u32,
    pub layer: LayerOrder,
    pub order_index: u32,
    pub selector: CompiledSelector,
    pub taffy: TaffyPatch,
    pub visual: VisualStylePatch,
    pub effect: EffectPatch,
}

#[derive(Debug, Clone, Default, Eq, Serialize, Deserialize)]
pub struct SymbolInterner {
    pub symbols: Vec<String>,
    #[serde(skip)]
    index: HashMap<String, SymbolId>,
}

impl PartialEq for SymbolInterner {
    fn eq(&self, other: &Self) -> bool {
        self.symbols == other.symbols
    }
}

impl SymbolInterner {
    fn rebuild_index(&mut self) {
        self.index.clear();
        self.index.reserve(self.symbols.len());
        for (id, sym) in self.symbols.iter().enumerate() {
            self.index.entry(sym.clone()).or_insert(id as SymbolId);
        }
    }

    pub fn intern(&mut self, value: &str) -> SymbolId {
        if self.index.len() != self.symbols.len() {
            self.rebuild_index();
        }
        if let Some(&id) = self.index.get(value) {
            return id;
        }
        let id = self.symbols.len() as SymbolId;
        let owned = value.to_owned();
        self.index.insert(owned.clone(), id);
        self.symbols.push(owned);
        id
    }

    pub fn lookup(&self, value: &str) -> Option<SymbolId> {
        if self.index.len() == self.symbols.len() {
            self.index.get(value).copied()
        } else {
            self.symbols
                .iter()
                .position(|s| s == value)
                .map(|pos| pos as SymbolId)
        }
    }

    pub fn resolve(&self, id: SymbolId) -> Option<&str> {
        self.symbols.get(id as usize).map(String::as_str)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeImportDiagnostic {
    pub line: usize,
    pub severity: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ThemeMetadata {
    pub name: Option<String>,
    pub author: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompiledStylesheet {
    pub id: String,
    pub layer_order: LayerOrder,
    pub metadata: ThemeMetadata,
    pub interner: SymbolInterner,
    pub tokens: BTreeMap<String, String>,
    #[serde(default)]
    pub light_tokens: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub root_font: Option<String>,
    pub wallpaper: Option<WallpaperSpec>,
    pub fonts: Vec<FontFaceSpec>,
    pub keyframes: BTreeMap<String, KeyframeDef>,
    pub rules: Vec<CompiledRule>,
    pub diagnostics: Vec<ThemeImportDiagnostic>,
}

impl Default for CompiledStylesheet {
    fn default() -> Self {
        Self {
            id: String::new(),
            layer_order: LayerOrder::User,
            metadata: ThemeMetadata::default(),
            interner: SymbolInterner::default(),
            tokens: BTreeMap::new(),
            light_tokens: None,
            root_font: None,
            wallpaper: None,
            fonts: Vec::new(),
            keyframes: BTreeMap::new(),
            rules: Vec::new(),
            diagnostics: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct A11yMeta {
    pub role: Option<String>,
    pub label: Option<String>,
    pub checked: Option<bool>,
    pub disabled: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::SymbolInterner;

    #[test]
    fn symbol_interner_serde_roundtrip_equality_and_wire_format() {
        let mut original = SymbolInterner::default();
        let a = original.intern("header");
        let b = original.intern("sidebar");
        let a_again = original.intern("header");
        assert_eq!(a, 0);
        assert_eq!(b, 1);
        assert_eq!(a_again, a);

        let json = serde_json::to_string(&original).expect("serialize SymbolInterner");
        assert_eq!(json, r#"{"symbols":["header","sidebar"]}"#);

        let deserialized: SymbolInterner =
            serde_json::from_str(&json).expect("deserialize SymbolInterner");
        assert!(deserialized.index.is_empty());
        assert_eq!(original, deserialized);

        // Fallback lookup works before lazy index rebuild
        assert_eq!(deserialized.lookup("header"), Some(0));
        assert_eq!(deserialized.lookup("sidebar"), Some(1));
        assert_eq!(deserialized.lookup("missing"), None);
    }

    #[test]
    fn symbol_interner_lazy_rebuild_after_deserialization_preserves_ids() {
        let mut original = SymbolInterner::default();
        let id_foo = original.intern("foo");
        let id_bar = original.intern("bar");
        let id_baz = original.intern("baz");
        assert_eq!((id_foo, id_bar, id_baz), (0, 1, 2));

        let json = serde_json::to_string(&original).expect("serialize");
        let mut restored: SymbolInterner = serde_json::from_str(&json).expect("deserialize");
        assert!(restored.index.is_empty());

        // Interning an existing symbol triggers lazy rebuild and returns identical ID
        assert_eq!(restored.intern("bar"), id_bar);
        assert_eq!(restored.index.len(), restored.symbols.len());
        assert_eq!(restored.intern("foo"), id_foo);
        assert_eq!(restored.intern("baz"), id_baz);

        // Interning a new symbol assigns the next sequential ID
        let id_qux = restored.intern("qux");
        assert_eq!(id_qux, 3);
        assert_eq!(restored.lookup("qux"), Some(3));
        assert_eq!(restored.resolve(3), Some("qux"));

        // Freshly built interner with the same sequence matches restored
        let id_qux_orig = original.intern("qux");
        assert_eq!(id_qux_orig, id_qux);
        assert_eq!(original, restored);
    }
}
