//! Na conversa: as formas dos outros no meio e o próprio microfone embaixo.

use super::column;
use crate::{
    shape::{self, Voice},
    theme::*,
    ui::{App, Layout, Mode, Screen, current},
    widgets::*,
};
use eframe::egui::{CornerRadius, Id, Pos2, Rect, ScrollArea, Sense, Ui, UiBuilder, emath::easing, pos2, vec2};
use vozerio_client_core::{View, audio::Problem};
use vozerio_protocol::Participant;

/// Tempo para uma pessoa surgir na conversa.
const BIRTH: f64 = 0.25;
const SMALLEST_SHAPE: f32 = 48.0;

/// Como as formas se arrumam numa área: lado de cada uma e quantas por linha.
struct Grid {
    size: f32,
    cols: usize,
    /// Largura de cada lugar, em relação ao lado.
    spread: f32,
}

impl Grid {
    /// A maior forma que cabe; mais linhas só quando fazem diferença de verdade.
    fn fit(count: usize, area: Rect, largest: f32, spread: f32) -> Self {
        let size_with = |cols: usize| {
            let rows = count.div_ceil(cols) as f32;
            let by_width = area.width() / (cols as f32 * spread - (spread - 1.0));
            let by_height = (area.height() - rows * 28.0 - (rows - 1.0) * 36.0) / (rows * 1.29);
            largest.min(by_width).min(by_height)
        };
        let mut best = (count, size_with(count));
        for cols in (1..count).rev() {
            let size = size_with(cols);
            if size > best.1 * 1.1 {
                best = (cols, size);
            }
        }
        if best.1 >= SMALLEST_SHAPE {
            return Self { size: best.1.floor(), cols: best.0, spread };
        }
        // Gente demais para a altura: o menor tamanho, e a lista rola.
        let cols = ((area.width() / SMALLEST_SHAPE + spread - 1.0) / spread) as usize;
        Self { size: SMALLEST_SHAPE, cols: cols.clamp(1, count), spread }
    }

    fn gap(&self) -> f32 {
        (self.size * 0.29).round()
    }

    /// Forma mais nome.
    fn cell_height(&self) -> f32 {
        self.size + self.gap() + HEAD.line_height()
    }

    fn height(&self, count: usize) -> f32 {
        let rows = count.div_ceil(self.cols) as f32;
        rows * self.cell_height() + (rows - 1.0) * 36.0
    }

    /// Centro da forma na posição `i`, com a primeira linha começando em `top`.
    fn center(&self, i: usize, count: usize, middle: f32, top: f32) -> Pos2 {
        let row = i / self.cols;
        // A última linha, mais curta, fica centralizada.
        let in_row = (count - row * self.cols).min(self.cols);
        let x = middle + ((i % self.cols) as f32 - (in_row as f32 - 1.0) / 2.0) * self.size * self.spread;
        pos2(x, top + row as f32 * (self.cell_height() + 36.0) + self.size / 2.0)
    }
}

impl App {
    pub fn call(&mut self, ui: &mut Ui, layout: Layout, view: &View) {
        let Some((server, group)) = current(view) else { return };
        let p = pal(ui.ctx());
        let pane = layout.pane;
        let col = column(layout);
        let top = pane.top()
            + match layout.mode {
                Mode::Narrow => 70.0,
                Mode::Middle => 84.0,
                Mode::Wide => 114.0,
            };
        let x = pane.center().x.round();
        TITLE.paint_centered(ui, x, top, &group.name, p.ink, col.width());
        let width = BODY.width(ui, &server.name).min(col.width());
        let zone = Rect::from_min_size(pos2(x - width / 2.0 - 10.0, top + 40.0), vec2(width + 20.0, 24.0));
        let name = clickable(ui, zone, "servidor da conversa", &format!("Abrir {}", server.name));
        let name = name.on_hover_text("Convite, grupos e pessoas");
        highlight(ui, &name, zone, 10, p.ink);
        BODY.paint_centered(ui, x, top + 40.0, &server.name, p.soft, width + 1.0);

        let narrow = layout.mode == Mode::Narrow;
        let footer = pane.bottom() - if narrow { 143.0 } else { 100.0 };
        let others: Vec<&Participant> = group.participants.iter().filter(|x| x.speaker != view.speaker).collect();
        // Na tela cheia as formas são maiores e passam da coluna do meio.
        let half = if layout.mode == Mode::Wide { (pane.width() / 2.0 - 20.0).min(460.0) } else { col.width() / 2.0 };
        let area = Rect::from_min_max(pos2(x - half, top + 80.0), pos2(x + half, footer - 16.0));
        // O desenho põe o conjunto um pouco acima do meio do espaço livre.
        let middle = (top + 64.0 + footer) / 2.0 + if narrow { 2.0 } else { -6.0 };
        if others.is_empty() {
            let text = "Só você por enquanto";
            HEAD.paint_centered(ui, x, middle - 48.0, text, p.soft, col.width());
            let width = button_width(ui, "Copiar convite");
            let zone = Rect::from_min_size(pos2(x - width / 2.0, middle), vec2(width, BUTTON));
            let copied = self.just_copied(ui);
            if button_in(ui, zone, if copied { "Copiado" } else { "Copiar convite" }, Kind::Light).clicked() {
                self.copy_invite(ui, server);
            }
        } else {
            self.people(ui, layout.mode, view, &others, area, middle);
        }
        if name.clicked() {
            self.go(Screen::Server(server.id));
        }
        self.call_footer(ui, layout, view, footer);
    }

