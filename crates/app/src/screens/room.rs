//! The room on screen: before entering, in the conversation, and the warnings that go with it.
//! Positions are those of the 960×640 design; taller windows center the content.

use super::{Dialog, Page, room_name};
use crate::{
    i18n::{fill, t},
    shape::{self, Voice},
    theme::*,
    ui::{App, Mode, current},
    widgets::*,
};
use eframe::egui::{
    Color32, CornerRadius, Id, Pos2, Rect, ScrollArea, Sense, Ui, UiBuilder, emath::easing, pos2, vec2,
};
use std::time::Instant;
use vozerio_client_core::{Status, View, audio::Problem};
use vozerio_protocol::{GroupInfo, Participant, ServerInfo};

/// How long a person takes to show up in the call.
const BIRTH: f64 = 0.25;
/// One more button in the footer of a narrow window.
const STACKED: f32 = 56.0;
const SMALLEST_SHAPE: f32 = 48.0;
/// Gap and name under a shape.
const UNDER: f32 = 30.0;
/// The line under the name that says the microphone is off.
const NOTE: f32 = 30.0;
const ROW_GAP: f32 = 22.0;
/// Width of each place, relative to the shape's box: wide and narrow windows.
const SPREAD: f32 = 138.0 / 110.0;
const NARROW_SPREAD: f32 = 136.0 / 96.0;

/// How the shapes are arranged in an area: the side of each and how many per row.
struct Grid {
    size: f32,
    cols: usize,
    spread: f32,
}

impl Grid {
    /// The biggest shape that fits; more rows only when they make a real difference.
    fn fit(count: usize, area: Rect, largest: f32, spread: f32) -> Self {
        let size_with = |cols: usize| {
            let rows = count.div_ceil(cols) as f32;
            let by_width = area.width() / (cols as f32 * spread - (spread - 1.0));
            let by_height = (area.height() - rows * UNDER - (rows - 1.0) * ROW_GAP - NOTE) / rows;
            largest.min(by_width).min(by_height)
        };
        let mut best = (count, size_with(count));
        for cols in (1..count).rev() {
            // Of the arrangements with the same number of rows, only the narrowest counts.
            if cols > 1 && count.div_ceil(cols - 1) == count.div_ceil(cols) {
                continue;
            }
            let size = size_with(cols);
            if size > best.1 * 1.1 {
                best = (cols, size);
            }
        }
        if best.1 >= SMALLEST_SHAPE {
            return Self { size: best.1.floor(), cols: best.0, spread };
        }
        // Too many people for the height: the smallest size, and the list scrolls.
        let cols = ((area.width() / SMALLEST_SHAPE + spread - 1.0) / spread) as usize;
        Self { size: SMALLEST_SHAPE, cols: cols.clamp(1, count.max(1)), spread }
    }

    fn height(&self, count: usize) -> f32 {
        let rows = count.div_ceil(self.cols) as f32;
        rows * (self.size + UNDER) + (rows - 1.0) * ROW_GAP
    }

    /// Center of the shape at position `i`, with the first row starting at `top`.
    fn center(&self, i: usize, count: usize, middle: f32, top: f32) -> Pos2 {
        let row = i / self.cols;
        // The last row, shorter, is centered.
        let in_row = (count - row * self.cols).min(self.cols);
        let x = middle + ((i % self.cols) as f32 - (in_row as f32 - 1.0) / 2.0) * self.size * self.spread;
        pos2(x, top + row as f32 * (self.size + UNDER + ROW_GAP) + self.size / 2.0)
    }
}

/// Where the content of a room goes.
#[derive(Clone, Copy)]
struct Spot {
    pane: Rect,
    narrow: bool,
    x: f32,
    /// What to add to a height of the design.
    y: f32,
    /// Widest a line may be.
    width: f32,
    /// What a warning takes at the top.
    below: f32,
}

