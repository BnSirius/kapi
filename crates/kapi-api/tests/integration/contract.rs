//! P.1 API contract equality: `spec/openapi/kapi.json` (hand-maintained OpenAPI 3.1) must
//! describe exactly the router (`app::route_inventory`), carry the same body limits as the
//! request boundary, be internally consistent, and its schemas must accept real responses of
//! representative endpoints (a small hand-written JSON Schema subset validator; no new crate).
//! Adding a route without updating `kapi.json` fails here. Synthetic vault only.
use crate::common;
use common::contract::*;
use common::*;
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn concrete(template: &str) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let end = rest[start..].find('}').expect("closing brace") + start;
        out.push('x');
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

fn path_params(template: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let end = rest[start..].find('}').expect("closing brace") + start;
        out.insert(rest[start + 1..end].to_owned());
        rest = &rest[end + 1..];
    }
    out
}

#[test]
fn every_route_is_documented_and_every_operation_is_routed() {
    let doc = load();
    let documented: BTreeSet<(String, String)> = operations(&doc).into_keys().collect();
    let routed: BTreeSet<(String, String)> = kapi_api::app::route_inventory()
        .into_iter()
        .map(|(method, path)| (method.to_owned(), path))
        .collect();
    let missing: Vec<String> = routed
        .difference(&documented)
        .map(|(m, p)| format!("{m} {p}"))
        .collect();
    let extra: Vec<String> = documented
        .difference(&routed)
        .map(|(m, p)| format!("{m} {p}"))
        .collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "router vs kapi.json\n  routed but not in kapi.json: {missing:#?}\n  in kapi.json but not routed: {extra:#?}"
    );
}

#[test]
fn body_limits_match_the_request_boundary() {
    let doc = load();
    let mut wrong = Vec::new();
    for ((method, template), operation) in operations(&doc) {
        let documented = operation.get("x-kapi-body-limit").map(|v| {
            v.as_u64()
                .unwrap_or_else(|| panic!("{method} {template}: x-kapi-body-limit not an integer"))
                as usize
        });
        let actual = kapi_api::app::route_body_limit(&method, &concrete(&template));
        if documented != actual {
            wrong.push(format!(
                "{method} {template}: kapi.json {documented:?}, app.rs {actual:?}"
            ));
        }
        if documented.is_some() != operation.get("requestBody").is_some() {
            wrong.push(format!(
                "{method} {template}: x-kapi-body-limit and requestBody disagree"
            ));
        }
    }
    assert!(wrong.is_empty(), "body limits differ:\n{wrong:#?}");
}

#[test]
fn document_is_self_consistent() {
    let doc = load();
    assert_eq!(doc["openapi"], "3.1.0");
    let mut refs = Vec::new();
    collect_refs(&doc, &mut refs);
    let unresolved: Vec<&String> = refs.iter().filter(|r| resolve(&doc, r).is_none()).collect();
    assert!(unresolved.is_empty(), "unresolved $ref: {unresolved:#?}");

    let mut ids = BTreeSet::new();
    let mut problems = Vec::new();
    for ((method, template), operation) in operations(&doc) {
        let label = format!("{method} {template}");
        match operation["operationId"].as_str() {
            Some(id) if ids.insert(id.to_owned()) => {}
            other => problems.push(format!(
                "{label}: operationId {other:?} missing or duplicate"
            )),
        }
        if operation["summary"].as_str().is_none_or(str::is_empty) {
            problems.push(format!("{label}: no summary"));
        }
        if operation.get("x-kapi-auth").is_none() || operation.get("security").is_none() {
            problems.push(format!("{label}: no x-kapi-auth/security"));
        }
        let declared: BTreeSet<String> = operation
            .get("parameters")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter(|p| p["in"] == "path")
                    .map(|p| p["name"].as_str().unwrap().to_owned())
                    .collect()
            })
            .unwrap_or_default();
        if declared != path_params(&template) {
            problems.push(format!(
                "{label}: path parameters {declared:?} != template {:?}",
                path_params(&template)
            ));
        }
        let responses = operation["responses"].as_object().expect("responses");
        if !responses
            .keys()
            .any(|code| code.starts_with('2') || code == "302" || code == "303")
        {
            problems.push(format!("{label}: no success response"));
        }
        for code in responses.keys() {
            if !code.parse::<u16>().is_ok_and(|c| (200..600).contains(&c)) {
                problems.push(format!("{label}: bad status key {code}"));
            }
        }
        if operation.get("requestBody").is_some() && !responses.contains_key("400") {
            problems.push(format!("{label}: has a body but no 400"));
        }
        if operation.get("x-kapi-body-limit").is_some() && !responses.contains_key("413") {
            problems.push(format!("{label}: has a body limit but no 413"));
        }
    }
    assert!(problems.is_empty(), "contract problems:\n{problems:#?}");
}

