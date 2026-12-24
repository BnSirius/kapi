//! Atomic folder publisher (§3.2). Only DB-stored packets are published, always with the
//! exact stored bytes. No scanning, no import (5.6/5.7): stray `.tmp` files are never read.
//!
//! Write path under a pinned directory fd (`O_NOFOLLOW` at every step):
//! `.<uuid>.tmp` (`O_EXCL`, 0600) -> write all -> `fsync` -> close -> `renameat2(NOREPLACE)`
//! -> `fsync` of the month directory. The device directory is `flock`ed for the lifetime of
//! the [`Publisher`] (single-publisher lock).
use crate::error::{Error, Result};
use crate::pinned_dir::{cstr, temp_name, write_bytes, PinnedDir};
use crate::probe::{Fault, NoProbe, Point, Probe};
use kapi_store::sync_outbox::{self as outbox, MAX_PACKET_BYTES};
use kapi_store::Database;
use kapi_sync::canonical::is_uuid;
use kapi_sync::packet::{packet_sha256, Frame};
use kapi_sync::path::PacketPath;
use sha2::{Digest, Sha256};
use std::ffi::CStr;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishOutcome {
    /// This call wrote the final file.
    Written,
    /// The final file already held the same bytes (retry after a crash).
    AlreadyPresent,
}

pub struct Publisher {
    device_id: String,
    root: PinnedDir,
    device_dir: PinnedDir,
    probe: Arc<dyn Probe>,
}

impl Publisher {
    /// Pins `root` (final component must not be a symlink), creates and locks
    /// `<root>/<device_id>`.
    pub fn open(root: &Path, device_id: &str) -> Result<Self> {
        Self::open_with(root, device_id, Arc::new(NoProbe))
    }

    pub fn open_with(root: &Path, device_id: &str, probe: Arc<dyn Probe>) -> Result<Self> {
        if !is_uuid(device_id, None) {
            return Err(Error::UnsafePath("device id"));
        }
        let root = PinnedDir::open_root(root)?;
        let (device_dir, created) = root.ensure_child(&cstr(device_id)?)?;
        if created {
            root.sync("fsync root")?;
        }
        device_dir.lock_exclusive()?;
        Ok(Self {
            device_id: device_id.to_owned(),
            root,
            device_dir,
            probe,
        })
    }

    pub(crate) fn root_dir(&self) -> &PinnedDir {
        &self.root
    }

    pub(crate) fn device_dir(&self) -> &PinnedDir {
        &self.device_dir
    }

    fn step(&self, point: Point) -> Result<()> {
        match self.probe.hit(point) {
            None => Ok(()),
            Some(Fault::Crash) => Err(Error::Injected(point)),
            Some(Fault::Unsupported) => Err(Error::UnsupportedDurability),
        }
    }

    /// Publish exact packet bytes at `<device>/<yyyy-mm>/<first>-<last>.packet`.
    pub fn publish(&self, bytes: &[u8]) -> Result<PublishOutcome> {
        if bytes.is_empty() || bytes.len() > MAX_PACKET_BYTES {
            return Err(Error::BadPacket("size"));
        }
        let header = Frame::parse(bytes)?;
        let path = PacketPath::from_header(header.header())?;
        if path.device_id != self.device_id {
            return Err(Error::BadPacket("device id"));
        }
        let hash = packet_sha256(bytes);
        let month = cstr(&format!("{:04}-{:02}", path.year, path.month))?;
        let name = cstr(&format!(
            "{:016}-{:016}.packet",
            path.first_seq, path.last_seq
        ))?;
        self.publish_final(&month, &name, bytes, &hash, true)
    }

    /// Publish one control revision at `<device>/control/<revision:016>.control` with the
    /// same recipe as a packet (`.tmp` -> fsync -> `renameat2(NOREPLACE)` -> directory
    /// fsync). Only the owner calls this, with the exact stored bytes. An existing file with
    /// the same bytes is `AlreadyPresent`; different bytes are a `LocalFork` (never
    /// overwritten).
    pub fn publish_control(&self, revision: u64, bytes: &[u8]) -> Result<PublishOutcome> {
        if revision == 0 || bytes.is_empty() || bytes.len() > crate::trust::MAX_CONTROL_BYTES {
            return Err(Error::BadPacket("control size"));
        }
        let hash = hex::encode(Sha256::digest(bytes));
        let name = cstr(&format!("{revision:016}.control"))?;
        self.publish_final(c"control", &name, bytes, &hash, false)
    }

    fn publish_final(
        &self,
        child: &CStr,
        name: &CStr,
        bytes: &[u8],
        hash: &str,
        packet: bool,
    ) -> Result<PublishOutcome> {
        let (dir, created) = self.device_dir.ensure_child(child)?;
        let sync_dirs = || -> Result<()> {
            dir.sync("fsync directory")?;
            if created {
                self.device_dir.sync("fsync device directory")?;
            }
            Ok(())
        };
        match existing_hash(&dir, name)? {
            Some(found) if found == hash => {
                // A crash may have hit between rename and directory fsync.
                sync_dirs()?;
                return Ok(PublishOutcome::AlreadyPresent);
            }
            Some(_) => return Err(Error::LocalFork),
            None => {}
        }

        let tmp = temp_name()?;
        if packet {
            self.step(Point::TmpCreate)?;
        }
        dir.write_temp(&tmp, packet, |file| {
            self.step(Point::TmpWrite)?;
            let half = bytes.len() / 2;
            write_bytes(file, &bytes[..half])?;
            self.step(Point::TmpWritePartial)?;
            write_bytes(file, &bytes[half..])?;
            self.step(Point::FileFsync)
        })?;
        if packet {
            self.step(Point::Rename)?;
        }

        let outcome = dir.rename_new(&tmp, name).and_then(|written| {
            if written {
                return Ok(PublishOutcome::Written);
            }
            match existing_hash(&dir, name)? {
                Some(found) if found == hash => Ok(PublishOutcome::AlreadyPresent),
                _ => Err(Error::LocalFork),
            }
        });
        if !matches!(outcome, Ok(PublishOutcome::Written)) {
            dir.unlink(&tmp);
        }
        let outcome = outcome?;
        if packet {
            self.step(Point::DirFsync)?;
        }
        sync_dirs()?;
        Ok(outcome)
    }

    /// Crash recovery and normal delivery: publish every `sealed` packet of this device
    /// in sequence order with the stored bytes, marking each `published`. Stops at the
    /// first error; later packets are not published past a failed one.
    pub fn publish_pending(&self, db: &Database) -> Result<Vec<(u64, u64)>> {
        let rows = db.read(|c| outbox::sealed_packets(c, self.device_id.as_str()))?;
        let mut done = Vec::new();
        for row in rows {
            if packet_sha256(&row.packet) != row.hash {
                return Err(Error::BadPacket("stored bytes do not match stored hash"));
            }
            self.publish(&row.packet)?;
            self.step(Point::PublishedMark)?;
            let device = self.device_id.as_str();
            db.transaction(|c| outbox::mark_packet_published(c, device, row.first_seq, &row.hash))?;
            done.push((row.first_seq, row.last_seq));
        }
        Ok(done)
    }
}

/// SHA-256 of the final file, `None` if it does not exist.
fn existing_hash(dir: &PinnedDir, name: &CStr) -> Result<Option<String>> {
    Ok(dir
        .read_final(name, MAX_PACKET_BYTES)?
        .map(|data| hex::encode(Sha256::digest(&data))))
}
