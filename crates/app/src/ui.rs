//! Estado do app e caminho entre as telas. O desenho de cada uma fica em `screens`.

use crate::{mark::Look, theme::*, widgets};
use eframe::egui::{
    self, CentralPanel, Color32, CornerRadius, Frame, Id, Key, Modifiers, Order, Rect, Ui, UiBuilder, pos2, vec2,
};
use std::{
    collections::BTreeSet,
    sync::{atomic::Ordering::Relaxed, mpsc},
    time::{Duration, Instant},
};
use vozerio_client_core::{
    Client, Profile, Status, View,
    audio::{DeviceList, Engine, Problem},
};
use vozerio_protocol::{
    ClientMsg, GroupId, GroupInfo, Participant, ServerColor, ServerId, ServerInfo, SpeakerId, UserId, clean_name,
};

/// O medidor do microfone e a linha de corte usam a mesma escala.
pub const LEVEL_MAX: f32 = 0.1;
const TOAST_FOR: Duration = Duration::from_secs(7);

#[derive(Clone, Copy, PartialEq)]
pub enum Confirm {
    DeleteServer(ServerId),
    LeaveServer(ServerId),
    DeleteGroup(ServerId, GroupId),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Screen {
    Home,
    Call,
    Server(ServerId),
    Sound,
    Profile,
    NewServer,
    Join,
    NewGroup(ServerId),
    Confirm(Confirm),
}

/// O que ocupa a janela: antes de estar conectado, a situação manda; depois, a pessoa.
#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Welcome,
    Address,
    Changed,
    Reconnecting,
    FirstUse,
    Screen(Screen),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    Microphone,
    Output,
}

pub struct App {
    pub profile: Profile,
    pub client: Client,
    screen: Screen,
    stage: Option<Stage>,
    /// A tela acabou de abrir: o primeiro campo recebe o cursor.
    pub opened: bool,
    pub name: String,
    pub address: String,
    pub server_name: String,
    pub invite: String,
    pub group_name: String,
    pub color: ServerColor,
    toast: Option<(String, Instant)>,
    last_group: Option<GroupId>,
    /// Servidores que já existiam ao pedir um novo; o que aparecer a mais é o novo.
    before: Option<BTreeSet<ServerId>>,
    /// Quem está em destaque na conversa e a ordem dos demais.
    pub order: Vec<SpeakerId>,
    pub preview: Option<Engine>,
    pub devices: DeviceList,
    pub scan: Option<mpsc::Receiver<DeviceList>>,
    pub scan_at: Option<Instant>,
    pub menu: Option<Side>,
    #[cfg(feature = "demo")]
    pub demo: Option<crate::demo::Demo>,
}

impl App {
    pub fn new(ctx: &egui::Context, profile: Profile, client: Client) -> Self {
        install(ctx);
        let settings = &profile.settings;
        client.audio.set_gate(settings.gate);
        client.audio.choose_devices(settings.microphone.clone(), settings.speaker.clone());
        #[cfg_attr(not(feature = "demo"), expect(unused_mut))]
        let mut app = Self {
            name: settings.name.clone(),
            address: settings.server.clone(),
            profile,
            client,
            screen: Screen::Home,
            stage: None,
            opened: false,
            server_name: String::new(),
            invite: String::new(),
            group_name: String::new(),
            color: ServerColor::default(),
            toast: None,
            last_group: None,
            before: None,
            order: Vec::new(),
            preview: None,
            devices: DeviceList::default(),
            scan: None,
            scan_at: None,
            menu: None,
            #[cfg(feature = "demo")]
            demo: None,
        };
        #[cfg(feature = "demo")]
        if crate::demo::load(&mut app) {
            return app;
        }
        // Quem já entrou uma vez volta direto.
        if !app.profile.settings.name.is_empty() {
            app.connect();
        }
        app
    }

    pub fn connect(&self) {
        let known = self.profile.settings.known_servers.get(&self.address).cloned();
        self.client.connect(&self.address, &self.profile.settings.name, known);
    }

    pub fn save(&mut self) {
        if let Err(e) = self.profile.save() {
            self.toast(format!("Não foi possível salvar as preferências: {e:#}"));
        }
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
    }

    pub fn go(&mut self, screen: Screen) {
        if self.screen == Screen::Sound && screen != Screen::Sound {
            self.preview = None;
            self.client.audio.hear_myself.store(false, Relaxed);
        }
        self.menu = None;
        self.server_name.clear();
        self.invite.clear();
        self.group_name.clear();
        self.name = self.profile.settings.name.clone();
        self.screen = screen;
    }

