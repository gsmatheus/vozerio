//! The mini window: only the shapes and your own microphone, on top of everything else.

use crate::{
    i18n::t,
    shape,
    theme::*,
    ui::{App, current},
    widgets::*,
};
use eframe::egui::{
    Context, Id, Key, Modifiers, Rect, Sense, Ui, Vec2, ViewportCommand, WindowLevel, pos2, vec2,
};
use vozerio_client_core::View;
use vozerio_protocol::Participant;

/// Room around the pill, for the shadow.
const MARGIN: f32 = 24.0;
const HEIGHT: f32 = 82.0;
const MOST: usize = 3;

/// What it takes to put the window back as it was.
pub struct Mini {
    size: Vec2,
    maximized: bool,
    /// Width already asked of the system.
    width: f32,
}

/// 316 with three people, as designed.
fn pill_width(people: usize) -> f32 {
    29.0 + 58.0 * people as f32 + 113.0
}

impl App {
    pub fn enter_mini(&mut self, ctx: &Context) {
        let (inner, maximized) =
            ctx.input(|i| (i.viewport().inner_rect, i.viewport().maximized.unwrap_or(false)));
        let size = inner.map_or(DESIGN, |r| r.size());
        if maximized {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
        }
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(vec2(100.0, HEIGHT + 2.0 * MARGIN)));
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::AlwaysOnTop));
        self.mini = Some(Mini { size, maximized, width: 0.0 });
    }

    pub fn leave_mini(&mut self, ctx: &Context) {
        let Some(mini) = self.mini.take() else { return };
        self.leaving_mini = 8;
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::Normal));
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(SMALLEST));
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(mini.size));
        if mini.maximized {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
        }
    }

    pub fn mini_window(&mut self, ui: &mut Ui, view: &View) {
        let Some((_, group)) = current(view) else { return };
        let p = pal(ui.ctx());
        let mut others: Vec<&Participant> =
            group.participants.iter().filter(|x| x.speaker != view.speaker).collect();
        // Without room for everyone, whoever is talking comes first.
        if others.len() > MOST {
            others.sort_by_key(|x| !self.voice(view, x).speaking);
        }
        let shown = others.len().min(MOST);
        let width = pill_width(shown);
        if let Some(mini) = &mut self.mini
            && mini.width != width
        {
            mini.width = width;
            let size = vec2(width + 2.0 * MARGIN, HEIGHT + 2.0 * MARGIN);
            ui.ctx().send_viewport_cmd(ViewportCommand::InnerSize(size));
        }

        let origin = ui.max_rect().min + vec2(MARGIN, MARGIN);
        let pill = Rect::from_min_size(origin, vec2(width, HEIGHT));
        let drag = ui.interact(pill, Id::unique("move mini"), Sense::click_and_drag());
        card(ui.painter(), pill, 40, p.paper, p.line);
        for (i, person) in others.iter().take(shown).enumerate() {
            let at = pos2(origin.x + 49.0 + 58.0 * i as f32, origin.y + 41.0);
            let id = Id::unique(("in mini", person.speaker));
            shape::paint(ui, id, at, 40.0, shape::of(&person.user), self.voice(view, person));
            let zone = Rect::from_center_size(at, vec2(48.0, 48.0));
            ui.interact(zone, id.with("name"), Sense::hover()).on_hover_text(&person.name);
        }

        let x = origin.x + 29.0 + 58.0 * shown as f32;
        self.small_mic(ui, view, pos2(x + 22.0, origin.y + 41.0), p.ground);
        let expand = Rect::from_min_size(pos2(x + 62.0, origin.y + 24.0), vec2(34.0, 34.0));
        let open = clickable(ui, expand, "open window", &t().open_window).on_hover_text(&t().open_window);
        highlight(ui, &open, expand, 12, p.ink);
        Icon::Maximize.paint(ui, expand.center(), 16.0, p.soft);

        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::M)) {
            self.toggle_mute();
        }
        let escape = ui.input(|i| i.key_pressed(Key::Escape));
        if open.clicked() || escape || drag.double_clicked() {
            self.leave_mini(ui.ctx());
        } else if drag.drag_started() {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pill_as_designed() {
        assert_eq!(pill_width(3), 316.0);
    }
}
