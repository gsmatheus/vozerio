//! The server's brakes against abuse, seen from outside.

mod common;

use common::*;
use std::time::Duration;
use tokio::time::sleep;
use vozerio_client_core::{
    Failure,
    net::{self, ConnectError, Link},
};
use vozerio_protocol::*;

async fn try_join(addr: &str, n: u8) -> Result<Link, ConnectError> {
    net::connect(addr, &key(n), "Someone", None).await
}

fn rejected(result: Result<Link, ConnectError>) -> Refusal {
    match result {
        Err(ConnectError::Fatal(Failure::Refused(reason))) => reason,
        Err(other) => panic!("expected the server to refuse, got {other:?}"),
        Ok(_) => panic!("got in when it should have been refused"),
    }
}

async fn error(link: &mut Link) -> Refusal {
    next(link, |m| match m {
        ServerMsg::Error(reason) => Some(reason),
        _ => None,
    })
    .await
}

fn create() -> ClientMsg {
    ClientMsg::CreateServer { name: "Home".into(), color: ServerColor::Ipe }
}

#[tokio::test(flavor = "multi_thread")]
async fn too_many_connections_from_one_address() {
    let dir = Dir::new("connections");
    let addr = server(&dir, Limits { connections_per_ip: 2, ..Default::default() });
    let first = join(&addr, 1, "One").await;
    let _second = join(&addr, 2, "Two").await;
    assert!(try_join(&addr, 3).await.is_err(), "a third open connection");
    first.conn.close(0u32.into(), b"");
    sleep(Duration::from_millis(500)).await;
    assert!(try_join(&addr, 3).await.is_ok(), "the place comes back when someone leaves");
}

#[tokio::test(flavor = "multi_thread")]
async fn too_many_attempts_from_one_address() {
    let dir = Dir::new("attempts");
    let addr = server(&dir, Limits { attempts_per_ip: 3, ..Default::default() });
    for _ in 0..3 {
        join(&addr, 1, "One").await.conn.close(0u32.into(), b"");
    }
    assert!(try_join(&addr, 1).await.is_err(), "a fourth attempt in a row");
}

#[tokio::test(flavor = "multi_thread")]
async fn new_ids_per_address_and_in_total() {
    let dir = Dir::new("ids");
    let addr = server(&dir, Limits { new_users_per_ip_hour: 1, ..Default::default() });
    join(&addr, 1, "One").await.conn.close(0u32.into(), b"");
    assert_eq!(rejected(try_join(&addr, 2).await), Refusal::TooManyNewIds);
    // Whoever the server already knows does not count.
    assert!(try_join(&addr, 1).await.is_ok());

    let dir = Dir::new("id-cap");
    let addr = server(&dir, Limits { users: 1, ..Default::default() });
    let _first = join(&addr, 1, "One").await;
    assert_eq!(rejected(try_join(&addr, 2).await), Refusal::NoNewPeople);
}

#[tokio::test(flavor = "multi_thread")]
async fn new_servers_per_address_and_in_total() {
    let dir = Dir::new("create");
    let addr = server(&dir, Limits { new_servers_per_ip_hour: 1, ..Default::default() });
    let mut one = join(&addr, 1, "One").await;
    send(&mut one, create()).await;
    state_where(&mut one, |s| s.servers.len() == 1).await;
    send(&mut one, create()).await;
    assert_eq!(error(&mut one).await, Refusal::TooManyNewServers);

    let dir = Dir::new("server-cap");
    let addr = server(&dir, Limits { servers: 1, ..Default::default() });
    let mut one = join(&addr, 1, "One").await;
    send(&mut one, create()).await;
    state_where(&mut one, |s| s.servers.len() == 1).await;
    send(&mut one, create()).await;
    assert_eq!(error(&mut one).await, Refusal::NoNewServers);
}

/// Whoever does not make the key exchange cannot keep the others waiting forever.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_ignores_the_key_exchange_is_dropped() {
    let dir = Dir::new("stalled");
    let addr = server(&dir, Limits { commit_timeout: Duration::from_millis(400), ..Default::default() });
    let mut one = join(&addr, 1, "One").await;
    send(&mut one, create()).await;
    let s = state_where(&mut one, |s| !s.servers.is_empty()).await;
    let (invite, group) = (s.servers[0].invite.clone(), s.servers[0].groups[0].id);
    let mut two = join(&addr, 2, "Two").await;
    send(&mut two, ClientMsg::JoinServer { invite }).await;
    state_where(&mut two, |s| !s.servers.is_empty()).await;

    send(&mut one, enter(group)).await;
    next(&mut one, |m| matches!(m, ServerMsg::CallStart { .. }).then_some(())).await;
    send(&mut two, enter(group)).await;
    next(&mut one, |m| matches!(m, ServerMsg::CallChange { .. }).then_some(())).await;

    assert_eq!(refusal(&mut one).await, Refusal::KeyExchangeTimeout);
    // The call starts over with those who stayed.
    next(&mut two, |m| matches!(m, ServerMsg::CallStart { .. }).then_some(())).await;
}
