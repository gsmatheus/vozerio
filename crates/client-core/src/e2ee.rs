//! End-to-end encryption of a call.
//!
//! MLS (RFC 9420) agrees on keys among the people in the call and changes them on every join or leave.
//! SFrame (RFC 9605) encrypts each voice frame. The server only orders and forwards bytes.
//!
//! The server also cannot add someone to a call on its own: every request to join is signed with the
//! invite secret, and the same secret goes into the key schedule (as a PSK).

use crate::invite::Secret;
use anyhow::{Context, Result, anyhow, bail, ensure};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use openmls::prelude::{
    tls_codec::{Deserialize as _, Serialize as _},
    *,
};
use openmls::schedule::{ExternalPsk, Psk};
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::OpenMlsRustCrypto;
use ring::hmac;
use sframe::{
    CipherSuite,
    frame::{
        EncryptedFrameView, FrameCounter, MediaFrame,
        validation::{ReplayAttackProtection, Tolerance},
    },
    key::{DecryptionKey, EncryptionKey},
    mls::{MlsExporter, MlsKeyId, MlsKeyIdBitRange},
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use vozerio_protocol::*;
/// The server's voice group (MLS has a `GroupId` of its own).
use vozerio_protocol::GroupId as RoomId;

const SUITE: Ciphersuite = Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519;
const FRAME_SUITE: CipherSuite = CipherSuite::AesGcm128Sha256;
/// How long the previous key still opens late frames.
const OLD_KEYS: Duration = Duration::from_secs(2);
/// How many out-of-order frames are accepted; anything older counts as a replay.
const REPLAY_WINDOW: usize = 256;
const MAC_BYTES: usize = 32;

/// Someone who really is in the call's keys.
#[derive(Debug, Clone, PartialEq)]
pub struct Person {
    leaf: u32,
    pub user: UserId,
    pub name: String,
}

/// Answer to a key change request. An empty `commit` means there was nothing to change.
#[derive(Default)]
pub struct Commit {
    pub commit: Vec<u8>,
    pub welcome: Vec<u8>,
    /// Who asked to join without proving they have the invite.
    pub refused: Vec<UserId>,
}

/// Membership of one call. Lives only in memory and is dropped on leaving.
pub struct Call {
    /// Number of the request to join, to recognise the server's answer to it.
    pub attempt: u32,
    pub group: RoomId,
    /// Which server invite its secret came from.
    pub scope: String,
    me: UserId,
    key: SigningKey,
    provider: OpenMlsRustCrypto,
    signer: SignatureKeyPair,
    credential: CredentialWithKey,
    join_key: hmac::Key,
    psk: Psk,
    mls: Option<MlsGroup>,
}

impl Call {
    /// Also returns the request to join, which the server takes to whoever is already in the call.
    pub fn new(
        key: &SigningKey,
        name: &str,
        group: RoomId,
        scope: &str,
        secret: &Secret,
    ) -> Result<(Self, Vec<u8>)> {
        let me = key.verifying_key().to_bytes();
        let provider = OpenMlsRustCrypto::default();
        // A person's ID is the very key that signs the group messages.
        let signer = SignatureKeyPair::from_raw(SignatureScheme::ED25519, key.to_bytes().to_vec(), me.to_vec());
        let credential = CredentialWithKey {
            credential: BasicCredential::new(name.as_bytes().to_vec()).into(),
            signature_key: me.to_vec().into(),
        };

        let master = hmac::Key::new(hmac::HMAC_SHA256, secret);
        let derive = |label: &str| hmac::sign(&master, format!("vozerio {label} v1 {scope}").as_bytes());
        let join_key = hmac::Key::new(hmac::HMAC_SHA256, derive("join").as_ref());
        let psk_id = [b"vozerio".as_slice(), &group.to_be_bytes()].concat();
        let psk = Psk::External(ExternalPsk::new(psk_id));
        let id = PreSharedKeyId::new(SUITE, provider.rand(), psk.clone())?;
        id.store(&provider, derive("psk").as_ref()).map_err(|e| anyhow!("storing the key: {e}"))?;

        let package = KeyPackage::builder().build(SUITE, &provider, &signer, credential.clone())?;
        let mut join = package.key_package().tls_serialize_detached()?;
        let tag = hmac::sign(&join_key, &signed_request(group, &me, &join));
        join.extend_from_slice(tag.as_ref());

        let scope = scope.to_owned();
        let call = Self { attempt: 0, group, scope, me, key: key.clone(), provider, signer, credential, join_key, psk, mls: None };
        Ok((call, join))
    }

    /// There are keys: talking and listening work.
    pub fn is_ready(&self) -> bool {
        self.mls.is_some()
    }

    /// First person in the call: creates the key group.
    pub fn start(&mut self) -> Result<()> {
        ensure!(self.mls.is_none(), "the keys of this call already exist");
        let mut unique = [0; 16];
        getrandom::fill(&mut unique).map_err(|e| anyhow!("random generator: {e}"))?;
        let id = [self.group_prefix(), unique.to_vec()].concat();
        let config = config();
        self.mls = Some(MlsGroup::new_with_group_id(
            &self.provider,
            &self.signer,
            &config,
            openmls::group::GroupId::from_slice(&id),
            self.credential.clone(),
        )?);
        Ok(())
    }

    /// Adds and removes people. Only counts once the server confirms it (`apply` with `mine`).
    pub fn commit(&mut self, add: &[Joiner], remove: &[UserId]) -> Result<Commit> {
        let mut refused = Vec::new();
        let mut packages: Vec<(UserId, KeyPackage)> = Vec::new();
        for Joiner { user, join } in add {
            match self.check_request(user, join) {
                Some(package) => {
                    packages.retain(|(u, _)| u != user);
                    packages.push((*user, package));
                }
                None => refused.push(*user),
            }
        }

        let mls = self.mls.as_mut().context("call without keys")?;
        mls.clear_pending_commit(self.provider.storage())?;
        let own = mls.own_leaf_index();
        // Someone joining again replaces their previous entry.
        let removals: Vec<LeafNodeIndex> = mls
            .members()
            .filter(|m| m.index != own)
            .filter(|m| {
                remove.iter().any(|u| m.signature_key == u) || packages.iter().any(|(u, _)| m.signature_key == u)
            })
            .map(|m| m.index)
            .collect();
        if removals.is_empty() && packages.is_empty() {
            return Ok(Commit { refused, ..Default::default() });
        }

        let psk = PreSharedKeyId::new(SUITE, self.provider.rand(), self.psk.clone())?;
        let (commit, welcome, _) = mls
            .commit_builder()
            .propose_removals(removals)
            .propose_adds(packages.into_iter().map(|(_, p)| p))
            .propose_psks([psk])?
            .load_psks(self.provider.storage())?
            .build(self.provider.rand(), self.provider.crypto(), &self.signer, |_| true)?
            .stage_commit(&self.provider)?
            .into_messages();
        Ok(Commit {
            commit: commit.tls_serialize_detached()?,
            welcome: welcome.map(|w| w.tls_serialize_detached()).transpose()?.unwrap_or_default(),
            refused,
        })
    }

    /// Is the request signed with the invite, and from who the server says?
    fn check_request(&self, user: &UserId, join: &[u8]) -> Option<KeyPackage> {
        let (package, tag) = join.split_at_checked(join.len().checked_sub(MAC_BYTES)?)?;
        hmac::verify(&self.join_key, &signed_request(self.group, user, package), tag).ok()?;
        let package = KeyPackageIn::tls_deserialize_exact(package)
            .ok()?
            .validate(self.provider.crypto(), ProtocolVersion::Mls10)
            .ok()?;
        (package.ciphersuite() == SUITE && package.leaf_node().signature_key().as_slice() == user)
            .then_some(package)
    }

    /// Applies the key change the server put in order. Without a group yet, there is nothing to apply.
    pub fn apply(&mut self, commit: &[u8], mine: bool) -> Result<()> {
        let psk = self.psk.clone();
        let Some(mls) = self.mls.as_mut() else { return Ok(()) };
        if mine {
            mls.merge_pending_commit(&self.provider)?;
        } else {
            mls.clear_pending_commit(self.provider.storage())?;
            let message = MlsMessageIn::tls_deserialize_exact(commit)?.try_into_protocol_message()?;
            let processed = mls.process_message(&self.provider, message)?;
            // Only members change the group: no joining from outside.
            ensure!(matches!(processed.sender(), Sender::Member(_)), "key change from outside the group");
            let ProcessedMessageContent::StagedCommitMessage(staged) = processed.into_content() else {
                bail!("unexpected group message");
            };
            ensure!(
                staged.psk_proposals().any(|p| p.psk_proposal().psk().psk() == &psk),
                "key change without the invite secret"
            );
            mls.merge_staged_commit(&self.provider, *staged)?;
        }
        ensure!(mls.is_active(), "you are no longer in the keys of this call");
        Ok(())
    }

    /// Joins the group of the people already in the call. `false`: the welcome was not for this request.
    pub fn join(&mut self, welcome: &[u8]) -> Result<bool> {
        // Already in the keys: a second welcome does not replace them.
        if self.mls.is_some() {
            return Ok(false);
        }
        let MlsMessageBodyIn::Welcome(welcome) = MlsMessageIn::tls_deserialize_exact(welcome)?.extract() else {
            bail!("unexpected group welcome");
        };
        let config = config();
        let processed = match ProcessedWelcome::new_from_welcome(&self.provider, config.join_config(), welcome) {
            Err(WelcomeError::NoMatchingKeyPackage) => return Ok(false),
            processed => processed?,
        };
        // Without the PSK anyone (the server included) could set up a group and pull us into it.
        ensure!(
            processed.psks().iter().any(|p| p.psk() == &self.psk),
            "group set up without the invite secret"
        );
        let staged = processed.into_staged_welcome(&self.provider, None)?;
        let context = staged.group_context();
        ensure!(context.ciphersuite() == SUITE, "not the expected cipher suite");
        ensure!(context.group_id().as_slice().starts_with(&self.group_prefix()), "group of another call");
        ensure!(context.extensions().external_senders().is_none(), "group open to outside messages");
        self.mls = Some(staged.into_group(&self.provider)?);
        Ok(true)
    }

    fn group_prefix(&self) -> Vec<u8> {
        [b"vozerio".as_slice(), &self.group.to_be_bytes()].concat()
    }

    /// Who is in the keys now, you included.
    pub fn people(&self) -> Vec<Person> {
        let Some(mls) = &self.mls else { return Vec::new() };
        mls.members()
            .filter_map(|m| {
                let user = UserId::try_from(m.signature_key.as_slice()).ok()?;
                let name = BasicCredential::try_from(m.credential).ok()?;
                let name = std::str::from_utf8(name.identity()).ok().and_then(|n| clean_name(n).ok());
                Some(Person { leaf: m.index.u32(), user, name: name.unwrap_or_else(|| short_id(&user)) })
            })
            .collect()
    }

    /// The frame keys at the group's current epoch.
    fn epoch_keys(&self) -> Result<Option<Epoch>> {
        let Some(mls) = &self.mls else { return Ok(None) };
        let exporter = Exporter(mls, &self.provider);
        let bits = MlsKeyIdBitRange::new(8, 8);
        let (mut send, mut receive) = (HashMap::new(), HashMap::new());
        for person in self.people() {
            for channel in [Channel::Voice, Channel::Screen, Channel::Input] {
                let id = MlsKeyId::try_new(channel as u64, mls.epoch().as_u64(), u64::from(person.leaf), bits)?;
                if person.user == self.me {
                    send.insert(channel, EncryptionKey::derive_from_mls(FRAME_SUITE, &exporter, id)?);
                } else {
                    let key = DecryptionKey::derive_from_mls(FRAME_SUITE, &exporter, id)?;
                    let replay = ReplayAttackProtection::new(id.into(), Tolerance::try_new(REPLAY_WINDOW)?);
                    receive.insert(id.into(), Remote { user: person.user, channel, key, replay });
                }
            }
        }
        ensure!(!send.is_empty(), "you are not in the group");
        let signer = self.key.clone();
        Ok(self.moment().map(|moment| Epoch { moment, sent: None, signer, send, receive }))
    }

    fn moment(&self) -> Option<(Vec<u8>, u64)> {
        let mls = self.mls.as_ref()?;
        Some((mls.group_id().as_slice().to_vec(), mls.epoch().as_u64()))
    }
}

/// What a request to join signs: the call, the person and the key package.
fn signed_request(group: RoomId, user: &UserId, package: &[u8]) -> Vec<u8> {
    [group.to_be_bytes().as_slice(), user, package].concat()
}

fn config() -> MlsGroupCreateConfig {
    MlsGroupCreateConfig::builder()
        .ciphersuite(SUITE)
        // The server cannot even read the key changes.
        .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(true)
        .build()
}

struct Exporter<'a>(&'a MlsGroup, &'a OpenMlsRustCrypto);

impl MlsExporter for Exporter<'_> {
    type BaseKey = Vec<u8>;
    type Error = ExportSecretError;

    fn export_secret(&self, label: &str, context: &[u8], length: usize) -> Result<Vec<u8>, ExportSecretError> {
        Ok(self.0.export_secret(self.1.crypto(), label, context, length)?.as_slice().to_vec())
    }
}

