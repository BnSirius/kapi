// -- state & collection -----------------------------------------------------------------

use super::parse::{game_key, games, int_u32, integer, queue_key, summary, Game};
use super::{
    invalid_response, load, lock, object_of, save, sha_hex, Env, Fail, Steam, EVENT_BATCH,
    MAX_ACHIEVEMENT_REQUESTS, MAX_LIBRARY_BATCH, MAX_QUEUE_SCAN, MAX_RECENT, QUEUE_PREFIX, R,
    STATE_KEY,
};
use crate::error::PollError;
use crate::source::{SourceContext, SourceStatus, State};
use kapi_model::{py_strip, Event, Utc};
use kapi_store::ingest::{matches_rules, Ingest};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

impl Steam {
    pub(super) fn clear_now(&self, ingest: &Ingest) {
        *lock(&self.now_game) = None;
        let _ = ingest.set_now("game", "steam", None);
    }

    /// The reference `_guarded_state`: policy check and state mutation in one transaction (and, via
    /// [`Database::exclusive`], one critical section with the round-is-current check).
    fn guarded_state(
        &self,
        ctx: &SourceContext,
        generation: u64,
        appid: u64,
        names: &[String],
        writes: &[(String, Value)],
    ) -> R<bool> {
        ctx.db.exclusive(|| -> R<bool> {
            self.check(&Env::of(ctx), generation)?;
            Ok(Self::guarded_in_tx(ctx, appid, names, writes)?)
        })
    }
    fn guarded_in_tx(
        ctx: &SourceContext,
        appid: u64,
        names: &[String],
        writes: &[(String, Value)],
    ) -> kapi_store::Result<bool> {
        ctx.db.transaction(|c| {
            let rules = Ingest::store_rules(c)?;
            let probe = [("game", names.to_vec()), ("title", names.to_vec())];
            if matches_rules(&rules, &probe) {
                c.delete_setting(&game_key(appid))?;
                c.delete_setting(&queue_key(appid))?;
                return Ok(false);
            }
            for (key, value) in writes {
                c.put_setting_json(key, value)?;
            }
            Ok(true)
        })
    }
    /// The reference `_submit_guarded`: policy check + submission under one lock.
    fn submit_guarded(
        &self,
        ctx: &SourceContext,
        generation: u64,
        appid: u64,
        names: &[String],
        events: &[Event],
    ) -> R<bool> {
        ctx.db.exclusive(|| -> R<bool> {
            self.check(&Env::of(ctx), generation)?;
            if !Self::guarded_in_tx(ctx, appid, names, &[])? {
                return Ok(false);
            }
            ctx.ingest.submit_events(events)?;
            Ok(true)
        })
    }

