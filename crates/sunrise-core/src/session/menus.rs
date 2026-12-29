use super::*;
use std::sync::mpsc;
use sunrise_abi::{ContextMenuItemSpec, MenuTarget, MenuType};

const TIME_LIMIT: Duration = Duration::from_millis(50);
const MAX_MISSES: usize = 3;
const DM: u8 = 1;

#[derive(Default)]
pub(super) struct MenuFilters {
    misses: Mutex<BTreeMap<String, usize>>,
}

impl MenuFilters {
    pub(super) fn forget(&self, plugin_id: &str) {
        self.misses.lock().remove(plugin_id);
    }

    fn is_slow(&self, plugin_id: &str) -> bool {
        self.misses.lock().get(plugin_id).is_some_and(|misses| *misses >= MAX_MISSES)
    }

    fn note(&self, plugin_id: &str, was_in_time: bool) {
        if was_in_time {
            return self.forget(plugin_id);
        }
        let mut misses = self.misses.lock();
        let misses = misses.entry(plugin_id.to_owned()).or_default();
        *misses += 1;
        if *misses == MAX_MISSES {
            tracing::warn!(plugin_id, "a plugin is too slow for menus, so its items stay away until it starts again");
        }
    }
}

impl SunriseCoreSession {
    pub fn fit_menu_items(
        &self,
        target: MenuTarget,
        items: Vec<ContextMenuItemSpec>,
    ) -> (MenuTarget, Vec<ContextMenuItemSpec>) {
        let target = self.complete_target(target);
        let items: Vec<_> =
            items.into_iter().filter(|item| item.menus.contains(&target.menu)).collect();
        let mut asked: BTreeMap<String, Vec<(usize, ContextMenuItemSpec)>> = BTreeMap::new();
        let mut fitting: Vec<Option<ContextMenuItemSpec>> = Vec::with_capacity(items.len());
        for (at, item) in items.into_iter().enumerate() {
            if !item.has_filter {
                fitting.push(Some(item));
                continue;
            }
            fitting.push(None);
            if !self.menu_filters.is_slow(&item.plugin_id) {
                asked.entry(item.plugin_id.clone()).or_default().push((at, item));
            }
        }
        let mut open: BTreeMap<String, usize> =
            asked.iter().map(|(plugin_id, items)| (plugin_id.clone(), items.len())).collect();
        let (answer, answers) = mpsc::channel();
        for (plugin_id, items) in asked {
            let (runtime, answer) = (self.runtime.clone(), answer.clone());
            let ask = move || {
                for (at, item) in items {
                    let fits = runtime.fit_menu_item(item, target);
                    let _ = answer.send((plugin_id.clone(), at, fits));
                }
            };
            let _ = std::thread::Builder::new().name("sunrise-menu".to_owned()).spawn(ask);
        }
        drop(answer);
        let deadline = Instant::now() + TIME_LIMIT;
        while let Ok((plugin_id, at, fits)) =
            answers.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if let Some(left) = open.get_mut(&plugin_id) {
                *left -= 1;
            }
            match fits {
                Ok(item) => fitting[at] = item,
                Err(err) => self.bridge.log_plugin(&plugin_id, "error", &err.to_string()),
            }
        }
        for (plugin_id, left) in open {
            self.menu_filters.note(&plugin_id, left == 0);
        }
        (target, fitting.into_iter().flatten().collect())
    }

    fn complete_target(&self, mut target: MenuTarget) -> MenuTarget {
        let store = self.bridge.shadow_store();
        if let Some(message) = target.message_id.and_then(|id| store.get_message(id)) {
            target.user_id = target.user_id.or(Some(message.author_id));
        }
        if let Some(channel) = target.channel_id.and_then(|id| store.get_channel(id)) {
            target.guild_id = target.guild_id.or(channel.guild_id);
            if let (MenuType::Channel, DM, [person]) =
                (target.menu, channel.channel_type, &channel.recipient_ids[..])
            {
                target.menu = MenuType::User;
                target.user_id = Some(*person);
            }
        }
        target
    }
}
