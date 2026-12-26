//! Differential tests: the frozen answers of the real reference filtering code
//! against `kapi-views` on the same synthetic input. The inputs come from fixed seeds
//! and the reference replies are stored in `tests/fixtures/reference/` (see `common/mod.rs`).
use crate::common;
use common::generate::{gen_event, gen_now, gen_rules, gen_usage, gen_view, variant, DEVICES};
use common::{reference, Rng};
use kapi_views::never_store::{self, StoreFields, StoreRules};
use kapi_views::{normalize, HideField, NowSlot, Rule, View, ViewSpec};
use serde_json::{json, Value};

const RULE: &str = "  ＩŞIK İıI  ";

fn producer_view(field: &str, value: &str) -> View {
    let spec = ViewSpec::new(
        "Producer",
        &["listen", "watch", "rating"],
        &["listening", "watching", "app", "game"],
        &["app", "domain"],
    )
    .unwrap();
    View::create("producer", spec, false)
        .with_rule(field, value)
        .unwrap()
}

#[test]
fn real_producer_matrix_matches_reference_and_the_expected_visibility() {
    let cases = reference(json!({"action": "producers"}));
    let cases = cases.as_array().unwrap();
    assert!(
        cases.len() >= 100,
        "producer matrix shrank: {}",
        cases.len()
    );
    let mut checked = 0;
    for case in cases {
        let id = case["id"].as_str().unwrap();
        let view = producer_view(
            case["field"].as_str().unwrap(),
            case["rule_value"].as_str().unwrap_or(RULE),
        );
        let expected = case.get("visible_expected").and_then(Value::as_bool);
        if let Some(events) = case.get("events").and_then(Value::as_array) {
            for (event, py) in events.iter().zip(case["py_events"].as_array().unwrap()) {
                let got = view.event_allowed(event);
                assert_eq!(Some(got), py.as_bool(), "{id}: event vs the reference");
                if let Some(expected) = expected {
                    assert_eq!(got, expected, "{id}: event vs documented expectation");
                }
                checked += 1;
            }
        }
        if let Some(now) = case.get("now") {
            let filtered = view.filter_now(now);
            for (slot, py) in case["py_now"].as_object().unwrap() {
                let got = !filtered[slot.as_str()].is_null();
                assert_eq!(Some(got), py.as_bool(), "{id}: now.{slot} vs the reference");
                if let Some(expected) = expected {
                    assert_eq!(got, expected, "{id}: now.{slot} vs documented expectation");
                }
                checked += 1;
            }
        }
        if let Some(usage) = case.get("usage").and_then(Value::as_array) {
            for (row, py) in usage.iter().zip(case["py_usage"].as_array().unwrap()) {
                let got = view
                    .usage_allowed(row["kind"].as_str().unwrap(), row["name"].as_str().unwrap());
                assert_eq!(Some(got), py.as_bool(), "{id}: usage vs the reference");
                checked += 1;
            }
        }
    }
    eprintln!(
        "producer matrix: {} cases, {checked} decisions",
        cases.len()
    );
}

fn device_name(case_devices: &[Value], id: &str) -> Option<String> {
    case_devices
        .iter()
        .find(|d| d["id"] == id)
        .and_then(|d| d["name"].as_str().map(str::to_owned))
}

fn productivity(rng: &mut Rng, rules: &common::generate::Rules) -> Value {
    let pool: Vec<String> = rules
        .iter()
        .map(|(_, t)| variant(rng, t, false))
        .chain(["plan", "ornek"].map(String::from))
        .collect();
    let text = |rng: &mut Rng| -> Value {
        if rng.chance(1, 4) {
            Value::Null
        } else {
            Value::String(rng.pick(&pool).clone())
        }
    };
    json!({"title": text(rng), "project_title": text(rng), "parent_title": text(rng)})
}

