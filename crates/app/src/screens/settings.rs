//! Settings: sensitivity over your own voice, devices, dark mode, language, name and server address.
//! It opens from anywhere, a call or not.

use super::{column, title_top};
use crate::{
    i18n::{self, fill, t},
    shape,
    theme::*,
    ui::{App, LEVEL_MAX, Layout, Screen, Side, meter},
    widgets::*,
};
use eframe::egui::{
    Align, Area, CornerRadius, CursorIcon, Id, Key, Order, Rect, Role, ScrollArea, Sense, Stroke, Theme, Ui,
    UiBuilder, WidgetInfo, pos2, scroll_area::ScrollSource, vec2,
};
use std::{
    sync::{atomic::Ordering::Relaxed, mpsc},
    time::{Duration, Instant},
};
use vozerio_client_core::{Language, Status, View, audio};
use vozerio_protocol::{ClientMsg, MAX_NAME_CHARS};

const OPTION: f32 = 44.0;

/// One row that opens a list to choose from.
struct Choice {
    side: Side,
    label: String,
    current: String,
    options: Vec<(Option<String>, String)>,
    selected: Option<String>,
}

impl App {
    pub fn settings(&mut self, ui: &mut Ui, layout: Layout, view: &View) {
        let in_call = view.snapshot.current_group.is_some();
        self.listen(in_call);
        let p = pal(ui.ctx());
        let col = column(layout);
        let top = title_top(layout);
        let (x, width, right) = (col.left(), col.width(), col.right());
        TITLE.paint(ui, pos2(x, top), &t().settings, p.ink, width - 80.0);
        self.own_shape(ui, view, pos2(right - 32.0, top + 19.0));

        let bar = self.bottom_call_bar(ui, layout, view);
        let bottom = bar.map_or(layout.pane.bottom() - 16.0, |top| top - 8.0);
        let area = Rect::from_min_max(pos2(layout.pane.left(), top + 50.0), pos2(layout.pane.right(), bottom));
        let mut child = ui.new_child(UiBuilder::new().id_salt("settings").max_rect(area));
        child.set_clip_rect(area.intersect(ui.clip_rect()));
        ScrollArea::vertical()
            .auto_shrink(false)
            // Dragging moves the slider or the window; the list scrolls with the wheel.
            .scroll_source(ScrollSource::MOUSE_WHEEL | ScrollSource::SCROLL_BAR)
            .show(&mut child, |ui| {
                let origin = ui.cursor().top();
                let at = Rect::from_min_size(pos2(x, origin + 12.0), vec2(width, 0.0));
                let end = self.options(ui, layout, view, at);
                let used = Rect::from_min_max(pos2(area.left(), origin), pos2(area.right(), end));
                ui.allocate_rect(used, Sense::hover());
            });
    }

    /// Everything under the title, starting at `at`. Returns where it ends.
    fn options(&mut self, ui: &mut Ui, layout: Layout, view: &View, at: Rect) -> f32 {
        let p = pal(ui.ctx());
        let (x, y, width, right) = (at.left(), at.top(), at.width(), at.right());

        HEAD.paint(ui, pos2(x, y), &t().sensitivity, p.ink, width);
        BODY.paint(ui, pos2(x, y + 30.0), &t().sensitivity_hint, p.soft, width);
        self.sensitivity(ui, Rect::from_min_size(pos2(x, y + 56.0), vec2(width, 44.0)));

        let row = |top: f32| Rect::from_min_size(pos2(x, top), vec2(width, 52.0));
        self.device_row(ui, row(y + 112.0), Side::Microphone, layout.pane);
        self.device_row(ui, row(y + 164.0), Side::Output, layout.pane);

        let hearing = self.client.audio.hear_myself.load(Relaxed);
        let text = if hearing { &t().stop_hearing } else { &t().hear_myself };
        if button(ui, pos2(x, y + 228.0), text, Kind::Light).clicked() {
            self.client.audio.hear_myself.store(!hearing, Relaxed);
        }

        let dark = ui.ctx().theme() == Theme::Dark;
        HEAD.paint(ui, pos2(x, y + 292.0), &t().dark_mode, p.ink, width - 60.0);
        if toggle(ui, pos2(right - 48.0, y + 292.0), dark, &t().dark_mode).clicked() {
            self.profile.settings.dark = Some(!dark);
            set_dark(ui.ctx(), Some(!dark));
            self.save();
        }

        self.language_row(ui, row(y + 330.0), layout.pane);
        self.account(ui, view, x, width, y + 400.0);
        y + 456.0
    }

