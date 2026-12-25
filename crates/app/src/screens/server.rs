//! Por dentro do servidor: convite de um lado, pessoas do outro.

use super::{column, title_top};
use crate::{
    shape::{self, Voice},
    theme::*,
    ui::{App, Confirm, Layout, Mode, Screen, count_people, spaced},
    widgets::*,
};
use eframe::egui::{Id, Rect, ScrollArea, Sense, Ui, UiBuilder, pos2, vec2};
use std::time::{Duration, Instant};
use vozerio_client_core::View;
use vozerio_protocol::{Member, ServerId, ServerInfo, UserId};

/// Quanto tempo o botão diz "Copiado".
const COPIED_FOR: Duration = Duration::from_millis(1600);

/// Uma pessoa na lista: onde ela está e como a forma dela aparece.
struct Row<'a> {
    member: &'a Member,
    status: String,
    closed: bool,
}

/// Você primeiro, depois quem está conversando, quem está por aqui e quem saiu.
fn rows<'a>(server: &'a ServerInfo, me: &UserId) -> Vec<Row<'a>> {
    let mut rows: Vec<(usize, Row)> = server
        .members
        .iter()
        .map(|member| {
            let group = server
                .groups
                .iter()
                .enumerate()
                .find_map(|(i, g)| Some((i, g, g.participants.iter().find(|p| p.user == member.user)?)));
            let (order, status, closed) = match group {
                _ if member.user == *me => (0, "Você".to_owned(), group.is_some_and(|(_, _, p)| p.muted)),
                Some((i, group, p)) => (1 + i, group.name.clone(), p.muted),
                None if member.online => (usize::MAX - 1, "No ar".to_owned(), false),
                None => (usize::MAX, "Fora do ar".to_owned(), true),
            };
            (order, Row { member, status, closed })
        })
        .collect();
    rows.sort_by_key(|(order, _)| *order);
    rows.into_iter().map(|(_, row)| row).collect()
}

impl App {
    pub fn server_page(&mut self, ui: &mut Ui, layout: Layout, view: &View, id: ServerId) {
        let Some(server) = view.snapshot.servers.iter().find(|s| s.id == id) else { return };
        let p = pal(ui.ctx());
        let pane = layout.pane;
        let col = column(layout);
        let narrow = layout.mode == Mode::Narrow;
        let bar = self.bottom_call_bar(ui, layout, view);
        let foot = bar.map_or(pane.bottom() - if narrow { 54.0 } else { 64.0 }, |top| top - 52.0);

        let left = col.left();
        let top = if narrow { pane.top() + 66.0 } else { title_top(layout) };
        let width = if narrow { col.width() } else { 270.0 };
        TITLE.paint(ui, pos2(left, top), &server.name, p.ink, width);
        // Na janela estreita o bloco do convite fica mais junto.
        let [people_y, label_y, code_y] = if narrow { [39.0, 79.0, 103.0] } else { [40.0, 88.0, 112.0] };
        BODY.paint(ui, pos2(left, top + people_y), &count_people(server.members.len()), p.soft, width);
        SMALL.paint(ui, pos2(left, top + label_y), "Convite", p.soft, width);
        // O resto do convite é segredo: fica fora da tela e vai junto só na cópia.
        let shown = format!("{} ····", spaced(&server.invite));
        HEAD.paint(ui, pos2(left, top + code_y), &shown, p.ink, width);

        let copy_width = button_width(ui, "Copiar convite");
        let copy_y = top + if narrow { 147.0 } else { 164.0 };
        let copy = Rect::from_min_size(pos2(left, copy_y), vec2(copy_width, BUTTON));
        let text = if self.just_copied(ui) { "Copiado" } else { "Copiar convite" };
        if button_in(ui, copy, text, Kind::Full).clicked() {
            self.copy_invite(ui, server);
        }
        if server.is_owner {
            let at = if narrow { pos2(left + copy_width + 12.0, copy_y) } else { pos2(left, top + 220.0) };
            if button(ui, at, "Criar grupo", Kind::Light).clicked() {
                self.go(Screen::NewGroup(id));
            }
        }

        let (leave, what) = if server.is_owner {
            ("Apagar servidor", Confirm::DeleteServer(id))
        } else {
            ("Sair do servidor", Confirm::LeaveServer(id))
        };
        if button(ui, pos2(left, foot), leave, Kind::Text).clicked() {
            self.go(Screen::Confirm(what));
        }

        let area = if narrow {
            Rect::from_min_max(pos2(left, top + 211.0), pos2(col.right(), foot - 8.0))
        } else {
            let bottom = bar.map_or(pane.bottom() - 16.0, |top| top - 8.0);
            Rect::from_min_max(pos2(left + 290.0, top), pos2(col.right(), bottom))
        };
        self.people_list(ui, view, server, area, if narrow { 46.0 } else { 48.0 });
    }

