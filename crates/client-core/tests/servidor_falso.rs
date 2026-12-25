//! O app de verdade diante de um servidor que mente: nada do que ele inventa pode virar uma chamada
//! com mais gente, nem virar som.

mod comum;

use bytes::Bytes;
use comum::*;
use openmls::prelude::{tls_codec::*, *};
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::OpenMlsRustCrypto;
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::time::{sleep, timeout};
use vozerio_client_core::{
    Client, Invite,
    e2ee::{Call, Media, mixer_id},
    invite::scope,
};
use vozerio_protocol::{GroupId, Member, *};

const GROUP: GroupId = 7;
const CODE: &str = "K7QF2MXR9T";
const SECRET: [u8; 16] = [5; 16];

struct Liar {
    conn: Connection,
    send: SendStream,
    recv: RecvStream,
    victim: UserId,
    /// A que o segredo do convite pertence neste servidor.
    scope: String,
}

impl Liar {
    async fn say(&mut self, msg: ServerMsg) {
        write_msg(&mut self.send, &msg).await.unwrap();
    }

    /// Lê até o app mandar o que interessa.
    async fn hear<T>(&mut self, pick: impl Fn(ClientMsg) -> Option<T>) -> T {
        self.hear_within(Duration::from_secs(5), pick).await
    }

    async fn hear_within<T>(&mut self, limit: Duration, pick: impl Fn(ClientMsg) -> Option<T>) -> T {
        timeout(limit, async {
            loop {
                if let Some(found) = pick(read_msg(&mut self.recv, MAX_CLIENT_MSG).await.unwrap()) {
                    return found;
                }
            }
        })
        .await
        .expect("o app não mandou a mensagem esperada")
    }

    fn state(&self, inside: bool, people: &[(UserId, SpeakerId, &str)]) -> ServerMsg {
        let participants = people
            .iter()
            .map(|&(user, speaker, name)| Participant { speaker, user, name: name.into(), muted: false })
            .collect();
        let group = GroupInfo { id: GROUP, name: "Geral".into(), talking_for: None, participants };
        let server = ServerInfo {
            id: 1,
            name: "Casa".into(),
            color: ServerColor::Ipe,
            invite: CODE.into(),
            is_owner: false,
            groups: vec![group],
            members: vec![Member { user: self.victim, name: "Bia".into(), online: true }],
        };
        ServerMsg::State(Snapshot { servers: vec![server], current_group: inside.then_some(GROUP) })
    }

    /// Manda um datagrama e diz se o app o tocou.
    async fn plays(&self, app: &Client, speaker: SpeakerId, datagram: Vec<u8>) -> bool {
        self.conn.send_datagram(Bytes::from(datagram)).unwrap();
        // Bem antes dos 250 ms em que o app apaga o "falando".
        sleep(Duration::from_millis(100)).await;
        app.audio.is_speaking(speaker)
    }
}

/// Sobe o servidor falso, conecta o app a ele e o leva até pedir para entrar na chamada.
async fn lure(dir: &Dir) -> (Liar, Client, Vec<u8>) {
    let made = rcgen::generate_simple_self_signed(vec!["vozerio".to_owned()]).unwrap();
    let cert = made.cert.der().to_vec();
    let print: String = Sha256::digest(&cert).iter().map(|b| format!("{b:02x}")).collect();
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert)],
            PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()).into(),
        )
        .unwrap();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls).unwrap();
    let config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    let endpoint = Endpoint::server(config, SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();

    let client = app(dir, &endpoint.local_addr().unwrap().to_string(), 2, "Bia");
    let conn = endpoint.accept().await.unwrap().await.unwrap();
    let (send, mut recv) = conn.accept_bi().await.unwrap();
    let ClientMsg::Hello { user, .. } = read_msg(&mut recv, MAX_HELLO_MSG).await.unwrap() else {
        panic!("sem apresentação")
    };
    let mut liar = Liar { conn, send, recv, victim: user, scope: scope(&print, CODE) };
    liar.say(ServerMsg::Welcome { speaker: 1 }).await;
    let state = liar.state(false, &[]);
    liar.say(state).await;
    wait(&client, "o servidor falso aparecer", |v| !v.snapshot.servers.is_empty()).await;

    let sent = client.join(&Invite::new(CODE, SECRET, &print).unwrap().text()).unwrap();
    assert_eq!(sent, CODE);
    // O que sai é só o código curto.
    liar.hear(|m| match m {
        ClientMsg::JoinServer { invite } => {
            assert_eq!(invite, CODE);
            Some(())
        }
        _ => None,
    })
    .await;
    client.enter_group(GROUP);
    let join = liar
        .hear(|m| match m {
            ClientMsg::EnterGroup { join, .. } => Some(join),
            _ => None,
        })
        .await;
    (liar, client, join)
}

