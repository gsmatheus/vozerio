//! Settings: name, devices, the microphone test, its cut-off, language, dark mode, updates and the server.
//! The microphone only opens here when the person asks to test it.

use super::Dialog;
use crate::{
    i18n::{self, fill, t},
    shape,
    theme::*,
    ui::{App, LEVEL_MAX, Mode, Side, meter},
    update::{CURRENT, Progress},
    widgets::*,
};
use eframe::egui::{
    Area, CornerRadius, CursorIcon, Id, Key, Order, Rect, Response, Role, ScrollArea, Sense, Stroke, Theme, Ui,
    UiBuilder, WidgetInfo, pos2, scroll_area::ScrollSource, vec2,
};
use std::{
    sync::{atomic::Ordering::Relaxed, mpsc},
    time::{Duration, Instant},
};
use vozerio_client_core::{Language, View, audio, profile::DEFAULT_GATE};

const OPTION: f32 = 44.0;
/// Width of the rows in the design.
const COLUMN: f32 = 476.0;
const ROW: f32 = 36.0;
/// From one row to the next.
const STEP: f32 = 46.0;
const BARS: usize = 8;

/// One row that opens a list to choose from.
struct Choice {
    side: Side,
    label: String,
    current: String,
    options: Vec<(Option<String>, String)>,
    selected: Option<String>,
}

/// How the microphone decides what to send.
#[derive(Clone, Copy, PartialEq)]
enum Cut {
    Auto,
    All,
    Manual,
}

impl Cut {
    fn label(self) -> &'static str {
        match self {
            Self::Auto => &t().sensitivity_auto,
            Self::All => &t().sensitivity_all,
            Self::Manual => &t().sensitivity_manual,
        }
    }

    fn code(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::All => "all",
            Self::Manual => "manual",
        }
    }
}

impl App {
    pub fn settings(&mut self, ui: &mut Ui, view: &View, pane: Rect) {
        self.scan_devices();
        let p = pal(ui.ctx());
        let narrow = self.mode == Mode::Narrow;
        let width = COLUMN.min(pane.width() - 40.0);
        let x = (pane.center().x - width / 2.0).round();
        let top = pane.top() + ((pane.height() - DESIGN.y) / 2.0).round().max(0.0);
        let back = format!("← {}", t().back);
        if link(ui, pos2(x, top + 48.0), "back from settings", &back, SMALL, p.soft).clicked() {
            self.close_page();
            return;
        }
        TITLE.paint(ui, pos2(x, top + 78.0), &t().settings, p.ink, width);

        let in_call = view.snapshot.current_group.is_some();
        let footer = match (in_call, narrow) {
            (false, _) => 16.0,
            (true, false) => 119.0,
            (true, true) => 160.0,
        };
        let bottom = (pane.bottom() - footer).max(top + 170.0);
        let area = Rect::from_min_max(pos2(pane.left(), top + 120.0), pos2(pane.right(), bottom));
        let mut child = ui.new_child(UiBuilder::new().id_salt("settings").max_rect(area));
        child.set_clip_rect(area.intersect(ui.clip_rect()));
        ScrollArea::vertical()
            .auto_shrink(false)
            // Dragging moves the slider or the window; the list scrolls with the wheel.
            .scroll_source(ScrollSource::MOUSE_WHEEL | ScrollSource::SCROLL_BAR)
            .show(&mut child, |ui| {
                let origin = ui.cursor().top();
                let at = Rect::from_min_size(pos2(x, origin + 6.0), vec2(width, 0.0));
                let end = self.rows(ui, view, at, pane);
                let used = Rect::from_min_max(pos2(area.left(), origin), pos2(area.right(), end + 8.0));
                ui.allocate_rect(used, Sense::hover());
            });
        if in_call {
            self.call_footer(ui, view, pane, false);
        }
    }

