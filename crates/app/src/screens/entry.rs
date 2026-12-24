//! Do primeiro uso até a conexão: nome, endereço, servidor trocado e primeiro servidor.

use crate::{
    mark::{self, Look, Mark},
    theme::*,
    ui::{App, Screen},
    widgets::*,
};
use eframe::egui::{Rect, Shape, Stroke, Ui, UiBuilder, pos2, vec2};
use vozerio_client_core::{Status, View};
use vozerio_protocol::{ClientMsg, MAX_NAME_CHARS, ServerColor};

/// Metade direita das telas de entrada.
fn right_panel(ui: &Ui, left: f32) -> Rect {
    let full = ui.max_rect();
    Rect::from_min_max(pos2(full.left() + left, full.top()), full.max)
}

impl App {
    /// Painel com a marca da pessoa e o ID dela.
    fn own_mark_panel(&mut self, ui: &mut Ui) {
        let panel = right_panel(ui, 600.0);
        let painter = ui.painter().with_clip_rect(panel);
        painter.rect_filled(panel, 0, color(ServerColor::Ipe));
        let center = pos2(panel.center().x, panel.center().y - 10.0);
        Mark::from_id(&self.me()).paint(&painter, center, 700.0, Look::Speaking, INK, 0.0);
        let id = self.id_text();
        let text = format!("Seu ID: {id}");
        let at = pos2(panel.center().x - BODY.width(ui, &text) / 2.0, panel.bottom() - 72.0);
        let response = link(ui, at, &text, BODY, INK, false).on_hover_text(format!(
            "Clique para copiar. O ID fica em {}. Guarde uma cópia desse arquivo para não perder seus \
             servidores, e não o envie a ninguém.",
            self.profile.key_path().display()
        ));
        if response.clicked() {
            ui.ctx().copy_text(id);
            self.toast("ID copiado.");
        }
    }

    pub fn welcome(&mut self, ui: &mut Ui) {
        self.own_mark_panel(ui);
        let at = ui.max_rect().min + vec2(40.0, 150.0);
        let title = TITLE.paint(ui, at, "Esta é a\nsua marca", INK);
        let text = "Ela nasceu agora, do ID único deste computador. É por ela que as pessoas vão reconhecer \
                    você. Sem e-mail e sem senha.";
        let text = BODY.paint_in(ui, pos2(at.x, title.bottom() + 18.0), text, INK, 460.0, 9);
        let spec = name_field(self.opened);
        let field = field(ui, pos2(at.x, text.bottom() + 36.0), &mut self.name, &spec);
        let start = button(ui, pos2(at.x, field.rect.bottom() + 36.0), "Começar", Kind::Full);
        if (start.clicked() || field.submitted) && self.save_name() && self.profile.settings.known_servers.len() == 1
        {
            // Quem apagou o nome, mas já conhece um servidor, não precisa repetir o endereço.
            self.connect();
        }
    }

    pub fn address_screen(&mut self, ui: &mut Ui, status: &Status) {
        let connecting = *status == Status::Connecting;
        meeting_point(ui, connecting);

        let at = ui.max_rect().min + vec2(40.0, 150.0);
        let title = TITLE.paint(ui, at, "Onde vocês\nse encontram?", INK);
        let text = "Digite o endereço que passaram para você. O Vozerio guarda e conecta sozinho da próxima vez.";
        let text = BODY.paint_in(ui, pos2(at.x, title.bottom() + 18.0), text, INK, 460.0, 9);
        let spec = FieldSpec {
            id: "endereço",
            label: "Endereço",
            hint: "voz.exemplo.com",
            width: 460.0,
            limit: 200,
            focus: self.opened,
        };
        let field = field(ui, pos2(at.x, text.bottom() + 36.0), &mut self.address, &spec);
        let row = pos2(at.x, field.rect.bottom() + 36.0);
        if connecting {
            let waiting = ui.add_enabled_ui(false, |ui| button(ui, row, "Conectando", Kind::Full)).inner;
            let cancel = pos2(waiting.rect.right() + 14.0, row.y);
            if button(ui, cancel, "Cancelar", Kind::Outline).clicked() {
                self.client.disconnect();
            }
            return;
        }
        if button(ui, row, "Conectar", Kind::Full).clicked() || field.submitted {
            self.address = self.address.trim().to_owned();
            if self.address.is_empty() {
                self.toast("Digite o endereço do servidor.");
            } else {
                self.profile.settings.server = self.address.clone();
                self.save();
                self.connect();
            }
        }
        if let Status::Failed(reason) = status {
            BODY.paint_in(ui, pos2(at.x, row.y + BUTTON_HEIGHT + 24.0), reason, INK, 460.0, 4);
        }
    }

