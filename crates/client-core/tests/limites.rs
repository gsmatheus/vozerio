//! Freios do servidor contra abuso, vistos de fora.

mod comum;

use comum::*;
use std::time::Duration;
use tokio::time::sleep;
use vozerio_client_core::net::{self, ConnectError, Link};
use vozerio_protocol::*;

async fn try_join(addr: &str, n: u8) -> Result<Link, ConnectError> {
    net::connect(addr, &key(n), "Alguém", None).await
}

fn rejected(result: Result<Link, ConnectError>) -> String {
    match result {
        Err(ConnectError::Fatal(reason)) => reason,
        Err(other) => panic!("esperava recusa do servidor, veio {other:?}"),
        Ok(_) => panic!("entrou quando devia ser recusado"),
    }
}

async fn error(link: &mut Link) -> String {
    next(link, |m| match m {
        ServerMsg::Error(reason) => Some(reason),
        _ => None,
    })
    .await
}

fn create() -> ClientMsg {
    ClientMsg::CreateServer { name: "Casa".into(), color: ServerColor::Ipe }
}

#[tokio::test(flavor = "multi_thread")]
async fn conexoes_demais_do_mesmo_endereco() {
    let dir = Dir::new("conexoes");
    let addr = server(&dir, Limits { connections_per_ip: 2, ..Default::default() });
    let first = join(&addr, 1, "Um").await;
    let _second = join(&addr, 2, "Dois").await;
    assert!(try_join(&addr, 3).await.is_err(), "terceira conexão aberta");
    first.conn.close(0u32.into(), b"");
    sleep(Duration::from_millis(500)).await;
    assert!(try_join(&addr, 3).await.is_ok(), "a vaga volta quando alguém sai");
}

#[tokio::test(flavor = "multi_thread")]
async fn tentativas_demais_do_mesmo_endereco() {
    let dir = Dir::new("tentativas");
    let addr = server(&dir, Limits { attempts_per_ip: 3, ..Default::default() });
    for _ in 0..3 {
        join(&addr, 1, "Um").await.conn.close(0u32.into(), b"");
    }
    assert!(try_join(&addr, 1).await.is_err(), "quarta tentativa seguida");
}

#[tokio::test(flavor = "multi_thread")]
async fn ids_novos_por_endereco_e_no_total() {
    let dir = Dir::new("ids");
    let addr = server(&dir, Limits { new_users_per_ip_hour: 1, ..Default::default() });
    join(&addr, 1, "Um").await.conn.close(0u32.into(), b"");
    assert!(rejected(try_join(&addr, 2).await).contains("Muitos IDs novos"));
    // Quem o servidor já conhece não conta.
    assert!(try_join(&addr, 1).await.is_ok());

    let dir = Dir::new("teto-ids");
    let addr = server(&dir, Limits { users: 1, ..Default::default() });
    let _first = join(&addr, 1, "Um").await;
    assert!(rejected(try_join(&addr, 2).await).contains("não aceita mais pessoas"));
}

#[tokio::test(flavor = "multi_thread")]
async fn servidores_novos_por_endereco_e_no_total() {
    let dir = Dir::new("criar");
    let addr = server(&dir, Limits { new_servers_per_ip_hour: 1, ..Default::default() });
    let mut one = join(&addr, 1, "Um").await;
    send(&mut one, create()).await;
    state_where(&mut one, |s| s.servers.len() == 1).await;
    send(&mut one, create()).await;
    assert!(error(&mut one).await.contains("Muitos servidores"));

    let dir = Dir::new("teto-servidores");
    let addr = server(&dir, Limits { servers: 1, ..Default::default() });
    let mut one = join(&addr, 1, "Um").await;
    send(&mut one, create()).await;
    state_where(&mut one, |s| s.servers.len() == 1).await;
    send(&mut one, create()).await;
    assert!(error(&mut one).await.contains("não aceita mais servidores"));
}

/// Quem não faz a troca de chaves não pode deixar os outros esperando para sempre.
#[tokio::test(flavor = "multi_thread")]
async fn quem_nao_responde_a_troca_de_chaves_sai() {
    let dir = Dir::new("parado");
    let addr = server(&dir, Limits { commit_timeout: Duration::from_millis(400), ..Default::default() });
    let mut one = join(&addr, 1, "Um").await;
    send(&mut one, create()).await;
    let s = state_where(&mut one, |s| !s.servers.is_empty()).await;
    let (invite, group) = (s.servers[0].invite.clone(), s.servers[0].groups[0].id);
    let mut two = join(&addr, 2, "Dois").await;
    send(&mut two, ClientMsg::JoinServer { invite }).await;
    state_where(&mut two, |s| !s.servers.is_empty()).await;

    send(&mut one, enter(group)).await;
    next(&mut one, |m| matches!(m, ServerMsg::CallStart { .. }).then_some(())).await;
    send(&mut two, enter(group)).await;
    next(&mut one, |m| matches!(m, ServerMsg::CallChange { .. }).then_some(())).await;

    assert!(refusal(&mut one).await.contains("não respondeu"));
    // A chamada recomeça com quem ficou.
    next(&mut two, |m| matches!(m, ServerMsg::CallStart { .. }).then_some(())).await;
}
