//! Data paths → sync outbox (roadmap 5.4b): hooks, import-origin suppression, backpressure
//! rollback and the baseline machinery. Synthetic temporary vaults only.
use crate::common;
use common::golden::{storage, Storage};
use kapi_model::{Event, UsageHour, Utc};
use kapi_store::ingest::{Clock, Ingest};
use kapi_store::ownership;
use kapi_store::sync_hooks::{self as hooks, BaselineProgress, Emitter};
use kapi_store::sync_outbox::{self as outbox, OutboxError};
use kapi_store::{device, Database, Error, Origin};
use kapi_sync::canonical::{cj, parse_strict};
use kapi_sync::model::{Authorization, Body, Record, Target};
use serde_json::{json, Value};
use sha2::Digest;
use std::sync::{Arc, Mutex};

const DEVICE: &str = "00000000-0000-4000-8000-000000000001";
const PEER: &str = "00000000-0000-4000-8000-000000000002";
const AT: &str = "2026-11-15T12:30:00Z";
const HOUR: &str = "2026-11-15T12:00:00Z";
const AW: &str = "11111111-1111-4111-8111-111111111111";
const SP: &str = "22222222-2222-4222-8222-222222222222";
const LASTFM: &str = "33333333-3333-4333-8333-333333333333";
const TRAKT: &str = "44444444-4444-4444-8444-444444444444";

type Row = (
    i64,
    String,
    String,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Vec<u8>,
    i64,
    String,
);

