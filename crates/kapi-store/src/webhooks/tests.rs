use super::*;
use crate::changes::append_change_in;
use crate::{Database, Error, KdfParams, Vault};
use kapi_model::is_global_ip;
use std::net::IpAddr;
use std::sync::Arc;

fn test_db() -> (tempfile::TempDir, Arc<Database>) {
    let dir = tempfile::tempdir().unwrap();
    let (vault, _) = Vault::create(
        dir.path(),
        "synthetic-webhook-pass",
        KdfParams {
            opslimit: 1,
            memlimit: 8192,
        },
    )
    .unwrap();
    let db = Arc::new(
        Database::open_with(vault, dir.path().join("kapi.db"), &|| {
            Ok("00000000-0000-4000-8000-000000000001".into())
        })
        .unwrap(),
    );
    (dir, db)
}

#[test]
fn transition_targets_are_never_eligible_for_webhooks() {
    for address in [
        "64:ff9b::7f00:1",
        "::7f00:1",
        "2002:7f00:1::",
        "64:ff9b:1::1",
    ] {
        assert!(!is_global_ip(address.parse().unwrap()));
        for local in [false, true] {
            assert!(validate_webhook_url(&format!("https://[{address}]/"), local).is_err());
        }
    }
    assert!(validate_webhook_url("http://[::1]/", true).is_ok());
}

#[test]
fn create_initializes_cursor_to_latest_seq_and_delete_cleans_state() {
    let (_dir, db) = test_db();

    // Append two historical changes before creating the webhook.
    let seq2 = db
        .transaction(|c| {
            append_change_in(c, "event.created", "ev-1", Some("listen"))?;
            append_change_in(c, "event.created", "ev-2", Some("listen"))
        })
        .unwrap();
    assert_eq!(seq2, 2);

    let created = create_webhook(
        &db,
        "hook-a",
        "https://example.com/hook",
        &["event.created".to_owned()],
        false,
        true,
    )
    .unwrap();

    let state = load_delivery_state(&db, &created.webhook.id)
        .unwrap()
        .expect("delivery state initialized on create");
    assert_eq!(
        state,
        WebhookDeliveryState {
            last_seq: 2,
            failures: 0,
            next_retry_at: 0,
        }
    );

    assert!(delete_webhook(&db, &created.webhook.id).unwrap());
    assert!(load_delivery_state(&db, &created.webhook.id)
        .unwrap()
        .is_none());

    // Saving state for a deleted webhook must be a no-op and not resurrect the entry.
    let saved = save_delivery_state(&db, &created.webhook.id, &state).unwrap();
    assert!(!saved);
    assert!(load_delivery_state(&db, &created.webhook.id)
        .unwrap()
        .is_none());
}

#[test]
fn list_enabled_webhooks_skips_disabled_and_redacts_secret_in_debug() {
    let (_dir, db) = test_db();
    let enabled = create_webhook(
        &db,
        "enabled-hook",
        "https://example.com/enabled",
        &["event.created".to_owned()],
        false,
        true,
    )
    .unwrap();
    let _disabled = create_webhook(
        &db,
        "disabled-hook",
        "https://example.com/disabled",
        &["event.created".to_owned()],
        false,
        false,
    )
    .unwrap();

    let targets = list_enabled_webhooks(&db).unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].id, enabled.webhook.id);
    assert_eq!(targets[0].secret_hex.as_str(), enabled.secret.as_str());

    let created_dbg = format!("{:?}", enabled);
    assert!(created_dbg.contains("<redacted>"));
    assert!(!created_dbg.contains(&enabled.secret));
    assert!(!created_dbg.contains("https://example.com/enabled"));

    let dbg = format!("{:?}", targets[0]);
    assert!(dbg.contains("<redacted>"));
    assert!(!dbg.contains(&enabled.secret));
    assert!(!dbg.contains("https://example.com/enabled"));
}

