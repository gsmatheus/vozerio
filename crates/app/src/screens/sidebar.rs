//! The side of the window: the group on screen, its rooms and who is in each, the other groups, the
//! call going on somewhere else and the way to the settings.

use super::{Dialog, Page, room_name};
use crate::{
    i18n::{fill, t},
    shape::{self, Voice},
    theme::*,
    ui::{App, corner, current},
    widgets::*,
};
use eframe::egui::{
    CornerRadius, Id, Rect, ScrollArea, Sense, Ui, UiBuilder, pos2, scroll_area::ScrollSource, vec2,
};
use vozerio_client_core::{Status, View};
use vozerio_protocol::{GroupInfo, Participant, ServerInfo};

const MARGIN: f32 = 16.0;
/// Card of the call going on in a room that is not on screen.
const CALL_BAR: f32 = 122.0;
const OTHER_ROW: f32 = 32.0;
/// How many other groups show before the list scrolls.
const OTHERS_SHOWN: usize = 3;

impl App {
    pub fn sidebar(&mut self, ui: &mut Ui, view: &View, rect: Rect) {
        let p = pal(ui.ctx());
        let r = corner(ui);
        ui.painter().rect_filled(rect, CornerRadius { nw: r, sw: r, ne: 0, se: 0 }, p.ground);
        let Some(server) = self.server(view) else { return };
        let (left, right) = (rect.left() + MARGIN, rect.right() - MARGIN);
        let width = right - left;

        let options = SMALL.width(ui, &t().options);
        let at = pos2(right - options, rect.top() + 24.0);
        if link(ui, at, "group options", &t().options, SMALL, p.soft).clicked() {
            self.open(Dialog::Options(server.id));
        }
        HEAD.paint(ui, pos2(left, rect.top() + 20.0), &server.name, p.ink, width - options - 12.0);
        let invite = Rect::from_min_size(pos2(left, rect.top() + 60.0), vec2(width, BUTTON));
        if button_in(ui, invite, &t().invite_friends, Kind::Paper).clicked() {
            self.open(Dialog::Invite { server: server.id, first: false });
        }
        SMALL.paint(ui, pos2(left, rect.top() + 116.0), &t().voice_rooms, p.soft, width);

        // From the bottom up: you, the way to more groups, the other groups and the call.
        self.me_row(ui, view, rect);
        let elsewhere = current(view)
            .filter(|(_, g)| self.page != Page::Settings && self.selected.and_then(|s| s.1) != Some(g.id));
        let mut add = rect.bottom() - 78.0;
        if let Some((server, room)) = elsewhere {
            let bar = Rect::from_min_size(pos2(left, rect.bottom() - 58.0 - CALL_BAR), vec2(width, CALL_BAR));
            self.call_bar(ui, bar, server, room);
            add -= CALL_BAR + 12.0;
        }
        let text = format!("+ {}", t().add_group);
        if link(ui, pos2(left, add), "add group", &text, SMALL, p.ink).clicked() {
            self.open(Dialog::OtherGroup);
        }
        let others: Vec<&ServerInfo> = view.snapshot.servers.iter().filter(|s| s.id != server.id).collect();
        let mut end = add - 8.0;
        if !others.is_empty() {
            let height = OTHER_ROW * others.len().min(OTHERS_SHOWN) as f32;
            let area = Rect::from_min_size(pos2(left, add - height), vec2(width, height));
            SMALL.paint(ui, pos2(left, area.top() - OTHER_ROW), &t().other_groups, p.soft, width);
            self.other_groups(ui, view, area, &others);
            end = area.top() - OTHER_ROW - 8.0;
        }

        let area = Rect::from_min_max(pos2(left, rect.top() + 148.0), pos2(right, end));
        self.room_list(ui, view, server, area);
    }

    fn room_list(&mut self, ui: &mut Ui, view: &View, server: &ServerInfo, area: Rect) {
        let p = pal(ui.ctx());
        let mut child = ui.new_child(UiBuilder::new().id_salt("rooms").max_rect(area));
        child.set_clip_rect(area.expand2(vec2(4.0, 0.0)).intersect(ui.clip_rect()));
        ScrollArea::vertical()
            .auto_shrink(false)
            // Dragging moves the window; the list scrolls with the mouse wheel.
            .scroll_source(ScrollSource::MOUSE_WHEEL | ScrollSource::SCROLL_BAR)
            .show(&mut child, |ui| {
                let origin = ui.cursor().top();
                let mut y = origin;
                for room in &server.groups {
                    let height = 44.0 + 28.0 * room.participants.len() as f32;
                    let card = Rect::from_min_size(pos2(area.left(), y), vec2(area.width(), height));
                    self.room_card(ui, view, server, room, card);
                    y += height + 12.0;
                }
                if server.is_owner {
                    let text = format!("+ {}", t().new_room);
                    if link(ui, pos2(area.left(), y), "new room", &text, SMALL, p.soft).clicked() {
                        self.open(Dialog::NewRoom(server.id));
                    }
                    y += 28.0;
                }
                let used = Rect::from_min_max(pos2(area.left(), origin), pos2(area.right(), y));
                ui.allocate_rect(used, Sense::hover());
            });
    }

