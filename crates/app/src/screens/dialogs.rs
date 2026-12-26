//! The windows that open over the app: the invite, the group's options, the questions before
//! removing something and the short forms.

use super::room_name;
use crate::{
    i18n::{fill, t},
    shape::{self, Voice},
    theme::*,
    ui::{App, corner},
    widgets::*,
};
use eframe::egui::{
    Align, Color32, CornerRadius, Frame, Id, Modal, Pos2, Rect, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder,
    epaint::RectShape, pos2, vec2,
};
use vozerio_client_core::{View, invite, profile::DEFAULT_SERVER};
use vozerio_protocol::{ClientMsg, GroupId, MAX_NAME_CHARS, ServerId, ServerInfo, UserId, clean_name};

/// Space between the card's edge and what is in it.
const PAD: f32 = 32.0;
const GAP: f32 = 14.0;
/// How long the button says "Copied".
const COPIED_FOR: f64 = 1.6;
/// A person in the group's list.
const PERSON: f32 = 38.0;
/// Room for a whole pasted message.
const PASTE_LIMIT: usize = 600;

/// What is open over the screen.
#[derive(Clone, PartialEq)]
pub enum Dialog {
    /// The message to send to friends; `first` right after the group is created.
    Invite { server: ServerId, first: bool },
    Options(ServerId),
    Remove(ServerId, UserId),
    NewCode(ServerId),
    /// A code was just changed; `old` is the one that stopped working.
    CodeChanged { server: ServerId, old: Option<String> },
    DeleteGroup(ServerId),
    LeaveGroup(ServerId),
    NewRoom(ServerId),
    DeleteRoom(ServerId, GroupId),
    /// Create or join one more group.
    OtherGroup,
    Join,
    Create,
    Name,
    /// Which screen to show to the call.
    ShareScreen,
    /// Someone wants to use this computer's mouse and keyboard.
    ControlAsked { user: UserId, number: u32 },
}

impl Dialog {
    /// Whether what the dialog talks about is still there.
    pub fn still_makes_sense(&self, view: &View) -> bool {
        let server = |id: &ServerId| view.snapshot.servers.iter().find(|s| s.id == *id);
        match self {
            Self::Invite { server: id, .. } | Self::Options(id) | Self::LeaveGroup(id) => server(id).is_some(),
            Self::NewCode(id) | Self::CodeChanged { server: id, .. } | Self::DeleteGroup(id) | Self::NewRoom(id) => {
                server(id).is_some_and(|s| s.is_owner)
            }
            Self::Remove(id, user) => server(id).is_some_and(|s| s.members.iter().any(|m| m.user == *user)),
            Self::DeleteRoom(id, room) => server(id).is_some_and(|s| s.groups.iter().any(|g| g.id == *room)),
            Self::OtherGroup | Self::Join | Self::Create | Self::Name => true,
            Self::ShareScreen => view.snapshot.current_group.is_some(),
            Self::ControlAsked { user, number } => view.control_asked == Some((*user, *number)),
        }
    }

    /// Where "cancel" goes.
    fn before(&self) -> Option<Self> {
        match self {
            Self::Remove(id, _) | Self::NewCode(id) | Self::DeleteGroup(id) | Self::LeaveGroup(id) => {
                Some(Self::Options(*id))
            }
            _ => None,
        }
    }
}

/// The card being filled, from the top down.
struct Card {
    origin: Pos2,
    width: f32,
    /// Where what was drawn ends.
    bottom: f32,
}

impl Card {
    /// Keeps the next `height` of the card.
    fn next(&mut self, height: f32) -> Rect {
        let top = if self.bottom == 0.0 { 28.0 } else { self.bottom + GAP };
        self.bottom = top + height;
        Rect::from_min_size(self.origin + vec2(PAD, top), vec2(self.width - 2.0 * PAD, height))
    }

