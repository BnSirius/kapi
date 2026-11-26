//! Folder transport, mode C (roadmap step 5.7, SENKRON-PROTOKOL §7 and §11 folder rows).
//!
//! One [`FolderSync::scan`] round does, in this order:
//!
//! 1. publishes sealed own packets and re-publishes own published packets whose canonical
//!    file is missing or different (the exact DB bytes, never re-encoded);
//! 2. walks the fixed layout `root/<device>/<yyyy-mm>/*.packet`, `root/<device>/receipts/
//!    <me>.ack` and `root/<owner>/control/*.control` with `openat(O_NOFOLLOW)` from the
//!    pinned root down. Anything that is not a regular file in the right place is skipped
//!    unopened; non-canonical names (conflict copies, `.tmp`, ...) are ignored unopened;
//! 3. feeds candidates in sequence order per author to [`Importer::accept`]. Content (one
//!    bounded read from one FD, then the hash and the signature) decides, never size or
//!    mtime: the stat cache only lets a *parked* (gap/waiting) file be skipped again;
//! 4. verifies and stores receivers' receipts, writes this device's own receipts (atomic
//!    tmp + fsync + rename), releases the outbox of packets every required receiver
//!    acknowledged (files and DB packets always stay, §7), removes stale own `.tmp` files.
//!
//! Unknown device directories are only reported. Control files are returned to the caller
//! (the trust layer validates them); this module never validates or trusts them.
//! Symlinks in ancestors of the root are followed (the OS does); the root itself and
//! everything below it are `O_NOFOLLOW`.
use crate::clock::Clock;
use crate::error::{Error, Result};
use crate::exporter::RemoteHead;
use crate::importer::{Importer, Outcome, Wait};
use crate::publisher::{PublishOutcome, Publisher};
use crate::trust::{DeviceStatus, Trust};
use kapi_crypto::{sign, signing_public_key, Key};
use kapi_store::sync_outbox::{self as outbox, MAX_PACKET_BYTES, ZERO_HASH};
use kapi_store::Database;
use kapi_sync::canonical::{
    cj, decode_b64url, encode_b64url, is_sha256_hex, is_uuid, parse_strict,
};
use kapi_sync::model::Header;
use kapi_sync::packet::{packet_sha256, Frame};
use kapi_sync::path::PacketPath;
use rusqlite::params;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Receipt documents are at most 4 KiB (§7).
pub const MAX_RECEIPT_BYTES: usize = 4096;
/// Control documents are at most 256 KiB (§8 table).
pub const MAX_CONTROL_BYTES: usize = 256 * 1024;
const RECEIPT_DOMAIN: &[u8] = b"kapi-receipt-v1\0";
const CACHE_LIMIT: usize = 10_000;
const REJECTED_CONTROL_LIMIT: usize = 4096;
/// `settings` key of the persisted scan cursor (round-robin position, listing offsets).
pub const SCAN_CURSOR_KEY: &str = "sync.folder.scan_cursor";
const OFFSET_LIMIT: usize = 256;

/// Persisted scan position: which known device was served last and where the listing of
/// oversized directories resumes, so junk can never starve valid packets for good.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct ScanCursor {
    last_dev: Option<String>,
    offsets: BTreeMap<String, usize>,
}
impl ScanCursor {
    fn load(db: &Database) -> Result<Self> {
        let value = db.read(|c| c.setting_json(SCAN_CURSOR_KEY))?;
        let mut cursor = Self::default();
        let Some(value) = value else {
            return Ok(cursor);
        };
        cursor.last_dev = value
            .get("last_dev")
            .and_then(Value::as_str)
            .filter(|d| is_uuid(d, None))
            .map(str::to_owned);
        if let Some(map) = value.get("offsets").and_then(Value::as_object) {
            for (key, offset) in map.iter().take(OFFSET_LIMIT) {
                if let Some(n) = offset.as_u64() {
                    cursor.offsets.insert(key.clone(), n as usize);
                }
            }
        }
        Ok(cursor)
    }
    fn store(&self, db: &Database) -> Result<()> {
        let value = json!({"last_dev": self.last_dev, "offsets": self.offsets});
        db.transaction(|c| c.put_setting_json(SCAN_CURSOR_KEY, &value))?;
        Ok(())
    }
    fn offset(&self, key: &str) -> usize {
        self.offsets.get(key).copied().unwrap_or(0)
    }
    fn record(&mut self, key: &str, from: usize, taken: usize, more: bool) {
        if more {
            if self.offsets.len() >= OFFSET_LIMIT && !self.offsets.contains_key(key) {
                self.offsets.clear();
            }
            self.offsets.insert(key.to_owned(), from + taken);
        } else {
            self.offsets.remove(key);
        }
    }
}

#[derive(Debug, Clone)]
pub struct FolderConfig {
    /// Directory entries listed per scan round (§7: 1.000).
    pub max_entries: usize,
    /// Bytes read per scan round (§7: 16 MiB).
    pub max_read_bytes: u64,
    /// Packets applied per round (§7: 1). Waiting packets released by it come on top.
    pub max_applies: usize,
    /// Control documents returned per round (shared round-robin across known devices).
    pub max_control: usize,
    /// Entries listed in one device or month directory per round; the rest comes in later
    /// rounds through the persisted listing offset.
    pub max_dir_entries: usize,
    /// Entries one device directory may consume of the round budget.
    pub max_device_entries: usize,
    /// Names listed in the root (no directory is opened for them), unknown ones included.
    pub max_root_entries: usize,
    /// Unknown device directory names reported per round.
    pub max_unknown_report: usize,
    /// Control document bytes read per round.
    pub max_control_bytes: u64,
    /// Own packets re-verified against the folder per round (round-robin).
    pub own_checks: usize,
    /// Own `.tmp` files older than this are removed.
    pub tmp_max_age: Duration,
    /// A parked file is re-hashed every this many scans even if its stat is unchanged.
    pub rehash_every: u32,
    /// Unchanged failing scans before `INVALID_PACKET` is reported (§7: 3).
    pub invalid_after: u32,
}
impl Default for FolderConfig {
    fn default() -> Self {
        Self {
            max_entries: 1000,
            max_read_bytes: 16 << 20,
            max_applies: 1,
            max_control: 64,
            max_dir_entries: 512,
            max_device_entries: 768,
            max_root_entries: 10_000,
            max_unknown_report: 64,
            max_control_bytes: 8 * MAX_CONTROL_BYTES as u64,
            own_checks: 64,
            tmp_max_age: Duration::from_secs(3600),
            rehash_every: 100,
            invalid_after: 3,
        }
    }
}

/// Device keys passed in; the transport never reads a keyring.
pub struct DeviceKeys<'a> {
    pub signing_seed: &'a Key,
}

/// A control document found in a folder, for the trust layer. Not validated here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlFile {
    pub owner: String,
    pub revision: u64,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Default, Clone)]
