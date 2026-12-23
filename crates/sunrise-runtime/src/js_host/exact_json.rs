use serde::Serialize;
use serde_json::Value;

const MAX_EXACT: u64 = (1 << 53) - 1;

/// JSON for a plugin. JavaScript would round the larger IDs, so they are text.
pub(super) fn to_exact_json<T: Serialize>(value: &T) -> serde_json::Result<String> {
    let mut value = serde_json::to_value(value)?;
    keep_exact(&mut value);
    serde_json::to_string(&value)
}

fn keep_exact(value: &mut Value) {
    match value {
        Value::Number(number) if number.as_u64().is_some_and(|number| number > MAX_EXACT) => {
            *value = Value::String(number.to_string());
        }
        Value::Array(items) => items.iter_mut().for_each(keep_exact),
        Value::Object(fields) => fields.values_mut().for_each(keep_exact),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
}
