//! 7.2 (K29) watch list: the titles the owner explicitly follows (or has explicitly dropped) in
//! the discovery calendar (`docs/KESIF-API.md`). K35: it is synchronized between the devices of a
//! sync group through the sourceless `follow.set` record (`docs/SENKRON-PROTOKOL.md` §4.10).
//!
//! The list lives in the `settings` table under [`KEY`], so it is encrypted with the rest of
//! the vault and is not exported (`export.rs` allows `timezone` and `source:*` only). Only a TMDB
//! id and a kind identify a title; the optional `title` is a display fallback the owner's own
//! client sent, never sent anywhere.
//!
//! Three states per `(kind, tmdb_id)`:
//! * `follow`: the title is on the list (shows and movies; independent of watch history).
//! * `mute`: a show the owner dropped. It stays on record so a show that appears in the calendar
//!   only because of watch history stays gone.
//! * `removed`: a **tombstone**. Movies have no history-derived rows, so dropping a movie removes
//!   it from the list, but the entry stays (hidden) so an older `follow` that arrives later from
//!   another device cannot bring the movie back.
//!
//! Synchronization is last-writer-wins per `(kind, tmdb_id)`: every entry remembers the time of
//! its last change (`changed_at`) and the device that made it (`by`); a change is applied only
//! when `(changed_at, by)` is greater than the stored pair, so applying is idempotent and
//! order-independent. A local change always wins over what this device already holds (its
//! `changed_at` is bumped above a newer remote one).
//!
//! The list is bounded ([`MAX_ENTRIES`], tombstones included). When it is full, the oldest mute
//! makes room first, then the oldest tombstone. A local change that finds neither is refused
//! ([`Change::Full`]); a change received from another device is dropped instead (an import must
//! never fail because of the cap).
use crate::{Conn, Result};
use kapi_model::Utc;
use kapi_sync::model::FollowSet;
use serde_json::{json, Value};

/// `settings.key` of the list.
pub const KEY: &str = "discover.follows";
/// Most entries kept (follows, mutes and tombstones together).
pub const MAX_ENTRIES: usize = 500;
/// Longest stored display title, in characters.
pub const TITLE_CHARS: usize = 200;

/// Kind of title (`Show` is TMDB `tv`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Movie,
    Show,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Show => "show",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "movie" => Some(Self::Movie),
            "show" => Some(Self::Show),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Follow,
    Mute,
    /// Tombstone: not on the list, kept only so an older change cannot bring the title back.
    Removed,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            Self::Follow => "follow",
            Self::Mute => "mute",
            Self::Removed => "removed",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "follow" => Some(Self::Follow),
            "mute" => Some(Self::Mute),
            "removed" => Some(Self::Removed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    pub tmdb_id: i64,
    pub state: State,
    pub title: Option<String>,
    /// UTC timestamp the title was followed (or muted).
    pub at: String,
    /// UTC timestamp of the last change (the last-writer-wins key).
    pub changed_at: String,
    /// Device that made the last change (second part of the key; `""` before sync existed).
    pub by: String,
}

impl Entry {
    /// The `follow.set` record body that carries this entry's current state.
    pub fn record(&self) -> FollowSet {
        FollowSet {
            kind: self.kind.name().to_owned(),
            tmdb_id: self.tmdb_id as u64,
            state: self.state.name().to_owned(),
            title: self.title.clone(),
            added_at: self.at.clone(),
            changed_at: self.changed_at.clone(),
        }
    }
    fn version(&self) -> (&str, &str) {
        (&self.changed_at, &self.by)
    }
}

/// Result of a change: `Full` means nothing was written (no mute or tombstone left to evict);
/// `Unchanged` that the list already said so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Done,
    Unchanged,
    Full,
}

/// The whole list, in memory; [`Follows::follow`], [`Follows::unfollow`] and
/// [`Follows::merge`] hold the rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Follows {
    entries: Vec<Entry>,
}

fn valid_id(id: i64) -> bool {
    (1..=2_147_483_647).contains(&id)
}

