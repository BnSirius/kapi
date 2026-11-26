//! 6.2: trusted-proxy networks (CIDR) in the X-Forwarded-For walk. Pure, no sockets.
use kapi_api::http::{resolve_client, Cidr};
use std::collections::BTreeSet;
use std::net::IpAddr;

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

#[test]
fn parse_and_contains() {
    let net = Cidr::parse("172.16.0.0/12").unwrap();
    assert!(net.contains(ip("172.16.0.1")));
    assert!(net.contains(ip("172.31.255.254")));
    assert!(!net.contains(ip("172.32.0.1")));
    assert!(!net.contains(ip("::1")));
    let host = Cidr::parse("10.0.0.5").unwrap();
    assert!(host.contains(ip("10.0.0.5")) && !host.contains(ip("10.0.0.6")));
    // V6: match-everything-ish prefixes are refused (IPv4 < /8, IPv6 < /32)
    assert!(Cidr::parse("10.0.0.0/8").is_some() && Cidr::parse("fd00::/32").is_some());
    for wide in [
        "0.0.0.0/0",
        "128.0.0.0/1",
        "0.0.0.0/7",
        "::/0",
        "fc00::/7",
        "fd00::/31",
    ] {
        assert!(Cidr::parse(wide).is_none(), "{wide}");
    }
    let v6 = Cidr::parse("fd12::/32").unwrap();
    assert!(v6.contains(ip("fd12::1")) && !v6.contains(ip("fe80::1")));
    // IPv4-mapped peers are matched as IPv4
    assert!(net.contains(ip("::ffff:172.20.0.2")));
    for bad in [
        "10.0.0.1/8",
        "10.0.0.0/33",
        "::/129",
        "10.0.0.0/",
        "10.0.0.0/-1",
        "x/8",
        "",
        "10.0.0.0/8/8",
    ] {
        assert!(Cidr::parse(bad).is_none(), "{bad}");
    }
}

fn headers(xff: &str) -> axum::http::HeaderMap {
    let mut map = axum::http::HeaderMap::new();
    map.insert("x-forwarded-for", xff.parse().unwrap());
    map.insert("x-forwarded-proto", "https".parse().unwrap());
    map
}

#[test]
fn network_peer_is_trusted_and_untrusted_peer_is_not() {
    let nets = [Cidr::parse("172.16.0.0/12").unwrap()];
    let none = BTreeSet::new();
    let c = resolve_client(
        Some(ip("172.18.0.3")),
        &headers("203.0.113.9"),
        &none,
        &nets,
    );
    assert_eq!((c.ip.as_str(), c.scheme), ("203.0.113.9", "https"));
    // forged left entry, real client on the right
    let c = resolve_client(
        Some(ip("172.18.0.3")),
        &headers("1.1.1.1, 203.0.113.9, 172.18.0.2"),
        &none,
        &nets,
    );
    assert_eq!(c.ip, "203.0.113.9");
    // a peer outside every network: headers ignored
    let c = resolve_client(
        Some(ip("198.51.100.1")),
        &headers("203.0.113.9"),
        &none,
        &nets,
    );
    assert_eq!((c.ip.as_str(), c.scheme), ("198.51.100.1", "http"));
    // no networks, no trust (G11)
    let c = resolve_client(Some(ip("172.18.0.3")), &headers("203.0.113.9"), &none, &[]);
    assert_eq!(c.ip, "172.18.0.3");
}
