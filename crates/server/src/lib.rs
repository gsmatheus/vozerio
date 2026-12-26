//! Vozerio server: authenticates people, stores servers and groups and relays voice.
//! Voice is neither mixed nor decoded here: each frame is copied to the rest of the group. Screens and
//! remote input also pass through encrypted.

mod calls;
mod limits;
mod screen;
mod store;

pub use limits::Limits;

use anyhow::{Context, Result, bail};
use calls::{Call, Outbox};
use ed25519_dalek::{Signature, VerifyingKey};
use quinn::{Connection, Endpoint, VarInt};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use limits::{Gate, RateLimit};
use screen::{Lane, Packets, Screens};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant},
};
use store::Store;
use tokio::sync::{Semaphore, mpsc, watch};
use tracing::{debug, info, warn};
use vozerio_protocol::*;

const MAX_CONNECTIONS: usize = 2000;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// The norm is 50 frames per second; the slack covers network bursts.
const VOICE_FRAMES_PER_SEC: f64 = 75.0;
const COMMANDS_PER_SEC: f64 = 10.0;
/// How often the server checks who is speaking.
const SPEAKING_CHECK: Duration = Duration::from_millis(150);
/// Anyone who sent no voice for this long has stopped speaking.
const SPEAKING_FOR: Duration = Duration::from_millis(400);
/// Key messages waiting to leave; a connection that piles up this many is not reading.
const MAX_PENDING_EVENTS: usize = 256;

pub struct Config {
    pub bind: SocketAddr,
    pub data_dir: PathBuf,
    pub limits: Limits,
}

pub struct Server {
    endpoint: Endpoint,
    hub: Arc<Hub>,
}

impl Server {
    /// Must be called inside a tokio runtime.
    pub fn bind(config: Config) -> Result<Self> {
        std::fs::create_dir_all(&config.data_dir)
            .with_context(|| format!("creating {}", config.data_dir.display()))?;
        let store = Store::open(&config.data_dir.join("vozerio.db"))?;
        let endpoint = Endpoint::server(tls_config(&config.data_dir)?, config.bind)
            .with_context(|| format!("opening UDP port {}", config.bind))?;
        Ok(Self { endpoint, hub: Arc::new(Hub::new(store, Arc::new(Gate::new(config.limits)))) })
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.endpoint.local_addr()?)
    }

    /// Serves connections until `stop` finishes; then tells the apps and shuts down.
    pub async fn run(self, stop: impl Future<Output = ()>) {
        tokio::select! {
            _ = self.accept_loop() => {}
            _ = self.speaking_loop() => {}
            _ = stop => {}
        }
        self.endpoint.close(VarInt::from_u32(0), b"server shut down");
        let _ = tokio::time::timeout(Duration::from_secs(3), self.endpoint.wait_idle()).await;
    }

    async fn speaking_loop(&self) {
        let mut tick = tokio::time::interval(SPEAKING_CHECK);
        loop {
            tick.tick().await;
            self.hub.publish_speaking();
            self.hub.screens.ask_keyframes();
            if let Err(e) = self.hub.drop_stalled() {
                warn!("ending a stalled key exchange: {e:#}");
            }
        }
    }

    async fn accept_loop(&self) {
        // Slots are taken before the handshake, so those still arriving count too.
        let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        while let Some(incoming) = self.endpoint.accept().await {
            // Before counting against an address, confirm it really belongs to the caller.
            if !incoming.remote_address_validated() {
                let _ = incoming.retry();
                continue;
            }
            let addr = incoming.remote_address();
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                incoming.refuse();
                continue;
            };
            let Some(permit) = self.hub.gate.enter(addr.ip()) else {
                debug!(%addr, "refused: address limit");
                incoming.refuse();
                continue;
            };
            let hub = self.hub.clone();
            tokio::spawn(async move {
                let _held = (slot, permit);
                match incoming.await {
                    Ok(conn) => {
                        if let Err(e) = serve(hub, conn, addr.ip()).await {
                            debug!(%addr, "connection ended: {e:#}");
                        }
                    }
                    Err(e) => debug!(%addr, "handshake failed: {e}"),
                }
            });
        }
    }
}

