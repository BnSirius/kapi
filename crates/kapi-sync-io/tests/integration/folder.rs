//! Folder transport (5.7, SENKRON-PROTOKOL §7, §11 folder rows). Synthetic vaults, keys,
//! temp directories and [`StoredTrust`]; nothing outside the temp directories exists.
use kapi_crypto::{kx_public_key, pq::MlKemKeypair, signing_public_key, Key};
use kapi_store::sync_outbox::{self as outbox, NewRecord};
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync::control::{Change, ChangeBody, ControlState, Role as ControlRole, TrustAnchor};
use kapi_sync::packet::packet_key;
use kapi_sync_io::{
    Clock, DeviceKeys, ExportConfig, Exporter, FolderConfig, FolderSync, Keys, ReceiptDoc,
    ScanReport, StoredTrust, SystemClock,
};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

const GROUP: &str = "5e1d2c3b-4a59-4687-8f76-0123456789ab";
const A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const S: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const X: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const GROUP_KEY: [u8; 32] = [0x22; 32];

fn seed(device: &str) -> Key {
    let byte = match device {
        A => 0x11,
        B => 0x44,
        S => 0x33,
        _ => 0x77,
    };
    Key::from_slice(&[byte; 32]).unwrap()
}

// ---- trust helper -----------------------------------------------------------------------------

fn build_trust(devices: &[&str]) -> StoredTrust {
    let owner = Key::from_slice(&[0x99; 32]).unwrap();
    let anchor = TrustAnchor::new(GROUP, signing_public_key(&owner)).unwrap();
    let changes: Vec<Change> = devices
        .iter()
        .enumerate()
        .map(|(i, id)| Change {
            id: format!("10000000-0000-4000-8000-{i:012}"),
            body: ChangeBody::Admit {
                device_id: (*id).to_owned(),
                sign_pk: signing_public_key(&seed(id)),
                kx_pk: kx_public_key(&seed(id)),
                kx_pq_pk: *MlKemKeypair::generate().unwrap().public_key(),
                role: ControlRole::Desktop,
            },
        })
        .collect();
    let state = ControlState::new(anchor)
        .build_next(changes, &owner)
        .unwrap()
        .state;
    let mut keys = BTreeMap::new();
    keys.insert(1, Key::from_slice(&GROUP_KEY).unwrap());
    StoredTrust::from_parts(state, keys, false)
}

// ---- vault peers ------------------------------------------------------------------------------

