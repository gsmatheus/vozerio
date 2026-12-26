//! Before being in a group, one question per screen: the name, how to start, and then the invite or
//! the group's name. Also what can happen on the way to the server.

use super::{dialogs::choice_card, settings::update_status};
use crate::{
    i18n::{self, fill, t},
    shape::{self, Voice},
    theme::*,
    ui::App,
    widgets::*,
};
use eframe::egui::{Align, CornerRadius, Id, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use std::time::Instant;
use vozerio_client_core::{Failure, Status, View, profile::DEFAULT_SERVER};

/// Where someone without a group is.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Step {
    #[default]
    Choose,
    Join,
    Create,
}

/// Width of the fields and buttons of the design.
const COLUMN: f32 = 360.0;

/// The middle of the window, and how far down the design goes in a taller one.
#[derive(Clone, Copy)]
struct Page {
    full: Rect,
    x: f32,
    y: f32,
    width: f32,
    text_width: f32,
}

impl Page {
    fn new(full: Rect) -> Self {
        Self {
            full,
            x: full.center().x.round(),
            y: full.top() + ((full.height() - DESIGN.y) / 2.0).round(),
            width: COLUMN.min(full.width() - 40.0),
            text_width: full.width() - 40.0,
        }
    }

    fn column(&self, top: f32, height: f32) -> Rect {
        Rect::from_min_size(pos2(self.x - self.width / 2.0, top), vec2(self.width, height))
    }

    /// Title and the line under it. Returns how far a second line pushes the rest.
    fn heading(&self, ui: &Ui, top: f32, title: &str, text: &str) -> f32 {
        let p = pal(ui.ctx());
        let title = TITLE.paint_block(ui, self.x, self.y + top, title, p.ink, self.text_width);
        let under = title.bottom() + 20.0;
        let text = BODY.paint_block(ui, self.x, under, text, p.soft, self.text_width.min(520.0));
        (title.height() - TITLE.line_height()) + (text.height() - BODY.line_height()).max(0.0)
    }

    /// A centered line of text that can be clicked.
    fn link(&self, ui: &Ui, top: f32, id: &str, text: &str) -> bool {
        let soft = pal(ui.ctx()).soft;
        let width = SMALL.width(ui, text);
        link(ui, pos2((self.x - width / 2.0).round(), top), id, text, SMALL, soft).clicked()
    }

    fn back_link(&self, ui: &Ui, top: f32) -> bool {
        self.link(ui, top, "back", &format!("← {}", t().back))
    }

    fn step_of(&self, ui: &Ui, step: u8) {
        let text = fill(&t().step_of, &[("step", &step.to_string()), ("total", "2")]);
        let y = self.full.bottom() - 52.0;
        SMALL.paint_centered(ui, self.x, y, &text, pal(ui.ctx()).soft, self.text_width);
    }
}

impl App {
    pub fn name_step(&mut self, ui: &mut Ui, full: Rect, view: &View) {
        let page = Page::new(full);
        let p = pal(ui.ctx());
        let me = shape::of(&self.me());
        let at = pos2(page.x, page.y + 181.0);
        shape::paint(ui, Id::unique("me on arrival"), at, shape::in_box(120.0), me, Voice::default());
        let y = page.heading(ui, 261.0, &t().name_title, &t().name_text);
        let label = page.column(page.y + 363.0 + y, SMALL.line_height());
        SMALL.paint(ui, label.min, &t().your_name, p.soft, page.width);
        let field = page.column(page.y + 391.0 + y, 60.0);
        let focus = self.wants_focus(ui);
        let entered = self.name_field(ui, field, focus);
        let next = page.column(page.y + 471.0 + y, BUTTON);
        if (button_in(ui, next, &t().continue_button, Kind::Full).clicked() || entered)
            && self.save_name()
            && !self.address_open
        {
            // Back from the next step there is already a connection: only the name changes.
            if view.status == Status::Online {
                self.client.send(vozerio_protocol::ClientMsg::SetName(self.name.clone()));
            } else {
                self.connect();
            }
        }
        page.step_of(ui, 1);
    }

    pub fn start_step(&mut self, ui: &mut Ui, full: Rect, view: &View, step: Step) {
        let page = Page::new(full);
        match step {
            Step::Choose => self.choose_step(ui, page),
            Step::Join => self.join_step(ui, page, view),
            Step::Create => self.create_step(ui, page, view),
        }
    }