fn clean_title(title: Option<&str>) -> Option<String> {
    let text = title?.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = text.chars().take(TITLE_CHARS).collect();
    // cutting may leave a trailing space; the record body must be in normalized form
    let text = cut.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

/// Time of a local change: `now`, but always after what the entry already holds (a remote
/// device with a fast clock must not make the owner's own action lose).
fn stamp(previous: Option<&Entry>, now: &str) -> String {
    match previous {
        Some(p) if p.changed_at.as_str() >= now => Utc::parse(&p.changed_at)
            .ok()
            .and_then(|t| t.checked_add_micros(1))
            .map(Utc::timestamp)
            .unwrap_or_else(|| now.to_owned()),
        _ => now.to_owned(),
    }
}

impl Follows {
    /// Reads a stored document; anything malformed is dropped entry by entry.
    pub fn from_value(value: Option<&Value>) -> Self {
        let mut out = Self::default();
        let items = value
            .and_then(|v| v.get("items"))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        for item in items {
            let kind = item
                .get("kind")
                .and_then(Value::as_str)
                .and_then(Kind::parse);
            let id = item
                .get("tmdb_id")
                .and_then(Value::as_i64)
                .filter(|n| valid_id(*n));
            let state = item
                .get("state")
                .and_then(Value::as_str)
                .and_then(State::parse);
            let at = item.get("at").and_then(Value::as_str);
            let (Some(kind), Some(tmdb_id), Some(state), Some(at)) = (kind, id, state, at) else {
                continue;
            };
            if out.find(kind, tmdb_id).is_some() || out.entries.len() >= MAX_ENTRIES {
                continue;
            }
            out.entries.push(Entry {
                kind,
                tmdb_id,
                state,
                title: clean_title(item.get("title").and_then(Value::as_str)),
                at: at.to_owned(),
                changed_at: item
                    .get("changed_at")
                    .and_then(Value::as_str)
                    .unwrap_or(at)
                    .to_owned(),
                by: item
                    .get("by")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            });
        }
        out
    }

    pub fn to_value(&self) -> Value {
        let items: Vec<Value> = self
            .entries
            .iter()
            .map(|e| {
                json!({
                    "kind": e.kind.name(),
                    "tmdb_id": e.tmdb_id,
                    "state": e.state.name(),
                    "title": e.title,
                    "at": e.at,
                    "changed_at": e.changed_at,
                    "by": e.by,
                })
            })
            .collect();
        json!({"v": 1, "items": items})
    }

    /// Entries on the list: followed and muted titles (tombstones are not entries).
    pub fn entries(&self) -> Vec<&Entry> {
        self.entries
            .iter()
            .filter(|e| e.state != State::Removed)
            .collect()
    }

    /// Everything stored, tombstones included.
    pub fn stored(&self) -> &[Entry] {
        &self.entries
    }

    fn find(&self, kind: Kind, id: i64) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| e.kind == kind && e.tmdb_id == id)
    }

    /// The entry of a title; a tombstone counts as absent.
    pub fn get(&self, kind: Kind, id: i64) -> Option<&Entry> {
        self.find(kind, id)
            .map(|at| &self.entries[at])
            .filter(|e| e.state != State::Removed)
    }

    /// The stored record of a title, tombstone included.
    pub fn raw(&self, kind: Kind, id: i64) -> Option<&Entry> {
        self.find(kind, id).map(|at| &self.entries[at])
    }

    /// Followed titles (state `follow`), newest first.
    pub fn followed(&self) -> Vec<&Entry> {
        let mut list: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| e.state == State::Follow)
            .collect();
        list.sort_by(|a, b| b.at.cmp(&a.at).then(a.tmdb_id.cmp(&b.tmdb_id)));
        list
    }

    pub fn is_muted(&self, kind: Kind, id: i64) -> bool {
        self.get(kind, id).is_some_and(|e| e.state == State::Mute)
    }

    /// Makes room for one more entry: the oldest mute goes first, then the oldest tombstone.
    fn make_room(&mut self) -> bool {
        if self.entries.len() < MAX_ENTRIES {
            return true;
        }
        for state in [State::Mute, State::Removed] {
            let oldest = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.state == state)
                .min_by(|a, b| a.1.changed_at.cmp(&b.1.changed_at))
                .map(|(at, _)| at);
            if let Some(at) = oldest {
                self.entries.remove(at);
                return true;
            }
        }
        false
    }

    /// Puts a title on the list. Following again keeps the original `at`; a mute or a
    /// tombstone is replaced.
    pub fn follow(
        &mut self,
        kind: Kind,
        id: i64,
        title: Option<&str>,
        now: &str,
        by: &str,
    ) -> Change {
        if !valid_id(id) {
            return Change::Unchanged;
        }
        let title = clean_title(title);
        if let Some(at) = self.find(kind, id) {
            let changed = stamp(Some(&self.entries[at]), now);
            let entry = &mut self.entries[at];
            let mut touched = false;
            if entry.state != State::Follow {
                entry.state = State::Follow;
                entry.at = now.to_owned();
                touched = true;
            }
            if title.is_some() && title != entry.title {
                entry.title = title;
                touched = true;
            }
            if !touched {
                return Change::Unchanged;
            }
            entry.changed_at = changed;
            entry.by = by.to_owned();
            return Change::Done;
        }
        if !self.make_room() {
            return Change::Full;
        }
        self.entries.push(Entry {
            kind,
            tmdb_id: id,
            state: State::Follow,
            title,
            at: now.to_owned(),
            changed_at: now.to_owned(),
            by: by.to_owned(),
        });
        Change::Done
    }

    /// Drops a title. A show is recorded as muted (so history cannot bring it back); a movie
    /// becomes a tombstone. Dropping something already dropped changes nothing.
    pub fn unfollow(&mut self, kind: Kind, id: i64, now: &str, by: &str) -> Change {
        if !valid_id(id) {
            return Change::Unchanged;
        }
        let existing = self.find(kind, id);
        let state = existing.map(|at| self.entries[at].state);
        let target = match (kind, state) {
            (Kind::Movie, None | Some(State::Removed)) | (Kind::Show, Some(State::Mute)) => {
                return Change::Unchanged
            }
            (Kind::Movie, Some(_)) => State::Removed,
            (Kind::Show, _) => State::Mute,
        };
        let Some(at) = existing else {
            if !self.make_room() {
                return Change::Full;
            }
            self.entries.push(Entry {
                kind,
                tmdb_id: id,
                state: target,
                title: None,
                at: now.to_owned(),
                changed_at: now.to_owned(),
                by: by.to_owned(),
            });
            return Change::Done;
        };
        let changed = stamp(Some(&self.entries[at]), now);
        let entry = &mut self.entries[at];
        entry.state = target;
        entry.changed_at = changed;
        entry.by = by.to_owned();
        if target == State::Mute {
            entry.at = now.to_owned();
        } else {
            entry.title = None;
        }
        Change::Done
    }

    /// Applies a change made on another device (last writer wins by `(changed_at, author)`).
    /// Idempotent and independent of arrival order. Never an error: when the list is full of
    /// follows and the title is new, the change is dropped (`Full`).
    pub fn merge(&mut self, set: &FollowSet, author: &str) -> Change {
        let (Some(kind), Some(state)) = (Kind::parse(&set.kind), State::parse(&set.state)) else {
            return Change::Unchanged;
        };
        let id = set.tmdb_id as i64;
        if !valid_id(id) {
            return Change::Unchanged;
        }
        let title = clean_title(set.title.as_deref());
        match self.find(kind, id) {
            Some(at) => {
                let entry = &mut self.entries[at];
                if entry.version() >= (set.changed_at.as_str(), author) {
                    return Change::Unchanged;
                }
                entry.state = state;
                entry.at = set.added_at.clone();
                entry.changed_at = set.changed_at.clone();
                entry.by = author.to_owned();
                // the record carries the whole state: the title included (order-independent)
                entry.title = if state == State::Removed { None } else { title };
                Change::Done
            }
            None => {
                if !self.make_room() {
                    return Change::Full;
                }
                self.entries.push(Entry {
                    kind,
                    tmdb_id: id,
                    state,
                    title,
                    at: set.added_at.clone(),
                    changed_at: set.changed_at.clone(),
                    by: author.to_owned(),
                });
                Change::Done
            }
        }
    }
}