    /// Every row, from `at` down. Returns where they end.
    fn rows(&mut self, ui: &mut Ui, view: &View, at: Rect, pane: Rect) -> f32 {
        let p = pal(ui.ctx());
        let row = |top: f32| Rect::from_min_size(pos2(at.left(), top), vec2(at.width(), ROW));
        let mut y = at.top();

        let name = self.profile.settings.name.clone();
        let path = self.profile.key_path().display().to_string();
        let about = fill(&t().id_tooltip, &[("id", &self.id_text()), ("path", &path)]);
        let response = self.plain_row(ui, row(y), &t().your_name, &name, 24.0);
        Icon::Edit.paint(ui, pos2(at.right() - 8.0, y + ROW / 2.0), 16.0, p.soft);
        if response.on_hover_text(about).clicked() {
            self.open(Dialog::Name);
        }
        y += STEP;
        self.device_row(ui, row(y), Side::Microphone, pane);
        y += STEP;
        self.device_row(ui, row(y), Side::Output, pane);
        y += STEP;
        y = self.microphone_test(ui, view, row(y));
        y = self.sensitivity_rows(ui, row(y), pane);
        self.language_row(ui, row(y), pane);
        y += STEP;

        let dark = ui.ctx().theme() == Theme::Dark;
        BODY.paint(ui, pos2(at.left(), y + 6.0), &t().dark_mode, p.ink, at.width() - 60.0);
        if toggle(ui, pos2(at.right() - 48.0, y + 6.0), dark, &t().dark_mode).clicked() {
            self.profile.settings.dark = Some(!dark);
            set_dark(ui.ctx(), Some(!dark));
            self.save();
        }
        y += STEP + 4.0;

        y = self.update_rows(ui, row(y));

        let value = format!("{} ›", t().other_server);
        let response = self.plain_row(ui, row(y), &t().advanced, &value, 0.0);
        let at = format!("{}: {}", t().server_address, self.address);
        if response.on_hover_text(at).clicked() {
            self.open_address();
        }
        y + ROW
    }

    /// The version, whether it updates on its own and the button that looks for a newer one. Returns
    /// where the next row goes.
    fn update_rows(&mut self, ui: &mut Ui, rect: Rect) -> f32 {
        let p = pal(ui.ctx());
        let version = fill(&t().version, &[("version", CURRENT)]);
        let mut y = rect.top();
        // Development builds do not update themselves: they only say what they are.
        let Some(progress) = self.updater.as_ref().map(|u| u.progress().clone()) else {
            BODY.paint(ui, pos2(rect.left(), y + 6.0), &version, p.soft, rect.width());
            return y + STEP;
        };

        let auto = self.profile.settings.auto_update;
        BODY.paint(ui, pos2(rect.left(), y + 6.0), &t().auto_update, p.ink, rect.width() - 60.0);
        if toggle(ui, pos2(rect.right() - 48.0, y + 6.0), auto, &t().auto_update).clicked() {
            self.profile.settings.auto_update = !auto;
            self.save();
            if let Some(updater) = self.updater.as_mut().filter(|_| !auto) {
                updater.watch();
            }
        }
        y += STEP + 4.0;

        let button = Rect::from_min_size(pos2(rect.right() - 204.0, y), vec2(204.0, BUTTON));
        let label = match &progress {
            Progress::Available(v) => fill(&t().update_to, &[("version", v)]),
            _ => t().check_updates.clone(),
        };
        if button_as(ui, button, "check for updates", &label, Kind::Light).clicked()
            && let Some(updater) = &mut self.updater
        {
            updater.check();
        }
        let width = button.left() - rect.left() - 12.0;
        let status = update_status(&progress);
        let mut bottom = button.bottom();
        if status.is_empty() {
            BODY.paint(ui, pos2(rect.left(), button.center().y - BODY.line_height() / 2.0), &version, p.ink, width);
        } else {
            BODY.paint(ui, pos2(rect.left(), y), &version, p.ink, width);
            let text = SMALL.layout(ui, &status, p.soft, width, 3);
            let at = pos2(rect.left(), y + BODY.line_height() + 2.0);
            bottom = bottom.max(at.y + text.size().y);
            ui.painter().galley(at, text, p.soft);
        }
        bottom + 12.0
    }

