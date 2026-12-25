//! Ponte entre a tela e a rede: recebe comandos, mantém a conexão viva e publica o estado.

use crate::{
    audio::{AudioShared, Engine},
    net::{self, ConnectError, Link},
};
use anyhow::Result;
use ed25519_dalek::SigningKey;
use std::{
    sync::{Arc, Mutex, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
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
    /// Último pedido recusado pelo servidor.
    pub notice: Option<String>,
    /// Endereço e impressão digital a memorizar.
    pub fingerprint: Option<(String, String)>,
}

enum Command {
    Connect(Target),
    Disconnect,
    RetryNow,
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
    pub audio: Arc<AudioShared>,
}

impl Client {
    /// `changed` é chamado, de outra thread, sempre que a tela precisa ser redesenhada.
    pub fn start(key: SigningKey, changed: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let (commands, rx) = unbounded_channel();
        let view = Arc::new(Mutex::new(View::default()));
        let audio = Arc::new(AudioShared::default());
        let worker = Worker { key, view: view.clone(), audio: audio.clone(), changed: Box::new(changed), rx };
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        std::thread::Builder::new()
            .name("vozerio-net".into())
            .spawn(move || runtime.block_on(worker.run()))?;
        Ok(Self { commands, view, audio })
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
    audio: Arc<AudioShared>,
    changed: Box<dyn Fn() + Send + Sync>,
    rx: UnboundedReceiver<Command>,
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

    fn show(&self, snapshot: Snapshot) {
        self.update(|v| {
            v.status = Status::Online;
            v.snapshot = snapshot;
            v.snapshot_at = Some(Instant::now());
        });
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
        let mut held = None;
        self.update(|v| {
            if !restoring {
                v.status = Status::Online;
            }
            v.speaker = speaker;
            v.fingerprint = Some((target.server.clone(), fingerprint));
        });

        // `read_msg` não pode ser cancelada no meio, então lê em uma tarefa própria.
        let (msgs_tx, mut msgs) = unbounded_channel();
        let reader = tokio::spawn(async move {
            while let Ok(msg) = read_msg::<_, ServerMsg>(&mut recv, MAX_SERVER_MSG).await {
                if msgs_tx.send(msg).is_err() {
                    break;
                }
            }
        });

        let mut engine: Option<Engine> = None;
        let mut sent_mute = false;
        let mut mute_check = tokio::time::interval(Duration::from_millis(300));
        // Repõe o que valia antes de uma queda, já com o microfone como estava.
        let mut restore = group.map(ClientMsg::EnterGroup);
        let end = loop {
            // Para os outros, quem está sem microfone aparece fechado.
            let mute = self.audio.is_closed();
            if mute != sent_mute {
                sent_mute = mute;
                let _ = write_msg(&mut send, &ClientMsg::SetMuted(mute)).await;
            }
            if let Some(msg) = restore.take() {
                let _ = write_msg(&mut send, &msg).await;
            }
            tokio::select! {
                reason = conn.closed() => break lost(reason),
                _ = mute_check.tick() => {}
                Ok(packet) = conn.read_datagram() => {
                    if let Some(engine) = &engine {
                        engine.receive(packet);
                    }
                }
                Some(msg) = msgs.recv() => match msg {
                    ServerMsg::State(snapshot) if restoring && snapshot.current_group.is_none() => {
                        held = Some(snapshot);
                    }
                    ServerMsg::State(snapshot) => {
                        restoring = false;
                        *group = snapshot.current_group;
                        match (snapshot.current_group, &engine) {
                            (Some(_), None) => {
                                let conn = conn.clone();
                                let send = move |p| _ = conn.send_datagram(p);
                                match Engine::start(self.audio.clone(), send) {
                                    Ok(e) => engine = Some(e),
                                    Err(e) => self.update(|v| v.notice = Some(format!("O som não abriu: {e:#}"))),
                                }
                            }
                            (None, Some(_)) => engine = None,
                            _ => {}
                        }
                        self.show(snapshot);
                    }
                    ServerMsg::Speaking(speaking) => self.update(|v| v.speaking = speaking),
                    ServerMsg::Error(text) => {
                        // O grupo pode ter sido apagado durante a queda.
                        if std::mem::take(&mut restoring) {
                            *group = None;
                            self.show(held.take().unwrap_or_default());
                        }
                        self.update(|v| v.notice = Some(text));
                    }
                    ServerMsg::Welcome { .. } | ServerMsg::Rejected(_) => {}
                },
                command = self.rx.recv() => {
                    if let Some(Command::Send(msg)) = &command {
                        match msg {
                            // Enviado no começo da volta, junto com a falta de microfone.
                            ClientMsg::SetMuted(_) => continue,
                            ClientMsg::SetName(name) => target.name = name.clone(),
                            _ => {}
                        }
                        // Uma falha aqui também fecha `conn`, tratado acima.
                        let _ = write_msg(&mut send, msg).await;
                    } else if let Some(end) = self.while_offline(command, target, group) {
                        break end;
                    }
                }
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
            Some(Command::Send(_) | Command::RetryNow) => {}
        }
        None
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