struct Peer {
    _dir: tempfile::TempDir,
    id: &'static str,
    db: Database,
    root: PathBuf,
    fs: FolderSync,
    trust: StoredTrust,
    seed: Key,
}
impl Peer {
    fn new(id: &'static str, devices: &[&str]) -> Self {
        Self::with_config(id, devices, FolderConfig::default())
    }
    fn with_config(id: &'static str, devices: &[&str], config: FolderConfig) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (vault, _) = Vault::create(
            dir.path().join("data"),
            "synthetic-password-1",
            KdfParams {
                opslimit: 1,
                memlimit: 8192,
            },
        )
        .unwrap();
        let device = id.to_owned();
        let db = Database::open_with(
            vault.clone(),
            vault.data_dir().join("kapi.db"),
            &move || Ok(device.clone()),
        )
        .unwrap();
        db.transaction(|c| {
            outbox::init_group(c, GROUP, "fp-1", kapi_model::Utc::now())?;
            c.execute("UPDATE sync_group SET control_revision = 1", [])?;
            Ok(())
        })
        .unwrap();
        let root = dir.path().join("sync");
        fs::create_dir(&root).unwrap();
        let fs = FolderSync::open_with(&root, id, Arc::new(SystemClock), config).unwrap();
        Self {
            _dir: dir,
            id,
            db,
            root,
            fs,
            trust: build_trust(devices),
            seed: seed(id),
        }
    }
    fn append(&self, from: u32, count: u32) {
        self.db
            .transaction(|c| {
                for n in from..from + count {
                    let op = format!("00000000-0000-4000-8000-{n:012}");
                    outbox::append(
                        c,
                        &NewRecord {
                            op_id: &op,
                            record_type: "device.rename",
                            version: 1,
                            source: None,
                            payload: format!("{{\"name\":\"Cihaz {n}\"}}").as_bytes(),
                            at: SystemClock.now(),
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap();
    }
    /// One record per packet; `required` is the JSON receiver list.
    fn produce(&self, required: &str) {
        let exporter = Exporter::new(
            Arc::new(SystemClock),
            ExportConfig {
                max_records: 1,
                required_receivers_json: required.to_owned(),
                ..ExportConfig::default()
            },
        );
        let key = packet_key(&Key::from_slice(&GROUP_KEY).unwrap()).unwrap();
        exporter
            .produce_all(
                &self.db,
                &Keys {
                    packet_key: &key,
                    signing_seed: &self.seed,
                },
                true,
            )
            .unwrap();
    }
    fn scan(&mut self) -> ScanReport {
        self.fs
            .scan(
                &self.db,
                &self.trust,
                &DeviceKeys {
                    signing_seed: &self.seed,
                },
            )
            .unwrap()
    }
    fn sync(&mut self) -> ScanReport {
        self.fs
            .sync(
                &self.db,
                &self.trust,
                &DeviceKeys {
                    signing_seed: &self.seed,
                },
                20,
            )
            .unwrap()
    }
    fn applied(&self, author: &str) -> u64 {
        kapi_sync_io::Importer::receipt(&self.db, author)
            .unwrap()
            .map_or(0, |r| r.applied_seq)
    }
    fn count(&self, table: &str) -> i64 {
        self.db
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }
    fn fingerprint(&self) -> String {
        self.db
            .read(|c| {
                let tables: Vec<String> = c.all(
                    "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE \
                     'sqlite_%' ORDER BY name",
                    [],
                    |r| r.get(0),
                )?;
                let mut out = String::new();
                for table in tables {
                    let columns: i64 = c
                        .one(
                            &format!("SELECT COUNT(*) FROM pragma_table_info('{table}')"),
                            [],
                            |r| r.get(0),
                        )?
                        .unwrap();
                    // The scan cursor (5.7) is the one state a scan may write by design.
                    let filter = if table == "settings" {
                        " WHERE key <> 'sync.folder.scan_cursor'"
                    } else {
                        ""
                    };
                    let rows: Vec<Vec<rusqlite::types::Value>> =
                        c.all(&format!("SELECT * FROM {table}{filter}"), [], |r| {
                            (0..columns as usize).map(|i| r.get(i)).collect()
                        })?;
                    out.push_str(&format!("{table}: {rows:?}\n"));
                }
                Ok(out)
            })
            .unwrap()
    }
    fn packets(&self) -> Vec<(String, Vec<u8>)> {
        self.db
            .read(|c| {
                c.all(
                    "SELECT hash, packet FROM sync_packets WHERE author = ? ORDER BY first_seq",
                    [self.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
            })
            .unwrap()
    }
}

/// Canonical packet files of `device` under `root` as `device/month/name`, sorted.
fn packet_files(root: &Path, device: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(months) = fs::read_dir(root.join(device)) else {
        return out;
    };
    for month in months {
        let month = month.unwrap();
        if !month.file_type().unwrap().is_dir() || month.file_name() == "receipts" {
            continue;
        }
        for file in fs::read_dir(month.path()).unwrap() {
            let name = file.unwrap().file_name().into_string().unwrap();
            if name.ends_with(".packet") && !name.starts_with('.') {
                out.push(format!(
                    "{device}/{}/{name}",
                    month.file_name().to_str().unwrap()
                ));
            }
        }
    }
    out.sort();
    out
}
fn copy(from: &Path, to: &Path, rel: &str) {
    let target = to.join(rel);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::copy(from.join(rel), target).unwrap();
}
fn all_files(root: &Path, dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    for entry in fs::read_dir(root.join(dir)).unwrap() {
        out.push(entry.unwrap().file_name().into_string().unwrap());
    }
    out.sort();
    out
}

#[test]
fn a_and_b_offline_files_arrive_in_any_order_and_s_imports_each_exactly_once() {
    let mut a = Peer::new(A, &[A, B, S]);
    let mut b = Peer::new(B, &[A, B, S]);
    a.append(1, 3);
    a.produce("[]");
    b.append(100, 2);
    b.produce("[]");
    a.scan();
    b.scan();
    let a_files = packet_files(&a.root, A);
    let b_files = packet_files(&b.root, B);
    assert_eq!((a_files.len(), b_files.len()), (3, 2));

    let mut s = Peer::new(S, &[A, B, S]);
    // B newest-first, A in a shuffled order: gaps park, then advance by themselves.
    for rel in [&b_files[1], &a_files[2], &b_files[0], &a_files[1]] {
        let from = if rel.starts_with(A) { &a.root } else { &b.root };
        copy(from, &s.root, rel);
    }
    let first = s.sync();
    assert_eq!(first.applied, 2, "only B's chain is complete: {first:?}");
    assert_eq!((s.applied(A), s.applied(B)), (0, 2));
    copy(&a.root, &s.root, &a_files[0]);
    s.sync();
    assert_eq!((s.applied(A), s.applied(B)), (3, 2));
    assert_eq!(s.count("sync_packet_ledger"), 5);
    assert_eq!(s.count("sync_pending"), 0);

    // Everything delivered again (sync tool re-sends): no effect at all.
    for rel in a_files.iter().chain(&b_files) {
        let from = if rel.starts_with(A) { &a.root } else { &b.root };
        copy(from, &s.root, rel);
    }
    let before = s.fingerprint();
    let again = s.sync();
    assert_eq!(again.applied, 0);
    assert_eq!(s.fingerprint(), before);

    // S told both authors what it applied, signed with its own key.
    let pk = signing_public_key(&seed(S));
    for (author, seq, hashes) in [(A, 3, a.packets()), (B, 2, b.packets())] {
        let bytes = fs::read(
            s.root
                .join(S)
                .join("receipts")
                .join(format!("{author}.ack")),
        )
        .unwrap();
        let doc = ReceiptDoc::open(&bytes, &pk).unwrap();
        assert_eq!((doc.applied_seq, doc.author.as_str()), (seq, author));
        assert_eq!(doc.hash, hashes.last().unwrap().0);
        assert_eq!(doc.receiver, S);
    }
}

#[test]
fn a_scan_counts_the_packet_it_applies_and_the_packet_it_drains() {
    let mut a = Peer::new(A, &[A, S]);
    a.append(1, 2);
    a.produce("[]");
    a.scan();
    let files = packet_files(&a.root, A);
    let mut s = Peer::new(S, &[A, S]);

    copy(&a.root, &s.root, &files[1]);
    let first = s.scan();
    assert_eq!((first.applied, first.parked), (0, 1));
    assert_eq!(s.count("sync_pending"), 1);

    copy(&a.root, &s.root, &files[0]);
    let second = s.scan();
    assert_eq!(second.applied, 2);
    assert_eq!(s.applied(A), 2);
    assert_eq!(s.count("sync_pending"), 0);
    assert_eq!(s.scan().applied, 0);
}

#[test]
fn junk_is_ignored_without_side_effects_and_the_canonical_file_is_applied_later() {
    let mut a = Peer::new(A, &[A, S]);
    a.append(1, 3);
    a.produce("[]");
    a.scan();
    let files = packet_files(&a.root, A);
    let mut s = Peer::new(S, &[A, S]);
    let month = files[0].split('/').nth(1).unwrap().to_owned();
    let dir = s.root.join(A).join(&month);
    fs::create_dir_all(&dir).unwrap();
    let name = |i: usize| files[i].rsplit('/').next().unwrap().to_owned();
    let good = |i: usize| fs::read(a.root.join(&files[i])).unwrap();
    let before = s.fingerprint();

    // conflict copies, .tmp, hidden/backup names, directory in place of a file
    fs::write(
        dir.join(format!(
            "{}.sync-conflict-20261118-ABC.packet",
            &name(0)[..33]
        )),
        good(0),
    )
    .unwrap();
    fs::write(
        dir.join(format!("{} (conflicted copy).packet", &name(0)[..33])),
        good(0),
    )
    .unwrap();
    fs::write(dir.join(".abc.tmp"), good(0)).unwrap();
    fs::write(dir.join(format!("{}.part", name(0))), good(0)).unwrap();
    fs::write(dir.join(format!("{}.bak", name(0))), good(0)).unwrap();
    fs::create_dir(dir.join(name(1))).unwrap();
    // symlink (to a perfectly valid packet) and FIFO under canonical names
    fs::write(s.root.join("target.bin"), good(2)).unwrap();
    symlink(s.root.join("target.bin"), dir.join(name(2))).unwrap();
    let report = s.sync();
    assert_eq!(report.applied, 0);
    assert!(
        report.ignored >= 5 && report.skipped_unsafe >= 2,
        "{report:?}"
    );
    assert_eq!(s.fingerprint(), before);
    assert!(!s.root.join(S).join("receipts").exists());

    // a FIFO never blocks the scan either
    fs::remove_dir(dir.join(name(1))).unwrap();
    let fifo = std::ffi::CString::new(dir.join(name(1)).to_str().unwrap()).unwrap();
    // SAFETY: path is a NUL-terminated temp-dir path.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let report = s.sync();
    assert_eq!(report.applied, 0);
    assert_eq!(s.fingerprint(), before);

    // canonical but half-written: verification fails, nothing happens
    let full = good(0);
    fs::write(dir.join(name(0)), &full[..full.len() / 2]).unwrap();
    let report = s.sync();
    assert_eq!(report.applied, 0);
    assert_eq!(report.rejected.len(), 1);
    assert_eq!(s.fingerprint(), before);

    // oversize file: refused by the bounded read
    fs::write(dir.join(name(0)), vec![0u8; 4 * 1024 * 1024 + 1]).unwrap();
    assert_eq!(s.sync().applied, 0);
    assert_eq!(s.fingerprint(), before);

    // the canonical file shows up: applied; the bad symlink/FIFO still ignored
    fs::write(dir.join(name(0)), &full).unwrap();
    let report = s.sync();
    assert_eq!(report.applied, 1);
    assert_eq!(s.applied(A), 1);
    // replace symlink and FIFO by real files: the rest follows.
    fs::remove_file(dir.join(name(1))).unwrap();
    fs::write(dir.join(name(1)), good(1)).unwrap();
    fs::remove_file(dir.join(name(2))).unwrap();
    fs::write(dir.join(name(2)), good(2)).unwrap();
    s.sync();
    assert_eq!(s.applied(A), 3);
    assert_eq!(s.count("sync_packet_ledger"), 3);
}

#[test]
fn symlinked_directories_and_foreign_symlinks_are_not_followed() {
    let mut a = Peer::new(A, &[A, S]);
    a.append(1, 1);
    a.produce("[]");
    a.scan();
    let files = packet_files(&a.root, A);
    let mut s = Peer::new(S, &[A, S]);
    // A's whole directory is a symlink to a valid copy elsewhere (NOFOLLOW below the root).
    let elsewhere = s._dir.path().join("elsewhere");
    copy(&a.root, &elsewhere, &files[0]);
    symlink(elsewhere.join(A), s.root.join(A)).unwrap();
    let before = s.fingerprint();
    let report = s.sync();
    assert_eq!((report.applied, report.skipped_unsafe), (0, 1));
    assert_eq!(s.fingerprint(), before);
}

#[test]
fn old_folder_restore_and_replay_have_no_effect() {
    let mut a = Peer::new(A, &[A, S]);
    a.append(1, 3);
    a.produce("[]");
    a.scan();
    let files = packet_files(&a.root, A);
    let mut s = Peer::new(S, &[A, S]);
    copy(&a.root, &s.root, &files[0]);
    s.sync();
    assert_eq!(s.applied(A), 1);
    let old = s.root.join(A);
    let snapshot = s._dir.path().join("old-snapshot");
    copy(&s.root, &snapshot, &files[0]);
    for rel in &files {
        copy(&a.root, &s.root, rel);
    }
    s.sync();
    assert_eq!(s.applied(A), 3);
    // The sync tool restores an old backup of the folder: A's directory is rolled back.
    fs::remove_dir_all(&old).unwrap();
    copy(&snapshot, &s.root, &files[0]);
    let before = s.fingerprint();
    let report = s.sync();
    assert_eq!(report.applied, 0);
    assert_eq!(s.fingerprint(), before);
    // The restored old state later gets the high seqs back: still nothing to apply.
    for rel in &files {
        copy(&a.root, &s.root, rel);
    }
    assert_eq!(s.sync().applied, 0);
    assert_eq!(s.fingerprint(), before);
    assert_eq!(s.applied(A), 3);
}

#[test]
fn same_size_modification_is_judged_by_content_not_by_stat() {
    let mut a = Peer::new(A, &[A, S]);
    a.append(1, 2);
    a.produce("[]");
    a.scan();
    let files = packet_files(&a.root, A);
    let mut s = Peer::new(S, &[A, S]);
    let good0 = fs::read(a.root.join(&files[0])).unwrap();
    let mut bad0 = good0.clone();
    *bad0.last_mut().unwrap() ^= 1; // signature bit flipped, same size
    let path0 = s.root.join(&files[0]);
    fs::create_dir_all(path0.parent().unwrap()).unwrap();
    fs::write(&path0, &bad0).unwrap();
    let stamp = fs::metadata(&path0).unwrap().modified().unwrap();
    let before = s.fingerprint();
    for _ in 0..3 {
        s.scan();
    }
    let report = s.scan();
    assert_eq!(report.invalid, [files[0].clone()], "three unchanged scans");
    assert_eq!(s.fingerprint(), before);
    // Same size, same mtime: only the bytes differ.
    fs::write(&path0, &good0).unwrap();
    fs::File::options()
        .write(true)
        .open(&path0)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    assert_eq!(fs::metadata(&path0).unwrap().len(), bad0.len() as u64);
    // The second packet is parked behind the gap, with a stat-cache hint of its own.
    copy(&a.root, &s.root, &files[1]);
    assert_eq!(s.scan().applied, 1);
    assert_eq!(s.sync().applied, 1);
    assert_eq!(s.applied(A), 2);
}

#[test]
fn prune_only_releases_what_every_required_receiver_acknowledged() {
    let mut a = Peer::new(A, &[A, B, S]);
    a.append(1, 2);
    a.produce(&format!("[\"{B}\",\"{S}\"]"));
    a.scan();
    let files = packet_files(&a.root, A);
    assert_eq!(a.count("sync_outbox"), 2);
    let mut s = Peer::new(S, &[A, B, S]);
    let mut b = Peer::new(B, &[A, B, S]);
    for rel in &files {
        copy(&a.root, &s.root, rel);
        copy(&a.root, &b.root, rel);
    }
    s.sync();
    assert_eq!(s.applied(A), 2);
    // Only S acknowledged: nothing is released, nothing is deleted.
    let ack = format!("{S}/receipts/{A}.ack");
    copy(&s.root, &a.root, &ack);
    let report = a.scan();
    assert_eq!((report.receipts_accepted, report.released_records), (1, 0));
    assert_eq!(a.count("sync_outbox"), 2);

    // A forged receipt (wrong key) and a rollback never count.
    let forged = ReceiptDoc {
        group_id: GROUP.into(),
        receiver: B.into(),
        control_revision: 1,
        author: A.into(),
        applied_seq: 2,
        hash: a.packets()[1].0.clone(),
    }
    .sign(&seed(X))
    .unwrap();
    let dir = a.root.join(B).join("receipts");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{A}.ack")), forged).unwrap();
    let report = a.scan();
    assert_eq!(report.released_records, 0);
    assert!(report.rejected.iter().any(|r| r.1 == "INVALID_RECEIPT"));
    assert_eq!(a.count("sync_outbox"), 2);

    // B acknowledges the first packet only: the first record is released, the second stays.
    fs::remove_file(b.root.join(&files[1])).unwrap();
    b.sync();
    assert_eq!(b.applied(A), 1);
    copy(&b.root, &a.root, &format!("{B}/receipts/{A}.ack"));
    let report = a.scan();
    assert_eq!((report.receipts_accepted, report.released_records), (1, 1));
    assert_eq!(a.count("sync_outbox"), 1);
    copy(&a.root, &b.root, &files[1]);
    b.sync();
    copy(&b.root, &a.root, &format!("{B}/receipts/{A}.ack"));
    let report = a.scan();
    assert_eq!(report.released_records, 1);
    assert_eq!(a.count("sync_outbox"), 0);
    // v1.0 prunes no history: DB packets and files stay.
    assert_eq!(a.count("sync_packets"), 2);
    assert_eq!(packet_files(&a.root, A), files);
    // an older receipt put back never lowers the ACK
    let low =
        a.db.query_row(
            "SELECT applied_seq FROM sync_receipts WHERE receiver = ? AND author = ?",
            [B, A],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(low, 2);
}

#[test]
fn stale_tmp_files_of_this_device_are_removed_and_nothing_else() {
    let mut a = Peer::new(A, &[A, S]);
    a.append(1, 1);
    a.produce("[]");
    a.scan();
    let files = packet_files(&a.root, A);
    let month = files[0].split('/').nth(1).unwrap();
    let own = a.root.join(A).join(month);
    let foreign = a.root.join(S).join("receipts");
    fs::create_dir_all(&foreign).unwrap();
    let old = SystemTime::now() - Duration::from_secs(7200);
    let make = |path: PathBuf, stamp: SystemTime| {
        fs::write(&path, b"half").unwrap();
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
    };
    let stale = format!(".{X}.tmp");
    make(own.join(&stale), old);
    make(a.root.join(A).join(&stale), old);
    make(own.join(format!(".{B}.tmp")), SystemTime::now());
    make(own.join("scratch.tmp"), old);
    make(foreign.join(&stale), old);
    let report = a.scan();
    assert_eq!(report.tmp_removed, 2);
    assert!(!own.join(&stale).exists() && !a.root.join(A).join(&stale).exists());
    assert!(own.join(format!(".{B}.tmp")).exists(), "fresh tmp stays");
    assert!(own.join("scratch.tmp").exists(), "not our naming: stays");
    assert!(
        foreign.join(&stale).exists(),
        "foreign directories are never touched"
    );
    assert_eq!(packet_files(&a.root, A), files);
}

#[test]
fn deleted_altered_or_replaced_own_packets_are_republished_from_the_db() {
    let mut a = Peer::new(A, &[A, S]);
    a.append(1, 3);
    a.produce("[]");
    a.scan();
    let files = packet_files(&a.root, A);
    let packets = a.packets();
    let root = a.root.clone();
    let bytes_of = |i: usize| fs::read(root.join(&files[i])).unwrap();
    // deleted, one byte altered (same size), and a symlink in its place
    fs::remove_file(a.root.join(&files[0])).unwrap();
    let mut altered = bytes_of(1);
    altered[40] ^= 1;
    fs::write(a.root.join(&files[1]), altered).unwrap();
    fs::remove_file(a.root.join(&files[2])).unwrap();
    symlink("/nonexistent", a.root.join(&files[2])).unwrap();
    let report = a.scan();
    assert_eq!(report.republished, 3, "{report:?}");
    for (i, (hash, bytes)) in packets.iter().enumerate() {
        assert_eq!(&bytes_of(i), bytes);
        assert_eq!(&kapi_sync::packet::packet_sha256(&bytes_of(i)), hash);
    }
    assert_eq!(a.scan().republished, 0);
}

#[test]
fn unknown_devices_are_reported_never_listed_and_known_control_files_are_handed_over() {
    let mut s = Peer::new(S, &[S, X]);
    let junk = "00000000-0000-4000-8000-000000000001";
    let mut x = Peer::new(X, &[X, S]);
    x.append(1, 1);
    x.produce("[]");
    x.scan();
    let files = packet_files(&x.root, X);
    copy(&x.root, &s.root, &files[0]);
    let control = s.root.join(X).join("control");
    fs::create_dir_all(&control).unwrap();
    fs::write(control.join("0000000000000001.control"), b"old").unwrap();
    fs::write(control.join("0000000000000003.control"), b"newer").unwrap();
    fs::write(control.join("0000000000000002.control.part"), b"x").unwrap();
    // An unknown directory is only named: its control documents are never read.
    let bad = s.root.join(junk).join("control");
    fs::create_dir_all(&bad).unwrap();
    fs::write(bad.join("0000000000000009.control"), b"junk").unwrap();
    let report = s.sync();
    assert_eq!(report.unknown_devices, [junk]);
    assert_eq!(report.applied, 1);
    // Only documents newer than the local revision from known devices, unvalidated.
    assert_eq!(report.control_files.len(), 1, "{:?}", report.control_files);
    assert_eq!(report.control_files[0].owner, X);
    assert_eq!(report.control_files[0].revision, 3);
    assert_eq!(report.control_files[0].bytes, b"newer");
    assert_eq!(all_files(&s.root, junk), ["control"]);
    let _ = FolderConfig::default();
}

fn junk_id(n: usize) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

/// S-01 PoC: 70 unknown directories, each with `control/<have+1>.control`, used to fill the
/// 64-document budget ahead of the owner's real document.
#[test]
fn s01_unknown_directories_cannot_starve_the_owners_control_document() {
    let mut s = Peer::new(S, &[S, X]);
    for n in 0..70 {
        let dir = s.root.join(junk_id(n)).join("control");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("0000000000000002.control"), format!("junk {n}")).unwrap();
    }
    let owner = s.root.join(X).join("control");
    fs::create_dir_all(&owner).unwrap();
    fs::write(owner.join("0000000000000002.control"), b"real").unwrap();
    let report = s.scan();
    assert_eq!(report.control_files.len(), 1, "{:?}", report.control_files);
    assert_eq!(report.control_files[0].owner, X);
    assert_eq!(report.control_files[0].bytes, b"real");
    assert_eq!(
        report.unknown_devices.len(),
        64,
        "reported names are bounded"
    );
    // The control-only pass the worker runs first sees the same.
    let only = s.fs.scan_controls(&s.trust).unwrap();
    assert_eq!(only.len(), 1);
    assert_eq!(only[0].bytes, b"real");
}

/// Known directories share the control budget round-robin; a rejected hash is not offered
/// again at the same control revision.
#[test]
fn control_budget_is_round_robin_across_known_devices_and_rejected_hashes_are_cached() {
    let mut s = Peer::new(S, &[S, A, X]);
    let flood = s.root.join(A).join("control");
    fs::create_dir_all(&flood).unwrap();
    for rev in 2..140u64 {
        fs::write(
            flood.join(format!("{rev:016}.control")),
            format!("flood {rev}"),
        )
        .unwrap();
    }
    let owner = s.root.join(X).join("control");
    fs::create_dir_all(&owner).unwrap();
    fs::write(owner.join("0000000000000090.control"), b"real").unwrap();
    let files = s.fs.scan_controls(&s.trust).unwrap();
    assert!(files.len() <= 64);
    assert!(
        files.iter().any(|f| f.owner == X && f.bytes == b"real"),
        "the second device is served in the first rounds"
    );
    for f in &files {
        s.fs.mark_control_rejected(&f.bytes);
    }
    let again = s.fs.scan_controls(&s.trust).unwrap();
    assert!(
        files
            .iter()
            .all(|f| !again.iter().any(|g| g.bytes == f.bytes)),
        "rejected documents are not returned again"
    );
}

/// S-02 PoC: 3 x 1100 junk files used to eat the 1000-entry budget. Unknown directories are
/// not listed at all; junk inside a known directory is paged through a persisted cursor.
#[test]
fn s02_junk_cannot_starve_a_valid_packet() {
    let mut s = Peer::new(S, &[S, X]);
    let mut x = Peer::new(X, &[X, S]);
    x.append(1, 1);
    x.produce("[]");
    x.scan();
    for n in 0..3 {
        let dir = s.root.join(junk_id(n)).join("2026-11");
        fs::create_dir_all(&dir).unwrap();
        for i in 0..1100 {
            fs::write(dir.join(format!("junk-{i}")), b"").unwrap();
        }
    }
    let files = packet_files(&x.root, X);
    copy(&x.root, &s.root, &files[0]);
    let month = s.root.join(&files[0]).parent().unwrap().to_owned();
    for i in 0..1100 {
        fs::write(month.join(format!("junk-{i}")), b"").unwrap();
    }
    let mut ticks = 0;
    while s.applied(X) < 1 && ticks < 8 {
        s.scan();
        ticks += 1;
    }
    assert_eq!(s.applied(X), 1, "applied within {ticks} bounded rounds");
    let cursor =
        s.db.read(|c| c.setting_json("sync.folder.scan_cursor"))
            .unwrap();
    assert!(cursor.is_some(), "the scan cursor is persisted in settings");
}

/// A.6: a root with more names than the listing budget must not hide a known device.
#[test]
fn a6_known_device_directory_is_opened_even_when_the_root_listing_is_cut() {
    let config = FolderConfig {
        max_root_entries: 1,
        ..FolderConfig::default()
    };
    let mut s = Peer::with_config(S, &[S, X], config);
    let mut x = Peer::new(X, &[X, S]);
    x.append(1, 1);
    x.produce("[]");
    x.scan();
    // The real directory first, the junk after it (listing order is the file system's).
    let files = packet_files(&x.root, X);
    copy(&x.root, &s.root, &files[0]);
    for n in 0..200 {
        fs::create_dir_all(s.root.join(junk_id(n))).unwrap();
    }
    let mut ticks = 0;
    while s.applied(X) < 1 && ticks < 4 {
        s.scan();
        ticks += 1;
    }
    assert_eq!(s.applied(X), 1, "applied within {ticks} rounds");
}

/// Two-device folder sync resilience: out-of-order gap, truncated packet failure, recovery and
/// duplicate delivery must preserve exact convergence without double-applying records.
#[test]
fn two_device_sync_resilience() {
    let mut a = Peer::new(A, &[A, B]);
    let mut b = Peer::new(B, &[A, B]);

    a.append(1, 3);
    a.produce("[]");
    a.scan();
    let packets = packet_files(&a.root, A);
    assert_eq!(packets.len(), 3, "expected 3 packets from device A");
    let (p1, p2, p3) = (&packets[0], &packets[1], &packets[2]);

    // 1. Out-of-order delivery with a gap: deliver packet 3 then packet 2, omitting packet 1.
    copy(&a.root, &b.root, p3);
    copy(&a.root, &b.root, p2);
    let gapped = b.scan();
    assert_eq!(gapped.applied, 0);
    assert_eq!(b.applied(A), 0);
    assert_eq!(b.count("sync_pending"), 2);
    assert_eq!(b.count("sync_packet_ledger"), 0);

    // 2. Transient failure: deliver a truncated (corrupt) packet 1; nothing advances.
    let raw_p1 = fs::read(a.root.join(p1)).unwrap();
    let p1_dst = b.root.join(p1);
    fs::create_dir_all(p1_dst.parent().unwrap()).unwrap();
    fs::write(&p1_dst, &raw_p1[..raw_p1.len() / 2]).unwrap();
    let corrupt = b.scan();
    assert_eq!(corrupt.applied, 0);
    assert_eq!(corrupt.rejected.len(), 1);
    assert_eq!(b.applied(A), 0);
    assert_eq!(b.count("sync_pending"), 2);
    assert_eq!(b.count("sync_packet_ledger"), 0);

    // 3. Complete delivery: replace truncated packet 1 with valid bytes.
    copy(&a.root, &b.root, p1);
    let drained = b.scan();
    assert_eq!(drained.applied, 3);
    assert_eq!(b.count("sync_pending"), 0);
    assert_eq!(b.count("sync_packet_ledger"), 3);
    assert_eq!(b.applied(A), 3);

    // 4. Duplicate delivery: re-copy every packet and scan again; state must stay identical.
    for rel in &packets {
        copy(&a.root, &b.root, rel);
    }
    let before = b.fingerprint();
    let dup = b.scan();
    assert_eq!(dup.applied, 0);
    assert_eq!(b.count("sync_pending"), 0);
    assert_eq!(b.applied(A), 3);
    assert_eq!(b.count("sync_packet_ledger"), 3);
    assert_eq!(b.fingerprint(), before);
}
