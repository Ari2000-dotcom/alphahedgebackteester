//! How much one internet address may use, so that nobody can take the server away from the others.

use axum::http::HeaderMap;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const DAY: Duration = Duration::from_secs(24 * 3600);
/// High, because a mobile network or an office can have many people behind one address.
const STARTS: u32 = 5000;

#[derive(Default)]
struct Used {
    bytes: u64,
    starts: u32,
}

pub struct Limits {
    bytes: u64,
    /// Starts afresh every 24 hours.
    used: Mutex<(Instant, HashMap<String, Used>)>,
}

/// The visitor's address as told by Caddy, which replaces whatever the visitor sends. Home connections get a whole block of
/// IPv6 addresses, so only the first half counts.
pub fn address(h: &HeaderMap) -> String {
    let ip = h.get("x-forwarded-for").and_then(|v| v.to_str().ok()?.rsplit(',').next()?.trim().parse::<IpAddr>().ok());
    match ip {
        Some(IpAddr::V6(ip)) if ip.to_ipv4_mapped().is_none() => format!("{:x?}", &ip.segments()[..4]),
        Some(ip) => ip.to_string(),
        None => "this computer".into(),
    }
}

impl Limits {
    pub fn new(gigabytes: f64) -> Self {
        Self { bytes: (gigabytes * 1e9) as u64, used: Mutex::new((Instant::now(), HashMap::new())) }
    }

    fn with<T>(&self, who: &str, f: impl FnOnce(&mut Used) -> T) -> T {
        let mut u = self.used.lock().unwrap_or_else(|e| e.into_inner());
        if u.0.elapsed() > DAY {
            *u = (Instant::now(), HashMap::new());
        }
        f(u.1.entry(who.into()).or_default())
    }

    /// False if this address has had its share of prices for today.
    pub fn send(&self, who: &str, bytes: u64) -> bool {
        self.with(who, |u| {
            let ok = u.bytes + bytes <= self.bytes;
            if ok {
                u.bytes += bytes;
            }
            ok
        })
    }

    pub fn start(&self, who: &str) -> bool {
        self.with(who, |u| {
            u.starts += 1;
            u.starts <= STARTS
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_address_has_its_own_share() {
        let l = Limits::new(1e-6);
        assert!(l.send("a", 600) && !l.send("a", 600) && l.send("a", 400) && l.send("b", 1000));
        let from = |s: &str| address(&HeaderMap::from_iter([("x-forwarded-for".parse().unwrap(), s.parse().unwrap())]));
        assert_eq!(from("9.9.9.9, 1.2.3.4"), "1.2.3.4");
        assert_eq!(from("2001:db8:1:2:3::4"), from("2001:db8:1:2:9::9"));
        assert_ne!(from("2001:db8:1:2:3::4"), from("2001:db8:1:3:3::4"));
    }
}