impl App {
    pub fn room_view(&mut self, ui: &mut Ui, view: &View, pane: Rect) {
        let narrow = self.mode == Mode::Narrow;
        if narrow {
            let text = format!("← {}", t().rooms);
            let soft = pal(ui.ctx()).soft;
            if link(ui, pane.min + vec2(20.0, 50.0), "back to the rooms", &text, SMALL, soft).clicked() {
                self.in_room = false;
            }
        }
        let top = if narrow { 78.0 } else { 48.0 };
        let banner = self.banner(ui, view, pane, top);
        // The design shifts the content 22 down; a narrow window needs the banner's whole height.
        let shift = match (banner, narrow) {
            (false, _) => 0.0,
            (true, false) => 22.0,
            (true, true) => 80.0,
        };
        let at = Spot {
            pane,
            narrow,
            x: pane.center().x.round(),
            y: pane.top() + ((pane.height() - 640.0) / 2.0).round() + shift,
            width: pane.width() - 40.0,
            below: if !banner { 0.0 } else if narrow { 80.0 } else { 52.0 },
        };
        match self.room(view) {
            Some((server, room)) if view.snapshot.current_group == Some(room.id) => {
                self.in_the_call(ui, view, at, server, room);
            }
            Some((server, room)) if room.participants.is_empty() => self.empty_room(ui, view, at, server, room),
            Some((server, room)) => self.before_entering(ui, view, at, server, room),
            None => {
                // A group just opened picks its room on the next frame.
                match self.server(view) {
                    Some(server) if server.groups.is_empty() => self.no_rooms(ui, at, server),
                    _ => ui.ctx().request_repaint(),
                }
            }
        }
    }

    /// What is wrong, at `top` of the screen. Returns whether there was anything to say.
    pub(super) fn banner(&mut self, ui: &mut Ui, view: &View, pane: Rect, top: f32) -> bool {
        let narrow = self.mode == Mode::Narrow;
        let offline = view.status != Status::Online;
        let (text, action) = if offline {
            let seconds = match view.status {
                Status::Reconnecting { retry_at: Some(at) } => {
                    at.saturating_duration_since(Instant::now()).as_secs_f32().ceil() as u64
                }
                _ => 0,
            };
            let text = match seconds {
                0 => t().offline_now.clone(),
                1 => t().offline_one.clone(),
                n => fill(&t().offline_many, &[("seconds", &n.to_string())]),
            };
            (text, &t().try_now)
        } else {
            let text = match self.mic_problem() {
                Some(Problem::Missing) => &t().mic_missing_banner,
                Some(Problem::Failed) => &t().mic_failed_banner,
                None => return false,
            };
            (text.clone(), &t().choose_microphone)
        };

        let side = if narrow { 20.0 } else { 24.0 };
        let height = if narrow { 72.0 } else { 44.0 };
        let at = pos2(pane.left() + side, pane.top() + top);
        let rect = Rect::from_min_size(at, vec2(pane.width() - 2.0 * side, height));
        // The yellow stays in dark mode, and so does the dark text on it.
        ui.painter().rect_filled(rect, CornerRadius::same(12), VOICES[2]);
        let width = SMALL.width(ui, action);
        let action_at = if narrow {
            pos2(rect.left() + 16.0, rect.bottom() - 24.0)
        } else {
            pos2(rect.right() - 16.0 - width, rect.top() + 12.0)
        };
        let room = if narrow { rect.width() - 32.0 } else { rect.width() - width - 48.0 };
        let galley = SMALL.layout(ui, &text, LIGHT.ink, room, if narrow { 2 } else { 1 });
        let y = if narrow { 6.0 } else { 12.0 };
        ui.painter().galley(rect.min + vec2(16.0, y), galley, LIGHT.ink);
        if link(ui, action_at, "banner action", action, SMALL, LIGHT.ink).clicked() {
            if offline {
                self.client.retry_now();
            } else {
                self.open_page(Page::Settings);
            }
        }
        true
    }

