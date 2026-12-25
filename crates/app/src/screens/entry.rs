//! Before the call: the name, and what can happen on the way to the server.

use super::forms::{Big, big_field};
use crate::{
    i18n::{self, fill, t},
    shape::{self, Voice},
    theme::*,
    ui::{App, Layout, current},
    widgets::*,
};
use eframe::egui::{Align, Id, Rect, Ui, pos2, vec2};
use std::time::Instant;
use vozerio_client_core::{Status, View};
use vozerio_protocol::MAX_NAME_CHARS;

/// Centered title, on two lines in a narrow window. Returns how far it pushes the rest.
fn heading(ui: &Ui, x: f32, y: f32, text: &str, width: f32) -> f32 {
    let block = TITLE.paint_block(ui, x, y, text, pal(ui.ctx()).ink, width - 32.0);
    block.height() - TITLE.line_height()
}

/// Middle of the window and how far down the design, made 640 tall, goes in it.
fn centered(layout: Layout) -> (f32, f32, f32) {
    let pane = layout.pane;
    let shift = ((pane.height() - DESIGN.y) / 2.0).max(-24.0);
    (pane.center().x.round(), pane.top() + shift, (pane.width() - 40.0).min(480.0))
}

impl App {
    pub fn welcome(&mut self, ui: &mut Ui, layout: Layout) {
        let p = pal(ui.ctx());
        let (x, top, width) = centered(layout);
        let me = shape::of(&self.me());
        shape::paint(ui, Id::unique("me on arrival"), pos2(x, top + 225.0), 132.0, me, Voice::default());
        BODY.paint_centered(ui, x, top + 327.0, &t().what_to_call_you, p.soft, width);

        let field = Rect::from_min_size(pos2(x - width / 2.0, top + 355.0), vec2(width, TITLE.line_height()));
        // The cursor starts on the name and goes back to it if nothing else has it.
        let focus = self.opened || ui.memory(|m| m.focused().is_none());
        let spec = FieldSpec {
            id: "name on arrival",
            label: &t().what_to_call_you,
            hint: &t().your_name,
            limit: MAX_NAME_CHARS,
            focus,
            align: Align::Center,
        };
        let entered = edit(ui, field, &mut self.name, TITLE, &spec);
        let start = Rect::from_min_size(pos2(x - 55.0, top + 417.0), vec2(110.0, BUTTON));
        if (button_in(ui, start, &t().start, Kind::Full).clicked() || entered)
            && self.save_name()
            && self.profile.settings.known_servers.len() == 1
        {
            // Whoever cleared the name but already knows a server does not have to type the address again.
            self.connect();
        }

        let id = self.id_text();
        let text = fill(&t().your_id, &[("id", &id)]);
        let y = layout.pane.bottom() - 52.0;
        let zone = Rect::from_center_size(pos2(x, y + 10.0), vec2(SMALL.width(ui, &text) + 24.0, 32.0));
        let response = clickable(ui, zone, "my ID", &t().copy_my_id).on_hover_text(&t().click_to_copy);
        highlight(ui, &response, zone, 10, p.ink);
        SMALL.paint_centered(ui, x, y, &text, p.soft, layout.pane.width());
        if response.clicked() {
            ui.ctx().copy_text(id);
            self.toast(t().id_copied.clone());
        }
    }

    pub fn address_screen(&mut self, ui: &mut Ui, layout: Layout, status: &Status) {
        let p = pal(ui.ctx());
        let (x, top, width) = centered(layout);
        let connecting = *status == Status::Connecting;
        let me = shape::of(&self.me());
        // The echoes going out show that it is calling the server.
        let voice = Voice { speaking: connecting, ..Default::default() };
        shape::paint(ui, Id::unique("me calling"), pos2(x, top + 176.0), 96.0, me, voice);
        let top = top + heading(ui, x, top + 260.0, &t().where_do_you_meet, layout.pane.width());
        let block = BODY.paint_block(ui, x, top + 310.0, &t().type_the_address, p.soft, width);

        // In a narrow window the text takes more lines and pushes the field down.
        let field_top = (top + 384.0).max(block.bottom() + 24.0);
        let field = Rect::from_min_size(pos2(x - width / 2.0, field_top), vec2(width, 60.0));
        let big = Big {
            id: "address",
            label: &t().server_address,
            hint: &t().address_example,
            limit: 200,
            focus: self.opened,
            action: if connecting { &t().cancel } else { &t().connect },
            kind: if connecting { Kind::Paper } else { Kind::Full },
        };
        let pressed = big_field(ui, field, &mut self.address, &big);
        if connecting {
            if pressed {
                self.client.disconnect();
            }
            return;
        }
        if pressed {
            self.address = self.address.trim().to_owned();
            if self.address.is_empty() {
                self.toast(t().address_missing.clone());
            } else {
                self.profile.settings.server = self.address.clone();
                self.save();
                self.connect();
            }
        }
        if let Status::Failed(reason) = status {
            let text = i18n::failure(reason);
            SMALL.paint_block(ui, x, field.bottom() + 12.0, &text, VOICES[1], width);
        }
    }