    /// The title, with "Close" beside it. Returns whether that was clicked.
    fn title(&mut self, ui: &mut Ui, text: &str, closable: bool) -> bool {
        let p = pal(ui.ctx());
        let close = if closable { SMALL.width(ui, &t().close) + 18.0 } else { 0.0 };
        let width = self.width - 2.0 * PAD - if closable { close + 12.0 } else { 0.0 };
        let galley = TITLE.layout(ui, text, p.ink, width, 2);
        let rect = self.next(galley.size().y);
        ui.painter().galley(rect.min, galley, p.ink);
        if !closable {
            return false;
        }
        let zone = Rect::from_min_size(pos2(rect.right() - close, rect.top() + 9.0), vec2(close, 20.0));
        let response = clickable(ui, zone, "close dialog", &t().close);
        highlight(ui, &response, zone.expand(4.0), 8, p.ink);
        SMALL.paint(ui, zone.min, &t().close, p.soft, close);
        Icon::Close.paint(ui, pos2(zone.right() - 6.0, zone.center().y), 12.0, p.soft);
        response.clicked()
    }

    fn text(&mut self, ui: &mut Ui, text: &str, style: Type, color: Color32) {
        let galley = style.layout(ui, text, color, self.width - 2.0 * PAD, 5);
        let rect = self.next(galley.size().y);
        ui.painter().galley(rect.min, galley, color);
    }

    fn button(&mut self, ui: &mut Ui, text: &str, kind: Kind) -> bool {
        let rect = self.next(BUTTON);
        // The screen behind may have a button with the same text.
        button_as(ui, rect, ("dialog", text), text, kind).clicked()
    }
}

/// A field on a filled box. Returns `true` on Enter.
pub(super) fn text_box(ui: &mut Ui, rect: Rect, value: &mut String, spec: &FieldSpec) -> bool {
    let p = pal(ui.ctx());
    ui.painter().rect_filled(rect, CornerRadius::same(12), p.ground);
    let text = Rect::from_min_size(
        pos2(rect.left() + 18.0, rect.center().y - HEAD.line_height() / 2.0),
        vec2(rect.width() - 36.0, HEAD.line_height()),
    );
    edit(ui, text, value, HEAD, spec)
}

impl App {
    pub fn dialogs(&mut self, ui: &mut Ui, view: &View) {
        let Some(dialog) = self.dialog.clone() else { return };
        let p = pal(ui.ctx());
        let full = ui.max_rect();
        let radius = corner(ui);
        let width = match dialog {
            Dialog::Invite { .. } | Dialog::CodeChanged { .. } | Dialog::ShareScreen | Dialog::ControlAsked { .. } => 480.0,
            Dialog::OtherGroup => 520.0,
            _ => 440.0,
        };
        let width = f32::min(width, full.width() - 24.0);
        let id = Id::unique(("dialog", std::mem::discriminant(&dialog)));
        let response = Modal::new(id).backdrop_color(Color32::TRANSPARENT).frame(Frame::NONE).show(ui.ctx(), |ui| {
            // The window has round corners, which egui's own dimming would square off.
            let screen = ui.ctx().content_rect();
            let dim = LIGHT.ink.gamma_multiply(0.4);
            ui.painter().with_clip_rect(screen).rect_filled(screen, CornerRadius::same(radius), dim);
            let background = ui.painter().add(Shape::Noop);
            let mut card = Card { origin: ui.cursor().min, width, bottom: 0.0 };
            self.dialog_content(ui, view, &mut card, &dialog);
            let rect = Rect::from_min_size(card.origin, vec2(width, card.bottom + 28.0));
            ui.painter().set(background, RectShape::filled(rect, CornerRadius::same(20), p.paper));
            ui.allocate_rect(rect, Sense::hover());
        });
        // Only if the content did not move on to something else.
        if response.should_close() && self.dialog == Some(dialog.clone()) {
            match dialog.before() {
                Some(before) => self.open(before),
                None => self.close_dialog(),
            }
        }
    }

