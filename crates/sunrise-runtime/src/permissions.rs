use parking_lot::RwLock;
use std::collections::BTreeSet;
use std::sync::Arc;
use sunrise_abi::{
    BindTarget, HttpMethod, PluginManifest, PluginPermission, RestRequest, UiNode, UiOp,
    is_sensitive_header,
};

use crate::error::RuntimeError;

#[derive(Debug, Clone, Default)]
pub struct TypedServer(Arc<RwLock<Option<String>>>);

impl TypedServer {
    pub fn set(&self, url: &str) {
        let is_url = ["https://", "http://"].iter().any(|scheme| url.trim().starts_with(scheme));
        *self.0.write() = normalize_host(url).ok().filter(|_| is_url);
    }

    pub fn host(&self) -> Option<String> {
        self.0.read().clone()
    }
}

#[derive(Debug, Clone)]
pub struct PermissionBroker {
    plugin_id: String,
    permissions: PluginPermission,
    rest_write_allowed: bool,
    allowed_hosts: BTreeSet<String>,
    typed_server: TypedServer,
    declared_scopes: BTreeSet<String>,
}

impl PermissionBroker {
    pub fn from_manifest(manifest: &PluginManifest) -> Self {
        let mut declared_scopes = BTreeSet::new();
        let perms = manifest.permissions;
        Self::populate_default_scopes(perms, &mut declared_scopes);
        let rest_write_allowed = perms.contains(PluginPermission::REST_SEND);
        if rest_write_allowed {
            declared_scopes.insert("rest:write".to_owned());
        }
        Self {
            plugin_id: manifest.id.clone(),
            permissions: perms,
            rest_write_allowed,
            allowed_hosts: BTreeSet::new(),
            typed_server: TypedServer::default(),
            declared_scopes,
        }
    }

