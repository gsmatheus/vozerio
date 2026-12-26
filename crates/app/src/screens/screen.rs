//! Someone's screen in the call: showing it, seeing it and lending the mouse and keyboard.

use super::Dialog;
use crate::{
    hands::{Hands, Reach},
    i18n::{fill, t},
    sharing::{Monitor, SMOOTH, Shown, Watched, monitors, pictures},
    theme::*,
    ui::App,
    widgets::*,
};
use eframe::egui::{
    Color32, ColorImage, Context, CornerRadius, EventFilter, Id, Key, Modifiers, Pos2, Rect, Response, Sense, Stroke,
    StrokeKind, TextureHandle, Ui, UserAttentionType, ViewportBuilder, ViewportCommand, ViewportId, X11WindowType,
    epaint::RectShape, pos2, vec2,
};
use std::{
    collections::HashMap,
    sync::mpsc,
    time::{Duration, Instant},
};
use vozerio_client_core::{Status, View};
use vozerio_protocol::{Hold, Participant, UserId};

/// Someone who gets no answer by then is told no.
const ANSWER: Duration = Duration::from_secs(30);
/// Right after opening, a click meant for something else must not allow anything.
const SETTLE: Duration = Duration::from_millis(600);
/// Until the server confirms it, a request shows as sent for this long.
const SENT: Duration = Duration::from_secs(3);
/// How long the bar stays over a full screen with the mouse still.
const BAR_FOR: Duration = Duration::from_secs(3);
/// Most actions in one packet.
const TOGETHER: usize = 16;
const VEIL: f32 = 0.55;
const STRIP: f32 = 56.0;
const NOTICE: f32 = 74.0;
/// In a narrow window the button goes under the text.
const TALL_NOTICE: f32 = 128.0;

#[derive(Default)]
pub struct Screens {
    pub monitors: Vec<Monitor>,
    pub small: HashMap<usize, TextureHandle>,
    coming: Option<mpsc::Receiver<(usize, ColorImage)>>,
    pub chosen: usize,
    shown: Option<Shown>,
    pub watched: Option<Watched>,
    /// The other person's screen takes the whole of this one.
    pub full: bool,
    /// When the bar over it last had a reason to be there.
    pub stirred: Option<Instant>,
    /// The window manager did make it full, so it can also undo it.
    was_full: bool,
    hands: Hands,
    /// The keyboard goes to the other computer, not to the app.
    pub typing: bool,
    /// This computer's keyboard is held for the other one, and what the Windows key did meanwhile.
    #[cfg(target_os = "linux")]
    grip: Option<(vozerio_screen::grip::Grip, mpsc::Receiver<bool>)>,
    /// The mouse is over the picture and in control: the keyboard should be held.
    gripping: bool,
    /// The picture was on screen in this frame, and in the one before.
    drawn: bool,
    reached: bool,
    /// The picture ended here before the news of why arrived.
    ended: Option<Instant>,
    /// The request on screen, and since when.
    asked: Option<(u32, Instant)>,
    /// The last one answered: news from before the answer may still arrive.
    answered: Option<u32>,
    /// When this side asked for control.
    sent: Option<Instant>,
    /// Gave up or gave it back: what the server still says about it is old.
    done: bool,
    asking: bool,
    controlling: bool,
    hold: Option<Hold>,
    lent_to: Option<UserId>,
}

/// Where this side is with the mouse and keyboard of the screen it sees.
#[derive(Clone, Copy, PartialEq)]
enum Control {
    No,
    Waiting,
    Yes(Option<Hold>),
}

/// Everyone in the call.
fn people(view: &View) -> &[Participant] {
    crate::ui::current(view).map_or(&[], |(_, room)| &room.participants)
}

fn person<'a>(view: &'a View, user: &UserId) -> Option<&'a Participant> {
    people(view).iter().find(|p| p.user == *user)
}

/// The first in the call, other than `me`, who is showing the screen.
fn someone_showing(view: &View) -> Option<&Participant> {
    people(view).iter().find(|p| p.sharing && p.speaker != view.speaker)
}

