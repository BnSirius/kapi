//! C -> B migration (roadmap 6.7, SENKRON-PROTOKOL §9): a desktop group member hands its cloud
//! sources to the VDS (`role = server`) after its history reached the server.
//!
//! * **History** needs no second format: it is the desktop's own packet log (the baseline of
//!   every source it owns, then live records) pushed with the normal HTTPS push (6.4). Sealed
//!   packets are never deleted, the push is bounded (16 per round, 4 MiB each), resumable (the
//!   server's signed receipt is the position) and idempotent (same hash -> `duplicate`).
//! * **Ownership** moves with the existing handoff: [`release_in`](crate::ownership::release_in)
//!   queues the `handoff.chunk`/`source.handoff` records and, in the same transaction, the owner
//!   commits the root-signed `handoff` grant naming them. Only the group owner device can do
//!   this; a cloud source held by another desktop is reported, never forced.
//! * **Secrets** never move: the release wipes them, the server installs the cursor and shows
//!   `needs_reconnect` until its operator enters credentials.
//!
//! Dry-run by default: [`plan`] is read-only; [`apply`] is the only writer.
use crate::ownership::{self, ownership_in};
use crate::sync_control as control;
use crate::sync_outbox as outbox;
use crate::sync_state::{self, PushTarget};
use crate::{device, Conn, Database, Error, Result};
use kapi_model::Utc;

