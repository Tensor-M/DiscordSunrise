use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::store::Snowflake;
use crate::ui::HandlerId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DispatchPhase {
    BeforeOrig,
    InOrig,
    AfterOrig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GatewayInterceptOutcome {
    Pass,
    MutateJson(String),
    Drop,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayEvent {
    pub name: String,
    pub domain_id: u8,
    pub payload_json: String,
    pub seq: Option<u64>,
    pub synthetic: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct GatewayEventRef<'a> {
    pub name: &'a str,
    pub domain_id: u8,
    pub payload_json: &'a str,
    pub seq: Option<u64>,
    pub synthetic: bool,
}

impl GatewayEvent {
    pub fn as_ref(&self) -> GatewayEventRef<'_> {
        GatewayEventRef {
            name: &self.name,
            domain_id: self.domain_id,
            payload_json: &self.payload_json,
            seq: self.seq,
            synthetic: self.synthetic,
        }
    }
}

impl<'a> GatewayEventRef<'a> {
    pub fn to_owned(&self) -> GatewayEvent {
        GatewayEvent {
            name: self.name.to_owned(),
            domain_id: self.domain_id,
            payload_json: self.payload_json.to_owned(),
            seq: self.seq,
            synthetic: self.synthetic,
        }
    }
}

pub fn is_login_event(name: &str) -> bool {
    name.eq_ignore_ascii_case("READY") || name.eq_ignore_ascii_case("READY_SUPPLEMENTAL")
}

fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_path_segment(segment: &str) -> Option<String> {
    let bytes = segment.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = decode_hex_nibble(bytes[i + 1])?;
            let lo = decode_hex_nibble(bytes[i + 2])?;
            i += 3;
            (hi << 4) | lo
        } else {
            let b = bytes[i];
            i += 1;
            b
        };
        if byte == b'/'
            || byte == b'\\'
            || byte == b'\0'
            || byte.is_ascii_control()
            || byte == b'%'
        {
            return None;
        }
        decoded.push(byte);
    }
    let text = String::from_utf8(decoded).ok()?;
    Some(text.to_ascii_lowercase())
}

pub fn is_sensitive_rest_path(raw_path: &str) -> bool {
    let trimmed = raw_path.trim();
    if trimmed.is_empty()
        || trimmed.contains("://")
        || trimmed.contains('\\')
        || trimmed.contains('\r')
        || trimmed.contains('\n')
        || trimmed.contains('\0')
    {
        return true;
    }

    let path_only = trimmed.split(['?', '#']).next().unwrap_or("");
    if path_only.is_empty() {
        return true;
    }

    let mut segments = Vec::new();
    for raw_segment in path_only.split('/').filter(|s| !s.is_empty()) {
        let Some(decoded) = decode_path_segment(raw_segment) else {
            return true;
        };
        if decoded == "." || decoded.contains("..") {
            return true;
        }
        segments.push(decoded);
    }

    let rest = if segments.first().map(String::as_str) == Some("api") {
        match segments.get(1).map(String::as_str) {
            Some(ver)
                if ver.starts_with('v')
                    && ver.len() >= 2
                    && ver[1..].bytes().all(|b| b.is_ascii_digit()) =>
            {
                &segments[2..]
            }
            _ => &segments[1..],
        }
    } else {
        &segments[..]
    };

    match rest.first().map(String::as_str) {
        Some(
            "auth" | "oauth2" | "remote-auth" | "mfa" | "phone-verifications" | "billing"
            | "connections",
        ) => true,
        Some("users") => {
            matches!(rest.get(1).map(String::as_str), Some("@me"))
                && matches!(
                    rest.get(2).map(String::as_str),
                    None | Some(
                        "mfa"
                            | "tokens"
                            | "billing"
                            | "connections"
                            | "sessions"
                            | "phone"
                            | "email"
                            | "delete"
                            | "disable"
                            | "harvest"
                            | "remote-auth"
                    )
                )
        }
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntheticReplayRequest {
    pub event_name: String,
    pub payload_json: String,
    pub source_plugin: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl HttpMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "GET" => Some(Self::Get),
            "POST" => Some(Self::Post),
            "PUT" => Some(Self::Put),
            "PATCH" => Some(Self::Patch),
            "DELETE" => Some(Self::Delete),
            _ => None,
        }
    }
}

