//! Bridge between the screen and the network: takes commands, keeps the connection alive and
//! publishes the state.

use crate::{
    audio::{AudioShared, Engine},
    e2ee::{Call, Commit, mixer_id},
    invite::{self, Invite, Vault},
    keys::Keys,
    net::{self, ConnectError, Failure, Link},
};
use anyhow::Result;
use ed25519_dalek::SigningKey;
use std::{
    path::Path,
    sync::{Arc, Mutex, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, channel, unbounded_channel};
use vozerio_protocol::*;

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Status {
    #[default]
    Offline,
    Connecting,
    Online,
    /// The connection dropped and is being remade. Without a time set, the attempt has started.
    Reconnecting { retry_at: Option<Instant> },
    /// Who answered is not the remembered server: fingerprints before and now.
    ServerChanged { known: String, seen: String },
    /// Stopped; only a new request brings it back.
    Failed(Failure),
}

/// Something to tell the person while connected. The app words it in their language.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// The server turned a request down.
    Refused(Refusal),
    /// There is no secret for this server on this computer: the full invite is needed.
    NeedFullInvite,
    /// The server's invite was replaced, so the call made with the old one was closed.
    InviteChanged,
    CryptoSetup,
    CryptoMismatch,
    CallNoAnswer,
    /// The sound did not open; the detail comes from the system.
    Sound(String),
}

/// Why an invite could not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinError {
    Incomplete,
    NotConnected,
    OtherServer,
    CannotStore,
}

#[derive(Debug, Clone, Default)]
pub struct View {
    pub status: Status,
    pub speaker: SpeakerId,
    /// During a reconnection, holds what applied before the drop.
    pub snapshot: Snapshot,
    pub snapshot_at: Option<Instant>,
    /// Who speaks in the visible groups, according to the server.
    pub speaking: Vec<SpeakerId>,
    /// The latest thing to tell the person.
    pub notice: Option<Notice>,
    /// The ongoing call already has its end-to-end keys.
    pub secured: bool,
    /// Address and fingerprint to remember.
    pub fingerprint: Option<(String, String)>,
}

enum Command {
    Connect(Target),
    Disconnect,
    RetryNow,
    Enter(GroupId),
    Send(ClientMsg),
}

#[derive(Clone)]
struct Target {
    server: String,
    name: String,
    known: Option<String>,
}

pub struct Client {
    commands: UnboundedSender<Command>,
    view: Arc<Mutex<View>>,
    vault: Arc<Mutex<Vault>>,
    pub audio: Arc<AudioShared>,
}

impl Client {
    /// `dir` holds the invite secrets. `changed` is called, from another thread, whenever the screen
    /// needs to be redrawn.
    pub fn start(key: SigningKey, dir: &Path, changed: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let (commands, rx) = unbounded_channel();
        let vault = Arc::new(Mutex::new(Vault::open(dir)?));
        let view = Arc::new(Mutex::new(View::default()));
        let audio = Arc::new(AudioShared::default());
        let worker = Worker {
            key,
            view: view.clone(),
            vault: vault.clone(),
            audio: audio.clone(),
            changed: Box::new(changed),
            rx,
        };
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        std::thread::Builder::new()
            .name("vozerio-net".into())
            .spawn(move || runtime.block_on(worker.run()))?;
        Ok(Self { commands, view, vault, audio })
    }

    pub fn view(&self) -> View {
        self.view.lock().unwrap().clone()
    }

    pub fn clear_notice(&self) {
        self.view.lock().unwrap().notice = None;
    }

    pub fn connect(&self, server: &str, name: &str, known: Option<String>) {
        tracing::info!("connecting to {server}");
        self.command(Command::Connect(Target { server: server.into(), name: name.into(), known }));
    }

    pub fn disconnect(&self) {
        self.command(Command::Disconnect);
    }

    /// During a reconnection, try now instead of waiting.
    pub fn retry_now(&self) {
        self.command(Command::RetryNow);
    }

    pub fn send(&self, msg: ClientMsg) {
        self.command(Command::Send(msg));
    }

