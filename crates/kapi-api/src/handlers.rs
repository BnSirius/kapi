//! Synchronous endpoint handlers: lifecycle, status, reads, tokens, rules, views, device,
//! panel session. Each runs on the blocking pool; `fn(&Arc<AppState>, &Ctx) -> R`.
//!
//! Order inside every handler is: body/query *validation first* (400), then the
//! mutex and `authorize` (401/403), then the operation (§15.7 of the API contract).
use crate::bridge::{device_fields, kview, Policy};
use crate::http::{
    default_str_list, object, opt_bool, optional_object, req_str, str_list, Ctx, Fail, R,
};
use crate::owner_gate::{OwnerDenied, OwnerGate};
use crate::sessions::Admission;
use crate::state::{dbf, AppState, Live};
use crate::util::{ascii_int, empty, json_response, raw_json, Resp};
use kapi_model::{normalize, EventType, Utc};
use kapi_store::productivity::{snapshots, SnapshotKind, SnapshotQuery};
use kapi_store::queries::{self, Timeline, UsageRange};
use kapi_store::tokens::SCOPES;
use kapi_store::views::{View as StoreView, NOW_SLOTS};
use kapi_store::{device, ownership, Error as StoreError};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub type S<'a> = &'a Arc<AppState>;

/// Anonymous `/public/timeline` and `/public/usage` admission budgets.
pub struct PublicState {
    pub timeline: Admission,
    pub usage: Admission,
}

impl PublicState {
    pub fn new() -> Self {
        Self {
            timeline: Admission::new(4.0, 1.0, 1),
            usage: Admission::new(4.0, 1.0, 1),
        }
    }
}

impl Default for PublicState {
    fn default() -> Self {
        Self::new()
    }
}

pub fn ok(value: &Value) -> R {
    Ok(json_response(200, value))
}

pub fn no_content() -> R {
    Ok(empty(204))
}

/// Maps a store failure of a *validated-input* operation: value errors are the caller's 400.
fn invalid(error: StoreError) -> Fail {
    match error {
        StoreError::Value(_) | StoreError::Invalid => Fail::field_invalid(),
        other => dbf(other),
    }
}

/// Same for an operation whose input is the query string (cursor, range, limit).
fn invalid_query(error: StoreError) -> Fail {
    match error {
        StoreError::Value(_) | StoreError::Invalid => Fail::query_invalid(),
        other => dbf(other),
    }
}

// ---- lifecycle ----------------------------------------------------------------------------

/// Anonymous liveness only (V5): no version, no lock state. The lock state is on the
/// authenticated routes (`/v1/panel/session`, `/v1/status`).
pub fn health(_state: S, _ctx: &Ctx) -> R {
    ok(&json!({"status": "ok"}))
}

pub fn identity(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["nonce"])?;
    let nonce = req_str(&body, "nonce")?;
    if nonce.chars().count() != 43
        || !nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(Fail::field_invalid());
    }
    match state.identity.answer(&nonce) {
        Ok(proof) => ok(&json!({ "proof": proof })),
        Err(false) => Err(Fail::field_invalid()),
        Err(true) => Err(Fail::new(503)),
    }
}

pub fn status(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let info = state.authorize(ctx, "read", &["control"])?;
        let live = state.require_unlocked()?;
        let view = kview(&state.view_for(&live, &info)?)?;
        ok(&view.filter_status(&state.status()?))
    })
}

fn minutes(ctx: &Ctx) -> Result<Option<i64>, Fail> {
    let body = object(ctx, &["minutes"])?;
    match body.get("minutes") {
        Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => match n.as_i64() {
            Some(m) if (1..=1440).contains(&m) => Ok(Some(m)),
            Some(_) => Err(Fail::field_invalid()),
            None => Err(Fail::field_type()),
        },
        None => Err(Fail::field_missing()),
        Some(_) => Err(Fail::field_type()),
    }
}

pub fn pause(state: S, ctx: &Ctx) -> R {
    let minutes = minutes(ctx)?;
    state.with_state(|| {
        state.authorize(ctx, "control", &[])?;
        state.pause(minutes)?;
        no_content()
    })
}

pub fn resume(state: S, ctx: &Ctx) -> R {
    optional_object(ctx)?;
    state.with_state(|| {
        state.authorize(ctx, "control", &[])?;
        let live = state.require_unlocked()?;
        live.ingest.resume().map_err(dbf)?;
        state.publish_status()?;
        no_content()
    })
}

