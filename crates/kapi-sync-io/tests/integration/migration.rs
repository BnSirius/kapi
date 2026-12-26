//! C -> B migration (6.7) and the K6 merge between synthetic vaults: the receiver functions are
//! called in process through a loopback `PushTransport`; no socket, no real data, no service.
use kapi_model::{Event, Utc};
use kapi_store::ingest::{Clock as IngestClock, Ingest};
use kapi_store::ownership;
use kapi_store::sync_control as control;
use kapi_store::sync_migration::{self as migration, Move};
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state::{self, PushTarget};
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync_io::worker::PushHandle;
use kapi_sync_io::{
    receive_control, receive_packet, serve_pull, Clock, Importer, PushFail, PushGate, PushKind,
    PushLimits, PushMethod, PushReply, PushRequest, PushTransport, SyncWorker, SystemClock,
    WorkerConfig,
};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const S: &str = "55555555-5555-4555-8555-555555555555";

struct Node {
    _dir: tempfile::TempDir,
    vault: Arc<Vault>,
    recovery: String,
    db: Arc<Database>,
    id: &'static str,
}
impl Node {
    fn new(id: &'static str) -> Self {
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
        Self {
            _dir: dir,
            vault,
            recovery: recovery.to_string(),
            db: Arc::new(db),
            id,
        }
    }
    fn enable(&self) {
        let key = self.vault.verified_recovery_key(&self.recovery).unwrap();
        let now = Utc::now();
        self.db
            .transaction(|c| {
                control::create_group_in(c, &key, control::Role::Desktop, now)?;
                sync_state::start_baselines(c, now)
            })
            .unwrap();
    }
    fn ingest(&self) -> Ingest {
        let clock: IngestClock = Arc::new(Utc::now);
        Ingest::with_clock(self.db.clone(), clock)
    }
    /// A lastfm listen with an upstream key shared between devices (`n`), seen by this device.
    fn listen(&self, n: u32) -> Event {
        Event::from_value(&json!({"id": kapi_store::new_id().unwrap(), "kind": "span",
            "type": "listen", "source": "lastfm", "device_id": self.id,
            "dedup_key": format!("lastfm:acct:{n}"), "title": format!("Parça {n}"),
            "subtitle": "Örnek Grup", "started_at": "2026-11-18T09:00:00Z", "duration_s": 30,
            "meta": {"artist": "Örnek Grup"}}))
        .unwrap()
    }
    fn count(&self, sql: &str) -> i64 {
        self.db
            .query_row(&format!("SELECT COUNT(*) FROM {sql}"), [], |r| r.get(0))
            .unwrap()
    }
    fn lastfm(&self) -> i64 {
        self.count("events WHERE source = 'lastfm'")
    }
    fn lastfm_seconds(&self) -> i64 {
        self.db
            .query_row(
                "SELECT COALESCE(SUM(duration_s), 0) FROM events WHERE source = 'lastfm'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }
    fn set_target(&self, server: &str) {
        self.db
            .transaction(|c| {
                sync_state::set_push_target(
                    c,
                    &PushTarget {
                        url: "https://kapi.example.test".into(),
                        server_device_id: server.into(),
                    },
                )
            })
            .unwrap();
    }
    fn setting(&self, key: &str, value: &Value) {
        self.db
            .transaction(|c| c.put_setting_json(key, value))
            .unwrap();
    }
    fn has_setting(&self, key: &str) -> bool {
        self.db
            .read(|c| Ok(c.setting_json(key)?.is_some()))
            .unwrap()
    }
}

fn pair(owner: &Node, joiner: &Node) {
    let now = Utc::now();
    let invite = pairing::owner_create_invite(&owner.db, now).unwrap();
    let started = pairing::join_begin(
        &joiner.db,
        &invite.text,
        &invite.owner_fingerprint,
        "Cihaz",
        now,
    )
    .unwrap();
    let info = pairing::owner_open_request(&owner.db, &started.request, now).unwrap();
    let offer = pairing::owner_approve(
        &owner.db,
        &info.pair_id,
        &started.sign_fingerprint,
        true,
        now,
    )
    .unwrap();
    let confirm = pairing::join_confirm(&joiner.db, &offer, now).unwrap();
    let done = pairing::owner_finalize(&owner.db, &confirm, now).unwrap();
    pairing::join_finish(&joiner.db, &done.complete, now).unwrap();
}

/// The receiving end in process: what the HTTP route does, without HTTP.
struct Loopback {
    server: Arc<Database>,
    gate: PushGate,
    importer: Importer,
    clock: Arc<dyn Clock>,
}
impl Loopback {
    fn new(server: &Node) -> Arc<Self> {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        Arc::new(Self {
            server: server.db.clone(),
            gate: PushGate::new(PushLimits::default()),
            importer: Importer::new(clock.clone()),
            clock,
        })
    }
}
impl PushTransport for Loopback {
    fn send(&self, req: PushRequest<'_>) -> Result<PushReply, PushFail> {
        if req.method == PushMethod::Get {
            return Ok(
                match serve_pull(&self.server, &*self.clock, &self.gate, req.auth, req.path) {
                    Ok(reply) => PushReply {
                        status: 200,
                        body: reply.body,
                        retry_after: None,
                    },
                    Err(r) => PushReply {
                        status: r.status,
                        body: r.body().to_string().into_bytes(),
                        retry_after: r.retry_after,
                    },
                },
            );
        }
        let body = req.body.unwrap_or(&[]);
        let (status, value, retry_after) = match req.path {
            p if p == PushKind::Packet.path() => {
                match receive_packet(&self.server, &self.importer, &*self.clock, &self.gate, body) {
                    Ok(ack) => (200, ack.to_json(), None),
                    Err(r) => (r.status, r.body(), r.retry_after),
                }
            }
            p if p == PushKind::Control.path() => {
                match receive_control(&self.server, &self.importer, &self.clock, &self.gate, body) {
                    Ok(ack) => (200, ack.to_json(), None),
                    Err(r) => (r.status, r.body(), r.retry_after),
                }
            }
            _ => (404, json!({"code": "NOT_USED"}), None),
        };
        Ok(PushReply {
            status,
            body: value.to_string().into_bytes(),
            retry_after,
        })
    }
}

fn worker(node: &Node, wire: &Arc<Loopback>) -> SyncWorker {
    SyncWorker::new(
        node.db.clone(),
        Arc::new(SystemClock),
        WorkerConfig {
            export_wait: Duration::ZERO,
            push: Some(PushHandle(wire.clone() as Arc<dyn PushTransport>)),
            ..WorkerConfig::default()
        },
    )
}
/// Ticks until `done` or the bounded number of rounds ran out (each round is bounded too).
fn drive(w: &mut SyncWorker, rounds: usize, done: impl Fn() -> bool) {
    for _ in 0..rounds {
        let report = w.tick();
        assert_eq!(report.error, None, "{report:?}");
        if done() {
            return;
        }
    }
    assert!(done(), "not finished after {rounds} rounds");
}
fn plan(node: &Node) -> migration::Plan {
    node.db
        .read(|c| migration::plan(c, Some(S)))
        .unwrap()
        .unwrap()
}
fn state_of(plan: &migration::Plan, source: &str) -> Move {
    plan.sources
        .iter()
        .find(|l| l.source == source)
        .unwrap()
        .state
        .clone()
}

/// Desktop `A` (group owner) with Last.fm history and a cursor, a server `S` in the group.
fn rig() -> (Node, Node, Arc<Loopback>) {
    let owner = Node::new(A);
    owner
        .ingest()
        .submit_events(&[owner.listen(1), owner.listen(2), owner.listen(3)])
        .unwrap();
    owner.setting(
        "source:lastfm:state",
        &json!({"collect_since": "2026-01-01T00:00:00Z", "watermark": 1_700_000_000}),
    );
    owner.setting(
        "source:lastfm",
        &json!({"enabled": true, "username": "ornek"}),
    );
    owner.enable();
    let server = Node::new(S);
    pair(&owner, &server);
    owner.set_target(S);
    let wire = Loopback::new(&server);
    (owner, server, wire)
}

#[test]
fn dry_run_is_read_only_and_apply_waits_for_the_history() {
    let (owner, server, wire) = rig();
    let before = owner
        .db
        .read(|c| migration::plan(c, None))
        .unwrap()
        .unwrap();
    assert!(before.group_owner && !before.history_ready, "{before:?}");
    assert_eq!(
        before.server_device.as_deref(),
        None,
        "pairing gives no server role here"
    );
    // `--server-device` names it; nothing is guessed otherwise.
    let named = owner
        .db
        .read(|c| migration::plan(c, Some(S)))
        .unwrap()
        .unwrap();
    assert_eq!(named.server_device.as_deref(), Some(S));
    assert_eq!(state_of(&named, "lastfm"), Move::Movable);
    assert_eq!(state_of(&named, "trakt"), Move::Movable);

    // History not on the server yet: apply refuses and changes nothing.
    let done = migration::apply(&owner.db, Some(S), Utc::now()).unwrap();
    assert!(done.moved.is_empty() && done.waiting.is_some(), "{done:?}");
    assert_eq!(
        ownership::ownership(&owner.db, "lastfm").unwrap()["generation"],
        0
    );
    assert_eq!(server.lastfm(), 0);

    // Bounded, resumable push of the whole history; then the plan says ready.
    let mut w = worker(&owner, &wire);
    drive(&mut w, 8, || server.lastfm() == 3);
    drive(&mut w, 4, || {
        owner
            .db
            .read(|c| migration::plan(c, Some(S)))
            .unwrap()
            .unwrap()
            .history_ready
    });
}

#[test]
fn cloud_sources_move_to_the_server_without_secrets_and_totals_stay_equal() {
    let (owner, server, wire) = rig();
    let mut w = worker(&owner, &wire);
    drive(&mut w, 12, || {
        owner
            .db
            .read(|c| migration::plan(c, Some(S)))
            .unwrap()
            .unwrap()
            .history_ready
    });
    assert_eq!(server.lastfm(), 3);

    let applied = migration::apply(&owner.db, Some(S), Utc::now()).unwrap();
    assert_eq!(applied.waiting, None);
    assert_eq!(applied.moved.len(), 8, "{applied:?}");
    assert!(!applied.moved.contains(&"activitywatch".to_owned()));
    assert!(!applied.moved.contains(&"superproductivity".to_owned()));
    // Released here: no owner, collection off, nothing left of the cursor on this side.
    let released = ownership::ownership(&owner.db, "lastfm").unwrap();
    assert_eq!(released["owner"], Value::Null);
    assert_eq!(
        owner
            .db
            .read(|c| Ok(c.setting_json("source:lastfm")?.unwrap()))
            .unwrap()["enabled"],
        false
    );
    // Idempotent: a second apply finds nothing movable.
    let again = migration::apply(&owner.db, Some(S), Utc::now()).unwrap();
    assert!(again.moved.is_empty(), "{again:?}");
    assert_eq!(state_of(&plan(&owner), "lastfm"), Move::Done);

    // Handoff records and the grant reach the server; its worker aligns and installs cursors.
    let mut ws = worker(&server, &wire);
    drive(&mut w, 12, || server.count("sync_handoffs") == 8);
    ws.tick();
    let taken = ownership::ownership(&server.db, "lastfm").unwrap();
    assert_eq!(taken["owner"], S, "{taken}");
    assert_eq!(taken["generation"], 1);
    assert_eq!(server.count("sync_handoffs WHERE status = 'consumed'"), 8);
    // Secrets never travelled: the cursor did, the credentials did not -> reconnect.
    let described = ownership::describe(&server.db, "lastfm").unwrap();
    assert_eq!(described["needs_reconnect"], true, "{described}");
    assert!(server.has_setting("source:lastfm:resume"));
    assert_eq!(
        server
            .db
            .read(|c| Ok(c
                .setting_json("source:lastfm")?
                .map(|s| s["enabled"].clone())))
            .unwrap(),
        Some(json!(false))
    );

    // The server collects the same account again (overlap + one new listen): no double count.
    let total_before = owner.lastfm_seconds();
    server
        .ingest()
        .submit_events(&[
            server.listen(1),
            server.listen(2),
            server.listen(3),
            server.listen(4),
        ])
        .unwrap();
    assert_eq!(
        server.lastfm(),
        4,
        "overlap deduplicated, the new listen added"
    );
    assert_eq!(server.lastfm_seconds(), total_before + 30);
    assert_eq!(
        server.count("(SELECT dedup_key FROM events WHERE source = 'lastfm' GROUP BY dedup_key HAVING COUNT(*) > 1)"),
        0
    );
}

#[test]
fn a_joining_desktop_with_overlapping_history_merges_without_duplicates() {
    // K6. Owner A holds Last.fm listens 1..3. Joiner B collected 2..4 for the same account
    // before it joined (device_id B, other event ids).
    let owner = Node::new(A);
    owner
        .ingest()
        .submit_events(&[owner.listen(1), owner.listen(2), owner.listen(3)])
        .unwrap();
    owner.enable();
    let joiner = Node::new(B);
    joiner
        .ingest()
        .submit_events(&[joiner.listen(2), joiner.listen(3), joiner.listen(4)])
        .unwrap();
    pair(&owner, &joiner);
    owner.set_target(B);
    let wire = Loopback::new(&joiner);
    let mut w = worker(&owner, &wire);
    drive(&mut w, 12, || {
        owner
            .db
            .query_row(
                "SELECT COUNT(*) FROM sync_packets WHERE publication_state = 'sealed'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
            == 0
            && owner.count("sync_outbox") == 0
    });
    // Union by upstream key: 1..4, every key once; the overlap kept its first writer.
    assert_eq!(joiner.lastfm(), 4);
    assert_eq!(joiner.lastfm_seconds(), 4 * 30);
    assert_eq!(
        joiner.count("(SELECT dedup_key FROM events GROUP BY dedup_key HAVING COUNT(*) > 1)"),
        0
    );
    // The owner's side is unchanged (a non-owner cannot export the joiner-only listen 4).
    assert_eq!(owner.lastfm(), 3);
    // A second pass changes nothing.
    let before = joiner.lastfm_seconds();
    w.tick();
    assert_eq!(joiner.lastfm_seconds(), before);
}

/// P7-12: sunucuda devirden ÖNCE başka bir hesapla yapılandırılmış bir kaynak (ör. farklı Last.fm
/// kullanıcı adı), devir imlecini kurarken `restore_checkpoint_in`'in çakışma hatası yüzünden
/// bütün `reconcile_source_owners` işlemini her turda geri alıyordu: hiçbir devir tamamlanmaz,
/// sahiplik hizalaması durur, yalnız bir worker hata kodu görünür.
#[test]
fn a_different_account_configured_on_the_server_never_wedges_the_handoffs() {
    let (owner, server, wire) = rig();
    let mut w = worker(&owner, &wire);
    drive(&mut w, 12, || {
        owner
            .db
            .read(|c| migration::plan(c, Some(S)))
            .unwrap()
            .unwrap()
            .history_ready
    });
    // The server operator connected another Last.fm account first (never collected: no state).
    server.setting(
        "source:lastfm",
        &json!({"enabled": false, "username": "baska-hesap"}),
    );
    let applied = migration::apply(&owner.db, Some(S), Utc::now()).unwrap();
    assert_eq!(applied.moved.len(), 8, "{applied:?}");
    drive(&mut w, 12, || server.count("sync_handoffs") == 8);

    let mut ws = worker(&server, &wire);
    let report = ws.tick();
    assert_eq!(
        report.error, None,
        "the reconcile transaction must not fail: {report:?}"
    );
    assert_eq!(
        server.count("sync_handoffs WHERE status = 'consumed'"),
        8,
        "every handoff is consumed, the mismatching one included"
    );
    for source in [
        "lastfm",
        "listenbrainz",
        "trakt",
        "steam",
        "retroachievements",
        "hardcover",
        "maloja",
        "koito",
    ] {
        let taken = ownership::ownership(&server.db, source).unwrap();
        assert_eq!(taken["owner"], S, "{source}: {taken}");
    }
    // The server keeps its own account; the handed cursor waits as `resume` and saving the
    // handed account's credentials stays guarded (`needs_reconnect`).
    let described = ownership::describe(&server.db, "lastfm").unwrap();
    assert_eq!(described["needs_reconnect"], true, "{described}");
    assert_eq!(
        server
            .db
            .read(|c| Ok(c.setting_json("source:lastfm")?.unwrap()))
            .unwrap()["username"],
        "baska-hesap"
    );
}

/// P7-15: a source whose handoff fails is skipped; the others still move (each in its own
/// transaction), the summary names the failure by a fixed code, and a second run retries only it.
#[test]
fn a_failing_source_is_skipped_and_the_next_run_retries_only_it() {
    let (owner, _server, wire) = rig();
    let mut w = worker(&owner, &wire);
    drive(&mut w, 12, || plan(&owner).history_ready);
    // `maloja` is followed by `koito` in the loop order; make only its release fail.
    owner
        .db
        .execute(
            "CREATE TRIGGER fail_maloja BEFORE INSERT ON source_handoffs \
             WHEN NEW.source = 'maloja' BEGIN SELECT RAISE(ABORT, 'secret-token-xyz'); END",
            [],
        )
        .unwrap();
    let first = migration::apply(&owner.db, Some(S), Utc::now()).unwrap();
    assert_eq!(first.moved.len(), 7, "{first:?}");
    assert!(!first.moved.contains(&"maloja".to_owned()));
    assert_eq!(first.failed, vec![("maloja".to_owned(), "DATABASE")]);
    assert!(first.already.is_empty());
    assert!(!format!("{first:?}").contains("secret-token"));
    // The failed one stayed whole: still ours, still movable; the others are done.
    assert_eq!(state_of(&plan(&owner), "maloja"), Move::Movable);
    assert_eq!(state_of(&plan(&owner), "lastfm"), Move::Done);
    assert_eq!(state_of(&plan(&owner), "koito"), Move::Done);
    assert_eq!(
        ownership::ownership(&owner.db, "maloja").unwrap()["generation"],
        0
    );
    // The six handoff records are queued: the history must reach the server again before the
    // next apply (it waits otherwise, by design).
    let waiting = migration::apply(&owner.db, Some(S), Utc::now()).unwrap();
    assert!(
        waiting.waiting.is_some() && waiting.moved.is_empty(),
        "{waiting:?}"
    );
    drive(&mut w, 12, || plan(&owner).history_ready);
    // Still failing: only maloja is tried, finished ones are reported as already done.
    let second = migration::apply(&owner.db, Some(S), Utc::now()).unwrap();
    assert!(second.moved.is_empty(), "{second:?}");
    assert_eq!(second.already.len(), 7, "{second:?}");
    assert_eq!(second.failed.len(), 1);
    // Cause removed: the third run moves just that source.
    owner.db.execute("DROP TRIGGER fail_maloja", []).unwrap();
    let third = migration::apply(&owner.db, Some(S), Utc::now()).unwrap();
    assert_eq!(third.moved, vec!["maloja".to_owned()], "{third:?}");
    assert!(third.failed.is_empty());
}
