//! Strict field access: every key is read exactly once, nothing is coerced
//! (`true` is never `1`, `1.0` is never `1`), and leftovers are reported.
use crate::canonical::{is_sha256_hex, is_uuid, MAX_SAFE_INT};
use crate::error::{Error, Result};
use serde_json::{Map, Value};

pub(crate) struct Obj<'a> {
    map: &'a Map<String, Value>,
    used: usize,
}

pub(crate) fn uint_in(value: &Value, min: u64, max: u64) -> Result<u64> {
    value
        .as_u64()
        .filter(|n| (min..=max).contains(n))
        .ok_or(Error::Schema)
}

pub(crate) fn text_in(value: &Value, min: usize, max: usize) -> Result<&str> {
    let text = value.as_str().ok_or(Error::Schema)?;
    let chars = text.chars().count();
    if (min..=max).contains(&chars) {
        Ok(text)
    } else {
        Err(Error::Schema)
    }
}

impl<'a> Obj<'a> {
    pub fn new(value: &'a Value) -> Result<Self> {
        match value {
            Value::Object(map) => Ok(Self { map, used: 0 }),
            _ => Err(Error::Schema),
        }
    }
    pub fn get(&mut self, key: &str) -> Result<&'a Value> {
        let value = self.map.get(key).ok_or(Error::Schema)?;
        self.used += 1;
        Ok(value)
    }
    pub fn str(&mut self, key: &str, min: usize, max: usize) -> Result<&'a str> {
        text_in(self.get(key)?, min, max)
    }
    pub fn uint(&mut self, key: &str, min: u64, max: u64) -> Result<u64> {
        uint_in(self.get(key)?, min, max)
    }
    /// Protocol counter: `1..=2^53-1`.
    pub fn counter(&mut self, key: &str) -> Result<u64> {
        self.uint(key, 1, MAX_SAFE_INT)
    }
    /// Counter that may be 0 (heads, part indexes, empty counts).
    pub fn counter0(&mut self, key: &str, max: u64) -> Result<u64> {
        self.uint(key, 0, max.min(MAX_SAFE_INT))
    }
    pub fn uuid(&mut self, key: &str, version: Option<u8>) -> Result<String> {
        let text = self.get(key)?.as_str().ok_or(Error::Schema)?;
        if is_uuid(text, version) {
            Ok(text.to_owned())
        } else {
            Err(Error::Schema)
        }
    }
    pub fn sha256(&mut self, key: &str) -> Result<String> {
        let text = self.get(key)?.as_str().ok_or(Error::Schema)?;
        if is_sha256_hex(text) {
            Ok(text.to_owned())
        } else {
            Err(Error::Schema)
        }
    }
    /// `null` or the value.
    pub fn nullable(&mut self, key: &str) -> Result<Option<&'a Value>> {
        let value = self.get(key)?;
        Ok(if value.is_null() { None } else { Some(value) })
    }
    /// Fail with `unknown` when the object holds keys that were never read.
    pub fn finish(self, unknown: Error) -> Result<()> {
        if self.map.len() == self.used {
            Ok(())
        } else {
            Err(unknown)
        }
    }
}
