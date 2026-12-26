//! Brakes against abuse, per address and in total.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv6Addr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Debug, Clone)]
pub struct Limits {
    pub connections_per_ip: usize,
    /// Connection attempts in a row from one address; after that, one per second.
    pub attempts_per_ip: u32,
    pub new_users_per_ip_hour: u32,
    pub new_servers_per_ip_hour: u32,
    pub users: i64,
    pub servers: i64,
    /// Time someone in the call has to answer a key change.
    pub commit_timeout: Duration,
}

impl Default for Limits {
    /// Generous on purpose: behind some Docker hosting panels, everyone arrives with the same
    /// address, and a group of friends must not run into these.
    fn default() -> Self {
        Self {
            connections_per_ip: 64,
            attempts_per_ip: 60,
            new_users_per_ip_hour: 40,
            new_servers_per_ip_hour: 20,
            users: 20_000,
            servers: 5_000,
            commit_timeout: Duration::from_secs(10),
        }
    }
}

/// Token bucket: up to `burst` at once, refilled at `per_sec`.
pub struct RateLimit {
    per_sec: f64,
    burst: f64,
    tokens: f64,
    last: Instant,
}

impl RateLimit {
    pub fn new(per_sec: f64, burst: f64) -> Self {
        Self { per_sec, burst, tokens: burst, last: Instant::now() }
    }

    fn refill(&mut self) {
        let now = Instant::now();
        self.tokens = (self.tokens + (now - self.last).as_secs_f64() * self.per_sec).min(self.burst);
        self.last = now;
    }

    pub fn allow(&mut self) -> bool {
        self.refill();
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }

    /// Takes what was already used, even beyond what is there, and says how long to wait to pay it back.
    pub fn spend(&mut self, amount: f64) -> Duration {
        self.refill();
        self.tokens -= amount;
        Duration::from_secs_f64((-self.tokens / self.per_sec).max(0.0))
    }

    fn is_full(&mut self) -> bool {
        self.refill();
        self.tokens >= self.burst
    }
}

struct Address {
    open: usize,
    attempts: RateLimit,
    users: RateLimit,
    servers: RateLimit,
}

/// Number of addresses in the table from which sweeping it is worthwhile.
const SWEEP_AT: usize = 4096;

pub struct Gate {
    pub limits: Limits,
    addresses: Mutex<Table>,
}

struct Table {
    map: HashMap<IpAddr, Address>,
    /// Size that triggers the next sweep.
    sweep_at: usize,
}

/// An open connection; dropping it frees the address's slot.
pub struct Permit {
    gate: Arc<Gate>,
    ip: IpAddr,
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Some(address) = self.gate.addresses.lock().unwrap().map.get_mut(&self.ip) {
            address.open -= 1;
        }
    }
}

/// In IPv6 each person gets a whole block, so the limit applies to the /64.
fn block(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let [a, b, c, d, ..] = v6.segments();
            IpAddr::V6(Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0))
        }
        v4 => v4,
    }
}

impl Gate {
    pub fn new(limits: Limits) -> Self {
        Self { limits, addresses: Mutex::new(Table { map: HashMap::new(), sweep_at: SWEEP_AT }) }
    }

    fn with<T>(&self, ip: IpAddr, f: impl FnOnce(&mut Address) -> T) -> T {
        let hourly = |n: u32| RateLimit::new(f64::from(n) / 3600.0, f64::from(n));
        let mut table = self.addresses.lock().unwrap();
        // Forgets those with no connection or history, so the table doesn't grow forever. The next
        // sweep only comes once it doubles, to avoid walking it on every attempt.
        if table.map.len() >= table.sweep_at {
            table.map.retain(|_, a| {
                a.open > 0 || !(a.attempts.is_full() && a.users.is_full() && a.servers.is_full())
            });
            table.sweep_at = (table.map.len() * 2).max(SWEEP_AT);
        }
        let address = table.map.entry(block(ip)).or_insert_with(|| Address {
            open: 0,
            attempts: RateLimit::new(1.0, f64::from(self.limits.attempts_per_ip)),
            users: hourly(self.limits.new_users_per_ip_hour),
            servers: hourly(self.limits.new_servers_per_ip_hour),
        });
        f(address)
    }

    pub fn enter(self: &Arc<Self>, ip: IpAddr) -> Option<Permit> {
        let allowed = self.with(ip, |a| {
            let allowed = a.attempts.allow() && a.open < self.limits.connections_per_ip;
            if allowed {
                a.open += 1;
            }
            allowed
        });
        allowed.then(|| Permit { gate: self.clone(), ip: block(ip) })
    }

    pub fn new_user(&self, ip: IpAddr) -> bool {
        self.with(ip, |a| a.users.allow())
    }

    pub fn new_server(&self, ip: IpAddr) -> bool {
        self.with(ip, |a| a.servers.allow())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_per_address() {
        let gate = Arc::new(Gate::new(Limits { connections_per_ip: 2, attempts_per_ip: 4, ..Default::default() }));
        let (one, other) = ("10.0.0.1".parse().unwrap(), "10.0.0.2".parse().unwrap());
        let first = gate.enter(one).unwrap();
        let _second = gate.enter(one).unwrap();
        assert!(gate.enter(one).is_none(), "too many connections");
        assert!(gate.enter(other).is_some(), "another address is not affected");
        drop(first);
        assert!(gate.enter(one).is_some());
        assert!(gate.enter(one).is_none(), "too many attempts");
    }

    #[test]
    fn groups_the_ipv6_block() {
        let a: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        assert_eq!(block(a), block(b));
        assert_ne!(block(a), block("2001:db8:1:3::1".parse().unwrap()));
        assert_eq!(block("::ffff:10.0.0.1".parse().unwrap()), "10.0.0.1".parse::<IpAddr>().unwrap());
    }
}
