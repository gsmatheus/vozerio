//! O Início: servidores e grupos numa lista só, e a conversa em andamento embaixo.

use super::column;
use crate::{
    shape::{self, Voice},
    theme::*,
    ui::{App, Confirm, Layout, Mode, Screen, count_people, current},
    widgets::*,
};
use eframe::egui::{
    Color32, CornerRadius, Id, Rect, ScrollArea, Sense, Ui, UiBuilder, pos2, scroll_area::ScrollSource, vec2,
};
use vozerio_client_core::View;
use vozerio_protocol::{ClientMsg, GroupInfo, Participant, ServerInfo};

/// Largura da lista na tela cheia.
pub const SIDE: f32 = 360.0;
const ROW: f32 = 52.0;

/// As medidas da lista, que mudam com a largura da janela.
struct List {
    left: f32,
    width: f32,
    /// Margem do texto dentro da linha.
    pad: f32,
    pad_right: f32,
    shape: f32,
    step: f32,
    /// Distância do topo da área até o primeiro servidor.
    top: f32,
    /// Fundo do grupo em que a pessoa está.
    current: Color32,
    most: usize,
}

impl App {
    pub fn home(&mut self, ui: &mut Ui, layout: Layout, view: &View) {
        let pane = layout.pane;
        let col = column(layout);
        let narrow = layout.mode == Mode::Narrow;
        let bottom = pane.bottom() - if narrow { 62.0 } else { 68.0 };
        let in_call = current(view).is_some();
        let list_bottom = bottom - if in_call { 84.0 } else { 8.0 };
        let area = Rect::from_min_max(pos2(pane.left(), pane.top() + BAR), pos2(pane.right(), list_bottom));
        let list = List {
            left: if narrow { pane.left() + 8.0 } else { col.left() - 20.0 },
            width: if narrow { pane.width() - 16.0 } else { col.width() + 40.0 },
            pad: if narrow { 12.0 } else { 20.0 },
            pad_right: if narrow { 10.0 } else { 20.0 },
            shape: 28.0,
            step: 36.0,
            top: if narrow { 12.0 } else { 28.0 },
            current: pal(ui.ctx()).ground,
            most: if narrow { 4 } else { 8 },
        };
        self.server_list(ui, view, area, &list);
        if in_call {
            let bar = Rect::from_min_size(pos2(col.left(), bottom - 76.0), vec2(col.width(), 64.0));
            self.call_bar(ui, view, bar);
        }
        self.home_footer(ui, view, col.left(), col.right(), bottom, Kind::Light);
    }

    /// Na tela cheia, a lista fica sempre do lado esquerdo.
    pub fn side_list(&mut self, ui: &mut Ui, view: &View, rect: Rect, radius: u8) {
        let p = pal(ui.ctx());
        let corners = CornerRadius { nw: radius, sw: radius, ne: 0, se: 0 };
        ui.painter().rect_filled(rect, corners, p.ground);
        let bottom = rect.bottom() - 72.0;
        let area = Rect::from_min_max(pos2(rect.left(), rect.top() + BAR), pos2(rect.right(), bottom - 8.0));
        let list = List {
            left: rect.left() + 12.0,
            width: rect.width() - 24.0,
            pad: 16.0,
            pad_right: 16.0,
            shape: 24.0,
            step: 32.0,
            top: 18.0,
            current: p.paper,
            most: 4,
        };
        self.server_list(ui, view, area, &list);
        self.home_footer(ui, view, rect.left() + 28.0, rect.right() - 28.0, bottom, Kind::Paper);
    }

    /// Tela cheia sem conversa: o lado direito espera um grupo.
    pub fn pick_a_group(&mut self, ui: &mut Ui, layout: Layout, view: &View) {
        let pane = layout.pane;
        let center = pane.center();
        let voice = Voice { speaking: false, ..self.own_voice(view) };
        let at = pos2(center.x, center.y - 38.0);
        shape::paint(ui, Id::unique("eu esperando"), at, 124.0, shape::of(&self.me()), voice);
        let text = "Escolha um grupo para conversar";
        HEAD.paint_centered(ui, center.x, center.y + 66.0, text, pal(ui.ctx()).soft, pane.width() - 40.0);
    }

