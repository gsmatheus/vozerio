//! Bridge between the screen and the network: takes commands, keeps the connection alive and
//! publishes the state.

use crate::{
    audio::{AudioShared, Engine},
    e2ee::{Call, Commit, mixer_id},
    invite::{self, CodeKeys},
    keys::Keys,
    membership::{self, Todo},
    net::{self, ConnectError, Failure, Link},
    screen::{Screen, Wish},
    vault::Vault,
};
use anyhow::Result;
use ed25519_dalek::SigningKey;
use std::{
    collections::{HashSet, VecDeque},
    path::Path,
    sync::{Arc, Mutex, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, WeakUnboundedSender, channel, unbounded_channel};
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
    /// The server's key is not on this computer and did not arrive: the invite code is needed.
    NeedInvite,
    /// A key could not be made or saved.
    CannotStore,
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
    /// Who is asking to use this computer's mouse and keyboard, and the number of the request.
    pub control_asked: Option<(UserId, u32)>,
    /// The server the last code led to, until the screen takes it.
    pub joined: Option<ServerId>,
}

enum Command {
    Connect(Target),
    Disconnect,
    RetryNow,
    Enter(GroupId),
    Send(ClientMsg),
    /// Made on another thread for the server with this fingerprint: dropped if that is not where the app
    /// is any more.
    SendFor(String, ClientMsg),
    Join(String, CodeKeys),
    Tell(Notice),
    /// What the person wants to show or watch changed.
    Screen,
}

/// Making and opening keys takes long on purpose, so it happens away from the screen and the network.
fn off_thread(commands: UnboundedSender<Command>, job: impl FnOnce() -> Result<Command> + Send + 'static) {
    let run = move || {
        let command = job().unwrap_or_else(|e| {
            tracing::warn!("server key: {e:#}");
            Command::Tell(Notice::CannotStore)
        });
        // Only fails while the app closes.
        let _ = commands.send(command);
    };
    if let Err(e) = std::thread::Builder::new().name("vozerio-keys".into()).spawn(run) {
        tracing::warn!("server key: {e}");
    }
}

#[derive(Clone)]
struct Target {
    server: String,
    name: String,
    known: Option<String>,
}

pub struct Client {
    key: SigningKey,
    commands: UnboundedSender<Command>,
    view: Arc<Mutex<View>>,
    vault: Arc<Mutex<Vault>>,
    pub audio: Arc<AudioShared>,
    pub screen: Arc<Screen>,
}