    fn choose_step(&mut self, ui: &mut Ui, page: Page) {
        let p = pal(ui.ctx());
        let name = self.profile.settings.name.clone();
        let title = fill(&t().choose_title, &[("name", &name)]);
        let narrow = page.full.width() < 660.0;
        let top = page.y + if narrow { 80.0 } else { 169.0 };
        let title = TITLE.paint_block(ui, page.x, top, &title, p.ink, page.text_width);
        let top = title.bottom() + 20.0;
        let choices = [
            (&t().have_invite, &t().have_invite_text, 2, Step::Join),
            (&t().want_group, &t().want_group_text, 4, Step::Create),
        ];
        let mut bottom = top;
        for (i, (title, text, shape, step)) in choices.into_iter().enumerate() {
            let rect = if narrow {
                page.column(top + 162.0 * i as f32, 150.0)
            } else {
                Rect::from_min_size(pos2(page.x - 310.0 + 320.0 * i as f32, top), vec2(300.0, 200.0))
            };
            bottom = rect.bottom();
            if choice_card(ui, rect, title, text, shape) {
                self.step = step;
            }
        }
        if page.back_link(ui, bottom + 20.0) {
            // The name is asked again, with what was typed still there.
            self.name = std::mem::take(&mut self.profile.settings.name);
        }
        page.step_of(ui, 2);
    }

    fn join_step(&mut self, ui: &mut Ui, page: Page, view: &View) {
        let p = pal(ui.ctx());
        let error = self.invite_error.clone();
        let (top, text) = match error {
            Some(_) => (145.0, &t().join_again_text),
            None => (171.0, &t().join_text),
        };
        let y = page.y + page.heading(ui, top, &t().join_title, text);
        let label = page.column(y + top + 102.0, SMALL.line_height());
        SMALL.paint(ui, label.min, &t().code_label, p.soft, page.width);
        let field = page.column(y + top + 130.0, if error.is_some() { 64.0 } else { 60.0 });
        let focus = self.wants_focus(ui);
        let entered = self.invite_field(ui, field, focus);
        let mut next = field.bottom() + 20.0;
        if let Some(error) = &error {
            let stroke = Stroke::new(2.0, VOICES[1]);
            ui.painter().rect_stroke(field, CornerRadius::same(12), stroke, StrokeKind::Inside);
            let text = SMALL.layout(ui, error, VOICES[1], page.width, 3);
            let height = text.size().y;
            ui.painter().galley(pos2(field.left(), field.bottom() + 8.0), text, VOICES[1]);
            next += height + 20.0;
        }
        if self.waiting_button(ui, page.column(next, BUTTON), &t().join_button) || entered {
            self.join_server(view);
        }
        if page.back_link(ui, next + 64.0) {
            self.step = Step::Choose;
            self.invite_error = None;
        }
        page.step_of(ui, 2);
    }

    fn create_step(&mut self, ui: &mut Ui, page: Page, view: &View) {
        let p = pal(ui.ctx());
        let y = page.y + page.heading(ui, 172.0, &t().create_title, &t().create_text);
        let label = page.column(y + 273.0, SMALL.line_height());
        SMALL.paint(ui, label.min, &t().group_name_label, p.soft, page.width);
        let field = page.column(y + 301.0, 60.0);
        let focus = self.wants_focus(ui);
        let entered = self.group_field(ui, field, focus);
        if self.waiting_button(ui, page.column(y + 381.0, BUTTON), &t().create_group) || entered {
            self.create_server(view);
        }
        if page.back_link(ui, y + 445.0) {
            self.step = Step::Choose;
        }
        page.step_of(ui, 2);
    }

    /// The button that sends a request, dimmed until the answer comes.
    fn waiting_button(&self, ui: &mut Ui, rect: Rect, text: &str) -> bool {
        let waiting = self.waiting();
        ui.scope(|ui| {
            if waiting {
                ui.disable();
            }
            let text = if waiting { &t().connecting_wait } else { text };
            button_in(ui, rect, text, Kind::Full).clicked()
        })
        .inner
    }

