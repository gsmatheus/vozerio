//! Antes da conversa: o nome, e o que pode acontecer no caminho até o servidor.

use super::forms::{Big, big_field};
use crate::{
    shape::{self, Voice},
    theme::*,
    ui::{App, Layout, current},
    widgets::*,
};
use eframe::egui::{Align, Id, Rect, Ui, pos2, vec2};
use std::time::Instant;
use vozerio_client_core::{Status, View};
use vozerio_protocol::MAX_NAME_CHARS;

/// Título centralizado, em duas linhas na janela estreita. Devolve quanto ele empurra o resto.
fn heading(ui: &Ui, x: f32, y: f32, text: &str, width: f32) -> f32 {
    let block = TITLE.paint_block(ui, x, y, text, pal(ui.ctx()).ink, width - 32.0);
    block.height() - TITLE.line_height()
}

/// Meio da janela e o quanto o desenho, feito com 640 de altura, desce nela.
fn centered(layout: Layout) -> (f32, f32, f32) {
    let pane = layout.pane;
    let shift = ((pane.height() - DESIGN.y) / 2.0).max(-24.0);
    (pane.center().x.round(), pane.top() + shift, (pane.width() - 40.0).min(480.0))
}

impl App {
    pub fn welcome(&mut self, ui: &mut Ui, layout: Layout) {
        let p = pal(ui.ctx());
        let (x, top, width) = centered(layout);
        let me = shape::of(&self.me());
        shape::paint(ui, Id::unique("eu na chegada"), pos2(x, top + 225.0), 132.0, me, Voice::default());
        BODY.paint_centered(ui, x, top + 327.0, "Como te chamam?", p.soft, width);

        let field = Rect::from_min_size(pos2(x - width / 2.0, top + 355.0), vec2(width, TITLE.line_height()));
        // O cursor começa no nome e volta para ele se nada mais o tiver.
        let focus = self.opened || ui.memory(|m| m.focused().is_none());
        let spec = FieldSpec {
            id: "nome na chegada",
            label: "Como te chamam?",
            hint: "Seu nome",
            limit: MAX_NAME_CHARS,
            focus,
            align: Align::Center,
        };
        let entered = edit(ui, field, &mut self.name, TITLE, &spec);
        let start = Rect::from_min_size(pos2(x - 55.0, top + 417.0), vec2(110.0, BUTTON));
        if (button_in(ui, start, "Começar", Kind::Full).clicked() || entered)
            && self.save_name()
            && self.profile.settings.known_servers.len() == 1
        {
            // Quem apagou o nome, mas já conhece um servidor, não precisa repetir o endereço.
            self.connect();
        }

        let id = self.id_text();
        let text = format!("Seu ID é {id}");
        let y = layout.pane.bottom() - 52.0;
        let zone = Rect::from_center_size(pos2(x, y + 10.0), vec2(SMALL.width(ui, &text) + 24.0, 32.0));
        let response = clickable(ui, zone, "meu ID", "Copiar o meu ID").on_hover_text("Clique para copiar");
        highlight(ui, &response, zone, 10, p.ink);
        SMALL.paint_centered(ui, x, y, &text, p.soft, layout.pane.width());
        if response.clicked() {
            ui.ctx().copy_text(id);
            self.toast("ID copiado.");
        }
    }

    pub fn address_screen(&mut self, ui: &mut Ui, layout: Layout, status: &Status) {
        let p = pal(ui.ctx());
        let (x, top, width) = centered(layout);
        let connecting = *status == Status::Connecting;
        let me = shape::of(&self.me());
        // Os ecos saindo mostram que está chamando o servidor.
        let voice = Voice { speaking: connecting, ..Default::default() };
        shape::paint(ui, Id::unique("eu chamando"), pos2(x, top + 176.0), 96.0, me, voice);
        let top = top + heading(ui, x, top + 260.0, "Onde vocês se encontram?", layout.pane.width());
        let text = "Digite o endereço que passaram para você. O Vozerio guarda e conecta sozinho da próxima vez.";
        let block = BODY.paint_block(ui, x, top + 310.0, text, p.soft, width);

        // Na janela estreita o texto ocupa mais linhas e empurra o campo.
        let field_top = (top + 384.0).max(block.bottom() + 24.0);
        let field = Rect::from_min_size(pos2(x - width / 2.0, field_top), vec2(width, 60.0));
        let big = Big {
            id: "endereço",
            label: "Endereço do servidor",
            hint: "voz.exemplo.com",
            limit: 200,
            focus: self.opened,
            action: if connecting { "Cancelar" } else { "Conectar" },
            kind: if connecting { Kind::Paper } else { Kind::Full },
        };
        let pressed = big_field(ui, field, &mut self.address, &big);
        if connecting {
            if pressed {
                self.client.disconnect();
            }
            return;
        }
        if pressed {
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
            SMALL.paint_block(ui, x, field.bottom() + 12.0, reason, VOICES[1], width);
        }
    }

