//! Memory-only panel sessions, Host/CSRF checks, the unlock limiter and admissions.
use crate::util::{parse_cookies, same_bytes, sha256_hex, token_urlsafe};
use kapi_model::Utc;
use kapi_store::tokens::TokenInfo;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

pub const DEFAULT_HOSTS: [&str; 3] = ["127.0.0.1", "localhost", "[::1]"];
pub const IDLE_SECONDS: i64 = 3600;
pub const ABSOLUTE_SECONDS: i64 = 43_200;

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The reference `check_host`: exactly one `Host`, a known name, an optional ≤5-digit ASCII port.
pub fn host_ok(values: &[String], allowed: &BTreeSet<String>) -> bool {
    let [host] = values else { return false };
    let host = host.to_lowercase();
    let (name, port, valid);
    if host.starts_with('[') {
        let (head, rest) = match host.split_once(']') {
            Some((head, rest)) => (format!("{head}]"), rest.to_owned()),
            None => (host.clone(), String::new()),
        };
        if host.contains(']') {
            port = rest.strip_prefix(':').unwrap_or("").to_owned();
            valid = rest.is_empty()
                || (rest.starts_with(':')
                    && port.len() <= 5
                    && !port.is_empty()
                    && port.bytes().all(|b| b.is_ascii_digit()));
            name = head;
        } else {
            // no closing bracket: the reference falls through to the plain `partition(":")` branch
            let (n, colon, p) = partition_colon(&host);
            name = n;
            port = p;
            valid = colon.is_empty() || plain_port_ok(&port);
        }
    } else {
        let (n, colon, p) = partition_colon(&host);
        name = n;
        port = p;
        valid = colon.is_empty() || plain_port_ok(&port);
    }
    valid
        && (port.is_empty() || port.parse::<u32>().is_ok_and(|p| p <= 65_535))
        && allowed.contains(&name)
}

fn partition_colon(host: &str) -> (String, String, String) {
    match host.split_once(':') {
        Some((name, port)) => (name.to_owned(), ":".to_owned(), port.to_owned()),
        None => (host.to_owned(), String::new(), String::new()),
    }
}

fn plain_port_ok(port: &str) -> bool {
    !port.is_empty() && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Clone, Debug)]
pub struct Session {
    pub identity: String,
    pub csrf_hash: String,
    pub created: Utc,
    pub touched: Utc,
    /// K36: `Some(grant id)` for a one-click session minted from a device's panel grant. Such a
    /// session reaches only the routes of `grant_scope` (everything else is
    /// `403 PASSWORD_REQUIRED`); a password login is `None`.
    pub grant: Option<String>,
}

impl Session {
    pub fn token_info(&self) -> TokenInfo {
        TokenInfo {
            id: format!("panel:{}", self.identity),
            name: "panel".into(),
            scopes: BTreeSet::from(["admin".to_owned()]),
            view: "owner".into(),
            created_at: self.created,
            last_used_at: Some(self.touched),
            revoked_at: None,
        }
    }
}

pub type RemoveHook = Box<dyn Fn(&str) + Send + Sync>;

pub struct PanelSessions {
    clock: crate::state::Clock,
    entries: Mutex<HashMap<String, Session>>,
    on_remove: RemoveHook,
}