#[test]
fn reenabling_webhook_skips_disabled_period_events_and_invalidates_old_generation() {
    let (_dir, db) = test_db();
    let created = create_webhook(
        &db,
        "toggle-hook",
        "https://example.com/toggle",
        &["event.created".to_owned()],
        false,
        true,
    )
    .unwrap();
    let old_gen = created.webhook.updated_at;

    assert!(set_webhook_enabled(&db, &created.webhook.id, false).unwrap());
    // Disabled hook rejects stale active-state writes.
    assert!(!save_delivery_state_if_active(
        &db,
        &created.webhook.id,
        old_gen,
        &WebhookDeliveryState {
            last_seq: 1,
            failures: 0,
            next_retry_at: 0,
        }
    )
    .unwrap());

    // Accumulate events while disabled.
    let seq2 = db
        .transaction(|c| {
            append_change_in(c, "event.created", "disabled-1", Some("listen"))?;
            append_change_in(c, "event.created", "disabled-2", Some("listen"))
        })
        .unwrap();
    assert_eq!(seq2, 2);

    // Re-enabling advances cursor past disabled-period events and bumps generation.
    assert!(set_webhook_enabled(&db, &created.webhook.id, true).unwrap());
    let state = load_delivery_state(&db, &created.webhook.id)
        .unwrap()
        .unwrap();
    assert_eq!(state.last_seq, 2);
    assert_eq!(state.failures, 0);
    assert_eq!(state.next_retry_at, 0);

    let targets = list_enabled_webhooks(&db).unwrap();
    assert_eq!(targets.len(), 1);
    assert!(targets[0].updated_at > old_gen);
    // Old generation cannot rewind cursor.
    assert!(!save_delivery_state_if_active(
        &db,
        &created.webhook.id,
        old_gen,
        &WebhookDeliveryState {
            last_seq: 1,
            failures: 0,
            next_retry_at: 0,
        }
    )
    .unwrap());
    assert_eq!(
        load_delivery_state(&db, &created.webhook.id)
            .unwrap()
            .unwrap()
            .last_seq,
        2
    );
}

#[test]
fn shared_ip_policy_rejects_cgnat_teredo_and_cloud_metadata() {
    // Teredo (2001::/32) and cloud metadata are unconditionally forbidden.
    for forbidden in [
        "2001::1",
        "2001:0:4136:e378:8000:63bf:3fff:fdd2",
        "100.100.100.200",
        "::ffff:100.100.100.200",
        "fd00:ec2::254",
        "192.0.0.192",
        "169.254.169.254",
        "fe80::1",
    ] {
        let ip: IpAddr = forbidden.parse().unwrap();
        assert!(is_always_forbidden_ip(ip), "must forbid {forbidden}");
        for policy in [
            WebhookTargetPolicy::GlobalHttps,
            WebhookTargetPolicy::LocalHttps,
            WebhookTargetPolicy::LocalHttp,
        ] {
            assert!(
                !is_webhook_ip_allowed(ip, policy),
                "{policy:?} must reject {forbidden}"
            );
        }
        let host = match ip {
            IpAddr::V4(_) => forbidden.to_owned(),
            IpAddr::V6(_) => format!("[{forbidden}]"),
        };
        for allow_local in [false, true] {
            assert!(validate_webhook_url(&format!("https://{host}/hook"), allow_local).is_err());
            assert!(validate_webhook_url(&format!("http://{host}/hook"), allow_local).is_err());
        }
    }

    // CGNAT (100.64.0.0/10) must be rejected for LocalHttp and GlobalHttps both via policy
    // and validate_webhook_url.
    let cgnat: IpAddr = "100.64.0.1".parse().unwrap();
    assert!(!is_webhook_ip_allowed(
        cgnat,
        WebhookTargetPolicy::LocalHttp
    ));
    assert!(!is_webhook_ip_allowed(
        cgnat,
        WebhookTargetPolicy::GlobalHttps
    ));
    assert!(validate_webhook_url("http://100.64.0.1/hook", true).is_err());
    assert!(validate_webhook_url("https://100.64.0.1/hook", false).is_err());
    assert!(validate_webhook_url("http://[::ffff:100.64.0.1]/hook", true).is_err());

    // Loopback, RFC 1918, and non-metadata ULA remain allowed for LocalHttp.
    for local_ok in [
        "127.0.0.1",
        "10.0.0.5",
        "192.168.1.20",
        "::1",
        "fd12:3456::1",
    ] {
        let ip: IpAddr = local_ok.parse().unwrap();
        assert!(
            is_webhook_ip_allowed(ip, WebhookTargetPolicy::LocalHttp),
            "LocalHttp should allow {local_ok}"
        );
    }
}

