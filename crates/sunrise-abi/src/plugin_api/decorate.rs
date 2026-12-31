use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::bridge::BridgeError;
use crate::store::Snowflake;
use crate::ui::{HandlerId, NodeId, StyleProps, UiNode};

pub const MAX_DECORATORS_PER_PLUGIN: usize = 16;
pub const MAX_GLOBAL_DECORATORS: usize = 256;
pub const MAX_DECORATOR_PREFIX_LEN: usize = 128;
pub const MAX_DECORATOR_BEFORE_NAMES: usize = 16;
pub const MAX_DECORATIONS_PER_BATCH: usize = 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecorationPlace {
    #[default]
    End,
    Name,
    Before {
        names: Vec<String>,
        #[serde(default)]
        without: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecoratorSpec {
    pub plugin_id: String,
    pub handler_id: HandlerId,
    pub prefix: String,
    #[serde(default)]
    pub place: DecorationPlace,
}

/// Validates a `DecoratorSpec` before registration.
pub fn validate_decorator_spec(spec: &DecoratorSpec) -> Result<(), BridgeError> {
    if spec.plugin_id.trim().is_empty() || spec.plugin_id.chars().any(char::is_control) {
        return Err(BridgeError::InvalidArgument(format!(
            "invalid plugin_id for decorator: {:?}",
            spec.plugin_id
        )));
    }
    if spec.prefix.is_empty() {
        return Err(BridgeError::InvalidArgument(
            "gui.decorate needs the start of a name".to_owned(),
        ));
    }
    if spec.prefix.len() > MAX_DECORATOR_PREFIX_LEN {
        return Err(BridgeError::InvalidArgument(format!(
            "decorator prefix exceeds maximum length of {MAX_DECORATOR_PREFIX_LEN} bytes (got {} bytes)",
            spec.prefix.len()
        )));
    }
    if spec.prefix.chars().any(char::is_control) {
        return Err(BridgeError::InvalidArgument(format!(
            "decorator prefix must not contain control characters: {:?}",
            spec.prefix
        )));
    }
    if let DecorationPlace::Before { names, without } = &spec.place {
        if names.len() > MAX_DECORATOR_BEFORE_NAMES {
            return Err(BridgeError::InvalidArgument(format!(
                "decorator place.before.names exceeds maximum of {MAX_DECORATOR_BEFORE_NAMES} entries (got {})",
                names.len()
            )));
        }
        for name in names {
            if name.is_empty() {
                return Err(BridgeError::InvalidArgument(
                    "decorator place.before.names entries must not be empty".to_owned(),
                ));
            }
            if name.len() > MAX_DECORATOR_PREFIX_LEN {
                return Err(BridgeError::InvalidArgument(format!(
                    "decorator place.before.names entry exceeds maximum length of {MAX_DECORATOR_PREFIX_LEN} bytes (got {} bytes)",
                    name.len()
                )));
            }
            if name.chars().any(char::is_control) {
                return Err(BridgeError::InvalidArgument(format!(
                    "decorator place.before.names entry must not contain control characters: {name:?}"
                )));
            }
        }
        if let Some(without) = without {
            if without.is_empty() {
                return Err(BridgeError::InvalidArgument(
                    "decorator place.before.without must not be empty".to_owned(),
                ));
            }
            if without.len() > MAX_DECORATOR_PREFIX_LEN {
                return Err(BridgeError::InvalidArgument(format!(
                    "decorator place.before.without exceeds maximum length of {MAX_DECORATOR_PREFIX_LEN} bytes (got {} bytes)",
                    without.len()
                )));
            }
            if without.chars().any(char::is_control) {
                return Err(BridgeError::InvalidArgument(format!(
                    "decorator place.before.without must not contain control characters: {without:?}"
                )));
            }
        }
    }
    Ok(())
}

/// Staged decorator mutation used when validating quotas during plugin staging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecoratorQuotaOp {
    Add(HandlerId),
    Remove(HandlerId),
}

/// Tracks per-plugin active decorator `HandlerId` sets to enforce per-plugin and global quotas.
#[derive(Debug, Default)]
pub struct PluginDecoratorQuotaTracker {
    plugins: BTreeMap<String, BTreeSet<HandlerId>>,
}

impl PluginDecoratorQuotaTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Checks whether `spec` is valid and within the per-plugin active quota without mutating state.
    pub fn check_can_add(&self, spec: &DecoratorSpec) -> Result<(), BridgeError> {
        validate_decorator_spec(spec)?;
        if let Some(active) = self.plugins.get(&spec.plugin_id)
            && !active.contains(&spec.handler_id)
            && active.len() >= MAX_DECORATORS_PER_PLUGIN
        {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {} exceeded max active decorator count of {MAX_DECORATORS_PER_PLUGIN}",
                spec.plugin_id
            )));
        }
        Ok(())
    }

    /// Checks whether `spec` is valid and within both per-plugin and global active quotas.
    pub fn check_can_add_with_global_cap(
        &self,
        spec: &DecoratorSpec,
        max_global: usize,
    ) -> Result<(), BridgeError> {
        self.check_can_add(spec)?;
        let already_active = self
            .plugins
            .get(&spec.plugin_id)
            .is_some_and(|active| active.contains(&spec.handler_id));
        if !already_active && self.total_active_count() >= max_global {
            return Err(BridgeError::QuotaExceeded(format!(
                "global active decorator count exceeded maximum of {max_global}"
            )));
        }
        Ok(())
    }

    /// Checks whether staging `spec` on top of `staged_ops` stays within the per-plugin active quota.
    ///
    /// Active counts are computed from `staged_ops` alone because staging runs before the previous
    /// plugin instance retires and clears its active decorators.
    pub fn check_staged_add(
        &self,
        plugin_id: &str,
        staged_ops: impl IntoIterator<Item = DecoratorQuotaOp>,
        spec: &DecoratorSpec,
    ) -> Result<(), BridgeError> {
        validate_decorator_spec(spec)?;
        let mut active: BTreeSet<HandlerId> = BTreeSet::new();
        for op in staged_ops {
            match op {
                DecoratorQuotaOp::Add(id) => {
                    active.insert(id);
                }
                DecoratorQuotaOp::Remove(id) => {
                    active.remove(&id);
                }
            }
        }
        if !active.contains(&spec.handler_id) && active.len() >= MAX_DECORATORS_PER_PLUGIN {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} exceeded max active decorator count of {MAX_DECORATORS_PER_PLUGIN}"
            )));
        }
        Ok(())
    }

    /// Records a successfully registered decorator for `plugin_id`.
    pub fn record_added(&mut self, plugin_id: &str, handler_id: HandlerId) {
        self.plugins
            .entry(plugin_id.to_owned())
            .or_default()
            .insert(handler_id);
    }

    /// Records removal of a decorator, freeing its active quota slot.
    pub fn record_removed(&mut self, plugin_id: &str, handler_id: HandlerId) {
        if let Some(active) = self.plugins.get_mut(plugin_id) {
            active.remove(&handler_id);
            if active.is_empty() {
                self.plugins.remove(plugin_id);
            }
        }
    }

    /// Clears all active decorators for `plugin_id` on plugin unload or `clearAll`.
    pub fn clear_active(&mut self, plugin_id: &str) {
        self.plugins.remove(plugin_id);
    }

    pub fn active_count(&self, plugin_id: &str) -> usize {
        self.plugins.get(plugin_id).map_or(0, BTreeSet::len)
    }

    pub fn total_active_count(&self) -> usize {
        self.plugins.values().map(BTreeSet::len).sum()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Decoration {
    pub id: Snowflake,
    #[serde(default)]
    pub root: Option<NodeId>,
    #[serde(default)]
    pub nodes: Vec<UiNode>,
    #[serde(default)]
    pub style: Option<StyleProps>,
}

pub trait RowDecorator: Send + Sync {
    fn can_replace_status_dots(&self) -> bool {
        false
    }

    fn add_decorator(&self, _decorator: DecoratorSpec) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    fn set_decorations(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
        _drawn: Vec<Decoration>,
    ) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    fn refresh_decorations(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
        _ids: Option<Vec<Snowflake>>,
    ) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    fn remove_decorator(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
    ) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    fn can_show_menu_translate(&self) -> bool {
        false
    }

    fn show_menu_translate(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
    ) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    fn hide_menu_translate(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
    ) -> Result<(), BridgeError> {
        Err(unavailable())
    }
}

fn unavailable() -> BridgeError {
    BridgeError::Unavailable("drawing on rows and messages".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_spec(plugin_id: &str, handler_id: HandlerId, prefix: &str) -> DecoratorSpec {
        DecoratorSpec {
            plugin_id: plugin_id.to_owned(),
            handler_id,
            prefix: prefix.to_owned(),
            place: DecorationPlace::End,
        }
    }

    #[test]
    fn validate_decorator_spec_checks_fields_and_bounds() {
        assert!(validate_decorator_spec(&make_spec("plug", 1, "msg-")).is_ok());

        assert!(matches!(
            validate_decorator_spec(&make_spec(" ", 1, "msg-")),
            Err(BridgeError::InvalidArgument(_))
        ));
        assert!(matches!(
            validate_decorator_spec(&make_spec("plug\0", 1, "msg-")),
            Err(BridgeError::InvalidArgument(_))
        ));
        assert!(matches!(
            validate_decorator_spec(&make_spec("plug", 1, "")),
            Err(BridgeError::InvalidArgument(_))
        ));
        assert!(validate_decorator_spec(&make_spec("plug", 1, &"a".repeat(MAX_DECORATOR_PREFIX_LEN))).is_ok());
        assert!(matches!(
            validate_decorator_spec(&make_spec("plug", 1, &"a".repeat(MAX_DECORATOR_PREFIX_LEN + 1))),
            Err(BridgeError::InvalidArgument(_))
        ));
        assert!(matches!(
            validate_decorator_spec(&make_spec("plug", 1, "msg-\n")),
            Err(BridgeError::InvalidArgument(_))
        ));

        let mut before_ok = make_spec("plug", 1, "msg-");
        before_ok.place = DecorationPlace::Before {
            names: (0..MAX_DECORATOR_BEFORE_NAMES)
                .map(|i| format!("name-{i}"))
                .collect(),
            without: Some("skip".to_owned()),
        };
        assert!(validate_decorator_spec(&before_ok).is_ok());

        let mut too_many_names = make_spec("plug", 1, "msg-");
        too_many_names.place = DecorationPlace::Before {
            names: (0..=MAX_DECORATOR_BEFORE_NAMES)
                .map(|i| format!("name-{i}"))
                .collect(),
            without: None,
        };
        assert!(matches!(
            validate_decorator_spec(&too_many_names),
            Err(BridgeError::InvalidArgument(_))
        ));

        let mut empty_name = make_spec("plug", 1, "msg-");
        empty_name.place = DecorationPlace::Before {
            names: vec!["".to_owned()],
            without: None,
        };
        assert!(matches!(
            validate_decorator_spec(&empty_name),
            Err(BridgeError::InvalidArgument(_))
        ));

        let mut long_without = make_spec("plug", 1, "msg-");
        long_without.place = DecorationPlace::Before {
            names: vec!["ok".to_owned()],
            without: Some("x".repeat(MAX_DECORATOR_PREFIX_LEN + 1)),
        };
        assert!(matches!(
            validate_decorator_spec(&long_without),
            Err(BridgeError::InvalidArgument(_))
        ));
    }

    #[test]
    fn decorator_quota_enforces_per_plugin_global_replacement_and_removal() {
        let mut tracker = PluginDecoratorQuotaTracker::new();

        for i in 1..=(MAX_DECORATORS_PER_PLUGIN as HandlerId) {
            let spec = make_spec("p1", i, "msg-");
            tracker.check_can_add(&spec).unwrap();
            tracker.record_added("p1", i);
        }
        assert_eq!(tracker.active_count("p1"), MAX_DECORATORS_PER_PLUGIN);

        // Replacing an existing handler_id must succeed without consuming a new slot.
        let replace = make_spec("p1", 1, "updated-");
        tracker.check_can_add(&replace).unwrap();
        tracker.record_added("p1", 1);
        assert_eq!(tracker.active_count("p1"), MAX_DECORATORS_PER_PLUGIN);

        // Adding a 17th distinct handler_id must fail with QuotaExceeded.
        let overflow = make_spec("p1", 99, "msg-");
        assert!(matches!(
            tracker.check_can_add(&overflow),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Removing a decorator frees its slot.
        tracker.record_removed("p1", 1);
        assert_eq!(tracker.active_count("p1"), MAX_DECORATORS_PER_PLUGIN - 1);
        tracker.check_can_add(&overflow).unwrap();
        tracker.record_added("p1", 99);
        assert_eq!(tracker.active_count("p1"), MAX_DECORATORS_PER_PLUGIN);

        // Global cap check allows updating an existing handler_id even at global cap,
        // but rejects a new handler_id from another plugin.
        tracker
            .check_can_add_with_global_cap(&replace_with_id("p1", 99), MAX_DECORATORS_PER_PLUGIN)
            .unwrap();
        let other_plugin = make_spec("p2", 1, "msg-");
        assert!(matches!(
            tracker.check_can_add_with_global_cap(&other_plugin, MAX_DECORATORS_PER_PLUGIN),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Staged check enforces limit on staged ops and allows updating existing staged IDs.
        let staged: Vec<DecoratorQuotaOp> = (1..=(MAX_DECORATORS_PER_PLUGIN as HandlerId))
            .map(DecoratorQuotaOp::Add)
            .collect();
        assert!(tracker.check_staged_add("p2", staged.iter().copied(), &make_spec("p2", 1, "msg-")).is_ok());
        assert!(matches!(
            tracker.check_staged_add("p2", staged.iter().copied(), &make_spec("p2", 99, "msg-")),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Clearing active decorators frees all slots for the plugin.
        tracker.clear_active("p1");
        assert_eq!(tracker.active_count("p1"), 0);
        assert_eq!(tracker.total_active_count(), 0);
    }

    fn replace_with_id(plugin_id: &str, handler_id: HandlerId) -> DecoratorSpec {
        make_spec(plugin_id, handler_id, "updated-")
    }
}

