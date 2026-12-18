//! The reference `json.dumps(value, sort_keys=True, ensure_ascii=True)` byte for byte.
//!
//! The keyfile and slot AAD are authenticated byte strings, so the writer must
//! match the reference exactly. Supported domain: objects, arrays, strings, integers,
//! booleans and null. Floats and integers beyond 64 bits are rejected instead of
//! being re-spelled differently than the reference would.
use crate::{Error, Result};
use serde_json::Value;
use std::fmt::Write;

pub fn dumps(value: &Value, item_separator: &str, key_separator: &str) -> Result<String> {
    let mut out = String::new();
    write_value(&mut out, value, item_separator, key_separator)?;
    Ok(out)
}

fn write_value(out: &mut String, value: &Value, items: &str, keys: &str) -> Result<()> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) if n.is_i64() || n.is_u64() => out.push_str(&n.to_string()),
        Value::Number(_) => return Err(Error::Invalid),
        Value::String(s) => write_string(out, s),
        Value::Array(array) => {
            out.push('[');
            for (index, item) in array.iter().enumerate() {
                if index > 0 {
                    out.push_str(items);
                }
                write_value(out, item, items, keys)?;
            }
            out.push(']');
        }
        Value::Object(object) => {
            // The reference sorts by code point; UTF-8 byte order is identical.
            let mut entries: Vec<_> = object.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push_str(items);
                }
                write_string(out, key);
                out.push_str(keys);
                write_value(out, item, items, keys)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

fn write_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(ch),
            // Everything else, including DEL and non-BMP as surrogate pairs.
            _ => {
                for unit in ch.encode_utf16(&mut [0; 2]) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::dumps;
    use serde_json::json;

    #[test]
    fn matches_reference_spelling() {
        let value = json!({"z": [1, -2, true, false, null], "a": "ş🔒\u{7f}\n\"\\\u{1}", "é": {"b": 1, "a": 2}});
        // Generated with the reference json.dumps(sort_keys=True, ensure_ascii=True).
        assert_eq!(
            dumps(&value, ",", ":").unwrap(),
            r#"{"a":"\u015f\ud83d\udd12\u007f\n\"\\\u0001","z":[1,-2,true,false,null],"\u00e9":{"a":2,"b":1}}"#
        );
        assert_eq!(
            dumps(&value, ", ", ": ").unwrap(),
            r#"{"a": "\u015f\ud83d\udd12\u007f\n\"\\\u0001", "z": [1, -2, true, false, null], "\u00e9": {"a": 2, "b": 1}}"#
        );
    }

    #[test]
    fn rejects_values_reference_would_spell_differently() {
        assert!(dumps(&json!(1.5), ",", ":").is_err());
        assert!(dumps(&json!(1e300), ",", ":").is_err());
    }
}
