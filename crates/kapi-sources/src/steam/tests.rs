use super::*;

#[test]
fn achievement_entries_fall_back_on_missing_null_or_blank_name() {
    let now = Utc::from_unix_seconds(1_700_000_000).unwrap();
    let make = |name: Option<Value>| {
        let mut item = json!({"apiname": "ACH_ONE", "achieved": 1, "unlocktime": 1_699_999_000});
        if let Some(value) = name {
            item["name"] = value;
        }
        json!({
            "playerstats": {
                "success": true,
                "achievements": [item],
            }
        })
    };
    for name in [
        None,
        Some(Value::Null),
        Some(json!("")),
        Some(json!("   ")),
        Some(json!("First Win")),
    ] {
        let body = make(name);
        let entries = Steam::achievement_entries(&body, 440, now, "acct");
        assert!(matches!(entries, Ok(items) if items.len() == 1));
    }
    assert!(matches!(
        Steam::achievement_entries(&make(Some(json!(123))), 440, now, "acct"),
        Err(Fail::Bad)
    ));
}