impl Client {
    /// `dir` holds the server keys. `changed` is called, from another thread, whenever the screen
    /// needs to be redrawn.
    pub fn start(key: SigningKey, dir: &Path, changed: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let (commands, rx) = unbounded_channel();
        let vault = Arc::new(Mutex::new(Vault::open(dir)?));
        let view = Arc::new(Mutex::new(View::default()));
        let audio = Arc::new(AudioShared::default());
        let screen = Arc::new(Screen::default());
        let worker = Worker {
            key: key.clone(),
            commands: commands.downgrade(),
            view: view.clone(),
            vault: vault.clone(),
            audio: audio.clone(),
            screen: screen.clone(),
            changed: Box::new(changed),
            rx,
        };
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        std::thread::Builder::new()
            .name("vozerio-net".into())
            .spawn(move || runtime.block_on(worker.run()))?;
        Ok(Self { key, commands, view, vault, audio, screen })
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

    /// Joins a server with its invite code. The code stays here: the server only gets what it leads to.
    /// `View::joined` tells which server it was.
    pub fn join(&self, code: &str) -> Result<(), JoinError> {
        let code = invite::find_code(code).ok_or(JoinError::Incomplete)?;
        let fingerprint = self.fingerprint().ok_or(JoinError::NotConnected)?;
        off_thread(self.commands.clone(), move || {
            let keys = CodeKeys::derive(&code, &fingerprint)?;
            Ok(Command::Join(fingerprint, keys))
        });
        Ok(())
    }

    pub fn take_joined(&self) -> Option<ServerId> {
        self.view.lock().unwrap().joined.take()
    }

    pub fn create_server(&self, name: &str, color: ServerColor) {
        let Some(fingerprint) = self.fingerprint() else { return };
        let (me, vault, name) = (self.key.clone(), self.vault.clone(), name.to_owned());
        off_thread(self.commands.clone(), move || {
            let key = membership::new_key(&vault, &me, &fingerprint, invite::random()?, 1, None)?;
            Ok(Command::SendFor(fingerprint, ClientMsg::CreateServer { name, color, key }))
        });
    }

    /// Takes someone out. The key and the code change, and whoever stays gets the new ones.
    pub fn remove_member(&self, server: ServerId, user: UserId) {
        self.change_key(server, Some(user));
    }

    /// Replaces the invite code, so the old one stops working.
    pub fn new_code(&self, server: ServerId) {
        self.change_key(server, None);
    }

    fn change_key(&self, server: ServerId, removing: Option<UserId>) {
        let Some(fingerprint) = self.fingerprint() else { return };
        let access = self.view().snapshot.servers.into_iter().find(|s| s.id == server).map(|s| s.access);
        let Some(access) = access else { return };
        let (me, vault) = (self.key.clone(), self.vault.clone());
        off_thread(self.commands.clone(), move || {
            let (space, epoch) = match access {
                Some(a) => (a.space, a.epoch + 1),
                None => (invite::random()?, 1),
            };
            let key = membership::new_key(&vault, &me, &fingerprint, space, epoch, removing)?;
            let msg = match removing {
                Some(user) => ClientMsg::RemoveMember { server, user, key },
                None => ClientMsg::Rekey { server, key },
            };
            Ok(Command::SendFor(fingerprint, msg))
        });
    }

    /// A server's invite code, if this computer has its current key.
    pub fn code_for(&self, server: &ServerInfo) -> Option<String> {
        let fingerprint = self.fingerprint()?;
        let (_, key) = membership::current(&self.vault.lock().unwrap(), &fingerprint, server)?;
        Some(invite::code_text(&key.code))
    }

    fn fingerprint(&self) -> Option<String> {
        Some(self.view.lock().unwrap().fingerprint.as_ref()?.1.clone())
    }

    pub fn enter_group(&self, group: GroupId) {
        self.command(Command::Enter(group));
    }

    pub fn set_muted(&self, muted: bool) {
        self.audio.muted.store(muted, Relaxed);
        self.send(ClientMsg::SetMuted(muted));
    }

    /// Shows this screen to the call. Returns the number to ask `screen` for turns with.
    pub fn share_screen(&self) -> u32 {
        let run = self.screen.share();
        self.command(Command::Screen);
        run
    }

    pub fn stop_sharing(&self) {
        self.screen.stop_sharing();
        self.command(Command::Screen);
    }

    /// Receives the screen of someone in the call. Returns the number to ask `screen` for frames with.
    pub fn watch(&self, user: Option<UserId>) -> u32 {
        let run = self.screen.watch(user);
        self.command(Command::Screen);
        run
    }

    /// Asks who is being watched to lend their mouse and keyboard.
    pub fn ask_control(&self, user: UserId) {
        self.send(ClientMsg::AskControl(user));
    }

    /// Gives up asking or gives the mouse and keyboard back.
    pub fn leave_control(&self) {
        self.send(ClientMsg::LeaveControl);
    }

    /// Says no to who asked for this computer's mouse and keyboard.
    pub fn refuse_control(&self, user: UserId) {
        self.view.lock().unwrap().control_asked = None;
        self.send(ClientMsg::RefuseControl(user));
    }

    /// Tells the person in control why nothing answers, and stops obeying while the owner is active.
    pub fn hold_control(&self, why: Option<Hold>) {
        if self.screen.hold(why) {
            self.command(Command::Screen);
        }
    }

    /// Lends this computer's mouse and keyboard to one person watching; `None` takes them back at once.
    pub fn allow_control(&self, user: Option<UserId>) -> Result<()> {
        self.view.lock().unwrap().control_asked = None;
        self.screen.allow(user)?;
        self.command(Command::Screen);
        Ok(())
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
    /// Weak, so that the channel still closes with the app.
    commands: WeakUnboundedSender<Command>,
    view: Arc<Mutex<View>>,
    vault: Arc<Mutex<Vault>>,
    audio: Arc<AudioShared>,
    screen: Arc<Screen>,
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
    /// who holds them is hidden. `resuming` is a call closed by a change of key, about to be rejoined.
    fn show(&self, keys: &Keys, seen: &Seen, speaker: SpeakerId, resuming: Option<GroupId>) {
        let mut snapshot = seen.snapshot.clone();
        let call = keys.active().filter(|c| Some(c.group) == snapshot.current_group);
        snapshot.current_group = call.map(|c| c.group).or(resuming);
        let secured = call.is_some_and(Call::is_ready);
        let me = self.key.verifying_key().to_bytes();
        let mut my_speaker = speaker;
        let mut control_asked = None;
        if let Some(current) = snapshot.current_group {
            let group = snapshot.servers.iter_mut().flat_map(|s| &mut s.groups).find(|g| g.id == current);
            if let Some(group) = group {
                let listed = std::mem::take(&mut group.participants);
                if let Some(call) = call.filter(|_| secured) {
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
                                sharing: listed.is_some_and(|p| p.sharing),
                                control: listed.and_then(|p| p.control),
                                hold: listed.and_then(|p| p.hold),
                                watching: listed.and_then(|p| p.watching),
                                asking: listed.and_then(|p| p.asking),
                            }
                        })
                        .collect();
                    self.screen.follow(&me, &group.participants);
                    if self.screen.wish().sharing {
                        let asks = |p: &Participant| Some((p.user, p.asking.filter(|_| p.watching == Some(me))?));
                        control_asked = group.participants.iter().filter_map(asks).min_by_key(|(_, number)| *number);
                    }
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
            v.control_asked = control_asked;
        });
    }

