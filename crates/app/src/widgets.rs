//! Peças que se repetem nas telas: botões, campos, topo da janela e faixa do microfone.

use crate::theme::*;
use eframe::egui::{
    Color32, CornerRadius, CursorIcon, Frame, Id, IdSalt, Key, Mesh, Painter, Pos2, Rect, Response, Sense, Shape, Stroke,
    StrokeKind, TextBuffer, TextEdit, Ui, UiBuilder, Vec2, ViewportCommand, WidgetInfo, Role, pos2,
    viewport::ResizeDirection, vec2,
};
use std::{fmt::Debug, hash::Hash};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Full,
    Outline,
}

pub const BUTTON_HEIGHT: f32 = 57.0;

pub fn button_width(ui: &Ui, text: &str) -> f32 {
    BODY.width(ui, text) + 56.0
}

pub fn button(ui: &mut Ui, pos: Pos2, text: &str, kind: Kind) -> Response {
    button_in(ui, pos, text, kind, INK, PAPER)
}

/// Botão em pílula. `ink` é a cor cheia e `on_ink`, a do texto sobre ela.
pub fn button_in(ui: &mut Ui, pos: Pos2, text: &str, kind: Kind, ink: Color32, on_ink: Color32) -> Response {
    let rect = Rect::from_min_size(pos, vec2(button_width(ui, text), BUTTON_HEIGHT));
    let response = clickable(ui, rect, (text, pos.round().x as i32, pos.round().y as i32), text);
    let enabled = ui.is_enabled();
    let hot = enabled && response.hovered();
    let radius = CornerRadius::same(29);
    let painter = ui.painter();
    if response.has_focus() {
        painter.rect_stroke(rect.expand(4.0), CornerRadius::same(33), Stroke::new(2.0, ink), StrokeKind::Inside);
    }
    let color = match kind {
        Kind::Full if !enabled => {
            // O egui já clareia o que está desativado.
            painter.rect_filled(rect, radius, ink.gamma_multiply(0.2));
            ink
        }
        Kind::Full => {
            painter.rect_filled(rect, radius, if hot { ink.gamma_multiply(0.86) } else { ink });
            on_ink
        }
        Kind::Outline => {
            if hot {
                painter.rect_filled(rect, radius, ink.gamma_multiply(0.12));
            }
            painter.rect_stroke(rect, radius, Stroke::new(2.0, ink), StrokeKind::Inside);
            ink
        }
    };
    BODY.paint(ui, rect.min + vec2(28.0, 15.9), text, color);
    response
}

/// Região clicável com nome para leitores de tela.
pub fn clickable(ui: &Ui, rect: Rect, id: impl Hash + Debug, label: &str) -> Response {
    let response = ui.interact(rect, ui.scope_id().with(IdSalt::new(id)), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    if enabled { response.on_hover_cursor(CursorIcon::PointingHand) } else { response }
}

/// Texto clicável; o sublinhado fixo marca ações, e o que surge no mouse marca caminhos.
pub fn link(ui: &Ui, pos: Pos2, text: &str, t: Type, color: Color32, underlined: bool) -> Response {
    let rect = t.paint(ui, pos, text, color);
    let response = clickable(ui, rect, (text, pos.round().x as i32, pos.round().y as i32), text);
    if underlined || response.hovered() || response.has_focus() {
        let y = rect.center().y + t.size * 0.52;
        let width = if underlined && response.hovered() { 2.0 } else { 1.0 };
        ui.painter().hline(rect.x_range(), y, Stroke::new(width, color));
    }
    response
}

pub fn back(ui: &Ui, label: &str) -> bool {
    let at = ui.max_rect().min + vec2(40.0, 78.0);
    let width = 36.0 + BODY.width(ui, label);
    let rect = Rect::from_min_size(at, vec2(width, BODY.line_height()));
    Icon::Back.paint(ui, at + vec2(12.0, 12.6), 24.0, INK);
    BODY.paint(ui, at + vec2(36.0, 0.0), label, INK);
    let response = clickable(ui, rect.expand(6.0), "voltar", label);
    if response.hovered() || response.has_focus() {
        ui.painter().hline(at.x + 36.0..=rect.right(), rect.bottom() - 2.0, Stroke::new(1.0, INK));
    }
    response.clicked()
}

pub struct Field {
    pub rect: Rect,
    /// A pessoa apertou Enter.
    pub submitted: bool,
}

pub struct FieldSpec<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub hint: &'a str,
    pub width: f32,
    pub limit: usize,
    pub focus: bool,
}

