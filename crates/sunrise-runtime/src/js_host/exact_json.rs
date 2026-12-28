use std::fmt;

use serde::ser::{
    Serialize, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
    SerializeTupleStruct, SerializeTupleVariant, Serializer,
};

const MAX_EXACT: u64 = (1 << 53) - 1;

pub(super) fn to_exact_json<T: Serialize>(value: &T) -> serde_json::Result<String> {
    let mut buf = Vec::with_capacity(128);
    let mut serializer = serde_json::Serializer::new(&mut buf);
    value.serialize(ExactSerializer { inner: &mut serializer })?;
    Ok(String::from_utf8(buf).expect("serde_json emits valid UTF-8"))
}

#[inline]
fn format_u64(mut n: u64, buf: &mut [u8; 20]) -> &str {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    std::str::from_utf8(&buf[i..]).expect("ASCII decimal digits are valid UTF-8")
}

struct ExactValue<'a, T: ?Sized>(&'a T);

impl<T: ?Sized + Serialize> Serialize for ExactValue<'_, T> {
    #[inline]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(ExactSerializer { inner: serializer })
    }
}

struct ExactSerializer<S> {
    inner: S,
}

struct ExactCompound<C>(C);

impl<S: Serializer> Serializer for ExactSerializer<S> {
    type Ok = S::Ok;
    type Error = S::Error;

    type SerializeSeq = ExactCompound<S::SerializeSeq>;
    type SerializeTuple = ExactCompound<S::SerializeTuple>;
    type SerializeTupleStruct = ExactCompound<S::SerializeTupleStruct>;
    type SerializeTupleVariant = ExactCompound<S::SerializeTupleVariant>;
    type SerializeMap = ExactCompound<S::SerializeMap>;
    type SerializeStruct = ExactCompound<S::SerializeStruct>;
    type SerializeStructVariant = ExactCompound<S::SerializeStructVariant>;

    #[inline]
    fn serialize_bool(self, v: bool) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_bool(v)
    }

    #[inline]
    fn serialize_i8(self, v: i8) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_i8(v)
    }

    #[inline]
    fn serialize_i16(self, v: i16) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_i16(v)
    }

    #[inline]
    fn serialize_i32(self, v: i32) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_i32(v)
    }

    #[inline]
    fn serialize_i64(self, v: i64) -> Result<Self::Ok, Self::Error> {
        if v > MAX_EXACT as i64 {
            let mut buf = [0u8; 20];
            self.inner.serialize_str(format_u64(v as u64, &mut buf))
        } else {
            self.inner.serialize_i64(v)
        }
    }

    #[inline]
    fn serialize_i128(self, v: i128) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_i128(v)
    }

    #[inline]
    fn serialize_u8(self, v: u8) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_u8(v)
    }

    #[inline]
    fn serialize_u16(self, v: u16) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_u16(v)
    }

    #[inline]
    fn serialize_u32(self, v: u32) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_u32(v)
    }

    #[inline]
    fn serialize_u64(self, v: u64) -> Result<Self::Ok, Self::Error> {
        if v > MAX_EXACT {
            let mut buf = [0u8; 20];
            self.inner.serialize_str(format_u64(v, &mut buf))
        } else {
            self.inner.serialize_u64(v)
        }
    }

    #[inline]
    fn serialize_u128(self, v: u128) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_u128(v)
    }

    #[inline]
    fn serialize_f32(self, v: f32) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_f32(v)
    }

    #[inline]
    fn serialize_f64(self, v: f64) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_f64(v)
    }

    #[inline]
    fn serialize_char(self, v: char) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_char(v)
    }

    #[inline]
    fn serialize_str(self, v: &str) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_str(v)
    }

    #[inline]
    fn serialize_bytes(self, v: &[u8]) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_bytes(v)
    }

    #[inline]
    fn serialize_none(self) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_none()
    }

    #[inline]
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_some(&ExactValue(value))
    }

    #[inline]
    fn serialize_unit(self) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_unit()
    }

    #[inline]
    fn serialize_unit_struct(self, name: &'static str) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_unit_struct(name)
    }

    #[inline]
    fn serialize_unit_variant(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
    ) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_unit_variant(name, variant_index, variant)
    }

    #[inline]
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        self.inner.serialize_newtype_struct(name, &ExactValue(value))
    }

    #[inline]
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        self.inner
            .serialize_newtype_variant(name, variant_index, variant, &ExactValue(value))
    }

    #[inline]
    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        self.inner.serialize_seq(len).map(ExactCompound)
    }

    #[inline]
    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, Self::Error> {
        self.inner.serialize_tuple(len).map(ExactCompound)
    }

    #[inline]
    fn serialize_tuple_struct(
        self,
        name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        self.inner.serialize_tuple_struct(name, len).map(ExactCompound)
    }

    #[inline]
    fn serialize_tuple_variant(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        self.inner
            .serialize_tuple_variant(name, variant_index, variant, len)
            .map(ExactCompound)
    }

    #[inline]
    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        self.inner.serialize_map(len).map(ExactCompound)
    }

    #[inline]
    fn serialize_struct(
        self,
        name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        self.inner.serialize_struct(name, len).map(ExactCompound)
    }

    #[inline]
    fn serialize_struct_variant(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        self.inner
            .serialize_struct_variant(name, variant_index, variant, len)
            .map(ExactCompound)
    }

    #[inline]
    fn collect_str<T: ?Sized + fmt::Display>(self, value: &T) -> Result<Self::Ok, Self::Error> {
        self.inner.collect_str(value)
    }

    #[inline]
    fn is_human_readable(&self) -> bool {
        self.inner.is_human_readable()
    }
}