    fn dialog_content(&mut self, ui: &mut Ui, view: &View, card: &mut Card, dialog: &Dialog) {
        let server = |id: ServerId| view.snapshot.servers.iter().find(|s| s.id == id);
        match dialog {
            Dialog::Invite { server: id, first } => {
                if let Some(server) = server(*id) {
                    self.invite_dialog(ui, card, server, *first);
                }
            }
            Dialog::CodeChanged { server: id, old } => {
                if let Some(server) = server(*id) {
                    self.code_changed_dialog(ui, card, server, old.as_deref());
                }
            }
            Dialog::Options(id) => {
                if let Some(server) = server(*id) {
                    self.options_dialog(ui, card, server);
                }
            }
            Dialog::Remove(id, user) => {
                let Some(server) = server(*id) else { return };
                let Some(member) = server.members.iter().find(|m| m.user == *user) else { return };
                let name = [("name", member.name.as_str())];
                let kept = self.code_of(server).is_some();
                let text = if kept { &t().remove_text } else { &t().remove_lost_text };
                let title = fill(&t().remove_title, &name);
                if self.question(ui, card, dialog, &title, &fill(text, &name), &t().remove) {
                    self.remove_member(server, *user, &member.name);
                    self.open(Dialog::Options(*id));
                }
            }
            Dialog::NewCode(id) => {
                let Some(server) = server(*id) else { return };
                let old = self.code_of(server);
                // Without the old key there is no telling who had it: they are not sent the new one.
                let text = if old.is_some() { &t().change_code_text } else { &t().change_code_lost_text };
                if self.question(ui, card, dialog, &t().change_code_title, text, &t().change_code_button) {
                    self.client.new_code(*id);
                    self.open(Dialog::CodeChanged { server: *id, old });
                }
            }
            Dialog::DeleteGroup(id) => {
                let Some(server) = server(*id) else { return };
                let title = fill(&t().delete_title, &[("name", &server.name)]);
                if self.question(ui, card, dialog, &title, &t().delete_group_text, &t().delete_group) {
                    self.client.send(ClientMsg::DeleteServer(*id));
                    self.close_dialog();
                }
            }
            Dialog::LeaveGroup(id) => {
                let Some(server) = server(*id) else { return };
                let title = fill(&t().leave_title, &[("name", &server.name)]);
                if self.question(ui, card, dialog, &title, &t().leave_group_hint, &t().leave_group) {
                    self.client.send(ClientMsg::LeaveServer(*id));
                    self.close_dialog();
                }
            }
            Dialog::DeleteRoom(id, room) => {
                let Some(server) = server(*id) else { return };
                let Some(group) = server.groups.iter().find(|g| g.id == *room) else { return };
                let title = fill(&t().delete_title, &[("name", room_name(server, group))]);
                if self.question(ui, card, dialog, &title, &t().delete_room_text, &t().delete_room) {
                    self.client.send(ClientMsg::DeleteGroup(*room));
                    self.close_dialog();
                }
            }
            Dialog::NewRoom(id) => self.new_room_dialog(ui, card, *id),
            Dialog::OtherGroup => self.other_group_dialog(ui, card),
            Dialog::Join => self.join_dialog(ui, view, card),
            Dialog::Create => self.create_dialog(ui, view, card),
            Dialog::Name => self.name_dialog(ui, view, card),
            Dialog::ShareScreen => self.share_dialog(ui, card),
            Dialog::ControlAsked { user, number } => self.control_dialog(ui, view, card, *user, *number),
        }
    }

