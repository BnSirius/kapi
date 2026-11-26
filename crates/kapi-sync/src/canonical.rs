//! `CJ(x)` and the strict parser of SENKRON-PROTOKOL §3.1.
//!
//! `CJ(x)` is exactly `json.dumps(x, ensure_ascii=False, allow_nan=False,
//! sort_keys=True, separators=(",", ":"))` as UTF-8. It is *not* RFC 8785. The
//! writer is the one `kapi-model` already uses for every `*_json` column
//! (`json_text`, the reference float `repr` included); this crate does not duplicate it.
//!
//! The parser is deliberately separate from `serde_json::from_slice`, which accepts
//! duplicate keys, silently turns `-0` into a float and huge integers into floats.
//! Rejected here: duplicate keys, invalid UTF-8, BOM, lone surrogates (raw or
//! escaped), NaN/Infinity/overflowing floats, nesting deeper than 32, integers
//! outside `i64`/`u64`. Integers stay integers and floats stay floats, so
//! `parse_strict` followed by [`cj`] reproduces the reference's `loads`/`dumps` pair.
use crate::error::{Error, JsonError, Result};
use serde_json::{Map, Number, Value};

/// Deepest allowed container nesting (top-level container is depth 1).
pub const MAX_DEPTH: usize = 32;
/// Largest protocol counter, `2^53 - 1`.
pub const MAX_SAFE_INT: u64 = (1 << 53) - 1;

/// `CJ(value)` as UTF-8 bytes.
pub fn cj(value: &Value) -> Result<Vec<u8>> {
    kapi_model::json_text(value)
        .map(String::into_bytes)
        .map_err(|_| Error::Json(JsonError::NonFinite))
}