// ---- a small JSON Schema subset validator ------------------------------------------------

#[test]
fn validator_rejects_what_it_should() {
    let doc = json!({"components": {"schemas": {}}});
    let schema = json!({
        "type": "object", "required": ["a"], "additionalProperties": false,
        "properties": {"a": {"type": "integer", "minimum": 1}, "b": {"type": ["string", "null"]}}
    });
    let run = |value: Value| {
        let mut errors = Vec::new();
        validate(&doc, &schema, &value, "$", &mut errors);
        errors.len()
    };
    assert_eq!(run(json!({"a": 1, "b": null})), 0);
    assert_eq!(run(json!({"b": "x"})), 1); // missing a
    assert_eq!(run(json!({"a": "1"})), 1); // wrong type
    assert_eq!(run(json!({"a": 0})), 1); // minimum
    assert_eq!(run(json!({"a": 1, "c": 2})), 1); // undocumented field
    assert!(pattern_ok(
        r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{6})?Z$",
        "2026-11-15T12:30:00Z"
    ));
    assert!(pattern_ok(
        r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{6})?Z$",
        "2026-11-15T12:30:00.000500Z"
    ));
    assert!(!pattern_ok(
        r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{6})?Z$",
        "2026-11-15T12:30:00.5Z"
    ));
    assert!(!pattern_ok(
        r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{6}Z$",
        "2026-11-15T12:30:00Z"
    ));
    assert!(pattern_ok(
        r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{6})?\+00:00$",
        "2026-11-15T12:30:00+00:00"
    ));
}

// ---- live responses of representative endpoints ------------------------------------------

async fn get(world: &World, path: &str, auth: &str) -> Reply {
    world
        .send("GET", path, &[("authorization", auth)], None)
        .await
}

/// Follows a `202 {job_id}` through `GET /v1/summary/jobs/{id}` until the result arrives.
async fn finish(
    world: &World,
    contract: &Contract,
    mut reply: Reply,
    template: &str,
    auth: &str,
) -> Reply {
    contract.check("GET", template, &reply);
    for _ in 0..40 {
        if reply.status != 202 {
            return reply;
        }
        let id = reply.json()["job_id"].as_str().expect("job_id").to_owned();
        reply = get(world, &format!("/v1/summary/jobs/{id}"), auth).await;
        contract.check("GET", "/v1/summary/jobs/{id}", &reply);
    }
    panic!("job did not finish");
}