impl PanelSessions {
    pub fn new(clock: crate::state::Clock, on_remove: RemoveHook) -> Self {
        Self {
            clock,
            entries: Mutex::new(HashMap::new()),
            on_remove,
        }
    }
    fn remove_key(&self, entries: &mut HashMap<String, Session>, key: &str) {
        if entries.remove(key).is_some() {
            (self.on_remove)(&format!("panel:{key}"));
        }
    }
    fn prune(&self, entries: &mut HashMap<String, Session>, current: Utc) {
        let expired: Vec<String> = entries
            .iter()
            .filter(|(_, s)| {
                current.micros_since(s.touched) >= IDLE_SECONDS * 1_000_000
                    || current.micros_since(s.created) >= ABSOLUTE_SECONDS * 1_000_000
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in expired {
            self.remove_key(entries, &key);
        }
    }
    /// Liveness of a hashed identity without extending its idle deadline.
    pub(crate) fn by_identity(&self, identity: &str) -> Option<Session> {
        let mut entries = lock(&self.entries);
        self.prune(&mut entries, (self.clock)());
        entries.get(identity).cloned()
    }
    pub fn create(&self) -> Option<(String, String)> {
        self.create_with(None)
    }
    /// K36: a session minted from the panel grant `grant_id` (one-click login).
    pub fn create_grant(&self, grant_id: &str) -> Option<(String, String)> {
        self.create_with(Some(grant_id.to_owned()))
    }
    /// K36: ends every session that came from this grant (the grant was revoked).
    pub fn remove_grant(&self, grant_id: &str) {
        let mut entries = lock(&self.entries);
        let keys: Vec<String> = entries
            .iter()
            .filter(|(_, s)| s.grant.as_deref() == Some(grant_id))
            .map(|(k, _)| k.clone())
            .collect();
        for key in keys {
            self.remove_key(&mut entries, &key);
        }
    }
    fn create_with(&self, grant: Option<String>) -> Option<(String, String)> {
        let current = (self.clock)();
        let mut entries = lock(&self.entries);
        self.prune(&mut entries, current);
        let (identifier, csrf) = (token_urlsafe()?, token_urlsafe()?);
        let key = sha256_hex(&identifier);
        entries.insert(
            key.clone(),
            Session {
                identity: key,
                csrf_hash: sha256_hex(&csrf),
                created: current,
                touched: current,
                grant,
            },
        );
        Some((identifier, csrf))
    }
    pub fn get(&self, identifier: Option<&str>, touch: bool) -> Option<Session> {
        let current = (self.clock)();
        let mut entries = lock(&self.entries);
        self.prune(&mut entries, current);
        let session = identifier
            .filter(|i| !i.is_empty())
            .and_then(|i| entries.get_mut(&sha256_hex(i)))?;
        if touch {
            session.touched = current;
        }
        Some(session.clone())
    }
    pub fn remove(&self, identifier: Option<&str>) {
        if let Some(identifier) = identifier.filter(|i| !i.is_empty()) {
            let mut entries = lock(&self.entries);
            self.remove_key(&mut entries, &sha256_hex(identifier));
        }
    }
    /// Drop every session except the one `keep` identifies (`None` drops all). Used after a
    /// password change: other browsers must log in again with the new password.
    pub fn clear_others(&self, keep: Option<&str>) {
        let keep = keep.filter(|i| !i.is_empty()).map(sha256_hex);
        let mut entries = lock(&self.entries);
        let keys: Vec<String> = entries
            .keys()
            .filter(|k| Some(k.as_str()) != keep.as_deref())
            .cloned()
            .collect();
        for key in keys {
            self.remove_key(&mut entries, &key);
        }
    }
    pub fn clear(&self) {
        let mut entries = lock(&self.entries);
        let keys: Vec<String> = entries.keys().cloned().collect();
        for key in keys {
            self.remove_key(&mut entries, &key);
        }
    }
}

/// Panel session cookie name for the effective scheme (K1: `__Host-` prefix over https only,
/// because browsers reject it without `Secure`).
pub fn session_cookie_name(https: bool) -> &'static str {
    if https {
        "__Host-kapi_session"
    } else {
        "kapi_session"
    }
}

/// Panel CSRF cookie name for the effective scheme.
pub fn csrf_cookie_name(https: bool) -> &'static str {
    if https {
        "__Host-kapi_csrf"
    } else {
        "kapi_csrf"
    }
}

/// The reference `check_csrf` for a non-GET cookie-authenticated request. `true` = accepted.
pub fn csrf_ok(
    cookie_header: Option<&str>,
    csrf_name: &str,
    csrf_headers: &[String],
    origins: &[String],
    expected_origin: &str,
    session: &Session,
) -> bool {
    let jar = parse_cookies(cookie_header);
    let cookie = jar
        .iter()
        .find(|(n, _)| n == csrf_name)
        .map_or("", |(_, v)| v.as_str());
    if cookie.is_empty()
        || csrf_headers.len() != 1
        || !same_bytes(cookie.as_bytes(), csrf_headers[0].as_bytes())
        || !same_bytes(sha256_hex(cookie).as_bytes(), session.csrf_hash.as_bytes())
    {
        return false;
    }
    origins.is_empty() || (origins.len() == 1 && origins[0] == expected_origin)
}

/// Panel session registry and password/token brute-force limiter.
pub struct PanelAuthState {
    pub sessions: PanelSessions,
    pub limiter: UnlockLimiter,
    clock: crate::state::Clock,
}

impl PanelAuthState {
    pub fn new(clock: crate::state::Clock, on_remove: RemoveHook) -> Self {
        Self {
            sessions: PanelSessions::new(clock.clone(), on_remove),
            limiter: UnlockLimiter::with_global(PANEL_GLOBAL_FAILURES),
            clock,
        }
    }