    /// Joins a server with the full invite. The secret stays here; only the code is sent, and it is
    /// what comes back.
    pub fn join(&self, invite: &str) -> Result<String, JoinError> {
        let invite = Invite::parse(invite).ok_or(JoinError::Incomplete)?;
        let Some((_, fingerprint)) = self.view().fingerprint else {
            return Err(JoinError::NotConnected);
        };
        if !invite.is_for(&fingerprint) {
            return Err(JoinError::OtherServer);
        }
        let scope = invite::scope(&fingerprint, &invite.code);
        self.vault.lock().unwrap().put(&scope, invite.secret).map_err(|e| {
            tracing::warn!("could not store the invite: {e:#}");
            JoinError::CannotStore
        })?;
        self.send(ClientMsg::JoinServer { invite: invite.code.clone() });
        Ok(invite.code)
    }

    /// A server's full invite, if this computer has its secret.
    pub fn invite_for(&self, server: &ServerInfo) -> Option<String> {
        let (_, fingerprint) = self.view().fingerprint?;
        let secret = self.vault.lock().unwrap().get(&invite::scope(&fingerprint, &server.invite))?;
        Some(Invite::new(&server.invite, secret, &fingerprint)?.text())
    }

    pub fn enter_group(&self, group: GroupId) {
        self.command(Command::Enter(group));
    }

    pub fn set_muted(&self, muted: bool) {
        self.audio.muted.store(muted, Relaxed);
        self.send(ClientMsg::SetMuted(muted));
    }

    /// Opens microphone and output outside a call, for the settings screen.
    pub fn preview(&self) -> Result<Engine> {
        Engine::start(self.audio.clone(), |_| {})
    }

    fn command(&self, command: Command) {
        // Only fails if the network thread has already ended, while the app closes.
        let _ = self.commands.send(command);
    }
}

struct Worker {
    key: SigningKey,
    view: Arc<Mutex<View>>,
    vault: Arc<Mutex<Vault>>,
    audio: Arc<AudioShared>,
    changed: Box<dyn Fn() + Send + Sync>,
    rx: UnboundedReceiver<Command>,
}

/// Time for a requested call to get confirmation and keys; the server gives up on a stalled exchange
/// before that.
const KEYS_TIMEOUT: Duration = Duration::from_secs(15);
/// A write stalled for this long means the server is no longer reading.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Server messages read and not yet handled.
const PENDING_MESSAGES: usize = 64;

/// What the server showed last, and when.
struct Seen {
    snapshot: Snapshot,
    at: Instant,
}

enum End {
    /// Closing the app.
    Quit,
    Disconnect,
    Switch(Target),
    Lost,
    Replaced,
}

impl Worker {
    fn update(&self, f: impl FnOnce(&mut View)) {
        f(&mut self.view.lock().unwrap());
        (self.changed)();
    }

    /// Publishes the screen. The call shown is the one the person asked for, and the list of who is
    /// listening comes from the keys, not the server: nobody shows up without holding them, and nobody
    /// who holds them is hidden.
    fn show(&self, keys: &Keys, seen: &Seen, speaker: SpeakerId) {
        let mut snapshot = seen.snapshot.clone();
        let call = keys.active().filter(|c| Some(c.group) == snapshot.current_group);
        snapshot.current_group = call.map(|c| c.group);
        let secured = call.is_some_and(Call::is_ready);
        let me = self.key.verifying_key().to_bytes();
        let mut my_speaker = speaker;
        if let Some(call) = call {
            let group = snapshot.servers.iter_mut().flat_map(|s| &mut s.groups).find(|g| g.id == call.group);
            if let Some(group) = group {
                let listed = std::mem::take(&mut group.participants);
                if secured {
                    my_speaker = mixer_id(&me);
                    group.participants = call
                        .people()
                        .into_iter()
                        .map(|person| {
                            let listed = listed.iter().find(|p| p.user == person.user);
                            Participant {
                                speaker: mixer_id(&person.user),
                                user: person.user,
                                name: listed.filter(|_| person.user == me).map_or(person.name, |p| p.name.clone()),
                                muted: listed.is_some_and(|p| p.muted),
                            }
                        })
                        .collect();
                } else {
                    // Without keys, it is not yet known who else is listening.
                    group.participants = listed.into_iter().filter(|p| p.user == me).collect();
                }
            }
        }
        let at = seen.at;
        self.update(|v| {
            v.status = Status::Online;
            v.secured = secured;
            v.speaker = my_speaker;
            v.snapshot = snapshot;
            v.snapshot_at = Some(at);
        });
    }

