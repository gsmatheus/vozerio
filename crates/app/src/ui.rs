//! Estado do app e caminho entre as telas. O desenho de cada uma fica em `screens`.

use crate::{shape, theme::*, widgets};
use eframe::egui::{
    self, CentralPanel, CornerRadius, Frame, Id, Key, Modifiers, Order, PointerButton, Rect, Ui, UiBuilder, Visuals,
    pos2, vec2,
};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Once, atomic::Ordering::Relaxed, mpsc},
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
const TOAST_FOR: Duration = Duration::from_secs(6);
/// Duração da dissolução entre telas.
const DISSOLVE: f64 = 0.15;
const HISTORY: usize = 32;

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
    Settings,
    CreateOrJoin,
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
    Screen(Screen),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    Microphone,
    Output,
}

/// Os três desenhos da janela, pela largura.
#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    /// Uma coluna.
    Narrow,
    Middle,
    /// A lista fica sempre à vista, do lado esquerdo.
    Wide,
}

impl Mode {
    pub fn of(width: f32) -> Self {
        if width >= 1100.0 {
            Self::Wide
        } else if width < 640.0 {
            Self::Narrow
        } else {
            Self::Middle
        }
    }
}

/// Onde a tela se desenha.
#[derive(Clone, Copy)]
pub struct Layout {
    pub mode: Mode,
    /// A parte da janela que é da tela; na tela cheia, o que sobra ao lado da lista.
    pub pane: Rect,
}

pub struct App {
    /// A janela não saiu transparente (DirectX no Windows).
    pub opaque: bool,
    pub profile: Profile,
    pub client: Client,
    screen: Screen,
    back: Vec<Screen>,
    forward: Vec<Screen>,
    mode: Mode,
    stage: Option<Stage>,
    changed_at: f64,
    /// A tela acabou de abrir: o primeiro campo recebe o cursor.
    pub opened: bool,
    pub name: String,
    pub editing_name: bool,
    pub address: String,
    pub server_name: String,
    pub invite: String,
    pub group_name: String,
    /// Recado embaixo do campo do convite.
    pub invite_error: Option<String>,
    joining: bool,
    pub copied_at: Option<Instant>,
    toast: Option<(String, Instant)>,
    last_group: Option<GroupId>,
    /// Servidores que já existiam ao pedir um novo; o que aparecer a mais é o novo.
    before: Option<BTreeSet<ServerId>>,
    /// Quando cada pessoa apareceu na conversa, para ela surgir crescendo.
    pub born: HashMap<SpeakerId, f64>,
    pub preview: Option<Engine>,
    pub devices: DeviceList,
    pub scan: Option<mpsc::Receiver<DeviceList>>,
    pub scan_at: Option<Instant>,
    pub menu: Option<Side>,
    pub mini: Option<crate::screens::Mini>,
    #[cfg(feature = "demo")]
    pub demo: Option<crate::demo::Demo>,
}