/// Um grupo de chaves que o servidor montou sozinho, com o pedido da vítima dentro.
fn forged_welcome(join: &[u8]) -> Vec<u8> {
    let suite = Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519;
    let provider = OpenMlsRustCrypto::default();
    let key = key(9);
    let public = key.verifying_key().to_bytes().to_vec();
    let signer = SignatureKeyPair::from_raw(SignatureScheme::ED25519, key.to_bytes().to_vec(), public.clone());
    let credential = CredentialWithKey {
        credential: BasicCredential::new(b"Servidor".to_vec()).into(),
        signature_key: public.into(),
    };
    let config = MlsGroupCreateConfig::builder()
        .ciphersuite(suite)
        .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(true)
        .build();
    let id = [&b"vozerio"[..], &GROUP.to_be_bytes(), &[0; 16]].concat();
    let mut group = openmls::group::MlsGroup::new_with_group_id(
        &provider,
        &signer,
        &config,
        openmls::group::GroupId::from_slice(&id),
        credential,
    )
    .unwrap();
    // O pedido é o pacote de chaves seguido dos 32 bytes da assinatura do convite.
    let package = KeyPackageIn::tls_deserialize_exact(&join[..join.len() - 32])
        .unwrap()
        .validate(provider.crypto(), ProtocolVersion::Mls10)
        .unwrap();
    let (_, welcome, _) = group.add_members(&provider, &signer, &[package]).unwrap();
    welcome.tls_serialize_detached().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn grupo_de_chaves_forjado_pelo_servidor() {
    let dir = Dir::new("forjado");
    let (mut liar, client, join) = lure(&dir).await;
    let welcome = forged_welcome(&join);
    let state = liar.state(true, &[(liar.victim, 1, "Bia"), ([9; 32], 2, "Servidor")]);
    liar.say(state).await;
    liar.say(ServerMsg::CallWelcome { group: GROUP, welcome }).await;
    liar.hear(|m| matches!(m, ClientMsg::LeaveGroup).then_some(())).await;
    let view = wait(&client, "aviso", |v| v.notice.is_some()).await;
    assert!(view.notice.unwrap().contains("não conferiu"));
    assert!(!view.secured);

    // O servidor insiste que ela está no grupo, sem ela ter pedido: não há chamada nem microfone.
    client.clear_notice();
    let state = liar.state(true, &[(liar.victim, 1, "Bia")]);
    liar.say(state).await;
    liar.say(ServerMsg::CallStart { group: GROUP, attempt: 1 }).await;
    liar.say(ServerMsg::Error("fim".into())).await;
    let view = wait(&client, "o fim das mensagens", |v| v.notice.as_deref() == Some("fim")).await;
    assert_eq!(view.snapshot.current_group, None);
    assert!(!view.secured);
}

#[tokio::test(flavor = "multi_thread")]
async fn chamada_sem_resposta_e_abandonada() {
    let dir = Dir::new("parada");
    let (mut liar, client, _join) = lure(&dir).await;
    let state = liar.state(true, &[(liar.victim, 1, "Bia")]);
    liar.say(state).await;
    // As chaves nunca chegam.
    let gave_up = |m| matches!(m, ClientMsg::LeaveGroup).then_some(());
    liar.hear_within(Duration::from_secs(25), gave_up).await;
    let view = wait(&client, "aviso", |v| v.notice.is_some()).await;
    assert!(view.notice.unwrap().contains("não respondeu"));
    assert_eq!(view.snapshot.current_group, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn participante_fantasma_e_quadros_sem_cifra() {
    let dir = Dir::new("fantasma");
    let (mut liar, client, _join) = lure(&dir).await;
    let me = liar.victim;
    let ghost_key = key(9);
    let ghost = ghost_key.verifying_key().to_bytes();
    let opus = opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Voip)
        .unwrap()
        .encode_vec_float(&[0.3; 960], 1000)
        .unwrap();
    let plain = |speaker: u32, seq: u32| {
        [&speaker.to_be_bytes()[..], &[0], &seq.to_be_bytes(), &opus].concat()
    };

    // Sem chaves ainda: o servidor diz que a pessoa está na chamada e manda som aberto.
    let state = liar.state(true, &[(me, 1, "Bia"), (ghost, 9, "Fantasma")]);
    liar.say(state).await;
    wait(&client, "estar no grupo", |v| v.snapshot.current_group == Some(GROUP)).await;
    assert!(!client.view().secured);
    assert!(!liar.plays(&client, 9, plain(9, 1)).await);

    // A resposta a um pedido antigo não cria chaves.
    liar.say(ServerMsg::CallStart { group: GROUP, attempt: 0 }).await;
    liar.say(ServerMsg::Error("antigo".into())).await;
    wait(&client, "o aviso", |v| v.notice.as_deref() == Some("antigo")).await;
    assert!(!client.view().secured);
    client.clear_notice();

    liar.say(ServerMsg::CallStart { group: GROUP, attempt: 1 }).await;
    // Alguém sem o convite, apresentado pelo servidor como participante.
    let (_, forged) = Call::new(&ghost_key, "Fantasma", GROUP, &liar.scope, &[0; 16]).unwrap();
    let change = ServerMsg::CallChange {
        group: GROUP,
        epoch: 0,
        add: vec![Joiner { user: ghost, join: forged }],
        remove: vec![],
    };
    liar.say(change).await;
    let (commit, welcome, refused) = liar
        .hear(|m| match m {
            ClientMsg::CallCommit { commit, welcome, refused, .. } => Some((commit, welcome, refused)),
            _ => None,
        })
        .await;
    assert_eq!(refused, [ghost]);
    assert!(commit.is_empty() && welcome.is_empty());
    let view = wait(&client, "chamada cifrada", |v| v.secured).await;
    let listed: Vec<_> = view.snapshot.servers[0].groups[0].participants.iter().map(|p| p.user).collect();
    assert_eq!(listed, [me], "o fantasma não aparece na lista");
    let friend_speaker = mixer_id(&key(3).verifying_key().to_bytes());

    // Agora entra alguém com o convite, para comparar com o que deve tocar.
    let friend_key = key(3);
    let friend = friend_key.verifying_key().to_bytes();
    let (mut call, join) = Call::new(&friend_key, "Caio", GROUP, &liar.scope, &SECRET).unwrap();
    let change = ServerMsg::CallChange { group: GROUP, epoch: 1, add: vec![Joiner { user: friend, join }], remove: vec![] };
    liar.say(change).await;
    let (commit, welcome) = liar
        .hear(|m| match m {
            ClientMsg::CallCommit { commit, welcome, .. } => Some((commit, welcome)),
            _ => None,
        })
        .await;
    liar.say(ServerMsg::CallCommit { group: GROUP, commit, mine: true }).await;
    assert!(call.join(&welcome).unwrap());
    let state = liar.state(true, &[(me, 1, "Bia"), (friend, 2, "Caio"), (ghost, 9, "Fantasma")]);
    liar.say(state).await;
    let view = wait(&client, "o amigo na lista", |v| v.snapshot.servers[0].groups[0].participants.len() == 2).await;
    assert!(view.secured);

    let mut media = Media::default();
    media.rotate(&call).unwrap();
    let mut sealed = |seq: u32| {
        let frame = media.seal(&[&seq.to_be_bytes()[..], &opus].concat()).unwrap();
        [&2u32.to_be_bytes()[..], &frame].concat()
    };

    assert!(!liar.plays(&client, 9, plain(9, 2)).await, "quadro aberto de um fantasma");
    assert!(!liar.plays(&client, friend_speaker, plain(2, 3)).await, "quadro aberto em nome de quem está");
    let mut altered = sealed(4);
    *altered.last_mut().unwrap() ^= 1;
    assert!(!liar.plays(&client, friend_speaker, altered).await, "quadro alterado");
    let real = sealed(5);
    assert!(liar.plays(&client, friend_speaker, real.clone()).await, "o quadro verdadeiro toca");

    // Uma troca vazia não faz o app esquecer o que já tocou.
    sleep(Duration::from_millis(300)).await;
    liar.say(ServerMsg::CallChange { group: GROUP, epoch: 2, add: vec![], remove: vec![] }).await;
    liar.hear(|m| matches!(m, ClientMsg::CallCommit { .. }).then_some(())).await;
    assert!(!liar.plays(&client, friend_speaker, real).await, "quadro repetido");
}
