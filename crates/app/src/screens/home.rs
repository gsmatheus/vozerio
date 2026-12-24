//! Início: todos os servidores e quem está falando em cada grupo.

use crate::{
    mark::{Look, Mark},
    theme::*,
    ui::{App, Screen, count_people, list_names},
    widgets::*,
};
use eframe::egui::{Rect, ScrollArea, Sense, Ui, UiBuilder, pos2, vec2};
use vozerio_client_core::View;
use vozerio_protocol::{GroupInfo, ServerInfo};

const GROUPS_X: f32 = 520.0;
const FOOTER: f32 = 107.0;
/// Marcas mostradas por grupo; o texto conta o resto.
const MARKS_SHOWN: usize = 5;

fn band_height(server: &ServerInfo) -> f32 {
    match server.groups.len() {
        0 | 1 => 132.0,
        2 => 212.0,
        n => 296.0 / 3.0 * n as f32,
    }
}

impl App {
    pub fn home(&mut self, ui: &mut Ui, view: &View) {
        let full = ui.max_rect();
        let body = Rect::from_min_max(pos2(full.left(), full.top() + TOP_BAR), full.max);
        let servers = &view.snapshot.servers;
        let used: f32 = servers.iter().map(band_height).sum();
        // Um ponto a menos evita uma barra de rolagem por arredondamento.
        let footer = (body.height() - used - 1.0).max(FOOTER);

        ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
            ui.set_clip_rect(body);
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                let (area, _) = ui.allocate_exact_size(vec2(body.width(), used + footer), Sense::hover());
                let mut y = area.top();
                for server in servers {
                    let band = Rect::from_min_size(pos2(area.left(), y), vec2(area.width(), band_height(server)));
                    if ui.is_rect_visible(band) {
                        self.server_band(ui, view, server, band);
                    }
                    y = band.bottom();
                }
                let at = pos2(area.left() + 40.0, y + (FOOTER + 1.0 - BUTTON_HEIGHT) / 2.0);
                let create = button(ui, at, "Criar servidor", Kind::Full);
                if create.clicked() {
                    self.go(Screen::NewServer);
                }
                let at = pos2(create.rect.right() + 16.0, at.y);
                if button(ui, at, "Entrar com convite", Kind::Outline).clicked() {
                    self.go(Screen::Join);
                }
            });
        });
        self.own_badge(ui);
    }

    fn server_band(&mut self, ui: &mut Ui, view: &View, server: &ServerInfo, band: Rect) {
        let fill = color(server.color);
        ui.painter().rect_filled(band, 0, fill);

        let talking: usize = server.groups.iter().map(|g| g.participants.len()).sum();
        let (t, top) = if server.groups.len() > 1 { (TITLE, 28.0) } else { (SUBTITLE, 34.0) };
        let name = t.layout(ui, &server.name, INK, GROUPS_X - 80.0, 1);
        let at = band.min + vec2(40.0, top);
        let zone = Rect::from_min_size(at, name.size() + vec2(0.0, 4.0 + BODY.line_height()));
        let open = clickable(ui, zone, ("servidor", server.id), &server.name)
            .on_hover_text("Convite, grupos e pessoas");
        if open.hovered() || open.has_focus() {
            let y = at.y + name.size().y - t.size * 0.03;
            ui.painter().hline(at.x..=at.x + name.size().x, y, (3.0, INK));
        }
        let sub = pos2(at.x, at.y + name.size().y + 4.0);
        ui.painter().galley(at, name, INK);
        let quiet = "Tudo quieto".to_owned();
        let text = if talking == 0 { quiet } else { format!("{talking} conversando agora") };
        BODY.paint(ui, sub, &text, INK);
        if open.clicked() {
            return self.go(Screen::Server(server.id));
        }

        if server.groups.is_empty() {
            let at = pos2(band.left() + GROUPS_X + 28.0, band.center().y - BODY.line_height() / 2.0);
            BODY.paint(ui, at, "Nenhum grupo ainda", INK);
            return;
        }
        let height = band.height() / server.groups.len() as f32;
        let mut lit_above = true;
        for (i, group) in server.groups.iter().enumerate() {
            let min = pos2(band.left() + GROUPS_X, band.top() + i as f32 * height);
            let row = Rect::from_min_max(min, pos2(band.right(), min.y + height));
            lit_above = self.group_row(ui, view, group, row, fill, lit_above);
        }
    }

    /// Devolve se a linha ficou acesa, para a de baixo não desenhar a divisória.
    fn group_row(
        &mut self,
        ui: &mut Ui,
        view: &View,
        group: &GroupInfo,
        row: Rect,
        fill: eframe::egui::Color32,
        lit_above: bool,
    ) -> bool {
        let here = view.snapshot.current_group == Some(group.id);
        let response = clickable(ui, row, ("grupo", group.id), &format!("Entrar em {}", group.name));
        #[cfg_attr(not(feature = "demo"), expect(unused_mut))]
        let mut lit = response.hovered() || response.has_focus() || here;
        #[cfg(feature = "demo")]
        if let Some(demo) = &self.demo {
            lit |= demo.lit_group == Some(group.id);
        }
        if lit {
            ui.painter().rect_filled(row, 0, INK);
        } else if !lit_above {
            ui.painter().rect_filled(Rect::from_min_size(row.min, vec2(row.width(), 2.0)), 0, INK);
        }
        let ink = if lit { fill } else { INK };
        let y = row.center().y;
        let left = row.left() + 28.0;
        GROUP.paint_in(ui, pos2(left, y - GROUP.line_height() / 2.0), &group.name, ink, 230.0, 1);

        let mut x = left + 230.0 + 16.0;
        let pulse = pulse(ui);
        let shown = group.participants.iter().take(MARKS_SHOWN);
        for p in shown {
            let mark = Mark::from_id(&p.user);
            mark.paint(ui.painter(), pos2(x + 34.0, y), 68.0, self.look(view, p), ink, pulse);
            x += 70.0;
        }
        if !group.participants.is_empty() {
            x += 14.0;
        }

        let mut right = row.right() - 40.0;
        if lit {
            Icon::Arrow.paint(ui, pos2(right - 12.0, y), 24.0, ink);
            let text = if here { "Voltar" } else { "Entrar" };
            right -= 24.0 + 16.0 + BODY.width(ui, text);
            BODY.paint(ui, pos2(right, y - BODY.line_height() / 2.0), text, ink);
            right -= 16.0;
        }
        let names = if group.participants.is_empty() {
            "Ninguém por aqui".to_owned()
        } else if group.participants.len() > 3 {
            count_people(group.participants.len())
        } else {
            list_names(group.participants.iter().map(|p| {
                if p.speaker == view.speaker { "você" } else { p.name.as_str() }
            }))
        };
        BODY.paint_in(ui, pos2(x, y - BODY.line_height() / 2.0), &names, ink, right - x, 1);
        if response.clicked() {
            self.enter(view, group.id);
        }
        lit
    }
}

/// Vai e volta entre 0 e 1, para as ondas de quem fala respirarem.
pub fn pulse(ui: &Ui) -> f32 {
    if cfg!(feature = "demo") {
        return 0.0;
    }
    ui.input(|i| (i.time * 7.0).sin() as f32 * 0.5 + 0.5)
}

pub fn member_look(online: bool, talking: Option<Look>) -> Look {
    match talking {
        Some(look) => look,
        None if online => Look::Open,
        None => Look::Closed,
    }
}