    fn share_dialog(&mut self, ui: &mut Ui, card: &mut Card) {
        let p = pal(ui.ctx());
        self.take_pictures(ui.ctx());
        card.title(ui, &t().show_title, false);
        card.text(ui, &t().show_text, BODY, p.soft);
        let count = self.screen.monitors.len();
        let inner = card.width - 2.0 * PAD;
        // Side by side as in the design; in a narrow window, one under the other.
        let beside = inner >= 400.0;
        let (columns, height) = if beside { (2, 199.0) } else { (1, 92.0) };
        let width = if beside { (inner - 12.0) / 2.0 } else { inner };
        let rows = count.div_ceil(columns).max(1);
        let all = card.next(rows as f32 * (height + 12.0) - 12.0);
        for (i, monitor) in self.screen.monitors.iter().enumerate() {
            let (column, row) = ((i % columns) as f32, (i / columns) as f32);
            let at = all.min + vec2(column * (width + 12.0), row * (height + 12.0));
            let rect = Rect::from_min_size(at, vec2(width, height));
            let name = fill(&t().screen_number, &[("number", &(i + 1).to_string())]);
            let size = format!("{} × {}", monitor.width, monitor.height);
            let size = if monitor.primary { fill(&t().main_screen, &[("size", &size)]) } else { size };
            let response = clickable(ui, rect, ("screen", i), &format!("{name}, {size}"));
            ui.painter().rect_filled(rect, CornerRadius::same(14), p.ground);
            highlight(ui, &response, rect, 14, p.ink);
            if self.screen.chosen == i {
                ui.painter().rect_stroke(rect, CornerRadius::same(14), Stroke::new(2.0, p.ink), StrokeKind::Inside);
            }
            let (photo, text) = if beside {
                (Rect::from_min_size(rect.min + vec2(12.0, 14.0), vec2(178.0, 111.0)), rect.min + vec2(14.0, 133.0))
            } else {
                (Rect::from_min_size(rect.min + vec2(12.0, 12.0), vec2(109.0, 68.0)), rect.min + vec2(133.0, 20.0))
            };
            ui.painter().rect_filled(photo, CornerRadius::same(8), p.line);
            if let Some(picture) = self.screen.small.get(&i) {
                let part = picture.resolution_vec2();
                let scale = (photo.width() / part.x).min(photo.height() / part.y);
                let place = Rect::from_center_size(photo.center(), part * scale);
                let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
                let shape = RectShape::filled(place, CornerRadius::same(8), Color32::WHITE);
                ui.painter().add(shape.with_texture(picture.id(), whole));
            }
            let room = rect.right() - text.x - 8.0;
            BODY.paint(ui, text, &name, p.ink, room);
            let below = if beside { 32.0 } else { 26.0 };
            SMALL.paint(ui, text + vec2(0.0, below), &size, p.soft, room);
            if response.clicked() {
                self.screen.chosen = i;
            }
        }
        let number = (self.screen.chosen + 1).to_string();
        let yes = card.next(BUTTON);
        let text = fill(&t().show_screen, &[("number", &number)]);
        if button_as(ui, yes, "show this screen", &text, Kind::Full).clicked() {
            self.close_dialog();
            self.show_screen(ui.ctx());
        }
        if card.button(ui, &t().cancel, Kind::Text) {
            self.close_dialog();
        }
    }

    /// Closing it in any way is a no.
    fn control_dialog(&mut self, ui: &mut Ui, view: &View, card: &mut Card, user: UserId, number: u32) {
        let p = pal(ui.ctx());
        let people = crate::ui::current(view).map_or(&[][..], |(_, room)| &room.participants);
        let name = people.iter().find(|p| p.user == user).map_or("?", |p| p.name.as_str());
        card.title(ui, &fill(&t().control_title, &[("name", name)]), false);
        card.text(ui, &t().control_text, BODY, p.soft);
        let warning = SMALL.layout(ui, &t().control_warning, p.ink, card.width - 2.0 * PAD - 36.0, 5);
        let rect = card.next(warning.size().y + 28.0);
        ui.painter().rect_filled(rect, CornerRadius::same(12), p.ground);
        ui.painter().galley(rect.min + vec2(18.0, 14.0), warning, p.ink);
        if card.button(ui, &t().allow, Kind::Full) && self.settled() {
            self.answer_control(user, number, true);
        }
        if card.button(ui, &t().not_now, Kind::Text) {
            self.answer_control(user, number, false);
        }
    }

    /// Asks before doing something that cannot be undone. Returns `true` to go on.
    fn question(&mut self, ui: &mut Ui, card: &mut Card, dialog: &Dialog, title: &str, text: &str, yes: &str) -> bool {
        card.title(ui, title, false);
        let soft = pal(ui.ctx()).soft;
        card.text(ui, text, BODY, soft);
        let yes = card.button(ui, yes, Kind::Full);
        if card.button(ui, &t().cancel, Kind::Light) {
            match dialog.before() {
                Some(before) => self.open(before),
                None => self.close_dialog(),
            }
        }
        yes
    }

    /// The server's invite code, if this computer has it.
    fn code_of(&self, server: &ServerInfo) -> Option<String> {
        #[cfg(feature = "demo")]
        if self.demo.is_some() {
            return Some("K7QF-2MXR-9TDW".into());
        }
        self.client.code_for(server)
    }