    fn people(&mut self, ui: &mut Ui, mode: Mode, view: &View, others: &[&Participant], area: Rect, middle: f32) {
        let (largest, spread) = match mode {
            Mode::Narrow => (104.0, 1.49),
            Mode::Middle => (124.0, 1.74),
            Mode::Wide => (176.0, 1.68),
        };
        let count = others.len();
        let grid = Grid::fit(count, area, largest, spread);
        let height = grid.height(count);
        let x = area.center().x.round();
        if height <= area.height() + 1.0 {
            let top = (middle - height / 2.0).clamp(area.top(), (area.bottom() - height).max(area.top())).round();
            for (i, person) in others.iter().enumerate() {
                self.person(ui, view, person, grid.center(i, count, x, top), &grid);
            }
            return;
        }
        let mut child = ui.new_child(UiBuilder::new().id_salt("pessoas").max_rect(area));
        child.set_clip_rect(area.expand(8.0).intersect(ui.clip_rect()));
        ScrollArea::vertical().auto_shrink(false).show(&mut child, |ui| {
            let top = ui.cursor().top() + 8.0;
            for (i, person) in others.iter().enumerate() {
                self.person(ui, view, person, grid.center(i, count, x, top), &grid);
            }
            let used = Rect::from_min_size(pos2(area.left(), top), vec2(area.width(), height + 8.0));
            ui.allocate_rect(used, Sense::hover());
        });
    }

    /// A forma e o nome de alguém; quando o grupo muda, todos deslizam para o lugar novo.
    fn person(&mut self, ui: &mut Ui, view: &View, person: &Participant, at: Pos2, grid: &Grid) {
        let p = pal(ui.ctx());
        let ctx = ui.ctx().clone();
        let id = Id::unique(("na conversa", person.speaker));
        let x = ctx.animate_value_with_time(id.with("x"), at.x, 0.2);
        let size = ctx.animate_value_with_time(id.with("lado"), grid.size, 0.2);
        let now = ui.input(|i| i.time);
        let born = *self.born.entry(person.speaker).or_insert(now);
        let mut grown = ((now - born) / BIRTH).clamp(0.0, 1.0) as f32;
        if cfg!(feature = "demo") {
            grown = 1.0;
        } else if grown < 1.0 {
            ctx.request_repaint();
        }
        let pop = 0.6 + 0.4 * easing::back_out(grown);
        let center = pos2(x, at.y);
        let voice = self.voice(view, person);
        shape::paint(ui, id, center, size * pop, shape::of(&person.user), voice);

        let t = if size >= 80.0 { HEAD } else { SMALL };
        let color = if person.muted { p.soft } else { p.ink };
        let y = at.y + grid.size / 2.0 + grid.gap();
        let width = grid.size * grid.spread - 8.0;
        t.paint_centered(ui, x, y, &person.name, color.gamma_multiply(grown), width);
    }