// ---- reads -----------------------------------------------------------------------------------

fn names(live: &Live, ids: &mut HashMap<String, Option<String>>, id: &str) -> Option<String> {
    ids.entry(id.to_owned())
        .or_insert_with(|| crate::bridge::device_name(&live.db, id))
        .clone()
}

pub fn now(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let (live, _, view) = state.read_view(ctx)?;
        let view = kview(&view)?;
        let current = queries::now(&live.db, || state.clock()).map_err(dbf)?;
        let value = serde_json::to_value(&current).map_err(|_| Fail::new(500))?;
        let mut shown = view.filter_now(&value);
        // `image_event` is `/v1/now`'s alone: the public view (`/public/now`), the panel overview and
        // the SSE frames keep the stored `NowState` shape.
        if !ctx.is_public() {
            add_image_events(&live.db, &view, &mut shown)?;
        }
        ok(&shown)
    })
}

/// Rows scanned per slot (newest first, pages of [`IMAGE_PAGE`]): the event behind a now slot is
/// among the latest of its type, so the lookup stays small whatever the vault holds.
const IMAGE_SCAN: i64 = 200;
const IMAGE_PAGE: i64 = 50;

/// Folded text of a JSON value (`None` for blank or non-text).
fn folded(value: Option<&Value>) -> Option<String> {
    let text = normalize(value?.as_str()?);
    (!text.is_empty()).then_some(text)
}

fn folded_str(text: Option<&str>) -> Option<String> {
    folded(text.map(|t| Value::String(t.to_owned())).as_ref())
}

/// The event type and the "is this event the one behind the slot" test of each image slot
/// (rule: docs/API-SOZLESMESI.md §5.3), or `None` when the slot is empty/unmatchable.
type Matcher = Box<dyn Fn(&kapi_model::Event) -> bool>;

fn slot_matcher(slot: &str, item: &Value) -> Option<(EventType, Matcher)> {
    let field = |key: &str| folded(item.get(key));
    match slot {
        "listening" => {
            let artist = field("artist")?;
            let album = field("album");
            let title = field("title");
            let matcher = move |e: &kapi_model::Event| {
                let event_artist = folded(e.meta.get("artist").filter(|v| v.is_string()))
                    .or_else(|| folded_str(e.subtitle.as_deref()));
                if event_artist.as_deref() != Some(artist.as_str()) {
                    return false;
                }
                match &album {
                    Some(album) => folded(e.meta.get("album")).as_ref() == Some(album),
                    None => folded_str(Some(&e.title)) == title,
                }
            };
            Some((EventType::Listen, Box::new(matcher)))
        }
        "watching" => {
            // a show (or episode) matches by show name; a movie by its title
            let show = field("show").or_else(|| {
                (item.get("type").and_then(Value::as_str) == Some("episode"))
                    .then(|| field("title"))
                    .flatten()
            });
            let title = field("title");
            let matcher = move |e: &kapi_model::Event| {
                let kind = e.meta.get("type").and_then(Value::as_str);
                match &show {
                    Some(show) => {
                        matches!(kind, Some("show" | "episode"))
                            && folded(e.meta.get("show").filter(|v| v.is_string()))
                                .or_else(|| folded_str(e.subtitle.as_deref()))
                                .or_else(|| folded_str(Some(&e.title)))
                                .as_ref()
                                == Some(show)
                    }
                    None => kind == Some("movie") && folded_str(Some(&e.title)) == title,
                }
            };
            Some((EventType::Watch, Box::new(matcher)))
        }
        "game" => {
            // the slot carries only the game name (no appid): the event title is that name
            let name = field("name")?;
            let matcher =
                move |e: &kapi_model::Event| folded_str(Some(&e.title)).as_ref() == Some(&name);
            Some((EventType::Game, Box::new(matcher)))
        }
        _ => None,
    }
}