    pub fn from_scopes(
        plugin_id: impl Into<String>,
        scopes: &[&str],
    ) -> Result<Self, RuntimeError> {
        let plugin_id = plugin_id.into();
        let mut permissions = PluginPermission::empty();
        let mut rest_write_allowed = false;
        let mut allowed_hosts = BTreeSet::new();
        let mut declared_scopes = BTreeSet::new();

        for raw in scopes {
            let scope = raw.trim().to_ascii_lowercase();
            if scope.is_empty() {
                continue;
            }
            if let Some(host) = scope
                .strip_prefix("network:")
                .or_else(|| scope.strip_prefix("http:external:"))
            {
                let host = normalize_host(host)?;
                permissions |= PluginPermission::EXTERNAL_FETCH;
                allowed_hosts.insert(host.clone());
                declared_scopes.insert(format!("network:{host}"));
                continue;
            }
            match scope.as_str() {
                "store:read" | "stores:read" => {
                    permissions |= PluginPermission::STORE_READ;
                    declared_scopes.insert("store:read".to_owned());
                }
                "gateway:listen" | "gateway:read" => {
                    permissions |= PluginPermission::GATEWAY_LISTEN;
                    declared_scopes.insert("gateway:listen".to_owned());
                }
                "gateway:mutate" | "gateway:intercept" => {
                    permissions |= PluginPermission::GATEWAY_LISTEN | PluginPermission::GATEWAY_MUTATE;
                    declared_scopes.insert("gateway:listen".to_owned());
                    declared_scopes.insert("gateway:mutate".to_owned());
                }
                "gateway:replay" => {
                    permissions |= PluginPermission::GATEWAY_REPLAY;
                    declared_scopes.insert("gateway:replay".to_owned());
                }
                "rest:send" | "rest:discord" | "rest:read" => {
                    permissions |= PluginPermission::REST_SEND;
                    declared_scopes.insert("rest:send".to_owned());
                }
                "rest:write" => {
                    permissions |= PluginPermission::REST_SEND;
                    rest_write_allowed = true;
                    declared_scopes.insert("rest:send".to_owned());
                    declared_scopes.insert("rest:write".to_owned());
                }
                "rest:intercept" => {
                    permissions |= PluginPermission::REST_INTERCEPT;
                    declared_scopes.insert("rest:intercept".to_owned());
                }
                "ui:slots" | "ui:modal" => {
                    permissions |= PluginPermission::UI_SLOTS;
                    declared_scopes.insert("ui:slots".to_owned());
                }
                "styles:write" | "stylesheets" => {
                    permissions |= PluginPermission::STYLESHEETS;
                    declared_scopes.insert("styles:write".to_owned());
                }
                "storage:kv" | "storage:local" => {
                    permissions |= PluginPermission::STORAGE_KV;
                    declared_scopes.insert("storage:kv".to_owned());
                }
                "storage:secrets" | "storage:secret" => {
                    permissions |= PluginPermission::STORAGE_SECRETS;
                    declared_scopes.insert("storage:secrets".to_owned());
                }
                "commands" => {
                    permissions |= PluginPermission::COMMANDS;
                    declared_scopes.insert("commands".to_owned());
                }
                "keybinds" => {
                    permissions |= PluginPermission::KEYBINDS;
                    declared_scopes.insert("keybinds".to_owned());
                }
                "external:fetch" => {
                    permissions |= PluginPermission::EXTERNAL_FETCH;
                    declared_scopes.insert("external:fetch".to_owned());
                }
                "local:ipc" | "os:rpc" => {
                    permissions |= PluginPermission::LOCAL_IPC;
                    declared_scopes.insert("local:ipc".to_owned());
                }
                "message:box" => {
                    permissions |= PluginPermission::MESSAGE_BOX;
                    declared_scopes.insert("message:box".to_owned());
                }
                "message:send" => {
                    permissions |= PluginPermission::MESSAGE_SEND;
                    declared_scopes.insert("message:send".to_owned());
                }
                "media:control" => {
                    permissions |= PluginPermission::MEDIA_CONTROL;
                    declared_scopes.insert("media:control".to_owned());
                }
                "account:actions" => {
                    permissions |= PluginPermission::ACCOUNT_ACTIONS;
                    declared_scopes.insert("account:actions".to_owned());
                }
                "voice:volume" => {
                    permissions |= PluginPermission::VOICE_VOLUME;
                    declared_scopes.insert("voice:volume".to_owned());
                }
                other => {
                    return Err(RuntimeError::PermissionDenied(format!(
                        "{plugin_id}: unknown capability scope '{other}'"
                    )));
                }
            }
        }

        Ok(Self {
            plugin_id,
            permissions,
            rest_write_allowed,
            allowed_hosts,
            typed_server: TypedServer::default(),
            declared_scopes,
        })
    }