    pub(crate) fn check_limit(&self, peer: &str) -> Result<(), crate::http::Fail> {
        self.limiter.check_clock(peer, &self.clock)
    }

    pub(crate) fn record_failure(&self, peer: &str) {
        self.limiter.fail_clock(peer, &self.clock);
    }
}

/// Rolling failure window duration in seconds (15 minutes).
pub const LIMITER_WINDOW_SECONDS: f64 = 900.0;
/// Per-client failures in the rolling window.
const CLIENT_FAILURES: usize = 5;
/// Default overall failures in the window (scrobble tokens, tests).
pub const DEFAULT_GLOBAL_FAILURES: usize = 20;
/// Overall ceiling of the panel's login/unlock limiter (V3). High enough that one stray bucket
/// cannot lock the owner out; the offline unlock socket covers the distributed case.
pub const PANEL_GLOBAL_FAILURES: usize = 200;

/// Limiter key of a client: IPv4 by full address, IPv6 by its /64 prefix (one subscriber holds
/// 2^64 addresses, so a per-address key would be free to evade). Non-IP keys stay as they are.
pub fn client_key(ip: &str) -> String {
    match ip.parse::<std::net::IpAddr>().map(|ip| ip.to_canonical()) {
        Ok(std::net::IpAddr::V6(v6)) => {
            let [a, b, c, d, ..] = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", a, b, c, d)
        }
        Ok(std::net::IpAddr::V4(v4)) => v4.to_string(),
        Err(_) => ip.to_owned(),
    }
}

/// Rolling 15-minute failure window: 5 per client (IPv6 per /64), and an overall cap
/// (`PANEL_GLOBAL_FAILURES` for the panel, 20 by default) as brute-force protection.
pub struct UnlockLimiter {
    failures: Mutex<VecDeque<(f64, String)>>,
    global: usize,
}

impl Default for UnlockLimiter {
    fn default() -> Self {
        Self::with_global(DEFAULT_GLOBAL_FAILURES)
    }
}

impl UnlockLimiter {
    pub fn with_global(global: usize) -> Self {
        Self {
            failures: Mutex::new(VecDeque::new()),
            global: global.max(CLIENT_FAILURES),
        }
    }

    #[cfg(test)]
    pub(crate) fn limits(&self) -> (usize, usize, f64) {
        (CLIENT_FAILURES, self.global, LIMITER_WINDOW_SECONDS)
    }

    pub fn retry_after(&self, ip: &str, current: f64) -> Option<u64> {
        let key = client_key(ip);
        let mut failures = lock(&self.failures);
        while failures
            .front()
            .is_some_and(|(at, _)| *at <= current - LIMITER_WINDOW_SECONDS)
        {
            failures.pop_front();
        }
        let local: Vec<f64> = failures
            .iter()
            .filter(|(_, c)| *c == key)
            .map(|(at, _)| *at)
            .collect();
        let mut waits = Vec::new();
        if local.len() >= CLIENT_FAILURES {
            waits.push(local[local.len() - CLIENT_FAILURES] + LIMITER_WINDOW_SECONDS - current);
        }
        if failures.len() >= self.global {
            waits.push(failures[failures.len() - self.global].0 + LIMITER_WINDOW_SECONDS - current);
        }
        waits
            .into_iter()
            .fold(None, |best: Option<f64>, w| {
                Some(best.map_or(w, |b| b.max(w)))
            })
            .map(|w| (w.ceil() as i64).max(1) as u64)
    }
    pub fn failed(&self, ip: &str, current: f64) {
        lock(&self.failures).push_back((current, client_key(ip)));
    }

    pub(crate) fn check_clock(
        &self,
        peer: &str,
        clock: &crate::state::Clock,
    ) -> Result<(), crate::http::Fail> {
        match self.retry_after(peer, crate::state::clock_seconds(clock)) {
            Some(retry) => Err(crate::http::Fail::with(
                429,
                "retry-after",
                retry.to_string(),
            )),
            None => Ok(()),
        }
    }

    pub(crate) fn fail_clock(&self, peer: &str, clock: &crate::state::Clock) {
        self.failed(peer, crate::state::clock_seconds(clock));
    }
}

/// Process-wide constant-space admission: token bucket plus a concurrency cap.
///
/// Cheap to clone (shared inner state).
#[derive(Clone)]
pub struct Admission {
    burst: f64,
    rate: f64,
    max_active: usize,
    inner: Arc<Mutex<(f64, Instant, usize)>>,
}

