use rustc_hash::{FxHashMap, FxHashSet};
use std::fmt::Write as _;
use std::sync::Arc;
use parking_lot::RwLock;
use sunrise_abi::{
    BridgeError, ColorValue, ExprValue, MAX_META_BYTES_PER_PLUGIN, MAX_META_ENTRIES_PER_PLUGIN,
    MAX_META_KEY_BYTES, MAX_META_KEYS_PER_PLUGIN, MAX_META_VALUE_BYTES, ShadowStoreReader,
    Snowflake, StyleProps, TemplateDef, TemplateExpr,
};

#[derive(Debug, Clone, PartialEq)]
pub enum EvalRef<'a> {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Borrowed(&'a str),
    Owned(String),
}

impl<'a> EvalRef<'a> {
    #[inline]
    pub fn as_bool(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(b) => *b,
            Self::Int(n) => *n != 0,
            Self::Float(f) => *f != 0.0 && !f.is_nan(),
            Self::Borrowed(s) => !s.is_empty(),
            Self::Owned(s) => !s.is_empty(),
        }
    }

    #[inline]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Null => None,
            Self::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Self::Int(n) => Some(*n as f64),
            Self::Float(f) => Some(*f),
            Self::Borrowed(s) => s.parse::<f64>().ok(),
            Self::Owned(s) => s.parse::<f64>().ok(),
        }
    }

    #[inline]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Borrowed(s) => Some(s),
            Self::Owned(s) => Some(s.as_str()),
            _ => None,
        }
    }

    #[inline]
    pub fn write_to(&self, out: &mut String) {
        match self {
            Self::Null => {}
            Self::Bool(true) => out.push_str("true"),
            Self::Bool(false) => out.push_str("false"),
            Self::Int(n) => {
                let mut buf = [0u8; 24];
                out.push_str(format_i64(*n, &mut buf));
            }
            Self::Float(f) => {
                let _ = write!(out, "{f}");
            }
            Self::Borrowed(s) => out.push_str(s),
            Self::Owned(s) => out.push_str(s),
        }
    }

    pub fn from_expr_value(v: &'a ExprValue) -> Self {
        match v {
            ExprValue::Null => Self::Null,
            ExprValue::Bool(b) => Self::Bool(*b),
            ExprValue::Int(n) => Self::Int(*n),
            ExprValue::Float(f) => Self::Float(*f),
            ExprValue::Str(s) => Self::Borrowed(s.as_str()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreFieldId {
    MessageDeleted,
    MessageAuthorId,
    MessageChannelId,
    MessageGuildId,
    MessageType,
    MessageEdited,
    AuthorBot,
    AuthorUsername,
    AuthorGlobalName,
    AuthorPublicFlags,
    UserBot,
    UserUsername,
    UserGlobalName,
    UserPublicFlags,
    VoiceMuted,
    VoiceDeaf,
    VoiceSelfMute,
    VoiceSelfDeaf,
    VoiceSelfStream,
    VoiceSelfVideo,
    PresenceStatus,
    PresenceDesktop,
    PresenceMobile,
    PresenceWeb,
    ChannelType,
    ChannelNsfw,
    GuildMemberCount,
}

impl StoreFieldId {
    pub fn parse(field: &str) -> Option<Self> {
        match field {
            "message.deleted" => Some(Self::MessageDeleted),
            "message.author_id" => Some(Self::MessageAuthorId),
            "message.channel_id" => Some(Self::MessageChannelId),
            "message.guild_id" => Some(Self::MessageGuildId),
            "message.type" => Some(Self::MessageType),
            "message.edited" => Some(Self::MessageEdited),
            "author.bot" => Some(Self::AuthorBot),
            "author.username" => Some(Self::AuthorUsername),
            "author.global_name" => Some(Self::AuthorGlobalName),
            "author.public_flags" => Some(Self::AuthorPublicFlags),
            "user.bot" => Some(Self::UserBot),
            "user.username" => Some(Self::UserUsername),
            "user.global_name" => Some(Self::UserGlobalName),
            "user.public_flags" => Some(Self::UserPublicFlags),
            "voice.muted" => Some(Self::VoiceMuted),
            "voice.deaf" => Some(Self::VoiceDeaf),
            "voice.self_mute" => Some(Self::VoiceSelfMute),
            "voice.self_deaf" => Some(Self::VoiceSelfDeaf),
            "voice.self_stream" => Some(Self::VoiceSelfStream),
            "voice.self_video" => Some(Self::VoiceSelfVideo),
            "presence.status" => Some(Self::PresenceStatus),
            "presence.desktop" => Some(Self::PresenceDesktop),
            "presence.mobile" => Some(Self::PresenceMobile),
            "presence.web" => Some(Self::PresenceWeb),
            "channel.type" => Some(Self::ChannelType),
            "channel.nsfw" => Some(Self::ChannelNsfw),
            "guild.member_count" => Some(Self::GuildMemberCount),
            _ => None,
        }
    }
}

pub trait FastTemplateEnv {
    fn meta_by_id(&self, key_id: u32) -> Option<EvalRef<'_>>;
    fn setting_by_id(&self, key_id: u32) -> Option<EvalRef<'_>>;
    fn store_field(&self, field: StoreFieldId) -> Option<EvalRef<'_>>;
    fn store_field_raw(&self, _field: &str) -> Option<EvalRef<'_>> {
        None
    }
}

#[derive(Debug, Clone)]
pub enum CompiledExpr {
    Const(ExprValue),
    Meta(u32),
    Setting(u32),
    Store(StoreFieldId),
    StoreRaw(Arc<str>),
    Eq(Box<CompiledExpr>, Box<CompiledExpr>),
    Gt(Box<CompiledExpr>, Box<CompiledExpr>),
    Gte(Box<CompiledExpr>, Box<CompiledExpr>),
    Lt(Box<CompiledExpr>, Box<CompiledExpr>),
    And(Box<CompiledExpr>, Box<CompiledExpr>),
    Or(Box<CompiledExpr>, Box<CompiledExpr>),
    Not(Box<CompiledExpr>),
    Add(Box<CompiledExpr>, Box<CompiledExpr>),
    Sub(Box<CompiledExpr>, Box<CompiledExpr>),
    Mul(Box<CompiledExpr>, Box<CompiledExpr>),
    Div(Box<CompiledExpr>, Box<CompiledExpr>),
    FormatDecimal {
        value: Box<CompiledExpr>,
        precision: u8,
        suffix: Arc<str>,
    },
    Concat(Vec<CompiledExpr>),
}

#[derive(Debug, Clone)]
pub struct KeyInterner {
    map: FxHashMap<Arc<str>, u32>,
    keys: Vec<Option<Arc<str>>>,
    free_ids: Vec<u32>,
    pinned: FxHashSet<u32>,
}

impl Default for KeyInterner {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyInterner {
    pub fn new() -> Self {
        Self {
            map: FxHashMap::default(),
            keys: Vec::new(),
            free_ids: Vec::new(),
            pinned: FxHashSet::default(),
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn intern(&mut self, key: &str) -> u32 {
        if let Some(&id) = self.map.get(key) {
            return id;
        }
        let arc: Arc<str> = Arc::from(key);
        let id = if let Some(reused) = self.free_ids.pop() {
            self.keys[reused as usize] = Some(arc.clone());
            reused
        } else {
            let id = self.keys.len() as u32;
            self.keys.push(Some(arc.clone()));
            id
        };
        self.map.insert(arc, id);
        id
    }

    pub fn intern_pinned(&mut self, key: &str) -> u32 {
        let id = self.intern(key);
        self.pinned.insert(id);
        id
    }

    #[inline]
    pub fn lookup(&self, key: &str) -> Option<u32> {
        self.map.get(key).copied()
    }

    #[inline]
    pub fn resolve(&self, id: u32) -> Option<&str> {
        self.keys.get(id as usize).and_then(Option::as_deref)
    }

    /// Reclaims all non-pinned interned keys while preserving stable IDs for pinned keys.
    pub fn clear_unpinned(&mut self) {
        if self.pinned.is_empty() {
            self.clear();
            return;
        }
        self.map.retain(|_, id| self.pinned.contains(id));
        for (idx, slot) in self.keys.iter_mut().enumerate() {
            let id = idx as u32;
            if !self.pinned.contains(&id) && slot.is_some() {
                *slot = None;
                self.free_ids.push(id);
            }
        }
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.map.shrink_to_fit();
        self.keys.clear();
        self.keys.shrink_to_fit();
        self.free_ids.clear();
        self.free_ids.shrink_to_fit();
        self.pinned.clear();
        self.pinned.shrink_to_fit();
    }
}

impl CompiledExpr {
    pub fn compile(expr: &TemplateExpr, interner: &mut KeyInterner) -> Self {
        match expr {
            TemplateExpr::Const(v) => Self::Const(v.clone()),
            TemplateExpr::Meta(k) => Self::Meta(interner.intern(k)),
            TemplateExpr::Setting(k) => Self::Setting(interner.intern(k)),
            TemplateExpr::StoreField(f) => match StoreFieldId::parse(f) {
                Some(id) => Self::Store(id),
                None => Self::StoreRaw(Arc::from(f.as_str())),
            },
            TemplateExpr::Eq(a, b) => Self::Eq(
                Box::new(Self::compile(a, interner)),
                Box::new(Self::compile(b, interner)),
            ),
            TemplateExpr::Gt(a, b) => Self::Gt(
                Box::new(Self::compile(a, interner)),
                Box::new(Self::compile(b, interner)),
            ),
            TemplateExpr::Gte(a, b) => Self::Gte(
                Box::new(Self::compile(a, interner)),
                Box::new(Self::compile(b, interner)),
            ),
            TemplateExpr::Lt(a, b) => Self::Lt(
                Box::new(Self::compile(a, interner)),
                Box::new(Self::compile(b, interner)),
            ),
            TemplateExpr::And(a, b) => Self::And(
                Box::new(Self::compile(a, interner)),
                Box::new(Self::compile(b, interner)),
            ),
            TemplateExpr::Or(a, b) => Self::Or(
                Box::new(Self::compile(a, interner)),
                Box::new(Self::compile(b, interner)),
            ),
            TemplateExpr::Not(a) => Self::Not(Box::new(Self::compile(a, interner))),
            TemplateExpr::Add(a, b) => Self::Add(
                Box::new(Self::compile(a, interner)),
                Box::new(Self::compile(b, interner)),
            ),
            TemplateExpr::Sub(a, b) => Self::Sub(
                Box::new(Self::compile(a, interner)),
                Box::new(Self::compile(b, interner)),
            ),
            TemplateExpr::Mul(a, b) => Self::Mul(
                Box::new(Self::compile(a, interner)),
                Box::new(Self::compile(b, interner)),
            ),
            TemplateExpr::Div(a, b) => Self::Div(
                Box::new(Self::compile(a, interner)),
                Box::new(Self::compile(b, interner)),
            ),
            TemplateExpr::FormatDecimal {
                value,
                precision,
                suffix,
            } => Self::FormatDecimal {
                value: Box::new(Self::compile(value, interner)),
                precision: (*precision).min(12),
                suffix: Arc::from(suffix.as_str()),
            },
            TemplateExpr::Concat(items) => Self::Concat(
                items.iter().map(|i| Self::compile(i, interner)).collect(),
            ),
        }
    }

    pub fn compile_scoped(
        expr: &TemplateExpr,
        meta_interner: &mut KeyInterner,
        setting_interner: &mut KeyInterner,
    ) -> Self {
        match expr {
            TemplateExpr::Const(v) => Self::Const(v.clone()),
            TemplateExpr::Meta(k) => Self::Meta(meta_interner.intern_pinned(k)),
            TemplateExpr::Setting(k) => Self::Setting(setting_interner.intern(k)),
            TemplateExpr::StoreField(f) => match StoreFieldId::parse(f) {
                Some(id) => Self::Store(id),
                None => Self::StoreRaw(Arc::from(f.as_str())),
            },
            TemplateExpr::Eq(a, b) => Self::Eq(
                Box::new(Self::compile_scoped(a, meta_interner, setting_interner)),
                Box::new(Self::compile_scoped(b, meta_interner, setting_interner)),
            ),
            TemplateExpr::Gt(a, b) => Self::Gt(
                Box::new(Self::compile_scoped(a, meta_interner, setting_interner)),
                Box::new(Self::compile_scoped(b, meta_interner, setting_interner)),
            ),
            TemplateExpr::Gte(a, b) => Self::Gte(
                Box::new(Self::compile_scoped(a, meta_interner, setting_interner)),
                Box::new(Self::compile_scoped(b, meta_interner, setting_interner)),
            ),
            TemplateExpr::Lt(a, b) => Self::Lt(
                Box::new(Self::compile_scoped(a, meta_interner, setting_interner)),
                Box::new(Self::compile_scoped(b, meta_interner, setting_interner)),
            ),
            TemplateExpr::And(a, b) => Self::And(
                Box::new(Self::compile_scoped(a, meta_interner, setting_interner)),
                Box::new(Self::compile_scoped(b, meta_interner, setting_interner)),
            ),
            TemplateExpr::Or(a, b) => Self::Or(
                Box::new(Self::compile_scoped(a, meta_interner, setting_interner)),
                Box::new(Self::compile_scoped(b, meta_interner, setting_interner)),
            ),
            TemplateExpr::Not(a) => Self::Not(Box::new(Self::compile_scoped(
                a,
                meta_interner,
                setting_interner,
            ))),
            TemplateExpr::Add(a, b) => Self::Add(
                Box::new(Self::compile_scoped(a, meta_interner, setting_interner)),
                Box::new(Self::compile_scoped(b, meta_interner, setting_interner)),
            ),
            TemplateExpr::Sub(a, b) => Self::Sub(
                Box::new(Self::compile_scoped(a, meta_interner, setting_interner)),
                Box::new(Self::compile_scoped(b, meta_interner, setting_interner)),
            ),
            TemplateExpr::Mul(a, b) => Self::Mul(
                Box::new(Self::compile_scoped(a, meta_interner, setting_interner)),
                Box::new(Self::compile_scoped(b, meta_interner, setting_interner)),
            ),
            TemplateExpr::Div(a, b) => Self::Div(
                Box::new(Self::compile_scoped(a, meta_interner, setting_interner)),
                Box::new(Self::compile_scoped(b, meta_interner, setting_interner)),
            ),
            TemplateExpr::FormatDecimal {
                value,
                precision,
                suffix,
            } => Self::FormatDecimal {
                value: Box::new(Self::compile_scoped(value, meta_interner, setting_interner)),
                precision: (*precision).min(12),
                suffix: Arc::from(suffix.as_str()),
            },
            TemplateExpr::Concat(items) => Self::Concat(
                items
                    .iter()
                    .map(|i| Self::compile_scoped(i, meta_interner, setting_interner))
                    .collect(),
            ),
        }
    }

    #[inline]
    pub fn eval_bool<E: FastTemplateEnv + ?Sized>(&self, env: &E) -> bool {
        match self {
            Self::Const(v) => v.as_bool(),
            Self::Meta(id) => env.meta_by_id(*id).is_some_and(|v| v.as_bool()),
            Self::Setting(id) => env.setting_by_id(*id).is_some_and(|v| v.as_bool()),
            Self::Store(f) => env.store_field(*f).is_some_and(|v| v.as_bool()),
            Self::StoreRaw(f) => env.store_field_raw(f).is_some_and(|v| v.as_bool()),
            Self::Eq(a, b) => eval_eq(a, b, env),
            Self::Gt(a, b) => match (a.eval_num(env), b.eval_num(env)) {
                (Some(x), Some(y)) => x > y,
                _ => false,
            },
            Self::Gte(a, b) => match (a.eval_num(env), b.eval_num(env)) {
                (Some(x), Some(y)) => x >= y,
                _ => false,
            },
            Self::Lt(a, b) => match (a.eval_num(env), b.eval_num(env)) {
                (Some(x), Some(y)) => x < y,
                _ => false,
            },
            Self::And(a, b) => a.eval_bool(env) && b.eval_bool(env),
            Self::Or(a, b) => a.eval_bool(env) || b.eval_bool(env),
            Self::Not(a) => !a.eval_bool(env),
            Self::Add(_, _) | Self::Sub(_, _) | Self::Mul(_, _) | Self::Div(_, _) => {
                self.eval_num(env).is_some_and(|n| n != 0.0 && !n.is_nan())
            }
            Self::FormatDecimal { .. } => true,
            Self::Concat(items) => !items.is_empty(),
        }
    }

    #[inline]
    pub fn eval_num<E: FastTemplateEnv + ?Sized>(&self, env: &E) -> Option<f64> {
        match self {
            Self::Const(v) => v.as_f64(),
            Self::Meta(id) => env.meta_by_id(*id)?.as_f64(),
            Self::Setting(id) => env.setting_by_id(*id)?.as_f64(),
            Self::Store(f) => env.store_field(*f)?.as_f64(),
            Self::StoreRaw(f) => env.store_field_raw(f)?.as_f64(),
            Self::Add(a, b) => Some(a.eval_num(env)? + b.eval_num(env)?),
            Self::Sub(a, b) => Some(a.eval_num(env)? - b.eval_num(env)?),
            Self::Mul(a, b) => Some(a.eval_num(env)? * b.eval_num(env)?),
            Self::Div(a, b) => {
                let d = b.eval_num(env)?;
                if d == 0.0 {
                    None
                } else {
                    Some(a.eval_num(env)? / d)
                }
            }
            Self::Eq(_, _)
            | Self::Gt(_, _)
            | Self::Gte(_, _)
            | Self::Lt(_, _)
            | Self::And(_, _)
            | Self::Or(_, _)
            | Self::Not(_) => Some(if self.eval_bool(env) { 1.0 } else { 0.0 }),
            Self::FormatDecimal { .. } | Self::Concat(_) => None,
        }
    }

    pub fn eval_into_string<E: FastTemplateEnv + ?Sized>(&self, env: &E, out: &mut String) {
        match self {
            Self::Const(v) => EvalRef::from_expr_value(v).write_to(out),
            Self::Meta(id) => {
                if let Some(v) = env.meta_by_id(*id) {
                    v.write_to(out);
                }
            }
            Self::Setting(id) => {
                if let Some(v) = env.setting_by_id(*id) {
                    v.write_to(out);
                }
            }
            Self::Store(f) => {
                if let Some(v) = env.store_field(*f) {
                    v.write_to(out);
                }
            }
            Self::StoreRaw(f) => {
                if let Some(v) = env.store_field_raw(f) {
                    v.write_to(out);
                }
            }
            Self::FormatDecimal {
                value,
                precision,
                suffix,
            } => {
                if let Some(n) = value.eval_num(env) {
                    let _ = write!(out, "{n:.prec$}", prec = *precision as usize);
                    out.push_str(suffix);
                }
            }
            Self::Concat(items) => {
                for item in items {
                    item.eval_into_string(env, out);
                }
            }
            Self::Add(_, _) | Self::Sub(_, _) | Self::Mul(_, _) | Self::Div(_, _) => {
                if let Some(n) = self.eval_num(env) {
                    let _ = write!(out, "{n}");
                }
            }
            Self::Eq(_, _)
            | Self::Gt(_, _)
            | Self::Gte(_, _)
            | Self::Lt(_, _)
            | Self::And(_, _)
            | Self::Or(_, _)
            | Self::Not(_) => {
                out.push_str(if self.eval_bool(env) { "true" } else { "false" });
            }
        }
    }

    pub fn eval_value<'a, E: FastTemplateEnv + ?Sized>(&'a self, env: &'a E) -> EvalRef<'a> {
        match self {
            Self::Const(v) => EvalRef::from_expr_value(v),
            Self::Meta(id) => env.meta_by_id(*id).unwrap_or(EvalRef::Null),
            Self::Setting(id) => env.setting_by_id(*id).unwrap_or(EvalRef::Null),
            Self::Store(f) => env.store_field(*f).unwrap_or(EvalRef::Null),
            Self::StoreRaw(f) => env.store_field_raw(f).unwrap_or(EvalRef::Null),
            Self::Eq(_, _)
            | Self::Gt(_, _)
            | Self::Gte(_, _)
            | Self::Lt(_, _)
            | Self::And(_, _)
            | Self::Or(_, _)
            | Self::Not(_) => EvalRef::Bool(self.eval_bool(env)),
            Self::Add(_, _) | Self::Sub(_, _) | Self::Mul(_, _) | Self::Div(_, _) => {
                match self.eval_num(env) {
                    Some(n) => EvalRef::Float(n),
                    None => EvalRef::Null,
                }
            }
            Self::FormatDecimal { .. } | Self::Concat(_) => {
                let mut out = String::new();
                self.eval_into_string(env, &mut out);
                EvalRef::Owned(out)
            }
        }
    }
}

#[inline]
fn eval_eq<E: FastTemplateEnv + ?Sized>(a: &CompiledExpr, b: &CompiledExpr, env: &E) -> bool {
    match (a, b) {
        (CompiledExpr::Const(ExprValue::Null), other)
        | (other, CompiledExpr::Const(ExprValue::Null)) => {
            matches!(other.eval_value(env), EvalRef::Null)
        }
        (CompiledExpr::Const(ExprValue::Bool(flag)), other)
        | (other, CompiledExpr::Const(ExprValue::Bool(flag))) => other.eval_bool(env) == *flag,
        (CompiledExpr::Const(ExprValue::Str(s)), other)
        | (other, CompiledExpr::Const(ExprValue::Str(s))) => {
            other.eval_value(env).as_str() == Some(s.as_str())
        }
        _ => {
            if let (Some(x), Some(y)) = (a.eval_num(env), b.eval_num(env)) {
                return (x - y).abs() <= f64::EPSILON;
            }
            let va = a.eval_value(env);
            let vb = b.eval_value(env);
            match (va, vb) {
                (EvalRef::Null, EvalRef::Null) => true,
                (EvalRef::Bool(x), EvalRef::Bool(y)) => x == y,
                (x, y) => x.as_str().zip(y.as_str()).is_some_and(|(sx, sy)| sx == sy),
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompiledTemplate {
    pub plugin_id: Arc<str>,
    pub plugin_id_num: u32,
    pub slot_id: Arc<str>,
    pub when_expr: Option<CompiledExpr>,
    pub badge_text: Option<CompiledExpr>,
    pub fg_expr: Option<CompiledExpr>,
    pub bg_expr: Option<CompiledExpr>,
    pub classes: Vec<String>,
    pub style: StyleProps,
    pub on_click: Option<u32>,
    pub allow_store_read: bool,
}

#[derive(Debug, Default, Clone)]
pub struct TemplateScratch {
    pub text: String,
    pub fg: String,
    pub bg: String,
}

impl TemplateScratch {
    pub fn clear(&mut self) {
        self.text.clear();
        self.fg.clear();
        self.bg.clear();
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderedTemplate {
    pub plugin_id: String,
    pub slot_id: String,
    pub text: String,
    pub fg: Option<ColorValue>,
    pub bg: Option<ColorValue>,
    pub classes: Vec<String>,
    pub style: StyleProps,
    pub on_click: Option<u32>,
}

impl CompiledTemplate {
    pub fn compile(
        def: &TemplateDef,
        plugin_id_num: u32,
        interner: &mut KeyInterner,
    ) -> Self {
        Self::compile_with_store_access(def, plugin_id_num, interner, false)
    }

    pub fn compile_with_store_access(
        def: &TemplateDef,
        plugin_id_num: u32,
        interner: &mut KeyInterner,
        allow_store_read: bool,
    ) -> Self {
        Self {
            plugin_id: Arc::from(def.plugin_id.as_str()),
            plugin_id_num,
            slot_id: Arc::from(def.slot_id.as_str()),
            when_expr: def.when_expr.as_ref().map(|e| CompiledExpr::compile(e, interner)),
            badge_text: def.badge_text.as_ref().map(|e| CompiledExpr::compile(e, interner)),
            fg_expr: def.fg_expr.as_ref().map(|e| CompiledExpr::compile(e, interner)),
            bg_expr: def.bg_expr.as_ref().map(|e| CompiledExpr::compile(e, interner)),
            classes: def.classes.clone(),
            style: def.style.clone(),
            on_click: def.on_click,
            allow_store_read,
        }
    }

    pub fn compile_with_store_access_scoped(
        def: &TemplateDef,
        plugin_id_num: u32,
        meta_interner: &mut KeyInterner,
        setting_interner: &mut KeyInterner,
        allow_store_read: bool,
    ) -> Self {
        Self {
            plugin_id: Arc::from(def.plugin_id.as_str()),
            plugin_id_num,
            slot_id: Arc::from(def.slot_id.as_str()),
            when_expr: def
                .when_expr
                .as_ref()
                .map(|e| CompiledExpr::compile_scoped(e, meta_interner, setting_interner)),
            badge_text: def
                .badge_text
                .as_ref()
                .map(|e| CompiledExpr::compile_scoped(e, meta_interner, setting_interner)),
            fg_expr: def
                .fg_expr
                .as_ref()
                .map(|e| CompiledExpr::compile_scoped(e, meta_interner, setting_interner)),
            bg_expr: def
                .bg_expr
                .as_ref()
                .map(|e| CompiledExpr::compile_scoped(e, meta_interner, setting_interner)),
            classes: def.classes.clone(),
            style: def.style.clone(),
            on_click: def.on_click,
            allow_store_read,
        }
    }

    #[inline]
    pub fn eval_into<E: FastTemplateEnv + ?Sized>(&self, env: &E, scratch: &mut TemplateScratch) -> bool {
        if let Some(when) = &self.when_expr {
            if !when.eval_bool(env) {
                return false;
            }
        }
        scratch.clear();
        if let Some(text_expr) = &self.badge_text {
            text_expr.eval_into_string(env, &mut scratch.text);
        }
        if let Some(fg_expr) = &self.fg_expr {
            fg_expr.eval_into_string(env, &mut scratch.fg);
        }
        if let Some(bg_expr) = &self.bg_expr {
            bg_expr.eval_into_string(env, &mut scratch.bg);
        }
        true
    }

    pub fn eval<E: FastTemplateEnv + ?Sized>(&self, env: &E) -> Option<RenderedTemplate> {
        if let Some(when) = &self.when_expr {
            if !when.eval_bool(env) {
                return None;
            }
        }
        let mut text = String::new();
        if let Some(text_expr) = &self.badge_text {
            text_expr.eval_into_string(env, &mut text);
        }
        let fg = self.fg_expr.as_ref().and_then(|expr| {
            let mut s = String::new();
            expr.eval_into_string(env, &mut s);
            parse_color_value(&s)
        });
        let bg = self.bg_expr.as_ref().and_then(|expr| {
            let mut s = String::new();
            expr.eval_into_string(env, &mut s);
            parse_color_value(&s)
        });
        Some(RenderedTemplate {
            plugin_id: self.plugin_id.to_string(),
            slot_id: self.slot_id.to_string(),
            text,
            fg,
            bg,
            classes: self.classes.clone(),
            style: self.style.clone(),
            on_click: self.on_click,
        })
    }
}

pub fn parse_color_value(raw: &str) -> Option<ColorValue> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(hex) = trimmed.strip_prefix('#') {
        match hex.len() {
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                return Some(ColorValue::Rgba(r, g, b, 255));
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                return Some(ColorValue::Rgba(r, g, b, a));
            }
            _ => {}
        }
    }
    Some(ColorValue::Token(trimmed.to_owned()))
}

#[derive(Debug, Clone)]
pub struct CompactMetaEntry {
    pub values: Vec<(u32, ExprValue)>,
    sizes: Vec<u32>,
}

impl CompactMetaEntry {
    fn new() -> Self {
        Self {
            values: Vec::new(),
            sizes: Vec::new(),
        }
    }

    #[inline]
    pub fn get(&self, key_id: u32) -> Option<&ExprValue> {
        for (k, v) in &self.values {
            if *k == key_id {
                return Some(v);
            }
        }
        None
    }

    #[inline]
    fn size_of(&self, key_id: u32) -> Option<usize> {
        for (idx, (k, _)) in self.values.iter().enumerate() {
            if *k == key_id {
                return self.sizes.get(idx).map(|&s| s as usize);
            }
        }
        None
    }

    pub fn set(&mut self, key_id: u32, value: ExprValue) {
        let size = expr_value_byte_len(&value) as u32;
        self.set_with_size(key_id, value, size);
    }

    fn set_with_size(&mut self, key_id: u32, value: ExprValue, size: u32) {
        for (idx, (k, v)) in self.values.iter_mut().enumerate() {
            if *k == key_id {
                *v = value;
                if let Some(slot) = self.sizes.get_mut(idx) {
                    *slot = size;
                }
                return;
            }
        }
        self.values.push((key_id, value));
        self.sizes.push(size);
    }

    pub fn remove(&mut self, key_id: u32) {
        self.remove_with_size(key_id);
    }

    fn remove_with_size(&mut self, key_id: u32) -> Option<usize> {
        if let Some(idx) = self.values.iter().position(|(k, _)| *k == key_id) {
            self.values.swap_remove(idx);
            let removed_size = if idx < self.sizes.len() {
                self.sizes.swap_remove(idx) as usize
            } else {
                0
            };
            Some(removed_size)
        } else {
            None
        }
    }
}

#[inline]
fn expr_value_byte_len(v: &ExprValue) -> usize {
    match v {
        ExprValue::Null => 4,
        ExprValue::Bool(true) => 4,
        ExprValue::Bool(false) => 5,
        ExprValue::Int(_) => 8,
        ExprValue::Float(_) => 8,
        ExprValue::Str(s) => s.len(),
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct PluginMetaUsage {
    entries: usize,
    bytes: usize,
}

#[derive(Default)]
struct MetaState {
    interners: FxHashMap<u32, KeyInterner>,
    entries: FxHashMap<(u32, Snowflake), CompactMetaEntry>,
    usage: FxHashMap<u32, PluginMetaUsage>,
}

#[derive(Default)]
struct SettingState {
    interners: FxHashMap<u32, KeyInterner>,
    settings: FxHashMap<u32, Vec<(u32, ExprValue)>>,
}

pub struct FastMetaStore {
    plugin_ids: RwLock<KeyInterner>,
    meta_state: RwLock<MetaState>,
    setting_state: RwLock<SettingState>,
}

impl Default for FastMetaStore {
    fn default() -> Self {
        Self::new()
    }
}

impl FastMetaStore {
    pub fn new() -> Self {
        Self {
            plugin_ids: RwLock::new(KeyInterner::new()),
            meta_state: RwLock::new(MetaState::default()),
            setting_state: RwLock::new(SettingState::default()),
        }
    }

    pub fn intern_plugin(&self, plugin_id: &str) -> u32 {
        if let Some(id) = self.plugin_ids.read().lookup(plugin_id) {
            return id;
        }
        self.plugin_ids.write().intern(plugin_id)
    }

    pub fn lookup_meta_key(&self, scope: &str, key: &str) -> Option<u32> {
        let p_id = self.plugin_ids.read().lookup(scope)?;
        self.meta_state
            .read()
            .interners
            .get(&p_id)
            .and_then(|interner| interner.lookup(key))
    }

    pub fn lookup_setting_key(&self, plugin_id: &str, key: &str) -> Option<u32> {
        let p_id = self.plugin_ids.read().lookup(plugin_id)?;
        self.setting_state
            .read()
            .interners
            .get(&p_id)
            .and_then(|interner| interner.lookup(key))
    }

    pub fn scope_entry_count(&self, scope: &str) -> usize {
        let Some(p_id) = self.plugin_ids.read().lookup(scope) else {
            return 0;
        };
        self.meta_state
            .read()
            .usage
            .get(&p_id)
            .map(|u| u.entries)
            .unwrap_or(0)
    }

    pub fn scope_byte_count(&self, scope: &str) -> usize {
        let Some(p_id) = self.plugin_ids.read().lookup(scope) else {
            return 0;
        };
        self.meta_state
            .read()
            .usage
            .get(&p_id)
            .map(|u| u.bytes)
            .unwrap_or(0)
    }

    pub fn scope_interned_key_count(&self, scope: &str) -> usize {
        let Some(p_id) = self.plugin_ids.read().lookup(scope) else {
            return 0;
        };
        self.meta_state
            .read()
            .interners
            .get(&p_id)
            .map(KeyInterner::len)
            .unwrap_or(0)
    }

    pub fn total_interned_key_count(&self) -> usize {
        self.meta_state
            .read()
            .interners
            .values()
            .map(KeyInterner::len)
            .sum()
    }

    pub fn compile_template(&self, def: &TemplateDef) -> CompiledTemplate {
        self.compile_template_with_store_access(def, false)
    }

    pub fn compile_template_with_store_access(
        &self,
        def: &TemplateDef,
        allow_store_read: bool,
    ) -> CompiledTemplate {
        let plugin_id_num = self.intern_plugin(&def.plugin_id);
        let mut meta_state = self.meta_state.write();
        let mut setting_state = self.setting_state.write();
        let meta_interner = meta_state.interners.entry(plugin_id_num).or_default();
        let setting_interner = setting_state.interners.entry(plugin_id_num).or_default();
        CompiledTemplate::compile_with_store_access_scoped(
            def,
            plugin_id_num,
            meta_interner,
            setting_interner,
            allow_store_read,
        )
    }

    fn set_meta_inner(
        &self,
        scope: &str,
        id: Snowflake,
        key: &str,
        value: ExprValue,
        value_bytes: usize,
    ) -> Result<(), BridgeError> {
        if key.len() > MAX_META_KEY_BYTES {
            return Err(BridgeError::QuotaExceeded(format!(
                "metadata key length {} exceeds limit of {} bytes",
                key.len(),
                MAX_META_KEY_BYTES
            )));
        }
        if value_bytes > MAX_META_VALUE_BYTES {
            return Err(BridgeError::QuotaExceeded(format!(
                "metadata value length {} exceeds limit of {} bytes",
                value_bytes, MAX_META_VALUE_BYTES
            )));
        }

        let p_id = self.intern_plugin(scope);
        let mut state = self.meta_state.write();

        let existing_key_id = state
            .interners
            .get(&p_id)
            .and_then(|interner| interner.lookup(key));

        if existing_key_id.is_none() {
            let current_keys = state
                .interners
                .get(&p_id)
                .map(KeyInterner::len)
                .unwrap_or(0);
            if current_keys >= MAX_META_KEYS_PER_PLUGIN {
                return Err(BridgeError::QuotaExceeded(format!(
                    "plugin '{scope}' unique metadata keys ({}) exceed limit of {MAX_META_KEYS_PER_PLUGIN}",
                    current_keys + 1
                )));
            }
        }

        let current_usage = state.usage.get(&p_id).copied().unwrap_or_default();
        let existing_entry_bytes = existing_key_id.and_then(|k_id| {
            state
                .entries
                .get(&(p_id, id))
                .and_then(|entry| entry.size_of(k_id))
        });

        let new_entry_bytes = key.len().saturating_add(value_bytes);
        let (next_entries, next_bytes) = match existing_entry_bytes {
            Some(old_bytes) => (
                current_usage.entries,
                current_usage
                    .bytes
                    .saturating_sub(old_bytes)
                    .saturating_add(new_entry_bytes),
            ),
            None => (
                current_usage.entries.saturating_add(1),
                current_usage.bytes.saturating_add(new_entry_bytes),
            ),
        };

        if next_entries > MAX_META_ENTRIES_PER_PLUGIN {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin '{scope}' metadata entries ({next_entries}) exceed limit of {MAX_META_ENTRIES_PER_PLUGIN}"
            )));
        }
        if next_bytes > MAX_META_BYTES_PER_PLUGIN {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin '{scope}' metadata bytes ({next_bytes}) exceed limit of {MAX_META_BYTES_PER_PLUGIN}"
            )));
        }

        let k_id = match existing_key_id {
            Some(id) => id,
            None => state.interners.entry(p_id).or_default().intern(key),
        };
        let entry = state
            .entries
            .entry((p_id, id))
            .or_insert_with(CompactMetaEntry::new);
        entry.set_with_size(k_id, value, new_entry_bytes as u32);
        state.usage.insert(
            p_id,
            PluginMetaUsage {
                entries: next_entries,
                bytes: next_bytes,
            },
        );
        Ok(())
    }

    pub fn set_meta_value(
        &self,
        scope: &str,
        id: Snowflake,
        key: &str,
        value: ExprValue,
    ) -> Result<(), BridgeError> {
        let value_bytes = expr_value_byte_len(&value);
        self.set_meta_inner(scope, id, key, value, value_bytes)
    }

    pub fn set_meta_json(
        &self,
        scope: &str,
        id: Snowflake,
        key: &str,
        value_json: &str,
    ) -> Result<(), BridgeError> {
        if key.len() > MAX_META_KEY_BYTES {
            return Err(BridgeError::QuotaExceeded(format!(
                "metadata key length {} exceeds limit of {} bytes",
                key.len(),
                MAX_META_KEY_BYTES
            )));
        }
        if value_json.len() > MAX_META_VALUE_BYTES {
            return Err(BridgeError::QuotaExceeded(format!(
                "metadata value length {} exceeds limit of {} bytes",
                value_json.len(),
                MAX_META_VALUE_BYTES
            )));
        }
        let value = parse_expr_value_json(value_json);
        self.set_meta_inner(scope, id, key, value, value_json.len())
    }

    pub fn remove_meta(&self, scope: &str, id: Snowflake, key: &str) {
        let p_id = match self.plugin_ids.read().lookup(scope) {
            Some(id) => id,
            None => return,
        };
        let mut state = self.meta_state.write();
        let k_id = match state.interners.get(&p_id).and_then(|i| i.lookup(key)) {
            Some(id) => id,
            None => return,
        };
        let mut removed_bytes = None;
        let mut empty = false;
        if let Some(entry) = state.entries.get_mut(&(p_id, id)) {
            removed_bytes = entry.remove_with_size(k_id);
            empty = entry.values.is_empty();
        }
        if empty {
            state.entries.remove(&(p_id, id));
        }
        if let Some(bytes) = removed_bytes {
            if let Some(usage) = state.usage.get_mut(&p_id) {
                usage.entries = usage.entries.saturating_sub(1);
                usage.bytes = usage.bytes.saturating_sub(bytes);
                if usage.entries == 0 {
                    state.usage.remove(&p_id);
                }
            }
        }
    }

    /// Clears all metadata entries and non-template-pinned interned keys for `scope`.
    /// Compiled templates referencing pinned keys for `scope` remain valid while loaded.
    pub fn clear_scope(&self, scope: &str) {
        let p_id = match self.plugin_ids.read().lookup(scope) {
            Some(id) => id,
            None => return,
        };
        let mut state = self.meta_state.write();
        state.entries.retain(|(pid, _), _| *pid != p_id);
        state.usage.remove(&p_id);
        let remove_interner = if let Some(interner) = state.interners.get_mut(&p_id) {
            interner.clear_unpinned();
            interner.is_empty()
        } else {
            false
        };
        if remove_interner {
            state.interners.remove(&p_id);
        }
    }

    /// Clears all metadata entries, quota accounting, and all interned meta keys (including
    /// template-pinned keys) for `scope`. Called when a plugin is unmounted and its compiled
    /// templates have been dropped.
    pub fn clear_plugin_meta(&self, scope: &str) {
        let p_id = match self.plugin_ids.read().lookup(scope) {
            Some(id) => id,
            None => return,
        };
        let mut state = self.meta_state.write();
        state.entries.retain(|(pid, _), _| *pid != p_id);
        state.usage.remove(&p_id);
        state.interners.remove(&p_id);
    }

    pub fn set_setting_value(&self, plugin_id: &str, key: &str, value: ExprValue) {
        let p_id = self.intern_plugin(plugin_id);
        let mut state = self.setting_state.write();
        let k_id = state.interners.entry(p_id).or_default().intern(key);
        let list = state.settings.entry(p_id).or_default();
        for (k, v) in list.iter_mut() {
            if *k == k_id {
                *v = value;
                return;
            }
        }
        list.push((k_id, value));
    }

    /// Provides a read-only, plugin-scoped lookup view for `(plugin_id, target_id)`.
    ///
    /// Acquires only read locks for the duration of `f` (never write locks), matching the
    /// plugin-scoped lookup semantics of [`Self::with_eval_env`].
    pub fn with_scoped_lookup<R>(
        &self,
        plugin_id: &str,
        target_id: Snowflake,
        f: impl FnOnce(&FastMetaLookup<'_>) -> R,
    ) -> R {
        let plugin_id_num = self.plugin_ids.read().lookup(plugin_id);
        let meta_state = self.meta_state.read();
        let setting_state = self.setting_state.read();

        let meta_interner = plugin_id_num.and_then(|pid| meta_state.interners.get(&pid));
        let setting_interner = plugin_id_num.and_then(|pid| setting_state.interners.get(&pid));
        let meta = plugin_id_num
            .and_then(|pid| meta_state.entries.get(&(pid, target_id)))
            .map(|e| e.values.as_slice())
            .unwrap_or(&[]);
        let settings_slice = plugin_id_num
            .and_then(|pid| setting_state.settings.get(&pid))
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let lookup = FastMetaLookup {
            meta_interner,
            setting_interner,
            meta,
            settings: settings_slice,
        };
        f(&lookup)
    }

    pub fn with_eval_env<R>(
        &self,
        plugin_id_num: u32,
        target_id: Snowflake,
        store: Option<&dyn ShadowStoreReader>,
        f: impl FnOnce(&LockedTemplateEnv<'_>) -> R,
    ) -> R {
        let meta_state = self.meta_state.read();
        let setting_state = self.setting_state.read();
        let meta_slice = meta_state
            .entries
            .get(&(plugin_id_num, target_id))
            .map(|e| e.values.as_slice())
            .unwrap_or(&[]);
        let settings_slice = setting_state
            .settings
            .get(&plugin_id_num)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let env = LockedTemplateEnv {
            meta: meta_slice,
            settings: settings_slice,
            store,
            target_id,
        };
        f(&env)
    }

    pub fn eval_templates_batch(
        &self,
        templates: &[CompiledTemplate],
        target_id: Snowflake,
        store: Option<&dyn ShadowStoreReader>,
        out: &mut Vec<RenderedTemplate>,
    ) {
        let meta_state = self.meta_state.read();
        let setting_state = self.setting_state.read();
        for template in templates {
            let meta_slice = meta_state
                .entries
                .get(&(template.plugin_id_num, target_id))
                .map(|e| e.values.as_slice())
                .unwrap_or(&[]);
            let settings_slice = setting_state
                .settings
                .get(&template.plugin_id_num)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let env = LockedTemplateEnv {
                meta: meta_slice,
                settings: settings_slice,
                store: store.filter(|_| template.allow_store_read),
                target_id,
            };
            if let Some(rendered) = template.eval(&env) {
                out.push(rendered);
            }
        }
    }

    pub fn eval_template_into_with_locks(
        &self,
        template: &CompiledTemplate,
        target_id: Snowflake,
        store: Option<&dyn ShadowStoreReader>,
        scratch: &mut TemplateScratch,
    ) -> bool {
        let meta_state = self.meta_state.read();
        let setting_state = self.setting_state.read();
        let meta_slice = meta_state
            .entries
            .get(&(template.plugin_id_num, target_id))
            .map(|e| e.values.as_slice())
            .unwrap_or(&[]);
        let settings_slice = setting_state
            .settings
            .get(&template.plugin_id_num)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let env = LockedTemplateEnv {
            meta: meta_slice,
            settings: settings_slice,
            store: store.filter(|_| template.allow_store_read),
            target_id,
        };
        template.eval_into(&env, scratch)
    }
}

/// Read-only, plugin-scoped view into pre-parsed `FastMetaStore` entries and settings.
///
/// Created on the stack by [`FastMetaStore::with_scoped_lookup`] with zero heap allocations.
pub struct FastMetaLookup<'a> {
    meta_interner: Option<&'a KeyInterner>,
    setting_interner: Option<&'a KeyInterner>,
    meta: &'a [(u32, ExprValue)],
    settings: &'a [(u32, ExprValue)],
}

impl<'a> FastMetaLookup<'a> {
    #[inline]
    pub fn get_meta(&self, key: &str) -> Option<&'a ExprValue> {
        let key_id = self.meta_interner?.lookup(key)?;
        for (k, v) in self.meta {
            if *k == key_id {
                return Some(v);
            }
        }
        None
    }

    #[inline]
    pub fn get_setting(&self, key: &str) -> Option<&'a ExprValue> {
        let key_id = self.setting_interner?.lookup(key)?;
        for (k, v) in self.settings {
            if *k == key_id {
                return Some(v);
            }
        }
        None
    }
}

pub struct LockedTemplateEnv<'a> {
    pub meta: &'a [(u32, ExprValue)],
    pub settings: &'a [(u32, ExprValue)],
    pub store: Option<&'a dyn ShadowStoreReader>,
    pub target_id: Snowflake,
}

impl<'a> FastTemplateEnv for LockedTemplateEnv<'a> {
    #[inline]
    fn meta_by_id(&self, key_id: u32) -> Option<EvalRef<'_>> {
        for (k, v) in self.meta {
            if *k == key_id {
                return Some(EvalRef::from_expr_value(v));
            }
        }
        None
    }

    #[inline]
    fn setting_by_id(&self, key_id: u32) -> Option<EvalRef<'_>> {
        for (k, v) in self.settings {
            if *k == key_id {
                return Some(EvalRef::from_expr_value(v));
            }
        }
        None
    }

    #[inline]
    fn store_field(&self, field: StoreFieldId) -> Option<EvalRef<'_>> {
        let store = self.store?;
        let id = self.target_id;
        match field {
            StoreFieldId::MessageDeleted => Some(EvalRef::Bool(store.is_message_deleted(id))),
            StoreFieldId::MessageAuthorId => {
                Some(EvalRef::Int(store.get_message(id)?.author_id as i64))
            }
            StoreFieldId::MessageChannelId => {
                Some(EvalRef::Int(store.get_message(id)?.channel_id as i64))
            }
            StoreFieldId::MessageGuildId => {
                Some(EvalRef::Int(store.get_message(id)?.guild_id? as i64))
            }
            StoreFieldId::MessageType => {
                Some(EvalRef::Int(store.get_message(id)?.message_type as i64))
            }
            StoreFieldId::MessageEdited => {
                Some(EvalRef::Bool(store.get_message(id)?.edited_timestamp.is_some()))
            }
            StoreFieldId::AuthorBot => {
                let author_id = store.get_message(id)?.author_id;
                Some(EvalRef::Bool(store.get_user(author_id)?.bot))
            }
            StoreFieldId::AuthorUsername => {
                let author_id = store.get_message(id)?.author_id;
                Some(EvalRef::Owned(store.get_user(author_id)?.username))
            }
            StoreFieldId::AuthorGlobalName => {
                let author_id = store.get_message(id)?.author_id;
                Some(EvalRef::Owned(store.get_user(author_id)?.global_name?))
            }
            StoreFieldId::AuthorPublicFlags => {
                let author_id = store.get_message(id)?.author_id;
                Some(EvalRef::Int(store.get_user(author_id)?.public_flags as i64))
            }
            StoreFieldId::UserBot => Some(EvalRef::Bool(store.get_user(id)?.bot)),
            StoreFieldId::UserUsername => Some(EvalRef::Owned(store.get_user(id)?.username)),
            StoreFieldId::UserGlobalName => {
                Some(EvalRef::Owned(store.get_user(id)?.global_name?))
            }
            StoreFieldId::UserPublicFlags => {
                Some(EvalRef::Int(store.get_user(id)?.public_flags as i64))
            }
            StoreFieldId::VoiceMuted => Some(EvalRef::Bool(store.get_voice_state(id)?.mute)),
            StoreFieldId::VoiceDeaf => Some(EvalRef::Bool(store.get_voice_state(id)?.deaf)),
            StoreFieldId::VoiceSelfMute => {
                Some(EvalRef::Bool(store.get_voice_state(id)?.self_mute))
            }
            StoreFieldId::VoiceSelfDeaf => {
                Some(EvalRef::Bool(store.get_voice_state(id)?.self_deaf))
            }
            StoreFieldId::VoiceSelfStream => {
                Some(EvalRef::Bool(store.get_voice_state(id)?.self_stream))
            }
            StoreFieldId::VoiceSelfVideo => {
                Some(EvalRef::Bool(store.get_voice_state(id)?.self_video))
            }
            StoreFieldId::PresenceStatus => Some(EvalRef::Owned(store.get_presence(id)?.status)),
            StoreFieldId::PresenceDesktop => {
                Some(EvalRef::Owned(store.get_presence(id)?.desktop_status?))
            }
            StoreFieldId::PresenceMobile => {
                Some(EvalRef::Owned(store.get_presence(id)?.mobile_status?))
            }
            StoreFieldId::PresenceWeb => {
                Some(EvalRef::Owned(store.get_presence(id)?.web_status?))
            }
            StoreFieldId::ChannelType => {
                Some(EvalRef::Int(store.get_channel(id)?.channel_type as i64))
            }
            StoreFieldId::ChannelNsfw => Some(EvalRef::Bool(store.get_channel(id)?.nsfw)),
            StoreFieldId::GuildMemberCount => {
                Some(EvalRef::Int(store.get_guild(id)?.member_count as i64))
            }
        }
    }
}