    pub fn server_changed(&mut self, ui: &mut Ui, view: &View) {
        let Status::ServerChanged { known, seen } = &view.status else { return };
        let panel = right_panel(ui, 640.0);
        ui.painter().rect_filled(panel, 0, PEPPER);
        let x = panel.center().x;
        let top = panel.center().y - 400.0;
        for (print, label, y) in [(known, "Da última vez", 60.0), (seen, "Agora", 400.0)] {
            let mark = print_mark(print);
            mark.paint(ui.painter(), pos2(x, top + y + 165.0), 330.0, Look::Open, PAPER, 0.0);
            GROUP.paint_centered(ui, x, top + y + 296.0, label, PAPER, 400.0);
        }

        let at = ui.max_rect().min + vec2(40.0, 150.0);
        let title = TITLE.paint(ui, at, "Este não é o\nmesmo servidor", INK);
        let text = format!(
            "O computador que respondeu em {} não é o da última vez. Pode ser uma reinstalação, ou alguém se \
             passando por ele.",
            self.address
        );
        let text = BODY.paint_in(ui, pos2(at.x, title.bottom() + 18.0), &text, INK, 500.0, 5);
        let ask = "Pergunte a quem cuida do servidor antes de continuar.";
        let ask = BODY.paint_in(ui, pos2(at.x, text.bottom() + 18.0), ask, INK, 500.0, 2);
        let row = pos2(at.x, ask.bottom() + 36.0);
        let no = button(ui, row, "Não conectar", Kind::Full);
        if no.clicked() {
            self.client.disconnect();
        }
        if button(ui, pos2(no.rect.right() + 14.0, row.y), "Confiar neste agora", Kind::Outline).clicked() {
            self.profile.settings.known_servers.insert(self.address.clone(), seen.clone());
            self.save();
            self.connect();
        }
    }

    pub fn first_use(&mut self, ui: &mut Ui, view: &View) {
        let full = ui.max_rect();
        let middle = full.center().x;
        let halves = [
            Rect::from_min_max(full.min, pos2(middle, full.bottom())),
            Rect::from_min_max(pos2(middle, full.top()), full.max),
        ];
        for (i, half) in halves.into_iter().enumerate() {
            let create = i == 0;
            let fill = color(if create { ServerColor::Erva } else { ServerColor::Ceu });
            ui.painter().rect_filled(half, 0, fill);
            let top = half.bottom() - 434.0;
            let shape = if create { mark::TOME } else { mark::ROSA };
            let center = pos2(half.left() + 149.0, top - 151.0);
            shape.paint(ui.painter(), center, 330.0, Look::Closed, INK, 0.0);

            let (title, text, button_text) = if create {
                ("Crie um\nservidor", "Um lugar para a sua turma conversar.", "Criar servidor")
            } else {
                ("Entre com\num convite", "Cole o código que mandaram para você.", "Entrar no servidor")
            };
            let x = half.left() + 40.0;
            let title = TITLE.paint(ui, pos2(x, top), title, INK);
            let text = BODY.paint_in(ui, pos2(x, title.bottom() + 16.0), text, INK, 420.0, 2);
            let at = pos2(x, text.bottom() + 36.0);
            let field = if create {
                let spec = FieldSpec {
                    id: "nome do servidor",
                    label: "Nome do servidor",
                    hint: "Os de Sempre",
                    width: 480.0,
                    limit: MAX_NAME_CHARS,
                    focus: self.opened,
                };
                field(ui, at, &mut self.server_name, &spec)
            } else {
                let spec = FieldSpec {
                    id: "convite",
                    label: "Código do convite",
                    hint: "K7QF2MXR9T",
                    width: 480.0,
                    limit: 20,
                    focus: false,
                };
                let field = field(ui, at, &mut self.invite, &spec);
                self.invite = self.invite.to_uppercase();
                field
            };
            let go = button(ui, pos2(x, field.rect.bottom() + 36.0), button_text, Kind::Full);
            if go.clicked() || field.submitted {
                if create { self.create_server(view) } else { self.join_server(view) }
            }
        }
        self.own_badge(ui);
    }

    /// A pessoa conectada: nome, marca, endereço e saída.
    pub fn profile_screen(&mut self, ui: &mut Ui) {
        self.own_mark_panel(ui);
        if back(ui, "Início") {
            return self.go(Screen::Home);
        }
        let full = ui.max_rect();
        let at = full.min + vec2(40.0, 150.0);
        let title = TITLE.paint(ui, at, "Esta é a\nsua marca", INK);
        let field = field(ui, pos2(at.x, title.bottom() + 36.0), &mut self.name, &name_field(self.opened));
        let row = pos2(at.x, field.rect.bottom() + 36.0);
        let changed = self.name.trim() != self.profile.settings.name;
        let save = ui.add_enabled_ui(changed, |ui| button(ui, row, "Mudar nome", Kind::Full)).inner;
        if (save.clicked() || (field.submitted && changed)) && self.save_name() {
            self.client.send(ClientMsg::SetName(self.name.clone()));
            self.toast("Nome mudado.");
        }
        if button(ui, pos2(save.rect.right() + 14.0, row.y), "Ajustar o som", Kind::Outline).clicked() {
            return self.go(Screen::Sound);
        }

        let bottom = full.bottom();
        SMALL.paint(ui, pos2(at.x, bottom - 144.0), "Conectado em", INK_SOFT);
        GROUP.paint_in(ui, pos2(at.x, bottom - 119.0), &self.address, INK, 500.0, 1);
        if link(ui, pos2(at.x, bottom - 72.0), "Trocar de endereço", BODY, INK, true).clicked() {
            self.go(Screen::Home);
            self.client.disconnect();
        }
    }