    fn in_the_call(&mut self, ui: &mut Ui, view: &View, at: Spot, server: &ServerInfo, room: &GroupInfo) {
        if self.screen.watched.is_some() {
            self.watched_view(ui, view, at.pane, at.narrow, at.below);
            return self.call_footer(ui, view, at.pane, false);
        }
        let p = pal(ui.ctx());
        let alone = room.participants.iter().all(|x| x.speaker == view.speaker);
        let notice = self.notice_height(view, at.narrow);
        // The design moves everything up to make room for what it says about a screen.
        let up = if notice.is_some() && !at.narrow && !alone { 45.0 } else { 0.0 };
        let share = self.share_label(view).filter(|_| !alone || notice.is_some());
        let title = if at.narrow { 81.0 } else { 147.0 } - up;
        TITLE.paint_centered(ui, at.x, at.y + title, room_name(server, room), p.ink, at.width);
        let subtitle = at.y + title + if alone { 49.0 } else { 54.0 };
        let text = if alone { &t().solo_text } else { &t().in_call_text };
        let below = BODY.paint_block(ui, at.x, subtitle, text, p.soft, at.width).bottom();

        let mut people: Vec<&Participant> = room.participants.iter().collect();
        people.sort_by_key(|x| x.speaker != view.speaker);
        if alone {
            let center = pos2(at.x, at.y + 289.0);
            if let Some(me) = people.first() {
                let grid = Grid { size: if at.narrow { 96.0 } else { 110.0 }, cols: 1, spread: SPREAD };
                self.person(ui, view, me, center, &grid);
            }
            let invite = Rect::from_min_size(pos2(at.x - 130.0, at.y + 404.0), vec2(260.0, BUTTON));
            if notice.is_some() {
                self.screen_notice(ui, view, at.x, invite.top(), at.width);
            } else if button_as(ui, invite, "invite from the room", &t().invite_friends, Kind::Light).clicked() {
                self.open(Dialog::Invite { server: server.id, first: false });
            }
        } else {
            let top = below + 16.0;
            let half = at.pane.width() / 2.0 - if at.narrow { 20.0 } else { 40.0 };
            let foot = match (at.narrow, share) {
                (false, _) => 119.0,
                (true, None) => 160.0,
                (true, Some(_)) => 160.0 + STACKED,
            };
            let bottom = at.pane.bottom() - foot;
            // Below the names there may still be a line about the microphone.
            let gap = if at.narrow { 52.0 } else { 28.0 };
            let end = notice.map_or(bottom, |height| bottom - height - gap);
            let area = Rect::from_min_max(pos2(at.x - half, top), pos2(at.x + half, end));
            // The design puts everyone a little above the middle of the window.
            let middle = at.y + 323.0 - up;
            let used = self.people(ui, view, &people, area, Some(middle));
            if let Some(height) = notice {
                // Right under them, as in the design, unless they need the whole place.
                let under = (middle + used / 2.0 + 14.0).max(at.y + 402.0).min(bottom - height - 12.0);
                self.screen_notice(ui, view, at.x, if at.narrow { bottom - height - 12.0 } else { under }, at.width);
            }
        }
        self.call_footer(ui, view, at.pane, share.is_some());
    }

    /// Others are talking and you are only looking.
    fn before_entering(&mut self, ui: &mut Ui, view: &View, at: Spot, server: &ServerInfo, room: &GroupInfo) {
        let p = pal(ui.ctx());
        TITLE.paint_centered(ui, at.x, at.y + 112.0, room_name(server, room), p.ink, at.width);
        let name = |i: usize| room.participants[i].name.as_str();
        let talking = match room.participants.len() {
            1 => fill(&t().one_talking, &[("name", name(0))]),
            2 => fill(&t().two_talking, &[("first", name(0)), ("second", name(1))]),
            n => {
                let rest = (n - 2).to_string();
                fill(&t().many_talking, &[("first", name(0)), ("second", name(1)), ("count", &rest)])
            }
        };
        let below = BODY.paint_block(ui, at.x, at.y + 166.0, &talking, p.soft, at.width).bottom();

        let top = below.max(at.y + 190.0) + 28.0;
        let half = at.pane.width() / 2.0 - if at.narrow { 20.0 } else { 40.0 };
        let height = (at.pane.bottom() - 196.0 - top).max(SMALLEST_SHAPE + UNDER + NOTE);
        let area = Rect::from_min_size(pos2(at.x - half, top), vec2(2.0 * half, height));
        let people: Vec<&Participant> = room.participants.iter().collect();
        let used = self.people(ui, view, &people, area, None);

        let button = at.button(top + used + 28.0, 300.0);
        if self.enter_button(ui, view, button) {
            self.enter(view, server.id, room.id);
        }
        let note = self.enter_note(view, server);
        SMALL.paint_block(ui, at.x, button.bottom() + 16.0, &note, p.soft, at.width);
    }