    fn set_now(&self, ctx: &SourceContext, live: Option<(u64, String)>) -> R<()> {
        let Some(live) = live else {
            self.clear_now(&ctx.ingest);
            return Ok(());
        };
        let since = {
            let mut now = lock(&self.now_game);
            match now.as_ref() {
                Some((current, since)) if *current == live => *since,
                _ => {
                    let since = ctx.now();
                    *now = Some((live.clone(), since));
                    since
                }
            }
        };
        ctx.ingest.set_now(
            "game",
            "steam",
            Some(&json!({"name": live.1, "since": since.json()})),
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn apply_library(
        &self,
        ctx: &SourceContext,
        games: &[(Game, u64)],
        recent: &BTreeMap<u64, u64>,
        state: &mut Map<String, Value>,
        generation: u64,
        account: &str,
    ) -> R<()> {
        let env = Env::of(ctx);
        let now = ctx.now();
        if self.rebaseline.swap(false, Ordering::SeqCst) {
            state.insert("library_cursor".into(), 0.into());
            state.insert("rebaseline".into(), true.into());
        }
        let rebaseline = state.get("rebaseline").and_then(Value::as_bool) == Some(true);
        // games() limits the validated owned snapshot. Keep baselines for absent AppIDs:
        // a valid-looking empty or partial response need not mean those games are gone.
        // Steam does not paginate this endpoint. Only retain a bounded selection of
        // references, not a second full library. Resume in AppID order next round.
        let cursor = state
            .get("library_cursor")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let mut ordered: Vec<&Game> = games.iter().map(|(g, _)| g).collect();
        ordered.sort_by_key(|g| g.appid);
        let mut selected: Vec<&Game> = ordered
            .iter()
            .copied()
            .filter(|g| g.appid > cursor)
            .take(MAX_LIBRARY_BATCH)
            .collect();
        if selected.is_empty() {
            selected = ordered.iter().copied().take(MAX_LIBRARY_BATCH).collect();
        }
        let identity = kapi_store::device::device_id(&ctx.db)?;
        for item in &selected {
            self.check(&env, generation)?;
            let (appid, name, total, icon) =
                (item.appid, item.name.clone(), item.total, &item.icon);
            let key = game_key(appid);
            let mut previous = load(&ctx.db, &key)?.map(|v| object_of(Some(v)));
            let mut names = vec![name.clone()];
            if let Some(previous) = &previous {
                names.extend(
                    previous
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                );
                let pending = previous.get("pending_event");
                for field in ["title", "subtitle"] {
                    names.extend(
                        pending
                            .and_then(|p| p.get(field))
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    );
                }
            }
            if !self.guarded_state(ctx, generation, appid, &names, &[])? {
                continue;
            }
            // A write-ahead event survives a crash between Ingest and state save. Finish it
            // before deriving a later delta, even if Steam advanced again.
            if previous
                .as_ref()
                .is_some_and(|p| p.contains_key("pending_event"))
            {
                if !rebaseline {
                    let pending = previous
                        .as_ref()
                        .and_then(|p| p.get("pending_event"))
                        .cloned();
                    let event = Event::from_value(&pending.ok_or(Fail::Bad)?)?;
                    if !self.submit_guarded(ctx, generation, appid, &names, &[event])? {
                        continue;
                    }
                    self.check(&env, generation)?;
                }
                if let Some(p) = previous.as_mut() {
                    p.remove("pending_event");
                }
                let write = [(
                    key.clone(),
                    Value::Object(previous.clone().unwrap_or_default()),
                )];
                if !self.guarded_state(ctx, generation, appid, &names, &write)? {
                    continue;
                }
            }
            let before = previous
                .as_ref()
                .map(|p| p.get("total").and_then(Value::as_u64).ok_or(Fail::Bad))
                .transpose()?;
            let high = before.map_or(total, |b| b.max(total));
            let paused_gap = match &previous {
                Some(p) => {
                    let observed = p
                        .get("observed_at")
                        .and_then(Value::as_str)
                        .ok_or(Fail::Bad)?
                        .to_owned();
                    kapi_store::queries::pause_overlaps_range(&ctx.db, &observed, &now.timestamp())?
                }
                None => false,
            };
            // Queue once for initial import, then only when the high-water counter increases.
            if before.is_none_or(|b| total > b) {
                let qkey = queue_key(appid);
                if load(&ctx.db, &qkey)?.is_none() {
                    let write = [(qkey, json!({"attempt": 0, "retry_at": now.timestamp()}))];
                    if !self.guarded_state(ctx, generation, appid, &names, &write)? {
                        continue;
                    }
                }
            }
            if let Some(b) = before.filter(|b| total > *b && !rebaseline && !paused_gap) {
                let delta = total - b;
                let observed_from = previous
                    .as_ref()
                    .and_then(|p| p.get("observed_at"))
                    .cloned()
                    .unwrap_or(Value::Null);
                let mut meta = json!({
                    "appid": appid, "timing": "estimated", "estimated": true,
                    "observed_from": observed_from, "observed_until": now.timestamp(),
                    "playtime_before_minutes": b, "playtime_after_minutes": total,
                    "offline_or_deck_possible": true,
                });
                if !icon.is_empty() {
                    meta["icon_hash"] = icon.clone().into();
                }
                if let Some(minutes) = recent.get(&appid) {
                    meta["playtime_2weeks_minutes"] = (*minutes).into();
                }
                // An explicit estimate ending at observation time, never a claimed start clock.
                let started = now
                    .checked_add_seconds(-(delta as i64) * 60)
                    .ok_or(Fail::Bad)?;
                let event = Event::from_value(&json!({
                    "kind": "span", "type": "game", "source": "steam",
                    "device_id": identity,
                    "dedup_key": format!("steam:play:{account}:{appid}:{b}:{total}"),
                    "title": name, "started_at": started.json(),
                    "duration_s": delta * 60, "meta": meta,
                }))?;
                let write = [(
                    key.clone(),
                    json!({
                        "total": high, "observed_at": now.timestamp(), "name": name,
                        "appid": appid, "icon_hash": icon, "pending_event": event.to_value(),
                    }),
                )];
                if !self.guarded_state(ctx, generation, appid, &names, &write)? {
                    continue;
                }
                if !self.submit_guarded(ctx, generation, appid, &names, &[event])? {
                    continue;
                }
                self.check(&env, generation)?;
            }
            let write = [(
                key,
                json!({
                    "total": high, "observed_at": now.timestamp(), "name": name,
                    "appid": appid, "icon_hash": icon,
                }),
            )];
            self.guarded_state(ctx, generation, appid, &names, &write)?;
        }
        let last = selected.last().map_or(0, |g| g.appid);
        state.insert("library_cursor".into(), last.into());
        // Keep rebaseline for a whole bounded pass (not just the first batch).
        let more = games.iter().any(|(g, _)| g.appid > last);
        state.insert("rebaseline".into(), (rebaseline && more).into());
        save(&ctx.db, STATE_KEY, &Value::Object(state.clone()))?;
        Ok(())
    }

    async fn achievements(
        &self,
        ctx: &SourceContext,
        state: &mut Map<String, Value>,
        generation: u64,
        account: &str,
    ) -> R<()> {
        let env = Env::of(ctx);
        let cursor = state
            .get("achievement_cursor")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let glob = format!("{QUEUE_PREFIX}*");
        let mut rows: Vec<(String, String)> =
            ctx.db.settings_glob(&glob, Some(&cursor), MAX_QUEUE_SCAN)?;
        if rows.is_empty() && !cursor.is_empty() {
            rows = ctx.db.settings_glob(&glob, None, MAX_QUEUE_SCAN)?;
        }
        let mut requested = 0;
        for (key, raw) in rows {
            self.check(&env, generation)?;
            state.insert("achievement_cursor".into(), key.clone().into());
            save(&ctx.db, STATE_KEY, &Value::Object(state.clone()))?;
            let mut job: Map<String, Value> = serde_json::from_str(&raw)
                .map_err(|_| Fail::Poll(PollError::Other("queue".into())))?;
            let retry_at = job
                .get("retry_at")
                .and_then(Value::as_str)
                .and_then(|t| Utc::parse(t).ok())
                .ok_or_else(|| Fail::Poll(PollError::Other("retry_at".into())))?;
            if retry_at > ctx.now() {
                continue;
            }
            let appid: u64 = key[QUEUE_PREFIX.len()..]
                .parse()
                .map_err(|_| Fail::Poll(PollError::Other("queue key".into())))?;
            let Some(game_state) = load(&ctx.db, &game_key(appid))? else {
                // A process may stop between initial queue and baseline writes. A removed
                // game can leave an orphan; never dereference or request it.
                ctx.db.delete_setting(&key)?;
                continue;
            };
            let game_name = game_state
                .get("name")
                .and_then(Value::as_str)
                .ok_or(Fail::Bad)?
                .to_owned();
            let names = [game_name.clone()];
            if !self.guarded_state(ctx, generation, appid, &names, &[])? {
                continue;
            }
            requested += 1;
            let request = self
                .request(
                    &env,
                    "achievements",
                    generation,
                    &[("appid", appid.into()), ("l", "english".into())],
                )
                .await;
            let value = match request {
                Ok(value) => value,
                Err(Fail::Bad) => return Err(Fail::Poll(invalid_response().into())),
                Err(other) => return Err(other),
            };
            match Self::achievement_entries(&value, appid, ctx.now(), account) {
                Err(Fail::Bad) => return Err(Fail::Poll(invalid_response().into())),
                Err(Fail::Poll(PollError::Source(e)))
                    if e.reason == "steam_achievements_unavailable" =>
                {
                    let attempt =
                        (job.get("attempt").and_then(Value::as_i64).unwrap_or(0) + 1).min(10);
                    job.insert("attempt".into(), attempt.into());
                    let wait = 86_400.min(300 * (1_i64 << attempt));
                    let retry = ctx.now().checked_add_seconds(wait).ok_or(Fail::Bad)?;
                    job.insert("retry_at".into(), retry.timestamp().into());
                    self.guarded_state(
                        ctx,
                        generation,
                        appid,
                        &names,
                        &[(key.clone(), Value::Object(job))],
                    )?;
                }
                Err(other) => return Err(other),
                Ok(entries) => {
                    self.check(&env, generation)?;
                    if !self.guarded_state(ctx, generation, appid, &names, &[])? {
                        continue;
                    }
                    self.import_achievements(ctx, generation, appid, &game_name, entries, account)?;
                    self.check(&env, generation)?;
                    ctx.db.delete_setting(&key)?;
                }
            }
            if requested >= MAX_ACHIEVEMENT_REQUESTS {
                break;
            }
        }
        Ok(())
    }

    fn import_achievements(
        &self,
        ctx: &SourceContext,
        generation: u64,
        appid: u64,
        game_name: &str,
        entries: &[Value],
        account: &str,
    ) -> R<()> {
        let env = Env::of(ctx);
        let names = [game_name.to_owned()];
        let identity = kapi_store::device::device_id(&ctx.db)?;
        let mut batch: Vec<Event> = Vec::new();
        let mut stopped = false;
        for item in entries {
            let unlocked = int_u32(Some(item.get("unlocktime").unwrap_or(&json!(0))))?;
            // Old APIs sometimes report achieved=1 with no date. Never invent one.
            if integer(item.get("achieved"), 1)? == 0 || unlocked == 0 {
                continue;
            }
            let api_name = item["apiname"].as_str().ok_or(Fail::Bad)?;
            let digest = sha_hex(api_name);
            let title = item
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !py_strip(s).is_empty())
                .unwrap_or(api_name);
            let at = Utc::from_unix_seconds(unlocked as i64).ok_or(Fail::Bad)?;
            batch.push(Event::from_value(&json!({
                "kind": "instant", "type": "achievement", "source": "steam",
                "device_id": identity,
                "dedup_key": format!("steam:achievement:{account}:{appid}:{digest}"),
                "title": title, "subtitle": game_name, "started_at": at.json(),
                "meta": {"appid": appid, "achievement_id": api_name, "game": game_name},
            }))?);
            if batch.len() == EVENT_BATCH {
                self.check(&env, generation)?;
                if !self.submit_guarded(ctx, generation, appid, &names, &batch)? {
                    stopped = true;
                    break;
                }
                batch.clear();
            }
        }
        let _ = stopped;
        if !batch.is_empty() {
            self.check(&env, generation)?;
            self.submit_guarded(ctx, generation, appid, &names, &batch)?;
        }
        Ok(())
    }

    pub(super) async fn collect(&self, ctx: &SourceContext) -> R<()> {
        let generation = self.gen();
        let env = Env::of(ctx);
        self.check(&env, generation)?;
        let steamid = self
            .credentials(&env)?
            .remove("steamid64")
            .unwrap_or_default();
        let account = sha_hex(&steamid);
        let value = self.request(&env, "summary", generation, &[]).await?;
        let live = summary(&value, &steamid)?;
        self.check(&env, generation)?;
        self.set_now(ctx, live)?;
        let owned = games(
            &self
                .request(
                    &env,
                    "owned",
                    generation,
                    &[
                        ("include_appinfo", true.into()),
                        ("include_played_free_games", true.into()),
                    ],
                )
                .await?,
            false,
        )?;
        let recent_games = games(
            &self
                .request(&env, "recent", generation, &[("count", MAX_RECENT.into())])
                .await?,
            true,
        )?;
        let recent: BTreeMap<u64, u64> = recent_games
            .iter()
            .map(|(g, weeks)| (g.appid, *weeks))
            .collect();
        self.check(&env, generation)?;
        let mut state = object_of(load(&ctx.db, STATE_KEY)?);
        self.apply_library(ctx, &owned, &recent, &mut state, generation, &account)?;
        self.achievements(ctx, &mut state, generation, &account)
            .await?;
        self.check(&env, generation)?;
        let pending = ctx.db.has_setting_glob(&format!("{QUEUE_PREFIX}*"))?;
        *lock(&self.failures) = 0;
        let status = SourceStatus::new(
            "steam",
            true,
            if pending { State::Degraded } else { State::Ok },
        )
        .last_sync(ctx.now());
        ctx.publish(if pending {
            status.reason("steam_achievement_import_pending")
        } else {
            status
        });
        Ok(())
    }
}
