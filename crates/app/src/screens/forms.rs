//! Criar servidor e as telas que seguem a mesma ideia: uma pergunta na janela inteira.

use crate::{
    theme::*,
    ui::{App, Confirm, Screen},
    widgets::*,
};
use eframe::egui::{Color32, Rect, Ui, pos2, vec2};
use vozerio_client_core::View;
use vozerio_protocol::{ClientMsg, MAX_NAME_CHARS, ServerColor, ServerId, clean_name};

struct Question<'a> {
    fill: Color32,
    ask: &'a str,
    hint: &'a str,
    note: &'a str,
    action: &'a str,
    limit: usize,
}

/// Pergunta com resposta em tamanho de título. Devolve (voltar, confirmar).
fn question(ui: &mut Ui, value: &mut String, opened: bool, q: &Question) -> (bool, bool) {
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0, q.fill);
    let left = back(ui, "Voltar");
    let ask = BODY.paint(ui, full.min + vec2(40.0, 150.0), q.ask, INK);
    let spec = FieldSpec {
        id: q.ask,
        label: q.ask,
        hint: q.hint,
        width: full.width() - 80.0,
        limit: q.limit,
        focus: opened,
    };
    let field = giant_field(ui, pos2(ask.left(), ask.bottom() + 24.0), value, &spec);
    let note = BODY.paint(ui, pos2(ask.left(), field.rect.bottom() + 24.0), q.note, INK);
    let ready = !value.trim().is_empty();
    let at = pos2(ask.left(), note.bottom() + 24.0);
    let done = ui.add_enabled_ui(ready, |ui| button(ui, at, q.action, Kind::Full)).inner;
    (left, ready && (done.clicked() || field.submitted))
}

impl App {
    pub fn new_server(&mut self, ui: &mut Ui, view: &View) {
        let q = Question {
            fill: color(self.color),
            ask: "Como vai se chamar?",
            hint: "Os de Sempre",
            note: "Ele já nasce com o grupo Geral. Os outros você cria depois.",
            action: "Criar servidor",
            limit: MAX_NAME_CHARS,
        };
        let (left, done) = question(ui, &mut self.server_name, self.opened, &q);
        if left {
            return self.go(Screen::Home);
        }
        if done {
            self.create_server(view);
        }

        let full = ui.max_rect();
        let top = full.bottom() - 196.0;
        BODY.paint(ui, pos2(full.left() + 40.0, top - 44.0), "Escolha a cor", INK);
        let width = full.width() / ServerColor::ALL.len() as f32;
        for (i, option) in ServerColor::ALL.into_iter().enumerate() {
            let min = pos2(full.left() + i as f32 * width, top);
            let swatch = Rect::from_min_max(min, pos2(min.x + width, full.bottom()));
            let pick = clickable(ui, swatch, ("cor", i), color_name(option));
            ui.painter().rect_filled(swatch, 0, color(option));
            let x = min.x + if i == 0 { 40.0 } else { 24.0 };
            let name = GROUP.paint(ui, pos2(x, top + 24.0), color_name(option), INK);
            if pick.hovered() || pick.has_focus() {
                ui.painter().hline(name.x_range(), name.bottom() - 2.0, (2.0, INK));
            }
            if option == self.color {
                SMALL.paint(ui, pos2(x, top + 60.0), "Escolhida", INK);
            }
            if pick.clicked() {
                self.color = option;
            }
        }
    }

    pub fn join(&mut self, ui: &mut Ui, view: &View) {
        let q = Question {
            fill: color(ServerColor::Ceu),
            ask: "Qual é o código do convite?",
            hint: "K7QF2 MXR9T",
            note: "Cole o código que mandaram para você.",
            action: "Entrar no servidor",
            limit: 20,
        };
        let (left, done) = question(ui, &mut self.invite, self.opened, &q);
        self.invite = self.invite.to_uppercase();
        if left {
            self.go(Screen::Home);
        } else if done {
            self.join_server(view);
        }
    }

    pub fn new_group(&mut self, ui: &mut Ui, view: &View, id: ServerId) {
        let Some(server) = view.snapshot.servers.iter().find(|s| s.id == id) else { return };
        let q = Question {
            fill: color(server.color),
            ask: "Como vai se chamar o grupo?",
            hint: "Conversa fiada",
            note: &format!("Todo mundo de {} vai poder entrar nele.", server.name),
            action: "Criar grupo",
            limit: MAX_NAME_CHARS,
        };
        let (left, done) = question(ui, &mut self.group_name, self.opened, &q);
        if left {
            self.go(Screen::Server(id));
        } else if done {
            match clean_name(&self.group_name) {
                Ok(name) => {
                    self.client.send(ClientMsg::CreateGroup { server: id, name });
                    self.go(Screen::Server(id));
                }
                Err(e) => self.toast(e.to_string()),
            }
        }
    }

    pub fn confirm(&mut self, ui: &mut Ui, view: &View, what: Confirm) {
        let (Confirm::DeleteServer(id) | Confirm::LeaveServer(id) | Confirm::DeleteGroup(id, _)) = what;
        let Some(server) = view.snapshot.servers.iter().find(|s| s.id == id) else { return };
        let (title, text, action, msg) = match what {
            Confirm::DeleteServer(_) => (
                format!("Apagar {}?", server.name),
                "Os grupos e o convite somem para todo mundo. Não dá para desfazer.",
                "Apagar servidor",
                ClientMsg::DeleteServer(id),
            ),
            Confirm::LeaveServer(_) => (
                format!("Sair de {}?", server.name),
                "Para voltar, você vai precisar do código do convite.",
                "Sair do servidor",
                ClientMsg::LeaveServer(id),
            ),
            Confirm::DeleteGroup(_, group) => {
                let Some(group) = server.groups.iter().find(|g| g.id == group) else {
                    return self.go(Screen::Server(id));
                };
                (
                    format!("Apagar {}?", group.name),
                    "Quem estiver nele sai da conversa. Não dá para desfazer.",
                    "Apagar grupo",
                    ClientMsg::DeleteGroup(group.id),
                )
            }
        };
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0, color(server.color));
        let left = back(ui, "Voltar");
        let width = full.width() - 80.0;
        let t = GIANT.fitting(ui, &title, width, 2);
        let title = t.paint_in(ui, full.min + vec2(40.0, 150.0), &title, INK, width, 2);
        let text = BODY.paint(ui, pos2(title.left(), title.bottom() + 24.0), text, INK);
        let at = pos2(title.left(), text.bottom() + 24.0);
        let keep = button(ui, at, "Deixar como está", Kind::Full);
        if left || keep.clicked() {
            return self.go(Screen::Server(id));
        }
        if button(ui, pos2(keep.rect.right() + 14.0, at.y), action, Kind::Outline).clicked() {
            self.client.send(msg);
            self.go(if matches!(what, Confirm::DeleteGroup(..)) { Screen::Server(id) } else { Screen::Home });
        }
    }
}
