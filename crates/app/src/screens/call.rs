//! Na conversa: a cor do servidor toma a janela e quem fala cresce.

use crate::{
    mark::{Look, Mark},
    theme::*,
    ui::{App, LEVEL_MAX, Screen, count_people, current, elapsed, list_names},
    widgets::*,
};
use eframe::egui::{Id, Pos2, Rect, Ui, Vec2, pos2, vec2};
use std::{sync::atomic::Ordering::Relaxed, time::Instant};
use vozerio_client_core::{Status, View, audio::Problem};
use vozerio_protocol::{ClientMsg, GroupInfo, Participant, ServerInfo};

const TITLE_WIDTH: f32 = 610.0;

struct Slot {
    center: Pos2,
    size: f32,
}

/// Lugar de cada marca: os outros, com o destaque primeiro, e a própria pessoa no fim.
fn slots(others: usize, lead_size: f32, area: Vec2) -> Vec<Slot> {
    let shift = vec2(area.x - DESIGN.x, (area.y - DESIGN.y) / 2.0);
    let at = |x: f32, y: f32, size: f32| Slot { center: pos2(x, y) + shift, size };
    let lead = at(850.0, 250.0, lead_size);
    match others {
        0 => vec![at(850.0, 290.0, 370.0)],
        1 => vec![lead, at(730.0, 540.0, 210.0)],
        2 => vec![lead, at(1140.0, 250.0, 230.0), at(730.0, 540.0, 210.0)],
        3 => vec![
            lead,
            at(1140.0, 215.0, 230.0),
            at(1110.0, 440.0, 230.0),
            at(670.0, 540.0, 210.0),
        ],
        _ => grid(others + 1, Rect::from_min_max(pos2(640.0, 60.0), pos2(area.x - 30.0, area.y - 210.0))),
    }
}

/// Muita gente: todos do mesmo tamanho, o maior que couber.
fn grid(count: usize, area: Rect) -> Vec<Slot> {
    let size_with = |cols: usize| {
        let rows = count.div_ceil(cols);
        let cell = area.size() / vec2(cols as f32, rows as f32);
        cell.x.min(cell.y - 42.0).min(230.0)
    };
    let cols = (1..=count).max_by(|a, b| size_with(*a).total_cmp(&size_with(*b))).unwrap_or(1);
    let (rows, size) = (count.div_ceil(cols), size_with(cols));
    let cell = area.size() / vec2(cols as f32, rows as f32);
    let slot = |i: usize| {
        let row = i / cols;
        // A última linha, mais curta, fica centralizada.
        let in_row = if row + 1 == rows { count - row * cols } else { cols };
        let x = area.center().x + ((i % cols) as f32 - (in_row as f32 - 1.0) / 2.0) * cell.x;
        Slot { center: pos2(x, area.top() + row as f32 * cell.y + size / 2.0), size }
    };
    (0..count).map(slot).collect()
}

/// Tamanho da marca e distância do centro dela até o nome.
fn mark_and_name(slot: &Slot, others: usize, look: Look, offline: bool) -> (f32, f32) {
    let (size, below) = match look {
        // Na grade o nome já fica fora do alcance das ondas.
        _ if others > 3 => (slot.size, 0.49),
        Look::Speaking if slot.size > 300.0 => (slot.size, 0.49),
        // Nos lugares pequenos as ondas precisam caber entre os vizinhos e a barra do microfone.
        Look::Speaking => (slot.size * 0.82, 0.49),
        _ if offline => (slot.size, 0.34),
        _ => (slot.size, 0.33),
    };
    (size, size * below + 8.0)
}

impl App {
    pub fn call(&mut self, ui: &mut Ui, view: &View) {
        let Some((server, group)) = current(view) else { return };
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0, color(server.color));

        let title = self.call_title(ui, &group.name);
        let mic = self.mic_problem();
        let since = view.snapshot_at.map_or(0, |t| t.elapsed().as_secs());
        let details = if mic.is_some() {
            count_people(group.participants.len())
        } else {
            elapsed(u64::from(group.talking_for.unwrap_or(0)) + since)
        };
        let subtitle = format!("{}, {details}", server.name);
        let at = pos2(title.left(), title.bottom() + 16.0);
        if link(ui, at, &subtitle, BODY, INK, false).on_hover_text("Convite, grupos e pessoas").clicked() {
            self.go(Screen::Server(server.id));
        }

        self.arrange(view, group);
        self.people(ui, view, group, 370.0, false);
        if group.participants.len() == 1 {
            let text = "Só você por enquanto.\nMande o convite para alguém.";
            BODY.paint_in(ui, pos2(at.x, at.y + 44.0), text, INK, 420.0, 2);
        }

        let floor = full.bottom() - STRIP_HEIGHT - 24.0;
        let output = self.client.audio.output_problem().filter(|_| !cfg!(feature = "demo"));
        if mic.is_some() || output.is_some() {
            self.sound_notice(ui, mic, output, floor);
        } else {
            self.other_groups(ui, view, server, group, floor);
        }
        let x = full.right() - 40.0 - button_width(ui, "Convidar");
        if mic.is_none() && button(ui, pos2(x, floor - BUTTON_HEIGHT), "Convidar", Kind::Outline).clicked() {
            self.copy_invite(ui, server);
        }

