use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use parking_lot::Mutex;
use sunrise_abi::ShadowStoreReader;
use sunrise_data::ShadowStore;

struct CountingAlloc;

thread_local! {
    static TRACK_THIS_THREAD: Cell<bool> = const { Cell::new(false) };
}
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static MAX_SINGLE_ALLOC: AtomicUsize = AtomicUsize::new(0);
static MEASURE_LOCK: Mutex<()> = Mutex::new(());

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if TRACK_THIS_THREAD.with(Cell::get) {
            let size = layout.size();
            ALLOC_BYTES.fetch_add(size, Ordering::Relaxed);
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            MAX_SINGLE_ALLOC.fetch_max(size, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if TRACK_THIS_THREAD.with(Cell::get) && new_size > layout.size() {
            let delta = new_size - layout.size();
            ALLOC_BYTES.fetch_add(delta, Ordering::Relaxed);
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            MAX_SINGLE_ALLOC.fetch_max(new_size, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn measure<F: FnOnce()>(f: F) -> (std::time::Duration, usize, usize, usize) {
    let _guard = MEASURE_LOCK.lock();
    ALLOC_BYTES.store(0, Ordering::SeqCst);
    ALLOC_COUNT.store(0, Ordering::SeqCst);
    MAX_SINGLE_ALLOC.store(0, Ordering::SeqCst);
    TRACK_THIS_THREAD.with(|t| t.set(true));
    let start = Instant::now();
    f();
    let elapsed = start.elapsed();
    TRACK_THIS_THREAD.with(|t| t.set(false));
    let bytes = ALLOC_BYTES.load(Ordering::SeqCst);
    let count = ALLOC_COUNT.load(Ordering::SeqCst);
    let max_single = MAX_SINGLE_ALLOC.load(Ordering::SeqCst);
    (elapsed, bytes, count, max_single)
}

fn make_message_payloads(count: usize, base_id: u64, with_guild_id: bool) -> Vec<String> {
    (0..count)
        .map(|i| {
            let id = base_id + i as u64;
            let guild_field = if with_guild_id {
                r#","guild_id":"700000000000000001""#
            } else {
                ""
            };
            format!(
                r#"{{"id":"{id}","channel_id":"800000000000000001"{guild_field},"author":{{"id":"900000000000000001","username":"alice","global_name":"Alice","avatar":"abc123","bot":false}},"content":"Hello from active guild message number {i} with some extra payload content to make serialization non-trivial","timestamp":"2026-01-01T00:00:00.000Z","edited_timestamp":null,"type":0,"attachments":[],"embeds":[{{"title":"Link Preview {i}","description":"A realistic embed description payload that would otherwise be re-serialized back into a JSON string."}}]}}"#
            )
        })
        .collect()
}

#[test]
fn unhandled_events_allocate_zero_bytes() {
    let store = ShadowStore::new();
    let payload = r#"{"user_id":"123456789012345678","channel_id":"234567890123456789","message_id":"345678901234567890","guild_id":"456789012345678901","emoji":{"id":null,"name":"🔥"},"extra":"padding_to_make_json_parse_expensive"}"#;
    let unhandled_names = [
        "MESSAGE_REACTION_ADD",
        "THREAD_LIST_SYNC",
        "INTERACTION_CREATE",
        "Message_Reaction_Add",
        "thread_list_sync",
        "Interaction_Create",
    ];
    let iterations = 1_000usize;

    let (elapsed, bytes, count, max_single) = measure(|| {
        for _ in 0..iterations {
            for name in unhandled_names {
                store
                    .ingest_event(name, payload)
                    .expect("unhandled event must return Ok(())");
            }
        }
    });

    println!(
        "[SHADOW_STORE] unhandled_events ({} x {} calls): elapsed={:.2?} alloc_bytes={} alloc_count={} max_single={}",
        iterations,
        unhandled_names.len(),
        elapsed,
        bytes,
        count,
        max_single
    );
    assert_eq!(
        bytes, 0,
        "ShadowStore::ingest_event must allocate 0 bytes on unhandled events (got {bytes} bytes across {count} allocations)"
    );
    assert_eq!(
        count, 0,
        "ShadowStore::ingest_event must perform 0 heap allocations on unhandled events"
    );
}

#[test]
fn benchmark_message_create_and_loaded_message_reuse_raw_json() {
    let iterations = 1_000usize;
    let create_payloads = make_message_payloads(iterations, 1_000_000, true);
    let loaded_payloads = make_message_payloads(iterations, 2_000_000, true);

    // 1. Bare MESSAGE_CREATE via ingest_event
    {
        let store = ShadowStore::new();
        let (elapsed, bytes, count, max_single) = measure(|| {
            for payload in &create_payloads {
                store
                    .ingest_event("MESSAGE_CREATE", payload)
                    .expect("MESSAGE_CREATE ingest");
            }
        });
        println!(
            "[SHADOW_STORE] message_create_bare ({iterations} msgs): elapsed={:.2?} alloc_bytes={} ({:.4} MiB) alloc_count={} max_single={}",
            elapsed,
            bytes,
            bytes as f64 / (1024.0 * 1024.0),
            count,
            max_single
        );

        // Exact raw JSON must be preserved for bare MESSAGE_CREATE payloads.
        for (i, expected) in create_payloads.iter().enumerate() {
            let id = 1_000_000 + i as u64;
            let stored = store
                .message_json(id)
                .expect("stored message_json must exist");
            assert_eq!(
                stored.as_ref(),
                expected.as_str(),
                "bare MESSAGE_CREATE must preserve exact raw JSON slice"
            );
        }
    }

    // 2. Unmodified loaded message (with existing guild_id) via ingest_loaded_message
    {
        let store = ShadowStore::new();
        let (elapsed, bytes, count, max_single) = measure(|| {
            for payload in &loaded_payloads {
                let stored = store
                    .ingest_loaded_message(payload)
                    .expect("ingest_loaded_message must return Some");
                std::hint::black_box(stored);
            }
        });
        println!(
            "[SHADOW_STORE] ingest_loaded_message_with_guild_id ({iterations} msgs): elapsed={:.2?} alloc_bytes={} ({:.4} MiB) alloc_count={} max_single={}",
            elapsed,
            bytes,
            bytes as f64 / (1024.0 * 1024.0),
            count,
            max_single
        );

        for (i, expected) in loaded_payloads.iter().enumerate() {
            let id = 2_000_000 + i as u64;
            let stored = store
                .message_json(id)
                .expect("loaded message_json must exist");
            assert_eq!(
                stored.as_ref(),
                expected.as_str(),
                "ingest_loaded_message with existing guild_id must preserve exact raw JSON slice"
            );
        }
    }
}

#[test]
fn message_create_envelope_unwraps_d_and_loaded_message_injects_missing_guild_id() {
    let store = ShadowStore::new();

    // Seed a channel belonging to guild 777 so ingest_loaded_message can inject guild_id.
    store
        .ingest_event(
            "CHANNEL_CREATE",
            r#"{"id":"888","guild_id":"777","type":0,"name":"general"}"#,
        )
        .expect("CHANNEL_CREATE");

    // Envelope-wrapped MESSAGE_CREATE must unwrap `d` instead of storing the outer envelope.
    let envelope = r#"{"t":"MESSAGE_CREATE","s":42,"d":{"id":"5001","channel_id":"888","guild_id":"777","author":{"id":"9001","username":"bob"},"content":"wrapped","timestamp":"2026-01-01T00:00:00Z"}}"#;
    store
        .ingest_event("message_create", envelope)
        .expect("enveloped MESSAGE_CREATE");
    let wrapped_stored = store
        .message_json(5001)
        .expect("enveloped message must be stored");
    let wrapped_val: serde_json::Value =
        serde_json::from_str(&wrapped_stored).expect("valid stored json");
    assert_eq!(wrapped_val.get("id").and_then(|v| v.as_str()), Some("5001"));
    assert!(
        wrapped_val.get("d").is_none(),
        "enveloped MESSAGE_CREATE must store unwrapped `d` payload, not outer envelope"
    );

    // Loaded message missing guild_id must have guild_id injected from channel record.
    let missing_guild_payload = r#"{"id":"5002","channel_id":"888","author":{"id":"9001","username":"bob"},"content":"history","timestamp":"2026-01-01T00:00:00Z"}"#;
    let returned = store
        .ingest_loaded_message(missing_guild_payload)
        .expect("loaded message must be ingested");
    let parsed: serde_json::Value =
        serde_json::from_str(&returned).expect("injected json must be valid");
    assert_eq!(
        parsed.get("guild_id").and_then(|v| v.as_str()),
        Some("777"),
        "ingest_loaded_message must inject guild_id when missing and channel has guild_id"
    );
    assert_eq!(
        store.get_message(5002).and_then(|m| m.guild_id),
        Some(777),
        "MessageRecord.guild_id must be populated from channel record"
    );
    assert_eq!(
        store.message_json(5002).as_deref(),
        Some(returned.as_ref()),
        "stored message_json must match returned injected JSON"
    );
}