/// Each has its own keys, so nothing sent in one can be passed off as another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Channel {
    Voice = 0,
    Screen = 1,
    Input = 2,
}

impl Channel {
    fn of(kind: u8) -> Option<Self> {
        match kind {
            PACKET_FRAME | PACKET_KEYFRAME => Some(Self::Screen),
            PACKET_INPUT => Some(Self::Input),
            _ => None,
        }
    }
}

struct Remote {
    user: UserId,
    channel: Channel,
    key: DecryptionKey,
    replay: ReplayAttackProtection,
}

struct Epoch {
    /// Key group and epoch: tells whether two changes ended in the same keys.
    moment: (Vec<u8>, u64),
    /// Last voice number encrypted.
    sent: Option<u32>,
    signer: SigningKey,
    send: HashMap<Channel, EncryptionKey>,
    receive: HashMap<u64, Remote>,
}

const SIGNATURE_BYTES: usize = 64;

/// What the sender of a screen or input packet signs. Everyone in the call can work out everyone's
/// frame keys, so only the signature proves who is moving the mouse.
fn signed_packet(moment: &(Vec<u8>, u64), number: u64, clear: &[u8], body: &[u8]) -> Vec<u8> {
    let (group, epoch) = moment;
    let lengths = [group.len() as u64, *epoch, number, clear.len() as u64].map(u64::to_be_bytes).concat();
    [b"vozerio packet v1".as_slice(), &lengths, group, clear, body].concat()
}

