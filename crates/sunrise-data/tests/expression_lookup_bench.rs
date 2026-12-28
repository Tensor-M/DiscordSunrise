use std::time::Instant;

use serde_json::json;
use sunrise_abi::ShadowStoreReader;
use sunrise_data::ShadowStore;

const MESSAGE_COUNT: usize = 4_000;
const GUILD_EMOJI_ID: u64 = 1_300_000_000_000_000_100;
const MESSAGE_EMOJI_ID: u64 = 1_300_000_000_000_000_200;
const MISS_EMOJI_ID: u64 = 1_300_000_000_000_000_999;

fn populate_full_store() -> ShadowStore {
    let store = ShadowStore::new();
    let ready = json!({
        "user": { "id": "100", "username": "me", "discriminator": "0" },
        "guilds": [{
            "id": "200",
            "data_mode": "full",
            "properties": { "id": "200", "name": "Bench Guild", "owner_id": "100", "features": [] },
            "roles": [],
            "channels": [{ "id": "400", "type": 0, "name": "general" }],
            "emojis": [
                { "id": GUILD_EMOJI_ID.to_string(), "name": "guild_party", "animated": true, "roles": [] }
            ],
            "stickers": []
        }]
    });
    store.ingest_event("READY", &ready.to_string()).unwrap();

    // Pad each message to ~1.9 KiB so 4,000 messages stay just under MAX_MESSAGE_JSON_BYTES (8 MiB).
    let padding = "x".repeat(1_550);
    for i in 0..MESSAGE_COUNT {
        let msg_id = 1_000_000 + i as u64;
        let content = if i == 0 {
            format!("External emoji <:msg_wave:{MESSAGE_EMOJI_ID}> {padding}")
        } else {
            format!("Regular chat message {i} {padding}")
        };
        let payload = format!(
            r#"{{"id":"{msg_id}","channel_id":"400","guild_id":"200","author":{{"id":"100","username":"me"}},"content":"{content}","timestamp":"2026-01-01T00:00:00.000Z","edited_timestamp":null,"type":0,"attachments":[],"embeds":[]}}"#
        );
        store.ingest_event("MESSAGE_CREATE", &payload).unwrap();
    }
    assert_eq!(store.stats().messages, MESSAGE_COUNT);
    store
}

#[test]
fn benchmark_expression_name_lookup_on_full_4000_message_cache() {
    let store = populate_full_store();
    let iterations = 200u32;

    let start_msg_hit = Instant::now();
    for _ in 0..iterations {
        let found = store.expression_name(MESSAGE_EMOJI_ID);
        assert_eq!(found.as_deref(), Some("msg_wave"));
        std::hint::black_box(found);
    }
    let msg_hit_total = start_msg_hit.elapsed();

    let start_miss = Instant::now();
    for _ in 0..iterations {
        let found = store.expression_name(MISS_EMOJI_ID);
        assert_eq!(found, None);
        std::hint::black_box(found);
    }
    let miss_total = start_miss.elapsed();

    let start_guild_hit = Instant::now();
    for _ in 0..iterations {
        let found = store.expression_name(GUILD_EMOJI_ID);
        assert_eq!(found.as_deref(), Some("guild_party"));
        std::hint::black_box(found);
    }
    let guild_hit_total = start_guild_hit.elapsed();

    println!(
        "[EXPRESSION_LOOKUP] 4,000 cached msgs (~7.5 MiB JSON), {iterations} iters:\n  \
         message_emoji_hit: total={msg_hit_total:.2?}, avg={:.3} us/lookup\n  \
         miss:              total={miss_total:.2?}, avg={:.3} us/lookup\n  \
         guild_emoji:       total={guild_hit_total:.2?}, avg={:.3} us/lookup (resolved=Some(\"guild_party\"))",
        msg_hit_total.as_secs_f64() * 1e6 / iterations as f64,
        miss_total.as_secs_f64() * 1e6 / iterations as f64,
        guild_hit_total.as_secs_f64() * 1e6 / iterations as f64,
    );
}