// `ring` builds without extra dependencies on every system; the warning is only about post-quantum.
#[allow(deprecated)]
/// The certificate is self-made and kept: the app remembers its fingerprint on the first connection.
fn tls_config(dir: &Path) -> Result<quinn::ServerConfig> {
    let (cert_path, key_path) = (dir.join("cert.der"), dir.join("key.der"));
    let (cert, key) = match (cert_path.exists(), key_path.exists()) {
        (true, true) => (std::fs::read(&cert_path)?, std::fs::read(&key_path)?),
        (false, false) => {
            let made = rcgen::generate_simple_self_signed(vec!["vozerio".to_owned()])?;
            let (cert, key) = (made.cert.der().to_vec(), made.signing_key.serialize_der());
            write_private(&key_path, &key)?;
            std::fs::write(&cert_path, &cert)?;
            (cert, key)
        }
        _ => bail!("cert.der and key.der must exist together in {}", dir.display()),
    };
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(cert)], PrivatePkcs8KeyDer::from(key).into())?;
    tls.alpn_protocols = vec![ALPN.to_vec()];

    let mut config =
        quinn::ServerConfig::with_crypto(Arc::new(quinn::crypto::rustls::QuicServerConfig::try_from(tls)?));
    let mut transport = quinn::TransportConfig::default();
    transport
        .max_concurrent_bidi_streams(1u8.into())
        // Opened up only to who shares or controls a screen.
        .max_concurrent_uni_streams(0u8.into())
        .max_idle_timeout(Some(Duration::from_secs(15).try_into()?))
        // How much one connection can make the server hold before it is read.
        .receive_window((2u32 << 20).into())
        // Late voice is useless: a short queue, and quinn drops the oldest.
        .datagram_send_buffer_size(32 * 1024);
    config.transport_config(Arc::new(transport));
    Ok(config)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)?;
    Ok(())
}

struct Session {
    user: UserId,
    ip: IpAddr,
    name: String,
    conn: Connection,
    /// Only the latest state matters; a slow app builds up no queue.
    state: watch::Sender<Snapshot>,
    speaking: watch::Sender<Vec<SpeakerId>>,
    /// Key messages: all of them, in order.
    events: mpsc::Sender<ServerMsg>,
    group: Option<GroupId>,
    muted: bool,
    /// The group this person's screen is being shown to.
    sharing: Option<GroupId>,
    watching: Option<UserId>,
    control: Option<Control>,
    hold: Option<Hold>,
    asking: Option<u32>,
    lane: Arc<Lane>,
}

struct Inner {
    store: Store,
    sessions: BTreeMap<SpeakerId, Session>,
    next_speaker: SpeakerId,
    /// Requests to control a screen so far.
    asks: u32,
    /// Ongoing conversations.
    calls: HashMap<GroupId, Call>,
}

/// What `send_loop` watches for one connection.
struct Updates {
    state: watch::Receiver<Snapshot>,
    speaking: watch::Receiver<Vec<SpeakerId>>,
    events: mpsc::Receiver<ServerMsg>,
}

struct Route {
    listeners: Vec<Connection>,
    last_voice: Mutex<Option<Instant>>,
}

struct Hub {
    inner: Mutex<Inner>,
    /// For each person who may speak, the connections listening. Kept outside the `Mutex`
    /// so voice never waits for the database.
    routes: RwLock<HashMap<SpeakerId, Route>>,
    screens: Screens,
    gate: Arc<Gate>,
}

impl Hub {
    fn new(store: Store, gate: Arc<Gate>) -> Self {
        Self {
            inner: Mutex::new(Inner { store, sessions: BTreeMap::new(), next_speaker: 1, asks: 0, calls: HashMap::new() }),
            routes: RwLock::default(),
            screens: Screens::default(),
            gate,
        }
    }