impl Admission {
    pub fn new(burst: f64, rate: f64, max_active: usize) -> Self {
        Self {
            burst,
            rate,
            max_active,
            inner: Arc::new(Mutex::new((burst, Instant::now(), 0))),
        }
    }
    pub fn acquire(&self) -> Option<AdmissionGuard> {
        let mut inner = lock(&self.inner);
        let current = Instant::now();
        let refilled = inner.0 + current.duration_since(inner.1).as_secs_f64() * self.rate;
        inner.0 = refilled.min(self.burst);
        inner.1 = current;
        if inner.2 >= self.max_active || inner.0 < 1.0 {
            return None;
        }
        inner.0 -= 1.0;
        inner.2 += 1;
        Some(AdmissionGuard(Arc::clone(&self.inner)))
    }

    pub fn active(&self) -> usize {
        lock(&self.inner).2
    }

    #[cfg(test)]
    pub(crate) fn limits(&self) -> (f64, f64, usize) {
        (self.burst, self.rate, self.max_active)
    }
}

pub struct AdmissionGuard(Arc<Mutex<(f64, Instant, usize)>>);

impl Drop for AdmissionGuard {
    fn drop(&mut self) {
        let mut inner = lock(&self.0);
        inner.2 = inner.2.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts() -> BTreeSet<String> {
        DEFAULT_HOSTS.iter().map(|h| (*h).to_owned()).collect()
    }
    fn ok(host: &str) -> bool {
        host_ok(&[host.to_owned()], &hosts())
    }

    #[test]
    fn host_forms() {
        for good in [
            "127.0.0.1",
            "LOCALHOST:8765",
            "[::1]",
            "[::1]:8765",
            "127.0.0.1:0",
            "localhost:65535",
        ] {
            assert!(ok(good), "{good}");
        }
        for bad in [
            "evil.invalid",
            "127.0.0.1:",
            "127.0.0.1:65536",
            "127.0.0.1:123456",
            "127.0.0.1:٨٧",
            "[::1]x",
            "[::1]:",
            "::1",
            "user@127.0.0.1",
            "127.0.0.1/x",
            "",
        ] {
            assert!(!ok(bad), "{bad}");
        }
        assert!(!host_ok(&[], &hosts()));
        assert!(!host_ok(
            &["localhost".into(), "localhost".into()],
            &hosts()
        ));
    }

    #[test]
    fn limiter_window() {
        let limiter = UnlockLimiter::default();
        for n in 0..5 {
            assert_eq!(limiter.retry_after("a", f64::from(n)), None);
            limiter.failed("a", f64::from(n));
        }
        assert_eq!(limiter.retry_after("a", 10.0), Some(890));
        assert_eq!(limiter.retry_after("b", 10.0), None);
        assert_eq!(limiter.retry_after("a", 899.5), Some(1));
        assert_eq!(limiter.retry_after("a", 905.0), None);
    }

    #[test]
    fn ipv6_clients_share_a_slash_64_bucket() {
        let limiter = UnlockLimiter::with_global(200);
        for n in 0..5 {
            limiter.failed(&format!("2001:db8:0:1::{n:x}"), f64::from(n));
        }
        // another address of the same /64 is limited, another /64 and IPv4 are not
        assert!(limiter.retry_after("2001:db8:0:1:ffff::9", 10.0).is_some());
        assert_eq!(limiter.retry_after("2001:db8:0:2::1", 10.0), None);
        assert_eq!(limiter.retry_after("203.0.113.5", 10.0), None);
        // IPv4-mapped IPv6 is keyed as IPv4
        assert_eq!(client_key("::ffff:203.0.113.5"), "203.0.113.5");
    }

    #[test]
    fn global_ceiling_is_configurable() {
        let limiter = UnlockLimiter::with_global(30);
        for n in 0..29 {
            limiter.failed(&format!("10.0.{}.{}", n / 250, n % 250 + 1), 1.0);
        }
        assert_eq!(limiter.retry_after("198.51.100.1", 2.0), None);
        limiter.failed("10.9.9.9", 1.0);
        assert!(limiter.retry_after("198.51.100.1", 2.0).is_some());
    }

    #[test]
    fn admission_caps_concurrency_and_rate() {
        let gate = Admission::new(2.0, 0.0, 1);
        let first = gate.acquire();
        assert!(first.is_some());
        assert!(gate.acquire().is_none(), "one at a time");
        drop(first);
        assert!(gate.acquire().is_some());
        assert!(gate.acquire().is_none(), "burst of two is spent");
    }
}