    fn notice(&self, notice: Notice) {
        self.update(|v| v.notice = Some(notice));
    }

    /// Whoever creates a server generates its secret; the others get it in the invite.
    fn keep_own_secrets(&self, snapshot: &Snapshot, fingerprint: &str) {
        let mut vault = self.vault.lock().unwrap();
        for server in snapshot.servers.iter().filter(|s| s.is_owner) {
            let scope = invite::scope(fingerprint, &server.invite);
            if vault.get(&scope).is_none()
                && let Err(e) = invite::new_secret().and_then(|secret| vault.put(&scope, secret))
            {
                tracing::warn!("could not store the server secret: {e:#}");
            }
        }
    }

    /// Prepares the keys and returns the request to join. Without the server secret there is no request.
    fn enter(
        &self,
        keys: &mut Keys,
        group: GroupId,
        snapshot: &Snapshot,
        name: &str,
        fingerprint: &str,
    ) -> Option<ClientMsg> {
        let server = snapshot.servers.iter().find(|s| s.groups.iter().any(|g| g.id == group))?;
        if !keys.want(group) {
            return None;
        }
        let scope = invite::scope(fingerprint, &server.invite);
        let Some(secret) = self.vault.lock().unwrap().get(&scope) else {
            self.notice(Notice::NeedFullInvite);
            return None;
        };
        match Call::new(&self.key, name, group, &scope, &secret) {
            Ok((call, join)) => {
                let attempt = keys.begin(call);
                Some(ClientMsg::EnterGroup { group, attempt, join })
            }
            Err(e) => {
                tracing::warn!("call keys: {e:#}");
                self.notice(Notice::CryptoSetup);
                None
            }
        }
    }

    /// Handles a key message. Returns the reply to send; if something does not check out, leaves the
    /// call instead of going on unprotected.
    fn keys_message(&self, keys: &mut Keys, msg: ServerMsg) -> Option<ClientMsg> {
        let result = match msg {
            // The answer to an old request for the same group does not count for the current one.
            ServerMsg::CallStart { group, attempt } => keys.step(group, |call| {
                if call.attempt == attempt { call.start().map(|()| None) } else { Ok(None) }
            }),
            ServerMsg::CallWelcome { group, welcome } => {
                keys.step(group, |call| call.join(&welcome).map(|_| None))
            }
            ServerMsg::CallCommit { group, commit, mine } => {
                keys.step(group, |call| call.apply(&commit, mine).map(|()| None))
            }
            ServerMsg::CallChange { group, epoch, add, remove } => keys.step(group, |call| {
                if !call.is_ready() {
                    return Ok(None);
                }
                let Commit { commit, welcome, refused } = call.commit(&add, &remove)?;
                Ok(Some(ClientMsg::CallCommit { group, epoch, commit, welcome, refused }))
            }),
            _ => None,
        };
        match result? {
            Ok(reply) => reply,
            Err(e) => {
                tracing::warn!("call keys refused: {e:#}");
                keys.clear();
                self.notice(Notice::CryptoMismatch);
                Some(ClientMsg::LeaveGroup)
            }
        }
    }

    async fn run(mut self) {
        let mut next: Option<Target> = None;
        loop {
            let target = match next.take() {
                Some(t) => t,
                None => match self.rx.recv().await {
                    Some(Command::Connect(t)) => t,
                    // Also leaves behind a failure or a changed server, so another address can be typed.
                    Some(Command::Disconnect) => {
                        self.update(|v| *v = View::default());
                        continue;
                    }
                    Some(_) => continue,
                    None => return,
                },
            };
            self.update(|v| *v = View { status: Status::Connecting, ..Default::default() });
            match self.stay_connected(target).await {
                Ok(End::Quit) => return,
                Ok(End::Switch(t)) => next = Some(t),
                Ok(_) => self.update(|v| *v = View::default()),
                Err(status) => self.update(|v| *v = View { status, ..Default::default() }),
            }
        }
    }