    /// `ip` is the one at arrival: the connection may change address later, and limits do not follow it.
    fn connect(&self, user: UserId, name: String, conn: Connection, ip: IpAddr) -> Result<(SpeakerId, Updates, Packets)> {
        let mut inner = self.inner.lock().unwrap();
        // IDs cost nothing to create; the total and the rate per address are limited.
        if !inner.store.user_exists(&user)? {
            if inner.store.user_count()? >= self.gate.limits.users {
                return Err(Refusal::NoNewPeople.into());
            }
            if !self.gate.new_user(ip) {
                return Err(Refusal::TooManyNewIds.into());
            }
        }
        inner.store.upsert_user(&user, &name)?;
        // The same ID in another window or computer: the newest connection wins.
        let old: Vec<_> = inner.sessions.iter().filter(|(_, s)| s.user == user).map(|(id, _)| *id).collect();
        for id in old {
            if let Some(s) = inner.sessions.remove(&id) {
                s.conn.close(VarInt::from_u32(CLOSE_REPLACED), b"replaced");
            }
        }
        let speaker = inner.next_speaker;
        inner.next_speaker += 1;
        let (state, state_rx) = watch::channel(Snapshot::default());
        let (speaking, speaking_rx) = watch::channel(Vec::new());
        let (events, events_rx) = mpsc::channel(MAX_PENDING_EVENTS);
        let (lane, packets) = Lane::new();
        let session = Session {
            user,
            ip,
            name,
            conn,
            state,
            speaking,
            events,
            group: None,
            muted: false,
            sharing: None,
            watching: None,
            control: None,
            hold: None,
            asking: None,
            lane,
        };
        inner.sessions.insert(speaker, session);
        let published = inner.store.servers_of(&user).and_then(|servers| self.publish(&mut inner, &servers, &[user]));
        if let Err(e) = published {
            inner.sessions.remove(&speaker);
            return Err(e);
        }
        Ok((speaker, Updates { state: state_rx, speaking: speaking_rx, events: events_rx }, packets))
    }

