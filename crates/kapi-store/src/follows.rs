//! 7.2 (K29) watch list: the titles the owner explicitly follows (or has explicitly dropped) in
//! the discovery calendar (`docs/KESIF-API.md`).
//!
//! The list lives in the `settings` table under [`KEY`], so it is encrypted with the rest of
//! the vault, is not exported (`export.rs` allows `timezone` and `source:*` only) and is not
//! synchronized (per device, like the time zone). Only a TMDB id and a kind identify a title;
//! the optional `title` is a display fallback the owner's own client sent, never sent anywhere.
//!
//! Two states per `(kind, tmdb_id)`:
//! * `follow`: the title is on the list (shows and movies; independent of watch history).
//! * `mute`: a show the owner dropped. It stays on record so a show that appears in the calendar
//!   only because of watch history stays gone. Movies have no history-derived rows, so
//!   dropping a movie simply removes it.
//!
//! The list is bounded ([`MAX_ENTRIES`]); when it is full, the oldest mutes make room first.
use crate::{Conn, Result};
use serde_json::{json, Value};

/// `settings.key` of the list.
pub const KEY: &str = "discover.follows";
/// Most entries kept (follows and mutes together).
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    pub tmdb_id: i64,
    pub state: State,
    pub title: Option<String>,
    /// UTC timestamp the title was followed (or muted).
    pub at: String,
}

/// Result of a change: `Full` means nothing was written (no mute left to evict).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Done,
    Full,
}

/// The whole list, in memory; [`Follows::follow`] and [`Follows::unfollow`] hold the rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Follows {
    entries: Vec<Entry>,
}

fn valid_id(id: i64) -> bool {
    (1..=2_147_483_647).contains(&id)
}

fn clean_title(title: Option<&str>) -> Option<String> {
    let text = title?.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then(|| text.chars().take(TITLE_CHARS).collect())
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
            let state = match item.get("state").and_then(Value::as_str) {
                Some("follow") => Some(State::Follow),
                Some("mute") => Some(State::Mute),
                _ => None,
            };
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
                    "state": match e.state { State::Follow => "follow", State::Mute => "mute" },
                    "title": e.title,
                    "at": e.at,
                })
            })
            .collect();
        json!({"v": 1, "items": items})
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    fn find(&self, kind: Kind, id: i64) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| e.kind == kind && e.tmdb_id == id)
    }

    pub fn get(&self, kind: Kind, id: i64) -> Option<&Entry> {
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

    /// Makes room for one more entry by dropping the oldest mute.
    fn make_room(&mut self) -> bool {
        if self.entries.len() < MAX_ENTRIES {
            return true;
        }
        let oldest = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.state == State::Mute)
            .min_by(|a, b| a.1.at.cmp(&b.1.at))
            .map(|(at, _)| at);
        match oldest {
            Some(at) => {
                self.entries.remove(at);
                true
            }
            None => false,
        }
    }

    /// Puts a title on the list. Following again keeps the original `at`; a mute is replaced.
    pub fn follow(&mut self, kind: Kind, id: i64, title: Option<&str>, now: &str) -> Change {
        if !valid_id(id) {
            return Change::Done;
        }
        let title = clean_title(title);
        if let Some(at) = self.find(kind, id) {
            let entry = &mut self.entries[at];
            if entry.state == State::Mute {
                entry.state = State::Follow;
                entry.at = now.to_owned();
            }
            if title.is_some() {
                entry.title = title;
            }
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
        });
        Change::Done
    }

    /// Drops a title. A show is recorded as muted (so history cannot bring it back); a movie is
    /// removed. Dropping something already muted changes nothing.
    pub fn unfollow(&mut self, kind: Kind, id: i64, now: &str) -> Change {
        if !valid_id(id) {
            return Change::Done;
        }
        match (kind, self.find(kind, id)) {
            (Kind::Movie, Some(at)) => {
                self.entries.remove(at);
            }
            (Kind::Movie, None) => {}
            (Kind::Show, Some(at)) => {
                let entry = &mut self.entries[at];
                if entry.state == State::Follow {
                    entry.state = State::Mute;
                    entry.at = now.to_owned();
                }
            }
            (Kind::Show, None) => {
                if !self.make_room() {
                    return Change::Full;
                }
                self.entries.push(Entry {
                    kind,
                    tmdb_id: id,
                    state: State::Mute,
                    title: None,
                    at: now.to_owned(),
                });
            }
        }
        Change::Done
    }
}

