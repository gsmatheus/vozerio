//! Servidor do Vozerio: autentica pessoas, guarda servidores e grupos e repassa a voz.
//! A voz não é mixada nem decodificada aqui: cada quadro é copiado para o resto do grupo.

mod calls;
mod limits;
mod store;

pub use limits::Limits;

use anyhow::{Context, Result, bail};
use calls::{Call, Outbox};
use ed25519_dalek::{Signature, VerifyingKey};
use quinn::{Connection, Endpoint, VarInt};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use limits::{Gate, RateLimit};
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

const MAX_GROUP_PARTICIPANTS: usize = 25;
const MAX_CONNECTIONS: usize = 2000;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// O normal são 50 quadros por segundo; a folga cobre rajadas da rede.
const VOICE_FRAMES_PER_SEC: f64 = 75.0;
const COMMANDS_PER_SEC: f64 = 10.0;
/// De quanto em quanto tempo o servidor confere quem está falando.
const SPEAKING_CHECK: Duration = Duration::from_millis(150);
/// Quem ficou este tempo sem mandar voz parou de falar.
const SPEAKING_FOR: Duration = Duration::from_millis(400);
/// Mensagens de chave esperando para sair; uma conexão que acumula tantas não está lendo.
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
    /// Precisa ser chamado dentro de um runtime tokio.
    pub fn bind(config: Config) -> Result<Self> {
        std::fs::create_dir_all(&config.data_dir)
            .with_context(|| format!("criando {}", config.data_dir.display()))?;
        let store = Store::open(&config.data_dir.join("vozerio.db"))?;
        let endpoint = Endpoint::server(tls_config(&config.data_dir)?, config.bind)
            .with_context(|| format!("abrindo a porta UDP {}", config.bind))?;
        Ok(Self { endpoint, hub: Arc::new(Hub::new(store, Arc::new(Gate::new(config.limits)))) })
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.endpoint.local_addr()?)
    }

    /// Atende conexões até `stop` terminar; então avisa os apps e encerra.
    pub async fn run(self, stop: impl Future<Output = ()>) {
        tokio::select! {
            _ = self.accept_loop() => {}
            _ = self.speaking_loop() => {}
            _ = stop => {}
        }
        self.endpoint.close(VarInt::from_u32(0), b"servidor encerrado");
        let _ = tokio::time::timeout(Duration::from_secs(3), self.endpoint.wait_idle()).await;
    }

    async fn speaking_loop(&self) {
        let mut tick = tokio::time::interval(SPEAKING_CHECK);
        loop {
            tick.tick().await;
            self.hub.publish_speaking();
            if let Err(e) = self.hub.drop_stalled() {
                warn!("ao encerrar uma troca de chaves parada: {e:#}");
            }
        }
    }

    async fn accept_loop(&self) {
        // Vagas reservadas antes do handshake, para os que estão chegando também contarem.
        let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        while let Some(incoming) = self.endpoint.accept().await {
            // Antes de contar contra um endereço, confirma que ele é mesmo de quem está chamando.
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
                debug!(%addr, "recusada: limite do endereço");
                incoming.refuse();
                continue;
            };
            let hub = self.hub.clone();
            tokio::spawn(async move {
                let _held = (slot, permit);
                match incoming.await {
                    Ok(conn) => {
                        if let Err(e) = serve(hub, conn, addr.ip()).await {
                            debug!(%addr, "conexão terminou: {e:#}");
                        }
                    }
                    Err(e) => debug!(%addr, "falha no handshake: {e}"),
                }
            });
        }
    }
}

