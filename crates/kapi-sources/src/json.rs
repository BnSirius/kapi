//! Strict wire-JSON helpers shared by the sources.
//!
//! The reference parses provider bodies with `object_pairs_hook` (duplicate keys are an error)
//! and `parse_constant` (NaN/Infinity are an error). `serde_json` already rejects the
//! constants; duplicate keys need this visitor.
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use std::fmt;

struct Unique(Value);

struct UniqueVisitor;
impl<'de> Visitor<'de> for UniqueVisitor {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON without duplicate keys")
    }
    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }
    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Value, E> {
        Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| E::custom("non-finite number"))
    }
    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_owned()))
    }
    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(Unique(item)) = seq.next_element()? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut object = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if object.contains_key(&key) {
                return Err(de::Error::custom("duplicate key"));
            }
            let Unique(value) = map.next_value()?;
            object.insert(key, value);
        }
        Ok(Value::Object(object))
    }
}
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UniqueVisitor).map(Unique)
    }
}

/// Parse UTF-8 JSON rejecting duplicate keys, non-finite numbers and trailing data.
#[allow(clippy::result_unit_err)]
pub fn parse_unique(raw: &[u8]) -> Result<Value, ()> {
    let text = std::str::from_utf8(raw).map_err(|_| ())?;
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let Unique(value) = Unique::deserialize(&mut deserializer).map_err(|_| ())?;
    deserializer.end().map_err(|_| ())?;
    Ok(value)
}

/// Plain `json.loads`: later duplicate keys win.
#[allow(clippy::result_unit_err)]
pub fn parse_plain(raw: &[u8]) -> Result<Value, ()> {
    serde_json::from_slice(raw).map_err(|_| ())
}

/// The reference `type(value) is int` (JSON number without fraction/exponent, not bool).
pub fn as_int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_keys_are_rejected_at_any_depth() {
        assert!(parse_unique(br#"{"a":1,"a":2}"#).is_err());
        assert!(parse_unique(br#"{"x":[{"a":1,"a":2}]}"#).is_err());
        assert!(parse_unique(br#"{"a":1,"b":{"a":2}}"#).is_ok());
        assert_eq!(parse_plain(br#"{"a":1,"a":2}"#).unwrap()["a"], 2);
    }

    #[test]
    fn constants_and_trailing_data_are_rejected() {
        for bad in ["NaN", "Infinity", "-Infinity", "{} x", "", "{not json"] {
            assert!(parse_unique(bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(parse_unique(&[0xff, 0xfe]).is_err());
    }
}