    /// Connects and reconnects until told to stop. `Err` carries a situation with no automatic way out.
    async fn stay_connected(&mut self, mut target: Target) -> Result<End, Status> {
        let mut group: Option<GroupId> = None;
        let mut was_online = false;
        let mut wait = Duration::from_secs(1);
        loop {
            let sent_name = target.name.clone();
            let result = {
                let (key, to) = (self.key.clone(), target.clone());
                let attempt = net::connect(&to.server, &key, &to.name, to.known.as_deref());
                tokio::pin!(attempt);
                loop {
                    tokio::select! {
                        r = &mut attempt => break r,
                        c = self.rx.recv() => {
                            if let Some(end) = self.while_offline(c, &mut target, &mut group) {
                                return Ok(end);
                            }
                        }
                    }
                }
            };
            match result {
                Ok(mut link) => {
                    tracing::info!("connected to the server");
                    // Renamed while the connection was being made.
                    if target.name != sent_name {
                        tell(&link.conn, &mut link.send, &ClientMsg::SetName(target.name.clone())).await;
                    }
                    was_online = true;
                    wait = Duration::from_secs(1);
                    target.known = Some(link.fingerprint.clone());
                    match self.session(link, &mut target, &mut group).await {
                        End::Lost => {}
                        End::Replaced => return Err(Status::Failed(Failure::Replaced)),
                        end => return Ok(end),
                    }
                }
                Err(ConnectError::Fatal(reason)) => {
                    tracing::warn!("no connection: {reason}");
                    return Err(Status::Failed(reason));
                }
                Err(ConnectError::Changed { known, seen }) => {
                    tracing::warn!("the server is not the same as last time");
                    return Err(Status::ServerChanged { known, seen });
                }
                // The first time, a wrong address should show at once instead of being retried.
                Err(ConnectError::Retry(e)) if !was_online => {
                    tracing::warn!("no connection: {e:#}");
                    let reason = e.downcast_ref::<Failure>().cloned().unwrap_or(Failure::CannotConnect);
                    return Err(Status::Failed(reason));
                }
                Err(ConnectError::Retry(e)) => tracing::debug!("reconnecting: {e:#}"),
            }
            self.update(|v| {
                v.status = Status::Reconnecting { retry_at: Some(Instant::now() + wait) };
                v.speaking.clear();
            });
            let sleep = tokio::time::sleep(wait);
            tokio::pin!(sleep);
            loop {
                tokio::select! {
                    _ = &mut sleep => break,
                    c = self.rx.recv() => {
                        if matches!(c, Some(Command::RetryNow)) {
                            break;
                        }
                        if let Some(end) = self.while_offline(c, &mut target, &mut group) {
                            return Ok(end);
                        }
                    }
                }
            }
            self.update(|v| v.status = Status::Reconnecting { retry_at: None });
            wait = (wait * 2).min(Duration::from_secs(15));
        }
    }