    fn people_list(&mut self, ui: &mut Ui, view: &View, server: &ServerInfo, area: Rect, step: f32) {
        let p = pal(ui.ctx());
        let rows = rows(server, &self.me());
        let mine = self.own_voice(view);
        let mut child = ui.new_child(UiBuilder::new().id_salt("membros").max_rect(area));
        child.set_clip_rect(area.expand2(vec2(4.0, 0.0)).intersect(ui.clip_rect()));
        ScrollArea::vertical().auto_shrink(false).show(&mut child, |ui| {
            let origin = ui.cursor().top();
            for (i, row) in rows.iter().enumerate() {
                let y = origin + step * i as f32 + step / 2.0;
                let fade = if row.member.online { 1.0 } else { 0.6 };
                let closed = row.closed || (row.member.user == self.me() && mine.closed);
                let id = Id::unique(("membro", server.id, row.member.user));
                let voice = Voice { closed, ..Default::default() };
                ui.scope(|ui| {
                    ui.multiply_opacity(fade);
                    shape::paint(ui, id, pos2(area.left() + 14.0, y), 28.0, shape::of(&row.member.user), voice);
                    let status = SMALL.paint_right(
                        ui,
                        area.right(),
                        y - SMALL.line_height() / 2.0,
                        &row.status,
                        p.soft,
                        area.width() * 0.45,
                    );
                    let at = pos2(area.left() + 42.0, y - BODY.line_height() / 2.0);
                    BODY.paint(ui, at, &row.member.name, p.ink, status.left() - at.x - 12.0);
                });
            }
            let used = Rect::from_min_size(pos2(area.left(), origin), vec2(area.width(), step * rows.len() as f32));
            ui.allocate_rect(used, Sense::hover());
        });
    }

    /// A conversa em andamento, no pé das telas que não são a lista. Devolve onde ela começa.
    pub(super) fn bottom_call_bar(&mut self, ui: &mut Ui, layout: Layout, view: &View) -> Option<f32> {
        view.snapshot.current_group?;
        let col = column(layout);
        let top = layout.pane.bottom() - if layout.mode == Mode::Narrow { 82.0 } else { 92.0 };
        self.call_bar(ui, view, Rect::from_min_size(pos2(col.left(), top), vec2(col.width(), 64.0)));
        Some(top)
    }

    pub(super) fn copy_invite(&mut self, ui: &Ui, server: &ServerInfo) {
        let Some(invite) = self.client.invite_for(server) else {
            self.toast("Falta o convite completo. Peça a quem criou o servidor.");
            return;
        };
        ui.ctx().copy_text(invite);
        self.copied_at = Some(Instant::now());
    }

    pub(super) fn just_copied(&self, ui: &Ui) -> bool {
        let Some(left) = self.copied_at.and_then(|at| COPIED_FOR.checked_sub(at.elapsed())) else { return false };
        ui.ctx().request_repaint_after(left);
        true
    }
}
