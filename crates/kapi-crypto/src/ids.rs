//! RFC 9562 layout and process-local monotonicity match the specification.
use crate::{random_bytes, Result};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MASK: u128 = (1 << 74) - 1;
static GENERATOR: Mutex<IdGenerator> = Mutex::new(IdGenerator { last: None });

#[derive(Default)]
pub struct IdGenerator {
    last: Option<(u64, u128)>,
}
impl IdGenerator {
    pub fn next_at(&mut self, timestamp_ms: u64, random_bits: u128) -> String {
        let mut candidate = (timestamp_ms, random_bits & MASK);
        if let Some(last) = self.last {
            if candidate <= last {
                candidate = if last.1 == MASK {
                    (last.0 + 1, 0)
                } else {
                    (last.0, last.1 + 1)
                };
            }
        }
        self.last = Some(candidate);
        uuid7(candidate.0, candidate.1)
    }
}
fn format_uuid(value: u128) -> String {
    let hex = format!("{value:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}
pub fn uuid7(timestamp_ms: u64, random_bits: u128) -> String {
    format_uuid(
        ((timestamp_ms as u128) << 80)
            | (7 << 76)
            | ((random_bits >> 62) << 64)
            | (2 << 62)
            | (random_bits & ((1 << 62) - 1)),
    )
}
pub fn new_id() -> Result<String> {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| crate::Error::Invalid)?
        .as_millis() as u64;
    let random = u128::from_be_bytes(random_bytes()?);
    Ok(GENERATOR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .next_at(ms, random))
}
pub fn new_device_id() -> Result<String> {
    let mut bytes: [u8; 16] = random_bytes()?;
    bytes[6] = (bytes[6] & 15) | 0x40;
    bytes[8] = (bytes[8] & 63) | 0x80;
    Ok(format_uuid(u128::from_be_bytes(bytes)))
}
