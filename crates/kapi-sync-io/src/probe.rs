//! Deterministic failure points. A probe is asked *before* each step; `Some(Crash)` makes
//! the operation return at once without any cleanup, as if the process had died there.
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Point {
    /// Inside the sealing transaction, after the packet rows are written, before COMMIT.
    DbCommit,
    /// Packet committed; nothing on disk yet.
    TmpCreate,
    /// Empty `.tmp` exists.
    TmpWrite,
    /// First half of the bytes written.
    TmpWritePartial,
    /// All bytes written, not yet `fsync`ed.
    FileFsync,
    /// File synced and closed, not yet renamed.
    Rename,
    /// Final name exists, parent directory not yet synced.
    DirFsync,
    /// Everything on disk, `publication_state` still `sealed`.
    PublishedMark,
}
impl Point {
    pub const ALL: [Point; 8] = [
        Point::DbCommit,
        Point::TmpCreate,
        Point::TmpWrite,
        Point::TmpWritePartial,
        Point::FileFsync,
        Point::Rename,
        Point::DirFsync,
        Point::PublishedMark,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The process dies here.
    Crash,
    /// The filesystem reports that the step is unsupported (directory fsync).
    Unsupported,
}

pub trait Probe: Send + Sync {
    fn hit(&self, point: Point) -> Option<Fault>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NoProbe;
impl Probe for NoProbe {
    fn hit(&self, _: Point) -> Option<Fault> {
        None
    }
}

/// Fires once at `point`, then disarms (the "restarted process" runs clean).
#[derive(Debug)]
pub struct FailOnce {
    point: Point,
    fault: Fault,
    armed: AtomicBool,
}
impl FailOnce {
    pub fn new(point: Point, fault: Fault) -> Self {
        Self {
            point,
            fault,
            armed: AtomicBool::new(true),
        }
    }
    pub fn fired(&self) -> bool {
        !self.armed.load(Ordering::SeqCst)
    }
}
impl Probe for FailOnce {
    fn hit(&self, point: Point) -> Option<Fault> {
        (point == self.point && self.armed.swap(false, Ordering::SeqCst)).then_some(self.fault)
    }
}