    fn empty_room(&mut self, ui: &mut Ui, view: &View, at: Spot, server: &ServerInfo, room: &GroupInfo) {
        let p = pal(ui.ctx());
        let hollow = Voice { closed: true, ..Default::default() };
        let center = pos2(at.x, at.y + 167.0);
        shape::paint(ui, Id::unique("me outside"), center, shape::in_box(96.0), shape::of(&self.me()), hollow);
        BODY.paint_centered(ui, at.x, at.y + 221.0, &self.profile.settings.name, p.soft, at.width);
        let title = TITLE.paint_block(ui, at.x, at.y + 273.0, &t().not_in_title, p.ink, at.width);
        let text = BODY.paint_block(ui, at.x, title.bottom() + 16.0, &t().not_in_text, p.soft, at.width);
        let enter = at.button(text.bottom() + 16.0, 300.0);
        if self.enter_button(ui, view, enter) {
            self.enter(view, server.id, room.id);
        }
        let invite = at.button(enter.bottom() + 16.0, 300.0);
        if button_as(ui, invite, "invite from the room", &t().invite_friends, Kind::Light).clicked() {
            self.open(Dialog::Invite { server: server.id, first: false });
        }
        if current(view).is_some() {
            let note = self.enter_note(view, server);
            SMALL.paint_block(ui, at.x, invite.bottom() + 16.0, &note, p.soft, at.width);
        }
    }

    fn no_rooms(&mut self, ui: &mut Ui, at: Spot, server: &ServerInfo) {
        let p = pal(ui.ctx());
        let title = TITLE.paint_block(ui, at.x, at.y + 231.0, &t().no_rooms_title, p.ink, at.width);
        let text = if server.is_owner { &t().no_rooms_owner } else { &t().no_rooms_member };
        let text = BODY.paint_block(ui, at.x, title.bottom() + 16.0, text, p.soft, at.width);
        if server.is_owner {
            let button = at.button(text.bottom() + 16.0, 300.0);
            if button_in(ui, button, &t().new_room, Kind::Full).clicked() {
                self.open(Dialog::NewRoom(server.id));
            }
        }
    }

    /// "Join the conversation", dimmed while there is no connection. Returns whether it was clicked.
    fn enter_button(&self, ui: &mut Ui, view: &View, rect: Rect) -> bool {
        ui.scope(|ui| {
            if view.status != Status::Online {
                ui.disable();
                ui.multiply_opacity(0.8);
            }
            button_in(ui, rect, &t().enter_call, Kind::Full).clicked()
        })
        .inner
    }

    /// What entering will do, said before the click.
    fn enter_note(&self, view: &View, server: &ServerInfo) -> String {
        match current(view) {
            Some((other, room)) => {
                let from = if other.id == server.id { room_name(other, room) } else { other.name.as_str() };
                fill(&t().switch_note, &[("group", from)])
            }
            None => t().mic_only_on_join.clone(),
        }
    }

    /// Draws everyone in `area`, around `middle` or from its top. Returns the height used.
    fn people(&mut self, ui: &mut Ui, view: &View, people: &[&Participant], area: Rect, middle: Option<f32>) -> f32 {
        let (largest, spread) = match self.mode {
            Mode::Narrow => (96.0, NARROW_SPREAD),
            Mode::Middle => (110.0, SPREAD),
            Mode::Wide => (140.0, SPREAD),
        };
        let count = people.len();
        let grid = Grid::fit(count, area, largest, spread);
        let height = grid.height(count);
        let x = area.center().x.round();
        if height <= area.height() + 1.0 {
            let top = match middle {
                Some(middle) => (middle - height / 2.0).min(area.bottom() - height).max(area.top()).round(),
                None => area.top(),
            };
            for (i, person) in people.iter().enumerate() {
                self.person(ui, view, person, grid.center(i, count, x, top), &grid);
            }
            return height;
        }
        let mut child = ui.new_child(UiBuilder::new().id_salt("people").max_rect(area));
        child.set_clip_rect(area.expand(8.0).intersect(ui.clip_rect()));
        ScrollArea::vertical().auto_shrink(false).show(&mut child, |ui| {
            let top = ui.cursor().top() + 8.0;
            for (i, person) in people.iter().enumerate() {
                self.person(ui, view, person, grid.center(i, count, x, top), &grid);
            }
            let used = Rect::from_min_size(pos2(area.left(), top), vec2(area.width(), height + NOTE));
            ui.allocate_rect(used, Sense::hover());
        });
        area.height()
    }