impl<C: SerializeSeq> SerializeSeq for ExactCompound<C> {
    type Ok = C::Ok;
    type Error = C::Error;

    #[inline]
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_element(&ExactValue(value))
    }

    #[inline]
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

impl<C: SerializeTuple> SerializeTuple for ExactCompound<C> {
    type Ok = C::Ok;
    type Error = C::Error;

    #[inline]
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_element(&ExactValue(value))
    }

    #[inline]
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

impl<C: SerializeTupleStruct> SerializeTupleStruct for ExactCompound<C> {
    type Ok = C::Ok;
    type Error = C::Error;

    #[inline]
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_field(&ExactValue(value))
    }

    #[inline]
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

impl<C: SerializeTupleVariant> SerializeTupleVariant for ExactCompound<C> {
    type Ok = C::Ok;
    type Error = C::Error;

    #[inline]
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_field(&ExactValue(value))
    }

    #[inline]
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

impl<C: SerializeMap> SerializeMap for ExactCompound<C> {
    type Ok = C::Ok;
    type Error = C::Error;

    #[inline]
    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), Self::Error> {
        self.0.serialize_key(key)
    }

    #[inline]
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        self.0.serialize_value(&ExactValue(value))
    }

    #[inline]
    fn serialize_entry<K: ?Sized + Serialize, V: ?Sized + Serialize>(
        &mut self,
        key: &K,
        value: &V,
    ) -> Result<(), Self::Error> {
        self.0.serialize_entry(key, &ExactValue(value))
    }

    #[inline]
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

impl<C: SerializeStruct> SerializeStruct for ExactCompound<C> {
    type Ok = C::Ok;
    type Error = C::Error;

    #[inline]
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.0.serialize_field(key, &ExactValue(value))
    }

    #[inline]
    fn skip_field(&mut self, key: &'static str) -> Result<(), Self::Error> {
        self.0.skip_field(key)
    }

    #[inline]
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

impl<C: SerializeStructVariant> SerializeStructVariant for ExactCompound<C> {
    type Ok = C::Ok;
    type Error = C::Error;

