//! The app's state and the path between screens. Each screen is drawn in `screens`.

use crate::{
    i18n::{self, fill, t},
    screens::{Dialog, Page, Screens, Step},
    shape,
    theme::*,
    update::{Update, Updater},
    widgets,
};
use eframe::egui::{
    self, CentralPanel, CornerRadius, Frame, Id, Key, Modifiers, Order, PointerButton, Rect, Ui, UiBuilder, Vec2, ViewportCommand,
    Visuals,
    pos2, vec2,
};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Once, atomic::Ordering::Relaxed, mpsc},
    time::{Duration, Instant},
};
use vozerio_client_core::{
    Client, Failure, Profile, Status, View,
    audio::{DeviceList, Engine, Problem},
    profile::{DEFAULT_SERVER, LOCAL_SERVER},
};
use vozerio_protocol::{ClientMsg, GroupId, GroupInfo, Participant, ServerColor, ServerId, ServerInfo, SpeakerId, UserId, clean_name};

pub const LEVEL_MAX: f32 = 0.1;
const TOAST_FOR: Duration = Duration::from_secs(6);

/// What takes the whole window.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Stage {
    /// The first question: what to be called.
    Name,
    /// Where the server is, when it is not known or does not answer.
    Address,
    /// The server is not the one from last time.
    Changed,
    Connecting,
    /// Connected and in no group yet.
    Start(Step),
    Main,
}

/// What was on screen, to fade in when it changes.
type Scene = (Stage, Page, Option<(ServerId, Option<GroupId>)>, bool);

#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    Microphone,
    Output,
    Sensitivity,
    Language,
}

/// The window's three layouts, by width.
#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    /// One column.
    Narrow,
    Middle,
    /// The list is always in view, on the left.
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

pub struct App {
    pub opaque: bool,
    pub profile: Profile,
    pub client: Arc<Client>,
    /// The group and the room on screen. Looking around never changes the call.
    pub selected: Option<(ServerId, Option<GroupId>)>,
    pub page: Page,
    /// A narrow window shows either the list of rooms or one room.
    pub in_room: bool,
    pub dialog: Option<Dialog>,
    /// Where someone without a group is.
    pub step: Step,
    /// The person asked to type the server's address.
    pub address_open: bool,
    pub mode: Mode,
    scene: Option<Scene>,
    /// Size of the window on the last frame, and whether it changed on this one.
    size: Vec2,
    pub resized: bool,
    /// True on the first frame of a screen, to put the cursor in its field.
    pub opened: bool,
    pub name: String,
    pub address: String,
    pub invite: String,
    pub group_name: String,
    pub room_name: String,
    pub invite_error: Option<String>,
    /// The groups there were when an invite code was sent.
    joining: Option<BTreeSet<ServerId>>,
    /// The groups there were when one was asked to be created.
    before: Option<BTreeSet<ServerId>>,
    removing: Option<(ServerId, UserId, String, u32)>,
    /// Who was removed last, to say so where the list of people is.
    pub left: Option<(ServerId, String)>,
    pub copied_at: Option<f64>,
    pub toast: Option<(String, Instant)>,
    pub last_group: Option<GroupId>,
    /// When each person showed up in the call, so their shape can grow.
    pub born: HashMap<SpeakerId, f64>,
    /// The devices, open only while someone tests the microphone.
    pub preview: Option<Engine>,
    /// The person chose to set the microphone's cut-off by hand.
    pub manual_gate: bool,
    pub devices: DeviceList,
    pub scan: Option<mpsc::Receiver<DeviceList>>,
    pub scan_at: Option<Instant>,
    pub menu: Option<Side>,
    pub updater: Option<Updater>,
    pub mini: Option<crate::screens::Mini>,
    /// Frames left to wait for the window to grow back from the mini one.
    pub leaving_mini: u8,
    pub screen: Screens,
    /// The notice on screen is one about a screen, drawn smaller.
    pub small_toast: bool,
    #[cfg(feature = "demo")]
    pub demo: Option<crate::demo::Demo>,
}

