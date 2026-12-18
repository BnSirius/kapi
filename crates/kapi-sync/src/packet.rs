//! Byte framing, sealing, signing and verification of one packet (§3.1, §6 steps 1–5).
//!
//! ```text
//! F = M || U32BE(len H) || H || E || S
//! M = b"KAPISYN\x01"                       H = CJ(header)
//! E = seal_segment(K_packet[epoch], P, M || U32BE(len H) || H)
//! S = Ed25519(device, b"kapi-packet-v1\0" || F without S)     packet_sha256 = SHA256(F)
//! ```
//!
//! No I/O, no database, no keys beyond the ones handed in. Verification works on the
//! **received bytes**: the header is parsed, checked against its canonical encoding
//! and compared with the bytes on the wire, never re-encoded to produce the signed
//! message. The type system keeps the order of §6: [`Frame`] (shape only) →
//! [`Frame::verify`] (signature) → [`Verified::open`] (decrypt, JSONL, schema). The
//! caller decides between the first two which public key is pinned for the header's
//! `device_id`; nothing is decrypted before the signature is good.
use crate::canonical::{cj, parse_strict};
use crate::error::{Error, Result};
use crate::model::{
    Header, Record, MAX_HEADER_BYTES, MAX_LINE_BYTES, MAX_PACKET_BYTES, MAX_PLAINTEXT_BYTES,
    MAX_RECORDS,
};
use kapi_crypto::Key;
use sha2::{Digest, Sha256};

pub const MAGIC: &[u8; 8] = b"KAPISYN\x01";
const MAGIC_PREFIX: &[u8] = b"KAPISYN";
const SIGNATURE_DOMAIN: &[u8] = b"kapi-packet-v1\0";
/// `b"KAPISEG\x01" || nonce24` in front of the ciphertext, plus the 16-byte tag.
const SEGMENT_OVERHEAD: usize = 8 + 24 + 16;
const SIGNATURE_LEN: usize = 64;
const FIXED_PREFIX: usize = 8 + 4;

/// `K_packet[e] = derive_subkey(G[e], "kapi-sync-v1")`.
pub fn packet_key(group_key: &Key) -> Result<Key> {
    kapi_crypto::derive_subkey(group_key, "kapi-sync-v1").map_err(|_| Error::KeyInvalid)
}

/// Header fields the sealer cannot derive from the records.
#[derive(Debug, Clone)]
pub struct SealParams<'a> {
    pub group_id: &'a str,
    pub device_id: &'a str,
    pub control_revision: u64,
    pub key_epoch: u64,
    /// Canonical `YYYY-MM-DDTHH:MM:SS.ffffffZ`.
    pub created_at: &'a str,
    /// Previous packet's SHA-256 (64 zeros for the device's first packet).
    pub prev_packet_sha256: &'a str,
}

#[derive(Debug, Clone)]
pub struct SealedPacket {
    /// Exact bytes `F`: persist and publish these, never re-seal.
    pub bytes: Vec<u8>,
    pub header: Header,
    /// `SHA256(F)` as lowercase hex.
    pub packet_sha256: String,
}

pub fn packet_sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// `P`: one `CJ(record) || LF` per record, contiguous `seq`, within all limits.
pub fn encode_records(records: &[Record]) -> Result<Vec<u8>> {
    if records.is_empty() || records.len() > MAX_RECORDS {
        return Err(Error::Limit);
    }
    let mut plaintext = Vec::new();
    for (index, record) in records.iter().enumerate() {
        record.validate()?;
        if record.seq != records[0].seq + index as u64 {
            return Err(Error::Sequence);
        }
        let line = record.line()?;
        if line.len() > MAX_LINE_BYTES {
            return Err(Error::Limit);
        }
        plaintext.extend_from_slice(&line);
        if plaintext.len() > MAX_PLAINTEXT_BYTES {
            return Err(Error::Limit);
        }
    }
    Ok(plaintext)
}

/// Seal and sign a packet with a fresh CSPRNG nonce (`kapi_crypto::seal_segment`).
pub fn seal(
    params: &SealParams<'_>,
    records: &[Record],
    packet_key: &Key,
    signing_seed: &Key,
) -> Result<SealedPacket> {
    seal_with(params, records, packet_key, signing_seed, None)
}

