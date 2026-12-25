//! Ajustes: sensibilidade sobre a própria voz, aparelhos e modo escuro.

use super::{column, title_top};
use crate::{
    shape,
    theme::*,
    ui::{App, LEVEL_MAX, Layout, Screen, Side, meter},
    widgets::*,
};
use eframe::egui::{
    Align, Area, CornerRadius, CursorIcon, Id, Key, Order, Rect, Role, ScrollArea, Sense, Stroke, Theme, Ui,
    UiBuilder, WidgetInfo, pos2, vec2,
};
use std::{
    sync::{atomic::Ordering::Relaxed, mpsc},
    time::{Duration, Instant},
};
use vozerio_client_core::{View, audio};
use vozerio_protocol::{ClientMsg, MAX_NAME_CHARS};

const OPTION: f32 = 44.0;

impl App {
    pub fn settings(&mut self, ui: &mut Ui, layout: Layout, view: &View) {
        let in_call = view.snapshot.current_group.is_some();
        self.listen(in_call);
        let p = pal(ui.ctx());
        let col = column(layout);
        let top = title_top(layout);
        let (x, width, right) = (col.left(), col.width(), col.right());
        TITLE.paint(ui, pos2(x, top), "Ajustes", p.ink, width - 80.0);
        self.own_shape(ui, view, pos2(right - 32.0, top + 19.0));

        HEAD.paint(ui, pos2(x, top + 62.0), "Sensibilidade", p.ink, width);
        let hint = "Só passa o que for mais alto que a marca.";
        BODY.paint(ui, pos2(x, top + 94.0), hint, p.soft, width);
        self.sensitivity(ui, Rect::from_min_size(pos2(x, top + 126.0), vec2(width, 44.0)));

        let row = |y: f32| Rect::from_min_size(pos2(x, y), vec2(width, 52.0));
        self.device_row(ui, row(top + 190.0), Side::Microphone, layout.pane);
        self.device_row(ui, row(top + 242.0), Side::Output, layout.pane);

        let hearing = self.client.audio.hear_myself.load(Relaxed);
        let text = if hearing { "Parar de ouvir" } else { "Ouvir minha voz" };
        if button(ui, pos2(x, top + 318.0), text, Kind::Light).clicked() {
            self.client.audio.hear_myself.store(!hearing, Relaxed);
        }

        let dark = ui.ctx().theme() == Theme::Dark;
        HEAD.paint(ui, pos2(x, top + 388.0), "Modo escuro", p.ink, width - 60.0);
        if toggle(ui, pos2(right - 48.0, top + 388.0), dark, "Modo escuro").clicked() {
            self.profile.settings.dark = Some(!dark);
            set_dark(ui.ctx(), Some(!dark));
            self.save();
        }

        if self.bottom_call_bar(ui, layout, view).is_none() {
            self.account(ui, x, width, layout.pane.bottom() - 64.0);
        }
    }

    /// A própria forma reage à voz; clicar nela copia o ID.
    fn own_shape(&mut self, ui: &mut Ui, view: &View, at: eframe::egui::Pos2) {
        let me = shape::of(&self.me());
        shape::paint(ui, Id::unique("eu nos ajustes"), at, 48.0, me, self.own_voice(view));
        let id = self.id_text();
        let zone = Rect::from_center_size(at, vec2(56.0, 56.0));
        let response = clickable(ui, zone, "meu ID", "Copiar o meu ID").on_hover_text(format!(
            "Seu ID é {id}. Clique para copiar.\nEle fica em {}. Guarde uma cópia desse arquivo para não \
             perder seus servidores, e não o envie a ninguém.",
            self.profile.key_path().display()
        ));
        if response.clicked() {
            ui.ctx().copy_text(id);
            self.toast("ID copiado.");
        }
    }

