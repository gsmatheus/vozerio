//! What the network tests share.

#![allow(dead_code)]

use ed25519_dalek::SigningKey;
use std::{net::SocketAddr, path::PathBuf, time::Duration};
use tokio::time::{sleep, timeout};
use vozerio_client_core::{
    Client, View,
    net::{self, Link},
};
use vozerio_protocol::*;
pub use vozerio_server::Limits;

pub struct Dir(pub PathBuf);

impl Dir {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vozerio-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A real server on a free port.
pub fn server(dir: &Dir, limits: Limits) -> String {
    let bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let config = vozerio_server::Config { bind, data_dir: dir.0.join("server"), limits };
    let server = vozerio_server::Server::bind(config).unwrap();
    let addr = server.local_addr().unwrap().to_string();
    tokio::spawn(server.run(std::future::pending()));
    addr
}

pub fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

pub async fn join(addr: &str, n: u8, name: &str) -> Link {
    net::connect(addr, &key(n), name, None).await.unwrap()
}

pub async fn send(link: &mut Link, msg: ClientMsg) {
    write_msg(&mut link.send, &msg).await.unwrap();
}

/// A request for a new server, with a key that is just bytes to the server, and what joins it.
pub fn new_server() -> (ClientMsg, LookupId) {
    static MADE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let mut lookup = LookupId::default();
    lookup[..4].copy_from_slice(&MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed).to_be_bytes());
    let invitation = Invitation { lookup, envelope: vec![0; 90] };
    let key = Rekey { space: [1; 16], epoch: 1, invitation };
    (ClientMsg::CreateServer { name: "Home".into(), color: ServerColor::Ipe, key }, lookup)
}

pub fn enter(group: GroupId) -> ClientMsg {
    ClientMsg::EnterGroup { group, attempt: 1, join: Vec::new() }
}

/// Reads until the message of interest arrives.
pub async fn next<T>(link: &mut Link, pick: impl Fn(ServerMsg) -> Option<T>) -> T {
    timeout(Duration::from_secs(5), async {
        loop {
            if let Some(found) = pick(read_msg(&mut link.recv, MAX_SERVER_MSG).await.unwrap()) {
                return found;
            }
        }
    })
    .await
    .expect("the expected message did not arrive")
}

pub async fn state_where(link: &mut Link, ok: impl Fn(&Snapshot) -> bool) -> Snapshot {
    next(link, |m| match m {
        ServerMsg::State(s) if ok(&s) => Some(s),
        _ => None,
    })
    .await
}

pub async fn refusal(link: &mut Link) -> Refusal {
    next(link, |m| match m {
        ServerMsg::CallRefused { reason, .. } => Some(reason),
        _ => None,
    })
    .await
}

/// An app like the one people use, without opening a microphone or speakers.
pub fn app(dir: &Dir, addr: &str, n: u8, name: &str) -> Client {
    let home = dir.0.join(name);
    std::fs::create_dir_all(&home).unwrap();
    let client = Client::start(key(n), &home, || {}).unwrap();
    client.audio.no_devices.store(true, std::sync::atomic::Ordering::Relaxed);
    client.connect(addr, name, None);
    client
}

pub async fn wait(client: &Client, what: &str, ok: impl Fn(&View) -> bool) -> View {
    timeout(Duration::from_secs(10), async {
        loop {
            let view = client.view();
            if ok(&view) {
                return view;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("did not happen: {what}\n{:#?}", client.view()))
}