#[test]
fn max_webhooks_cap_and_delivery_state_table_and_legacy_migration() {
    let (_dir, db) = test_db();

    // Create MAX_WEBHOOKS (64) webhooks; the 65th must fail with Error::Value.
    let mut first_id = String::new();
    for i in 0..MAX_WEBHOOKS {
        let created = create_webhook(
            &db,
            &format!("hook-{i}"),
            "https://example.com/hook",
            &["event.created".to_owned()],
            false,
            false,
        )
        .unwrap();
        if i == 0 {
            first_id = created.webhook.id.clone();
        }
        // KAPI-311: CreatedWebhook::fmt(Debug) must redact secret and URL.
        let dbg = format!("{created:?}");
        assert!(dbg.contains("<redacted>"));
        assert!(!dbg.contains(&created.secret));
        assert!(!dbg.contains("https://example.com/hook"));
    }

    let err = create_webhook(
        &db,
        "hook-overflow",
        "https://example.com/hook",
        &["event.created".to_owned()],
        false,
        false,
    )
    .unwrap_err();
    assert!(matches!(err, Error::Value(_)));

    // Delivery state is stored in `webhook_delivery_state`, never in `settings`.
    let st = WebhookDeliveryState {
        last_seq: 42,
        failures: 2,
        next_retry_at: 1_766_000_123,
    };
    assert!(save_delivery_state(&db, &first_id, &st).unwrap());
    assert_eq!(
        load_delivery_state(&db, &first_id).unwrap(),
        Some(st.clone())
    );
    assert!(db
        .read(|c| c.setting_json("webhooks.delivery_state"))
        .unwrap()
        .is_none());

    // Migration 35 SQL moves legacy JSON entries into `webhook_delivery_state` and drops the
    // legacy setting key.
    let mem = rusqlite::Connection::open_in_memory().unwrap();
    mem.execute_batch(
        "CREATE TABLE settings (key TEXT PRIMARY KEY NOT NULL, value_json TEXT NOT NULL);",
    )
    .unwrap();
    for sql in crate::schema::MIGRATIONS[32] {
        mem.execute_batch(sql).unwrap();
    }
    for sql in crate::schema::MIGRATIONS[33] {
        mem.execute_batch(sql).unwrap();
    }
    mem.execute(
        "INSERT INTO webhooks VALUES ('wh-leg','legacy','https://example.com/h','[\"event.created\"]','sec',1,1,1,0)",
        [],
    )
    .unwrap();
    mem.execute(
        "INSERT INTO settings VALUES ('webhooks.delivery_state', '{\"wh-leg\":{\"last_seq\":9,\"failures\":3,\"next_retry_at\":500},\"ghost\":{\"last_seq\":1}}')",
        [],
    )
    .unwrap();
    for sql in crate::schema::MIGRATIONS[34] {
        mem.execute_batch(sql).unwrap();
    }
    let migrated: (i64, i64, i64) = mem
        .query_row(
            "SELECT last_seq, failures, next_retry_at FROM webhook_delivery_state WHERE webhook_id = 'wh-leg'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(migrated, (9, 3, 500));
    let count: i64 = mem
        .query_row("SELECT COUNT(*) FROM webhook_delivery_state", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(count, 1);
    let setting_left: i64 = mem
        .query_row(
            "SELECT COUNT(*) FROM settings WHERE key = 'webhooks.delivery_state'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(setting_left, 0);
}