    /// The person's own shape reacts to the voice; clicking it copies the ID.
    fn own_shape(&mut self, ui: &mut Ui, view: &View, at: eframe::egui::Pos2) {
        let me = shape::of(&self.me());
        shape::paint(ui, Id::unique("me in settings"), at, 48.0, me, self.own_voice(view));
        let id = self.id_text();
        let zone = Rect::from_center_size(at, vec2(56.0, 56.0));
        let path = self.profile.key_path().display().to_string();
        let response = clickable(ui, zone, "my ID", &t().copy_my_id)
            .on_hover_text(fill(&t().id_tooltip, &[("id", &id), ("path", &path)]));
        if response.clicked() {
            ui.ctx().copy_text(id);
            self.toast(t().id_copied.clone());
        }
    }

    /// Name and address: the design does not show them, but they still need a place.
    fn account(&mut self, ui: &mut Ui, view: &View, x: f32, width: f32, y: f32) {
        if self.profile.settings.name.is_empty() {
            return;
        }
        if !self.editing_name {
            let name = button(ui, pos2(x, y), &t().change_name, Kind::Text);
            if name.clicked() {
                self.editing_name = true;
                self.name = self.profile.settings.name.clone();
            }
            // Before connecting, the address screen is already there to change it.
            if !matches!(view.status, Status::Online | Status::Reconnecting { .. }) {
                return;
            }
            let at = pos2(name.rect.right() + 28.0, y);
            let address = button(ui, at, &t().change_address, Kind::Text)
                .on_hover_text(fill(&t().you_are_at, &[("address", &self.address)]));
            if address.clicked() {
                self.go(Screen::Home);
                self.client.disconnect();
            }
            return;
        }
        let p = pal(ui.ctx());
        let save_width = button_width(ui, &t().save);
        let width = width.min(360.0);
        let field = Rect::from_min_size(pos2(x, y - 4.0), vec2(width - save_width - 12.0, 52.0));
        ui.painter().rect_filled(field, CornerRadius::same(14), p.ground);
        let text = Rect::from_min_size(field.min + vec2(16.0, 12.0), vec2(field.width() - 32.0, HEAD.line_height()));
        let focus = ui.memory(|m| m.focused().is_none());
        let spec = FieldSpec {
            id: "name",
            label: &t().what_to_call_you,
            hint: &t().your_name,
            limit: MAX_NAME_CHARS,
            focus,
            align: Align::Min,
        };
        let entered = edit(ui, text, &mut self.name, HEAD, &spec);
        let save = button(ui, pos2(field.right() + 12.0, y), &t().save, Kind::Full);
        if (save.clicked() || entered) && self.save_name() {
            // Also reaches a connection still being made or remade.
            self.client.send(ClientMsg::SetName(self.name.clone()));
            self.editing_name = false;
            // A call keeps the name each one came in with: it is part of their key.
            let in_call = view.snapshot.current_group.is_some();
            self.toast(if in_call { &t().name_changed_in_call } else { &t().name_changed }.clone());
        }
    }

    /// Outside a call, opens the devices just for this screen, and keeps their list up to date.
    fn listen(&mut self, in_call: bool) {
        #[cfg(feature = "demo")]
        if self.demo.is_some() {
            return;
        }
        if in_call {
            self.preview = None;
        } else if self.preview.is_none() {
            match self.client.preview() {
                Ok(engine) => self.preview = Some(engine),
                Err(e) => self.toast(fill(&t().sound_failed, &[("error", &format!("{e:#}"))])),
            }
        }
        if let Some(scan) = &self.scan {
            match scan.try_recv() {
                Ok(devices) => {
                    self.devices = devices;
                    self.scan = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.scan = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        } else if self.scan_at.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || tx.send(audio::list_devices()));
            self.scan = Some(rx);
            self.scan_at = Some(Instant::now());
        }
    }