impl App {
    pub fn new(ctx: &egui::Context, profile: Profile, client: Client) -> Self {
        let settings = &profile.settings;
        install(ctx, settings.dark);
        client.audio.set_gate(settings.gate);
        client.audio.choose_devices(settings.microphone.clone(), settings.speaker.clone());
        #[cfg_attr(not(feature = "demo"), expect(unused_mut))]
        let mut app = Self {
            opaque: false,
            name: settings.name.clone(),
            address: settings.server.clone(),
            profile,
            client,
            screen: Screen::Home,
            back: Vec::new(),
            forward: Vec::new(),
            mode: Mode::Middle,
            stage: None,
            changed_at: 0.0,
            opened: false,
            editing_name: false,
            server_name: String::new(),
            invite: String::new(),
            group_name: String::new(),
            invite_error: None,
            joining: false,
            copied_at: None,
            toast: None,
            last_group: None,
            before: None,
            born: HashMap::new(),
            preview: None,
            devices: DeviceList::default(),
            scan: None,
            scan_at: None,
            menu: None,
            mini: None,
            #[cfg(feature = "demo")]
            demo: None,
        };
        #[cfg(feature = "demo")]
        if crate::demo::load(ctx, &mut app) {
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

    // ---------- Caminho entre as telas ----------

    pub fn go(&mut self, screen: Screen) {
        if screen == self.screen {
            return;
        }
        // Perguntas e formulários de uma vez só não entram no histórico.
        if !matches!(self.screen, Screen::Confirm(_) | Screen::NewGroup(_)) {
            self.back.push(self.screen);
            if self.back.len() > HISTORY {
                self.back.remove(0);
            }
        }
        self.forward.clear();
        self.switch(screen);
    }

    /// Começa o histórico de um ponto dado, para as telas de demonstração.
    #[cfg(feature = "demo")]
    pub fn jump(&mut self, screen: Screen, back: &[Screen], forward: &[Screen]) {
        self.screen = screen;
        self.back = back.to_vec();
        self.forward = forward.to_vec();
        // A conversa da demonstração já está em andamento.
        self.last_group = self.demo.as_ref().and_then(|d| d.view.snapshot.current_group);
    }

    fn switch(&mut self, screen: Screen) {
        if self.screen == Screen::Settings {
            self.preview = None;
            self.client.audio.hear_myself.store(false, Relaxed);
        }
        self.menu = None;
        self.editing_name = false;
        self.server_name.clear();
        self.invite.clear();
        self.invite_error = None;
        self.group_name.clear();
        self.name = self.profile.settings.name.clone();
        self.screen = screen;
    }

    /// O que a tela mostra de fato: na tela cheia, o início de quem está em conversa é a conversa.
    fn shown(&self, screen: Screen, view: &View) -> Screen {
        match screen {
            Screen::Home if self.mode == Mode::Wide && view.snapshot.current_group.is_some() => Screen::Call,
            screen => screen,
        }
    }

    fn exists(&self, screen: Screen, view: &View) -> bool {
        let has = |id| view.snapshot.servers.iter().any(|s| s.id == id);
        match screen {
            Screen::Call => view.snapshot.current_group.is_some(),
            Screen::Server(id) | Screen::NewGroup(id) => has(id),
            Screen::Confirm(Confirm::DeleteServer(id) | Confirm::LeaveServer(id)) => has(id),
            Screen::Confirm(Confirm::DeleteGroup(id, _)) => has(id),
            _ => true,
        }
    }

    fn leads_somewhere(&self, screen: Screen, view: &View) -> bool {
        self.exists(screen, view) && self.shown(screen, view) != self.shown(self.screen, view)
    }

    fn arrows(&self, view: &View) -> (bool, bool) {
        let any = |list: &[Screen]| list.iter().any(|s| self.leads_somewhere(*s, view));
        (any(&self.back), any(&self.forward))
    }

    fn go_back(&mut self, view: &View) {
        while let Some(screen) = self.back.pop() {
            if self.leads_somewhere(screen, view) {
                self.forward.push(self.screen);
                self.switch(screen);
                return;
            }
        }
    }

    fn go_forward(&mut self, view: &View) {
        while let Some(screen) = self.forward.pop() {
            if self.leads_somewhere(screen, view) {
                self.back.push(self.screen);
                self.switch(screen);
                return;
            }
        }
    }

    // ---------- Pedidos ao servidor ----------

    /// Pede um servidor novo e guarda os atuais, para abrir o novo quando ele chegar.
    fn request_server(&mut self, view: &View, msg: ClientMsg) {
        self.before = Some(view.snapshot.servers.iter().map(|s| s.id).collect());
        self.client.send(msg);
    }

    pub fn create_server(&mut self, view: &View) {
        match clean_name(&self.server_name) {
            Ok(name) => {
                self.joining = false;
                // O desenho não usa cor de servidor, mas o protocolo pede uma.
                self.request_server(view, ClientMsg::CreateServer { name, color: ServerColor::default() });
            }
            Err(e) => self.toast(e.to_string()),
        }
    }

    pub fn join_server(&mut self, view: &View) {
        if self.invite.trim().is_empty() {
            self.invite_error = Some("Cole o código do convite.".into());
            return;
        }
        let before = view.snapshot.servers.iter().map(|s| s.id).collect();
        match self.client.join(&self.invite) {
            Ok(code) => {
                self.invite_error = None;
                // Quem já é membro só precisava do convite completo: o servidor não muda nada.
                if let Some(server) = view.snapshot.servers.iter().find(|s| s.invite == code) {
                    self.toast("Convite guardado.");
                    self.go(Screen::Server(server.id));
                } else {
                    self.joining = true;
                    self.before = Some(before);
                }
            }
            Err(e) => self.invite_error = Some(e),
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
            self.client.enter_group(group);
        }
    }

    pub fn leave(&mut self) {
        self.client.send(ClientMsg::LeaveGroup);
        self.go(Screen::Home);
    }

    pub fn toggle_mute(&self) {
        self.client.set_muted(!self.client.audio.muted.load(Relaxed));
    }

    /// Troca de tela quando o servidor confirma algo que a pessoa pediu.
    fn follow(&mut self, view: &View) {
        let group = view.snapshot.current_group;
        if group != self.last_group && view.status == Status::Online {
            self.last_group = group;
            self.born.clear();
            if group.is_some() {
                self.preview = None;
                self.go(Screen::Call);
            } else if self.screen == Screen::Call {
                self.switch(Screen::Home);
            }
        }
        if let Some(before) = &self.before
            && let Some(new) = view.snapshot.servers.iter().find(|s| !before.contains(&s.id))
        {
            self.before = None;
            self.go(Screen::Server(new.id));
        }
        if view.status == Status::Online && !self.exists(self.screen, view) {
            self.switch(Screen::Home);
        }
        if let Some((server, print)) = &view.fingerprint
            && self.profile.settings.known_servers.get(server) != Some(print)
        {
            self.profile.settings.known_servers.insert(server.clone(), print.clone());
            self.save();
        }
        if let Some(notice) = &view.notice {
            if self.joining && self.before.is_some() && self.invite_field_open(view) {
                // O erro do convite fica embaixo do campo, sem apagar o que foi digitado.
                self.invite_error = Some(if notice.starts_with("Convite") {
                    "Esse convite não existe. Confira o código.".into()
                } else {
                    notice.clone()
                });
            } else {
                self.toast(notice.clone());
            }
            self.before = None;
            self.client.clear_notice();
        }
    }

    fn invite_field_open(&self, view: &View) -> bool {
        self.screen == Screen::CreateOrJoin || (self.screen == Screen::Home && view.snapshot.servers.is_empty())
    }

    fn stage(&self, view: &View) -> Stage {
        match &view.status {
            _ if self.profile.settings.name.is_empty() => Stage::Welcome,
            Status::Offline | Status::Connecting | Status::Failed(_) => Stage::Address,
            Status::ServerChanged { .. } => Stage::Changed,
            Status::Reconnecting { .. } => Stage::Reconnecting,
            // Sem servidor nenhum, o começo é criar ou entrar em um.
            Status::Online if view.snapshot.servers.is_empty() && self.screen == Screen::Home => {
                Stage::Screen(Screen::CreateOrJoin)
            }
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
        let back = ui.input_mut(|i| i.consume_key(Modifiers::ALT, Key::ArrowLeft))
            || ui.input(|i| i.pointer.button_pressed(PointerButton::Extra1));
        let forward = ui.input_mut(|i| i.consume_key(Modifiers::ALT, Key::ArrowRight))
            || ui.input(|i| i.pointer.button_pressed(PointerButton::Extra2));
        let escape = ui.input(|i| i.key_pressed(Key::Escape));
        if escape && (self.menu.take().is_some() || std::mem::take(&mut self.editing_name)) {
            return;
        }
        if back || escape {
            match self.screen {
                Screen::NewGroup(id) | Screen::Confirm(Confirm::LeaveServer(id) | Confirm::DeleteServer(id)) => {
                    self.switch(Screen::Server(id));
                }
                Screen::Confirm(Confirm::DeleteGroup(..)) => self.switch(Screen::Home),
                _ => self.go_back(view),
            }
        } else if forward {
            self.go_forward(view);
        }
    }

    fn show_toast(&mut self, ui: &mut Ui) {
        let Some((text, since)) = &self.toast else { return };
        if since.elapsed() > TOAST_FOR {
            self.toast = None;
            return;
        }
        ui.ctx().request_repaint_after(TOAST_FOR.saturating_sub(since.elapsed()));
        let p = pal(ui.ctx());
        let full = ui.max_rect();
        let galley = BODY.layout(ui, text, p.paper, (full.width() - 120.0).min(480.0), 3);
        let size = galley.size() + vec2(20.0 + 48.0, 20.0);
        let rect = Rect::from_min_size(pos2(full.center().x - size.x / 2.0, full.top() + BAR + 8.0), size);
        let mut closed = false;
        egui::Area::new(Id::unique("aviso")).order(Order::Foreground).fixed_pos(rect.min).show(ui.ctx(), |ui| {
            let response = widgets::clickable(ui, rect, "fechar aviso", "Fechar aviso");
            ui.painter().rect_filled(rect, CornerRadius::same(14), p.ink);
            ui.painter().galley(rect.min + vec2(20.0, 10.0), galley, p.paper);
            Icon::Close.paint(ui, pos2(rect.right() - 24.0, rect.center().y), 16.0, p.paper);
            closed = response.clicked();
        });
        if closed {
            self.toast = None;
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

    /// Ninguém ouve a própria pessoa.
    pub fn closed(&self) -> bool {
        self.client.audio.muted.load(Relaxed) || self.mic_problem().is_some()
    }

    /// O volume do próprio microfone, de 0 a 1.
    pub fn level(&self) -> f32 {
        #[cfg(feature = "demo")]
        if let Some(demo) = &self.demo {
            return demo.level;
        }
        meter(self.client.audio.level())
    }

    /// Como a própria forma aparece agora.
    pub fn own_voice(&self, view: &View) -> shape::Voice {
        let in_call = view.snapshot.current_group.is_some();
        let closed = in_call && self.closed();
        // Nos ajustes, a forma reage à voz mesmo fora de uma conversa.
        #[cfg_attr(not(feature = "demo"), expect(unused_mut))]
        let mut speaking = if in_call {
            self.client.audio.is_transmitting()
        } else {
            self.screen == Screen::Settings && self.client.audio.level() >= self.profile.settings.gate.max(0.002)
        };
        #[cfg(feature = "demo")]
        if let Some(demo) = &self.demo {
            speaking = demo.speaking_me;
        }
        let level = (!cfg!(feature = "demo")).then(|| self.level());
        shape::Voice { closed, speaking: speaking && !closed, level }
    }

    /// Como a forma de alguém aparece numa conversa ou numa lista.
    pub fn voice(&self, view: &View, p: &Participant) -> shape::Voice {
        if p.speaker == view.speaker {
            return self.own_voice(view);
        }
        let audio = &self.client.audio;
        let here = current(view).is_some_and(|(_, g)| g.participants.iter().any(|q| q.speaker == p.speaker));
        let mut speaking = if here { audio.is_speaking(p.speaker) } else { view.speaking.contains(&p.speaker) };
        if cfg!(feature = "demo") {
            speaking |= view.speaking.contains(&p.speaker);
        }
        // Só quem está no mesmo grupo tem o som por aqui; para os outros, o vaivém do desenho.
        let level = audio.voice_level(p.speaker).filter(|_| here).map(meter);
        shape::Voice { closed: p.muted, speaking: speaking && !p.muted, level }
    }

    // ---------- Quadro ----------

    fn window(&mut self, ui: &mut Ui, view: &View) {
        let full = ui.max_rect();
        let p = pal(ui.ctx());
        let maximized = ui.input(|i| {
            i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)
        });
        let radius = if maximized { 0 } else { 16 };
        ui.painter().rect_filled(full, CornerRadius::same(radius), p.paper);
        widgets::drag_area(ui, full);

        self.mode = Mode::of(full.width());
        if matches!(self.stage(view), Stage::Screen(_)) {
            self.keys(ui, view);
        }
        let stage = self.stage(view);
        let online = matches!(stage, Stage::Screen(_));
        let shown = match stage {
            Stage::Screen(screen) => Stage::Screen(self.shown(screen, view)),
            other => other,
        };
        self.opened = self.stage != Some(shown);
        let now = ui.input(|i| i.time);
        if self.opened {
            self.changed_at = now;
            self.stage = Some(shown);
        }
        // As capturas da demonstração não podem pegar a dissolução no meio.
        let fade = if cfg!(feature = "demo") {
            1.0
        } else {
            ((now - self.changed_at) / DISSOLVE).clamp(0.0, 1.0) as f32
        };
        if fade < 1.0 {
            ui.ctx().request_repaint();
        }

        let wide = self.mode == Mode::Wide && online;
        let mut pane = full;
        if wide {
            pane.min.x += crate::screens::SIDE;
            let list = Rect::from_min_max(full.min, pos2(pane.left(), full.bottom()));
            self.side_list(ui, view, list, radius);
        }
        let layout = Layout { mode: self.mode, pane };
        ui.scope_builder(UiBuilder::new().id_salt("tela").max_rect(pane), |ui| {
            ui.set_opacity(fade);
            match shown {
                Stage::Welcome => self.welcome(ui, layout),
                Stage::Address => self.address_screen(ui, layout, &view.status),
                Stage::Changed => self.server_changed(ui, layout, view),
                Stage::Reconnecting => self.reconnecting(ui, layout, view),
                Stage::Screen(Screen::Home) if wide => self.pick_a_group(ui, layout, view),
                Stage::Screen(Screen::Home) => self.home(ui, layout, view),
                Stage::Screen(Screen::Call) => self.call(ui, layout, view),
                Stage::Screen(Screen::Server(id)) => self.server_page(ui, layout, view, id),
                Stage::Screen(Screen::Settings) => self.settings(ui, layout, view),
                Stage::Screen(Screen::CreateOrJoin) => self.create_or_join(ui, layout, view),
                Stage::Screen(Screen::NewGroup(id)) => self.new_group(ui, layout, view, id),
                Stage::Screen(Screen::Confirm(what)) => self.confirm(ui, layout, view, what),
            }
        });

        let bar = widgets::Bar {
            arrows: (stage != Stage::Welcome).then(|| if online { self.arrows(view) } else { (false, false) }),
            mini: shown == Stage::Screen(Screen::Call),
        };
        match widgets::window_bar(ui, full, bar) {
            Some(widgets::BarAction::Back) => self.go_back(view),
            Some(widgets::BarAction::Forward) => self.go_forward(view),
            Some(widgets::BarAction::Mini) => self.enter_mini(ui.ctx()),
            None => {}
        }
        self.show_toast(ui);
        widgets::resize_borders(ui, full);
    }

    fn keep_painting(&self, ui: &Ui, view: &View) {
        // Falar não muda nada na rede; é preciso olhar o som de tempos em tempos.
        let listening = view.snapshot.current_group.is_some() || self.screen == Screen::Settings;
        if listening {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        } else if view.status == Status::Connecting || matches!(view.status, Status::Reconnecting { .. }) {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}

impl eframe::App for App {
    /// A janela é transparente para os cantos poderem ser redondos.
    fn clear_color(&self, visuals: &Visuals) -> [f32; 4] {
        // Sem transparência, os cantos levam a cor do fundo em vez de ficarem pretos.
        if !self.opaque {
            return [0.0; 4];
        }
        let palette = if visuals.dark_mode { DARK } else { LIGHT };
        palette.paper.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        static SHOWN: Once = Once::new();
        SHOWN.call_once(|| tracing::info!("primeira tela desenhada"));
        let view = self.view();
        self.follow(&view);
        CentralPanel::default().frame(Frame::NONE).show(ui, |ui| {
            // Posições fixas: cada tela decide onde fica cada coisa.
            ui.scope_builder(UiBuilder::new().max_rect(ui.max_rect()), |ui| {
                if self.mini.is_some() && view.snapshot.current_group.is_some() {
                    self.mini_window(ui, &view);
                } else {
                    self.leave_mini(ui.ctx());
                    self.window(ui, &view);
                }
            });
        });
        self.keep_painting(ui, &view);
    }
}

/// O volume da placa de som numa escala de 0 a 1 que parece justa ao ouvido.
pub fn meter(level: f32) -> f32 {
    (level / LEVEL_MAX).sqrt().min(1.0)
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

pub fn count_people(n: usize) -> String {
    if n == 1 { "1 pessoa".into() } else { format!("{n} pessoas") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn textos_da_tela() {
        assert_eq!(spaced("K7QF2MXR9T"), "K7QF2 MXR9T");
        assert_eq!(count_people(1), "1 pessoa");
        assert_eq!(count_people(7), "7 pessoas");
    }

    #[test]
    fn larguras_da_janela() {
        assert!(Mode::of(400.0) == Mode::Narrow);
        assert!(Mode::of(960.0) == Mode::Middle);
        assert!(Mode::of(1440.0) == Mode::Wide);
    }
}
