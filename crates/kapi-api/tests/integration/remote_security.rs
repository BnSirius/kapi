//! 6.5 remote panel security: trusted proxy, Secure cookies, Origin, headers, HSTS, connection
//! cap. Synthetic vault only; in-process requests and loopback sockets.
use crate::common;
use common::*;
use serde_json::json;

const PUBLIC: &str = "kapi.example.test";

fn proxied() -> World {
    World::with(Options {
        configure: Some(Box::new(|c| {
            c.network.allowed_hosts.insert(PUBLIC.to_owned());
            c.network
                .trusted_proxies
                .insert("127.0.0.1".parse().unwrap());
        })),
        ..Options::default()
    })
}

fn plain() -> World {
    World::with(Options {
        configure: Some(Box::new(|c| {
            c.network.allowed_hosts.insert(PUBLIC.to_owned());
        })),
        ..Options::default()
    })
}

fn cookies(reply: &Reply) -> Vec<String> {
    reply
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect()
}

async fn login(world: &World, headers: &[(&str, &str)]) -> Reply {
    world
        .send(
            "POST",
            "/v1/panel/login",
            headers,
            Some(json!({"password": PASSWORD})),
        )
        .await
}

const HTTPS: [(&str, &str); 2] = [("Host", PUBLIC), ("X-Forwarded-Proto", "https")];

#[tokio::test]
async fn secure_cookies_and_hsts_only_behind_a_trusted_https_proxy() {
    let world = proxied();
    world.unlock().await;
    let reply = login(&world, &HTTPS).await;
    assert_eq!(reply.status, 204);
    let jar = cookies(&reply);
    assert_eq!(jar.len(), 2);
    for cookie in &jar {
        assert!(cookie.contains("; Secure"), "{cookie}");
        assert!(cookie.contains("SameSite=strict"), "{cookie}");
    }
    assert!(jar[0].contains("HttpOnly"), "{}", jar[0]);
    assert_eq!(
        reply.header("strict-transport-security").as_deref(),
        Some("max-age=31536000")
    );
    // plain http (no X-Forwarded-Proto): no Secure, no HSTS
    let reply = login(&world, &[("Host", PUBLIC)]).await;
    assert!(cookies(&reply).iter().all(|c| !c.contains("Secure")));
    assert!(reply.header("strict-transport-security").is_none());
    // an untrusted peer: the header is ignored entirely
    let world = plain();
    world.unlock().await;
    let reply = login(&world, &HTTPS).await;
    assert_eq!(reply.status, 204);
    assert!(cookies(&reply).iter().all(|c| !c.contains("Secure")));
    assert!(reply.header("strict-transport-security").is_none());
}

#[tokio::test]
async fn host_prefixed_cookies_only_on_https() {
    let world = proxied();
    world.unlock().await;
    let reply = login(&world, &HTTPS).await;
    let jar = cookies(&reply);
    assert!(jar[0].starts_with("__Host-kapi_session="), "{}", jar[0]);
    assert!(jar[1].starts_with("__Host-kapi_csrf="), "{}", jar[1]);
    for cookie in &jar {
        assert!(
            cookie.contains("; Secure") && cookie.contains("Path=/"),
            "{cookie}"
        );
        assert!(!cookie.to_lowercase().contains("domain"), "{cookie}");
    }
    let value = |c: &str| {
        c.split(';')
            .next()
            .unwrap()
            .split_once('=')
            .unwrap()
            .1
            .to_owned()
    };
    let session = value(&jar[0]);
    let state = |cookie: String, https: bool| {
        let world = &world;
        async move {
            let mut headers = vec![("Host", PUBLIC), ("Cookie", cookie.as_str())];
            if https {
                headers.push(("X-Forwarded-Proto", "https"));
            }
            let r = world.send("GET", "/v1/panel/session", &headers, None).await;
            r.json()["authenticated"].as_bool().unwrap()
        }
    };
    assert!(state(format!("__Host-kapi_session={session}"), true).await);
    // the unprefixed name is not read on https, the prefixed one is not read on plain http
    assert!(!state(format!("kapi_session={session}"), true).await);
    assert!(!state(format!("__Host-kapi_session={session}"), false).await);
    // plain http keeps the old names
    let plain_login = login(&world, &[("Host", PUBLIC)]).await;
    let jar = cookies(&plain_login);
    assert!(jar[0].starts_with("kapi_session="), "{}", jar[0]);
    assert!(jar[1].starts_with("kapi_csrf="), "{}", jar[1]);
    // logout over https expires the prefixed names
    let out = world
        .send(
            "POST",
            "/v1/panel/logout",
            &[("Host", PUBLIC), ("X-Forwarded-Proto", "https")],
            None,
        )
        .await;
    let jar = cookies(&out);
    assert!(jar[0].starts_with("__Host-kapi_session="), "{}", jar[0]);
    assert!(jar[1].starts_with("__Host-kapi_csrf="), "{}", jar[1]);
}