pub struct ScanReport {
    pub applied: usize,
    pub duplicates: usize,
    /// Parked behind a sequence gap.
    pub parked: usize,
    pub waiting: Vec<(String, Wait)>,
    /// Device directories not pinned by the control chain: reported, never trusted.
    pub unknown_devices: Vec<String>,
    /// Names ignored unopened (conflict copies, `.tmp`, ... ) and entries of the wrong kind.
    pub ignored: usize,
    /// Symlinks, FIFOs, sockets, directories in a file place, ...
    pub skipped_unsafe: usize,
    /// `(relative path, error code)`; nothing was applied for these.
    pub rejected: Vec<(String, &'static str)>,
    /// Failing canonical files unchanged for `invalid_after` scans: `INVALID_PACKET`.
    pub invalid: Vec<String>,
    pub control_files: Vec<ControlFile>,
    pub receipts_written: usize,
    pub receipts_accepted: usize,
    pub republished: usize,
    /// Outbox records released because every required receiver acknowledged.
    pub released_records: u64,
    pub tmp_removed: usize,
    /// Newest valid own packet seen in the folder if it is ahead of the DB: feed it to
    /// `Exporter::set_remote_head` (restore detection, §3.2).
    pub own_remote_head: Option<RemoteHead>,
    /// A budget (entries or bytes) ran out; the rest comes in a later round.
    pub truncated: bool,
}

// ---- low level -----------------------------------------------------------------------------

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}
fn io(op: &'static str) -> Error {
    Error::Io { op, errno: errno() }
}
fn cstr(text: &str) -> Result<CString> {
    CString::new(text).map_err(|_| Error::UnsafePath("NUL in name"))
}
fn fsync(fd: RawFd, op: &'static str) -> Result<()> {
    // SAFETY: valid descriptor.
    if unsafe { libc::fsync(fd) } == 0 {
        return Ok(());
    }
    match errno() {
        libc::EINVAL | libc::ENOTSUP | libc::ENOSYS => Err(Error::UnsupportedDurability),
        _ => Err(io(op)),
    }
}

/// `Ok(None)`: missing, a symlink or not a directory.
fn open_dir_opt(parent: RawFd, name: &CStr) -> Result<(Option<OwnedFd>, bool)> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: valid fd and NUL-terminated name.
    let fd = unsafe { libc::openat(parent, name.as_ptr(), flags) };
    if fd >= 0 {
        // SAFETY: fresh descriptor.
        return Ok((Some(unsafe { OwnedFd::from_raw_fd(fd) }), false));
    }
    match errno() {
        libc::ENOENT => Ok((None, false)),
        libc::ELOOP | libc::ENOTDIR => Ok((None, true)),
        libc::EACCES | libc::EPERM => Ok((None, true)),
        _ => Err(io("open directory")),
    }
}

fn ensure_dir(parent: RawFd, name: &CStr) -> Result<OwnedFd> {
    // SAFETY: valid fd and name.
    if unsafe { libc::mkdirat(parent, name.as_ptr(), 0o700) } != 0 && errno() != libc::EEXIST {
        return Err(io("mkdir"));
    }
    match open_dir_opt(parent, name)? {
        (Some(fd), _) => Ok(fd),
        _ => Err(Error::UnsafePath("symlink or not a directory")),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Dir,
    Other,
}
/// `lstat` of one entry; `None` if it vanished.
fn kind_of(dir: RawFd, name: &CStr) -> Option<Kind> {
    // SAFETY: zeroed stat is a valid out buffer; valid fd and name.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatat(dir, name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        return None;
    }
    Some(match st.st_mode & libc::S_IFMT {
        libc::S_IFREG => Kind::File,
        libc::S_IFDIR => Kind::Dir,
        _ => Kind::Other,
    })
}
fn mtime_secs(dir: RawFd, name: &CStr) -> Option<i64> {
    // SAFETY: as above.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatat(dir, name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        return None;
    }
    Some(st.st_mtime)
}

/// Names in `dir` (at most `*budget` of them; `.`/`..` free). `true` if cut short.
fn list_dir(dir: RawFd, budget: &mut usize) -> Result<(Vec<String>, bool)> {
    list_page(dir, 0, usize::MAX, budget)
}

/// Like [`list_dir`] but skips the first `skip` entries (free) and takes at most `cap`.
/// `true` when more entries follow the returned page.
fn list_page(
    dir: RawFd,
    skip: usize,
    cap: usize,
    budget: &mut usize,
) -> Result<(Vec<String>, bool)> {
    // SAFETY: a fresh descriptor, so the listing offset is not shared with `dir`.
    let fd = unsafe {
        libc::openat(
            dir,
            c".".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io("open listing"));
    }
    // SAFETY: fdopendir takes ownership of `fd` on success.
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        // SAFETY: still ours on failure.
        unsafe { libc::close(fd) };
        return Err(io("fdopendir"));
    }
    let mut names = Vec::new();
    let mut cut = false;
    let mut skipped = 0usize;
    loop {
        // SAFETY: `stream` is a live DIR; the entry is read before the next call.
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            break;
        }
        // SAFETY: d_name is NUL-terminated.
        let raw = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
        if raw == b"." || raw == b".." {
            continue;
        }
        if skipped < skip {
            skipped += 1;
            continue;
        }
        if *budget == 0 || names.len() >= cap {
            cut = true;
            break;
        }
        *budget -= 1;
        // Non UTF-8 names can never be canonical: keep a marker that cannot match.
        names.push(String::from_utf8(raw.to_vec()).unwrap_or_else(|_| "\u{fffd}".to_owned()));
    }
    // SAFETY: closes the stream and its descriptor.
    unsafe { libc::closedir(stream) };
    Ok((names, cut))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Sig {
    ino: u64,
    size: u64,
    mtime_ns: i128,
    ctime_ns: i128,
}
fn sig_of(m: &std::fs::Metadata) -> Sig {
    Sig {
        ino: m.ino(),
        size: m.len(),
        mtime_ns: i128::from(m.mtime()) * 1_000_000_000 + i128::from(m.mtime_nsec()),
        ctime_ns: i128::from(m.ctime()) * 1_000_000_000 + i128::from(m.ctime_nsec()),
    }
}

enum Read {
    Data(Vec<u8>, Sig),
    /// Missing, symlink, FIFO, directory, ... : skipped.
    Skip {
        unsafe_kind: bool,
    },
    TooBig,
    /// Changed while being read: rejected now, retried next scan.
    Changed,
}