    /// Nome e endereço: o que o desenho não mostra, mas continua precisando de um lugar.
    fn account(&mut self, ui: &mut Ui, x: f32, width: f32, y: f32) {
        if !self.editing_name {
            let name = button(ui, pos2(x, y), "Mudar nome", Kind::Text);
            let address = button(ui, pos2(name.rect.right() + 28.0, y), "Trocar de endereço", Kind::Text)
                .on_hover_text(format!("Você está em {}", self.address));
            if name.clicked() {
                self.editing_name = true;
                self.name = self.profile.settings.name.clone();
            }
            if address.clicked() {
                self.go(Screen::Home);
                self.client.disconnect();
            }
            return;
        }
        let p = pal(ui.ctx());
        let save_width = button_width(ui, "Salvar");
        let width = width.min(360.0);
        let field = Rect::from_min_size(pos2(x, y - 4.0), vec2(width - save_width - 12.0, 52.0));
        ui.painter().rect_filled(field, CornerRadius::same(14), p.ground);
        let text = Rect::from_min_size(field.min + vec2(16.0, 12.0), vec2(field.width() - 32.0, HEAD.line_height()));
        let focus = ui.memory(|m| m.focused().is_none());
        let spec = FieldSpec {
            id: "nome",
            label: "Como te chamam?",
            hint: "Seu nome",
            limit: MAX_NAME_CHARS,
            focus,
            align: Align::Min,
        };
        let entered = edit(ui, text, &mut self.name, HEAD, &spec);
        let save = button(ui, pos2(field.right() + 12.0, y), "Salvar", Kind::Full);
        if (save.clicked() || entered) && self.save_name() {
            self.client.send(ClientMsg::SetName(self.name.clone()));
            self.editing_name = false;
            self.toast("Nome mudado.");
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

    /// A barra azul é a voz de agora; a marca é o corte.
    fn sensitivity(&mut self, ui: &mut Ui, area: Rect) {
        let p = pal(ui.ctx());
        let id = Id::unique("corte");
        let response = ui.interact(area, id, Sense::click_and_drag()).on_hover_cursor(CursorIcon::PointingHand);
        let mut position = meter(self.profile.settings.gate);
        response.widget_info(|| WidgetInfo::slider(true, f64::from(position), "Sensibilidade"));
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
        let p = pal(ui.ctx());
        let settings = &self.profile.settings;
        let devices = &self.devices;
        let (label, list, chosen, default) = match side {
            Side::Microphone => {
                ("Microfone", &devices.microphones, &settings.microphone, &devices.default_microphone)
            }
            Side::Output => ("Onde você ouve", &devices.outputs, &settings.speaker, &devices.default_output),
        };
        let picked = chosen.as_ref().and_then(|id| list.iter().find(|d| d.id == *id));
        let waiting = self.scan_at.is_none() || (self.scan.is_some() && list.is_empty() && default.is_none());
        let name = match (picked, default) {
            (Some(d), _) => d.name.clone(),
            (None, Some(name)) => name.clone(),
            _ if waiting && !cfg!(feature = "demo") => "Procurando".to_owned(),
            _ => "Nenhum encontrado".to_owned(),
        };
        let system = match default {
            Some(name) => format!("O padrão do sistema ({name})"),
            None => "O padrão do sistema".to_owned(),
        };
        let selected = picked.map(|d| d.id.clone());
        let mut options: Vec<(Option<String>, String)> = vec![(None, system)];
        options.extend(list.iter().map(|d| (Some(d.id.clone()), d.name.clone())));

        let row = clickable(ui, rect, ("aparelho", label), &format!("{label}: {name}"));
        highlight(ui, &row, rect.expand2(vec2(12.0, 0.0)), 14, p.ink);
        let y = rect.center().y;
        HEAD.paint(ui, pos2(rect.left(), y - HEAD.line_height() / 2.0), label, p.ink, rect.width() * 0.5);
        Icon::Down.paint(ui, pos2(rect.right() - 8.0, y), 16.0, p.soft);
        let at = y - BODY.line_height() / 2.0;
        BODY.paint_right(ui, rect.right() - 24.0, at, &name, p.soft, rect.width() * 0.45);

        if self.menu != Some(side) {
            if row.clicked() {
                self.menu = Some(side);
            }
            return;
        }

        // O teste de som mora junto da escolha de onde ouvir.
        let chime = side == Side::Output;
        let shown = (options.len() + usize::from(chime)).min(7);
        let size = vec2(rect.width().min(360.0), OPTION * shown as f32 + 16.0);
        let below = rect.bottom() + 4.0;
        let top = if below + size.y <= pane.bottom() - 8.0 { below } else { rect.top() - 4.0 - size.y };
        let menu = Rect::from_min_size(pos2(rect.right() - size.x, top), size);
        let mut choice = None;
        let mut play = false;
        Area::new(Id::unique("aparelhos")).order(Order::Foreground).fixed_pos(menu.min).show(ui.ctx(), |ui| {
            card(ui.painter(), menu, 14, p.paper, p.line);
            let inner = menu.shrink(8.0);
            ui.set_clip_rect(inner);
            ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    let item = |ui: &mut Ui, id: &str, text: &str, color, mark: bool| {
                        let (rect, _) = ui.allocate_exact_size(vec2(inner.width(), OPTION), Sense::hover());
                        let pick = clickable(ui, rect, ("opção", id), text);
                        pick.widget_info(|| WidgetInfo::selected(Role::Button, true, mark, text));
                        highlight(ui, &pick, rect, 10, p.ink);
                        if mark {
                            ui.painter().circle_filled(pos2(rect.right() - 14.0, rect.center().y), 4.0, BLUE);
                        }
                        let at = pos2(rect.left() + 12.0, rect.center().y - BODY.line_height() / 2.0);
                        BODY.paint(ui, at, text, color, rect.width() - 40.0);
                        pick.clicked()
                    };
                    for (id, text) in &options {
                        if item(ui, id.as_deref().unwrap_or("padrão"), text, p.ink, *id == selected) {
                            choice = Some(id.clone());
                        }
                    }
                    if chime {
                        play = item(ui, "teste", "Tocar um som de teste", p.soft, false);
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
        if let Some(id) = choice {
            match side {
                Side::Microphone => self.profile.settings.microphone = id,
                Side::Output => self.profile.settings.speaker = id,
            }
            let settings = &self.profile.settings;
            self.client.audio.choose_devices(settings.microphone.clone(), settings.speaker.clone());
            self.menu = None;
            self.save();
        } else if outside || row.clicked() {
            self.menu = None;
        }
    }
}