    /// The blue bar is the voice right now; the mark is the cut-off.
    fn sensitivity(&mut self, ui: &mut Ui, area: Rect) {
        let p = pal(ui.ctx());
        let id = Id::unique("cut-off");
        let response = ui.interact(area, id, Sense::click_and_drag()).on_hover_cursor(CursorIcon::PointingHand);
        let mut position = meter(self.profile.settings.gate);
        response.widget_info(|| WidgetInfo::slider(true, f64::from(position), &t().sensitivity));
        let before = position;
        if (response.dragged() || response.clicked())
            && let Some(at) = response.interact_pointer_pos()
        {
            position = (at.x - area.left()) / area.width();
        }
        if self.menu.is_none() && !ui.ctx().egui_wants_keyboard_input() {
            let step = |key| ui.input(|i| i.num_presses(key)) as f32 * 0.02;
            position += step(Key::ArrowRight) + step(Key::ArrowUp) - step(Key::ArrowLeft) - step(Key::ArrowDown);
        }
        if position != before {
            position = position.clamp(0.0, 0.95);
            self.profile.settings.gate = position * position * LEVEL_MAX;
            self.client.audio.set_gate(self.profile.settings.gate);
        }
        if response.drag_stopped() || (position != before && !response.dragged()) {
            self.save();
        }

        let track = Rect::from_min_size(pos2(area.left(), area.top() + 16.0), vec2(area.width(), 12.0));
        ui.painter().rect_filled(track, CornerRadius::same(6), p.ground);
        let level = ui.ctx().animate_value_with_time(id.with("volume"), self.level(), 0.08);
        if level > 0.01 {
            let fill = Rect::from_min_size(track.min, vec2((level * track.width()).max(12.0), 12.0));
            ui.painter().rect_filled(fill, CornerRadius::same(6), BLUE);
        }
        let x = (track.left() + position * track.width()).clamp(track.left() + 14.0, track.right() - 14.0);
        let knob = pos2(x, track.center().y);
        if response.has_focus() || response.dragged() {
            ui.painter().circle_filled(knob, 20.0, p.ink.gamma_multiply(0.1));
        }
        ui.painter().circle(knob, 13.0, p.paper, Stroke::new(2.0, p.ink));
    }

    fn device_row(&mut self, ui: &mut Ui, rect: Rect, side: Side, pane: Rect) {
        let settings = &self.profile.settings;
        let devices = &self.devices;
        let (label, list, chosen, default) = match side {
            Side::Microphone => {
                (&t().microphone, &devices.microphones, &settings.microphone, &devices.default_microphone)
            }
            _ => (&t().output, &devices.outputs, &settings.speaker, &devices.default_output),
        };
        let picked = chosen.as_ref().and_then(|id| list.iter().find(|d| d.id == *id));
        let waiting = self.scan_at.is_none() || (self.scan.is_some() && list.is_empty() && default.is_none());
        let current = match (picked, default) {
            (Some(d), _) => d.name.clone(),
            (None, Some(name)) => name.clone(),
            _ if waiting && !cfg!(feature = "demo") => t().searching.clone(),
            _ => t().none_found.clone(),
        };
        let system = match default {
            Some(name) => fill(&t().system_default_named, &[("name", name)]),
            None => t().system_default.clone(),
        };
        let selected = picked.map(|d| d.id.clone());
        let mut options: Vec<(Option<String>, String)> = vec![(None, system)];
        options.extend(list.iter().map(|d| (Some(d.id.clone()), d.name.clone())));

        let choice = Choice { side, label: label.clone(), current, options, selected };
        if let Some(id) = self.choice_row(ui, rect, pane, &choice) {
            match side {
                Side::Microphone => self.profile.settings.microphone = id,
                _ => self.profile.settings.speaker = id,
            }
            let settings = &self.profile.settings;
            self.client.audio.choose_devices(settings.microphone.clone(), settings.speaker.clone());
            self.save();
        }
    }

