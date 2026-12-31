use std::collections::{HashMap, VecDeque};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use serde_json::json;
use sunrise_abi::{GatewayEventRef, ShadowStoreReader, Snowflake};

use super::SunriseHostBridge;

const MAX_TOLD: usize = 256;

#[derive(Default)]
struct ToldState {
    in_flight: HashMap<Snowflake, ThreadId>,
    told: VecDeque<Snowflake>,
}

#[derive(Default)]
pub struct ToldDeletes {
    state: Mutex<ToldState>,
    is_told: Condvar,
}

struct InFlightGuard<'a> {
    deletes: &'a ToldDeletes,
    id: Snowflake,
    completed: bool,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.deletes.state.lock();
        state.in_flight.remove(&self.id);
        if self.completed {
            if state.told.len() >= MAX_TOLD {
                state.told.pop_front();
            }
            state.told.push_back(self.id);
        }
        self.deletes.is_told.notify_all();
    }
}

impl ToldDeletes {
    pub(super) fn once<T>(&self, id: Snowflake, tell: impl FnOnce() -> T) -> Option<T> {
        {
            let mut state = self.state.lock();
            let this_thread = std::thread::current().id();
            loop {
                if state.told.contains(&id) {
                    return None;
                }
                match state.in_flight.get(&id) {
                    None => break,
                    Some(teller) if *teller == this_thread => return None,
                    Some(_) => self.is_told.wait(&mut state),
                }
            }
            state.in_flight.insert(id, this_thread);
        }
        let mut guard = InFlightGuard {
            deletes: self,
            id,
            completed: false,
        };
        let answer = tell();
        guard.completed = true;
        drop(guard);
        Some(answer)
    }

    fn wait_for(&self, id: Snowflake, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        let Some(mut state) = self.state.try_lock_until(until) else {
            return false;
        };
        while !state.told.contains(&id) {
            if self.is_told.wait_until(&mut state, until).timed_out() {
                return state.told.contains(&id);
            }
        }
        true
    }
}

impl SunriseHostBridge {
    pub fn tell_removed_message(&self, channel_id: Snowflake, id: Snowflake) {
        let mut payload = json!({ "id": id.to_string(), "channel_id": channel_id.to_string() });
        let channel = self.shadow_store.get_channel(channel_id);
        if let Some(guild_id) = channel.and_then(|channel| channel.guild_id) {
            payload["guild_id"] = guild_id.to_string().into();
        }
        let payload_json = payload.to_string();
        self.dispatch_inbound_gateway_ref(GatewayEventRef {
            name: "MESSAGE_DELETE",
            domain_id: 0,
            payload_json: &payload_json,
            seq: None,
            synthetic: false,
        });
    }

    pub fn wait_for_told_delete(&self, id: Snowflake, timeout: Duration) -> bool {
        self.told_deletes.wait_for(id, timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_delete_is_told_once_and_waiting_for_it_ends() {
        let told = ToldDeletes::default();
        assert!(!told.wait_for(1, Duration::from_millis(5)));
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| told.wait_for(1, Duration::from_secs(10)));
            assert_eq!(told.once(1, || "told"), Some("told"));
            assert!(waiting.join().unwrap());
        });
        assert_eq!(told.once(1, || "again"), None);
        told.once(2, || {
            let waited = std::thread::scope(|scope| {
                let waiting = scope.spawn(|| told.wait_for(2, Duration::from_millis(5)));
                waiting.join().unwrap()
            });
            assert!(!waited, "a slow plugin does not hold Discord up for long");
        });
        for id in 3..=MAX_TOLD as u64 + 3 {
            told.once(id, || ());
        }
        assert_eq!(told.state.lock().told.len(), MAX_TOLD);
        assert!(told.state.lock().in_flight.is_empty());
    }

    #[test]
    fn reentrant_once_on_same_thread_returns_none() {
        let told = ToldDeletes::default();
        let outer = told.once(42, || {
            let inner = told.once(42, || "reentrant");
            assert_eq!(inner, None);
            "outer"
        });
        assert_eq!(outer, Some("outer"));
        assert_eq!(told.once(42, || "after"), None);
    }

    #[test]
    fn concurrent_once_for_other_id_does_not_block_behind_slow_tell() {
        use std::sync::mpsc;

        let told = ToldDeletes::default();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (other_done_tx, other_done_rx) = mpsc::channel();

        std::thread::scope(|scope| {
            let told_ref = &told;
            let slow = scope.spawn(move || {
                told_ref.once(10, || {
                    entered_tx.send(()).unwrap();
                    other_done_rx
                        .recv_timeout(Duration::from_secs(5))
                        .expect("other_id once should complete while slow tell is in flight");
                    "slow"
                })
            });

            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("slow tell should start");

            let fast = told.once(20, || "fast");
            assert_eq!(fast, Some("fast"));
            other_done_tx.send(()).unwrap();

            assert_eq!(slow.join().unwrap(), Some("slow"));
        });

        assert!(told.wait_for(10, Duration::from_millis(5)));
        assert!(told.wait_for(20, Duration::from_millis(5)));
    }

    #[test]
    fn panic_in_tell_cleans_up_in_flight() {
        let told = ToldDeletes::default();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            told.once(99, || panic!("boom"));
        }));
        assert!(panicked.is_err());

        {
            let state = told.state.lock();
            assert!(!state.in_flight.contains_key(&99));
            assert!(!state.told.contains(&99));
        }
        assert!(!told.wait_for(99, Duration::from_millis(5)));
        assert_eq!(told.once(99, || "recovered"), Some("recovered"));
        assert!(told.wait_for(99, Duration::from_millis(5)));
    }

    #[test]
    fn a_second_event_for_the_same_message_waits_until_plugins_know() {
        let told = ToldDeletes::default();
        let is_done = std::sync::atomic::AtomicBool::new(false);
        let (entered, has_entered) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                told.once(7, || {
                    entered.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(200));
                    is_done.store(true, std::sync::atomic::Ordering::SeqCst);
                })
            });
            has_entered.recv().unwrap();
            assert_eq!(told.once(7, || ()), None);
            assert!(is_done.load(std::sync::atomic::Ordering::SeqCst));
        });
    }

    #[test]
    fn a_told_delete_does_not_wait_for_another_one() {
        let told = ToldDeletes::default();
        told.once(1, || ());
        told.once(2, || {
            std::thread::scope(|scope| {
                let start = Instant::now();
                assert!(scope.spawn(|| told.wait_for(1, Duration::from_secs(1))).join().unwrap());
                assert!(start.elapsed() < Duration::from_millis(500));
            });
        });
    }
}
