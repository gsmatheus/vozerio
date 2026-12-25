//! Uma tela por função, com as medidas do Figma. Cada uma serve para as três larguras de janela.

mod call;
mod entry;
mod forms;
mod home;
mod mini;
mod server;
mod settings;

pub use home::SIDE;
pub use mini::Mini;

use crate::ui::{Layout, Mode};
use eframe::egui::{Rect, pos2, vec2};

/// A coluna do meio: 640 de largura, ou o que couber com 20 de margem.
fn column(layout: Layout) -> Rect {
    let pane = layout.pane;
    let width = (pane.width() - 40.0).min(640.0);
    let left = (pane.center().x - width / 2.0).round();
    Rect::from_min_size(pos2(left, pane.top()), vec2(width, pane.height()))
}

/// Onde os títulos começam.
fn title_top(layout: Layout) -> f32 {
    layout.pane.top() + if layout.mode == Mode::Wide { 112.0 } else { 84.0 }
}