    pub fn server_changed(&mut self, ui: &mut Ui, layout: Layout, view: &View) {
        let Status::ServerChanged { known, seen } = &view.status else { return };
        let p = pal(ui.ctx());
        let (x, top, width) = centered(layout);
        for (print, label, dx) in [(known, &t().last_time, -80.0), (seen, &t().now, 80.0)] {
            let at = pos2(x + dx, top + 160.0);
            let id = Id::unique(("print", dx < 0.0));
            shape::paint(ui, id, at, 80.0, print_shape(print), Voice::default());
            SMALL.paint_centered(ui, at.x, at.y + 52.0, label, p.soft, 150.0);
        }
        let top = top + heading(ui, x, top + 260.0, &t().not_same_server, layout.pane.width());
        let text = fill(&t().server_changed_text, &[("address", &self.address)]);
        let block = BODY.paint_block(ui, x, top + 310.0, &text, p.soft, width);

        let (a, b) = (button_width(ui, &t().do_not_connect), button_width(ui, &t().trust_this_one));
        let left = x - (a + 12.0 + b) / 2.0;
        let row = block.bottom() + 28.0;
        if button(ui, pos2(left, row), &t().do_not_connect, Kind::Full).clicked() {
            self.client.disconnect();
        }
        if button(ui, pos2(left + a + 12.0, row), &t().trust_this_one, Kind::Light).clicked() {
            self.profile.settings.known_servers.insert(self.address.clone(), seen.clone());
            self.save();
            self.connect();
        }
    }

    pub fn reconnecting(&mut self, ui: &mut Ui, layout: Layout, view: &View) {
        let Status::Reconnecting { retry_at } = view.status else { return };
        let p = pal(ui.ctx());
        let (x, top, width) = centered(layout);
        let me = shape::of(&self.me());
        let voice = Voice { closed: true, ..Default::default() };
        shape::paint(ui, Id::unique("me offline"), pos2(x, top + 176.0), 124.0, me, voice);
        let top = top + heading(ui, x, top + 260.0, &t().getting_back, layout.pane.width());
        let left = retry_at.map(|t| t.saturating_duration_since(Instant::now()).as_secs_f32().ceil() as u32);
        let text = match left {
            None | Some(0) => t().dropped_now.clone(),
            Some(1) => t().dropped_one.clone(),
            Some(n) => fill(&t().dropped_many, &[("seconds", &n.to_string())]),
        };
        BODY.paint_block(ui, x, top + 310.0, &text, p.soft, width);
        if let Some((server, group)) = current(view) {
            let text = fill(&t().voice_not_going, &[("group", &group.name), ("server", &server.name)]);
            SMALL.paint_block(ui, x, top + 344.0, &text, p.soft, width);
        }

        let (a, b) = (button_width(ui, &t().try_now), button_width(ui, &t().change_address));
        let start = x - (a + 12.0 + b) / 2.0;
        let row = top + 408.0;
        let waiting = left.is_some_and(|n| n > 0);
        let retry = ui.add_enabled_ui(waiting, |ui| button(ui, pos2(start, row), &t().try_now, Kind::Full)).inner;
        if retry.clicked() {
            self.client.retry_now();
        }
        if button(ui, pos2(start + a + 12.0, row), &t().change_address, Kind::Light).clicked() {
            self.client.disconnect();
        }
    }
}

/// A server fingerprint becomes a shape, easier to compare than the code.
fn print_shape(print: &str) -> usize {
    #[cfg(feature = "demo")]
    if let Ok(n) = print.parse::<u8>() {
        let mut id = [0; 32];
        id[0] = n;
        return shape::of(&id);
    }
    shape::of(print.as_bytes())
}