    fn notice(&self, notice: Notice) {
        self.update(|v| v.notice = Some(notice));
    }

    /// Takes in new keys and returns what to tell the server about them. `asked` keeps each thing
    /// from being sent twice.
    fn follow_keys(&self, snapshot: &Snapshot, fingerprint: &str, asked: &mut Asked) -> Vec<ClientMsg> {
        let me = self.key.verifying_key().to_bytes();
        let mut out = Vec::new();
        for server in &snapshot.servers {
            let todo = membership::keep(&mut self.vault.lock().unwrap(), &self.key, fingerprint, server);
            let id = server.id;
            match todo {
                Ok(Todo::Nothing) => {}
                Ok(Todo::Prove { epoch, mac }) => {
                    if asked.insert((id, epoch, me)) {
                        out.push(ClientMsg::Prove { server: id, epoch, mac });
                    }
                }
                Ok(Todo::Grant { epoch, mut grants }) => {
                    grants.retain(|(user, _)| asked.insert((id, epoch, *user)));
                    if !grants.is_empty() {
                        out.push(ClientMsg::Grant { server: id, epoch, grants });
                    }
                }
                Ok(Todo::FirstKey) => {
                    if asked.insert((id, 0, me))
                        && let Some(commands) = self.commands.upgrade()
                    {
                        let (me, vault) = (self.key.clone(), self.vault.clone());
                        let fingerprint = fingerprint.to_owned();
                        off_thread(commands, move || {
                            let space = invite::random()?;
                            let key = membership::new_key(&vault, &me, &fingerprint, space, 1, None)?;
                            Ok(Command::SendFor(fingerprint, ClientMsg::Rekey { server: id, key }))
                        });
                    }
                }
                Err(e) => {
                    tracing::warn!("server key: {e:#}");
                    self.notice(Notice::CannotStore);
                }
            }
        }
        // Who leaves and comes back starts over.
        asked.retain(|(server, _, user)| {
            snapshot.servers.iter().any(|s| s.id == *server && s.members.iter().any(|m| m.user == *user))
        });
        out
    }

    /// Opens, with the typed code, the server it led to. `true`: found.
    fn open_invite(&self, keys: &CodeKeys, snapshot: &Snapshot, fingerprint: &str) -> bool {
        for server in &snapshot.servers {
            match membership::accept(&mut self.vault.lock().unwrap(), keys, fingerprint, server) {
                Ok(false) => continue,
                Ok(true) => self.update(|v| v.joined = Some(server.id)),
                Err(e) => {
                    tracing::warn!("invite refused: {e:#}");
                    self.notice(Notice::CryptoMismatch);
                }
            }
            return true;
        }
        false
    }

