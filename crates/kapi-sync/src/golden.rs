//! Golden packets (§11 "tahrifi" rows) and the tamper / limit matrix.
//!
//! Fixed keys and a fixed nonce make the valid packets byte-stable. The nonce path
//! (`seal_with_nonce`) exists only under `cfg(test)`. Fixtures live as hex text in
//! `tests/fixtures/`; `print_fixtures` (ignored) regenerates them.
use crate::canonical::cj;
use crate::error::{Error, JsonError};
use crate::model::*;
use crate::packet::*;
use crate::path::PacketPath;
use kapi_crypto::Key;
use serde_json::{json, Value};

const GROUP: &str = "11111111-1111-4111-8111-111111111111";
const DEVICE: &str = "22222222-2222-4222-8222-222222222222";
const SOURCE: &str = "33333333-3333-4333-8333-333333333333";
const CREATED: &str = "2026-11-18T09:30:00.250000Z";
const ZERO: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const NONCE: [u8; 24] = [0x33; 24];

fn seed() -> Key {
    Key::from_slice(&[0x11; 32]).unwrap()
}
fn pkey() -> Key {
    packet_key(&Key::from_slice(&[0x22; 32]).unwrap()).unwrap()
}
fn public() -> [u8; 32] {
    kapi_crypto::signing_public_key(&seed())
}
fn op(n: u8) -> String {
    format!("44444444-4444-4444-8444-4444444444{n:02x}")
}

fn record(seq: u64, kind: &str, scoped: bool, body: Value) -> Value {
    let (s, g, e) = if scoped {
        (json!(SOURCE), json!(2), json!(1))
    } else {
        (Value::Null, Value::Null, Value::Null)
    };
    json!({"type": kind, "version": 1, "seq": seq, "op_id": op(seq as u8), "source_id": s,
        "owner_generation": g, "data_epoch": e, "body": body})
}

fn rec(value: Value) -> Record {
    Record::from_value(&value).unwrap()
}

fn mixed_records() -> Vec<Record> {
    let event = json!({"event": {"id": "01900000-0000-7000-8000-000000000001", "kind": "instant",
        "type": "listen", "source": "lastfm", "device_id": DEVICE, "dedup_key": "lastfm:1",
        "title": "Gökyüzü \u{1F3B5}", "subtitle": "Sanatçı", "started_at": "2026-11-18T09:00:00.000000Z",
        "duration_s": null, "meta": {"artist": "Ä", "album": "Z"}}});
    let usage = json!({"hour": "2026-11-18T08:00:00.000000Z", "kind": "app", "device_id": DEVICE,
        "rows": [{"name": "alacritty", "seconds": 120}, {"name": "firefox", "seconds": 3000}]});
    vec![
        rec(record(5, "event.put", true, event)),
        rec(record(6, "usage.replace", true, usage)),
        rec(record(
            7,
            "device.rename",
            false,
            json!({"name": "Masaüstü"}),
        )),
        rec(record(
            8,
            "follow.set",
            false,
            json!({"kind": "show", "tmdb_id": 1399, "state": "follow", "title": "Dizi Bir",
                "added_at": "2026-11-18T09:00:00.000000Z", "changed_at": "2026-11-18T09:00:00.000000Z"}),
        )),
        rec(record(9, "redacted", false, json!({}))),
    ]
}

fn minimal_records() -> Vec<Record> {
    vec![rec(record(1, "redacted", false, json!({})))]
}

fn params(created: &str) -> SealParams<'_> {
    SealParams {
        group_id: GROUP,
        device_id: DEVICE,
        control_revision: 3,
        key_epoch: 1,
        created_at: created,
        prev_packet_sha256: ZERO,
    }
}

fn seal_fixed(records: &[Record]) -> SealedPacket {
    seal_with_nonce(&params(CREATED), records, &pkey(), &seed(), NONCE).unwrap()
}

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).expect("fixture present");
    hex::decode(text.trim()).unwrap()
}

