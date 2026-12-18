//! Targeted tests for `sync_ledger`, `sync_apply`, and `sync_outbox` packet archive queries,
//! including `Origin::Remote` and transaction-boundary enforcement.
mod common;

use common::create;
use kapi_model::Utc;
use kapi_store::sync_apply::{
    apply_record, purge, ApplyCtx, ApplyError, GenerationOwnerInfo, RemoteTrust, SourceInfo,
};
use kapi_store::sync_ledger::{
    self as ledger, AppliedPacket, PacketClass, PacketSource, ParkOutcome, PendingLimits,
};
use kapi_store::sync_outbox::{self as outbox, NewRecord, OutboxError, SealedPacket, ZERO_HASH};
use kapi_store::{device, Database, Error, Origin, Vault};
use kapi_sync::model::{Authorization, Body, DeviceRename, Purge, PurgeScope, Record};
use sha2::{Digest, Sha256};
use std::sync::Arc;

const PEER: &str = "11111111-1111-4111-8111-111111111111";
const SOURCE: &str = "22222222-2222-4222-8222-222222222222";
const OP_ID: &str = "33333333-3333-4333-8333-333333333333";
const PURGE_ID: &str = "44444444-4444-4444-8444-444444444444";
const CHANGE_ID: &str = "55555555-5555-4555-8555-555555555555";

struct Env {
    _dir: tempfile::TempDir,
    _vault: Arc<Vault>,
    db: Database,
}

fn setup() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let (vault, _) = create(&dir.path().join("data"));
    let db = Database::open(vault.clone(), vault.data_dir().join("kapi.db")).unwrap();
    Env {
        _dir: dir,
        _vault: vault,
        db,
    }
}

fn hash_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

struct DummyTrust;
impl RemoteTrust for DummyTrust {
    fn source(&self, source_id: &str) -> Option<SourceInfo> {
        (source_id == SOURCE).then(|| SourceInfo {
            provider: "lastfm".into(),
        })
    }
    fn generation_owner(&self, source_id: &str, generation: u64) -> Option<GenerationOwnerInfo> {
        (source_id == SOURCE && generation == 1).then(|| GenerationOwnerInfo {
            device_id: PEER.into(),
            last_seq: None,
        })
    }
    fn handoff_grant_from(&self, _handoff_id: &str) -> Option<String> {
        None
    }
    fn is_handoff_from_revoked(&self, _handoff_id: &str) -> bool {
        false
    }
}