    /// Pede um servidor novo e guarda os atuais, para abrir o novo quando ele chegar.
    pub fn request_server(&mut self, view: &View, msg: ClientMsg) {
        self.before = Some(view.snapshot.servers.iter().map(|s| s.id).collect());
        self.client.send(msg);
    }

    pub fn create_server(&mut self, view: &View) {
        match clean_name(&self.server_name) {
            Ok(name) => self.request_server(view, ClientMsg::CreateServer { name, color: self.color }),
            Err(e) => self.toast(e.to_string()),
        }
    }

    pub fn join_server(&mut self, view: &View) {
        // O código aparece em duas partes na tela; os espaços não fazem parte dele.
        let invite: String = self.invite.chars().filter(|c| c.is_alphanumeric()).collect();
        if invite.is_empty() {
            self.toast("Digite o código do convite.");
        } else {
            self.request_server(view, ClientMsg::JoinServer { invite });
        }
    }

    /// Guarda o nome digitado. Devolve `false` se ele não servir.
    pub fn save_name(&mut self) -> bool {
        match clean_name(&self.name) {
            Ok(name) => {
                self.name = name.clone();
                self.profile.settings.name = name;
                self.save();
                true
            }
            Err(e) => {
                self.toast(e.to_string());
                false
            }
        }
    }

    /// Entra em um grupo ou, se já estiver nele, volta para a conversa.
    pub fn enter(&mut self, view: &View, group: GroupId) {
        if view.snapshot.current_group == Some(group) {
            self.go(Screen::Call);
        } else {
            self.client.send(ClientMsg::EnterGroup(group));
        }
    }

    pub fn copy_invite(&mut self, ui: &Ui, server: &ServerInfo) {
        ui.ctx().copy_text(server.invite.clone());
        self.toast(format!("Convite {} copiado.", spaced(&server.invite)));
    }

    /// Troca de tela quando o servidor confirma algo que a pessoa pediu.
    fn follow(&mut self, view: &View) {
        let group = view.snapshot.current_group;
        if group != self.last_group {
            self.last_group = group;
            self.order.clear();
            if group.is_some() {
                self.preview = None;
                self.go(Screen::Call);
            } else if self.screen == Screen::Call {
                self.go(Screen::Home);
            }
        }
        if let Some(before) = &self.before
            && let Some(new) = view.snapshot.servers.iter().find(|s| !before.contains(&s.id))
        {
            self.before = None;
            self.go(Screen::Server(new.id));
        }
        let has = |id| view.snapshot.servers.iter().any(|s| s.id == id);
        let gone = match self.screen {
            Screen::Server(id) | Screen::NewGroup(id) => !has(id),
            Screen::Confirm(Confirm::DeleteServer(id) | Confirm::LeaveServer(id)) => !has(id),
            Screen::Confirm(Confirm::DeleteGroup(id, _)) => !has(id),
            _ => false,
        };
        if gone && view.status == Status::Online {
            self.go(Screen::Home);
        }
        if let Some((server, print)) = &view.fingerprint
            && self.profile.settings.known_servers.get(server) != Some(print)
        {
            self.profile.settings.known_servers.insert(server.clone(), print.clone());
            self.save();
        }
        if let Some(notice) = &view.notice {
            self.toast(notice.clone());
            self.client.clear_notice();
        }
    }

    fn stage(&self, view: &View) -> Stage {
        match &view.status {
            _ if self.profile.settings.name.is_empty() => Stage::Welcome,
            Status::Offline | Status::Connecting | Status::Failed(_) => Stage::Address,
            Status::ServerChanged { .. } => Stage::Changed,
            Status::Reconnecting { .. } => Stage::Reconnecting,
            Status::Online if view.snapshot.servers.is_empty() && self.screen == Screen::Home => Stage::FirstUse,
            Status::Online => Stage::Screen(self.screen),
        }
    }

