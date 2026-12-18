//! 7.0.2 discovery service: normalization, request budgets, upstream cooldown, concurrency
//! gate, bounded RAM cache and token hygiene. Fully synthetic: a scripted in-process transport
//! stands in for TMDB (no socket, no real service); the token below is a fake.
#[path = "../../kapi-api/tests/common/contract.rs"]
mod contract;
use kapi_sources::discover::{Call, DiscoverError, Discovery, Kind, Limits, MAX_JSON_BYTES};
use kapi_sources::http::{Body, BoxFuture, Headers, Request, Response, Transport, TransportError};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

const TOKEN: &str = "FAKE-TMDB-TOKEN-0123456789abcdef";

#[derive(Clone)]
struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}
fn ok(value: Value) -> Reply {
    Reply {
        status: 200,
        headers: vec![("content-type", "application/json; charset=utf-8".into())],
        body: serde_json::to_vec(&value).unwrap(),
    }
}
fn status(status: u16) -> Reply {
    Reply {
        status,
        headers: vec![],
        body: Vec::new(),
    }
}

struct One(Option<Vec<u8>>);
impl Body for One {
    fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
        Box::pin(async move { Ok(self.0.take()) })
    }
    fn close(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

#[derive(Default)]
struct Net {
    routes: Mutex<HashMap<String, VecDeque<Reply>>>,
    seen: Mutex<Vec<(String, Headers)>>,
    hold: Mutex<Option<Arc<Notify>>>,
    entered: Notify,
}
impl Net {
    fn on(&self, url: &str, reply: Reply) {
        self.routes
            .lock()
            .unwrap()
            .entry(format!("https://api.themoviedb.org/3/{url}"))
            .or_default()
            .push_back(reply);
    }
    fn urls(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|s| s.0.clone())
            .collect()
    }
}
impl Transport for Net {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, TransportError>> {
        Box::pin(async move {
            let url = request.url.as_str().to_owned();
            self.seen
                .lock()
                .unwrap()
                .push((url.clone(), request.headers.clone()));
            let hold = self.hold.lock().unwrap().clone();
            if let Some(hold) = hold {
                self.entered.notify_one();
                hold.notified().await;
            }
            let reply = {
                let mut routes = self.routes.lock().unwrap();
                let queue = routes
                    .get_mut(&url)
                    .unwrap_or_else(|| panic!("unrouted {url}"));
                if queue.len() > 1 {
                    queue.pop_front().unwrap()
                } else {
                    queue.front().unwrap().clone()
                }
            };
            Ok(Response {
                status: reply.status,
                headers: Headers::from_pairs(reply.headers.iter().map(|(k, v)| (*k, v.as_str()))),
                body: Box::new(One(Some(reply.body))),
            })
        })
    }
}

/// A manual clock in whole seconds.
fn clock() -> (Arc<AtomicU64>, kapi_sources::discover::Clock) {
    let now = Arc::new(AtomicU64::new(1000));
    let shared = Arc::clone(&now);
    (now, Arc::new(move || shared.load(Ordering::SeqCst) as f64))
}

fn rig(limits: Limits) -> (Arc<Net>, Discovery, Arc<AtomicU64>) {
    let net = Arc::new(Net::default());
    let (now, clock) = clock();
    (net.clone(), Discovery::with_clock(net, limits, clock), now)
}

fn recs() -> Value {
    json!({"page": 1, "total_results": 3, "results": [
        {"id": 11, "title": "Film Bir", "release_date": "2019-05-17", "genre_ids": [18, 53, 9999, 28, 35],
         "overview": "  Kısa\n özet. ", "poster_path": "/abc123.jpg", "vote_average": 7.5, "popularity": 99.0,
         "backdrop_path": "/bd.jpg", "adult": false},
        {"id": 12, "title": "", "release_date": "2020-01-01"},
        {"id": 13, "title": "Film Üç", "release_date": "", "genre_ids": [], "overview": null,
         "poster_path": "https://evil.example/x.jpg"},
        {"id": -5, "title": "Bozuk"},
        "not an object"
    ]})
}