fn cannot_capture() -> bool {
    cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

impl App {
    // ---------- What happens, even with the window hidden ----------

    pub fn follow_screens(&mut self, ctx: &Context, view: &View) {
        #[cfg(feature = "demo")]
        if self.demo.is_some() {
            return;
        }
        self.follow_mine(view);
        self.follow_request(ctx, view);
        self.follow_watched(ctx, view);
    }

    fn follow_mine(&mut self, view: &View) {
        if let Some(shown) = &self.screen.shown {
            if let Some(error) = shown.failure() {
                self.stop_showing();
                self.toast(fill(&t().screen_failed, &[("error", &error)]));
            } else if !self.client.screen.sharing() {
                self.screen.shown = None;
            }
        }
        let lent = self.client.screen.lent().map(|(user, _)| user);
        let before = std::mem::replace(&mut self.screen.lent_to, lent);
        if let Some(before) = before
            && lent.is_none()
            && self.screen.shown.is_some()
            && let Some(person) = person(view, &before)
            && person.watching.is_some()
        {
            self.note(&t().control_taken_back, &person.name);
        }
    }

    fn follow_request(&mut self, ctx: &Context, view: &View) {
        let Some((user, number)) = view.control_asked else {
            self.screen.asked = None;
            return;
        };
        if self.screen.answered == Some(number) {
            return;
        }
        let dialog = Dialog::ControlAsked { user, number };
        match self.screen.asked {
            Some((n, since)) if n == number => {
                // However the question went away, it was not a yes.
                if since.elapsed() >= ANSWER || self.dialog.as_ref() != Some(&dialog) {
                    self.answer_control(user, number, false);
                } else {
                    ctx.request_repaint_after(ANSWER.saturating_sub(since.elapsed()));
                }
            }
            _ => {
                self.screen.asked = Some((number, Instant::now()));
                self.leave_mini(ctx);
                self.open(dialog);
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
                ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(UserAttentionType::Informational));
                ctx.request_repaint();
            }
        }
    }

    fn follow_watched(&mut self, ctx: &Context, view: &View) {
        let Some(watched) = &self.screen.watched else { return };
        let (user, name) = (watched.user, watched.name.clone());
        let owner = person(view, &user);
        if !self.client.screen.watching() {
            let online = view.status == Status::Online && view.snapshot.current_group.is_some();
            let gone = owner.is_none_or(|p| !p.sharing);
            let ended = *self.screen.ended.get_or_insert_with(Instant::now);
            if online && !gone && ended.elapsed() < Duration::from_secs(1) {
                return ctx.request_repaint_after(Duration::from_millis(50));
            }
            if online && gone {
                self.note(&t().stopped_showing, &name);
            }
            return self.close_screen(ctx);
        }
        let me = people(view).iter().find(|p| p.speaker == view.speaker);
        let asking = me.is_some_and(|p| p.asking.is_some());
        let mine = owner.is_some_and(|p| p.control.is_some_and(|c| c.user == self.me()));
        let hold = owner.and_then(|p| p.hold).filter(|_| mine);
        let s = &mut self.screen;
        let (asked, had) = (std::mem::replace(&mut s.asking, asking), std::mem::replace(&mut s.controlling, mine));
        let held = std::mem::replace(&mut s.hold, hold);
        if asking || mine {
            s.sent = None;
        }
        if s.done {
            return;
        }
        if had && !mine {
            self.note(&t().control_ended, &name);
        } else if asked && !asking && !mine {
            self.note(&t().control_refused, &name);
        } else if hold == Some(Hold::AdminWindow) && held != hold {
            self.note(&t().admin_window, &name);
        }
    }

    /// Says something about a screen, in the design's smaller notice.
    pub fn note(&mut self, text: &str, name: &str) {
        self.toast(fill(text, &[("name", name)]));
        self.small_toast = true;
    }

    // ---------- What the person asks ----------

    /// From the button: straight to it when there is nothing to choose or explain.
    fn choose_screen(&mut self, ctx: &Context) {
        if cannot_capture() {
            return self.toast(t().screen_wayland.clone());
        }
        match monitors() {
            Ok(all) if !all.is_empty() => {
                self.screen.chosen = all.iter().position(|m| m.primary).unwrap_or(0);
                self.screen.monitors = all;
                if self.screen.monitors.len() == 1 && self.profile.settings.showed_screen {
                    return self.show_screen(ctx);
                }
                self.screen.small.clear();
                self.screen.coming = Some(pictures(ctx, &self.screen.monitors));
                self.open(Dialog::ShareScreen);
            }
            other => {
                let error = other.err().map_or_else(|| "0".into(), |e| format!("{e:#}"));
                self.toast(fill(&t().screen_failed, &[("error", &error)]));
            }
        }
    }

    /// Starts showing the chosen screen.
    pub(super) fn show_screen(&mut self, ctx: &Context) {
        let chosen = self.screen.chosen;
        if let Some(monitor) = self.screen.monitors.get(chosen).cloned() {
            self.screen.shown = Some(Shown::start(&self.client, ctx, chosen + 1, monitor));
            if !self.profile.settings.showed_screen {
                self.profile.settings.showed_screen = true;
                self.save();
            }
        }
    }

    fn stop_showing(&mut self) {
        self.client.stop_sharing();
        self.screen.shown = None;
    }

    fn see_screen(&mut self, ctx: &Context, user: UserId, name: &str) {
        self.screen.watched = Some(Watched::start(&self.client, ctx, user, name));
    }

    fn close_screen(&mut self, ctx: &Context) {
        if self.client.screen.watching() {
            self.client.watch(None);
        }
        self.set_full(ctx, false);
        let s = &mut self.screen;
        (s.watched, s.sent, s.hold, s.ended) = (None, None, None, None);
        (s.asking, s.controlling, s.done, s.typing) = (false, false, false, false);
        s.hands = Hands::default();
    }

    fn set_full(&mut self, ctx: &Context, on: bool) {
        if self.screen.full != on {
            self.screen.full = on;
            self.screen.was_full = false;
            self.screen.stirred = Some(Instant::now());
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(on));
        }
    }

    pub(super) fn answer_control(&mut self, user: UserId, number: u32, yes: bool) {
        self.screen.answered = Some(number);
        self.screen.asked = None;
        if yes {
            if let Err(e) = self.client.allow_control(Some(user)) {
                tracing::warn!("lending the mouse and keyboard: {e:#}");
            }
        } else {
            self.client.refuse_control(user);
        }
        if matches!(self.dialog, Some(Dialog::ControlAsked { .. })) {
            self.close_dialog();
        }
    }

    /// The question has been there long enough to have been read.
    pub(super) fn settled(&self) -> bool {
        self.screen.asked.is_none_or(|(_, since)| since.elapsed() > SETTLE)
    }

    fn ask_control(&mut self, user: UserId) {
        self.screen.sent = Some(Instant::now());
        self.screen.done = false;
        self.client.ask_control(user);
    }

    fn release_control(&mut self) {
        self.screen.sent = None;
        self.screen.done = true;
        self.screen.typing = false;
        self.let_go();
        self.client.leave_control();
    }

    fn let_go(&mut self) {
        let mut out = vec![];
        self.screen.hands.let_go(&mut out);
        for some in out.chunks(TOGETHER) {
            self.client.screen.control(some);
        }
    }

    fn control_state(&self, view: &View) -> Control {
        #[cfg(feature = "demo")]
        if self.demo.is_some() {
            let owner = self.screen.watched.as_ref().and_then(|w| person(view, &w.user));
            let me = person(view, &self.me());
            return match owner {
                Some(owner) if owner.control.is_some() => Control::Yes(owner.hold),
                _ if me.is_some_and(|p| p.asking.is_some()) => Control::Waiting,
                _ => Control::No,
            };
        }
        let _ = view;
        let s = &self.screen;
        if s.done {
            Control::No
        } else if s.controlling {
            Control::Yes(s.hold)
        } else if s.asking || s.sent.is_some_and(|at| at.elapsed() < SENT) {
            Control::Waiting
        } else {
            Control::No
        }
    }

    // ---------- In the conversation ----------

    /// The number of this computer's screen that the call is seeing.
    fn showing(&self) -> Option<usize> {
        #[cfg(feature = "demo")]
        if let Some(demo) = &self.demo {
            return person(&demo.view, &self.me()).is_some_and(|p| p.sharing).then_some(1);
        }
        self.screen.shown.as_ref().map(|s| s.number)
    }

    /// What the button to show the screen says; nothing while someone else has theirs up.
    pub(super) fn share_label(&self, view: &View) -> Option<&'static str> {
        if self.showing().is_some() {
            Some(&t().stop_showing)
        } else {
            someone_showing(view).is_none().then_some(&t().share_screen)
        }
    }

    pub(super) fn share_clicked(&mut self, ctx: &Context, view: &View) {
        if self.showing().is_some() {
            self.stop_showing();
        } else if view.status == Status::Online {
            self.choose_screen(ctx);
        }
    }

    /// How tall the notice about a screen is, if there is one.
    pub(super) fn notice_height(&self, view: &View, narrow: bool) -> Option<f32> {
        if self.showing().is_some() {
            Some(NOTICE)
        } else {
            someone_showing(view).map(|_| if narrow { TALL_NOTICE } else { NOTICE })
        }
    }

    pub(super) fn screen_notice(&mut self, ui: &mut Ui, view: &View, x: f32, top: f32, width: f32) {
        let p = pal(ui.ctx());
        let showing = self.showing();
        let owner = someone_showing(view).filter(|_| showing.is_none());
        let (title, text) = if let Some(number) = showing {
            let who: Vec<&str> =
                people(view).iter().filter(|p| p.watching == Some(self.me())).map(|p| p.name.as_str()).collect();
            let who = match who[..] {
                [] => t().nobody_watching.clone(),
                [one] => fill(&t().one_watching, &[("name", one)]),
                [first, second] => fill(&t().two_watching, &[("first", first), ("second", second)]),
                _ => fill(&t().many_watching, &[("count", &who.len().to_string())]),
            };
            (fill(&t().showing_screen, &[("number", &number.to_string())]), who)
        } else if let Some(owner) = owner {
            (fill(&t().someone_showing, &[("name", &owner.name)]), t().opens_if_wanted.clone())
        } else {
            return;
        };

        let button = button_width(ui, &t().see_screen).max(130.0);
        let beside = 42.0 + 18.0 + if owner.is_some() { 14.0 + button } else { 0.0 };
        let words = BODY.width(ui, &title).max(SMALL.width(ui, &text)).ceil();
        let under = owner.is_some() && width < 440.0;
        let card = if under {
            Rect::from_min_size(pos2(x - width / 2.0, top), vec2(width, TALL_NOTICE))
        } else {
            let whole = (beside + words).min(width);
            Rect::from_min_size(pos2((x - whole / 2.0).round(), top), vec2(whole, NOTICE))
        };
        ui.painter().rect_filled(card, CornerRadius::same(14), p.ground);
        ui.painter().circle_filled(card.min + vec2(23.0, 37.0), 5.0, VOICES[1]);
        let room = card.width() - if under { 60.0 } else { beside };
        BODY.paint(ui, card.min + vec2(42.0, 14.0), &title, p.ink, room + 1.0);
        SMALL.paint(ui, card.min + vec2(42.0, 40.0), &text, p.soft, room + 1.0);
        if let Some(owner) = owner {
            let rect = if under {
                Rect::from_min_size(card.min + vec2(14.0, 70.0), vec2(card.width() - 28.0, BUTTON))
            } else {
                Rect::from_min_size(pos2(card.right() - 18.0 - button, top + 15.0), vec2(button, BUTTON))
            };
            if button_in(ui, rect, &t().see_screen, Kind::Full).clicked() {
                self.see_screen(ui.ctx(), owner.user, &owner.name);
            }
        }
    }

    // ---------- Someone else's screen ----------

    /// The open screen, in the place of the conversation. `below` is what a warning takes at the top.
    pub(super) fn watched_view(&mut self, ui: &mut Ui, view: &View, pane: Rect, narrow: bool, below: f32) {
        let Some(watched) = &self.screen.watched else { return };
        let p = pal(ui.ctx());
        let (user, name, picture) = (watched.user, watched.name.clone(), watched.picture());
        let control = self.control_state(view);

        let (side, header, foot) = if narrow { (12.0, 60.0, 216.0) } else { (50.0, 40.0, 173.0) };
        let top = pane.top() + below + if narrow { 78.0 + header } else { 55.0 + header };
        let area = Rect::from_min_max(pos2(pane.left() + side, top), pos2(pane.right() - side, pane.bottom() - foot));
        let rect = fit(area, picture.as_ref());
        // The header follows the picture, unless that leaves it no room.
        let (left, right) = if narrow || rect.width() < 480.0 {
            (area.left() + if narrow { 8.0 } else { 0.0 }, area.right() - if narrow { 8.0 } else { 0.0 })
        } else {
            (rect.left(), rect.right())
        };
        let y = rect.top() - header;

        let title = if matches!(control, Control::Yes(_)) { &t().controlling } else { &t().screen_of };
        let title = fill(title, &[("name", &name)]);
        let (close, full) = (SMALL.width(ui, &t().close), SMALL.width(ui, &t().full_screen));
        let (links, words) = if narrow {
            (pos2(left, y + 30.0), right - left)
        } else {
            (pos2(right - close - 20.0 - full, y + 4.0), right - left - close - full - 40.0)
        };
        HEAD.paint(ui, pos2(left, y), &title, p.ink, words);
        let go_full = link(ui, links, "full screen", &t().full_screen, SMALL, p.soft).clicked();
        let leave = link(ui, links + vec2(full + 20.0, 0.0), "close screen", &t().close, SMALL, p.soft).clicked();

        self.picture(ui, rect, picture.as_ref(), 12, control, &name, None);
        let actions = Rect::from_min_max(pos2(area.left(), rect.bottom() + 12.0), pos2(area.right(), rect.bottom() + 56.0));
        self.screen_actions(ui, actions, control, user, &name);
        if go_full && picture.is_some() {
            self.set_full(ui.ctx(), true);
        }
        if leave {
            self.close_screen(ui.ctx());
        }
    }

    fn screen_actions(&mut self, ui: &mut Ui, row: Rect, control: Control, user: UserId, name: &str) {
        let x = row.center().x.round();
        let middle = |width: f32| Rect::from_min_size(pos2((x - width / 2.0).round(), row.top()), vec2(width, BUTTON));
        match control {
            Control::No => {
                let rect = middle(button_width(ui, &t().ask_control).max(200.0));
                if button_in(ui, rect, &t().ask_control, Kind::Full).clicked() {
                    self.ask_control(user);
                }
            }
            Control::Yes(_) => {
                let rect = middle(button_width(ui, &t().release_control).max(200.0));
                if button_in(ui, rect, &t().release_control, Kind::Full).clicked() {
                    self.release_control();
                }
            }
            Control::Waiting => {
                let soft = pal(ui.ctx()).soft;
                let text = fill(&t().waiting_answer, &[("name", name)]);
                let button = button_width(ui, &t().cancel_request);
                let words = SMALL.width(ui, &text).ceil().min(row.width() - button - 22.0);
                let all = middle((10.0 + 12.0 + words + 12.0 + button).min(row.width()));
                ui.painter().circle_filled(pos2(all.left() + 5.0, all.center().y), 5.0, VOICES[2]);
                SMALL.paint(ui, pos2(all.left() + 22.0, all.center().y - 10.0), &text, soft, words + 1.0);
                let rect = Rect::from_min_max(pos2(all.right() - button, all.top()), all.max);
                if button_in(ui, rect, &t().cancel_request, Kind::Text).clicked() {
                    self.release_control();
                }
            }
        }
    }

    /// The picture itself and, for whoever is in control, the way into it. `cover` is what lies over it.
    #[expect(clippy::too_many_arguments)]
    fn picture(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        picture: Option<&TextureHandle>,
        radius: u8,
        control: Control,
        name: &str,
        cover: Option<Rect>,
    ) {
        let p = pal(ui.ctx());
        let round = CornerRadius::same(radius);
        let Some(picture) = picture else {
            ui.painter().rect_filled(rect, round, p.ground);
            let y = rect.center().y - 10.0;
            SMALL.paint_centered(ui, rect.center().x, y, &t().opening_screen, p.soft, rect.width());
            return;
        };
        let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        ui.painter().add(RectShape::filled(rect, round, Color32::WHITE).with_texture(picture.id(), whole));
        let Control::Yes(hold) = control else { return };
        let paused = hold == Some(Hold::OwnerActive);
        self.reach_in(ui, rect, paused, cover);
        if paused {
            ui.painter().rect_filled(rect, round, DARK.paper.gamma_multiply(VEIL));
            let text = fill(&t().owner_active, &[("name", name)]);
            let width = (SMALL.width(ui, &text).ceil() + 40.0).min(rect.width() - 16.0);
            let pill = Rect::from_center_size(rect.center().round(), vec2(width, 44.0));
            ui.painter().rect_filled(pill, CornerRadius::same(22), Color32::WHITE);
            SMALL.paint_centered(ui, pill.center().x, pill.top() + 12.0, &text, LIGHT.ink, width - 20.0);
        }
        if radius > 0 {
            ui.painter().rect_stroke(rect, round, Stroke::new(3.0, VOICES[1]), StrokeKind::Inside);
        }
    }

    /// Takes the mouse and keyboard to the other computer.
    fn reach_in(&mut self, ui: &mut Ui, area: Rect, paused: bool, cover: Option<Rect>) {
        let id = Id::unique("someone's screen");
        let response: Response = ui.interact(area, id, Sense::click_and_drag());
        let pointer = ui.input(|i| i.pointer.latest_pos());
        let covered = pointer.zip(cover).is_some_and(|(at, cover)| cover.contains(at));
        let over = response.contains_pointer() && !covered;
        if self.dialog.is_none() && (response.is_pointer_button_down_on() || (over && ui.memory(|m| m.focused().is_none()))) {
            response.request_focus();
        }
        let filter = EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
        ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
        let window = ui.input(|i| i.focused);
        let typing = response.has_focus() && window && self.dialog.is_none();
        (self.screen.drawn, self.screen.reached) = (true, true);
        self.screen.typing = typing;
        #[cfg(feature = "demo")]
        if self.demo.is_some() {
            return;
        }
        if paused {
            return self.let_go();
        }
        self.screen.gripping = typing && over;
        let (events, held) = ui.input(|i| (i.events.clone(), i.modifiers));
        #[cfg(target_os = "linux")]
        let windows: Vec<bool> = self.screen.grip.iter().flat_map(|(_, news)| news.try_iter()).collect();
        #[cfg(not(target_os = "linux"))]
        let windows: Vec<bool> = vec![];
        let mut actions = vec![];
        // Within a frame, what was typed goes between the press and the release.
        if windows.contains(&true) {
            self.screen.hands.windows_key(true, &mut actions);
        }
        actions.extend(self.screen.hands.take(&events, held, Reach { area, mouse: over, keys: typing }));
        if windows.last() == Some(&false) {
            self.screen.hands.windows_key(false, &mut actions);
        }
        for some in actions.chunks(TOGETHER) {
            self.client.screen.control(some);
        }
    }

    /// At the start of each frame.
    pub fn screens_start(&mut self) {
        (self.screen.drawn, self.screen.gripping) = (false, false);
        if let Some(coming) = &self.screen.coming
            && self.dialog != Some(Dialog::ShareScreen)
            && coming.try_recv().is_err()
        {
            self.screen.coming = None;
        }
    }

    /// At the end of each frame: nothing stays pressed over there once the picture leaves the screen.
    pub fn screens_end(&mut self, ctx: &Context, frame: &eframe::Frame) {
        self.grip(ctx, frame);
        if !self.screen.drawn && self.screen.reached {
            (self.screen.reached, self.screen.typing) = (false, false);
            self.let_go();
        }
    }

    /// Holds this computer's keyboard while the mouse is over the other's screen, and only then.
    #[cfg(target_os = "linux")]
    fn grip(&mut self, ctx: &Context, frame: &eframe::Frame) {
        use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
        if !self.screen.gripping {
            if self.screen.grip.take().is_some() {
                // Its release would not be heard.
                let mut out = vec![];
                self.screen.hands.windows_key(false, &mut out);
                self.client.screen.control(&out);
            }
            return;
        }
        if self.screen.grip.is_some() {
            return;
        }
        // On Wayland the system does not lend these keys this way.
        let (Ok(display), Ok(window)) = (frame.display_handle(), frame.window_handle()) else { return };
        let (RawDisplayHandle::Xlib(display), RawWindowHandle::Xlib(window)) = (display.as_raw(), window.as_raw()) else { return };
        let Some(display) = display.display else { return };
        let ((tell, news), repaint) = (mpsc::channel(), ctx.clone());
        let news_of = move |down| {
            _ = tell.send(down);
            repaint.request_repaint();
        };
        match unsafe { vozerio_screen::grip::Grip::hold(display.as_ptr(), window.window as _, news_of) } {
            Ok(grip) => self.screen.grip = Some((grip, news)),
            // The next movement of the mouse tries again.
            Err(e) => tracing::debug!("holding the keyboard: {e:#}"),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn grip(&mut self, _: &Context, _: &eframe::Frame) {}

    pub(super) fn take_pictures(&mut self, ctx: &Context) {
        let Some(coming) = &self.screen.coming else { return };
        while let Ok((i, image)) = coming.try_recv() {
            self.screen.small.insert(i, ctx.load_texture(format!("screen {i}"), image, SMOOTH));
        }
    }

    // ---------- Full screen ----------

    /// Someone's screen over the whole of this one. Returns whether it took the window.
    pub fn full_screen(&mut self, ui: &mut Ui, view: &View) -> bool {
        if !self.screen.full {
            return false;
        }
        let state = ui.input(|i| i.viewport().fullscreen);
        let undone = self.screen.was_full && state == Some(false);
        self.screen.was_full |= state == Some(true);
        let control = self.control_state(view);
        let escape = !self.screen.typing
            && self.dialog.is_none()
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if undone || escape {
            self.set_full(ui.ctx(), false);
            return false;
        }
        if !self.screen.typing && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::M)) {
            self.toggle_mute();
        }
        let Some(watched) = &self.screen.watched else { return false };
        let (user, name, picture) = (watched.user, watched.name.clone(), watched.picture());

        let screen = ui.max_rect();
        ui.painter().rect_filled(screen, 0, DARK.paper);
        let (label, action) = match control {
            Control::No => (fill(&t().screen_of, &[("name", &name)]), &t().ask_control),
            Control::Waiting => (fill(&t().waiting_answer, &[("name", &name)]), &t().cancel_request),
            Control::Yes(_) => (fill(&t().screen_of, &[("name", &name)]), &t().release_control),
        };
        let words = BODY.width(ui, &label).ceil();
        let first = button_width(ui, action).max(160.0);
        let second = button_width(ui, &t().leave_full_screen).max(176.0);
        let width = 20.0 + words + 14.0 + first + 14.0 + second + 10.0;
        let bar = Rect::from_min_size(pos2((screen.center().x - width / 2.0).round(), screen.top() + 4.0), vec2(width, STRIP));

        // In control the mouse never rests, so there the bar waits for it at the top edge.
        let in_control = matches!(control, Control::Yes(_));
        let since = self.screen.stirred.map_or(BAR_FOR, |at| at.elapsed());
        let (pointer, moved) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.delta() != vec2(0.0, 0.0)));
        let near = pointer.is_some_and(|at| at.y <= screen.top() + 2.0 || (since < BAR_FOR && bar.expand(6.0).contains(at)));
        if near || (moved && !in_control) || control == Control::Waiting {
            self.screen.stirred = Some(Instant::now());
        }
        let since = self.screen.stirred.map_or(BAR_FOR, |at| at.elapsed());
        let shown = since < BAR_FOR;

        self.picture(ui, fit(screen, picture.as_ref()), picture.as_ref(), 0, control, &name, shown.then_some(bar));
        if shown {
            ui.ctx().request_repaint_after(BAR_FOR.saturating_sub(since));
            ui.painter().rect_filled(bar, CornerRadius::same(28), DARK.paper);
            BODY.paint(ui, bar.min + vec2(20.0, 16.0), &label, Color32::WHITE, words + 1.0);
            let left = bar.left() + 20.0 + words + 14.0;
            let ask = Rect::from_min_size(pos2(left, bar.top() + 6.0), vec2(first, BUTTON));
            let leave = Rect::from_min_size(pos2(ask.right() + 14.0, ask.top()), vec2(second, BUTTON));
            if pale_button(ui, ask, action) {
                if control == Control::No { self.ask_control(user) } else { self.release_control() }
            }
            if pale_button(ui, leave, &t().leave_full_screen) {
                self.set_full(ui.ctx(), false);
            }
        } else if !in_control {
            ui.ctx().set_cursor_icon(eframe::egui::CursorIcon::None);
        }
        true
    }

    // ---------- Over everything, for whoever lends the mouse ----------

    /// The strip that says who is in control and takes it back, always on top.
    pub fn control_strip(&mut self, ui: &mut Ui, view: &View) {
        let (Some((user, _)), Some(shown)) = (self.client.screen.lent(), &self.screen.shown) else { return };
        let name = person(view, &user).map(|p| p.name.clone()).unwrap_or_default();
        let width = strip_width(ui, &name, false).max(strip_width(ui, &name, true)).ceil();
        let scale = ui.input(|i| i.viewport().native_pixels_per_point).unwrap_or(1.0);
        let (left, top) = shown.monitor.origin;
        let middle = (left as f32 + shown.monitor.width as f32 / 2.0) / scale;
        let builder = ViewportBuilder::default()
            .with_title("Vozerio")
            .with_position(pos2((middle - width / 2.0).round(), top as f32 / scale + 6.0))
            .with_inner_size(vec2(width, STRIP))
            .with_decorations(false)
            .with_resizable(false)
            .with_transparent(!self.opaque)
            .with_has_shadow(false)
            .with_taskbar(false)
            .with_active(false)
            .with_always_on_top()
            .with_window_type(X11WindowType::Utility);
        let (client, opaque) = (self.client.clone(), self.opaque);
        ui.ctx().show_viewport_deferred(ViewportId::from_hash_of("control strip"), builder, move |ui, _| {
            let Some((_, hold)) = client.screen.lent() else { return };
            let paused = hold == Some(Hold::OwnerActive);
            let all = ui.max_rect();
            if opaque {
                ui.painter().rect_filled(all, 0, DARK.paper);
            }
            if strip(ui, all.center().x, all.top(), &name, paused) {
                if let Err(e) = client.allow_control(None) {
                    tracing::error!("taking the mouse back: {e:#}");
                }
                ui.ctx().request_repaint_of(ViewportId::ROOT);
            }
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        });
    }
}