/// One open, `O_NOFOLLOW|O_NONBLOCK` (a FIFO never blocks), regular files only, bounded.
fn read_regular(dir: RawFd, name: &CStr, limit: usize) -> Result<Read> {
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
    // SAFETY: valid fd and name; ownership moves into `File` on success.
    let fd = unsafe { libc::openat(dir, name.as_ptr(), flags) };
    if fd < 0 {
        return match errno() {
            libc::ENOENT => Ok(Read::Skip { unsafe_kind: false }),
            libc::ELOOP | libc::ENXIO | libc::EISDIR | libc::EACCES | libc::EPERM => {
                Ok(Read::Skip { unsafe_kind: true })
            }
            _ => Err(io("open candidate")),
        };
    }
    // SAFETY: fresh descriptor.
    let mut file = unsafe { File::from_raw_fd(fd) };
    let before = file.metadata().map_err(|_| io("stat candidate"))?;
    if !before.is_file() {
        return Ok(Read::Skip { unsafe_kind: true });
    }
    let mut data = Vec::new();
    (&mut file)
        .take(limit as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| io("read candidate"))?;
    if data.len() > limit {
        return Ok(Read::TooBig);
    }
    let after = file.metadata().map_err(|_| io("stat candidate"))?;
    let (a, b) = (sig_of(&before), sig_of(&after));
    if a != b || b.size != data.len() as u64 {
        return Ok(Read::Changed);
    }
    Ok(Read::Data(data, b))
}

/// tmp + write + fsync + (replacing) rename + directory fsync.
fn write_atomic(dir: RawFd, name: &CStr, bytes: &[u8]) -> Result<()> {
    let tmp = cstr(&format!(".{}.tmp", outbox::new_op_id()?))?;
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: valid fd/name; ownership moves into `File`.
    let fd = unsafe { libc::openat(dir, tmp.as_ptr(), flags, 0o600 as libc::c_uint) };
    if fd < 0 {
        return Err(io("create tmp"));
    }
    // SAFETY: fresh descriptor.
    let mut file = unsafe { File::from_raw_fd(fd) };
    let written = (|| -> Result<()> {
        // SAFETY: own descriptor.
        if unsafe { libc::fchmod(file.as_raw_fd(), 0o600) } != 0 {
            return Err(io("fchmod"));
        }
        file.write_all(bytes).map_err(|_| io("write"))?;
        fsync(file.as_raw_fd(), "fsync file")
    })();
    drop(file);
    let renamed = written.and_then(|()| {
        // SAFETY: valid fds/names in one directory.
        if unsafe { libc::renameat(dir, tmp.as_ptr(), dir, name.as_ptr()) } == 0 {
            fsync(dir, "fsync directory")
        } else {
            Err(io("rename"))
        }
    });
    if renamed.is_err() {
        // SAFETY: removes only our own tmp name.
        unsafe { libc::unlinkat(dir, tmp.as_ptr(), 0) };
    }
    renamed
}

fn unlink(dir: RawFd, name: &CStr) -> bool {
    // SAFETY: valid fd/name; `flags = 0` never removes a directory.
    unsafe { libc::unlinkat(dir, name.as_ptr(), 0) == 0 }
}

// ---- receipts --------------------------------------------------------------------------------

/// The signed receipt document (§7). Public, 4 KiB at most.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptDoc {
    pub group_id: String,
    pub receiver: String,
    pub control_revision: u64,
    pub author: String,
    pub applied_seq: u64,
    pub hash: String,
}
impl ReceiptDoc {
    fn unsigned(&self) -> Value {
        json!({
            "v": 1,
            "group_id": self.group_id,
            "receiver_device_id": self.receiver,
            "control_revision": self.control_revision,
            "author_device_id": self.author,
            "applied_seq": self.applied_seq,
            "last_packet_sha256": self.hash,
        })
    }
    fn message(&self) -> Result<Vec<u8>> {
        Ok([RECEIPT_DOMAIN, &cj(&self.unsigned())?].concat())
    }
    /// Canonical signed bytes.
    pub fn sign(&self, seed: &Key) -> Result<Vec<u8>> {
        let signature = sign(seed, &self.message()?);
        let mut value = self.unsigned();
        value["signature"] = Value::String(encode_b64url(&signature));
        let bytes = cj(&value)?;
        if bytes.len() > MAX_RECEIPT_BYTES {
            return Err(Error::BadPacket("receipt size"));
        }
        Ok(bytes)
    }
    /// Strict parse and signature check against `public`.
    pub fn open(bytes: &[u8], public: &[u8; 32]) -> Result<Self> {
        let bad = Error::BadPacket("receipt");
        if bytes.len() > MAX_RECEIPT_BYTES {
            return Err(bad);
        }
        let value = parse_strict(bytes, MAX_RECEIPT_BYTES)?;
        let object = value.as_object().ok_or(Error::BadPacket("receipt"))?;
        const KEYS: [&str; 8] = [
            "v",
            "group_id",
            "receiver_device_id",
            "control_revision",
            "author_device_id",
            "applied_seq",
            "last_packet_sha256",
            "signature",
        ];
        if object.len() != KEYS.len() || KEYS.iter().any(|k| !object.contains_key(*k)) {
            return Err(Error::BadPacket("receipt fields"));
        }
        let text = |k: &str| -> Result<String> {
            object[k]
                .as_str()
                .map(str::to_owned)
                .ok_or(Error::BadPacket("receipt field"))
        };
        let number = |k: &str| -> Result<u64> {
            object[k].as_u64().ok_or(Error::BadPacket("receipt number"))
        };
        if number("v")? != 1 {
            return Err(Error::BadPacket("receipt version"));
        }
        let doc = Self {
            group_id: text("group_id")?,
            receiver: text("receiver_device_id")?,
            control_revision: number("control_revision")?,
            author: text("author_device_id")?,
            applied_seq: number("applied_seq")?,
            hash: text("last_packet_sha256")?,
        };
        if !is_uuid(&doc.group_id, None)
            || !is_uuid(&doc.receiver, None)
            || !is_uuid(&doc.author, None)
            || !is_sha256_hex(&doc.hash)
            || (doc.applied_seq == 0) != (doc.hash == ZERO_HASH)
        {
            return Err(Error::BadPacket("receipt values"));
        }
        let signature: [u8; 64] = decode_b64url(&text("signature")?)
            .and_then(|b| b.try_into().ok())
            .ok_or(Error::BadPacket("receipt signature"))?;
        kapi_crypto::verify(public, &doc.message()?, &signature)
            .map_err(|_| Error::BadPacket("receipt signature"))?;
        Ok(doc)
    }
}

/// Never lowers the stored ACK; equal seq with another hash and positions that are
/// not one of our own packet boundaries are rejected. `true` when something advanced.
pub(crate) fn store_receipt(
    db: &Database,
    clock: &dyn Clock,
    device_id: &str,
    doc: &ReceiptDoc,
    signed: &[u8],
) -> Result<bool> {
    if doc.applied_seq == 0 {
        return Ok(false);
    }
    db.transaction(|c| {
        let known = c
            .one(
                "SELECT 1 FROM sync_packets WHERE author = ? AND last_seq = ? AND hash = ?",
                params![device_id, doc.applied_seq as i64, doc.hash],
                |_| Ok(()),
            )?
            .is_some();
        if !known {
            return Ok(false);
        }
        let old = c.one(
            "SELECT applied_seq, hash FROM sync_receipts WHERE receiver = ? AND author = ?",
            params![doc.receiver, device_id],
            |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)),
        )?;
        if old.is_some_and(|(seq, _)| seq >= doc.applied_seq) {
            // Rollback never lowers the stored ACK; equal seq (any hash) changes nothing.
            return Ok(false);
        }
        c.execute(
            "INSERT INTO sync_receipts (receiver, author, applied_seq, hash, signed, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT(receiver, author) DO UPDATE SET \
             applied_seq = excluded.applied_seq, hash = excluded.hash, \
             signed = excluded.signed, updated_at = excluded.updated_at",
            params![
                doc.receiver,
                device_id,
                doc.applied_seq as i64,
                doc.hash,
                signed,
                clock.now().timestamp()
            ],
        )?;
        Ok(true)
    })
    .map_err(Error::from)
}

