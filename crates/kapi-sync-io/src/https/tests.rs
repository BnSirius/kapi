use super::*;
use kapi_model::Utc;
use kapi_store::sync_control as control;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state::PushTarget;
use kapi_store::{Database, KdfParams, Vault};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const OWNER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const JOINER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

struct ScriptedTransport {
    statuses: Vec<u16>,
    calls: AtomicUsize,
}
impl PushTransport for ScriptedTransport {
    fn send(&self, _request: PushRequest<'_>) -> std::result::Result<PushReply, PushFail> {
        let idx = self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(PushReply {
            status: self.statuses[idx],
            body: Vec::new(),
            retry_after: None,
        })
    }
}

fn synthetic_db(id: &'static str) -> (tempfile::TempDir, Arc<Vault>, String, Database) {
    let dir = tempfile::tempdir().unwrap();
    let (vault, recovery) = Vault::create(
        dir.path().join("data"),
        "synthetic-password-1",
        KdfParams {
            opslimit: 1,
            memlimit: 8192,
        },
    )
    .unwrap();
    let db = Database::open_with(
        vault.clone(),
        vault.data_dir().join("kapi.db"),
        &move || Ok(id.to_owned()),
    )
    .unwrap();
    (dir, vault, recovery.to_string(), db)
}

#[test]
fn push_controls_reports_partial_delivery_when_later_revision_fails() {
    let (_od, owner_vault, owner_recovery, owner_db) = synthetic_db(OWNER);
    let (_jd, _joiner_vault, _joiner_recovery, joiner_db) = synthetic_db(JOINER);
    let key = owner_vault.verified_recovery_key(&owner_recovery).unwrap();
    let now = Utc::now();
    owner_db
        .transaction(|c| control::create_group_in(c, &key, control::Role::Desktop, now))
        .unwrap();
    let invite = pairing::owner_create_invite(&owner_db, now).unwrap();
    let started = pairing::join_begin(
        &joiner_db,
        &invite.text,
        &invite.owner_fingerprint,
        "Cihaz",
        now,
    )
    .unwrap();
    let info = pairing::owner_open_request(&owner_db, &started.request, now).unwrap();
    let offer = pairing::owner_approve(
        &owner_db,
        &info.pair_id,
        &started.sign_fingerprint,
        true,
        now,
    )
    .unwrap();
    let confirm = pairing::join_confirm(&joiner_db, &offer, now).unwrap();
    pairing::owner_finalize(&owner_db, &confirm, now).unwrap();
    assert!(owner_db.read(control::documents).unwrap().len() >= 2);

    let target = PushTarget {
        url: "https://kapi.example.test".into(),
        server_device_id: JOINER.into(),
    };

    for fail_status in [503u16, 429u16] {
        let transport = ScriptedTransport {
            statuses: vec![200, fail_status],
            calls: AtomicUsize::new(0),
        };
        let mut pushed = 0;
        let report = push_controls(&owner_db, &transport, &target, &mut pushed, 16).unwrap();
        assert_eq!(report.delivered, 1);
        assert_eq!(pushed, 1);
        assert_eq!(report.error, Some(status_code(fail_status)));
    }
}