#[test]
fn random_filtering_matches_reference() {
    let mut rng = Rng(0xC0FF_EE03);
    let mut cases = Vec::new();
    let mut views = Vec::new();
    for case_number in 0..500 {
        let rules = gen_rules(&mut rng);
        let id = if rng.chance(1, 3) {
            "public"
        } else {
            "personal"
        };
        let view = gen_view(&mut rng, id, &rules);
        let events: Vec<Value> = (0..12)
            .map(|n| gen_event(&mut rng, &rules, true, case_number * 100 + n).1)
            .collect();
        let devices = vec![json!({"id": DEVICES[0], "name": "İstasyon"})];
        cases.push(json!({
            "view": view.to_value(),
            "events": events,
            "now": gen_now(&mut rng, &rules, true),
            "usage": gen_usage(&mut rng, &rules, true),
            "productivity": (0..4).map(|_| productivity(&mut rng, &rules)).collect::<Vec<_>>(),
            "devices": devices,
            "status": {"kapi": {"paused": false, "version": "x"}, "sources": {"lastfm": {"n": 1}}},
        }));
        views.push(view);
    }
    let reply = reference(json!({"action": "filter", "cases": cases}));
    let (mut hidden, mut shown) = (0, 0);
    for ((case, view), want) in cases.iter().zip(&views).zip(reply.as_array().unwrap()) {
        let devices = case["devices"].as_array().unwrap();
        let events: Vec<Value> = case["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                let name = device_name(devices, e["device_id"].as_str().unwrap());
                view.event_payload(e, name.as_deref())
                    .unwrap_or(Value::Null)
            })
            .collect();
        // R3 §10-3: listens also check meta.show/meta.episode_title for the
        // title rule, so Rust may hide where the reference shows — never the reverse.
        let wanted = want["events"].as_array().unwrap();
        for ((got, expected), input) in events
            .iter()
            .zip(wanted)
            .zip(case["events"].as_array().unwrap())
        {
            let listen = input["type"] == "listen" || input["source"] == "lastfm";
            let has_extra =
                !input["meta"]["show"].is_null() || !input["meta"]["episode_title"].is_null();
            if got.is_null() && !expected.is_null() && listen && has_extra {
                continue;
            }
            assert_eq!(got, expected, "event {input}\nview {}", case["view"]);
        }
        hidden += events.iter().filter(|e| e.is_null()).count();
        shown += events.iter().filter(|e| !e.is_null()).count();
        assert_eq!(
            view.filter_now(&case["now"]),
            want["now"],
            "now\nview {}",
            case["view"]
        );
        let usage: Vec<Value> = case["usage"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| {
                json!(view.usage_allowed(u["kind"].as_str().unwrap(), u["name"].as_str().unwrap()))
            })
            .collect();
        assert_eq!(Value::Array(usage), want["usage"], "usage");
        let work: Vec<Value> = case["productivity"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| json!(view.productivity_allowed(p)))
            .collect();
        assert_eq!(Value::Array(work), want["productivity"], "productivity");
        assert_eq!(
            view.filter_status(&case["status"]),
            want["status"],
            "status"
        );
    }
    eprintln!("random differential: {shown} events shown, {hidden} hidden");
    assert!(hidden > 300 && shown > 300, "generator is degenerate");
}

fn store_rules(rng: &mut Rng, rules: &common::generate::Rules) -> Vec<(HideField, String)> {
    rules
        .iter()
        .map(|(field, token)| {
            let key = normalize(&variant(rng, token, true));
            // Title rules are substrings: sometimes shorten the key.
            let key = if *field == HideField::Title && rng.chance(1, 2) && key.len() > 4 {
                key[..key.len() - 2].to_owned()
            } else {
                key
            };
            (*field, key)
        })
        .collect()
}

