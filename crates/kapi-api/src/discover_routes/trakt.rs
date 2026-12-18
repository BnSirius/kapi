//! Typed parser for Trakt watch and rating metadata used by discovery and title history.
use kapi_model::{Event, EventType, Source};
use serde_json::Value;

const TMDB_ID_MAX: i64 = 2_147_483_647;
const MAX_SEASON: i64 = 10_000;
const MAX_EPISODE: i64 = 100_000;
const MIN_RATING: i64 = 1;
const MAX_RATING: i64 = 10;

/// Subset of Trakt events relevant to discovery history and title detail pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TraktItem {
    MovieWatch {
        tmdb_id: i64,
    },
    EpisodeWatch {
        show_tmdb_id: i64,
        season: i64,
        episode: i64,
        /// Raw `meta.show` string if present (kept as-is so callers preserve empty-string rules).
        show_name: Option<String>,
    },
    MovieRating {
        tmdb_id: i64,
        /// `1..=10` when present and valid; `None` lets callers still observe the title event.
        rating: Option<i64>,
    },
    ShowRating {
        tmdb_id: i64,
        /// `1..=10` when present and valid; `None` lets callers still observe the title event.
        rating: Option<i64>,
    },
}

pub(super) fn bounded_int(value: Option<&Value>, min: i64, max: i64) -> Option<i64> {
    value?.as_i64().filter(|n| (min..=max).contains(n))
}

pub(super) fn parse(event: &Event) -> Option<TraktItem> {
    if event.source != Source::Trakt {
        return None;
    }
    let meta = &event.meta;
    let kind = meta.get("type").and_then(Value::as_str)?;
    match (event.event_type, kind) {
        (EventType::Watch, "movie") => Some(TraktItem::MovieWatch {
            tmdb_id: bounded_int(meta.get("tmdb_id"), 1, TMDB_ID_MAX)?,
        }),
        (EventType::Watch, "episode") => Some(TraktItem::EpisodeWatch {
            show_tmdb_id: bounded_int(meta.get("show_tmdb_id"), 1, TMDB_ID_MAX)?,
            season: bounded_int(meta.get("season"), 0, MAX_SEASON)?,
            episode: bounded_int(meta.get("episode"), 0, MAX_EPISODE)?,
            show_name: meta.get("show").and_then(Value::as_str).map(str::to_owned),
        }),
        (EventType::Rating, "movie") => Some(TraktItem::MovieRating {
            tmdb_id: bounded_int(meta.get("tmdb_id"), 1, TMDB_ID_MAX)?,
            rating: bounded_int(meta.get("rating"), MIN_RATING, MAX_RATING),
        }),
        (EventType::Rating, "show") => Some(TraktItem::ShowRating {
            tmdb_id: bounded_int(meta.get("tmdb_id"), 1, TMDB_ID_MAX)?,
            rating: bounded_int(meta.get("rating"), MIN_RATING, MAX_RATING),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn trakt_event(event_type: &str, meta: Value) -> Event {
        let span = event_type == "watch";
        Event::from_value(&json!({
            "id": "e-1",
            "kind": if span { "span" } else { "instant" },
            "type": event_type,
            "source": "trakt",
            "device_id": "dev-1",
            "dedup_key": "trakt:e-1",
            "title": "Sample",
            "subtitle": "Fallback",
            "started_at": "2026-11-10T20:00:00Z",
            "duration_s": if span { json!(600) } else { Value::Null },
            "meta": meta,
        }))
        .unwrap()
    }

    #[test]
    fn parses_watches_and_preserves_empty_show_name() {
        let movie = trakt_event("watch", json!({"type": "movie", "tmdb_id": 603}));
        assert_eq!(parse(&movie), Some(TraktItem::MovieWatch { tmdb_id: 603 }));

        let empty_show = trakt_event(
            "watch",
            json!({"type": "episode", "show": "", "show_tmdb_id": 100, "season": 0, "episode": 1}),
        );
        assert_eq!(
            parse(&empty_show),
            Some(TraktItem::EpisodeWatch {
                show_tmdb_id: 100,
                season: 0,
                episode: 1,
                show_name: Some(String::new()),
            })
        );

        let missing_show = trakt_event(
            "watch",
            json!({"type": "episode", "show_tmdb_id": 100, "season": 1, "episode": 2}),
        );
        assert_eq!(
            parse(&missing_show),
            Some(TraktItem::EpisodeWatch {
                show_tmdb_id: 100,
                season: 1,
                episode: 2,
                show_name: None,
            })
        );
    }

    #[test]
    fn parses_ratings_and_bounds_values() {
        let valid = trakt_event(
            "rating",
            json!({"type": "movie", "tmdb_id": 603, "rating": 9}),
        );
        assert_eq!(
            parse(&valid),
            Some(TraktItem::MovieRating {
                tmdb_id: 603,
                rating: Some(9),
            })
        );

        let zero = trakt_event(
            "rating",
            json!({"type": "show", "tmdb_id": 100, "rating": 0}),
        );
        assert_eq!(
            parse(&zero),
            Some(TraktItem::ShowRating {
                tmdb_id: 100,
                rating: None,
            })
        );

        let too_high = trakt_event(
            "rating",
            json!({"type": "show", "tmdb_id": 100, "rating": 11}),
        );
        assert_eq!(
            parse(&too_high),
            Some(TraktItem::ShowRating {
                tmdb_id: 100,
                rating: None,
            })
        );
    }

    #[test]
    fn rejects_invalid_ids_bounds_and_non_trakt() {
        let mut non_trakt = trakt_event("watch", json!({"type": "movie", "tmdb_id": 603}));
        non_trakt.source = Source::Demo;
        assert_eq!(parse(&non_trakt), None);

        let zero_id = trakt_event("watch", json!({"type": "movie", "tmdb_id": 0}));
        assert_eq!(parse(&zero_id), None);

        let huge_id = trakt_event(
            "watch",
            json!({"type": "movie", "tmdb_id": 2_147_483_648_i64}),
        );
        assert_eq!(parse(&huge_id), None);

        let bad_season = trakt_event(
            "watch",
            json!({"type": "episode", "show_tmdb_id": 100, "season": 10_001, "episode": 1}),
        );
        assert_eq!(parse(&bad_season), None);

        let bad_ep = trakt_event(
            "watch",
            json!({"type": "episode", "show_tmdb_id": 100, "season": 1, "episode": 100_001}),
        );
        assert_eq!(parse(&bad_ep), None);

        let ep_rating = trakt_event(
            "rating",
            json!({"type": "episode", "tmdb_id": 100, "rating": 8}),
        );
        assert_eq!(parse(&ep_rating), None);
    }
}
