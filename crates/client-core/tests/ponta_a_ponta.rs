//! Apps de verdade conversando por um servidor de verdade: as chaves acompanham quem entra e sai,
//! e o que passa pelo servidor não serve para quem não tem o convite.

mod comum;

use comum::*;
use std::time::Duration;
use tokio::time::timeout;
use vozerio_client_core::{
    Client, Invite, View,
    e2ee::{Call, Media, mixer_id},
};
use vozerio_protocol::*;

/// Nomes de quem aparece no grupo em que o app está, se a chamada já estiver cifrada.
fn secured_people(view: &View) -> Vec<String> {
    let Some(current) = view.snapshot.current_group.filter(|_| view.secured) else { return Vec::new() };
    let groups = view.snapshot.servers.iter().flat_map(|s| &s.groups);
    let mut names: Vec<String> =
        groups.filter(|g| g.id == current).flat_map(|g| &g.participants).map(|p| p.name.clone()).collect();
    names.sort();
    names
}

async fn sees(client: &Client, names: &[&str]) {
    wait(client, &format!("chamada cifrada com {names:?}"), |v| secured_people(v) == names).await;
}

async fn member_of_one(client: &Client) -> View {
    wait(client, "entrar no servidor", |v| !v.snapshot.servers.is_empty()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn chamada_cifrada_entre_apps() {
    let dir = Dir::new("apps");
    let addr = server(&dir, Limits::default());

    let ana = app(&dir, &addr, 1, "Ana");
    wait(&ana, "conectar", |v| v.fingerprint.is_some()).await;
    ana.send(ClientMsg::CreateServer { name: "Casa".into(), color: ServerColor::Ipe });
    let view = member_of_one(&ana).await;
    let server = view.snapshot.servers[0].clone();
    let group = server.groups[0].id;
    // Quem criou já tem o segredo e pode convidar.
    let invite = ana.invite_for(&server).expect("sem convite completo");

    let bia = app(&dir, &addr, 2, "Bia");
    wait(&bia, "conectar", |v| v.fingerprint.is_some()).await;
    assert_eq!(bia.join(&invite).unwrap(), server.invite);
    member_of_one(&bia).await;

    ana.enter_group(group);
    sees(&ana, &["Ana"]).await;
    bia.enter_group(group);
    sees(&bia, &["Ana", "Bia"]).await;
    sees(&ana, &["Ana", "Bia"]).await;

    // Só com o código curto, o app nem pede para entrar.
    let caio = app(&dir, &addr, 3, "Caio");
    wait(&caio, "conectar", |v| v.fingerprint.is_some()).await;
    assert!(caio.join(&server.invite).unwrap_err().contains("incompleto"));
    caio.send(ClientMsg::JoinServer { invite: server.invite.clone() });
    member_of_one(&caio).await;
    caio.enter_group(group);
    wait(&caio, "aviso de convite", |v| v.notice.as_ref().is_some_and(|n| n.contains("convite completo"))).await;
    assert_eq!(caio.view().snapshot.current_group, None);

    // Com um segredo inventado, quem está na chamada recusa.
    let print = caio.view().fingerprint.unwrap().1;
    let eva = app(&dir, &addr, 4, "Eva");
    wait(&eva, "conectar", |v| v.fingerprint.is_some()).await;
    eva.join(&Invite::new(&server.invite, [9; 16], &print).unwrap().text()).unwrap();
    member_of_one(&eva).await;
    eva.enter_group(group);
    wait(&eva, "recusa", |v| v.notice.as_ref().is_some_and(|n| n.contains("desatualizado"))).await;
    wait(&eva, "sair do grupo", |v| v.snapshot.current_group.is_none() && !v.secured).await;
    sees(&ana, &["Ana", "Bia"]).await;

    // Convite de outro servidor é barrado antes de sair do computador.
    let elsewhere = Invite::new(&server.invite, [9; 16], &"ab".repeat(32)).unwrap().text();
    assert_eq!(eva.join(&elsewhere).unwrap_err(), "Esse convite é de outro servidor.");

    // Entra mais gente, sai quem fazia as trocas e volta: as chaves acompanham.
    let davi = app(&dir, &addr, 5, "Davi");
    wait(&davi, "conectar", |v| v.fingerprint.is_some()).await;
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

    // Quem cai some das chaves.
    bia.disconnect();
    sees(&ana, &["Ana", "Davi"]).await;
    sees(&davi, &["Ana", "Davi"]).await;

    // Trocar de grupo recomeça as chaves no grupo novo.
    ana.send(ClientMsg::CreateGroup { server: server.id, name: "Jogos".into() });
    let view = wait(&ana, "grupo novo", |v| v.snapshot.servers[0].groups.len() == 2).await;
    let games = view.snapshot.servers[0].groups[1].id;
    wait(&davi, "grupo novo", |v| v.snapshot.servers[0].groups.len() == 2).await;
    ana.enter_group(games);
    sees(&ana, &["Ana"]).await;
    sees(&davi, &["Davi"]).await;
    davi.enter_group(games);
    sees(&ana, &["Ana", "Davi"]).await;
    sees(&davi, &["Ana", "Davi"]).await;
}

/// Um participante montado com as mesmas peças do app, para olhar os bytes que passam.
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
async fn o_servidor_so_ve_bytes_cifrados() {
    let dir = Dir::new("bytes");
    let addr = server(&dir, Limits::default());
    let mut ana = join(&addr, 1, "Ana").await;
    send(&mut ana, ClientMsg::CreateServer { name: "Casa".into(), color: ServerColor::Ipe }).await;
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
        assert!(!got.windows(8).any(|w| frame.windows(8).any(|f| f == w)), "o áudio passou aberto");
        let open = bia.media.open(&got).expect("quem tem o convite ouve");
        assert_eq!(open, [&ana_speaker.to_be_bytes()[..], &plain].concat());
        let mut pcm = [0.0; 960];
        assert_eq!(decoder.decode_float(&open[8..], &mut pcm, false).unwrap(), 960);
        assert_eq!(bia.media.open(&got), None, "o mesmo quadro outra vez");
    }
}
