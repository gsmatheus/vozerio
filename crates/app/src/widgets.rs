//! Peças que se repetem nas telas: botões, campos, chave e a barra da janela.

use crate::theme::*;
use eframe::egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Id, IdSalt, Key, Painter, Pos2, Rect, Response, Role, Sense,
    Stroke, StrokeKind, TextBuffer, TextEdit, Ui, UiBuilder, Vec2, ViewportCommand, WidgetInfo, pos2,
    viewport::ResizeDirection, vec2,
};
use std::{fmt::Debug, hash::Hash};

pub const BUTTON: f32 = 44.0;
const RADIUS: u8 = 14;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// Fundo de tinta.
    Full,
    /// Fundo claro.
    Light,
    /// Fundo do papel, para botões sobre áreas já claras.
    Paper,
    /// Só o texto.
    Text,
}

/// Região clicável com nome para leitores de tela.
pub fn clickable(ui: &Ui, rect: Rect, id: impl Hash + Debug, label: &str) -> Response {
    let response = ui.interact(rect, ui.scope_id().with(IdSalt::new(id)), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    if enabled { response.on_hover_cursor(CursorIcon::PointingHand) } else { response }
}

/// O "Realce" do desenho: a tinta aparece de leve quando o mouse ou o foco chegam.
pub fn highlight(ui: &Ui, response: &Response, rect: Rect, radius: u8, over: Color32) {
    let hot = ui.is_enabled() && (response.hovered() || response.has_focus());
    let t = ui.ctx().animate_bool_with_time(response.id.with("realce"), hot, 0.12);
    if t > 0.0 {
        ui.painter().rect_filled(rect, CornerRadius::same(radius), over.gamma_multiply(0.1 * t));
    }
}

pub fn button_width(ui: &Ui, text: &str) -> f32 {
    (BODY.width(ui, text) + 40.0).round()
}

/// Botão com o canto de cima em `pos`, do tamanho do texto.
pub fn button(ui: &Ui, pos: Pos2, text: &str, kind: Kind) -> Response {
    let width = if kind == Kind::Text { BODY.width(ui, text) } else { button_width(ui, text) };
    button_in(ui, Rect::from_min_size(pos, vec2(width, BUTTON)), text, kind)
}

pub fn button_in(ui: &Ui, rect: Rect, text: &str, kind: Kind) -> Response {
    let p = pal(ui.ctx());
    let response = clickable(ui, rect, ("botão", text), text);
    let (fill, ink, over) = match kind {
        Kind::Full => (Some(p.ink), p.paper, p.paper),
        Kind::Light => (Some(p.ground), p.ink, p.ink),
        Kind::Paper => (Some(p.paper), p.ink, p.ink),
        Kind::Text => (None, p.soft, p.ink),
    };
    if let Some(fill) = fill {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS), fill);
    }
    let around = if kind == Kind::Text { rect.expand2(vec2(10.0, 0.0)) } else { rect };
    highlight(ui, &response, around, RADIUS, over);
    if response.has_focus() {
        let focus = around.expand(3.0);
        ui.painter().rect_stroke(focus, CornerRadius::same(RADIUS + 3), Stroke::new(2.0, BLUE), StrokeKind::Inside);
    }
    let y = rect.center().y - BODY.line_height() / 2.0;
    BODY.paint_centered(ui, rect.center().x, y, text, ink, rect.width() + 4.0);
    response
}

/// Chave de ligar e desligar, 48 x 28.
pub fn toggle(ui: &Ui, pos: Pos2, on: bool, label: &str) -> Response {
    let p = pal(ui.ctx());
    let rect = Rect::from_min_size(pos, vec2(48.0, 28.0));
    let response = clickable(ui, rect.expand(6.0), ("chave", label), label);
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, label));
    let t = ui.ctx().animate_bool_with_time(response.id.with("chave"), on, 0.15);
    ui.painter().rect_filled(rect, CornerRadius::same(14), p.soft.lerp_to_gamma(BLUE, t));
    if response.has_focus() {
        ui.painter().rect_stroke(rect.expand(3.0), CornerRadius::same(17), Stroke::new(2.0, BLUE), StrokeKind::Inside);
    }
    let knob = pos2(rect.left() + 14.0 + 20.0 * t, rect.center().y);
    ui.painter().circle_filled(knob, 10.0, p.paper);
    response
}