#[test]
#[ignore = "prints fixtures; run with --nocapture to regenerate"]
fn print_fixtures() {
    for (name, records) in [
        ("valid_mixed", mixed_records()),
        ("valid_minimal", minimal_records()),
    ] {
        let p = seal_fixed(&records);
        println!("FIXTURE {name}.hex {}", hex::encode(&p.bytes));
        println!("FIXTURE {name}.sha256 {}", p.packet_sha256);
    }
}

#[test]
fn valid_fixtures_are_byte_exact_and_open() {
    for (name, records) in [
        ("valid_mixed", mixed_records()),
        ("valid_minimal", minimal_records()),
    ] {
        let bytes = fixture(&format!("{name}.hex"));
        let sealed = seal_fixed(&records);
        assert_eq!(sealed.bytes, bytes, "{name} bytes drifted");
        let digest = String::from_utf8(
            std::fs::read(format!(
                "{}/tests/fixtures/{name}.sha256",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(digest.trim(), sealed.packet_sha256);
        let opened = open_packet(&bytes, &public(), &pkey()).unwrap();
        assert_eq!(opened.records, records);
        assert_eq!(opened.header, sealed.header);
        assert_eq!(opened.packet_sha256, packet_sha256(&bytes));
    }
}

#[test]
fn header_and_frame_layout() {
    let bytes = fixture("valid_mixed.hex");
    assert_eq!(&bytes[..8], b"KAPISYN\x01");
    let n = u32::from_be_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let header = &bytes[12..12 + n];
    assert_eq!(
        std::str::from_utf8(header).unwrap(),
        format!(
            "{{\"compression\":\"none\",\"control_revision\":3,\"created_at\":\"{CREATED}\",\
\"device_id\":\"{DEVICE}\",\"first_seq\":5,\"group_id\":\"{GROUP}\",\"key_epoch\":1,\
\"last_seq\":9,\"plaintext_bytes\":{},\"prev_packet_sha256\":\"{ZERO}\",\
\"protocol_major\":1,\"protocol_minor\":0,\"record_count\":5}}",
            sealed_plaintext_len()
        )
    );
    // nonce sits right after the segment magic
    assert_eq!(&bytes[12 + n..12 + n + 8], b"KAPISEG\x01");
    assert_eq!(&bytes[12 + n + 8..12 + n + 32], &NONCE);
    let path = PacketPath::from_header(&Frame::parse(&bytes).unwrap().header().clone()).unwrap();
    assert_eq!(
        path.format(),
        format!("{DEVICE}/2026-11/0000000000000005-0000000000000009.packet")
    );
}

fn sealed_plaintext_len() -> usize {
    encode_records(&mixed_records()).unwrap().len()
}

fn resign(bytes: &mut [u8]) {
    let split = bytes.len() - 64;
    let sig = kapi_crypto::sign(
        &seed(),
        &[b"kapi-packet-v1\0".as_slice(), &bytes[..split]].concat(),
    );
    bytes[split..].copy_from_slice(&sig);
}

fn header_len(bytes: &[u8]) -> usize {
    u32::from_be_bytes(bytes[8..12].try_into().unwrap()) as usize
}

fn epoch_pos(bytes: &[u8]) -> usize {
    let needle = b"\"key_epoch\":1";
    let at = bytes
        .windows(needle.len())
        .position(|w| w == needle)
        .unwrap();
    at + needle.len() - 1
}

fn err(bytes: &[u8]) -> Error {
    open_packet(bytes, &public(), &pkey()).unwrap_err()
}

#[test]
fn tamper_matrix() {
    let good = fixture("valid_mixed.hex");
    let h = header_len(&good);
    let seg = 12 + h; // start of E
    let end = good.len() - 64;

    let mutate = |f: &dyn Fn(&mut Vec<u8>)| {
        let mut b = good.clone();
        f(&mut b);
        b
    };
    // (name, bytes, expected)
    let cases: Vec<(&str, Vec<u8>, Error)> = vec![
        ("trailing byte", mutate(&|b| b.push(0)), Error::Length),
        (
            "trailing byte resigned",
            mutate(&|b| {
                b.insert(b.len() - 64, 0);
                resign(b);
            }),
            Error::Length,
        ),
        (
            "truncated",
            mutate(&|b| {
                b.pop();
            }),
            Error::Length,
        ),
        ("empty", vec![], Error::FrameSize),
        ("oversize", vec![0; MAX_PACKET_BYTES + 1], Error::FrameSize),
        ("magic byte", mutate(&|b| b[0] ^= 1), Error::BadMagic),
        (
            "framing version",
            mutate(&|b| b[7] = 2),
            Error::UpgradeRequired,
        ),
        (
            "header length zero",
            mutate(&|b| b[8..12].copy_from_slice(&0u32.to_be_bytes())),
            Error::HeaderLength,
        ),
        (
            "header length huge",
            mutate(&|b| b[8..12].copy_from_slice(&5000u32.to_be_bytes())),
            Error::HeaderLength,
        ),
        (
            "header content",
            mutate(&|b| {
                let i = epoch_pos(b);
                b[i] = b'2';
            }),
            Error::BadSignature,
        ),
        ("nonce", mutate(&|b| b[seg + 8] ^= 1), Error::BadSignature),
        (
            "ciphertext",
            mutate(&|b| b[seg + 40] ^= 1),
            Error::BadSignature,
        ),
        ("tag", mutate(&|b| b[end - 1] ^= 1), Error::BadSignature),
        (
            "signature",
            mutate(&|b| {
                let n = b.len();
                b[n - 1] ^= 1;
            }),
            Error::BadSignature,
        ),
        (
            "segment magic",
            mutate(&|b| {
                b[seg] ^= 1;
            }),
            Error::BadSignature,
        ),
        // Valid signature over damaged content: authenticated decryption must catch it.
        (
            "nonce resigned",
            mutate(&|b| {
                b[seg + 8] ^= 1;
                resign(b);
            }),
            Error::Tampered,
        ),
        (
            "ciphertext resigned",
            mutate(&|b| {
                b[seg + 40] ^= 1;
                resign(b);
            }),
            Error::Tampered,
        ),
        (
            "tag resigned",
            mutate(&|b| {
                b[end - 1] ^= 1;
                resign(b);
            }),
            Error::Tampered,
        ),
        (
            "segment magic resigned",
            mutate(&|b| {
                b[seg] ^= 1;
                resign(b);
            }),
            Error::Tampered,
        ),
        // Header changed but still canonical/valid, signature refreshed: AAD mismatch.
        (
            "aad resigned",
            mutate(&|b| {
                let i = epoch_pos(b);
                b[i] = b'2';
                resign(b);
            }),
            Error::Tampered,
        ),
    ];
    for (name, bytes, want) in cases {
        assert_eq!(err(&bytes), want, "{name}");
    }
    // plaintext length lie: header says one byte more -> frame length error pre-crypto
    let mut lie = good.clone();
    let text = String::from_utf8(lie[12..seg].to_vec()).unwrap();
    let n = sealed_plaintext_len();
    let lied = text.replace(
        &format!("\"plaintext_bytes\":{n}"),
        &format!("\"plaintext_bytes\":{}", n + 1),
    );
    assert_eq!(lied.len(), text.len());
    lie[12..seg].copy_from_slice(lied.as_bytes());
    resign(&mut lie);
    assert_eq!(err(&lie), Error::Length);

    // wrong keys
    let other = kapi_crypto::signing_public_key(&Key::from_slice(&[0x77; 32]).unwrap());
    assert_eq!(
        open_packet(&good, &other, &pkey()).unwrap_err(),
        Error::BadSignature
    );
    let wrong = packet_key(&Key::from_slice(&[0x55; 32]).unwrap()).unwrap();
    assert_eq!(
        open_packet(&good, &public(), &wrong).unwrap_err(),
        Error::Tampered
    );
    // signature is checked before decryption: bad signature + wrong key = BadSignature
    let mut bad = good.clone();
    let n = bad.len();
    bad[n - 1] ^= 1;
    assert_eq!(
        open_packet(&bad, &public(), &wrong).unwrap_err(),
        Error::BadSignature
    );
}

#[test]
fn header_must_be_canonical_bytes() {
    let good = fixture("valid_mixed.hex");
    let h = header_len(&good);
    let text = String::from_utf8(good[12..12 + h].to_vec()).unwrap();
    // pretty spacing, same value
    let spaced = text.replacen(",\"control_revision\"", ", \"control_revision\"", 1);
    let mut b = good[..8].to_vec();
    b.extend_from_slice(&(spaced.len() as u32).to_be_bytes());
    b.extend_from_slice(spaced.as_bytes());
    b.extend_from_slice(&good[12 + h..]);
    resign(&mut b);
    assert_eq!(err(&b), Error::HeaderNotCanonical);
    // unknown header field
    let extra = text.replacen("{", "{\"aaa\":1,", 1);
    let mut b = good[..8].to_vec();
    b.extend_from_slice(&(extra.len() as u32).to_be_bytes());
    b.extend_from_slice(extra.as_bytes());
    b.extend_from_slice(&good[12 + h..]);
    resign(&mut b);
    assert_eq!(err(&b), Error::UpgradeRequired);
}

/// Frame built by hand around arbitrary plaintext with a matching, valid header.
fn handmade(plaintext: &[u8], first: u64, last: u64, count: u64) -> Vec<u8> {
    let header = Header {
        group_id: GROUP.into(),
        device_id: DEVICE.into(),
        control_revision: 3,
        key_epoch: 1,
        first_seq: first,
        last_seq: last,
        record_count: count,
        created_at: CREATED.into(),
        prev_packet_sha256: ZERO.into(),
        plaintext_bytes: plaintext.len() as u64,
    };
    let hb = header.canonical_bytes().unwrap();
    let mut f = b"KAPISYN\x01".to_vec();
    f.extend_from_slice(&(hb.len() as u32).to_be_bytes());
    f.extend_from_slice(&hb);
    let aad = f.clone();
    f.extend_from_slice(&kapi_crypto::seal_segment(&pkey(), plaintext, &aad).unwrap());
    let sig = kapi_crypto::sign(&seed(), &[b"kapi-packet-v1\0".as_slice(), &f].concat());
    f.extend_from_slice(&sig);
    f
}

fn line(seq: u64) -> String {
    format!(
        "{}\n",
        cj(&record(seq, "redacted", false, json!({})))
            .map(|b| String::from_utf8(b).unwrap())
            .unwrap()
    )
}

#[test]
fn jsonl_rules_and_sequence() {
    let ok = handmade(format!("{}{}", line(1), line(2)).as_bytes(), 1, 2, 2);
    assert_eq!(
        open_packet(&ok, &public(), &pkey()).unwrap().records.len(),
        2
    );

    let l1 = line(1);
    let l2 = line(2);
    type Case<'a> = (&'a str, Vec<u8>, u64, u64, u64, Error);
    let cases: Vec<Case> = vec![
        (
            "no final LF",
            format!("{}{}", l1, l2.trim_end()).into_bytes(),
            1,
            2,
            2,
            Error::Jsonl,
        ),
        (
            "CRLF",
            format!("{}\r\n", l1.trim_end()).into_bytes(),
            1,
            1,
            1,
            Error::Jsonl,
        ),
        (
            "blank line",
            format!("{l1}\n{l2}").into_bytes(),
            1,
            2,
            2,
            Error::Jsonl,
        ),
        (
            "seq gap",
            format!("{}{}", line(1), line(3)).into_bytes(),
            1,
            2,
            2,
            Error::Sequence,
        ),
        (
            "seq not first",
            format!("{}{}", line(2), line(3)).into_bytes(),
            1,
            2,
            2,
            Error::Sequence,
        ),
        (
            "count mismatch",
            format!("{l1}{l2}").into_bytes(),
            1,
            3,
            3,
            Error::Length,
        ),
        (
            "duplicate key",
            b"{\"a\":1,\"a\":2}\n".to_vec(),
            1,
            1,
            1,
            Error::Json(JsonError::DuplicateKey),
        ),
        (
            "BOM",
            [b"\xEF\xBB\xBF".as_slice(), l1.as_bytes()].concat(),
            1,
            1,
            1,
            Error::Json(JsonError::Bom),
        ),
        (
            "unknown type",
            l1.replace("redacted", "future.thing").into_bytes(),
            1,
            1,
            1,
            Error::UpgradeRequired,
        ),
        (
            "unknown version",
            l1.replace("\"version\":1", "\"version\":2").into_bytes(),
            1,
            1,
            1,
            Error::UpgradeRequired,
        ),
        (
            "bool seq",
            l1.replace("\"seq\":1", "\"seq\":true").into_bytes(),
            1,
            1,
            1,
            Error::Schema,
        ),
        (
            "float seq",
            l1.replace("\"seq\":1", "\"seq\":1.0").into_bytes(),
            1,
            1,
            1,
            Error::Schema,
        ),
        (
            "seq zero",
            l1.replace("\"seq\":1", "\"seq\":0").into_bytes(),
            1,
            1,
            1,
            Error::Schema,
        ),
        (
            "extra envelope field",
            l1.replacen('{', "{\"x\":1,", 1).into_bytes(),
            1,
            1,
            1,
            Error::Schema,
        ),
    ];
    for (name, plain, first, last, count, want) in cases {
        let packet = handmade(&plain, first, last, count);
        assert_eq!(
            open_packet(&packet, &public(), &pkey()).unwrap_err(),
            want,
            "{name}"
        );
    }
}

#[test]
fn limits() {
    // 1025 records
    let many: Vec<Record> = (1..=1025)
        .map(|n| rec(record(n, "redacted", false, json!({}))))
        .collect();
    assert_eq!(encode_records(&many).unwrap_err(), Error::Limit);
    assert_eq!(
        encode_records(&many[..1024]).map(|p| !p.is_empty()),
        Ok(true)
    );
    assert_eq!(encode_records(&[]).unwrap_err(), Error::Limit);
    // non-contiguous input to the sealer
    assert_eq!(
        encode_records(&[many[0].clone(), many[2].clone()]).unwrap_err(),
        Error::Sequence
    );
    // over-long line (64 KiB incl. LF) at JSONL parse level
    let mut big = String::from("{\"pad\":\"");
    big.push_str(&"a".repeat(MAX_LINE_BYTES));
    big.push_str("\"}\n");
    let header = Header {
        group_id: GROUP.into(),
        device_id: DEVICE.into(),
        control_revision: 3,
        key_epoch: 1,
        first_seq: 1,
        last_seq: 1,
        record_count: 1,
        created_at: CREATED.into(),
        prev_packet_sha256: ZERO.into(),
        plaintext_bytes: big.len() as u64,
    };
    assert_eq!(
        parse_records(big.as_bytes(), &header).unwrap_err(),
        Error::Limit
    );
    // plaintext above 3 MiB
    let huge = vec![b'\n'; MAX_PLAINTEXT_BYTES + 1];
    let mut h2 = header.clone();
    h2.plaintext_bytes = huge.len() as u64;
    assert_eq!(parse_records(&huge, &h2).unwrap_err(), Error::Limit);
    // header validation refuses record_count > 1024 and plaintext_bytes > 3 MiB
    let mut h3 = header.clone();
    h3.last_seq = 1025;
    h3.record_count = 1025;
    assert_eq!(h3.validate().unwrap_err(), Error::Limit);
    let mut h4 = header;
    h4.plaintext_bytes = MAX_PLAINTEXT_BYTES as u64 + 1;
    assert_eq!(h4.validate().unwrap_err(), Error::Limit);
}

#[test]
fn counters_are_bounded_to_2_pow_53() {
    let ok = record(9_007_199_254_740_991, "redacted", false, json!({}));
    assert!(Record::from_value(&ok).is_ok());
    let over = record(9_007_199_254_740_992, "redacted", false, json!({}));
    assert_eq!(Record::from_value(&over).unwrap_err(), Error::Schema);
}

#[test]
fn production_seal_uses_fresh_nonces_and_round_trips() {
    let records = mixed_records();
    let a = seal(&params(CREATED), &records, &pkey(), &seed()).unwrap();
    let b = seal(&params(CREATED), &records, &pkey(), &seed()).unwrap();
    assert_ne!(a.bytes, b.bytes);
    assert_eq!(
        open_packet(&a.bytes, &public(), &pkey()).unwrap().records,
        records
    );
}

#[test]
fn handoff_allowlist_never_echoes_values() {
    let body = json!({"handoff_id": op(1), "source_id": SOURCE,
        "from_device_id": DEVICE, "to_device_id": GROUP, "from_generation": 2, "to_generation": 3,
        "final_seq": 9, "cursor_version": 1,
        "cursor_ref": {"part_count": 1, "total_bytes": 10, "sha256": ZERO}});
    let ok = record(9, "source.handoff", true, body.clone());
    assert!(Record::from_value(&ok).is_ok());
    let mut leaky = body;
    leaky["api_key"] = json!("SECRET-TOKEN-VALUE");
    let e = Record::from_value(&record(9, "source.handoff", true, leaky)).unwrap_err();
    assert_eq!(e, Error::Schema);
    assert!(!format!("{e:?} {e}").contains("SECRET"));
    assert!(!format!("{e:?}").contains("api_key"));
}

#[test]
fn path_strictness() {
    let p = format!("{DEVICE}/2026-11/0000000000000005-0000000000000008.packet");
    assert_eq!(PacketPath::parse(&p).unwrap().format(), p);
    for bad in [
        format!("../{DEVICE}/2026-11/0000000000000005-0000000000000008.packet"),
        format!("/{p}"),
        p.replace("2026-11", "2026-13"),
        p.replace("0000000000000005", "5"),
        p.to_uppercase(),
        format!("{p}.tmp"),
        p.replace('/', "\\"),
        p.replace("0000000000000008", "0000000000000004"),
    ] {
        assert_eq!(PacketPath::parse(&bad).unwrap_err(), Error::Path, "{bad}");
    }
}

#[test]
fn follow_set_is_strict() {
    let at = "2026-11-18T09:00:00.000000Z";
    let ok = |body: Value| Record::from_value(&record(3, "follow.set", false, body));
    let base = || {
        json!({"kind": "movie", "tmdb_id": 7, "state": "follow", "title": null,
            "added_at": at, "changed_at": at})
    };
    let parsed = ok(base()).unwrap();
    assert_eq!(parsed.to_value()["body"], base());
    assert!(parsed.source.is_none(), "follow.set is sourceless");
    // a tombstone has no title; a movie is never muted; a show may be
    let mut v = base();
    v["state"] = json!("removed");
    assert!(ok(v.clone()).is_ok());
    v["title"] = json!("x");
    assert!(ok(v).is_err());
    let mut v = base();
    v["state"] = json!("mute");
    assert!(ok(v.clone()).is_err());
    v["kind"] = json!("show");
    assert!(ok(v).is_ok());
    // bad fields: kind, id range, state, title shape, timestamps, unknown and missing keys
    for (key, bad) in [
        ("kind", json!("book")),
        ("tmdb_id", json!(0)),
        ("tmdb_id", json!(2_147_483_648u64)),
        ("tmdb_id", json!(1.0)),
        ("state", json!("maybe")),
        ("title", json!("")),
        ("title", json!(" padded")),
        ("title", json!("two  spaces")),
        ("title", json!("x".repeat(201))),
        ("title", json!(5)),
        ("added_at", json!("2026-11-18T09:00:00Z")),
        ("changed_at", json!("2026-11-18 09:00:00.000000Z")),
        ("changed_at", json!(null)),
    ] {
        let mut v = base();
        v[key] = bad.clone();
        assert!(ok(v).is_err(), "{key}={bad}");
    }
    let mut v = base();
    v["extra"] = json!(1);
    assert!(ok(v).is_err());
    let mut v = base();
    v.as_object_mut().unwrap().remove("title");
    assert!(ok(v).is_err());
    // a source scope on a sourceless type is a contract violation
    assert!(Record::from_value(&record(3, "follow.set", true, base())).is_err());
}

#[test]
fn review_set_is_strict() {
    let at = "2026-11-18T09:00:00.000000Z";
    let ok = |body: Value| Record::from_value(&record(4, "review.set", false, body));
    let base = || {
        json!({
            "kind": "game",
            "item_key": "steam:1245620",
            "title": "Örnek Oyun",
            "rating": 9,
            "body": "İlk paragraf.\n\nİkinci paragraf.",
            "spoiler": false,
            "visibility": "private",
            "tombstone": false,
            "created_at": at,
            "updated_at": at,
            "changed_at": at,
        })
    };
    let parsed = ok(base()).unwrap();
    assert_eq!(parsed.to_value()["body"], base());
    assert!(parsed.source.is_none(), "review.set is sourceless");
    // rating-only and body-only reviews are both valid; neither is rejected
    let mut rating_only = base();
    rating_only["body"] = json!("");
    assert!(ok(rating_only).is_ok());
    let mut body_only = base();
    body_only["rating"] = Value::Null;
    assert!(ok(body_only).is_ok());
    let mut neither = base();
    neither["rating"] = Value::Null;
    neither["body"] = json!("");
    assert!(ok(neither).is_err());
    // tombstone must clear title, rating, body, spoiler and keep visibility private
    let tomb = || {
        json!({
            "kind": "show",
            "item_key": "tmdb:1399",
            "title": "",
            "rating": null,
            "body": "",
            "spoiler": false,
            "visibility": "private",
            "tombstone": true,
            "created_at": at,
            "updated_at": at,
            "changed_at": at,
        })
    };
    assert!(ok(tomb()).is_ok());
    for (key, bad) in [
        ("title", json!("Dizi")),
        ("rating", json!(5)),
        ("body", json!("not")),
        ("spoiler", json!(true)),
        ("visibility", json!("public")),
    ] {
        let mut v = tomb();
        v[key] = bad.clone();
        assert!(ok(v).is_err(), "tombstone {key}={bad}");
    }
    // bad fields
    for (key, bad) in [
        ("kind", json!("podcast")),
        ("item_key", json!("")),
        ("item_key", json!("a/b")),
        ("item_key", json!("..")),
        ("item_key", json!(" padded")),
        ("item_key", json!("x".repeat(129))),
        ("item_key", json!("a\nb")),
        ("title", json!("")),
        ("title", json!(" padded")),
        ("title", json!("a\nb")),
        ("title", json!("x".repeat(201))),
        ("rating", json!(0)),
        ("rating", json!(11)),
        ("rating", json!(8.5)),
        ("body", json!("x".repeat(8001))),
        ("body", json!("a\x00b")),
        ("spoiler", json!(1)),
        ("visibility", json!("unlisted")),
        ("tombstone", json!(0)),
        ("changed_at", json!("2026-11-18T09:00:00Z")),
    ] {
        let mut v = base();
        v[key] = bad.clone();
        assert!(ok(v).is_err(), "{key}={bad}");
    }
    let mut extra = base();
    extra["extra"] = json!(1);
    assert!(ok(extra).is_err());
    assert!(Record::from_value(&record(4, "review.set", true, base())).is_err());
}
