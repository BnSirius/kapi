//! Shared network address helpers (pure `std::net`, zero extra dependencies).
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Unwrap IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`) to their canonical IPv4 form.
pub fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    }
}

/// Whether `a` is in the CGNAT / shared address space (`100.64.0.0/10`, RFC 6598).
pub fn is_cgnat_v4(a: Ipv4Addr) -> bool {
    let o = a.octets();
    o[0] == 100 && (64..128).contains(&o[1])
}

/// Whether `a` is in the Teredo tunneling prefix (`2001::/32`, RFC 4380).
pub fn is_teredo_v6(a: Ipv6Addr) -> bool {
    let s = a.segments();
    s[0] == 0x2001 && s[1] == 0
}

/// Transition prefixes can conceal an IPv4 destination. Native loopback is
/// classified separately so callers can explicitly opt into local access.
pub fn is_transition_address(a: Ipv6Addr) -> bool {
    let s = a.segments();
    (!a.is_loopback() && s[..6] == [0; 6])
        || s[..6] == [0x64, 0xff9b, 0, 0, 0, 0]
        || s[..3] == [0x64, 0xff9b, 1]
        || s[0] == 0x2002
}

/// Extract the embedded IPv4 address from a transition prefix that directly carries one:
/// IPv4-compatible (`::a.b.c.d`, excluding `::1`), well-known NAT64 (`64:ff9b::/96`), or
/// 6to4 (`2002::/16`).
pub fn embedded_transition_ipv4(a: Ipv6Addr) -> Option<Ipv4Addr> {
    let s = a.segments();
    let from_pair = |hi: u16, lo: u16| {
        let [b0, b1] = hi.to_be_bytes();
        let [b2, b3] = lo.to_be_bytes();
        Ipv4Addr::new(b0, b1, b2, b3)
    };
    if !a.is_loopback() && s[..6] == [0; 6] {
        return Some(from_pair(s[6], s[7]));
    }
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return Some(from_pair(s[6], s[7]));
    }
    if s[0] == 0x2002 {
        return Some(from_pair(s[1], s[2]));
    }
    None
}

/// IPv4 addresses that are never valid outbound targets: `0.0.0.0/8`, unspecified, multicast,
/// broadcast, link-local (`169.254.0.0/16`, incl. cloud metadata `169.254.169.254`), IETF
/// protocol assignments (`192.0.0.0/24`, incl. Oracle metadata `192.0.0.192`), and Alibaba
/// Cloud metadata (`100.100.100.200`).
pub fn is_never_allowed_v4(a: Ipv4Addr) -> bool {
    let o = a.octets();
    o[0] == 0
        || a.is_unspecified()
        || a.is_multicast()
        || a.is_broadcast()
        || a.is_link_local()
        || o[..3] == [192, 0, 0]
        || a == Ipv4Addr::new(100, 100, 100, 200)
}

/// Strict unconditionally-forbidden address check (used by webhooks): `0.0.0.0/8`, unspecified,
/// multicast, broadcast, link-local (`169.254.0.0/16`, `fe80::/10`), IETF protocol assignments
/// (`192.0.0.0/24`), cloud metadata (`100.100.100.200`, `fd00:ec2::254`), Teredo (`2001::/32`),
/// and all IPv6 transition prefixes (`::/96` except `::1`, NAT64 `64:ff9b::/96`, local-use
/// NAT64 `64:ff9b:1::/48`, 6to4 `2002::/16`, and IPv4-mapped forms of any forbidden IPv4).
pub fn is_never_allowed_ip(ip: IpAddr) -> bool {
    match canonical_ip(ip) {
        IpAddr::V4(v4) => is_never_allowed_v4(v4),
        IpAddr::V6(v6) => {
            v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unicast_link_local()
                || v6 == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254)
                || is_teredo_v6(v6)
                || is_transition_address(v6)
        }
    }
}

/// Source-transport forbidden target check: rejects all [`is_never_allowed_v4`] addresses,
/// IPv6 unspecified/multicast/link-local, AWS IPv6 metadata (`fd00:ec2::254`), local-use
/// NAT64 (`64:ff9b:1::/48`), Teredo (`2001::/32`), and any IPv4-compatible / well-known NAT64 /
/// 6to4 address whose embedded IPv4 is forbidden.
pub fn is_blocked_source_ip(ip: IpAddr) -> bool {
    match canonical_ip(ip) {
        IpAddr::V4(v4) => is_never_allowed_v4(v4),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            if v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unicast_link_local()
                || v6 == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254)
                || s[..3] == [0x0064, 0xff9b, 0x0001]
                || is_teredo_v6(v6)
            {
                return true;
            }
            embedded_transition_ipv4(v6).is_some_and(is_never_allowed_v4)
        }
    }
}

/// Whether `ip` (after IPv4-mapped canonicalization) is a loopback address (`127.0.0.0/8` or `::1`).
pub fn is_loopback_ip(ip: IpAddr) -> bool {
    match canonical_ip(ip) {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback(),
    }
}

/// Whether `ip` (after IPv4-mapped canonicalization) is loopback, RFC 1918 private, or IPv6 ULA
/// (`fc00::/7`). Excludes CGNAT (`100.64.0.0/10`).
pub fn is_private_or_loopback_ip(ip: IpAddr) -> bool {
    match canonical_ip(ip) {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local(),
    }
}

/// Whether `ip` (after IPv4-mapped canonicalization) is loopback, RFC 1918 private, CGNAT
/// (`100.64.0.0/10`), or IPv6 ULA (`fc00::/7`).
pub fn is_local_or_cgnat_ip(ip: IpAddr) -> bool {
    match canonical_ip(ip) {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || is_cgnat_v4(v4),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local(),
    }
}

/// Whether `ip` is a globally routable unicast address (and not multicast, loopback,
/// private, link-local, unspecified, broadcast, CGNAT, documentation, benchmarking,
/// reserved, or IPv6 ULA). IPv4-mapped IPv6 addresses are checked using their IPv4 form.
pub fn is_global_ip(ip: IpAddr) -> bool {
    match canonical_ip(ip) {
        IpAddr::V4(a) => v4_global(a),
        IpAddr::V6(a) => v6_global(a),
    }
}

fn v4_global(a: Ipv4Addr) -> bool {
    let o = a.octets();
    !(a.is_unspecified()
        || a.is_loopback()
        || a.is_link_local()
        || a.is_private()
        || a.is_broadcast()
        || a.is_multicast()
        || o[0] == 0
        || is_cgnat_v4(a)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0 && o[3] != 9 && o[3] != 10)
        || (o[0] == 192 && o[1] == 0 && o[2] == 2)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || (o[0] == 198 && o[1] == 51 && o[2] == 100)
        || (o[0] == 203 && o[1] == 0 && o[2] == 113)
        || o[0] >= 240)
}

fn v6_global(a: Ipv6Addr) -> bool {
    let s = a.segments();
    !(a.is_unspecified()
        || a.is_loopback()
        || a.is_multicast()
        || a.is_unique_local()
        || a.is_unicast_link_local()
        || (s[0] == 0x2001 && s[1] == 0x0db8)
        || (s[0] == 0x2001 && s[1] < 0x200 && !matches!(s[1], 1..=3))
        || is_transition_address(a)
        || (s[0] == 0x0100 && s[1] == 0 && s[2] == 0 && s[3] == 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_ip_unwraps_ipv4_mapped_v6() {
        assert_eq!(
            canonical_ip("::ffff:127.0.0.1".parse().unwrap()),
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))
        );
        assert_eq!(
            canonical_ip("::1".parse().unwrap()),
            IpAddr::V6(Ipv6Addr::LOCALHOST)
        );
    }

    #[test]
    fn classification_helpers_cover_cgnat_teredo_metadata_and_private_ranges() {
        assert!(is_cgnat_v4(Ipv4Addr::new(100, 64, 0, 1)));
        assert!(is_cgnat_v4(Ipv4Addr::new(100, 127, 255, 254)));
        assert!(!is_cgnat_v4(Ipv4Addr::new(100, 128, 0, 1)));

        assert!(is_teredo_v6("2001::1".parse().unwrap()));
        assert!(!is_teredo_v6("2001:4860::1".parse().unwrap()));

        assert!(is_loopback_ip("127.0.0.1".parse().unwrap()));
        assert!(is_loopback_ip("::1".parse().unwrap()));
        assert!(is_loopback_ip("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!is_loopback_ip("192.168.1.1".parse().unwrap()));

        // CGNAT is excluded from is_private_or_loopback_ip but included in is_local_or_cgnat_ip.
        let cgnat: IpAddr = "100.64.0.7".parse().unwrap();
        assert!(!is_private_or_loopback_ip(cgnat));
        assert!(is_local_or_cgnat_ip(cgnat));

        for forbidden in [
            "0.0.0.0",
            "169.254.169.254",
            "100.100.100.200",
            "192.0.0.192",
            "fe80::1",
            "fd00:ec2::254",
            "2001::1",
            "64:ff9b::5db8:d822",
            "64:ff9b:1::1",
            "2002:5db8:d822::1",
            "::ffff:169.254.169.254",
        ] {
            assert!(
                is_never_allowed_ip(forbidden.parse().unwrap()),
                "{forbidden}"
            );
        }

        // Well-known NAT64 to a public IPv4 is forbidden for webhooks (is_never_allowed_ip)
        // but allowed for source transports (is_blocked_source_ip == false).
        let nat64_public: IpAddr = "64:ff9b::808:808".parse().unwrap();
        assert!(is_never_allowed_ip(nat64_public));
        assert!(!is_blocked_source_ip(nat64_public));
        assert!(is_blocked_source_ip("64:ff9b::a9fe:a9fe".parse().unwrap()));
    }
}