    fn room_card(&mut self, ui: &mut Ui, view: &View, server: &ServerInfo, room: &GroupInfo, card: Rect) {
        let p = pal(ui.ctx());
        let name = room_name(server, room);
        let in_call = view.snapshot.current_group == Some(room.id);
        let viewed = self.page == Page::Rooms && self.selected == Some((server.id, Some(room.id)));
        let selected = viewed || (in_call && self.page == Page::Settings);
        let count = room.participants.len();
        let label = if in_call {
            t().you_are_here.clone()
        } else if count == 0 {
            format!("{} · {}", t().empty_room, t().enter)
        } else if selected {
            String::new()
        } else {
            format!("{count} · {}", t().enter)
        };

        let spoken = if label.is_empty() { name.to_owned() } else { format!("{name}, {label}") };
        let response = clickable(ui, card, ("room", room.id), &spoken);
        if selected {
            ui.painter().rect_filled(card, CornerRadius::same(14), p.paper);
        }
        highlight(ui, &response, card, 14, p.ink);

        let right = card.right() - 10.0;
        let mut taken = 0.0;
        if !label.is_empty() {
            taken = SMALL.paint_right(ui, right, card.top() + 12.0, &label, p.soft, 140.0).width();
        }
        // Whoever owns the group can delete a room: the button shows under the mouse.
        let mut delete = false;
        if server.is_owner {
            let zone = Rect::from_center_size(pos2(right - taken - 16.0, card.top() + 22.0), vec2(24.0, 24.0));
            let text = fill(&t().delete_named, &[("name", name)]);
            let button = clickable(ui, zone, ("delete room", room.id), &text);
            if ui.rect_contains_pointer(card) || button.has_focus() {
                highlight(ui, &button, zone, 8, p.ink);
                Icon::Close.paint(ui, zone.center(), 14.0, p.soft);
                delete = button.on_hover_text(&text).clicked();
                taken += 32.0;
            }
        }
        BODY.paint(ui, card.min + vec2(10.0, 10.0), name, p.ink, card.width() - taken - 28.0);

        let me = self.me();
        let mut people: Vec<&Participant> = room.participants.iter().collect();
        people.sort_by_key(|x| x.user != me);
        for (i, person) in people.iter().enumerate() {
            let y = card.top() + 42.0 + 28.0 * i as f32;
            let id = Id::unique(("in list", person.speaker));
            let voice = self.voice(view, person);
            shape::paint(ui, id, pos2(card.left() + 24.0, y + 10.0), shape::in_box(20.0), shape::of(&person.user), voice);
            let text = if person.user == me {
                fill(&t().you_mark, &[("name", &person.name)])
            } else {
                person.name.clone()
            };
            let end = SMALL.paint(ui, pos2(card.left() + 44.0, y), &text, p.ink, card.width() - 54.0).right();
            if person.sharing {
                let room = card.right() - end - 20.0;
                SMALL.paint(ui, pos2(end.round() + 10.0, y), &t().sharing_mark, p.soft, room);
            }
        }

        if delete {
            self.open(Dialog::DeleteRoom(server.id, room.id));
        } else if response.clicked() {
            // Only a row that says "Enter" opens the microphone.
            if !in_call && !label.is_empty() && view.status == Status::Online {
                self.enter(view, server.id, room.id);
            } else {
                self.open_room(server.id, room.id);
            }
        }
    }