    /// The message as it will be sent, with the button that copies it.
    fn message(&mut self, ui: &mut Ui, card: &mut Card, server: &ServerInfo, code: &str) {
        let p = pal(ui.ctx());
        // A friend whose app has no server built in, or another one, has to be told where to go.
        let text = if DEFAULT_SERVER == Some(self.address.as_str()) {
            &t().invite_message
        } else {
            &t().invite_message_server
        };
        let message = fill(text, &[("group", &server.name), ("address", &self.address)]);
        let galley = SMALL.layout(ui, &message, p.ink, card.width - 2.0 * PAD - 36.0, 6);
        let code_at = 16.0 + galley.size().y + 10.0;
        let rect = card.next(code_at + TITLE.line_height() + 16.0);
        ui.painter().rect_filled(rect, CornerRadius::same(12), p.ground);
        ui.painter().galley(rect.min + vec2(18.0, 16.0), galley, p.ink);
        TITLE.paint(ui, rect.min + vec2(18.0, code_at), code, p.ink, rect.width() - 36.0);

        let now = ui.input(|i| i.time);
        let left = self.copied_at.map(|at| COPIED_FOR - (now - at)).filter(|left| *left > 0.0);
        if let Some(left) = left {
            ui.ctx().request_repaint_after_secs(left as f32);
        }
        let label = if left.is_some() { &t().copied } else { &t().copy_invite };
        if card.button(ui, label, Kind::Full) {
            ui.ctx().copy_text(format!("{message}\n{code}"));
            self.copied_at = Some(now);
        }
    }

    fn invite_dialog(&mut self, ui: &mut Ui, card: &mut Card, server: &ServerInfo, first: bool) {
        if card.title(ui, &t().invite_title, !first) {
            self.close_dialog();
        }
        let soft = pal(ui.ctx()).soft;
        match self.code_of(server) {
            Some(code) => {
                card.text(ui, &t().invite_text, BODY, soft);
                self.message(ui, card, server, &code);
            }
            None if server.is_owner => {
                card.text(ui, &t().code_missing_owner, BODY, soft);
                if card.button(ui, &t().make_code, Kind::Full) {
                    self.client.new_code(server.id);
                }
            }
            None => {
                card.text(ui, &t().code_missing, BODY, soft);
                if card.button(ui, &t().type_code, Kind::Full) {
                    self.open(Dialog::Join);
                }
            }
        }
        if first && card.button(ui, &t().later, Kind::Text) {
            self.close_dialog();
        }
    }

    fn code_changed_dialog(&mut self, ui: &mut Ui, card: &mut Card, server: &ServerInfo, old: Option<&str>) {
        if card.title(ui, &t().new_code_ready_title, true) {
            self.close_dialog();
        }
        let soft = pal(ui.ctx()).soft;
        // The new key takes a moment to be made and accepted.
        match self.code_of(server).filter(|code| old != Some(code.as_str()) || cfg!(feature = "demo")) {
            Some(code) => {
                card.text(ui, &t().new_code_ready_text, BODY, soft);
                self.message(ui, card, server, &code);
            }
            None => card.text(ui, &t().connecting_wait, BODY, soft),
        }
    }

