//! Criar ou entrar, grupo novo e as perguntas antes de apagar.

use super::{column, title_top};
use crate::{
    theme::*,
    ui::{App, Confirm, Layout, Screen},
    widgets::*,
};
use eframe::egui::{Align, CornerRadius, Rect, Ui, pos2, vec2};
use vozerio_client_core::View;
use vozerio_protocol::{ClientMsg, MAX_NAME_CHARS, ServerId, clean_name};

/// Campo grande com o botão dentro.
pub(super) struct Big<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub hint: &'a str,
    pub limit: usize,
    pub focus: bool,
    pub action: &'a str,
    pub kind: Kind,
}

/// Devolve `true` no Enter ou no clique do botão.
pub(super) fn big_field(ui: &mut Ui, rect: Rect, value: &mut String, big: &Big) -> bool {
    let p = pal(ui.ctx());
    ui.painter().rect_filled(rect, CornerRadius::same(18), p.ground);
    let width = button_width(ui, big.action);
    let button = Rect::from_min_size(pos2(rect.right() - 8.0 - width, rect.top() + 8.0), vec2(width, BUTTON));
    let text = Rect::from_min_max(
        pos2(rect.left() + 20.0, rect.top() + 16.0),
        pos2(button.left() - 12.0, rect.top() + 16.0 + HEAD.line_height()),
    );
    let spec = FieldSpec {
        id: big.id,
        label: big.label,
        hint: big.hint,
        limit: big.limit,
        focus: big.focus,
        align: Align::Min,
    };
    let entered = edit(ui, text, value, HEAD, &spec);
    button_in(ui, button, big.action, big.kind).clicked() || entered
}

impl App {
    pub fn create_or_join(&mut self, ui: &mut Ui, layout: Layout, view: &View) {
        let p = pal(ui.ctx());
        let col = column(layout);
        let top = title_top(layout);
        let (x, width) = (col.left(), col.width());
        TITLE.paint(ui, pos2(x, top), "Criar ou entrar", p.ink, width);

        SMALL.paint(ui, pos2(x, top + 66.0), "Nome do servidor novo", p.soft, width);
        let field = Rect::from_min_size(pos2(x, top + 96.0), vec2(width, 60.0));
        let create = Big {
            id: "nome do servidor",
            label: "Nome do servidor novo",
            hint: "Os de Sempre",
            limit: MAX_NAME_CHARS,
            focus: self.opened,
            action: "Criar",
            kind: Kind::Full,
        };
        if big_field(ui, field, &mut self.server_name, &create) {
            self.create_server(view);
        }

        SMALL.paint(ui, pos2(x, top + 184.0), "Código do convite", p.soft, width);
        let field = Rect::from_min_size(pos2(x, top + 214.0), vec2(width, 60.0));
        let join = Big {
            id: "convite",
            label: "Código do convite",
            hint: "Cole aqui",
            // O convite completo tem 52 caracteres, mais os traços.
            limit: 80,
            focus: false,
            action: "Entrar",
            kind: Kind::Paper,
        };
        let before = self.invite.clone();
        let entered = big_field(ui, field, &mut self.invite, &join);
        self.invite = self.invite.to_uppercase();
        if self.invite != before.to_uppercase() {
            self.invite_error = None;
        }
        if entered {
            self.join_server(view);
        }
        if let Some(error) = &self.invite_error {
            SMALL.paint(ui, pos2(x + 2.0, top + 282.0), error, VOICES[1], width);
        }

        // Quem ainda não tem servidor também precisa chegar aos ajustes.
        if view.snapshot.servers.is_empty() {
            self.me_button(ui, view, col.right(), layout.pane.bottom() - 68.0);
        } else {
            self.bottom_call_bar(ui, layout, view);
        }
    }

    pub fn new_group(&mut self, ui: &mut Ui, layout: Layout, view: &View, id: ServerId) {
        let Some(server) = view.snapshot.servers.iter().find(|s| s.id == id) else { return };
        let p = pal(ui.ctx());
        let col = column(layout);
        let top = title_top(layout);
        let (x, width) = (col.left(), col.width());
        TITLE.paint(ui, pos2(x, top), "Novo grupo", p.ink, width);
        let label = format!("Nome do grupo em {}", server.name);
        SMALL.paint(ui, pos2(x, top + 66.0), &label, p.soft, width);
        let field = Rect::from_min_size(pos2(x, top + 96.0), vec2(width, 60.0));
        let create = Big {
            id: "nome do grupo",
            label: "Nome do grupo",
            hint: "Conversa fiada",
            limit: MAX_NAME_CHARS,
            focus: self.opened,
            action: "Criar",
            kind: Kind::Full,
        };
        if big_field(ui, field, &mut self.group_name, &create) {
            match clean_name(&self.group_name) {
                Ok(name) => {
                    self.client.send(ClientMsg::CreateGroup { server: id, name });
                    self.go(Screen::Server(id));
                }
                Err(e) => self.toast(e.to_string()),
            }
        }
        self.bottom_call_bar(ui, layout, view);
    }

    pub fn confirm(&mut self, ui: &mut Ui, layout: Layout, view: &View, what: Confirm) {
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
                    return self.go(Screen::Home);
                };
                (
                    format!("Apagar {}?", group.name),
                    "Quem estiver nele sai da conversa. Não dá para desfazer.",
                    "Apagar grupo",
                    ClientMsg::DeleteGroup(group.id),
                )
            }
        };
        let back = if matches!(what, Confirm::DeleteGroup(..)) { Screen::Home } else { Screen::Server(id) };
        let p = pal(ui.ctx());
        let col = column(layout);
        let (x, width) = (col.left(), col.width());
        let top = title_top(layout);
        let galley = TITLE.layout(ui, &title, p.ink, width, 2);
        let below = top + galley.size().y + 16.0;
        ui.painter().galley(pos2(x, top), galley, p.ink);
        let galley = BODY.layout(ui, text, p.soft, width, 3);
        let row = below + galley.size().y + 24.0;
        ui.painter().galley(pos2(x, below), galley, p.soft);

        let keep = button(ui, pos2(x, row), "Deixar como está", Kind::Full);
        if keep.clicked() {
            return self.go(back);
        }
        if button(ui, pos2(keep.rect.right() + 12.0, row), action, Kind::Light).clicked() {
            self.client.send(msg);
            self.go(if matches!(what, Confirm::LeaveServer(_) | Confirm::DeleteServer(_)) {
                Screen::Home
            } else {
                back
            });
        }
    }
}
