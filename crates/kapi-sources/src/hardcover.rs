//! Bounded, read-only Hardcover library sweeps over GraphQL (Python `sources/hardcover.py`);
//! user data is written only through [`Ingest`](kapi_store::ingest::Ingest).
//!
//! The library is walked one book per request in `user_books.id` order under a fixed
//! ceiling taken at the start of the sweep, so concurrent additions cannot move the target;
//! each page of reads is written as one critical section together with its readiness check
//! ([`Database::exclusive`]).
use crate::common::{load_state, pause_epoch, save_state};
use crate::error::{PollError, PollResult, RunnerResult, SourceError};
use crate::http::{exchange, py_int, BoxFuture, Method, ReadError, Request, Transport};
use crate::json::{as_int, parse_unique};
use crate::settings::{err, Fields, Settings};
use crate::source::{
    ConfigureEffects, ConnectionContext, Sleeper, Source, SourceContext, SourceStatus, State,
};
use kapi_model::{py_len, py_strip, Event, Utc};
use kapi_store::ingest::Ingest;
use kapi_store::{Conn, Database};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

pub const ENDPOINT: &str = "https://api.hardcover.app/v1/graphql";
pub const SECRET_NAME: &str = "source:hardcover:token";
pub const STATE_KEY: &str = "source:hardcover:state";
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const READ_PAGE_SIZE: usize = 50;
const PAGES_PER_ROUND: usize = 4;
const MAX_BOOKS: i64 = 10_000;
const MAX_READS_PER_BOOK: i64 = 10_000;
const ROUND_TIMEOUT: Duration = Duration::from_secs(30);
const INT_MAX: i64 = 2_i64.pow(31) - 1;
const CONNECTION_QUERY: &str = "query KapiConnection { me(limit: 1) { id } }";
const ME_QUERY: &str =
    "query KapiMe {\n  me(limit: 1) { id user_books(limit: 1, order_by: {id: desc}) { id } }\n}";
const LIBRARY_QUERY: &str = "query KapiLibrary($user: Int!, $where: user_books_bool_exp!, $read: Int!) {\n  user_books(where: {_and: [{user_id: {_eq: $user}}, $where]},\n             order_by: {id: asc}, limit: 1) {\n    id user_id book_id status_id rating updated_at\n    book { id title }\n    user_book_reads(where: {id: {_gt: $read}}, order_by: {id: asc}, limit: 50) {\n      id user_book_id finished_at finished_at_precision\n    }\n  }\n}";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn invalid() -> PollError {
    SourceError::new("hardcover_invalid_response").into()
}

/// Round failure with response-validation failures folded in (`?` on `Option`/checks).
struct Fail(PollError);
impl From<PollError> for Fail {
    fn from(e: PollError) -> Self {
        Self(e)
    }
}
impl From<SourceError> for Fail {
    fn from(e: SourceError) -> Self {
        Self(e.into())
    }
}
impl From<kapi_store::Error> for Fail {
    fn from(e: kapi_store::Error) -> Self {
        Self(e.into())
    }
}
impl From<kapi_model::ModelError> for Fail {
    fn from(e: kapi_model::ModelError) -> Self {
        Self(e.into())
    }
}
type R<T> = Result<T, Fail>;
/// A parsed library book: its id, the book record and its read entries.
type ParsedBook = (i64, Value, Vec<Map<String, Value>>);
fn bad<T>() -> R<T> {
    Err(Fail(invalid()))
}

// ---- validators ------------------------------------------------------------------------