impl App {
    pub fn new(ctx: &egui::Context, profile: Profile, client: Arc<Client>) -> Self {
        let settings = &profile.settings;
        i18n::set(settings.language);
        install(ctx, settings.dark);
        client.audio.set_gate(settings.gate);
        client.audio.choose_devices(settings.microphone.clone(), settings.speaker.clone());
        let mut app = Self {
            opaque: false,
            name: settings.name.clone(),
            address: settings.server.clone(),
            profile,
            client,
            selected: None,
            page: Page::default(),
            in_room: false,
            dialog: None,
            step: Step::default(),
            address_open: false,
            mode: Mode::Middle,
            scene: None,
            size: Vec2::ZERO,
            resized: false,
            opened: false,
            invite: String::new(),
            group_name: String::new(),
            room_name: String::new(),
            invite_error: None,
            joining: None,
            before: None,
            removing: None,
            left: None,
            copied_at: None,
            toast: None,
            last_group: None,
            born: HashMap::new(),
            preview: None,
            manual_gate: false,
            devices: DeviceList::default(),
            scan: None,
            scan_at: None,
            menu: None,
            updater: None,
            mini: None,
            leaving_mini: 0,
            screen: Screens::default(),
            small_toast: false,
            #[cfg(feature = "demo")]
            demo: None,
        };
        #[cfg(feature = "demo")]
        if crate::demo::load(ctx, &mut app) {
            return app;
        }
        app.updater = Updater::start(ctx, app.profile.dir(), app.profile.settings.auto_update);
        // Without a built-in address, the first time starts by asking for it.
        app.address_open = DEFAULT_SERVER.is_none() && app.profile.settings.known_servers.is_empty();
        // The placeholder is not an address anyone was given: the field shows its example instead.
        if app.address_open && app.address == LOCAL_SERVER {
            app.address.clear();
        }
        // Whoever has been in before goes straight back.
        if !app.profile.settings.name.is_empty() && !app.address_open {
            app.connect();
        }
        app
    }

    pub fn connect(&self) {
        let known = self.profile.settings.known_servers.get(&self.address).cloned();
        self.client.connect(&self.address, &self.profile.settings.name, known);
    }

    /// Connects to the address that was typed, and remembers it.
    pub fn use_address(&mut self) {
        let address = self.address.trim().to_owned();
        if address.is_empty() {
            self.toast(i18n::t().address_missing.clone());
            return;
        }
        self.address = address;
        self.profile.settings.server = self.address.clone();
        self.save();
        self.address_open = false;
        self.connect();
    }

    /// Leaves the current server to type another address.
    pub fn open_address(&mut self) {
        self.dialog = None;
        self.close_page();
        self.address_open = true;
        self.client.disconnect();
    }

    pub fn save(&mut self) {
        if let Err(e) = self.profile.save() {
            self.toast(i18n::fill(&i18n::t().save_failed, &[("error", &format!("{e:#}"))]));
        }
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
        self.small_toast = false;
    }

    // ---------- What is on screen ----------

    pub fn stage(&self, view: &View) -> Stage {
        if self.profile.settings.name.is_empty() {
            return Stage::Name;
        }
        if self.address_open {
            return Stage::Address;
        }
        let empty = view.snapshot.servers.is_empty();
        match &view.status {
            Status::ServerChanged { .. } => Stage::Changed,
            Status::Failed(_) => Stage::Address,
            // Back from a drop, what was there stays on screen.
            _ if !empty => Stage::Main,
            Status::Online if view.snapshot_at.is_some() => Stage::Start(self.step),
            _ => Stage::Connecting,
        }
    }