/// Campo com rótulo em cima e linha embaixo.
pub fn field(ui: &mut Ui, pos: Pos2, value: &mut String, spec: &FieldSpec) -> Field {
    let label = SMALL.paint(ui, pos, spec.label, INK);
    let at = pos2(pos.x, label.bottom() + 10.0);
    let submitted = edit(ui, at, value, SUBTITLE, spec);
    let bottom = at.y + SUBTITLE.line_height() + 13.0;
    let line = Rect::from_min_max(pos2(pos.x, bottom - 3.0), pos2(pos.x + spec.width, bottom));
    ui.painter().rect_filled(line, 0, INK);
    Field { rect: Rect::from_min_max(pos, line.max), submitted }
}

/// Nome em tamanho de título, sem moldura. A letra diminui para o texto caber.
pub fn giant_field(ui: &mut Ui, pos: Pos2, value: &mut String, spec: &FieldSpec) -> Field {
    let shown = if value.is_empty() { spec.hint } else { value.as_str() };
    let t = GIANT.fitting(ui, &shown.replace(' ', "\u{a0}"), spec.width - 30.0, 1);
    let height = GIANT.line_height();
    let at = pos + vec2(0.0, (height - t.line_height()) / 2.0);
    let submitted = edit(ui, at, value, t, spec);
    Field { rect: Rect::from_min_size(pos, vec2(spec.width, height)), submitted }
}

fn edit(ui: &mut Ui, pos: Pos2, value: &mut String, t: Type, spec: &FieldSpec) -> bool {
    let rect = Rect::from_min_size(pos, vec2(spec.width, t.line_height()));
    if value.is_empty() {
        t.paint_in(ui, pos, spec.hint, INK.gamma_multiply(0.3), spec.width, 1);
    }
    let mut layouter =
        |ui: &Ui, text: &dyn TextBuffer, _: f32| t.layout(ui, text.as_str(), INK, f32::INFINITY, usize::MAX);
    let output = ui
        .scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            TextEdit::singleline(value)
                .id(Id::unique(spec.id))
                .frame(Frame::NONE)
                .margin(Vec2::ZERO)
                .desired_width(spec.width)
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
        let (width, gap) = if t.size > SUBTITLE.size { (t.size / 112.0 * 6.0, 10.0) } else { (3.0, 6.0) };
        let caret = output.galley.pos_from_cursor(range.primary).translate(output.galley_pos.to_vec2());
        // No fim do texto o cursor respira; no meio, fica entre as letras.
        let at_end = !value.is_empty() && caret.left() >= output.galley_pos.x + output.galley.size().x - 1.0;
        let x = caret.left() + if at_end { gap } else { 0.0 };
        let height = t.size * if t.size > SUBTITLE.size { 0.93 } else { 1.0 };
        let size = vec2(width, height);
        ui.painter().rect_filled(Rect::from_min_size(pos2(x, caret.center().y - height / 2.0), size), 0, INK);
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

/// Faz a janela inteira crescer ou encolher junto com o desenho.
pub fn scale_window(ui: &Ui) {
    let ctx = ui.ctx();
    let native = ctx.native_pixels_per_point().unwrap_or(1.0);
    let size = ctx.viewport_rect().size() * ctx.pixels_per_point() / native;
    let zoom = (size / DESIGN).min_elem().clamp(0.3, 6.0);
    if size.min_elem() > 1.0 && (zoom - ctx.zoom_factor()).abs() > 0.002 {
        ctx.set_zoom_factor(zoom);
    }
}

/// Arrastar pelo topo move a janela. Vem antes da tela, para os botões ficarem por cima.
pub fn drag_area(ui: &Ui) {
    let full = ui.max_rect();
    let top = Rect::from_min_size(full.min, vec2(full.width(), TOP_BAR));
    let response = ui.interact(top, Id::unique("mover janela"), Sense::click_and_drag());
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

/// Nome do app e botões da janela. Devolve `true` ao clicar no nome.
pub fn top_bar(ui: &Ui, controls: Color32, brand_clickable: bool) -> bool {
    let full = ui.max_rect();
    let y = full.top() + TOP_BAR / 2.0;
    let at = pos2(full.left() + 40.0, y - BODY.line_height() / 2.0);
    let clicked = if brand_clickable {
        link(ui, at, "Vozerio", BRAND, INK, false).on_hover_text("Ver todos os servidores").clicked()
    } else {
        BRAND.paint(ui, at, "Vozerio", INK);
        false
    };
    let buttons = [(Icon::Close, "Fechar"), (Icon::Maximize, "Maximizar"), (Icon::Minimize, "Minimizar")];
    for (i, (icon, label)) in buttons.into_iter().enumerate() {
        let center = pos2(full.right() - 33.0 - 38.0 * i as f32, y);
        let response = clickable(ui, Rect::from_center_size(center, vec2(34.0, 34.0)), label, label);
        if response.hovered() || response.has_focus() {
            ui.painter().circle_filled(center, 17.0, controls.gamma_multiply(0.14));
        }
        icon.paint(ui, center, 18.0, controls);
        if response.clicked() {
            match icon {
                Icon::Close => ui.ctx().send_viewport_cmd(ViewportCommand::Close),
                Icon::Maximize => toggle_maximized(ui),
                _ => ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true)),
            }
        }
    }
    clicked
}

