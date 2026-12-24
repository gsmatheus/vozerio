//! Servidor real e pessoas reais, pela rede local, sem placa de som.

use bytes::Bytes;
use ed25519_dalek::{Signer, SigningKey};
use std::{net::SocketAddr, path::PathBuf, time::Duration};
use tokio::time::timeout;
use vozerio_client_core::net::{self, ConnectError, Link};
use vozerio_protocol::*;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vozerio-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn server(dir: &Dir) -> String {
    let bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let server =
        vozerio_server::Server::bind(vozerio_server::Config { bind, data_dir: dir.0.clone() }).unwrap();
    let addr = server.local_addr().unwrap().to_string();
    tokio::spawn(server.run(std::future::pending()));
    addr
}

fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

async fn join(addr: &str, n: u8, name: &str) -> Link {
    net::connect(addr, &key(n), name, None).await.unwrap()
}

async fn send(link: &mut Link, msg: ClientMsg) {
    write_msg(&mut link.send, &msg).await.unwrap();
}

async fn state_where(link: &mut Link, ok: impl Fn(&Snapshot) -> bool) -> Snapshot {
    timeout(Duration::from_secs(5), async {
        loop {
            if let ServerMsg::State(s) = read_msg(&mut link.recv, MAX_SERVER_MSG).await.unwrap()
                && ok(&s)
            {
                return s;
            }
        }
    })
    .await
    .expect("o estado esperado não chegou")
}

async fn speaking(link: &mut Link) -> Vec<SpeakerId> {
    timeout(Duration::from_secs(5), async {
        loop {
            if let ServerMsg::Speaking(s) = read_msg(&mut link.recv, MAX_SERVER_MSG).await.unwrap() {
                return s;
            }
        }
    })
    .await
    .expect("o aviso de fala não chegou")
}

async fn error(link: &mut Link) -> String {
    timeout(Duration::from_secs(5), async {
        loop {
            if let ServerMsg::Error(e) = read_msg(&mut link.recv, MAX_SERVER_MSG).await.unwrap() {
                return e;
            }
        }
    })
    .await
    .expect("o erro esperado não chegou")
}

fn people(s: &Snapshot) -> usize {
    s.servers.iter().flat_map(|s| &s.groups).map(|g| g.participants.len()).sum()
}

