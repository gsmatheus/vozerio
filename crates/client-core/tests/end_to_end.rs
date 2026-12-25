//! Real apps talking through a real server: the keys follow who comes and goes, and what passes
//! through the server is of no use without the invite.

mod common;

use common::*;
use std::time::Duration;
use tokio::time::timeout;
use vozerio_client_core::{
    Client, Invite, JoinError, Notice, Status, View,
    e2ee::{Call, Media, mixer_id},
};
use vozerio_protocol::*;

/// Names of those shown in the group the app is in, if the call is already encrypted.
fn secured_people(view: &View) -> Vec<String> {
    let Some(current) = view.snapshot.current_group.filter(|_| view.secured) else { return Vec::new() };
    let groups = view.snapshot.servers.iter().flat_map(|s| &s.groups);
    let mut names: Vec<String> =
        groups.filter(|g| g.id == current).flat_map(|g| &g.participants).map(|p| p.name.clone()).collect();
    names.sort();
    names
}

async fn sees(client: &Client, names: &[&str]) {
    wait(client, &format!("an encrypted call with {names:?}"), |v| secured_people(v) == names).await;
}

async fn member_of_one(client: &Client) -> View {
    wait(client, "joining the server", |v| !v.snapshot.servers.is_empty()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_encrypted_call_between_apps() {
    let dir = Dir::new("apps");
    let addr = server(&dir, Limits::default());

    let ana = app(&dir, &addr, 1, "Ana");
    wait(&ana, "connecting", |v| v.fingerprint.is_some()).await;
    ana.send(ClientMsg::CreateServer { name: "Home".into(), color: ServerColor::Ipe });
    let view = member_of_one(&ana).await;
    let server = view.snapshot.servers[0].clone();
    let group = server.groups[0].id;
    // Whoever created it already has the secret and can invite.
    let invite = ana.invite_for(&server).expect("no full invite");

    let bia = app(&dir, &addr, 2, "Bia");
    wait(&bia, "connecting", |v| v.fingerprint.is_some()).await;
    assert_eq!(bia.join(&invite).unwrap(), server.invite);
    member_of_one(&bia).await;

    ana.enter_group(group);
    sees(&ana, &["Ana"]).await;
    bia.enter_group(group);
    sees(&bia, &["Ana", "Bia"]).await;
    sees(&ana, &["Ana", "Bia"]).await;

    // With only the short code, the app does not even ask to join.
    let caio = app(&dir, &addr, 3, "Caio");
    wait(&caio, "connecting", |v| v.fingerprint.is_some()).await;
    assert_eq!(caio.join(&server.invite), Err(JoinError::Incomplete));
    caio.send(ClientMsg::JoinServer { invite: server.invite.clone() });
    member_of_one(&caio).await;
    caio.enter_group(group);
    wait(&caio, "the invite notice", |v| v.notice == Some(Notice::NeedFullInvite)).await;
    assert_eq!(caio.view().snapshot.current_group, None);

    // With a made-up secret, those in the call refuse.
    let print = caio.view().fingerprint.unwrap().1;
    let eva = app(&dir, &addr, 4, "Eva");
    wait(&eva, "connecting", |v| v.fingerprint.is_some()).await;
    eva.join(&Invite::new(&server.invite, [9; 16], &print).unwrap().text()).unwrap();
    member_of_one(&eva).await;
    eva.enter_group(group);
    wait(&eva, "the refusal", |v| v.notice == Some(Notice::Refused(Refusal::OutdatedInvite))).await;
    wait(&eva, "leaving the group", |v| v.snapshot.current_group.is_none() && !v.secured).await;
    sees(&ana, &["Ana", "Bia"]).await;

    // Another server's invite is stopped before leaving the computer.
    let elsewhere = Invite::new(&server.invite, [9; 16], &"ab".repeat(32)).unwrap().text();
    assert_eq!(eva.join(&elsewhere), Err(JoinError::OtherServer));

    // More people come in, whoever made the changes leaves and returns: the keys follow.
    let davi = app(&dir, &addr, 5, "Davi");
    wait(&davi, "connecting", |v| v.fingerprint.is_some()).await;
    davi.join(&invite).unwrap();
    member_of_one(&davi).await;
    davi.enter_group(group);
    for who in [&ana, &bia, &davi] {
        sees(who, &["Ana", "Bia", "Davi"]).await;
    }
    ana.send(ClientMsg::LeaveGroup);
    sees(&bia, &["Bia", "Davi"]).await;
    sees(&davi, &["Bia", "Davi"]).await;
    ana.enter_group(group);
    for who in [&ana, &bia, &davi] {
        sees(who, &["Ana", "Bia", "Davi"]).await;
    }

    // Whoever drops leaves the keys.
    bia.disconnect();
    sees(&ana, &["Ana", "Davi"]).await;
    sees(&davi, &["Ana", "Davi"]).await;

    // Changing groups starts the keys over in the new one.
    ana.send(ClientMsg::CreateGroup { server: server.id, name: "Games".into() });
    let view = wait(&ana, "the new group", |v| v.snapshot.servers[0].groups.len() == 2).await;
    let games = view.snapshot.servers[0].groups[1].id;
    wait(&davi, "the new group", |v| v.snapshot.servers[0].groups.len() == 2).await;
    ana.enter_group(games);
    sees(&ana, &["Ana"]).await;
    sees(&davi, &["Davi"]).await;
    davi.enter_group(games);
    sees(&ana, &["Ana", "Davi"]).await;
    sees(&davi, &["Ana", "Davi"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_member_shuts_them_out() {
    let dir = Dir::new("removal");
    let addr = server(&dir, Limits::default());

    let ana = app(&dir, &addr, 1, "Ana");
    wait(&ana, "connecting", |v| v.fingerprint.is_some()).await;
    ana.send(ClientMsg::CreateServer { name: "Home".into(), color: ServerColor::Ipe });
    let server = member_of_one(&ana).await.snapshot.servers[0].clone();
    let group = server.groups[0].id;
    let old_invite = ana.invite_for(&server).expect("no full invite");

    let bia = app(&dir, &addr, 2, "Bia");
    let caio = app(&dir, &addr, 3, "Caio");
    for who in [&bia, &caio] {
        wait(who, "connecting", |v| v.fingerprint.is_some()).await;
        who.join(&old_invite).unwrap();
        member_of_one(who).await;
    }
    for who in [&ana, &bia, &caio] {
        who.enter_group(group);
    }
    for who in [&ana, &bia, &caio] {
        sees(who, &["Ana", "Bia", "Caio"]).await;
    }

    ana.send(ClientMsg::RemoveMember { server: server.id, user: key(3).verifying_key().to_bytes() });
    wait(&caio, "losing the server", |v| v.snapshot.servers.is_empty() && v.snapshot.current_group.is_none()).await;
    wait(&caio, "losing the keys", |v| !v.secured).await;
    // The call made with the old invite is closed for those who stay.
    for who in [&ana, &bia] {
        wait(who, "the call closing", |v| v.notice == Some(Notice::InviteChanged) && !v.secured).await;
        wait(who, "leaving the group", |v| v.snapshot.current_group.is_none()).await;
        who.clear_notice();
    }

    // The invite the removed person knows stops working.
    caio.join(&old_invite).unwrap();
    wait(&caio, "the refusal", |v| v.notice == Some(Notice::Refused(Refusal::InviteNotFound))).await;
    assert!(caio.view().snapshot.servers.is_empty());

    // Who stays needs the new one, which the owner now has.
    let server = ana.view().snapshot.servers[0].clone();
    let new_invite = ana.invite_for(&server).expect("no new invite");
    assert_ne!(new_invite, old_invite);
    bia.enter_group(group);
    wait(&bia, "asking for the invite", |v| v.notice == Some(Notice::NeedFullInvite)).await;
    bia.join(&new_invite).unwrap();
    ana.enter_group(group);
    sees(&ana, &["Ana"]).await;
    bia.enter_group(group);
    sees(&ana, &["Ana", "Bia"]).await;
    sees(&bia, &["Ana", "Bia"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_server_can_be_left_behind() {
    let dir = Dir::new("changed");
    let addr = server(&dir, Limits::default());
    let ana = app(&dir, &addr, 1, "Ana");
    wait(&ana, "connecting", |v| v.fingerprint.is_some()).await;

    ana.connect(&addr, "Ana", Some("another certificate".into()));
    wait(&ana, "noticing the change", |v| matches!(v.status, Status::ServerChanged { .. })).await;
    ana.disconnect();
    wait(&ana, "going back to the address", |v| matches!(v.status, Status::Offline)).await;
}

/// A participant built from the same parts as the app, to look at the bytes going by.
struct Peer {
    link: vozerio_client_core::net::Link,
    call: Call,
    media: Media,
    join: Vec<u8>,
}

async fn peer(addr: &str, n: u8, code: &str, group: GroupId) -> Peer {
    let link = join(addr, n, &format!("P{n}")).await;
    let (call, join) = Call::new(&key(n), &format!("P{n}"), group, code, &[7; 16]).unwrap();
    Peer { link, call, media: Media::default(), join }
}

fn tone() -> Vec<Vec<u8>> {
    let mut encoder = opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Voip).unwrap();
    encoder.set_vbr(false).unwrap();
    (0..5)
        .map(|frame| {
            let pcm: Vec<f32> =
                (0..960).map(|i| ((frame * 960 + i) as f32 * 440.0 / 48_000.0 * std::f32::consts::TAU).sin() * 0.5).collect();
            encoder.encode_vec_float(&pcm, 1000).unwrap()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_only_sees_encrypted_bytes() {
    let dir = Dir::new("bytes");
    let addr = server(&dir, Limits::default());
    let mut ana = join(&addr, 1, "Ana").await;
    send(&mut ana, ClientMsg::CreateServer { name: "Home".into(), color: ServerColor::Ipe }).await;
    let s = state_where(&mut ana, |s| !s.servers.is_empty()).await;
    let (code, group) = (s.servers[0].invite.clone(), s.servers[0].groups[0].id);
    drop(ana);

    let mut ana = peer(&addr, 1, &code, group).await;
    let mut bia = peer(&addr, 2, &code, group).await;
    send(&mut bia.link, ClientMsg::JoinServer { invite: code.clone() }).await;
    state_where(&mut bia.link, |s| !s.servers.is_empty()).await;

    send(&mut ana.link, ClientMsg::EnterGroup { group, attempt: 1, join: ana.join.clone() }).await;
    next(&mut ana.link, |m| matches!(m, ServerMsg::CallStart { .. }).then_some(())).await;
    ana.call.start().unwrap();
    send(&mut bia.link, ClientMsg::EnterGroup { group, attempt: 1, join: bia.join.clone() }).await;
    let (epoch, add, remove) = next(&mut ana.link, |m| match m {
        ServerMsg::CallChange { epoch, add, remove, .. } => Some((epoch, add, remove)),
        _ => None,
    })
    .await;
    let change = ana.call.commit(&add, &remove).unwrap();
    let msg = ClientMsg::CallCommit {
        group,
        epoch,
        commit: change.commit,
        welcome: change.welcome,
        refused: change.refused,
    };
    send(&mut ana.link, msg).await;
    let commit = next(&mut ana.link, |m| match m {
        ServerMsg::CallCommit { commit, mine: true, .. } => Some(commit),
        _ => None,
    })
    .await;
    ana.call.apply(&commit, true).unwrap();
    let welcome = next(&mut bia.link, |m| match m {
        ServerMsg::CallWelcome { welcome, .. } => Some(welcome),
        _ => None,
    })
    .await;
    assert!(bia.call.join(&welcome).unwrap());

    for p in [&mut ana, &mut bia] {
        p.media.rotate(&p.call).unwrap();
    }
    let ana_speaker = mixer_id(&key(1).verifying_key().to_bytes());

    let mut decoder = opus::Decoder::new(48_000, opus::Channels::Mono).unwrap();
    for (seq, frame) in tone().into_iter().enumerate() {
        let plain = [&(seq as u32).to_be_bytes()[..], &frame].concat();
        ana.link.conn.send_datagram(ana.media.seal(&plain).unwrap().into()).unwrap();
        let got = timeout(Duration::from_secs(5), bia.link.conn.read_datagram()).await.unwrap().unwrap();
        assert!(!got.windows(8).any(|w| frame.windows(8).any(|f| f == w)), "the audio went through in the open");
        let open = bia.media.open(&got).expect("whoever has the invite hears");
        assert_eq!(open, [&ana_speaker.to_be_bytes()[..], &plain].concat());
        let mut pcm = [0.0; 960];
        assert_eq!(decoder.decode_float(&open[8..], &mut pcm, false).unwrap(), 960);
        assert_eq!(bia.media.open(&got), None, "the same frame again");
    }
}