    #[inline]
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.0.serialize_field(key, &ExactValue(value))
    }

    #[inline]
    fn skip_field(&mut self, key: &'static str) -> Result<(), Self::Error> {
        self.0.skip_field(key)
    }

    #[inline]
    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.0.end()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::hint::black_box;
    use std::time::Instant;

    use serde::Serialize;
    use serde_json::{Value, json};
    use sunrise_abi::{
        ActivityRecord, ChannelRecord, GuildRecord, HydrationLevel, MemberRecord, MessageRecord,
        PresenceRecord, ReadStateRecord, RelationshipRecord, RoleRecord, ShadowStoreStats,
        TypingRecord, UserRecord, VoiceStateRecord,
    };

    use super::*;

    fn legacy_to_exact_json<T: Serialize>(value: &T) -> serde_json::Result<String> {
        fn keep_exact(value: &mut Value) {
            match value {
                Value::Number(number) if number.as_u64().is_some_and(|n| n > MAX_EXACT) => {
                    *value = Value::String(number.to_string());
                }
                Value::Array(items) => items.iter_mut().for_each(keep_exact),
                Value::Object(fields) => fields.values_mut().for_each(keep_exact),
                _ => {}
            }
        }

        let mut value = serde_json::to_value(value)?;
        keep_exact(&mut value);
        serde_json::to_string(&value)
    }

    fn assert_parity<T: Serialize>(value: &T) {
        let streaming = to_exact_json(value).expect("streaming serialize");
        let legacy = legacy_to_exact_json(value).expect("legacy serialize");
        let streaming_val: Value = serde_json::from_str(&streaming).expect("streaming valid json");
        let legacy_val: Value = serde_json::from_str(&legacy).expect("legacy valid json");
        assert_eq!(streaming_val, legacy_val);
    }

    fn sample_user() -> UserRecord {
        UserRecord {
            id: 1_100_000_000_000_000_001,
            username: "sunrise".to_owned(),
            discriminator: "0".to_owned(),
            global_name: Some("Sunrise User".to_owned()),
            avatar: Some("a_1234567890abcdef".to_owned()),
            bot: false,
            public_flags: 1 << 6,
        }
    }

    fn sample_guild() -> GuildRecord {
        let mut roles = BTreeMap::new();
        roles.insert(
            1_100_000_000_000_000_010,
            RoleRecord {
                id: 1_100_000_000_000_000_010,
                guild_id: 1_100_000_000_000_000_002,
                name: "@everyone".to_owned(),
                color: 0,
                position: 0,
                permissions: 1_071_698_660_929,
                hoist: false,
            },
        );
        roles.insert(
            1_100_000_000_000_000_011,
            RoleRecord {
                id: 1_100_000_000_000_000_011,
                guild_id: 1_100_000_000_000_000_002,
                name: "Admin".to_owned(),
                color: 0xFF5500,
                position: -1,
                permissions: MAX_EXACT + 42,
                hoist: true,
            },
        );
        GuildRecord {
            id: 1_100_000_000_000_000_002,
            name: "Sunrise HQ".to_owned(),
            icon: None,
            owner_id: 1_100_000_000_000_000_001,
            member_count: 128,
            features: vec!["COMMUNITY".to_owned(), "NEWS".to_owned()],
            roles,
            hydration: HydrationLevel::Full,
        }
    }

    fn sample_message() -> MessageRecord {
        MessageRecord {
            id: 1_300_000_000_000_005_000,
            channel_id: 1_200_000_000_000_000_003,
            guild_id: Some(1_100_000_000_000_000_002),
            author_id: 1_100_000_000_000_000_001,
            content: "Hello \"world\"!\nLine 2 with unicode 🌅".to_owned(),
            timestamp: "2026-12-28T10:00:00.000Z".to_owned(),
            edited_timestamp: None,
            message_type: 0,
            referenced_message_id: Some(1_300_000_000_000_004_999),
            attachments_json: r#"[{"id":"1300000000000005001","filename":"pic.png"}]"#.to_owned(),
            embeds_json: "[]".to_owned(),
            deleted: false,
            received_at_ms: Some(1_766_000_000_000),
        }
    }

    fn sample_presence(offset: u64) -> PresenceRecord {
        PresenceRecord {
            user_id: 1_100_000_000_000_000_001 + offset,
            guild_id: if offset.is_multiple_of(2) {
                Some(1_100_000_000_000_000_002)
            } else {
                None
            },
            status: "online".to_owned(),
            desktop_status: Some("online".to_owned()),
            mobile_status: None,
            web_status: Some("idle".to_owned()),
            embedded_status: None,
            vr_status: None,
            activities: vec![ActivityRecord {
                name: "DiscordSunrise".to_owned(),
                activity_type: 0,
                details: Some("Editing code".to_owned()),
                state: Some("In workspace".to_owned()),
                start_ms: Some(1_766_000_000_000 + offset),
                end_ms: None,
            }],
        }
    }

    #[test]
    fn ids_stay_exact_and_other_numbers_stay_numbers() {
        let record = json!({
            "id": 1_100_000_000_000_000_001_u64,
            "roles": [1_100_000_000_000_000_003_u64, 7],
            "user": { "id": null, "bot": false },
            "since_ms": 1_766_000_000_000_u64,
            "position": -1,
        });
        let expected = json!({
            "id": "1100000000000000001",
            "roles": ["1100000000000000003", 7],
            "user": { "id": null, "bot": false },
            "since_ms": 1_766_000_000_000_u64,
            "position": -1,
        });
        let written: Value = serde_json::from_str(&to_exact_json(&record).unwrap()).unwrap();
        assert_eq!(written, expected);
    }

    #[test]
    fn parity_across_all_store_record_types() {
        assert_parity(&sample_user());

        let guild = sample_guild();
        assert_parity(&guild);
        // Verify BTreeMap<Snowflake, RoleRecord> emits single-quoted JSON keys (not double-quoted).
        let guild_json = to_exact_json(&guild).unwrap();
        assert!(guild_json.contains(r#""1100000000000000010":{"#));
        assert!(!guild_json.contains(r#"""1100000000000000010"""#));

        assert_parity(&ChannelRecord {
            id: 1_200_000_000_000_000_003,
            guild_id: Some(1_100_000_000_000_000_002),
            channel_type: 0,
            name: Some("general".to_owned()),
            topic: None,
            position: Some(3),
            parent_id: None,
            nsfw: false,
            last_message_id: Some(1_300_000_000_000_005_000),
            recipient_ids: vec![1_100_000_000_000_000_001, 42],
        });

        assert_parity(&MemberRecord {
            guild_id: 1_100_000_000_000_000_002,
            user_id: 1_100_000_000_000_000_001,
            nick: Some("Tensor".to_owned()),
            avatar: None,
            roles: vec![1_100_000_000_000_000_010, 1_100_000_000_000_000_011],
            joined_at: Some("2025-01-01T00:00:00.000Z".to_owned()),
            communication_disabled_until: None,
        });

        assert_parity(&sample_message());

        assert_parity(&VoiceStateRecord {
            guild_id: Some(1_100_000_000_000_000_002),
            channel_id: Some(1_200_000_000_000_000_003),
            user_id: 1_100_000_000_000_000_001,
            session_id: "sess_abc123".to_owned(),
            deaf: false,
            mute: false,
            self_deaf: true,
            self_mute: false,
            self_stream: true,
            self_video: false,
        });

        assert_parity(&sample_presence(0));

        assert_parity(&vec![
            RelationshipRecord {
                id: 1_100_000_000_000_000_099,
                relationship_type: 1,
                nickname: Some("Bestie".to_owned()),
                user_id: 1_100_000_000_000_000_099,
            },
            RelationshipRecord {
                id: 1_100_000_000_000_000_100,
                relationship_type: 2,
                nickname: None,
                user_id: 1_100_000_000_000_000_100,
            },
        ]);

        assert_parity(&ReadStateRecord {
            channel_id: 1_200_000_000_000_000_003,
            last_message_id: Some(1_300_000_000_000_005_000),
            mention_count: 5,
        });

        assert_parity(&TypingRecord {
            channel_id: 1_200_000_000_000_000_003,
            user_id: 1_100_000_000_000_000_001,
            timestamp_ms: 1_766_000_000_123,
        });

        assert_parity(&ShadowStoreStats {
            users: 100,
            guilds: 12,
            channels: 340,
            members: 5_000,
            messages: 25_000,
            voice_states: 8,
            presences: 420,
            relationships: 64,
            deleted_messages: 3,
            edited_messages: 19,
        });
    }

    #[test]
    fn boundary_values_and_nested_containers() {
        #[derive(Serialize)]
        struct NewtypeId(u64);

        #[derive(Serialize)]
        struct TuplePair(u64, Option<u64>);

        #[derive(Serialize)]
        enum VariantCase {
            Unit,
            Newtype(u64),
            Tuple(u64, u64),
            Struct { exact: u64, large: u64, missing: Option<u64> },
        }

        #[derive(Serialize)]
        struct EdgeCases {
            at_max: u64,
            above_max: u64,
            max_u64: u64,
            zero: u64,
            neg_i32: i32,
            neg_i64: i64,
            pos_i64_above_max: i64,
            float_val: f64,
            none_val: Option<u64>,
            some_val: Option<u64>,
            nested_arrays: Vec<Vec<u64>>,
            nested_map: BTreeMap<u64, Vec<Option<u64>>>,
            tuple_val: (u64, u64, Option<u64>),
            newtype_id: NewtypeId,
            tuple_struct: TuplePair,
            variants: Vec<VariantCase>,
        }

        let mut nested_map = BTreeMap::new();
        nested_map.insert(MAX_EXACT, vec![Some(MAX_EXACT), None]);
        nested_map.insert(MAX_EXACT + 1, vec![Some(MAX_EXACT + 1), Some(u64::MAX)]);

        let payload = EdgeCases {
            at_max: MAX_EXACT,
            above_max: MAX_EXACT + 1,
            max_u64: u64::MAX,
            zero: 0,
            neg_i32: -42,
            neg_i64: -(MAX_EXACT as i64) - 10,
            pos_i64_above_max: (MAX_EXACT as i64) + 1,
            float_val: 3.5,
            none_val: None,
            some_val: Some(MAX_EXACT + 1),
            nested_arrays: vec![vec![0, MAX_EXACT], vec![MAX_EXACT + 1, u64::MAX]],
            nested_map,
            tuple_val: (MAX_EXACT, MAX_EXACT + 1, None),
            newtype_id: NewtypeId(MAX_EXACT + 1),
            tuple_struct: TuplePair(MAX_EXACT + 1, None),
            variants: vec![
                VariantCase::Unit,
                VariantCase::Newtype(MAX_EXACT + 1),
                VariantCase::Tuple(MAX_EXACT, MAX_EXACT + 1),
                VariantCase::Struct {
                    exact: MAX_EXACT,
                    large: MAX_EXACT + 1,
                    missing: None,
                },
            ],
        };

        assert_parity(&payload);

        let raw = to_exact_json(&payload).unwrap();
        let parsed: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["at_max"], json!(9_007_199_254_740_991_u64));
        assert_eq!(parsed["above_max"], json!("9007199254740992"));
        assert_eq!(parsed["max_u64"], json!("18446744073709551615"));
        assert_eq!(parsed["zero"], json!(0));
        assert_eq!(parsed["neg_i32"], json!(-42));
        assert_eq!(parsed["pos_i64_above_max"], json!("9007199254740992"));
        assert_eq!(parsed["float_val"], json!(3.5));
        assert_eq!(parsed["none_val"], Value::Null);
        assert_eq!(parsed["some_val"], json!("9007199254740992"));
        assert_eq!(parsed["newtype_id"], json!("9007199254740992"));
        assert_eq!(parsed["tuple_struct"], json!(["9007199254740992", null]));
    }

    #[test]
    #[ignore = "run with --release --ignored --nocapture to measure before/after latency"]
    fn bench_to_exact_json_streaming_vs_legacy() {
        let user = sample_user();
        let message = sample_message();
        let guild = sample_guild();
        let presences: Vec<PresenceRecord> = (0..250).map(sample_presence).collect();
        let relationships: Vec<RelationshipRecord> = (0..250)
            .map(|i| RelationshipRecord {
                id: 1_100_000_000_000_000_000 + i,
                relationship_type: (i % 4) as u8,
                nickname: if i.is_multiple_of(3) {
                    Some(format!("friend-{i}"))
                } else {
                    None
                },
                user_id: 1_100_000_000_000_000_000 + i,
            })
            .collect();

        fn run_case<T: Serialize>(name: &str, iters: u32, payload: &T) {
            for _ in 0..20 {
                black_box(legacy_to_exact_json(black_box(payload)).unwrap());
                black_box(to_exact_json(black_box(payload)).unwrap());
            }

            let t0 = Instant::now();
            for _ in 0..iters {
                black_box(legacy_to_exact_json(black_box(payload)).unwrap());
            }
            let legacy_ns = t0.elapsed().as_nanos() as f64 / iters as f64;

            let t1 = Instant::now();
            for _ in 0..iters {
                black_box(to_exact_json(black_box(payload)).unwrap());
            }
            let stream_ns = t1.elapsed().as_nanos() as f64 / iters as f64;

            println!(
                "{name:<28} legacy: {legacy_ns:>10.1} ns | streaming: {stream_ns:>10.1} ns | speedup: {:.2}x",
                legacy_ns / stream_ns
            );
            assert!(
                stream_ns < legacy_ns,
                "expected streaming ({stream_ns:.1} ns) to beat legacy ({legacy_ns:.1} ns) on {name}"
            );
        }

        println!("=== to_exact_json benchmark (legacy Value DOM vs streaming) ===");
        run_case("single UserRecord", 50_000, &user);
        run_case("single MessageRecord", 50_000, &message);
        run_case("single GuildRecord", 20_000, &guild);
        run_case("bulk 250 PresenceRecord", 1_000, &presences);
        run_case("bulk 250 RelationshipRecord", 2_000, &relationships);
    }
}
