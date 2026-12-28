use std::io::{self, Write};

use serde::Serialize;
use serde_json::ser::{CompactFormatter, Formatter, Serializer};

const MAX_EXACT: u64 = (1 << 53) - 1;

pub(super) fn to_exact_json<T: Serialize>(value: &T) -> serde_json::Result<String> {
    let mut json = Vec::with_capacity(128);
    value.serialize(&mut Serializer::with_formatter(
        &mut json,
        ExactNumbers::default(),
    ))?;
    Ok(String::from_utf8(json).expect("serde_json writes UTF-8"))
}

#[derive(Default)]
struct ExactNumbers {
    in_key: bool,
}

impl Formatter for ExactNumbers {
    fn write_u64<W: ?Sized + Write>(&mut self, writer: &mut W, value: u64) -> io::Result<()> {
        if self.in_key || value <= MAX_EXACT {
            return CompactFormatter.write_u64(writer, value);
        }
        writer.write_all(b"\"")?;
        CompactFormatter.write_u64(writer, value)?;
        writer.write_all(b"\"")
    }

    fn write_i64<W: ?Sized + Write>(&mut self, writer: &mut W, value: i64) -> io::Result<()> {
        match u64::try_from(value) {
            Ok(value) => self.write_u64(writer, value),
            Err(_) => CompactFormatter.write_i64(writer, value),
        }
    }

    fn begin_object_key<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        self.in_key = true;
        CompactFormatter.begin_object_key(writer, first)
    }

    fn end_object_key<W: ?Sized + Write>(&mut self, _writer: &mut W) -> io::Result<()> {
        self.in_key = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use serde_json::{Value, json};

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
    fn only_values_above_the_limit_become_strings() {
        let map = BTreeMap::from([(MAX_EXACT + 1, vec![MAX_EXACT, MAX_EXACT + 1, u64::MAX])]);
        assert_eq!(
            to_exact_json(&map).unwrap(),
            r#"{"9007199254740992":[9007199254740991,"9007199254740992","18446744073709551615"]}"#
        );
        let limit = MAX_EXACT as i64;
        assert_eq!(
            to_exact_json(&[limit, limit + 1, -limit - 10]).unwrap(),
            r#"[9007199254740991,"9007199254740992",-9007199254741001]"#
        );
    }
}
