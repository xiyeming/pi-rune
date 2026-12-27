use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u64;
    let max = a.len().max(b.len());
    for i in 0..max {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= u64::from(x ^ y);
    }
    diff == 0
}

/// Bearer header or HttpOnly cookie `pw_token`. URL `?token=` intentionally NOT supported.
pub fn authorized(headers: &BTreeMap<String, String>, expected: &str) -> bool {
    if expected.is_empty() {
        return false;
    }
    let exp = expected.as_bytes();
    if let Some(h) = headers.get("authorization")
        && let Some(rest) = h.strip_prefix("Bearer ")
            && constant_time_eq(rest.trim().as_bytes(), exp) {
                return true;
            }
    if let Some(c) = headers.get("cookie") {
        for part in c.split(';') {
            if let Some((k, v)) = part.trim().split_once('=')
                && k == "pw_token" && constant_time_eq(v.as_bytes(), exp) {
                    return true;
                }
        }
    }
    false
}

/// Candidate tokens from `Authorization: Bearer` and `pw_token` cookie (never URL query).
pub fn presented_tokens(headers: &BTreeMap<String, String>) -> Vec<&str> {
    let mut out = Vec::new();
    if let Some(h) = headers.get("authorization")
        && let Some(rest) = h.strip_prefix("Bearer ") {
            let t = rest.trim();
            if !t.is_empty() { out.push(t); }
        }
    if let Some(c) = headers.get("cookie") {
        for part in c.split(';') {
            if let Some((k, v)) = part.trim().split_once('=')
                && k == "pw_token" && !v.is_empty() {
                    out.push(v);
                }
        }
    }
    out
}

/// Resolves real client IP for rate limiting. X-Forwarded-For is ONLY honored when `behind_proxy`
/// is enabled AND the direct TCP peer is in `trusted_proxies` — preventing external XFF spoofing.
pub struct ClientIpResolver {
    pub behind_proxy: bool,
    pub trusted_proxies: Vec<IpAddr>,
}

impl ClientIpResolver {
    pub fn resolve(&self, peer_ip: IpAddr, headers: &BTreeMap<String, String>) -> IpAddr {
        if !self.behind_proxy || !self.trusted_proxies.contains(&peer_ip) {
            return peer_ip;
        }
        let Some(xff) = headers.get("x-forwarded-for") else { return peer_ip };
        let chain: Vec<IpAddr> = xff.split(',').filter_map(|s| s.trim().parse::<IpAddr>().ok()).collect();
        // Walk right-to-left skipping trusted proxy hops (client-supplied leftmost fake entries ignored).
        for ip in chain.into_iter().rev() {
            if !self.trusted_proxies.contains(&ip) {
                return ip;
            }
        }
        peer_ip
    }
}

struct IpFails {
    count: u32,
    window_start: Instant,
    locked_until: Option<Instant>,
}

#[derive(Default)]
struct LimiterState {
    per_ip: HashMap<IpAddr, IpFails>,
    global_window_start: Option<Instant>,
    global_fails: u32,
    global_locked_until: Option<Instant>,
}

pub struct LoginLimiter {
    state: Mutex<LimiterState>,
    pub max_fails: u32,
    pub window: Duration,
    pub lock_duration: Duration,
    pub global_max_fails: u32,
}

impl Default for LoginLimiter {
    fn default() -> Self {
        Self {
            state: Mutex::new(LimiterState::default()),
            max_fails: 6,
            window: Duration::from_secs(60),
            lock_duration: Duration::from_secs(60),
            global_max_fails: 60,
        }
    }
}

impl LoginLimiter {
    pub fn lock_remaining(&self, ip: IpAddr, now: Instant) -> Option<u64> {
        let s = self.state.lock().ok()?;
        if let Some(until) = s.global_locked_until
            && until > now {
                return Some(until.saturating_duration_since(now).as_secs().max(1));
            }
        let f = s.per_ip.get(&ip)?;
        let until = f.locked_until?;
        if until > now {
            Some(until.saturating_duration_since(now).as_secs().max(1))
        } else {
            None
        }
    }

