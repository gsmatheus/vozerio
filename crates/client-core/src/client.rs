//! Ponte entre a tela e a rede: recebe comandos, mantém a conexão viva e publica o estado.

use crate::{
    audio::{AudioShared, Engine},
    e2ee::{Call, Commit, mixer_id},
    invite::{self, Invite, Vault},
    keys::Keys,
    net::{self, ConnectError, Link},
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
    /// A conexão caiu e está sendo refeita. Sem hora marcada, a tentativa já começou.
    Reconnecting { retry_at: Option<Instant> },
    /// Quem respondeu não é o servidor memorizado: impressões digitais de antes e de agora.
    ServerChanged { known: String, seen: String },
    /// Parou; só volta com um novo pedido.
    Failed(String),
}

#[derive(Debug, Clone, Default)]
pub struct View {
    pub status: Status,
    pub speaker: SpeakerId,
    /// Durante uma reconexão, guarda o que valia antes da queda.
    pub snapshot: Snapshot,
    pub snapshot_at: Option<Instant>,
    /// Quem fala nos grupos visíveis, segundo o servidor.
    pub speaking: Vec<SpeakerId>,
    /// Último pedido recusado.
    pub notice: Option<String>,
    /// A chamada em andamento já tem as chaves de ponta a ponta.
    pub secured: bool,
    /// Endereço e impressão digital a memorizar.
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
    /// `dir` guarda os segredos dos convites. `changed` é chamado, de outra thread, sempre que a
    /// tela precisa ser redesenhada.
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
        tracing::info!("conectando a {server}");
        self.command(Command::Connect(Target { server: server.into(), name: name.into(), known }));
    }

    pub fn disconnect(&self) {
        self.command(Command::Disconnect);
    }

    /// Durante uma reconexão, tenta agora em vez de esperar.
    pub fn retry_now(&self) {
        self.command(Command::RetryNow);
    }

    pub fn send(&self, msg: ClientMsg) {
        self.command(Command::Send(msg));
    }

    /// Entra em um servidor com o convite completo. O segredo fica aqui; só o código é enviado, e é
    /// ele que volta.
    pub fn join(&self, invite: &str) -> Result<String, String> {
        let invite = Invite::parse(invite).ok_or("Esse convite está incompleto. Copie o convite inteiro e cole aqui.")?;
        let Some((_, fingerprint)) = self.view().fingerprint else {
            return Err("Sem conexão com o servidor.".into());
        };
        if !invite.is_for(&fingerprint) {
            return Err("Esse convite é de outro servidor.".into());
        }
        let scope = invite::scope(&fingerprint, &invite.code);
        self.vault.lock().unwrap().put(&scope, invite.secret).map_err(|e| {
            tracing::warn!("não foi possível guardar o convite: {e:#}");
            "Não foi possível guardar o convite neste computador."
        })?;
        self.send(ClientMsg::JoinServer { invite: invite.code.clone() });
        Ok(invite.code)
    }

    /// O convite completo de um servidor, se este computador tiver o segredo dele.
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

    /// Abre microfone e saída fora de uma chamada, para a tela de som.
    pub fn preview(&self) -> Result<Engine> {
        Engine::start(self.audio.clone(), |_| {})
    }

    fn command(&self, command: Command) {
        // Só falha se a thread de rede já terminou, ao fechar o app.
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

/// Prazo para uma chamada pedida ganhar confirmação e chaves; o servidor desiste de uma troca
/// parada antes disso.
const KEYS_TIMEOUT: Duration = Duration::from_secs(15);
/// Uma escrita parada por este tempo significa que o servidor não está mais lendo.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Mensagens do servidor lidas e ainda não tratadas.
const PENDING_MESSAGES: usize = 64;

/// O que o servidor mostrou por último e quando.
struct Seen {
    snapshot: Snapshot,
    at: Instant,
}

enum End {
    /// Fechar o app.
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

    /// Publica a tela. A chamada mostrada é a que a própria pessoa pediu, e a lista de quem ouve vem
    /// das chaves, não do servidor: ninguém aparece sem estar nelas, e ninguém que está nelas fica
    /// escondido.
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
                    // Sem chaves, ainda não se sabe quem mais ouve.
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

    fn notice(&self, text: impl Into<String>) {
        let text = text.into();
        self.update(|v| v.notice = Some(text));
    }

    /// Quem cria um servidor gera o segredo dele; os demais o recebem no convite.
    fn keep_own_secrets(&self, snapshot: &Snapshot, fingerprint: &str) {
        let mut vault = self.vault.lock().unwrap();
        for server in snapshot.servers.iter().filter(|s| s.is_owner) {
            let scope = invite::scope(fingerprint, &server.invite);
            if vault.get(&scope).is_none()
                && let Err(e) = invite::new_secret().and_then(|secret| vault.put(&scope, secret))
            {
                tracing::warn!("não foi possível guardar o segredo do servidor: {e:#}");
            }
        }
    }

    /// Prepara as chaves e devolve o pedido de entrada. Sem o segredo do servidor, não há pedido.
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
            self.notice("Peça o convite completo a quem criou o servidor e cole em Criar ou entrar.");
            return None;
        };
        match Call::new(&self.key, name, group, &scope, &secret) {
            Ok((call, join)) => {
                let attempt = keys.begin(call);
                Some(ClientMsg::EnterGroup { group, attempt, join })
            }
            Err(e) => {
                tracing::warn!("chaves da chamada: {e:#}");
                self.notice("Não foi possível preparar a criptografia da chamada.");
                None
            }
        }
    }

    /// Trata uma mensagem de chaves. Devolve a resposta a enviar; se algo não confere, sai da
    /// chamada em vez de continuar sem proteção.
    fn keys_message(&self, keys: &mut Keys, msg: ServerMsg) -> Option<ClientMsg> {
        let result = match msg {
            // A resposta a um pedido antigo do mesmo grupo não vale para o atual.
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
                tracing::warn!("chaves da chamada recusadas: {e:#}");
                keys.clear();
                self.notice("A criptografia da chamada não conferiu. Entre de novo.");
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

    /// Conecta e reconecta até alguém mandar parar. `Err` traz uma situação sem solução automática.
    async fn stay_connected(&mut self, mut target: Target) -> Result<End, Status> {
        let mut group: Option<GroupId> = None;
        let mut was_online = false;
        let mut wait = Duration::from_secs(1);
        loop {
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
                Ok(link) => {
                    tracing::info!("conectado ao servidor");
                    was_online = true;
                    wait = Duration::from_secs(1);
                    target.known = Some(link.fingerprint.clone());
                    match self.session(link, &mut target, &mut group).await {
                        End::Lost => {}
                        End::Replaced => {
                            let reason = "Seu ID entrou por outra janela ou outro computador.";
                            return Err(Status::Failed(reason.into()));
                        }
                        end => return Ok(end),
                    }
                }
                Err(ConnectError::Fatal(reason)) => {
                    tracing::warn!("sem conexão: {reason}");
                    return Err(Status::Failed(reason));
                }
                Err(ConnectError::Changed { known, seen }) => {
                    tracing::warn!("o servidor não é o mesmo da última vez");
                    return Err(Status::ServerChanged { known, seen });
                }
                // Na primeira vez, um endereço errado deve aparecer logo em vez de ficar tentando.
                Err(ConnectError::Retry(reason)) if !was_online => {
                    tracing::warn!("sem conexão: {reason}");
                    return Err(Status::Failed(reason));
                }
                Err(ConnectError::Retry(reason)) => tracing::debug!("reconectando: {reason}"),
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
        // De volta de uma queda, a tela só muda quando a pessoa já estiver no grupo de novo.
        let mut restoring = group.is_some();
        self.update(|v| {
            if !restoring {
                v.status = Status::Online;
            }
            v.speaker = speaker;
            v.fingerprint = Some((target.server.clone(), fingerprint.clone()));
        });

        // `read_msg` não pode ser cancelada no meio, então lê em uma tarefa própria.
        let (msgs_tx, mut msgs) = channel(PENDING_MESSAGES);
        let reader = tokio::spawn(async move {
            while let Ok(msg) = read_msg::<_, ServerMsg>(&mut recv, MAX_SERVER_MSG).await {
                if msgs_tx.send(msg).await.is_err() {
                    break;
                }
            }
        });

        let mut engine: Option<Engine> = None;
        // Grupo cujo som está passando pelo motor.
        let mut heard_group: Option<GroupId> = None;
        let mut engine_failed = false;
        let mut sent_mute = false;
        let mut mute_check = tokio::time::interval(Duration::from_millis(300));
        // Repõe o que valia antes de uma queda, assim que o servidor mostrar os grupos.
        let mut restore = *group;
        let mut keys = Keys::default();
        let mut seen = Seen { snapshot: Snapshot::default(), at: Instant::now() };
        let mut reply: Option<ClientMsg> = None;
        // Grupo que espera confirmação ou chaves, e desde quando.
        let mut waiting: Option<(GroupId, Instant)> = None;
        let end = loop {
            // Para os outros, quem está sem microfone aparece fechado.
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
                self.notice("A chamada não respondeu. Entre de novo.");
                self.show(&keys, &seen, speaker);
                reply = Some(ClientMsg::LeaveGroup);
                continue;
            }

            // Ao trocar de grupo, o que foi captado ou recebido no anterior é descartado.
            let group_now = keys.active().map(|c| c.group);
            if let Some(engine) = engine.as_ref().filter(|_| group_now != heard_group) {
                engine.flush();
            }
            heard_group = group_now;
            // O som só abre em uma chamada que a própria pessoa pediu.
            if keys.active().is_none() {
                engine = None;
                engine_failed = false;
            } else if engine.is_none() && !engine_failed {
                let (conn, media) = (conn.clone(), keys.media());
                // Sem chaves, nada sai.
                let send = move |p: bytes::Bytes| {
                    if let Some(sealed) = media.lock().unwrap().seal(&p) {
                        let _ = conn.send_datagram(sealed.into());
                    }
                };
                match Engine::start(self.audio.clone(), send) {
                    Ok(e) => engine = Some(e),
                    Err(e) => {
                        engine_failed = true;
                        self.notice(format!("O som não abriu: {e:#}"));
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
                    // Sem ler o servidor não há como saber quem entrou ou saiu: derruba e refaz.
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
                        // O grupo pode ter enchido ou sido apagado durante a queda.
                        restoring = false;
                        *group = keys.wanted();
                        self.show(&keys, &seen, speaker);
                        self.notice(reason);
                    }
                    Some(ServerMsg::Error(text)) => self.notice(text),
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
                    Some(ServerMsg::Welcome { .. } | ServerMsg::Rejected(_)) => {}
                },
                command = self.rx.recv() => match command {
                    Some(Command::Enter(wanted)) => {
                        reply = self.enter(&mut keys, wanted, &seen.snapshot, &target.name, &fingerprint);
                        restoring = false;
                        *group = keys.wanted();
                    }
                    Some(Command::Send(msg)) => {
                        match &msg {
                            // Enviado no começo da volta, junto com a falta de microfone.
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
        // Dá tempo de o aviso de saída chegar, para a pessoa sumir da chamada na hora.
        if !matches!(end, End::Lost) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        end
    }

    /// Trata um comando que não vai para o servidor. Pedidos feitos sem conexão são descartados.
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

/// Uma falha ao escrever derruba a conexão, que então é refeita.
async fn tell(conn: &quinn::Connection, send: &mut quinn::SendStream, msg: &ClientMsg) {
    if !matches!(tokio::time::timeout(WRITE_TIMEOUT, write_msg(send, msg)).await, Ok(Ok(()))) {
        conn.close(0u32.into(), b"");
    }
}

fn lost(reason: quinn::ConnectionError) -> End {
    match reason {
        quinn::ConnectionError::ApplicationClosed(c) if c.error_code == CLOSE_REPLACED.into() => End::Replaced,
        other => {
            tracing::warn!("conexão perdida: {other}");
            End::Lost
        }
    }
}
