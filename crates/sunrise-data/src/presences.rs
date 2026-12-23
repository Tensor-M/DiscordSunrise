use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

use dashmap::DashMap;
use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use sunrise_abi::{PresenceRecord, Snowflake};

use crate::proto::parse_snowflake_value;
use crate::shadow_store::parse_presence;

const MAX_KNOWN: usize = 50_000;
/// How many stay when there are too many. The ones that did not change for longest go.
const KEPT: usize = 40_000;

/// Who is online, and on which devices. Nobody who is offline is in here.
#[derive(Default)]
pub(crate) struct Presences {
    online: DashMap<Snowflake, Online>,
    changed: Mutex<HashSet<Snowflake>>,
    updates: AtomicU64,
}

struct Online {
    presence: PresenceRecord,
    updated: u64,
}

impl Presences {
    pub fn get(&self, user: Snowflake) -> Option<PresenceRecord> {
        Some(self.online.get(&user)?.presence.clone())
    }

    pub fn all(&self) -> Vec<PresenceRecord> {
        self.online.iter().map(|online| online.presence.clone()).collect()
    }

    pub fn len(&self) -> usize {
        self.online.len()
    }

    pub fn set(&self, presence: PresenceRecord) {
        if is_gone(&presence.status) {
            self.set_offline(presence.user_id);
            return;
        }
        let user = presence.user_id;
        let updated = self.updates.fetch_add(1, Ordering::Relaxed);
        let is_known = self
            .online
            .get(&user)
            .is_some_and(|online| looks_same(&online.presence, &presence));
        self.online.insert(user, Online { presence, updated });
        if !is_known {
            self.changed.lock().insert(user);
        }
        if self.online.len() > MAX_KNOWN {
            self.forget_oldest();
        }
    }

    pub fn set_offline(&self, user: Snowflake) {
        if self.online.remove(&user).is_some() {
            self.changed.lock().insert(user);
        }
    }

    pub fn clear(&self) {
        let mut changed = self.changed.lock();
        self.online.retain(|user, _| {
            changed.insert(*user);
            false
        });
    }

    /// Who came online, left or changed devices since the last time.
    pub fn take_changed(&self) -> Vec<Snowflake> {
        std::mem::take(&mut *self.changed.lock()).into_iter().collect()
    }

    fn forget_oldest(&self) {
        let mut updates: Vec<u64> = self.online.iter().map(|online| online.updated).collect();
        let Some(surplus) = updates.len().checked_sub(KEPT) else {
            return;
        };
        let (_, first_kept, _) = updates.select_nth_unstable(surplus);
        let first_kept = *first_kept;
        self.online.retain(|_, online| online.updated >= first_kept);
    }
}

/// The server a presence came from says nothing about the person.
fn looks_same(one: &PresenceRecord, other: &PresenceRecord) -> bool {
    one.status == other.status
        && one.desktop_status == other.desktop_status
        && one.mobile_status == other.mobile_status
        && one.web_status == other.web_status
        && one.embedded_status == other.embedded_status
        && one.vr_status == other.vr_status
        && one.activities == other.activities
}

fn is_gone(status: &str) -> bool {
    matches!(status, "offline" | "invisible")
}

/// Someone in an event that is about many people.
pub(crate) struct Person<'a> {
    pub id: Snowflake,
    pub user: Option<&'a Value>,
    pub presence: Option<&'a Value>,
}

impl<'a> Person<'a> {
    fn of_member(member: &'a Value) -> Option<Self> {
        let user = member.get("user").or_else(|| member.get("member")?.get("user"));
        let id = user.and_then(|user| user.get("id")).or_else(|| member.get("user_id"));
        Some(Self {
            id: id.and_then(parse_snowflake_value)?,
            user,
            presence: member.get("presence").filter(|presence| !presence.is_null()),
        })
    }

    fn of_presence(presence: &'a Value) -> Option<Self> {
        let user = presence.get("user");
        let id = user.and_then(|user| user.get("id")).or_else(|| presence.get("user_id"));
        Some(Self {
            id: id.and_then(parse_snowflake_value)?,
            user,
            presence: Some(presence),
        })
    }
}

/// Discord leaves out the presence of someone in a list who is offline.
pub(crate) fn people_in<'a>(event: &str, data: &'a Value) -> Vec<Person<'a>> {
    let list = |value: Option<&'a Value>| value.and_then(Value::as_array).into_iter().flatten();
    match event {
        "PRESENCES_REPLACE" => list(Some(data)).filter_map(Person::of_presence).collect(),
        // Whoever has no presence in here can still be online.
        "GUILD_MEMBERS_CHUNK" => {
            list(data.get("presences")).filter_map(Person::of_presence).collect()
        }
        "THREAD_MEMBER_LIST_UPDATE" => {
            list(data.get("members")).filter_map(Person::of_member).collect()
        }
        "GUILD_MEMBER_LIST_UPDATE" => list(data.get("ops"))
            .flat_map(|op| list(op.get("items")).chain(op.get("item")))
            .filter_map(|item| Person::of_member(item.get("member")?))
            .collect(),
        _ => Vec::new(),
    }
}

/// The user's own devices, which Discord sends as sessions.
pub(crate) fn own_presence(user: Snowflake, sessions: &Value) -> Option<PresenceRecord> {
    /// A device can have several sessions. The one that is used most counts.
    fn rank(status: &str) -> u8 {
        match status {
            "dnd" => 3,
            "online" => 2,
            "idle" => 1,
            _ => 0,
        }
    }
    let mut status = "offline";
    let mut devices: Map<String, Value> = Map::new();
    let mut activities = Vec::new();
    for session in sessions.as_array()? {
        let here = session.get("status").and_then(Value::as_str).unwrap_or_default();
        if rank(here) == 0 {
            continue;
        }
        if rank(here) > rank(status) {
            status = here;
        }
        let device = session.get("client_info").and_then(|info| info.get("client"));
        if let Some(device) = device.and_then(Value::as_str) {
            let known = devices.get(device).and_then(Value::as_str).unwrap_or_default();
            if rank(here) > rank(known) {
                devices.insert(device.to_owned(), here.into());
            }
        }
        let of_session = session.get("activities").and_then(Value::as_array);
        activities.extend(of_session.into_iter().flatten().cloned());
    }
    parse_presence(&json!({
        "user_id": user.to_string(),
        "status": status,
        "client_status": devices,
        "activities": activities,
    }))
}
