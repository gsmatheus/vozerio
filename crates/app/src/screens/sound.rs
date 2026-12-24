//! Som: a sensibilidade é uma linha desenhada em cima da própria voz.

use crate::{
    theme::*,
    ui::{App, LEVEL_MAX, Screen, Side},
    widgets::*,
};
use eframe::egui::{
    Area, CornerRadius, CursorIcon, Id, Key, Order, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo,
    pos2, vec2,
};
use std::{
    sync::{atomic::Ordering::Relaxed, mpsc},
    time::{Duration, Instant},
};
use vozerio_client_core::{View, audio};
use vozerio_protocol::ServerColor;

const GRAPH: f32 = 290.0;
const SAMPLES: usize = 131;

impl App {
    pub fn sound(&mut self, ui: &mut Ui, view: &View) {
        let in_call = view.snapshot.current_group.is_some();
        self.listen(in_call);
        if back(ui, if in_call { "Voltar" } else { "Início" }) {
            return self.go(if in_call { Screen::Call } else { Screen::Home });
        }
        let full = ui.max_rect();
        TITLE.paint(ui, full.min + vec2(40.0, 122.0), "Fale alguma coisa", INK);
        let text = "Arraste a linha até o barulho do quarto ficar abaixo dela. Só passa o que estiver acima.";
        BODY.paint_in(ui, full.min + vec2(40.0, 200.0), text, INK, 900.0, 2);

        // O que sobra de altura vai para o gráfico.
        let graph = Rect::from_min_max(full.min + vec2(0.0, 252.0), pos2(full.right(), full.bottom() - 258.0));
        self.gate_graph(ui, graph);

        let y = full.bottom() - 214.0;
        let right = pos2(full.left() + 700.0, y);
        self.device_field(ui, pos2(full.left() + 40.0, y), Side::Microphone);
        self.device_field(ui, right, Side::Output);

        let y = full.bottom() - 92.0;
        let hearing = self.client.audio.hear_myself.load(Relaxed);
        let text = if hearing { "Parar de ouvir" } else { "Ouvir minha voz" };
        if button(ui, pos2(full.left() + 40.0, y), text, Kind::Outline).clicked() {
            self.client.audio.hear_myself.store(!hearing, Relaxed);
        }
        if button(ui, pos2(right.x, y), "Tocar um som de teste", Kind::Outline).clicked() {
            self.client.audio.play_chime();
        }
    }

    /// Fora de uma conversa, abre os aparelhos só para esta tela, e mantém a lista deles em dia.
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
                Err(e) => self.toast(format!("O som não abriu: {e:#}")),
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

    fn gate_graph(&mut self, ui: &mut Ui, area: Rect) {
        let id = Id::unique("corte");
        let response = ui.interact(area, id, Sense::click_and_drag()).on_hover_cursor(CursorIcon::ResizeVertical);
        let mut position = (self.profile.settings.gate / LEVEL_MAX).sqrt();
        response.widget_info(|| WidgetInfo::slider(true, f64::from(position), "Cortar o que estiver abaixo"));
        let before = position;
        if (response.dragged() || response.clicked())
            && let Some(at) = response.interact_pointer_pos()
        {
            position = (area.bottom() - at.y) / area.height();
        }
        if self.menu.is_none() {
            let step = |key| ui.input(|i| i.num_presses(key)) as f32 * 0.02;
            position += step(Key::ArrowUp) - step(Key::ArrowDown);
        }
        if position != before {
            position = position.clamp(0.0, 0.95);
            self.profile.settings.gate = position * position * LEVEL_MAX;
            self.client.audio.set_gate(self.profile.settings.gate);
        }
        if response.drag_stopped() || (position != before && !response.dragged()) {
            self.save();
        }

        ui.painter().rect_filled(area, 0, color(ServerColor::Ceu));
        let line = area.bottom() - position * area.height();
        let levels = self.levels(SAMPLES);
        let step = area.width() / (levels.len() - 1) as f32;
        let top = area.height() * (GRAPH - 16.0) / GRAPH;
        let point = |(i, l): (usize, &f32)| {
            pos2(area.left() + i as f32 * step, area.bottom() - (l * area.height()).min(top))
        };
        let wave = smooth(&levels.iter().enumerate().map(point).collect::<Vec<_>>());
        let floor: Vec<_> = wave.iter().map(|p| pos2(p.x, area.bottom())).collect();
        let above = Rect::from_min_max(area.min, pos2(area.right(), line));
        let below = Rect::from_min_max(pos2(area.left(), line), area.max);
        band(&ui.painter().with_clip_rect(above), &wave, &floor, INK);
        band(&ui.painter().with_clip_rect(below), &wave, &floor, INK.gamma_multiply(0.28));

        let bar = Rect::from_min_size(pos2(area.left(), line), vec2(area.width(), 3.0));
        ui.painter().rect_filled(bar, 0, INK);
        let width = SMALL.width(ui, "Arraste") + 36.0;
        let handle = Rect::from_center_size(pos2(area.right() - 40.0 - width / 2.0, line + 1.0), vec2(width, 37.0));
        if response.hovered() || response.dragged() {
            ui.painter().rect_filled(handle.expand(3.0), CornerRadius::same(22), INK);
        }
        ui.painter().rect_filled(handle, CornerRadius::same(19), INK);
        SMALL.paint(ui, handle.min + vec2(18.0, 8.0), "Arraste", PAPER);
    }