#[test]
fn random_never_store_matching_matches_reference() {
    let mut rng = Rng(0x57_0123);
    let mut cases = Vec::new();
    let mut store = Vec::new();
    for case_number in 0..400 {
        let rules = gen_rules(&mut rng);
        let keys = store_rules(&mut rng, &rules);
        let events: Vec<Value> = (0..10)
            .map(|n| gen_event(&mut rng, &rules, true, case_number * 100 + n).1)
            .collect();
        let now = gen_now(&mut rng, &rules, true);
        let now_slots: serde_json::Map<String, Value> = NowSlot::ALL
            .iter()
            .filter(|s| now[s.as_str()].is_object())
            .map(|s| (s.as_str().to_owned(), now[s.as_str()].clone()))
            .collect();
        let usage = gen_usage(&mut rng, &rules, true);
        let names: Vec<Vec<String>> = (0..4)
            .map(|_| {
                (0..1 + rng.below(3))
                    .map(|_| {
                        let token = &rng.pick(&rules).1.clone();
                        if rng.chance(1, 2) {
                            variant(&mut rng, token, false)
                        } else {
                            format!("{} suffix", variant(&mut rng, token, false))
                        }
                    })
                    .collect()
            })
            .collect();
        cases.push(json!({
            "rules": keys.iter().map(|(f, k)| json!([f.as_str(), k])).collect::<Vec<_>>(),
            "events": events, "now": now_slots, "usage": usage, "names": names,
        }));
        store.push(keys);
    }
    let reply = reference(json!({"action": "store", "cases": cases}));
    let mut matched = 0;
    for ((case, keys), want) in cases.iter().zip(&store).zip(reply.as_array().unwrap()) {
        let rules = StoreRules::new(keys.iter().map(|(f, k)| Rule {
            field: *f,
            key: k.clone(),
        }));
        for (event, py) in case["events"]
            .as_array()
            .unwrap()
            .iter()
            .zip(want["events"].as_array().unwrap())
        {
            let got = rules.matches(&never_store::event_fields(event));
            assert_eq!(
                Some(got),
                py.as_bool(),
                "event {event}\nrules {}",
                case["rules"]
            );
            matched += usize::from(got);
        }
        for (slot, payload) in case["now"].as_object().unwrap() {
            let slot = NowSlot::parse(slot).unwrap();
            let got = rules.matches(&never_store::now_fields(slot, payload));
            assert_eq!(
                Some(got),
                want["now"][slot.as_str()].as_bool(),
                "now {slot:?} {payload}"
            );
            matched += usize::from(got);
        }
        for (u, py) in case["usage"]
            .as_array()
            .unwrap()
            .iter()
            .zip(want["usage"].as_array().unwrap())
        {
            let got = rules.matches(&never_store::usage_fields(
                u["kind"].as_str().unwrap(),
                u["name"].as_str().unwrap(),
            ));
            assert_eq!(Some(got), py.as_bool(), "usage {u}");
            matched += usize::from(got);
        }
        for (names, py) in case["names"]
            .as_array()
            .unwrap()
            .iter()
            .zip(want["names"].as_array().unwrap())
        {
            let names: Vec<&str> = names
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n.as_str().unwrap())
                .collect();
            let got = rules.matches(&never_store::game_name_fields(&names));
            assert_eq!(Some(got), py.as_bool(), "names {names:?}");
            matched += usize::from(got);
        }
    }
    eprintln!("never-store differential: {matched} positive matches");
    assert!(matched > 400, "generator is degenerate");
}

#[test]
fn store_fields_builder_is_inert_for_non_string_values() {
    let rules = StoreRules::new([Rule {
        field: HideField::Artist,
        key: "x".into(),
    }]);
    for value in [
        json!(null),
        json!(5),
        json!({"name": "x"}),
        json!([{"name": "x"}, 3]),
    ] {
        let fields = StoreFields::new().with(HideField::Artist, value.clone());
        assert!(!rules.matches(&fields), "{value}");
    }
    assert!(rules.matches(&StoreFields::new().with(HideField::Artist, json!(["y", "X"]))));
}