    fn other_groups(&mut self, ui: &mut Ui, view: &View, area: Rect, others: &[&ServerInfo]) {
        let p = pal(ui.ctx());
        let mut child = ui.new_child(UiBuilder::new().id_salt("other groups").max_rect(area));
        child.set_clip_rect(area.expand2(vec2(8.0, 2.0)).intersect(ui.clip_rect()));
        ScrollArea::vertical()
            .auto_shrink(false)
            .scroll_source(ScrollSource::MOUSE_WHEEL | ScrollSource::SCROLL_BAR)
            .show(&mut child, |ui| {
                let origin = ui.cursor().top();
                for (i, server) in others.iter().enumerate() {
                    let y = origin + OTHER_ROW * i as f32;
                    let status = self.group_status(view, server);
                    let row = Rect::from_min_size(pos2(area.left(), y - 6.0), vec2(area.width(), OTHER_ROW));
                    let spoken = format!("{}, {status}", server.name);
                    let response = clickable(ui, row, ("group", server.id), &spoken);
                    highlight(ui, &response, row.expand2(vec2(6.0, 0.0)), 10, p.ink);
                    let used = SMALL.paint_right(ui, area.right(), y, &status, p.soft, 110.0).width();
                    SMALL.paint(ui, pos2(area.left(), y), &server.name, p.ink, area.width() - used - 12.0);
                    if response.clicked() {
                        self.open_group(server.id);
                    }
                }
                let size = vec2(area.width(), OTHER_ROW * others.len() as f32);
                ui.allocate_rect(Rect::from_min_size(pos2(area.left(), origin), size), Sense::hover());
            });
    }

    /// What is happening in a group, in a few words.
    pub(super) fn group_status(&self, view: &View, server: &ServerInfo) -> String {
        if current(view).is_some_and(|(s, _)| s.id == server.id) {
            return t().in_a_call.clone();
        }
        match server.groups.iter().map(|g| g.participants.len()).sum::<usize>() {
            0 => String::new(),
            1 => t().talking_one.clone(),
            n => fill(&t().talking_other, &[("count", &n.to_string())]),
        }
    }

    /// Your shape and name, which lead to the settings.
    fn me_row(&mut self, ui: &mut Ui, view: &View, rect: Rect) {
        let p = pal(ui.ctx());
        let row = Rect::from_min_size(
            pos2(rect.left() + MARGIN, rect.bottom() - 46.0),
            vec2(rect.width() - 2.0 * MARGIN, 30.0),
        );
        let response = clickable(ui, row, "you", &t().settings);
        highlight(ui, &response, row.expand2(vec2(6.0, 2.0)), 10, p.ink);
        let at = pos2(row.left() + 11.0, row.center().y + 4.0);
        let voice = Voice { closed: false, ..self.own_voice(view) };
        shape::paint(ui, Id::unique("me in the sidebar"), at, shape::in_box(22.0), shape::of(&self.me()), voice);
        let y = row.top() + 9.0;
        let used = SMALL.paint_right(ui, row.right(), y, &t().settings, p.soft, 100.0).width();
        let name = &self.profile.settings.name;
        SMALL.paint(ui, pos2(row.left() + 30.0, y), name, p.ink, row.width() - used - 42.0);
        if response.clicked() {
            self.open_page(Page::Settings);
        }
    }

    /// The call in a room that is not on screen: the way back, the microphone and the way out.
    fn call_bar(&mut self, ui: &mut Ui, rect: Rect, server: &ServerInfo, room: &GroupInfo) {
        let p = pal(ui.ctx());
        ui.painter().rect_filled(rect, CornerRadius::same(14), p.paper);
        let left = rect.left() + 12.0;
        let width = rect.width() - 24.0;
        let title = fill(&t().call_bar_title, &[("room", room_name(server, room))]);
        SMALL.paint(ui, pos2(left, rect.top() + 12.0), &title, p.ink, width);
        let problem = self.mic_problem().is_some();
        let closed = self.closed();
        let status = if closed { &t().call_bar_mic_off } else { &t().call_bar_mic_on };
        let status = fill(status, &[("group", &server.name)]);
        SMALL.paint(ui, pos2(left, rect.top() + 38.0), &status, p.soft, width);

        let y = rect.top() + 64.0;
        let back = link(ui, pos2(left, y), "back to the call", &t().go_to_call, SMALL, p.ink);
        let mic = match (problem, closed) {
            (true, _) => &t().no_microphone,
            (false, true) => &t().bar_mic_on,
            (false, false) => &t().bar_mic_off,
        };
        let toggle = link(ui, pos2(back.rect.right() + 14.0, y), "bar microphone", mic, SMALL, p.ink);
        if back.clicked() {
            self.open_room(server.id, room.id);
        }
        if toggle.clicked() {
            if problem {
                self.open_page(Page::Settings);
            } else {
                self.toggle_mute();
            }
        }
        if link(ui, pos2(left, rect.top() + 90.0), "leave from the bar", &t().leave_call, SMALL, p.ink).clicked() {
            self.leave();
        }
    }
}