    /// Someone's shape and name; when the room changes, everyone slides to the new place.
    fn person(&mut self, ui: &mut Ui, view: &View, person: &Participant, at: Pos2, grid: &Grid) {
        let p = pal(ui.ctx());
        let ctx = ui.ctx().clone();
        let id = Id::unique(("in room", person.speaker));
        // Following a window being resized, the shapes would trail behind it.
        let slide = if self.resized { 0.0 } else { 0.2 };
        let x = ctx.animate_value_with_time(id.with("x"), at.x, slide);
        let size = ctx.animate_value_with_time(id.with("side"), grid.size, slide);
        let now = ui.input(|i| i.time);
        let born = *self.born.entry(person.speaker).or_insert(now);
        let mut grown = ((now - born) / BIRTH).clamp(0.0, 1.0) as f32;
        if cfg!(feature = "demo") {
            grown = 1.0;
        } else if grown < 1.0 {
            ctx.request_repaint();
        }
        let pop = 0.6 + 0.4 * easing::back_out(grown);
        let voice = self.voice(view, person);
        shape::paint(ui, id, pos2(x, at.y), shape::in_box(size) * pop, shape::of(&person.user), voice);

        let mine = view.snapshot.current_group.is_some() && person.speaker == view.speaker;
        let name = if mine { &t().you } else { &person.name };
        let note = if mine && self.mic_problem().is_some() {
            Some(&t().no_mic_note)
        } else if person.muted || (mine && self.closed()) {
            Some(&t().mic_off_note)
        } else {
            None
        };
        let style = if grid.size >= 80.0 { BODY } else { SMALL };
        let color = if person.muted && !mine { p.soft } else { p.ink };
        let y = at.y + grid.size / 2.0 + 6.0;
        let width = grid.size * grid.spread - 4.0;
        style.paint_centered(ui, x, y, name, color.gamma_multiply(grown), width);
        if let Some(note) = note {
            SMALL.paint_centered(ui, x, y + NOTE, note, p.soft.gamma_multiply(grown), width);
        }
    }

    /// Your microphone and the way out.
    pub(super) fn call_footer(&mut self, ui: &mut Ui, view: &View, pane: Rect, share: bool) {
        let p = pal(ui.ctx());
        let (x, width) = (pane.center().x.round(), pane.width() - 40.0);
        let output = self.client.audio.output_problem().filter(|_| !cfg!(feature = "demo"));
        let leave_width = button_width(ui, &t().leave_call);
        let share = self.share_label(view).filter(|_| share);
        // The two texts take turns in the same place.
        let share_width = button_width(ui, &t().share_screen).max(button_width(ui, &t().stop_showing)).max(176.0);
        let extra = if share.is_some() { share_width + 12.0 } else { 0.0 };
        let (pill, leave) = if self.mode == Mode::Narrow {
            let pill = Rect::from_min_size(pos2(x - 120.0, pane.bottom() - 144.0 - if share.is_some() { STACKED } else { 0.0 }), vec2(240.0, 68.0));
            let leave = Rect::from_min_size(pos2(pane.left() + 20.0, pane.bottom() - 64.0), vec2(width, BUTTON));
            (pill, leave)
        } else {
            let left = (x - (240.0 + 12.0 + extra + leave_width) / 2.0).round();
            let pill = Rect::from_min_size(pos2(left, pane.bottom() - 103.0), vec2(240.0, 68.0));
            let leave = Rect::from_min_size(pos2(pill.right() + 12.0 + extra, pill.top() + 12.0), vec2(leave_width, BUTTON));
            (pill, leave)
        };
        if let Some(problem) = output {
            let text = match problem {
                Problem::Missing => &t().no_output,
                Problem::Failed => &t().output_failed,
            };
            SMALL.paint_centered(ui, x, pill.top() - 24.0, text, p.soft, width);
        }
        self.mic_pill(ui, view, pill);
        if let Some(text) = share {
            let rect = if self.mode == Mode::Narrow {
                leave.translate(vec2(0.0, -STACKED))
            } else {
                Rect::from_min_size(pos2(pill.right() + 12.0, leave.top()), vec2(share_width, BUTTON))
            };
            if button_as(ui, rect, "share screen", text, Kind::Light).clicked() {
                self.share_clicked(ui.ctx(), view);
            }
        }
        if button_in(ui, leave, &t().leave_call, Kind::Light).clicked() {
            self.leave();
        }
    }

