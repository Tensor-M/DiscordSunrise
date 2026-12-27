use std::alloc::{GlobalAlloc, Layout, System};
use std::borrow::Cow;
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use parking_lot::Mutex;
use serde_json::Value;
use sunrise_abi::{GatewayEvent, GatewayEventRef, GatewayInterceptOutcome};
use sunrise_data::{
    EventPredicate, GatewayCompression, GatewayPipeline, GatewayStreamRelay, ShadowStore,
    ZlibStreamCompressor, ZlibStreamDecompressor, ZstdStreamCompressor, ZstdStreamDecompressor,
};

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

fn make_dispatch_frame(target_bytes: usize, kind: &str, seq: u64) -> String {
    let prefix = format!(r#"{{"op":0,"t":"{kind}","s":{seq},"d":{{"id":"1234567890","pad":""#);
    let suffix = r#""}}"#;
    let pad_len = target_bytes.saturating_sub(prefix.len() + suffix.len());
    let mut s = String::with_capacity(target_bytes);
    s.push_str(&prefix);
    s.extend(std::iter::repeat_n('x', pad_len));
    s.push_str(suffix);
    s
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

#[test]
fn stream_codecs_reuse_scratch_buffers_and_pending_capacity() {
    let small_frame = br#"{"op":0,"t":"TYPING_START","s":7,"d":{"channel_id":"42","user_id":"9"}}"#;
    let iterations = 64usize;

    // Zlib compressor & decompressor: no 4 KiB scratch allocations after construction,
    // and pending Vec capacity is retained across frames after warm-up.
    {
        let mut enc = ZlibStreamCompressor::default();
        let mut dec = ZlibStreamDecompressor::new();

        // Warm up 1 frame so ZlibStreamDecompressor::pending has steady-state capacity.
        let warm_wire = enc.compress_frame(small_frame).unwrap();
        let warm_plain = dec.push_chunk(&warm_wire).unwrap().unwrap();
        assert_eq!(warm_plain, small_frame);

        let mut compressed = Vec::with_capacity(iterations);
        let (_, enc_bytes, enc_count, enc_max) = measure(|| {
            for _ in 0..iterations {
                compressed.push(enc.compress_frame(small_frame).unwrap());
            }
        });
        assert!(
            enc_max < 1024,
            "ZlibStreamCompressor allocated a 4 KiB scratch buffer (max_single={enc_max}, total={enc_bytes}, count={enc_count})"
        );

        let (_, dec_bytes, dec_count, dec_max) = measure(|| {
            for wire in &compressed {
                let plain = dec.push_chunk(wire).unwrap().unwrap();
                assert_eq!(plain, small_frame);
            }
        });
        assert!(
            dec_max < 1024,
            "ZlibStreamDecompressor allocated a 4 KiB scratch buffer (max_single={dec_max}, total={dec_bytes}, count={dec_count})"
        );
        assert_eq!(
            dec_count, iterations,
            "ZlibStreamDecompressor should allocate only the output Vec per frame (pending capacity reused), got {dec_count} allocs for {iterations} frames"
        );
    }

    // Zstd compressor & decompressor: no 8 KiB scratch allocations after construction.
    {
        let mut enc = ZstdStreamCompressor::new(3).unwrap();
        let mut dec = ZstdStreamDecompressor::new().unwrap();

        let warm_wire = enc.compress_frame(small_frame).unwrap();
        let warm_plain = dec.decompress_chunk(&warm_wire).unwrap();
        assert_eq!(warm_plain, small_frame);

        let mut compressed = Vec::with_capacity(iterations);
        let (_, enc_bytes, enc_count, enc_max) = measure(|| {
            for _ in 0..iterations {
                compressed.push(enc.compress_frame(small_frame).unwrap());
            }
        });
        assert!(
            enc_max < 1024,
            "ZstdStreamCompressor allocated an 8 KiB scratch buffer (max_single={enc_max}, total={enc_bytes}, count={enc_count})"
        );

        let (_, dec_bytes, dec_count, dec_max) = measure(|| {
            for wire in &compressed {
                let plain = dec.decompress_chunk(wire).unwrap();
                assert_eq!(plain, small_frame);
            }
        });
        assert!(
            dec_max < 1024,
            "ZstdStreamDecompressor allocated an 8 KiB scratch buffer (max_single={dec_max}, total={dec_bytes}, count={dec_count})"
        );
    }
}

#[test]
fn relay_cow_handles_escaped_event_names_shadow_store_and_op6_resume() {
    let pipeline = GatewayPipeline::default();
    let store = ShadowStore::new();
    let mut relay = GatewayStreamRelay::new(GatewayCompression::None).unwrap();

    // JSON-escaped event name "MESSAGE\u005fCREATE" -> "MESSAGE_CREATE".
    let escaped_frame = br#"{"op":0,"t":"MESSAGE\u005fCREATE","s":10,"d":{"id":"5001","channel_id":"77","author":{"id":"88","username":"alice","discriminator":"0","bot":false},"content":"escaped-ok"}}"#;
    let wire = relay
        .process_inbound_chunk_with_store(escaped_frame, &pipeline, Some(&store))
        .unwrap()
        .expect("should forward");
    assert!(matches!(wire, Cow::Borrowed(_)));
    assert_eq!(wire.as_ref(), escaped_frame);
    assert_eq!(relay.seq_tracker().last_upstream_seq(), Some(10));
    assert_eq!(relay.seq_tracker().last_forwarded_seq(), Some(10));
    let msgs = store.list_messages_in_channel(77);
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].content, "escaped-ok");

    // Outbound OP_6 with client_s < upstream_s (10) rewrites seq to 10.
    let resume_low = r#"{"op":6,"d":{"token":"t","session_id":"s","seq":5}}"#;
    let rewritten = relay
        .process_outbound_json(resume_low, &pipeline)
        .unwrap()
        .unwrap();
    let parsed: Value = serde_json::from_str(&rewritten).unwrap();
    assert_eq!(parsed["d"]["seq"], 10);

    // Outbound OP_6 with client_s >= upstream_s passes through verbatim without re-serialization.
    let resume_ok = r#"{"op": 6, "d": {"token": "t", "session_id": "s", "seq": 10}}"#;
    let passthrough = relay
        .process_outbound_json(resume_ok, &pipeline)
        .unwrap()
        .unwrap();
    assert_eq!(passthrough, resume_ok);
}