    /// Prepares the keys and returns the request to join. Without the server key there is no request.
    fn enter(
        &self,
        keys: &mut Keys,
        group: GroupId,
        snapshot: &Snapshot,
        name: &str,
        fingerprint: &str,
    ) -> Option<ClientMsg> {
        let server = server_of(snapshot, group)?;
        if !keys.want(group) {
            return None;
        }
        let Some((bound, key)) = membership::current(&self.vault.lock().unwrap(), fingerprint, server) else {
            self.notice(Notice::NeedInvite);
            return None;
        };
        match Call::new(&self.key, name, group, &bound, &key.secret) {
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
        // The server that group was in, so that going back cannot end up in another one.
        let mut home: Option<(GroupId, Home)> = None;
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
                    match self.session(link, &mut target, &mut group, &mut home).await {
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

    async fn session(
        &mut self,
        link: Link,
        target: &mut Target,
        group: &mut Option<GroupId>,
        home: &mut Option<(GroupId, Home)>,
    ) -> End {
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
        let mut outbox: VecDeque<ClientMsg> = VecDeque::new();
        let mut asked = Asked::new();
        let me = self.key.verifying_key().to_bytes();
        let screen = tokio::spawn(self.screen.clone().carry(conn.clone(), me, keys.media()));
        // What the server already knows about screens.
        let mut told = Wish::default();
        let mut screen_group: Option<GroupId> = None;
        // Codes typed, until the server shows what each one opens.
        let mut joining: Vec<CodeKeys> = Vec::new();
        // Group to go back to once the key of its server is here, which server that is, and since when.
        let mut resume: Option<(GroupId, Home, Instant)> = None;
        // Group waiting for confirmation or keys, and since when.
        let mut waiting: Option<(GroupId, Instant)> = None;
        let end = loop {
            // To the others, someone without a microphone shows as muted.
            let mute = self.audio.is_closed();
            if mute != sent_mute {
                sent_mute = mute;
                tell(&conn, &mut send, &ClientMsg::SetMuted(mute)).await;
            }
            // Screens only exist inside a call with keys, and never follow the person into another.
            let secured = keys.active().filter(|c| c.is_ready()).map(|c| c.group);
            if secured.is_none() || (screen_group.is_some() && secured != screen_group) {
                self.screen.leave();
                told = self.screen.wish();
                if self.view.lock().unwrap().control_asked.is_some() {
                    self.update(|v| v.control_asked = None);
                }
            }
            screen_group = secured;
            let wish = self.screen.wish();
            outbox.extend(wish.news(&told));
            told = wish;
            while let Some(msg) = outbox.pop_front() {
                tell(&conn, &mut send, &msg).await;
            }
            if let Some(wanted) = keys.take_next() {
                outbox.extend(self.enter(&mut keys, wanted, &seen.snapshot, &target.name, &fingerprint));
                continue;
            }
            if resume.is_some_and(|(_, _, since)| since.elapsed() > KEYS_TIMEOUT) {
                resume = None;
                *group = None;
                self.notice(Notice::NeedInvite);
                self.show(&keys, &seen, speaker, None);
                continue;
            }

            waiting = keys.unready().map(|g| waiting.filter(|w| w.0 == g).unwrap_or_else(|| (g, Instant::now())));
            if waiting.is_some_and(|(_, since)| since.elapsed() > KEYS_TIMEOUT) {
                keys.clear();
                restoring = false;
                *group = None;
                self.notice(Notice::CallNoAnswer);
                self.show(&keys, &seen, speaker, None);
                outbox.push_back(ClientMsg::LeaveGroup);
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
                        let before = std::mem::replace(&mut seen, Seen { snapshot, at: Instant::now() }).snapshot;
                        joining.retain(|keys| !self.open_invite(keys, &seen.snapshot, &fingerprint));
                        outbox.extend(self.follow_keys(&seen.snapshot, &fingerprint, &mut asked));
                        // The server's key changed: the call made with the old one ends, and is made
                        // again as soon as the new one is here.
                        if keys.outdated(|g| scope_of(&seen.snapshot, g, &fingerprint)) {
                            resume = keys.wanted().and_then(|g| Some((g, home_of(&before, g)?, Instant::now())));
                            keys.clear();
                            restore = None;
                            restoring = false;
                            outbox.push_back(ClientMsg::LeaveGroup);
                        }
                        // Back to where the person was before a drop: same server, once its key is here.
                        if let Some(wanted) = restore.take() {
                            let now = home_of(&seen.snapshot, wanted).filter(|&now| *home == Some((wanted, now)));
                            resume = now.map(|h| (wanted, h, Instant::now()));
                            restoring = false;
                        }
                        if let Some((wanted, at, _)) = resume {
                            let server = server_of(&seen.snapshot, wanted);
                            match server.filter(|_| home_of(&seen.snapshot, wanted) == Some(at)) {
                                // Removed from the server, or the group is gone.
                                None => resume = None,
                                Some(server) => {
                                    let vault = self.vault.lock().unwrap();
                                    let ready = membership::current(&vault, &fingerprint, server).is_some();
                                    drop(vault);
                                    if ready {
                                        resume = None;
                                        restoring = true;
                                        let enter = self.enter(&mut keys, wanted, &seen.snapshot, &target.name, &fingerprint);
                                        outbox.extend(enter);
                                    }
                                }
                            }
                        }
                        keys.confirm(seen.snapshot.current_group);
                        if restoring && keys.active().is_none() && keys.wanted().is_some() {
                            continue;
                        }
                        restoring = false;
                        let resuming = resume.map(|r| r.0);
                        *group = keys.wanted().or(resuming);
                        if let Some(g) = *group
                            && let Some(at) = home_of(&seen.snapshot, g)
                        {
                            *home = Some((g, at));
                        }
                        self.show(&keys, &seen, speaker, resuming);
                    }
                    Some(ServerMsg::Speaking(speaking)) => self.update(|v| v.speaking = speaking),
                    Some(ServerMsg::CallRefused { group: refused, reason }) => {
                        keys.refused(refused);
                        // The group may have filled up or been deleted during the drop.
                        restoring = false;
                        resume = None;
                        *group = keys.wanted();
                        self.show(&keys, &seen, speaker, None);
                        self.notice(Notice::Refused(reason));
                    }
                    Some(ServerMsg::Error(reason)) => {
                        if reason == Refusal::NotWatching {
                            self.screen.permission_refused();
                        }
                        self.notice(Notice::Refused(reason));
                    }
                    Some(ServerMsg::KeyframeWanted) => self.screen.whole_wanted(),
                    Some(msg @ (ServerMsg::CallStart { .. }
                    | ServerMsg::CallChange { .. }
                    | ServerMsg::CallCommit { .. }
                    | ServerMsg::CallWelcome { .. })) => {
                        outbox.extend(self.keys_message(&mut keys, msg));
                        if !restoring {
                            let resuming = resume.map(|r| r.0);
                            *group = keys.wanted().or(resuming);
                            self.show(&keys, &seen, speaker, resuming);
                        }
                    }
                    Some(ServerMsg::Welcome { .. } | ServerMsg::Rejected(_) | ServerMsg::Refused(_)) => {}
                },
                command = self.rx.recv() => match command {
                    Some(Command::Enter(wanted)) => {
                        outbox.extend(self.enter(&mut keys, wanted, &seen.snapshot, &target.name, &fingerprint));
                        restore = None;
                        restoring = false;
                        resume = None;
                        *group = keys.wanted();
                        // Noted now: the connection may drop before the server confirms.
                        if let Some(g) = *group
                            && let Some(at) = home_of(&seen.snapshot, g)
                        {
                            *home = Some((g, at));
                        }
                    }
                    // Told to the server at the start of the loop.
                    Some(Command::Screen) => {}
                    Some(Command::SendFor(print, msg)) => {
                        if print == fingerprint {
                            outbox.push_back(msg);
                        }
                    }
                    Some(Command::Join(print, code)) => {
                        if print == fingerprint {
                            outbox.push_back(ClientMsg::JoinServer { lookup: code.lookup });
                            if joining.len() == MAX_JOINING {
                                joining.remove(0);
                            }
                            joining.push(code);
                        }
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
                                resume = None;
                                *group = None;
                                self.show(&keys, &seen, speaker, None);
                            }
                            _ => {}
                        }
                        outbox.push_back(msg);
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
        screen.abort();
        self.screen.unlink();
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
            Some(Command::Tell(notice)) => self.notice(notice),
            Some(
                Command::Send(_) | Command::SendFor(..) | Command::Join(..) | Command::Enter(_) | Command::RetryNow | Command::Screen,
            ) => {}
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

/// Codes waiting for the server at the same time.
const MAX_JOINING: usize = 16;

/// A server, as far as its keys go: the same group anywhere else is not the same call.
type Home = (ServerId, SpaceId);

fn home_of(snapshot: &Snapshot, group: GroupId) -> Option<Home> {
    let server = server_of(snapshot, group)?;
    Some((server.id, server.access.as_ref()?.space))
}

/// What has been said about keys on this connection: server, epoch and about whom.
type Asked = HashSet<(ServerId, u32, UserId)>;

fn server_of(snapshot: &Snapshot, group: GroupId) -> Option<&ServerInfo> {
    snapshot.servers.iter().find(|s| s.groups.iter().any(|g| g.id == group))
}

/// The key of this group's server that counts right now.
fn scope_of(snapshot: &Snapshot, group: GroupId, fingerprint: &str) -> Option<String> {
    let access = server_of(snapshot, group)?.access.as_ref()?;
    Some(invite::bound(&invite::scope(fingerprint, &access.space), access.epoch))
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