/// What is authenticated without being encrypted: the kind and, for input, whose computer it is for.
fn clear_part(kind: u8, target: Option<&UserId>) -> Vec<u8> {
    let target = target.map_or(&[][..], |t| t.as_slice());
    [&[kind][..], target].concat()
}

/// A screen or input packet, from who really sent it.
pub struct Opened {
    pub user: UserId,
    /// One more than the previous of the same kind of channel.
    pub number: u64,
    pub body: Vec<u8>,
}

/// The frame number comes from the audio, which never restarts it: one key never repeats a number.
struct Number(u64);

impl FrameCounter for Number {
    type Error = std::convert::Infallible;

    fn try_next(&mut self) -> Result<u64, Self::Error> {
        Ok(self.0)
    }
}

/// The number the mixer and the screen know someone in the call by. It comes from the ID, which the
/// keys prove, not from what the server says. The top bit keeps it apart from server numbers.
pub fn mixer_id(user: &UserId) -> SpeakerId {
    let [a, b, c, d, ..] = *user;
    SpeakerId::from_be_bytes([a, b, c, d]) | 1 << 31
}

/// Encrypts and opens frames. Without keys nothing goes out and nothing plays.
#[derive(Default)]
pub struct Media {
    current: Option<Epoch>,
    old: Option<(Instant, Epoch)>,
    /// Packets already numbered. They go on through key changes, so a gap always means a loss.
    packets: HashMap<Channel, u64>,
}