#[test]
fn relay_forwards_frame_when_changed_json_is_unreadable() {
    let pipeline = GatewayPipeline::default();
    pipeline.register_inbound_ref_fn(
        "echo",
        1,
        EventPredicate::for_events(["MESSAGE_CREATE"]),
        |ev| GatewayInterceptOutcome::MutateJson(ev.payload_json.to_owned()),
    );
    let mut relay = GatewayStreamRelay::new(GatewayCompression::None).unwrap();
    let frame = br#"{"op":0,"t":"MESSAGE_CREATE","s":4,"d":{"id":"1","content":"\ud83d"}}"#;
    let wire = relay
        .process_inbound_chunk_with_store(frame, &pipeline, None)
        .expect("one bad frame must not end the connection");
    assert_eq!(wire.as_deref(), Some(frame.as_slice()));
    assert_eq!(relay.seq_tracker().last_forwarded_seq(), Some(4));
    assert_eq!(relay.seq_tracker().mutated_count(), 0);
}

#[test]
fn zlib_decompressor_frees_pending_after_a_large_frame() {
    let mut x = 1u32;
    let large: Vec<u8> = std::iter::repeat_with(|| {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (x >> 24) as u8
    })
    .take(512 * 1024)
    .collect();
    let mut enc = ZlibStreamCompressor::default();
    let mut dec = ZlibStreamDecompressor::new();
    let wire = enc.compress_frame(&large).unwrap();
    assert_eq!(dec.push_chunk(&wire).unwrap().unwrap(), large);

    let next = enc.compress_frame(&large).unwrap();
    let half = next.len() / 2;
    let (_, bytes, _, _) = measure(|| {
        assert!(dec.push_chunk(&next[..half]).unwrap().is_none());
    });
    assert!(bytes > 128 * 1024, "the buffer of the first frame was kept");
    assert_eq!(dec.push_chunk(&next[half..]).unwrap().unwrap(), large);
}

