//! View definition, validation and pure transitions (store/views.py, api/views.py).
use kapi_views::{EventType, NowSlot, UsageKind, View, ViewError, ViewSpec};
use serde_json::{json, Value};

const NONE: [&str; 0] = [];

fn personal() -> View {
    View::create("v1", ViewSpec::personal_defaults("Default").unwrap(), false)
}

#[test]
fn defaults_of_a_new_personal_view() {
    let view = personal();
    assert!(view.enabled && !view.builtin && view.revision == 1 && !view.show_device_names);
    assert!(view.event_types.is_empty() && view.usage_kinds.is_empty() && view.rules.is_empty());
    assert_eq!(view.now_slots, NowSlot::ALL.iter().copied().collect());
    assert_eq!(
        view.to_value(),
        json!({"id": "v1", "name": "Default", "event_types": [], "now_slots":
            ["app", "game", "listening", "watching"], "usage_kinds": [],
            "show_device_names": false, "enabled": true, "builtin": false, "rules": []})
    );
}

#[test]
fn builtin_views_serialise_like_python() {
    let owner = View::owner().to_value();
    assert_eq!(
        owner["event_types"],
        json!([
            "achievement",
            "game",
            "listen",
            "rating",
            "read",
            "watch",
            "work"
        ])
    );
    assert_eq!(owner["show_device_names"], true);
    let public = View::public_default().to_value();
    assert_eq!(
        public["event_types"],
        json!(["listen", "rating", "read", "watch"])
    );
    assert_eq!(public["now_slots"], json!(["listening", "watching"]));
    assert_eq!(
        (&public["enabled"], &public["builtin"]),
        (&json!(false), &json!(true))
    );
}

#[test]
fn spec_validation() {
    assert!(ViewSpec::new("ok", &["listen"], &["app"], &["domain"]).is_ok());
    for name in ["", "   ", "\u{3000}\t", &"x".repeat(201)] {
        assert_eq!(
            ViewSpec::new(name, &NONE, &NONE, &NONE).unwrap_err(),
            ViewError::Invalid,
            "{name:?}"
        );
    }
    assert!(
        ViewSpec::new(&"ş".repeat(200), &NONE, &NONE, &NONE).is_ok(),
        "200 characters"
    );
    // Python measures the unstripped name but stores the stripped one.
    assert_eq!(
        ViewSpec::new("  Ad \u{3000}", &NONE, &NONE, &NONE)
            .unwrap()
            .name,
        "Ad"
    );
    assert!(ViewSpec::new(
        &format!("{}{}", " ".repeat(150), "y".repeat(60)),
        &NONE,
        &NONE,
        &NONE
    )
    .is_err());
    for bad in ["podcast", "LISTEN", "", "listen "] {
        assert!(
            ViewSpec::new("n", &[bad], &NONE, &NONE).is_err(),
            "event {bad:?}"
        );
    }
    assert!(
        ViewSpec::new("n", &NONE, &["domain"], &NONE).is_err(),
        "slot token"
    );
    assert!(
        ViewSpec::new("n", &NONE, &NONE, &["game"]).is_err(),
        "usage token"
    );
    let spec = ViewSpec::new("n", &["watch", "listen", "watch"], &NONE, &NONE).unwrap();
    assert_eq!(spec.event_types.len(), 2, "duplicates collapse");
}

#[test]
fn owner_is_immutable_and_builtins_are_not_deletable() {
    let owner = View::owner();
    let spec = ViewSpec::personal_defaults("x").unwrap();
    assert_eq!(
        owner.updated(spec.clone(), Some(false), true),
        Err(ViewError::Conflict)
    );
    assert_eq!(owner.with_rule("title", "x"), Err(ViewError::Conflict));
    assert_eq!(owner.without_rule("title", "x"), Err(ViewError::Conflict));
    assert_eq!(owner.check_deletable(false), Err(ViewError::Conflict));
    assert_eq!(
        View::public_default().check_deletable(false),
        Err(ViewError::Conflict)
    );
    // Public may be edited, including being switched on.
    let opened = View::public_default()
        .updated(spec, Some(true), false)
        .unwrap();
    assert!(opened.enabled && opened.builtin && opened.revision == 2);
    // Validation errors win over the owner conflict (Python order).
    assert_eq!(owner.with_rule("album", "x"), Err(ViewError::Invalid));
}

#[test]
fn update_keeps_enabled_rules_and_bumps_the_revision() {
    let view = personal().with_rule("title", "Gizli").unwrap();
    assert_eq!(view.revision, 2);
    let spec = ViewSpec::new("Renamed", &["listen"], &NONE, &NONE).unwrap();
    let kept = view.updated(spec.clone(), None, true).unwrap();
    assert!(kept.enabled && kept.show_device_names && kept.name == "Renamed" && kept.revision == 3);
    assert_eq!(kept.rules, view.rules);
    assert!(kept.now_slots.is_empty(), "PUT replaces the lists");
    assert!(!view.updated(spec, Some(false), false).unwrap().enabled);
}