impl Media {
    /// Switches to the call's current keys. If they are the same, nothing changes: deriving them again
    /// would forget the frames already seen, and a replay would get through.
    pub fn rotate(&mut self, call: &Call) -> Result<()> {
        if self.current.as_ref().map(|e| &e.moment) == call.moment().as_ref() {
            return Ok(());
        }
        let next = call.epoch_keys()?;
        let mut previous = self.current.take();
        if let (Some(previous), Some(next)) = (&mut previous, &next) {
            // Who left is no longer heard, not even with the old key.
            previous.receive.retain(|_, r| next.receive.values().any(|n| n.user == r.user));
        }
        self.old = previous.map(|e| (Instant::now() + OLD_KEYS, e));
        self.current = next;
        Ok(())
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Takes `seq + opus` and returns the encrypted datagram, `flags + sframe`. The number can only
    /// grow: repeating one with the same key would break the encryption.
    pub fn seal(&mut self, plain: &[u8]) -> Option<Vec<u8>> {
        let epoch = self.current.as_mut()?;
        let (seq, opus) = plain.split_first_chunk::<4>()?;
        let seq = u32::from_be_bytes(*seq);
        if epoch.sent.is_some_and(|last| seq <= last) {
            return None;
        }
        epoch.sent = Some(seq);
        let flags = if opus.is_empty() { VOICE_END } else { 0 };
        let mut number = Number(seq.into());
        let frame = MediaFrame::try_with_meta_data(&mut number, opus, [flags]).ok()?;
        Some(frame.encrypt(epoch.send.get(&Channel::Voice)?).ok()?.as_ref().to_vec())
    }

    /// Takes `speaker + flags + sframe` and returns `speaker + seq + opus`. Who spoke is decided by
    /// the key that opened the frame, not by what the server wrote in front of it.
    pub fn open(&mut self, packet: &[u8]) -> Option<Vec<u8>> {
        let (flags, sealed) = packet.get(4..)?.split_at_checked(1)?;
        let frame = EncryptedFrameView::try_with_meta_data(sealed, flags).ok()?;
        let id = frame.header().key_id();
        if self.old.as_ref().is_some_and(|(until, _)| *until < Instant::now()) {
            self.old = None;
        }
        let old = self.old.as_mut().map(|(_, e)| e);
        // Epoch bits can collide between keys; whichever opens it wins.
        for epoch in [self.current.as_mut(), old].into_iter().flatten() {
            let remote = epoch.receive.get_mut(&id).filter(|r| r.channel == Channel::Voice);
            let Some(remote) = remote else { continue };
            let Ok(opened) = frame.validated_decrypt(&remote.key, &mut remote.replay) else { continue };
            let seq = u32::try_from(opened.counter()).ok()?;
            let opus = if flags[0] & VOICE_END == 0 { opened.payload() } else { &[] };
            return Some([&mixer_id(&remote.user).to_be_bytes()[..], &seq.to_be_bytes(), opus].concat());
        }
        None
    }

    /// Encrypts and signs a screen or input packet: `kind + sframe`.
    pub fn seal_packet(&mut self, kind: u8, target: Option<&UserId>, body: &[u8]) -> Option<Vec<u8>> {
        let channel = Channel::of(kind)?;
        let epoch = self.current.as_ref()?;
        let number = self.packets.entry(channel).or_default();
        *number += 1;
        let clear = clear_part(kind, target);
        let signature = epoch.signer.sign(&signed_packet(&epoch.moment, *number, &clear, body)).to_bytes();
        let plain = [&signature, body].concat();
        let frame = MediaFrame::try_with_meta_data(&mut Number(*number), &plain, &clear).ok()?;
        let sealed = frame.encrypt(epoch.send.get(&channel)?).ok()?;
        // Whoever opens it puts the target back: it only opens on the right computer.
        Some([&[kind], &sealed.as_ref()[clear.len()..]].concat())
    }

    pub fn open_packet(&mut self, packet: &[u8], me: &UserId) -> Option<Opened> {
        let (&kind, sealed) = packet.split_first()?;
        let channel = Channel::of(kind)?;
        let clear = clear_part(kind, (channel == Channel::Input).then_some(me));
        let frame = EncryptedFrameView::try_with_meta_data(sealed, &clear).ok()?;
        let id = frame.header().key_id();
        let old = self.old.as_mut().filter(|(until, _)| *until >= Instant::now()).map(|(_, e)| e);
        for epoch in [self.current.as_mut(), old].into_iter().flatten() {
            let remote = epoch.receive.get_mut(&id).filter(|r| r.channel == channel);
            let Some(remote) = remote else { continue };
            let Ok(opened) = frame.validated_decrypt(&remote.key, &mut remote.replay) else { continue };
            let number = opened.counter();
            let (signature, body) = opened.payload().split_at_checked(SIGNATURE_BYTES)?;
            let signed = signed_packet(&epoch.moment, number, &clear, body);
            let author = VerifyingKey::from_bytes(&remote.user).ok()?;
            author.verify_strict(&signed, &Signature::from_slice(signature).ok()?).ok()?;
            return Some(Opened { user: remote.user, number, body: body.to_vec() });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "K7QF2MXR9T";
    const SECRET: Secret = [42; 16];
    const ROOM: RoomId = 7;

    struct Member {
        call: Call,
        media: Media,
        user: UserId,
        join: Vec<u8>,
        seq: u32,
    }

    fn member_with(n: u8, secret: Secret) -> Member {
        let key = SigningKey::from_bytes(&[n; 32]);
        let (call, join) = Call::new(&key, &format!("Person {n}"), ROOM, CODE, &secret).unwrap();
        Member { call, media: Media::default(), user: key.verifying_key().to_bytes(), join, seq: 0 }
    }

    fn member(n: u8) -> Member {
        member_with(n, SECRET)
    }

    impl Member {
        fn request(&self) -> Joiner {
            Joiner { user: self.user, join: self.join.clone() }
        }

        /// The frame as the server would deliver it, with the speaker's number in front.
        fn says(&mut self, speaker: SpeakerId, opus: &[u8]) -> Vec<u8> {
            self.seq += 1;
            let sealed = self.media.seal(&[&self.seq.to_be_bytes()[..], opus].concat()).unwrap();
            [&speaker.to_be_bytes()[..], &sealed].concat()
        }

        fn rotate(&mut self) {
            self.media.rotate(&self.call).unwrap();
        }
    }

    fn heard(from: &Member, seq: u32, opus: &[u8]) -> Option<Vec<u8>> {
        Some([&mixer_id(&from.user).to_be_bytes()[..], &seq.to_be_bytes(), opus].concat())
    }

    /// Ana starts the call and lets Bia in, as the server would ask.
    fn pair() -> (Member, Member) {
        let (mut ana, mut bia) = (member(1), member(2));
        ana.call.start().unwrap();
        let change = ana.call.commit(&[bia.request()], &[]).unwrap();
        assert!(change.refused.is_empty());
        ana.call.apply(&change.commit, true).unwrap();
        assert!(bia.call.join(&change.welcome).unwrap());
        ana.rotate();
        bia.rotate();
        (ana, bia)
    }

    #[test]
    fn screen_and_input_packets_prove_who_sent_them() {
        let (mut ana, mut bia) = pair();
        let (to_ana, to_bia) = (ana.user, bia.user);

        let frame = ana.media.seal_packet(PACKET_KEYFRAME, None, b"pixels").unwrap();
        let input = bia.media.seal_packet(PACKET_INPUT, Some(&to_ana), b"click").unwrap();
        assert!(!frame.windows(6).any(|w| w == b"pixels"));

        // What the server could do with them: pass off a frame as another kind, deliver input to
        // someone else, change a byte or send it all again.
        let mut other = frame.clone();
        other[0] = PACKET_FRAME;
        assert!(bia.media.open_packet(&other, &to_bia).is_none());
        other[0] = PACKET_INPUT;
        assert!(bia.media.open_packet(&other, &to_bia).is_none());
        let mut changed = frame.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert!(bia.media.open_packet(&changed, &to_bia).is_none());
        assert!(ana.media.open_packet(&input, &to_bia).is_none(), "input meant for another computer");
        assert!(ana.media.open_packet(&[], &to_ana).is_none());

        let opened = bia.media.open_packet(&frame, &to_bia).unwrap();
        assert_eq!((opened.user, opened.number, &opened.body[..]), (to_ana, 1, &b"pixels"[..]));
        assert!(bia.media.open_packet(&frame, &to_bia).is_none(), "sent again");
        let opened = ana.media.open_packet(&input, &to_ana).unwrap();
        assert_eq!((opened.user, &opened.body[..]), (to_bia, &b"click"[..]));

        // Everyone in the call can work out Bia's frame key; without her ID it is of no use.
        bia.media.current.as_mut().unwrap().signer = SigningKey::from_bytes(&[3; 32]);
        let forged = bia.media.seal_packet(PACKET_INPUT, Some(&to_ana), b"click").unwrap();
        assert!(ana.media.open_packet(&forged, &to_ana).is_none());
    }

    #[test]
    fn packet_numbers_go_on_through_a_key_change() {
        let (mut ana, mut bia) = pair();
        let first = ana.media.seal_packet(PACKET_KEYFRAME, None, b"1").unwrap();
        assert_eq!(bia.media.open_packet(&first, &bia.user).unwrap().number, 1);
        let late = ana.media.seal_packet(PACKET_FRAME, None, b"2").unwrap();

        let mut caio = member(3);
        let change = ana.call.commit(&[caio.request()], &[]).unwrap();
        ana.call.apply(&change.commit, true).unwrap();
        bia.call.apply(&change.commit, false).unwrap();
        assert!(caio.call.join(&change.welcome).unwrap());
        for who in [&mut ana, &mut bia, &mut caio] {
            who.rotate();
        }
        let third = ana.media.seal_packet(PACKET_FRAME, None, b"3").unwrap();
        assert_eq!(bia.media.open_packet(&late, &bia.user).unwrap().number, 2);
        assert_eq!(bia.media.open_packet(&third, &bia.user).unwrap().number, 3);
        assert!(caio.media.open_packet(&late, &caio.user).is_none(), "from before they came");
    }

    #[test]
    fn people_join_and_leave_a_call() {
        let (mut ana, mut bia) = pair();
        let frame = ana.says(1, b"hi from ana");
        assert_eq!(bia.media.open(&frame), heard(&ana, 1, b"hi from ana"));
        let frame = bia.says(2, b"hi from bia");
        assert_eq!(ana.media.open(&frame), heard(&bia, 1, b"hi from bia"));
        let frame = ana.says(1, b"");
        assert_eq!(bia.media.open(&frame), heard(&ana, 2, b""), "end of speech");

        let mut caio = member(3);
        let change = ana.call.commit(&[caio.request()], &[]).unwrap();
        ana.call.apply(&change.commit, true).unwrap();
        bia.call.apply(&change.commit, false).unwrap();
        assert!(caio.call.join(&change.welcome).unwrap());
        for m in [&mut ana, &mut bia, &mut caio] {
            m.rotate();
        }
        let names: Vec<_> = bia.call.people().into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Person 1", "Person 2", "Person 3"]);
        let frame = caio.says(3, b"i am here");
        assert_eq!(ana.media.open(&frame), heard(&caio, 1, b"i am here"));
        assert_eq!(bia.media.open(&frame), heard(&caio, 1, b"i am here"));

        // Bia leaves: the new key never reaches her, and she is no longer heard.
        let change = caio.call.commit(&[], &[bia.user]).unwrap();
        caio.call.apply(&change.commit, true).unwrap();
        ana.call.apply(&change.commit, false).unwrap();
        ana.rotate();
        caio.rotate();
        let after = ana.says(1, b"without bia");
        assert_eq!(caio.media.open(&after), heard(&ana, 3, b"without bia"));
        assert_eq!(bia.media.open(&after), None);
        assert_eq!(ana.media.open(&bia.says(2, b"still here")), None);
    }

    #[test]
    fn rejoining_replaces_the_old_entry() {
        let (mut ana, bia) = pair();
        let mut again = member(2);
        let change = ana.call.commit(&[again.request()], &[bia.user]).unwrap();
        ana.call.apply(&change.commit, true).unwrap();
        assert!(again.call.join(&change.welcome).unwrap());
        ana.rotate();
        again.rotate();
        assert_eq!(ana.call.people().len(), 2);
        let frame = again.says(9, b"back again");
        assert_eq!(ana.media.open(&frame), heard(&again, 1, b"back again"));
    }

    #[test]
    fn refuses_who_lacks_the_invite() {
        let (mut ana, _bia) = pair();
        // Another secret: all the server, or someone who only saw the code, could put together.
        let ghost = member_with(3, [1; 16]);
        // A genuine request presented under someone else's name.
        let caio = member(4);
        let stolen = Joiner { user: ghost.user, join: caio.join.clone() };
        let short = Joiner { user: caio.user, join: vec![1; 10] };
        let change = ana.call.commit(&[ghost.request(), stolen, short], &[]).unwrap();
        assert_eq!(change.refused, [ghost.user, ghost.user, caio.user]);
        assert!(change.commit.is_empty() && change.welcome.is_empty());
        assert_eq!(ana.call.people().len(), 2);
    }

    #[test]
    fn refuses_a_group_set_up_by_the_server() {
        let victim_key = SigningKey::from_bytes(&[2; 32]);
        let (mut victim, join) = Call::new(&victim_key, "Bia", ROOM, CODE, &SECRET).unwrap();
        // The server sets up its own group, with the right prefix, and puts her request inside.
        let mut fake = member_with(9, [0; 16]);
        fake.call.start().unwrap();
        let package = KeyPackageIn::tls_deserialize_exact(&join[..join.len() - MAC_BYTES])
            .unwrap()
            .validate(fake.call.provider.crypto(), ProtocolVersion::Mls10)
            .unwrap();
        let (_, welcome, _) = fake
            .call
            .mls
            .as_mut()
            .unwrap()
            .add_members(&fake.call.provider, &fake.call.signer, &[package])
            .unwrap();
        assert!(victim.join(&welcome.tls_serialize_detached().unwrap()).is_err());
        assert!(!victim.is_ready());

        // Now with an extra key of the same name, but taken from a made-up secret.
        let (mut victim, join) = Call::new(&victim_key, "Bia", ROOM, CODE, &SECRET).unwrap();
        let package = KeyPackageIn::tls_deserialize_exact(&join[..join.len() - MAC_BYTES])
            .unwrap()
            .validate(fake.call.provider.crypto(), ProtocolVersion::Mls10)
            .unwrap();
        let mut fake = member_with(9, [0; 16]);
        fake.call.start().unwrap();
        let call = &mut fake.call;
        let psk = PreSharedKeyId::new(SUITE, call.provider.rand(), call.psk.clone()).unwrap();
        let (_, welcome, _) = call
            .mls
            .as_mut()
            .unwrap()
            .commit_builder()
            .propose_adds([package])
            .propose_psks([psk])
            .unwrap()
            .load_psks(call.provider.storage())
            .unwrap()
            .build(call.provider.rand(), call.provider.crypto(), &call.signer, |_| true)
            .unwrap()
            .stage_commit(&call.provider)
            .unwrap()
            .into_messages();
        assert!(victim.join(&welcome.unwrap().tls_serialize_detached().unwrap()).is_err());
        assert!(!victim.is_ready());
    }

    #[test]
    fn refuses_a_key_change_without_the_secret() {
        let (mut ana, mut bia) = pair();
        let caio = member(3);
        let package = ana.call.check_request(&caio.user, &caio.join).unwrap();
        let mls = ana.call.mls.as_mut().unwrap();
        let (commit, ..) = mls.add_members(&ana.call.provider, &ana.call.signer, &[package]).unwrap();
        assert!(bia.call.apply(&commit.tls_serialize_detached().unwrap(), false).is_err());
        assert_eq!(bia.call.people().len(), 2);
    }

    #[test]
    fn refuses_altered_replayed_or_plain_frames() {
        let (mut ana, mut bia) = pair();
        let frame = ana.says(1, b"a real secret here");
        assert!(!frame.windows(6).any(|w| w == b"secret"), "the server cannot read the audio");

        for i in 4..frame.len() {
            let mut bad = frame.clone();
            bad[i] ^= 1;
            assert_eq!(bia.media.open(&bad), None, "byte {i} altered");
        }
        // Changing the speaker the server wrote does not change who really spoke.
        let mut relabeled = frame.clone();
        relabeled[3] = 2;
        assert_eq!(bia.media.open(&relabeled), heard(&ana, 1, b"a real secret here"));
        assert_eq!(bia.media.open(&frame), None, "replayed");
        // A change that changed nothing does not let the replay through again.
        bia.rotate();
        assert_eq!(bia.media.open(&frame), None, "replayed after looking at the keys again");
        // Not even the app itself encrypts twice with the same number.
        assert!(ana.media.seal(&[0, 0, 0, 1, 9]).is_none());
        assert!(ana.call.start().is_err(), "keys are not created again");

        let plain = [&1u32.to_be_bytes()[..], &[0], &50u32.to_be_bytes(), b"unencrypted voice"].concat();
        assert_eq!(bia.media.open(&plain), None);
        for junk in [&[][..], &[0, 0, 0, 1], &[0, 0, 0, 1, 0]] {
            assert_eq!(bia.media.open(junk), None);
        }
        // Sending someone's own voice back does not work.
        assert_eq!(ana.media.open(&frame), None);
    }

    #[test]
    fn without_keys_nothing_goes_out_or_in() {
        let mut ana = member(1);
        ana.media.rotate(&ana.call).unwrap();
        assert_eq!(ana.media.seal(&[0, 0, 0, 1, 9]), None);
        assert_eq!(ana.media.open(&[0, 0, 0, 1, 0, 1, 2, 3]), None);
        ana.call.apply(b"anything", false).unwrap();
        assert!(ana.call.join(b"anything").is_err());
    }
}