/// Release the outbox through the newest own packet that every *required* receiver
/// acknowledged with a verified receipt. Own packets (DB) and files are never deleted:
/// v1.0 prunes no history (§7). An unreadable receiver set releases nothing; an empty one (nobody to wait for) releases;
/// receivers the control chain revoked leave the set, unknown ones stay in it.
pub(crate) fn release_acknowledged(
    db: &Database,
    device_id: &str,
    trust: &dyn Trust,
    only: Option<&str>,
) -> Result<u64> {
    let packets: Vec<(u64, String)> = db.read(|c| {
        c.all(
            "SELECT last_seq, required_receivers FROM sync_packets WHERE author = ? \
             ORDER BY first_seq",
            [device_id],
            |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)),
        )
    })?;
    let acks: HashMap<String, u64> = db
        .read(|c| {
            c.all(
                "SELECT receiver, applied_seq FROM sync_receipts WHERE author = ?",
                [device_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)),
            )
        })?
        .into_iter()
        .collect();
    // K6b: a member that announced its departure no longer acknowledges anything.
    let left: Vec<String> = db.read(kapi_store::sync_leave::left_devices)?;
    let mut through = None;
    for (last, receivers) in packets {
        let Ok(required) = serde_json::from_str::<Vec<String>>(&receivers) else {
            break;
        };
        // HTTPS push (6.4): the server alone acknowledges, whatever receivers were named when
        // the packet was sealed (folder era, or alone in the group).
        let required = match only {
            Some(server) => vec![server.to_owned()],
            None => required,
        };
        let required: Vec<String> = required
            .into_iter()
            .filter(|r| {
                !left.contains(r)
                    && trust
                        .device(r)
                        .is_none_or(|d| d.status != DeviceStatus::Revoked)
            })
            .collect();
        // No required receiver left (sealed while this device was alone, or every
        // receiver was revoked): nobody can acknowledge, so nobody is waited for. The
        // packet itself stays in the DB and the folder for later devices.
        if required
            .iter()
            .any(|r| acks.get(r).is_none_or(|a| *a < last))
        {
            break;
        }
        through = Some(last);
    }
    let Some(through) = through else { return Ok(0) };
    let released = db.transaction(|c| outbox::ack_through(c, through))?;
    Ok(released.normal.records + released.reserve.records)
}

// ---- transport -------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Parked {
    sig: Sig,
    seen: u32,
}

#[derive(Clone)]
struct Cand {
    device: String,
    month: String,
    name: String,
    path: PacketPath,
}
impl Cand {
    fn rel(&self) -> String {
        format!("{}/{}/{}", self.device, self.month, self.name)
    }
}

pub struct FolderSync {
    device_id: String,
    root: OwnedFd,
    device_dir: OwnedFd,
    publisher: Publisher,
    importer: Importer,
    clock: Arc<dyn Clock>,
    config: FolderConfig,
    parked: HashMap<String, Parked>,
    failures: HashMap<String, (String, u32)>,
    own_cursor: usize,
    /// Control document hashes rejected by the trust layer at `control_have`.
    rejected_controls: HashSet<String>,
    control_have: u64,
}

fn month_ok(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 7
        && b[4] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || c.is_ascii_digit())
}
fn control_revision_of(name: &str) -> Option<u64> {
    let stem = name.strip_suffix(".control")?;
    (stem.len() == 16 && stem.bytes().all(|c| c.is_ascii_digit()))
        .then(|| stem.parse().ok())
        .flatten()
}
fn stray_tmp(name: &str) -> bool {
    name.strip_prefix('.')
        .and_then(|n| n.strip_suffix(".tmp"))
        .is_some_and(|id| is_uuid(id, None))
}

impl FolderSync {
    /// Pins `root`, creates and locks this device's directory (single local publisher).
    pub fn open(root: &Path, device_id: &str, clock: Arc<dyn Clock>) -> Result<Self> {
        Self::open_with(root, device_id, clock, FolderConfig::default())
    }

    pub fn open_with(
        root: &Path,
        device_id: &str,
        clock: Arc<dyn Clock>,
        config: FolderConfig,
    ) -> Result<Self> {
        let publisher = Publisher::open(root, device_id)?;
        let text = cstr(root.to_str().ok_or(Error::UnsafePath("non UTF-8 root"))?)?;
        let (root_fd, _) = open_dir_opt(libc::AT_FDCWD, &text)?;
        let root_fd = root_fd.ok_or(Error::UnsafePath("root"))?;
        let device_dir = ensure_dir(root_fd.as_raw_fd(), &cstr(device_id)?)?;
        Ok(Self {
            device_id: device_id.to_owned(),
            root: root_fd,
            device_dir,
            publisher,
            importer: Importer::new(clock.clone()),
            clock,
            config,
            parked: HashMap::new(),
            failures: HashMap::new(),
            own_cursor: 0,
            rejected_controls: HashSet::new(),
            control_have: 0,
        })
    }

    /// Publish every sealed own packet (see `Publisher::publish_pending`).
    pub fn publish_pending(&self, db: &Database) -> Result<Vec<(u64, u64)>> {
        self.publisher.publish_pending(db)
    }
    /// Owner only: publish one control revision (see `Publisher::publish_control`).
    pub fn publish_control(&self, revision: u64, bytes: &[u8]) -> Result<PublishOutcome> {
        self.publisher.publish_control(revision, bytes)
    }

    pub fn with_importer(mut self, importer: Importer) -> Self {
        self.importer = importer;
        self
    }
    pub fn importer(&self) -> &Importer {
        &self.importer
    }

    /// Scan rounds until one applies nothing new (bounded by `max_rounds`). Reports are
    /// merged: counters add up, lists concatenate.
    pub fn sync(
        &mut self,
        db: &Database,
        trust: &dyn Trust,
        keys: &DeviceKeys<'_>,
        max_rounds: usize,
    ) -> Result<ScanReport> {
        let mut total = ScanReport::default();
        for _ in 0..max_rounds {
            let round = self.scan(db, trust, keys)?;
            let progressed = round.applied > 0 || round.republished > 0;
            merge(&mut total, round);
            if !progressed {
                break;
            }
        }
        Ok(total)
    }