        let levels = self.levels(91);
        let gate = (self.profile.settings.gate / LEVEL_MAX).sqrt();
        // O que fica abaixo do corte não sai daqui, então quase some.
        let levels: Vec<f32> = levels.into_iter().map(|l| if l < gate { l * 0.3 } else { l }).collect();
        let (title, hint, voice) = match mic {
            Some(Problem::Missing) => ("Só ouvindo", "Ligue um microfone para falar", Voice::Silent),
            Some(Problem::Failed) => ("Só ouvindo", "O microfone não abriu", Voice::Silent),
            None if self.client.audio.muted.load(Relaxed) => {
                ("Microfone fechado", "Aperte M para abrir", Voice::Silent)
            }
            None => ("Microfone aberto", "Aperte M para fechar", Voice::Live(&levels)),
        };
        self.strip(ui, &Strip { title, hint, voice, color: color(server.color) });
    }

    fn strip(&mut self, ui: &mut Ui, strip: &Strip) {
        let clicks = mic_strip(ui, strip);
        if clicks.mic {
            self.toggle_mute();
        }
        if clicks.leave {
            self.client.send(ClientMsg::LeaveGroup);
        }
        if clicks.sound && !matches!(strip.voice, Voice::Offline) {
            self.go(Screen::Sound);
        }
    }

    fn call_title(&self, ui: &Ui, text: &str) -> Rect {
        let t = GIANT.fitting(ui, text, TITLE_WIDTH, 2);
        t.paint_in(ui, ui.max_rect().min + vec2(40.0, 84.0), text, INK, TITLE_WIDTH, 2)
    }

    /// Mantém cada pessoa no lugar e troca o destaque quando outra começa a falar.
    fn arrange(&mut self, view: &View, group: &GroupInfo) {
        let others: Vec<&Participant> = group.participants.iter().filter(|p| p.speaker != view.speaker).collect();
        self.order.retain(|id| others.iter().any(|p| p.speaker == *id));
        for p in &others {
            if !self.order.contains(&p.speaker) {
                self.order.push(p.speaker);
            }
        }
        let speaking = |id: &u32| {
            others.iter().any(|p| p.speaker == *id && self.look(view, p) == Look::Speaking)
        };
        // Com muita gente todos têm o mesmo tamanho, então ninguém muda de lugar.
        if others.len() <= 3
            && self.order.first().is_some_and(|lead| !speaking(lead))
            && let Some(i) = self.order.iter().position(speaking)
        {
            self.order.swap(0, i);
        }
    }

    fn people(&self, ui: &Ui, view: &View, group: &GroupInfo, lead_size: f32, offline: bool) {
        let full = ui.max_rect();
        let find = |id: &u32| group.participants.iter().find(|p| p.speaker == *id);
        let mut people: Vec<&Participant> = self.order.iter().filter_map(find).collect();
        people.extend(group.participants.iter().find(|p| p.speaker == view.speaker));
        let others = self.order.len();
        let pulse = super::home::pulse(ui);
        for (p, slot) in people.iter().zip(slots(others, lead_size, full.size())) {
            // As marcas deslizam para o novo lugar.
            let id = Id::unique(("lugar", p.speaker));
            let slide = |axis: &str, to: f32| ui.ctx().animate_value_with_time(id.with(axis), to, 0.22);
            let center = full.min + vec2(slide("x", slot.center.x), slide("y", slot.center.y));
            let look = if offline { Look::Closed } else { self.look(view, p) };
            let (size, below) = mark_and_name(&slot, others, look, offline);
            let (size, below) = (slide("tamanho", size), slide("nome", below));
            Mark::from_id(&p.user).paint(ui.painter(), center, size, look, INK, pulse);

            let t = match slot.size {
                s if s > 300.0 => SUBTITLE,
                s if s > 170.0 => GROUP,
                s if s > 100.0 => BODY_STRONG,
                _ => SMALL,
            };
            let name = if p.speaker == view.speaker { "Você" } else { &p.name };
            t.paint_centered(ui, center.x, center.y + below, name, INK, slot.size + 20.0);
        }
    }

    fn other_groups(&mut self, ui: &mut Ui, view: &View, server: &ServerInfo, group: &GroupInfo, floor: f32) {
        const MAX: usize = 5;
        let others: Vec<&GroupInfo> = server.groups.iter().filter(|g| g.id != group.id).collect();
        if others.is_empty() {
            return;
        }
        let x = ui.max_rect().left() + 40.0;
        let (line, gap) = (BODY.line_height(), 6.0);
        let shown = others.len().min(MAX);
        let mut y = floor - shown as f32 * (line + gap) - SMALL.line_height();
        SMALL.paint(ui, pos2(x, y), "Outros grupos daqui", INK);
        y += SMALL.line_height() + gap;
        for g in others.into_iter().take(MAX) {
            let name = BODY_STRONG.paint_in(ui, pos2(x, y), &g.name, INK, 300.0, 1);
            let who = if g.participants.is_empty() {
                "Ninguém".to_owned()
            } else {
                list_names(g.participants.iter().map(|p| p.name.as_str()))
            };
            let who = BODY.paint_in(ui, pos2(name.right() + 12.0, y), &who, INK, 490.0 - name.width(), 1);
            let label = format!("Ir para {}", g.name);
            let go = clickable(ui, name.union(who).expand2(vec2(0.0, 3.0)), ("ir", g.id), &label);
            if go.on_hover_text(label).clicked() {
                self.enter(view, g.id);
            }
            y += line + gap;
        }
    }

    fn sound_notice(&mut self, ui: &mut Ui, mic: Option<Problem>, output: Option<Problem>, floor: f32) {
        let (what, meaning, action) = match (mic, output) {
            (Some(Problem::Missing), _) => (
                "Não achei nenhum microfone.",
                "Você ouve todo mundo, mas ninguém ouve você.",
                "Escolher microfone",
            ),
            (Some(Problem::Failed), _) => (
                "O microfone não abriu.",
                "Você ouve todo mundo, mas ninguém ouve você.",
                "Escolher microfone",
            ),
            _ => (
                "Não achei onde tocar o som.",
                "As pessoas ouvem você, mas você não ouve ninguém.",
                "Escolher onde ouvir",
            ),
        };
        let x = ui.max_rect().left() + 40.0;
        let top = floor - BUTTON_HEIGHT - 18.0 - 2.0 * BODY.line_height();
        BODY.paint_in(ui, pos2(x, top), &format!("{what}\n{meaning}"), INK, 520.0, 3);
        if button(ui, pos2(x, floor - BUTTON_HEIGHT), action, Kind::Outline).clicked() {
            self.go(Screen::Sound);
        }
    }

    pub fn reconnecting(&mut self, ui: &mut Ui, view: &View) {
        let Status::Reconnecting { retry_at } = view.status else { return };
        let call = current(view);
        let server = call.map(|(s, _)| s).or(view.snapshot.servers.first());
        let fill = color(server.map(|s| s.color).unwrap_or_default());
        ui.painter().rect_filled(ui.max_rect(), 0, fill);

        let title = self.call_title(ui, "Voltando para vocês");
        let left = retry_at.map(|t| t.saturating_duration_since(Instant::now()).as_secs_f32().ceil() as u32);
        let text = match left {
            None | Some(0) => "A conexão caiu. Tentando agora.".to_owned(),
            Some(1) => "A conexão caiu. Nova tentativa em 1 segundo.".to_owned(),
            Some(n) => format!("A conexão caiu. Nova tentativa em {n} segundos."),
        };
        let text = BODY.paint(ui, pos2(title.left(), title.bottom() + 16.0), &text, INK);
        let at = pos2(title.left(), text.bottom() + 37.0);
        let waiting = left.is_some_and(|n| n > 0);
        let retry = ui.add_enabled_ui(waiting, |ui| button(ui, at, "Tentar agora", Kind::Full)).inner;
        if retry.clicked() {
            self.client.retry_now();
        }
        let Some((_, group)) = call else {
            let at = pos2(retry.rect.right() + 14.0, at.y);
            if button(ui, at, "Trocar de endereço", Kind::Outline).clicked() {
                self.client.disconnect();
            }
            let center = ui.max_rect().min + slots(0, 330.0, ui.max_rect().size())[0].center.to_vec2();
            Mark::from_id(&self.me()).paint(ui.painter(), center, 330.0, Look::Closed, INK, 0.0);
            return;
        };
        self.arrange(view, group);
        self.people(ui, view, group, 330.0, true);
        let (title, hint) = ("Sem conexão", "Sua voz não está saindo");
        self.strip(ui, &Strip { title, hint, voice: Voice::Offline, color: fill });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nome_de_quem_fala_nao_entra_na_barra() {
        for area in [DESIGN, vec2(1700.0, 800.0), vec2(1280.0, 1000.0)] {
            for others in 0..40 {
                for slot in slots(others, 370.0, area) {
                    let (_, below) = mark_and_name(&slot, others, Look::Speaking, false);
                    let line = if slot.size > 300.0 { SUBTITLE } else { GROUP }.line_height();
                    let bottom = slot.center.y + below + line;
                    assert!(bottom <= area.y - STRIP_HEIGHT, "{others}: {bottom}");
                }
            }
        }
    }

    #[test]
    fn ninguem_se_sobrepoe() {
        for area in [DESIGN, vec2(1700.0, 800.0), vec2(1280.0, 1000.0)] {
            for others in 1..40 {
                let slots = slots(others, 370.0, area);
                assert_eq!(slots.len(), others + 1);
                for (i, a) in slots.iter().enumerate() {
                    assert!(a.size > 20.0 && a.center.x + a.size * 0.4 < area.x);
                    for b in &slots[i + 1..] {
                        assert!(a.center.distance(b.center) > (a.size + b.size) * 0.33, "{others} pessoas");
                    }
                }
            }
        }
    }
}
