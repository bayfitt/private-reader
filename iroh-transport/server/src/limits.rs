use std::collections::HashMap;
use std::hash::Hash;
use std::net::IpAddr;
use std::time::{Duration, Instant};

const MAX_TRACKED_IDENTITIES: usize = 4096;

#[derive(Clone, Copy, Debug)]
pub struct Rate {
    interval: Duration,
    burst: u32,
}

impl Rate {
    pub const fn per_minute(sustained: u32, burst: u32) -> Self {
        Self {
            interval: Duration::from_nanos(60_000_000_000 / sustained as u64),
            burst,
        }
    }

    fn next(self, previous: Option<Instant>, now: Instant) -> Option<Instant> {
        let next = previous.unwrap_or(now).max(now) + self.interval;
        (next.duration_since(now) <= self.interval * self.burst).then_some(next)
    }
}

#[derive(Debug)]
struct Quota<Key> {
    rate: Rate,
    deadlines: HashMap<Key, Instant>,
}

impl<Key: Eq + Hash> Quota<Key> {
    fn new(rate: Rate) -> Self {
        Self {
            rate,
            deadlines: HashMap::new(),
        }
    }

    fn next(&mut self, key: &Key, now: Instant) -> Option<Instant> {
        let previous = self.deadlines.get(key).copied();
        if previous.is_none() && self.deadlines.len() >= MAX_TRACKED_IDENTITIES {
            self.deadlines.retain(|_, deadline| *deadline > now);
            if self.deadlines.len() >= MAX_TRACKED_IDENTITIES {
                return None;
            }
        }
        self.rate.next(previous, now)
    }
}

#[derive(Debug)]
pub struct Limiter<Key> {
    global: Rate,
    global_deadline: Option<Instant>,
    keys: Quota<Key>,
    direct_ips: Option<Quota<IpAddr>>,
}

impl<Key: Eq + Hash> Limiter<Key> {
    pub fn new(global: Rate, per_key: Rate, per_direct_ip: Option<Rate>) -> Self {
        Self {
            global,
            global_deadline: None,
            keys: Quota::new(per_key),
            direct_ips: per_direct_ip.map(Quota::new),
        }
    }

    pub fn take(&mut self, key: Key, ip: Option<IpAddr>, now: Instant) -> bool {
        let Some(global_next) = self.global.next(self.global_deadline, now) else {
            return false;
        };
        let Some(key_next) = self.keys.next(&key, now) else {
            return false;
        };
        if let Some((quota, ip)) = self.direct_ips.as_mut().zip(ip) {
            let ip = ip.to_canonical();
            let Some(next) = quota.next(&ip, now) else {
                return false;
            };
            quota.deadlines.insert(ip, next);
        }
        self.keys.deadlines.insert(key, key_next);
        self.global_deadline = Some(global_next);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combines_direct_ip_key_and_global_limits_across_connections() {
        let now = Instant::now();
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        let mapped_ip: IpAddr = "::ffff:192.0.2.1".parse().unwrap();
        let mut limit = Limiter::new(
            Rate::per_minute(60, 4),
            Rate::per_minute(60, 1),
            Some(Rate::per_minute(60, 2)),
        );
        assert!(limit.take(1, Some(ip), now));
        assert!(!limit.take(1, None, now));
        assert!(limit.take(2, Some(mapped_ip), now));
        assert!(!limit.take(3, Some(ip), now));
        assert!(limit.take(3, None, now));
        assert!(limit.take(4, None, now));
        assert!(!limit.take(5, None, now));
        assert!(limit.take(1, Some(ip), now + Duration::from_secs(1)));
    }
}