#[test]
fn benchmark_gateway_stream_relay_allocations() {
    let guild_frame = make_dispatch_frame(256 * 1024, "GUILD_CREATE", 1);
    let presence_frame = make_dispatch_frame(4 * 1024, "PRESENCE_UPDATE", 2);
    let outbound_frame = make_dispatch_frame(4 * 1024, "PRESENCE_UPDATE", 0)
        .replacen(r#""op":0"#, r#""op":3"#, 1);
    let iterations = 50usize;

    for compression in [
        GatewayCompression::None,
        GatewayCompression::ZlibStream,
        GatewayCompression::ZstdStream,
    ] {
        let mut relay = GatewayStreamRelay::new(compression).unwrap();
        let pipeline = GatewayPipeline::default();

        let mut upstream_zlib = ZlibStreamCompressor::default();
        let mut upstream_zstd = ZstdStreamCompressor::new(3).unwrap();
        let mut guild_chunks = Vec::with_capacity(iterations);
        let mut presence_chunks = Vec::with_capacity(iterations);
        for _ in 0..iterations {
            match compression {
                GatewayCompression::None => {
                    guild_chunks.push(guild_frame.as_bytes().to_vec());
                    presence_chunks.push(presence_frame.as_bytes().to_vec());
                }
                GatewayCompression::ZlibStream => {
                    guild_chunks.push(upstream_zlib.compress_frame(guild_frame.as_bytes()).unwrap());
                    presence_chunks.push(upstream_zlib.compress_frame(presence_frame.as_bytes()).unwrap());
                }
                GatewayCompression::ZstdStream => {
                    guild_chunks.push(upstream_zstd.compress_frame(guild_frame.as_bytes()).unwrap());
                    presence_chunks.push(upstream_zstd.compress_frame(presence_frame.as_bytes()).unwrap());
                }
            }
        }

        // Warm up 1 frame pair so steady-state pending capacity is excluded.
        let _ = relay
            .process_inbound_chunk_with_store(&guild_chunks[0], &pipeline, None)
            .unwrap();
        let _ = relay
            .process_inbound_chunk_with_store(&presence_chunks[0], &pipeline, None)
            .unwrap();

        let (elapsed, bytes, count, max_single) = measure(|| {
            for i in 1..iterations {
                let r1 = relay
                    .process_inbound_chunk_with_store(&guild_chunks[i], &pipeline, None)
                    .unwrap();
                assert!(r1.is_some());
                let r2 = relay
                    .process_inbound_chunk_with_store(&presence_chunks[i], &pipeline, None)
                    .unwrap();
                assert!(r2.is_some());
            }
        });
        println!(
            "[AFTER] inbound {compression:?} zero_hooks ({} pairs): elapsed={elapsed:.2?} alloc_bytes={bytes} ({:.2} MiB) alloc_count={count} max_single={max_single}",
            iterations - 1,
            bytes as f64 / (1024.0 * 1024.0)
        );

        match compression {
            GatewayCompression::None => {
                assert_eq!(
                    bytes, 0,
                    "uncompressed zero-hook pass-through must perform zero heap allocations"
                );
                assert_eq!(count, 0);
            }
            GatewayCompression::ZlibStream | GatewayCompression::ZstdStream => {
                // Baseline before CoW relay was ~75 MiB and ~2400-2550 allocs for 49 pairs.
                assert!(
                    bytes < 55 * 1024 * 1024,
                    "{compression:?} zero-hook pass-through allocated too much ({bytes} bytes)"
                );
            }
        }
    }

    // Read-only hook pass-through on None compression must not clone payload_json.
    {
        let mut relay = GatewayStreamRelay::new(GatewayCompression::None).unwrap();
        let pipeline = GatewayPipeline::default();
        pipeline.register_inbound_ref_fn(
            "ro-observer",
            1,
            EventPredicate::allow_all_including_high_frequency(),
            |ev| {
                std::hint::black_box(ev.payload_json.len());
                GatewayInterceptOutcome::Pass
            },
        );

        let (elapsed, bytes, count, max_single) = measure(|| {
            for _ in 0..iterations {
                let r1 = relay
                    .process_inbound_chunk_with_store(guild_frame.as_bytes(), &pipeline, None)
                    .unwrap();
                assert!(matches!(r1, Some(Cow::Borrowed(_))));
                let r2 = relay
                    .process_inbound_chunk_with_store(presence_frame.as_bytes(), &pipeline, None)
                    .unwrap();
                assert!(matches!(r2, Some(Cow::Borrowed(_))));
            }
        });
        println!(
            "[AFTER] inbound None readonly_hook ({iterations} pairs): elapsed={elapsed:.2?} alloc_bytes={bytes} ({:.4} MiB) alloc_count={count} max_single={max_single}",
            bytes as f64 / (1024.0 * 1024.0)
        );
        assert!(
            max_single < 1024,
            "read-only hook pass-through must never clone payload_json (max_single={max_single})"
        );
    }

    // Outbound zero-hook pass-through: no DOM parsing or re-serialization, only 1 String copy per frame.
    {
        let mut relay = GatewayStreamRelay::new(GatewayCompression::None).unwrap();
        let pipeline = GatewayPipeline::default();
        let (elapsed, bytes, count, max_single) = measure(|| {
            for _ in 0..iterations {
                let out = relay
                    .process_outbound_json(&outbound_frame, &pipeline)
                    .unwrap();
                assert_eq!(out.as_deref(), Some(outbound_frame.as_str()));
            }
        });
        println!(
            "[AFTER] outbound zero_hooks ({iterations} frames): elapsed={elapsed:.2?} alloc_bytes={bytes} ({:.2} MiB) alloc_count={count} max_single={max_single}",
            bytes as f64 / (1024.0 * 1024.0)
        );
        assert_eq!(
            count, iterations,
            "outbound zero-hook pass-through should allocate only the returned String per frame"
        );
        assert_eq!(
            bytes,
            iterations * outbound_frame.len(),
            "outbound zero-hook pass-through should allocate exactly frame_json.len() per frame"
        );
    }
}
