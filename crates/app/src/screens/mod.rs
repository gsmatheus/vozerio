//! One module per part of the app, with the Figma measurements.

mod dialogs;
mod mini;
mod narrow;
mod onboarding;
mod room;
mod screen;
mod settings;
mod sidebar;

pub use dialogs::Dialog;
pub use mini::Mini;
pub use onboarding::Step;
pub use screen::Screens;
#[cfg(feature = "demo")]
pub use screen::demo_desktop;

use crate::{
    i18n::t,
    ui::{App, Mode, Stage},
};
use eframe::egui::{Rect, Ui, pos2, vec2};
use vozerio_client_core::View;
use vozerio_protocol::{GroupInfo, ServerInfo};

/// What is beside the sidebar, or the whole of a narrow window.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Page {
    #[default]
    Rooms,
    Settings,
    /// The narrow window's list of groups and actions.
    Menu,
}

/// Width of the sidebar.
const SIDE: f32 = 264.0;

/// The name of a room. The server creates the first one with a fixed name, shown here in the
/// person's language.
pub fn room_name<'a>(server: &ServerInfo, room: &'a GroupInfo) -> &'a str {
    let first = server.groups.iter().map(|g| g.id).min() == Some(room.id);
    if first && room.name == "General" { &t().first_room } else { &room.name }
}

impl App {
    pub fn screens(&mut self, ui: &mut Ui, full: Rect, view: &View, stage: Stage) {
        match stage {
            Stage::Name => self.name_step(ui, full, view),
            Stage::Address => self.address_step(ui, full, view),
            Stage::Changed => self.changed_step(ui, full, view),
            Stage::Connecting => self.connecting_step(ui, full, view),
            Stage::Start(step) => self.start_step(ui, full, view, step),
            Stage::Main if self.mode == Mode::Narrow => self.narrow(ui, full, view),
            Stage::Main => {
                // The menu only exists in a narrow window.
                if self.page == Page::Menu {
                    self.page = Page::Rooms;
                }
                let side = Rect::from_min_size(full.min, vec2(SIDE, full.height()));
                let pane = Rect::from_min_max(pos2(side.right(), full.top()), full.max);
                self.sidebar(ui, view, side);
                if self.page == Page::Settings {
                    self.settings(ui, view, pane);
                } else {
                    self.room_view(ui, view, pane);
                }
            }
        }
    }
}