    fn options_dialog(&mut self, ui: &mut Ui, card: &mut Card, server: &ServerInfo) {
        let p = pal(ui.ctx());
        if card.title(ui, &server.name, true) {
            self.close_dialog();
        }
        let count = server.members.len();
        let mut text = if count == 1 {
            t().members_one.clone()
        } else {
            fill(&t().members_other, &[("count", &count.to_string())])
        };
        if let Some((_, name)) = self.left.as_ref().filter(|(id, _)| *id == server.id) {
            text = format!("{text} · {}", fill(&t().member_left, &[("name", name)]));
        }
        card.text(ui, &text, SMALL, p.soft);

        let me = self.me();
        let mut members: Vec<_> = server.members.iter().collect();
        members.sort_by_key(|m| m.user != me);
        let screen = ui.ctx().content_rect().height();
        let shown = members.len().min(((screen - 300.0) / PERSON).max(2.0) as usize);
        let area = card.next((PERSON * shown as f32 - GAP).max(0.0));
        let mut remove = None;
        let mut child = ui.new_child(UiBuilder::new().id_salt("members").max_rect(area));
        child.set_clip_rect(area.expand2(vec2(6.0, 4.0)));
        ScrollArea::vertical().auto_shrink(false).max_height(area.height()).show(&mut child, |ui| {
            let origin = ui.cursor().top();
            for (i, member) in members.iter().enumerate() {
                let y = origin + PERSON * i as f32 + 12.0;
                ui.scope(|ui| {
                    ui.multiply_opacity(if member.online { 1.0 } else { 0.6 });
                    let id = Id::unique(("member", member.user));
                    let at = pos2(area.left() + 12.0, y);
                    shape::paint(ui, id, at, shape::in_box(24.0), shape::of(&member.user), Voice::default());
                    let name = if member.user == me {
                        fill(&t().you_mark, &[("name", &member.name)])
                    } else {
                        member.name.clone()
                    };
                    let at = pos2(area.left() + 34.0, y - BODY.line_height() / 2.0);
                    BODY.paint(ui, at, &name, p.ink, area.width() - 160.0);
                });
                // Only whoever created the group sees who did, because it is them.
                if !server.is_owner {
                    continue;
                }
                let top = y - SMALL.line_height() / 2.0;
                if member.user == me {
                    SMALL.paint_right(ui, area.right(), top, &t().created_it, p.soft, 140.0);
                    continue;
                }
                let width = SMALL.width(ui, &t().remove);
                let zone = Rect::from_min_size(pos2(area.right() - width, y - 14.0), vec2(width, 28.0));
                let label = fill(&t().remove_named, &[("name", &member.name)]);
                let response = clickable(ui, zone, ("remove", member.user), &label);
                highlight(ui, &response, zone.expand2(vec2(6.0, 0.0)), 8, p.ink);
                SMALL.paint(ui, pos2(zone.left(), top), &t().remove, VOICES[1], width + 2.0);
                if response.clicked() {
                    remove = Some(member.user);
                }
            }
            let used = vec2(area.width(), PERSON * members.len() as f32 - GAP);
            ui.allocate_rect(Rect::from_min_size(pos2(area.left(), origin), used), Sense::hover());
        });

        if server.is_owner {
            if card.button(ui, &t().change_code, Kind::Light) {
                self.open(Dialog::NewCode(server.id));
            }
            if card.button(ui, &t().delete_group, Kind::Text) {
                self.open(Dialog::DeleteGroup(server.id));
            }
        } else {
            if card.button(ui, &t().leave_group, Kind::Text) {
                self.open(Dialog::LeaveGroup(server.id));
            }
            card.text(ui, &t().leave_group_hint, SMALL, p.soft);
        }
        if let Some(user) = remove {
            self.open(Dialog::Remove(server.id, user));
        }
    }

    /// The top of a one-field form; returns where the field goes.
    fn form(&mut self, ui: &mut Ui, card: &mut Card, title: &str, text: &str) -> Rect {
        if card.title(ui, title, true) {
            self.close_dialog();
        }
        let soft = pal(ui.ctx()).soft;
        card.text(ui, text, BODY, soft);
        card.next(60.0)
    }

    fn new_room_dialog(&mut self, ui: &mut Ui, card: &mut Card, id: ServerId) {
        let rect = self.form(ui, card, &t().new_room, &t().new_room_text);
        let spec = FieldSpec {
            id: "room name",
            label: &t().room_name_label,
            hint: &t().room_name_example,
            limit: MAX_NAME_CHARS,
            focus: self.wants_focus(ui),
            align: Align::Min,
        };
        let entered = text_box(ui, rect, &mut self.room_name, &spec);
        if card.button(ui, &t().create_room, Kind::Full) || entered {
            match clean_name(&self.room_name) {
                Ok(name) => {
                    self.client.send(ClientMsg::CreateGroup { server: id, name });
                    self.close_dialog();
                }
                Err(e) => self.toast(crate::i18n::refusal(e)),
            }
        }
    }

    fn other_group_dialog(&mut self, ui: &mut Ui, card: &mut Card) {
        if card.title(ui, &t().other_group, true) {
            self.close_dialog();
        }
        let area = card.next(160.0);
        let width = (area.width() - 16.0) / 2.0;
        let choices = [
            (&t().have_invite, &t().join_card_text, 2, Dialog::Join),
            (&t().create_card, &t().create_card_text, 4, Dialog::Create),
        ];
        for (i, (title, text, shape, dialog)) in choices.into_iter().enumerate() {
            let rect = Rect::from_min_size(area.min + vec2((width + 16.0) * i as f32, 0.0), vec2(width, area.height()));
            if choice_card(ui, rect, title, text, shape) {
                self.open(dialog);
            }
        }
    }