/// Adds `image_event` to the visible `listening` / `watching` / `game` slots of `shown`: the id of
/// the newest recorded event matching the slot that the view itself allows (`event_allowed`, so a
/// hidden event is never picked), or no field. Bounded: at most [`IMAGE_SCAN`] newest rows per
/// slot, read in pages off `events_type_time`, stopping at the first match.
fn add_image_events(
    db: &kapi_store::Database,
    view: &kapi_views::View,
    shown: &mut Value,
) -> Result<(), Fail> {
    for slot in ["listening", "watching", "game"] {
        let Some((kind, matches)) = shown
            .get(slot)
            .filter(|v| v.is_object())
            .and_then(|item| slot_matcher(slot, item))
        else {
            continue;
        };
        let mut offset = 0;
        let mut found = None;
        while found.is_none() && offset < IMAGE_SCAN {
            let page = queries::newest_of_type(db, kind, IMAGE_PAGE, offset).map_err(dbf)?;
            let last = (page.len() as i64) < IMAGE_PAGE;
            found = page
                .iter()
                .find(|e| matches(e) && view.event_allowed(&e.to_value()))
                .map(|e| e.id.clone());
            if last {
                break;
            }
            offset += IMAGE_PAGE;
        }
        if let (Some(id), Some(item)) = (found, shown.get_mut(slot)) {
            item["image_event"] = Value::String(id);
        }
    }
    Ok(())
}

fn parse_time(text: &str) -> Result<Utc, Fail> {
    Utc::parse(text).map_err(|_| Fail::query_invalid())
}

pub fn timeline(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let (live, _, store_view) = state.read_view(ctx)?;
        if !ctx.is_public() {
            ctx.query
                .only(&["start", "end", "type", "limit", "cursor"])?;
        }
        let view = kview(&store_view)?;
        let start = ctx.query.get("start").map(parse_time).transpose()?;
        let end = ctx.query.get("end").map(parse_time).transpose()?;
        if let (Some(first), Some(last)) = (start, end) {
            if first >= last {
                return Err(Fail::query_invalid());
            }
        }
        let types: Option<Vec<&str>> = match ctx.query.get("type") {
            None => None,
            Some(text) => Some(
                text.split(',')
                    .map(|t| {
                        EventType::parse(t)
                            .map(EventType::as_str)
                            .ok_or_else(Fail::query_invalid)
                    })
                    .collect::<Result<_, _>>()?,
            ),
        };
        let limit =
            ascii_int(ctx.query.get("limit").unwrap_or("50")).ok_or_else(Fail::query_invalid)?;
        let policy = Policy(view.clone());
        let query = Timeline {
            start,
            end,
            types,
            limit: Some(limit),
            cursor: ctx.query.get("cursor"),
            view: Some(&store_view),
        };
        let (events, next) =
            queries::timeline(&live.db, &query, Some(&policy)).map_err(invalid_query)?;
        let mut devices = HashMap::new();
        let items: Vec<Value> = events
            .iter()
            .filter_map(|event| {
                let name = if view.show_device_names {
                    names(&live, &mut devices, &event.device_id)
                } else {
                    None
                };
                let payload = view.event_payload(&event.to_value(), name.as_deref())?;
                // `/public/*` shows an allow-listed projection (no `device_id`, `dedup_key`, raw `meta`)
                Some(if ctx.is_public() {
                    kapi_views::public::project_event(&payload)
                } else {
                    payload
                })
            })
            .collect();
        ok(&json!({"items": items, "next_cursor": next}))
    })
}

/// "Today" as a `[start, end)` pair of instants: the current local calendar day of `zone`
/// (23 to 25 hours long across DST).
fn day_range(state: &AppState, zone: &kapi_model::Zone) -> (Utc, Utc) {
    let now = state.clock();
    let today = zone.local_days(now);
    let start = zone.day_start_days(today).unwrap_or(now);
    let end = zone
        .day_start_days(today + 1)
        .or_else(|| start.checked_add_seconds(86_400))
        .unwrap_or(start);
    (start, end)
}

/// Longest `group=hour` range an anonymous `/public/usage` request may ask for.
const PUBLIC_HOURLY_MAX_US: i64 = 31 * 86_400_000_000;