    /// "Criar ou entrar" de um lado; a própria pessoa, que leva aos ajustes, do outro.
    fn home_footer(&mut self, ui: &mut Ui, view: &View, left: f32, right: f32, y: f32, kind: Kind) {
        if button(ui, pos2(left, y), "Criar ou entrar", kind).clicked() {
            self.go(Screen::CreateOrJoin);
        }
        self.me_button(ui, view, right, y);
    }

    /// Nome e forma da pessoa, terminando em `right`.
    pub(super) fn me_button(&mut self, ui: &mut Ui, view: &View, right: f32, y: f32) {
        let ink = pal(ui.ctx()).ink;
        let name = self.profile.settings.name.clone();
        let width = BODY.width(ui, &name).min(140.0);
        let zone = Rect::from_min_max(pos2(right - width - 44.0, y), pos2(right + 6.0, y + BUTTON));
        let response = clickable(ui, zone, "você", "Ajustes").on_hover_text("Ajustes");
        highlight(ui, &response, zone, 14, ink);
        BODY.paint_right(ui, right - 36.0, y + 10.0, &name, ink, width + 1.0);
        let voice = Voice { speaking: false, ..self.own_voice(view) };
        let at = pos2(right - 14.0, y + BUTTON / 2.0);
        shape::paint(ui, Id::unique("eu no rodapé"), at, 28.0, shape::of(&self.me()), voice);
        if response.clicked() {
            self.go(Screen::Settings);
        }
    }

    fn server_list(&mut self, ui: &mut Ui, view: &View, area: Rect, list: &List) {
        let mut child = ui.new_child(UiBuilder::new().id_salt("lista").max_rect(area));
        child.set_clip_rect(area.intersect(ui.clip_rect()));
        ScrollArea::vertical()
            .auto_shrink(false)
            // Arrastar move a janela; a lista anda pela roda do mouse.
            .scroll_source(ScrollSource::MOUSE_WHEEL | ScrollSource::SCROLL_BAR)
            .show(&mut child, |ui| {
                let origin = ui.cursor().top();
                let mut y = origin + list.top;
                for server in &view.snapshot.servers {
                    self.server_header(ui, server, y, list);
                    y += 36.0;
                    for group in &server.groups {
                        self.group_row(ui, view, server, group, y, list);
                        y += 56.0;
                    }
                    y += 20.0;
                }
                let used = Rect::from_min_max(pos2(area.left(), origin), pos2(area.right(), y - 12.0));
                ui.allocate_rect(used, Sense::hover());
            });
    }

    fn server_header(&mut self, ui: &mut Ui, server: &ServerInfo, y: f32, list: &List) {
        let p = pal(ui.ctx());
        let right = list.left + list.width - list.pad_right;
        let left = list.left + list.pad;
        let width = SMALL.width(ui, &server.name).min(list.width - 130.0);
        let zone = Rect::from_min_size(pos2(left - 6.0, y), vec2(width + 12.0, 32.0));
        let name = clickable(ui, zone, ("servidor", server.id), &format!("Abrir {}", server.name));
        highlight(ui, &name, zone, 10, p.ink);
        SMALL.paint(ui, pos2(left, y + 6.0), &server.name, p.soft, width + 1.0);

        let width = SMALL.width(ui, "Convidar");
        let zone = Rect::from_min_size(pos2(right - width - 11.0, y), vec2(width + 22.0, 32.0));
        let invite = clickable(ui, zone, ("convidar", server.id), &format!("Convidar para {}", server.name));
        highlight(ui, &invite, zone, 10, p.ink);
        SMALL.paint(ui, pos2(right - width, y + 6.0), "Convidar", p.soft, width + 1.0);
        if name.clicked() || invite.clicked() {
            self.go(Screen::Server(server.id));
        }
    }