    /// Ajustes, nome e marca, no topo do Início.
    pub fn own_badge(&mut self, ui: &mut Ui) {
        let full = ui.max_rect();
        let y = full.top() + TOP_BAR / 2.0;
        let right = full.right() - 150.0;
        let name = BODY.layout(ui, &self.profile.settings.name, INK, 300.0, 1);
        let name_x = right - 52.0 - 12.0 - name.size().x;
        let settings = pos2(name_x - 12.0 - 11.0, y);
        let zone = Rect::from_center_size(settings, vec2(36.0, 36.0));
        let sound = clickable(ui, zone, "ajustes", "Ajustar o som").on_hover_text("Ajustar o som");
        if sound.hovered() || sound.has_focus() {
            ui.painter().circle_filled(settings, 18.0, INK.gamma_multiply(0.1));
        }
        Icon::Settings.paint(ui, settings, 22.0, INK);

        let zone = Rect::from_min_max(pos2(name_x - 4.0, full.top()), pos2(right, full.top() + TOP_BAR));
        let me = clickable(ui, zone, "você", "Seu nome e sua marca").on_hover_text("Seu nome e sua marca");
        let at = pos2(name_x, y - BODY.line_height() / 2.0);
        if me.hovered() || me.has_focus() {
            ui.painter().hline(name_x..=name_x + name.size().x, y + 9.0, Stroke::new(1.0, INK));
        }
        ui.painter().galley(at, name, INK);
        Mark::from_id(&self.me()).paint(ui.painter(), pos2(right - 26.0, y), 52.0, Look::Open, INK, 0.0);
        if sound.clicked() {
            self.go(Screen::Sound);
        } else if me.clicked() {
            self.go(Screen::Profile);
        }
    }
}

fn name_field(focus: bool) -> FieldSpec<'static> {
    FieldSpec {
        id: "nome",
        label: "Como te chamam?",
        hint: "Seu nome",
        width: 460.0,
        limit: MAX_NAME_CHARS,
        focus,
    }
}

fn print_mark(print: &str) -> Mark {
    #[cfg(feature = "demo")]
    if let Ok(n) = print.parse::<u8>() {
        let mut id = [0; 32];
        id[0] = n;
        return Mark::from_id(&id);
    }
    Mark::from_id(print.as_bytes())
}

/// O servidor no meio, repassando as vozes. Enquanto conecta, as ondas andam até ele.
fn meeting_point(ui: &mut Ui, moving: bool) {
    let panel = right_panel(ui, 600.0);
    ui.scope_builder(UiBuilder::new().max_rect(panel), |ui| {
        ui.set_clip_rect(panel);
        ui.painter().rect_filled(panel, 0, color(ServerColor::Ceu));
        let origin = panel.center() - vec2(340.0, 400.0);
        let center = origin + vec2(340.0, 410.0);
        let phase = if moving { ui.input(|i| i.time * 9.0 % std::f64::consts::TAU) as f32 } else { 0.0 };
        let people = [
            (mark::LIA, vec2(150.0, 220.0)),
            (mark::CAIO, vec2(540.0, 190.0)),
            (mark::BETO, vec2(130.0, 610.0)),
            (mark::NARA, vec2(545.0, 620.0)),
        ];
        for (shape, at) in people {
            let at = origin + at;
            let (length, along) = ((center - at).length(), (center - at).normalized());
            let points = (0..=180).map(|i| {
                let f = i as f32 / 180.0;
                let wave = 9.0
                    * (phase - f * std::f32::consts::PI * 9.0).sin()
                    * (f * std::f32::consts::PI).sin();
                at + along * (90.0 + (length - 190.0) * f) + along.rot90() * wave
            });
            ui.painter().add(Shape::line(points.collect(), Stroke::new(3.0, INK)));
            shape.paint(ui.painter(), at, 190.0, Look::Open, INK, 0.0);
        }
        ui.painter().circle_filled(center, 85.0, INK);
        let y = center.y - GROUP.line_height() / 2.0;
        GROUP.paint_centered(ui, center.x, y, "Vozerio", color(ServerColor::Ceu), 160.0);
    });
}
