//! A narrow window shows one thing at a time: the rooms, one room, the menu or the settings.

use super::{Dialog, Page, room_name};
use crate::{
    i18n::{fill, t},
    shape,
    theme::*,
    ui::{App, current},
    widgets::*,
};
use eframe::egui::{
    CornerRadius, Id, Rect, ScrollArea, Sense, Shape, Stroke, Ui, UiBuilder, pos2, scroll_area::ScrollSource, vec2,
};
use vozerio_client_core::{Status, View};
use vozerio_protocol::{GroupInfo, Participant, ServerInfo};

const MARGIN: f32 = 20.0;
/// Card of the call going on, under the list.
const CALL_CARD: f32 = 76.0;
const ITEM: f32 = 44.0;
/// From one line of the menu to the next.
const STEP: f32 = 54.0;

impl App {
    pub fn narrow(&mut self, ui: &mut Ui, full: Rect, view: &View) {
        match self.page {
            Page::Settings => self.settings(ui, view, full),
            Page::Menu => self.menu_page(ui, full, view),
            Page::Rooms if self.in_room => self.room_view(ui, view, full),
            Page::Rooms => self.rooms_page(ui, full, view),
        }
    }

    fn rooms_page(&mut self, ui: &mut Ui, full: Rect, view: &View) {
        let Some(server) = self.server(view) else { return };
        let p = pal(ui.ctx());
        let (left, right) = (full.left() + MARGIN, full.right() - MARGIN);
        let width = right - left;
        // Offline, everything moves down to make room for the warning.
        let shift = if view.status != Status::Online && self.banner(ui, view, full, 48.0) { 84.0 } else { 0.0 };
        let top = full.top() + 48.0 + shift;

        let name_width = TITLE.width(ui, &server.name).min(width - 32.0);
        let title = Rect::from_min_size(pos2(left, top), vec2(name_width + 28.0, TITLE.line_height()));
        let response = clickable(ui, title, "menu", &t().group_options);
        highlight(ui, &response, title.expand2(vec2(8.0, 0.0)), 12, p.ink);
        TITLE.paint(ui, title.min, &server.name, p.ink, width - 32.0);
        Icon::Down.paint(ui, pos2(title.right() - 8.0, title.center().y + 2.0), 16.0, p.ink);
        if response.clicked() {
            self.open_page(Page::Menu);
        }
        let invite = Rect::from_min_size(pos2(left, top + 50.0), vec2(width, BUTTON));
        if button_in(ui, invite, &t().invite_friends, Kind::Light).clicked() {
            self.open(Dialog::Invite { server: server.id, first: false });
        }
        SMALL.paint(ui, pos2(left, top + 106.0), &t().voice_rooms, p.soft, width);

        // From the bottom up: you, and the call going on.
        let footer = full.bottom() - 36.0;
        let row = Rect::from_min_size(pos2(left, footer - 6.0), vec2(width, 32.0));
        let response = clickable(ui, row, "you", &t().settings);
        highlight(ui, &response, row.expand2(vec2(8.0, 0.0)), 10, p.ink);
        let used = SMALL.paint_right(ui, right, footer, &t().settings, p.soft, 120.0).width();
        SMALL.paint(ui, pos2(left, footer), &self.profile.settings.name, p.ink, width - used - 12.0);
        if response.clicked() {
            self.open_page(Page::Settings);
        }
        let mut end = footer - 14.0;
        if let Some((server, room)) = current(view) {
            let card = Rect::from_min_size(pos2(left, end - CALL_CARD), vec2(width, CALL_CARD));
            self.call_card(ui, card, server, room);
            let line = Rect::from_min_size(pos2(left, card.top() - 13.0), vec2(width, 1.0));
            ui.painter().rect_filled(line, 0, p.line);
            end = line.top() - 8.0;
        }

        let area = Rect::from_min_max(pos2(left, top + 138.0), pos2(right, end));
        let mut child = ui.new_child(UiBuilder::new().id_salt("narrow rooms").max_rect(area));
        child.set_clip_rect(area.expand2(vec2(4.0, 0.0)).intersect(ui.clip_rect()));
        ScrollArea::vertical()
            .auto_shrink(false)
            // Dragging moves the window; the list scrolls with the mouse wheel.
            .scroll_source(ScrollSource::MOUSE_WHEEL | ScrollSource::SCROLL_BAR)
            .show(&mut child, |ui| {
                let origin = ui.cursor().top();
                let mut y = origin;
                for (i, room) in server.groups.iter().enumerate() {
                    let people = room.participants.len();
                    let height = if people == 0 { 102.0 } else { 72.0 + 30.0 * people as f32 };
                    let card = Rect::from_min_size(pos2(left, y), vec2(width, height));
                    self.big_room_card(ui, view, server, room, card, i == 0);
                    y += height + 12.0;
                }
                if server.groups.is_empty() {
                    let text = if server.is_owner { &t().no_rooms_owner } else { &t().no_rooms_member };
                    let text = BODY.paint_block(ui, area.center().x, y + 12.0, text, p.soft, width);
                    y = text.bottom() + 16.0;
                    if server.is_owner {
                        let button = Rect::from_min_size(pos2(left, y), vec2(width, BUTTON));
                        if button_in(ui, button, &t().new_room, Kind::Full).clicked() {
                            self.open(Dialog::NewRoom(server.id));
                        }
                        y += BUTTON;
                    }
                }
                let used = Rect::from_min_max(pos2(left, origin), pos2(right, y));
                ui.allocate_rect(used, Sense::hover());
            });
    }