    fn group_row(&mut self, ui: &mut Ui, view: &View, server: &ServerInfo, group: &GroupInfo, y: f32, list: &List) {
        let p = pal(ui.ctx());
        let rect = Rect::from_min_size(pos2(list.left, y), vec2(list.width, ROW));
        let here = view.snapshot.current_group == Some(group.id);
        let people = group.participants.len();
        let label = if here {
            format!("Voltar para {}", group.name)
        } else {
            format!("Entrar em {}, {}", group.name, count_people(people))
        };
        let response = clickable(ui, rect, ("grupo", group.id), &label);
        if here {
            ui.painter().rect_filled(rect, CornerRadius::same(14), list.current);
        }
        highlight(ui, &response, rect, 14, p.ink);

        // Com muita gente, sobra um número no lugar das formas que não cabem.
        let shown = if people > list.most { list.most - 1 } else { people };
        let right = rect.right() - list.pad_right;
        let mut start = right - list.step * shown as f32 + (list.step - list.shape);
        if people > shown {
            let extra = format!("+{}", people - shown);
            let text = SMALL.paint_right(ui, right, y + 16.0, &extra, p.soft, 60.0);
            start -= text.width() + 8.0;
        }
        let mut x = start + list.shape / 2.0;
        for person in group.participants.iter().take(shown) {
            let voice = Voice { speaking: false, ..self.voice(view, person) };
            let id = Id::unique(("na lista", group.id, person.speaker));
            shape::paint(ui, id, pos2(x, y + ROW / 2.0), list.shape, shape::of(&person.user), voice);
            x += list.step;
        }

        let name_width = if people == 0 { list.width - 110.0 } else { start - rect.left() - list.pad - 12.0 };
        let color = if people == 0 && !here { p.soft } else { p.ink };
        HEAD.paint(ui, pos2(rect.left() + list.pad, y + 12.0), &group.name, color, name_width);

        let mut delete = false;
        if people == 0 {
            if server.is_owner && ui.is_enabled() && response.contains_pointer() {
                let width = SMALL.width(ui, "Apagar");
                let zone = Rect::from_min_size(pos2(right - width - 10.0, y + 10.0), vec2(width + 20.0, 32.0));
                let erase = clickable(ui, zone, ("apagar", group.id), &format!("Apagar {}", group.name));
                highlight(ui, &erase, zone, 10, p.ink);
                SMALL.paint(ui, pos2(right - width, y + 16.0), "Apagar", p.ink, width + 1.0);
                delete = erase.clicked();
            } else {
                SMALL.paint_right(ui, right, y + 16.0, "Vazio", p.soft, 60.0);
            }
        }
        if delete || (server.is_owner && response.secondary_clicked()) {
            self.go(Screen::Confirm(Confirm::DeleteGroup(server.id, group.id)));
        } else if response.clicked() {
            self.enter(view, group.id);
        }
    }

    /// A conversa em andamento, para voltar, fechar o microfone ou sair.
    pub(super) fn call_bar(&mut self, ui: &mut Ui, view: &View, rect: Rect) {
        let Some((_, group)) = current(view) else { return };
        let p = pal(ui.ctx());
        let bar = clickable(ui, rect, "barra da conversa", &format!("Voltar para {}", group.name));
        ui.painter().rect_filled(rect, CornerRadius::same(20), p.ground);
        highlight(ui, &bar, rect, 20, p.ink);

        let others: Vec<&Participant> = group.participants.iter().filter(|x| x.speaker != view.speaker).collect();
        let most = if rect.width() < 500.0 { 3 } else { 6 };
        let shown = others.len().min(most);
        let y = rect.center().y;
        for (i, person) in others.iter().take(shown).enumerate() {
            let voice = Voice { speaking: false, ..self.voice(view, person) };
            let id = Id::unique(("na barra", person.speaker));
            let at = pos2(rect.left() + 32.0 + 34.0 * i as f32, y);
            shape::paint(ui, id, at, 24.0, shape::of(&person.user), voice);
        }
        let mut x = rect.left() + if shown == 0 { 20.0 } else { 18.0 + 34.0 * shown as f32 };
        if others.len() > shown {
            let extra = format!("+{}", others.len() - shown);
            x += SMALL.paint(ui, pos2(x, y - SMALL.line_height() / 2.0), &extra, p.soft, 60.0).width() + 8.0;
        }
        let width = (rect.right() - 113.0 - x).max(0.0);
        BODY.paint(ui, pos2(x, y - BODY.line_height() / 2.0), &group.name, p.ink, width);

        self.small_mic(ui, view, pos2(rect.right() - 79.0, y), p.paper);
        let width = BODY.width(ui, "Sair");
        let zone = Rect::from_min_size(pos2(rect.right() - width - 27.0, y - 22.0), vec2(width + 20.0, BUTTON));
        if button_in(ui, zone, "Sair", Kind::Text).clicked() {
            // Sai e continua onde está.
            self.client.send(ClientMsg::LeaveGroup);
        } else if bar.clicked() {
            self.go(Screen::Call);
        }
    }
}