    pub fn with_allowed_hosts<I, S>(mut self, hosts: I) -> Result<Self, RuntimeError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for raw in hosts {
            let host = normalize_host(raw.as_ref())?;
            self.allowed_hosts.insert(host.clone());
            self.declared_scopes.insert(format!("network:{host}"));
        }
        Ok(self)
    }

    pub fn with_typed_server(mut self, server: TypedServer) -> Self {
        self.typed_server = server;
        self
    }

    pub fn with_plugin_id(mut self, plugin_id: impl Into<String>) -> Self {
        self.plugin_id = plugin_id.into();
        self
    }

    pub fn with_rest_write(mut self, allowed: bool) -> Self {
        self.rest_write_allowed = allowed;
        if allowed {
            self.declared_scopes.insert("rest:write".to_owned());
        } else {
            self.declared_scopes.remove("rest:write");
        }
        self
    }

    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    pub fn permissions(&self) -> PluginPermission {
        self.permissions
    }

    pub fn capabilities(&self) -> Vec<String> {
        self.declared_scopes.iter().cloned().collect()
    }

    pub fn has(&self, required: PluginPermission) -> bool {
        self.permissions.contains(required)
    }

    pub fn require(&self, required: PluginPermission, op: &str) -> Result<(), RuntimeError> {
        if self.permissions.contains(required) {
            return Ok(());
        }
        Err(RuntimeError::PermissionDenied(format!(
            "{}: missing permission {required:?} for {op}",
            self.plugin_id
        )))
    }

    pub fn check_scope(&self, scope: &str) -> Result<(), RuntimeError> {
        let normalized = scope.trim().to_ascii_lowercase();
        if let Some(host) = normalized
            .strip_prefix("network:")
            .or_else(|| normalized.strip_prefix("http:external:"))
        {
            return self.check_network_host(host).map(|_| ());
        }
        let canonical = match normalized.as_str() {
            "gateway:read" => "gateway:listen",
            "gateway:intercept" => "gateway:mutate",
            "stores:read" => "store:read",
            "rest:discord" | "rest:read" => "rest:send",
            "stylesheets" => "styles:write",
            "storage:local" => "storage:kv",
            "storage:secret" => "storage:secrets",
            "os:rpc" => "local:ipc",
            other => other,
        };
        if canonical == "rest:write" {
            if self.rest_write_allowed && self.permissions.contains(PluginPermission::REST_SEND) {
                return Ok(());
            }
            return Err(RuntimeError::PermissionDenied(format!(
                "{}: undeclared scope 'rest:write'",
                self.plugin_id
            )));
        }
        if self.declared_scopes.contains(canonical) {
            return Ok(());
        }
        Err(RuntimeError::PermissionDenied(format!(
            "{}: undeclared scope '{normalized}'",
            self.plugin_id
        )))
    }

    pub fn check_rest_request(&self, req: &RestRequest) -> Result<RestRequest, RuntimeError> {
        self.require(PluginPermission::REST_SEND, "rest.send")?;
        if matches!(
            req.method,
            HttpMethod::Post | HttpMethod::Put | HttpMethod::Patch | HttpMethod::Delete
        ) && !self.rest_write_allowed
        {
            return Err(RuntimeError::PermissionDenied(format!(
                "{}: undeclared scope 'rest:write' for {} {}",
                self.plugin_id,
                req.method.as_str(),
                req.path
            )));
        }
        if !req.path.starts_with('/') || req.path.contains("://") {
            return Err(RuntimeError::InvalidArgument(format!(
                "rest path must be relative starting with '/': {}",
                req.path
            )));
        }
        if req.path.contains("..") {
            return Err(RuntimeError::InvalidArgument(format!(
                "rest path must not contain traversal: {}",
                req.path
            )));
        }
        let mut scrubbed = req.clone();
        scrubbed.headers.retain(|k, _| !is_sensitive_header(k));
        Ok(scrubbed)
    }

    pub fn check_network_url(&self, raw_url: &str) -> Result<String, RuntimeError> {
        self.require(PluginPermission::EXTERNAL_FETCH, "fetch")?;
        let trimmed = raw_url.trim();
        let after_scheme = trimmed
            .strip_prefix("https://")
            .or_else(|| trimmed.strip_prefix("http://"))
            .ok_or_else(|| {
                RuntimeError::PermissionDenied(format!(
                    "{}: fetch requires http(s) scheme",
                    self.plugin_id
                ))
            })?;
        let authority = after_scheme
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default();
        if authority.contains('@') {
            return Err(RuntimeError::PermissionDenied(format!(
                "{}: userinfo in url is forbidden",
                self.plugin_id
            )));
        }
        let host = if authority.starts_with('[') {
            authority
                .split(']')
                .next()
                .map(|s| format!("{s}]"))
                .unwrap_or_default()
        } else {
            authority.split(':').next().unwrap_or_default().to_owned()
        };
        let normalized = self.check_network_host(&host)?;
        Ok(normalized)
    }

    pub fn check_network_host(&self, raw_host: &str) -> Result<String, RuntimeError> {
        if !self.permissions.contains(PluginPermission::EXTERNAL_FETCH) {
            return Err(RuntimeError::PermissionDenied(format!(
                "{}: undeclared scope 'network:{raw_host}'",
                self.plugin_id
            )));
        }
        let host = normalize_host(raw_host)?;
        if self.allowed_hosts.contains(&host) || self.typed_server.host().as_ref() == Some(&host) {
            return Ok(host);
        }
        Err(RuntimeError::PermissionDenied(format!(
            "{}: undeclared scope 'network:{host}'",
            self.plugin_id
        )))
    }

    fn populate_default_scopes(perms: PluginPermission, out: &mut BTreeSet<String>) {
        if perms.contains(PluginPermission::STORE_READ) {
            out.insert("store:read".to_owned());
        }
        if perms.contains(PluginPermission::GATEWAY_LISTEN) {
            out.insert("gateway:listen".to_owned());
        }
        if perms.contains(PluginPermission::GATEWAY_MUTATE) {
            out.insert("gateway:mutate".to_owned());
        }
        if perms.contains(PluginPermission::GATEWAY_REPLAY) {
            out.insert("gateway:replay".to_owned());
        }
        if perms.contains(PluginPermission::REST_SEND) {
            out.insert("rest:send".to_owned());
        }
        if perms.contains(PluginPermission::REST_INTERCEPT) {
            out.insert("rest:intercept".to_owned());
        }
        if perms.contains(PluginPermission::UI_SLOTS) {
            out.insert("ui:slots".to_owned());
        }
        if perms.contains(PluginPermission::STYLESHEETS) {
            out.insert("styles:write".to_owned());
        }
        if perms.contains(PluginPermission::STORAGE_KV) {
            out.insert("storage:kv".to_owned());
        }
        if perms.contains(PluginPermission::STORAGE_SECRETS) {
            out.insert("storage:secrets".to_owned());
        }
        if perms.contains(PluginPermission::COMMANDS) {
            out.insert("commands".to_owned());
        }
        if perms.contains(PluginPermission::KEYBINDS) {
            out.insert("keybinds".to_owned());
        }
        if perms.contains(PluginPermission::EXTERNAL_FETCH) {
            out.insert("external:fetch".to_owned());
        }
        if perms.contains(PluginPermission::LOCAL_IPC) {
            out.insert("local:ipc".to_owned());
        }
        if perms.contains(PluginPermission::MESSAGE_BOX) {
            out.insert("message:box".to_owned());
        }
        if perms.contains(PluginPermission::MESSAGE_SEND) {
            out.insert("message:send".to_owned());
        }
        if perms.contains(PluginPermission::MEDIA_CONTROL) {
            out.insert("media:control".to_owned());
        }
        if perms.contains(PluginPermission::ACCOUNT_ACTIONS) {
            out.insert("account:actions".to_owned());
        }
        if perms.contains(PluginPermission::VOICE_VOLUME) {
            out.insert("voice:volume".to_owned());
        }
    }
}