/// The stored list (empty when none was ever written).
pub fn load(c: &Conn<'_>) -> Result<Follows> {
    Ok(Follows::from_value(c.setting_json(KEY)?.as_ref()))
}

/// Read-modify-write inside the caller's transaction (written only on [`Change::Done`]).
pub fn change(
    c: &Conn<'_>,
    apply: impl FnOnce(&mut Follows) -> Change,
) -> Result<(Change, Follows)> {
    let mut list = load(c)?;
    let result = apply(&mut list);
    if result == Change::Done {
        c.put_setting_json(KEY, &list.to_value())?;
    }
    Ok((result, list))
}

/// This device's id (`""` before it has one; it only breaks ties).
fn local_device(c: &Conn<'_>) -> Result<String> {
    Ok(match c.setting_json("device_id")? {
        Some(Value::String(id)) => id,
        _ => String::new(),
    })
}

/// A local change finished: queue its `follow.set` record when sync is on (same transaction),
/// and forget the answer a VDS gave for the list read (cache mode, K35).
fn after_local(c: &Conn<'_>, list: &Follows, kind: Kind, id: i64, now: &str) -> Result<()> {
    if let Some(entry) = list.raw(kind, id) {
        let at = Utc::parse(now).unwrap_or_else(|_| Utc::now());
        if let Some(sync) = crate::sync_hooks::Emitter::open(c, at)? {
            sync.follow_set(c, entry.record())?;
        }
    }
    crate::vds_cache::drop_follows(c)
}