    /// The group on screen.
    pub fn server<'a>(&self, view: &'a View) -> Option<&'a ServerInfo> {
        let (id, _) = self.selected?;
        view.snapshot.servers.iter().find(|s| s.id == id)
    }

    /// The room on screen.
    pub fn room<'a>(&self, view: &'a View) -> Option<(&'a ServerInfo, &'a GroupInfo)> {
        let server = self.server(view)?;
        let id = self.selected?.1?;
        Some((server, server.groups.iter().find(|g| g.id == id)?))
    }

    /// Keeps the selection on something that exists: the call, or the busiest room.
    fn settle(&mut self, view: &View) {
        let servers = &view.snapshot.servers;
        let call = current(view).map(|(s, g)| (s.id, g.id));
        let selected = self.selected.filter(|(id, _)| servers.iter().any(|s| s.id == *id));
        let Some(server) = selected.map(|(id, _)| id).or(call.map(|c| c.0)).or_else(|| servers.first().map(|s| s.id))
        else {
            self.selected = None;
            return;
        };
        let Some(info) = servers.iter().find(|s| s.id == server) else { return };
        let room = selected.and_then(|(_, room)| room).filter(|room| info.groups.iter().any(|g| g.id == *room));
        let room = room.or_else(|| call.filter(|c| c.0 == server).map(|c| c.1)).or_else(|| busiest(info));
        self.selected = Some((server, room));
    }

    /// Looks at a group, without touching the call.
    pub fn open_group(&mut self, server: ServerId) {
        self.close_page();
        self.in_room = false;
        self.dialog = None;
        self.selected = Some((server, None));
    }

    /// Looks at a room, without touching the call.
    pub fn open_room(&mut self, server: ServerId, group: GroupId) {
        self.close_page();
        self.in_room = true;
        self.selected = Some((server, Some(group)));
    }

    pub fn open_page(&mut self, page: Page) {
        self.close_page();
        self.page = page;
    }

    /// Back from the settings or the menu to the rooms; the microphone test stops with them.
    pub fn close_page(&mut self) {
        if self.page == Page::Settings {
            self.stop_test();
        }
        self.page = Page::Rooms;
        self.menu = None;
    }

    pub fn open(&mut self, dialog: Dialog) {
        self.menu = None;
        self.invite.clear();
        self.invite_error = None;
        self.group_name.clear();
        self.room_name.clear();
        self.name = self.profile.settings.name.clone();
        self.copied_at = None;
        if !matches!(dialog, Dialog::Options(_) | Dialog::Remove(..)) {
            self.left = None;
        }
        self.dialog = Some(dialog);
        // The cursor goes to the field of the dialog that opens.
        self.scene = None;
    }

    pub fn close_dialog(&mut self) {
        self.dialog = None;
        self.left = None;
        self.invite_error = None;
    }

    /// One step back: from a list, a dialog, a page or a step of the first use.
    fn back(&mut self, view: &View) {
        if self.menu.take().is_some() || self.dialog.is_some() {
            // A dialog closes itself, by its own rules.
        } else if self.stage(view) == Stage::Start(self.step) && self.step != Step::Choose {
            self.step = Step::Choose;
            self.invite_error = None;
        } else if self.page != Page::Rooms {
            self.close_page();
        } else if self.mode == Mode::Narrow {
            self.in_room = false;
        }
    }

    // ---------- Requests to the server ----------

    pub fn create_server(&mut self, view: &View) {
        // One at a time: a second Enter must not make a second group.
        if self.before.is_some() {
            return;
        }
        if view.status != Status::Online {
            self.toast(i18n::t().not_connected.clone());
            return;
        }
        match clean_name(&self.group_name) {
            Ok(name) => {
                self.joining = None;
                // Keeps the current ones, to open the new one when it arrives.
                self.before = Some(view.snapshot.servers.iter().map(|s| s.id).collect());
                // The design has no group colors, but the protocol asks for one.
                self.client.create_server(&name, ServerColor::default());
            }
            Err(e) => self.toast(i18n::refusal(e)),
        }
    }

    pub fn join_server(&mut self, view: &View) {
        match self.client.join(&self.invite) {
            Ok(()) => {
                self.invite_error = None;
                self.before = None;
                self.joining = Some(view.snapshot.servers.iter().map(|s| s.id).collect());
            }
            Err(e) => self.invite_error = Some(i18n::join_error(e)),
        }
    }

    /// A group was asked for and the answer has not come.
    pub fn waiting(&self) -> bool {
        self.joining.is_some() || self.before.is_some()
    }

    /// Saves the name that was typed. Returns `false` if it will not do.
    pub fn save_name(&mut self) -> bool {
        match clean_name(&self.name) {
            Ok(name) => {
                self.name = name.clone();
                self.profile.settings.name = name;
                self.save();
                true
            }
            Err(e) => {
                self.toast(i18n::refusal(e));
                false
            }
        }
    }

    pub fn remove_member(&mut self, server: &ServerInfo, user: UserId, name: &str) {
        let epoch = server.access.as_ref().map_or(0, |a| a.epoch);
        self.client.remove_member(server.id, user);
        self.removing = Some((server.id, user, name.to_owned(), epoch));
    }

    /// Joins a room's conversation; only a click on something that says so gets here.
    pub fn enter(&mut self, view: &View, server: ServerId, group: GroupId) {
        self.open_room(server, group);
        if view.snapshot.current_group != Some(group) && view.status == Status::Online {
            self.client.enter_group(group);
        }
    }

    /// Leaves the conversation and stays where it is.
    pub fn leave(&mut self) {
        self.client.send(ClientMsg::LeaveGroup);
    }

    pub fn toggle_mute(&self) {
        self.client.set_muted(!self.client.audio.muted.load(Relaxed));
    }

    /// Changes what is on screen when the server confirms something the person asked for.
    fn follow(&mut self, view: &View) {
        let group = view.snapshot.current_group;
        if group != self.last_group && view.status == Status::Online {
            self.last_group = group;
            self.born.clear();
            match current(view) {
                Some((server, room)) => {
                    // The call has the microphone now.
                    self.stop_test();
                    self.open_room(server.id, room.id);
                }
                // On a narrow window, leaving goes back to the list of rooms.
                None => {
                    self.stop_test();
                    self.in_room = false;
                }
            }
        }
        let new = self.before.as_ref().and_then(|before| view.snapshot.servers.iter().find(|s| !before.contains(&s.id)));
        if let Some(new) = new.map(|s| s.id) {
            self.before = None;
            self.step = Step::Choose;
            self.open_group(new);
            self.open(Dialog::Invite { server: new, first: true });
        }
        // Only once the group is in the list: before that, there is nothing to show.
        if let Some(id) = view.joined
            && view.snapshot.servers.iter().any(|s| s.id == id)
        {
            self.client.take_joined();
            // Members only needed the code: nothing changes on the server.
            if self.joining.take().is_some_and(|before| before.contains(&id)) {
                self.toast(i18n::t().invite_saved.clone());
            }
            self.step = Step::Choose;
            self.invite.clear();
            self.open_group(id);
        }
        if let Some((server, print)) = &view.fingerprint
            && self.profile.settings.known_servers.get(server) != Some(print)
        {
            self.profile.settings.known_servers.insert(server.clone(), print.clone());
            self.save();
        }
        if let Some(notice) = &view.notice {
            let text = i18n::notice(notice);
            if self.joining.take().is_some() && self.invite_field_open(view) {
                // An invite error goes under the field, without erasing what was typed.
                self.invite_error = Some(text);
            } else {
                self.toast(text);
            }
            self.before = None;
            self.removing = None;
            self.client.clear_notice();
        }
        // What was asked while the connection dropped gets no answer.
        if view.status != Status::Online {
            self.removing = None;
            self.before = None;
            self.joining = None;
        }
        // Gone and with a new key: someone leaving on their own does not change the code.
        let removed = self.removing.as_ref().is_some_and(|(id, user, _, epoch)| {
            view.snapshot.servers.iter().any(|s| {
                s.id == *id
                    && s.members.iter().all(|m| m.user != *user)
                    && s.access.as_ref().is_some_and(|a| a.epoch > *epoch)
            })
        });
        if removed && let Some((id, _, name, _)) = self.removing.take() {
            self.left = Some((id, name));
            self.toast(i18n::t().invite_replaced.clone());
        }
        self.settle(view);
        if self.dialog.as_ref().is_some_and(|d| !d.still_makes_sense(view)) {
            self.close_dialog();
        }
    }

    fn invite_field_open(&self, view: &View) -> bool {
        self.stage(view) == Stage::Start(Step::Join) || self.dialog == Some(Dialog::Join)
    }

    fn keys(&mut self, ui: &Ui, view: &View) {
        // Every key goes to the computer being controlled.
        if self.screen.typing {
            return;
        }
        let writing = ui.ctx().egui_wants_keyboard_input();
        if view.snapshot.current_group.is_some()
            && !writing
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::M))
        {
            self.toggle_mute();
        }
        let back = ui.input_mut(|i| i.consume_key(Modifiers::ALT, Key::ArrowLeft))
            || ui.input(|i| i.pointer.button_pressed(PointerButton::Extra1));
        // Escape closes a dialog first; the dialog takes care of that itself.
        let escape = self.dialog.is_none() && ui.input(|i| i.key_pressed(Key::Escape));
        if back && self.dialog.is_some() {
            self.close_dialog();
        } else if back || escape {
            self.back(view);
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
        let small = self.small_toast;
        let narrow = self.mode == Mode::Narrow && !self.screen.full;
        let style = if small { SMALL } else { BODY };
        // The design keeps these dark in both modes, over someone's screen as well.
        let (fill, ink) = if small { (DARK.paper, egui::Color32::WHITE) } else { (p.ink, p.paper) };
        let room = if small { full.width() - 90.0 } else { (full.width() - 120.0).min(480.0) };
        let galley = style.layout(ui, text, ink, room, 3);
        let size = if small {
            galley.size().ceil() + vec2(20.0 + 50.0, 24.0)
        } else {
            galley.size() + vec2(20.0 + 48.0, 20.0)
        };
        let (x, y) = match (small, self.screen.full, narrow) {
            (true, true, _) => (full.center().x, 68.0),
            // Beside the list and before the window's buttons.
            (true, false, false) => ((full.left() + 264.0 + full.right() - 106.0) / 2.0, 2.0),
            _ => (full.center().x, BAR + 8.0),
        };
        let rect = Rect::from_min_size(pos2((x - size.x / 2.0).round(), full.top() + y), size);
        let mut closed = false;
        egui::Area::new(Id::unique("toast")).order(Order::Foreground).fixed_pos(rect.min).show(ui.ctx(), |ui| {
            let response = widgets::clickable(ui, rect, "close notice", &i18n::t().close_notice);
            ui.painter().rect_filled(rect, CornerRadius::same(14), fill);
            let inside = if small { 12.0 } else { 10.0 };
            ui.painter().galley(rect.min + vec2(20.0, inside), galley, ink);
            let (from_right, size) = if small { (27.0, 12.0) } else { (24.0, 16.0) };
            Icon::Close.paint(ui, pos2(rect.right() - from_right, rect.center().y), size, ink);
            closed = response.clicked();
        });
        if closed {
            self.toast = None;
        }
    }

    // ---------- What the screens ask ----------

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

    /// Nobody hears this person.
    pub fn closed(&self) -> bool {
        self.client.audio.muted.load(Relaxed) || self.mic_problem().is_some()
    }

    /// The volume of the person's own microphone, from 0 to 1.
    pub fn level(&self) -> f32 {
        #[cfg(feature = "demo")]
        if let Some(demo) = &self.demo {
            return demo.level;
        }
        meter(self.client.audio.level())
    }

    /// How the person's own shape looks right now.
    pub fn own_voice(&self, view: &View) -> shape::Voice {
        let in_call = view.snapshot.current_group.is_some();
        let closed = in_call && self.closed();
        // In settings the shape reacts to the voice even outside a call.
        #[cfg_attr(not(feature = "demo"), expect(unused_mut))]
        let mut speaking = if in_call {
            self.client.audio.is_transmitting()
        } else {
            self.preview.is_some() && self.client.audio.level() >= self.profile.settings.gate.max(0.002)
        };
        #[cfg(feature = "demo")]
        if let Some(demo) = &self.demo {
            speaking = demo.speaking_me;
        }
        let level = (!cfg!(feature = "demo")).then(|| self.level());
        shape::Voice { closed, speaking: speaking && !closed, level }
    }

    /// How someone's shape looks in a call or in a list.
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
        // Only those in the same group are heard here; the others get the design's back and forth.
        let level = audio.voice_level(p.speaker).filter(|_| here).map(meter);
        shape::Voice { closed: p.muted, speaking: speaking && !p.muted, level }
    }

    // ---------- Updates ----------

    /// Installs a newer version when nothing would be lost, and says what is going on.
    fn update(&mut self, ctx: &egui::Context, view: &View) {
        let Some(updater) = &mut self.updater else { return };
        let free = view.snapshot.current_group.is_none() && self.dialog.is_none();
        let refused = matches!(view.status, Status::Failed(Failure::VersionMismatch));
        let (text, version) = match updater.frame(free, refused, self.profile.settings.auto_update) {
            None => return,
            Some(Update::Close) => return ctx.send_viewport_cmd(ViewportCommand::Close),
            Some(Update::Waiting(version)) => (&t().update_waiting, version),
            Some(Update::Restarting(version)) => (&t().update_restarting, version),
            Some(Update::Failed(version)) => (&t().update_failed, version),
            Some(Update::Updated(version)) => (&t().updated, version),
        };
        self.toast(fill(text, &[("version", &version)]));
    }

    // ---------- Frame ----------

    fn window(&mut self, ui: &mut Ui, view: &View) {
        let full = ui.max_rect();
        let p = pal(ui.ctx());
        ui.painter().rect_filled(full, CornerRadius::same(corner(ui)), p.paper);
        // Coming back from the mini window, the first frames still have its size: drawing the screen
        // in it would flash everything squeezed.
        if self.leaving_mini > 0 {
            self.leaving_mini -= 1;
            if full.width() < SMALLEST.x - 1.0 || full.height() < SMALLEST.y - 1.0 {
                ui.ctx().request_repaint();
                return;
            }
        }
        #[cfg(feature = "demo")]
        if let Some((picture, paused)) = self.demo.as_ref().and_then(|d| d.desktop.clone()) {
            return crate::screens::demo_desktop(ui, &picture, paused);
        }
        if self.full_screen(ui, view) {
            self.dialogs(ui, view);
            self.show_toast(ui);
            return;
        }
        widgets::drag_area(ui, full);

        self.mode = Mode::of(full.width());
        self.keys(ui, view);
        let scene = (self.stage(view), self.page, self.selected, self.in_room);
        self.opened = self.scene != Some(scene);
        self.scene = Some(scene);
        self.resized = self.size != full.size();
        self.size = full.size();
        ui.scope_builder(UiBuilder::new().max_rect(full), |ui| self.screens(ui, full, view, scene.0));
        self.dialogs(ui, view);
        widgets::window_bar(ui, full, widgets::Bar { mini: view.snapshot.current_group.is_some() && scene.0 == Stage::Main })
            .into_iter()
            .for_each(|action| match action {
                widgets::BarAction::Mini => self.enter_mini(ui),
            });
        self.show_toast(ui);
        widgets::resize_borders(ui, full);
    }

    /// What changes without an event of its own is looked at again: who is speaking and the meters.
    /// Whatever is moving asks for its own frames.
    fn keep_painting(&self, ctx: &egui::Context, view: &View) {
        let listening = view.snapshot.current_group.is_some() || self.preview.is_some() || self.page == Page::Settings;
        if listening || matches!(view.status, Status::Connecting | Status::Reconnecting { .. }) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

impl eframe::App for App {
    /// The window is transparent so the corners can be round.
    fn clear_color(&self, visuals: &Visuals) -> [f32; 4] {
        // Without transparency the corners take the background colour instead of turning black.
        if !self.opaque {
            return [0.0; 4];
        }
        let palette = if visuals.dark_mode { DARK } else { LIGHT };
        palette.paper.to_normalized_gamma_f32()
    }

    /// Also runs while the window is hidden, which is when someone's request most often arrives.
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let view = self.view();
        self.follow_screens(ctx, &view);
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        static SHOWN: Once = Once::new();
        // From the second one on, the first did reach the screen.
        crate::SHOWN.store(SHOWN.is_completed(), std::sync::atomic::Ordering::Relaxed);
        SHOWN.call_once(|| tracing::info!("first screen drawn"));
        let view = self.view();
        self.follow(&view);
        self.update(ui.ctx(), &view);
        self.screens_start();
        CentralPanel::default().frame(Frame::NONE).show(ui, |ui| {
            // Fixed positions: each screen decides where everything goes.
            ui.scope_builder(UiBuilder::new().max_rect(ui.max_rect()), |ui| {
                if self.mini.is_some() && view.snapshot.current_group.is_some() {
                    self.mini_window(ui, &view);
                } else {
                    self.leave_mini(ui.ctx());
                    self.window(ui, &view);
                }
            });
        });
        self.screens_end(ui.ctx(), frame);
        self.control_strip(ui, &view);
        self.keep_painting(ui, &view);
    }
}

/// How round the window's corners are.
pub fn corner(ui: &Ui) -> u8 {
    let filling = ui.input(|i| {
        i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)
    });
    if filling { 0 } else { 16 }
}

/// The sound card's volume on a 0 to 1 scale that sounds fair to the ear.
pub fn meter(level: f32) -> f32 {
    (level / LEVEL_MAX).sqrt().min(1.0)
}

/// The room with the most people; among equals, the first.
pub fn busiest(server: &ServerInfo) -> Option<GroupId> {
    let most = server.groups.iter().map(|g| g.participants.len()).max()?;
    server.groups.iter().find(|g| g.participants.len() == most).map(|g| g.id)
}

/// Server and group of the call that is going on.
pub fn current(view: &View) -> Option<(&ServerInfo, &GroupInfo)> {
    let id = view.snapshot.current_group?;
    view.snapshot.servers.iter().find_map(|s| Some((s, s.groups.iter().find(|g| g.id == id)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_widths() {
        assert!(Mode::of(400.0) == Mode::Narrow);
        assert!(Mode::of(960.0) == Mode::Middle);
        assert!(Mode::of(1440.0) == Mode::Wide);
    }
}