    fn disconnect(&self, speaker: SpeakerId) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        // Already removed when the same person's other connection took over.
        let Some(session) = inner.sessions.remove(&speaker) else { return Ok(()) };
        // Even without the database, the call and voice routes must be rebuilt.
        let servers = inner.store.servers_of(&session.user).unwrap_or_else(|e| {
            warn!("while disconnecting: {e:#}");
            Vec::new()
        });
        self.publish(&mut inner, &servers, &[])
    }

    fn handle(&self, speaker: SpeakerId, msg: ClientMsg) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let inner = &mut *inner;
        let session = inner.sessions.get_mut(&speaker).context("session closed")?;
        let user = session.user;
        // Who needs the new state: members of these servers and these people.
        let mut servers = Vec::new();
        let mut users = vec![user];
        // Set once the new routes are in place, so that no frame from the old ones undoes it.
        let mut catching_up = None;
        match msg {
            ClientMsg::Hello { .. } => return Err(Refusal::UnexpectedMessage.into()),
            ClientMsg::SetName(name) => {
                let name = clean_name(&name)?;
                inner.store.upsert_user(&user, &name)?;
                session.name = name;
                servers = inner.store.servers_of(&user)?;
            }
            ClientMsg::CreateServer { name, color, key } => {
                let name = clean_name(&name)?;
                if inner.store.server_count()? >= self.gate.limits.servers {
                    return Err(Refusal::NoNewServers.into());
                }
                if !self.gate.new_server(session.ip) {
                    return Err(Refusal::TooManyNewServers.into());
                }
                servers.push(inner.store.create_server(&user, &name, color, &key)?);
            }
            ClientMsg::JoinServer { lookup } => servers.push(inner.store.join_server(&user, &lookup)?),
            // Having left nothing, nobody needs a new state.
            ClientMsg::LeaveServer(id) => servers.extend(inner.store.leave_server(&user, id)?.then_some(id)),
            ClientMsg::DeleteServer(id) => {
                let members = inner.store.members_of(id)?;
                inner.store.delete_server(&user, id)?;
                users.extend(members);
            }
            // The loop below takes the removed person out of any call, which changes its keys.
            ClientMsg::RemoveMember { server, user: target, key } => {
                inner.store.remove_member(&user, server, &target, &key)?;
                users.push(target);
                servers.push(server);
                end_calls(inner, server)?;
            }
            ClientMsg::Rekey { server, key } => {
                inner.store.rekey(&user, server, &key)?;
                servers.push(server);
                end_calls(inner, server)?;
            }
            ClientMsg::Prove { server, epoch, mac } => {
                inner.store.prove(&user, server, epoch, &mac)?;
                servers.push(server);
            }
            ClientMsg::Grant { server, epoch, grants } => {
                inner.store.grant(&user, server, epoch, &grants)?;
                servers.push(server);
            }
            ClientMsg::CreateGroup { server, name } => {
                inner.store.create_group(&user, server, &clean_name(&name)?)?;
                servers.push(server);
            }
            ClientMsg::DeleteGroup(id) => servers.push(inner.store.delete_group(&user, id)?),
            ClientMsg::EnterGroup { group: id, attempt, join } => {
                let previous = session.group;
                if previous == Some(id) {
                    return Ok(());
                }
                let count = inner.sessions.values().filter(|s| s.group == Some(id)).count();
                let allowed = match inner.store.group_for_member(&user, id) {
                    Err(e) => Err(public(e)),
                    Ok(_) if count >= MAX_GROUP_PARTICIPANTS => Err(Refusal::GroupFull),
                    Ok(_) if join.len() > MAX_JOIN_BYTES => Err(Refusal::InvalidJoinRequest),
                    Ok(server) => Ok(server),
                };
                let session = inner.sessions.get_mut(&speaker).context("session closed")?;
                let server = match allowed {
                    Ok(server) => server,
                    Err(reason) => {
                        deliver(&inner.sessions, vec![(speaker, ServerMsg::CallRefused { group: id, reason })]);
                        return Ok(());
                    }
                };
                session.group = Some(id);
                inner.calls.entry(id).or_insert_with(Call::new).wait(speaker, user, join, attempt);
                servers.push(server);
                if let Some(previous) = previous {
                    servers.push(inner.store.group_for_member(&user, previous)?);
                }
            }
            ClientMsg::CallCommit { group, epoch, commit, welcome, refused } => {
                let Some(call) = inner.calls.get_mut(&group) else { return Ok(()) };
                let mut out = Outbox::new();
                let rejected = call.answer(speaker, group, epoch, commit, welcome, &refused, &mut out);
                for id in rejected {
                    let Some(s) = inner.sessions.get_mut(&id) else { continue };
                    s.group = None;
                    out.push((id, ServerMsg::CallRefused { group, reason: Refusal::OutdatedInvite }));
                    users.push(s.user);
                    servers.push(inner.store.group_for_member(&s.user, group)?);
                }
                deliver(&inner.sessions, out);
            }
            ClientMsg::LeaveGroup => {
                if let Some(id) = session.group.take() {
                    servers.push(inner.store.group_for_member(&user, id)?);
                }
            }
            ClientMsg::SetMuted(muted) => {
                session.muted = muted;
                if let Some(id) = session.group {
                    servers.push(inner.store.group_for_member(&user, id)?);
                }
            }
            ClientMsg::ShareScreen(on) => {
                let group = session.group.ok_or(Refusal::NotInCall)?;
                session.sharing = on.then_some(group);
                if on {
                    session.conn.set_max_concurrent_uni_streams(screen::STREAMS);
                }
                servers.push(inner.store.group_for_member(&user, group)?);
            }
            ClientMsg::Watch(target) => {
                let group = session.group.ok_or(Refusal::NotInCall)?;
                if let Some(target) = target
                    && screen::owner(&inner.sessions, group, &target).is_none_or(|id| id == speaker)
                {
                    return Err(Refusal::NotSharing.into());
                }
                let session = inner.sessions.get_mut(&speaker).context("session closed")?;
                if session.watching != target {
                    session.asking = None;
                }
                session.watching = target;
                catching_up = Some(session.lane.clone());
                servers.push(inner.store.group_for_member(&user, group)?);
            }
            ClientMsg::AskControl(target) => {
                let group = session.group.ok_or(Refusal::NotInCall)?;
                if session.watching != Some(target) {
                    return Err(Refusal::NotWatching.into());
                }
                inner.asks = inner.asks.wrapping_add(1);
                session.asking = session.asking.or(Some(inner.asks));
                servers.push(inner.store.group_for_member(&user, group)?);
            }
            ClientMsg::RefuseControl(target) => {
                let group = session.group.ok_or(Refusal::NotInCall)?;
                let mut others = inner.sessions.values_mut().filter(|s| s.group == Some(group));
                if let Some(s) = others.find(|s| s.user == target && s.watching == Some(user)) {
                    s.asking = None;
                }
                servers.push(inner.store.group_for_member(&user, group)?);
            }
            ClientMsg::LeaveControl => {
                let group = session.group.ok_or(Refusal::NotInCall)?;
                session.asking = None;
                for s in inner.sessions.values_mut().filter(|s| s.group == Some(group)) {
                    s.control = s.control.filter(|c| c.user != user);
                }
                servers.push(inner.store.group_for_member(&user, group)?);
            }
            ClientMsg::HoldControl(hold) => {
                let group = session.group.ok_or(Refusal::NotInCall)?;
                session.hold = hold;
                servers.push(inner.store.group_for_member(&user, group)?);
            }
            ClientMsg::AllowControl(control) => {
                let group = session.group.ok_or(Refusal::NotInCall)?;
                if session.sharing.is_none() {
                    return Err(Refusal::NotSharing.into());
                }
                // Whatever comes next, the previous permission is over.
                session.control = None;
                session.hold = None;
                if let Some(control) = control {
                    let mut others = inner.sessions.values_mut().filter(|s| s.group == Some(group));
                    match others.find(|s| s.user == control.user && s.watching == Some(user)) {
                        Some(s) => {
                            s.asking = None;
                            s.conn.set_max_concurrent_uni_streams(screen::STREAMS);
                        }
                        None => {
                            let server = inner.store.group_for_member(&user, group)?;
                            self.publish(inner, &[server], &users)?;
                            return Err(Refusal::NotWatching.into());
                        }
                    }
                    inner.sessions.get_mut(&speaker).context("session closed")?.control = Some(control);
                }
                servers.push(inner.store.group_for_member(&user, group)?);
            }
        }
        // Group deleted, server left or person removed: take them out of the call.
        for s in inner.sessions.values_mut() {
            if let Some(group) = s.group
                && inner.store.group_for_member(&s.user, group).is_err()
            {
                s.group = None;
            }
        }
        self.publish(inner, &servers, &users)?;
        if let Some(lane) = catching_up {
            lane.needs_keyframe();
        }
        Ok(())
    }

    /// Takes out of the call whoever left a key exchange unanswered, so the others are not stuck.
    fn drop_stalled(&self) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let inner = &mut *inner;
        let timeout = self.gate.limits.commit_timeout;
        let stalled: Vec<_> =
            inner.calls.iter().filter_map(|(group, call)| Some((*group, call.stalled(timeout)?))).collect();
        if stalled.is_empty() {
            return Ok(());
        }
        let (mut servers, mut users) = (Vec::new(), Vec::new());
        for (group, speaker) in stalled {
            let Some(s) = inner.sessions.get_mut(&speaker) else { continue };
            s.group = None;
            let user = s.user;
            let reason = Refusal::KeyExchangeTimeout;
            users.push(user);
            servers.push(inner.store.group_for_member(&user, group)?);
            deliver(&inner.sessions, vec![(speaker, ServerMsg::CallRefused { group, reason })]);
        }
        self.publish(inner, &servers, &users)
    }

    /// Rebuilds voice routes and sends the new state to those affected.
    fn publish(&self, inner: &mut Inner, servers: &[ServerId], users: &[UserId]) -> Result<()> {
        screen::settle(&mut inner.sessions);
        *self.routes.write().unwrap() = build_routes(&inner.sessions);
        self.screens.rebuild(&inner.sessions);
        let sessions = &inner.sessions;
        let mut out = Outbox::new();
        inner.calls.retain(|group, call| {
            call.retain(|speaker| sessions.get(&speaker).is_some_and(|s| s.group == Some(*group)));
            call.advance(*group, &mut out);
            !call.is_empty()
        });
        deliver(sessions, out);

        let mut affected: HashSet<UserId> = users.iter().copied().collect();
        for server in servers {
            affected.extend(inner.store.members_of(*server)?);
        }
        for session in inner.sessions.values().filter(|s| affected.contains(&s.user)) {
            session.state.send_replace(snapshot(inner, session)?);
        }
        Ok(())
    }

    /// Tells each person when who is speaking changes in the groups of their servers.
    fn publish_speaking(&self) {
        let speaking: HashSet<SpeakerId> = {
            let routes = self.routes.read().unwrap();
            let is_speaking = |r: &Route| r.last_voice.lock().unwrap().is_some_and(|t| t.elapsed() < SPEAKING_FOR);
            routes.iter().filter(|(_, r)| is_speaking(r)).map(|(id, _)| *id).collect()
        };
        for session in self.inner.lock().unwrap().sessions.values() {
            // The last state sent already says which groups the person may see.
            let visible: Vec<SpeakerId> = if speaking.is_empty() {
                Vec::new()
            } else {
                let state = session.state.borrow();
                let groups = state.servers.iter().flat_map(|s| &s.groups);
                groups.flat_map(|g| &g.participants).map(|p| p.speaker).filter(|s| speaking.contains(s)).collect()
            };
            session.speaking.send_if_modified(|old| {
                let changed = *old != visible;
                *old = visible;
                changed
            });
        }
    }

    fn relay(&self, speaker: SpeakerId, packet: &[u8]) {
        let routes = self.routes.read().unwrap();
        let Some(route) = routes.get(&speaker) else { return };
        // The end-of-speech flag travels in the clear; the rest is encrypted and the server cannot read it.
        *route.last_voice.lock().unwrap() = (packet[0] & VOICE_END == 0).then(Instant::now);
        let mut out = Vec::with_capacity(4 + packet.len());
        out.extend_from_slice(&speaker.to_be_bytes());
        out.extend_from_slice(packet);
        let out = bytes::Bytes::from(out);
        for listener in &route.listeners {
            // Voice is disposable: a failure here affects only this frame.
            let _ = listener.send_datagram(out.clone());
        }
    }
}

