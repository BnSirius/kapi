//! Importer (5.6, SENKRON-PROTOKOL §6, §4, §11 importer rows). Synthetic vaults, keys and
//! clocks only; real DB close/reopen for the crash points. No real data, keyring, runtime
//! directory or service is reachable.
#![allow(clippy::too_many_arguments)]
use kapi_crypto::{kx_public_key, pq::MlKemKeypair, signing_public_key, Key};
use kapi_model::Utc;
use kapi_store::ingest::Ingest;
use kapi_store::sync_outbox::{self as outbox};
use kapi_store::{Database, KdfParams, Vault};
use kapi_sync::canonical::cj;
use kapi_sync::control::{
    Change, ChangeBody, ControlState, GrantMode, Role as ControlRole, SourceGrant, TrustAnchor,
};
use kapi_sync::model::{
    Body, EventPut, HandoffChunk, Purge, PurgeScope, Record, SnapshotAbort, SnapshotBegin,
    SnapshotChunk, SnapshotCommit, SnapshotItem, SourceHandoff, SourceScope, SourceSnapshotPut,
    Target, Tombstone, UsageReplace, VectorEntry,
};
use kapi_sync::packet::{packet_key, seal, SealParams};
use kapi_sync_io::{
    Clock, Error, ExportConfig, Exporter, ImportLimits, ImportPoint, Importer, Keys, Outcome,
    StoredTrust, Wait, HANDOFF_WAIT_SECS,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const GROUP: &str = "5e1d2c3b-4a59-4687-8f76-0123456789ab";
const A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const C: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const AW: &str = "11111111-1111-4111-8111-111111111111";
const SP: &str = "22222222-2222-4222-8222-222222222222";
const LASTFM: &str = "33333333-3333-4333-8333-333333333333";
const AWC: &str = "55555555-5555-4555-8555-555555555555";
const LF2: &str = "66666666-6666-4666-8666-666666666666";
const TRAKT: &str = "44444444-4444-4444-8444-444444444444";
const ZERO: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const NOW: &str = "2026-11-18T10:00:00.000000Z";
const GROUP_KEY: [u8; 32] = [0x22; 32];

// ---- clock ---------------------------------------------------------------------------

struct FakeClock(AtomicI64);
impl FakeClock {
    fn new() -> Arc<Self> {
        Arc::new(Self(AtomicI64::new(Utc::parse(NOW).unwrap().micros())))
    }
}
impl FakeClock {
    fn advance_secs(&self, secs: i64) {
        self.0.fetch_add(secs * 1_000_000, Ordering::SeqCst);
    }
}
impl Clock for FakeClock {
    fn now(&self) -> Utc {
        Utc::from_micros(self.0.load(Ordering::SeqCst)).unwrap()
    }
}

// ---- trusted control state helper --------------------------------------------------------

struct Inner {
    owner_seed: Key,
    state: ControlState,
    keys: BTreeMap<u64, Key>,
    next_change: u64,
}

impl Inner {
    fn next_id(&mut self) -> String {
        self.next_change += 1;
        format!("00000000-0000-4000-8000-{:012}", self.next_change)
    }

    fn apply(&mut self, changes: Vec<Change>) {
        self.state = self
            .state
            .build_next(changes, &self.owner_seed)
            .unwrap()
            .state;
    }
}

struct TestTrust(Mutex<Inner>);

impl TestTrust {
    fn new() -> Self {
        let owner_seed = Key::from_slice(&[0x99; 32]).unwrap();
        let anchor = TrustAnchor::new(GROUP, signing_public_key(&owner_seed)).unwrap();
        let mut keys = BTreeMap::new();
        keys.insert(1, Key::from_slice(&GROUP_KEY).unwrap());
        let mut inner = Inner {
            owner_seed,
            state: ControlState::new(anchor),
            keys,
            next_change: 0,
        };
        let mut changes = Vec::new();
        for (id, seed) in [(A, 0x11), (C, 0x33)] {
            changes.push(Self::admit_change(inner.next_id(), id, seed));
        }
        for (id, provider, owner) in [
            (AW, "activitywatch", A),
            (SP, "superproductivity", A),
            (LASTFM, "lastfm", A),
            (TRAKT, "trakt", A),
        ] {
            changes.push(Self::initial_grant_change(
                inner.next_id(),
                id,
                provider,
                owner,
            ));
        }
        inner.apply(changes);
        Self(Mutex::new(inner))
    }

    fn admit_change(change_id: String, id: &str, seed: u8) -> Change {
        let seed_key = Key::from_slice(&[seed; 32]).unwrap();
        Change {
            id: change_id,
            body: ChangeBody::Admit {
                device_id: id.to_owned(),
                sign_pk: signing_public_key(&seed_key),
                kx_pk: kx_public_key(&seed_key),
                kx_pq_pk: *MlKemKeypair::generate().unwrap().public_key(),
                role: ControlRole::Desktop,
            },
        }
    }

    fn initial_grant_change(change_id: String, id: &str, provider: &str, owner: &str) -> Change {
        Change {
            id: change_id,
            body: ChangeBody::SourceGrant(SourceGrant {
                mode: GrantMode::Initial,
                source_id: id.to_owned(),
                source: provider.to_owned(),
                from_device_id: None,
                to_device_id: owner.to_owned(),
                from_generation: 0,
                to_generation: 1,
                final_seq: None,
                handoff_id: None,
            }),
        }
    }

    fn stored(&self) -> StoredTrust {
        let inner = self.0.lock().unwrap();
        let keys = inner
            .keys
            .iter()
            .map(|(&epoch, key)| (epoch, Key::from_slice(key.bytes()).unwrap()))
            .collect();
        StoredTrust::from_parts(inner.state.clone(), keys, false)
    }

    fn device(&self, id: &str, seed: u8) {
        let mut inner = self.0.lock().unwrap();
        let cid = inner.next_id();
        inner.apply(vec![Self::admit_change(cid, id, seed)]);
    }

    fn revoke(&self, id: &str) {
        let mut inner = self.0.lock().unwrap();
        let old_epoch = inner.state.key_epoch();
        let new_epoch = old_epoch + 1;
        let c1 = inner.next_id();
        let c2 = inner.next_id();
        inner.apply(vec![
            Change {
                id: c1,
                body: ChangeBody::Rotate {
                    old_epoch,
                    new_epoch,
                },
            },
            Change {
                id: c2,
                body: ChangeBody::Revoke {
                    device_id: id.to_owned(),
                },
            },
        ]);
    }

    fn source(&self, id: &str, provider: &str, owner: &str) {
        let mut inner = self.0.lock().unwrap();
        let cid = inner.next_id();
        inner.apply(vec![Self::initial_grant_change(cid, id, provider, owner)]);
    }

    fn advance_empty_revision(&self) {
        let mut inner = self.0.lock().unwrap();
        inner.apply(Vec::new());
    }

    fn key_epoch(&self, epoch: u64) {
        self.0
            .lock()
            .unwrap()
            .keys
            .insert(epoch, Key::from_slice(&GROUP_KEY).unwrap());
    }

    fn tombstone_auth(&self, change: &str, source_id: &str, target: Target) {
        self.0.lock().unwrap().apply(vec![Change {
            id: change.to_owned(),
            body: ChangeBody::TombstoneAuthorize {
                source_id: source_id.to_owned(),
                target,
            },
        }]);
    }

    fn purge_auth(
        &self,
        change: &str,
        purge_id: &str,
        source_id: &str,
        from: Option<&str>,
        to: Option<&str>,
        new_data_epoch: u64,
    ) {
        self.0.lock().unwrap().apply(vec![Change {
            id: change.to_owned(),
            body: ChangeBody::PurgeAuthorize {
                purge_id: purge_id.to_owned(),
                scope: PurgeScope {
                    source_id: source_id.to_owned(),
                    device_id: None,
                    from: from.map(str::to_owned),
                    to: to.map(str::to_owned),
                },
                new_data_epoch,
                cutoff: vec![VectorEntry {
                    device_id: A.to_owned(),
                    last_seq: 10,
                }],
            },
        }]);
    }

    fn handoff_grant(
        &self,
        handoff_id: &str,
        source_id: &str,
        provider: &str,
        from: &str,
        to: &str,
        final_seq: u64,
    ) {
        let mut inner = self.0.lock().unwrap();
        let cid = inner.next_id();
        let from_generation = inner.state.source(source_id).unwrap().owner_generation;
        inner.apply(vec![Change {
            id: cid,
            body: ChangeBody::SourceGrant(SourceGrant {
                mode: GrantMode::Handoff,
                source_id: source_id.to_owned(),
                source: provider.to_owned(),
                from_device_id: Some(from.to_owned()),
                to_device_id: to.to_owned(),
                from_generation,
                to_generation: from_generation + 1,
                final_seq: Some(final_seq),
                handoff_id: Some(handoff_id.to_owned()),
            }),
        }]);
    }
}

// ---- vault nodes ------------------------------------------------------------------------------

struct Node {
    _dir: tempfile::TempDir,
    vault: Arc<Vault>,
    db: Arc<Database>,
}
impl Node {
    fn new(device: &str) -> Self {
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
        let id = device.to_owned();
        let db = Database::open_with(
            vault.clone(),
            vault.data_dir().join("kapi.db"),
            &move || Ok(id.clone()),
        )
        .unwrap();
        Self {
            _dir: dir,
            vault,
            db: Arc::new(db),
        }
    }
    fn reopen(&mut self) {
        let path = self.db.path().to_path_buf();
        self.db.close();
        self.db = Arc::new(Database::open(self.vault.clone(), path).unwrap());
    }
    fn count(&self, table: &str) -> i64 {
        self.db
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }
    fn text(&self, sql: &str) -> Vec<String> {
        self.db
            .read(|c| c.all(sql, [], |r| r.get::<_, String>(0)))
            .unwrap()
    }
    /// Every table, every row, as text: equality means "nothing changed at all".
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
                    let rows: Vec<Vec<rusqlite::types::Value>> =
                        c.all(&format!("SELECT * FROM {table}"), [], |r| {
                            (0..columns as usize).map(|i| r.get(i)).collect()
                        })?;
                    out.push_str(&format!("{table}: {rows:?}\n"));
                }
                Ok(out)
            })
            .unwrap()
    }
}

struct Rx {
    node: Node,
    trust: TestTrust,
    clock: Arc<FakeClock>,
    importer: Importer,
}
impl Rx {
    fn new() -> Self {
        let clock = FakeClock::new();
        let trust = TestTrust::new();
        Self {
            node: Node::new(B),
            trust,
            importer: Importer::new(clock.clone()),
            clock,
        }
    }
    fn accept(&self, bytes: &[u8]) -> Result<Outcome, Error> {
        self.importer
            .accept(&self.node.db, &self.trust.stored(), bytes)
    }
    fn code(&self, bytes: &[u8]) -> &'static str {
        self.accept(bytes).unwrap_err().code()
    }
    fn applied(&self, bytes: &[u8]) -> u64 {
        match self.accept(bytes).unwrap() {
            Outcome::Applied(r) => r.applied_seq,
            other => panic!("beklenen Applied, bulunan {other:?}"),
        }
    }
    fn ingest(&self) -> Ingest {
        let now = self.clock.now();
        Ingest::with_clock(self.node.db.clone(), Arc::new(move || now))
    }
    fn operations(&self) -> Vec<(i64, String)> {
        self.node
            .db
            .read(|c| {
                c.all(
                    "SELECT seq, result FROM sync_operations ORDER BY seq",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
            })
            .unwrap()
    }
    fn peer(&self, author: &str) -> Option<(u64, String)> {
        Importer::receipt(&self.node.db, author)
            .unwrap()
            .map(|r| (r.applied_seq, r.hash))
    }
}

// ---- hand-built authors ------------------------------------------------------------------