/// Bordas para mudar o tamanho, já que a janela não usa a moldura do sistema.
pub fn resize_borders(ui: &Ui) {
    if ui.input(|i| i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)) {
        return;
    }
    use ResizeDirection::*;
    let r = ui.max_rect();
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

/// Curva suave pelos pontos dados (Catmull-Rom), como no desenho das ondas.
pub fn smooth(points: &[Pos2]) -> Vec<Pos2> {
    const STEPS: usize = 6;
    let last = points.len().saturating_sub(1);
    let mut out = Vec::with_capacity(last * STEPS + 1);
    for i in 0..last {
        let [a, b, c, d] = [i.saturating_sub(1), i, i + 1, (i + 2).min(last)].map(|n| points[n].to_vec2());
        for step in 0..STEPS {
            let t = step as f32 / STEPS as f32;
            let p = 2.0 * b
                + (c - a) * t
                + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t
                + (3.0 * b - a - 3.0 * c + d) * t * t * t;
            out.push((p * 0.5).to_pos2());
        }
    }
    out.extend(points.last());
    out
}

/// Preenche entre duas linhas com os mesmos x, com bordas suaves.
pub fn band(painter: &Painter, top: &[Pos2], bottom: &[Pos2], color: Color32) {
    let feather = 0.5 / painter.pixels_per_point();
    let mut mesh = Mesh::default();
    for (i, (t, b)) in top.iter().zip(bottom).enumerate() {
        for (p, shift, color) in [
            (t, -feather, Color32::TRANSPARENT),
            (t, feather, color),
            (b, -feather, color),
            (b, feather, Color32::TRANSPARENT),
        ] {
            mesh.colored_vertex(*p + vec2(0.0, shift), color);
        }
        if i > 0 {
            let n = i as u32 * 4;
            for lane in 0..3 {
                mesh.add_triangle(n - 4 + lane, n + lane, n - 3 + lane);
                mesh.add_triangle(n + lane, n + 1 + lane, n - 3 + lane);
            }
        }
    }
    painter.add(mesh);
}

pub enum Voice<'a> {
    /// Volumes recentes, de 0 a 1.
    Live(&'a [f32]),
    Silent,
    Offline,
}

pub struct Strip<'a> {
    pub title: &'a str,
    pub hint: &'a str,
    pub voice: Voice<'a>,
    pub color: Color32,
}