    fn language_row(&mut self, ui: &mut Ui, rect: Rect, pane: Rect) {
        let language = self.profile.settings.language;
        let name = |l: Language| i18n::of(l).language_name.clone();
        let choice = Choice {
            side: Side::Language,
            label: t().language.clone(),
            current: name(language),
            options: Language::ALL.map(|l| (Some(l.code().to_owned()), name(l))).into(),
            selected: Some(language.code().to_owned()),
        };
        if let Some(Some(code)) = self.choice_row(ui, rect, pane, &choice) {
            self.profile.settings.language = Language::from(code);
            i18n::set(self.profile.settings.language);
            // Whatever was on screen is still in the other language.
            self.toast = None;
            self.save();
        }
    }

    /// The row and, while it is open, its list. Returns what was picked.
    fn choice_row(&mut self, ui: &mut Ui, rect: Rect, pane: Rect, choice: &Choice) -> Option<Option<String>> {
        let p = pal(ui.ctx());
        let Choice { side, label, current, options, selected } = choice;
        let row = clickable(ui, rect, ("choice", label.as_str()), &format!("{label}: {current}"));
        highlight(ui, &row, rect.expand2(vec2(12.0, 0.0)), 14, p.ink);
        let y = rect.center().y;
        HEAD.paint(ui, pos2(rect.left(), y - HEAD.line_height() / 2.0), label, p.ink, rect.width() * 0.5);
        Icon::Down.paint(ui, pos2(rect.right() - 8.0, y), 16.0, p.soft);
        let at = y - BODY.line_height() / 2.0;
        BODY.paint_right(ui, rect.right() - 24.0, at, current, p.soft, rect.width() * 0.45);

        if self.menu != Some(*side) {
            if row.clicked() {
                self.menu = Some(*side);
            }
            return None;
        }

        // The sound test lives next to the choice of where to listen.
        let chime = *side == Side::Output;
        let shown = (options.len() + usize::from(chime)).min(7);
        let size = vec2(rect.width().min(360.0), OPTION * shown as f32 + 16.0);
        let below = rect.bottom() + 4.0;
        let top = if below + size.y <= pane.bottom() - 8.0 { below } else { rect.top() - 4.0 - size.y };
        let menu = Rect::from_min_size(pos2(rect.right() - size.x, top), size);
        let mut picked = None;
        let mut play = false;
        Area::new(Id::unique("options")).order(Order::Foreground).fixed_pos(menu.min).show(ui.ctx(), |ui| {
            card(ui.painter(), menu, 14, p.paper, p.line);
            let inner = menu.shrink(8.0);
            ui.set_clip_rect(inner);
            ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    let item = |ui: &mut Ui, id: &str, text: &str, color, mark: bool| {
                        let (rect, _) = ui.allocate_exact_size(vec2(inner.width(), OPTION), Sense::hover());
                        let pick = clickable(ui, rect, ("option", id), text);
                        pick.widget_info(|| WidgetInfo::selected(Role::Button, true, mark, text));
                        highlight(ui, &pick, rect, 10, p.ink);
                        if mark {
                            ui.painter().circle_filled(pos2(rect.right() - 14.0, rect.center().y), 4.0, BLUE);
                        }
                        let at = pos2(rect.left() + 12.0, rect.center().y - BODY.line_height() / 2.0);
                        BODY.paint(ui, at, text, color, rect.width() - 40.0);
                        pick.clicked()
                    };
                    for (id, text) in options {
                        if item(ui, id.as_deref().unwrap_or("default"), text, p.ink, id == selected) {
                            picked = Some(id.clone());
                        }
                    }
                    if chime {
                        play = item(ui, "test", &t().test_sound, p.soft, false);
                    }
                });
            });
        });
        let outside = ui.input(|i| {
            i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|at| !menu.contains(at) && !rect.contains(at))
        });
        if play {
            self.client.audio.play_chime();
        }
        if picked.is_some() || outside || row.clicked() {
            self.menu = None;
        }
        picked
    }
}