// `ring` compila sem dependências extras em todos os sistemas; o aviso é só sobre pós-quântico.
#[allow(deprecated)]
/// O certificado é próprio e fica gravado: o app memoriza a impressão digital na primeira conexão.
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
        _ => bail!("cert.der e key.der precisam existir juntos em {}", dir.display()),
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
        .max_concurrent_uni_streams(0u8.into())
        .max_idle_timeout(Some(Duration::from_secs(15).try_into()?))
        // Voz atrasada não serve: fila curta, e o quinn descarta o mais antigo.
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
    /// Só o estado mais recente interessa; um app lento não acumula fila.
    state: watch::Sender<Snapshot>,
    speaking: watch::Sender<Vec<SpeakerId>>,
    /// Mensagens de chave: todas, na ordem.
    events: mpsc::Sender<ServerMsg>,
    group: Option<GroupId>,
    muted: bool,
}

struct Inner {
    store: Store,
    sessions: BTreeMap<SpeakerId, Session>,
    next_speaker: SpeakerId,
    /// As conversas em andamento.
    calls: HashMap<GroupId, Call>,
}

/// O que `send_loop` acompanha para uma conexão.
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
    /// Para cada pessoa que pode falar, as conexões que a escutam. Fica fora do `Mutex`
    /// para que a voz nunca espere pelo banco de dados.
    routes: RwLock<HashMap<SpeakerId, Route>>,
    gate: Arc<Gate>,
}

impl Hub {
    fn new(store: Store, gate: Arc<Gate>) -> Self {
        Self {
            inner: Mutex::new(Inner { store, sessions: BTreeMap::new(), next_speaker: 1, calls: HashMap::new() }),
            routes: RwLock::default(),
            gate,
        }
    }

    /// `ip` é o da chegada: a conexão pode mudar de endereço depois, e os limites não mudam com ela.
    fn connect(&self, user: UserId, name: String, conn: Connection, ip: IpAddr) -> Result<(SpeakerId, Updates)> {
        let mut inner = self.inner.lock().unwrap();
        // IDs são de graça de criar; o total e o ritmo por endereço são limitados.
        if !inner.store.user_exists(&user)? {
            if inner.store.user_count()? >= self.gate.limits.users {
                bail!("Este servidor não aceita mais pessoas novas.");
            }
            if !self.gate.new_user(ip) {
                bail!("Muitos IDs novos vindos da sua rede. Tente mais tarde.");
            }
        }
        inner.store.upsert_user(&user, &name)?;
        // O mesmo ID em outra janela ou computador: vale a conexão mais nova.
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
        let session = Session { user, ip, name, conn, state, speaking, events, group: None, muted: false };
        inner.sessions.insert(speaker, session);
        let published = inner.store.servers_of(&user).and_then(|servers| self.publish(&mut inner, &servers, &[user]));
        if let Err(e) = published {
            inner.sessions.remove(&speaker);
            return Err(e);
        }
        Ok((speaker, Updates { state: state_rx, speaking: speaking_rx, events: events_rx }))
    }