pub fn usage(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let (live, _, store_view) = state.read_view(ctx)?;
        let view = kview(&store_view)?;
        // The zone only matters for the default "today" range or an explicit `?tz=` (validated).
        let zone = if ctx.query.get("tz").is_some()
            || ctx.query.get("start").is_none()
            || ctx.query.get("end").is_none()
        {
            state.zone_for(&live, ctx)?
        } else {
            kapi_model::Zone::utc()
        };
        let (mut first, mut last) = day_range(state, &zone);
        if let Some(text) = ctx.query.get("start") {
            first = parse_time(text)?;
        }
        if let Some(text) = ctx.query.get("end") {
            last = parse_time(text)?;
        }
        let count =
            ascii_int(ctx.query.get("limit").unwrap_or("50")).ok_or_else(Fail::query_invalid)?;
        let group = ctx.query.get("group").unwrap_or("total");
        if first >= last
            || last.micros_since(first) > 366 * 86_400_000_000
            // Anonymous hourly reads are the expensive shape: cap the range (31 days).
            || (ctx.is_public() && group == "hour" && last.micros_since(first) > PUBLIC_HOURLY_MAX_US)
            || !["hour", "total"].contains(&group)
            || !(1..=500).contains(&count)
        {
            return Err(Fail::query_invalid());
        }
        let device_id = ctx.query.get("device_id");
        let range = UsageRange {
            start: first,
            end: last,
            kind: ctx.query.get("kind"),
            device_id,
            view: Some(&store_view),
        };
        let policy = Policy(view.clone());
        let extra = device_id.and_then(|id| device_fields(&live.db, &view, Some(id)));
        let with_device = |mut item: Value| {
            if let (Some(map), Some(name)) = (item.as_object_mut(), &extra) {
                map.insert("device_name".into(), Value::String(name.clone()));
            }
            item
        };
        if group == "total" {
            let rows = queries::usage_totals(&live.db, &range, count, Some(&policy))
                .map_err(invalid_query)?;
            return ok(&Value::Array(rows.into_iter().map(with_device).collect()));
        }
        let bound = ctx.is_public().then_some(queries::PUBLIC_USAGE_BOUND);
        let rows = queries::usage_bounded(&live.db, &range, Some(&policy), bound)
            .map_err(invalid_query)?;
        // Serialise straight into the body: no per-row `Value` map (a 366-day hourly range is tens of
        // thousands of rows). Keys keep the `Value` order (sorted), so the bytes are unchanged.
        let mut body = Vec::with_capacity(rows.len() * 96 + 2);
        body.push(b'[');
        for (index, (hour, kind, name, seconds)) in rows.iter().enumerate() {
            if index > 0 {
                body.push(b',');
            }
            body.push(b'{');
            if let Some(device_name) = &extra {
                body.extend_from_slice(b"\"device_name\":");
                let _ = serde_json::to_writer(&mut body, device_name);
                body.push(b',');
            }
            body.extend_from_slice(b"\"hour\":");
            let _ = serde_json::to_writer(&mut body, &hour.timestamp());
            body.extend_from_slice(b",\"kind\":");
            let _ = serde_json::to_writer(&mut body, kind);
            body.extend_from_slice(b",\"name\":");
            let _ = serde_json::to_writer(&mut body, name);
            body.extend_from_slice(b",\"seconds\":");
            body.extend_from_slice(seconds.to_string().as_bytes());
            body.push(b'}');
        }
        body.push(b']');
        Ok(raw_json(200, body))
    })
}

pub fn overview(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let (live, _, store_view) = state.read_view(ctx)?;
        let view = kview(&store_view)?;
        let (first, last) = day_range(state, &state.zone_for(&live, ctx)?);
        let policy = Policy(view.clone());
        let current = queries::now(&live.db, || state.clock()).map_err(dbf)?;
        let current = serde_json::to_value(&current).map_err(|_| Fail::new(500))?;
        let mut today = Map::new();
        for (key, kind) in [("apps", "app"), ("domains", "domain")] {
            let range = UsageRange {
                start: first,
                end: last,
                kind: Some(kind),
                device_id: None,
                view: Some(&store_view),
            };
            let rows = queries::usage_totals(&live.db, &range, 10, Some(&policy))
                .map_err(invalid_query)?;
            today.insert(key.into(), Value::Array(rows));
        }
        ok(&json!({
            "status": view.filter_status(&state.status()?),
            "now": view.filter_now(&current),
            "today": today,
        }))
    })
}