    /// A room with its people and the button to join or to see the conversation.
    fn big_room_card(
        &mut self,
        ui: &mut Ui,
        view: &View,
        server: &ServerInfo,
        room: &GroupInfo,
        card: Rect,
        first: bool,
    ) {
        let p = pal(ui.ctx());
        let name = room_name(server, room);
        let in_call = view.snapshot.current_group == Some(room.id);
        let response = clickable(ui, card, ("room", room.id), name);
        ui.painter().rect_filled(card, CornerRadius::same(14), p.ground);
        highlight(ui, &response, card, 14, p.ink);

        let label = if in_call { &t().see_call } else { &t().enter };
        let button_width = button_width(ui, label);
        let zone = Rect::from_min_size(pos2(card.right() - 14.0 - button_width, card.top() + 14.0), vec2(button_width, BUTTON));
        let kind = if in_call || first { Kind::Full } else { Kind::Paper };
        let pressed = button_as(ui, zone, ("join", room.id), label, kind).clicked();
        HEAD.paint(ui, card.min + vec2(14.0, 22.0), name, p.ink, card.width() - button_width - 42.0);

        let me = self.me();
        let mut people: Vec<&Participant> = room.participants.iter().collect();
        people.sort_by_key(|x| x.user != me);
        for (i, person) in people.iter().enumerate() {
            let y = card.top() + 68.0 + 30.0 * i as f32;
            let id = Id::unique(("in list", person.speaker));
            let voice = self.voice(view, person);
            shape::paint(ui, id, pos2(card.left() + 24.0, y + 10.0), shape::in_box(20.0), shape::of(&person.user), voice);
            let text = if person.user == me {
                fill(&t().you_mark, &[("name", &person.name)])
            } else {
                person.name.clone()
            };
            let end = SMALL.paint(ui, pos2(card.left() + 44.0, y), &text, p.ink, card.width() - 58.0).right();
            if person.sharing {
                let room = card.right() - end - 20.0;
                SMALL.paint(ui, pos2(end.round() + 10.0, y), &t().sharing_mark, p.soft, room);
            }
        }
        if people.is_empty() {
            SMALL.paint(ui, card.min + vec2(14.0, 68.0), &t().nobody_yet, p.soft, card.width() - 28.0);
        }

        if pressed && !in_call && view.status == Status::Online {
            self.enter(view, server.id, room.id);
        } else if pressed || response.clicked() {
            self.open_room(server.id, room.id);
        }
    }