/// Fixed-nonce variant for golden fixtures. Compiled for this crate's own tests only:
/// a reused nonce under one key destroys XChaCha20-Poly1305 confidentiality.
#[cfg(test)]
pub(crate) fn seal_with_nonce(
    params: &SealParams<'_>,
    records: &[Record],
    packet_key: &Key,
    signing_seed: &Key,
    nonce: [u8; 24],
) -> Result<SealedPacket> {
    seal_with(params, records, packet_key, signing_seed, Some(nonce))
}

fn seal_with(
    params: &SealParams<'_>,
    records: &[Record],
    packet_key: &Key,
    signing_seed: &Key,
    nonce: Option<[u8; 24]>,
) -> Result<SealedPacket> {
    let plaintext = encode_records(records)?;
    let header = Header {
        group_id: params.group_id.to_owned(),
        device_id: params.device_id.to_owned(),
        control_revision: params.control_revision,
        key_epoch: params.key_epoch,
        first_seq: records[0].seq,
        last_seq: records[records.len() - 1].seq,
        record_count: records.len() as u64,
        created_at: params.created_at.to_owned(),
        prev_packet_sha256: params.prev_packet_sha256.to_owned(),
        plaintext_bytes: plaintext.len() as u64,
    };
    header.validate()?;
    let header_bytes = header.canonical_bytes()?;
    if header_bytes.len() > MAX_HEADER_BYTES {
        return Err(Error::Limit);
    }
    let mut frame = Vec::with_capacity(
        FIXED_PREFIX + header_bytes.len() + plaintext.len() + SEGMENT_OVERHEAD + SIGNATURE_LEN,
    );
    frame.extend_from_slice(MAGIC);
    frame.extend_from_slice(&(header_bytes.len() as u32).to_be_bytes());
    frame.extend_from_slice(&header_bytes);
    let aad = frame.clone();
    let envelope = match nonce {
        // Production: `seal_segment` draws a fresh 24-byte CSPRNG nonce.
        None => kapi_crypto::seal_segment(packet_key, &plaintext, &aad).map_err(|_| Error::Seal)?,
        // Reachable only through the test-only `seal_with_nonce` wrapper above.
        Some(nonce) => {
            let mut bound = b"KAPISEG\x01".to_vec();
            bound.extend_from_slice(&aad);
            let ciphertext = kapi_crypto::seal_with_nonce(packet_key, &nonce, &plaintext, &bound)
                .map_err(|_| Error::Seal)?;
            [b"KAPISEG\x01".as_slice(), &nonce, &ciphertext].concat()
        }
    };
    frame.extend_from_slice(&envelope);
    let signature = kapi_crypto::sign(signing_seed, &[SIGNATURE_DOMAIN, &frame].concat());
    frame.extend_from_slice(&signature);
    if frame.len() > MAX_PACKET_BYTES {
        return Err(Error::Limit);
    }
    Ok(SealedPacket {
        packet_sha256: packet_sha256(&frame),
        bytes: frame,
        header,
    })
}

/// Step 1 (§6): size, magic, header length, strict canonical header, exact frame length.
#[derive(Debug)]
pub struct Frame<'a> {
    bytes: &'a [u8],
    header: Header,
    prefix_len: usize,
}

