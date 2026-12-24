//! Por dentro do servidor: convite, grupos e pessoas.

use super::home::{member_look, pulse};
use crate::{
    mark::Mark,
    theme::*,
    ui::{App, Confirm, Screen, count_people, spaced},
    widgets::*,
};
use eframe::egui::{Id, Rect, ScrollArea, Sense, Ui, UiBuilder, pos2, vec2};
use vozerio_client_core::View;
use vozerio_protocol::{ServerId, ServerInfo, short_id};

impl App {
    pub fn server_page(&mut self, ui: &mut Ui, view: &View, id: ServerId) {
        let Some(server) = view.snapshot.servers.iter().find(|s| s.id == id) else { return };
        let full = ui.max_rect();
        let origin = full.min;
        let head = Rect::from_min_size(origin, vec2(full.width(), 330.0));
        ui.painter().rect_filled(head, 0, color(server.color));
        if back(ui, "Início") {
            return self.go(Screen::Home);
        }

        let t = TITLE.fitting(ui, &server.name.replace(' ', "\u{a0}"), 630.0, 1);
        let y = 130.0 + (TITLE.size - t.size) / 2.0;
        t.paint_in(ui, origin + vec2(40.0, y), &server.name, INK, 630.0, 1);
        let people = count_people(server.members.len());
        let about = if server.is_owner { format!("Criado por você, {people}") } else { people };
        BODY.paint(ui, origin + vec2(40.0, 206.0), &about, INK);
        let (leave, what) = if server.is_owner {
            ("Apagar servidor", Confirm::DeleteServer(id))
        } else {
            ("Sair do servidor", Confirm::LeaveServer(id))
        };
        if link(ui, origin + vec2(40.0, 270.0), leave, BODY, INK, true).clicked() {
            return self.go(Screen::Confirm(what));
        }

        let label = BODY.paint(ui, origin + vec2(700.0, 96.0), "Código do convite", INK);
        let code = TITLE.paint(ui, pos2(label.left(), label.bottom() + 14.0), &spaced(&server.invite), INK);
        if button(ui, pos2(label.left(), code.bottom() + 14.0), "Copiar convite", Kind::Full).clicked() {
            self.copy_invite(ui, server);
        }

        SUBTITLE.paint(ui, origin + vec2(40.0, 370.0), "Grupos", INK);
        let floor = if server.is_owner { full.bottom() - 112.0 } else { full.bottom() - 20.0 };
        let area = Rect::from_min_max(origin + vec2(40.0, 410.0), pos2(origin.x + 580.0, floor));
        self.group_list(ui, view, server, area);
        if server.is_owner {
            let at = pos2(origin.x + 40.0, full.bottom() - 92.0);
            if button(ui, at, "Criar grupo", Kind::Outline).clicked() {
                return self.go(Screen::NewGroup(id));
            }
        }

        SUBTITLE.paint(ui, origin + vec2(700.0, 370.0), "Pessoas", INK);
        let area = Rect::from_min_max(origin + vec2(680.0, 424.0), pos2(full.right() - 12.0, full.bottom() - 8.0));
        self.people_list(ui, view, server, area);
    }