/// The stored list (empty when none was ever written).
pub fn load(c: &Conn<'_>) -> Result<Follows> {
    Ok(Follows::from_value(c.setting_json(KEY)?.as_ref()))
}

/// Read-modify-write inside the caller's transaction.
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

#[cfg(test)]
mod tests {
    use super::*;

    const T1: &str = "2026-11-28T10:00:00.000000Z";
    const T2: &str = "2026-11-28T11:00:00.000000Z";

    #[test]
    fn follow_keeps_the_first_time_and_unfollow_mutes_a_show_but_removes_a_movie() {
        let mut list = Follows::default();
        assert_eq!(
            list.follow(Kind::Show, 7, Some("  Dizi \n Yedi "), T1),
            Change::Done
        );
        assert_eq!(list.follow(Kind::Show, 7, None, T2), Change::Done);
        let entry = list.get(Kind::Show, 7).unwrap();
        assert_eq!((entry.state, entry.at.as_str()), (State::Follow, T1));
        assert_eq!(entry.title.as_deref(), Some("Dizi Yedi"));
        list.unfollow(Kind::Show, 7, T2);
        assert!(list.is_muted(Kind::Show, 7));
        assert!(list.followed().is_empty());
        // following a muted show brings it back with a new time
        list.follow(Kind::Show, 7, None, T2);
        assert_eq!(list.get(Kind::Show, 7).unwrap().at, T2);
        // a show nobody followed can still be muted (history-derived rows)
        list.unfollow(Kind::Show, 8, T2);
        assert!(list.is_muted(Kind::Show, 8));
        // a movie has no history rows: dropping removes it, dropping nothing is a no-op
        list.follow(Kind::Movie, 9, None, T1);
        list.unfollow(Kind::Movie, 9, T2);
        list.unfollow(Kind::Movie, 10, T2);
        assert!(list.get(Kind::Movie, 9).is_none() && list.get(Kind::Movie, 10).is_none());
        // kinds are separate namespaces
        list.follow(Kind::Movie, 7, None, T1);
        assert_eq!(list.get(Kind::Movie, 7).unwrap().state, State::Follow);
        assert_eq!(list.get(Kind::Show, 7).unwrap().state, State::Follow);
    }

    #[test]
    fn followed_is_newest_first_and_the_title_is_bounded() {
        let mut list = Follows::default();
        list.follow(Kind::Show, 1, Some(&"x".repeat(500)), T1);
        list.follow(Kind::Movie, 2, None, T2);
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
        assert_eq!(list.follow(Kind::Show, 0, None, T1), Change::Done);
        assert_eq!(list.entries().len(), 2, "an invalid id is ignored");
    }

    #[test]
    fn a_full_list_evicts_the_oldest_mute_first_and_refuses_when_only_follows_remain() {
        let mut list = Follows::default();
        for id in 1..=MAX_ENTRIES as i64 {
            list.follow(Kind::Show, id, None, T2);
        }
        assert_eq!(list.follow(Kind::Show, 9999, None, T2), Change::Full);
        assert_eq!(list.unfollow(Kind::Show, 9999, T2), Change::Full);
        list.unfollow(Kind::Show, 3, T1);
        list.unfollow(Kind::Show, 4, T2);
        assert_eq!(list.follow(Kind::Movie, 5, None, T2), Change::Done);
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
        list.follow(Kind::Show, 1, Some("A"), T1);
        list.unfollow(Kind::Show, 2, T2);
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
}