fn snapshot_page(state: S, ctx: &Ctx, kind: SnapshotKind, dates: bool) -> R {
    state.with_state(|| {
        let (live, _, store_view) = state.read_view(ctx)?;
        let view = kview(&store_view)?;
        let limit =
            ascii_int(ctx.query.get("limit").unwrap_or("50")).ok_or_else(Fail::query_invalid)?;
        let paused = if dates {
            false
        } else {
            live.ingest.is_paused().map_err(dbf)?
        };
        let query = SnapshotQuery {
            kind,
            view: &store_view,
            limit,
            cursor: ctx.query.get("cursor"),
            start: if dates { ctx.query.get("start") } else { None },
            end: if dates { ctx.query.get("end") } else { None },
            paused,
        };
        let (items, next) = snapshots(&live.db, &query, &Policy(view)).map_err(invalid_query)?;
        ok(&json!({"items": items, "next_cursor": next}))
    })
}

pub fn productivity(state: S, ctx: &Ctx) -> R {
    snapshot_page(state, ctx, SnapshotKind::Task, false)
}

pub fn worklog(state: S, ctx: &Ctx) -> R {
    snapshot_page(state, ctx, SnapshotKind::Workday, true)
}

// ---- tokens, rules ----------------------------------------------------------------------------

fn token_json(info: &kapi_store::tokens::TokenInfo) -> Value {
    json!({
        "id": info.id,
        "name": info.name,
        "scopes": info.scopes,
        "view": info.view,
        "created_at": info.created_at.isoformat(),
        "last_used_at": info.last_used_at.map(Utc::isoformat),
        "revoked_at": info.revoked_at.map(Utc::isoformat),
    })
}

pub fn list_tokens(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        state.authorize(ctx, "admin", &[])?;
        let live = state.require_unlocked()?;
        let tokens = state.tokens(&live).list_tokens().map_err(dbf)?;
        ok(&Value::Array(tokens.iter().map(token_json).collect()))
    })
}

pub fn create_token(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["name", "scopes", "view"])?;
    let name = req_str(&body, "name")?;
    let scopes = str_list(&body, "scopes")?;
    if scopes.iter().any(|s| !SCOPES.contains(&s.as_str())) {
        return Err(Fail::field_invalid());
    }
    let view = if body.contains_key("view") {
        req_str(&body, "view")?
    } else {
        "owner".to_owned()
    };
    state.with_state(|| {
        state.authorize(ctx, "admin", &[])?;
        let live = state.require_unlocked()?;
        let tokens = state.tokens(&live);
        let scope_refs: Vec<&str> = scopes.iter().map(String::as_str).collect();
        let plaintext = tokens
            .create_token(&name, &scope_refs, &view)
            .map_err(invalid)?;
        // Look up by name: authenticate() would record a first "use".
        let info = tokens
            .list_tokens()
            .map_err(dbf)?
            .into_iter()
            .find(|t| t.name == name)
            .ok_or_else(|| Fail::new(500))?;
        Ok(json_response(
            201,
            &json!({"token": plaintext, "id": info.id, "name": info.name, "view": info.view}),
        ))
    })
}

pub fn delete_token(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        state.authorize(ctx, "admin", &[])?;
        let live = state.require_unlocked()?;
        if !state
            .tokens(&live)
            .revoke_token_id(ctx.param(0))
            .map_err(dbf)?
        {
            return Err(Fail::new(404));
        }
        no_content()
    })
}

fn rule_body(ctx: &Ctx) -> Result<(String, String), Fail> {
    let body = object(ctx, &["field", "value"])?;
    Ok((req_str(&body, "field")?, req_str(&body, "value")?))
}

pub fn list_rules(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        state.authorize(ctx, "admin", &[])?;
        let live = state.require_unlocked()?;
        let rules = live.ingest.list_store_rules().map_err(dbf)?;
        ok(&Value::Array(
            rules
                .into_iter()
                .map(|(f, v)| json!({"field": f, "value": v}))
                .collect(),
        ))
    })
}

pub fn add_rule(state: S, ctx: &Ctx) -> R {
    let (field, value) = rule_body(ctx)?;
    state.with_state(|| {
        state.authorize(ctx, "admin", &[])?;
        let live = state.require_unlocked()?;
        live.ingest
            .add_store_rule(&field, &value)
            .map_err(invalid)?;
        Ok(json_response(201, &json!({})))
    })
}