    fn group_list(&mut self, ui: &mut Ui, view: &View, server: &ServerInfo, area: Rect) {
        scroll(ui, "grupos", area, 76.0 * server.groups.len() as f32, |ui, top| {
            for (i, group) in server.groups.iter().enumerate() {
                let row = Rect::from_min_size(pos2(area.left(), top + 76.0 * i as f32), vec2(520.0, 76.0));
                let label = format!("Entrar em {}", group.name);
                let enter = clickable(ui, row, ("grupo", group.id), &label);
                // O link de apagar fica por cima da linha, então ela conta como apontada com ele também.
                let hot = enter.has_focus() || ui.rect_contains_pointer(row);
                let line = Rect::from_min_max(pos2(row.left(), row.bottom() - 2.0), row.max);
                ui.painter().rect_filled(line, 0, if hot { INK } else { LINE });
                let y = row.center().y;
                let text_y = y - BODY.line_height() / 2.0;
                let mut right = row.right();
                if hot {
                    Icon::Arrow.paint(ui, pos2(right - 12.0, y), 24.0, INK);
                    let here = view.snapshot.current_group == Some(group.id);
                    let text = if here { "Voltar" } else { "Entrar" };
                    right -= 32.0 + BODY.width(ui, text);
                    BODY.paint(ui, pos2(right, text_y), text, INK);
                    if server.is_owner {
                        right -= 20.0 + BODY.width(ui, "Apagar");
                        if link(ui, pos2(right, text_y), "Apagar", BODY, INK_SOFT, true).clicked() {
                            return self.go(Screen::Confirm(Confirm::DeleteGroup(server.id, group.id)));
                        }
                    }
                } else {
                    let n = group.participants.len();
                    let text = if n == 0 { "Vazio".to_owned() } else { count_people(n) };
                    right -= BODY.width(ui, &text);
                    BODY.paint(ui, pos2(right, text_y), &text, INK_SOFT);
                }
                let width = right - row.left() - 16.0;
                GROUP.paint_in(ui, pos2(row.left(), y - GROUP.line_height() / 2.0), &group.name, INK, width, 1);
                if enter.clicked() {
                    self.enter(view, group.id);
                }
            }
        });
    }

    fn people_list(&mut self, ui: &mut Ui, view: &View, server: &ServerInfo, area: Rect) {
        let me = self.me();
        let place = |user| {
            let groups = server.groups.iter().map(|g| (g, g.participants.iter().find(|p| p.user == user)));
            groups.into_iter().find_map(|(g, p)| Some((g, p?)))
        };
        let mut members: Vec<_> = server.members.iter().map(|m| (m, place(m.user))).collect();
        members.sort_by_key(|(m, place)| (m.user != me, !m.online, place.is_none()));

        let columns = ((area.width() + 20.0) / 276.0).floor().max(1.0) as usize;
        let rows = members.len().div_ceil(columns);
        scroll(ui, "pessoas", area, 84.0 * rows as f32, |ui, top| {
            let pulse = pulse(ui);
            for (i, (member, place)) in members.iter().enumerate() {
                let at = pos2(area.left() + 8.0 + 276.0 * (i % columns) as f32, top + 6.0 + 84.0 * (i / columns) as f32);
                let cell = Rect::from_min_size(at, vec2(270.0, 76.0));
                if !ui.is_rect_visible(cell) {
                    continue;
                }
                let look = member_look(member.online, place.map(|(_, p)| self.look(view, p)));
                Mark::from_id(&member.user).paint(ui.painter(), at + vec2(38.0, 38.0), 76.0, look, INK, pulse);
                let name =
                    if member.user == me { format!("{}, você", member.name) } else { member.name.clone() };
                let status = match place {
                    Some((group, _)) => group.name.as_str(),
                    None if member.online => "Início",
                    None => "Fora do ar",
                };
                let text = at + vec2(86.0, 38.0 - 23.1);
                let name = BODY_STRONG.paint_in(ui, text, &name, INK, 180.0, 1);
                SMALL.paint_in(ui, pos2(text.x, name.bottom()), status, INK_SOFT, 180.0, 1);
                ui.interact(cell, Id::unique(("pessoa", i)), Sense::hover())
                    .on_hover_text(format!("ID: {}", short_id(&member.user)));
            }
        });
    }
}

/// Área que rola quando o conteúdo passa do espaço. `add` recebe o topo do conteúdo.
fn scroll(ui: &mut Ui, id: &str, area: Rect, height: f32, add: impl FnOnce(&mut Ui, f32)) {
    ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
        ui.set_clip_rect(area.intersect(ui.clip_rect()));
        ScrollArea::vertical().id_salt(id).auto_shrink(false).show(ui, |ui| {
            let (content, _) = ui.allocate_exact_size(vec2(area.width(), height), Sense::hover());
            add(ui, content.top());
        });
    });
}