fn object(value: Option<&Value>) -> R<&Map<String, Value>> {
    match value.and_then(Value::as_object) {
        Some(o) => Ok(o),
        None => bad(),
    }
}
fn integer(value: Option<&Value>, minimum: i64, maximum: i64) -> R<i64> {
    match value.and_then(as_int) {
        Some(n) if (minimum..=maximum).contains(&n) => Ok(n),
        _ => bad(),
    }
}
fn text(value: Option<&Value>) -> R<String> {
    match value.and_then(Value::as_str) {
        Some(s) if !py_strip(s).is_empty() && py_len(s) <= 500 => Ok(py_strip(s).to_owned()),
        _ => bad(),
    }
}
/// `YYYY-MM-DD` (ASCII) naming a real calendar day.
fn date(value: Option<&Value>) -> R<Utc> {
    let Some(s) = value.and_then(Value::as_str) else {
        return bad();
    };
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !digits(0..4)
        || !digits(5..7)
        || !digits(8..10)
    {
        return bad();
    }
    let part = |r: std::ops::Range<usize>| s[r].parse::<i64>().unwrap_or(0);
    match Utc::from_civil(part(0..4), part(5..7), part(8..10), 0, 0, 0, 0) {
        Some(day) if part(0..4) >= 1 => Ok(day),
        _ => bad(),
    }
}
fn rating(value: Option<&Value>) -> R<Value> {
    let number = match value {
        None | Some(Value::Null) => return Ok(Value::Null),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let b = s.as_bytes();
            let ok = !b.is_empty()
                && (b'0'..=b'5').contains(&b[0])
                && (b.len() == 1
                    || ((3..=10).contains(&b.len())
                        && b[1] == b'.'
                        && b[2..].iter().all(u8::is_ascii_digit)));
            if !ok {
                return bad();
            }
            s.parse().unwrap_or(f64::NAN)
        }
        _ => return bad(),
    };
    if !number.is_finite() || !(0.0..=5.0).contains(&number) {
        return bad();
    }
    Ok(Value::from(number))
}

/// Python `_token`: surrounding space and a `Bearer ` prefix are dropped.
fn token(value: &Value) -> RunnerResult<String> {
    let bad = || err("Geçersiz Hardcover token");
    let s = value.as_str().ok_or_else(bad)?;
    let mut s = py_strip(s);
    if s.len() >= 7 && s.is_char_boundary(7) && s[..7].eq_ignore_ascii_case("bearer ") {
        s = &s[7..];
    }
    // Accept PATs and older tokens without guessing their private format.
    if !(1..=4096).contains(&py_len(s)) || s.chars().any(|c| !('!'..='~').contains(&c)) {
        return Err(bad());
    }
    Ok(s.to_owned())
}

fn retry_after(now: Utc, header: Option<&str>) -> Utc {
    let seconds = if let Some(n) = header.and_then(py_int) {
        n.clamp(i64::MIN as i128, i64::MAX as i128) as i64
    } else if let Some(at) = header.and_then(crate::superproductivity::http_date) {
        at.micros_since(now) / 1_000_000
    } else {
        60
    };
    now.checked_add_seconds(seconds.clamp(1, 3600))
        .unwrap_or(Utc::MAX)
}

// ---- source ----------------------------------------------------------------------------

struct Env<'a> {
    db: &'a Database,
    transport: &'a Arc<dyn Transport>,
    sleep: &'a Sleeper,
    clock: &'a (dyn Fn() -> Utc + Send + Sync),
    live: Option<&'a SourceContext>,
}
impl<'a> Env<'a> {
    fn of(ctx: &'a SourceContext) -> Self {
        Self {
            db: &ctx.db,
            transport: &ctx.transport,
            sleep: &ctx.sleep,
            clock: ctx.clock.as_ref(),
            live: Some(ctx),
        }
    }
    fn now(&self) -> Utc {
        (self.clock)()
    }
}

pub struct Hardcover {
    generation: AtomicU64,
    http_lock: tokio::sync::Mutex<()>,
    poll_lock: tokio::sync::Mutex<()>,
    retry_at: Mutex<Option<Utc>>,
    requested: AtomicBool,
}
impl Default for Hardcover {
    fn default() -> Self {
        Self::new()
    }
}