pub fn parse_expr_value_json(raw: &str) -> ExprValue {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(serde_json::Value::Null) => ExprValue::Null,
        Ok(serde_json::Value::Bool(b)) => ExprValue::Bool(b),
        Ok(serde_json::Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                ExprValue::Int(i)
            } else if let Some(f) = n.as_f64() {
                ExprValue::Float(f)
            } else {
                ExprValue::Null
            }
        }
        Ok(serde_json::Value::String(s)) => ExprValue::Str(s),
        _ => ExprValue::Str(raw.to_owned()),
    }
}

fn format_i64(value: i64, buf: &mut [u8; 24]) -> &str {
    if value == 0 {
        return "0";
    }
    let neg = value < 0;
    let mut n = if neg {
        value.wrapping_neg() as u64
    } else {
        value as u64
    };
    let mut idx = buf.len();
    while n > 0 {
        idx -= 1;
        buf[idx] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    if neg {
        idx -= 1;
        buf[idx] = b'-';
    }
    std::str::from_utf8(&buf[idx..]).unwrap_or("0")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_scoped_lookup_matches_with_eval_env_and_handles_updates_and_removals() {
        let store = FastMetaStore::new();
        // Read-only lookup on unknown plugin/key must return None without mutating interners.
        store.with_scoped_lookup("unknown-plugin", 42, |lookup| {
            assert_eq!(lookup.get_meta("latency_ms"), None);
            assert_eq!(lookup.get_setting("enabled"), None);
        });

        store.set_meta_json("plugin-a", 100, "latency_ms", "250").unwrap();
        store.set_meta_json("plugin-b", 100, "latency_ms", "999").unwrap();
        store.set_setting_value("plugin-a", "enabled", ExprValue::Bool(true));
        store.set_setting_value("plugin-b", "enabled", ExprValue::Bool(false));

        let pid_a = store.intern_plugin("plugin-a");
        let k_latency = store.lookup_meta_key("plugin-a", "latency_ms").unwrap();
        let k_enabled = store.lookup_setting_key("plugin-a", "enabled").unwrap();

        let (env_meta, env_setting) = store.with_eval_env(pid_a, 100, None, |env| {
            (
                env.meta_by_id(k_latency).map(|v| format!("{v:?}")),
                env.setting_by_id(k_enabled).map(|v| format!("{v:?}")),
            )
        });
        store.with_scoped_lookup("plugin-a", 100, |lookup| {
            assert_eq!(lookup.get_meta("latency_ms"), Some(&ExprValue::Int(250)));
            assert_eq!(lookup.get_setting("enabled"), Some(&ExprValue::Bool(true)));
            assert_eq!(lookup.get_meta("missing"), None);
            assert_eq!(
                lookup
                    .get_meta("latency_ms")
                    .map(|v| format!("{:?}", EvalRef::from_expr_value(v))),
                env_meta
            );
            assert_eq!(
                lookup
                    .get_setting("enabled")
                    .map(|v| format!("{:?}", EvalRef::from_expr_value(v))),
                env_setting
            );
        });

        // Update and remove are immediately visible on the next read.
        store.set_meta_json("plugin-a", 100, "latency_ms", "500").unwrap();
        store.set_setting_value("plugin-a", "enabled", ExprValue::Bool(false));
        store.with_scoped_lookup("plugin-a", 100, |lookup| {
            assert_eq!(lookup.get_meta("latency_ms"), Some(&ExprValue::Int(500)));
            assert_eq!(lookup.get_setting("enabled"), Some(&ExprValue::Bool(false)));
        });

        store.remove_meta("plugin-a", 100, "latency_ms");
        store.with_scoped_lookup("plugin-a", 100, |lookup| {
            assert_eq!(lookup.get_meta("latency_ms"), None);
        });
        // Plugin B's metadata must remain isolated and intact.
        store.with_scoped_lookup("plugin-b", 100, |lookup| {
            assert_eq!(lookup.get_meta("latency_ms"), Some(&ExprValue::Int(999)));
            assert_eq!(lookup.get_setting("enabled"), Some(&ExprValue::Bool(false)));
        });
    }

    #[test]
    fn fast_meta_store_enforces_quotas_and_reclaims_keys_while_preserving_pinned_templates() {
        let store = FastMetaStore::new();

        // 1. Oversized key rejected without mutating interner or entries.
        let long_key = "k".repeat(MAX_META_KEY_BYTES + 1);
        assert!(matches!(
            store.set_meta_json("plugin-a", 1, &long_key, "1"),
            Err(BridgeError::QuotaExceeded(_))
        ));
        assert_eq!(store.scope_entry_count("plugin-a"), 0);
        assert_eq!(store.scope_interned_key_count("plugin-a"), 0);

        // 2. Oversized value rejected (both JSON and ExprValue paths).
        let long_val = format!("\"{}\"", "v".repeat(MAX_META_VALUE_BYTES));
        assert!(matches!(
            store.set_meta_json("plugin-a", 1, "ok", &long_val),
            Err(BridgeError::QuotaExceeded(_))
        ));
        assert!(matches!(
            store.set_meta_value(
                "plugin-a",
                1,
                "ok",
                ExprValue::Str("v".repeat(MAX_META_VALUE_BYTES + 1)),
            ),
            Err(BridgeError::QuotaExceeded(_))
        ));
        assert_eq!(store.scope_entry_count("plugin-a"), 0);
        assert_eq!(store.scope_interned_key_count("plugin-a"), 0);

        // 3. Unique interned key cap enforced per plugin.
        for i in 0..MAX_META_KEYS_PER_PLUGIN {
            store
                .set_meta_json("plugin-a", 1, &format!("k_{i}"), "1")
                .expect("within unique key quota");
        }
        assert_eq!(store.scope_interned_key_count("plugin-a"), MAX_META_KEYS_PER_PLUGIN);
        assert!(matches!(
            store.set_meta_json("plugin-a", 1, "k_overflow", "1"),
            Err(BridgeError::QuotaExceeded(_))
        ));
        assert_eq!(store.scope_interned_key_count("plugin-a"), MAX_META_KEYS_PER_PLUGIN);

        // Victim plugin has its own independent key quota.
        store
            .set_meta_json("plugin-b", 1, "victim_key", r#""alive""#)
            .expect("plugin-b unaffected by plugin-a key quota");

        // clear_scope reclaims all unpinned keys and entries for plugin-a.
        store.clear_scope("plugin-a");
        assert_eq!(store.scope_entry_count("plugin-a"), 0);
        assert_eq!(store.scope_byte_count("plugin-a"), 0);
        assert_eq!(store.scope_interned_key_count("plugin-a"), 0);
        assert_eq!(store.scope_entry_count("plugin-b"), 1);

        // 4. Entry count quota enforced, and overwrites do not double-count entries or bytes.
        for i in 0..MAX_META_ENTRIES_PER_PLUGIN {
            store
                .set_meta_json("plugin-a", i as u64 + 1, "k", "1")
                .expect("within entry quota");
        }
        assert_eq!(store.scope_entry_count("plugin-a"), MAX_META_ENTRIES_PER_PLUGIN);
        assert!(matches!(
            store.set_meta_json("plugin-a", 99_999, "k", "1"),
            Err(BridgeError::QuotaExceeded(_))
        ));
        // Overwriting an existing entry succeeds and updates byte count by delta.
        let bytes_before = store.scope_byte_count("plugin-a");
        store
            .set_meta_json("plugin-a", 1, "k", r#""longer-value""#)
            .expect("overwrite existing entry must succeed");
        assert_eq!(store.scope_entry_count("plugin-a"), MAX_META_ENTRIES_PER_PLUGIN);
        assert_eq!(
            store.scope_byte_count("plugin-a"),
            bytes_before - 1 + r#""longer-value""#.len()
        );
        // Removing an entry frees quota for a new entry.
        store.remove_meta("plugin-a", 1, "k");
        assert_eq!(store.scope_entry_count("plugin-a"), MAX_META_ENTRIES_PER_PLUGIN - 1);
        store
            .set_meta_json("plugin-a", 99_999, "k", "1")
            .expect("new entry fits after remove_meta");
        store.clear_scope("plugin-a");

        // 5. Total byte quota enforced per plugin.
        let payload = format!("\"{}\"", "a".repeat(4096));
        let mut accepted = 0usize;
        let mut rejected = false;
        for i in 0..5000u64 {
            match store.set_meta_json("plugin-a", i + 1, "blob", &payload) {
                Ok(()) => accepted += 1,
                Err(BridgeError::QuotaExceeded(_)) => {
                    rejected = true;
                    break;
                }
                Err(other) => panic!("unexpected error: {other}"),
            }
        }
        assert!(rejected, "expected total byte quota rejection");
        assert!(accepted > 0 && accepted < 5000);
        assert!(store.scope_byte_count("plugin-a") <= MAX_META_BYTES_PER_PLUGIN);
        store.clear_scope("plugin-a");

        // 6. Compiled template pinned keys survive clear_scope and are reclaimed on clear_plugin_meta.
        let tpl = TemplateDef {
            plugin_id: "plugin-a".to_owned(),
            slot_id: "message.header".to_owned(),
            when_expr: Some(TemplateExpr::Meta("pinned_key".to_owned())),
            badge_text: Some(TemplateExpr::Meta("pinned_key".to_owned())),
            ..TemplateDef::default()
        };
        let compiled = store.compile_template(&tpl);
        store
            .set_meta_json("plugin-a", 42, "pinned_key", r#""hello""#)
            .unwrap();
        store
            .set_meta_json("plugin-a", 42, "temp_key", r#""ephemeral""#)
            .unwrap();
        assert_eq!(store.scope_interned_key_count("plugin-a"), 2);

        store.clear_scope("plugin-a");
        // Unpinned temp_key was reclaimed, pinned_key remains valid for compiled template.
        assert_eq!(store.scope_entry_count("plugin-a"), 0);
        assert_eq!(store.scope_interned_key_count("plugin-a"), 1);

        store
            .set_meta_json("plugin-a", 42, "pinned_key", r#""world""#)
            .unwrap();
        let mut scratch = TemplateScratch::default();
        assert!(store.eval_template_into_with_locks(&compiled, 42, None, &mut scratch));
        assert_eq!(scratch.text, "world");

        // Dropping template and calling clear_plugin_meta reclaims all keys including pinned.
        drop(compiled);
        store.clear_plugin_meta("plugin-a");
        assert_eq!(store.scope_entry_count("plugin-a"), 0);
        assert_eq!(store.scope_byte_count("plugin-a"), 0);
        assert_eq!(store.scope_interned_key_count("plugin-a"), 0);
        // Plugin B remains intact.
        store.with_scoped_lookup("plugin-b", 1, |lookup| {
            assert_eq!(lookup.get_meta("victim_key"), Some(&ExprValue::Str("alive".to_owned())));
        });
    }
}

