use rustc_hash::FxHashMap;
use std::fmt::Write as _;
use std::sync::Arc;
use parking_lot::RwLock;
use sunrise_abi::{
    ColorValue, ExprValue, ShadowStoreReader, Snowflake, StyleProps, TemplateDef, TemplateExpr,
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
    keys: Vec<Arc<str>>,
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
        }
    }

    pub fn intern(&mut self, key: &str) -> u32 {
        if let Some(&id) = self.map.get(key) {
            return id;
        }
        let arc: Arc<str> = Arc::from(key);
        let id = self.keys.len() as u32;
        self.keys.push(arc.clone());
        self.map.insert(arc, id);
        id
    }

    #[inline]
    pub fn lookup(&self, key: &str) -> Option<u32> {
        self.map.get(key).copied()
    }

    #[inline]
    pub fn resolve(&self, id: u32) -> Option<&str> {
        self.keys.get(id as usize).map(AsRef::as_ref)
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
}

impl CompactMetaEntry {
    #[inline]
    pub fn get(&self, key_id: u32) -> Option<&ExprValue> {
        for (k, v) in &self.values {
            if *k == key_id {
                return Some(v);
            }
        }
        None
    }

    pub fn set(&mut self, key_id: u32, value: ExprValue) {
        for (k, v) in &mut self.values {
            if *k == key_id {
                *v = value;
                return;
            }
        }
        self.values.push((key_id, value));
    }

    pub fn remove(&mut self, key_id: u32) {
        self.values.retain(|(k, _)| *k != key_id);
    }
}

pub struct FastMetaStore {
    interner: RwLock<KeyInterner>,
    plugin_ids: RwLock<KeyInterner>,
    entries: RwLock<FxHashMap<(u32, Snowflake), CompactMetaEntry>>,
    settings: RwLock<FxHashMap<u32, Vec<(u32, ExprValue)>>>,
}

impl Default for FastMetaStore {
    fn default() -> Self {
        Self::new()
    }
}

impl FastMetaStore {
    pub fn new() -> Self {
        Self {
            interner: RwLock::new(KeyInterner::new()),
            plugin_ids: RwLock::new(KeyInterner::new()),
            entries: RwLock::new(FxHashMap::default()),
            settings: RwLock::new(FxHashMap::default()),
        }
    }

    pub fn intern_plugin(&self, plugin_id: &str) -> u32 {
        self.plugin_ids.write().intern(plugin_id)
    }

    pub fn intern_key(&self, key: &str) -> u32 {
        self.interner.write().intern(key)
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
        let mut interner = self.interner.write();
        CompiledTemplate::compile_with_store_access(def, plugin_id_num, &mut interner, allow_store_read)
    }

    pub fn set_meta_value(&self, scope: &str, id: Snowflake, key: &str, value: ExprValue) {
        let p_id = self.intern_plugin(scope);
        let k_id = self.intern_key(key);
        let mut map = self.entries.write();
        let entry = map
            .entry((p_id, id))
            .or_insert_with(|| CompactMetaEntry { values: Vec::new() });
        entry.set(k_id, value);
    }

    pub fn set_meta_json(&self, scope: &str, id: Snowflake, key: &str, value_json: &str) {
        let value = parse_expr_value_json(value_json);
        self.set_meta_value(scope, id, key, value);
    }

    pub fn remove_meta(&self, scope: &str, id: Snowflake, key: &str) {
        let p_id = match self.plugin_ids.read().lookup(scope) {
            Some(id) => id,
            None => return,
        };
        let k_id = match self.interner.read().lookup(key) {
            Some(id) => id,
            None => return,
        };
        let mut map = self.entries.write();
        if let Some(entry) = map.get_mut(&(p_id, id)) {
            entry.remove(k_id);
            if entry.values.is_empty() {
                map.remove(&(p_id, id));
            }
        }
    }

    pub fn clear_scope(&self, scope: &str) {
        let p_id = match self.plugin_ids.read().lookup(scope) {
            Some(id) => id,
            None => return,
        };
        self.entries.write().retain(|(pid, _), _| *pid != p_id);
    }

    pub fn set_setting_value(&self, plugin_id: &str, key: &str, value: ExprValue) {
        let p_id = self.intern_plugin(plugin_id);
        let k_id = self.intern_key(key);
        let mut map = self.settings.write();
        let list = map.entry(p_id).or_default();
        for (k, v) in list.iter_mut() {
            if *k == k_id {
                *v = value;
                return;
            }
        }
        list.push((k_id, value));
    }

    pub fn set_setting_json(&self, plugin_id: &str, key: &str, value_json: &str) {
        self.set_setting_value(plugin_id, key, parse_expr_value_json(value_json));
    }

    pub fn clear_settings(&self, plugin_id: &str) {
        if let Some(p_id) = self.plugin_ids.read().lookup(plugin_id) {
            self.settings.write().remove(&p_id);
        }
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
        let interner = self.interner.read();
        let entries = self.entries.read();
        let settings = self.settings.read();

        let meta = plugin_id_num
            .and_then(|pid| entries.get(&(pid, target_id)))
            .map(|e| e.values.as_slice())
            .unwrap_or(&[]);
        let settings_slice = plugin_id_num
            .and_then(|pid| settings.get(&pid))
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let lookup = FastMetaLookup {
            interner: &interner,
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
        let entries = self.entries.read();
        let settings = self.settings.read();
        let meta_slice = entries
            .get(&(plugin_id_num, target_id))
            .map(|e| e.values.as_slice())
            .unwrap_or(&[]);
        let settings_slice = settings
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
        let entries = self.entries.read();
        let settings = self.settings.read();
        for template in templates {
            let meta_slice = entries
                .get(&(template.plugin_id_num, target_id))
                .map(|e| e.values.as_slice())
                .unwrap_or(&[]);
            let settings_slice = settings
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
        let entries = self.entries.read();
        let settings = self.settings.read();
        let meta_slice = entries
            .get(&(template.plugin_id_num, target_id))
            .map(|e| e.values.as_slice())
            .unwrap_or(&[]);
        let settings_slice = settings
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
    interner: &'a KeyInterner,
    meta: &'a [(u32, ExprValue)],
    settings: &'a [(u32, ExprValue)],
}

impl<'a> FastMetaLookup<'a> {
    #[inline]
    pub fn get_meta(&self, key: &str) -> Option<&'a ExprValue> {
        let key_id = self.interner.lookup(key)?;
        for (k, v) in self.meta {
            if *k == key_id {
                return Some(v);
            }
        }
        None
    }

    #[inline]
    pub fn get_setting(&self, key: &str) -> Option<&'a ExprValue> {
        let key_id = self.interner.lookup(key)?;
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

        store.set_meta_json("plugin-a", 100, "latency_ms", "250");
        store.set_meta_json("plugin-b", 100, "latency_ms", "999");
        store.set_setting_value("plugin-a", "enabled", ExprValue::Bool(true));
        store.set_setting_value("plugin-b", "enabled", ExprValue::Bool(false));

        let pid_a = store.intern_plugin("plugin-a");
        let k_latency = store.intern_key("latency_ms");
        let k_enabled = store.intern_key("enabled");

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
        store.set_meta_json("plugin-a", 100, "latency_ms", "500");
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
}