/// Cloud sources that move to the server. ActivityWatch and Super Productivity stay with the
/// desktops (K5); `scrobble` is the local scrobble receiver and is not a collector.
pub(crate) const CLOUD: [&str; 8] = [
    "lastfm",
    "listenbrainz",
    "trakt",
    "steam",
    "retroachievements",
    "hardcover",
    "maloja",
    "koito",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Move {
    /// Held here and granted by the control chain: can move now.
    Movable,
    /// Already owned by the server (nothing to do).
    Done,
    /// Held by another desktop: that device must run the migration.
    OtherDevice(String),
    /// Released, the server has not taken it over yet.
    InFlight,
    /// No source id in the control chain (sync baseline never started for it).
    NoGrant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLine {
    pub source: String,
    pub state: Move,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// This device is the group owner (only it can sign grants).
    pub group_owner: bool,
    /// The one active server device (or the requested one), `None` with the reason in `problem`.
    pub server_device: Option<String>,
    pub problem: Option<&'static str>,
    pub push_target: Option<PushTarget>,
    /// Records ever queued by this device and the position the server acknowledged.
    pub head: u64,
    pub acked_through: u64,
    pub queue_records: u64,
    /// `(source, phase)` of baselines (history export) still running.
    pub baseline: Vec<(String, String)>,
    /// History is fully on the server: baselines done, nothing queued, receipt covers the head.
    pub history_ready: bool,
    pub sources: Vec<SourceLine>,
}

/// The active `server` device (or `wanted`, which must be an active non-self member).
pub fn server_device(
    c: &Conn<'_>,
    wanted: Option<&str>,
) -> Result<std::result::Result<String, &'static str>> {
    let me = device::device_id_in(c)?;
    let rows: Vec<(String, String)> = c.all(
        "SELECT device_id, role FROM sync_devices WHERE status = 'active' AND device_id != ? \
         ORDER BY admitted_revision, device_id",
        [me.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let found: Vec<&String> = rows
        .iter()
        .filter(|(id, role)| match wanted {
            Some(w) => id == w,
            None => role == "server",
        })
        .map(|(id, _)| id)
        .collect();
    Ok(match found.as_slice() {
        [one] => Ok((*one).clone()),
        _ if wanted.is_some() => Err("Bu kimlikte etkin bir cihaz grupta yok"),
        _ => Err("Grupta tam olarak bir etkin sunucu cihazı yok (`--server-device` ver)"),
    })
}

/// Read-only: what a migration would do right now.
pub fn plan(c: &Conn<'_>, wanted_server: Option<&str>) -> Result<Option<Plan>> {
    let Some(queue) = outbox::status(c)? else {
        return Ok(None);
    };
    let me = device::device_id_in(c)?;
    let (server, problem) = match server_device(c, wanted_server)? {
        Ok(id) => (Some(id), None),
        Err(reason) => (None, Some(reason)),
    };
    let push_target = sync_state::push_target(c)?;
    let acked_through = match &server {
        Some(server) => c
            .one(
                "SELECT applied_seq FROM sync_receipts WHERE receiver = ? AND author = ? \
                 AND signed IS NOT NULL",
                [server.as_str(), me.as_str()],
                |r| r.get::<_, i64>(0),
            )?
            .unwrap_or(0) as u64,
        None => 0,
    };
    let baseline = sync_state::status(c)?
        .map(|s| s.baseline)
        .unwrap_or_default();
    let head = queue.head;
    let queue_records = queue.depth();
    let history_ready = server.is_some()
        && baseline.is_empty()
        && queue_records == 0
        && head > 0
        && acked_through >= head;
    let mut sources = Vec::new();
    for source in CLOUD {
        let version: Option<(Option<String>, i64)> = c.one(
            "SELECT owner_device_id, owner_generation FROM sync_source_versions WHERE source = ?",
            [source],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (local_owner, _) = ownership_in(c, source)?;
        let state = match (&version, &server) {
            (None, _) => Move::NoGrant,
            (Some((Some(owner), _)), Some(s)) if owner == s => Move::Done,
            (Some(_), _) if local_owner.is_none() => Move::InFlight,
            (Some((Some(owner), _)), _) if *owner != me => Move::OtherDevice(owner.clone()),
            (Some(_), _) if local_owner.as_deref() == Some(me.as_str()) => Move::Movable,
            (Some(_), _) => Move::NoGrant,
        };
        sources.push(SourceLine {
            source: source.to_owned(),
            state,
        });
    }
    Ok(Some(Plan {
        group_owner: control::is_owner(c)?,
        server_device: server,
        problem,
        push_target,
        head,
        acked_through,
        queue_records,
        baseline,
        history_ready,
        sources,
    }))
}

/// Hand one cloud source to `server`: release + the owner's `handoff` grant, one transaction.
fn handoff_one(c: &Conn<'_>, source: &str, server: &str, at: Utc) -> Result<()> {
    let me = device::device_id_in(c)?;
    let (source_id, wire): (String, i64) = c
        .one(
            "SELECT source_id, owner_generation FROM sync_source_versions \
             WHERE source = ? AND owner_device_id = ?",
            [source, me.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
        .ok_or_else(|| Error::Conflict("Kaynak bu cihazda değil".into()))?;
    ownership::release_in(c, source, server, &me, |c, (handoff_id, final_seq)| {
        control::owner_grant_handoff(
            c,
            &source_id,
            source,
            &me,
            server,
            wire as u64,
            handoff_id,
            *final_seq,
            at,
        )
    })?;
    Ok(())
}

/// What [`apply`] did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Applied {
    pub moved: Vec<String>,
    /// Sources the server already owns (an earlier run finished them; not touched again).
    pub already: Vec<String>,
    /// Sources whose handoff failed: `(source, short code)`. The code is a fixed word, never the
    /// error text, so no secret or path can reach a log or a terminal. The failed source's own
    /// transaction rolled back; the loop went on with the others.
    pub failed: Vec<(String, &'static str)>,
    /// Why nothing (more) moved, when it did not.
    pub waiting: Option<&'static str>,
}

/// Fixed, secret-free word for a failed handoff.
fn error_code(error: &Error) -> &'static str {
    match error {
        Error::Locked => "LOCKED",
        Error::Conflict(_) => "CONFLICT",
        Error::Value(_) => "VALUE",
        Error::Outbox(_) => "OUTBOX",
        Error::QueryBudget => "BUDGET",
        Error::Io(_) => "IO",
        Error::Database(_) => "DATABASE",
        _ => "INTERNAL",
    }
}

/// Move every movable cloud source, one transaction each; a source that fails is skipped (its
/// transaction rolled back, recorded in `failed`) and the rest still move. Refuses (without touching anything)
/// unless this device is the group owner, a server device is known, the push target points at
/// it and the history is fully acknowledged. Safe to repeat: finished sources are `Done`.
pub fn apply(db: &Database, wanted_server: Option<&str>, at: Utc) -> Result<Applied> {
    let plan = db
        .read(|c| plan(c, wanted_server))?
        .ok_or_else(|| Error::Conflict("Senkron kapalı".into()))?;
    let mut out = Applied {
        already: plan
            .sources
            .iter()
            .filter(|l| l.state == Move::Done)
            .map(|l| l.source.clone())
            .collect(),
        ..Applied::default()
    };
    if !plan.group_owner {
        out.waiting = Some("Devri yalnız grup sahibi cihaz imzalayabilir");
        return Ok(out);
    }
    let Some(server) = plan.server_device.clone() else {
        out.waiting = plan.problem;
        return Ok(out);
    };
    if plan
        .push_target
        .as_ref()
        .map(|t| t.server_device_id.as_str())
        != Some(server.as_str())
    {
        out.waiting = Some("HTTPS hedefi bu sunucuya ayarlı değil (`kapi sync push-target`)");
        return Ok(out);
    }
    if !plan.history_ready {
        out.waiting = Some("Geçmiş henüz sunucuya tamamen ulaşmadı");
        return Ok(out);
    }
    for line in plan.sources.iter().filter(|l| l.state == Move::Movable) {
        match db.transaction(|c| handoff_one(c, &line.source, &server, at)) {
            Ok(()) => out.moved.push(line.source.clone()),
            Err(error) => out.failed.push((line.source.clone(), error_code(&error))),
        }
    }
    Ok(out)
}