async fn hears(link: &Link) -> Option<Bytes> {
    timeout(Duration::from_millis(300), link.conn.read_datagram()).await.ok().map(|r| r.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn chamada_entre_tres_pessoas() {
    let dir = Dir::new("chamada");
    let addr = server(&dir);
    let mut ana = join(&addr, 1, "Ana").await;
    let mut bia = join(&addr, 2, "Bia").await;
    let mut caio = join(&addr, 3, "Caio").await;

    send(&mut ana, ClientMsg::CreateServer { name: "Casa".into(), color: ServerColor::Ipe }).await;
    let s = state_where(&mut ana, |s| !s.servers.is_empty()).await;
    let (server, group, invite) = (s.servers[0].id, s.servers[0].groups[0].id, s.servers[0].invite.clone());

    // Sem convite não dá para entrar no grupo.
    send(&mut bia, ClientMsg::EnterGroup(group)).await;
    assert_eq!(error(&mut bia).await, "Grupo não encontrado.");

    for p in [&mut bia, &mut caio] {
        send(p, ClientMsg::JoinServer { invite: invite.clone() }).await;
        state_where(p, |s| !s.servers.is_empty()).await;
    }
    for p in [&mut ana, &mut bia] {
        send(p, ClientMsg::EnterGroup(group)).await;
    }
    for p in [&mut ana, &mut bia, &mut caio] {
        let s = state_where(p, |s| people(s) == 2).await;
        assert_eq!(s.servers[0].color, ServerColor::Ipe);
        assert_eq!(s.servers[0].groups[0].talking_for, Some(0));
    }

    // A voz da Ana chega só à Bia; Caio está no servidor, mas fora do grupo.
    let voice = Bytes::from_static(b"\0\0\0\x05opus");
    ana.conn.send_datagram(voice.clone()).unwrap();
    let got = hears(&bia).await.expect("Bia não ouviu");
    assert_eq!(got[..4], ana.speaker.to_be_bytes());
    assert_eq!(got[4..], voice);
    assert!(hears(&caio).await.is_none());
    assert!(hears(&ana).await.is_none());

    // Caio não ouve, mas vê quem fala e quando a fala acaba.
    assert_eq!(speaking(&mut caio).await, [ana.speaker]);
    assert!(speaking(&mut caio).await.is_empty());

    // O servidor também impõe o mudo e ignora quem está fora do grupo.
    send(&mut ana, ClientMsg::SetMuted(true)).await;
    state_where(&mut bia, |s| s.servers[0].groups[0].participants.iter().any(|p| p.muted)).await;
    ana.conn.send_datagram(voice.clone()).unwrap();
    caio.conn.send_datagram(voice.clone()).unwrap();
    assert!(hears(&bia).await.is_none());

    // Apagar o grupo tira todos da chamada.
    send(&mut ana, ClientMsg::CreateGroup { server, name: "Jogos".into() }).await;
    send(&mut ana, ClientMsg::DeleteGroup(group)).await;
    let s = state_where(&mut bia, |s| s.current_group.is_none() && s.servers[0].groups.len() == 1).await;
    assert_eq!(s.servers[0].groups[0].name, "Jogos");

    // Quem cai some da lista de presença.
    ana.conn.close(0u32.into(), b"");
    state_where(&mut bia, |s| s.servers[0].members.iter().filter(|m| m.online).count() == 2).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn identidade_e_certificado() {
    let dir = Dir::new("identidade");
    let addr = server(&dir);
    let first = join(&addr, 1, "Ana").await;
    let print = first.fingerprint.clone();

    // O mesmo ID em outro lugar derruba a conexão antiga.
    let second = net::connect(&addr, &key(1), "Ana", Some(&print)).await.unwrap();
    let quinn::ConnectionError::ApplicationClosed(c) = first.conn.closed().await else { panic!() };
    assert_eq!(c.error_code, CLOSE_REPLACED.into());
    assert!(second.conn.close_reason().is_none());

    // Certificado diferente do memorizado: não conecta e não insiste.
    let changed = net::connect(&addr, &key(1), "Ana", Some("00")).await;
    assert!(matches!(changed, Err(ConnectError::Changed { known, seen }) if known == "00" && seen == print));

    let no_name = net::connect(&addr, &key(4), "  ", None).await;
    assert!(matches!(no_name, Err(ConnectError::Fatal(e)) if e.contains("vazio")));
}

#[tokio::test(flavor = "multi_thread")]
async fn recusa_assinatura_falsa_ou_reaproveitada() {
    let dir = Dir::new("assinatura");
    let addr = server(&dir);
    let ana = key(1).verifying_key().to_bytes();
    let hello = |signature: Vec<u8>, version| ClientMsg::Hello { version, user: ana, signature, name: "Ana".into() };

    let (conn, _) = net::open(&addr, None).await.unwrap();
    let valid = key(1).sign(&net::session_proof(&conn, &ana).unwrap()).to_vec();
    let forged = key(2).sign(&net::session_proof(&conn, &ana).unwrap()).to_vec();
    let rejected = |r| matches!(r, Err(ConnectError::Fatal(e)) if e == "Não foi possível confirmar o seu ID.");
    assert!(rejected(net::login(&conn, &hello(forged, PROTOCOL_VERSION)).await));

    // Uma assinatura legítima, copiada de outra conexão, não serve.
    let (other, _) = net::open(&addr, None).await.unwrap();
    assert!(rejected(net::login(&other, &hello(valid, PROTOCOL_VERSION)).await));

    let (old, _) = net::open(&addr, None).await.unwrap();
    let r = net::login(&old, &hello(vec![], PROTOCOL_VERSION + 1)).await;
    assert!(matches!(r, Err(ConnectError::Fatal(e)) if e.contains("Versão incompatível")));
}
