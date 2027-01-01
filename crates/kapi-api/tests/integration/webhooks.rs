//! Integration tests for `/v1/webhooks` CRUD, authorization, validation, secret masking, and
//! HMAC signing. Synthetic vaults only.
use crate::common;
use common::contract::{load, Contract};
use common::*;
use kapi_crypto::local_identity::hmac_sha256;
use kapi_store::webhooks;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn webhooks_auth_one_time_secret_validation_signing_and_delete() {
    let contract = Contract { doc: load() };
    let world = World::new();
    world.unlock().await;
    let tokens = world.tokens();
    let admin = tokens.admin.as_str();
    let read = tokens.read.as_str();

    // 401 without auth, 403/404 with read-only token
    assert_eq!(
        world.send("GET", "/v1/webhooks", &[], None).await.status,
        401
    );
    assert_eq!(
        world
            .send("POST", "/v1/webhooks", &[], Some(json!({})))
            .await
            .status,
        401
    );
    assert_eq!(
        world
            .send("GET", "/v1/webhooks", &[("Authorization", read)], None)
            .await
            .status,
        403
    );
    assert_eq!(
        world
            .send(
                "POST",
                "/v1/webhooks",
                &[("Authorization", read)],
                Some(json!({"name": "h", "url": "https://example.com/hook", "events": ["event.created"]})),
            )
            .await
            .status,
        403
    );
    assert_eq!(
        world
            .send(
                "DELETE",
                "/v1/webhooks/missing",
                &[("Authorization", read)],
                None
            )
            .await
            .status,
        403
    );

    // Reject public http://, userinfo, invalid event, port 0, metadata, and SSRF targets
    for bad in [
        json!({"name": "h1", "url": "http://example.com/hook", "events": ["event.created"]}),
        json!({"name": "h2", "url": "https://user:pass@example.com/hook", "events": ["event.created"]}),
        json!({"name": "h3", "url": "https://example.com/hook", "events": ["unknown.event"]}),
        json!({"name": "h4", "url": "http://127.0.0.1:9999/hook", "events": ["event.created"]}),
        json!({"name": "h5", "url": "https://169.254.169.254/hook", "events": ["event.created"]}),
        json!({"name": "h6", "url": "https://127.0.0.1/hook", "events": ["event.created"]}),
        json!({"name": "h7", "url": "https://[::ffff:169.254.169.254]/hook", "events": ["event.created"]}),
        json!({"name": "h8", "url": "https://example.com:0/hook", "events": ["event.created"]}),
        json!({"name": "h9", "url": "https://169.254.169.254/hook", "events": ["event.created"], "allow_local": true}),
        json!({"name": "h10", "url": "https://[::ffff:169.254.169.254]/hook", "events": ["event.created"], "allow_local": true}),
    ] {
        let r = world
            .send(
                "POST",
                "/v1/webhooks",
                &[("Authorization", admin)],
                Some(bad),
            )
            .await;
        assert_eq!(r.status, 400);
    }

    // Valid https:// webhook: disabled by default, secret returned once
    let created = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "primary",
                "url": "https://example.com/kapi-hook",
                "events": ["event.created", "review.updated"]
            })),
        )
        .await;
    assert_eq!(created.status, 201);
    contract.check("POST", "/v1/webhooks", &created);
    let cbody = created.json();
    let id = cbody["id"].as_str().unwrap().to_owned();
    let secret = cbody["secret"].as_str().unwrap().to_owned();
    assert_eq!(secret.len(), 64);
    assert_eq!(cbody["enabled"], false);

    // Local http:// allowed explicitly with allow_local: true
    let local_wh = world
        .send(
            "POST",
            "/v1/webhooks",
            &[("Authorization", admin)],
            Some(json!({
                "name": "local",
                "url": "http://127.0.0.1:8088/hook",
                "events": ["sync.completed"],
                "allow_local": true
            })),
        )
        .await;
    assert_eq!(local_wh.status, 201);

    // GET /v1/webhooks never leaks secret or secret_hex
    let listed = world
        .send("GET", "/v1/webhooks", &[("Authorization", admin)], None)
        .await;
    assert_eq!(listed.status, 200);
    contract.check("GET", "/v1/webhooks", &listed);
    let raw_list = serde_json::to_string(&listed.json()).unwrap();
    assert!(!raw_list.contains(&secret));
    assert!(!raw_list.contains("secret_hex"));
    assert!(!raw_list.contains("\"secret\""));

    // HMAC signature verification
    let ts = 1_766_000_000_i64;
    let payload = br#"{"type":"event.created","id":"e1"}"#;
    let sig = webhooks::sign_payload(&secret, ts, payload).unwrap();
    let mut msg = format!("{ts}.").into_bytes();
    msg.extend_from_slice(payload);
    let expected = format!(
        "sha256={}",
        hex::encode(hmac_sha256(&hex::decode(&secret).unwrap(), &msg))
    );
    assert_eq!(sig, expected);

    // DELETE existing -> 204, missing -> 404
    let del = world
        .send(
            "DELETE",
            &format!("/v1/webhooks/{id}"),
            &[("Authorization", admin)],
            None,
        )
        .await;
    assert_eq!(del.status, 204);
    let del_again = world
        .send(
            "DELETE",
            &format!("/v1/webhooks/{id}"),
            &[("Authorization", admin)],
            None,
        )
        .await;
    assert_eq!(del_again.status, 404);
}
