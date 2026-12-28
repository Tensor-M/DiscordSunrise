use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use parking_lot::Mutex;
use sunrise_abi::{GatewayEvent, GatewayEventRef, GatewayInterceptOutcome};
use sunrise_data::{EventPredicate, GatewayPipeline};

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

fn make_payload(target_bytes: usize, kind: &str) -> String {
    let prefix = format!(r#"{{"t":"{kind}","d":{{"id":"1234567890","pad":""#);
    let suffix = r#""}}"#;
    let pad_len = target_bytes.saturating_sub(prefix.len() + suffix.len());
    let mut s = String::with_capacity(target_bytes);
    s.push_str(&prefix);
    s.extend(std::iter::repeat_n('x', pad_len));
    s.push_str(suffix);
    s
}

#[test]
fn benchmark_gateway_inbound_cow_allocations() {
    let guild_payload = make_payload(256 * 1024, "GUILD_CREATE");
    let presence_payload = make_payload(4 * 1024, "PRESENCE_UPDATE");
    let iterations = 1_000usize;

    // 1. Zero hooks
    {
        let pipeline = GatewayPipeline::default();
        let (elapsed, bytes, count, max_single) = measure(|| {
            for _ in 0..iterations {
                let ev = GatewayEventRef {
                    name: "GUILD_CREATE",
                    domain_id: 0,
                    payload_json: &guild_payload,
                    seq: None,
                    synthetic: false,
                };
                assert_eq!(pipeline.process_inbound_ref(ev), GatewayInterceptOutcome::Pass);

                let ev2 = GatewayEventRef {
                    name: "PRESENCE_UPDATE",
                    domain_id: 0,
                    payload_json: &presence_payload,
                    seq: None,
                    synthetic: false,
                };
                assert_eq!(
                    pipeline.process_inbound_ref(ev2),
                    GatewayInterceptOutcome::Pass
                );
            }
        });
        println!(
            "[AFTER] zero_hooks: elapsed={:.2?} alloc_bytes={} ({:.4} MiB) alloc_count={} max_single={}",
            elapsed,
            bytes,
            bytes as f64 / (1024.0 * 1024.0),
            count,
            max_single
        );
        assert_eq!(
            bytes, 0,
            "zero-hook pass-through must perform zero heap allocations"
        );
    }

    // 2. Two read-only hooks
    {
        let pipeline = GatewayPipeline::default();
        pipeline.register_inbound_ref_fn(
            "ro-1",
            1,
            EventPredicate::allow_all_including_high_frequency(),
            |ev| {
                std::hint::black_box(ev.payload_json.len());
                GatewayInterceptOutcome::Pass
            },
        );
        pipeline.register_inbound_ref_fn(
            "ro-2",
            2,
            EventPredicate::allow_all_including_high_frequency(),
            |ev| {
                std::hint::black_box(ev.name.len());
                GatewayInterceptOutcome::Pass
            },
        );
        let (elapsed, bytes, count, max_single) = measure(|| {
            for _ in 0..iterations {
                let ev = GatewayEventRef {
                    name: "GUILD_CREATE",
                    domain_id: 0,
                    payload_json: &guild_payload,
                    seq: None,
                    synthetic: false,
                };
                assert_eq!(pipeline.process_inbound_ref(ev), GatewayInterceptOutcome::Pass);

                let ev2 = GatewayEventRef {
                    name: "PRESENCE_UPDATE",
                    domain_id: 0,
                    payload_json: &presence_payload,
                    seq: None,
                    synthetic: false,
                };
                assert_eq!(
                    pipeline.process_inbound_ref(ev2),
                    GatewayInterceptOutcome::Pass
                );
            }
        });
        println!(
            "[AFTER] two_readonly_hooks: elapsed={:.2?} alloc_bytes={} ({:.4} MiB) alloc_count={} max_single={}",
            elapsed,
            bytes,
            bytes as f64 / (1024.0 * 1024.0),
            count,
            max_single
        );
        // No allocation may approach the 4 KiB or 256 KiB payload sizes.
        assert!(
            max_single < 1024,
            "read-only hooks must never copy payload_json (max single alloc was {max_single} bytes)"
        );
        assert!(
            bytes < 1024 * 1024,
            "two read-only hooks should have near-zero payload allocation overhead (got {bytes} bytes)"
        );
    }

    // 3. One mutating hook
    {
        let pipeline = GatewayPipeline::default();
        pipeline.register_inbound_ref_fn(
            "mut-1",
            1,
            EventPredicate::allow_all_including_high_frequency(),
            |_ev| GatewayInterceptOutcome::MutateJson(r#"{"mutated":true}"#.to_owned()),
        );
        let (elapsed, bytes, count, max_single) = measure(|| {
            for _ in 0..iterations {
                let ev = GatewayEventRef {
                    name: "GUILD_CREATE",
                    domain_id: 0,
                    payload_json: &guild_payload,
                    seq: None,
                    synthetic: false,
                };
                assert!(matches!(
                    pipeline.process_inbound_ref(ev),
                    GatewayInterceptOutcome::MutateJson(_)
                ));

                let ev2 = GatewayEventRef {
                    name: "PRESENCE_UPDATE",
                    domain_id: 0,
                    payload_json: &presence_payload,
                    seq: None,
                    synthetic: false,
                };
                assert!(matches!(
                    pipeline.process_inbound_ref(ev2),
                    GatewayInterceptOutcome::MutateJson(_)
                ));
            }
        });
        println!(
            "[AFTER] one_mutating_hook: elapsed={:.2?} alloc_bytes={} ({:.4} MiB) alloc_count={} max_single={}",
            elapsed,
            bytes,
            bytes as f64 / (1024.0 * 1024.0),
            count,
            max_single
        );
        assert!(
            max_single < 1024,
            "mutating hook must not clone original 256 KiB payload_json (max single alloc was {max_single} bytes)"
        );
    }
}

#[test]
fn process_inbound_mutate_does_not_clone_old_payload_json() {
    let pipeline = GatewayPipeline::default();
    pipeline.register_inbound_ref_fn(
        "mutator",
        1,
        EventPredicate::for_events(["GUILD_CREATE"]),
        |_ev| GatewayInterceptOutcome::MutateJson(r#"{"id":"1","small":true}"#.to_owned()),
    );
    let large_event = GatewayEvent {
        name: "GUILD_CREATE".to_owned(),
        domain_id: 0,
        payload_json: make_payload(256 * 1024, "GUILD_CREATE"),
        seq: Some(42),
        synthetic: false,
    };

    let (_, _bytes, _count, max_single) = measure(|| {
        let (outcome, effective) = pipeline.process_inbound(&large_event);
        assert_eq!(
            outcome,
            GatewayInterceptOutcome::MutateJson(r#"{"id":"1","small":true}"#.to_owned())
        );
        let eff = effective.expect("mutated event should return Some(effective)");
        assert_eq!(eff.name, "GUILD_CREATE");
        assert_eq!(eff.payload_json, r#"{"id":"1","small":true}"#);
        assert_eq!(eff.seq, Some(42));
    });

    assert!(
        max_single < 1024,
        "process_inbound on MutateJson cloned old payload_json (max single alloc was {max_single} bytes)"
    );
}

#[test]
fn borrowed_pipeline_preserves_login_redaction_chained_mutations_drop_and_metrics() {
    let pipeline = GatewayPipeline::default();
    let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let seen_clone = Arc::clone(&seen);

    pipeline.register_inbound_ref_fn(
        "observer",
        1,
        EventPredicate::allow_all_including_high_frequency(),
        move |ev| {
            seen_clone
                .lock()
                .push((ev.name.to_owned(), ev.payload_json.to_owned()));
            if ev.name == "READY" {
                GatewayInterceptOutcome::Drop
            } else {
                GatewayInterceptOutcome::Pass
            }
        },
    );
    pipeline.register_inbound_ref_fn(
        "mut-a",
        2,
        EventPredicate::for_events(["MESSAGE_CREATE"]),
        |ev| {
            assert_eq!(ev.payload_json, r#"{"content":"orig"}"#);
            GatewayInterceptOutcome::MutateJson(r#"{"content":"step1"}"#.to_owned())
        },
    );
    pipeline.register_inbound_ref_fn(
        "mut-b",
        3,
        EventPredicate::for_events(["MESSAGE_CREATE"]),
        |ev| {
            assert_eq!(ev.payload_json, r#"{"content":"step1"}"#);
            GatewayInterceptOutcome::MutateJson(r#"{"content":"step2"}"#.to_owned())
        },
    );
    pipeline.register_inbound_ref_fn(
        "dropper",
        4,
        EventPredicate::for_events(["MESSAGE_DELETE"]),
        |_ev| GatewayInterceptOutcome::Drop,
    );

    // Login event must be redacted to "{}" and always Pass even when a hook returns Drop.
    let login_outcome = pipeline.process_inbound_ref(GatewayEventRef {
        name: "READY",
        domain_id: 0,
        payload_json: r#"{"token":"TOP_SECRET"}"#,
        seq: Some(1),
        synthetic: false,
    });
    assert_eq!(login_outcome, GatewayInterceptOutcome::Pass);
    assert_eq!(
        *seen.lock(),
        vec![("READY".to_owned(), "{}".to_owned())]
    );

    // Chained mutations pass updated payload to subsequent hooks.
    let mut_outcome = pipeline.process_inbound_ref(GatewayEventRef {
        name: "MESSAGE_CREATE",
        domain_id: 0,
        payload_json: r#"{"content":"orig"}"#,
        seq: Some(2),
        synthetic: false,
    });
    assert_eq!(
        mut_outcome,
        GatewayInterceptOutcome::MutateJson(r#"{"content":"step2"}"#.to_owned())
    );

    // Drop short-circuits and increments inbound_dropped.
    let drop_outcome = pipeline.process_inbound_ref(GatewayEventRef {
        name: "MESSAGE_DELETE",
        domain_id: 0,
        payload_json: r#"{"id":"99"}"#,
        seq: Some(3),
        synthetic: false,
    });
    assert_eq!(drop_outcome, GatewayInterceptOutcome::Drop);

    let metrics = pipeline.metrics();
    assert_eq!(metrics.inbound_seen, 3);
    assert_eq!(metrics.inbound_mutated, 1);
    assert_eq!(metrics.inbound_dropped, 1);
    assert_eq!(metrics.hooks_invoked, 1 + 3 + 2);
}

#[test]
fn process_outbound_ref_parity_and_zero_alloc_passthrough() {
    let ref_pipeline = GatewayPipeline::default();
    let owned_pipeline = GatewayPipeline::default();

    for p in [&ref_pipeline, &owned_pipeline] {
        p.register_outbound_ref_fn(
            "mutate-op3",
            1,
            EventPredicate::for_events(["OP_3"]),
            |ev| {
                assert!(ev.payload_json.contains("online"));
                GatewayInterceptOutcome::MutateJson(r#"{"status":"idle"}"#.to_owned())
            },
        );
        p.register_outbound_ref_fn(
            "drop-op8",
            2,
            EventPredicate::for_events(["OP_8"]),
            |_ev| GatewayInterceptOutcome::Drop,
        );
        p.register_outbound_ref_fn(
            "filtered-guild",
            3,
            EventPredicate::for_events(["OP_4"]).with_guilds([999]),
            |_ev| GatewayInterceptOutcome::Drop,
        );
    }

    let cases = [
        ("OP_1", r#"{"d":42}"#, GatewayInterceptOutcome::Pass),
        (
            "OP_3",
            r#"{"status":"online"}"#,
            GatewayInterceptOutcome::MutateJson(r#"{"status":"idle"}"#.to_owned()),
        ),
        ("OP_8", r#"{"guild_id":"1"}"#, GatewayInterceptOutcome::Drop),
        (
            "OP_4",
            r#"{"guild_id":"123"}"#,
            GatewayInterceptOutcome::Pass,
        ),
        (
            "OP_4",
            r#"{"guild_id":"999"}"#,
            GatewayInterceptOutcome::Drop,
        ),
    ];

    for (name, payload, expected) in cases {
        let ev_ref = GatewayEventRef {
            name,
            domain_id: 0,
            payload_json: payload,
            seq: None,
            synthetic: false,
        };
        let ev_owned = ev_ref.to_owned();
        assert_eq!(ref_pipeline.process_outbound_ref(ev_ref), expected);
        assert_eq!(owned_pipeline.process_outbound(&ev_owned), expected);
    }

    let ref_m = ref_pipeline.metrics();
    let owned_m = owned_pipeline.metrics();
    assert_eq!(ref_m.outbound_seen, 5);
    assert_eq!(ref_m.outbound_mutated, 1);
    assert_eq!(ref_m.outbound_dropped, 2);
    assert_eq!(ref_m.outbound_seen, owned_m.outbound_seen);
    assert_eq!(ref_m.outbound_mutated, owned_m.outbound_mutated);
    assert_eq!(ref_m.outbound_dropped, owned_m.outbound_dropped);
    assert_eq!(ref_m.hooks_invoked, owned_m.hooks_invoked);
    assert_eq!(ref_m.filtered_skipped, owned_m.filtered_skipped);

    // Zero-hook process_outbound_ref must perform zero heap allocations.
    let empty_pipeline = GatewayPipeline::default();
    let large_payload = make_payload(64 * 1024, "OP_3");
    let (_, bytes, count, _) = measure(|| {
        for _ in 0..200 {
            let outcome = empty_pipeline.process_outbound_ref(GatewayEventRef {
                name: "OP_3",
                domain_id: 0,
                payload_json: &large_payload,
                seq: None,
                synthetic: false,
            });
            assert_eq!(outcome, GatewayInterceptOutcome::Pass);
        }
    });
    assert_eq!(bytes, 0, "zero-hook process_outbound_ref must allocate 0 bytes");
    assert_eq!(count, 0, "zero-hook process_outbound_ref must perform 0 allocations");
}