/// Ends the calls of a server whose key changed: nobody may go on with the old one.
fn end_calls(inner: &mut Inner, server: ServerId) -> Result<()> {
    for session in inner.sessions.values_mut() {
        if let Some(group) = session.group
            && inner.store.group_server(group)? == Some(server)
        {
            session.group = None;
            inner.calls.remove(&group);
        }
    }
    Ok(())
}

/// Delivers key messages. Whoever is not reading them loses the connection.
fn deliver(sessions: &BTreeMap<SpeakerId, Session>, out: Outbox) {
    for (speaker, msg) in out {
        if let Some(s) = sessions.get(&speaker)
            && s.events.try_send(msg).is_err()
        {
            s.conn.close(VarInt::from_u32(0), b"queue full");
        }
    }
}

fn build_routes(sessions: &BTreeMap<SpeakerId, Session>) -> HashMap<SpeakerId, Route> {
    let mut rooms: HashMap<GroupId, Vec<(SpeakerId, &Session)>> = HashMap::new();
    for (id, s) in sessions {
        if let Some(group) = s.group {
            rooms.entry(group).or_default().push((*id, s));
        }
    }
    let mut routes = HashMap::new();
    for room in rooms.values() {
        for (id, _) in room.iter().filter(|(_, s)| !s.muted) {
            let listeners = room.iter().filter(|(other, _)| other != id).map(|(_, s)| s.conn.clone()).collect();
            routes.insert(*id, Route { listeners, last_voice: Mutex::new(None) });
        }
    }
    routes
}