    fn disconnect(&self, speaker: SpeakerId) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        // Já removida quando outra conexão da mesma pessoa assumiu.
        let Some(session) = inner.sessions.remove(&speaker) else { return Ok(()) };
        // Mesmo sem o banco, a chamada e as rotas de voz precisam ser refeitas.
        let servers = inner.store.servers_of(&session.user).unwrap_or_else(|e| {
            warn!("ao desconectar: {e:#}");
            Vec::new()
        });
        self.publish(&mut inner, &servers, &[])
    }

    fn handle(&self, speaker: SpeakerId, msg: ClientMsg) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let inner = &mut *inner;
        let session = inner.sessions.get_mut(&speaker).context("sessão encerrada")?;
        let user = session.user;
        // Quem precisa receber o estado novo: membros destes servidores e estas pessoas.
        let mut servers = Vec::new();
        let mut users = vec![user];
        match msg {
            ClientMsg::Hello { .. } => bail!("Você já entrou."),
            ClientMsg::SetName(name) => {
                let name = clean_name(&name)?;
                inner.store.upsert_user(&user, &name)?;
                session.name = name;
                servers = inner.store.servers_of(&user)?;
            }
            ClientMsg::CreateServer { name, color } => {
                let name = clean_name(&name)?;
                if inner.store.server_count()? >= self.gate.limits.servers {
                    bail!("Este servidor não aceita mais servidores novos.");
                }
                if !self.gate.new_server(session.ip) {
                    bail!("Muitos servidores criados a partir da sua rede. Tente mais tarde.");
                }
                servers.push(inner.store.create_server(&user, &name, color)?);
            }
            ClientMsg::JoinServer { invite } => servers.push(inner.store.join_server(&user, &invite)?),
            // Sem ter saído de nada, ninguém precisa de um estado novo.
            ClientMsg::LeaveServer(id) => servers.extend(inner.store.leave_server(&user, id)?.then_some(id)),
            ClientMsg::DeleteServer(id) => {
                let members = inner.store.members_of(id)?;
                inner.store.delete_server(&user, id)?;
                users.extend(members);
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
                    Err(e) => Err(e.to_string()),
                    Ok(_) if count >= MAX_GROUP_PARTICIPANTS => {
                        Err(format!("Este grupo está cheio ({MAX_GROUP_PARTICIPANTS} pessoas)."))
                    }
                    Ok(_) if join.len() > MAX_JOIN_BYTES => Err("Pedido de entrada inválido.".into()),
                    Ok(server) => Ok(server),
                };
                let session = inner.sessions.get_mut(&speaker).context("sessão encerrada")?;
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
                    let reason = "Seu convite deste servidor está desatualizado. Peça o convite completo de novo.";
                    out.push((id, ServerMsg::CallRefused { group, reason: reason.into() }));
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
        }
        // Grupo apagado ou servidor deixado: tira a pessoa da chamada.
        for s in inner.sessions.values_mut() {
            if let Some(group) = s.group
                && inner.store.group_for_member(&s.user, group).is_err()
            {
                s.group = None;
            }
        }
        self.publish(inner, &servers, &users)
    }

    /// Tira da chamada quem deixou uma troca de chaves sem resposta, para não travar os demais.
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
            let reason = "Você saiu da chamada: o app não respondeu à troca de chaves.".into();
            users.push(user);
            servers.push(inner.store.group_for_member(&user, group)?);
            deliver(&inner.sessions, vec![(speaker, ServerMsg::CallRefused { group, reason })]);
        }
        self.publish(inner, &servers, &users)
    }

    /// Refaz as rotas de voz e envia o estado novo a quem foi afetado.
    fn publish(&self, inner: &mut Inner, servers: &[ServerId], users: &[UserId]) -> Result<()> {
        *self.routes.write().unwrap() = build_routes(&inner.sessions);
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

    /// Avisa cada pessoa quando muda quem está falando nos grupos dos servidores dela.
    fn publish_speaking(&self) {
        let speaking: HashSet<SpeakerId> = {
            let routes = self.routes.read().unwrap();
            let is_speaking = |r: &Route| r.last_voice.lock().unwrap().is_some_and(|t| t.elapsed() < SPEAKING_FOR);
            routes.iter().filter(|(_, r)| is_speaking(r)).map(|(id, _)| *id).collect()
        };
        for session in self.inner.lock().unwrap().sessions.values() {
            // O último estado enviado já diz quais grupos a pessoa pode ver.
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
        // A marca de fim de fala vai aberta; o resto é cifrado e o servidor não lê.
        *route.last_voice.lock().unwrap() = (packet[0] & VOICE_END == 0).then(Instant::now);
        let mut out = Vec::with_capacity(4 + packet.len());
        out.extend_from_slice(&speaker.to_be_bytes());
        out.extend_from_slice(packet);
        let out = bytes::Bytes::from(out);
        for listener in &route.listeners {
            // Voz é descartável: uma falha aqui afeta só este quadro.
            let _ = listener.send_datagram(out.clone());
        }
    }
}

/// Entrega as mensagens de chave. Quem não as está lendo perde a conexão.
fn deliver(sessions: &BTreeMap<SpeakerId, Session>, out: Outbox) {
    for (speaker, msg) in out {
        if let Some(s) = sessions.get(&speaker)
            && s.events.try_send(msg).is_err()
        {
            s.conn.close(VarInt::from_u32(0), b"fila cheia");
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
                })
                .collect();
        }
        servers.push(info);
    }
    Ok(Snapshot { servers, current_group: viewer.group })
}