    fn join_dialog(&mut self, ui: &mut Ui, view: &View, card: &mut Card) {
        let rect = self.form(ui, card, &t().join_dialog_title, &t().join_dialog_text);
        let focus = self.wants_focus(ui);
        let entered = self.invite_field(ui, rect, focus);
        if let Some(error) = self.invite_error.clone() {
            card.text(ui, &error, SMALL, VOICES[1]);
        }
        if card.button(ui, &t().join_button, Kind::Full) || entered {
            self.join_server(view);
        }
    }

    fn create_dialog(&mut self, ui: &mut Ui, view: &View, card: &mut Card) {
        let rect = self.form(ui, card, &t().create_card, &t().create_dialog_text);
        let focus = self.wants_focus(ui);
        let entered = self.group_field(ui, rect, focus);
        if card.button(ui, &t().create_group, Kind::Full) || entered {
            self.create_server(view);
        }
    }

    fn name_dialog(&mut self, ui: &mut Ui, view: &View, card: &mut Card) {
        let rect = self.form(ui, card, &t().your_name, &t().name_dialog_text);
        let focus = self.wants_focus(ui);
        let entered = self.name_field(ui, rect, focus);
        if (card.button(ui, &t().save, Kind::Full) || entered) && self.save_name() {
            self.client.send(ClientMsg::SetName(self.name.clone()));
            let in_call = view.snapshot.current_group.is_some();
            let text = if in_call { &t().name_changed_in_call } else { &t().name_changed };
            self.toast(text.clone());
            self.close_dialog();
        }
    }

    /// Whether a field should take the cursor: on arrival, or when nothing else has it.
    pub(super) fn wants_focus(&self, ui: &Ui) -> bool {
        self.opened || ui.memory(|m| m.focused().is_none())
    }

    pub(super) fn name_field(&mut self, ui: &mut Ui, rect: Rect, focus: bool) -> bool {
        let spec = FieldSpec {
            id: "name",
            label: &t().your_name,
            hint: &t().your_name,
            limit: MAX_NAME_CHARS,
            focus,
            align: Align::Min,
        };
        text_box(ui, rect, &mut self.name, &spec)
    }

    pub(super) fn group_field(&mut self, ui: &mut Ui, rect: Rect, focus: bool) -> bool {
        let spec = FieldSpec {
            id: "group name",
            label: &t().group_name_label,
            hint: &t().group_name_example,
            limit: MAX_NAME_CHARS,
            focus,
            align: Align::Min,
        };
        text_box(ui, rect, &mut self.group_name, &spec)
    }

    /// The field for an invite, which also takes the whole message a friend sent.
    pub(super) fn invite_field(&mut self, ui: &mut Ui, rect: Rect, focus: bool) -> bool {
        let before = self.invite.clone();
        let spec = FieldSpec {
            id: "invite",
            label: &t().code_label,
            hint: "K7QF-2MXR-9TDW",
            limit: PASTE_LIMIT,
            focus,
            align: Align::Min,
        };
        let entered = text_box(ui, rect, &mut self.invite, &spec);
        if self.invite != before {
            self.invite_error = None;
            match invite::find_code(&self.invite) {
                // A pasted message becomes just its code.
                Some(code) if self.invite.chars().count() > 20 => self.invite = invite::code_text(&code),
                _ if self.invite.chars().count() <= 20 => self.invite = self.invite.to_uppercase(),
                _ => {}
            }
        }
        entered
    }
}

/// One of the two ways into a group: a shape, what it is and who it is for.
pub(super) fn choice_card(ui: &mut Ui, rect: Rect, title: &str, text: &str, shape: usize) -> bool {
    let p = pal(ui.ctx());
    let response = clickable(ui, rect, ("choice", title), title);
    ui.painter().rect_filled(rect, CornerRadius::same(20), p.ground);
    highlight(ui, &response, rect, 20, p.ink);
    let x = rect.center().x;
    // Positions of the design's 200 high card, tightened when it is shorter.
    let scale = (rect.height() / 200.0).min(1.0);
    let id = Id::unique(("choice shape", title));
    let at = pos2(x, rect.top() + 62.0 * scale);
    shape::paint(ui, id, at, shape::in_box(64.0 * scale), shape, Voice::default());
    let width = rect.width() - 20.0;
    let below = HEAD.paint_block(ui, x, rect.top() + 111.0 * scale, title, p.ink, width).bottom();
    SMALL.paint_block(ui, x, below + 6.0 * scale, text, p.soft, width);
    response.clicked()
}
