// ---- collection ---------------------------------------------------------------------

use super::client::{Call, Env, Inner};
use super::parse::{activity, date, integer, media, meta_str, object, state_date};
use super::{invalid, lock, state_map, TResult, MAX_PAGES, PAGES_PER_ROUND, PAGE_LIMIT, STATE_KEY};
use crate::common::{save_state, Invalid, Need};
use crate::error::{PollError, PollResult};
use crate::http::py_int;
use crate::source::{SourceContext, SourceStatus, State};
use kapi_model::Event;
use kapi_store::ingest::Ingest;
use serde_json::{json, Map, Value};

pub(super) struct Round<'a> {
    pub(super) env: Env<'a>,
    pub(super) ctx: &'a SourceContext,
    pub(super) token: String,
    pub(super) generation: u64,
}

impl Inner {
    async fn watching(&self, r: &Round<'_>) -> TResult<()> {
        let mut call = Call::get("/users/me/watching");
        call.token = Some(&r.token);
        call.allowed = &[200, 204];
        call.generation = Some(r.generation);
        let reply = self.request(&r.env, call).await?;
        let mut payload = None;
        if reply.status == 200 {
            let raw = reply.json.ok_or_else(invalid)?;
            let (title, _, meta) = media(&raw)?;
            let kind = meta_str(&meta, "type").need()?;
            if kind != "movie" && kind != "episode" {
                return Err(invalid().into());
            }
            let obj = object(Some(&raw))?;
            let started = date(obj.get("started_at"))?;
            let expires = date(obj.get("expires_at"))?;
            if expires <= started {
                return Err(invalid().into());
            }
            if expires > r.env.now() {
                payload = Some(json!({
                    "title": title,
                    "since": started.json(),
                    "started_at": started.json(),
                    "expires_at": expires.json(),
                    "type": kind,
                    "show": meta.get("show"),
                    "season": meta.get("season"),
                    "episode_number": meta.get("episode"),
                    "episode": if kind == "episode" { Value::from(title) } else { Value::Null },
                }));
            }
        }
        r.env.db.exclusive(|| -> TResult<()> {
            self.ready(&r.env)?;
            self.same_generation(Some(r.generation))?;
            r.ctx
                .ingest
                .set_now("watching", "trakt", payload.as_ref())?;
            Ok(())
        })
    }

    fn history_event(&self, r: &Round<'_>, raw: &Value) -> TResult<Option<Event>> {
        let (title, media_obj, mut meta) = media(raw)?;
        let kind = meta_str(&meta, "type").need()?.to_owned();
        if kind != "movie" && kind != "episode" {
            return Err(invalid().into());
        }
        let obj = object(Some(raw))?;
        let watched = date(obj.get("watched_at"))?;
        let history_id = integer(obj.get("id"), 1, i64::MAX)?;
        let seconds = match media_obj.get("runtime").filter(|v| !v.is_null()) {
            Some(runtime) => integer(Some(runtime), 0, 10080)? * 60,
            None => 0,
        };
        meta.insert("watched_at".into(), watched.timestamp().into());
        meta.insert(
            "duration_basis".into(),
            if seconds > 0 {
                "content_runtime"
            } else {
                "unknown"
            }
            .into(),
        );
        meta.insert(
            "runtime_s".into(),
            if seconds > 0 {
                seconds.into()
            } else {
                Value::Null
            },
        );
        if r.ctx.ingest.moment_paused(watched)? {
            return Ok(None);
        }
        let started = watched.checked_add_seconds(-seconds).ok_or(Invalid)?;
        let subtitle = meta.get("show").cloned().unwrap_or(Value::Null);
        Ok(Some(Event::from_value(&json!({
            "kind": if seconds > 0 { "span" } else { "instant" },
            "type": "watch",
            "source": "trakt",
            "device_id": kapi_store::device::device_id(&r.ctx.db)?,
            "dedup_key": format!("trakt:history:{history_id}"),
            "title": title,
            "subtitle": subtitle,
            "started_at": started.json(),
            "duration_s": if seconds > 0 { Value::from(seconds) } else { Value::Null },
            "meta": meta,
        }))?))
    }

