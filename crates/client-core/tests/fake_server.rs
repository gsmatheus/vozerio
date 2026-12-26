//! The real app facing a server that lies: nothing it makes up can become a call with more people,
//! or become sound.

mod common;

use bytes::Bytes;
use common::*;
use openmls::prelude::{tls_codec::*, *};
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::OpenMlsRustCrypto;
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::time::{sleep, timeout};
use vozerio_client_core::{
    Client, Notice,
    e2ee::{Call, Media, mixer_id},
    invite::{Bundle, CodeKeys, bound, scope},
};
use vozerio_protocol::{GroupId, Member, *};

const GROUP: GroupId = 7;
const CODE: &str = "K7QF2MXR9TDW";
const SPACE: SpaceId = [3; 16];
const SECRET: [u8; 16] = [5; 16];

struct Liar {
    conn: Connection,
    send: SendStream,
    recv: RecvStream,
    victim: UserId,
    /// What the server's key is tied to.
    scope: String,
    envelope: Vec<u8>,
}

impl Liar {
    async fn say(&mut self, msg: ServerMsg) {
        write_msg(&mut self.send, &msg).await.unwrap();
    }

    /// Reads until the app sends what is of interest.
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
        .expect("the app did not send the expected message")
    }

    fn state(&self, inside: bool, people: &[(UserId, SpeakerId, &str)]) -> ServerMsg {
        let participants = people
            .iter()
            .map(|&(user, speaker, name)| Participant {
                speaker,
                user,
                name: name.into(),
                muted: false,
                sharing: false,
                hold: None,
                watching: None,
                asking: None,
                control: None,
            })
            .collect();
        let group = GroupInfo { id: GROUP, name: "General".into(), talking_for: None, participants };
        let server = ServerInfo {
            id: 1,
            name: "Home".into(),
            color: ServerColor::Ipe,
            access: Some(Access { space: SPACE, epoch: 1, envelope: self.envelope.clone(), grant: None }),
            is_owner: false,
            groups: vec![group],
            members: vec![Member { user: self.victim, name: "Bia".into(), online: true, proof: None, granted: 0 }],
        };
        ServerMsg::State(Snapshot { servers: vec![server], current_group: inside.then_some(GROUP) })
    }

    /// Sends a datagram and says whether the app played it.
    async fn plays(&self, app: &Client, speaker: SpeakerId, datagram: Vec<u8>) -> bool {
        self.conn.send_datagram(Bytes::from(datagram)).unwrap();
        // Well before the 250 ms after which the app clears "speaking".
        sleep(Duration::from_millis(100)).await;
        app.audio.is_speaking(speaker)
    }
}

/// Starts the fake server, connects the app to it and leads it up to asking to join the call.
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
        panic!("no hello")
    };
    let scope = bound(&scope(&print, &SPACE), 1);
    let keys = CodeKeys::derive(CODE, &print).unwrap();
    let bundle = Bundle { key: SECRET, code: CODE.into(), owner: key(3).verifying_key().to_bytes() };
    let envelope = keys.invitation(&scope, &bundle).unwrap().envelope;
    let mut liar = Liar { conn, send, recv, victim: user, scope, envelope };
    liar.say(ServerMsg::Welcome { speaker: 1 }).await;
    let state = liar.state(false, &[]);
    liar.say(state).await;
    wait(&client, "the fake server showing up", |v| !v.snapshot.servers.is_empty()).await;

    client.join(CODE).unwrap();
    // The code itself stays in the app.
    liar.hear(|m| match m {
        ClientMsg::JoinServer { lookup } => {
            assert_eq!(lookup, keys.lookup);
            Some(())
        }
        _ => None,
    })
    .await;
    let state = liar.state(false, &[]);
    liar.say(state).await;
    wait(&client, "the key opening", |v| client.code_for(&v.snapshot.servers[0]).is_some()).await;
    client.enter_group(GROUP);
    let join = liar
        .hear(|m| match m {
            ClientMsg::EnterGroup { join, .. } => Some(join),
            _ => None,
        })
        .await;
    (liar, client, join)
}