    /// One bounded round (see the module documentation).
    pub fn scan(
        &mut self,
        db: &Database,
        trust: &dyn Trust,
        keys: &DeviceKeys<'_>,
    ) -> Result<ScanReport> {
        let local = kapi_store::device::device_id(db)?;
        if local != self.device_id {
            return Err(Error::BadPacket("device id"));
        }
        let mut report = ScanReport::default();
        let mut entries = self.config.max_entries;
        let mut bytes_left = self.config.max_read_bytes;

        self.publisher.publish_pending(db)?;
        self.republish_own(db, keys, &mut report, &mut entries, &mut bytes_left)?;

        let mut cands: BTreeMap<String, Vec<Cand>> = BTreeMap::new();
        let mut receipt_from: Vec<String> = Vec::new();
        let mut cursor = ScanCursor::load(db)?;
        let before = cursor.clone();
        self.walk(
            trust,
            &mut cursor,
            &mut report,
            &mut entries,
            &mut cands,
            &mut receipt_from,
            false,
        )?;
        if cursor != before {
            cursor.store(db)?;
        }

        self.importer.drain_pending(db, trust)?;
        self.import(db, trust, &cands, &mut report, &mut bytes_left)?;
        self.read_receipts(db, trust, &receipt_from, &mut report)?;
        self.write_receipts(db, trust, keys, &mut report)?;
        report.released_records = self.release(db, trust)?;
        report.tmp_removed = self.clean_tmp(&mut entries)?;
        Ok(report)
    }

    // ---- walk ------------------------------------------------------------------------------

    /// Control documents only (SENKRON §8, S-08): the worker accepts them before any data
    /// packet of the same tick is applied, so a revoke takes effect in that tick.
    pub fn scan_controls(&mut self, trust: &dyn Trust) -> Result<Vec<ControlFile>> {
        let mut report = ScanReport::default();
        let mut entries = self.config.max_entries;
        let mut cursor = ScanCursor::default();
        self.walk(
            trust,
            &mut cursor,
            &mut report,
            &mut entries,
            &mut BTreeMap::new(),
            &mut Vec::new(),
            true,
        )?;
        Ok(report.control_files)
    }