/// The owner's computer with the strip over it, to compare with the design.
#[cfg(feature = "demo")]
pub fn demo_desktop(ui: &Ui, picture: &TextureHandle, paused: bool) {
    let all = ui.max_rect();
    let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
    ui.painter().add(RectShape::filled(all, 0, Color32::WHITE).with_texture(picture.id(), whole));
    strip(ui, all.center().x, all.top() + 6.0, "Caio", paused);
}

/// The largest place for the picture inside `area`, in the middle.
fn fit(area: Rect, picture: Option<&TextureHandle>) -> Rect {
    let size = picture.map_or(vec2(16.0, 10.0), |p| p.resolution_vec2());
    let scale = (area.width() / size.x).min(area.height() / size.y).max(0.0);
    let size = (size * scale).round();
    Rect::from_min_size((area.center() - size / 2.0).round(), size)
}

/// A light button on something always dark, in both modes.
fn pale_button(ui: &Ui, rect: Rect, text: &str) -> bool {
    let response = clickable(ui, rect, ("pale", text), text);
    ui.painter().rect_filled(rect, CornerRadius::same(14), LIGHT.ground);
    highlight(ui, &response, rect, 14, LIGHT.ink);
    let y = rect.center().y - BODY.line_height() / 2.0;
    BODY.paint_centered(ui, rect.center().x, y, text, LIGHT.ink, rect.width() + 4.0);
    response.clicked()
}