/// Strict parse of one JSON document of at most `max_bytes`.
pub fn parse_strict(bytes: &[u8], max_bytes: usize) -> Result<Value> {
    if bytes.len() > max_bytes {
        return Err(JsonError::TooLarge.into());
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err(JsonError::Bom.into());
    }
    std::str::from_utf8(bytes).map_err(|_| JsonError::Utf8)?;
    let mut parser = Parser { s: bytes, i: 0 };
    let value = parser.value(0)?;
    parser.skip_ws();
    if parser.i != bytes.len() {
        return Err(JsonError::Syntax.into());
    }
    Ok(value)
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

type P<T> = std::result::Result<T, JsonError>;

impl Parser<'_> {
    fn skip_ws(&mut self) {
        while matches!(self.s.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn eat(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn literal(&mut self, text: &str) -> bool {
        if self.s[self.i..].starts_with(text.as_bytes()) {
            self.i += text.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> P<Value> {
        self.skip_ws();
        match self.peek().ok_or(JsonError::Syntax)? {
            b'{' => self.object(depth + 1),
            b'[' => self.array(depth + 1),
            b'"' => Ok(Value::String(self.string()?)),
            b't' if self.literal("true") => Ok(Value::Bool(true)),
            b'f' if self.literal("false") => Ok(Value::Bool(false)),
            b'n' if self.literal("null") => Ok(Value::Null),
            b'N' if self.literal("NaN") => Err(JsonError::NonFinite),
            b'I' if self.literal("Infinity") => Err(JsonError::NonFinite),
            b'-' if self.s[self.i..].starts_with(b"-Infinity") => Err(JsonError::NonFinite),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(JsonError::Syntax),
        }
    }

    fn array(&mut self, depth: usize) -> P<Value> {
        if depth > MAX_DEPTH {
            return Err(JsonError::Depth);
        }
        self.i += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.eat(b']') {
            return Ok(Value::Array(items));
        }
        loop {
            items.push(self.value(depth)?);
            self.skip_ws();
            if self.eat(b',') {
                continue;
            }
            if self.eat(b']') {
                return Ok(Value::Array(items));
            }
            return Err(JsonError::Syntax);
        }
    }

    fn object(&mut self, depth: usize) -> P<Value> {
        if depth > MAX_DEPTH {
            return Err(JsonError::Depth);
        }
        self.i += 1;
        let mut map = Map::new();
        self.skip_ws();
        if self.eat(b'}') {
            return Ok(Value::Object(map));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(JsonError::Syntax);
            }
            let key = self.string()?;
            self.skip_ws();
            if !self.eat(b':') {
                return Err(JsonError::Syntax);
            }
            let value = self.value(depth)?;
            if map.insert(key, value).is_some() {
                return Err(JsonError::DuplicateKey);
            }
            self.skip_ws();
            if self.eat(b',') {
                continue;
            }
            if self.eat(b'}') {
                return Ok(Value::Object(map));
            }
            return Err(JsonError::Syntax);
        }
    }

    fn hex4(&mut self) -> P<u32> {
        let digits = self.s.get(self.i..self.i + 4).ok_or(JsonError::Syntax)?;
        let mut value = 0;
        for &d in digits {
            value = value * 16 + (d as char).to_digit(16).ok_or(JsonError::Syntax)?;
        }
        self.i += 4;
        Ok(value)
    }

    fn string(&mut self) -> P<String> {
        self.i += 1; // opening quote
        let mut out = Vec::new();
        loop {
            let byte = self.peek().ok_or(JsonError::Syntax)?;
            self.i += 1;
            match byte {
                b'"' => return String::from_utf8(out).map_err(|_| JsonError::Utf8),
                0..=0x1f => return Err(JsonError::Syntax),
                b'\\' => {
                    let escape = self.peek().ok_or(JsonError::Syntax)?;
                    self.i += 1;
                    let ch = match escape {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let first = self.hex4()?;
                            match first {
                                0xD800..=0xDBFF => {
                                    if !(self.eat(b'\\') && self.eat(b'u')) {
                                        return Err(JsonError::LoneSurrogate);
                                    }
                                    let second = self.hex4()?;
                                    if !(0xDC00..=0xDFFF).contains(&second) {
                                        return Err(JsonError::LoneSurrogate);
                                    }
                                    char::from_u32(
                                        0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00),
                                    )
                                    .ok_or(JsonError::LoneSurrogate)?
                                }
                                0xDC00..=0xDFFF => return Err(JsonError::LoneSurrogate),
                                other => char::from_u32(other).ok_or(JsonError::Syntax)?,
                            }
                        }
                        _ => return Err(JsonError::Syntax),
                    };
                    let mut buffer = [0; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
                }
                other => out.push(other),
            }
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.i;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.i += 1;
        }
        self.i - start
    }

    fn number(&mut self) -> P<Value> {
        let start = self.i;
        self.eat(b'-');
        match self.peek() {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(JsonError::Syntax),
        }
        let mut float = false;
        if self.eat(b'.') {
            float = true;
            if self.digits() == 0 {
                return Err(JsonError::Syntax);
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            float = true;
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if self.digits() == 0 {
                return Err(JsonError::Syntax);
            }
        }
        // Leading zeros ("01") leave a digit behind and fail the caller's checks.
        let text = std::str::from_utf8(&self.s[start..self.i]).map_err(|_| JsonError::Utf8)?;
        if float {
            let number: f64 = text.parse().map_err(|_| JsonError::Syntax)?;
            Number::from_f64(number)
                .map(Value::Number)
                .ok_or(JsonError::NonFinite)
        } else if text.starts_with('-') {
            // The reference: int("-0") == 0, so "-0" is the integer 0, not -0.0.
            text.parse::<i64>()
                .map(|n| Value::Number(n.into()))
                .map_err(|_| JsonError::NumberRange)
        } else {
            text.parse::<u64>()
                .map(|n| Value::Number(n.into()))
                .map_err(|_| JsonError::NumberRange)
        }
    }
}

// ---- shared scalar validators -------------------------------------------------

/// Lowercase hyphenated UUID; `version` additionally pins the version nibble and
/// the RFC 4122/9562 variant.
pub fn is_uuid(text: &str, version: Option<u8>) -> bool {
    let b = text.as_bytes();
    let shape = b.len() == 36
        && b.iter().enumerate().all(|(i, &c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_digit() || (b'a'..=b'f').contains(&c),
        });
    if !shape {
        return false;
    }
    match version {
        None => true,
        Some(v) => b[14] == b'0' + v && matches!(b[19], b'8' | b'9' | b'a' | b'b'),
    }
}

/// Lowercase 64-hex SHA-256 text.
pub fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// 64 zeros: `prev_packet_sha256` of a device's first packet.
pub const ZERO_SHA256: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Canonical unpadded base64url, decoded. Padding, `+`/`/`, whitespace and
/// non-zero trailing bits are rejected.
pub fn decode_b64url(text: &str) -> Option<Vec<u8>> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    URL_SAFE_NO_PAD.decode(text).ok()
}
pub fn encode_b64url(bytes: &[u8]) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Strict `YYYY-MM-DDTHH:MM:SS.ffffffZ`: parses and re-formats to the same text.
pub fn parse_timestamp(text: &str) -> Result<kapi_model::Utc> {
    let at = kapi_model::Utc::parse(text).map_err(|_| Error::Schema)?;
    if at.timestamp() == text {
        Ok(at)
    } else {
        Err(Error::Schema)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(text: &str) -> Result<Value> {
        parse_strict(text.as_bytes(), 1 << 20)
    }

    #[test]
    fn cj_matches_reference_spelling() {
        let value = json!({"b": [1, 2.5, 1e16, 1e-5], "a": "ş🔒\u{7f}\n", "é": null});
        assert_eq!(
            String::from_utf8(cj(&value).unwrap()).unwrap(),
            "{\"a\":\"ş🔒\u{7f}\\n\",\"b\":[1,2.5,1e+16,1e-05],\"é\":null}"
        );
    }

    #[test]
    fn integers_and_floats_stay_distinct() {
        let value =
            p(r#"[1, 1.0, -0, -0.0, 1E2, 18446744073709551615, -9223372036854775808]"#).unwrap();
        assert_eq!(
            String::from_utf8(cj(&value).unwrap()).unwrap(),
            "[1,1.0,0,-0.0,100.0,18446744073709551615,-9223372036854775808]"
        );
    }

    #[test]
    fn rejects_what_the_protocol_forbids() {
        let cases: [(&[u8], JsonError); 16] = [
            (br#"{"a":1,"a":2}"#, JsonError::DuplicateKey),
            (b"\xEF\xBB\xBF{}", JsonError::Bom),
            (b"{\"a\":\"\xff\"}", JsonError::Utf8),
            (b"\"\xed\xa0\x80\"", JsonError::Utf8),
            (br#""\ud800""#, JsonError::LoneSurrogate),
            (br#""\udc00""#, JsonError::LoneSurrogate),
            (br#""\ud800A""#, JsonError::LoneSurrogate),
            (b"NaN", JsonError::NonFinite),
            (b"[Infinity]", JsonError::NonFinite),
            (b"-Infinity", JsonError::NonFinite),
            (b"1e999", JsonError::NonFinite),
            (b"18446744073709551616", JsonError::NumberRange),
            (b"01", JsonError::Syntax),
            (b"[1,]", JsonError::Syntax),
            (b"{\"a\":1} x", JsonError::Syntax),
            (b"\"a\nb\"", JsonError::Syntax),
        ];
        for (input, expected) in cases {
            assert_eq!(
                parse_strict(input, 1 << 20),
                Err(Error::Json(expected)),
                "{:?}",
                String::from_utf8_lossy(input)
            );
        }
    }

    #[test]
    fn depth_limit_is_32() {
        let nest = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        assert!(p(&nest(32)).is_ok());
        assert_eq!(p(&nest(33)), Err(Error::Json(JsonError::Depth)));
        let objects = |n: usize| format!("{}1{}", "{\"a\":".repeat(n), "}".repeat(n));
        assert!(p(&objects(32)).is_ok());
        assert_eq!(p(&objects(33)), Err(Error::Json(JsonError::Depth)));
    }

    #[test]
    fn size_limit_applies_before_parsing() {
        assert_eq!(
            parse_strict(b"[1,2,3]", 3),
            Err(Error::Json(JsonError::TooLarge))
        );
    }

    #[test]
    fn surrogate_pairs_and_astral_keys_sort_by_code_point() {
        // U+FF5E (BMP) sorts before U+1F600 by code point; UTF-16 order is the reverse.
        let value = p(r#"{"😀":1,"～":2,"a":3}"#).unwrap();
        assert_eq!(
            String::from_utf8(cj(&value).unwrap()).unwrap(),
            "{\"a\":3,\"\u{ff5e}\":2,\"😀\":1}"
        );
    }

    #[test]
    fn scalar_validators() {
        assert!(is_uuid("0190f3a1-7b3c-7d5e-8f00-1234567890ab", Some(7)));
        assert!(!is_uuid("0190F3A1-7B3C-7D5E-8F00-1234567890AB", None));
        assert!(!is_uuid("0190f3a1-7b3c-4d5e-8f00-1234567890ab", Some(7)));
        assert!(is_sha256_hex(ZERO_SHA256));
        assert!(!is_sha256_hex(
            &ZERO_SHA256.to_uppercase().replace('0', "A")
        ));
        assert_eq!(decode_b64url("AAAA"), Some(vec![0, 0, 0]));
        assert!(decode_b64url("AA==").is_none());
        assert!(decode_b64url("AB").is_none()); // non-zero trailing bits
        assert!(parse_timestamp("2026-11-18T10:00:00.000000Z").is_ok());
        assert!(parse_timestamp("2026-11-18T10:00:00Z").is_err());
        assert!(parse_timestamp("2026-11-18T10:00:00.000000+00:00").is_err());
    }
}
