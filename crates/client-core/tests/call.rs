//! A real server and real people over the local network, without a sound card.

mod common;

use bytes::Bytes;
use common::*;
use ed25519_dalek::Signer;
use std::time::Duration;
use tokio::time::timeout;
use vozerio_client_core::{
    Failure,
    net::{self, ConnectError, Link},
};
use vozerio_protocol::*;

async fn speaking(link: &mut Link) -> Vec<SpeakerId> {
    next(link, |m| match m {
        ServerMsg::Speaking(s) => Some(s),
        _ => None,
    })
    .await
}

fn people(s: &Snapshot) -> usize {
    s.servers.iter().flat_map(|s| &s.groups).map(|g| g.participants.len()).sum()
}

async fn hears(link: &Link) -> Option<Bytes> {
    timeout(Duration::from_millis(300), link.conn.read_datagram()).await.ok().map(|r| r.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_between_three_people() {
    let dir = Dir::new("call");
    let addr = server(&dir, Limits::default());
    let mut ana = join(&addr, 1, "Ana").await;
    let mut bia = join(&addr, 2, "Bia").await;
    let mut caio = join(&addr, 3, "Caio").await;

    send(&mut ana, ClientMsg::CreateServer { name: "Home".into(), color: ServerColor::Ipe }).await;
    let s = state_where(&mut ana, |s| !s.servers.is_empty()).await;
    let (server, group, invite) = (s.servers[0].id, s.servers[0].groups[0].id, s.servers[0].invite.clone());

    // Without an invite there is no joining the group.
    send(&mut bia, enter(group)).await;
    assert_eq!(refusal(&mut bia).await, Refusal::GroupNotFound);

    for p in [&mut bia, &mut caio] {
        send(p, ClientMsg::JoinServer { invite: invite.clone() }).await;
        state_where(p, |s| !s.servers.is_empty()).await;
    }
    for p in [&mut ana, &mut bia] {
        send(p, enter(group)).await;
    }
    for p in [&mut ana, &mut bia, &mut caio] {
        let s = state_where(p, |s| people(s) == 2).await;
        assert_eq!(s.servers[0].color, ServerColor::Ipe);
        assert_eq!(s.servers[0].groups[0].talking_for, Some(0));
    }

    // Ana's voice reaches only Bia; Caio is in the server but not in the group.
    // Open marks and the rest encrypted: to the server they are just bytes.
    let voice = Bytes::from_static(b"\0encrypted");
    ana.conn.send_datagram(voice.clone()).unwrap();
    let got = hears(&bia).await.expect("Bia did not hear");
    assert_eq!(got[..4], ana.speaker.to_be_bytes());
    assert_eq!(got[4..], voice);
    assert!(hears(&caio).await.is_none());
    assert!(hears(&ana).await.is_none());

    // Caio does not hear, but sees who speaks and when the speech ends.
    assert_eq!(speaking(&mut caio).await, [ana.speaker]);
    assert!(speaking(&mut caio).await.is_empty());

    // The server also enforces mute and ignores whoever is outside the group.
    send(&mut ana, ClientMsg::SetMuted(true)).await;
    state_where(&mut bia, |s| s.servers[0].groups[0].participants.iter().any(|p| p.muted)).await;
    ana.conn.send_datagram(voice.clone()).unwrap();
    caio.conn.send_datagram(voice.clone()).unwrap();
    assert!(hears(&bia).await.is_none());

    // Deleting the group takes everyone out of the call.
    send(&mut ana, ClientMsg::CreateGroup { server, name: "Games".into() }).await;
    send(&mut ana, ClientMsg::DeleteGroup(group)).await;
    let s = state_where(&mut bia, |s| s.current_group.is_none() && s.servers[0].groups.len() == 1).await;
    assert_eq!(s.servers[0].groups[0].name, "Games");

    // Whoever drops leaves the presence list.
    ana.conn.close(0u32.into(), b"");
    state_where(&mut bia, |s| s.servers[0].members.iter().filter(|m| m.online).count() == 2).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn identity_and_certificate() {
    let dir = Dir::new("identity");
    let addr = server(&dir, Limits::default());
    let first = join(&addr, 1, "Ana").await;
    let print = first.fingerprint.clone();

    // The same ID elsewhere drops the old connection.
    let second = net::connect(&addr, &key(1), "Ana", Some(&print)).await.unwrap();
    let quinn::ConnectionError::ApplicationClosed(c) = first.conn.closed().await else { panic!() };
    assert_eq!(c.error_code, CLOSE_REPLACED.into());
    assert!(second.conn.close_reason().is_none());

    // A certificate other than the remembered one: no connection and no retrying.
    let changed = net::connect(&addr, &key(1), "Ana", Some("00")).await;
    assert!(matches!(changed, Err(ConnectError::Changed { known, seen }) if known == "00" && seen == print));

    let no_name = net::connect(&addr, &key(4), "  ", None).await;
    assert!(matches!(no_name, Err(ConnectError::Fatal(Failure::Refused(Refusal::EmptyName)))));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forged_or_reused_signature_is_refused() {
    let dir = Dir::new("signature");
    let addr = server(&dir, Limits::default());
    let ana = key(1).verifying_key().to_bytes();
    let hello = |signature: Vec<u8>, version| ClientMsg::Hello { version, user: ana, signature, name: "Ana".into() };

    let (conn, _) = net::open(&addr, None).await.unwrap();
    let valid = key(1).sign(&net::session_proof(&conn, &ana).unwrap()).to_bytes().to_vec();
    let forged = key(2).sign(&net::session_proof(&conn, &ana).unwrap()).to_bytes().to_vec();
    let rejected = |r| matches!(r, Err(ConnectError::Fatal(Failure::Refused(Refusal::UnconfirmedId))));
    assert!(rejected(net::login(&conn, &hello(forged, PROTOCOL_VERSION)).await));

    // A legitimate signature, copied from another connection, will not do.
    let (other, _) = net::open(&addr, None).await.unwrap();
    assert!(rejected(net::login(&other, &hello(valid, PROTOCOL_VERSION)).await));

    let (old, _) = net::open(&addr, None).await.unwrap();
    let r = net::login(&old, &hello(vec![], PROTOCOL_VERSION + 1)).await;
    assert!(matches!(r, Err(ConnectError::Fatal(Failure::VersionMismatch))));
}