    /// A label on the left and a value on the right, `inset` from the edge.
    fn plain_row(&self, ui: &mut Ui, rect: Rect, label: &str, value: &str, inset: f32) -> Response {
        let p = pal(ui.ctx());
        let response = clickable(ui, rect, ("row", label), &format!("{label}: {value}"));
        highlight(ui, &response, rect.expand2(vec2(10.0, 2.0)), 12, p.ink);
        let y = rect.top() + 6.0;
        let used = BODY.paint_right(ui, rect.right() - inset, y, value, p.soft, rect.width() * 0.6).width();
        BODY.paint(ui, pos2(rect.left(), y), label, p.ink, rect.width() - used - inset - 12.0);
        response
    }

    /// The button that opens the microphone, with what it is hearing. Returns where the next row goes.
    fn microphone_test(&mut self, ui: &mut Ui, view: &View, rect: Rect) -> f32 {
        let p = pal(ui.ctx());
        let testing = self.client.audio.hear_myself.load(Relaxed);
        let label = if testing { &t().stop_test } else { &t().test_microphone };
        let button = Rect::from_min_size(rect.min, vec2(204.0, BUTTON));
        if button_as(ui, button, "test the microphone", label, Kind::Light).clicked() {
            if testing {
                self.stop_test();
            } else {
                self.start_test(view);
            }
        }

        let listening = testing || view.snapshot.current_group.is_some();
        let level = if listening { self.level() } else { 0.0 };
        let level = shape::follow(ui.ctx(), Id::unique("volume"), level);
        if listening {
            ui.ctx().request_repaint_after(shape::PACE);
        }
        let full = (level * BARS as f32).round() as usize;
        let left = button.right() + 14.0;
        for i in 0..BARS {
            let bar = Rect::from_min_size(pos2(left + 12.0 * i as f32, rect.top() + 13.0), vec2(8.0, 18.0));
            ui.painter().rect_filled(bar, CornerRadius::same(3), if i < full { BLUE } else { p.ground });
        }
        if !testing {
            return rect.top() + STEP + 8.0;
        }
        let text = if self.mic_problem().is_some() {
            &t().no_microphone
        } else if self.own_voice(view).speaking {
            &t().hearing_you
        } else {
            &t().say_something
        };
        let after = left + 12.0 * BARS as f32 + 8.0;
        let width = rect.right() - after;
        if width >= SMALL.width(ui, text) {
            SMALL.paint(ui, pos2(after, rect.top() + 12.0), text, p.ink, width);
            rect.top() + STEP + 8.0
        } else {
            // A narrow window says it under the button.
            SMALL.paint(ui, pos2(rect.left(), button.bottom() + 6.0), text, p.ink, rect.width());
            rect.top() + STEP + 34.0
        }
    }

    fn start_test(&mut self, view: &View) {
        // In a call the microphone is already open.
        if view.snapshot.current_group.is_none() && self.preview.is_none() {
            match self.client.preview() {
                Ok(engine) => self.preview = Some(engine),
                Err(e) => {
                    self.toast(fill(&t().sound_failed, &[("error", &format!("{e:#}"))]));
                    return;
                }
            }
        }
        self.client.audio.hear_myself.store(true, Relaxed);
    }

    /// Closes the microphone opened for the test.
    pub fn stop_test(&mut self) {
        self.preview = None;
        self.client.audio.hear_myself.store(false, Relaxed);
    }

    fn cut(&self) -> Cut {
        let gate = self.profile.settings.gate;
        if self.manual_gate || (gate != 0.0 && gate != DEFAULT_GATE) {
            Cut::Manual
        } else if gate == 0.0 {
            Cut::All
        } else {
            Cut::Auto
        }
    }

    fn set_gate(&mut self, gate: f32) {
        self.profile.settings.gate = gate;
        self.client.audio.set_gate(gate);
    }