    fn rating_event(&self, r: &Round<'_>, raw: &Value) -> TResult<Option<Event>> {
        let (title, _, mut meta) = media(raw)?;
        let obj = object(Some(raw))?;
        let rated = date(obj.get("rated_at"))?;
        meta.insert("rating".into(), integer(obj.get("rating"), 1, 10)?.into());
        if r.ctx.ingest.moment_paused(rated)? {
            return Ok(None);
        }
        let key = format!(
            "trakt:rating:{}:{}:{}",
            meta_str(&meta, "type").need()?,
            meta.get("trakt_id").and_then(Value::as_i64).need()?,
            rated.timestamp()
        );
        let subtitle = meta.get("show").cloned().unwrap_or(Value::Null);
        Ok(Some(Event::from_value(&json!({
            "kind": "instant",
            "type": "rating",
            "source": "trakt",
            "device_id": kapi_store::device::device_id(&r.ctx.db)?,
            "dedup_key": key,
            "title": title,
            "subtitle": subtitle,
            "started_at": rated.json(),
            "meta": meta,
        }))?))
    }

    fn queue_show(state: &mut Map<String, Value>, item: &Value) -> TResult<()> {
        let (_, _, meta) = media(item)?;
        let show_id = meta.get("show_trakt_id").cloned().or_else(|| {
            (meta_str(&meta, "type") == Some("show")).then(|| meta["trakt_id"].clone())
        });
        if let Some(show_id) = show_id {
            let pending = state
                .entry("progress_pending")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .ok_or_else(|| PollError::Other("progress_pending".into()))?;
            if !pending.contains(&show_id) {
                pending.push(show_id);
                if pending.len() > 10_000 {
                    return Err(invalid().into());
                }
            }
        }
        Ok(())
    }