static OPS: AtomicU64 = AtomicU64::new(1);
fn op() -> String {
    format!(
        "00000000-0000-4000-8000-{:012}",
        OPS.fetch_add(1, Ordering::SeqCst)
    )
}
type Scope = Option<(&'static str, u64, u64)>;
fn rec(seq: u64, scope: Scope, body: Body) -> Record {
    Record {
        seq,
        op_id: op(),
        source: scope.map(|(source_id, owner_generation, data_epoch)| SourceScope {
            source_id: source_id.to_owned(),
            owner_generation,
            data_epoch,
        }),
        body,
    }
}

struct Author {
    group: String,
    id: String,
    seed: Key,
    next: u64,
    prev: String,
    revision: u64,
    epoch: u64,
}
impl Author {
    fn new(id: &str, seed: u8) -> Self {
        Self {
            group: GROUP.to_owned(),
            id: id.to_owned(),
            seed: Key::from_slice(&[seed; 32]).unwrap(),
            next: 1,
            prev: ZERO.to_owned(),
            revision: 1,
            epoch: 1,
        }
    }
    fn a() -> Self {
        Self::new(A, 0x11)
    }
    fn seal_at(
        &self,
        first: u64,
        prev: &str,
        bodies: Vec<(Scope, Body)>,
    ) -> kapi_sync::packet::SealedPacket {
        let records: Vec<Record> = bodies
            .into_iter()
            .enumerate()
            .map(|(i, (scope, body))| rec(first + i as u64, scope, body))
            .collect();
        self.seal_records(&records, prev)
    }
    fn seal_records(&self, records: &[Record], prev: &str) -> kapi_sync::packet::SealedPacket {
        seal(
            &SealParams {
                group_id: &self.group,
                device_id: &self.id,
                control_revision: self.revision,
                key_epoch: self.epoch,
                created_at: NOW,
                prev_packet_sha256: prev,
            },
            records,
            &packet_key(&Key::from_slice(&GROUP_KEY).unwrap()).unwrap(),
            &self.seed,
        )
        .unwrap()
    }
    /// Next packet of the chain.
    fn packet(&mut self, bodies: Vec<(Scope, Body)>) -> Vec<u8> {
        let count = bodies.len() as u64;
        let sealed = self.seal_at(self.next, &self.prev.clone(), bodies);
        self.next += count;
        self.prev = sealed.packet_sha256.clone();
        sealed.bytes
    }
    /// A packet at the next position that is **not** committed to the chain (a failed
    /// attempt the author may rewrite, or a deliberately conflicting variant).
    fn attempt(&self, bodies: Vec<(Scope, Body)>) -> Vec<u8> {
        self.seal_at(self.next, &self.prev, bodies).bytes
    }
    fn one(&mut self, scope: Scope, body: Body) -> Vec<u8> {
        self.packet(vec![(scope, body)])
    }
}

// ---- body builders -------------------------------------------------------------------------

fn event_json(n: u32, dedup: &str, title: &str, started: &str, duration: Option<i64>) -> Value {
    json!({"id": format!("01900000-0000-7000-8000-{n:012}"),
        "kind": if duration.is_some() { "span" } else { "instant" }, "type": "listen",
        "source": "lastfm", "device_id": A, "dedup_key": dedup, "title": title,
        "subtitle": "Sanatçı", "started_at": started, "duration_s": duration,
        "meta": {"artist": "Örnek Grup", "album": "Plak"}})
}
fn ev(n: u32, dedup: &str, title: &str, started: &str, duration: Option<i64>) -> Body {
    Body::EventPut(
        EventPut::from_value(&json!({"event": event_json(n, dedup, title, started, duration)}))
            .unwrap(),
    )
}
fn usage(hour: &str, kind: &str, rows: &[(&str, u64)]) -> Body {
    let rows: Vec<Value> = rows
        .iter()
        .map(|(n, s)| json!({"name": n, "seconds": s}))
        .collect();
    Body::UsageReplace(
        UsageReplace::from_value(
            &json!({"hour": hour, "kind": kind, "device_id": A, "rows": rows}),
        )
        .unwrap(),
    )
}
fn tombstone(target: Value, authorization: Option<(u64, &str)>) -> Body {
    let auth = authorization.map(|(r, c)| json!({"control_revision": r, "change_id": c}));
    Body::Tombstone(
        Tombstone::from_value(&json!({"target": target, "authorization": auth})).unwrap(),
    )
}
fn purge_body(
    source: &str,
    id: &str,
    from: Option<&str>,
    to: Option<&str>,
    epoch: u64,
    change: &str,
) -> Body {
    Body::Purge(Purge::from_value(&purge_json(source, id, from, to, epoch, change)).unwrap())
}
fn purge_json(
    source: &str,
    id: &str,
    from: Option<&str>,
    to: Option<&str>,
    epoch: u64,
    change: &str,
) -> Value {
    json!({"purge_id": id, "scope": {"source_id": source, "device_id": null, "from": from, "to": to},
        "new_data_epoch": epoch, "cutoff": [{"device_id": A, "last_seq": 10}],
        "authorization": {"control_revision": 2, "change_id": change}})
}
fn watch(id: &str, key: &str) -> Body {
    Body::SourceSnapshotPut(
        SourceSnapshotPut::from_value(&json!({"kind": "watchlist", "key": key, "generation": id,
            "payload": {"title": "Film", "type": "movie", "trakt_id": 1}}))
        .unwrap(),
    )
}
fn rename(name: &str) -> Body {
    Body::DeviceRename(kapi_sync::model::DeviceRename::from_value(&json!({"name": name})).unwrap())
}

fn task(id: &str, title: &str, parent: Option<(&str, &str)>, is_parent: bool) -> Value {
    json!({"title": title, "task_id": id, "project_id": null, "project_title": null,
        "parent_title": parent.map(|p| p.1), "parent_id": parent.map(|p| p.0), "is_parent": is_parent,
        "is_done": false, "is_current": false, "due_day": null, "time_estimate_ms": null})
}
fn day(id: &str, title: &str, day: &str, parent: Option<&str>) -> Value {
    json!({"title": title, "task_id": id, "project_id": null, "project_title": null,
        "parent_title": parent, "day": day, "spent_ms": 1000, "timezone": "UTC", "day_start_hour": 0})
}
fn item(kind: &str, key: &str, payload: Value) -> Value {
    json!({"kind": kind, "key": key, "payload": payload})
}

/// A full SP generation as `(begin, chunks)`; `items` are already ordered tasks then days.
struct Sp {
    begin: SnapshotBegin,
    chunks: Vec<SnapshotChunk>,
    commit: SnapshotCommit,
}
fn sp_generation(snapshot: &str, generation: u64, parts: Vec<Vec<Value>>) -> Sp {
    let (mut tasks, mut days, mut bytes, mut hasher) = (0, 0, 0u64, Sha256::new());
    let mut chunks = Vec::new();
    for (index, items) in parts.iter().enumerate() {
        for i in items {
            if i["kind"] == "task" {
                tasks += 1
            } else {
                days += 1
            }
        }
        let items_value = Value::Array(items.clone());
        let raw = cj(&items_value).unwrap();
        hasher.update(&raw);
        bytes += raw.len() as u64;
        let chunk = SnapshotChunk::from_value(&json!({"snapshot_id": snapshot,
            "generation": generation, "part_index": index, "items": items_value,
            "part_sha256": hex::encode(Sha256::digest(&raw))}))
        .unwrap();
        chunks.push(chunk);
    }
    let content = if parts.is_empty() {
        hex::encode(Sha256::digest(b""))
    } else {
        hex::encode(hasher.finalize())
    };
    let begin =
        SnapshotBegin::from_value(&json!({"snapshot_id": snapshot, "generation": generation,
        "task_count": tasks, "day_count": days, "part_count": parts.len(), "total_bytes": bytes,
        "content_sha256": content}))
        .unwrap();
    let commit = SnapshotCommit::from_value(&json!({"snapshot_id": snapshot,
        "generation": generation, "part_count": parts.len(), "content_sha256": content}))
    .unwrap();
    Sp {
        begin,
        chunks,
        commit,
    }
}
const SNAP1: &str = "a0000000-0000-4000-8000-000000000001";
const SNAP2: &str = "a0000000-0000-4000-8000-000000000002";
const SNAP3: &str = "a0000000-0000-4000-8000-000000000003";

fn sp_rows(rx: &Rx) -> Vec<String> {
    rx.node.text("SELECT kind || ':' || item_key || ':' || device_id FROM source_snapshots WHERE source = 'superproductivity' ORDER BY kind, item_key")
}
fn titles(rx: &Rx) -> Vec<String> {
    rx.node.text("SELECT title FROM events ORDER BY title")
}
const SPS: Scope = Some((SP, 1, 1));
const LFS: Scope = Some((LASTFM, 1, 1));
const AWS: Scope = Some((AW, 1, 1));
const TRS: Scope = Some((TRAKT, 1, 1));

fn first_generation() -> Sp {
    sp_generation(
        SNAP1,
        1,
        vec![vec![
            item("task", "c", task("c", "Alt", Some(("p", "Üst")), false)),
            item("task", "p", task("p", "Üst", None, true)),
            item(
                "workday",
                "c:2026-11-15",
                day("c", "Alt", "2026-11-15", Some("Üst")),
            ),
        ]],
    )
}

// ---- end to end: vault A -> 5.5 exporter -> importer -> vault B ------------------------

struct Produced {
    a: Node,
    packets: Vec<Vec<u8>>,
}
fn produce_a(max_records: u64) -> Produced {
    let clock = FakeClock::new();
    let a = Node::new(A);
    a.db.transaction(|c| {
        outbox::init_group(c, GROUP, "fp-1", Utc::now())?;
        c.execute("UPDATE sync_group SET control_revision = 1", [])?;
        for (id, provider) in [
            (AW, "activitywatch"),
            (SP, "superproductivity"),
            (LASTFM, "lastfm"),
            (TRAKT, "trakt"),
        ] {
            outbox::register_source(c, id, provider, Some(A), 1, 1)?;
        }
        Ok(())
    })
    .unwrap();
    let now = clock.now();
    let ingest = Ingest::with_clock(a.db.clone(), Arc::new(move || now));
    let events: Vec<_> = (1..=3)
        .map(|n| {
            kapi_model::Event::from_value(&event_json(
                n,
                &format!("lastfm:k-{n}"),
                &format!("Parça {n}"),
                "2026-11-17T09:00:00.000000Z",
                Some(30),
            ))
            .unwrap()
        })
        .collect();
    ingest.submit_events(&events).unwrap();
    // A later dedup update: the duration grows, the meta is replaced whole.
    let mut grown = events[0].clone();
    grown.duration_s = Some(95);
    ingest.submit_events(&[grown]).unwrap();
    let hour = "2026-11-18T08:00:00.000000Z";
    let usage_rows = |names: &[(&str, i64)]| -> Vec<kapi_model::UsageHour> {
        names
            .iter()
            .map(|(name, seconds)| {
                kapi_model::UsageHour::from_value(
                    &json!({"hour": hour, "kind": "app", "name": name,
                    "seconds": seconds, "device_id": A}),
                )
                .unwrap()
            })
            .collect()
    };
    ingest
        .upsert_usage(&usage_rows(&[("alacritty", 120), ("firefox", 3000)]))
        .unwrap();
    ingest
        .upsert_usage(&usage_rows(&[("firefox", 3100)]))
        .unwrap();
    let tasks = vec![
        task("p", "Üst", None, true),
        task("c", "Alt", Some(("p", "Üst")), false),
    ];
    let days = vec![day("c", "Alt", "2026-11-15", Some("Üst"))];
    assert!(ingest.replace_productivity(&tasks, &days).unwrap());
    ingest
        .put_snapshot(
            "trakt",
            "watchlist",
            "m1",
            &json!({"title": "Film", "type": "movie", "trakt_id": 1}),
            "g1",
        )
        .unwrap();
    ingest.finish_snapshots("trakt", "watchlist", "g1").unwrap();
    kapi_store::device::rename_device(&a.db, "Masaüstü").unwrap();
    let group = Key::from_slice(&GROUP_KEY).unwrap();
    let pkey = packet_key(&group).unwrap();
    let seed = Key::from_slice(&[0x11; 32]).unwrap();
    let exporter = Exporter::new(
        clock,
        ExportConfig {
            max_records,
            ..ExportConfig::default()
        },
    );
    exporter
        .produce_all(
            &a.db,
            &Keys {
                packet_key: &pkey,
                signing_seed: &seed,
            },
            true,
        )
        .unwrap();
    let packets =
        a.db.read(|c| {
            c.all(
                "SELECT packet FROM sync_packets ORDER BY first_seq",
                [],
                |r| r.get::<_, Vec<u8>>(0),
            )
        })
        .unwrap();
    Produced { a, packets }
}

fn data_dump(node: &Node) -> Vec<String> {
    let mut out = Vec::new();
    out.extend(node.text("SELECT id || '|' || dedup_key || '|' || title || '|' || duration_s || '|' || meta_json || '|' || device_id FROM events ORDER BY id"));
    out.extend(node.text("SELECT hour || '|' || kind || '|' || name_key || '|' || name || '|' || device_id || '|' || seconds FROM usage_hours ORDER BY 1"));
    out.extend(node.text("SELECT source || '|' || kind || '|' || item_key || '|' || payload_json || '|' || generation || '|' || device_id FROM source_snapshots ORDER BY 1"));
    out
}

#[test]
fn end_to_end_every_exported_record_type_imports_exactly_and_is_never_re_exported() {
    let made = produce_a(4);
    assert!(made.packets.len() >= 3);
    let rx = Rx::new();
    // B has sync enabled itself: whatever it imports must not enter its outbox.
    rx.node
        .db
        .transaction(|c| {
            outbox::init_group(c, GROUP, "fp-b", Utc::now())?;
            outbox::register_source(c, LASTFM, "lastfm", Some(B), 1, 1)?;
            Ok(())
        })
        .unwrap();
    let before_outbox = (rx.node.count("sync_outbox"), rx.node.count("sync_packets"));
    let mut last = 0;
    for packet in &made.packets {
        last = rx.applied(packet);
    }
    let total: i64 = made
        .a
        .db
        .query_row("SELECT MAX(last_seq) FROM sync_packets", [], |r| r.get(0))
        .unwrap();
    assert_eq!(last as i64, total);
    assert_eq!(data_dump(&rx.node), data_dump(&made.a));
    assert!(!data_dump(&rx.node).is_empty());
    // Imported snapshot rows carry the packet author, not this device.
    assert!(sp_rows(&rx).iter().all(|r| r.ends_with(A)));
    assert_eq!(
        rx.node
            .text("SELECT name FROM devices WHERE id = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'"),
        ["Masaüstü"]
    );
    // The grown duration won; the slice carries A's whole current content.
    assert_eq!(
        rx.node
            .text("SELECT CAST(duration_s AS TEXT) FROM events WHERE dedup_key = 'lastfm:k-1'"),
        ["95"]
    );
    assert_eq!(
        rx.node
            .text("SELECT name || CAST(seconds AS TEXT) FROM usage_hours ORDER BY name"),
        ["alacritty120", "firefox3100"]
    );
    assert_eq!(
        (rx.node.count("sync_outbox"), rx.node.count("sync_packets")),
        before_outbox
    );
    assert_eq!(
        rx.node
            .text("SELECT CAST(next_seq AS TEXT) FROM sync_group"),
        ["1"]
    );
    // Ledger, peer state and receipt agree; every op was recorded.
    let (seq, hash) = rx.peer(A).unwrap();
    assert_eq!(seq as i64, total);
    assert_eq!(rx.node.text("SELECT hash FROM sync_receipts"), [hash]);
    assert_eq!(rx.node.count("sync_operations"), total);
    assert_eq!(
        rx.node.count("sync_packet_ledger") as usize,
        made.packets.len()
    );
    // The whole stream again is a no-op (kayıp ACK / yeniden başlatma).
    let fingerprint = rx.node.fingerprint();
    for packet in &made.packets {
        assert!(matches!(rx.accept(packet).unwrap(), Outcome::Duplicate(_)));
    }
    assert_eq!(rx.node.fingerprint(), fingerprint);
}

#[test]
fn out_of_order_arrival_waits_as_gap_then_advances_by_itself() {
    let made = produce_a(3);
    let n = made.packets.len();
    assert!(n >= 4);
    let rx = Rx::new();
    // Last packet first, then the middle ones in reverse; the first one releases all.
    for (position, packet) in made.packets.iter().enumerate().skip(1).rev() {
        let outcome = rx.accept(packet).unwrap();
        assert_eq!(outcome, Outcome::Gap { expected: 1 }, "packet {position}");
    }
    assert_eq!(rx.node.count("sync_pending") as usize, n - 1);
    assert_eq!(rx.node.count("events") + rx.node.count("usage_hours"), 0);
    assert!(rx.peer(A).is_none());
    let Outcome::Applied(receipt) = rx.accept(&made.packets[0]).unwrap() else {
        panic!("beklenen Applied")
    };
    let total: i64 = made
        .a
        .db
        .query_row("SELECT MAX(last_seq) FROM sync_packets", [], |r| r.get(0))
        .unwrap();
    assert_eq!(receipt.applied_seq as i64, total);
    assert_eq!(rx.node.count("sync_pending"), 0);
    assert_eq!(data_dump(&rx.node), data_dump(&made.a));
}

#[test]
fn pending_quota_is_bounded_and_rejects_without_side_effects() {
    let made = produce_a(2);
    let mut rx = Rx::new();
    rx.importer = Importer::new(rx.clock.clone()).with_limits(ImportLimits {
        pending_per_author: 2,
        pending_bytes: 64 << 20,
        pending_total_bytes: 256 << 20,
    });
    assert!(matches!(
        rx.accept(&made.packets[3]).unwrap(),
        Outcome::Gap { .. }
    ));
    assert!(matches!(
        rx.accept(&made.packets[2]).unwrap(),
        Outcome::Gap { .. }
    ));
    let before = rx.node.fingerprint();
    assert_eq!(rx.code(&made.packets[1]), "QUOTA");
    assert_eq!(rx.node.fingerprint(), before);
    // Parking the same packet again is not a new entry.
    assert!(matches!(
        rx.accept(&made.packets[2]).unwrap(),
        Outcome::Gap { .. }
    ));
    assert_eq!(rx.node.count("sync_pending"), 2);
}

// ---- replay, tamper, impersonation, fork -----------------------------------------------------

const H1: &str = "2026-11-17T09:00:00.000000Z";

fn resign(bytes: &mut [u8], seed: &Key) {
    let n = bytes.len() - 64;
    let signature = kapi_crypto::sign(
        seed,
        &[b"kapi-packet-v1\0".as_slice(), &bytes[..n]].concat(),
    );
    bytes[n..].copy_from_slice(&signature);
}
fn prefix_len(bytes: &[u8]) -> usize {
    12 + u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize
}

#[test]
fn replay_is_a_no_op_and_repackaged_old_data_is_rejected() {
    let rx = Rx::new();
    let mut a = Author::a();
    let p1 = a.packet(vec![
        (LFS, ev(1, "lastfm:1", "Bir", H1, None)),
        (LFS, ev(2, "lastfm:2", "İki", H1, None)),
    ]);
    let p2 = a.one(LFS, ev(3, "lastfm:3", "Üç", H1, None));
    rx.applied(&p1);
    rx.applied(&p2);
    let fingerprint = rx.node.fingerprint();
    let (seq, hash) = rx.peer(A).unwrap();
    assert_eq!(seq, 3);
    // Same bytes again (lost ACK, restart, old folder restored): duplicate, same receipt.
    for packet in [&p1, &p2, &p1] {
        let Outcome::Duplicate(receipt) = rx.accept(packet).unwrap() else {
            panic!("beklenen Duplicate")
        };
        assert_eq!(
            (receipt.applied_seq, receipt.hash.as_str()),
            (3, hash.as_str())
        );
    }
    assert_eq!(rx.node.fingerprint(), fingerprint);
    // Old data repackaged under a new nonce/range: never accepted, the head never drops.
    let repackaged = a.seal_at(1, ZERO, vec![(LFS, ev(1, "lastfm:1", "Bir", H1, None))]);
    assert_eq!(rx.code(&repackaged.bytes), "REPLAY_OR_FORK");
    assert_eq!(rx.node.fingerprint(), fingerprint);
    assert_eq!(rx.peer(A).unwrap().0, 3);
}

#[test]
fn tamper_matrix_leaves_no_change_at_all() {
    let rx = Rx::new();
    let mut a = Author::a();
    let good = a.packet(vec![
        (LFS, ev(1, "lastfm:1", "Bir", H1, None)),
        (
            AWS,
            usage("2026-11-18T08:00:00.000000Z", "app", &[("firefox", 60)]),
        ),
    ]);
    let seed = Key::from_slice(&[0x11; 32]).unwrap();
    let before = rx.node.fingerprint();
    let at = prefix_len(&good);
    let flip = |pos: usize, fix: bool| {
        let mut bytes = good.clone();
        bytes[pos] ^= 0x01;
        if fix {
            resign(&mut bytes, &seed);
        }
        bytes
    };
    let header_pos = 12 + 10;
    let nonce_pos = at + 8 + 3;
    let cipher_pos = at + 8 + 24 + 5;
    let last = good.len() - 1;
    let cases: Vec<(&str, Vec<u8>, &[&str])> = vec![
        ("nonce", flip(nonce_pos, false), &["BAD_SIGNATURE"]),
        (
            "nonce + valid signature",
            flip(nonce_pos, true),
            &["TAMPERED"],
        ),
        ("ciphertext", flip(cipher_pos, false), &["BAD_SIGNATURE"]),
        (
            "ciphertext + valid signature",
            flip(cipher_pos, true),
            &["TAMPERED"],
        ),
        ("tag", flip(good.len() - 64 - 2, true), &["TAMPERED"]),
        ("signature", flip(last, false), &["BAD_SIGNATURE"]),
        (
            "header",
            flip(header_pos, false),
            &[
                "BAD_SIGNATURE",
                "SCHEMA",
                "HEADER_NOT_CANONICAL",
                "JSON_SYNTAX",
                "LENGTH",
            ],
        ),
        (
            "trailing byte",
            [good.clone(), vec![0u8]].concat(),
            &["LENGTH"],
        ),
        ("truncated", good[..good.len() - 1].to_vec(), &["LENGTH"]),
        ("magic", flip(2, false), &["BAD_MAGIC"]),
        ("not a packet", vec![0u8; 40], &["FRAME_SIZE"]),
    ];
    for (name, bytes, codes) in cases {
        let code = rx.code(&bytes);
        assert!(codes.contains(&code), "{name}: {code}");
        assert_eq!(rx.node.fingerprint(), before, "{name}");
    }
    // The untouched packet still applies afterwards.
    assert_eq!(rx.applied(&good), 2);
}

#[test]
fn impersonation_and_foreign_sources_are_rejected_without_a_trace() {
    let rx = Rx::new();
    let before = rx.node.fingerprint();
    // C (a real member) tries to write A's sources.
    let c = Author::new(C, 0x33);
    rx.trust.purge_auth(
        "e0000000-0000-4000-8000-000000000099",
        "d0000000-0000-4000-8000-000000000099",
        LASTFM,
        None,
        Some(H1),
        2,
    );
    let attempts: Vec<(Scope, Body)> = vec![
        (LFS, ev(1, "lastfm:1", "Sahte", H1, None)),
        (
            AWS,
            usage("2026-11-18T08:00:00.000000Z", "app", &[("x", 1)]),
        ),
        (TRS, watch("g1", "m1")),
        (
            LFS,
            purge_body(
                LASTFM,
                "d0000000-0000-4000-8000-000000000001",
                None,
                Some(H1),
                2,
                "e0000000-0000-4000-8000-000000000001",
            ),
        ),
        (
            LFS,
            tombstone(json!({"entity": "event", "dedup_key": "lastfm:1"}), None),
        ),
    ];
    for (scope, body) in attempts {
        let packet = c.attempt(vec![(scope, body)]);
        assert_eq!(rx.code(&packet), "NOT_AUTHORIZED");
        assert_eq!(rx.node.fingerprint(), before);
    }
    // A's own usage slice cannot be written for another device id either.
    let mut a = Author::a();
    let foreign = Body::UsageReplace(
        UsageReplace::from_value(
            &json!({"hour": "2026-11-18T08:00:00.000000Z", "kind": "app",
            "device_id": C, "rows": []}),
        )
        .unwrap(),
    );
    assert_eq!(rx.code(&a.attempt(vec![(AWS, foreign)])), "NOT_AUTHORIZED");
    // Wrong provider for the source id.
    let wrong = Body::EventPut(
        EventPut::from_value(&json!({"event": {
            "id": "01900000-0000-7000-8000-000000000009", "kind": "instant", "type": "watch",
            "source": "trakt", "device_id": A, "dedup_key": "trakt:9", "title": "Film",
            "subtitle": null, "started_at": H1, "duration_s": null,
            "meta": {"type": "movie", "trakt_id": 9}}}))
        .unwrap(),
    );
    assert_eq!(rx.code(&a.attempt(vec![(LFS, wrong)])), "NOT_AUTHORIZED");
    // C signs as A: the pinned key for A does not verify it.
    let mut fake = Author::new(A, 0x33);
    assert_eq!(
        rx.code(&fake.one(LFS, ev(1, "lastfm:1", "Sahte", H1, None))),
        "BAD_SIGNATURE"
    );
    // An unknown device: wait for the control chain, nothing is stored (nothing authenticated).
    let mut z = Author::new("dddddddd-dddd-4ddd-8ddd-dddddddddddd", 0x44);
    let packet = z.one(None, rename("Yabancı"));
    assert_eq!(rx.accept(&packet).unwrap(), Outcome::Waiting(Wait::Control));
    // Another group.
    let mut other = Author::a();
    other.group = "6e1d2c3b-4a59-4687-8f76-0123456789ab".into();
    assert_eq!(rx.code(&other.one(None, rename("X"))), "WRONG_GROUP");
    // Our own packet reflected back by a shared folder.
    rx.trust.device(B, 0x55);
    let mut me = Author::new(B, 0x55);
    assert_eq!(rx.code(&me.one(None, rename("Ben"))), "NOT_AUTHORIZED");
    assert_eq!(rx.node.fingerprint(), before);
    // A revoked device never applies again.
    rx.trust.revoke(A);
    assert_eq!(rx.code(&a.one(None, rename("A"))), "DEVICE_REVOKED");
    assert_eq!(rx.node.fingerprint(), before);
}

#[test]
fn fork_overlap_and_halting() {
    let rx = Rx::new();
    let mut a = Author::a();
    let p1 = a.packet(vec![
        (LFS, ev(1, "lastfm:1", "Bir", H1, None)),
        (LFS, ev(2, "lastfm:2", "İki", H1, None)),
    ]);
    rx.applied(&p1);
    let (_, head) = rx.peer(A).unwrap();
    // OVERLAP: first <= applied < last. Nothing is applied and the author is not halted.
    let overlap = a.seal_at(
        2,
        &head,
        vec![
            (LFS, ev(7, "lastfm:7", "Yedi", H1, None)),
            (LFS, ev(8, "lastfm:8", "Sekiz", H1, None)),
        ],
    );
    let before = rx.node.fingerprint();
    assert_eq!(rx.code(&overlap.bytes), "OVERLAP");
    assert_eq!(rx.node.fingerprint(), before);
    let p2 = a.one(LFS, ev(3, "lastfm:3", "Üç", H1, None));
    assert_eq!(rx.applied(&p2), 3);
    // Same range, different signed content: CHAIN_FORK. Which one is "right" is not
    // decided by file name or time; the author is stopped.
    let fork = a.seal_at(
        1,
        ZERO,
        vec![
            (LFS, ev(1, "lastfm:1", "Bir", H1, None)),
            (LFS, ev(2, "lastfm:2", "Değişik", H1, None)),
        ],
    );
    let before = rx.node.fingerprint();
    assert_eq!(rx.code(&fork.bytes), "CHAIN_FORK");
    let halted = rx.node.text("SELECT halted FROM sync_peer_state");
    assert_eq!(halted, ["CHAIN_FORK"]);
    let without_peer = |text: String| -> String {
        text.lines()
            .filter(|l| !l.starts_with("sync_peer_state"))
            .collect()
    };
    assert_eq!(without_peer(rx.node.fingerprint()), without_peer(before));
    // Even a perfectly valid next packet waits for the owner now, also after a restart.
    let p3 = a.one(LFS, ev(4, "lastfm:4", "Dört", H1, None));
    assert_eq!(rx.code(&p3), "AUTHOR_HALTED");
    let mut rx = rx;
    rx.node.reopen();
    assert_eq!(rx.code(&p3), "AUTHOR_HALTED");
    assert_eq!(rx.peer(A).unwrap().0, 3);
    // Other authors are unaffected.
    const LB: &str = "77777777-7777-4777-8777-777777777777";
    let mut c = Author::new(C, 0x33);
    rx.trust.source(LB, "listenbrainz", C);
    let mut lb_ev = event_json(9, "listenbrainz:1", "Bir", H1, None);
    lb_ev["source"] = json!("listenbrainz");
    lb_ev["device_id"] = json!(C);
    let lb_body = Body::EventPut(EventPut::from_value(&json!({"event": lb_ev})).unwrap());
    assert_eq!(rx.applied(&c.one(Some((LB, 1, 1)), lb_body)), 1);
}

#[test]
fn a_wrong_prev_hash_at_the_expected_position_is_a_fork() {
    let rx = Rx::new();
    let mut a = Author::a();
    rx.applied(&a.one(LFS, ev(1, "lastfm:1", "Bir", H1, None)));
    let wrong = a.seal_at(
        2,
        &"ab".repeat(32),
        vec![(LFS, ev(2, "lastfm:2", "İki", H1, None))],
    );
    assert_eq!(rx.code(&wrong.bytes), "CHAIN_FORK");
    assert_eq!(titles(&rx), ["Bir"]);
}

// ---- tombstone and purge ---------------------------------------------------------------------

#[test]
fn a_tombstone_that_arrives_first_is_never_resurrected() {
    let rx = Rx::new();
    let mut a = Author::a();
    let hour = "2026-11-18T08:00:00.000000Z";
    let p1 = a.packet(vec![
        (LFS, tombstone(json!({"entity": "event", "dedup_key": "lastfm:x"}), None)),
        (LFS, ev(1, "lastfm:x", "Silinen", H1, None)),
        (LFS, ev(2, "lastfm:y", "Kalan", H1, None)),
        (
            AWS,
            tombstone(json!({"entity": "usage", "device_id": A, "hour": hour, "kind": "app", "name_key": "gizli"}), None),
        ),
        (AWS, usage(hour, "app", &[("Açık", 20), ("Gizli", 10)])),
        (TRS, tombstone(json!({"entity": "snapshot", "kind": "watchlist", "key": "m1"}), None)),
        (TRS, watch("g1", "m1")),
        (TRS, watch("g1", "m2")),
    ]);
    assert_eq!(rx.applied(&p1), 8);
    assert_eq!(titles(&rx), ["Kalan"]);
    assert_eq!(rx.node.text("SELECT name FROM usage_hours"), ["Açık"]);
    assert_eq!(
        rx.node.text("SELECT item_key FROM source_snapshots"),
        ["m2"]
    );
    let results: Vec<String> = rx.operations().into_iter().map(|o| o.1).collect();
    assert_eq!(
        results,
        [
            "applied", "filtered", "applied", "applied", "applied", "applied", "filtered",
            "applied"
        ]
    );
    // Later, higher seq, newer content and a delete record: still gone.
    let p2 = a.packet(vec![
        (LFS, ev(3, "lastfm:x", "Silinen", H1, Some(500))),
        (TRS, watch("g2", "m1")),
        (
            TRS,
            Body::SourceSnapshotDelete(
                kapi_sync::model::SourceSnapshotDelete::from_value(
                    &json!({"kind": "watchlist", "key": "m2"}),
                )
                .unwrap(),
            ),
        ),
        (TRS, watch("g3", "m2")),
    ]);
    rx.applied(&p2);
    assert_eq!(titles(&rx), ["Kalan"]);
    assert_eq!(rx.node.count("source_snapshots"), 0);
    assert_eq!(rx.node.count("sync_tombstones"), 4);
}

#[test]
fn a_sp_task_tombstone_removes_the_task_and_its_days_from_later_generations() {
    let rx = Rx::new();
    let mut a = Author::a();
    let g = first_generation();
    rx.applied(&a.packet(vec![
        (SPS, Body::SnapshotBegin(g.begin.clone())),
        (SPS, Body::SnapshotChunk(g.chunks[0].clone())),
        (SPS, Body::SnapshotCommit(g.commit.clone())),
    ]));
    assert_eq!(sp_rows(&rx).len(), 3);
    rx.applied(&a.one(
        SPS,
        tombstone(json!({"entity": "sp_task", "task_id": "c"}), None),
    ));
    assert_eq!(sp_rows(&rx).len(), 1);
    // A new generation that still contains task c and its day.
    let g2 = sp_generation(
        SNAP2,
        2,
        first_generation()
            .chunks
            .iter()
            .map(|c| c.items.iter().map(|i| i.to_value()).collect())
            .collect(),
    );
    rx.applied(&a.packet(vec![
        (SPS, Body::SnapshotBegin(g2.begin.clone())),
        (SPS, Body::SnapshotChunk(g2.chunks[0].clone())),
        (SPS, Body::SnapshotCommit(g2.commit.clone())),
    ]));
    assert_eq!(sp_rows(&rx), [format!("task:p:{A}")]);
}

#[test]
fn a_foreign_tombstone_needs_the_root_signed_authorization() {
    let rx = Rx::new();
    let mut a = Author::a();
    rx.applied(&a.one(LFS, ev(1, "lastfm:1", "Bir", H1, None)));
    let mut c = Author::new(C, 0x33);
    let change = "f0000000-0000-4000-8000-000000000001";
    let target = json!({"entity": "event", "dedup_key": "lastfm:1"});
    // No authorization at all, and an ungranted one at the current revision.
    assert_eq!(
        rx.code(&c.attempt(vec![(LFS, tombstone(target.clone(), None))])),
        "NOT_AUTHORIZED"
    );
    assert_eq!(
        rx.code(&c.attempt(vec![(LFS, tombstone(target.clone(), Some((1, change))))])),
        "NOT_AUTHORIZED"
    );
    assert_eq!(titles(&rx), ["Bir"]);
    // The control revision that carries the answer has not arrived: wait, then drain.
    let later = "f0000000-0000-4000-8000-000000000002";
    let packet = c.one(LFS, tombstone(target.clone(), Some((2, later))));
    assert_eq!(rx.accept(&packet).unwrap(), Outcome::Waiting(Wait::Control));
    assert_eq!(rx.node.count("sync_pending"), 1);
    assert_eq!(titles(&rx), ["Bir"]);
    rx.trust
        .tombstone_auth(later, LASTFM, Target::from_value(&target).unwrap());
    assert_eq!(
        rx.importer
            .drain_pending(&rx.node.db, &rx.trust.stored())
            .unwrap(),
        1
    );
    assert!(titles(&rx).is_empty());
    assert_eq!(rx.node.count("sync_pending"), 0);
}

#[test]
fn purge_fence_blocks_old_epoch_records_and_the_re_collected_period() {
    let rx = Rx::new();
    let mut a = Author::a();
    let cut = "2026-11-12T00:00:00.000000Z";
    let id = "d0000000-0000-4000-8000-000000000001";
    let change = "e0000000-0000-4000-8000-000000000001";
    rx.applied(&a.packet(vec![
        (
            LFS,
            ev(1, "lastfm:old", "Eski", "2026-11-05T09:00:00.000000Z", None),
        ),
        (
            LFS,
            ev(2, "lastfm:new", "Yeni", "2026-11-16T09:00:00.000000Z", None),
        ),
    ]));
    assert_eq!(titles(&rx), ["Eski", "Yeni"]);
    // The purge record belongs to the new epoch: it needs the control revision first.
    let purge = a.one(
        Some((LASTFM, 1, 2)),
        purge_body(LASTFM, id, None, Some(cut), 2, change),
    );
    assert_eq!(rx.accept(&purge).unwrap(), Outcome::Waiting(Wait::Control));
    rx.trust.purge_auth(change, id, LASTFM, None, Some(cut), 2);
    assert_eq!(
        rx.importer
            .drain_pending(&rx.node.db, &rx.trust.stored())
            .unwrap(),
        1
    );
    // Matching rows gone (and remembered), the rest kept.
    assert_eq!(titles(&rx), ["Yeni"]);
    assert_eq!(rx.node.count("sync_purge_fences"), 1);
    let old = LFS;
    let new = Some((LASTFM, 1, 2));
    rx.applied(&a.packet(vec![
        // Old epoch, inside the scope: filtered for good, whatever the cutoff vector says.
        (
            old,
            ev(
                3,
                "lastfm:late",
                "Gecikmiş",
                "2026-11-06T09:00:00.000000Z",
                None,
            ),
        ),
        // The deleted event comes back with its old id/dedup: tombstone + fence.
        (
            old,
            ev(1, "lastfm:old", "Eski", "2026-11-05T09:00:00.000000Z", None),
        ),
        // Old epoch but outside the scope: normal rules, not dropped for being behind.
        (
            old,
            ev(
                4,
                "lastfm:outside",
                "Dışında",
                "2026-11-17T09:00:00.000000Z",
                None,
            ),
        ),
        // New epoch, but the same old period collected again: also refused.
        (
            new,
            ev(
                5,
                "lastfm:again",
                "Tekrar",
                "2026-11-10T09:00:00.000000Z",
                None,
            ),
        ),
        (
            new,
            ev(
                6,
                "lastfm:fresh",
                "Taze",
                "2026-11-18T08:00:00.000000Z",
                None,
            ),
        ),
    ]));
    assert_eq!(titles(&rx), ["Dışında", "Taze", "Yeni"]);
    let results: Vec<String> = rx.operations().into_iter().skip(3).map(|o| o.1).collect();
    assert_eq!(
        results,
        ["filtered", "filtered", "applied", "filtered", "applied"]
    );
    // The same purge again is a no-op; the same id with other content is a conflict.
    let again = a.one(
        Some((LASTFM, 1, 2)),
        purge_body(LASTFM, id, None, Some(cut), 2, change),
    );
    rx.applied(&again);
    let changed = a.attempt(vec![(
        Some((LASTFM, 1, 2)),
        purge_body(
            LASTFM,
            id,
            None,
            Some("2026-11-13T00:00:00.000000Z"),
            2,
            change,
        ),
    )]);
    let conflict_trust = TestTrust::new();
    conflict_trust.purge_auth(
        change,
        id,
        LASTFM,
        None,
        Some("2026-11-13T00:00:00.000000Z"),
        2,
    );
    assert_eq!(
        rx.importer
            .accept(&rx.node.db, &conflict_trust.stored(), &changed)
            .unwrap_err()
            .code(),
        "PURGE_CONFLICT"
    );
    assert_eq!(rx.node.count("sync_purge_fences"), 1);
}

#[test]
fn a_control_purge_deletes_before_the_data_stream_catches_up() {
    let rx = Rx::new();
    let mut a = Author::a();
    let cut = "2026-11-12T00:00:00.000000Z";
    let id = "d0000000-0000-4000-8000-000000000002";
    let change = "e0000000-0000-4000-8000-000000000002";
    rx.applied(&a.packet(vec![(
        LFS,
        ev(1, "lastfm:old", "Eski", "2026-11-05T09:00:00.000000Z", None),
    )]));
    // A gap: the stream is behind, but control already has the purge.
    let skipped = a.one(LFS, ev(2, "lastfm:skip", "Atlanan", H1, None));
    let purge_packet = a.one(
        Some((LASTFM, 1, 2)),
        purge_body(LASTFM, id, None, Some(cut), 2, change),
    );
    assert!(matches!(
        rx.accept(&purge_packet).unwrap(),
        Outcome::Gap { expected: 2 }
    ));
    rx.trust.purge_auth(change, id, LASTFM, None, Some(cut), 2);
    let purge = Purge::from_value(&purge_json(LASTFM, id, None, Some(cut), 2, change)).unwrap();
    let trust = rx.trust.stored();
    rx.importer
        .apply_control_purge(&rx.node.db, &trust, &purge)
        .unwrap();
    assert!(titles(&rx).is_empty());
    assert_eq!(
        rx.node
            .text("SELECT COALESCE(author, 'control') FROM sync_purge_fences"),
        ["control"]
    );
    // The sequence gap closes later; the purge record is then a no-op.
    assert_eq!(rx.applied(&skipped), 3);
    assert_eq!(rx.node.count("sync_purge_fences"), 1);
    assert_eq!(titles(&rx), ["Atlanan"]);
    // An unauthorized control purge does nothing.
    let other = Purge::from_value(&purge_json(
        LASTFM,
        "d0000000-0000-4000-8000-000000000003",
        None,
        None,
        3,
        "e0000000-0000-4000-8000-000000000009",
    ))
    .unwrap();
    assert!(rx
        .importer
        .apply_control_purge(&rx.node.db, &trust, &other)
        .is_err());
    assert_eq!(rx.node.count("sync_purge_fences"), 1);
}

#[test]
fn an_aw_purge_fences_whole_hours_and_the_replace_after_it_is_filtered() {
    let rx = Rx::new();
    let mut a = Author::a();
    let (h_old, h_new) = ("2026-11-10T08:00:00.000000Z", "2026-11-17T08:00:00.000000Z");
    rx.applied(&a.one(AWS, usage(h_old, "app", &[("firefox", 60)])));
    let id = "d0000000-0000-4000-8000-000000000004";
    let change = "e0000000-0000-4000-8000-000000000004";
    rx.trust
        .purge_auth(change, id, AW, None, Some("2026-11-12T00:00:00.000000Z"), 2);
    rx.applied(&a.one(
        Some((AW, 1, 2)),
        purge_body(AW, id, None, Some("2026-11-12T00:00:00.000000Z"), 2, change),
    ));
    assert_eq!(rx.node.count("usage_hours"), 0);
    rx.applied(&a.packet(vec![
        (Some((AW, 1, 2)), usage(h_old, "app", &[("firefox", 99)])),
        (Some((AW, 1, 2)), usage(h_new, "app", &[("firefox", 5)])),
    ]));
    assert_eq!(rx.node.text("SELECT hour FROM usage_hours"), [h_new]);
}

// ---- event / usage details -------------------------------------------------------------------

#[test]
fn event_dedup_alias_duration_growth_and_conflicts() {
    let rx = Rx::new();
    let mut a = Author::a();
    rx.applied(&a.one(LFS, ev(1, "lastfm:1", "Bir", H1, Some(30))));
    // Same dedup under another id: the first id stays canonical, the new one is an alias;
    // the duration only grows, the meta is replaced whole.
    let mut changed = event_json(2, "lastfm:1", "Bir", H1, Some(90));
    changed["meta"] = json!({"artist": "Başka"});
    rx.applied(&a.one(
        LFS,
        Body::EventPut(EventPut::from_value(&json!({"event": changed})).unwrap()),
    ));
    assert_eq!(rx.node.count("events"), 1);
    assert_eq!(
        rx.node
            .text("SELECT id || ' ' || CAST(duration_s AS TEXT) || ' ' || meta_json FROM events"),
        ["01900000-0000-7000-8000-000000000001 90 {\"artist\":\"Başka\"}"]
    );
    assert_eq!(
        rx.node
            .text("SELECT alias_id || ' ' || canonical_id FROM sync_event_aliases"),
        ["01900000-0000-7000-8000-000000000002 01900000-0000-7000-8000-000000000001"]
    );
    let mut shorter = event_json(1, "lastfm:1", "Bir", H1, Some(10));
    shorter["meta"] = json!({"artist": "Başka"});
    rx.applied(&a.one(
        LFS,
        Body::EventPut(EventPut::from_value(&json!({"event": shorter})).unwrap()),
    ));
    assert_eq!(
        rx.node.text("SELECT CAST(duration_s AS TEXT) FROM events"),
        ["90"]
    );
    // An immutable field (title) differs: EVENT_CONFLICT and the whole packet rolls back.
    let before = rx.node.fingerprint();
    let conflict = a.attempt(vec![
        (LFS, ev(9, "lastfm:fresh", "Yeni", H1, None)),
        (LFS, ev(1, "lastfm:1", "Başka başlık", H1, Some(90))),
    ]);
    assert_eq!(rx.code(&conflict), "EVENT_CONFLICT");
    assert_eq!(rx.node.fingerprint(), before);
    // An id owned by another dedup key is a conflict too.
    let clash = a.attempt(vec![(LFS, ev(1, "lastfm:other", "Öteki", H1, None))]);
    assert_eq!(rx.code(&clash), "EVENT_CONFLICT");
    assert_eq!(rx.node.fingerprint(), before);
}

#[test]
fn usage_replace_swaps_exactly_one_slice() {
    let rx = Rx::new();
    let mut a = Author::a();
    let hour = "2026-11-18T08:00:00.000000Z";
    let other_hour = "2026-11-18T07:00:00.000000Z";
    rx.applied(&a.packet(vec![
        (AWS, usage(hour, "app", &[("a", 100), ("b", 200)])),
        (AWS, usage(hour, "domain", &[("x.example", 10)])),
        (AWS, usage(other_hour, "app", &[("z", 5)])),
    ]));
    rx.applied(&a.one(AWS, usage(hour, "app", &[("b", 50)])));
    let rows = || {
        rx.node.text(
            "SELECT hour || kind || name || CAST(seconds AS TEXT) FROM usage_hours ORDER BY 1",
        )
    };
    assert_eq!(
        rows(),
        [
            format!("{other_hour}appz5"),
            format!("{hour}appb50"),
            format!("{hour}domainx.example10")
        ]
    );
    // An empty replace clears just that slice.
    rx.applied(&a.one(AWS, usage(hour, "app", &[])));
    assert_eq!(rows().len(), 2);
}

#[test]
fn a_repeated_op_id_is_a_no_op_with_the_same_content_and_a_conflict_otherwise() {
    let rx = Rx::new();
    let a = Author::a();
    let first = rec(1, LFS, ev(1, "lastfm:1", "Bir", H1, None));
    let mut same = rec(2, LFS, ev(1, "lastfm:1", "Bir", H1, None));
    same.op_id = first.op_id.clone();
    let sealed1 = a.seal_records(std::slice::from_ref(&first), ZERO);
    rx.applied(&sealed1.bytes);
    let sealed2 = a.seal_records(std::slice::from_ref(&same), &sealed1.packet_sha256);
    rx.applied(&sealed2.bytes);
    assert_eq!(rx.node.count("sync_operations"), 1);
    let mut different = rec(3, LFS, ev(2, "lastfm:2", "İki", H1, None));
    different.op_id = first.op_id.clone();
    let sealed3 = a.seal_records(std::slice::from_ref(&different), &sealed2.packet_sha256);
    assert_eq!(rx.code(&sealed3.bytes), "OP_CONFLICT");
    assert_eq!(titles(&rx), ["Bir"]);
}

// ---- receiver rules --------------------------------------------------------------------------

#[test]
fn receiver_store_rules_and_pause_filter_without_keeping_raw_content() {
    let rx = Rx::new();
    let ingest = rx.ingest();
    ingest.add_store_rule("title", "gizli").unwrap();
    ingest.add_store_rule("app", "secretapp").unwrap();
    let mut a = Author::a();
    let hour = "2026-11-18T08:00:00.000000Z";
    let packet = a.packet(vec![
        (LFS, ev(1, "lastfm:1", "Normal", H1, None)),
        (LFS, ev(2, "lastfm:2", "Gizli Şarkı", H1, None)),
        (
            AWS,
            usage(hour, "app", &[("Firefox", 20), ("SecretApp", 10)]),
        ),
        (AWS, usage(hour, "domain", &[("a.example", 1)])),
        (
            TRS,
            Body::SourceSnapshotPut(
                SourceSnapshotPut::from_value(
                    &json!({"kind": "watchlist", "key": "m1", "generation": "g1",
                "payload": {"title": "Gizli Film", "type": "movie", "trakt_id": 1}}),
                )
                .unwrap(),
            ),
        ),
        // Too far in the future (24 h rule).
        (
            LFS,
            ev(
                3,
                "lastfm:3",
                "Gelecek",
                "2026-11-25T09:00:00.000000Z",
                None,
            ),
        ),
    ]);
    rx.applied(&packet);
    assert_eq!(titles(&rx), ["Normal"]);
    assert_eq!(
        rx.node.text("SELECT name FROM usage_hours ORDER BY name"),
        ["Firefox", "a.example"]
    );
    assert_eq!(rx.node.count("source_snapshots"), 0);
    let results: Vec<String> = rx.operations().into_iter().map(|o| o.1).collect();
    assert_eq!(
        results,
        ["applied", "filtered", "applied", "applied", "filtered", "filtered"]
    );
    // Dropped content is nowhere in the vault (only its hash in the op ledger, none kept).
    let dump = rx.node.fingerprint();
    for needle in ["Şarkı", "Gelecek", "Gizli Film", "lastfm:2", "lastfm:3"] {
        assert!(!dump.contains(needle), "{needle}");
    }
    // Active pause: new personal data is consumed as filtered, never stored.
    ingest.pause(None).unwrap();
    let paused = a.packet(vec![
        (LFS, ev(4, "lastfm:4", "Duraklı", H1, None)),
        (
            AWS,
            usage("2026-11-18T06:00:00.000000Z", "app", &[("Firefox", 20)]),
        ),
    ]);
    rx.applied(&paused);
    assert_eq!(titles(&rx), ["Normal"]);
    ingest.resume().unwrap();
    // Resuming and replaying the same bytes does not bring it back; a new revision does.
    assert!(matches!(rx.accept(&paused).unwrap(), Outcome::Duplicate(_)));
    assert_eq!(titles(&rx), ["Normal"]);
    rx.applied(&a.one(LFS, ev(5, "lastfm:5", "Sonra", H1, None)));
    assert_eq!(titles(&rx), ["Normal", "Sonra"]);
}

// ---- SP snapshots ------------------------------------------------------------------------------

fn items_of(chunks: &[SnapshotChunk]) -> Vec<Vec<Value>> {
    chunks
        .iter()
        .map(|c| c.items.iter().map(SnapshotItem::to_value).collect())
        .collect()
}
fn second_generation() -> Sp {
    sp_generation(
        SNAP2,
        2,
        vec![
            vec![
                item("task", "c", task("c", "Alt iki", Some(("p", "Üst")), false)),
                item("task", "p", task("p", "Üst", None, true)),
            ],
            vec![item(
                "workday",
                "c:2026-11-15",
                day("c", "Alt iki", "2026-11-15", Some("Üst")),
            )],
        ],
    )
}
fn first_visible(rx: &Rx, a: &mut Author) {
    let g = first_generation();
    rx.applied(&a.packet(vec![
        (SPS, Body::SnapshotBegin(g.begin)),
        (SPS, Body::SnapshotChunk(g.chunks[0].clone())),
        (SPS, Body::SnapshotCommit(g.commit)),
    ]));
}
fn sp_titles(rx: &Rx) -> Vec<String> {
    rx.node.text("SELECT json_extract(payload_json, '$.title') FROM source_snapshots WHERE source = 'superproductivity' ORDER BY kind, item_key")
}
fn stage_state(rx: &Rx) -> Vec<String> {
    rx.node.text(
        "SELECT CAST(generation AS TEXT) || status FROM sync_snapshot_stage ORDER BY generation",
    )
}

#[test]
fn sp_part_loss_duplicate_and_wrong_hash_keep_the_old_generation_visible() {
    let rx = Rx::new();
    let mut a = Author::a();
    first_visible(&rx, &mut a);
    assert_eq!(sp_titles(&rx), ["Alt", "Üst", "Alt"]);
    assert_eq!(
        rx.node
            .text("SELECT CAST(generation AS TEXT) FROM sync_snapshot_heads"),
        ["1"]
    );
    let g2 = second_generation();
    rx.applied(&a.one(SPS, Body::SnapshotBegin(g2.begin.clone())));
    rx.applied(&a.one(SPS, Body::SnapshotChunk(g2.chunks[0].clone())));
    assert_eq!(stage_state(&rx), ["1committed", "2staging"]);
    assert_eq!(rx.node.count("sync_snapshot_parts"), 1);
    // Part 1 never arrived: a duplicate of part 0 plus the commit. Rejected as a whole,
    // the staged part stays, the visible rows do not move.
    let missing = a.attempt(vec![
        (SPS, Body::SnapshotChunk(g2.chunks[0].clone())),
        (SPS, Body::SnapshotCommit(g2.commit.clone())),
    ]);
    let before = rx.node.fingerprint();
    assert_eq!(rx.code(&missing), "SNAPSHOT");
    assert_eq!(rx.node.fingerprint(), before);
    assert_eq!(sp_titles(&rx), ["Alt", "Üst", "Alt"]);
    // Same index, different content: SNAPSHOT_CONFLICT.
    let other = sp_generation(
        SNAP2,
        2,
        vec![vec![
            item("task", "c", task("c", "Başka", Some(("p", "Üst")), false)),
            item("task", "p", task("p", "Üst", None, true)),
        ]],
    );
    let conflict = a.attempt(vec![(SPS, Body::SnapshotChunk(other.chunks[0].clone()))]);
    assert_eq!(rx.code(&conflict), "SNAPSHOT_CONFLICT");
    assert_eq!(rx.node.fingerprint(), before);
    // A commit whose content hash does not match the staged parts.
    let mut wrong = g2.commit.clone();
    wrong.content_sha256 = "ab".repeat(32);
    let bad_commit = a.attempt(vec![
        (SPS, Body::SnapshotChunk(g2.chunks[1].clone())),
        (SPS, Body::SnapshotCommit(wrong)),
    ]);
    assert_eq!(rx.code(&bad_commit), "SNAPSHOT");
    assert_eq!(rx.node.fingerprint(), before);
    // The author rewrites the failed packet (it was never applied): all parts, then the
    // commit. Task and day change in one step.
    rx.applied(&a.packet(vec![
        (SPS, Body::SnapshotChunk(g2.chunks[1].clone())),
        (SPS, Body::SnapshotCommit(g2.commit.clone())),
    ]));
    assert_eq!(sp_titles(&rx), ["Alt iki", "Üst", "Alt iki"]);
    assert_eq!(
        rx.node
            .text("SELECT CAST(generation AS TEXT) FROM sync_snapshot_heads"),
        ["2"]
    );
    assert_eq!(stage_state(&rx), ["1committed", "2committed"]);
    assert_eq!(rx.node.count("sync_snapshot_parts"), 0);
    assert!(sp_rows(&rx).iter().all(|r| r.ends_with(A)));
    // A late old generation (begin, chunk, commit) is a no-op.
    let old = first_generation();
    rx.applied(&a.packet(vec![(
        SPS,
        Body::SnapshotBegin(SnapshotBegin {
            snapshot_id: SNAP3.into(),
            generation: 1,
            ..old.begin.clone()
        }),
    )]));
    assert_eq!(sp_titles(&rx), ["Alt iki", "Üst", "Alt iki"]);
}

#[test]
fn sp_newer_begin_supersedes_staging_and_abort_clears_it() {
    let rx = Rx::new();
    let mut a = Author::a();
    let g2 = second_generation();
    rx.applied(&a.packet(vec![
        (SPS, Body::SnapshotBegin(g2.begin.clone())),
        (SPS, Body::SnapshotChunk(g2.chunks[0].clone())),
    ]));
    assert_eq!(rx.node.count("sync_snapshot_parts"), 1);
    let g3 = sp_generation(SNAP3, 3, items_of(&g2.chunks));
    rx.applied(&a.one(SPS, Body::SnapshotBegin(g3.begin.clone())));
    assert_eq!(stage_state(&rx), ["2superseded", "3staging"]);
    assert_eq!(rx.node.count("sync_snapshot_parts"), 0);
    // Chunks and commit of the superseded stream are no-ops.
    rx.applied(&a.packet(vec![
        (SPS, Body::SnapshotChunk(g2.chunks[1].clone())),
        (SPS, Body::SnapshotCommit(g2.commit.clone())),
    ]));
    assert_eq!(sp_titles(&rx).len(), 0);
    // Abort drops the staging of g3.
    rx.applied(&a.packet(vec![
            (SPS, Body::SnapshotChunk(g3.chunks[0].clone())),
            (
                SPS,
                Body::SnapshotAbort(
                    SnapshotAbort::from_value(
                        &json!({"snapshot_id": SNAP3, "generation": 3, "reason": "superseded"}),
                    )
                    .unwrap(),
                ),
            ),
        ]));
    assert_eq!(stage_state(&rx), ["2superseded", "3aborted"]);
    assert_eq!(rx.node.count("sync_snapshot_parts"), 0);
    // An empty snapshot is a complete, empty visible generation.
    let empty = sp_generation("a0000000-0000-4000-8000-000000000009", 4, vec![]);
    rx.applied(&a.packet(vec![
        (SPS, Body::SnapshotBegin(empty.begin)),
        (SPS, Body::SnapshotCommit(empty.commit)),
    ]));
    assert_eq!(rx.node.count("source_snapshots"), 0);
    assert_eq!(
        rx.node
            .text("SELECT CAST(generation AS TEXT) FROM sync_snapshot_heads"),
        ["4"]
    );
}

#[test]
fn sp_receiver_pause_discards_the_stream_and_the_rule_filters_at_commit() {
    let rx = Rx::new();
    let mut a = Author::a();
    first_visible(&rx, &mut a);
    let ingest = rx.ingest();
    let g2 = second_generation();
    rx.applied(&a.packet(vec![
        (SPS, Body::SnapshotBegin(g2.begin.clone())),
        (SPS, Body::SnapshotChunk(g2.chunks[0].clone())),
    ]));
    // Pausing (which deletes SP days, as locally) discards the half-staged generation at
    // its next record; the rest of the stream is consumed but never visible.
    ingest.pause(None).unwrap();
    let rows_during_pause = sp_rows(&rx);
    rx.applied(&a.packet(vec![
        (SPS, Body::SnapshotChunk(g2.chunks[1].clone())),
        (SPS, Body::SnapshotCommit(g2.commit.clone())),
    ]));
    assert_eq!(stage_state(&rx), ["1committed", "2policy_discarded"]);
    assert_eq!(rx.node.count("sync_snapshot_parts"), 0);
    assert_eq!(sp_rows(&rx), rows_during_pause);
    ingest.resume().unwrap();
    // Next generation with a never-store rule on the parent: parent, child and days go.
    ingest.add_store_rule("title", "üst").unwrap();
    let g3 = sp_generation(SNAP3, 3, items_of(&g2.chunks));
    rx.applied(&a.packet(vec![
        (SPS, Body::SnapshotBegin(g3.begin.clone())),
        (SPS, Body::SnapshotChunk(g3.chunks[0].clone())),
        (SPS, Body::SnapshotChunk(g3.chunks[1].clone())),
        (SPS, Body::SnapshotCommit(g3.commit.clone())),
    ]));
    assert_eq!(rx.node.count("source_snapshots"), 0);
    assert_eq!(
        rx.node
            .text("SELECT CAST(generation AS TEXT) FROM sync_snapshot_heads"),
        ["3"]
    );
}

#[test]
fn crash_points_e_and_f_stage_head_swap_and_commit_ack() {
    let mut rx = Rx::new();
    let mut a = Author::a();
    first_visible(&rx, &mut a);
    let g2 = second_generation();
    // (e) chunk staged and committed in its own packets, the process restarts.
    rx.applied(&a.one(SPS, Body::SnapshotBegin(g2.begin.clone())));
    rx.applied(&a.packet(vec![
        (SPS, Body::SnapshotChunk(g2.chunks[0].clone())),
        (SPS, Body::SnapshotChunk(g2.chunks[1].clone())),
    ]));
    rx.node.reopen();
    assert_eq!(stage_state(&rx), ["1committed", "2staging"]);
    assert_eq!(rx.node.count("sync_snapshot_parts"), 2);
    assert_eq!(sp_titles(&rx), ["Alt", "Üst", "Alt"]);
    // The commit packet dies after the head swap and the row replacement but before the
    // peer state is written (and, second time, right before COMMIT).
    let commit = a.attempt(vec![(SPS, Body::SnapshotCommit(g2.commit.clone()))]);
    for point in [ImportPoint::AfterRecords, ImportPoint::BeforeCommit] {
        let armed = Arc::new(AtomicBool::new(true));
        let flag = armed.clone();
        rx.importer = Importer::new(rx.clock.clone()).with_probe(Arc::new(move |p| {
            p == point && flag.swap(false, Ordering::SeqCst)
        }));
        let before = rx.node.fingerprint();
        assert_eq!(rx.code(&commit), "SYNC_IMPORT_INJECTED");
        assert_eq!(rx.node.fingerprint(), before, "{point:?}");
        rx.node.reopen();
        assert_eq!(rx.node.fingerprint(), before, "{point:?} after restart");
        assert_eq!(sp_titles(&rx), ["Alt", "Üst", "Alt"]);
        assert_eq!(stage_state(&rx), ["1committed", "2staging"]);
        assert_eq!(rx.peer(A).unwrap().0, 6);
    }
    // Retry after the restarts: the head swaps, the staging is cleaned, in one commit.
    rx.importer = Importer::new(rx.clock.clone());
    let Outcome::Applied(receipt) = rx.accept(&commit).unwrap() else {
        panic!("beklenen Applied")
    };
    assert_eq!(sp_titles(&rx), ["Alt iki", "Üst", "Alt iki"]);
    assert_eq!(stage_state(&rx), ["1committed", "2committed"]);
    assert_eq!(rx.node.count("sync_snapshot_parts"), 0);
    assert_eq!(
        rx.node
            .text("SELECT CAST(generation AS TEXT) FROM sync_snapshot_heads"),
        ["2"]
    );
    // (f) the process dies after the commit, before the ACK left: the result is lost, the
    // vault already holds everything; the same bytes give the same receipt, no new effect.
    let after = rx.node.fingerprint();
    rx.node.reopen();
    assert_eq!(rx.node.fingerprint(), after);
    let Outcome::Duplicate(again) = rx.accept(&commit).unwrap() else {
        panic!("beklenen Duplicate")
    };
    assert_eq!(again, receipt);
    assert_eq!(rx.node.fingerprint(), after);
    assert_eq!(Importer::receipt(&rx.node.db, A).unwrap().unwrap(), receipt);
}

// ---- waiting packets -------------------------------------------------------------------------

fn handmade(a: &Author, first: u64, prev: &str, minor: u64, lines: &[Value]) -> Vec<u8> {
    let mut plaintext = Vec::new();
    for line in lines {
        plaintext.extend(cj(line).unwrap());
        plaintext.push(b'\n');
    }
    let header = json!({"protocol_major": 1, "protocol_minor": minor, "group_id": GROUP,
        "device_id": a.id, "control_revision": 1, "key_epoch": 1, "first_seq": first,
        "last_seq": first + lines.len() as u64 - 1, "record_count": lines.len(),
        "created_at": NOW, "prev_packet_sha256": prev, "compression": "none",
        "plaintext_bytes": plaintext.len()});
    let header_bytes = cj(&header).unwrap();
    let mut frame = b"KAPISYN\x01".to_vec();
    frame.extend((header_bytes.len() as u32).to_be_bytes());
    frame.extend(&header_bytes);
    let aad = frame.clone();
    let key = packet_key(&Key::from_slice(&GROUP_KEY).unwrap()).unwrap();
    frame.extend(kapi_crypto::seal_segment(&key, &plaintext, &aad).unwrap());
    frame.extend([0u8; 64]);
    resign(&mut frame, &a.seed);
    frame
}
fn line(seq: u64, kind: &str, version: u64) -> Value {
    json!({"type": kind, "version": version, "seq": seq, "op_id": op(), "source_id": null,
        "owner_generation": null, "data_epoch": null, "body": {}})
}

#[test]
fn unknown_types_versions_and_protocols_wait_without_advancing() {
    let rx = Rx::new();
    let mut a = Author::a();
    // A valid record followed by an unknown type: the whole packet waits.
    let unknown = handmade(
        &a,
        1,
        ZERO,
        0,
        &[line(1, "redacted", 1), line(2, "future.thing", 1)],
    );
    let before = rx.node.count("sync_operations");
    assert_eq!(
        rx.accept(&unknown).unwrap(),
        Outcome::Waiting(Wait::Upgrade)
    );
    assert_eq!(rx.node.count("sync_operations"), before);
    assert!(rx.peer(A).is_none());
    assert_eq!(
        rx.node.text("SELECT dependency FROM sync_pending"),
        ["upgrade"]
    );
    // A newer record version, a newer minor protocol, and later packets: nothing skips it.
    let version = handmade(&a, 1, ZERO, 0, &[line(1, "redacted", 2)]);
    assert_eq!(
        rx.accept(&version).unwrap(),
        Outcome::Waiting(Wait::Upgrade)
    );
    let minor = handmade(&a, 1, ZERO, 1, &[line(1, "redacted", 1)]);
    assert_eq!(rx.accept(&minor).unwrap(), Outcome::Waiting(Wait::Upgrade));
    assert_eq!(
        rx.node.count("sync_pending"),
        2,
        "an unverified-format header is never stored"
    );
    let pending_before = rx.node.count("sync_pending");
    let _ = a.one(None, rename("Önce"));
    let next = handmade(&a, 3, &"ab".repeat(32), 0, &[line(3, "redacted", 1)]);
    assert_eq!(rx.accept(&next).unwrap(), Outcome::Gap { expected: 1 });
    assert_eq!(rx.node.count("sync_pending"), pending_before + 1);
    assert!(rx.peer(A).is_none());
    assert_eq!(
        rx.importer
            .drain_pending(&rx.node.db, &rx.trust.stored())
            .unwrap(),
        0
    );
}

#[test]
fn newer_control_revision_unknown_generation_or_epoch_and_missing_key_wait_then_drain() {
    let rx = Rx::new();
    let mut a = Author::a();
    a.revision = 2;
    let p1 = a.one(None, rename("Yeni revizyon"));
    assert_eq!(rx.accept(&p1).unwrap(), Outcome::Waiting(Wait::Control));
    assert_eq!(
        rx.node.text("SELECT dependency FROM sync_pending"),
        ["control"]
    );
    // Unknown source generation: also control (this is A's second packet, behind p1).
    let mut b = Author::a();
    b.next = 2;
    b.prev = a.prev.clone();
    let p_gen = b.one(Some((LASTFM, 2, 1)), ev(1, "lastfm:1", "Bir", H1, None));
    assert!(matches!(
        rx.accept(&p_gen).unwrap(),
        Outcome::Gap { expected: 1 }
    ));
    // Missing epoch key.
    let mut c = Author::new(C, 0x33);
    c.epoch = 2;
    let p_key = c.one(None, rename("Anahtarsız"));
    assert_eq!(rx.accept(&p_key).unwrap(), Outcome::Waiting(Wait::Key));
    assert_eq!(rx.node.count("sync_pending"), 3);
    rx.trust.key_epoch(2);
    assert_eq!(
        rx.importer
            .drain_pending(&rx.node.db, &rx.trust.stored())
            .unwrap(),
        1
    );
    assert_eq!(rx.peer(C).unwrap().0, 1);
    rx.trust.advance_empty_revision();
    // p1 applies now; p_gen can never (generation 2 unknown) and keeps waiting.
    assert_eq!(
        rx.importer
            .drain_pending(&rx.node.db, &rx.trust.stored())
            .unwrap(),
        1
    );
    assert_eq!(rx.peer(A).unwrap().0, 1);
    assert_eq!(rx.node.count("sync_pending"), 1);
}

// ---- handoff ---------------------------------------------------------------------------------

#[test]
fn handoff_waits_for_the_root_grant_then_stores_the_cursor_once() {
    let rx = Rx::new();
    let mut a = Author::a();
    let handoff_id = "b0000000-0000-4000-8000-000000000001";
    let cursor = cj(&json!({"collect_since": "2026-11-01T00:00:00.000000Z", "since": "2026-11-01T00:00:00.000000Z"})).unwrap();
    let (chunks, reference) = HandoffChunk::split(handoff_id, &cursor).unwrap();
    let final_seq = a.next + chunks.len() as u64;
    let handoff_json = |to: &str| {
        json!({"handoff_id": handoff_id, "source_id": TRAKT, "from_device_id": A, "to_device_id": to,
            "from_generation": 1, "to_generation": 2, "final_seq": final_seq, "cursor_version": 1,
            "cursor_ref": {"part_count": reference.part_count, "total_bytes": reference.total_bytes,
                "sha256": reference.sha256}})
    };
    let mut bodies: Vec<(Scope, Body)> = chunks
        .iter()
        .map(|c| (TRS, Body::HandoffChunk(c.clone())))
        .collect();
    bodies.push((
        TRS,
        Body::SourceHandoff(SourceHandoff::from_value(&handoff_json(C)).unwrap()),
    ));
    let denied = Rx::new();
    let packet = a.attempt(bodies.clone());
    assert_eq!(
        denied.accept(&packet).unwrap(),
        Outcome::Waiting(Wait::Handoff)
    );
    assert_eq!(
        denied.node.count("sync_handoffs") + denied.node.count("sync_handoff_parts"),
        0
    );
    assert_eq!(
        denied.node.text("SELECT dependency FROM sync_pending"),
        ["handoff"]
    );
    // A single signed record never authorizes the new device without a matching root grant.
    denied.trust.handoff_grant(
        "b0000000-0000-4000-8000-000000000002",
        TRAKT,
        "trakt",
        A,
        C,
        final_seq,
    );
    assert_eq!(
        denied
            .importer
            .drain_pending(&denied.node.db, &denied.trust.stored())
            .unwrap(),
        0
    );
    assert_eq!(
        denied.node.count("sync_pending"),
        0,
        "a denied handoff is dropped"
    );
    assert_eq!(denied.code(&packet), "NOT_AUTHORIZED");
    rx.trust
        .handoff_grant(handoff_id, TRAKT, "trakt", A, C, final_seq);
    let bytes = a.packet(bodies);
    rx.applied(&bytes);
    assert_eq!(rx.node.count("sync_handoff_parts"), 0);
    assert_eq!(
        rx.node
            .text("SELECT handoff_id || status || to_device_id FROM sync_handoffs"),
        [format!("{handoff_id}ready{C}")]
    );
    assert_eq!(
        rx.node
            .text("SELECT CAST(cursor AS TEXT) FROM sync_handoffs"),
        [String::from_utf8(cursor.clone()).unwrap()]
    );
    // The id is single use: the same handoff again is a no-op, another target a conflict.
    let other =
        SourceHandoff::from_value(&handoff_json("dddddddd-dddd-4ddd-8ddd-dddddddddddd")).unwrap();
    let final_other = a.next;
    let mut rewritten = other.clone();
    rewritten.final_seq = final_other;
    let conflict_trust = TestTrust::new();
    conflict_trust.device("dddddddd-dddd-4ddd-8ddd-dddddddddddd", 0x44);
    conflict_trust.handoff_grant(
        handoff_id,
        TRAKT,
        "trakt",
        A,
        "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
        final_other,
    );
    assert_eq!(
        rx.importer
            .accept(
                &rx.node.db,
                &conflict_trust.stored(),
                &a.attempt(vec![(TRS, Body::SourceHandoff(rewritten))]),
            )
            .unwrap_err()
            .code(),
        "HANDOFF_CONFLICT"
    );
}

#[test]
fn source_snapshot_finish_removes_only_older_scan_rows_of_the_same_owner_generation() {
    let rx = Rx::new();
    let mut a = Author::a();
    let finish = |generation: &str| {
        Body::SourceSnapshotFinish(
            kapi_sync::model::SourceSnapshotFinish::from_value(
                &json!({"kind": "watchlist", "generation": generation}),
            )
            .unwrap(),
        )
    };
    rx.applied(&a.packet(vec![
        (TRS, watch("g1", "m1")),
        (TRS, watch("g1", "m2")),
        (TRS, watch("g2", "m1")),
        (TRS, finish("g2")),
    ]));
    // m2 belongs to the older scan and goes; m1 was refreshed by the finished scan.
    assert_eq!(
        rx.node
            .text("SELECT item_key || generation FROM source_snapshots ORDER BY item_key"),
        ["m1g2"]
    );
    // A finish is not a tombstone: a later complete scan may bring m2 back.
    rx.applied(&a.packet(vec![(TRS, watch("g3", "m2")), (TRS, finish("g3"))]));
    assert_eq!(
        rx.node
            .text("SELECT item_key FROM source_snapshots ORDER BY item_key"),
        ["m2"]
    );
}

// ---- security audit 5.10 regressions (S-03 .. S-12) -----------------------------------------

fn usage_for(device: &str, hour: &str, kind: &str, rows: &[(&str, u64)]) -> Body {
    let rows: Vec<Value> = rows
        .iter()
        .map(|(n, s)| json!({"name": n, "seconds": s}))
        .collect();
    Body::UsageReplace(
        UsageReplace::from_value(
            &json!({"hour": hour, "kind": kind, "device_id": device, "rows": rows}),
        )
        .unwrap(),
    )
}

#[test]
fn s03_usage_tombstone_only_deletes_the_owners_own_device_slices() {
    let rx = Rx::new();
    rx.trust.source(AWC, "activitywatch", C);
    let (mut a, mut c) = (Author::a(), Author::new(C, 0x33));
    let awc: Scope = Some((AWC, 1, 1));
    rx.applied(&c.one(awc, usage_for(C, H1, "app", &[("firefox", 60)])));
    let target = |device: &str| {
        json!({"entity": "usage", "device_id": device, "hour": H1, "kind": "app",
            "name_key": "firefox"})
    };
    // A owns its own AW source, but not C's slice: the foreign device id is refused.
    assert_eq!(
        rx.code(&a.attempt(vec![(AWS, tombstone(target(C), None))])),
        "NOT_AUTHORIZED"
    );
    assert_eq!(rx.node.count("usage_hours"), 1);
    assert_eq!(rx.node.count("sync_tombstones"), 0);
    // Its own slice is still deletable.
    rx.applied(&a.one(AWS, usage(H1, "app", &[("firefox", 5)])));
    assert_eq!(rx.node.count("usage_hours"), 2);
    rx.applied(&a.one(AWS, tombstone(target(A), None)));
    assert_eq!(rx.node.text("SELECT device_id FROM usage_hours"), [C]);
}

#[test]
fn s04_aw_purge_and_fence_are_limited_to_the_source_owner_device() {
    let rx = Rx::new();
    rx.trust.source(AWC, "activitywatch", C);
    let (mut a, mut c) = (Author::a(), Author::new(C, 0x33));
    let awc: Scope = Some((AWC, 1, 1));
    let h = "2026-11-10T08:00:00.000000Z";
    rx.applied(&a.one(AWS, usage(h, "app", &[("firefox", 60)])));
    rx.applied(&c.one(awc, usage_for(C, h, "app", &[("firefox", 70)])));
    assert_eq!(rx.node.count("usage_hours"), 2);
    let id = "d0000000-0000-4000-8000-000000000041";
    let change = "e0000000-0000-4000-8000-000000000041";
    rx.trust
        .purge_auth(change, id, AW, None, Some("2026-11-12T00:00:00.000000Z"), 2);
    let mut p_val = purge_json(AW, id, None, Some("2026-11-12T00:00:00.000000Z"), 2, change);
    p_val["authorization"]["control_revision"] = json!(3);
    rx.applied(&a.one(
        Some((AW, 1, 2)),
        Body::Purge(Purge::from_value(&p_val).unwrap()),
    ));
    // Only A's slice is gone and fenced; C's survives and can still replace its hour.
    assert_eq!(rx.node.text("SELECT device_id FROM usage_hours"), [C]);
    assert_eq!(rx.node.text("SELECT device_id FROM sync_purge_fences"), [A]);
    rx.applied(&c.one(awc, usage_for(C, h, "app", &[("firefox", 99)])));
    assert_eq!(
        rx.node
            .text("SELECT CAST(seconds AS TEXT) FROM usage_hours"),
        ["99"]
    );
}

#[test]
fn s05_local_pause_delete_and_rule_discard_staged_sp_content_at_once() {
    for action in ["pause", "delete", "rule"] {
        let rx = Rx::new();
        let mut a = Author::a();
        first_visible(&rx, &mut a);
        let g2 = second_generation();
        rx.applied(&a.packet(vec![
            (SPS, Body::SnapshotBegin(g2.begin.clone())),
            (SPS, Body::SnapshotChunk(g2.chunks[0].clone())),
        ]));
        assert_eq!(rx.node.count("sync_snapshot_parts"), 1);
        let ingest = rx.ingest();
        match action {
            "pause" => ingest.pause(None).unwrap(),
            "delete" => {
                ingest.delete_source_data("superproductivity").unwrap();
            }
            _ => {
                ingest.add_store_rule("title", "gizli").unwrap();
            }
        }
        // No further record arrives: the staged plain titles are already gone.
        assert_eq!(rx.node.count("sync_snapshot_parts"), 0, "{action}");
        assert_eq!(
            stage_state(&rx).last().map(String::as_str),
            Some("2policy_discarded"),
            "{action}"
        );
    }
}

#[test]
fn s06_handoff_chunks_stage_only_for_a_grant_of_this_author_and_source() {
    let rx = Rx::new();
    let a = Author::a();
    let cursor = cj(&json!({"collect_since": "2026-11-01T00:00:00.000000Z",
        "since": "2026-11-01T00:00:00.000000Z"}))
    .unwrap();
    let chunks = |id: &str| -> Vec<(Scope, Body)> {
        HandoffChunk::split(id, &cursor)
            .unwrap()
            .0
            .into_iter()
            .map(|c| (TRS, Body::HandoffChunk(c)))
            .collect()
    };
    // Squatting an id the control chain has no grant for: it waits, nothing is staged.
    let squat = "b0000000-0000-4000-8000-0000000000a1";
    assert_eq!(
        rx.accept(&a.attempt(chunks(squat))).unwrap(),
        Outcome::Waiting(Wait::Handoff)
    );
    assert_eq!(rx.node.count("sync_handoff_parts"), 0);
    // A grant that names another device as the old owner is no grant for A.
    const LB: &str = "77777777-7777-4777-8777-777777777777";
    rx.trust.source(LB, "listenbrainz", C);
    let foreign = "b0000000-0000-4000-8000-0000000000a2";
    rx.trust.handoff_grant(foreign, LB, "listenbrainz", C, A, 1);
    assert_eq!(rx.code(&a.attempt(chunks(foreign))), "NOT_AUTHORIZED");
    // The same id granted for another source is refused as well.
    let other_source = "b0000000-0000-4000-8000-0000000000a3";
    rx.trust
        .handoff_grant(other_source, LASTFM, "lastfm", A, C, 1);
    assert_eq!(rx.code(&a.attempt(chunks(other_source))), "NOT_AUTHORIZED");
    assert_eq!(rx.node.count("sync_handoff_parts"), 0);
    // The granted one stages.
    let granted = "b0000000-0000-4000-8000-0000000000a4";
    rx.trust.handoff_grant(granted, TRAKT, "trakt", A, C, 1);
    let mut a = a;
    rx.applied(&a.packet(chunks(granted)));
    assert!(rx.node.count("sync_handoff_parts") >= 1);
}

#[test]
fn a6_handoff_wait_expires_without_keeping_content_and_is_not_reparked_fresh() {
    let rx = Rx::new();
    let a = Author::a();
    let cursor = cj(&json!({"collect_since": "2026-11-01T00:00:00.000000Z",
        "since": "2026-11-01T00:00:00.000000Z"}))
    .unwrap();
    let id = "b0000000-0000-4000-8000-0000000000c1";
    let chunks: Vec<(Scope, Body)> = HandoffChunk::split(id, &cursor)
        .unwrap()
        .0
        .into_iter()
        .map(|c| (TRS, Body::HandoffChunk(c)))
        .collect();
    let bytes = a.attempt(chunks);
    // No grant: the packet waits, content stored.
    assert_eq!(rx.accept(&bytes).unwrap(), Outcome::Waiting(Wait::Handoff));
    assert_eq!(rx.node.count("sync_pending"), 1);
    // Before the TTL nothing changes.
    rx.clock.advance_secs(HANDOFF_WAIT_SECS - 10);
    assert_eq!(rx.importer.expire_handoff_waits(&rx.node.db).unwrap(), 0);
    assert_eq!(rx.node.count("sync_pending WHERE length(packet) > 0"), 1);
    // After the TTL the content is gone, a one-byte marker row stays.
    rx.clock.advance_secs(20);
    assert_eq!(rx.importer.expire_handoff_waits(&rx.node.db).unwrap(), 1);
    assert_eq!(rx.node.count("sync_pending WHERE length(packet) > 0"), 0);
    assert_eq!(rx.node.count("sync_pending WHERE bytes = 1"), 1);
    // Offering the same file again neither duplicates the row nor restores the content.
    assert_eq!(rx.accept(&bytes).unwrap(), Outcome::Waiting(Wait::Handoff));
    assert_eq!(rx.node.count("sync_pending"), 1);
    assert_eq!(rx.node.count("sync_pending WHERE length(packet) > 0"), 0);
    // The marker is neither retried nor removed by the drain.
    assert_eq!(
        rx.importer
            .drain_pending(&rx.node.db, &rx.trust.stored())
            .unwrap(),
        0
    );
    assert_eq!(rx.node.count("sync_pending"), 1);
    // A late grant: the file offered again from the folder applies and clears the marker.
    rx.trust.handoff_grant(id, TRAKT, "trakt", A, C, 1);
    rx.applied(&bytes);
    assert_eq!(rx.node.count("sync_pending"), 0);
}

#[test]
fn a6_handoff_staging_slots_are_limited_per_old_owner_and_freed_when_it_is_revoked() {
    const D: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
    const HC: &str = "77777777-7777-4777-8777-777777777771";
    const ST: &str = "77777777-7777-4777-8777-777777777772";
    const LFD: &str = "77777777-7777-4777-8777-777777777777";
    let rx = Rx::new();
    rx.trust.device(D, 0x44);
    rx.trust.source(HC, "hardcover", A);
    rx.trust.source(LF2, "listenbrainz", C);
    rx.trust.source(ST, "steam", C);
    rx.trust.source(LFD, "koito", D);
    let cursor = cj(&json!({"collect_since": "2026-11-01T00:00:00.000000Z",
        "since": "2026-11-01T00:00:00.000000Z"}))
    .unwrap();
    let chunks = |id: &str, scope: Scope| -> Vec<(Scope, Body)> {
        HandoffChunk::split(id, &cursor)
            .unwrap()
            .0
            .into_iter()
            .map(|c| (scope, Body::HandoffChunk(c)))
            .collect()
    };
    let id = |n: u32| format!("b0000000-0000-4000-8000-{n:012}");
    let (mut a, mut c, mut d) = (Author::a(), Author::new(C, 0x33), Author::new(D, 0x44));
    let hc: Scope = Some((HC, 1, 1));
    let lf2: Scope = Some((LF2, 1, 1));
    let st: Scope = Some((ST, 1, 1));
    let lfd: Scope = Some((LFD, 1, 1));
    // A takes its two slots; a third staged handoff of A is refused although the global
    // limit (4) is not reached.
    for (n, scope, source_id, provider) in [(1, LFS, LASTFM, "lastfm"), (2, TRS, TRAKT, "trakt")] {
        rx.trust
            .handoff_grant(&id(n), source_id, provider, A, C, a.next);
        rx.applied(&a.packet(chunks(&id(n), scope)));
    }
    rx.trust
        .handoff_grant(&id(3), HC, "hardcover", A, C, a.next);
    assert_eq!(rx.code(&a.attempt(chunks(&id(3), hc))), "QUOTA");
    assert_eq!(rx.node.count("sync_handoff_parts"), 2);
    // C is not starved by A: it still stages its own.
    for (n, scope, source_id, provider) in [(4, lf2, LF2, "listenbrainz"), (5, st, ST, "steam")] {
        rx.trust
            .handoff_grant(&id(n), source_id, provider, C, A, c.next);
        rx.applied(&c.packet(chunks(&id(n), scope)));
    }
    assert_eq!(rx.node.count("sync_handoff_parts"), 4);
    // Global limit: D has nothing of its own but the four slots are taken.
    rx.trust.handoff_grant(&id(6), LFD, "koito", D, A, d.next);
    assert_eq!(rx.code(&d.attempt(chunks(&id(6), lfd))), "QUOTA");
    // A is revoked: its staging can never complete and is freed on demand.
    rx.trust.revoke(A);
    rx.applied(&d.packet(chunks(&id(6), lfd)));
    assert_eq!(rx.node.count("sync_handoff_parts"), 3);
    assert_eq!(
        rx.node.count(&format!(
            "sync_handoff_parts WHERE handoff_id IN ('{}', '{}')",
            id(1),
            id(2)
        )),
        0
    );
}

#[test]
fn s07_pending_bytes_are_bounded_per_author_and_in_total() {
    let probe = Author::a();
    let size = probe
        .seal_at(5, ZERO, vec![(None, rename("x"))])
        .bytes
        .len() as u64;
    let mut rx = Rx::new();
    rx.importer = Importer::new(rx.clock.clone()).with_limits(ImportLimits {
        pending_per_author: 64,
        pending_bytes: size * 5 / 2,
        pending_total_bytes: size * 7 / 2,
    });
    let c = Author::new(C, 0x33);
    let park = |author: &Author, first: u64| {
        rx.accept(&author.seal_at(first, ZERO, vec![(None, rename("x"))]).bytes)
    };
    assert!(matches!(park(&probe, 5).unwrap(), Outcome::Gap { .. }));
    assert!(matches!(park(&probe, 6).unwrap(), Outcome::Gap { .. }));
    // A's third waiting packet exceeds A's own byte budget ...
    assert_eq!(park(&probe, 7).unwrap_err().code(), "QUOTA");
    // ... while C still has its own budget (a single global 64 MiB would have been spent).
    assert!(matches!(park(&c, 5).unwrap(), Outcome::Gap { .. }));
    // The total over every author is bounded as well.
    assert_eq!(park(&c, 6).unwrap_err().code(), "QUOTA");
    assert_eq!(rx.node.count("sync_pending"), 3);
}

#[test]
fn s12_event_device_id_is_the_author_or_an_earlier_owner_of_the_source() {
    let rx = Rx::new();
    let a = Author::a();
    let put = |device: &str| {
        let mut v = event_json(1, "lastfm:1", "Bir", H1, None);
        v["device_id"] = json!(device);
        Body::EventPut(EventPut::from_value(&json!({"event": v})).unwrap())
    };
    // Impersonating another device (to dodge or trigger a device-scoped fence).
    assert_eq!(rx.code(&a.attempt(vec![(LFS, put(C))])), "NOT_AUTHORIZED");
    assert_eq!(rx.node.count("events"), 0);
    // After a handoff the first writer's id survives (§4.1) ...
    rx.trust.source(LF2, "listenbrainz", C);
    rx.trust.handoff_grant(
        "b0000000-0000-4000-8000-000000000099",
        LF2,
        "listenbrainz",
        C,
        A,
        1,
    );
    let lf2: Scope = Some((LF2, 2, 1));
    let mut a = a;
    let mut v = event_json(1, "listenbrainz:1", "Bir", H1, None);
    v["source"] = json!("listenbrainz");
    v["device_id"] = json!(C);
    let put_c = Body::EventPut(EventPut::from_value(&json!({"event": v})).unwrap());
    rx.applied(&a.one(lf2, put_c));
    assert_eq!(rx.node.count("events"), 1);
    // ... but a bystander is still no origin.
    assert_eq!(rx.code(&a.attempt(vec![(lf2, put(B))])), "NOT_AUTHORIZED");
}

// ---- K6b: device.leave --------------------------------------------------------------------

fn leave() -> Body {
    Body::DeviceLeave(kapi_sync::model::DeviceLeave::from_value(&json!({})).unwrap())
}
fn left_seq(rx: &Rx, id: &str) -> Option<u64> {
    rx.node
        .db
        .read(|c| kapi_store::sync_leave::left_seq(c, id))
        .unwrap()
}

#[test]
fn k6b_the_leave_record_closes_the_authors_chain_and_nothing_after_it_applies() {
    let rx = Rx::new();
    let mut a = Author::a();
    assert_eq!(rx.applied(&a.one(None, rename("Önce"))), 1);
    assert_eq!(left_seq(&rx, A), None);
    let closing = a.one(None, leave());
    assert_eq!(rx.applied(&closing), 2);
    assert_eq!(left_seq(&rx, A), Some(2));
    // The same packet again is a duplicate, never a second leave; a replay changes nothing.
    assert!(matches!(
        rx.accept(&closing).unwrap(),
        Outcome::Duplicate(_)
    ));
    let before = rx.node.fingerprint();
    // Anything the author signs past the record is refused, whatever it contains.
    let late = a.one(None, rename("Geç"));
    assert_eq!(rx.code(&late), "DEVICE_LEFT");
    assert_eq!(
        rx.node.fingerprint(),
        before,
        "a refused packet writes nothing"
    );
    assert_eq!(rx.peer(A).unwrap().0, 2);
    // Other authors are not affected.
    let mut c = Author::new(C, 0x33);
    assert_eq!(rx.applied(&c.one(None, rename("Üçüncü"))), 1);
}

#[test]
fn k6b_a_packet_that_arrived_before_the_record_is_dropped_when_the_record_applies() {
    let rx = Rx::new();
    let mut a = Author::a();
    let p1 = a.one(None, rename("Bir"));
    let p2 = a.one(None, leave());
    let p3 = a.one(None, rename("Üç"));
    let p4 = a.one(None, rename("Dört"));
    // Out of order: the late packets park behind the gap, then the record closes the chain.
    assert!(matches!(rx.accept(&p4).unwrap(), Outcome::Gap { .. }));
    assert!(matches!(rx.accept(&p3).unwrap(), Outcome::Gap { .. }));
    assert_eq!(rx.applied(&p1), 1);
    assert_eq!(rx.applied(&p2), 2);
    assert_eq!(
        rx.node.count("sync_pending"),
        0,
        "parked late packets are forgotten"
    );
    assert_eq!(rx.peer(A).unwrap().0, 2);
    assert_eq!(rx.code(&p3), "DEVICE_LEFT");
}

#[test]
fn k6b_the_leave_record_must_be_the_last_record_of_its_packet() {
    let rx = Rx::new();
    let mut a = Author::a();
    let bad = a.packet(vec![(None, leave()), (None, rename("Sonra"))]);
    assert_eq!(rx.code(&bad), kapi_sync::Error::Schema.code());
    assert_eq!(left_seq(&rx, A), None);
    assert_eq!(rx.node.count("sync_operations"), 0);
    // A leave inside a packet with earlier records is fine.
    let rx = Rx::new();
    let mut a = Author::a();
    let good = a.packet(vec![(None, rename("Önce")), (None, leave())]);
    assert_eq!(rx.applied(&good), 2);
    assert_eq!(left_seq(&rx, A), Some(2));
}

#[test]
fn k6b_a_revoked_device_cannot_announce_and_a_forged_signature_cannot_either() {
    let rx = Rx::new();
    // C signs a leave "as" A: the pinned key of A does not verify it, nothing is recorded.
    let mut fake = Author::new(A, 0x33);
    assert_eq!(rx.code(&fake.one(None, leave())), "BAD_SIGNATURE");
    assert_eq!(left_seq(&rx, A), None);
    // A revoked author's record is refused like any packet of it.
    let mut c = Author::new(C, 0x33);
    rx.trust.revoke(C);
    assert_eq!(rx.code(&c.one(None, leave())), "DEVICE_REVOKED");
    assert_eq!(left_seq(&rx, C), None);
    // The body has no field that could name another device.
    assert!(kapi_sync::model::DeviceLeave::from_value(&json!({"device_id": C})).is_err());
}