fn snapshot(inner: &Inner, viewer: &Session) -> Result<Snapshot> {
    let online: HashSet<UserId> = inner.sessions.values().map(|s| s.user).collect();
    let mut servers = Vec::new();
    for id in inner.store.servers_of(&viewer.user)? {
        let mut info = inner.store.server_info(id, &viewer.user)?;
        for m in &mut info.members {
            m.online = online.contains(&m.user);
        }
        for g in &mut info.groups {
            g.talking_for = inner.calls.get(&g.id).map(|c| c.since.elapsed().as_secs() as u32);
            g.participants = inner
                .sessions
                .iter()
                .filter(|(_, s)| s.group == Some(g.id))
                .map(|(speaker, s)| Participant {
                    speaker: *speaker,
                    user: s.user,
                    name: s.name.clone(),
                    muted: s.muted,
                    sharing: s.sharing.is_some(),
                    control: s.control,
                    hold: s.hold,
                    watching: s.watching,
                    asking: s.asking,
                })
                .collect();
        }
        servers.push(info);
    }
    Ok(Snapshot { servers, current_group: viewer.group })
}

/// The error is the reply that turns the login down.
fn verify_hello(conn: &Connection, msg: ClientMsg) -> Result<(UserId, String), ServerMsg> {
    let refused = |reason| Err(ServerMsg::Refused(reason));
    let ClientMsg::Hello { version, user, signature, name } = msg else {
        return refused(Refusal::UnexpectedMessage);
    };
    if version != PROTOCOL_VERSION {
        return Err(ServerMsg::Rejected(format!(
            "Incompatible version (app {version}, server {PROTOCOL_VERSION}). Update the app."
        )));
    }
    let mut proof = [0; 32];
    if conn.export_keying_material(&mut proof, AUTH_LABEL, &user).is_err() {
        return refused(Refusal::InvalidSession);
    }
    let valid = VerifyingKey::from_bytes(&user)
        .ok()
        .zip(Signature::from_slice(&signature).ok())
        .is_some_and(|(key, sig)| key.verify_strict(&proof, &sig).is_ok());
    if !valid {
        return refused(Refusal::UnconfirmedId);
    }
    match clean_name(&name) {
        Ok(name) => Ok((user, name)),
        Err(reason) => refused(reason),
    }
}