    /// The microphone button, with your own shape inside.
    pub(super) fn mic_pill(&mut self, ui: &mut Ui, view: &View, rect: Rect) {
        let p = pal(ui.ctx());
        let problem = self.mic_problem();
        let label = match problem {
            Some(Problem::Missing) => &t().no_microphone,
            Some(Problem::Failed) => &t().microphone_failed,
            None if self.closed() => &t().mic_turn_on,
            None => &t().mic_turn_off,
        };
        let response = clickable(ui, rect, "microphone", label);
        let response = response.on_hover_text(match problem {
            Some(_) => &t().only_listening,
            None => &t().press_m,
        });
        ui.painter().rect_filled(rect, CornerRadius::same(34), p.ground);
        highlight(ui, &response, rect, 34, p.ink);
        let content = 40.0 + 14.0 + BODY.width(ui, label);
        let left = (rect.left() + (rect.width() - content) / 2.0 - 5.0).round();
        let at = pos2(left + 20.0, rect.center().y);
        shape::paint(ui, Id::unique("me on the microphone"), at, 40.0, shape::of(&self.me()), self.own_voice(view));
        let y = rect.center().y - BODY.line_height() / 2.0;
        BODY.paint(ui, pos2(left + 54.0, y), label, p.ink, rect.width());
        if response.clicked() {
            match problem {
                Some(_) if view.snapshot.current_group.is_some() => self.open_page(Page::Settings),
                Some(_) => {}
                None => self.toggle_mute(),
            }
        }
    }

    /// The round microphone of the mini window.
    pub(super) fn small_mic(&mut self, ui: &mut Ui, view: &View, center: Pos2, fill: Color32) {
        let p = pal(ui.ctx());
        let rect = Rect::from_center_size(center, vec2(44.0, 44.0));
        let label = if self.closed() { &t().turn_microphone_on } else { &t().turn_microphone_off };
        let response = clickable(ui, rect, "small microphone", label).on_hover_text(label);
        ui.painter().circle_filled(center, 22.0, fill);
        highlight(ui, &response, rect, 22, p.ink);
        let voice = self.own_voice(view);
        shape::paint(ui, Id::unique("me on the small microphone"), center, 26.0, shape::of(&self.me()), voice);
        if response.clicked() && self.mic_problem().is_none() {
            self.toggle_mute();
        }
    }
}

impl Spot {
    /// A button in the middle, as wide as the design's or as the window allows.
    fn button(&self, top: f32, width: f32) -> Rect {
        let width = width.min(self.width);
        Rect::from_min_size(pos2(self.x - width / 2.0, top), vec2(width, BUTTON))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(width: f32, height: f32) -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), vec2(width, height))
    }

    #[test]
    fn four_people_as_designed() {
        let grid = Grid::fit(4, area(616.0, 270.0), 110.0, SPREAD);
        assert_eq!((grid.size, grid.cols), (110.0, 4));
        // In a narrow window, two rows of two.
        let grid = Grid::fit(4, area(360.0, 305.0), 96.0, NARROW_SPREAD);
        assert_eq!((grid.size, grid.cols), (96.0, 2));
    }

    #[test]
    fn a_crowd_still_fits_the_width() {
        for count in [4, 9, 25, 80, 300] {
            let grid = Grid::fit(count, area(360.0, 300.0), 96.0, NARROW_SPREAD);
            let width = grid.size * (grid.cols as f32 * grid.spread - (grid.spread - 1.0));
            assert!(grid.size >= SMALLEST_SHAPE && width <= 361.0, "{count}");
        }
    }
}