    fn keys(&mut self, ui: &Ui, view: &View) {
        let writing = ui.ctx().egui_wants_keyboard_input();
        if view.snapshot.current_group.is_some()
            && !writing
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::M))
        {
            self.toggle_mute();
        }
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            if self.menu.take().is_some() {
                return;
            }
            match self.screen {
                Screen::Home => {}
                Screen::NewGroup(id) | Screen::Confirm(Confirm::LeaveServer(id)) => self.go(Screen::Server(id)),
                Screen::Confirm(Confirm::DeleteServer(id) | Confirm::DeleteGroup(id, _)) => {
                    self.go(Screen::Server(id));
                }
                Screen::Sound if view.snapshot.current_group.is_some() => self.go(Screen::Call),
                _ => self.go(Screen::Home),
            }
        }
    }

    pub fn toggle_mute(&self) {
        self.client.set_muted(!self.client.audio.muted.load(Relaxed));
    }

    fn show_toast(&mut self, ui: &mut Ui) {
        let Some((text, since)) = &self.toast else { return };
        if since.elapsed() > TOAST_FOR {
            self.toast = None;
            return;
        }
        ui.ctx().request_repaint_after(TOAST_FOR.saturating_sub(since.elapsed()));
        let full = ui.max_rect();
        let galley = BODY.layout(ui, text, PAPER, full.width() - 260.0, 3);
        let size = galley.size() + vec2(26.0 + 56.0, 28.0);
        let rect = Rect::from_min_size(pos2(full.center().x - size.x / 2.0, full.top() + 60.0), size);
        let mut closed = false;
        egui::Area::new(Id::unique("aviso")).order(Order::Foreground).fixed_pos(rect.min).show(ui.ctx(), |ui| {
            let response = widgets::clickable(ui, rect, "fechar aviso", "Fechar aviso");
            ui.painter().rect_filled(rect, CornerRadius::same(26), INK);
            ui.painter().galley(rect.min + vec2(26.0, 14.0), galley, PAPER);
            Icon::Close.paint(ui, pos2(rect.right() - 28.0, rect.center().y), 18.0, PAPER);
            closed = response.clicked();
        });
        if closed {
            self.toast = None;
        }
    }

    /// Caminho de volta para a conversa em andamento, no topo das outras telas.
    fn call_pill(&mut self, ui: &mut Ui, view: &View) {
        let Some((server, group)) = current(view) else { return };
        let full = ui.max_rect();
        let text = format!("Voltar para {}", group.name);
        let galley = SMALL.layout(ui, &text, color(server.color), 420.0, 1);
        let at = full.min + vec2(136.0, 8.0);
        let rect = Rect::from_min_size(at, vec2(galley.size().x + 60.0, 36.0));
        let response = widgets::clickable(ui, rect, "conversa", &text);
        let fill = if response.hovered() { INK.gamma_multiply(0.86) } else { INK };
        ui.painter().rect_filled(rect, CornerRadius::same(18), fill);
        let icon = if self.client.audio.is_closed() { Icon::MicOff } else { Icon::Mic };
        icon.paint(ui, pos2(rect.left() + 26.0, rect.center().y), 20.0, color(server.color));
        ui.painter().galley(pos2(rect.left() + 42.0, rect.center().y - 10.5), galley, INK);
        if response.clicked() {
            self.go(Screen::Call);
        }
    }

    // ---------- Consultas usadas pelas telas ----------

    fn view(&self) -> View {
        #[cfg(feature = "demo")]
        if let Some(demo) = &self.demo {
            return demo.view.clone();
        }
        self.client.view()
    }

    pub fn me(&self) -> UserId {
        #[cfg(feature = "demo")]
        if self.demo.is_some() {
            return [0; 32];
        }
        self.profile.user_id()
    }

    pub fn id_text(&self) -> String {
        #[cfg(feature = "demo")]
        if self.demo.is_some() {
            return "4f2a-91c0-7be3".into();
        }
        vozerio_protocol::short_id(&self.me())
    }

    pub fn mic_problem(&self) -> Option<Problem> {
        #[cfg(feature = "demo")]
        if let Some(demo) = &self.demo {
            return demo.mic_problem;
        }
        self.client.audio.mic_problem()
    }

    /// Os últimos `count` volumes do microfone, de 0 a 1.
    pub fn levels(&self, count: usize) -> Vec<f32> {
        #[cfg(feature = "demo")]
        if let Some(demo) = &self.demo {
            return demo.levels.clone();
        }
        let history = self.client.audio.history();
        let recent = &history[history.len().saturating_sub(count)..];
        let silence = std::iter::repeat_n(0.0, count - recent.len());
        silence.chain(recent.iter().copied()).map(|l| (l / LEVEL_MAX).sqrt().min(1.0)).collect()
    }

    pub fn look(&self, view: &View, p: &Participant) -> Look {
        let me = p.speaker == view.speaker;
        let audio = &self.client.audio;
        let here = current(view).is_some_and(|(_, g)| g.participants.iter().any(|q| q.speaker == p.speaker));
        let mut speaking = match (here, me) {
            (true, true) => audio.is_transmitting(),
            (true, false) => audio.is_speaking(p.speaker),
            _ => view.speaking.contains(&p.speaker),
        };
        if cfg!(feature = "demo") {
            speaking |= view.speaking.contains(&p.speaker);
        }
        let closed = if me { p.muted || audio.is_closed() } else { p.muted };
        match (closed, speaking) {
            (true, _) => Look::Closed,
            (_, true) => Look::Speaking,
            _ => Look::Open,
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        PAPER.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let view = self.view();
        self.follow(&view);
        CentralPanel::default().frame(Frame::NONE.fill(PAPER)).show(ui, |ui| {
            // Posições fixas: cada tela decide onde fica cada coisa.
            ui.scope_builder(UiBuilder::new().max_rect(ui.max_rect()), |ui| self.window(ui, &view));
        });
        widgets::scale_window(ui);
    }
}

