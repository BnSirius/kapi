//! Shared network address helpers (pure `std::net`, zero extra dependencies).
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Whether `ip` is a globally routable unicast address (and not multicast, loopback,
/// private, link-local, unspecified, broadcast, CGNAT, documentation, benchmarking,
/// reserved, or IPv6 ULA). IPv4-mapped IPv6 addresses are checked using their IPv4 form.
pub fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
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
        || (o[0] == 100 && (64..128).contains(&o[1]))
        || (o[0] == 192 && o[1] == 0 && o[2] == 0 && o[3] != 9 && o[3] != 10)
        || (o[0] == 192 && o[1] == 0 && o[2] == 2)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || (o[0] == 198 && o[1] == 51 && o[2] == 100)
        || (o[0] == 203 && o[1] == 0 && o[2] == 113)
        || o[0] >= 240)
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

fn v6_global(a: Ipv6Addr) -> bool {
    if let Some(mapped) = a.to_ipv4_mapped() {
        return v4_global(mapped);
    }
    let s = a.segments();
    !(a.is_unspecified()
        || a.is_loopback()
        || a.is_multicast()
        || (s[0] & 0xfe00) == 0xfc00
        || (s[0] & 0xffc0) == 0xfe80
        || (s[0] == 0x2001 && s[1] == 0x0db8)
        || (s[0] == 0x2001 && s[1] < 0x200 && !matches!(s[1], 1..=3))
        || is_transition_address(a)
        || (s[0] == 0x0100 && s[1] == 0 && s[2] == 0 && s[3] == 0))
}
