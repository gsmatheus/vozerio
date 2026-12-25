//! Freios contra abuso, por endereço e no total.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv6Addr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Debug, Clone)]
pub struct Limits {
    pub connections_per_ip: usize,
    /// Tentativas seguidas de conexão de um mesmo endereço; depois, uma por segundo.
    pub attempts_per_ip: u32,
    pub new_users_per_ip_hour: u32,
    pub new_servers_per_ip_hour: u32,
    pub users: i64,
    pub servers: i64,
    /// Prazo para quem está na chamada responder a uma troca de chaves.
    pub commit_timeout: Duration,
}

impl Default for Limits {
    /// Folgados de propósito: atrás de alguns painéis com Docker, todo mundo chega com o mesmo
    /// endereço, e um grupo de amigos não pode esbarrar neles.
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

/// Balde de fichas: até `burst` de uma vez, repostas a `per_sec`.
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

/// A partir de quantos endereços na tabela vale a pena limpá-la.
const SWEEP_AT: usize = 4096;

pub struct Gate {
    pub limits: Limits,
    addresses: Mutex<Table>,
}

struct Table {
    map: HashMap<IpAddr, Address>,
    /// Tamanho que dispara a próxima limpeza.
    sweep_at: usize,
}

/// Uma conexão aberta; ao ser descartada, libera a vaga do endereço.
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

/// Em IPv6 cada pessoa recebe um bloco inteiro, então o limite vale para o /64.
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
        // Esquece quem não tem conexão nem histórico, para a tabela não crescer sem fim. A próxima
        // limpeza só vem quando ela dobrar, para não percorrê-la a cada tentativa.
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
    fn limita_por_endereco() {
        let gate = Arc::new(Gate::new(Limits { connections_per_ip: 2, attempts_per_ip: 4, ..Default::default() }));
        let (one, other) = ("10.0.0.1".parse().unwrap(), "10.0.0.2".parse().unwrap());
        let first = gate.enter(one).unwrap();
        let _second = gate.enter(one).unwrap();
        assert!(gate.enter(one).is_none(), "conexões demais");
        assert!(gate.enter(other).is_some(), "outro endereço não é afetado");
        drop(first);
        assert!(gate.enter(one).is_some());
        assert!(gate.enter(one).is_none(), "tentativas demais");
    }

    #[test]
    fn junta_o_bloco_ipv6() {
        let a: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        assert_eq!(block(a), block(b));
        assert_ne!(block(a), block("2001:db8:1:3::1".parse().unwrap()));
        assert_eq!(block("::ffff:10.0.0.1".parse().unwrap()), "10.0.0.1".parse::<IpAddr>().unwrap());
    }
}