/// A key group the server built by itself, with the victim's request inside.
fn forged_welcome(join: &[u8]) -> Vec<u8> {
    let suite = Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519;
    let provider = OpenMlsRustCrypto::default();
    let key = key(9);
    let public = key.verifying_key().to_bytes().to_vec();
    let signer = SignatureKeyPair::from_raw(SignatureScheme::ED25519, key.to_bytes().to_vec(), public.clone());
    let credential = CredentialWithKey {
        credential: BasicCredential::new(b"Server".to_vec()).into(),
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
    // The request is the key package followed by the 32 bytes of the invite's signature.
    let package = KeyPackageIn::tls_deserialize_exact(&join[..join.len() - 32])
        .unwrap()
        .validate(provider.crypto(), ProtocolVersion::Mls10)
        .unwrap();
    let (_, welcome, _) = group.add_members(&provider, &signer, &[package]).unwrap();
    welcome.tls_serialize_detached().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_group_forged_by_the_server() {
    let dir = Dir::new("forged");
    let (mut liar, client, join) = lure(&dir).await;
    let welcome = forged_welcome(&join);
    let state = liar.state(true, &[(liar.victim, 1, "Bia"), ([9; 32], 2, "Server")]);
    liar.say(state).await;
    liar.say(ServerMsg::CallWelcome { group: GROUP, welcome }).await;
    liar.hear(|m| matches!(m, ClientMsg::LeaveGroup).then_some(())).await;
    let view = wait(&client, "the notice", |v| v.notice.is_some()).await;
    assert_eq!(view.notice, Some(Notice::CryptoMismatch));
    assert!(!view.secured);

    // The server insists they are in the group without them having asked: no call and no microphone.
    client.clear_notice();
    let state = liar.state(true, &[(liar.victim, 1, "Bia")]);
    liar.say(state).await;
    liar.say(ServerMsg::CallStart { group: GROUP, attempt: 1 }).await;
    liar.say(ServerMsg::Error(Refusal::Internal)).await;
    let last = Some(Notice::Refused(Refusal::Internal));
    let view = wait(&client, "the end of the messages", |v| v.notice == last).await;
    assert_eq!(view.snapshot.current_group, None);
    assert!(!view.secured);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_that_gets_no_answer_is_given_up() {
    let dir = Dir::new("silent");
    let (mut liar, client, _join) = lure(&dir).await;
    let state = liar.state(true, &[(liar.victim, 1, "Bia")]);
    liar.say(state).await;
    // The keys never arrive.
    let gave_up = |m| matches!(m, ClientMsg::LeaveGroup).then_some(());
    liar.hear_within(Duration::from_secs(25), gave_up).await;
    let view = wait(&client, "the notice", |v| v.notice.is_some()).await;
    assert_eq!(view.notice, Some(Notice::CallNoAnswer));
    assert_eq!(view.snapshot.current_group, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ghost_participant_and_unencrypted_frames() {
    let dir = Dir::new("ghost");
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

    // No keys yet: the server says the person is in the call and sends sound in the open.
    let state = liar.state(true, &[(me, 1, "Bia"), (ghost, 9, "Ghost")]);
    liar.say(state).await;
    wait(&client, "being in the group", |v| v.snapshot.current_group == Some(GROUP)).await;
    assert!(!client.view().secured);
    assert!(!liar.plays(&client, 9, plain(9, 1)).await);

    // The answer to an old request creates no keys.
    liar.say(ServerMsg::CallStart { group: GROUP, attempt: 0 }).await;
    liar.say(ServerMsg::Error(Refusal::Internal)).await;
    wait(&client, "the notice", |v| v.notice == Some(Notice::Refused(Refusal::Internal))).await;
    assert!(!client.view().secured);
    client.clear_notice();

    liar.say(ServerMsg::CallStart { group: GROUP, attempt: 1 }).await;
    // Someone without the invite, presented by the server as a participant.
    let (_, forged) = Call::new(&ghost_key, "Ghost", GROUP, &liar.scope, &[0; 16]).unwrap();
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
    let view = wait(&client, "an encrypted call", |v| v.secured).await;
    let listed: Vec<_> = view.snapshot.servers[0].groups[0].participants.iter().map(|p| p.user).collect();
    assert_eq!(listed, [me], "the ghost is not on the list");
    let friend_speaker = mixer_id(&key(3).verifying_key().to_bytes());

    // Now someone with the invite joins, to compare with what should play.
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
    let state = liar.state(true, &[(me, 1, "Bia"), (friend, 2, "Caio"), (ghost, 9, "Ghost")]);
    liar.say(state).await;
    let view = wait(&client, "the friend on the list", |v| v.snapshot.servers[0].groups[0].participants.len() == 2).await;
    assert!(view.secured);

    let mut media = Media::default();
    media.rotate(&call).unwrap();
    let mut sealed = |seq: u32| {
        let frame = media.seal(&[&seq.to_be_bytes()[..], &opus].concat()).unwrap();
        [&2u32.to_be_bytes()[..], &frame].concat()
    };

    assert!(!liar.plays(&client, 9, plain(9, 2)).await, "an open frame from a ghost");
    assert!(!liar.plays(&client, friend_speaker, plain(2, 3)).await, "an open frame in the name of someone present");
    let mut altered = sealed(4);
    *altered.last_mut().unwrap() ^= 1;
    assert!(!liar.plays(&client, friend_speaker, altered).await, "an altered frame");
    let real = sealed(5);
    assert!(liar.plays(&client, friend_speaker, real.clone()).await, "the real frame plays");

    // An empty change does not make the app forget what it has played.
    sleep(Duration::from_millis(300)).await;
    liar.say(ServerMsg::CallChange { group: GROUP, epoch: 2, add: vec![], remove: vec![] }).await;
    liar.hear(|m| matches!(m, ClientMsg::CallCommit { .. }).then_some(())).await;
    assert!(!liar.plays(&client, friend_speaker, real).await, "a repeated frame");
}
