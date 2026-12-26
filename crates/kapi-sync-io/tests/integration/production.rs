//! Packet production (5.5). Synthetic data only; temp dirs, real DB close/reopen.
use kapi_crypto::{signing_public_key, Key};
use kapi_model::Utc;
use kapi_store::sync_outbox::{self as outbox, NewRecord, ZERO_HASH};
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync::packet::{open_packet, packet_key};
use kapi_sync::path::PacketPath;
use kapi_sync_io::probe::FailOnce;
use kapi_sync_io::{
    Clock, ExportConfig, Exporter, Fault, Keys, Point, Probe, Produced, PublishOutcome, Publisher,
    RemoteHead,
};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

struct FakeClock(AtomicI64);
impl FakeClock {
    fn new() -> Arc<Self> {
        Arc::new(Self(AtomicI64::new(1_780_000_000_000_000)))
    }
    fn advance_secs(&self, s: i64) {
        self.0.fetch_add(s * 1_000_000, Ordering::SeqCst);
    }
}
impl Clock for FakeClock {
    fn now(&self) -> Utc {
        Utc::from_micros(self.0.load(Ordering::SeqCst)).unwrap()
    }
}

struct Env {
    dir: tempfile::TempDir,
    vault: Arc<Vault>,
    db: Database,
    clock: Arc<FakeClock>,
    group_key: Key,
    seed: Key,
}
impl Env {
    fn new() -> Self {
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
        let db = Database::open(vault.clone(), vault.data_dir().join("kapi.db")).unwrap();
        db.transaction(|c| {
            outbox::init_group(
                c,
                "5e1d2c3b-4a59-4687-8f76-0123456789ab",
                "fp-1",
                Utc::now(),
            )?;
            c.execute("UPDATE sync_group SET control_revision = 1", [])?;
            Ok(())
        })
        .unwrap();
        fs::create_dir(dir.path().join("out")).unwrap();
        Self {
            dir,
            vault,
            db,
            clock: FakeClock::new(),
            group_key: Key::from_slice(&[0x22; 32]).unwrap(),
            seed: Key::from_slice(&[0x11; 32]).unwrap(),
        }
    }
    fn out(&self) -> PathBuf {
        self.dir.path().join("out")
    }
    fn device(&self) -> String {
        kapi_store::device::device_id(&self.db).unwrap()
    }
    fn reopen(&mut self) {
        let path = self.db.path().to_path_buf();
        self.db.close();
        self.db = Database::open(self.vault.clone(), path).unwrap();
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
                            at: self.clock.now(),
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap();
    }
    fn exporter(&self, config: ExportConfig) -> Exporter {
        Exporter::new(self.clock.clone(), config)
    }
    fn produce(
        &self,
        exporter: &Exporter,
        flush: bool,
    ) -> kapi_sync_io::Result<Vec<kapi_sync_io::PacketInfo>> {
        let packet_key = packet_key(&self.group_key).unwrap();
        let keys = Keys {
            packet_key: &packet_key,
            signing_seed: &self.seed,
        };
        exporter.produce_all(&self.db, &keys, flush)
    }
    fn public(&self) -> [u8; 32] {
        signing_public_key(&self.seed)
    }
    /// (first, last, hash, prev, state, bytes) ordered by first_seq.
    fn packets(&self) -> Vec<(u64, u64, String, String, String, Vec<u8>)> {
        self.db
            .read(|c| {
                c.all(
                    "SELECT first_seq, last_seq, hash, prev_hash, publication_state, packet \
                     FROM sync_packets ORDER BY first_seq",
                    [],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)? as u64,
                            r.get::<_, i64>(1)? as u64,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                        ))
                    },
                )
            })
            .unwrap()
    }
    fn file_of(&self, bytes: &[u8]) -> PathBuf {
        let header = kapi_sync::packet::Frame::parse(bytes).unwrap();
        let p = PacketPath::from_header(header.header()).unwrap().format();
        self.out().join(p)
    }
}

fn default_exporter(env: &Env) -> Exporter {
    env.exporter(ExportConfig::default())
}