fn verify_hello(conn: &Connection, msg: ClientMsg) -> Result<(UserId, String)> {
    let ClientMsg::Hello { version, user, signature, name } = msg else {
        bail!("Era esperada a mensagem de entrada.");
    };
    if version != PROTOCOL_VERSION {
        bail!("Versão incompatível (app {version}, servidor {PROTOCOL_VERSION}). Atualize o app.");
    }
    let mut proof = [0; 32];
    if conn.export_keying_material(&mut proof, AUTH_LABEL, &user).is_err() {
        bail!("Falha ao validar a sessão.");
    }
    let valid = VerifyingKey::from_bytes(&user)
        .ok()
        .zip(Signature::from_slice(&signature).ok())
        .is_some_and(|(key, sig)| key.verify_strict(&proof, &sig).is_ok());
    if !valid {
        bail!("Não foi possível confirmar o seu ID.");
    }
    Ok((user, clean_name(&name)?))
}

async fn serve(hub: Arc<Hub>, conn: Connection, ip: IpAddr) -> Result<()> {
    let (mut send, mut recv) = tokio::time::timeout(HANDSHAKE_TIMEOUT, conn.accept_bi()).await??;
    // Sem se identificar, ninguém faz o servidor reservar mais que isto.
    let hello = tokio::time::timeout(HANDSHAKE_TIMEOUT, read_msg(&mut recv, MAX_HELLO_MSG)).await??;
    let accepted = verify_hello(&conn, hello).and_then(|(user, name)| {
        Ok((user, hub.connect(user, name, conn.clone(), ip).map_err(public)?))
    });
    let (user, (speaker, updates)) = match accepted {
        Ok(ok) => ok,
        Err(e) => {
            write_msg(&mut send, &ServerMsg::Rejected(e.to_string())).await?;
            send.finish()?;
            // Espera a mensagem chegar antes de derrubar a conexão.
            let _ = tokio::time::timeout(Duration::from_secs(3), send.stopped()).await;
            return Ok(());
        }
    };
    info!(speaker, user = short_id(&user), "entrou");

    let (errors_tx, errors_rx) = mpsc::channel(16);
    let result = tokio::select! {
        r = send_loop(send, speaker, updates, errors_rx) => r,
        r = command_loop(&hub, speaker, recv, errors_tx) => r,
        r = voice_loop(&hub, speaker, &conn) => r,
    };
    if let Err(e) = hub.disconnect(speaker) {
        warn!("ao desconectar: {e:#}");
    }
    conn.close(VarInt::from_u32(0), b"");
    info!(speaker, "saiu");
    result
}

/// O que a pessoa pode ler de um erro: detalhes do banco ficam só no registro.
fn public(e: anyhow::Error) -> anyhow::Error {
    if e.is::<rusqlite::Error>() {
        warn!("banco de dados: {e:#}");
        anyhow::anyhow!("Erro interno do servidor.")
    } else {
        e
    }
}

async fn send_loop(
    mut send: quinn::SendStream,
    speaker: SpeakerId,
    updates: Updates,
    mut errors: mpsc::Receiver<String>,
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
    errors: mpsc::Sender<String>,
) -> Result<()> {
    let mut limit = RateLimit::new(COMMANDS_PER_SEC, COMMANDS_PER_SEC);
    loop {
        let msg: ClientMsg = read_msg(&mut recv, MAX_CLIENT_MSG).await?;
        // Freia em vez de descartar, para nenhum pedido sumir.
        while !limit.allow() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if let Err(e) = hub.handle(speaker, msg) {
            let _ = errors.try_send(public(e).to_string());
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
