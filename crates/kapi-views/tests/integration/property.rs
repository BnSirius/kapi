//! Property-style tests with a deterministic generator (proptest is not
//! vendored). Random records + random hide rules against an **independent
//! oracle** written from docs/GORUNUMLER.md (`common/generate.rs`): a value
//! that must be hidden may not appear in any output field, nested or not.
use crate::common;
use common::generate::{
    gen_event, gen_now, gen_rules, gen_usage, leaves, oracle_event_hidden, oracle_now_hidden,
    oracle_usage_hidden, variant, Rules, DEVICES,
};
use common::Rng;
use kapi_views::{normalize, EventType, HideField, NowSlot, View, ViewSpec, EVENT_PAYLOAD_KEYS};
use serde_json::{json, Value};

/// Allow-lists wide open: the rules alone decide, so a missing field mapping
/// cannot hide behind a narrow allow-list.
fn open_view(rng: &mut Rng, id: &str, rules: &Rules) -> View {
    let all = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let spec = ViewSpec::new(
        "Open",
        &all(&[
            "listen",
            "watch",
            "read",
            "game",
            "achievement",
            "rating",
            "work",
        ]),
        &all(&["listening", "watching", "app", "game"]),
        &all(&["app", "domain"]),
    )
    .unwrap();
    let mut view = View::create(id, spec, true);
    for (field, token) in rules {
        let value = variant(rng, token, true);
        view = view.with_rule(field.as_str(), &value).unwrap();
    }
    view
}

fn event_type(event: &Value) -> &str {
    event["type"].as_str().unwrap()
}

#[test]
fn hidden_values_never_appear_anywhere_in_the_output() {
    let mut rng = Rng(0xABCD_0001);
    let (mut hidden_events, mut hidden_slots, mut hidden_usage) = (0, 0, 0);
    for round in 0..2500 {
        let rules = gen_rules(&mut rng);
        let id = if round % 3 == 0 { "public" } else { "personal" };
        let view = open_view(&mut rng, id, &rules);
        let mut output: Vec<Value> = Vec::new();

        for n in 0..14 {
            let (profile, event) = gen_event(&mut rng, &rules, false, round * 100 + n);
            let must_hide = oracle_event_hidden(profile, &event, &rules)
                || (id == "public" && event_type(&event) == "achievement");
            let payload = view.event_payload(&event, Some("İstasyon"));
            assert_eq!(
                payload.is_none(),
                must_hide,
                "profile {profile:?}\nrules {rules:?}\nevent {event}"
            );
            hidden_events += usize::from(must_hide);
            output.extend(payload);
        }

        let now = gen_now(&mut rng, &rules, false);
        let filtered = view.filter_now(&now);
        for slot in NowSlot::ALL {
            let name = slot.as_str();
            let must_hide = now[name].is_null() || oracle_now_hidden(name, &now[name], &rules);
            assert_eq!(
                filtered[name].is_null(),
                must_hide,
                "{name} {now}\nrules {rules:?}"
            );
            hidden_slots += usize::from(must_hide && !now[name].is_null());
        }
        output.push(filtered);

        let usage = gen_usage(&mut rng, &rules, false);
        for row in &usage {
            let (kind, name) = (row["kind"].as_str().unwrap(), row["name"].as_str().unwrap());
            let must_hide = oracle_usage_hidden(kind, name, &rules);
            assert_eq!(
                view.usage_allowed(kind, name),
                !must_hide,
                "{row}\nrules {rules:?}"
            );
            if view.usage_allowed(kind, name) {
                output.push(row.clone());
            } else {
                hidden_usage += 1;
            }
        }

        // Deep scan: no string anywhere equals a hidden key ...
        let mut strings = Vec::new();
        for item in &output {
            leaves(item, &mut strings);
        }
        for (_, token) in &rules {
            let key = normalize(token);
            assert!(
                strings.iter().all(|s| normalize(s) != key),
                "hidden value survived: rules {rules:?}\noutput {output:?}"
            );
        }
        // ... and neither does the normalised serialisation contain it at all.
        let flat = normalize(&Value::Array(output).to_string());
        for (_, token) in &rules {
            assert!(
                !flat.contains(&normalize(token)),
                "substring leak: {rules:?}"
            );
        }
    }
    eprintln!("hidden events {hidden_events}, slots {hidden_slots}, usage {hidden_usage}");
    assert!(
        hidden_events > 1500 && hidden_slots > 500 && hidden_usage > 300,
        "degenerate"
    );
}

#[test]
fn decoys_and_suffix_lookalikes_follow_the_oracle() {
    let mut rng = Rng(0xABCD_0002);
    let mut shown_decoys = 0;
    for round in 0..2500 {
        let rules = gen_rules(&mut rng);
        let view = open_view(&mut rng, "personal", &rules);
        for n in 0..14 {
            let (profile, event) = gen_event(&mut rng, &rules, true, round * 100 + n);
            let must_hide = oracle_event_hidden(profile, &event, &rules);
            let payload = view.event_payload(&event, None);
            assert_eq!(
                payload.is_none(),
                must_hide,
                "{profile:?}\n{rules:?}\n{event}"
            );
            if let Some(payload) = payload {
                // Projection only: known keys, identical values, no device name.
                for (key, value) in payload.as_object().unwrap() {
                    assert!(EVENT_PAYLOAD_KEYS.contains(&key.as_str()), "{key}");
                    assert_eq!(value, &event[key], "{key}");
                }
                assert!(payload.get("device_name").is_none());
                if event["meta"].get("note").is_some() {
                    shown_decoys += 1;
                }
            }
        }
    }
    assert!(
        shown_decoys > 200,
        "generator did not exercise pass-through metadata"
    );
}