#[test]
fn rule_add_is_idempotent_normalised_and_remove_reports_missing() {
    let view = personal();
    let once = view.with_rule("title", "İIıi").unwrap();
    let twice = once.with_rule("title", "  IIII ").unwrap();
    assert_eq!(once.rules, twice.rules);
    assert_eq!(
        twice.revision, 3,
        "idempotent insert still bumps the revision"
    );
    assert_eq!(
        twice.to_value()["rules"],
        json!([{"field": "title", "value": "iiii"}])
    );
    let removed = twice.without_rule("title", "  IIII ").unwrap();
    assert!(removed.rules.is_empty());
    assert_eq!(
        removed.without_rule("title", "iiii"),
        Err(ViewError::Missing)
    );
    for (field, value) in [
        ("album", "x"),
        ("title", ""),
        ("title", "  "),
        ("", "x"),
        ("Title", "x"),
    ] {
        assert_eq!(
            view.with_rule(field, value),
            Err(ViewError::Invalid),
            "{field:?} {value:?}"
        );
    }
}

#[test]
fn rules_serialise_ordered_like_sql_order_by_field_value() {
    let view = personal()
        .with_rule("title", "b")
        .unwrap()
        .with_rule("app", "z")
        .unwrap()
        .with_rule("artist", "a")
        .unwrap()
        .with_rule("title", "a")
        .unwrap()
        .with_rule("domain", "d")
        .unwrap();
    let order: Vec<(String, String)> = view.to_value()["rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["field"].as_str().unwrap().into(),
                r["value"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert_eq!(
        order,
        [
            ("app", "z"),
            ("artist", "a"),
            ("domain", "d"),
            ("title", "a"),
            ("title", "b")
        ]
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
    );
}

#[test]
fn deletion_is_blocked_by_active_tokens_only() {
    let view = personal();
    assert_eq!(view.check_deletable(true), Err(ViewError::Conflict));
    assert_eq!(view.check_deletable(false), Ok(()));
}

#[test]
fn round_trip_through_the_golden_payload_shape() {
    let view = personal()
        .updated(
            ViewSpec::new("N", &["listen", "game"], &["app"], &["domain"]).unwrap(),
            None,
            true,
        )
        .unwrap()
        .with_rule("artist", "İNCİ")
        .unwrap();
    let again = View::from_value(&view.to_value()).unwrap();
    assert_eq!(again.id, view.id);
    assert_eq!(again.rules, view.rules);
    assert_eq!(again.to_value(), view.to_value());
    for builtin in [View::owner(), View::public_default()] {
        assert_eq!(
            View::from_value(&builtin.to_value()).unwrap().to_value(),
            builtin.to_value()
        );
    }
}

#[test]
fn loading_fails_closed() {
    let good = personal().with_rule("title", "x").unwrap().to_value();
    assert!(View::from_value(&good).is_ok());
    let mutate = |f: &dyn Fn(&mut Value)| {
        let mut value = good.clone();
        f(&mut value);
        View::from_value(&value)
    };
    // Missing/mistyped required keys: unusable view, never an open default.
    for key in [
        "id",
        "name",
        "event_types",
        "now_slots",
        "usage_kinds",
        "enabled",
        "rules",
    ] {
        assert_eq!(
            mutate(&|v| {
                v.as_object_mut().unwrap().remove(key);
            }),
            Err(ViewError::Invalid),
            "missing {key}"
        );
    }
    assert!(mutate(&|v| v["enabled"] = json!("yes")).is_err());
    assert!(mutate(&|v| v["show_device_names"] = json!(1)).is_err());
    assert!(mutate(&|v| v["rules"] = json!("none")).is_err());
    assert!(mutate(&|v| v["event_types"] = json!("listen")).is_err());
    // An unknown rule field must not be dropped (that would reveal what it hides).
    assert!(mutate(&|v| v["rules"] = json!([{"field": "album", "value": "x"}])).is_err());
    assert!(mutate(&|v| v["rules"] = json!([{"field": "title"}])).is_err());
    assert!(mutate(&|v| v["rules"] = json!([5])).is_err());
    assert!(View::from_value(&json!(null)).is_err() && View::from_value(&json!([])).is_err());
    // Optional keys default to the restrictive value.
    let sparse = mutate(&|v| {
        let map = v.as_object_mut().unwrap();
        map.remove("builtin");
        map.remove("show_device_names");
    })
    .unwrap();
    assert!(!sparse.builtin && !sparse.show_device_names);
    // Unknown allow-list entries grant nothing.
    let widened = mutate(&|v| v["event_types"] = json!(["listen", "podcast", 7, null])).unwrap();
    assert_eq!(widened.event_types.len(), 1);
    assert!(widened.event_types.contains(&EventType::Listen));
    assert!(mutate(&|v| v["usage_kinds"] = json!(["game"]))
        .unwrap()
        .usage_kinds
        .is_empty());
    let _ = UsageKind::App;
}

#[test]
fn stored_rule_keys_are_not_renormalised_on_load() {
    // A key written by Python is trusted as stored (re-normalising would break
    // keys that are not fixed points of normalize()).
    let mut value = personal().to_value();
    value["rules"] = json!([{"field": "title", "value": "KEEP AS STORED"}]);
    let view = View::from_value(&value).unwrap();
    assert_eq!(view.rules.iter().next().unwrap().key, "KEEP AS STORED");
}