impl<'a> Frame<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        if bytes.len() > MAX_PACKET_BYTES
            || bytes.len() < FIXED_PREFIX + 1 + SEGMENT_OVERHEAD + 1 + SIGNATURE_LEN
        {
            return Err(Error::FrameSize);
        }
        if &bytes[..7] != MAGIC_PREFIX {
            return Err(Error::BadMagic);
        }
        if bytes[7] != MAGIC[7] {
            // Same family, different framing version: wait for an upgrade.
            return Err(Error::UpgradeRequired);
        }
        let header_len = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let prefix_len = FIXED_PREFIX + header_len;
        if header_len == 0
            || header_len > MAX_HEADER_BYTES
            || prefix_len + SEGMENT_OVERHEAD + 1 + SIGNATURE_LEN > bytes.len()
        {
            return Err(Error::HeaderLength);
        }
        let header_bytes = &bytes[FIXED_PREFIX..prefix_len];
        let header = Header::from_value(&parse_strict(header_bytes, MAX_HEADER_BYTES)?)?;
        if header.canonical_bytes()? != header_bytes {
            return Err(Error::HeaderNotCanonical);
        }
        // E is exactly nonce + ciphertext + tag, so the header fixes the frame size:
        // trailing or missing bytes are a length error before any crypto runs.
        let expected = prefix_len as u64
            + SEGMENT_OVERHEAD as u64
            + header.plaintext_bytes
            + SIGNATURE_LEN as u64;
        if expected != bytes.len() as u64 {
            return Err(Error::Length);
        }
        Ok(Self {
            bytes,
            header,
            prefix_len,
        })
    }

    pub fn header(&self) -> &Header {
        &self.header
    }
    /// `SHA256(F)` of the received bytes.
    pub fn packet_sha256(&self) -> String {
        packet_sha256(self.bytes)
    }

    /// Step 2: Ed25519 over the received bytes with the key pinned for the header's
    /// `device_id`. Nothing has been decrypted yet.
    pub fn verify(self, public_key: &[u8; 32]) -> Result<Verified<'a>> {
        let split = self.bytes.len() - SIGNATURE_LEN;
        let signature: [u8; 64] = self.bytes[split..]
            .try_into()
            .map_err(|_| Error::FrameSize)?;
        let message = [SIGNATURE_DOMAIN, &self.bytes[..split]].concat();
        kapi_crypto::verify(public_key, &message, &signature).map_err(|e| match e {
            kapi_crypto::Error::Authentication => Error::BadSignature,
            _ => Error::KeyInvalid,
        })?;
        Ok(Verified { frame: self })
    }
}

/// A frame whose signature has been checked.
#[derive(Debug)]
pub struct Verified<'a> {
    frame: Frame<'a>,
}

#[derive(Debug)]
pub struct Opened {
    pub header: Header,
    pub packet_sha256: String,
    pub records: Vec<Record>,
}

impl Verified<'_> {
    pub fn header(&self) -> &Header {
        &self.frame.header
    }

    /// Steps 4–5: authenticated decryption with the exact AAD from the wire, then
    /// JSONL framing and per-record schema.
    pub fn open(&self, packet_key: &Key) -> Result<Opened> {
        let frame = &self.frame;
        let aad = &frame.bytes[..frame.prefix_len];
        let envelope = &frame.bytes[frame.prefix_len..frame.bytes.len() - SIGNATURE_LEN];
        let plaintext =
            kapi_crypto::open_segment(packet_key, envelope, aad).map_err(|_| Error::Tampered)?;
        let records = parse_records(&plaintext, &frame.header)?;
        Ok(Opened {
            header: frame.header.clone(),
            packet_sha256: frame.packet_sha256(),
            records,
        })
    }
}

/// Parse, verify and open in one call (convenience for callers that already hold the
/// pinned public key and packet key).
pub fn open_packet(bytes: &[u8], public_key: &[u8; 32], packet_key: &Key) -> Result<Opened> {
    Frame::parse(bytes)?.verify(public_key)?.open(packet_key)
}

/// JSONL rules (§3.1) plus sequence rules against the header.
pub fn parse_records(plaintext: &[u8], header: &Header) -> Result<Vec<Record>> {
    if plaintext.len() as u64 != header.plaintext_bytes {
        return Err(Error::Length);
    }
    if plaintext.len() > MAX_PLAINTEXT_BYTES {
        return Err(Error::Limit);
    }
    if plaintext.last() != Some(&b'\n') || plaintext.contains(&b'\r') {
        return Err(Error::Jsonl);
    }
    let mut records = Vec::new();
    for line in plaintext[..plaintext.len() - 1].split(|b| *b == b'\n') {
        if line.is_empty() {
            return Err(Error::Jsonl);
        }
        if line.len() + 1 > MAX_LINE_BYTES {
            return Err(Error::Limit);
        }
        if records.len() >= MAX_RECORDS {
            return Err(Error::Limit);
        }
        records.push(Record::from_value(&parse_strict(line, MAX_LINE_BYTES)?)?);
    }
    if records.len() as u64 != header.record_count {
        return Err(Error::Length);
    }
    for (index, record) in records.iter().enumerate() {
        if record.seq != header.first_seq + index as u64 {
            return Err(Error::Sequence);
        }
    }
    if records.last().map(|r| r.seq) != Some(header.last_seq) {
        return Err(Error::Sequence);
    }
    Ok(records)
}

/// `CJ(header)` of a header value, for tools that build frames by hand.
pub fn header_bytes(header: &Header) -> Result<Vec<u8>> {
    cj(&header.to_value())
}