    pub fn address_step(&mut self, ui: &mut Ui, full: Rect, view: &View) {
        let page = Page::new(full);
        let p = pal(ui.ctx());
        let failed = match &view.status {
            Status::Failed(reason) => Some(i18n::failure(reason)),
            _ => None,
        };
        let title = if failed.is_some() { &t().trouble_title } else { &t().where_do_you_meet };
        let text = failed.as_deref().unwrap_or(&t().type_the_address);
        let y = page.y + page.heading(ui, 171.0, title, text);
        let label = page.column(y + 273.0, SMALL.line_height());
        SMALL.paint(ui, label.min, &t().server_address, p.soft, page.width);
        let spec = FieldSpec {
            id: "address",
            label: &t().server_address,
            hint: &t().address_example,
            limit: 200,
            focus: self.wants_focus(ui),
            align: Align::Min,
        };
        let entered = super::dialogs::text_box(ui, page.column(y + 301.0, 60.0), &mut self.address, &spec);
        if button_in(ui, page.column(y + 381.0, BUTTON), &t().connect, Kind::Full).clicked() || entered {
            self.use_address();
        }

        let mut next = y + 445.0;
        // Refused for being out of date: the way to update has to be here, the settings are out of reach.
        if matches!(view.status, Status::Failed(Failure::VersionMismatch)) && self.updater.is_some() {
            if page.link(ui, next, "check for updates", &t().check_updates)
                && let Some(updater) = &mut self.updater
            {
                updater.check();
            }
            next += 32.0;
            let status = self.updater.as_ref().map(|u| update_status(u.progress())).unwrap_or_default();
            SMALL.paint_centered(ui, page.x, next, &status, p.soft, page.width);
            next += 32.0;
        }
        if let Some(default) = DEFAULT_SERVER.filter(|d| *d != self.address.trim()) {
            if page.link(ui, next, "default server", &t().default_server) {
                self.address = default.into();
                self.use_address();
            }
            next += 32.0;
        }
        // Whoever came from the settings can go back to the server they had.
        let saved = self.profile.settings.server.clone();
        if self.address_open && self.profile.settings.known_servers.contains_key(&saved) && page.back_link(ui, next) {
            self.address = saved;
            self.address_open = false;
            self.connect();
        }
    }

    pub fn changed_step(&mut self, ui: &mut Ui, full: Rect, view: &View) {
        let Status::ServerChanged { known, seen } = &view.status else { return };
        let page = Page::new(full);
        let p = pal(ui.ctx());
        for (print, label, dx) in [(known, &t().last_time, -80.0), (seen, &t().now, 80.0)] {
            let at = pos2(page.x + dx, page.y + 160.0);
            let id = Id::unique(("print", dx < 0.0));
            shape::paint(ui, id, at, shape::in_box(96.0), print_shape(print), Voice::default());
            SMALL.paint_centered(ui, at.x, at.y + 52.0, label, p.soft, 150.0);
        }
        let text = fill(&t().server_changed_text, &[("address", &self.address)]);
        let y = page.y + page.heading(ui, 260.0, &t().not_same_server, &text);
        if button_in(ui, page.column(y + 424.0, BUTTON), &t().do_not_connect, Kind::Full).clicked() {
            self.open_address();
        }
        if button_in(ui, page.column(y + 480.0, BUTTON), &t().trust_this_one, Kind::Light).clicked() {
            self.profile.settings.known_servers.insert(self.address.clone(), seen.clone());
            self.save();
            self.connect();
        }
    }

    pub fn connecting_step(&mut self, ui: &mut Ui, full: Rect, view: &View) {
        let page = Page::new(full);
        let me = shape::of(&self.me());
        let retry_at = match view.status {
            Status::Reconnecting { retry_at } => Some(retry_at),
            _ => None,
        };
        // The echoes going out show that it is calling the server.
        let voice = Voice { speaking: retry_at.is_none(), closed: retry_at.is_some(), ..Default::default() };
        shape::paint(ui, Id::unique("me calling"), pos2(page.x, page.y + 181.0), shape::in_box(120.0), me, voice);
        let (title, text) = match retry_at {
            None => (&t().connecting_title, t().connecting_text.clone()),
            Some(at) => {
                let left = at.map(|at| at.saturating_duration_since(Instant::now()).as_secs_f32().ceil() as u64);
                let text = match left {
                    None | Some(0) => t().dropped_now.clone(),
                    Some(1) => t().dropped_one.clone(),
                    Some(n) => fill(&t().dropped_many, &[("seconds", &n.to_string())]),
                };
                (&t().getting_back, text)
            }
        };
        let y = page.y + page.heading(ui, 261.0, title, &text);
        if retry_at.is_some()
            && button_in(ui, page.column(y + 391.0, BUTTON), &t().try_now, Kind::Full).clicked()
        {
            self.client.retry_now();
        }
        if page.link(ui, y + 455.0, "other server", &t().other_server) {
            self.open_address();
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