    /// The sensitivity and, when set by hand, its slider. Returns where the next row goes.
    fn sensitivity_rows(&mut self, ui: &mut Ui, rect: Rect, pane: Rect) -> f32 {
        let cut = self.cut();
        let choice = Choice {
            side: Side::Sensitivity,
            label: t().sensitivity.clone(),
            current: cut.label().to_owned(),
            options: [Cut::Auto, Cut::All, Cut::Manual]
                .map(|c| (Some(c.code().to_owned()), c.label().to_owned()))
                .into(),
            selected: Some(cut.code().to_owned()),
        };
        if let Some(Some(code)) = self.choice_row(ui, rect, pane, &choice) {
            self.manual_gate = code == Cut::Manual.code();
            match code.as_str() {
                "auto" => self.set_gate(DEFAULT_GATE),
                "all" => self.set_gate(0.0),
                _ => {}
            }
            self.save();
        }
        if self.cut() != Cut::Manual {
            return rect.top() + STEP;
        }
        let p = pal(ui.ctx());
        self.slider(ui, Rect::from_min_size(pos2(rect.left(), rect.top() + STEP), vec2(rect.width(), 32.0)));
        let hint = SMALL.layout(ui, &t().sensitivity_hint, p.soft, rect.width(), 2);
        let height = hint.size().y;
        ui.painter().galley(pos2(rect.left(), rect.top() + STEP + 34.0), hint, p.soft);
        rect.top() + STEP + 34.0 + height + 14.0
    }

    /// The blue bar is the voice right now; the mark is the cut-off.
    fn slider(&mut self, ui: &mut Ui, area: Rect) {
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
        if self.menu.is_none() && self.dialog.is_none() {
            let step = |key| ui.input(|i| i.num_presses(key)) as f32 * 0.02;
            position += step(Key::ArrowRight) + step(Key::ArrowUp) - step(Key::ArrowLeft) - step(Key::ArrowDown);
        }
        if position != before {
            // Dragged to the start, it still counts as set by hand.
            self.manual_gate = true;
            position = position.clamp(0.0, 0.95);
            self.set_gate(position * position * LEVEL_MAX);
        }
        if response.drag_stopped() || (position != before && !response.dragged()) {
            self.save();
        }

        let track = Rect::from_min_size(pos2(area.left(), area.center().y - 6.0), vec2(area.width(), 12.0));
        ui.painter().rect_filled(track, CornerRadius::same(6), p.ground);
        let level = if self.client.audio.hear_myself.load(Relaxed) { self.level() } else { 0.0 };
        if level > 0.01 {
            let fill = Rect::from_min_size(track.min, vec2((level * track.width()).max(12.0), 12.0));
            ui.painter().rect_filled(fill, CornerRadius::same(6), BLUE);
        }
        let x = (track.left() + position * track.width()).clamp(track.left() + 14.0, track.right() - 14.0);
        let knob = pos2(x, track.center().y);
        if response.has_focus() || response.dragged() {
            ui.painter().circle_filled(knob, 18.0, p.ink.gamma_multiply(0.1));
        }
        ui.painter().circle(knob, 12.0, p.paper, Stroke::new(2.0, p.ink));
    }

    /// Keeps the list of devices up to date while the settings are on screen.
    fn scan_devices(&mut self) {
        #[cfg(feature = "demo")]
        if self.demo.is_some() {
            return;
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
        let row = self.plain_row(ui, rect, label, current, 20.0);
        Icon::Down.paint(ui, pos2(rect.right() - 7.0, rect.center().y), 14.0, p.soft);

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
        let menu = Rect::from_min_size(pos2(rect.right() - size.x, top.max(pane.top() + 8.0)), size);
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

/// What to say about the search for a newer version.
pub fn update_status(progress: &Progress) -> String {
    let (text, version) = match progress {
        Progress::Idle => return String::new(),
        Progress::Checking => return t().update_checking.clone(),
        Progress::Latest => return t().update_latest.clone(),
        Progress::Unreachable => return t().update_unreachable.clone(),
        Progress::Downloading(v) => (&t().update_downloading, v),
        Progress::Available(v) => (&t().update_available, v),
        Progress::AfterCall(v) => (&t().update_after_call, v),
        Progress::AfterServer(v) => (&t().update_after_server, v),
        Progress::Installing(v) => (&t().update_installing, v),
        Progress::Failed(v) => (&t().update_not_installed, v),
    };
    fill(text, &[("version", version)])
}