fn strip_text(name: &str, paused: bool) -> String {
    if paused { t().control_paused.clone() } else { fill(&t().in_control, &[("name", name)]) }
}

fn stop_width(ui: &Ui) -> f32 {
    button_width(ui, &t().stop).max(96.0)
}

const SHORTCUT: &str = "Ctrl+Alt+Esc";

fn strip_width(ui: &Ui, name: &str, paused: bool) -> f32 {
    let words = BODY.width(ui, &strip_text(name, paused)).ceil();
    let shortcut = if paused { 0.0 } else { SMALL.width(ui, SHORTCUT).ceil() + 14.0 };
    20.0 + 12.0 + 14.0 + words + 14.0 + shortcut + stop_width(ui) + 10.0
}

/// Returns whether the owner wants the mouse back.
fn strip(ui: &Ui, x: f32, top: f32, name: &str, paused: bool) -> bool {
    let width = strip_width(ui, name, paused);
    let rect = Rect::from_min_size(pos2((x - width / 2.0).round(), top), vec2(width, STRIP));
    ui.painter().rect_filled(rect, CornerRadius::same(28), DARK.paper);
    ui.painter().circle_filled(pos2(rect.left() + 26.0, rect.center().y), 6.0, VOICES[1]);
    let text = strip_text(name, paused);
    let end = BODY.paint(ui, rect.min + vec2(46.0, 16.0), &text, Color32::WHITE, f32::INFINITY).right();
    if !paused {
        SMALL.paint(ui, pos2(end.ceil() + 14.0, rect.top() + 18.0), SHORTCUT, Color32::WHITE, f32::INFINITY);
    }
    let stop = stop_width(ui);
    let button = Rect::from_min_size(pos2(rect.right() - 10.0 - stop, rect.top() + 6.0), vec2(stop, BUTTON));
    pale_button(ui, button, &t().stop)
}