    async fn session(&mut self, link: Link, target: &mut Target, group: &mut Option<GroupId>) -> End {
        let Link { conn, mut send, mut recv, speaker, fingerprint } = link;
        // Back from a drop, the screen only changes once the person is in the group again.
        let mut restoring = group.is_some();
        self.update(|v| {
            if !restoring {
                v.status = Status::Online;
            }
            v.speaker = speaker;
            v.fingerprint = Some((target.server.clone(), fingerprint.clone()));
        });

        // `read_msg` cannot be cancelled half-way, so it reads in its own task.
        let (msgs_tx, mut msgs) = channel(PENDING_MESSAGES);
        let reader = tokio::spawn(async move {
            while let Ok(msg) = read_msg::<_, ServerMsg>(&mut recv, MAX_SERVER_MSG).await {
                if msgs_tx.send(msg).await.is_err() {
                    break;
                }
            }
        });

        let mut engine: Option<Engine> = None;
        // Group whose sound is going through the engine.
        let mut heard_group: Option<GroupId> = None;
        let mut engine_failed = false;
        let mut sent_mute = false;
        let mut mute_check = tokio::time::interval(Duration::from_millis(300));
        // Restores what applied before a drop, as soon as the server shows the groups.
        let mut restore = *group;
        let mut keys = Keys::default();
        let mut seen = Seen { snapshot: Snapshot::default(), at: Instant::now() };
        let mut reply: Option<ClientMsg> = None;
        // Group waiting for confirmation or keys, and since when.
        let mut waiting: Option<(GroupId, Instant)> = None;
        let end = loop {
            // To the others, someone without a microphone shows as muted.
            let mute = self.audio.is_closed();
            if mute != sent_mute {
                sent_mute = mute;
                tell(&conn, &mut send, &ClientMsg::SetMuted(mute)).await;
            }
            if let Some(msg) = reply.take() {
                tell(&conn, &mut send, &msg).await;
            }
            if let Some(wanted) = keys.take_next() {
                reply = self.enter(&mut keys, wanted, &seen.snapshot, &target.name, &fingerprint);
                continue;
            }

            waiting = keys.unready().map(|g| waiting.filter(|w| w.0 == g).unwrap_or_else(|| (g, Instant::now())));
            if waiting.is_some_and(|(_, since)| since.elapsed() > KEYS_TIMEOUT) {
                keys.clear();
                restoring = false;
                *group = None;
                self.notice(Notice::CallNoAnswer);
                self.show(&keys, &seen, speaker);
                reply = Some(ClientMsg::LeaveGroup);
                continue;
            }

            // On switching groups, what was captured or received in the previous one is thrown away.
            let group_now = keys.active().map(|c| c.group);
            if let Some(engine) = engine.as_ref().filter(|_| group_now != heard_group) {
                engine.flush();
            }
            heard_group = group_now;
            // Sound only opens in a call the person asked for.
            if keys.active().is_none() {
                engine = None;
                engine_failed = false;
            } else if engine.is_none() && !engine_failed {
                let (conn, media) = (conn.clone(), keys.media());
                // Without keys, nothing goes out.
                let send = move |p: bytes::Bytes| {
                    if let Some(sealed) = media.lock().unwrap().seal(&p) {
                        let _ = conn.send_datagram(sealed.into());
                    }
                };
                match Engine::start(self.audio.clone(), send) {
                    Ok(e) => engine = Some(e),
                    Err(e) => {
                        engine_failed = true;
                        self.notice(Notice::Sound(format!("{e:#}")));
                    }
                }
            }

            tokio::select! {
                reason = conn.closed() => break lost(reason),
                _ = mute_check.tick() => {}
                Ok(packet) = conn.read_datagram() => {
                    if let Some(engine) = &engine
                        && let Some(plain) = keys.media().lock().unwrap().open(&packet)
                    {
                        engine.receive(plain.into());
                    }
                }
                msg = msgs.recv() => match msg {
                    // Without reading the server there is no knowing who came or went: drop and redo.
                    None => break match conn.close_reason() {
                        Some(reason) => lost(reason),
                        None => {
                            conn.close(0u32.into(), b"");
                            End::Lost
                        }
                    },
                    Some(ServerMsg::State(snapshot)) => {
                        self.keep_own_secrets(&snapshot, &fingerprint);
                        seen = Seen { snapshot, at: Instant::now() };
                        // Someone was removed and the invite replaced: the old secret goes out of use.
                        if keys.outdated(|g| scope_of(&seen.snapshot, g, &fingerprint)) {
                            keys.clear();
                            restore = None;
                            restoring = false;
                            *group = None;
                            self.notice(Notice::InviteChanged);
                            self.show(&keys, &seen, speaker);
                            reply = Some(ClientMsg::LeaveGroup);
                            continue;
                        }
                        if let Some(wanted) = restore.take() {
                            reply = self.enter(&mut keys, wanted, &seen.snapshot, &target.name, &fingerprint);
                        }
                        keys.confirm(seen.snapshot.current_group);
                        if restoring && keys.active().is_none() && keys.wanted().is_some() {
                            continue;
                        }
                        restoring = false;
                        *group = keys.wanted();
                        self.show(&keys, &seen, speaker);
                    }
                    Some(ServerMsg::Speaking(speaking)) => self.update(|v| v.speaking = speaking),
                    Some(ServerMsg::CallRefused { group: refused, reason }) => {
                        keys.refused(refused);
                        // The group may have filled up or been deleted during the drop.
                        restoring = false;
                        *group = keys.wanted();
                        self.show(&keys, &seen, speaker);
                        self.notice(Notice::Refused(reason));
                    }
                    Some(ServerMsg::Error(reason)) => self.notice(Notice::Refused(reason)),
                    Some(msg @ (ServerMsg::CallStart { .. }
                    | ServerMsg::CallChange { .. }
                    | ServerMsg::CallCommit { .. }
                    | ServerMsg::CallWelcome { .. })) => {
                        reply = self.keys_message(&mut keys, msg);
                        if !restoring {
                            *group = keys.wanted();
                            self.show(&keys, &seen, speaker);
                        }
                    }
                    Some(ServerMsg::Welcome { .. } | ServerMsg::Rejected(_) | ServerMsg::Refused(_)) => {}
                },
                command = self.rx.recv() => match command {
                    Some(Command::Enter(wanted)) => {
                        reply = self.enter(&mut keys, wanted, &seen.snapshot, &target.name, &fingerprint);
                        restoring = false;
                        *group = keys.wanted();
                    }
                    Some(Command::Send(msg)) => {
                        match &msg {
                            // Sent at the start of the loop, together with the missing microphone.
                            ClientMsg::SetMuted(_) => continue,
                            ClientMsg::SetName(name) => target.name = name.clone(),
                            ClientMsg::LeaveGroup => {
                                keys.clear();
                                restore = None;
                                restoring = false;
                                *group = None;
                                self.show(&keys, &seen, speaker);
                            }
                            _ => {}
                        }
                        reply = Some(msg);
                    }
                    other => {
                        if let Some(end) = self.while_offline(other, target, group) {
                            break end;
                        }
                    }
                },
            }
        };
        reader.abort();
        conn.close(0u32.into(), b"");
        // Gives the goodbye time to arrive, so the person leaves the call at once.
        if !matches!(end, End::Lost) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        end
    }