fn normalize_host(raw: &str) -> Result<String, RuntimeError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let stripped = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(&trimmed);
    let authority = stripped
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host = if authority.starts_with('[') {
        authority
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    if host.is_empty() || host.contains('*') || host.contains(' ') {
        return Err(RuntimeError::InvalidArgument(format!(
            "invalid host scope: '{raw}'"
        )));
    }
    Ok(host.to_owned())
}

/// Validates that a caller-supplied namespace/scope either omits the scope
/// (`None` or `Some("")`) or matches the authenticated `caller_id`.
/// Returns `caller_id` on success, or `RuntimeError::PermissionDenied` if the
/// caller attempted to target another plugin's namespace.
pub fn enforce_caller_scope<'a>(
    caller_id: &'a str,
    requested_scope: Option<&str>,
) -> Result<&'a str, RuntimeError> {
    match requested_scope {
        None | Some("") => Ok(caller_id),
        Some(scope) if scope == caller_id => Ok(caller_id),
        Some(other) => Err(RuntimeError::PermissionDenied(format!(
            "{caller_id}: cross-plugin scope '{other}' is not allowed"
        ))),
    }
}

/// Forces any `BindTarget::Setting` on a `UiNode` to be bound to `caller_id`.
pub fn sanitize_ui_node(node: &mut UiNode, caller_id: &str) {
    if let Some(BindTarget::Setting { plugin_id, .. }) = &mut node.bind {
        *plugin_id = caller_id.to_owned();
    }
}