/// Invariants after any recovery: same bytes, no duplicate, no gap, chain intact, every
/// packet verifies and is on disk byte for byte, nothing but `.tmp` extras in the folder.
fn check_invariants(env: &Env, expected_last_seq: u64) {
    let packets = env.packets();
    let pk = packet_key(&env.group_key).unwrap();
    let mut prev_hash = ZERO_HASH.to_owned();
    let mut next = 1;
    let mut hashes = std::collections::HashSet::new();
    for (first, last, hash, prev, state, bytes) in &packets {
        assert_eq!(*first, next, "gap or overlap");
        next = last + 1;
        assert_eq!(prev, &prev_hash, "broken chain");
        assert!(hashes.insert(hash.clone()), "duplicate packet");
        let opened = open_packet(bytes, &env.public(), &pk).unwrap();
        assert_eq!(&opened.packet_sha256, hash);
        assert_eq!(opened.header.prev_packet_sha256, prev_hash);
        assert_eq!(opened.header.first_seq, *first);
        assert_eq!(opened.header.last_seq, *last);
        assert_eq!(state, "published");
        assert_eq!(
            fs::read(env.file_of(bytes)).unwrap(),
            *bytes,
            "file bytes differ"
        );
        prev_hash = hash.clone();
    }
    assert_eq!(next - 1, expected_last_seq);
    let group_hash: String = env
        .db
        .read(|c| c.one("SELECT last_sealed_hash FROM sync_group", [], |r| r.get(0)))
        .unwrap()
        .unwrap();
    assert_eq!(group_hash, prev_hash);
    env.db.read(outbox::verify).unwrap();
    // Final files are exactly the packets (stray .tmp files are not counted).
    let mut finals = 0;
    for month in fs::read_dir(env.out().join(env.device())).unwrap() {
        for f in fs::read_dir(month.unwrap().path()).unwrap() {
            let name = f.unwrap().file_name().into_string().unwrap();
            if !name.starts_with('.') {
                assert!(name.ends_with(".packet"));
                finals += 1;
            }
        }
    }
    assert_eq!(finals, packets.len());
}

fn publish_all(env: &Env) -> Vec<(u64, u64)> {
    let publisher = Publisher::open(&env.out(), &env.device()).unwrap();
    publisher.publish_pending(&env.db).unwrap()
}

#[test]
fn chain_links_verifies_and_waits_for_the_five_second_rule() {
    let env = Env::new();
    env.append(1, 2500);
    let exporter = default_exporter(&env);
    // Two full 1024-record packets; the 452-record tail is younger than 5 s.
    let infos = env.produce(&exporter, false).unwrap();
    assert_eq!(infos.len(), 2);
    assert_eq!((infos[0].first_seq, infos[0].last_seq), (1, 1024));
    assert_eq!((infos[1].first_seq, infos[1].last_seq), (1025, 2048));
    let packet_key = packet_key(&env.group_key).unwrap();
    let keys = Keys {
        packet_key: &packet_key,
        signing_seed: &env.seed,
    };
    assert!(matches!(
        exporter.produce_next(&env.db, &keys, false).unwrap(),
        Produced::Waiting(_)
    ));
    env.clock.advance_secs(5);
    let tail = env.produce(&exporter, false).unwrap();
    assert_eq!((tail[0].first_seq, tail[0].last_seq), (2049, 2500));
    assert_eq!(publish_all(&env).len(), 3);
    check_invariants(&env, 2500);
    let packets = env.packets();
    assert_eq!(packets[0].3, ZERO_HASH);
    assert_eq!(packets[1].3, packets[0].2);
    assert_eq!(packets[2].3, packets[1].2);
}

#[test]
fn byte_target_splits_batches_and_flush_skips_the_wait() {
    let env = Env::new();
    env.append(1, 40);
    let exporter = env.exporter(ExportConfig {
        target_bytes: 2_000,
        ..ExportConfig::default()
    });
    let infos = env.produce(&exporter, true).unwrap();
    assert!(infos.len() > 2, "{infos:?}");
    let mut next = 1;
    for i in &infos {
        assert_eq!(i.first_seq, next);
        next = i.last_seq + 1;
    }
    assert_eq!(next, 41);
    // Each packet respects the target (upper-bound accounting), except a lone record.
    let counts: Vec<u64> = infos.iter().map(|i| i.last_seq - i.first_seq + 1).collect();
    assert!(
        counts[..counts.len() - 1].iter().all(|c| *c < 20),
        "{counts:?}"
    );
    let capped = Env::new();
    capped.append(1, 7);
    let exporter = capped.exporter(ExportConfig {
        max_records: 3,
        ..ExportConfig::default()
    });
    let infos = capped.produce(&exporter, true).unwrap();
    let ranges: Vec<_> = infos.iter().map(|i| (i.first_seq, i.last_seq)).collect();
    assert_eq!(ranges, [(1, 3), (4, 6), (7, 7)]);
}