pub fn delete_rule(state: S, ctx: &Ctx) -> R {
    let (field, value) = rule_body(ctx)?;
    state.with_state(|| {
        state.authorize(ctx, "admin", &[])?;
        let live = state.require_unlocked()?;
        if !live
            .ingest
            .remove_store_rule(&field, &value)
            .map_err(invalid)?
        {
            return Err(Fail::new(404));
        }
        no_content()
    })
}

// ---- views ---------------------------------------------------------------------------------------

fn view_op<T>(
    state: S,
    ctx: &Ctx,
    operation: impl FnOnce(&kapi_store::views::ViewStore<'_>) -> kapi_store::Result<T>,
) -> Result<T, Fail> {
    state.with_state(|| {
        state.authorize(ctx, "admin", &[])?;
        let live = state.require_unlocked()?;
        let store = state.views(&live);
        let outcome = operation(&store);
        outcome.map_err(|error| match error {
            StoreError::ViewMissing => Fail::new(404),
            StoreError::ViewConflict => Fail::new(409),
            StoreError::Value(_) | StoreError::Invalid => Fail::field_invalid(),
            other => dbf(other),
        })
    })
}

fn refs(values: &[String]) -> Vec<&str> {
    values.iter().map(String::as_str).collect()
}

pub fn list_views(state: S, ctx: &Ctx) -> R {
    let views = view_op(state, ctx, |store| store.list())?;
    ok(&Value::Array(
        views.iter().map(StoreView::payload).collect(),
    ))
}

pub fn create_view(state: S, ctx: &Ctx) -> R {
    let body = object(
        ctx,
        &[
            "name",
            "event_types",
            "now_slots",
            "usage_kinds",
            "show_device_names",
        ],
    )?;
    let name = req_str(&body, "name")?;
    let events = default_str_list(&body, "event_types", &[])?;
    let slots = default_str_list(&body, "now_slots", &NOW_SLOTS)?;
    let kinds = default_str_list(&body, "usage_kinds", &[])?;
    let show = opt_bool(&body, "show_device_names", false)?;
    let view = view_op(state, ctx, |store| {
        store.create(&name, &refs(&events), &refs(&slots), &refs(&kinds), show)
    })?;
    Ok(json_response(201, &view.payload()))
}

pub fn get_view(state: S, ctx: &Ctx) -> R {
    let view = view_op(state, ctx, |store| store.get(ctx.param(0)))?;
    ok(&view.payload())
}

pub fn update_view(state: S, ctx: &Ctx) -> R {
    let body = object(
        ctx,
        &[
            "name",
            "event_types",
            "now_slots",
            "usage_kinds",
            "enabled",
            "show_device_names",
        ],
    )?;
    let name = req_str(&body, "name")?;
    let (events, slots, kinds) = (
        str_list(&body, "event_types")?,
        str_list(&body, "now_slots")?,
        str_list(&body, "usage_kinds")?,
    );
    let enabled = match body.get("enabled") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(flag)) => Some(*flag),
        _ => return Err(Fail::field_type()),
    };
    let show = opt_bool(&body, "show_device_names", false)?;
    let view = view_op(state, ctx, |store| {
        store.update(
            ctx.param(0),
            &name,
            &refs(&events),
            &refs(&slots),
            &refs(&kinds),
            enabled,
            show,
        )
    })?;
    ok(&view.payload())
}

pub fn delete_view(state: S, ctx: &Ctx) -> R {
    view_op(state, ctx, |store| store.delete(ctx.param(0)))?;
    no_content()
}

pub fn add_view_rule(state: S, ctx: &Ctx) -> R {
    let (field, value) = rule_body(ctx)?;
    view_op(state, ctx, |store| {
        store.rule(ctx.param(0), &field, &value, false)
    })?;
    Ok(json_response(
        201,
        &json!({"field": field, "value": normalize(&value)}),
    ))
}

pub fn remove_view_rule(state: S, ctx: &Ctx) -> R {
    let (field, value) = rule_body(ctx)?;
    view_op(state, ctx, |store| {
        store.rule(ctx.param(0), &field, &value, true)
    })?;
    no_content()
}

// ---- device ------------------------------------------------------------------------------------------

pub fn get_device(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let local = device::device_id(&live.db).map_err(dbf)?;
        let name = device::device_name(&live.db, &local).map_err(dbf)?;
        ok(&json!({"id": local, "name": name}))
    })
}

