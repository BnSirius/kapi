//! Visible watch-history derivation and season stepping shared across discovery and titles.
use super::trakt::{self, TraktItem};
use super::{TitleKind, MAX_SHOWS, MAX_STEPS};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default, Clone)]
pub(super) struct Show {
    pub(super) name: String,
    /// `(started_at, season, episode)` of the most recent watch.
    pub(super) last: Option<(String, i64, i64)>,
    pub(super) watched: BTreeSet<(i64, i64)>,
    /// `(started_at, event id)` of the newest watch event; the events come out of the view
    /// filtered timeline, so a hidden event can never be here.
    pub(super) image: Option<(String, String)>,
}

#[derive(Debug, Clone)]
pub(super) struct Movie {
    pub(super) name: String,
    pub(super) last: String,
}

#[derive(Debug, Default, Clone)]
pub(super) struct Watched {
    pub(super) shows: BTreeMap<i64, Show>,
    pub(super) movies: BTreeMap<i64, Movie>,
}

impl Watched {
    pub(super) fn add(&mut self, event: &kapi_model::Event) {
        let Some(item) = trakt::parse(event) else {
            return;
        };
        let at = event.started_at.timestamp();
        match item {
            TraktItem::MovieWatch { tmdb_id } => {
                let entry = self.movies.entry(tmdb_id).or_insert_with(|| Movie {
                    name: event.title.clone(),
                    last: at.clone(),
                });
                if at > entry.last {
                    entry.last = at;
                }
            }
            TraktItem::EpisodeWatch {
                show_tmdb_id,
                season,
                episode,
                show_name,
            } => {
                let name = show_name
                    .or_else(|| event.subtitle.clone())
                    .unwrap_or_default();
                let show = self.shows.entry(show_tmdb_id).or_default();
                if show.name.is_empty() {
                    show.name = name;
                }
                show.watched.insert((season, episode));
                let shot = (at.clone(), event.id.clone());
                if show.image.as_ref().is_none_or(|current| shot > *current) {
                    show.image = Some(shot);
                }
                let newer = match &show.last {
                    None => true,
                    Some((last, s, e)) => (&at, season, episode) > (last, *s, *e),
                };
                if newer {
                    show.last = Some((at, season, episode));
                }
            }
            TraktItem::MovieRating { .. } | TraktItem::ShowRating { .. } => {}
        }
    }

    /// Shows, most recently watched first, at most [`MAX_SHOWS`].
    pub(super) fn recent_shows(&self) -> Vec<(i64, &Show)> {
        let mut shows = self.sorted_shows();
        shows.truncate(MAX_SHOWS);
        shows
    }

    /// Every show with a watch, most recently watched first.
    pub(super) fn sorted_shows(&self) -> Vec<(i64, &Show)> {
        let mut shows: Vec<(i64, &Show)> = self
            .shows
            .iter()
            .filter(|(_, s)| s.last.is_some())
            .map(|(id, s)| (*id, s))
            .collect();
        shows.sort_by(|(ia, a), (ib, b)| {
            let (la, lb) = (a.last.as_ref(), b.last.as_ref());
            lb.map(|l| &l.0).cmp(&la.map(|l| &l.0)).then(ia.cmp(ib))
        });
        shows
    }

    /// The most recent title of either kind (the seed of an unqualified recommendation).
    pub(super) fn latest_seed(&self) -> Option<(TitleKind, i64, String)> {
        let show = self.recent_shows().first().map(|(id, s)| {
            (
                s.last.clone().map(|l| l.0).unwrap_or_default(),
                *id,
                s.name.clone(),
            )
        });
        let movie = self
            .movies
            .iter()
            .max_by(|a, b| a.1.last.cmp(&b.1.last).then(b.0.cmp(a.0)))
            .map(|(id, m)| (m.last.clone(), *id, m.name.clone()));
        match (show, movie) {
            (Some(s), Some(m)) if m.0 > s.0 => Some((TitleKind::Movie, m.1, m.2)),
            (Some(s), _) => Some((TitleKind::Show, s.1, s.2)),
            (None, Some(m)) => Some((TitleKind::Movie, m.1, m.2)),
            (None, None) => None,
        }
    }

    pub(super) fn name_of(&self, kind: TitleKind, id: i64) -> Option<String> {
        match kind {
            TitleKind::Movie => self.movies.get(&id).map(|m| m.name.clone()),
            TitleKind::Show => self.shows.get(&id).map(|s| s.name.clone()),
        }
    }
}

pub(super) fn seasons(details: &Value) -> Vec<(i64, i64)> {
    details
        .get("seasons")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some((row.get("season")?.as_i64()?, row.get("episodes")?.as_i64()?))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// First unwatched episode after `last` according to the season table `(season, episodes)`.
/// `None`: nothing left (or the table is too large to walk).
pub(super) fn next_unwatched(
    last: (i64, i64),
    watched: &BTreeSet<(i64, i64)>,
    seasons: &[(i64, i64)],
) -> Option<(i64, i64)> {
    let mut steps = 0;
    for (number, count) in seasons {
        // specials (season 0) only matter when the user is already inside them
        if *number < last.0 || (*number == 0 && last.0 != 0) {
            continue;
        }
        let first = if *number == last.0 { last.1 + 1 } else { 1 };
        for episode in first..=*count {
            steps += 1;
            if steps > MAX_STEPS {
                return None;
            }
            if !watched.contains(&(*number, episode)) {
                return Some((*number, episode));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use kapi_model::Event;
    use serde_json::json;

    #[test]
    fn stepping_skips_watched_specials_and_crosses_seasons() {
        let seasons = [(0, 2), (1, 3), (2, 2)];
        let mut watched: BTreeSet<(i64, i64)> = [(1, 1), (1, 2), (1, 3)].into();
        assert_eq!(next_unwatched((1, 3), &watched, &seasons), Some((2, 1)));
        watched.insert((2, 1));
        watched.insert((2, 2));
        assert_eq!(next_unwatched((2, 1), &watched, &seasons), None);
        // a gap: episode 2 was skipped and the last watched is 3
        let gap: BTreeSet<(i64, i64)> = [(1, 1), (1, 3)].into();
        assert_eq!(next_unwatched((1, 3), &gap, &seasons), Some((2, 1)));
        // inside the specials the walk continues in season 0, then season 1
        assert_eq!(
            next_unwatched((0, 2), &BTreeSet::new(), &seasons),
            Some((1, 1))
        );
    }

    #[test]
    fn empty_show_meta_does_not_fall_back_to_subtitle_in_watched() {
        let event = Event::from_value(&json!({
            "id": "w-1",
            "kind": "span",
            "type": "watch",
            "source": "trakt",
            "device_id": "dev-1",
            "dedup_key": "trakt:w-1",
            "title": "Ep 1",
            "subtitle": "Subtitle Show",
            "started_at": "2026-11-10T20:00:00Z",
            "duration_s": 2700,
            "meta": {"type": "episode", "show": "", "show_tmdb_id": 100, "season": 1, "episode": 1},
        }))
        .unwrap();
        let mut watched = Watched::default();
        watched.add(&event);
        assert_eq!(watched.shows.get(&100).unwrap().name, "");
    }
}