/// Owner's `PUT`: follows a title and queues the sync record.
pub fn put(c: &Conn<'_>, kind: Kind, id: i64, title: Option<&str>, now: &str) -> Result<Change> {
    let by = local_device(c)?;
    let (result, list) = change(c, |list| list.follow(kind, id, title, now, &by))?;
    if result == Change::Done {
        after_local(c, &list, kind, id, now)?;
    }
    Ok(result)
}

/// Owner's `DELETE`: drops a title and queues the sync record.
pub fn delete(c: &Conn<'_>, kind: Kind, id: i64, now: &str) -> Result<Change> {
    let by = local_device(c)?;
    let (result, list) = change(c, |list| list.unfollow(kind, id, now, &by))?;
    if result == Change::Done {
        after_local(c, &list, kind, id, now)?;
    }
    Ok(result)
}

/// A `follow.set` record received from `author` (importer; never queues anything).
pub fn apply_remote(c: &Conn<'_>, set: &FollowSet, author: &str) -> Result<Change> {
    Ok(change(c, |list| list.merge(set, author))?.0)
}

/// Whether a local follow change is still queued (not yet acknowledged by the VDS or the
/// group). Cache mode serves the list read locally meanwhile so the change shows at once.
pub fn has_pending(c: &Conn<'_>) -> Result<bool> {
    Ok(c.one(
        "SELECT 1 FROM sync_outbox WHERE type = 'follow.set' LIMIT 1",
        [],
        |_| Ok(()),
    )?
    .is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    const T1: &str = "2026-11-28T10:00:00.000000Z";
    const T2: &str = "2026-11-28T11:00:00.000000Z";
    const T3: &str = "2026-11-28T12:00:00.000000Z";
    const D: &str = "dev-a";

    #[test]
    fn follow_keeps_the_first_time_and_unfollow_mutes_a_show_but_removes_a_movie() {
        let mut list = Follows::default();
        assert_eq!(
            list.follow(Kind::Show, 7, Some("  Dizi \n Yedi "), T1, D),
            Change::Done
        );
        assert_eq!(list.follow(Kind::Show, 7, None, T2, D), Change::Unchanged);
        let entry = list.get(Kind::Show, 7).unwrap();
        assert_eq!((entry.state, entry.at.as_str()), (State::Follow, T1));
        assert_eq!(entry.title.as_deref(), Some("Dizi Yedi"));
        list.unfollow(Kind::Show, 7, T2, D);
        assert!(list.is_muted(Kind::Show, 7));
        assert!(list.followed().is_empty());
        // following a muted show brings it back with a new time
        list.follow(Kind::Show, 7, None, T2, D);
        assert_eq!(list.get(Kind::Show, 7).unwrap().at, T2);
        // a show nobody followed can still be muted (history-derived rows)
        list.unfollow(Kind::Show, 8, T2, D);
        assert!(list.is_muted(Kind::Show, 8));
        // a movie has no history rows: dropping removes it, dropping nothing is a no-op
        list.follow(Kind::Movie, 9, None, T1, D);
        list.unfollow(Kind::Movie, 9, T2, D);
        list.unfollow(Kind::Movie, 10, T2, D);
        assert!(list.get(Kind::Movie, 9).is_none() && list.get(Kind::Movie, 10).is_none());
        // kinds are separate namespaces
        list.follow(Kind::Movie, 7, None, T1, D);
        assert_eq!(list.get(Kind::Movie, 7).unwrap().state, State::Follow);
        assert_eq!(list.get(Kind::Show, 7).unwrap().state, State::Follow);
    }

    #[test]
    fn followed_is_newest_first_and_the_title_is_bounded() {
        let mut list = Follows::default();
        list.follow(Kind::Show, 1, Some(&"x".repeat(500)), T1, D);
        list.follow(Kind::Movie, 2, None, T2, D);
        let order: Vec<i64> = list.followed().iter().map(|e| e.tmdb_id).collect();
        assert_eq!(order, [2, 1]);
        assert_eq!(
            list.get(Kind::Show, 1)
                .unwrap()
                .title
                .as_ref()
                .unwrap()
                .chars()
                .count(),
            TITLE_CHARS
        );
        assert_eq!(list.follow(Kind::Show, 0, None, T1, D), Change::Unchanged);
        assert_eq!(list.entries().len(), 2, "an invalid id is ignored");
    }

    #[test]
    fn a_full_list_evicts_the_oldest_mute_first_and_refuses_when_only_follows_remain() {
        let mut list = Follows::default();
        for id in 1..=MAX_ENTRIES as i64 {
            list.follow(Kind::Show, id, None, T2, D);
        }
        assert_eq!(list.follow(Kind::Show, 9999, None, T2, D), Change::Full);
        assert_eq!(list.unfollow(Kind::Show, 9999, T2, D), Change::Full);
        list.unfollow(Kind::Show, 3, T1, D);
        list.unfollow(Kind::Show, 4, T2, D);
        assert_eq!(list.follow(Kind::Movie, 5, None, T2, D), Change::Done);
        assert!(
            list.get(Kind::Show, 3).is_none(),
            "the oldest mute made room"
        );
        assert!(list.is_muted(Kind::Show, 4));
        assert_eq!(list.entries().len(), MAX_ENTRIES);
    }

    #[test]
    fn the_stored_document_round_trips_and_ignores_garbage() {
        let mut list = Follows::default();
        list.follow(Kind::Show, 1, Some("A"), T1, D);
        list.unfollow(Kind::Show, 2, T2, D);
        assert_eq!(Follows::from_value(Some(&list.to_value())), list);
        let junk = json!({"items": [
            {"kind": "book", "tmdb_id": 1, "state": "follow", "at": T1},
            {"kind": "show", "tmdb_id": 0, "state": "follow", "at": T1},
            {"kind": "show", "tmdb_id": 3, "state": "maybe", "at": T1},
            {"kind": "show", "tmdb_id": 4, "state": "follow"},
            {"kind": "show", "tmdb_id": 5, "state": "follow", "at": T1},
            {"kind": "show", "tmdb_id": 5, "state": "mute", "at": T2},
            "text",
        ]});
        let list = Follows::from_value(Some(&junk));
        assert_eq!(list.entries().len(), 1);
        assert_eq!(list.get(Kind::Show, 5).unwrap().state, State::Follow);
        assert_eq!(Follows::from_value(None), Follows::default());
    }

    fn set(kind: &str, id: u64, state: &str, title: Option<&str>, changed: &str) -> FollowSet {
        FollowSet {
            kind: kind.into(),
            tmdb_id: id,
            state: state.into(),
            title: title.map(str::to_owned),
            added_at: T1.into(),
            changed_at: changed.into(),
        }
    }

    #[test]
    fn merge_is_last_writer_wins_idempotent_and_order_independent() {
        let ops = [
            ("dev-a", set("show", 5, "follow", Some("Bir"), T1)),
            ("dev-b", set("show", 5, "mute", None, T2)),
            ("dev-a", set("show", 5, "follow", Some("Bir"), T3)),
        ];
        let state_after = |order: [usize; 3], twice: bool| {
            let mut list = Follows::default();
            for i in order {
                list.merge(&ops[i].1, ops[i].0);
                if twice {
                    assert_eq!(list.merge(&ops[i].1, ops[i].0), Change::Unchanged);
                }
            }
            let e = list.raw(Kind::Show, 5).unwrap().clone();
            (e.state, e.changed_at, e.by, e.title)
        };
        let want = (
            State::Follow,
            T3.to_owned(),
            "dev-a".to_owned(),
            Some("Bir".to_owned()),
        );
        for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0], [2, 0, 1]] {
            assert_eq!(state_after(order, false), want, "{order:?}");
            assert_eq!(state_after(order, true), want, "{order:?}");
        }
        // the same time on two devices: the greater device id wins, whatever the order
        let (a, b) = (
            set("show", 6, "follow", None, T2),
            set("show", 6, "mute", None, T2),
        );
        let mut one = Follows::default();
        one.merge(&a, "dev-a");
        one.merge(&b, "dev-b");
        let mut two = Follows::default();
        two.merge(&b, "dev-b");
        two.merge(&a, "dev-a");
        assert_eq!(one, two);
        assert!(one.is_muted(Kind::Show, 6));
    }

    #[test]
    fn a_removed_movie_stays_as_a_tombstone_so_an_older_follow_cannot_bring_it_back() {
        let mut list = Follows::default();
        list.merge(&set("movie", 9, "follow", Some("Film"), T1), "dev-a");
        list.merge(&set("movie", 9, "removed", None, T3), "dev-b");
        assert!(list.get(Kind::Movie, 9).is_none() && list.entries().is_empty());
        assert_eq!(list.raw(Kind::Movie, 9).unwrap().state, State::Removed);
        // an older follow arriving late (another device, packet order) changes nothing
        assert_eq!(
            list.merge(&set("movie", 9, "follow", Some("Film"), T2), "dev-c"),
            Change::Unchanged
        );
        assert!(list.followed().is_empty());
        // a newer follow wins again and has no stale title from before
        list.merge(&set("movie", 9, "follow", None, T3), "dev-c");
        assert_eq!(list.get(Kind::Movie, 9).unwrap().title, None);
        // a local drop of a movie also leaves a tombstone, stamped after a newer remote time
        let mut local = Follows::default();
        local.merge(&set("movie", 3, "follow", None, T3), "dev-z");
        assert_eq!(local.unfollow(Kind::Movie, 3, T1, D), Change::Done);
        let tomb = local.raw(Kind::Movie, 3).unwrap().clone();
        assert_eq!((tomb.state, tomb.by.as_str()), (State::Removed, D));
        assert!(tomb.changed_at.as_str() > T3, "the owner's own action wins");
        assert_eq!(local.unfollow(Kind::Movie, 3, T2, D), Change::Unchanged);
        // the record of that state round-trips through the strict parser
        let value = tomb.record().to_value();
        assert_eq!(FollowSet::from_value(&value).unwrap(), tomb.record());
    }

    #[test]
    fn merge_keeps_the_cap_evicting_mutes_then_tombstones_and_drops_when_only_follows_remain() {
        let mut list = Follows::default();
        for id in 1..=MAX_ENTRIES as u64 {
            list.merge(&set("show", id, "follow", None, T2), "dev-a");
        }
        assert_eq!(list.stored().len(), MAX_ENTRIES);
        // only follows: a new title from another device is dropped, never an error
        assert_eq!(
            list.merge(&set("show", 9999, "follow", None, T3), "dev-b"),
            Change::Full
        );
        assert!(list.raw(Kind::Show, 9999).is_none());
        // an existing title never needs room
        assert_eq!(
            list.merge(&set("show", 1, "mute", None, T3), "dev-b"),
            Change::Done
        );
        list.merge(&set("show", 2, "removed", None, T3), "dev-b");
        // oldest mute makes room first, then the oldest tombstone
        assert_eq!(
            list.merge(&set("movie", 10, "follow", None, T3), "dev-b"),
            Change::Done
        );
        assert!(list.raw(Kind::Show, 1).is_none(), "the mute went first");
        assert_eq!(list.raw(Kind::Show, 2).unwrap().state, State::Removed);
        assert_eq!(
            list.merge(&set("movie", 11, "follow", None, T3), "dev-b"),
            Change::Done
        );
        assert!(list.raw(Kind::Show, 2).is_none(), "then the tombstone");
        assert_eq!(list.stored().len(), MAX_ENTRIES);
    }

    #[test]
    fn a_stored_document_from_before_sync_still_loads() {
        let old = json!({"v": 1, "items": [
            {"kind": "show", "tmdb_id": 1, "state": "follow", "title": "A", "at": T1}]});
        let list = Follows::from_value(Some(&old));
        let e = list.get(Kind::Show, 1).unwrap();
        assert_eq!((e.changed_at.as_str(), e.by.as_str()), (T1, ""));
    }
}