pub struct FieldSpec<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub hint: &'a str,
    pub limit: usize,
    /// O campo pede o cursor agora.
    pub focus: bool,
    pub align: Align,
}

/// Texto editável sem moldura, com o cursor do desenho. Devolve `true` no Enter.
pub fn edit(ui: &mut Ui, rect: Rect, value: &mut String, t: Type, spec: &FieldSpec) -> bool {
    let p = pal(ui.ctx());
    if value.is_empty() && !spec.hint.is_empty() {
        let color = p.soft;
        match spec.align {
            Align::Center => t.paint_centered(ui, rect.center().x, rect.top(), spec.hint, color, rect.width()),
            Align::Max => t.paint_right(ui, rect.right(), rect.top(), spec.hint, color, rect.width()),
            Align::Min => t.paint(ui, rect.min, spec.hint, color, rect.width()),
        };
    }
    let ink = p.ink;
    let mut layouter = |ui: &Ui, text: &dyn TextBuffer, _: f32| t.layout(ui, text.as_str(), ink, f32::INFINITY, 1000);
    let output = ui
        .scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            TextEdit::singleline(value)
                .id(Id::unique(spec.id))
                .frame(Frame::NONE)
                .margin(Vec2::ZERO)
                .desired_width(rect.width())
                .align(Align2([spec.align, Align::TOP]))
                .char_limit(spec.limit)
                .layouter(&mut layouter)
                .show(ui)
        })
        .inner;
    let response = &output.response.response;
    response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, spec.label));
    if spec.focus {
        response.request_focus();
    }
    if response.has_focus()
        && let Some(range) = output.cursor_range
        && blink(ui, response, value)
    {
        let caret = output.galley.pos_from_cursor(range.primary).translate(output.galley_pos.to_vec2());
        // No fim do texto o cursor respira; no meio, fica entre as letras.
        let at_end = !value.is_empty() && caret.left() >= output.galley_pos.x + output.galley.size().x - 1.0;
        let x = caret.left() + if at_end { 3.0 } else { -1.0 };
        let height = (t.size * 0.94).round();
        let bar = Rect::from_min_size(pos2(x, rect.center().y - height / 2.0), vec2(2.0, height));
        ui.painter().rect_filled(bar, 0, ink);
    }
    response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}

/// O cursor pisca, mas fica aceso enquanto a pessoa digita.
fn blink(ui: &Ui, response: &Response, value: &str) -> bool {
    if cfg!(feature = "demo") {
        return true;
    }
    let now = ui.input(|i| i.time);
    let key = response.id.with("piscar");
    let (seen, since) =
        ui.data(|d| d.get_temp::<(String, f64)>(key)).filter(|(v, _)| v == value).unwrap_or((value.into(), now));
    ui.data_mut(|d| d.insert_temp(key, (seen, since)));
    ui.ctx().request_repaint_after_secs(0.25);
    (now - since) % 1.1 < 0.65
}

/// Arrastar move a janela; dois cliques maximizam. Vem antes da tela, para os botões ficarem por cima.
pub fn drag_area(ui: &Ui, rect: Rect) {
    let response = ui.interact(rect, Id::unique("mover janela"), Sense::click_and_drag());
    if response.double_clicked() {
        toggle_maximized(ui);
    } else if response.drag_started() {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

fn toggle_maximized(ui: &Ui) {
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximized));
}