    /// Returns `true` if this failure triggered a lockout.
    pub fn record_failure(&self, ip: IpAddr, now: Instant) -> bool {
        if let Ok(mut s) = self.state.lock() {
            if s.per_ip.len() > 1024 {
                s.per_ip.retain(|_, f| f.window_start.elapsed() < Duration::from_secs(300));
            }
            // Global window (distributed brute-force protection).
            match s.global_window_start {
                Some(t) if now.duration_since(t) <= self.window => {}
                _ => {
                    s.global_window_start = Some(now);
                    s.global_fails = 0;
                }
            }
            s.global_fails += 1;
            let mut global_trigger = false;
            if s.global_fails >= self.global_max_fails {
                s.global_locked_until = Some(now + self.lock_duration);
                global_trigger = true;
            }

            let e = s.per_ip.entry(ip).or_insert(IpFails { count: 0, window_start: now, locked_until: None });
            if now.duration_since(e.window_start) > self.window {
                e.count = 0;
                e.window_start = now;
                e.locked_until = None;
            }
            e.count += 1;
            if e.count >= self.max_fails {
                e.locked_until = Some(now + self.lock_duration);
                return true;
            }
            return global_trigger;
        }
        false
    }

    pub fn clear(&self, ip: IpAddr, _now: Instant) {
        if let Ok(mut s) = self.state.lock() {
            s.per_ip.remove(&ip);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xff_only_trusted_from_configured_proxy_and_walks_right_to_left() {
        let h1 = {
            let mut m = BTreeMap::new();
            m.insert("x-forwarded-for".to_owned(), "1.1.1.1, 203.0.113.50, 127.0.0.1".to_owned());
            m
        };
        let direct = ClientIpResolver { behind_proxy: false, trusted_proxies: vec!["127.0.0.1".parse().unwrap()] };
        // Direct external peer spoofing XFF is ignored.
        assert_eq!(direct.resolve("198.51.100.7".parse::<IpAddr>().unwrap(), &h1), "198.51.100.7".parse::<IpAddr>().unwrap());

        let proxy = ClientIpResolver { behind_proxy: true, trusted_proxies: vec!["127.0.0.1".parse().unwrap()] };
        // Untrusted external peer still cannot spoof XFF even with behind_proxy=true.
        assert_eq!(proxy.resolve("198.51.100.7".parse::<IpAddr>().unwrap(), &h1), "198.51.100.7".parse::<IpAddr>().unwrap());
        // From trusted loopback proxy -> rightmost non-trusted hop (ignores spoofed 1.1.1.1 leftmost if proxy prepended after? Here proxy appended 127.0.0.1 at end -> skips 127.0.0.1, picks 203.0.113.50 real client appended by proxy, ignores client-supplied 1.1.1.1 on the left).
        assert_eq!(proxy.resolve("127.0.0.1".parse().unwrap(), &h1), "203.0.113.50".parse::<IpAddr>().unwrap());
    }

    #[test]
    fn login_rate_limit_per_ip_locks_at_six_and_clear_resets() {
        let lim = LoginLimiter::default();
        let ip_a: IpAddr = "203.0.113.1".parse().unwrap();
        let ip_b: IpAddr = "203.0.113.2".parse().unwrap();
        let t0 = Instant::now();
        for i in 1..=5 {
            assert!(!lim.record_failure(ip_a, t0), "attempt {i} not locked yet");
            assert!(lim.lock_remaining(ip_a, t0).is_none());
        }
        assert!(lim.record_failure(ip_a, t0));
        assert!(lim.lock_remaining(ip_a, t0).is_some(), "6th attempt locks IP A");
        assert!(lim.lock_remaining(ip_b, t0).is_none(), "IP B unaffected");
        lim.clear(ip_a, t0);
        assert!(lim.lock_remaining(ip_a, t0).is_none(), "clear after valid login resets bucket");
    }
}