pub fn is_sensitive_header(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "authorization"
            | "cookie"
            | "set-cookie"
            | "set-cookie2"
            | "proxy-authorization"
            | "x-discord-mfa-authorization"
            | "x-super-properties"
            | "x-discord-properties"
            | "x-fingerprint"
            | "x-installation-id"
            | "x-debug-options"
            | "x-context-properties"
    )
}

pub fn is_forbidden_plugin_header(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "upgrade"
            | "te"
            | "keep-alive"
            | "proxy-connection"
            | "trailer"
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestRequest {
    pub method: HttpMethod,
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
}

impl RestRequest {
    pub fn scrub_sensitive_headers(&mut self) {
        self.headers.retain(|k, _| !is_sensitive_header(k));
    }

    pub fn scrubbed(mut self) -> Self {
        self.scrub_sensitive_headers();
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

impl RestResponse {
    pub fn scrub_sensitive_headers(&mut self) {
        self.headers.retain(|k, _| !is_sensitive_header(k));
    }

    pub fn scrubbed(mut self) -> Self {
        self.scrub_sensitive_headers();
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandOptionType {
    String,
    Integer,
    Boolean,
    User,
    Channel,
    Role,
    Number,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CommandChoiceValue {
    Integer(i64),
    Number(f64),
    String(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandChoice {
    pub name: String,
    pub value: CommandChoiceValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandOption {
    pub name: String,
    pub description: String,
    pub option_type: CommandOptionType,
    pub required: bool,
    #[serde(default)]
    pub choices: Vec<CommandChoice>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandDef {
    #[serde(default)]
    pub plugin_id: String,
    pub name: String,
    pub description: String,
    pub options: Vec<CommandOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandInvocation {
    pub command_name: String,
    pub channel_id: Option<Snowflake>,
    pub guild_id: Option<Snowflake>,
    pub args_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandResult {
    pub ok: bool,
    pub reply_text: Option<String>,
    pub send_content: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EndpointRuleAction {
    #[serde(rename = "drop", alias = "Drop")]
    Drop,
    #[serde(rename = "pass", alias = "Pass")]
    Pass,
}

pub const MAX_ENDPOINT_RULES_PER_PLUGIN: usize = 256;
pub const MAX_ENDPOINT_RULE_ID_LEN: usize = 128;
pub const MAX_ENDPOINT_METHOD_LEN: usize = 16;
pub const MAX_ENDPOINT_PATH_PATTERN_LEN: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointRuleSpec {
    #[serde(alias = "id")]
    pub rule_id: String,
    #[serde(default)]
    pub plugin_id: String,
    pub method: String,
    pub path_pattern: String,
    pub action: EndpointRuleAction,
}

pub fn validate_endpoint_rule_spec(spec: &EndpointRuleSpec) -> Result<(), String> {
    if spec.rule_id.trim().is_empty() {
        return Err("endpoint rule_id must not be empty".to_owned());
    }
    if spec.rule_id.len() > MAX_ENDPOINT_RULE_ID_LEN {
        return Err(format!(
            "endpoint rule_id exceeds maximum length of {MAX_ENDPOINT_RULE_ID_LEN} bytes (got {} bytes)",
            spec.rule_id.len()
        ));
    }
    if spec.rule_id.chars().any(char::is_control) {
        return Err("endpoint rule_id must not contain control characters".to_owned());
    }

    if spec.method.trim().is_empty() {
        return Err("endpoint rule method must not be empty".to_owned());
    }
    if spec.method.len() > MAX_ENDPOINT_METHOD_LEN {
        return Err(format!(
            "endpoint rule method exceeds maximum length of {MAX_ENDPOINT_METHOD_LEN} bytes (got {} bytes)",
            spec.method.len()
        ));
    }
    if spec.method.chars().any(char::is_control) {
        return Err("endpoint rule method must not contain control characters".to_owned());
    }

    if spec.path_pattern.trim().is_empty() {
        return Err("endpoint rule path_pattern must not be empty".to_owned());
    }
    if spec.path_pattern.len() > MAX_ENDPOINT_PATH_PATTERN_LEN {
        return Err(format!(
            "endpoint rule path_pattern exceeds maximum length of {MAX_ENDPOINT_PATH_PATTERN_LEN} bytes (got {} bytes)",
            spec.path_pattern.len()
        ));
    }
    if spec.path_pattern.chars().any(char::is_control) {
        return Err("endpoint rule path_pattern must not contain control characters".to_owned());
    }

    Ok(())
}

impl EndpointRuleSpec {
    pub fn matches_method(&self, method: &str) -> bool {
        let trimmed = self.method.trim();
        trimmed == "*" || trimmed.eq_ignore_ascii_case(method.trim())
    }

    pub fn matches(&self, method: &str, path: &str) -> bool {
        self.matches_method(method) && matches_endpoint_path_pattern(&self.path_pattern, path)
    }

    pub fn specificity(&self) -> (usize, usize) {
        let norm = normalize_endpoint_path(&self.path_pattern);
        let mut literals = 0usize;
        let mut single_or_literal = 0usize;
        for seg in norm.split('/').filter(|s| !s.is_empty()) {
            if seg == "**" {
                continue;
            }
            single_or_literal += 1;
            if seg != "*" {
                literals += 1;
            }
        }
        (literals, single_or_literal)
    }
}

pub fn normalize_endpoint_path(raw: &str) -> &str {
    let without_query = raw.split('?').next().unwrap_or(raw).trim();
    let trimmed = without_query.trim_start_matches('/');
    if let Some(rest) = trimmed.strip_prefix("api/") {
        if let Some((ver, tail)) = rest.split_once('/') {
            if ver.starts_with('v')
                && ver.len() >= 2
                && ver[1..].bytes().all(|b| b.is_ascii_digit())
            {
                return tail.trim_matches('/');
            }
        }
    }
    trimmed.trim_matches('/')
}

pub fn matches_endpoint_path_pattern(pattern: &str, path: &str) -> bool {
    let pat_norm = normalize_endpoint_path(pattern);
    let path_norm = normalize_endpoint_path(path);
    let pat_segs: Vec<&str> = pat_norm.split('/').filter(|s| !s.is_empty()).collect();
    let path_segs: Vec<&str> = path_norm.split('/').filter(|s| !s.is_empty()).collect();
    match_segments(&pat_segs, &path_segs)
}

fn match_segments(pat: &[&str], path: &[&str]) -> bool {
    let mut pi = 0usize;
    let mut si = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_si = 0usize;

    while si < path.len() {
        if pi < pat.len() && pat[pi] == "**" {
            star_pi = Some(pi);
            star_si = si;
            pi += 1;
        } else if pi < pat.len() && (pat[pi] == "*" || pat[pi] == path[si]) {
            pi += 1;
            si += 1;
        } else if let Some(sp) = star_pi {
            star_si += 1;
            si = star_si;
            pi = sp + 1;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == "**" {
        pi += 1;
    }
    pi == pat.len()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeybindDef {
    pub action_id: String,
    pub plugin_id: String,
    pub label: String,
    pub shortcut: String,
    /// Gets a click when the shortcut is pressed.
    #[serde(default)]
    pub handler_id: Option<HandlerId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReplyTo {
    Older,
    Newer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyMove {
    pub to: ReplyTo,
    pub ping: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeleteKey {
    Backspace,
    Delete,
}