impl Hardcover {
    pub fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            http_lock: tokio::sync::Mutex::new(()),
            poll_lock: tokio::sync::Mutex::new(()),
            retry_at: Mutex::new(None),
            requested: AtomicBool::new(false),
        }
    }
    fn gen(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Python `_ready`. Also detects pause → resume entirely within one HTTP request (epoch).
    fn ready(&self, env: &Env<'_>, generation: u64, epoch: Option<i64>) -> PollResult {
        env.db.read(|_| Ok(()))?;
        if generation != self.gen() {
            return Err(PollError::Suspended);
        }
        if let (Some(epoch), Some(ctx)) = (epoch, env.live) {
            if !ctx.is_active()
                || !ctx.settings.enabled()
                || ctx.ingest.is_paused()?
                || pause_epoch(&ctx.db)? != epoch
            {
                return Err(PollError::Suspended);
            }
        }
        Ok(())
    }

    async fn request(
        &self,
        env: &Env<'_>,
        token: &str,
        query: &str,
        variables: Value,
        generation: u64,
        epoch: Option<i64>,
    ) -> R<Map<String, Value>> {
        let _http = self.http_lock.lock().await;
        self.ready(env, generation, epoch)?;
        if epoch.is_some() && lock(&self.retry_at).is_some_and(|at| env.now() < at) {
            return Err(SourceError::degraded("hardcover_rate_limited").into());
        }
        if self.requested.load(Ordering::SeqCst) {
            (env.sleep)(1).await;
            self.ready(env, generation, epoch)?;
        }
        self.requested.store(true, Ordering::SeqCst);
        let agent = format!("kapi/{} (Hardcover source)", crate::VERSION);
        let bearer = format!("Bearer {token}");
        let mut request = Request::new(
            Method::Post,
            Url::parse(ENDPOINT).map_err(|_| invalid())?,
            &[
                ("authorization", &bearer),
                ("content-type", "application/json"),
                ("user-agent", &agent),
            ],
        );
        request.json = Some(json!({"query": query, "variables": variables}));
        let outcome = exchange(env.transport.as_ref(), request, MAX_RESPONSE_BYTES, |s| {
            s == 200
        })
        .await;
        let exchanged = match outcome {
            Ok(x) => x,
            Err(_) => return Err(SourceError::unreachable("hardcover_unavailable").into()),
        };
        self.ready(env, generation, epoch)?;
        match exchanged.status {
            429 => {
                if epoch.is_some() {
                    *lock(&self.retry_at) = Some(retry_after(
                        env.now(),
                        exchanged.headers.get("retry-after").as_deref(),
                    ));
                }
                return Err(SourceError::degraded("hardcover_rate_limited").into());
            }
            401 | 403 => {
                let reason = if exchanged.status == 401 {
                    "hardcover_invalid_token"
                } else {
                    "hardcover_forbidden"
                };
                return Err(SourceError::degraded(reason).into());
            }
            200 => {}
            other => {
                return Err(SourceError::with("hardcover_http_error", other >= 500, false).into())
            }
        }
        let raw = match exchanged.body {
            Some(Ok(raw)) => raw,
            Some(Err(ReadError::Rejected | ReadError::Transport)) | None => return bad(),
        };
        self.ready(env, generation, epoch)?;
        let Ok(Value::Object(mut result)) = parse_unique(&raw) else {
            return bad();
        };
        if let Some(errors) = result.get("errors") {
            let Some(errors) = errors.as_array() else {
                return bad();
            };
            if !errors.is_empty() {
                // Partial data is never committed. Remote text is never returned/logged.
                let mut codes = Vec::new();
                for e in errors {
                    let e = object(Some(e))?;
                    match e.get("extensions") {
                        None => codes.push(None),
                        Some(Value::Object(ext)) => {
                            codes.push(ext.get("code").and_then(Value::as_str));
                        }
                        Some(_) => {}
                    }
                }
                if codes
                    .iter()
                    .flatten()
                    .any(|c| ["invalid-jwt", "access-denied", "UNAUTHENTICATED"].contains(c))
                {
                    return Err(SourceError::degraded("hardcover_invalid_token").into());
                }
                return Err(SourceError::new("hardcover_graphql_error").into());
            }
        }
        match result.remove("data") {
            Some(Value::Object(data)) => Ok(data),
            _ => bad(),
        }
    }

    /// Python `_me`: the account row and its id.
    fn me(data: &Map<String, Value>) -> R<(&Map<String, Value>, i64)> {
        match data.get("me") {
            Some(Value::Array(rows)) if rows.is_empty() => {
                Err(SourceError::degraded("hardcover_auth_required").into())
            }
            Some(Value::Array(rows)) if rows.len() == 1 => {
                let row = object(rows.first())?;
                Ok((row, integer(row.get("id"), 1, INT_MAX)?))
            }
            _ => bad(),
        }
    }

    /// Python `_book`: `(user_book id, book payload, parsed reads)`.
    fn book(raw: &Value, user: i64, after_read: i64) -> R<ParsedBook> {
        let raw = object(Some(raw))?;
        let ident = integer(raw.get("id"), 1, INT_MAX)?;
        let book_id = integer(raw.get("book_id"), 1, INT_MAX)?;
        if integer(raw.get("user_id"), 1, INT_MAX)? != user {
            return bad();
        }
        let book = object(raw.get("book"))?;
        if integer(book.get("id"), 1, INT_MAX)? != book_id {
            return bad();
        }
        let title = text(book.get("title"))?;
        let status = integer(raw.get("status_id"), 1, INT_MAX)?;
        let names = [
            "unsupported",
            "want_to_read",
            "reading",
            "read",
            "paused",
            "did_not_finish",
            "ignored",
        ];
        let mut payload = json!({
            "title": title,
            "hardcover_user_id": user,
            "hardcover_user_book_id": ident,
            "hardcover_book_id": book_id,
            "status_id": status,
            "status": usize::try_from(status).ok().filter(|s| (1..=6).contains(s)).map_or(names[0], |s| names[s]),
            "rating": rating(raw.get("rating"))?,
            "rating_scale": 5,
            "rating_time_known": false,
        });
        // updated_at is a library update, never a completion/rating timestamp.
        if let Some(value) = raw.get("updated_at").filter(|v| !v.is_null()) {
            let at = value
                .as_str()
                .filter(|s| s.len() <= 64)
                .and_then(|s| Utc::parse(s).ok());
            match at {
                Some(at) => payload["source_updated_at"] = at.timestamp().into(),
                None => return bad(),
            }
        }
        let reads = match raw.get("user_book_reads") {
            Some(Value::Array(reads)) if reads.len() <= READ_PAGE_SIZE => reads,
            _ => return bad(),
        };
        let mut parsed = Vec::new();
        let mut previous = after_read;
        for item in reads {
            let item = object(Some(item))?;
            let rid = integer(item.get("id"), 1, INT_MAX)?;
            if rid <= previous || integer(item.get("user_book_id"), 1, INT_MAX)? != ident {
                return bad();
            }
            previous = rid;
            let precision = item.get("finished_at_precision").filter(|v| !v.is_null());
            if let Some(p) = precision {
                integer(Some(p), 0, INT_MAX)?;
            }
            let finished = item.get("finished_at").filter(|v| !v.is_null());
            if let Some(f) = finished {
                date(Some(f))?;
            }
            let time_precision = match precision.and_then(Value::as_i64) {
                Some(0) => "unknown",
                Some(1) => "day",
                Some(2) => "month",
                Some(3) => "year",
                _ => "unspecified",
            };
            let mut read = Map::new();
            for (k, v) in [
                ("title", Value::from(title.clone())),
                ("hardcover_user_id", user.into()),
                ("hardcover_user_book_id", ident.into()),
                ("hardcover_book_id", book_id.into()),
                ("hardcover_read_id", rid.into()),
                (
                    "source_finished_at",
                    finished.cloned().unwrap_or(Value::Null),
                ),
                (
                    "source_finished_at_precision",
                    precision.cloned().unwrap_or(Value::Null),
                ),
                ("time_precision", time_precision.into()),
            ] {
                read.insert(k.into(), v);
            }
            parsed.push(read);
        }
        Ok((ident, payload, parsed))
    }

    fn day_paused(ctx: &SourceContext, day: Utc) -> PollResult<bool> {
        for hour in 0..24 {
            let at = day.checked_add_seconds(hour * 3600).ok_or_else(invalid)?;
            if ctx.ingest.usage_hour_paused(at)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn read_event(&self, ctx: &SourceContext, payload: &Map<String, Value>) -> R<Option<Event>> {
        let finished = payload.get("source_finished_at").filter(|v| !v.is_null());
        let user = payload["hardcover_user_id"].as_i64().unwrap_or(0);
        let read = payload["hardcover_read_id"].as_i64().unwrap_or(0);
        let key = format!("hardcover:read:{user}:{read}");
        let stored: Option<(String, String)> = ctx.db.read(|c| {
            c.one(
                "SELECT title, started_at FROM events WHERE dedup_key = ? AND source = ?",
                [key.as_str(), "hardcover"],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })?;
        // Null/unknown precision is not silently promoted to an exact calendar day.
        let day = match finished {
            Some(f) if payload["time_precision"] == "day" => Some(date(Some(f))?),
            _ => None,
        };
        let today = ctx.now().micros().div_euclid(86_400_000_000);
        let current = day.is_some_and(|d| d.micros().div_euclid(86_400_000_000) <= today);
        if current && Self::day_paused(ctx, day.unwrap_or(Utc::MIN))? {
            return Ok(None);
        }
        if !current && stored.is_none() {
            return Ok(None);
        }
        let mut at = if current { day } else { None };
        let mut meta: Map<String, Value> = payload
            .iter()
            .filter(|(k, _)| *k != "title")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        meta.insert("timestamp_basis".into(), "calendar_date_utc_anchor".into());
        meta.insert("source_timezone".into(), "unknown".into());
        meta.insert("source_title".into(), payload["title"].clone());
        meta.insert("source_completion_current".into(), current.into());
        // Ingest preserves stored title/started_at. Keep its identity stable and expose
        // corrections in metadata + the authoritative book_read snapshot instead.
        let mut title = payload["title"].clone();
        if let Some((stored_title, original)) = stored {
            title = stored_title.into();
            let original = Utc::parse(&original).map_err(|_| invalid())?;
            meta.insert("timeline_time_stale".into(), (Some(original) != at).into());
            at = Some(original);
        } else {
            meta.insert("timeline_time_stale".into(), false.into());
        }
        Ok(Some(Event::from_value(&json!({
            "kind": "instant", "type": "read", "source": "hardcover",
            "device_id": kapi_store::device::device_id(&ctx.db)?,
            "dedup_key": key, "title": title,
            "started_at": at.map(Utc::json), "meta": meta,
        }))?))
    }

    async fn round(&self, ctx: &SourceContext, generation: u64, epoch: i64) -> R<()> {
        let env = Env::of(ctx);
        let Some(secret) = ctx.db.secret(SECRET_NAME)?.map(|s| s.to_string()) else {
            return Err(SourceError::degraded("hardcover_auth_required").into());
        };
        let data = self
            .request(&env, &secret, ME_QUERY, json!({}), generation, Some(epoch))
            .await?;
        let (me, user) = Self::me(&data)?;
        let ceiling = match me.get("user_books") {
            Some(Value::Array(newest)) if newest.len() <= 1 => match newest.first() {
                Some(row) => integer(object(Some(row))?.get("id"), 1, INT_MAX)?,
                None => 0,
            },
            _ => return bad(),
        };
        let mut state = match load_state(&ctx.db, STATE_KEY)? {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        if state.get("user_id").is_some_and(|u| *u != json!(user)) {
            state = Map::new();
        }
        state.insert("user_id".into(), user.into());
        let mut job = match state.get("pending") {
            Some(Value::Object(job)) => job.clone(),
            _ => {
                let job = json!({
                    "after": 0, "book": 0, "read_after": 0, "read_count": 0, "books": 0,
                    "ceiling": ceiling, "started_at": ctx.now().timestamp(),
                    "generation": kapi_store::new_id()?,
                });
                let Value::Object(job) = job else {
                    return bad();
                };
                job
            }
        };
        state.insert("pending".into(), Value::Object(job.clone()));
        let num = |job: &Map<String, Value>, key: &str| -> PollResult<i64> {
            job.get(key)
                .and_then(Value::as_i64)
                .ok_or_else(|| PollError::Other(format!("job.{key}")))
        };
        let mut complete = num(&job, "ceiling")? == 0;
        for _ in 0..PAGES_PER_ROUND {
            if complete {
                break;
            }
            let (book, after, ceil) = (
                num(&job, "book")?,
                num(&job, "after")?,
                num(&job, "ceiling")?,
            );
            let filter = if book != 0 {
                json!({"id": {"_eq": book}})
            } else {
                json!({"id": {"_gt": after, "_lte": ceil}})
            };
            let data = self
                .request(
                    &env,
                    &secret,
                    LIBRARY_QUERY,
                    json!({"user": user, "where": filter, "read": num(&job, "read_after")?}),
                    generation,
                    Some(epoch),
                )
                .await?;
            let rows = match data.get("user_books") {
                Some(Value::Array(rows)) if rows.len() <= 1 => rows,
                _ => return bad(),
            };
            self.ready(&env, generation, Some(epoch))?;
            let Some(row) = rows.first() else {
                if book != 0 {
                    // The in-progress book was removed remotely.
                    job.insert("after".into(), book.into());
                    for key in ["book", "read_after", "read_count"] {
                        job.insert(key.into(), 0.into());
                    }
                    state.insert("pending".into(), Value::Object(job.clone()));
                    save_state(&ctx.db, STATE_KEY, &Value::Object(state.clone()))?;
                    continue;
                }
                complete = true;
                break;
            };
            let (ident, book_payload, reads) = Self::book(row, user, num(&job, "read_after")?)?;
            if (book != 0 && ident != book) || !(after < ident && ident <= ceil) {
                return bad();
            }
            if num(&job, "books")? >= MAX_BOOKS
                || num(&job, "read_count")? + reads.len() as i64 > MAX_READS_PER_BOOK
            {
                return Err(SourceError::degraded("hardcover_sync_limit").into());
            }
            // Validate and prepare the entire page before writing it.
            let mut events = Vec::new();
            for payload in &reads {
                if let Some(event) = self.read_event(ctx, payload)? {
                    events.push(event);
                }
            }
            let generation_id = job
                .get("generation")
                .and_then(Value::as_str)
                .ok_or_else(|| PollError::Other("job.generation".into()))?
                .to_owned();
            ctx.db.exclusive(|| -> R<()> {
                self.ready(&env, generation, Some(epoch))?;
                ctx.ingest.put_snapshot(
                    "hardcover",
                    "book",
                    &format!("{user}:{ident}"),
                    &book_payload,
                    &generation_id,
                )?;
                for payload in &reads {
                    ctx.ingest.put_snapshot(
                        "hardcover",
                        "book_read",
                        &format!("{user}:{}", payload["hardcover_read_id"]),
                        &Value::Object(payload.clone()),
                        &generation_id,
                    )?;
                }
                ctx.ingest.submit_events(&events)?;
                if reads.len() == READ_PAGE_SIZE {
                    job.insert("book".into(), ident.into());
                    let last = reads
                        .last()
                        .map_or(0, |r| r["hardcover_read_id"].as_i64().unwrap_or(0));
                    job.insert("read_after".into(), last.into());
                    let count = num(&job, "read_count")? + reads.len() as i64;
                    job.insert("read_count".into(), count.into());
                } else {
                    job.insert("after".into(), ident.into());
                    for key in ["book", "read_after", "read_count"] {
                        job.insert(key.into(), 0.into());
                    }
                    let books = num(&job, "books")? + 1;
                    job.insert("books".into(), books.into());
                    complete = ident == ceil;
                }
                state.insert("pending".into(), Value::Object(job.clone()));
                save_state(&ctx.db, STATE_KEY, &Value::Object(state.clone()))?;
                Ok(())
            })?;
        }
        self.ready(&env, generation, Some(epoch))?;
        if complete {
            let generation_id = job
                .get("generation")
                .and_then(Value::as_str)
                .ok_or_else(|| PollError::Other("job.generation".into()))?
                .to_owned();
            ctx.db.exclusive(|| -> R<()> {
                self.ready(&env, generation, Some(epoch))?;
                for kind in ["book", "book_read"] {
                    ctx.ingest
                        .finish_snapshots("hardcover", kind, &generation_id)?;
                }
                state.insert(
                    "watermark".into(),
                    job.get("started_at").cloned().unwrap_or(Value::Null),
                );
                state.remove("pending");
                save_state(&ctx.db, STATE_KEY, &Value::Object(state.clone()))?;
                Ok(())
            })?;
        }
        let status = SourceStatus::new(
            "hardcover",
            true,
            if complete { State::Ok } else { State::Degraded },
        );
        ctx.publish(if complete {
            status.last_sync(ctx.now())
        } else {
            status.reason("hardcover_sync_pending")
        });
        Ok(())
    }
}

impl Source for Hardcover {
    fn name(&self) -> &'static str {
        "hardcover"
    }
    fn test_fields(&self) -> &'static [&'static str] {
        &["token"]
    }
    fn round_timeout(&self) -> Duration {
        ROUND_TIMEOUT
    }
    fn failure_reason(&self) -> &'static str {
        "hardcover_unavailable"
    }

    fn validate(&self, values: Map<String, Value>) -> RunnerResult<Settings> {
        let f = Fields::new(values, &["enabled", "poll_seconds"])?;
        let mut settings = Settings::default();
        settings
            .values
            .insert("enabled".into(), f.boolean("enabled", false)?.into());
        settings.values.insert(
            "poll_seconds".into(),
            f.integer("poll_seconds", 60, 60, 3600)?.into(),
        );
        Ok(settings)
    }

    fn prepare_settings(&self, c: &Conn<'_>, values: &mut Map<String, Value>) -> RunnerResult<()> {
        let secret = values.remove("token").map(|v| token(&v)).transpose()?;
        let mut merged = match c.setting_json("source:hardcover")? {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        merged.extend(values.clone());
        self.validate(merged)?;
        if let Some(secret) = secret {
            if c.secret(SECRET_NAME)?.map(|s| s.to_string()).as_deref() != Some(secret.as_str()) {
                c.set_secret(SECRET_NAME, &secret)?;
                c.execute("DELETE FROM settings WHERE key = ?", [STATE_KEY])?;
                self.generation.fetch_add(1, Ordering::SeqCst);
                *lock(&self.retry_at) = None;
            }
        }
        Ok(())
    }

    fn public_settings(&self, db: &Database, settings: &Settings) -> RunnerResult<Value> {
        let mut values = settings.values.clone();
        values.insert("token_set".into(), db.has_secret(SECRET_NAME)?.into());
        Ok(Value::Object(values))
    }

    fn configure(
        &self,
        _c: &Conn<'_>,
        _old: &Settings,
        _new: &mut Settings,
        _now: Utc,
    ) -> RunnerResult<ConfigureEffects> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        Ok(ConfigureEffects::default())
    }

    fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    fn purge(&self, db: &Database, ingest: &Ingest) -> RunnerResult<usize> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let count = ingest.delete_source_data("hardcover")?;
        db.execute("DELETE FROM settings WHERE key = ?", [STATE_KEY])?;
        Ok(count)
    }

    fn connection_settings(
        &self,
        settings: &Settings,
        candidate: &Map<String, Value>,
    ) -> RunnerResult<Settings> {
        if candidate.keys().any(|k| k != "token") {
            return Err(err("Geçersiz bağlantı ayarı"));
        }
        if let Some(value) = candidate.get("token") {
            token(value)?;
        }
        Ok(settings.clone())
    }

    fn poll<'a>(&'a self, ctx: &'a SourceContext) -> BoxFuture<'a, PollResult> {
        Box::pin(async move {
            let _poll = self.poll_lock.lock().await;
            let generation = self.gen();
            let epoch = pause_epoch(&ctx.db)?;
            self.ready(&Env::of(ctx), generation, Some(epoch))?;
            match tokio::time::timeout(ROUND_TIMEOUT, self.round(ctx, generation, epoch)).await {
                Ok(result) => result.map_err(|e| e.0),
                Err(_) => Err(SourceError::unreachable("hardcover_unavailable").into()),
            }
        })
    }

    fn test_connection<'a>(
        &'a self,
        ctx: &'a ConnectionContext,
        candidate: &'a Map<String, Value>,
    ) -> BoxFuture<'a, RunnerResult<Value>> {
        Box::pin(async move {
            self.connection_settings(&ctx.settings, candidate)?;
            let secret = match candidate.get("token") {
                Some(value) => Some(token(value)?),
                None => ctx.db.secret(SECRET_NAME)?.map(|s| s.to_string()),
            };
            let generation = self.gen();
            let env = Env {
                db: &ctx.db,
                transport: &ctx.transport,
                sleep: &ctx.sleep,
                clock: ctx.clock.as_ref(),
                live: None,
            };
            let outcome = async {
                let Some(secret) = secret.filter(|s| !s.is_empty()) else {
                    return Err(SourceError::degraded("hardcover_auth_required").into());
                };
                let data = self
                    .request(&env, &secret, CONNECTION_QUERY, json!({}), generation, None)
                    .await?;
                Self::me(&data)?;
                Ok::<(), Fail>(())
            };
            match tokio::time::timeout(ROUND_TIMEOUT, outcome).await {
                Ok(Ok(())) => Ok(json!({"ok": true, "reason": null})),
                Ok(Err(Fail(PollError::Source(e)))) => Ok(json!({"ok": false, "reason": e.reason})),
                Ok(Err(Fail(other))) => Err(other.into()),
                Err(_) => Ok(json!({"ok": false, "reason": "hardcover_unavailable"})),
            }
        })
    }
}