/// Forces any `BindTarget::Setting` across a slice of `UiNode`s to `caller_id`.
pub fn sanitize_ui_nodes(nodes: &mut [UiNode], caller_id: &str) {
    for node in nodes {
        sanitize_ui_node(node, caller_id);
    }
}

/// Forces any `BindTarget::Setting` inside a slice of `UiOp`s to `caller_id`.
pub fn sanitize_ui_ops(ops: &mut [UiOp], caller_id: &str) {
    for op in ops {
        match op {
            UiOp::ReplaceTree { nodes, .. } => sanitize_ui_nodes(nodes, caller_id),
            UiOp::UpsertNode(node) => sanitize_ui_node(node, caller_id),
            UiOp::RemoveNode(_) | UiOp::PatchStyle { .. } | UiOp::SetChildren { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforce_caller_scope_allows_empty_or_self_and_rejects_other() {
        assert_eq!(enforce_caller_scope("plugin-a", None).unwrap(), "plugin-a");
        assert_eq!(
            enforce_caller_scope("plugin-a", Some("")).unwrap(),
            "plugin-a"
        );
        assert_eq!(
            enforce_caller_scope("plugin-a", Some("plugin-a")).unwrap(),
            "plugin-a"
        );
        let err = enforce_caller_scope("plugin-a", Some("plugin-b")).unwrap_err();
        assert!(matches!(err, RuntimeError::PermissionDenied(_)));
    }

    #[test]
    fn sanitize_ui_ops_forces_setting_bind_plugin_id_and_preserves_local() {
        let mut ops = vec![
            UiOp::ReplaceTree {
                root: Some(1),
                nodes: vec![
                    UiNode {
                        id: 1,
                        bind: Some(BindTarget::Setting {
                            plugin_id: "plugin-b".to_owned(),
                            key: "secret_key".to_owned(),
                        }),
                        ..UiNode::default()
                    },
                    UiNode {
                        id: 2,
                        bind: Some(BindTarget::Local {
                            surface_id: "surf".to_owned(),
                            key: "k".to_owned(),
                        }),
                        ..UiNode::default()
                    },
                ],
            },
            UiOp::UpsertNode(UiNode {
                id: 3,
                bind: Some(BindTarget::Setting {
                    plugin_id: String::new(),
                    key: "empty_id".to_owned(),
                }),
                ..UiNode::default()
            }),
        ];

        sanitize_ui_ops(&mut ops, "plugin-a");

        match &ops[0] {
            UiOp::ReplaceTree { nodes, .. } => {
                assert_eq!(
                    nodes[0].bind,
                    Some(BindTarget::Setting {
                        plugin_id: "plugin-a".to_owned(),
                        key: "secret_key".to_owned(),
                    })
                );
                assert_eq!(
                    nodes[1].bind,
                    Some(BindTarget::Local {
                        surface_id: "surf".to_owned(),
                        key: "k".to_owned(),
                    })
                );
            }
            _ => panic!("expected ReplaceTree"),
        }
        match &ops[1] {
            UiOp::UpsertNode(node) => {
                assert_eq!(
                    node.bind,
                    Some(BindTarget::Setting {
                        plugin_id: "plugin-a".to_owned(),
                        key: "empty_id".to_owned(),
                    })
                );
            }
            _ => panic!("expected UpsertNode"),
        }
    }
}
