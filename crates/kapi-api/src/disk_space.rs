//! Isolated filesystem space inspection (`libc::statvfs`) for VDS relay status.
use std::path::Path;

/// `near_full` when less than this share of the disk is free ...
const NEAR_FULL_PERCENT: u64 = 10;
/// ... or less than this many bytes are free (whichever fires first).
const NEAR_FULL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// `(free, total)` bytes of the file system holding `dir`; free is what an unprivileged
/// process may still use (`f_bavail`).
pub(crate) fn disk_space(dir: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: `path` is a valid NUL-terminated string and `stat` is a plain-data out struct.
    let stat = unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut stat) != 0 {
            return None;
        }
        stat
    };
    let unit = stat.f_frsize as u64;
    Some((
        (stat.f_bavail as u64).saturating_mul(unit),
        (stat.f_blocks as u64).saturating_mul(unit),
    ))
}

pub(crate) fn near_full(free: u64, total: u64) -> bool {
    free < NEAR_FULL_BYTES || free.saturating_mul(100) < total.saturating_mul(NEAR_FULL_PERCENT)
}

#[cfg(test)]
mod tests {
    use super::near_full;

    #[test]
    fn near_full_is_under_two_gib_or_under_ten_percent_free() {
        const GIB: u64 = 1024 * 1024 * 1024;
        assert!(near_full(GIB, 1000 * GIB));
        assert!(near_full(50 * GIB, 1000 * GIB));
        assert!(!near_full(150 * GIB, 1000 * GIB));
        assert!(!near_full(5 * GIB, 20 * GIB));
        assert!(near_full(0, 0));
    }
}