fn rec_url(id: i64) -> String {
    format!("movie/{id}/recommendations")
}

#[tokio::test]
async fn recommendations_are_normalized_to_the_needed_fields_only() {
    let (net, discovery, _) = rig(Limits::default());
    net.on(&rec_url(550), ok(recs()));
    let got = discovery
        .get(
            TOKEN,
            Call::Recommendations {
                kind: Kind::Movie,
                id: 550,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        got,
        json!({"results": [
            {"tmdb_id": 11, "kind": "movie", "title": "Film Bir", "year": 2019,
             "genres": ["Drama", "Thriller", "Action"], "overview": "Kısa özet.",
             "poster_path": "/abc123.jpg"},
            {"tmdb_id": 13, "kind": "movie", "title": "Film Üç", "year": null,
             "genres": [], "overview": "", "poster_path": null},
        ]})
    );
    let contract = contract::Contract::load();
    for item in got["results"].as_array().unwrap() {
        // the API adds `followed` to what the service normalizes
        let mut item = item.clone();
        item["followed"] = json!(false);
        contract.check_schema("TitleResult", &item);
    }
    let text = got.to_string();
    for leaked in [
        "backdrop",
        "popularity",
        "vote_average",
        "evil.example",
        "image.tmdb.org",
    ] {
        assert!(!text.contains(leaked), "{leaked}");
    }
}

#[tokio::test]
async fn long_overviews_are_cut_on_a_character_boundary() {
    let (net, discovery, _) = rig(Limits::default());
    let long = "ş".repeat(1000);
    net.on(
        "tv/7/similar",
        ok(json!({"results": [{"id": 1, "name": "Dizi", "first_air_date": "2001-02-03", "overview": long}]})),
    );
    let got = discovery
        .get(
            TOKEN,
            Call::Similar {
                kind: Kind::Show,
                id: 7,
            },
        )
        .await
        .unwrap();
    let overview = got["results"][0]["overview"].as_str().unwrap();
    assert_eq!(overview.chars().count(), 240);
    assert!(overview.ends_with('…'));
    assert_eq!(got["results"][0]["kind"], "show");
    assert_eq!(got["results"][0]["year"], 2001);
    // the API adds `followed` to what the service normalizes (checked in `kapi-api/tests/discover.rs`)
    let mut item = got["results"][0].clone();
    item["followed"] = json!(false);
    contract::Contract::load().check_schema("TitleResult", &item);
}

#[tokio::test]
async fn show_details_keep_seasons_and_the_next_episode_only() {
    let (net, discovery, _) = rig(Limits::default());
    net.on(
        "tv/99",
        ok(json!({
            "id": 99, "name": "Dizi", "first_air_date": "2020-09-01", "poster_path": "/p1.png",
            "status": "Returning Series", "overview": "  Uzun   açıklama\n satırı. ",
            "homepage": "https://h.example",
            "genres": [{"id": 18, "name": "Ignored"}, {"id": 9999, "name": "Unknown"}, {"id": 10765, "name": "Sci-Fi"}],
            "episode_run_time": [45, 50],
            "number_of_episodes": 24,
            "seasons": [{"season_number": 0, "episode_count": 2, "name": "Özel"},
                        {"season_number": 1, "episode_count": 8}, {"season_number": "x"}],
            "next_episode_to_air": {"season_number": 2, "episode_number": 1, "air_date": "2026-12-01",
                                    "name": "Dönüş", "overview": "gizli"},
            "last_episode_to_air": {"season_number": 1, "episode_number": 8, "air_date": "2021-01-01", "name": "Final"},
        })),
    );
    let got = discovery.get(TOKEN, Call::Show { id: 99 }).await.unwrap();
    assert_eq!(
        got,
        json!({
            "tmdb_id": 99, "name": "Dizi", "year": 2020, "poster_path": "/p1.png",
            "status": "Returning Series",
            "genres": ["Drama", "Sci-Fi & Fantasy"],
            "overview": "Uzun açıklama satırı.",
            "first_air_date": "2020-09-01",
            "episode_runtime_min": 45,
            "number_of_episodes": 24,
            "seasons": [{"season": 0, "episodes": 2}, {"season": 1, "episodes": 8}],
            "next_episode": {"season": 2, "episode": 1, "air_date": "2026-12-01", "name": "Dönüş"},
            "last_episode": {"season": 1, "episode": 8, "air_date": "2021-01-01", "name": "Final"},
        })
    );
    // out-of-range / invalid detail fields become null and overview truncates at 1000 chars
    let long = "ş".repeat(1200);
    net.on(
        "tv/97",
        ok(json!({
            "id": 97, "name": "Dizi 2", "first_air_date": "bad",
            "overview": long,
            "genres": [{"id": 28}, {"id": 12}, {"id": 16}, {"id": 35}, {"id": 80}, {"id": 99}],
            "episode_run_time": [20_000],
            "number_of_episodes": 100_001,
        })),
    );
    let clamped = discovery.get(TOKEN, Call::Show { id: 97 }).await.unwrap();
    assert_eq!(clamped["genres"].as_array().unwrap().len(), 5);
    let overview = clamped["overview"].as_str().unwrap();
    assert_eq!(overview.chars().count(), 1000);
    assert!(overview.ends_with('…'));
    assert_eq!(clamped["first_air_date"], Value::Null);
    assert_eq!(clamped["episode_runtime_min"], Value::Null);
    assert_eq!(clamped["number_of_episodes"], Value::Null);
    let contract = contract::Contract::load();
    contract.check_schema("TitleShowMetadata", &got);
    contract.check_schema("TitleShowMetadata", &clamped);
    // an answer for another id is refused, not trusted
    net.on("tv/98", ok(json!({"id": 5, "name": "Başka"})));
    assert_eq!(
        discovery.get(TOKEN, Call::Show { id: 98 }).await,
        Err(DiscoverError::Upstream)
    );
}

#[tokio::test]
async fn movie_details_keep_the_primary_release_date_only() {
    let (net, discovery, _) = rig(Limits::default());
    net.on(
        "movie/77",
        ok(json!({
            "id": 77, "title": "Film", "release_date": "2026-12-11", "poster_path": "/m1.jpg",
            "status": "Post Production", "overview": "  Özet\tmetni ", "budget": 5,
            "genres": [{"id": 28, "name": "Raw"}, {"id": 878, "name": "Raw"}],
            "runtime": 136,
            "imdb_id": "tt0133093",
            "release_dates": {"results": [{"iso_3166_1": "US"}]},
        })),
    );
    let got = discovery.get(TOKEN, Call::Movie { id: 77 }).await.unwrap();
    assert_eq!(
        got,
        json!({"tmdb_id": 77, "title": "Film", "year": 2026, "poster_path": "/m1.jpg",
               "status": "Post Production", "release_date": "2026-12-11",
               "genres": ["Action", "Science Fiction"], "overview": "Özet metni",
               "runtime_min": 136, "imdb_id": "tt0133093"})
    );
    assert_eq!(net.urls(), ["https://api.themoviedb.org/3/movie/77"]);
    contract::Contract::load().check_schema("TitleMovieMetadata", &got);
    // no date, malformed imdb_id, out-of-bounds runtime become null
    net.on(
        "movie/78",
        ok(json!({"id": 78, "title": "Tarihsiz", "release_date": "bugün", "runtime": 10_081, "imdb_id": "tt123"})),
    );
    let got = discovery.get(TOKEN, Call::Movie { id: 78 }).await.unwrap();
    assert_eq!(got["release_date"], Value::Null);
    assert_eq!(got["runtime_min"], Value::Null);
    assert_eq!(got["imdb_id"], Value::Null);
    net.on(
        "movie/80",
        ok(json!({"id": 80, "title": "Film 80", "imdb_id": "nm0000123"})),
    );
    assert_eq!(
        discovery.get(TOKEN, Call::Movie { id: 80 }).await.unwrap()["imdb_id"],
        Value::Null
    );
    // an answer for another id is refused
    net.on("movie/79", ok(json!({"id": 5, "title": "Başka"})));
    assert_eq!(
        discovery.get(TOKEN, Call::Movie { id: 79 }).await,
        Err(DiscoverError::Upstream)
    );
    assert_eq!(
        discovery.get(TOKEN, Call::Movie { id: 0 }).await,
        Err(DiscoverError::NotFound)
    );
}

#[tokio::test]
async fn requests_use_a_fixed_url_and_the_token_goes_only_in_the_bearer_header() {
    let (net, discovery, _) = rig(Limits::default());
    net.on(&rec_url(550), ok(recs()));
    discovery
        .get(
            TOKEN,
            Call::Recommendations {
                kind: Kind::Movie,
                id: 550,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        net.urls(),
        ["https://api.themoviedb.org/3/movie/550/recommendations"]
    );
    let seen = net.seen.lock().unwrap();
    let headers = &seen[0].1;
    assert_eq!(
        headers.get("authorization").unwrap(),
        format!("Bearer {TOKEN}")
    );
    assert_eq!(headers.get("accept-encoding").as_deref(), Some("identity"));
    assert!(headers.get("cookie").is_none());
    assert!(!seen[0].0.contains(TOKEN), "token never in the URL");
}

#[tokio::test]
async fn invalid_ids_never_reach_the_network() {
    let (net, discovery, _) = rig(Limits::default());
    for id in [0, -1, 2_147_483_648] {
        assert_eq!(
            discovery.get(TOKEN, Call::Show { id }).await,
            Err(DiscoverError::NotFound)
        );
    }
    assert!(net.urls().is_empty());
}

#[tokio::test]
async fn cache_hit_costs_no_request_and_no_budget() {
    let limits = Limits {
        per_minute: 1,
        ..Limits::default()
    };
    let (net, discovery, now) = rig(limits);
    net.on(&rec_url(1), ok(recs()));
    let call = Call::Recommendations {
        kind: Kind::Movie,
        id: 1,
    };
    let first = discovery.get(TOKEN, call).await.unwrap();
    for _ in 0..5 {
        assert_eq!(discovery.get(TOKEN, call).await.unwrap(), first);
    }
    assert_eq!(net.urls().len(), 1);
    // the minute budget (1) is spent, yet the cached answer still works; a miss does not
    net.on(&rec_url(2), ok(recs()));
    assert!(matches!(
        discovery
            .get(
                TOKEN,
                Call::Recommendations {
                    kind: Kind::Movie,
                    id: 2
                }
            )
            .await,
        Err(DiscoverError::Budget { .. })
    ));
    // expiry: after the TTL the entry is fetched again
    now.fetch_add(6 * 3600 + 1, Ordering::SeqCst);
    assert_eq!(discovery.get(TOKEN, call).await.unwrap(), first);
    assert_eq!(net.urls().len(), 2);
}

#[tokio::test]
async fn cache_is_bounded() {
    let limits = Limits {
        cache_entries: 3,
        ..Limits::default()
    };
    let (net, discovery, _) = rig(limits);
    for id in 1..=10 {
        net.on(&rec_url(id), ok(recs()));
        discovery
            .get(
                TOKEN,
                Call::Recommendations {
                    kind: Kind::Movie,
                    id,
                },
            )
            .await
            .unwrap();
        assert!(discovery.cached_entries() <= 3);
    }
    assert_eq!(discovery.cached_entries(), 3);
}

#[tokio::test]
async fn per_minute_budget_then_it_refills() {
    let limits = Limits {
        per_minute: 3,
        ..Limits::default()
    };
    let (net, discovery, now) = rig(limits);
    for id in 1..=5 {
        net.on(&rec_url(id), ok(recs()));
    }
    let call = |id| Call::Recommendations {
        kind: Kind::Movie,
        id,
    };
    for id in 1..=3 {
        discovery.get(TOKEN, call(id)).await.unwrap();
        now.fetch_add(1, Ordering::SeqCst);
    }
    // first request was at t=1000; the window reopens at 1060; now = 1003
    assert_eq!(
        discovery.get(TOKEN, call(4)).await,
        Err(DiscoverError::Budget { retry_after_s: 57 })
    );
    assert_eq!(net.urls().len(), 3, "an exhausted budget sends nothing");
    now.fetch_add(57, Ordering::SeqCst);
    discovery.get(TOKEN, call(4)).await.unwrap();
}

#[tokio::test]
async fn per_hour_budget_is_independent_of_the_minute_window() {
    let limits = Limits {
        per_minute: 100,
        per_hour: 4,
        ..Limits::default()
    };
    let (net, discovery, now) = rig(limits);
    for id in 1..=6 {
        net.on(&rec_url(id), ok(recs()));
    }
    let call = |id| Call::Recommendations {
        kind: Kind::Movie,
        id,
    };
    for id in 1..=4 {
        discovery.get(TOKEN, call(id)).await.unwrap();
        now.fetch_add(120, Ordering::SeqCst);
    }
    assert!(matches!(
        discovery.get(TOKEN, call(5)).await,
        Err(DiscoverError::Budget { .. })
    ));
    now.fetch_add(3600, Ordering::SeqCst);
    discovery.get(TOKEN, call(5)).await.unwrap();
}

#[tokio::test]
async fn upstream_429_opens_a_cooldown_without_further_requests() {
    let (net, discovery, now) = rig(Limits::default());
    net.on(&rec_url(1), status(429));
    net.on(&rec_url(2), ok(recs()));
    assert_eq!(
        discovery
            .get(
                TOKEN,
                Call::Recommendations {
                    kind: Kind::Movie,
                    id: 1
                }
            )
            .await,
        Err(DiscoverError::Budget { retry_after_s: 60 })
    );
    assert_eq!(net.urls().len(), 1);
    // a different title is refused locally during the cooldown
    assert!(matches!(
        discovery
            .get(
                TOKEN,
                Call::Recommendations {
                    kind: Kind::Movie,
                    id: 2
                }
            )
            .await,
        Err(DiscoverError::Budget { .. })
    ));
    assert_eq!(net.urls().len(), 1);
    now.fetch_add(61, Ordering::SeqCst);
    discovery
        .get(
            TOKEN,
            Call::Recommendations {
                kind: Kind::Movie,
                id: 2,
            },
        )
        .await
        .unwrap();
    // a long Retry-After is capped at an hour
    net.on(
        &rec_url(3),
        Reply {
            status: 503,
            headers: vec![("retry-after", "99999".into())],
            body: vec![],
        },
    );
    assert_eq!(
        discovery
            .get(
                TOKEN,
                Call::Recommendations {
                    kind: Kind::Movie,
                    id: 3
                }
            )
            .await,
        Err(DiscoverError::Budget {
            retry_after_s: 3600
        }),
        "Retry-After is capped at an hour"
    );
}

#[tokio::test]
async fn failures_are_content_free_and_not_cached() {
    let (net, discovery, _) = rig(Limits::default());
    let call = Call::Recommendations {
        kind: Kind::Movie,
        id: 1,
    };
    net.on(&rec_url(1), status(404));
    assert_eq!(
        discovery.get(TOKEN, call).await,
        Err(DiscoverError::NotFound)
    );
    net.on(&rec_url(2), status(401));
    assert_eq!(
        discovery
            .get(
                TOKEN,
                Call::Recommendations {
                    kind: Kind::Movie,
                    id: 2
                }
            )
            .await,
        Err(DiscoverError::Upstream)
    );
    // redirects are never followed
    net.on(
        &rec_url(3),
        Reply {
            status: 302,
            headers: vec![("location", "https://evil.example/x".into())],
            body: vec![],
        },
    );
    assert_eq!(
        discovery
            .get(
                TOKEN,
                Call::Recommendations {
                    kind: Kind::Movie,
                    id: 3
                }
            )
            .await,
        Err(DiscoverError::Upstream)
    );
    assert_eq!(net.urls().len(), 3, "no redirect target was contacted");
    // wrong content type and bad JSON
    net.on(
        &rec_url(4),
        Reply {
            status: 200,
            headers: vec![("content-type", "text/html".into())],
            body: b"<html>".to_vec(),
        },
    );
    assert_eq!(
        discovery
            .get(
                TOKEN,
                Call::Recommendations {
                    kind: Kind::Movie,
                    id: 4
                }
            )
            .await,
        Err(DiscoverError::Upstream)
    );
    net.on(
        &rec_url(5),
        Reply {
            status: 200,
            headers: vec![("content-type", "application/json".into())],
            body: b"{not json".to_vec(),
        },
    );
    assert_eq!(
        discovery
            .get(
                TOKEN,
                Call::Recommendations {
                    kind: Kind::Movie,
                    id: 5
                }
            )
            .await,
        Err(DiscoverError::Upstream)
    );
    assert_eq!(discovery.cached_entries(), 0);
    // the error values carry no text at all
    let shown = format!("{:?}", DiscoverError::Upstream);
    assert!(!shown.contains(TOKEN));
}

#[tokio::test]
async fn oversized_responses_are_refused() {
    let (net, discovery, _) = rig(Limits::default());
    net.on(
        &rec_url(1),
        Reply {
            status: 200,
            headers: vec![("content-type", "application/json".into())],
            body: vec![b' '; MAX_JSON_BYTES + 1],
        },
    );
    assert_eq!(
        discovery
            .get(
                TOKEN,
                Call::Recommendations {
                    kind: Kind::Movie,
                    id: 1
                }
            )
            .await,
        Err(DiscoverError::Upstream)
    );
    assert_eq!(discovery.cached_entries(), 0);
}

#[tokio::test]
async fn concurrency_gate_refuses_instead_of_queueing() {
    let limits = Limits {
        max_in_flight: 1,
        ..Limits::default()
    };
    let (net, discovery, _) = rig(limits);
    let discovery = Arc::new(discovery);
    net.on(&rec_url(1), ok(recs()));
    net.on(&rec_url(2), ok(recs()));
    let release = Arc::new(Notify::new());
    *net.hold.lock().unwrap() = Some(release.clone());
    let slow = {
        let discovery = Arc::clone(&discovery);
        tokio::spawn(async move {
            discovery
                .get(
                    TOKEN,
                    Call::Recommendations {
                        kind: Kind::Movie,
                        id: 1,
                    },
                )
                .await
        })
    };
    net.entered.notified().await;
    assert_eq!(
        discovery
            .get(
                TOKEN,
                Call::Recommendations {
                    kind: Kind::Movie,
                    id: 2
                }
            )
            .await,
        Err(DiscoverError::Busy)
    );
    release.notify_one();
    assert!(slow.await.unwrap().is_ok());
    *net.hold.lock().unwrap() = None;
    discovery
        .get(
            TOKEN,
            Call::Recommendations {
                kind: Kind::Movie,
                id: 2,
            },
        )
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_slow_upstream_times_out() {
    let limits = Limits {
        request_timeout: Duration::from_secs(5),
        ..Limits::default()
    };
    let (net, discovery, _) = rig(limits);
    net.on(&rec_url(1), ok(recs()));
    *net.hold.lock().unwrap() = Some(Arc::new(Notify::new()));
    assert_eq!(
        discovery
            .get(
                TOKEN,
                Call::Recommendations {
                    kind: Kind::Movie,
                    id: 1
                }
            )
            .await,
        Err(DiscoverError::Upstream)
    );
    // the slot is released: the gate is not leaked by a timeout
    *net.hold.lock().unwrap() = None;
    discovery
        .get(
            TOKEN,
            Call::Recommendations {
                kind: Kind::Movie,
                id: 1,
            },
        )
        .await
        .unwrap();
}