    /// Handles a command that does not go to the server. Requests made while offline are dropped.
    fn while_offline(
        &self,
        command: Option<Command>,
        target: &mut Target,
        group: &mut Option<GroupId>,
    ) -> Option<End> {
        match command {
            None => return Some(End::Quit),
            Some(Command::Disconnect) => return Some(End::Disconnect),
            Some(Command::Connect(t)) => return Some(End::Switch(t)),
            Some(Command::Send(ClientMsg::SetName(name))) => target.name = name,
            Some(Command::Send(ClientMsg::LeaveGroup)) => {
                *group = None;
                self.update(|v| v.snapshot.current_group = None);
            }
            Some(Command::Send(_) | Command::Enter(_) | Command::RetryNow) => {}
        }
        None
    }
}

/// A failed write drops the connection, which is then remade.
async fn tell(conn: &quinn::Connection, send: &mut quinn::SendStream, msg: &ClientMsg) {
    if !matches!(tokio::time::timeout(WRITE_TIMEOUT, write_msg(send, msg)).await, Ok(Ok(()))) {
        conn.close(0u32.into(), b"");
    }
}

/// What the invite secret of this group's server is filed under right now.
fn scope_of(snapshot: &Snapshot, group: GroupId, fingerprint: &str) -> Option<String> {
    let server = snapshot.servers.iter().find(|s| s.groups.iter().any(|g| g.id == group))?;
    Some(invite::scope(fingerprint, &server.invite))
}

fn lost(reason: quinn::ConnectionError) -> End {
    match reason {
        quinn::ConnectionError::ApplicationClosed(c) if c.error_code == CLOSE_REPLACED.into() => End::Replaced,
        other => {
            tracing::warn!("connection lost: {other}");
            End::Lost
        }
    }
}