    fn device_field(&mut self, ui: &mut Ui, at: eframe::egui::Pos2, side: Side) {
        const WIDTH: f32 = 540.0;
        let settings = &self.profile.settings;
        let (label, icon, list, chosen, default) = match side {
            Side::Microphone => {
                let d = &self.devices;
                ("Microfone", Icon::Mic, &d.microphones, &settings.microphone, &d.default_microphone)
            }
            Side::Output => {
                let d = &self.devices;
                ("Onde você ouve", Icon::Headphones, &d.outputs, &settings.speaker, &d.default_output)
            }
        };
        let picked = chosen.as_ref().and_then(|id| list.iter().find(|d| d.id == *id));
        let waiting = self.scan_at.is_none() || (self.scan.is_some() && *list == Vec::new() && default.is_none());
        let name = match (picked, default) {
            (Some(d), _) => d.name.clone(),
            (None, Some(name)) => name.clone(),
            _ if waiting && !cfg!(feature = "demo") => "Procurando".to_owned(),
            _ => "Nenhum encontrado".to_owned(),
        };

        BODY.paint(ui, at, label, INK_SOFT);
        let row = Rect::from_min_size(at + vec2(0.0, 37.2), vec2(WIDTH, GROUP.line_height() + 15.0));
        let y = row.top() + GROUP.line_height() / 2.0;
        icon.paint(ui, pos2(row.left() + 13.0, y), 26.0, INK);
        GROUP.paint_in(ui, pos2(row.left() + 40.0, row.top()), &name, INK, WIDTH - 40.0 - 38.0, 1);
        Icon::Down.paint(ui, pos2(row.right() - 12.0, y), 24.0, INK);
        let line = Rect::from_min_max(pos2(row.left(), row.bottom() - 3.0), row.max);
        ui.painter().rect_filled(line, 0, INK);
        let zone = Rect::from_min_max(at, row.max);
        let open = clickable(ui, zone, ("aparelho", label), &format!("{label}: {name}"));
        if open.hovered() || open.has_focus() {
            ui.painter().rect_filled(row, 0, INK.gamma_multiply(0.06));
        }
        if self.menu != Some(side) {
            if open.clicked() {
                self.menu = Some(side);
            }
            return;
        }

        let system = match default {
            Some(name) => format!("O padrão do sistema ({name})"),
            None => "O padrão do sistema".to_owned(),
        };
        let options: Vec<(Option<String>, String)> = std::iter::once((None, system))
            .chain(list.iter().map(|d| (Some(d.id.clone()), d.name.clone())))
            .collect();
        let selected = picked.map(|d| d.id.clone());
        let height = 48.0 * options.len().min(8) as f32 + 6.0;
        let list = Rect::from_min_size(pos2(row.left(), row.top() - 8.0 - height), vec2(WIDTH, height));
        let mut choice = None;
        Area::new(Id::unique("aparelhos")).order(Order::Foreground).fixed_pos(list.min).show(ui.ctx(), |ui| {
            ui.painter().rect_filled(list, 0, PAPER);
            ui.painter().rect_stroke(list, 0, Stroke::new(3.0, INK), StrokeKind::Inside);
            ui.set_clip_rect(list.shrink(3.0));
            ui.scope_builder(eframe::egui::UiBuilder::new().max_rect(list.shrink(3.0)), |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    for (id, name) in &options {
                        let (row, _) = ui.allocate_exact_size(vec2(WIDTH - 6.0, 48.0), Sense::hover());
                        let pick = clickable(ui, row, ("opção", id), name);
                        let hot = pick.hovered() || pick.has_focus();
                        if hot {
                            ui.painter().rect_filled(row, 0, INK);
                        }
                        let ink = if hot { PAPER } else { INK };
                        let t = if *id == selected { BRAND } else { BODY };
                        t.paint_in(ui, row.min + vec2(16.0, 11.4), name, ink, WIDTH - 40.0, 1);
                        if pick.clicked() {
                            choice = Some(id.clone());
                        }
                    }
                });
            });
        });
        let outside = ui.input(|i| {
            i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !list.contains(p) && !zone.contains(p))
        });
        if let Some(id) = choice {
            match side {
                Side::Microphone => self.profile.settings.microphone = id,
                Side::Output => self.profile.settings.speaker = id,
            }
            let settings = &self.profile.settings;
            self.client.audio.choose_devices(settings.microphone.clone(), settings.speaker.clone());
            self.menu = None;
            self.save();
        } else if outside || open.clicked() {
            self.menu = None;
        }
    }
}