    /// The trust layer refused this control document: it is not read into a report again
    /// until the local control revision moves (a later revision may make it acceptable).
    pub fn mark_control_rejected(&mut self, bytes: &[u8]) {
        if self.rejected_controls.len() >= REJECTED_CONTROL_LIMIT {
            self.rejected_controls.clear();
        }
        self.rejected_controls.insert(packet_sha256(bytes));
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        &mut self,
        trust: &dyn Trust,
        cursor: &mut ScanCursor,
        report: &mut ScanReport,
        entries: &mut usize,
        cands: &mut BTreeMap<String, Vec<Cand>>,
        receipt_from: &mut Vec<String>,
        controls_only: bool,
    ) -> Result<()> {
        let have = trust.control_revision();
        if have != self.control_have {
            self.control_have = have;
            self.rejected_controls.clear();
        }
        let root = self.root.as_raw_fd();
        // Names only: no directory is opened for a name the control chain does not know.
        let mut root_budget = self.config.max_root_entries;
        let (names, cut) = list_dir(root, &mut root_budget)?;
        report.truncated |= cut;
        let mut names = names;
        if cut {
            // A root with more names than the listing budget: the known devices are opened
            // directly by id (a missing directory is simply absent), so junk names cannot
            // push a real device out of the scan. Unknown names stay unopened.
            names.extend(trust.known_device_ids());
        }
        let mut known: Vec<String> = Vec::new();
        for dev in names {
            if !is_uuid(&dev, None) {
                report.ignored += 1;
                continue;
            }
            if dev == self.device_id {
                continue;
            }
            if trust.device(&dev).is_some() {
                known.push(dev);
            } else if report.unknown_devices.len() < self.config.max_unknown_report {
                report.unknown_devices.push(dev);
            }
        }
        known.sort();
        known.dedup();
        if !controls_only {
            // Round-robin: start after the device served last.
            let start = cursor
                .last_dev
                .as_ref()
                .map_or(0, |last| known.partition_point(|d| d <= last));
            let len = known.len();
            if len > 0 {
                known.rotate_left(start % len);
            }
        }
        let mut wants: BTreeMap<String, Vec<(u64, String)>> = BTreeMap::new();
        for dev in known {
            if *entries == 0 {
                report.truncated = true;
                break;
            }
            let mut budget = (*entries).min(self.config.max_device_entries);
            let before = budget;
            self.walk_device(
                &dev,
                cursor,
                have,
                &mut budget,
                report,
                cands,
                &mut wants,
                controls_only,
            )?;
            *entries -= before - budget;
            if !controls_only {
                receipt_from.push(dev.clone());
                cursor.last_dev = Some(dev);
            }
        }
        report.control_files = self.read_controls(wants, report)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_device(
        &self,
        dev: &str,
        cursor: &mut ScanCursor,
        have: u64,
        budget: &mut usize,
        report: &mut ScanReport,
        cands: &mut BTreeMap<String, Vec<Cand>>,
        wants: &mut BTreeMap<String, Vec<(u64, String)>>,
        controls_only: bool,
    ) -> Result<()> {
        let root = self.root.as_raw_fd();
        let (dir, skipped) = open_dir_opt(root, &cstr(dev)?)?;
        let Some(dir) = dir else {
            report.skipped_unsafe += usize::from(skipped);
            return Ok(());
        };
        // The control directory is probed directly: a paged top listing must not hide it.
        let (ctl, skipped) = open_dir_opt(dir.as_raw_fd(), c"control")?;
        match ctl {
            Some(ctl) => {
                let (names, cut) = list_page(ctl.as_raw_fd(), 0, self.config.max_entries, budget)?;
                report.truncated |= cut;
                let mut wanted: Vec<(u64, String)> = Vec::new();
                for name in names {
                    match control_revision_of(&name) {
                        Some(rev) if rev > have => wanted.push((rev, name)),
                        Some(_) => {}
                        None => report.ignored += 1,
                    }
                }
                wanted.sort();
                wanted.truncate(self.config.max_control);
                if !wanted.is_empty() {
                    wants.insert(dev.to_owned(), wanted);
                }
            }
            None => report.skipped_unsafe += usize::from(skipped),
        }
        if controls_only {
            return Ok(());
        }
        let skip = cursor.offset(dev);
        let (inner, more) = list_page(dir.as_raw_fd(), skip, self.config.max_dir_entries, budget)?;
        cursor.record(dev, skip, inner.len(), more);
        report.truncated |= more;
        for name in inner {
            match name.as_str() {
                "control" | "receipts" => {}
                n if month_ok(n) => {
                    self.walk_month(dev, n, dir.as_raw_fd(), cursor, budget, report, cands)?;
                }
                _ => report.ignored += 1,
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_month(
        &self,
        dev: &str,
        month: &str,
        dev_fd: RawFd,
        cursor: &mut ScanCursor,
        budget: &mut usize,
        report: &mut ScanReport,
        cands: &mut BTreeMap<String, Vec<Cand>>,
    ) -> Result<()> {
        let (dir, skipped) = open_dir_opt(dev_fd, &cstr(month)?)?;
        let Some(dir) = dir else {
            report.skipped_unsafe += usize::from(skipped);
            return Ok(());
        };
        let key = format!("{dev}/{month}");
        let skip = cursor.offset(&key);
        let (names, more) = list_page(dir.as_raw_fd(), skip, self.config.max_dir_entries, budget)?;
        cursor.record(&key, skip, names.len(), more);
        report.truncated |= more;
        for name in names {
            let Ok(path) = PacketPath::parse(&format!("{dev}/{month}/{name}")) else {
                report.ignored += 1;
                continue;
            };
            match kind_of(dir.as_raw_fd(), &cstr(&name)?) {
                Some(Kind::File) => cands.entry(dev.to_owned()).or_default().push(Cand {
                    device: dev.to_owned(),
                    month: month.to_owned(),
                    name,
                    path,
                }),
                Some(_) => report.skipped_unsafe += 1,
                None => {}
            }
        }
        Ok(())
    }

    /// Reads the wanted control documents round-robin across the known devices (lowest
    /// revision first per device), so one directory cannot use the whole budget. Documents
    /// whose hash the trust layer already rejected at this revision are dropped.
    fn read_controls(
        &self,
        wants: BTreeMap<String, Vec<(u64, String)>>,
        report: &mut ScanReport,
    ) -> Result<Vec<ControlFile>> {
        let mut queues: Vec<(String, std::collections::VecDeque<(u64, String)>)> = wants
            .into_iter()
            .map(|(dev, list)| (dev, list.into()))
            .collect();
        let mut out: Vec<ControlFile> = Vec::new();
        let mut seen: HashSet<(u64, String)> = HashSet::new();
        let mut bytes_left = self.config.max_control_bytes;
        let mut reads = 0usize;
        'rounds: while queues.iter().any(|(_, q)| !q.is_empty()) {
            for (dev, queue) in &mut queues {
                if out.len() >= self.config.max_control || reads >= 4 * self.config.max_control {
                    break 'rounds;
                }
                let Some((revision, name)) = queue.pop_front() else {
                    continue;
                };
                if bytes_left < MAX_CONTROL_BYTES as u64 {
                    report.truncated = true;
                    break 'rounds;
                }
                let (dev_dir, _) = open_dir_opt(self.root.as_raw_fd(), &cstr(dev)?)?;
                let Some(dev_dir) = dev_dir else { continue };
                let (dir, skipped) = open_dir_opt(dev_dir.as_raw_fd(), c"control")?;
                let Some(dir) = dir else {
                    report.skipped_unsafe += usize::from(skipped);
                    continue;
                };
                reads += 1;
                match read_regular(dir.as_raw_fd(), &cstr(&name)?, MAX_CONTROL_BYTES)? {
                    Read::Data(bytes, _) => {
                        bytes_left = bytes_left.saturating_sub(bytes.len() as u64);
                        let hash = packet_sha256(&bytes);
                        if self.rejected_controls.contains(&hash) || !seen.insert((revision, hash))
                        {
                            continue;
                        }
                        out.push(ControlFile {
                            owner: dev.clone(),
                            revision,
                            bytes,
                        });
                    }
                    Read::Skip { unsafe_kind } => {
                        report.skipped_unsafe += usize::from(unsafe_kind);
                    }
                    Read::TooBig | Read::Changed => report.ignored += 1,
                }
            }
        }
        out.sort_by(|a, b| (a.revision, &a.owner).cmp(&(b.revision, &b.owner)));
        Ok(out)
    }

    // ---- import ----------------------------------------------------------------------------

    fn open_month(&self, dev: &str, month: &str) -> Result<Option<OwnedFd>> {
        let (dev_dir, _) = open_dir_opt(self.root.as_raw_fd(), &cstr(dev)?)?;
        let Some(dev_dir) = dev_dir else {
            return Ok(None);
        };
        Ok(open_dir_opt(dev_dir.as_raw_fd(), &cstr(month)?)?.0)
    }

    fn import(
        &mut self,
        db: &Database,
        trust: &dyn Trust,
        cands: &BTreeMap<String, Vec<Cand>>,
        report: &mut ScanReport,
        bytes_left: &mut u64,
    ) -> Result<()> {
        let pending: HashSet<(String, u64, u64)> = db
            .read(|c| {
                c.all(
                    "SELECT author, first_seq, last_seq FROM sync_pending",
                    [],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)? as u64,
                            r.get::<_, i64>(2)? as u64,
                        ))
                    },
                )
            })?
            .into_iter()
            .collect();
        if self.parked.len() > CACHE_LIMIT {
            self.parked.clear();
        }
        'authors: for (author, list) in cands {
            let mut list = list.clone();
            list.sort_by_key(|c| (c.path.first_seq, c.path.last_seq));
            for cand in list {
                if report.applied >= self.config.max_applies {
                    break 'authors;
                }
                let applied = Importer::receipt(db, author)?.map_or(0, |r| r.applied_seq);
                if cand.path.last_seq <= applied {
                    continue; // replay of an old folder: nothing to read, nothing to do.
                }
                if *bytes_left < MAX_PACKET_BYTES as u64 {
                    report.truncated = true;
                    break 'authors;
                }
                let rel = cand.rel();
                let Some(month) = self.open_month(&cand.device, &cand.month)? else {
                    continue;
                };
                let name = cstr(&cand.name)?;
                let key = (author.clone(), cand.path.first_seq, cand.path.last_seq);
                let (data, sig) = match read_regular(month.as_raw_fd(), &name, MAX_PACKET_BYTES)? {
                    Read::Data(data, sig) => (data, sig),
                    Read::Skip { unsafe_kind } => {
                        report.skipped_unsafe += usize::from(unsafe_kind);
                        continue;
                    }
                    Read::TooBig => {
                        report.rejected.push((rel, "SYNC_FRAME_SIZE"));
                        continue;
                    }
                    Read::Changed => {
                        report.rejected.push((rel, "FILE_CHANGED"));
                        continue;
                    }
                };
                *bytes_left = bytes_left.saturating_sub(data.len() as u64);
                // A parked file whose stat is unchanged is not offered again, except for a
                // periodic full re-hash. (Content has already been read here; the hint saves
                // the importer's verification, not the read.)
                if pending.contains(&key) {
                    if let Some(p) = self.parked.get_mut(&rel) {
                        p.seen += 1;
                        if p.sig == sig && p.seen % self.config.rehash_every.max(1) != 0 {
                            continue;
                        }
                    }
                }
                match self.offer(db, trust, &cand, &data) {
                    Ok(Outcome::Applied(_)) => {
                        report.applied += 1;
                        self.parked.remove(&rel);
                        self.failures.remove(&rel);
                    }
                    Ok(Outcome::Duplicate(_)) => {
                        report.duplicates += 1;
                        self.failures.remove(&rel);
                    }
                    Ok(Outcome::Gap { .. }) => {
                        report.parked += 1;
                        self.parked.insert(rel, Parked { sig, seen: 0 });
                    }
                    Ok(Outcome::Waiting(wait)) => {
                        report.waiting.push((rel.clone(), wait));
                        self.parked.insert(rel, Parked { sig, seen: 0 });
                    }
                    Err(
                        error @ (Error::Store(_) | Error::ImportInjected(_) | Error::Io { .. }),
                    ) => return Err(error),
                    Err(error) => {
                        let code = error.code();
                        let hash = packet_sha256(&data);
                        let entry = self
                            .failures
                            .entry(rel.clone())
                            .or_insert((hash.clone(), 0));
                        if entry.0 == hash {
                            entry.1 += 1;
                        } else {
                            *entry = (hash, 1);
                        }
                        if entry.1 >= self.config.invalid_after {
                            report.invalid.push(rel.clone());
                        }
                        report.rejected.push((rel, code));
                        if matches!(
                            error,
                            Error::Quota
                                | Error::ChainFork
                                | Error::AuthorHalted
                                | Error::Revoked
                                | Error::DeviceLeft
                                | Error::WrongGroup
                        ) {
                            continue 'authors;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Framing and name/header agreement first (before any crypto), then the importer.
    fn offer(&self, db: &Database, trust: &dyn Trust, cand: &Cand, data: &[u8]) -> Result<Outcome> {
        let frame = Frame::parse(data)?;
        if !cand.path.matches(frame.header()) {
            return Err(Error::BadPacket("name does not match header"));
        }
        self.importer.accept(db, trust, data)
    }

    // ---- receipts --------------------------------------------------------------------------

    fn read_receipts(
        &self,
        db: &Database,
        trust: &dyn Trust,
        from: &[String],
        report: &mut ScanReport,
    ) -> Result<()> {
        let ack = cstr(&format!("{}.ack", self.device_id))?;
        for receiver in from {
            let Some(device) = trust.device(receiver) else {
                continue;
            };
            if device.status != DeviceStatus::Active {
                continue;
            }
            let (dev_dir, _) = open_dir_opt(self.root.as_raw_fd(), &cstr(receiver)?)?;
            let Some(dev_dir) = dev_dir else { continue };
            let (dir, skipped) = open_dir_opt(dev_dir.as_raw_fd(), c"receipts")?;
            let Some(dir) = dir else {
                report.skipped_unsafe += usize::from(skipped);
                continue;
            };
            let bytes = match read_regular(dir.as_raw_fd(), &ack, MAX_RECEIPT_BYTES)? {
                Read::Data(bytes, _) => bytes,
                Read::Skip { unsafe_kind } => {
                    report.skipped_unsafe += usize::from(unsafe_kind);
                    continue;
                }
                Read::TooBig | Read::Changed => continue,
            };
            let rel = format!("{receiver}/receipts/{}.ack", self.device_id);
            let doc = match ReceiptDoc::open(&bytes, &device.sign_pk) {
                Ok(doc)
                    if doc.receiver == *receiver
                        && doc.author == self.device_id
                        && doc.group_id == trust.group_id() =>
                {
                    doc
                }
                _ => {
                    report.rejected.push((rel, "INVALID_RECEIPT"));
                    continue;
                }
            };
            if self.store_receipt(db, &doc, &bytes)? {
                report.receipts_accepted += 1;
            }
        }
        Ok(())
    }

    /// See [`store_receipt`].
    fn store_receipt(&self, db: &Database, doc: &ReceiptDoc, signed: &[u8]) -> Result<bool> {
        store_receipt(db, &*self.clock, &self.device_id, doc, signed)
    }

    /// `<me>/receipts/<author>.ack` for every author with applied packets, rewritten only
    /// when the file does not already state the current position.
    fn write_receipts(
        &self,
        db: &Database,
        trust: &dyn Trust,
        keys: &DeviceKeys<'_>,
        report: &mut ScanReport,
    ) -> Result<()> {
        let rows: Vec<(String, u64, String)> = db.read(|c| {
            c.all(
                "SELECT author, applied_seq, last_packet_hash FROM sync_peer_state \
                 WHERE applied_seq > 0 AND author <> ? ORDER BY author",
                [self.device_id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)? as u64,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
        })?;
        if rows.is_empty() {
            return Ok(());
        }
        let public = signing_public_key(keys.signing_seed);
        let dir = ensure_dir(self.device_dir.as_raw_fd(), c"receipts")?;
        for (author, applied_seq, hash) in rows {
            let name = cstr(&format!("{author}.ack"))?;
            let current = match read_regular(dir.as_raw_fd(), &name, MAX_RECEIPT_BYTES)? {
                Read::Data(bytes, _) => ReceiptDoc::open(&bytes, &public).ok(),
                _ => None,
            };
            if current
                .as_ref()
                .is_some_and(|c| c.applied_seq == applied_seq && c.hash == hash)
            {
                continue;
            }
            if kind_of(dir.as_raw_fd(), &name) == Some(Kind::Dir) {
                report.rejected.push((
                    format!("{}/receipts/{author}.ack", self.device_id),
                    "SYNC_UNSAFE_PATH",
                ));
                continue;
            }
            let doc = ReceiptDoc {
                group_id: trust.group_id(),
                receiver: self.device_id.clone(),
                control_revision: trust.control_revision().max(1),
                author: author.clone(),
                applied_seq,
                hash: hash.clone(),
            };
            let signed = doc.sign(keys.signing_seed)?;
            write_atomic(dir.as_raw_fd(), &name, &signed)?;
            db.transaction(|c| {
                c.execute(
                    "UPDATE sync_receipts SET signed = ? WHERE receiver = ? AND author = ? \
                     AND applied_seq = ? AND hash = ?",
                    params![signed, self.device_id, author, applied_seq as i64, hash],
                )
            })?;
            report.receipts_written += 1;
        }
        Ok(())
    }

    // ---- budama (§7) -----------------------------------------------------------------------

    /// See [`release_acknowledged`].
    fn release(&self, db: &Database, trust: &dyn Trust) -> Result<u64> {
        release_acknowledged(db, &self.device_id, trust, None)
    }

    // ---- own packets -----------------------------------------------------------------------

    fn republish_own(
        &mut self,
        db: &Database,
        keys: &DeviceKeys<'_>,
        report: &mut ScanReport,
        entries: &mut usize,
        bytes_left: &mut u64,
    ) -> Result<()> {
        let rows: Vec<(u64, u64, String, Vec<u8>)> = db.read(|c| {
            c.all(
                "SELECT first_seq, last_seq, hash, header FROM sync_packets \
                 WHERE author = ? AND publication_state = 'published' ORDER BY first_seq",
                [self.device_id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)? as u64,
                        r.get::<_, i64>(1)? as u64,
                        r.get::<_, String>(2)?,
                        r.get::<_, Vec<u8>>(3)?,
                    ))
                },
            )
        })?;
        let db_last = rows.last().map_or(0, |r| r.1);
        if !rows.is_empty() {
            let count = rows.len().min(self.config.own_checks);
            for step in 0..count {
                let (first, _, hash, header) = &rows[(self.own_cursor + step) % rows.len()];
                if *bytes_left < MAX_PACKET_BYTES as u64 {
                    report.truncated = true;
                    break;
                }
                let header = Header::from_value(&parse_strict(header, 16 * 1024)?)?;
                let path = PacketPath::from_header(&header)?;
                let month = cstr(&format!("{:04}-{:02}", path.year, path.month))?;
                let name = cstr(&format!(
                    "{:016}-{:016}.packet",
                    path.first_seq, path.last_seq
                ))?;
                let (dir, _) = open_dir_opt(self.device_dir.as_raw_fd(), &month)?;
                let intact = match &dir {
                    Some(dir) => match read_regular(dir.as_raw_fd(), &name, MAX_PACKET_BYTES)? {
                        Read::Data(bytes, _) => {
                            *bytes_left = bytes_left.saturating_sub(bytes.len() as u64);
                            packet_sha256(&bytes) == *hash
                        }
                        _ => false,
                    },
                    None => false,
                };
                if intact {
                    continue;
                }
                let bytes: Vec<u8> = db
                    .read(|c| {
                        c.one(
                            "SELECT packet FROM sync_packets WHERE author = ? AND first_seq = ?",
                            params![self.device_id, *first as i64],
                            |r| r.get(0),
                        )
                    })?
                    .ok_or(Error::BadPacket("own packet"))?;
                if packet_sha256(&bytes) != *hash {
                    return Err(Error::BadPacket("stored bytes do not match stored hash"));
                }
                if let Some(dir) = &dir {
                    // Our own directory: a wrong file under our canonical name (a different
                    // size/content, symlink, FIFO) is replaced by the exact DB bytes.
                    match kind_of(dir.as_raw_fd(), &name) {
                        Some(Kind::Dir) => {
                            report.rejected.push((
                                format!(
                                    "{}/{}/{}",
                                    self.device_id,
                                    path_month(&path),
                                    path_name(&path)
                                ),
                                "SYNC_UNSAFE_PATH",
                            ));
                            continue;
                        }
                        Some(_) => {
                            unlink(dir.as_raw_fd(), &name);
                        }
                        None => {}
                    }
                }
                match self.publisher.publish(&bytes) {
                    Ok(_) => report.republished += 1,
                    Err(error @ (Error::UnsafePath(_) | Error::LocalFork)) => {
                        report.rejected.push((
                            format!(
                                "{}/{}/{}",
                                self.device_id,
                                path_month(&path),
                                path_name(&path)
                            ),
                            error.code(),
                        ));
                    }
                    Err(error) => return Err(error),
                }
            }
            self.own_cursor = (self.own_cursor + count) % rows.len();
        }
        self.scan_own_head(db_last, keys, report, entries, bytes_left)
    }

    /// A valid own packet beyond the DB's newest means the DB is behind the chain.
    fn scan_own_head(
        &self,
        db_last: u64,
        keys: &DeviceKeys<'_>,
        report: &mut ScanReport,
        entries: &mut usize,
        bytes_left: &mut u64,
    ) -> Result<()> {
        let public = signing_public_key(keys.signing_seed);
        let (names, cut) = list_dir(self.device_dir.as_raw_fd(), entries)?;
        report.truncated |= cut;
        let mut head: Option<RemoteHead> = None;
        for month in names.into_iter().filter(|n| month_ok(n)) {
            let (dir, _) = open_dir_opt(self.device_dir.as_raw_fd(), &cstr(&month)?)?;
            let Some(dir) = dir else { continue };
            let (files, cut) = list_dir(dir.as_raw_fd(), entries)?;
            report.truncated |= cut;
            for file in files {
                let Ok(path) = PacketPath::parse(&format!("{}/{month}/{file}", self.device_id))
                else {
                    continue;
                };
                if path.last_seq <= db_last
                    || head.as_ref().is_some_and(|h| h.last_seq >= path.last_seq)
                    || *bytes_left < MAX_PACKET_BYTES as u64
                {
                    continue;
                }
                let Read::Data(bytes, _) =
                    read_regular(dir.as_raw_fd(), &cstr(&file)?, MAX_PACKET_BYTES)?
                else {
                    continue;
                };
                *bytes_left = bytes_left.saturating_sub(bytes.len() as u64);
                let Ok(frame) = Frame::parse(&bytes) else {
                    continue;
                };
                if frame.header().device_id == self.device_id
                    && path.matches(frame.header())
                    && frame.verify(&public).is_ok()
                {
                    head = Some(RemoteHead {
                        last_seq: path.last_seq,
                        hash: packet_sha256(&bytes),
                    });
                }
            }
        }
        report.own_remote_head = head;
        Ok(())
    }

    // ---- maintenance -----------------------------------------------------------------------

    /// Stale `.<uuid>.tmp` files of this device's own directories only (never a foreign
    /// directory; the single-publisher lock is held, so no live writer owns them).
    fn clean_tmp(&self, entries: &mut usize) -> Result<usize> {
        let now = self.clock.now().micros().div_euclid(1_000_000);
        let age = i64::try_from(self.config.tmp_max_age.as_secs()).unwrap_or(i64::MAX);
        let mut removed = 0;
        let mut sweep = |fd: RawFd, entries: &mut usize| -> Result<Vec<String>> {
            let (names, _) = list_dir(fd, entries)?;
            for name in names.iter().filter(|n| stray_tmp(n)) {
                let c = cstr(name)?;
                if kind_of(fd, &c) == Some(Kind::File)
                    && mtime_secs(fd, &c).is_some_and(|m| now.saturating_sub(m) > age)
                    && unlink(fd, &c)
                {
                    removed += 1;
                }
            }
            Ok(names)
        };
        let top = sweep(self.device_dir.as_raw_fd(), entries)?;
        for name in top {
            if month_ok(&name) || name == "receipts" || name == "control" {
                if let (Some(dir), _) = open_dir_opt(self.device_dir.as_raw_fd(), &cstr(&name)?)? {
                    sweep(dir.as_raw_fd(), entries)?;
                }
            }
        }
        Ok(removed)
    }
}

fn path_month(p: &PacketPath) -> String {
    format!("{:04}-{:02}", p.year, p.month)
}
fn path_name(p: &PacketPath) -> String {
    format!("{:016}-{:016}.packet", p.first_seq, p.last_seq)
}

fn merge(total: &mut ScanReport, r: ScanReport) {
    total.applied += r.applied;
    total.duplicates += r.duplicates;
    total.parked += r.parked;
    total.waiting = r.waiting;
    total.unknown_devices = r.unknown_devices;
    total.ignored = r.ignored;
    total.skipped_unsafe = r.skipped_unsafe;
    total.rejected = r.rejected;
    total.invalid = r.invalid;
    for file in r.control_files {
        if !total
            .control_files
            .iter()
            .any(|f| f.owner == file.owner && f.revision == file.revision && f.bytes == file.bytes)
        {
            total.control_files.push(file);
        }
    }
    total.receipts_written += r.receipts_written;
    total.receipts_accepted += r.receipts_accepted;
    total.republished += r.republished;
    total.released_records += r.released_records;
    total.tmp_removed += r.tmp_removed;
    total.own_remote_head = r.own_remote_head;
    total.truncated = r.truncated;
}