#[test]
fn adding_a_rule_can_only_hide_more() {
    let mut rng = Rng(0xABCD_0003);
    for round in 0..800 {
        let rules = gen_rules(&mut rng);
        let base = open_view(&mut rng, "personal", &rules);
        let (field, token) = (*rng.pick(&HideField::ALL), "zqxkiris");
        let stricter = base.with_rule(field.as_str(), token).unwrap();
        for n in 0..10 {
            let event = gen_event(&mut rng, &rules, true, round * 100 + n).1;
            if !base.event_allowed(&event) {
                assert!(!stricter.event_allowed(&event));
            }
        }
        let now = gen_now(&mut rng, &rules, true);
        let (a, b) = (base.filter_now(&now), stricter.filter_now(&now));
        for slot in NowSlot::ALL {
            if a[slot.as_str()].is_null() {
                assert!(b[slot.as_str()].is_null());
            }
        }
    }
}

#[test]
fn filtering_is_idempotent_and_never_invents_data() {
    let mut rng = Rng(0xABCD_0004);
    for round in 0..600 {
        let rules = gen_rules(&mut rng);
        let view = open_view(&mut rng, "personal", &rules);
        let now = gen_now(&mut rng, &rules, true);
        let once = view.filter_now(&now);
        assert_eq!(view.filter_now(&once), once);
        for slot in NowSlot::ALL {
            let slot = slot.as_str();
            assert!(once[slot].is_null() || once[slot] == now[slot]);
        }
        for n in 0..6 {
            let event = gen_event(&mut rng, &rules, true, round * 10 + n).1;
            if let Some(payload) = view.event_payload(&event, Some("A")) {
                assert_eq!(
                    view.event_payload(&payload, Some("A")),
                    Some(payload.clone())
                );
            }
        }
    }
}

#[test]
fn unknown_or_odd_input_is_hidden_not_shown() {
    let view = View::owner(); // widest view there is
    let base = json!({"id": "e", "kind": "instant", "source": "demo", "device_id": DEVICES[0],
        "dedup_key": "demo:1", "title": "T", "subtitle": null, "started_at": "x",
        "duration_s": null, "meta": {}});
    let with_type = |t: Value| {
        let mut event = base.clone();
        event["type"] = t;
        event
    };
    for odd in [
        json!("podcast"),
        json!(""),
        json!(null),
        json!(5),
        json!(["listen"]),
        json!("LISTEN"),
        json!("work"), // snapshots are never events
    ] {
        assert!(!view.event_allowed(&with_type(odd.clone())), "{odd}");
    }
    assert!(!view.event_allowed(&json!("not an object")));
    assert!(!view.event_allowed(&json!({"title": "no type"})));
    assert!(view.event_allowed(&with_type(json!("listen"))));

    // Unknown top-level keys are not forwarded; a smuggled device_name is replaced.
    let mut leaky = with_type(json!("listen"));
    leaky["secret_extra"] = json!("do not ship");
    leaky["device_name"] = json!("smuggled");
    let payload = view.event_payload(&leaky, None).unwrap();
    assert!(payload.get("secret_extra").is_none() && payload.get("device_name").is_none());
    let named = view.event_payload(&leaky, Some("Trusted")).unwrap();
    assert_eq!(named["device_name"], "Trusted");

    // Now: non-object slots become null, unknown keys vanish.
    let filtered = view.filter_now(&json!({
        "listening": "oops", "watching": [1], "app": {"name": "A", "since": "s"},
        "game": null, "updated_at": 7, "extra": {"x": 1},
    }));
    assert_eq!(
        filtered,
        json!({"listening": null, "watching": null, "app": {"name": "A", "since": "s"},
               "game": null, "updated_at": null})
    );
    assert!(!view.usage_allowed("game", "x") && !view.usage_allowed("", "x"));
    assert!(view.productivity_allowed(&json!({"title": "t"})));
}

#[test]
fn unsearchably_deep_nesting_hides_the_record() {
    let mut deep = json!("x");
    for _ in 0..400 {
        deep = json!({ "name": deep });
    }
    let spec = ViewSpec::new("v", &["listen"], &[] as &[&str], &[] as &[&str]).unwrap();
    let view = View::create("v1", spec, false)
        .with_rule("artist", "nobody")
        .unwrap();
    let event =
        json!({"type": "listen", "source": "lastfm", "title": "t", "meta": {"artist": deep}});
    assert!(!view.event_allowed(&event), "fail closed on depth");
    let shallow = json!({"type": "listen", "source": "lastfm", "title": "t",
        "meta": {"artist": {"name": {"name": "ok"}}}});
    assert!(view.event_allowed(&shallow));
}

#[test]
fn rule_order_and_duplicates_do_not_matter() {
    let mut rng = Rng(0xABCD_0005);
    let rules: Rules = vec![
        (HideField::Title, "alpha".into()),
        (HideField::Artist, "beta".into()),
        (HideField::Title, "alpha".into()),
    ];
    let view = open_view(&mut rng, "personal", &rules);
    assert_eq!(view.rules.len(), 2);
    let event = json!({"type": "listen", "source": "lastfm", "title": "ALPHA", "meta": {}});
    assert!(!view.event_allowed(&event));
    let reverse: Rules = rules.iter().rev().cloned().collect();
    let other = open_view(&mut rng, "personal", &reverse);
    assert_eq!(view.rules, other.rules);
    let _ = EventType::Listen;
}
