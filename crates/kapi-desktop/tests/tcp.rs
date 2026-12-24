//! The real socket transport against a fake loopback server (no kapi, no real services).
use kapi_desktop::client::{Control, TcpTransport, TrayClient};
use kapi_desktop::identity::{decode, encode, local_control_credential, proof};
use kapi_desktop::model::Kind;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;

const SECRET: [u8; 32] = [8; 32];

fn read_request(stream: &mut std::net::TcpStream) -> (String, String, Option<String>, Vec<u8>) {
    let mut raw = Vec::new();
    let mut byte = [0u8; 1];
    while !raw.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).unwrap();
        raw.push(byte[0]);
    }
    let head = String::from_utf8(raw).unwrap();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap().split(' ');
    let (method, path) = (
        first.next().unwrap().to_owned(),
        first.next().unwrap().to_owned(),
    );
    let mut length = 0usize;
    let mut bearer = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(": ") {
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.parse().unwrap(),
                "authorization" => bearer = value.strip_prefix("Bearer ").map(str::to_owned),
                _ => {}
            }
        }
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).unwrap();
    (method, path, bearer, body)
}

fn reply(stream: &mut std::net::TcpStream, status: &str, body: &Value, chunked: bool) {
    let text = body.to_string();
    let message = if chunked {
        format!("HTTP/1.1 {status}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{text}\r\n0\r\n\r\n", text.len())
    } else {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
            text.len()
        )
    };
    stream.write_all(message.as_bytes()).unwrap();
}

#[test]
fn a_poll_over_a_real_loopback_socket_verifies_identity_then_reads_status() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let runtime = tempfile::tempdir().unwrap();
    std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let kapi = runtime.path().join("kapi");
    std::fs::create_dir(&kapi).unwrap();
    std::fs::set_permissions(&kapi, std::fs::Permissions::from_mode(0o700)).unwrap();
    let key = kapi.join(format!("server-{port}.key"));
    std::fs::write(&key, SECRET).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    let credential = local_control_credential(&SECRET, port).as_str().to_owned();
    let server = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for turn in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let (method, path, bearer, body) = read_request(&mut stream);
            match path.as_str() {
                "/health" => reply(
                    &mut stream,
                    "200 OK",
                    &json!({"status": "ok", "version": "0.1.0", "locked": false}),
                    turn == 0,
                ),
                "/v1/identity" => {
                    let body: Value = serde_json::from_slice(&body).unwrap();
                    let nonce = decode(body["nonce"].as_str().unwrap()).unwrap();
                    reply(
                        &mut stream,
                        "200 OK",
                        &json!({"proof": encode(&proof(&SECRET, &nonce, port))}),
                        false,
                    );
                }
                _ => reply(
                    &mut stream,
                    "200 OK",
                    &json!({"kapi": {"locked": false, "paused": true}, "sources": {}}),
                    false,
                ),
            }
            seen.push((method, path, bearer));
        }
        seen
    });
    let url = format!("http://127.0.0.1:{port}");
    let client = TrayClient::new(
        &url,
        TcpTransport::new(&url).unwrap(),
        Some(runtime.path().to_path_buf()),
    )
    .unwrap();
    assert_eq!(client.poll().kind, Kind::Paused);
    let seen = server.join().unwrap();
    assert_eq!(seen[0], ("GET".into(), "/health".into(), None));
    assert_eq!(seen[1], ("POST".into(), "/v1/identity".into(), None));
    assert_eq!(
        seen[2],
        ("GET".into(), "/v1/status".into(), Some(credential))
    );
}

#[test]
fn nothing_listening_is_unreachable_and_non_loopback_is_refused() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let url = format!("http://127.0.0.1:{port}");
    let client = TrayClient::new(&url, TcpTransport::new(&url).unwrap(), None).unwrap();
    assert_eq!(client.poll().kind, Kind::Unreachable);
    assert!(TcpTransport::new("http://192.0.2.1:80").is_err());
    assert!(TcpTransport::new("https://127.0.0.1:8765").is_err());
}