async fn serve(hub: Arc<Hub>, conn: Connection, ip: IpAddr) -> Result<()> {
    let (mut send, mut recv) = tokio::time::timeout(HANDSHAKE_TIMEOUT, conn.accept_bi()).await??;
    // Without identifying themselves, nobody makes the server reserve more than this.
    let hello = tokio::time::timeout(HANDSHAKE_TIMEOUT, read_msg(&mut recv, MAX_HELLO_MSG)).await??;
    let accepted = verify_hello(&conn, hello).and_then(|(user, name)| {
        let connected = hub.connect(user, name, conn.clone(), ip);
        Ok((user, connected.map_err(|e| ServerMsg::Refused(public(e)))?))
    });
    let (user, (speaker, updates, packets)) = match accepted {
        Ok(ok) => ok,
        Err(reply) => {
            write_msg(&mut send, &reply).await?;
            send.finish()?;
            // Waits for the message to arrive before dropping the connection.
            let _ = tokio::time::timeout(Duration::from_secs(3), send.stopped()).await;
            return Ok(());
        }
    };
    info!(speaker, user = short_id(&user), "joined");

    let (errors_tx, errors_rx) = mpsc::channel(16);
    let result = tokio::select! {
        r = send_loop(send, speaker, updates, errors_rx) => r,
        r = command_loop(&hub, speaker, recv, errors_tx) => r,
        r = voice_loop(&hub, speaker, &conn) => r,
        r = screen::receive(&hub.screens, speaker, &conn) => r,
        r = screen::send(&conn, packets) => r,
    };
    if let Err(e) = hub.disconnect(speaker) {
        warn!("while disconnecting: {e:#}");
    }
    conn.close(VarInt::from_u32(0), b"");
    info!(speaker, "left");
    result
}

/// What the person is told about an error: unexpected details stay in the log.
fn public(e: anyhow::Error) -> Refusal {
    e.downcast_ref::<Refusal>().copied().unwrap_or_else(|| {
        warn!("request failed: {e:#}");
        Refusal::Internal
    })
}

async fn send_loop(
    mut send: quinn::SendStream,
    speaker: SpeakerId,
    updates: Updates,
    mut errors: mpsc::Receiver<Refusal>,
) -> Result<()> {
    let Updates { mut state, mut speaking, mut events } = updates;
    write_msg(&mut send, &ServerMsg::Welcome { speaker }).await?;
    state.mark_changed();
    loop {
        let msg = tokio::select! {
            changed = state.changed() => {
                changed?;
                ServerMsg::State(state.borrow_and_update().clone())
            }
            changed = speaking.changed() => {
                changed?;
                ServerMsg::Speaking(speaking.borrow_and_update().clone())
            }
            Some(msg) = events.recv() => msg,
            Some(e) = errors.recv() => ServerMsg::Error(e),
        };
        write_msg(&mut send, &msg).await?;
    }
}

async fn command_loop(
    hub: &Hub,
    speaker: SpeakerId,
    mut recv: quinn::RecvStream,
    errors: mpsc::Sender<Refusal>,
) -> Result<()> {
    let mut limit = RateLimit::new(COMMANDS_PER_SEC, COMMANDS_PER_SEC);
    loop {
        let msg: ClientMsg = read_msg(&mut recv, MAX_CLIENT_MSG).await?;
        // Brakes instead of dropping, so no request is lost.
        while !limit.allow() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if let Err(e) = hub.handle(speaker, msg) {
            let _ = errors.try_send(public(e));
        }
    }
}

async fn voice_loop(hub: &Hub, speaker: SpeakerId, conn: &Connection) -> Result<()> {
    let mut limit = RateLimit::new(VOICE_FRAMES_PER_SEC, VOICE_FRAMES_PER_SEC);
    loop {
        let packet = conn.read_datagram().await?;
        if (2..=MAX_VOICE_BYTES).contains(&packet.len()) && limit.allow() {
            hub.relay(speaker, &packet);
        }
    }
}