#[tokio::test]
async fn limiter_uses_right_most_untrusted_forwarded_address() {
    let world = proxied();
    world.unlock().await;
    let bad = |xff: &'static str| {
        let world = &world;
        async move {
            world
                .send(
                    "POST",
                    "/v1/panel/login",
                    &[("Host", PUBLIC), ("X-Forwarded-For", xff)],
                    Some(json!({"password": "synthetic-wrong-password"})),
                )
                .await
        }
    };
    // 5 failures from client 203.0.113.9; a spoofed left entry must not change the key
    for n in 0..5 {
        let spoof = format!("198.51.100.{n}, 203.0.113.9, 127.0.0.1");
        let spoof: &'static str = Box::leak(spoof.into_boxed_str());
        assert_eq!(bad(spoof).await.status, 401);
    }
    assert_eq!(bad("1.1.1.1, 203.0.113.9").await.status, 429);
    // another client is not limited
    assert_eq!(bad("203.0.113.10").await.status, 401);
    // untrusted peer: XFF ignored, everyone shares the peer address
    let world = plain();
    world.unlock().await;
    for n in 0..5 {
        let xff: &'static str = Box::leak(format!("198.51.100.{n}").into_boxed_str());
        let r = world
            .send(
                "POST",
                "/v1/panel/login",
                &[("Host", PUBLIC), ("X-Forwarded-For", xff)],
                Some(json!({"password": "synthetic-wrong-password"})),
            )
            .await;
        assert_eq!(r.status, 401);
    }
    let r = world
        .send(
            "POST",
            "/v1/panel/login",
            &[("Host", PUBLIC), ("X-Forwarded-For", "9.9.9.9")],
            Some(json!({"password": "synthetic-wrong-password"})),
        )
        .await;
    assert_eq!(r.status, 429);
}

#[tokio::test]
async fn origin_must_match_effective_scheme_and_host() {
    let world = proxied();
    world.unlock().await;
    let origin = |o: &'static str| {
        [
            ("Host", PUBLIC),
            ("X-Forwarded-Proto", "https"),
            ("Origin", o),
        ]
    };
    assert_eq!(
        login(&world, &origin("https://evil.example.test"))
            .await
            .status,
        403
    );
    assert_eq!(
        login(&world, &origin("http://kapi.example.test"))
            .await
            .status,
        403
    );
    assert_eq!(login(&world, &origin("null")).await.status, 403);
    let ok = login(&world, &origin("https://kapi.example.test")).await;
    assert_eq!(ok.status, 204);
    // CSRF-protected panel mutation: matching Origin + token passes, foreign Origin is refused
    let jar = cookies(&ok);
    let value = |c: &str| {
        c.split(';')
            .next()
            .unwrap()
            .split_once('=')
            .unwrap()
            .1
            .to_owned()
    };
    let (session, csrf) = (value(&jar[0]), value(&jar[1]));
    let cookie = format!("__Host-kapi_session={session}; __Host-kapi_csrf={csrf}");
    let call = |o: &'static str| {
        let (world, cookie, csrf) = (&world, cookie.clone(), csrf.clone());
        async move {
            world
                .send(
                    "POST",
                    "/v1/panel/logout",
                    &[
                        ("Host", PUBLIC),
                        ("X-Forwarded-Proto", "https"),
                        ("Origin", o),
                        ("Cookie", &cookie),
                        ("X-Kapi-CSRF", &csrf),
                    ],
                    None,
                )
                .await
                .status
        }
    };
    assert_eq!(call("https://evil.example.test").await, 403);
    assert_eq!(call("https://kapi.example.test").await, 204);
}

#[tokio::test]
async fn security_headers_on_panel_and_app() {
    let world = proxied();
    world.unlock().await;
    for path in ["/panel", "/app/giris"] {
        let r = world.send("GET", path, &HTTPS, None).await;
        assert_eq!(r.status, 200, "{path}");
        let csp = r.header("content-security-policy").unwrap();
        assert!(csp.contains("frame-ancestors 'none'"), "{path}: {csp}");
        assert_eq!(r.header("x-frame-options").as_deref(), Some("DENY"));
        assert_eq!(
            r.header("x-content-type-options").as_deref(),
            Some("nosniff")
        );
        assert_eq!(r.header("referrer-policy").as_deref(), Some("no-referrer"));
        assert!(r.header("strict-transport-security").is_some(), "{path}");
    }
    let r = world
        .send("GET", "/health", &[("Host", PUBLIC)], None)
        .await;
    assert!(r.header("strict-transport-security").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn connection_cap_answers_503_to_extra_sockets_and_frees_slots() {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;
    let world = World::with(Options {
        configure: Some(Box::new(|c| c.network.max_connections = 2)),
        ..Options::default()
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(kapi_api::serve::serve(world.app.clone(), listener, async {
        let _ = stopped.await;
    }));
    let connect = || {
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s
    };
    let ask = |mut s: TcpStream| {
        let _ =
            s.write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        let mut text = String::new();
        let _ = s.read_to_string(&mut text);
        text
    };
    let (a, b) = (connect(), connect());
    tokio::time::sleep(Duration::from_millis(200)).await;
    // K2: the third gets a minimal 503 with Retry-After and is closed
    let over = ask(connect());
    assert!(
        over.starts_with("HTTP/1.1 503 Service Unavailable\r\n"),
        "{over}"
    );
    assert!(
        over.contains("retry-after: 5") || over.contains("Retry-After: 5"),
        "{over}"
    );
    assert!(over.to_lowercase().contains("connection: close"), "{over}");
    assert!(over.to_lowercase().contains("content-length: 0"), "{over}");
    drop((a, b));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(ask(connect()).starts_with("HTTP/1.1 200"));
    let _ = stop.send(());
    server.await.unwrap().unwrap();
}