#[test]
fn nothing_is_sealed_without_enough_records_or_time_and_empty_queue_is_idle() {
    let env = Env::new();
    let exporter = default_exporter(&env);
    assert!(env.produce(&exporter, true).unwrap().is_empty());
    env.append(1, 1);
    assert!(env.produce(&exporter, false).unwrap().is_empty());
    assert!(env.packets().is_empty());
    env.clock.advance_secs(6);
    assert_eq!(env.produce(&exporter, false).unwrap().len(), 1);
}

#[test]
fn retry_after_failed_publish_reuses_the_stored_bytes() {
    let mut env = Env::new();
    env.append(1, 3);
    let infos = env.produce(&default_exporter(&env), true).unwrap();
    let stored = env.packets()[0].5.clone();
    let probe = Arc::new(FailOnce::new(Point::Rename, Fault::Crash));
    {
        let p = Publisher::open_with(&env.out(), &env.device(), probe.clone()).unwrap();
        let error = p.publish_pending(&env.db).unwrap_err();
        assert_eq!(error.code(), "SYNC_INJECTED");
    }
    env.reopen();
    assert_eq!(env.packets()[0].4, "sealed");
    assert!(!env.file_of(&stored).exists());
    assert_eq!(publish_all(&env), [(1, 3)]);
    assert_eq!(fs::read(env.file_of(&stored)).unwrap(), stored);
    assert_eq!(env.packets()[0].5, stored);
    assert_eq!(env.packets()[0].2, infos[0].hash);
    // A second delivery of the same bytes is a no-op success.
    let p = Publisher::open(&env.out(), &env.device()).unwrap();
    assert_eq!(p.publish(&stored).unwrap(), PublishOutcome::AlreadyPresent);
    assert_eq!(
        fs::metadata(env.file_of(&stored))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[test]
fn different_bytes_at_the_final_name_are_a_local_fork_and_never_overwritten() {
    let env = Env::new();
    env.append(1, 2);
    env.produce(&default_exporter(&env), true).unwrap();
    let stored = env.packets()[0].5.clone();
    let target = env.file_of(&stored);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, b"another packet").unwrap();
    let p = Publisher::open(&env.out(), &env.device()).unwrap();
    let error = p.publish_pending(&env.db).unwrap_err();
    assert_eq!(error.code(), "LOCAL_FORK");
    assert_eq!(fs::read(&target).unwrap(), b"another packet");
    assert_eq!(env.packets()[0].4, "sealed");
    // No tmp debris is left behind by the failed attempt.
    let debris = fs::read_dir(target.parent().unwrap()).unwrap().count();
    assert_eq!(debris, 1);
}

#[test]
fn symlinked_directories_are_rejected() {
    let env = Env::new();
    env.append(1, 1);
    env.produce(&default_exporter(&env), true).unwrap();
    let stored = env.packets()[0].5.clone();
    let real = env.dir.path().join("real");
    fs::create_dir(&real).unwrap();

    // The target root itself.
    let link = env.dir.path().join("root-link");
    symlink(&real, &link).unwrap();
    let error = Publisher::open(&link, &env.device()).err().unwrap();
    assert_eq!(error.code(), "SYNC_UNSAFE_PATH");

    // The device directory.
    symlink(&real, env.out().join(env.device())).unwrap();
    assert_eq!(
        Publisher::open(&env.out(), &env.device())
            .err()
            .unwrap()
            .code(),
        "SYNC_UNSAFE_PATH"
    );
    fs::remove_file(env.out().join(env.device())).unwrap();

    // The month directory.
    let p = Publisher::open(&env.out(), &env.device()).unwrap();
    let month = env.file_of(&stored).parent().unwrap().to_path_buf();
    symlink(&real, &month).unwrap();
    assert_eq!(p.publish(&stored).unwrap_err().code(), "SYNC_UNSAFE_PATH");
    assert_eq!(
        fs::read_dir(&real).unwrap().count(),
        0,
        "nothing written through the link"
    );

    // The final name itself.
    fs::remove_file(&month).unwrap();
    fs::create_dir(&month).unwrap();
    fs::write(real.join("x"), &stored).unwrap();
    symlink(real.join("x"), env.file_of(&stored)).unwrap();
    assert_eq!(p.publish(&stored).unwrap_err().code(), "SYNC_UNSAFE_PATH");
}

#[test]
fn stray_tmp_files_are_ignored_and_never_become_packets() {
    let env = Env::new();
    env.append(1, 2);
    env.produce(&default_exporter(&env), true).unwrap();
    let stored = env.packets()[0].5.clone();
    let month = env.file_of(&stored).parent().unwrap().to_path_buf();
    fs::create_dir_all(&month).unwrap();
    let stray = month.join(".00000000-0000-4000-8000-000000000001.tmp");
    fs::write(&stray, &stored[..stored.len() / 2]).unwrap();
    assert_eq!(publish_all(&env), [(1, 2)]);
    assert_eq!(fs::read(&stray).unwrap(), &stored[..stored.len() / 2]);
    assert_eq!(fs::read(env.file_of(&stored)).unwrap(), stored);
    check_invariants(&env, 2);
}

#[test]
fn single_publisher_lock() {
    let env = Env::new();
    let first = Publisher::open(&env.out(), &env.device()).unwrap();
    assert_eq!(
        Publisher::open(&env.out(), &env.device())
            .err()
            .unwrap()
            .code(),
        "SYNC_PUBLISHER_LOCKED"
    );
    drop(first);
    Publisher::open(&env.out(), &env.device()).unwrap();
}

#[test]
fn unsupported_directory_fsync_is_an_error_not_a_success() {
    let env = Env::new();
    env.append(1, 2);
    env.produce(&default_exporter(&env), true).unwrap();
    let probe = Arc::new(FailOnce::new(Point::DirFsync, Fault::Unsupported));
    let p = Publisher::open_with(&env.out(), &env.device(), probe).unwrap();
    assert_eq!(
        p.publish_pending(&env.db).unwrap_err().code(),
        "UNSUPPORTED_DURABILITY"
    );
    assert_eq!(
        env.packets()[0].4,
        "sealed",
        "no ACK/published without durability"
    );
    drop(p);
    assert_eq!(publish_all(&env), [(1, 2)]);
    check_invariants(&env, 2);
}

#[test]
fn production_stops_when_the_database_is_behind_the_chain() {
    let env = Env::new();
    env.append(1, 3);
    let mut exporter = default_exporter(&env);
    // Evidence from outside: this device already published up to seq 9.
    exporter.set_remote_head(Some(RemoteHead {
        last_seq: 9,
        hash: "a".repeat(64),
    }));
    let error = env.produce(&exporter, true).unwrap_err();
    assert_eq!(error.code(), "SYNC_DB_BEHIND_CHAIN");
    assert!(env.packets().is_empty(), "rolled back, nothing sealed");
    // Same seq, different hash: a local fork.
    env.produce(&default_exporter(&env), true).unwrap();
    env.append(4, 1);
    let mut exporter = default_exporter(&env);
    exporter.set_remote_head(Some(RemoteHead {
        last_seq: 3,
        hash: "b".repeat(64),
    }));
    assert_eq!(
        env.produce(&exporter, true).unwrap_err().code(),
        "LOCAL_FORK"
    );
    // A matching head is fine.
    let head = env.packets()[0].2.clone();
    exporter.set_remote_head(Some(RemoteHead {
        last_seq: 3,
        hash: head,
    }));
    assert_eq!(env.produce(&exporter, true).unwrap().len(), 1);
}

#[test]
fn restored_database_backup_is_detected_from_the_published_head() {
    let mut env = Env::new();
    env.append(1, 3);
    let backup = env.dir.path().join("backup.db");
    let db_path = env.db.path().to_path_buf();
    env.db.close();
    fs::copy(&db_path, &backup).unwrap();
    env.reopen();
    env.produce(&default_exporter(&env), true).unwrap();
    publish_all(&env);
    let published = env.packets()[0].clone();
    // Restore the old DB: it knows nothing about the sealed/published packet.
    env.db.close();
    fs::copy(&backup, &db_path).unwrap();
    env.reopen();
    assert!(env.packets().is_empty());
    let mut exporter = default_exporter(&env);
    exporter.set_remote_head(Some(RemoteHead {
        last_seq: published.1,
        hash: published.2,
    }));
    assert_eq!(
        env.produce(&exporter, true).unwrap_err().code(),
        "SYNC_DB_BEHIND_CHAIN"
    );
}

#[test]
fn a_gap_in_the_stored_chain_stops_production() {
    let env = Env::new();
    env.append(1, 2);
    env.produce(&default_exporter(&env), true).unwrap();
    env.append(3, 2);
    // A group row that disagrees with the newest stored packet (e.g. a mixed-up restore).
    env.db
        .transaction(|c| {
            c.execute(
                "UPDATE sync_group SET last_sealed_hash = ?",
                ["c".repeat(64)],
            )
        })
        .unwrap();
    let error = env.produce(&default_exporter(&env), true).unwrap_err();
    assert_eq!(error.code(), "SYNC_CHAIN_BROKEN");
    assert_eq!(env.packets().len(), 1);
}

/// §11 (d): packet DB commit - tmp write - file fsync - rename - directory fsync - published.
/// Every point is crashed once; then DB and publisher are really reopened.
#[test]
fn crash_matrix_every_point_recovers_with_the_same_bytes() {
    for point in Point::ALL {
        let mut env = Env::new();
        env.append(1, 5);
        let probe = Arc::new(FailOnce::new(point, Fault::Crash));
        let exporter = Exporter::new(
            env.clock.clone(),
            ExportConfig {
                max_records: 3,
                ..ExportConfig::default()
            },
        )
        .with_probe(probe.clone() as Arc<dyn Probe>);

        // Run 1: dies at `point`.
        let first = env.produce(&exporter, true);
        let mut sealed_before = Vec::new();
        if point == Point::DbCommit {
            assert_eq!(first.unwrap_err().code(), "SYNC_INJECTED");
        } else {
            assert_eq!(first.unwrap().len(), 2);
            let publisher = Publisher::open_with(&env.out(), &env.device(), probe.clone()).unwrap();
            let error = publisher.publish_pending(&env.db).unwrap_err();
            assert_eq!(error.code(), "SYNC_INJECTED", "{point:?}");
        }
        assert!(probe.fired(), "{point:?}");

        // Real restart: close the DB, open it again (the old publisher is gone).
        env.reopen();
        let after_crash = env.packets();
        if point == Point::DbCommit {
            assert!(after_crash.is_empty(), "rollback must leave no packet");
            let unsealed: i64 = env
                .db
                .read(|c| {
                    c.one(
                        "SELECT COUNT(*) FROM sync_outbox WHERE sealed_packet_id IS NULL",
                        [],
                        |r| r.get(0),
                    )
                })
                .unwrap()
                .unwrap();
            assert_eq!(unsealed, 5);
        } else {
            assert_eq!(after_crash.len(), 2, "{point:?}");
            assert!(after_crash.iter().all(|p| p.4 == "sealed"), "{point:?}");
            sealed_before = after_crash.clone();
        }

        // Run 2: clean exporter + publisher.
        let clean = Exporter::new(
            env.clock.clone(),
            ExportConfig {
                max_records: 3,
                ..ExportConfig::default()
            },
        );
        env.produce(&clean, true).unwrap();
        publish_all(&env);
        for old in &sealed_before {
            let now = env.packets().into_iter().find(|p| p.0 == old.0).unwrap();
            assert_eq!(now.5, old.5, "bytes changed at {point:?}");
            assert_eq!(now.2, old.2);
        }
        check_invariants(&env, 5);
        // And it stays quiet afterwards.
        assert!(env.produce(&clean, true).unwrap().is_empty());
        assert!(publish_all(&env).is_empty());
    }
}

#[test]
fn crash_after_the_first_packet_published_does_not_republish_or_gap() {
    let mut env = Env::new();
    env.append(1, 6);
    let exporter = env.exporter(ExportConfig {
        max_records: 3,
        ..ExportConfig::default()
    });
    env.produce(&exporter, true).unwrap();
    // Crash while publishing the SECOND packet at the file fsync.
    struct SecondOnly(std::sync::atomic::AtomicU32);
    impl Probe for SecondOnly {
        fn hit(&self, p: Point) -> Option<Fault> {
            (p == Point::FileFsync && self.0.fetch_add(1, Ordering::SeqCst) == 1)
                .then_some(Fault::Crash)
        }
    }
    let probe = Arc::new(SecondOnly(Default::default()));
    {
        let p = Publisher::open_with(&env.out(), &env.device(), probe).unwrap();
        assert!(p.publish_pending(&env.db).is_err());
    }
    env.reopen();
    let states: Vec<String> = env.packets().iter().map(|p| p.4.clone()).collect();
    assert_eq!(states, ["published", "sealed"]);
    publish_all(&env);
    check_invariants(&env, 6);
}