#[tokio::test(flavor = "multi_thread")]
async fn representative_responses_satisfy_their_schemas() {
    let contract = Contract { doc: load() };
    let world = World::new();

    // locked: health, status (503), unknown path
    let reply = world.send("GET", "/health", &[], None).await;
    contract.check("GET", "/health", &reply);
    let reply = world.send("GET", "/v1/status", &[], None).await;
    assert_eq!(reply.status, 503);
    contract.check("GET", "/v1/status", &reply);
    let reply = world.send("GET", "/v1/panel/session", &[], None).await;
    contract.check("GET", "/v1/panel/session", &reply);
    let reply = world.send("GET", "/v1/app/session", &[], None).await;
    contract.check("GET", "/v1/app/session", &reply);

    world.unlock().await;
    let tokens = world.tokens();
    world.seed();
    // A filled productivity snapshot (a parent and its subtask with a project, two days of work), so
    // `/v1/productivity` and `/worklog` are checked with data, not only empty.
    let task =
        |id: &str, title: &str, project: Option<(&str, &str)>, parent: Option<(&str, &str)>| {
            json!({
                "task_id": id, "title": title,
                "project_id": project.map(|p| p.0), "project_title": project.map(|p| p.1),
                "parent_id": parent.map(|p| p.0), "parent_title": parent.map(|p| p.1),
                "is_parent": false, "is_done": false, "is_current": id == "t2",
                "due_day": "2026-11-20", "time_estimate_ms": 3_600_000,
            })
        };
    let work = |t: &Value, day: &str, ms: i64| {
        json!({
            "task_id": t["task_id"], "title": t["title"], "project_id": t["project_id"],
            "project_title": t["project_title"], "parent_title": t["parent_title"], "day": day,
            "spent_ms": ms, "timezone": "UTC", "day_start_hour": 0,
        })
    };
    let mut parent = task("t1", "Birinci görev", Some(("p1", "Proje")), None);
    parent["is_parent"] = json!(true);
    let (t1, t2) = (
        parent,
        task(
            "t2",
            "İkinci görev",
            Some(("p1", "Proje")),
            Some(("t1", "Birinci görev")),
        ),
    );
    world
        .live()
        .ingest
        .replace_productivity(
            &[t1.clone(), t2.clone()],
            &[
                work(&t2, "2026-11-14", 1_800_000),
                work(&t2, "2026-11-15", 900_000),
            ],
        )
        .unwrap();
    let (admin, read, control) = (
        tokens.admin.as_str(),
        tokens.read.as_str(),
        tokens.control.as_str(),
    );

    // 401 / 403 error bodies
    let reply = world.send("GET", "/v1/now", &[], None).await;
    assert_eq!(reply.status, 401);
    contract.check("GET", "/v1/now", &reply);
    let reply = get(&world, "/v1/now", control).await;
    assert_eq!(reply.status, 403);
    contract.check("GET", "/v1/now", &reply);

    // status, now, timeline, usage, overview
    for (template, path) in [
        ("/v1/status", "/v1/status"),
        ("/v1/now", "/v1/now"),
        ("/v1/timeline", "/v1/timeline"),
        ("/v1/timeline", "/v1/timeline?limit=1&type=listen,watch"),
        ("/v1/usage", "/v1/usage"),
        ("/v1/usage", "/v1/usage?group=hour"),
        ("/v1/usage", "/v1/usage?kind=app&limit=5"),
        ("/v1/panel/overview", "/v1/panel/overview"),
        ("/v1/productivity", "/v1/productivity"),
        (
            "/v1/productivity/worklog",
            "/v1/productivity/worklog?start=2026-11-01&end=2026-12-01",
        ),
    ] {
        let reply = get(&world, path, read).await;
        assert_eq!(
            reply.status,
            200,
            "{path}: {}",
            String::from_utf8_lossy(&reply.body)
        );
        contract.check("GET", template, &reply);
    }
    let reply = get(&world, "/v1/status", control).await;
    contract.check("GET", "/v1/status", &reply);
    let reply = get(&world, "/v1/timeline?limit=0", read).await;
    assert_eq!(reply.status, 400);
    contract.check("GET", "/v1/timeline", &reply);
    let reply = get(&world, "/v1/timeline", &tokens.private).await;
    contract.check("GET", "/v1/timeline", &reply);
    let reply = get(&world, "/v1/status", &tokens.private).await;
    contract.check("GET", "/v1/status", &reply);

    // public view: disabled by default -> 404
    let reply = world.send("GET", "/public/now", &[], None).await;
    assert_eq!(reply.status, 404);
    contract.check("GET", "/public/now", &reply);

    // admin reads
    for (template, path) in [
        ("/v1/tokens", "/v1/tokens"),
        ("/v1/rules", "/v1/rules"),
        ("/v1/views", "/v1/views"),
        ("/v1/views/{id}", "/v1/views/owner"),
        ("/v1/device", "/v1/device"),
        ("/v1/media/config", "/v1/media/config"),
        ("/v1/sources", "/v1/sources"),
        ("/v1/sync/status", "/v1/sync/status"),
        ("/v1/vds", "/v1/vds"),
    ] {
        let reply = get(&world, path, admin).await;
        assert_eq!(
            reply.status,
            200,
            "{path}: {}",
            String::from_utf8_lossy(&reply.body)
        );
        contract.check("GET", template, &reply);
    }
    let reply = get(&world, "/v1/views/missing", admin).await;
    assert_eq!(reply.status, 404);
    contract.check("GET", "/v1/views/{id}", &reply);
    let reply = get(&world, "/v1/sources/lastfm", admin).await;
    assert_eq!(reply.status, 404); // no runner in the synthetic world
    contract.check("GET", "/v1/sources/{name}", &reply);
    let reply = get(&world, "/v1/handoff-missing", admin).await;
    assert_eq!(reply.status, 404);

    // writes: token, rule, view, view rule, device, media config
    let body = json!({"name": "contract-token", "scopes": ["read"]});
    contract.check_request("POST", "/v1/tokens", &body);
    let reply = world
        .send(
            "POST",
            "/v1/tokens",
            &[("authorization", admin)],
            Some(body),
        )
        .await;
    assert_eq!(reply.status, 201);
    contract.check("POST", "/v1/tokens", &reply);
    let created = reply.json()["id"].as_str().unwrap().to_owned();
    let reply = world
        .send(
            "DELETE",
            &format!("/v1/tokens/{created}"),
            &[("authorization", admin)],
            None,
        )
        .await;
    assert_eq!(reply.status, 204);
    contract.check("DELETE", "/v1/tokens/{id}", &reply);
    let reply = world
        .send(
            "DELETE",
            "/v1/tokens/nope",
            &[("authorization", admin)],
            None,
        )
        .await;
    assert_eq!(reply.status, 404);
    contract.check("DELETE", "/v1/tokens/{id}", &reply);

    let body = json!({"field": "artist", "value": "Gizli Sanatçı"});
    contract.check_request("POST", "/v1/rules", &body);
    let reply = world
        .send(
            "POST",
            "/v1/rules",
            &[("authorization", admin)],
            Some(body.clone()),
        )
        .await;
    assert_eq!(reply.status, 201);
    contract.check("POST", "/v1/rules", &reply);
    let reply = get(&world, "/v1/rules", admin).await;
    contract.check("GET", "/v1/rules", &reply);
    let reply = world
        .send(
            "DELETE",
            "/v1/rules",
            &[("authorization", admin)],
            Some(body),
        )
        .await;
    assert_eq!(reply.status, 204);
    contract.check("DELETE", "/v1/rules", &reply);

    let body =
        json!({"name": "Sözleşme görünümü", "event_types": ["listen"], "usage_kinds": ["app"]});
    contract.check_request("POST", "/v1/views", &body);
    let reply = world
        .send("POST", "/v1/views", &[("authorization", admin)], Some(body))
        .await;
    assert_eq!(reply.status, 201);
    contract.check("POST", "/v1/views", &reply);
    let view = reply.json()["id"].as_str().unwrap().to_owned();
    let body = json!({"field": "artist", "value": "X"});
    contract.check_request("POST", "/v1/views/{id}/rules", &body);
    let reply = world
        .send(
            "POST",
            &format!("/v1/views/{view}/rules"),
            &[("authorization", admin)],
            Some(body),
        )
        .await;
    assert_eq!(reply.status, 201);
    contract.check("POST", "/v1/views/{id}/rules", &reply);
    let body = json!({"name": "Yeni ad", "event_types": [], "now_slots": ["app"], "usage_kinds": [], "enabled": null});
    contract.check_request("PUT", "/v1/views/{id}", &body);
    let reply = world
        .send(
            "PUT",
            &format!("/v1/views/{view}"),
            &[("authorization", admin)],
            Some(body),
        )
        .await;
    assert_eq!(reply.status, 200);
    contract.check("PUT", "/v1/views/{id}", &reply);
    let reply = world
        .send(
            "PUT",
            "/v1/views/owner",
            &[("authorization", admin)],
            Some(json!({"name": "o", "event_types": [], "now_slots": [], "usage_kinds": []})),
        )
        .await;
    assert_eq!(reply.status, 409);
    contract.check("PUT", "/v1/views/{id}", &reply);

    let body = json!({"name": "Sözleşme cihazı"});
    contract.check_request("PUT", "/v1/device", &body);
    let reply = world
        .send("PUT", "/v1/device", &[("authorization", admin)], Some(body))
        .await;
    assert_eq!(reply.status, 200);
    contract.check("PUT", "/v1/device", &reply);

    let body = json!({"tmdb_enabled": false, "music_enabled": false, "user_agent": ""});
    contract.check_request("PUT", "/v1/media/config", &body);
    let reply = world
        .send(
            "PUT",
            "/v1/media/config",
            &[("authorization", admin)],
            Some(body),
        )
        .await;
    assert_eq!(reply.status, 200);
    contract.check("PUT", "/v1/media/config", &reply);
    let reply = world
        .send(
            "POST",
            "/v1/media/tmdb/test",
            &[("authorization", admin)],
            Some(json!({})),
        )
        .await;
    assert_eq!(reply.status, 409); // no token
    contract.check("POST", "/v1/media/tmdb/test", &reply);

    // jobs: summary and statistics
    let reply = get(&world, "/v1/summary?year=2026&month=11", read).await;
    let done = finish(&world, &contract, reply, "/v1/summary", read).await;
    assert_eq!(done.status, 200);
    let reply = get(&world, "/v1/summary?year=2026", read).await;
    let done = finish(&world, &contract, reply, "/v1/summary", read).await;
    assert_eq!(done.status, 200);
    let reply = get(&world, "/v1/summary", read).await;
    assert_eq!(reply.status, 400);
    contract.check("GET", "/v1/summary", &reply);
    for (template, path) in [
        ("/v1/stats/summary", "/v1/stats/summary?period=2026-11"),
        (
            "/v1/stats/summary",
            "/v1/stats/summary?period=2026-W46&compare=false",
        ),
        ("/v1/stats/summary", "/v1/stats/summary?period=2026-11-15"),
        (
            "/v1/stats/detail/{section}",
            "/v1/stats/detail/music?period=2026-11",
        ),
        (
            "/v1/stats/detail/{section}",
            "/v1/stats/detail/usage?period=2026",
        ),
        (
            "/v1/stats/detail/{section}",
            "/v1/stats/detail/work?period=2026-11",
        ),
        ("/v1/stats/series", "/v1/stats/series?period=2026-11"),
        (
            "/v1/stats/series",
            "/v1/stats/series?start=2026-11-01&end=2026-11-08&bucket=day",
        ),
        ("/v1/stats/top", "/v1/stats/top?kind=artists&period=all"),
        ("/v1/stats/top", "/v1/stats/top?kind=apps&period=2026-11"),
    ] {
        let reply = get(&world, path, read).await;
        let done = finish(&world, &contract, reply, template, read).await;
        assert_eq!(
            done.status,
            200,
            "{path}: {}",
            String::from_utf8_lossy(&done.body)
        );
    }
    let reply = get(&world, "/v1/stats/detail/nope?period=2026", read).await;
    assert_eq!(reply.status, 404);
    contract.check("GET", "/v1/stats/detail/{section}", &reply);
    let reply = get(&world, "/v1/stats/summary?period=2026&bogus=1", read).await;
    assert_eq!(reply.status, 400);
    contract.check("GET", "/v1/stats/summary", &reply);

    // discovery without TMDB
    let reply = get(&world, "/v1/discover/continue", read).await;
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    contract.check("GET", "/v1/discover/continue", &reply);
    let reply = get(&world, "/v1/discover/calendar", read).await;
    assert_eq!(reply.status, 409);
    contract.check("GET", "/v1/discover/calendar", &reply);
    let reply = get(&world, "/v1/titles/show/1", read).await;
    assert_eq!(reply.status, 404);
    contract.check("GET", "/v1/titles/{kind}/{tmdb_id}", &reply);

    // image proxy / media of an event without a reference
    let reply = get(&world, "/v1/image/events/event-000001", read).await;
    assert_eq!(reply.status, 404);
    contract.check("GET", "/v1/image/events/{event_id}", &reply);

    // ListenBrainz error shape and validate-token
    let reply = world
        .send("GET", "/apis/listenbrainz/1/validate-token", &[], None)
        .await;
    assert_eq!(reply.status, 400);
    contract.check("GET", "/apis/listenbrainz/1/validate-token", &reply);
    let reply = get(&world, "/apis/listenbrainz/1/validate-token", admin).await;
    assert_eq!(reply.status, 200);
    contract.check("GET", "/apis/listenbrainz/1/validate-token", &reply);
    assert_eq!(reply.json()["valid"], false);
    let reply = world
        .send(
            "POST",
            "/apis/listenbrainz/1/submit-listens",
            &[],
            Some(json!({})),
        )
        .await;
    assert_eq!(reply.status, 401);
    contract.check("POST", "/apis/listenbrainz/1/submit-listens", &reply);

    // sync / account validation errors keep the `{detail, code}` shape
    let reply = world
        .send(
            "POST",
            "/v1/sync/enable",
            &[("authorization", admin)],
            Some(json!({"folder": "/nonexistent-relative"})),
        )
        .await;
    contract.check("POST", "/v1/sync/enable", &reply);
    let reply = world
        .send(
            "POST",
            "/v1/sync/invite",
            &[("authorization", admin)],
            Some(json!({})),
        )
        .await;
    assert_eq!(reply.status, 409);
    contract.check("POST", "/v1/sync/invite", &reply);
    let reply = world
        .send(
            "POST",
            "/v1/account/password",
            &[("authorization", admin)],
            Some(json!({"current": "a", "new": "short"})),
        )
        .await;
    assert_eq!(reply.status, 400);
    contract.check("POST", "/v1/account/password", &reply);

    // SSE: the hello frame carries `{now, status}` as documented
    let (_stream, hello) = open_stream(&world, &[("authorization", read)]).await;
    let data = hello
        .strip_prefix("event: hello\ndata: ")
        .and_then(|rest| rest.strip_suffix("\n\n"))
        .expect("hello frame");
    let frame: Value = serde_json::from_str(data).expect("hello data is JSON");
    let operations = operations(&contract.doc);
    let stream = operations[&("GET".to_owned(), "/v1/stream".to_owned())];
    let limited = stream["responses"].get("429").expect("stream 429 response");
    let limited = match limited.get("$ref").and_then(Value::as_str) {
        Some(reference) => {
            resolve(&contract.doc, reference).expect("stream 429 response reference")
        }
        None => limited,
    };
    assert!(limited["headers"].as_object().is_none_or(|headers| {
        !headers
            .keys()
            .any(|name| name.eq_ignore_ascii_case("retry-after"))
    }));
    let schema = &stream["responses"]["200"]["x-kapi-sse-events"]["hello"];
    let mut errors = Vec::new();
    validate(&contract.doc, schema, &frame, "$", &mut errors);
    assert!(
        errors.is_empty(),
        "hello frame violates its schema: {errors:#?}\n{frame}"
    );

    // pause / resume / lock
    let reply = world
        .send(
            "POST",
            "/v1/pause",
            &[("authorization", control)],
            Some(json!({"minutes": 5})),
        )
        .await;
    assert_eq!(reply.status, 204);
    contract.check("POST", "/v1/pause", &reply);
    let reply = world
        .send(
            "POST",
            "/v1/pause",
            &[("authorization", control)],
            Some(json!({"minutes": 0})),
        )
        .await;
    assert_eq!(reply.status, 400);
    contract.check("POST", "/v1/pause", &reply);
    let reply = get(&world, "/v1/status", control).await;
    contract.check("GET", "/v1/status", &reply);
    assert_eq!(reply.json()["kapi"]["paused"], true);
    let reply = world
        .send("POST", "/v1/resume", &[("authorization", control)], None)
        .await;
    assert_eq!(reply.status, 204);
    contract.check("POST", "/v1/resume", &reply);
    let reply = world
        .send("POST", "/v1/identity", &[], Some(json!({"nonce": "short"})))
        .await;
    assert_eq!(reply.status, 400);
    contract.check("POST", "/v1/identity", &reply);
    let reply = world
        .send("POST", "/v1/lock", &[("authorization", control)], None)
        .await;
    assert_eq!(reply.status, 204);
    contract.check("POST", "/v1/lock", &reply);
}

#[tokio::test(flavor = "multi_thread")]
async fn panel_and_app_pages_are_documented_with_their_content_types() {
    let contract = Contract { doc: load() };
    let world = World::new();
    for (path, template) in [("/panel", "/panel"), ("/panel/", "/panel/")] {
        let reply = world.send("GET", path, &[], None).await;
        assert_eq!(reply.status, 200);
        assert!(reply
            .header("content-type")
            .unwrap()
            .starts_with("text/html"));
        let operations = operations(&contract.doc);
        let operation = operations[&("GET".to_owned(), template.to_owned())];
        assert!(operation["responses"]["200"]["content"]["text/html"].is_object());
    }
    // an unauthenticated /app page redirects to the login page (documented 302)
    let reply = world.send("GET", "/app/ozet", &[], None).await;
    assert_eq!(reply.status, 302);
    let operations = operations(&contract.doc);
    assert!(
        operations[&("GET".to_owned(), "/app/{path}".to_owned())]["responses"]["302"].is_object()
    );
}
