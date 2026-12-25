//! Real apps talking through a real server: the keys follow who comes and goes, and what passes
//! through the server is of no use without the server's key.

mod common;

use common::*;
use std::time::Duration;
use tokio::time::timeout;
use vozerio_client_core::{
    Client, JoinError, Notice, Status, View,
    e2ee::{Call, Media, mixer_id},
    invite::{CodeKeys, parse_code},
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

async fn connected(dir: &Dir, addr: &str, n: u8, name: &str) -> Client {
    let client = app(dir, addr, n, name);
    wait(&client, "connecting", |v| v.fingerprint.is_some()).await;
    client
}

/// The invite code this app holds for its server, once it has it.
async fn code_of(client: &Client) -> String {
    wait(client, "having the code", |v| v.snapshot.servers.first().is_some_and(|s| client.code_for(s).is_some())).await;
    client.code_for(&client.view().snapshot.servers[0]).unwrap()
}

/// Joins with a code and waits for the key to open.
async fn joins(client: &Client, code: &str) {
    client.join(code).unwrap();
    assert_eq!(code_of(client).await, code);
}

/// The code changed and this app got the new one without anyone typing it.
async fn follows(client: &Client, code: &str) {
    wait(client, "the new code arriving", |v| {
        v.snapshot.servers.first().is_some_and(|s| client.code_for(s).as_deref() == Some(code))
    })
    .await;
}

/// The code of the app's server, once it is no longer `old`.
async fn new_code_after(client: &Client, old: &str) -> String {
    wait(client, "the code changing", |v| {
        v.snapshot.servers.first().is_some_and(|s| client.code_for(s).is_some_and(|c| c != old))
    })
    .await;
    client.code_for(&client.view().snapshot.servers[0]).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_encrypted_call_between_apps() {
    let dir = Dir::new("apps");
    let addr = server(&dir, Limits::default());

    let ana = connected(&dir, &addr, 1, "Ana").await;
    ana.create_server("Home", ServerColor::Ipe);
    let view = member_of_one(&ana).await;
    let server = view.snapshot.servers[0].clone();
    let group = server.groups[0].id;
    let code = code_of(&ana).await;
    assert_eq!(code.len(), 14, "{code}");

    let bia = connected(&dir, &addr, 2, "Bia").await;
    // Typed by hand: in lowercase and with spaces.
    bia.join(&code.to_lowercase().replace('-', " ")).unwrap();
    assert_eq!(code_of(&bia).await, code);

    ana.enter_group(group);
    sees(&ana, &["Ana"]).await;
    bia.enter_group(group);
    sees(&bia, &["Ana", "Bia"]).await;
    sees(&ana, &["Ana", "Bia"]).await;

    // On the server but without the code, the app does not even ask to join the call.
    let caio = connected(&dir, &addr, 3, "Caio").await;
    assert_eq!(caio.join("ABCD-EFGH"), Err(JoinError::Incomplete));
    let print = caio.view().fingerprint.unwrap().1;
    let lookup = CodeKeys::derive(&parse_code(&code).unwrap(), &print).unwrap().lookup;
    caio.send(ClientMsg::JoinServer { lookup });
    member_of_one(&caio).await;
    caio.enter_group(group);
    wait(&caio, "the invite notice", |v| v.notice == Some(Notice::NeedInvite)).await;
    assert_eq!(caio.view().snapshot.current_group, None);

    // A wrong code leads nowhere.
    let eva = connected(&dir, &addr, 4, "Eva").await;
    eva.join("AAAA-AAAA-AAAA").unwrap();
    wait(&eva, "the refusal", |v| v.notice == Some(Notice::Refused(Refusal::InviteNotFound))).await;
    assert!(eva.view().snapshot.servers.is_empty());

    // More people come in, whoever made the changes leaves and returns: the keys follow.
    let davi = app(&dir, &addr, 5, "Davi");
    wait(&davi, "connecting", |v| v.fingerprint.is_some()).await;
    joins(&davi, &code).await;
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
async fn removing_a_member_shuts_them_out_and_the_others_carry_on() {
    let dir = Dir::new("removal");
    let addr = server(&dir, Limits::default());

    let ana = connected(&dir, &addr, 1, "Ana").await;
    ana.create_server("Home", ServerColor::Ipe);
    let server = member_of_one(&ana).await.snapshot.servers[0].clone();
    let group = server.groups[0].id;
    let old_code = code_of(&ana).await;

    let bia = connected(&dir, &addr, 2, "Bia").await;
    let caio = connected(&dir, &addr, 3, "Caio").await;
    for who in [&bia, &caio] {
        joins(who, &old_code).await;
    }
    for who in [&ana, &bia, &caio] {
        who.enter_group(group);
    }
    for who in [&ana, &bia, &caio] {
        sees(who, &["Ana", "Bia", "Caio"]).await;
    }

    ana.remove_member(server.id, key(3).verifying_key().to_bytes());
    wait(&caio, "losing the server", |v| v.snapshot.servers.is_empty() && v.snapshot.current_group.is_none()).await;
    wait(&caio, "losing the keys", |v| !v.secured).await;
    // Who stays gets the new code and goes back into the call without doing anything.
    let code = new_code_after(&ana, &old_code).await;
    follows(&bia, &code).await;
    sees(&ana, &["Ana", "Bia"]).await;
    sees(&bia, &["Ana", "Bia"]).await;
    assert_eq!(bia.view().notice, None);

    // The code the removed person knows stops working.
    caio.join(&old_code).unwrap();
    wait(&caio, "the refusal", |v| v.notice == Some(Notice::Refused(Refusal::InviteNotFound))).await;
    assert!(caio.view().snapshot.servers.is_empty());
    caio.clear_notice();

    // Given the new one, they are back, and count again on the next change.
    joins(&caio, &code).await;
    caio.enter_group(group);
    for who in [&ana, &bia, &caio] {
        sees(who, &["Ana", "Bia", "Caio"]).await;
    }
    ana.new_code(server.id);
    let third = new_code_after(&ana, &code).await;
    follows(&bia, &third).await;
    follows(&caio, &third).await;
    for who in [&ana, &bia, &caio] {
        sees(who, &["Ana", "Bia", "Caio"]).await;
    }

    // Who was away when it changed finds the key waiting.
    bia.disconnect();
    sees(&ana, &["Ana", "Caio"]).await;
    ana.new_code(server.id);
    let fourth = new_code_after(&ana, &third).await;
    follows(&caio, &fourth).await;
    bia.connect(&addr, "Bia", None);
    follows(&bia, &fourth).await;
    bia.enter_group(group);
    sees(&bia, &["Ana", "Bia", "Caio"]).await;
}

/// A database as the servers before version 1 left it: codes instead of keys.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_from_before_gets_a_key_when_its_owner_connects() {
    let dir = Dir::new("upgrade");
    std::fs::create_dir_all(dir.0.join("server")).unwrap();
    let db = rusqlite::Connection::open(dir.0.join("server").join("vozerio.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE users (id BLOB PRIMARY KEY, name TEXT NOT NULL);
         CREATE TABLE servers (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL,
             invite TEXT NOT NULL UNIQUE, owner BLOB NOT NULL REFERENCES users(id),
             color INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE members (server INTEGER NOT NULL REFERENCES servers(id) ON DELETE CASCADE,
             user BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE, PRIMARY KEY (server, user));
         CREATE TABLE groups (id INTEGER PRIMARY KEY AUTOINCREMENT,
             server INTEGER NOT NULL REFERENCES servers(id) ON DELETE CASCADE, name TEXT NOT NULL);",
    )
    .unwrap();
    for (n, name) in [(1, "Ana"), (2, "Bia")] {
        let id = key(n).verifying_key().to_bytes();
        db.execute("INSERT INTO users VALUES (?1, ?2)", rusqlite::params![id, name]).unwrap();
    }
    let ids = [1, 2].map(|n| key(n).verifying_key().to_bytes());
    db.execute("INSERT INTO servers (name, invite, owner) VALUES ('Home', 'K7QF2MXR9T', ?1)", [ids[0]]).unwrap();
    for id in ids {
        db.execute("INSERT INTO members VALUES (1, ?1)", [id]).unwrap();
    }
    db.execute("INSERT INTO groups (server, name) VALUES (1, 'General')", []).unwrap();
    drop(db);
    let addr = server(&dir, Limits::default());

    let bia = connected(&dir, &addr, 2, "Bia").await;
    let view = member_of_one(&bia).await;
    assert!(view.snapshot.servers[0].access.is_none());
    let group = view.snapshot.servers[0].groups[0].id;

    let ana = connected(&dir, &addr, 1, "Ana").await;
    let code = code_of(&ana).await;
    // The members from before type the new code once.
    wait(&bia, "the key showing up", |v| v.snapshot.servers[0].access.is_some()).await;
    joins(&bia, &code).await;
    ana.enter_group(group);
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

async fn peer(addr: &str, n: u8, scope: &str, group: GroupId) -> Peer {
    let link = join(addr, n, &format!("P{n}")).await;
    let (call, join) = Call::new(&key(n), &format!("P{n}"), group, scope, &[7; 16]).unwrap();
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
    let (create, lookup) = new_server();
    send(&mut ana, create).await;
    let s = state_where(&mut ana, |s| !s.servers.is_empty()).await;
    let (scope, group) = ("server/1", s.servers[0].groups[0].id);
    drop(ana);

    let mut ana = peer(&addr, 1, scope, group).await;
    let mut bia = peer(&addr, 2, scope, group).await;
    send(&mut bia.link, ClientMsg::JoinServer { lookup }).await;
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
        let open = bia.media.open(&got).expect("whoever has the key hears");
        assert_eq!(open, [&ana_speaker.to_be_bytes()[..], &plain].concat());
        let mut pcm = [0.0; 960];
        assert_eq!(decoder.decode_float(&open[8..], &mut pcm, false).unwrap(), 960);
        assert_eq!(bia.media.open(&got), None, "the same frame again");
    }
}

/// What every deploy does to a call: the server goes away and comes back with the same data.
#[tokio::test(flavor = "multi_thread")]
async fn the_call_comes_back_after_the_server_restarts() {
    let dir = Dir::new("restart");
    let data_dir = dir.0.join("server");
    let start = |bind: std::net::SocketAddr| {
        let config = vozerio_server::Config { bind, data_dir: data_dir.clone(), limits: Limits::default() };
        let server = vozerio_server::Server::bind(config).unwrap();
        let addr = server.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let running = tokio::spawn(server.run(async {
            stopped.await.ok();
        }));
        (addr, stop, running)
    };
    let (bound, stop, running) = start(([127, 0, 0, 1], 0).into());
    let addr = bound.to_string();

    let ana = connected(&dir, &addr, 1, "Ana").await;
    ana.create_server("Home", ServerColor::Ipe);
    let group = member_of_one(&ana).await.snapshot.servers[0].groups[0].id;
    let bia = connected(&dir, &addr, 2, "Bia").await;
    joins(&bia, &code_of(&ana).await).await;
    ana.enter_group(group);
    bia.enter_group(group);
    sees(&ana, &["Ana", "Bia"]).await;
    sees(&bia, &["Ana", "Bia"]).await;

    stop.send(()).unwrap();
    running.await.unwrap();
    for who in [&ana, &bia] {
        wait(who, "noticing the drop", |v| matches!(v.status, Status::Reconnecting { .. })).await;
    }
    let (_, _stop, _running) = start(bound);
    for who in [&ana, &bia] {
        sees(who, &["Ana", "Bia"]).await;
        assert_eq!(who.view().notice, None);
    }
}