#[derive(Default)]
pub struct StripClicks {
    pub mic: bool,
    pub sound: bool,
    pub leave: bool,
}

pub const STRIP_HEIGHT: f32 = 124.0;

/// Faixa do microfone, no pé da conversa.
pub fn mic_strip(ui: &mut Ui, strip: &Strip) -> StripClicks {
    let full = ui.max_rect();
    let rect = Rect::from_min_max(pos2(full.left(), full.bottom() - STRIP_HEIGHT), full.max);
    let open = matches!(strip.voice, Voice::Live(_));
    // A borda de cima empurra o conteúdo da faixa vazada.
    let y = rect.center().y + if open { 0.0 } else { 1.5 };
    let ink = if open { PAPER } else { INK };
    if open {
        ui.painter().rect_filled(rect, 0, INK);
    } else {
        ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(rect.width(), 3.0)), 0, INK);
    }

    let left = rect.left() + 40.0;
    let (icon, size) = (if open { Icon::Mic } else { Icon::MicOff }, 32.4);
    icon.paint(ui, pos2(left + size / 2.0, y), size, ink);
    let text_x = left + size + 18.0;
    let title = BODY_STRONG.paint(ui, pos2(text_x, y - 24.1), strip.title, ink);
    let hint = SMALL.paint(ui, pos2(text_x, title.bottom() + 2.0), strip.hint, ink);
    let texts = title.union(hint);
    let mic_rect = Rect::from_min_max(pos2(left, texts.top()), texts.max).expand(10.0);
    let mic = clickable(ui, mic_rect, "microfone", strip.title);
    if mic.hovered() || mic.has_focus() {
        ui.painter().rect_filled(mic_rect, CornerRadius::same(16), ink.gamma_multiply(0.1));
    }

    let leave_x = rect.right() - 40.0 - button_width(ui, "Sair do grupo");
    let at = pos2(leave_x, y - BUTTON_HEIGHT / 2.0);
    let leave = button_in(ui, at, "Sair do grupo", Kind::Outline, ink, strip.color);
    let phones = pos2(leave_x - 32.0 - 15.0, y);
    let sound = clickable(ui, Rect::from_center_size(phones, vec2(48.0, 48.0)), "som", "Ajustar o som")
        .on_hover_text("Ajustar o som");
    if sound.hovered() || sound.has_focus() {
        ui.painter().circle_filled(phones, 24.0, ink.gamma_multiply(0.1));
    }
    Icon::Headphones.paint(ui, phones, 30.0, ink);

    let (x0, x1) = (texts.right() + 32.0, phones.x - 15.0 - 32.0);
    match strip.voice {
        Voice::Live(levels) if levels.len() > 1 => {
            let step = (x1 - x0) / (levels.len() - 1) as f32;
            let side = |sign: f32| -> Vec<Pos2> {
                let at = |(i, g): (usize, &f32)| pos2(x0 + i as f32 * step, y + sign * (2.0 + 36.0 * g).min(38.0));
                smooth(&levels.iter().enumerate().map(at).collect::<Vec<_>>())
            };
            band(ui.painter(), &side(-1.0), &side(1.0), strip.color);
        }
        Voice::Offline => {
            let dots = ((x1 - x0 - 4.0) / 16.0) as usize;
            for i in 0..=dots {
                let x = x0 + 2.0 + i as f32 * 16.0;
                round_line(ui.painter(), pos2(x, y), pos2(x + 2.0, y), 3.0, ink);
            }
        }
        _ => round_line(ui.painter(), pos2(x0 + 2.0, y), pos2(x1 - 2.0, y), 3.0, ink),
    }
    StripClicks { mic: mic.clicked(), sound: sound.clicked(), leave: leave.clicked() }
}

fn round_line(painter: &Painter, a: Pos2, b: Pos2, width: f32, color: Color32) {
    painter.add(Shape::line_segment([a, b], Stroke::new(width, color)));
    painter.circle_filled(a, width / 2.0, color);
    painter.circle_filled(b, width / 2.0, color);
}