    fn call_footer(&mut self, ui: &mut Ui, layout: Layout, view: &View, top: f32) {
        let p = pal(ui.ctx());
        let col = column(layout);
        let pane = layout.pane;
        let output = self.client.audio.output_problem().filter(|_| !cfg!(feature = "demo"));
        if let Some(problem) = output {
            let text = match problem {
                Problem::Missing => "Nenhum fone ou caixa de som. Ligue um para ouvir.",
                Problem::Failed => "O som não abriu. Escolha outra saída nos ajustes.",
            };
            SMALL.paint_centered(ui, pane.center().x, top - 24.0, text, p.soft, col.width());
        }
        let (pill, settings, leave) = if layout.mode == Mode::Narrow {
            let y = pane.bottom() - 63.0;
            let half = vec2((col.width() - 12.0) / 2.0, BUTTON);
            (
                Rect::from_min_size(pos2(col.left(), top), vec2(col.width(), 68.0)),
                Rect::from_min_size(pos2(col.left(), y), half),
                Rect::from_min_size(pos2(col.right() - half.x, y), half),
            )
        } else {
            let y = pane.bottom() - 88.0;
            let (a, b) = (button_width(ui, "Ajustes"), button_width(ui, "Sair"));
            // O microfone fica no meio do vão entre os dois botões.
            let middle = (col.left() + a + col.right() - b) / 2.0;
            (
                Rect::from_min_size(pos2((middle - 120.0).round(), top), vec2(240.0, 68.0)),
                Rect::from_min_size(pos2(col.left(), y), vec2(a, BUTTON)),
                Rect::from_min_size(pos2(col.right() - b, y), vec2(b, BUTTON)),
            )
        };
        self.mic_pill(ui, view, pill);
        if button_in(ui, settings, "Ajustes", Kind::Light).clicked() {
            self.go(Screen::Settings);
        }
        if button_in(ui, leave, "Sair", Kind::Light).clicked() {
            self.leave();
        }
    }

    /// O botão do microfone, com a própria forma dentro.
    fn mic_pill(&mut self, ui: &mut Ui, view: &View, rect: Rect) {
        let p = pal(ui.ctx());
        let problem = self.mic_problem();
        let label = match problem {
            Some(Problem::Missing) => "Sem microfone",
            Some(Problem::Failed) => "Microfone não abriu",
            None if self.closed() => "Microfone fechado",
            None => "Microfone aberto",
        };
        let response = clickable(ui, rect, "microfone", label);
        let response = response.on_hover_text(match problem {
            Some(_) => "Você só está ouvindo. Confira o aparelho nos ajustes.",
            None => "Aperte M para abrir ou fechar",
        });
        ui.painter().rect_filled(rect, CornerRadius::same(34), p.ground);
        highlight(ui, &response, rect, 34, p.ink);
        let content = 40.0 + 14.0 + BODY.width(ui, label);
        let left = (rect.left() + (rect.width() - content) / 2.0 - 5.0).round();
        let at = pos2(left + 20.0, rect.center().y);
        shape::paint(ui, Id::unique("eu no microfone"), at, 40.0, shape::of(&self.me()), self.own_voice(view));
        let y = rect.center().y - BODY.line_height() / 2.0;
        BODY.paint(ui, pos2(left + 54.0, y), label, p.ink, rect.width());
        if response.clicked() && problem.is_none() {
            self.toggle_mute();
        }
    }

    /// O microfone redondo da barra e da janela mini.
    pub(super) fn small_mic(&mut self, ui: &mut Ui, view: &View, center: Pos2, fill: eframe::egui::Color32) {
        let p = pal(ui.ctx());
        let rect = Rect::from_center_size(center, vec2(44.0, 44.0));
        let label = if self.closed() { "Abrir o microfone" } else { "Fechar o microfone" };
        let response = clickable(ui, rect, "microfone pequeno", label).on_hover_text(label);
        ui.painter().circle_filled(center, 22.0, fill);
        highlight(ui, &response, rect, 22, p.ink);
        let voice: Voice = self.own_voice(view);
        shape::paint(ui, Id::unique("eu no microfone pequeno"), center, 26.0, shape::of(&self.me()), voice);
        if response.clicked() && self.mic_problem().is_none() {
            self.toggle_mute();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(width: f32, height: f32) -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), vec2(width, height))
    }

    #[test]
    fn tres_pessoas_como_no_desenho() {
        let grid = Grid::fit(3, area(640.0, 370.0), 124.0, 1.74);
        assert_eq!((grid.size, grid.cols), (124.0, 3));
        // Na janela estreita, duas em cima e uma embaixo.
        let grid = Grid::fit(3, area(360.0, 420.0), 104.0, 1.49);
        assert_eq!((grid.size, grid.cols), (104.0, 2));
        // Na tela cheia, maiores e lado a lado.
        let grid = Grid::fit(3, area(920.0, 560.0), 176.0, 1.68);
        assert_eq!((grid.size, grid.cols), (176.0, 3));
    }

    #[test]
    fn muita_gente_ainda_cabe_na_largura() {
        for count in [4, 9, 25, 80, 300] {
            let grid = Grid::fit(count, area(360.0, 300.0), 104.0, 1.49);
            let width = grid.size * (grid.cols as f32 * grid.spread - (grid.spread - 1.0));
            assert!(grid.size >= SMALLEST_SHAPE && width <= 361.0, "{count}");
        }
    }
}