struct Env {
    st: Storage,
    ingest: Ingest,
    now: Arc<Mutex<Utc>>,
}
fn env() -> Env {
    let st = storage(DEVICE);
    let now = Arc::new(Mutex::new(Utc::parse(AT).unwrap()));
    let shared = now.clone();
    let clock: Clock = Arc::new(move || *shared.lock().unwrap());
    Env {
        ingest: Ingest::with_clock(st.db.clone(), clock),
        st,
        now,
    }
}
impl Env {
    fn db(&self) -> &Arc<Database> {
        &self.st.db
    }
    fn enable(&self) {
        self.db()
            .transaction(|c| {
                outbox::init_group(c, "group-1", "fp-1", Utc::now())?;
                for (id, source) in [
                    (AW, "activitywatch"),
                    (SP, "superproductivity"),
                    (LASTFM, "lastfm"),
                    (TRAKT, "trakt"),
                ] {
                    outbox::register_source(c, id, source, Some(DEVICE), 1, 1)?;
                }
                Ok(())
            })
            .unwrap();
    }
    fn count(&self, table: &str) -> i64 {
        self.db()
            .read(|c| {
                Ok(
                    c.one(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?
                        .unwrap(),
                )
            })
            .unwrap()
    }
    /// Every outbox row, parsed back through the strict record parser.
    fn records(&self) -> Vec<(Record, String)> {
        let rows: Vec<Row> =
            self.db()
                .read(|c| {
                    c.all(
                    "SELECT seq, type, op_id, source_id, owner_generation, data_epoch, payload, \
                     bytes, class FROM sync_outbox ORDER BY seq",
                    [],
                    |r| {
                        Ok((
                            r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?,
                            r.get(6)?, r.get(7)?, r.get(8)?,
                        ))
                    },
                )
                })
                .unwrap();
        rows.into_iter()
            .map(
                |(seq, kind, op, source, generation, epoch, payload, bytes, class)| {
                    let body = parse_strict(&payload, 64 * 1024).unwrap();
                    let value = json!({"type": kind, "version": 1, "seq": seq, "op_id": op,
                    "source_id": source, "owner_generation": generation, "data_epoch": epoch,
                    "body": body});
                    let record = Record::from_value(&value).unwrap();
                    // The stored payload is exactly the canonical body and fits its budget bytes.
                    assert_eq!(cj(&record.body.to_value()).unwrap(), payload);
                    assert!(record.line().unwrap().len() as i64 <= bytes);
                    (record, class)
                },
            )
            .collect()
    }
    fn types(&self) -> Vec<String> {
        self.records()
            .iter()
            .map(|(r, _)| r.body.type_name().to_owned())
            .collect()
    }
    fn next_seq(&self) -> i64 {
        self.db()
            .read(|c| {
                Ok(c.one("SELECT next_seq FROM sync_group", [], |r| r.get(0))?
                    .unwrap())
            })
            .unwrap()
    }
    fn advance(&self, seconds: i64) {
        let mut now = self.now.lock().unwrap();
        *now = now.checked_add_seconds(seconds).unwrap();
    }
}

fn event(index: u32, source: &str) -> Event {
    let meta = match source {
        "trakt" => json!({"type": "movie", "trakt_id": index}),
        _ => json!({"artist": "Örnek Grup"}),
    };
    Event::from_value(&json!({"id": kapi_store::new_id().unwrap(), "kind": "span",
        "type": if source == "trakt" { "watch" } else { "listen" }, "source": source,
        "device_id": DEVICE, "dedup_key": format!("{source}:k-{index}"),
        "title": format!("Parça {index}"), "subtitle": "Örnek Grup", "started_at": AT,
        "duration_s": 30, "meta": meta}))
    .unwrap()
}
fn usage(name: &str, seconds: i64) -> UsageHour {
    UsageHour::from_value(&json!({"hour": HOUR, "kind": "app", "name": name,
        "seconds": seconds, "device_id": DEVICE}))
    .unwrap()
}
fn task(
    id: &str,
    title: &str,
    parent: Option<(&str, &str)>,
    is_parent: bool,
    current: bool,
) -> Value {
    json!({"title": title, "task_id": id, "project_id": null, "project_title": null,
        "parent_title": parent.map(|p| p.1), "parent_id": parent.map(|p| p.0), "is_parent": is_parent,
        "is_done": false, "is_current": current, "due_day": null, "time_estimate_ms": null})
}
fn day(id: &str, title: &str, day: &str, parent: Option<&str>) -> Value {
    json!({"title": title, "task_id": id, "project_id": null, "project_title": null, "parent_title": parent,
        "day": day, "spent_ms": 1000, "timezone": "UTC", "day_start_hour": 0})
}
fn sp_scan(env: &Env) -> bool {
    let tasks = vec![
        task("p", "Üst", None, true, false),
        task("c", "Alt", Some(("p", "Üst")), false, true),
    ];
    let days = vec![day("c", "Alt", "2026-11-15", Some("Üst"))];
    env.ingest.replace_productivity(&tasks, &days).unwrap()
}
fn outbox_error<T: std::fmt::Debug>(result: Result<T, Error>) -> OutboxError {
    match result.unwrap_err() {
        Error::Outbox(e) => e,
        other => panic!("beklenmeyen hata: {other:?}"),
    }
}
fn dump(env: &Env) -> Vec<Vec<String>> {
    [
        "events",
        "usage_hours",
        "source_snapshots",
        "store_rules",
        "pause_intervals",
    ]
    .iter()
    .map(|table| {
        env.db()
            .read(|c| {
                c.all(
                    &format!("SELECT * FROM {table} ORDER BY 1, 2, 3"),
                    [],
                    |r| {
                        let n = r.as_ref().column_count();
                        Ok((0..n)
                            .filter(|&i| {
                                !(*table == "events"
                                    && r.as_ref().column_name(i).ok() == Some("media_item_id"))
                            })
                            .map(|i| format!("{:?}", r.get_ref(i).unwrap()))
                            .collect::<Vec<_>>()
                            .join("|"))
                    },
                )
            })
            .unwrap()
    })
    .collect()
}

/// The same fixed workload on every path (ids are fixed, so both vaults match row by row).
fn workload(env: &Env, events: &[Event]) -> Vec<Value> {
    let mut results = Vec::new();
    results.push(env.ingest.submit_events(events).unwrap().to_value());
    results.push(env.ingest.submit_events(events).unwrap().to_value());
    results.push(
        env.ingest
            .upsert_usage(&[usage("Editör", 600), usage("Terminal", 120)])
            .unwrap()
            .to_value(),
    );
    results.push(
        env.ingest
            .upsert_usage(&[usage("Editör", 900)])
            .unwrap()
            .to_value(),
    );
    results.push(json!(sp_scan(env)));
    results.push(json!(env
        .ingest
        .put_snapshot(
            "trakt",
            "watchlist",
            "m1",
            &json!({"title": "Film", "type": "movie", "trakt_id": 1}),
            "g1"
        )
        .unwrap()));
    env.ingest
        .finish_snapshots("trakt", "watchlist", "g1")
        .unwrap();
    results.push(json!(env.ingest.add_store_rule("artist", "gizli").unwrap()));
    device::rename_device(env.db(), "Masaüstü").unwrap();
    env.ingest.pause(Some(30)).unwrap();
    env.ingest.resume().unwrap();
    results.push(json!(env.ingest.delete_source_data("trakt").unwrap()));
    results
}

// ---- disabled ------------------------------------------------------------------------------

#[test]
fn disabled_sync_changes_nothing_and_enabled_gives_identical_data_results() {
    let events: Vec<Event> = (0..3).map(|i| event(i, "lastfm")).collect();
    let off = env();
    let off_results = workload(&off, &events);
    assert_eq!(off.count("sync_outbox"), 0);
    assert_eq!(off.count("sync_group"), 0);
    assert_eq!(off.count("sync_baseline"), 0);
    let hidden: i64 = off
        .db()
        .read(|c| {
            Ok(c.one(
                "SELECT COUNT(*) FROM settings WHERE key LIKE 'sync%'",
                [],
                |r| r.get(0),
            )?
            .unwrap())
        })
        .unwrap();
    assert_eq!(
        hidden, 0,
        "disabled sync must not write hidden settings either"
    );

    let on = env();
    on.enable();
    let on_results = workload(&on, &events);
    assert_eq!(
        off_results, on_results,
        "ingest results do not depend on sync"
    );
    // Delete + rule + pause end states are the same; compare data tables.
    let (a, b) = (dump(&off), dump(&on));
    for (table, (x, y)) in [
        "events",
        "usage_hours",
        "source_snapshots",
        "store_rules",
        "pause_intervals",
    ]
    .iter()
    .zip(a.iter().zip(b.iter()))
    {
        if *table == "pause_intervals" {
            assert_eq!(x.len(), y.len());
        } else {
            assert_eq!(x, y, "table {table}");
        }
    }
    assert!(on.count("sync_outbox") > 0);
}

// ---- hook → record type --------------------------------------------------------------------

#[test]
fn event_put_for_insert_and_dedup_update_with_envelope_fields() {
    let env = env();
    env.enable();
    let mut e = event(1, "lastfm");
    env.ingest.submit_events(std::slice::from_ref(&e)).unwrap();
    // Same dedup key, longer duration and new meta: an update, queued as a full event.put.
    let mut update = json!(e.to_value());
    update["duration_s"] = json!(95);
    update["meta"] = json!({"artist": "Örnek Grup", "album": "Yeni"});
    e = Event::from_value(&update).unwrap();
    let r = env.ingest.submit_events(&[e]).unwrap();
    assert_eq!((r.inserted, r.updated), (0, 1));
    let records = env.records();
    assert_eq!(records.len(), 2);
    for (index, (record, class)) in records.iter().enumerate() {
        assert_eq!(record.seq, index as u64 + 1);
        assert_eq!(class, "normal");
        let scope = record.source.as_ref().unwrap();
        assert_eq!(
            (
                scope.source_id.as_str(),
                scope.owner_generation,
                scope.data_epoch
            ),
            (LASTFM, 1, 1)
        );
        assert!(kapi_store::sync_outbox::is_uuid_v4(&record.op_id));
    }
    let (Body::EventPut(first), Body::EventPut(second)) = (&records[0].0.body, &records[1].0.body)
    else {
        panic!("event.put bekleniyordu");
    };
    assert_eq!(first.event.duration_s, Some(30));
    assert_eq!(second.event.duration_s, Some(95));
    assert_eq!(
        second.event.id, first.event.id,
        "identity survives an update"
    );
    assert_eq!(second.event.meta["album"], "Yeni");
}

#[test]
fn unsynced_event_sources_are_not_exported_and_unregistered_sources_fail_closed() {
    let env = env();
    env.enable();
    let demo = Event::from_value(
        &json!({"id": kapi_store::new_id().unwrap(), "kind": "instant",
        "type": "listen", "source": "demo", "device_id": DEVICE, "dedup_key": "demo:1",
        "title": "Demo", "subtitle": null, "started_at": AT, "duration_s": null, "meta": {}}),
    )
    .unwrap();
    env.ingest.submit_events(&[demo]).unwrap();
    assert_eq!(env.count("events"), 1);
    assert_eq!(env.count("sync_outbox"), 0);
    // steam is eligible but was never registered: the write rolls back.
    let steam = Event::from_value(&json!({"id": kapi_store::new_id().unwrap(), "kind": "span",
        "type": "game", "source": "steam", "device_id": DEVICE, "dedup_key": "steam:1",
        "title": "Oyun", "subtitle": null, "started_at": AT, "duration_s": 60,
        "meta": {"appid": 1}}))
    .unwrap();
    assert_eq!(
        outbox_error(env.ingest.submit_events(&[steam])),
        OutboxError::UnknownSource
    );
    assert_eq!(env.count("events"), 1);
}

#[test]
fn usage_replace_carries_the_whole_slice() {
    let env = env();
    env.enable();
    env.ingest
        .upsert_usage(&[usage("Terminal", 120), usage("Editör", 600)])
        .unwrap();
    env.ingest.upsert_usage(&[usage("Editör", 900)]).unwrap();
    let records = env.records();
    assert_eq!(env.types(), ["usage.replace", "usage.replace"]);
    let rows = |i: usize| match &records[i].0.body {
        Body::UsageReplace(u) => {
            assert_eq!((u.hour.as_str(), u.device_id.as_str()), (HOUR_WIRE, DEVICE));
            u.rows
                .iter()
                .map(|r| (r.name.clone(), r.seconds))
                .collect::<Vec<_>>()
        }
        _ => panic!(),
    };
    assert_eq!(rows(0), [("Editör".into(), 600), ("Terminal".into(), 120)]);
    // The second record replaces the slice: the unchanged Terminal row is still in it.
    assert_eq!(rows(1), [("Editör".into(), 900), ("Terminal".into(), 120)]);
    assert_eq!(records[1].0.source.as_ref().unwrap().source_id, AW);
}
const HOUR_WIRE: &str = "2026-11-15T12:00:00.000000Z";

#[test]
fn sp_scan_is_one_full_generation_and_generations_increase() {
    let env = env();
    env.enable();
    assert!(sp_scan(&env));
    assert!(sp_scan(&env));
    assert_eq!(
        env.types(),
        [
            "snapshot.begin",
            "snapshot.chunk",
            "snapshot.commit",
            "snapshot.begin",
            "snapshot.chunk",
            "snapshot.commit"
        ]
    );
    let records = env.records();
    let generations: Vec<u64> = records
        .iter()
        .filter_map(|(r, _)| match &r.body {
            Body::SnapshotBegin(b) => Some(b.generation),
            _ => None,
        })
        .collect();
    assert_eq!(generations, [1, 2]);
    let Body::SnapshotBegin(begin) = &records[0].0.body else {
        panic!()
    };
    assert_eq!(
        (begin.task_count, begin.day_count, begin.part_count),
        (2, 1, 1)
    );
    let Body::SnapshotChunk(chunk) = &records[1].0.body else {
        panic!()
    };
    // Wire form: not current, parents without estimate.
    assert!(chunk
        .items
        .iter()
        .filter(|i| i.key == "c" || i.key == "p")
        .all(|i| i.payload["is_current"] == json!(false)));
    // The set-level check the importer runs agrees.
    let Body::SnapshotCommit(commit) = &records[2].0.body else {
        panic!()
    };
    kapi_sync::model::verify_snapshot(begin, std::slice::from_ref(chunk), commit).unwrap();
}

#[test]
fn source_snapshot_put_and_finish() {
    let env = env();
    env.enable();
    let payload = json!({"title": "Film", "type": "movie", "trakt_id": 1});
    env.ingest
        .put_snapshot("trakt", "watchlist", "m1", &payload, "g1")
        .unwrap();
    env.ingest
        .finish_snapshots("trakt", "watchlist", "g1")
        .unwrap();
    assert_eq!(
        env.types(),
        ["source_snapshot.put", "source_snapshot.finish"]
    );
    let records = env.records();
    let Body::SourceSnapshotPut(put) = &records[0].0.body else {
        panic!()
    };
    assert_eq!(
        (put.kind.as_str(), put.key.as_str(), put.generation.as_str()),
        ("watchlist", "m1", "g1")
    );
    assert_eq!(records[0].0.source.as_ref().unwrap().source_id, TRAKT);
    // A payload the contract does not allow fails the write instead of being dropped.
    let bad = json!({"title": "Film", "token": "x"});
    assert!(matches!(
        env.ingest
            .put_snapshot("trakt", "watchlist", "m2", &bad, "g1"),
        Err(Error::Outbox(OutboxError::Invalid(_)))
    ));
    assert_eq!(env.count("source_snapshots"), 1);
}

#[test]
fn pause_tombstones_owned_sp_days_as_reserve_and_non_owners_drop_locally() {
    let env = env();
    env.enable();
    assert!(sp_scan(&env));
    let before = env.count("sync_outbox");
    env.ingest.pause(None).unwrap();
    let records = env.records();
    assert_eq!(records.len() as i64, before + 1);
    let (last, class) = records.last().unwrap();
    assert_eq!(class, "reserve");
    let Body::Tombstone(t) = &last.body else {
        panic!()
    };
    assert_eq!(
        t.target,
        Target::SpDay {
            task_id: "c".into(),
            day: "2026-11-15".into()
        }
    );
    assert!(t.authorization.is_none());
    assert_eq!(env.count("source_snapshots WHERE kind = 'workday'"), 0);

    // A source owned by another device: the pause is a local policy drop, no record.
    let other = env_with_owner(PEER);
    assert!(sp_scan_forced(&other));
    let n = other.count("sync_outbox");
    other.ingest.pause(None).unwrap();
    assert_eq!(other.count("sync_outbox"), n);
    assert_eq!(other.count("source_snapshots WHERE kind = 'workday'"), 0);
}
fn env_with_owner(owner: &str) -> Env {
    let env = env();
    env.db()
        .transaction(|c| {
            outbox::init_group(c, "group-1", "fp-1", Utc::now())?;
            outbox::register_source(c, SP, "superproductivity", Some(owner), 1, 1)
        })
        .unwrap();
    env
}
/// Seed the local table directly (a non-owner never ingests through the scan hook).
fn sp_scan_forced(env: &Env) -> bool {
    env.db()
        .transaction(|c| {
            c.execute(
                "INSERT INTO source_snapshots (source, kind, item_key, payload_json, generation) \
                 VALUES ('superproductivity', 'workday', 'c:2026-11-15', ?, 'current')",
                [day("c", "Alt", "2026-11-15", Some("Üst")).to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    true
}

#[test]
fn purge_needs_authorization_without_it_the_deletion_commits_with_a_privacy_block() {
    let env = env();
    env.enable();
    env.ingest.submit_events(&[event(1, "lastfm")]).unwrap();
    let before = env.count("sync_outbox");
    // Without a root-signed reference the wire purge cannot be formed: durable intent.
    env.ingest.delete_source_data("lastfm").unwrap();
    assert_eq!(env.count("events"), 0);
    assert_eq!(env.count("sync_outbox"), before);
    let status = env.db().read(outbox::status).unwrap().unwrap();
    assert!(status.privacy_sync_blocked);
    assert!(status.privacy_blocked_intent.contains(LASTFM));
    // New ordinary export is stopped (and rolls back the write).
    assert_eq!(
        outbox_error(env.ingest.submit_events(&[event(2, "lastfm")])),
        OutboxError::PrivacyBlocked
    );
    assert_eq!(env.count("events"), 0);
}

#[test]
fn authorized_purge_is_reserve_raises_the_epoch_and_resumes_export() {
    let env = env();
    env.enable();
    env.ingest.submit_events(&[event(1, "lastfm")]).unwrap();
    let auth = Authorization {
        control_revision: 7,
        change_id: "55555555-5555-4555-8555-555555555555".into(),
    };
    env.ingest
        .delete_source_data_authorized("lastfm", Some(&auth))
        .unwrap();
    assert_eq!(env.count("events"), 0);
    let records = env.records();
    let (purge, class) = records.last().unwrap();
    assert_eq!(class, "reserve");
    let Body::Purge(p) = &purge.body else {
        panic!()
    };
    assert_eq!(p.new_data_epoch, 2);
    assert_eq!(p.scope.source_id, LASTFM);
    assert_eq!(
        (p.scope.device_id.as_deref(), p.scope.from.as_deref()),
        (None, None)
    );
    assert_eq!(p.cutoff.len(), 1);
    assert_eq!(
        (p.cutoff[0].device_id.as_str(), p.cutoff[0].last_seq),
        (DEVICE, 1)
    );
    assert_eq!(p.authorization, auth);
    assert_eq!(purge.source.as_ref().unwrap().data_epoch, 2);
    // Export continues in the new epoch.
    env.advance(1);
    env.ingest.submit_events(&[event(3, "lastfm")]).unwrap();
    let last = env.records().pop().unwrap().0;
    assert_eq!(last.source.unwrap().data_epoch, 2);
}

#[test]
fn activitywatch_purge_clears_usage_hours_and_state_and_emits_purge() {
    let env = env();
    env.enable();
    env.ingest
        .upsert_usage(&[usage("Terminal", 120), usage("Editör", 600)])
        .unwrap();
    env.db()
        .transaction(|c| {
            c.put_setting_json(
                "source:activitywatch:state",
                &json!({"watermark": "2026-11-15T12:00:00.000000Z"}),
            )
        })
        .unwrap();

    // Without authorization: local usage_hours and state still clear atomically, and sync records
    // a persistent privacy_sync_blocked intent.
    assert_eq!(env.ingest.delete_source_data("activitywatch").unwrap(), 2);
    assert_eq!(env.count("usage_hours"), 0);
    assert!(env
        .db()
        .read(|c| c.setting_json("source:activitywatch:state"))
        .unwrap()
        .is_none());
    let status = env.db().read(outbox::status).unwrap().unwrap();
    assert!(status.privacy_sync_blocked);
    assert!(status.privacy_blocked_intent.contains(AW));

    // With authorization: deletes usage_hours + state and queues the reserve purge record.
    let auth = Authorization {
        control_revision: 9,
        change_id: "66666666-6666-4666-8666-666666666666".into(),
    };
    env.ingest
        .delete_source_data_authorized("activitywatch", Some(&auth))
        .unwrap();
    let records = env.records();
    let (purge, class) = records.last().unwrap();
    assert_eq!(class, "reserve");
    let Body::Purge(p) = &purge.body else {
        panic!()
    };
    assert_eq!(p.scope.source_id, AW);
    assert_eq!(p.new_data_epoch, 2);
    assert_eq!(p.authorization, auth);
    assert_eq!(purge.source.as_ref().unwrap().data_epoch, 2);
}

#[test]
fn device_rename_is_sourceless() {
    let env = env();
    env.enable();
    device::rename_device(env.db(), "Masaüstü").unwrap();
    let records = env.records();
    let (r, class) = &records[0];
    assert_eq!(
        (r.body.type_name(), class.as_str()),
        ("device.rename", "normal")
    );
    assert!(r.source.is_none());
    let Body::DeviceRename(b) = &r.body else {
        panic!()
    };
    assert_eq!(b.name, "Masaüstü");
}

#[test]
fn follow_changes_queue_one_sourceless_record_each_and_nothing_when_sync_is_off() {
    use kapi_store::follows::{self, Change, Kind};
    const T1: &str = "2026-11-28T10:00:00.000000Z";
    const T2: &str = "2026-11-28T11:00:00.000000Z";
    let env = env();
    // sync off: the list changes, nothing is queued
    env.db()
        .transaction(|c| follows::put(c, Kind::Show, 7, Some("Dizi"), T1))
        .unwrap();
    assert_eq!(env.count("sync_outbox"), 0);
    assert!(!env.db().read(follows::has_pending).unwrap());
    env.enable();
    let run = |f: &dyn Fn(&kapi_store::Conn<'_>) -> kapi_store::Result<Change>| {
        env.db().transaction(|c| f(c)).unwrap()
    };
    assert_eq!(
        run(&|c| follows::put(c, Kind::Show, 8, Some("  Sekiz  "), T1)),
        Change::Done
    );
    // idempotent repeat: no second record
    assert_eq!(
        run(&|c| follows::put(c, Kind::Show, 8, None, T2)),
        Change::Unchanged
    );
    assert_eq!(
        run(&|c| follows::put(c, Kind::Movie, 9, None, T1)),
        Change::Done
    );
    assert_eq!(
        run(&|c| follows::delete(c, Kind::Movie, 9, T2)),
        Change::Done
    );
    assert_eq!(
        run(&|c| follows::delete(c, Kind::Show, 8, T2)),
        Change::Done
    );
    // a no-op drop (nothing to remove) queues nothing
    assert_eq!(
        run(&|c| follows::delete(c, Kind::Movie, 77, T2)),
        Change::Unchanged
    );
    let records = env.records();
    let bodies: Vec<_> = records
        .iter()
        .map(|(r, class)| {
            assert_eq!(
                (r.body.type_name(), class.as_str()),
                ("follow.set", "normal")
            );
            assert!(r.source.is_none());
            let Body::FollowSet(b) = &r.body else {
                panic!()
            };
            (b.kind.clone(), b.tmdb_id, b.state.clone(), b.title.clone())
        })
        .collect();
    assert_eq!(
        bodies,
        [
            ("show".into(), 8, "follow".into(), Some("Sekiz".into())),
            ("movie".into(), 9, "follow".into(), None),
            ("movie".into(), 9, "removed".into(), None),
            ("show".into(), 8, "mute".into(), Some("Sekiz".into())),
        ]
    );
    assert!(env.db().read(follows::has_pending).unwrap());
    // an imported change is applied without queueing anything
    let before = env.count("sync_outbox");
    env.db()
        .transaction_as(Origin::Remote, |c| {
            let set = kapi_sync::model::FollowSet::from_value(&json!({
                "kind": "movie", "tmdb_id": 42, "state": "follow", "title": "Gelen",
                "added_at": "2026-11-29T10:00:00.000000Z", "changed_at": "2026-11-29T10:00:00.000000Z"}))
            .unwrap();
            follows::apply_remote(c, &set, PEER)
        })
        .unwrap();
    assert_eq!(env.count("sync_outbox"), before);
    let list = env.db().read(follows::load).unwrap();
    assert_eq!(list.get(Kind::Movie, 42).unwrap().by, PEER);
}

#[test]
fn release_queues_chunks_then_handoff_and_closes_the_source_for_this_device() {
    let env = env();
    env.enable();
    env.ingest.submit_events(&[event(1, "lastfm")]).unwrap();
    env.db()
        .transaction(|c| {
            c.put_setting_json(
                "source:lastfm:state",
                &json!({"collect_since": "2026-11-01T00:00:00Z", "watermark": 5}),
            )
        })
        .unwrap();
    ownership::release(env.db(), "lastfm", PEER).unwrap();
    assert_eq!(
        env.types(),
        ["event.put", "handoff.chunk", "source.handoff"]
    );
    let records = env.records();
    let Body::SourceHandoff(h) = &records[2].0.body else {
        panic!()
    };
    assert_eq!(h.final_seq, records[2].0.seq);
    assert_eq!((h.from_generation, h.to_generation), (1, 2));
    assert_eq!(
        (h.from_device_id.as_str(), h.to_device_id.as_str()),
        (DEVICE, PEER)
    );
    let Body::HandoffChunk(chunk) = &records[1].0.body else {
        panic!()
    };
    assert_eq!(chunk.part_index, 0);
    // The released source is no longer written by this device.
    let version = env
        .db()
        .read(|c| outbox::source_version(c, LASTFM))
        .unwrap()
        .unwrap();
    assert_eq!(
        (version.owner_generation, version.owner_device_id.as_deref()),
        (2, Some(PEER))
    );
    env.ingest.submit_events(&[event(9, "lastfm")]).unwrap();
    assert_eq!(env.count("sync_outbox"), 3);
}

#[test]
fn release_to_the_server_label_is_refused_while_sync_is_on_and_rolls_back() {
    let env = env();
    env.enable();
    assert!(matches!(
        ownership::release(env.db(), "lastfm", "server"),
        Err(Error::Outbox(OutboxError::Invalid(_)))
    ));
    let owner = ownership::ownership(env.db(), "lastfm").unwrap();
    assert_eq!(owner["owner"], json!(DEVICE));
    assert_eq!(env.count("sync_outbox"), 0);
}

#[test]
fn new_store_rule_redacts_unsealed_matching_items_and_keeps_their_seq() {
    let env = env();
    env.enable();
    env.ingest.submit_events(&[event(1, "lastfm")]).unwrap();
    env.ingest
        .upsert_usage(&[usage("Gizli Uygulama", 10)])
        .unwrap();
    assert!(env.ingest.add_store_rule("artist", "Örnek Grup").unwrap());
    assert!(env.ingest.add_store_rule("app", "Gizli Uygulama").unwrap());
    assert_eq!(env.types(), ["redacted", "redacted"]);
    let seqs: Vec<u64> = env.records().iter().map(|(r, _)| r.seq).collect();
    assert_eq!(seqs, [1, 2]);
    assert!(env.records().iter().all(|(r, _)| r.source.is_none()));
}

fn sp_secret_scan(env: &Env) {
    let tasks = vec![
        task("a", "Gizli Gorev", None, false, false),
        task("b", "Zararsiz Gorev", None, false, false),
    ];
    let days = vec![day("a", "Gizli Gorev", "2026-11-15", None)];
    assert!(env.ingest.replace_productivity(&tasks, &days).unwrap());
}
fn unsealed_text(env: &Env) -> Vec<(i64, String, String)> {
    env.db()
        .read(|c| {
            c.all(
                "SELECT seq, type, CAST(payload AS TEXT) FROM sync_outbox \
                 WHERE sealed_packet_id IS NULL ORDER BY seq",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
        })
        .unwrap()
}
fn counters(env: &Env) -> (i64, i64, i64) {
    env.db()
        .read(|c| {
            Ok(c.one(
                "SELECT normal_records, normal_bytes, redact_epoch FROM sync_group",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?
            .unwrap())
        })
        .unwrap()
}
fn seal_first(env: &Env, count: u64) {
    let limits = outbox::BatchLimits {
        max_records: count,
        max_bytes: outbox::MAX_BATCH_BYTES,
    };
    let batch = env
        .db()
        .read(|c| outbox::next_batch(c, &limits))
        .unwrap()
        .unwrap();
    let bytes = b"synthetic packet".to_vec();
    let hash = hex::encode(sha2::Sha256::digest(&bytes));
    env.db()
        .transaction(|c| {
            outbox::seal(
                c,
                &outbox::SealedPacket {
                    first_seq: batch.first_seq(),
                    last_seq: batch.last_seq(),
                    hash: &hash,
                    prev_hash: outbox::ZERO_HASH,
                    header: b"{}",
                    packet: &bytes,
                    required_receivers_json: "[]",
                    batch_redact_epoch: batch.redact_epoch,
                    at: Utc::now(),
                },
            )
        })
        .unwrap();
}

#[test]
fn new_store_rule_aborts_the_unsealed_sp_generation_and_queues_a_filtered_one() {
    let env = env();
    env.enable();
    sp_secret_scan(&env);
    assert_eq!(
        env.types(),
        ["snapshot.begin", "snapshot.chunk", "snapshot.commit"]
    );
    assert!(env.ingest.add_store_rule("title", "Gizli Gorev").unwrap());
    assert_eq!(
        env.types(),
        [
            "redacted",
            "redacted",
            "snapshot.abort",
            "snapshot.begin",
            "snapshot.chunk",
            "snapshot.commit"
        ]
    );
    let records = env.records();
    let Body::SnapshotAbort(abort) = &records[2].0.body else {
        panic!()
    };
    assert_eq!((records[2].0.seq, abort.generation), (3, 1));
    assert_eq!(abort.reason.as_str(), "policy");
    let (Body::SnapshotBegin(begin), Body::SnapshotCommit(commit)) =
        (&records[3].0.body, &records[5].0.body)
    else {
        panic!()
    };
    assert_eq!(
        (begin.generation, begin.task_count, begin.day_count),
        (2, 1, 0)
    );
    assert_eq!(commit.generation, 2);
    for (seq, kind, text) in unsealed_text(&env) {
        assert!(!text.contains("Gizli"), "seq {seq} {kind} leaks");
    }
    // Counters match the rows.
    let (records_n, bytes, _) = counters(&env);
    let (sum, n): (i64, i64) = env
        .db()
        .read(|c| {
            Ok(
                c.one("SELECT SUM(bytes), COUNT(*) FROM sync_outbox", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .unwrap(),
            )
        })
        .unwrap();
    assert_eq!((records_n, bytes), (n, sum));
}

#[test]
fn non_matching_rule_leaves_the_sp_generation_intact() {
    let env = env();
    env.enable();
    sp_secret_scan(&env);
    let before = unsealed_text(&env);
    assert!(env.ingest.add_store_rule("title", "Baska Sey").unwrap());
    assert_eq!(unsealed_text(&env), before);
}

#[test]
fn sealed_sp_generation_is_history_and_untouched() {
    let env = env();
    env.enable();
    sp_secret_scan(&env);
    seal_first(&env, 3);
    assert!(env.ingest.add_store_rule("title", "Gizli Gorev").unwrap());
    // Sealed records drop their payload, so read the types straight from the table.
    let types: Vec<String> = env
        .db()
        .read(|c| {
            c.all("SELECT type FROM sync_outbox ORDER BY seq", [], |r| {
                r.get(0)
            })
        })
        .unwrap();
    assert_eq!(
        types,
        ["snapshot.begin", "snapshot.chunk", "snapshot.commit"]
    );
}

// ---- import origin ---------------------------------------------------------------------------

#[test]
fn remote_origin_writes_are_never_exported() {
    let env = env();
    env.enable();
    let remote = Ingest::new(env.db().clone()).with_origin(Origin::Remote);
    remote.submit_events(&[event(1, "lastfm")]).unwrap();
    remote.upsert_usage(&[usage("Editör", 60)]).unwrap();
    remote
        .put_snapshot(
            "trakt",
            "watchlist",
            "m1",
            &json!({"title": "Film", "type": "movie", "trakt_id": 1}),
            "g",
        )
        .unwrap();
    remote.finish_snapshots("trakt", "watchlist", "g").unwrap();
    remote.delete_source_data("lastfm").unwrap();
    assert_eq!(env.count("sync_outbox"), 0);
    assert_eq!(
        env.count("sync_group WHERE normal_records = 0 AND reserve_records = 0"),
        1
    );
    assert!(
        !env.db()
            .read(outbox::status)
            .unwrap()
            .unwrap()
            .privacy_sync_blocked
    );
    // The same transaction context drives the lower-level hooks.
    env.db()
        .transaction_as(Origin::Remote, |c| {
            assert!(Emitter::open(c, Utc::now())?.is_none());
            Ok(())
        })
        .unwrap();
    // A local write right after is exported normally.
    env.ingest.submit_events(&[event(2, "lastfm")]).unwrap();
    assert_eq!(env.count("sync_outbox"), 1);
}

// ---- backpressure ---------------------------------------------------------------------------

fn fill_normal(env: &Env) {
    env.db()
        .transaction(|c| {
            c.execute("UPDATE sync_group SET normal_records = 100000", [])
                .map(|_| ())
        })
        .unwrap();
}

#[test]
fn partial_usage_baseline_rolls_back_when_outbox_is_full() {
    const STATE_KEY: &str = "source:activitywatch:state";

    let env = env();
    let hour = Utc::parse(HOUR).unwrap();
    let initial_state = json!({"watermark": HOUR, "collect_since": AT});
    env.db()
        .transaction(|c| c.put_setting_json(STATE_KEY, &initial_state))
        .unwrap();
    env.ingest.upsert_usage(&[usage("Editör", 120)]).unwrap();
    env.enable();
    fill_normal(&env);
    let before = env.next_seq();
    let clipped = [usage("Editör", 60)];
    let read = || {
        env.db()
            .read(|c| {
                let state = c.setting_json(STATE_KEY)?.unwrap();
                let seconds: i64 = c
                    .one("SELECT seconds FROM usage_hours", [], |r| r.get(0))?
                    .unwrap();
                Ok((state, seconds))
            })
            .unwrap()
    };

    assert!(matches!(
        outbox_error(
            env.ingest
                .merge_partial_usage_hour(STATE_KEY, hour, DEVICE, &clipped)
        ),
        OutboxError::Full { .. }
    ));
    assert_eq!(read(), (initial_state, 120));
    assert_eq!(env.next_seq(), before);
    assert_eq!(env.count("sync_outbox"), 0);

    env.db()
        .transaction(|c| {
            c.execute("UPDATE sync_group SET normal_records = 0", [])?;
            Ok(())
        })
        .unwrap();
    for _ in 0..2 {
        env.ingest
            .merge_partial_usage_hour(STATE_KEY, hour, DEVICE, &clipped)
            .unwrap();
    }
    let (state, seconds) = read();
    assert_eq!(state["partial_base"]["apps"]["editör"], 120);
    assert_eq!(seconds, 180);
    assert_eq!(env.count("sync_outbox"), 1);
}

#[test]
fn full_queue_rolls_back_data_cursor_and_seq_together() {
    let env = env();
    env.enable();
    let before = env.next_seq();
    fill_normal(&env);
    assert!(matches!(
        outbox_error(env.ingest.submit_events(&[event(1, "lastfm")])),
        OutboxError::Full { .. }
    ));
    assert!(matches!(
        outbox_error(env.ingest.upsert_usage(&[usage("Editör", 60)])),
        OutboxError::Full { .. }
    ));
    assert!(matches!(
        env.ingest
            .replace_productivity(&[task("t", "Tekil", None, false, false)], &[]),
        Err(Error::Outbox(OutboxError::Full { .. }))
    ));
    assert!(matches!(
        env.ingest.put_snapshot(
            "trakt",
            "watchlist",
            "m",
            &json!({"title": "F", "type": "movie", "trakt_id": 1}),
            "g"
        ),
        Err(Error::Outbox(OutboxError::Full { .. }))
    ));
    assert_eq!(
        (
            env.count("events"),
            env.count("usage_hours"),
            env.count("source_snapshots")
        ),
        (0, 0, 0)
    );
    assert_eq!(env.next_seq(), before);
    assert_eq!(env.count("sync_outbox"), 0);
    // The SP wire generation counter is part of the rolled-back state.
    assert_eq!(
        env.count("settings WHERE key LIKE 'sync_sp_generation%'"),
        0
    );
    // Privacy actions are never refused for capacity: reserve still has room here.
    env.ingest.add_store_rule("artist", "x").unwrap();
}

#[test]
fn full_queue_rolls_back_the_baseline_cursor_with_its_rows() {
    let env = env();
    let events: Vec<Event> = (0..10).map(|i| event(i, "lastfm")).collect();
    env.ingest.submit_events(&events).unwrap();
    env.enable();
    let now = Utc::now();
    env.db()
        .transaction(|c| hooks::baseline_start(c, LASTFM, now))
        .unwrap();
    env.db()
        .transaction(|c| hooks::baseline_step(c, LASTFM, 4, now))
        .unwrap();
    let state = env
        .db()
        .read(|c| hooks::baseline_state(c, LASTFM))
        .unwrap()
        .unwrap();
    fill_normal(&env);
    let err = env
        .db()
        .transaction(|c| hooks::baseline_step(c, LASTFM, 4, now))
        .unwrap_err();
    assert!(matches!(err, Error::Outbox(OutboxError::Full { .. })));
    let after = env
        .db()
        .read(|c| hooks::baseline_state(c, LASTFM))
        .unwrap()
        .unwrap();
    assert_eq!(state, after, "cursor did not move");
    assert_eq!(env.count("sync_outbox"), 4);
}

// ---- baseline -------------------------------------------------------------------------------

#[test]
fn baseline_of_thousands_of_events_resumes_after_reopen_without_gaps_or_duplicates() {
    let mut env = env();
    let events: Vec<Event> = (0..3000).map(|i| event(i, "lastfm")).collect();
    env.ingest.submit_events(&events).unwrap();
    assert_eq!(
        env.count("sync_outbox"),
        0,
        "history written before sync is enabled stays out"
    );
    env.enable();
    let now = Utc::now();
    env.db()
        .transaction(|c| hooks::baseline_start(c, LASTFM, now))
        .unwrap();
    let mut steps = 0;
    loop {
        if steps == 5 {
            // Crash/restart in the middle: only the stored cursor survives.
            let path = env.db().path().to_path_buf();
            env.db().close();
            let db = Arc::new(Database::open(env.st.vault.clone(), path).unwrap());
            env.st.db = db.clone();
            env.ingest = Ingest::new(db);
            let state = env
                .db()
                .read(|c| hooks::baseline_state(c, LASTFM))
                .unwrap()
                .unwrap();
            assert_eq!(state.phase, "events");
            assert!(!state.cursor.is_empty());
        }
        steps += 1;
        match env
            .db()
            .transaction(|c| hooks::baseline_step(c, LASTFM, 256, now))
            .unwrap()
        {
            BaselineProgress::Continue { rows } => assert!(rows <= 256),
            BaselineProgress::Done { final_head } => {
                assert_eq!(final_head, 3000);
                break;
            }
        }
        assert!(steps < 100);
    }
    assert!(steps >= 13);
    // Done is stable and idempotent.
    assert_eq!(
        env.db()
            .transaction(|c| hooks::baseline_step(c, LASTFM, 256, now))
            .unwrap(),
        BaselineProgress::Done { final_head: 3000 }
    );
    let records = env.records();
    assert_eq!(records.len(), 3000);
    let mut ids = std::collections::BTreeSet::new();
    for (index, (record, _)) in records.iter().enumerate() {
        assert_eq!(record.seq, index as u64 + 1, "contiguous seq");
        let Body::EventPut(put) = &record.body else {
            panic!()
        };
        assert!(
            ids.insert(put.event.id.clone()),
            "duplicate event in the baseline"
        );
    }
    let stored: Vec<String> = env
        .db()
        .read(|c| c.all("SELECT id FROM events ORDER BY id", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(ids.into_iter().collect::<Vec<_>>(), stored);
    env.db().read(outbox::verify).unwrap();
}

#[test]
fn baseline_covers_usage_snapshots_and_one_sp_generation_and_honours_rules() {
    let env = env();
    env.ingest
        .upsert_usage(&[usage("Editör", 600), usage("Gizli", 5)])
        .unwrap();
    assert!(sp_scan(&env));
    env.ingest
        .put_snapshot(
            "trakt",
            "watchlist",
            "m1",
            &json!({"title": "Film", "type": "movie", "trakt_id": 1}),
            "g1",
        )
        .unwrap();
    env.ingest
        .put_snapshot(
            "trakt",
            "watchlist",
            "m2",
            &json!({"title": "Gizli Film", "type": "movie", "trakt_id": 2}),
            "g1",
        )
        .unwrap();
    env.ingest.add_store_rule("title", "gizli film").unwrap();
    env.ingest.add_store_rule("app", "gizli").unwrap();
    env.enable();
    let now = Utc::now();
    for id in [AW, SP, TRAKT] {
        env.db()
            .transaction(|c| hooks::baseline_start(c, id, now))
            .unwrap();
        while let BaselineProgress::Continue { .. } = env
            .db()
            .transaction(|c| hooks::baseline_step(c, id, 256, now))
            .unwrap()
        {}
    }
    assert_eq!(
        env.types(),
        [
            "usage.replace",
            "snapshot.begin",
            "snapshot.chunk",
            "snapshot.commit",
            "source_snapshot.put"
        ]
    );
    let records = env.records();
    let Body::UsageReplace(u) = &records[0].0.body else {
        panic!()
    };
    assert_eq!(u.rows.len(), 1, "never-store rule applies to the baseline");
    let Body::SourceSnapshotPut(p) = &records[4].0.body else {
        panic!()
    };
    assert_eq!(p.key, "m1");
}

#[test]
fn baseline_requires_a_started_registered_enabled_state() {
    let env = env();
    let now = Utc::now();
    assert_eq!(
        outbox_error(
            env.db()
                .transaction(|c| hooks::baseline_step(c, LASTFM, 1, now))
        ),
        OutboxError::NotEnabled
    );
    env.enable();
    assert!(matches!(
        outbox_error(
            env.db()
                .transaction(|c| hooks::baseline_step(c, LASTFM, 1, now))
        ),
        OutboxError::Invalid(_)
    ));
    assert_eq!(
        outbox_error(env.db().transaction(|c| hooks::baseline_start(
            c,
            "66666666-6666-4666-8666-666666666666",
            now
        ))),
        OutboxError::UnknownSource
    );
}