impl App {
    fn window(&mut self, ui: &mut Ui, view: &View) {
        widgets::drag_area(ui);
        let stage = self.stage(view);
        if stage == Stage::Screen(self.screen) {
            self.keys(ui, view);
        }
        self.opened = self.stage != Some(stage);
        self.stage = Some(stage);

        let mut controls: Color32 = INK;
        match stage {
            Stage::Welcome => self.welcome(ui),
            Stage::Address => self.address_screen(ui, &view.status),
            Stage::Changed => {
                controls = PAPER;
                self.server_changed(ui, view);
            }
            Stage::Reconnecting => self.reconnecting(ui, view),
            Stage::FirstUse => self.first_use(ui, view),
            Stage::Screen(Screen::Home) => self.home(ui, view),
            Stage::Screen(Screen::Call) => self.call(ui, view),
            Stage::Screen(Screen::Server(id)) => self.server_page(ui, view, id),
            Stage::Screen(Screen::Sound) => self.sound(ui, view),
            Stage::Screen(Screen::Profile) => self.profile_screen(ui),
            Stage::Screen(Screen::NewServer) => self.new_server(ui, view),
            Stage::Screen(Screen::Join) => self.join(ui, view),
            Stage::Screen(Screen::NewGroup(id)) => self.new_group(ui, view, id),
            Stage::Screen(Screen::Confirm(what)) => self.confirm(ui, view, what),
        }

        let online = matches!(stage, Stage::Screen(_));
        let away = online && self.screen != Screen::Call && view.snapshot.current_group.is_some();
        if widgets::top_bar(ui, controls, online && self.screen != Screen::Home) {
            self.go(Screen::Home);
        }
        if away {
            self.call_pill(ui, view);
        }
        self.show_toast(ui);
        widgets::resize_borders(ui);

        // Ondas da voz, contagem da reconexão e fala nos outros grupos.
        let lively = view.snapshot.current_group.is_some() || !view.speaking.is_empty();
        if lively || matches!(stage, Stage::Reconnecting | Stage::Screen(Screen::Sound)) {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        } else if view.status == Status::Connecting {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
    }
}

/// Servidor e grupo da conversa em andamento.
pub fn current(view: &View) -> Option<(&ServerInfo, &GroupInfo)> {
    let id = view.snapshot.current_group?;
    view.snapshot.servers.iter().find_map(|s| Some((s, s.groups.iter().find(|g| g.id == id)?)))
}

/// Código do convite em duas partes, para ditar em voz alta.
pub fn spaced(invite: &str) -> String {
    match invite.split_at_checked(invite.len().div_ceil(2)) {
        Some((a, b)) if !b.is_empty() => format!("{a} {b}"),
        _ => invite.to_owned(),
    }
}

/// "Lia", "Lia e Caio", "Lia, Caio e Beto".
pub fn list_names<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let names: Vec<_> = names.into_iter().collect();
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} e {last}", rest.join(", ")),
    }
}

pub fn count_people(n: usize) -> String {
    if n == 1 { "1 pessoa".into() } else { format!("{n} pessoas") }
}

pub fn elapsed(seconds: u64) -> String {
    let plural = |n: u64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    match (seconds / 3600, seconds / 60 % 60) {
        (0, 0) => "começou agora".into(),
        (0, m) => format!("há {}", plural(m, "minuto")),
        (h, 0) => format!("há {}", plural(h, "hora")),
        (h, m) => format!("há {} e {}", plural(h, "hora"), plural(m, "minuto")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn textos_da_tela() {
        assert_eq!(list_names(["Lia"]), "Lia");
        assert_eq!(list_names(["Lia", "Caio", "Beto"]), "Lia, Caio e Beto");
        assert_eq!(spaced("K7QF2MXR9T"), "K7QF2 MXR9T");
        assert_eq!(elapsed(30), "começou agora");
        assert_eq!(elapsed(42 * 60), "há 42 minutos");
        assert_eq!(elapsed(3660), "há 1 hora e 1 minuto");
        assert_eq!(count_people(1), "1 pessoa");
    }
}