#[derive(Clone, Copy, Default)]
pub struct Bar {
    /// `None` não mostra as setas; senão, se dá para voltar e para avançar.
    pub arrows: Option<(bool, bool)>,
    pub mini: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum BarAction {
    Back,
    Forward,
    Mini,
}

/// Barra da janela: voltar e avançar de um lado, tamanhos do outro.
pub fn window_bar(ui: &Ui, full: Rect, bar: Bar) -> Option<BarAction> {
    let p = pal(ui.ctx());
    let mut action = None;
    let button = |x: f32, label: &str, enabled: bool| {
        let rect = Rect::from_min_size(pos2(x, full.top() + 7.0), vec2(34.0, 34.0));
        let response = clickable(ui, rect, ("janela", label), label).on_hover_text(label);
        if enabled {
            highlight(ui, &response, rect, RADIUS, p.ink);
        }
        (rect.center(), enabled && response.clicked())
    };
    if let Some((back, forward)) = bar.arrows {
        for (x, label, icon, on, what) in [
            (12.0, "Voltar", Icon::Back, back, BarAction::Back),
            (48.0, "Avançar", Icon::Arrow, forward, BarAction::Forward),
        ] {
            let (center, clicked) = button(full.left() + x, label, on);
            icon.paint(ui, center, 20.0, if on { p.ink } else { p.line });
            if clicked {
                action = Some(what);
            }
        }
    }
    let (center, clicked) = button(full.right() - 46.0, "Fechar", true);
    Icon::Close.paint(ui, center, 16.0, p.soft);
    if clicked {
        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
    }
    let (center, clicked) = button(full.right() - 82.0, "Maximizar", true);
    Icon::Maximize.paint(ui, center, 16.0, p.soft);
    if clicked {
        toggle_maximized(ui);
    }
    let (center, clicked) = button(full.right() - 118.0, "Minimizar", true);
    Icon::Minimize.paint(ui, center, 16.0, p.soft);
    if clicked {
        ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
    }
    if bar.mini {
        let (center, clicked) = button(full.right() - 160.0, "Janela mini", true);
        Icon::Mini.paint(ui, center, 34.0, p.soft);
        if clicked {
            action = Some(BarAction::Mini);
        }
    }
    action
}

/// Bordas para mudar o tamanho, já que a janela não usa a moldura do sistema.
pub fn resize_borders(ui: &Ui, r: Rect) {
    if ui.input(|i| i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)) {
        return;
    }
    use ResizeDirection::*;
    let (edge, corner) = (5.0, 14.0);
    let (l, t, rt, b) = (r.left(), r.top(), r.right(), r.bottom());
    let zones = [
        (North, CursorIcon::ResizeVertical, [l, t, rt, t + edge]),
        (South, CursorIcon::ResizeVertical, [l, b - edge, rt, b]),
        (West, CursorIcon::ResizeHorizontal, [l, t, l + edge, b]),
        (East, CursorIcon::ResizeHorizontal, [rt - edge, t, rt, b]),
        (NorthWest, CursorIcon::ResizeNwSe, [l, t, l + corner, t + corner]),
        (NorthEast, CursorIcon::ResizeNeSw, [rt - corner, t, rt, t + corner]),
        (SouthWest, CursorIcon::ResizeNeSw, [l, b - corner, l + corner, b]),
        (SouthEast, CursorIcon::ResizeNwSe, [rt - corner, b - corner, rt, b]),
    ];
    for (direction, cursor, [x0, y0, x1, y1]) in zones {
        let zone = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
        let response = ui.interact(zone, Id::unique(("borda", direction as u8)), Sense::drag()).on_hover_cursor(cursor);
        if response.drag_started() {
            ui.ctx().send_viewport_cmd(ViewportCommand::BeginResize(direction));
        }
    }
}

/// Cartão solto por cima da tela, com sombra: listas de aparelhos e a janela mini.
pub fn card(painter: &Painter, rect: Rect, radius: u8, fill: Color32, line: Color32) {
    let shadow = eframe::egui::Shadow {
        offset: [0, 10],
        blur: 32,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0x1A, 0x1F, 0x29, 41),
    };
    painter.add(shadow.as_shape(rect, CornerRadius::same(radius)));
    painter.rect_filled(rect, CornerRadius::same(radius), fill);
    painter.rect_stroke(rect, CornerRadius::same(radius), Stroke::new(1.0, line), StrokeKind::Inside);
}
