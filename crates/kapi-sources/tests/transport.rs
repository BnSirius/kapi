//! Üretim aktarımı (`ReqwestTransport`) ile F09 kanıtı: yalnız bu test sürecinin kendi
//! ağ ad alanındaki yapay loopback sunucusuna bağlanır (gerçek servis yok). Ayrıca
//! `Cargo.toml` sıkıştırma çözme özelliklerini kapalı tutar.
use kapi_sources::http::{exchange, Method, ReadError, Request, ReqwestTransport};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[test]
fn reqwest_has_no_decompression_or_proxy_features() {
    let manifest =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    let line = manifest.lines().find(|l| l.starts_with("reqwest")).unwrap();
    assert!(line.contains("default-features = false"), "{line}");
    assert!(
        line.contains(r#"features = ["rustls-tls-webpki-roots-no-provider"]"#),
        "{line}"
    );
    for forbidden in [
        "gzip",
        "brotli",
        "deflate",
        "zstd",
        "cookies",
        "http2",
        "socks",
        "macos-system-configuration",
    ] {
        assert!(!line.contains(forbidden), "{forbidden} must stay off");
    }
}

/// One canned response per accepted connection; records what the client sent.
async fn serve(responses: Vec<Vec<u8>>) -> (u16, Arc<Mutex<Vec<String>>>, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let connections = Arc::new(AtomicUsize::new(0));
    let (log, count) = (seen.clone(), connections.clone());
    tokio::spawn(async move {
        for response in responses {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            count.fetch_add(1, Ordering::SeqCst);
            let mut buffer = vec![0u8; 8192];
            let n = stream.read(&mut buffer).await.unwrap_or(0);
            log.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buffer[..n]).to_lowercase());
            let _ = stream.write_all(&response).await;
            let _ = stream.shutdown().await;
        }
    });
    (port, seen, connections)
}

fn get(port: u16) -> Request {
    Request::new(
        Method::Get,
        url::Url::parse(&format!("http://127.0.0.1:{port}/x")).unwrap(),
        &[("user-agent", "kapi/test")],
    )
}

#[tokio::test(flavor = "current_thread")]
async fn production_transport_enforces_identity_budget_and_never_redirects() {
    // F09 even though the proxy environment points elsewhere (trust_env=False).
    std::env::set_var("HTTP_PROXY", "http://127.0.0.1:9");
    std::env::set_var("http_proxy", "http://127.0.0.1:9");
    let http = |extra: &str, body: &[u8]| {
        let mut out = format!(
            "HTTP/1.1 200 OK\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    };
    let mut flood = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec(); // no length: read-until-close
    flood.extend(std::iter::repeat_n(b' ', 70_000));
    let responses = vec![
        http("Content-Type: application/json\r\n", b"{}"),
        http("Content-Encoding: gzip\r\n", &[0x1f, 0x8b, 8, 0]),
        flood,
        b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/never\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
    ];
    let (port, seen, connections) = serve(responses).await;
    let transport = ReqwestTransport::new().unwrap();

    let ok = exchange(&transport, get(port), 1024, |s| s == 200)
        .await
        .unwrap();
    assert_eq!(ok.body.unwrap().unwrap(), b"{}");
    let request = seen.lock().unwrap()[0].clone();
    assert!(request.contains("accept-encoding: identity"), "{request}");
    assert!(request.contains("user-agent: kapi/test"), "{request}");
    assert!(!request.contains("proxy"), "{request}");

    let gz = exchange(&transport, get(port), 1024, |s| s == 200)
        .await
        .unwrap();
    assert_eq!(
        gz.body.unwrap(),
        Err(ReadError::Rejected),
        "gzip is refused, never decoded"
    );

    let overflow = exchange(&transport, get(port), 65_536, |s| s == 200)
        .await
        .unwrap();
    assert_eq!(
        overflow.body.unwrap(),
        Err(ReadError::Rejected),
        "raw byte cap without Content-Length"
    );

    let redirect = exchange(&transport, get(port), 1024, |s| s == 200)
        .await
        .unwrap();
    assert_eq!((redirect.status, redirect.body.is_none()), (302, true));
    assert_eq!(
        connections.load(Ordering::SeqCst),
        4,
        "the redirect target was never contacted"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn connection_failure_is_a_transport_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener); // nothing listens any more
    let transport = ReqwestTransport::new().unwrap();
    assert!(exchange(&transport, get(port), 1024, |s| s == 200)
        .await
        .is_err());
}