#[test]
fn remote_ledger_and_apply_mutations_reject_non_transaction_and_local_origin() {
    let env = setup();
    let now = Utc::now();
    let limits = PendingLimits {
        per_author: 4,
        bytes_per_author: 1024,
        total_bytes: 4096,
    };
    let h = hash_hex(b"pkt");
    let applied = AppliedPacket {
        receiver: "self",
        author: PEER,
        first_seq: 1,
        last_seq: 1,
        hash: &h,
        packet_bytes: b"pkt",
        at: now,
        relay: false,
    };
    let rec = Record {
        seq: 1,
        op_id: OP_ID.into(),
        source: None,
        body: Body::DeviceRename(DeviceRename {
            name: "Renamed".into(),
        }),
    };
    let purge_body = Purge {
        purge_id: PURGE_ID.into(),
        scope: PurgeScope {
            source_id: SOURCE.into(),
            device_id: None,
            from: None,
            to: None,
        },
        new_data_epoch: 2,
        cutoff: Vec::new(),
        authorization: Authorization {
            control_revision: 1,
            change_id: CHANGE_ID.into(),
        },
    };
    let trust = DummyTrust;
    let ctx = ApplyCtx {
        author: PEER,
        now,
        paused: false,
        rules: Vec::new(),
        trust: &trust,
    };

    // Outside a transaction (`db.read`): must fail with NotInTransaction.
    assert!(matches!(
        env.db.read(|c| ledger::record_applied_packet(c, &applied)),
        Err(Error::Outbox(OutboxError::NotInTransaction))
    ));
    assert!(matches!(
        env.db
            .read(|c| ledger::park_pending(c, &h, PEER, 1, 1, "gap", b"pkt", now, &limits)),
        Err(Error::Outbox(OutboxError::NotInTransaction))
    ));
    assert!(matches!(
        env.db.read(|c| ledger::delete_pending(c, &h)),
        Err(Error::Outbox(OutboxError::NotInTransaction))
    ));
    assert!(matches!(
        env.db.read(|c| ledger::expire_handoff_waits(c, now)),
        Err(Error::Outbox(OutboxError::NotInTransaction))
    ));
    assert!(matches!(
        env.db.read(|c| ledger::halt_peer(c, PEER, "FORK", now)),
        Err(Error::Outbox(OutboxError::NotInTransaction))
    ));
    assert!(matches!(
        env.db.read(|c| Ok(apply_record(c, &ctx, &rec))).unwrap(),
        Err(ApplyError::Store(Error::Outbox(
            OutboxError::NotInTransaction
        )))
    ));
    assert!(matches!(
        env.db
            .read(|c| Ok(purge(
                c,
                now,
                SOURCE,
                "lastfm",
                Some(PEER),
                &purge_body,
                &h,
                None
            )))
            .unwrap(),
        Err(ApplyError::Store(Error::Outbox(
            OutboxError::NotInTransaction
        )))
    ));

    // Inside `Origin::Local` transaction: must fail with SYNC_REMOTE_ORIGIN_REQUIRED.
    let is_remote_err =
        |e: &Error| matches!(e, Error::Value(ref m) if m == "SYNC_REMOTE_ORIGIN_REQUIRED");
    assert!(is_remote_err(
        &env.db
            .transaction(|c| ledger::record_applied_packet(c, &applied))
            .unwrap_err()
    ));
    assert!(is_remote_err(
        &env.db
            .transaction(|c| ledger::park_pending(c, &h, PEER, 1, 1, "gap", b"pkt", now, &limits))
            .unwrap_err()
    ));
    assert!(is_remote_err(
        &env.db
            .transaction(|c| ledger::delete_pending(c, &h))
            .unwrap_err()
    ));
    assert!(is_remote_err(
        &env.db
            .transaction(|c| ledger::expire_handoff_waits(c, now))
            .unwrap_err()
    ));
    assert!(is_remote_err(
        &env.db
            .transaction(|c| ledger::halt_peer(c, PEER, "FORK", now))
            .unwrap_err()
    ));
    let local_apply = env
        .db
        .transaction(|c| Ok(apply_record(c, &ctx, &rec)))
        .unwrap();
    assert!(matches!(local_apply, Err(ApplyError::Store(ref e)) if is_remote_err(e)));
    let local_purge = env
        .db
        .transaction(|c| {
            Ok(purge(
                c,
                now,
                SOURCE,
                "lastfm",
                Some(PEER),
                &purge_body,
                &h,
                None,
            ))
        })
        .unwrap();
    assert!(matches!(local_purge, Err(ApplyError::Store(ref e)) if is_remote_err(e)));
}