    pub fn server_changed(&mut self, ui: &mut Ui, layout: Layout, view: &View) {
        let Status::ServerChanged { known, seen } = &view.status else { return };
        let p = pal(ui.ctx());
        let (x, top, width) = centered(layout);
        for (print, label, dx) in [(known, "Da última vez", -80.0), (seen, "Agora", 80.0)] {
            let at = pos2(x + dx, top + 160.0);
            let id = Id::unique(("impressão", label));
            shape::paint(ui, id, at, 80.0, print_shape(print), Voice::default());
            SMALL.paint_centered(ui, at.x, at.y + 52.0, label, p.soft, 150.0);
        }
        let top = top + heading(ui, x, top + 260.0, "Este não é o mesmo servidor", layout.pane.width());
        let text = format!(
            "O computador que respondeu em {} não é o da última vez. Pode ser uma reinstalação, ou alguém se \
             passando por ele. Pergunte a quem cuida do servidor antes de continuar.",
            self.address
        );
        let block = BODY.paint_block(ui, x, top + 310.0, &text, p.soft, width);

        let (a, b) = (button_width(ui, "Não conectar"), button_width(ui, "Confiar neste agora"));
        let left = x - (a + 12.0 + b) / 2.0;
        let row = block.bottom() + 28.0;
        if button(ui, pos2(left, row), "Não conectar", Kind::Full).clicked() {
            self.client.disconnect();
        }
        if button(ui, pos2(left + a + 12.0, row), "Confiar neste agora", Kind::Light).clicked() {
            self.profile.settings.known_servers.insert(self.address.clone(), seen.clone());
            self.save();
            self.connect();
        }
    }

    pub fn reconnecting(&mut self, ui: &mut Ui, layout: Layout, view: &View) {
        let Status::Reconnecting { retry_at } = view.status else { return };
        let p = pal(ui.ctx());
        let (x, top, width) = centered(layout);
        let me = shape::of(&self.me());
        let voice = Voice { closed: true, ..Default::default() };
        shape::paint(ui, Id::unique("eu sem conexão"), pos2(x, top + 176.0), 124.0, me, voice);
        let top = top + heading(ui, x, top + 260.0, "Voltando para vocês", layout.pane.width());
        let left = retry_at.map(|t| t.saturating_duration_since(Instant::now()).as_secs_f32().ceil() as u32);
        let text = match left {
            None | Some(0) => "A conexão caiu. Tentando agora.".to_owned(),
            Some(1) => "A conexão caiu. Nova tentativa em 1 segundo.".to_owned(),
            Some(n) => format!("A conexão caiu. Nova tentativa em {n} segundos."),
        };
        BODY.paint_block(ui, x, top + 310.0, &text, p.soft, width);
        if let Some((server, group)) = current(view) {
            let text = format!("Sua voz não está saindo de {}, em {}.", group.name, server.name);
            SMALL.paint_block(ui, x, top + 344.0, &text, p.soft, width);
        }

        let (a, b) = (button_width(ui, "Tentar agora"), button_width(ui, "Trocar de endereço"));
        let start = x - (a + 12.0 + b) / 2.0;
        let row = top + 408.0;
        let waiting = left.is_some_and(|n| n > 0);
        let retry = ui.add_enabled_ui(waiting, |ui| button(ui, pos2(start, row), "Tentar agora", Kind::Full)).inner;
        if retry.clicked() {
            self.client.retry_now();
        }
        if button(ui, pos2(start + a + 12.0, row), "Trocar de endereço", Kind::Light).clicked() {
            self.client.disconnect();
        }
    }
}

/// A impressão de um servidor vira uma forma, mais fácil de comparar do que o código.
fn print_shape(print: &str) -> usize {
    #[cfg(feature = "demo")]
    if let Ok(n) = print.parse::<u8>() {
        let mut id = [0; 32];
        id[0] = n;
        return shape::of(&id);
    }
    shape::of(print.as_bytes())
}
