//! spec/security/KABUL.md — the R3 rows, one named test group each.
//!
//! F02 (now cleared), F05 (budget / achievement), F06 (Hardcover source_title),
//! F07 (Steam never-store evaluation) and the cross-cutting rows "Public
//! politika" and "Görünüm süzme / Unicode". Everything is synthetic.
use kapi_views::fields::{fields_for, hidden, Shape};
use kapi_views::never_store::{self, StoreFields, StoreRules};
use kapi_views::timeline::{
    types_scope, validate_limit, visible_page, ScanError, TypeScope, MAX_PAGE_LIMIT,
    PUBLIC_TIMELINE_BURST, PUBLIC_TIMELINE_CONCURRENCY, PUBLIC_TIMELINE_REFILL_PER_SECOND,
    TIMELINE_BATCH, TIMELINE_ROW_BUDGET, TIMELINE_SQL_PROGRESS_INTERVAL, TIMELINE_SQL_STEPS,
};
use kapi_views::{
    is_public_path, public_view, resolve_view, AccessError, EventType, HideField, Lookup, NotFound,
    NowSlot, Rule, View, ViewSpec, PUBLIC_ENDPOINTS,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;

const HIDDEN: &str = "IŞIK iii";
const RULE: &str = "  ＩŞIK İıI  ";
const NAMES: [&str; 3] = [HIDDEN, "ＩŞIK İıI", "IŞIK iii suffix"];

fn spec(events: &[&str], slots: &[&str], usage: &[&str]) -> ViewSpec {
    ViewSpec::new("Test", events, slots, usage).unwrap()
}

/// A personal view with everything open and the given hide rules.
fn view_with(rules: &[(&str, &str)]) -> View {
    let mut view = View::create(
        "personal",
        spec(
            &["listen", "watch", "read", "game", "achievement", "rating"],
            &["listening", "watching", "app", "game"],
            &["app", "domain"],
        ),
        false,
    );
    for (field, value) in rules {
        view = view.with_rule(field, value).unwrap();
    }
    view
}

fn event(source: &str, kind: &str, title: &str, subtitle: Value, meta: Value) -> Value {
    json!({"id": "e1", "kind": "instant", "type": kind, "source": source,
        "device_id": "d", "dedup_key": format!("{source}:1"), "title": title,
        "subtitle": subtitle, "started_at": "2026-11-15T12:30:00Z", "duration_s": null,
        "meta": meta})
}

fn rule(field: HideField, value: &str) -> Rule {
    Rule::parse_store(field.as_str(), value).unwrap()
}

// ------------------------------------------------------------------- F02

#[test]
fn f02_new_never_store_rule_clears_the_matching_now_slot() {
    let now = json!({
        "listening": {"title": "Şarkı", "artist": "İNCİ", "album": null, "since": "s"},
        "watching": {"title": "Film", "episode": null, "show": "Dizi", "since": "s"},
        "app": {"name": "Editör", "since": "s"},
        "game": {"name": "Oyun", "since": "s"},
        "updated_at": "2026-11-15T12:30:00Z",
    });
    let cases = [
        (HideField::Artist, "ıncı", vec![NowSlot::Listening]),
        (HideField::Title, "şarkı", vec![NowSlot::Listening]),
        (HideField::Title, "fil", vec![NowSlot::Watching]), // substring
        (HideField::Show, "dizi", vec![NowSlot::Watching]),
        (HideField::App, "EDİTÖR", vec![NowSlot::App]),
        (HideField::Game, "ＯＹＵＮ", vec![NowSlot::Game]),
        (HideField::Domain, "example.invalid", vec![]), // no domain slot exists
    ];
    for (field, value, expected) in cases {
        let rules = StoreRules::new([Rule::parse_store(field.as_str(), value).unwrap()]);
        assert_eq!(
            rules.matching_now_slots(&now),
            expected,
            "{field:?} {value}"
        );
    }
    assert!(StoreRules::default().matching_now_slots(&now).is_empty());
}

#[test]
fn f02_hidden_now_slot_is_a_bare_null_without_any_marker() {
    let view = view_with(&[("artist", "İNCİ")]);
    let now = json!({
        "listening": {"title": "T", "artist": "inci", "album": null, "since": "s"},
        "watching": null, "app": {"name": "A", "since": "s"}, "game": null,
        "updated_at": "2026-11-15T12:30:00Z",
    });
    let out = view.filter_now(&now);
    assert_eq!(out["listening"], Value::Null);
    assert_eq!(out["app"], now["app"]);
    assert_eq!(
        out.as_object().unwrap().len(),
        5,
        "only the five now keys, no markers"
    );
    assert!(!out.to_string().contains("gizli") && !out.to_string().contains("hidden"));
    // F02: a watching slot with `show` falling back to the title.
    let movie = json!({"watching": {"title": "Gizli Film", "show": null, "since": "s"}});
    assert!(view_with(&[("show", "gizli film")]).filter_now(&movie)["watching"].is_null());
}

// ------------------------------------------------------------------- F05

#[test]
fn f05_achievement_is_never_public_even_when_allow_listed() {
    let mut public = View::public_default();
    public.enabled = true;
    public
        .event_types
        .extend([EventType::Achievement, EventType::Game]);
    let achievement = event(
        "steam",
        "achievement",
        "Başarım",
        Value::Null,
        json!({"game": "O"}),
    );
    assert!(!public.event_allowed(&achievement));
    assert!(!public
        .readable_event_types()
        .contains(&EventType::Achievement));
    assert!(public.event_allowed(&event("steam", "game", "Oyun", Value::Null, json!({}))));
    // A personal view with the same allow-list does show it.
    let mut personal = public.clone();
    personal.id = "personal".into();
    assert!(personal.event_allowed(&achievement));
    // Asking for achievement only is an empty scope: no event query at all.
    let requested = BTreeSet::from([EventType::Achievement]);
    assert_eq!(types_scope(&public, Some(&requested)), TypeScope::Empty);
}

#[test]
fn f05_type_scope_is_intersected_before_any_query() {
    let view = view_with(&[]);
    let listen_only = BTreeSet::from([EventType::Listen]);
    assert_eq!(
        types_scope(&view, Some(&listen_only)),
        TypeScope::Only(listen_only.clone())
    );
    let work = BTreeSet::from([EventType::Work]);
    assert_eq!(
        types_scope(&view, Some(&work)),
        TypeScope::Empty,
        "not allowed → empty"
    );
    let owner = View::owner();
    assert_eq!(types_scope(&owner, None), TypeScope::Any);
    assert_eq!(
        types_scope(&owner, Some(&BTreeSet::new())),
        TypeScope::Empty
    );
    assert!(matches!(types_scope(&view, None), TypeScope::Only(set) if set.len() == 6));
    let mut closed = view_with(&[]);
    closed.event_types.clear();
    assert_eq!(types_scope(&closed, None), TypeScope::Empty);
}

fn rows(n: usize, hidden_titles: impl Fn(usize) -> bool) -> Vec<(usize, Value)> {
    (0..n)
        .map(|i| {
            let title = if hidden_titles(i) {
                HIDDEN.to_string()
            } else {
                format!("visible {i}")
            };
            (i, event("lastfm", "listen", &title, Value::Null, json!({})))
        })
        .collect()
}

type Calls = Vec<(Option<usize>, usize)>;
type Outcome = Result<(Vec<usize>, bool), String>;

/// Newest-first rows; `after` is the index of the last fetched row.
fn run(view: &View, data: &[(usize, Value)], limit: usize) -> (Outcome, Calls) {
    let mut calls = Vec::new();
    let result = visible_page(
        view,
        limit,
        |after: Option<&usize>, size| -> Result<Vec<(usize, Value)>, ()> {
            calls.push((after.copied(), size));
            let start = after.map_or(0, |a| a + 1);
            Ok(data.iter().skip(start).take(size).cloned().collect())
        },
        |row| &row.1,
        |row| row.0,
    );
    let mapped = match result {
        Ok(page) => Ok((page.items.iter().map(|r| r.0).collect(), page.has_more)),
        Err(ScanError::BudgetExceeded) => Err("budget".into()),
        Err(ScanError::BadLimit) => Err("limit".into()),
        Err(ScanError::Source(())) => Err("source".into()),
    };
    (mapped, calls)
}

#[test]
fn f05_limit_applies_after_hiding_and_cursor_comes_from_a_returned_row() {
    let view = view_with(&[("title", HIDDEN)]);
    // Rows 0..299 hidden, then visible ones: a naive "LIMIT then filter" would
    // return an empty page.
    let data = rows(1000, |i| i < 300);
    let (result, calls) = run(&view, &data, 5);
    let (items, more) = result.unwrap();
    assert_eq!(items, vec![300, 301, 302, 303, 304]);
    assert!(more, "visible lookahead exists");
    // The cursor row is the last *returned* row (304), never a hidden row.
    assert_eq!(*items.last().unwrap(), 304);
    // Keyset anchors are the last fetched row of each batch, visible or not.
    assert_eq!(calls, vec![(None, 256), (Some(255), 256)]);
}

#[test]
fn f05_scan_ends_cleanly_when_the_range_ends_inside_the_budget() {
    let view = view_with(&[("title", HIDDEN)]);
    let data = rows(700, |i| i % 2 == 0);
    let (result, _) = run(&view, &data, 500);
    let (items, more) = result.unwrap();
    assert_eq!(items.len(), 350);
    assert!(!more);
    let (empty, _) = run(&view, &rows(40, |_| true), 10);
    assert_eq!(
        empty.unwrap(),
        (vec![], false),
        "all hidden, range ends: empty page"
    );
}

#[test]
fn f05_budget_exhaustion_is_an_error_never_a_partial_page_or_cursor() {
    let view = view_with(&[("title", HIDDEN)]);
    // 5000 hidden rows: neither EOF nor a visible row inside the 4096 budget.
    let (result, calls) = run(&view, &rows(5000, |_| true), 10);
    assert_eq!(result, Err("budget".into()));
    assert_eq!(calls.len(), TIMELINE_ROW_BUDGET / TIMELINE_BATCH);
    assert!(calls.iter().all(|(_, size)| *size == TIMELINE_BATCH));
    // Exactly the budget, all hidden, range ends: still unproven → error.
    assert_eq!(
        run(&view, &rows(4096, |_| true), 10).0,
        Err("budget".into())
    );
    // One row short of the budget: the last batch is short, so EOF is proven.
    assert_eq!(run(&view, &rows(4095, |_| true), 10).0, Ok((vec![], false)));
    // A visible row on the very last scanned row has no proven lookahead: error.
    assert_eq!(
        run(&view, &rows(5000, |i| i < 4095), 1).0,
        Err("budget".into())
    );
    // Two visible rows at the very end: the lookahead is inside the budget.
    let (items, more) = run(&view, &rows(5000, |i| i < 4094), 1).0.unwrap();
    assert_eq!(items, vec![4094]);
    assert!(more);
}

#[test]
fn f05_limit_and_source_errors() {
    let view = view_with(&[]);
    assert_eq!(run(&view, &rows(3, |_| false), 0).0, Err("limit".into()));
    assert_eq!(
        run(&view, &rows(3, |_| false), MAX_PAGE_LIMIT + 1).0,
        Err("limit".into())
    );
    assert_eq!(validate_limit(1), Ok(1));
    assert_eq!(validate_limit(500), Ok(500));
    for bad in [0, -1, 501, i64::MAX, i64::MIN] {
        assert!(validate_limit(bad).is_err(), "{bad}");
    }
    let failed = visible_page(
        &view,
        5,
        |_: Option<&usize>, _| -> Result<Vec<(usize, Value)>, &str> { Err("io") },
        |r: &(usize, Value)| &r.1,
        |r| r.0,
    );
    assert_eq!(failed.unwrap_err(), ScanError::Source("io"));
    // A misbehaving source cannot enlarge the budget by over-delivering.
    let greedy = visible_page(
        &view_with(&[("title", HIDDEN)]),
        5,
        |_: Option<&usize>, _| -> Result<Vec<(usize, Value)>, ()> { Ok(rows(10_000, |_| true)) },
        |r: &(usize, Value)| &r.1,
        |r| r.0,
    );
    assert_eq!(greedy.unwrap_err(), ScanError::BudgetExceeded);
}

#[test]
fn f05_documented_numbers() {
    assert_eq!(TIMELINE_ROW_BUDGET, 4096);
    assert_eq!(TIMELINE_BATCH * 16, TIMELINE_ROW_BUDGET);
    assert_eq!(TIMELINE_SQL_STEPS, 2_000_000);
    assert_eq!(TIMELINE_SQL_PROGRESS_INTERVAL, 1_000);
    assert_eq!(MAX_PAGE_LIMIT, 500);
    assert_eq!(
        (
            PUBLIC_TIMELINE_CONCURRENCY,
            PUBLIC_TIMELINE_BURST,
            PUBLIC_TIMELINE_REFILL_PER_SECOND
        ),
        (1, 4, 1)
    );
}

// ------------------------------------------------------------------- F06

fn book(source: &str, kind: &str, meta: Value) -> Value {
    event(source, kind, "Public Book", Value::Null, meta)
}

#[test]
fn f06_source_title_hides_view_by_exact_normalised_equality() {
    let aliased = book("hardcover", "read", json!({"source_title": "GİZLİ Kitap"}));
    assert!(!view_with(&[("title", "gizli kitap")]).event_allowed(&aliased));
    assert!(!view_with(&[("title", "  ＧİZLİ   kitap ")]).event_allowed(&aliased));
    // Exact, not substring.
    assert!(view_with(&[("title", "gizli")]).event_allowed(&aliased));
    assert!(view_with(&[("title", "gizli kitap ek")]).event_allowed(&aliased));
    // The old title still hides it too.
    assert!(!view_with(&[("title", "public book")]).event_allowed(&aliased));
}

#[test]
fn f06_alias_only_for_hardcover_read_with_a_string() {
    let view = view_with(&[("title", "gizli kitap")]);
    let secret = json!({"source_title": "Gizli Kitap"});
    assert!(view.event_allowed(&book("demo", "read", secret.clone())));
    assert!(view.event_allowed(&book("hardcover", "rating", secret.clone())));
    assert!(view.event_allowed(&book("hardcover", "read", json!({"other": "Gizli Kitap"}))));
    assert!(view.event_allowed(&book("hardcover", "read", json!({"source_title": 5}))));
    assert!(view.event_allowed(&book(
        "hardcover",
        "read",
        json!({"source_title": {"name": "Gizli Kitap"}})
    )));
    assert!(!view.event_allowed(&book("hardcover", "read", secret)));
}

#[test]
fn f06_owner_keeps_identity_title_time_and_alias() {
    let owner = View::owner();
    let aliased = book("hardcover", "read", json!({"source_title": "GİZLİ Kitap"}));
    let payload = owner.event_payload(&aliased, None).unwrap();
    assert_eq!(payload["id"], "e1");
    assert_eq!(payload["title"], "Public Book");
    assert_eq!(payload["started_at"], "2026-11-15T12:30:00Z");
    assert_eq!(payload["meta"]["source_title"], "GİZLİ Kitap");
}

#[test]
fn f06_never_store_sees_the_alias_by_substring_only_for_hardcover_read() {
    let rules = StoreRules::new([rule(HideField::Title, "gizli")]);
    let hit = |event: &Value| rules.matches(&never_store::event_fields(event));
    assert!(hit(&book(
        "hardcover",
        "read",
        json!({"source_title": "Çok GİZLİ Kitap"})
    )));
    assert!(!hit(&book(
        "demo",
        "read",
        json!({"source_title": "GİZLİ"})
    )));
    assert!(!hit(&book("hardcover", "read", json!({"other": "GİZLİ"}))));
    assert!(!hit(&book("hardcover", "read", json!({"source_title": 7}))));
    assert!(hit(&event(
        "demo",
        "read",
        "Bir gizli başlık",
        Value::Null,
        json!({})
    )));
    // Subtitle is checked too (the reference passes it in the title list).
    assert!(hit(&event(
        "demo",
        "read",
        "x",
        json!("GİZLİ alt"),
        json!({})
    )));
}

// ------------------------------------------------------------------- F07

#[test]
fn f07_steam_names_are_checked_as_game_and_title() {
    let game_rule = StoreRules::new([rule(HideField::Game, "Örnek Oyun")]);
    assert!(game_rule.matches(&never_store::game_name_fields(&["örnek OYUN"])));
    assert!(!game_rule.matches(&never_store::game_name_fields(&["örnek oyun extra"])));
    assert!(game_rule.matches(&never_store::game_name_fields(&["Başka", "ÖRNEK oyun"])));
    let title_rule = StoreRules::new([rule(HideField::Title, "gizli")]);
    assert!(title_rule.matches(&never_store::game_name_fields(&["Süper GİZLİ Oyun"])));
    assert!(!title_rule.matches(&never_store::game_name_fields(&["Oyun"])));
    // Other fields never apply to game names.
    let artist_rule = StoreRules::new([rule(HideField::Artist, "oyun")]);
    assert!(!artist_rule.matches(&never_store::game_name_fields(&["oyun"])));
}

#[test]
fn f07_game_and_achievement_events_expose_the_game_name() {
    let rules = StoreRules::new([rule(HideField::Game, "gizli oyun")]);
    let hit = |event: &Value| rules.matches(&never_store::event_fields(event));
    assert!(hit(&event(
        "steam",
        "game",
        "Gizli Oyun",
        Value::Null,
        json!({})
    )));
    assert!(hit(&event(
        "steam",
        "achievement",
        "GİZLİ OYUN",
        Value::Null,
        json!({})
    )));
    assert!(!hit(&event(
        "steam",
        "read",
        "Gizli Oyun",
        Value::Null,
        json!({})
    )));
    // The reference only checks `meta.show`/`meta.artist` besides the title, not meta.game here.
    assert!(!hit(&event(
        "steam",
        "game",
        "x",
        Value::Null,
        json!({"game": "Gizli Oyun"})
    )));
    // The *view* rule does cover meta.game and the game title.
    let view = view_with(&[("game", "gizli oyun")]);
    assert!(!view.event_allowed(&event(
        "steam",
        "game",
        "Gizli Oyun",
        Value::Null,
        json!({})
    )));
    assert!(!view.event_allowed(&event(
        "steam",
        "achievement",
        "A",
        Value::Null,
        json!({"game": "GİZLİ oyun"})
    )));
}

// ------------------------------------------------------- Public politika

#[test]
fn public_is_closed_by_default_and_narrow_when_opened() {
    let public = View::public_default();
    assert!(!public.enabled && public.builtin && !public.show_device_names);
    assert!(public.usage_kinds.is_empty());
    assert_eq!(
        public.event_types,
        BTreeSet::from([
            EventType::Listen,
            EventType::Watch,
            EventType::Read,
            EventType::Rating
        ])
    );
    assert_eq!(
        public.now_slots,
        BTreeSet::from([NowSlot::Listening, NowSlot::Watching])
    );
    assert!(public.rules.is_empty());
    let owner = View::owner();
    assert!(owner.enabled && owner.builtin && owner.show_device_names);
    assert_eq!(owner.event_types.len(), 7);
    assert_eq!(
        PUBLIC_ENDPOINTS,
        ["/public/now", "/public/timeline", "/public/usage"]
    );
    assert!(PUBLIC_ENDPOINTS.iter().all(|p| is_public_path(p)));
    assert!(
        is_public_path("/public/stream")
            && !is_public_path("/v1/now")
            && !is_public_path("/publicity")
    );
}

#[test]
fn public_gate_is_404_for_locked_closed_missing_failed_or_mismatching() {
    let mut open = View::public_default();
    open.enabled = true;
    assert_eq!(
        public_view(false, Lookup::Found(open.clone())),
        Ok(open.clone())
    );
    assert_eq!(
        public_view(true, Lookup::Found(open.clone())),
        Err(NotFound),
        "locked"
    );
    assert_eq!(
        public_view(false, Lookup::Found(View::public_default())),
        Err(NotFound),
        "closed"
    );
    assert_eq!(public_view(false, Lookup::Missing), Err(NotFound));
    assert_eq!(
        public_view(false, Lookup::Failed),
        Err(NotFound),
        "storage failure"
    );
    // A different (even enabled, even owner) row never answers a public read.
    assert_eq!(
        public_view(false, Lookup::Found(View::owner())),
        Err(NotFound)
    );
    let mut other = open.clone();
    other.id = "personal".into();
    assert_eq!(public_view(false, Lookup::Found(other)), Err(NotFound));
}

#[test]
fn token_views_have_no_fallback_to_owner() {
    let personal = view_with(&[]);
    assert_eq!(
        resolve_view("personal", Lookup::Found(personal.clone())),
        Ok(personal.clone())
    );
    let mut disabled = personal.clone();
    disabled.enabled = false;
    assert_eq!(
        resolve_view("personal", Lookup::Found(disabled)),
        Err(AccessError::Forbidden)
    );
    assert_eq!(
        resolve_view("gone", Lookup::Missing),
        Err(AccessError::Forbidden)
    );
    assert_eq!(
        resolve_view("personal", Lookup::Found(View::owner())),
        Err(AccessError::Forbidden)
    );
    assert_eq!(
        resolve_view("personal", Lookup::Failed),
        Err(AccessError::Unavailable)
    );
    assert_eq!(
        resolve_view("owner", Lookup::Found(View::owner())),
        Ok(View::owner())
    );
}

#[test]
fn public_rules_still_apply_to_now_usage_and_events() {
    let mut public = View::public_default();
    public.enabled = true;
    public.now_slots = NowSlot::ALL.iter().copied().collect();
    public.usage_kinds = [kapi_views::UsageKind::App, kapi_views::UsageKind::Domain].into();
    for (field, value) in [
        ("app", "Secret App"),
        ("domain", "secret.test"),
        ("game", "Secret Game"),
        ("artist", "Secret Artist"),
    ] {
        public = public.with_rule(field, value).unwrap();
    }
    let now = json!({
        "listening": {"title": "Song", "artist": "Secret Artist", "album": null, "since": "s"},
        "watching": null,
        "app": {"name": "Secret App", "since": "s"},
        "game": {"name": "Secret Game", "since": "s"},
        "updated_at": "2026-11-15T12:30:00Z",
    });
    let out = public.filter_now(&now);
    assert!(["listening", "watching", "app", "game"]
        .iter()
        .all(|s| out[*s].is_null()));
    assert!(!public.usage_allowed("app", "SECRET app"));
    assert!(!public.usage_allowed("domain", "Secret.Test"));
    assert!(public.usage_allowed("app", "Visible App"));
    assert!(public.usage_allowed("domain", "visible.test"));
}

#[test]
fn device_names_are_off_unless_the_view_opts_in() {
    let listen = event("lastfm", "listen", "T", Value::Null, json!({}));
    let mut view = view_with(&[]);
    assert!(view
        .event_payload(&listen, Some("İstasyon"))
        .unwrap()
        .get("device_name")
        .is_none());
    view.show_device_names = true;
    assert_eq!(
        view.event_payload(&listen, Some("İstasyon")).unwrap()["device_name"],
        "İstasyon"
    );
    assert!(view
        .event_payload(&listen, None)
        .unwrap()
        .get("device_name")
        .is_none());
    assert!(view
        .event_payload(&listen, Some(""))
        .unwrap()
        .get("device_name")
        .is_none());
    // Hide rules never censor device names; only the flag decides.
    let ruled = view_with(&[("title", "istasyon"), ("app", "istasyon")]);
    let mut named = ruled.clone();
    named.show_device_names = true;
    assert_eq!(
        named.event_payload(&listen, Some("İstasyon")).unwrap()["device_name"],
        "İstasyon"
    );
}

#[test]
fn status_for_restricted_views_has_no_source_side_channel() {
    let status = json!({"kapi": {"paused": true, "locked": false, "version": "1"},
        "sources": {"lastfm": {"state": "ok", "count": 9}}});
    assert_eq!(View::owner().filter_status(&status), status);
    for view in [view_with(&[]), View::public_default()] {
        assert_eq!(
            view.filter_status(&status),
            json!({"kapi": status["kapi"], "sources": {}})
        );
    }
    assert_eq!(
        view_with(&[]).filter_status(&json!({"sources": {"x": 1}})),
        json!({"kapi": null, "sources": {}})
    );
}

// ------------------------------------------- Görünüm süzme / Unicode (G17)

#[test]
fn turkish_exact_matching_in_all_six_fields() {
    let cases: [(&str, Value); 6] = [
        (
            "artist",
            event(
                "lastfm",
                "listen",
                "T",
                Value::Null,
                json!({"artist": {"name": "IŞIK iii"}}),
            ),
        ),
        (
            "title",
            event("lastfm", "listen", "IŞIK iii", Value::Null, json!({})),
        ),
        (
            "show",
            event(
                "trakt",
                "watch",
                "Bölüm",
                json!("IŞIK iii"),
                json!({"show": "IŞIK iii"}),
            ),
        ),
        (
            "app",
            event("demo", "read", "T", Value::Null, json!({"app": "IŞIK iii"})),
        ),
        (
            "domain",
            event(
                "demo",
                "read",
                "T",
                Value::Null,
                json!({"domain": "IŞIK iii"}),
            ),
        ),
        (
            "game",
            event(
                "steam",
                "game",
                "T",
                Value::Null,
                json!({"game": "IŞIK iii"}),
            ),
        ),
    ];
    for (field, hidden_event) in cases {
        let view = view_with(&[(field, RULE)]);
        assert!(!view.event_allowed(&hidden_event), "{field}");
        // The same record with a suffix is a different name: visible.
        let text = hidden_event
            .to_string()
            .replace("IŞIK iii", "IŞIK iii suffix");
        let visible: Value = serde_json::from_str(&text).unwrap();
        assert!(view.event_allowed(&visible), "{field} suffix");
    }
    for name in NAMES {
        let hides = !name.ends_with("suffix");
        for (slot, field, payload) in [
            ("app", "app", json!({"name": name, "since": "s"})),
            ("game", "game", json!({"name": name, "since": "s"})),
        ] {
            let view = view_with(&[(field, RULE)]);
            let out = view.filter_now(&json!({slot: payload}));
            assert_eq!(out[slot].is_null(), hides, "{slot} {name}");
        }
        for (kind, field) in [("app", "app"), ("domain", "domain")] {
            assert_eq!(
                view_with(&[(field, RULE)]).usage_allowed(kind, name),
                !hides
            );
        }
    }
}

#[test]
fn movie_rating_is_hidden_by_show_and_title_rules_the_historic_leak() {
    // Trakt movie rating: no meta.show, no subtitle. The title is the show.
    let rating = event(
        "trakt",
        "rating",
        HIDDEN,
        Value::Null,
        json!({"trakt_id": 22, "rating": 8}),
    );
    let history = event(
        "trakt",
        "watch",
        HIDDEN,
        Value::Null,
        json!({"type": "movie"}),
    );
    for field in ["title", "show"] {
        for e in [&rating, &history] {
            assert!(!view_with(&[(field, RULE)]).event_allowed(e), "{field}");
        }
    }
    let watching =
        json!({"watching": {"title": HIDDEN, "show": null, "episode": null, "since": "s"}});
    for field in ["title", "show"] {
        assert!(
            view_with(&[(field, RULE)]).filter_now(&watching)["watching"].is_null(),
            "{field}"
        );
    }
}

#[test]
fn episode_show_rule_hits_the_show_not_the_episode_title() {
    let episode = event(
        "trakt",
        "watch",
        HIDDEN,
        json!("Visible show"),
        json!({"show": "Visible show", "episode_title": HIDDEN}),
    );
    assert!(
        view_with(&[("show", RULE)]).event_allowed(&episode),
        "show rule ignores episode title"
    );
    assert!(!view_with(&[("title", RULE)]).event_allowed(&episode));
    let by_show = event(
        "trakt",
        "watch",
        "Visible title",
        json!(HIDDEN),
        json!({"show": HIDDEN}),
    );
    assert!(!view_with(&[("show", RULE)]).event_allowed(&by_show));
    assert!(
        !view_with(&[("title", RULE)]).event_allowed(&by_show),
        "title rule covers the show name"
    );
    // Seasons/shows rated: title is the show, meta.show repeats it.
    let show_rating = event(
        "trakt",
        "rating",
        HIDDEN,
        json!(HIDDEN),
        json!({"show": HIDDEN}),
    );
    assert!(!view_with(&[("show", RULE)]).event_allowed(&show_rating));
}

#[test]
fn lastfm_album_is_part_of_the_title_rule_and_artist_objects_are_opened() {
    let listen = |meta: Value, subtitle: Value| event("lastfm", "listen", "Song", subtitle, meta);
    let by_album = listen(json!({"album": HIDDEN, "artist": "A"}), json!("A"));
    assert!(!view_with(&[("title", RULE)]).event_allowed(&by_album));
    for artist in [
        json!({"name": HIDDEN}),
        json!({"#text": HIDDEN}),
        json!([{"name": HIDDEN}]),
        json!(HIDDEN),
        json!([HIDDEN]),
    ] {
        let e = listen(json!({"artist": artist}), Value::Null);
        assert!(!view_with(&[("artist", RULE)]).event_allowed(&e), "{e}");
    }
    // Artist is also read from the subtitle (the Last.fm event title/subtitle).
    assert!(!view_with(&[("artist", RULE)]).event_allowed(&listen(json!({}), json!(HIDDEN))));
    // `title` of a nested object is searched too, but arbitrary keys / numbers / ids are not names.
    let nested = listen(json!({"artist": {"title": HIDDEN}}), Value::Null);
    assert!(!view_with(&[("artist", RULE)]).event_allowed(&nested));
    for other in [
        json!({"label": HIDDEN}),
        json!({"id": HIDDEN}),
        json!(12345),
        json!({"x": {"name": HIDDEN}}),
        json!(true),
    ] {
        let e = listen(json!({"artist": other}), Value::Null);
        assert!(view_with(&[("artist", RULE)]).event_allowed(&e), "{e}");
    }
}

#[test]
fn trakt_snapshot_contract_for_watchlist_and_progress() {
    for (rule_field, snapshot, hides) in [
        ("title", json!({"title": HIDDEN, "show": null}), true),
        ("title", json!({"title": "Episode", "show": HIDDEN}), true),
        ("show", json!({"title": "Episode", "show": HIDDEN}), true),
        ("show", json!({"title": HIDDEN, "show": null}), true), // movie
        (
            "show",
            json!({"title": HIDDEN, "show": "Visible show"}),
            false,
        ),
        (
            "title",
            json!({"title": "Visible", "show": "Visible show"}),
            false,
        ),
    ] {
        let view = view_with(&[(rule_field, RULE)]);
        let fields = fields_for(Shape::TraktSnapshot, &snapshot);
        assert_eq!(
            hidden(&view.rules, &fields),
            hides,
            "{rule_field} {snapshot}"
        );
    }
}

#[test]
fn listen_shape_unions_the_base_title_paths() {
    // Deliberate, stricter deviation from the reference (R3 report §10-3): a listen
    // also checks `meta.show`/`meta.episode_title` for the title rule.
    let e = event(
        "lastfm",
        "listen",
        "Song",
        Value::Null,
        json!({"show": HIDDEN}),
    );
    assert!(!view_with(&[("title", RULE)]).event_allowed(&e));
    // ... and the show rule (base table, not overridden) does hide it.
    assert!(!view_with(&[("show", RULE)]).event_allowed(&e));
}

#[test]
fn super_productivity_titles_are_hidden_only_with_work_permission() {
    let payload = |title: Value, project: Value, parent: Value| json!({"title": title, "project_title": project, "parent_title": parent, "day": "2026-11-15"});
    let mut view = view_with(&[("title", RULE)]);
    assert!(
        !view.productivity_allowed(&payload(json!("ok"), json!(null), json!(null))),
        "no work permission"
    );
    view.event_types.insert(EventType::Work);
    assert!(view.productivity_allowed(&payload(json!("ok"), json!("p"), json!(null))));
    for hidden in [
        payload(json!(HIDDEN), json!(null), json!(null)),
        payload(json!("ok"), json!(HIDDEN), json!(null)),
        payload(json!("ok"), json!(null), json!("ＩŞIK İıI")),
    ] {
        assert!(!view.productivity_allowed(&hidden), "{hidden}");
    }
    assert!(view.productivity_allowed(&payload(
        json!("IŞIK iii suffix"),
        json!(null),
        json!(null)
    )));
}

#[test]
fn hide_rules_are_equality_never_regex_or_wildcard() {
    let view = view_with(&[("title", ".*"), ("artist", "a*"), ("app", "(x|y)")]);
    let e = event(
        "lastfm",
        "listen",
        "anything",
        json!("aaa"),
        json!({"app": "x"}),
    );
    assert!(view.event_allowed(&e));
    assert!(!view_with(&[("title", ".*")]).event_allowed(&event(
        "lastfm",
        "listen",
        ".*",
        Value::Null,
        json!({})
    )));
}

#[test]
fn store_rule_fields_and_values_are_validated_like_reference() {
    for bad in ["album", "Title", "", "device_name", " artist"] {
        assert!(Rule::parse_store(bad, "x").is_err(), "{bad:?}");
        assert!(Rule::parse_hide(bad, "x").is_err(), "{bad:?}");
    }
    assert!(
        Rule::parse_store("title", " \u{3000}\t ").is_err(),
        "blank after normalisation"
    );
    assert!(
        Rule::parse_hide("title", &"x".repeat(501)).is_err(),
        "hide rule ≤ 500 chars"
    );
    assert!(Rule::parse_hide("title", &"x".repeat(500)).is_ok());
    assert!(
        Rule::parse_store("title", &"x".repeat(5000)).is_ok(),
        "store rules have no length limit"
    );
    assert_eq!(Rule::parse_hide("title", "  İIıi ").unwrap().key, "iiii");
    // Characters, not bytes: 500 two-byte characters are fine.
    assert!(Rule::parse_hide("title", &"ş".repeat(500)).is_ok());
    let _ = StoreFields::new();
}