    pub(super) async fn pages(
        &self,
        r: &Round<'_>,
        state: &mut Map<String, Value>,
        kind: &str,
        activity: Value,
    ) -> TResult<()> {
        let db = r.env.db;
        let (job_key, activity_key) = (format!("{kind}_job"), format!("{kind}_activity"));
        let mut job = match state.get(&job_key) {
            Some(Value::Object(job)) => job.clone(),
            Some(_) => return Err(PollError::Other("job".into()).into()),
            None => {
                if state.get(&activity_key) == Some(&activity) {
                    return Ok(());
                }
                let mut job = Map::new();
                job.insert("page".into(), 1.into());
                job.insert("activity".into(), activity.clone());
                job.insert("end".into(), r.env.now().timestamp().into());
                if kind == "watchlist" {
                    job.insert("generation".into(), kapi_store::new_id()?.into());
                }
                if kind == "history" {
                    job.insert(
                        "start".into(),
                        state.get("since").cloned().ok_or_else(invalid)?,
                    );
                }
                state.insert(job_key.clone(), Value::Object(job.clone()));
                job
            }
        };
        let jstr = |job: &Map<String, Value>, key: &str| -> PollResult<String> {
            job.get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| PollError::Other(format!("job.{key}")))
        };
        for _ in 0..PAGES_PER_ROUND {
            let page = job
                .get("page")
                .and_then(Value::as_i64)
                .ok_or_else(|| PollError::Other("job.page".into()))?;
            let mut call = Call::get("");
            let path = format!("/sync/{kind}");
            call.path = &path;
            call.token = Some(&r.token);
            call.generation = Some(r.generation);
            call.params = vec![
                ("page", page.to_string()),
                ("limit", PAGE_LIMIT.to_string()),
                ("extended", "full".into()),
            ];
            if kind == "history" {
                call.params.push(("start_at", jstr(&job, "start")?));
                call.params.push(("end_at", jstr(&job, "end")?));
            }
            let reply = self.request(&r.env, call).await?;
            let items = match reply.json {
                Some(Value::Array(items)) if items.len() <= PAGE_LIMIT => items,
                _ => return Err(invalid().into()),
            };
            if let Some(current) = reply.headers.get("x-pagination-page") {
                if py_int(&current) != Some(i128::from(page)) {
                    return Err(invalid().into());
                }
            }
            let last_page = match reply.headers.get("x-pagination-page-count") {
                Some(count) => {
                    let count = py_int(&count)
                        .filter(|n| (0..=MAX_PAGES).contains(n))
                        .ok_or_else(invalid)?;
                    i128::from(page) >= count
                }
                // A full page without a count leaves the end of the scan unknown.
                None => items.len() < PAGE_LIMIT,
            };
            if !last_page && i128::from(page) >= MAX_PAGES {
                return Err(invalid().into());
            }
            for item in &items {
                let mut accepted = false;
                let mut event = None;
                match kind {
                    "history" => {
                        let watched = date(object(Some(item))?.get("watched_at"))?;
                        let start = state_date(job.get("start"))?;
                        let end = state_date(job.get("end"))?;
                        if !(start <= watched && watched <= end) {
                            continue;
                        }
                        event = self.history_event(r, item)?;
                    }
                    "ratings" => event = self.rating_event(r, item)?,
                    _ => {
                        let (title, _, meta) = media(item)?;
                        let listed = date(object(Some(item))?.get("listed_at"))?;
                        if r.ctx.ingest.moment_paused(listed)? {
                            continue;
                        }
                        let mut payload = Map::new();
                        payload.insert("title".into(), title.into());
                        payload.extend(meta.clone());
                        let key = format!(
                            "{}:{}",
                            meta_str(&meta, "type").need()?,
                            meta.get("trakt_id").and_then(Value::as_i64).need()?
                        );
                        let generation = jstr(&job, "generation")?;
                        accepted = self.guarded(&r.env, r.generation, || {
                            Ok(r.ctx.ingest.put_snapshot(
                                "trakt",
                                "watchlist",
                                &key,
                                &Value::Object(payload),
                                &generation,
                            )?)
                        })?;
                    }
                }
                if let Some(event) = event {
                    let result = self.guarded(&r.env, r.generation, || {
                        Ok(r.ctx.ingest.submit_events(&[event])?)
                    })?;
                    accepted = result.inserted > 0 || result.updated > 0;
                }
                if accepted && (kind == "history" || kind == "watchlist") {
                    Self::queue_show(state, item)?;
                }
            }
            if last_page {
                if kind == "history" {
                    let known = kapi_store::queries::trakt_known_show_ids(db, 10_000)?;
                    let pending = state
                        .entry("progress_pending")
                        .or_insert_with(|| json!([]))
                        .as_array_mut()
                        .ok_or_else(|| PollError::Other("progress_pending".into()))?;
                    for ident in known {
                        let value = Value::from(ident);
                        if !pending.contains(&value) && pending.len() < 10_000 {
                            pending.push(value);
                        }
                    }
                    let collect = state_date(state.get("collect_since").or(job.get("start")))?;
                    let floor = state_date(job.get("end"))?
                        .checked_add_seconds(-86_400)
                        .ok_or_else(invalid)?;
                    state.insert("since".into(), collect.max(floor).timestamp().into());
                }
                if kind == "watchlist" {
                    let generation = jstr(&job, "generation")?;
                    r.ctx
                        .ingest
                        .finish_snapshots("trakt", "watchlist", &generation)?;
                }
                state.insert(
                    activity_key.clone(),
                    job.get("activity").cloned().unwrap_or(Value::Null),
                );
                state.remove(&job_key);
                save_state(db, STATE_KEY, &Value::Object(state.clone()))?;
                return Ok(());
            }
            job.insert("page".into(), (page + 1).into());
            state.insert(job_key.clone(), Value::Object(job.clone()));
            save_state(db, STATE_KEY, &Value::Object(state.clone()))?;
        }
        Ok(())
    }

    pub(super) async fn progress(
        &self,
        r: &Round<'_>,
        state: &mut Map<String, Value>,
    ) -> TResult<()> {
        let db = r.env.db;
        let count = state
            .entry("progress_pending")
            .or_insert_with(|| json!([]))
            .as_array()
            .map_or(0, Vec::len);
        for _ in 0..count.min(2) {
            let first = state["progress_pending"][0].clone();
            let ident = integer(Some(&first), 1, i64::MAX)?;
            let path = format!("/shows/{ident}/progress/watched");
            let mut call = Call::get(&path);
            call.allowed = &[200, 404];
            call.token = Some(&r.token);
            call.generation = Some(r.generation);
            let reply = self.request(&r.env, call).await?;
            if reply.status == 200 {
                let raw = reply.json.ok_or_else(invalid)?;
                let raw = object(Some(&raw))?;
                // The progress endpoint has no title: use only previously ingested show names.
                let row: Option<String> = kapi_store::queries::trakt_show_event_meta(db, ident)?;
                let mut title: Option<String> = match row {
                    Some(meta) => {
                        let meta: Value = serde_json::from_str(&meta)
                            .map_err(|_| PollError::Other("meta".into()))?;
                        Some(
                            meta.get("show")
                                .and_then(Value::as_str)
                                .ok_or_else(|| PollError::Other("show".into()))?
                                .to_owned(),
                        )
                    }
                    None => None,
                };
                if title.is_none() {
                    let snapshot: Option<String> = kapi_store::queries::source_snapshot_payload(
                        db,
                        "trakt",
                        "watchlist",
                        &format!("show:{ident}"),
                    )?;
                    if let Some(payload) = snapshot {
                        let payload: Value = serde_json::from_str(&payload)
                            .map_err(|_| PollError::Other("snapshot".into()))?;
                        title = Some(
                            payload
                                .get("title")
                                .and_then(Value::as_str)
                                .ok_or_else(|| PollError::Other("title".into()))?
                                .to_owned(),
                        );
                    }
                }
                if let Some(title) = title.filter(|t| !t.is_empty()) {
                    let mut payload = json!({
                        "title": title, "show": title, "trakt_id": ident,
                        "aired": integer(raw.get("aired"), 0, i64::MAX)?,
                        "completed": integer(raw.get("completed"), 0, i64::MAX)?,
                    });
                    if let Some(last) = raw.get("last_watched_at").filter(|v| !v.is_null()) {
                        payload["last_watched_at"] = date(Some(last))?.timestamp().into();
                    }
                    let generation = r.env.now().timestamp();
                    self.guarded(&r.env, r.generation, || {
                        Ok(r.ctx.ingest.put_snapshot(
                            "trakt",
                            "progress",
                            &ident.to_string(),
                            &payload,
                            &generation,
                        )?)
                    })?;
                }
            }
            if let Some(pending) = state
                .get_mut("progress_pending")
                .and_then(Value::as_array_mut)
            {
                pending.remove(0);
            }
            save_state(db, STATE_KEY, &Value::Object(state.clone()))?;
        }
        Ok(())
    }

    pub(super) async fn collect(&self, ctx: &SourceContext) -> TResult<()> {
        let generation = self.gen();
        let env = Env::of(ctx);
        self.ready(&env)?;
        let token = self.access_token(&env, generation).await?;
        let round = Round {
            env,
            ctx,
            token,
            generation,
        };
        self.watching(&round).await?;
        let mut call = Call::get("/sync/last_activities");
        call.token = Some(&round.token);
        call.generation = Some(generation);
        let reply = self.request(&round.env, call).await?;
        let raw = reply.json.ok_or_else(invalid)?;
        let raw = object(Some(&raw))?.clone();
        let mut state = state_map(&ctx.db)?;
        let now = ctx.now().timestamp();
        let since = state
            .entry("since")
            .or_insert_with(|| now.clone().into())
            .clone();
        state.entry("collect_since").or_insert(since);
        for (kind, field, groups) in [
            ("history", "watched_at", &["movies", "episodes"][..]),
            (
                "ratings",
                "rated_at",
                &["movies", "shows", "seasons", "episodes"][..],
            ),
            (
                "watchlist",
                "watchlisted_at",
                &["movies", "shows", "seasons", "episodes"][..],
            ),
        ] {
            let activity = activity(&raw, field, groups)?;
            self.pages(&round, &mut state, kind, activity).await?;
        }
        self.progress(&round, &mut state).await?;
        save_state(&ctx.db, STATE_KEY, &Value::Object(state))?;
        lock(&self.auth).reason = None;
        ctx.publish(SourceStatus::new("trakt", true, State::Ok).last_sync(ctx.now()));
        Ok(())
    }

    pub(super) fn clear_now(&self, ingest: &Ingest) {
        let _ = ingest.set_now("watching", "trakt", None);
    }
}
