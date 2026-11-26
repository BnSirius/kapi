//! Packet path `<device-id>/<yyyy-mm>/<first:016>-<last:016>.packet` (§3.2).
//!
//! The month is only a placement hint taken from `created_at` (UTC); the file name is
//! never a trust source. Parsing is exact: the parsed value must format back to the
//! input byte for byte, so traversal (`..`, absolute, backslash, extra components),
//! upper-case ids, non-padded numbers and any other spelling are rejected.
use crate::canonical::{is_uuid, parse_timestamp, MAX_SAFE_INT};
use crate::error::{Error, Result};
use crate::model::Header;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketPath {
    pub device_id: String,
    pub year: u16,
    pub month: u8,
    pub first_seq: u64,
    pub last_seq: u64,
}

impl PacketPath {
    pub fn new(device_id: &str, created_at: &str, first_seq: u64, last_seq: u64) -> Result<Self> {
        let (year, month, ..) = parse_timestamp(created_at)?.civil();
        let path = Self {
            device_id: device_id.to_owned(),
            year: u16::try_from(year).map_err(|_| Error::Path)?,
            month: u8::try_from(month).map_err(|_| Error::Path)?,
            first_seq,
            last_seq,
        };
        path.validate()?;
        Ok(path)
    }

    pub fn from_header(header: &Header) -> Result<Self> {
        Self::new(
            &header.device_id,
            &header.created_at,
            header.first_seq,
            header.last_seq,
        )
    }

    fn validate(&self) -> Result<()> {
        if !is_uuid(&self.device_id, None)
            || !(1..=9999).contains(&self.year)
            || !(1..=12).contains(&self.month)
            || !(1..=MAX_SAFE_INT).contains(&self.first_seq)
            || self.last_seq < self.first_seq
            || self.last_seq > MAX_SAFE_INT
        {
            return Err(Error::Path);
        }
        Ok(())
    }

    /// Always `/`-separated, relative.
    pub fn format(&self) -> String {
        format!(
            "{}/{:04}-{:02}/{:016}-{:016}.packet",
            self.device_id, self.year, self.month, self.first_seq, self.last_seq
        )
    }

    pub fn parse(text: &str) -> Result<Self> {
        let mut parts = text.split('/');
        let (Some(device), Some(month), Some(file), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(Error::Path);
        };
        let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        let number = |s: &str| -> Result<u64> {
            if digits(s) && !s.is_empty() {
                s.parse().map_err(|_| Error::Path)
            } else {
                Err(Error::Path)
            }
        };
        let (year, month) = month.split_once('-').ok_or(Error::Path)?;
        let stem = file.strip_suffix(".packet").ok_or(Error::Path)?;
        let (first, last) = stem.split_once('-').ok_or(Error::Path)?;
        if year.len() != 4 || month.len() != 2 || first.len() != 16 || last.len() != 16 {
            return Err(Error::Path);
        }
        let path = Self {
            device_id: device.to_owned(),
            year: u16::try_from(number(year)?).map_err(|_| Error::Path)?,
            month: u8::try_from(number(month)?).map_err(|_| Error::Path)?,
            first_seq: number(first)?,
            last_seq: number(last)?,
        };
        path.validate()?;
        if path.format() == text {
            Ok(path)
        } else {
            Err(Error::Path)
        }
    }

    /// Whether the placement agrees with a verified header. A mismatch is a layout
    /// problem, not an authentication verdict; the importer decides what to do.
    pub fn matches(&self, header: &Header) -> bool {
        Self::from_header(header).is_ok_and(|expected| *self == expected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: &str = "6f1c1c7e-2a53-4f5b-9a0e-3d9d2f4b7a10";

    #[test]
    fn round_trips() {
        let path = PacketPath::new(DEVICE, "2026-11-18T10:00:00.000000Z", 5, 9).unwrap();
        let text = path.format();
        assert_eq!(
            text,
            format!("{DEVICE}/2026-11/0000000000000005-0000000000000009.packet")
        );
        assert_eq!(PacketPath::parse(&text).unwrap(), path);
    }

    #[test]
    fn month_comes_from_created_at_utc() {
        let path = PacketPath::new(DEVICE, "2026-12-31T23:59:59.999999Z", 1, 1).unwrap();
        assert_eq!((path.year, path.month), (2026, 12));
        let path = PacketPath::new(DEVICE, "2027-01-01T00:00:00.000000Z", 1, 1).unwrap();
        assert_eq!((path.year, path.month), (2027, 1));
    }

    #[test]
    fn rejects_everything_else() {
        let good = format!("{DEVICE}/2026-11/0000000000000005-0000000000000009.packet");
        for bad in [
            String::new(),
            format!("/{good}"),
            format!("../{good}"),
            format!("{DEVICE}/../0000000000000005-0000000000000009.packet"),
            format!("{DEVICE}/2026-11/../0000000000000005-0000000000000009.packet"),
            format!("{good}/"),
            good.replace('/', "\\"),
            good.replace(".packet", ".tmp"),
            good.replace("2026-11", "2026-13"),
            good.replace("2026-11", "2026-00"),
            good.replace("2026-11", "26-11"),
            good.replace("0000000000000005", "5"),
            good.replace("0000000000000009", "0000000000000004"),
            good.replace("0000000000000005", "0000000000000000"),
            good.replace(DEVICE, &DEVICE.to_uppercase()),
            good.replace(DEVICE, "device"),
            good.replace("0000000000000009", "9007199254740992"),
            format!("{good}\n"),
            good.replace("2026-11", "２０２６-11"),
            good.replace("-0000000000000009", "+000000000000009"),
        ] {
            assert_eq!(PacketPath::parse(&bad), Err(Error::Path), "{bad:?}");
        }
    }
}