    /// Where the call is, the microphone and the way out.
    fn call_card(&mut self, ui: &mut Ui, rect: Rect, server: &ServerInfo, room: &GroupInfo) {
        let p = pal(ui.ctx());
        ui.painter().rect_filled(rect, CornerRadius::same(14), p.ground);
        let left = rect.left() + 14.0;
        let title = fill(&t().call_bar_title, &[("room", room_name(server, room))]);
        let closed = self.closed();
        let status = if closed { &t().call_bar_mic_off } else { &t().call_bar_mic_on };
        // "{group} · mic on", with the room's title in place of the group.
        let text = fill(status, &[("group", &title)]);
        BODY.paint(ui, pos2(left, rect.top() + 12.0), &text, p.ink, rect.width() - 28.0);

        let y = rect.top() + 44.0;
        let see = link(ui, pos2(left, y), "back to the call", &t().see_call, SMALL, p.ink);
        let problem = self.mic_problem().is_some();
        let mic = match (problem, closed) {
            (true, _) => &t().no_microphone,
            (false, true) => &t().bar_mic_on,
            (false, false) => &t().bar_mic_off,
        };
        let toggle = link(ui, pos2(see.rect.right() + 14.0, y), "bar microphone", mic, SMALL, p.ink);
        let at = pos2(toggle.rect.right() + 14.0, y);
        if link(ui, at, "leave from the bar", &t().leave_call, SMALL, p.ink).clicked() {
            self.leave();
        }
        if see.clicked() {
            self.open_room(server.id, room.id);
        }
        if toggle.clicked() {
            if problem {
                self.open_page(Page::Settings);
            } else {
                self.toggle_mute();
            }
        }
    }

    /// The other groups and what can be done with them.
    fn menu_page(&mut self, ui: &mut Ui, full: Rect, view: &View) {
        let Some(server) = self.server(view) else { return };
        let p = pal(ui.ctx());
        let (left, right) = (full.left() + MARGIN, full.right() - MARGIN);
        let width = right - left;
        let area = Rect::from_min_max(pos2(full.left(), full.top() + 50.0), pos2(full.right(), full.bottom() - 12.0));
        let mut child = ui.new_child(UiBuilder::new().id_salt("menu").max_rect(area));
        child.set_clip_rect(area.intersect(ui.clip_rect()));
        ScrollArea::vertical().auto_shrink(false).show(&mut child, |ui| {
            let origin = ui.cursor().top();
            let mut y = origin;
            let item = |ui: &mut Ui, y: f32, text: &str, side: &str, id: u64| {
                let rect = Rect::from_min_size(pos2(left, y), vec2(width, ITEM));
                let response = clickable(ui, rect, ("menu item", id, text), text);
                highlight(ui, &response, rect.expand2(vec2(8.0, 0.0)), 12, p.ink);
                let used = SMALL.paint_right(ui, right, y + 12.0, side, p.soft, 130.0).width();
                let name = BODY.paint(ui, pos2(left, y + 10.0), text, p.ink, width - used - 24.0);
                (response.clicked(), name)
            };
            for group in &view.snapshot.servers {
                let open = group.id == server.id;
                let status = if open { t().open_now.clone() } else { self.group_status(view, group) };
                let (clicked, name) = item(ui, y, &group.name, &status, group.id as u64);
                if open {
                    let at = pos2(name.right() + 10.0, name.center().y);
                    let points = vec![at + vec2(-4.0, 3.0), at + vec2(0.0, -3.0), at + vec2(4.0, 3.0)];
                    ui.painter().add(Shape::convex_polygon(points, p.ink, Stroke::NONE));
                }
                if clicked {
                    self.open_group(group.id);
                }
                y += STEP;
            }
            // The groups stand apart from what can be done.
            y += STEP;
            if item(ui, y, &t().group_options, "›", 0).0 {
                self.open(Dialog::Options(server.id));
            }
            y += STEP;
            if server.is_owner {
                if item(ui, y, &t().new_room, "›", 0).0 {
                    self.open(Dialog::NewRoom(server.id));
                }
                y += STEP;
            }
            if item(ui, y, &t().add_group, "›", 0).0 {
                self.open(Dialog::OtherGroup);
            }
            y += STEP;
            if item(ui, y, &t().settings, "›", 0).0 {
                self.open_page(Page::Settings);
            }
            y += STEP;
            ui.allocate_rect(Rect::from_min_max(pos2(left, origin), pos2(right, y)), Sense::hover());
        });
    }
}