pub fn put_device(state: S, ctx: &Ctx) -> R {
    let body = object(ctx, &["name"])?;
    let name = req_str(&body, "name")?;
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let result = device::rename_device(&live.db, &name).map_err(invalid)?;
        // Device names are output policy data: invalidate queued old frames, then close streams.
        live.ingest.advance_privacy_revision();
        state.bus.close("views_changed", Value::Null);
        ok(&result)
    })
}

pub fn get_handoff(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let live = OwnerGate::admin(state, ctx, OwnerDenied::Forbidden)?.live;
        let row = ownership::handoff_payload(&live.db, ctx.param(0)).map_err(dbf)?;
        let text = row.ok_or_else(|| Fail::new(404))?;
        ok(&serde_json::from_str(&text).map_err(|_| Fail::new(500))?)
    })
}

// ---- panel session ------------------------------------------------------------------------------------

pub fn panel_session(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        let locked = state.locked();
        let session = if locked {
            None
        } else {
            state.panel.sessions.get(
                ctx.cookie(crate::sessions::session_cookie_name(ctx.scheme == "https"))
                    .as_deref(),
                true,
            )
        };
        // K36: a one-click session lives only while its grant does
        let session = match (session, state.live()) {
            (Some(s), Some(live))
                if s.grant
                    .as_deref()
                    .is_some_and(|g| !crate::panel_grant::session_alive(state, &live, g)) =>
            {
                state.panel.sessions.remove(
                    ctx.cookie(crate::sessions::session_cookie_name(ctx.scheme == "https"))
                        .as_deref(),
                );
                None
            }
            (session, _) => session,
        };
        let mut body = json!({
            "authenticated": session.is_some(),
            "locked": locked,
            "instance_role": state.cfg.instance_role(),
        });
        if session.as_ref().is_some_and(|s| s.grant.is_some()) {
            // K36: present (and `true`) only for a one-click session; password-only actions answer
            // PASSWORD_REQUIRED. The reference shape of a password session is unchanged.
            body["grant"] = json!(true);
        }
        ok(&body)
    })
}

pub fn panel_logout(state: S, ctx: &Ctx) -> R {
    state.with_state(|| {
        // Logout is idempotent even after lock or expiry. A live cookie session still needs CSRF.
        let cookie = ctx.cookie(crate::sessions::session_cookie_name(ctx.scheme == "https"));
        let session = state.panel.sessions.get(cookie.as_deref(), false);
        if !ctx.header_all("authorization").is_empty() && !state.locked() {
            state.authorize(ctx, "admin", &[])?;
        } else if let Some(session) = &session {
            state.csrf_for_session(ctx, session)?;
        }
        state.panel.sessions.remove(cookie.as_deref());
        let mut response = empty(204);
        let secure = if ctx.scheme == "https" {
            "; Secure"
        } else {
            ""
        };
        let https = ctx.scheme == "https";
        let (session_name, csrf_name) = (
            crate::sessions::session_cookie_name(https),
            crate::sessions::csrf_cookie_name(https),
        );
        let expired = "expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=0; Path=/; SameSite=strict";
        append_cookie(
            &mut response,
            &format!("{session_name}=\"\"; expires=Thu, 01 Jan 1970 00:00:00 GMT; HttpOnly; Max-Age=0; Path=/; SameSite=strict{secure}"),
        );
        append_cookie(
            &mut response,
            &format!("{csrf_name}=\"\"; {expired}{secure}"),
        );
        Ok(response)
    })
}

pub fn append_cookie(response: &mut Resp, cookie: &str) {
    if let Ok(value) = axum::http::HeaderValue::from_str(cookie) {
        response
            .headers_mut()
            .append(axum::http::header::SET_COOKIE, value);
    }
}

/// Cookies of a fresh login.
pub fn login_cookies(response: &mut Resp, identifier: &str, csrf: &str, https: bool) {
    let secure = if https { "; Secure" } else { "" };
    append_cookie(
        response,
        &format!(
            "{}={identifier}; HttpOnly; Path=/; SameSite=strict{secure}",
            crate::sessions::session_cookie_name(https)
        ),
    );
    append_cookie(
        response,
        &format!(
            "{}={csrf}; Path=/; SameSite=strict{secure}",
            crate::sessions::csrf_cookie_name(https)
        ),
    );
}