#[test]
fn ledger_apply_pending_relay_and_classification_round_trip() {
    let env = setup();
    let now = Utc::now();
    let me = device::device_id(&env.db).unwrap();
    env.db
        .transaction(|c| outbox::init_group(c, "group-1", "fp-1", now))
        .unwrap();

    let h1 = hash_hex(b"pkt-1");
    let h2 = hash_hex(b"pkt-2");
    let limits = PendingLimits {
        per_author: 2,
        bytes_per_author: 20,
        total_bytes: 20,
    };

    // Park a gap packet and enforce pending quota.
    env.db
        .transaction_as(Origin::Remote, |c| {
            assert_eq!(
                ledger::park_pending(c, &h2, PEER, 2, 3, "gap", b"pkt-2", now, &limits)?,
                ParkOutcome::Parked
            );
            // Same hash updates dependency instead of counting twice.
            assert_eq!(
                ledger::park_pending(c, &h2, PEER, 2, 3, "handoff", b"pkt-2", now, &limits)?,
                ParkOutcome::Parked
            );
            // Exceeding byte quota returns QuotaExceeded.
            assert_eq!(
                ledger::park_pending(
                    c,
                    &hash_hex(b"big"),
                    PEER,
                    4,
                    4,
                    "gap",
                    &[1u8; 20],
                    now,
                    &limits
                )?,
                ParkOutcome::QuotaExceeded
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(env.db.read(ledger::pending_packets).unwrap().len(), 1);
    assert!(env
        .db
        .read(ledger::pending_ranges)
        .unwrap()
        .contains(&(PEER.to_owned(), 2, 3)));

    // Apply record + commit applied packet with relay = true in Origin::Remote.
    let trust = DummyTrust;
    let ctx = ApplyCtx {
        author: PEER,
        now,
        paused: false,
        rules: Vec::new(),
        trust: &trust,
    };
    let rec = Record {
        seq: 1,
        op_id: OP_ID.into(),
        source: None,
        body: Body::DeviceRename(DeviceRename {
            name: "Peer Laptop".into(),
        }),
    };
    env.db
        .transaction_as(Origin::Remote, |c| {
            apply_record(c, &ctx, &rec).map_err(|_| Error::Invalid)?;
            // Idempotent replay of same op_id succeeds.
            apply_record(c, &ctx, &rec).map_err(|_| Error::Invalid)?;
            ledger::record_applied_packet(
                c,
                &AppliedPacket {
                    receiver: &me,
                    author: PEER,
                    first_seq: 1,
                    last_seq: 1,
                    hash: &h1,
                    packet_bytes: b"pkt-1",
                    at: now,
                    relay: true,
                },
            )?;
            Ok(())
        })
        .unwrap();

    // Outbox stayed untouched (Origin::Remote never re-exports).
    assert_eq!(env.db.read(outbox::head).unwrap(), Some(0));
    assert_eq!(device::device_name(&env.db, PEER).unwrap(), "Peer Laptop");

    // Relay and ledger queries reflect the committed packet.
    let stats = env.db.read(ledger::relay_stats).unwrap();
    assert_eq!(stats.packets, 1);
    assert_eq!(stats.bytes, 5);
    let (index, through) = env
        .db
        .read(|c| ledger::packet_index(c, PacketSource::Relay, PEER, 0, 10))
        .unwrap();
    assert_eq!(through, 1);
    assert_eq!(index.len(), 1);
    assert_eq!(index[0].hash, h1);
    assert_eq!(
        env.db
            .read(|c| ledger::packet_bytes(c, PacketSource::Relay, PEER, 1))
            .unwrap()
            .as_deref(),
        Some(b"pkt-1".as_slice())
    );

    // Classification checks against ledger and peer state.
    let peer = env.db.read(|c| ledger::peer_state(c, PEER)).unwrap();
    assert_eq!(peer.applied_seq, 1);
    assert_eq!(peer.last_packet_hash, h1);
    env.db
        .read(|c| {
            assert_eq!(
                ledger::classify_packet(c, PEER, 1, 1, &h1, ZERO_HASH, &peer)?,
                PacketClass::Duplicate
            );
            assert_eq!(
                ledger::classify_packet(c, PEER, 1, 1, &h2, ZERO_HASH, &peer)?,
                PacketClass::Fork
            );
            assert_eq!(
                ledger::classify_packet(c, PEER, 2, 3, &h2, &h1, &peer)?,
                PacketClass::Next
            );
            assert_eq!(
                ledger::classify_packet(c, PEER, 2, 3, &h2, ZERO_HASH, &peer)?,
                PacketClass::Fork
            );
            assert_eq!(
                ledger::classify_packet(c, PEER, 3, 4, &h2, &h1, &peer)?,
                PacketClass::Gap(2)
            );
            Ok(())
        })
        .unwrap();

    // Expire handoff wait drops payload bytes while keeping the range marker.
    let expired = env
        .db
        .transaction_as(Origin::Remote, |c| ledger::expire_handoff_waits(c, now))
        .unwrap();
    assert_eq!(expired, 1);
    assert!(env.db.read(ledger::pending_packets).unwrap().is_empty());
    assert_eq!(env.db.read(ledger::pending_ranges).unwrap().len(), 1);
}

#[test]
fn outbox_packet_queries_and_receipt_rewind_work_together() {
    let env = setup();
    let now = Utc::now();
    let me = device::device_id(&env.db).unwrap();
    env.db
        .transaction(|c| outbox::init_group(c, "group-1", "fp-1", now))
        .unwrap();

    // Append and seal two packets.
    let p1 = b"packet-bytes-1";
    let p2 = b"packet-bytes-2";
    let hp1 = hash_hex(p1);
    let hp2 = hash_hex(p2);
    env.db
        .transaction(|c| {
            outbox::append(
                c,
                &NewRecord {
                    op_id: OP_ID,
                    record_type: "device.rename",
                    version: 1,
                    source: None,
                    payload: br#"{"name":"A"}"#,
                    at: now,
                },
            )?;
            outbox::seal(
                c,
                &SealedPacket {
                    first_seq: 1,
                    last_seq: 1,
                    hash: &hp1,
                    prev_hash: ZERO_HASH,
                    header: b"{}",
                    packet: p1,
                    required_receivers_json: "[]",
                    batch_redact_epoch: 0,
                    at: now,
                },
            )?;
            outbox::append(
                c,
                &NewRecord {
                    op_id: "66666666-6666-4666-8666-666666666666",
                    record_type: "device.rename",
                    version: 1,
                    source: None,
                    payload: br#"{"name":"B"}"#,
                    at: now,
                },
            )?;
            outbox::seal(
                c,
                &SealedPacket {
                    first_seq: 2,
                    last_seq: 2,
                    hash: &hp2,
                    prev_hash: &hp1,
                    header: b"{}",
                    packet: p2,
                    required_receivers_json: "[]",
                    batch_redact_epoch: 0,
                    at: now,
                },
            )
        })
        .unwrap();

    let head = env.db.read(outbox::export_head).unwrap().unwrap();
    assert_eq!(head.last_sealed_hash, hp2);
    assert_eq!(
        env.db
            .read(|c| outbox::newest_packet(c, &me))
            .unwrap()
            .unwrap()
            .last_seq,
        2
    );
    assert_eq!(
        env.db
            .read(|c| outbox::sealed_packets(c, &me))
            .unwrap()
            .len(),
        2
    );

    // Store receipt at seq 2, check non-boundary rewind returns false, then rewind to
    // expected = 1 (deletes receipt).
    env.db
        .transaction(|c| ledger::store_receipt(c, PEER, &me, 2, &hp2, b"sig", now))
        .unwrap();
    assert_eq!(
        env.db
            .read(|c| ledger::receipt_applied_seq(c, PEER, &me))
            .unwrap(),
        2
    );
    assert!(!env
        .db
        .transaction(|c| ledger::rewind_receipt(c, PEER, &me, 99))
        .unwrap());
    assert!(env
        .db
        .transaction(|c| ledger::rewind_receipt(c, PEER, &me, 1))
        .unwrap());
    assert_eq!(
        env.db
            .read(|c| ledger::receipt_applied_seq(c, PEER, &me))
            .unwrap(),
        0
    );

    // Publication state transitions.
    env.db
        .transaction(|c| outbox::mark_packet_published(c, &me, 1, &hp1))
        .unwrap();
    assert_eq!(
        env.db
            .read(|c| outbox::published_packet_headers(c, &me))
            .unwrap()
            .len(),
        1
    );
    env.db
        .transaction(|c| outbox::mark_all_sealed_published(c, &me))
        .unwrap();
    assert_eq!(
        env.db
            .read(|c| outbox::published_packet_headers(c, &me))
            .unwrap()
            .len(),
        2
    );
}
