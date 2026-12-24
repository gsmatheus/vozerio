//! Marca de voz: a forma única que nasce de um ID.
//!
//! Cheia, microfone aberto; com ondas, falando; vazada, microfone fechado.

use eframe::egui::{Color32, Mesh, Painter, Pos2, Shape, Stroke, vec2};
use std::f32::consts::TAU;

#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    Open,
    Speaking,
    Closed,
}

#[derive(Clone, Copy)]
struct Wave {
    lobes: f32,
    height: f32,
    phase: f32,
}

#[derive(Clone)]
pub struct Mark {
    waves: [Wave; 2],
    /// Raios dos contornos internos, do maior para o menor.
    cuts: &'static [f32],
}

macro_rules! mark {
    ($a:expr, $b:expr, $cuts:expr) => {
        Mark {
            waves: [
                Wave { lobes: $a.0, height: $a.1, phase: $a.2 },
                Wave { lobes: $b.0, height: $b.1, phase: $b.2 },
            ],
            cuts: &$cuts,
        }
    };
}

/// Marcas desenhadas no Figma: servem de ilustração e de base para as geradas.
pub const VOCE: Mark = mark!((5.0, 0.16, 0.3), (10.0, 0.05, 0.0), [0.66, 0.56]);
pub const LIA: Mark = mark!((3.0, 0.15, 0.5), (6.0, 0.05, 1.0), [0.5, 0.4]);
pub const CAIO: Mark = mark!((8.0, 0.11, 0.0), (0.0, 0.0, 0.0), [0.7, 0.63, 0.4, 0.33]);
pub const BETO: Mark = mark!((4.0, 0.17, 0.78), (8.0, 0.05, 3.1), [0.36]);
pub const NARA: Mark = mark!((6.0, 0.2, 0.5), (0.0, 0.0, 0.0), [0.58, 0.5]);
pub const DAVI: Mark = mark!((12.0, 0.075, 0.0), (3.0, 0.05, 0.4), [0.74, 0.67]);
pub const IARA: Mark = mark!((7.0, 0.15, 0.2), (14.0, 0.045, 0.0), [0.42, 0.33]);
pub const TOME: Mark = mark!((2.0, 0.15, 0.6), (4.0, 0.07, 0.0), [0.68, 0.58, 0.36, 0.26]);
pub const ROSA: Mark = mark!((9.0, 0.12, 0.1), (3.0, 0.07, 1.2), [0.55, 0.3]);
const DRAWN: [Mark; 9] = [VOCE, LIA, CAIO, BETO, NARA, DAVI, IARA, TOME, ROSA];

impl Mark {
    /// O mesmo ID dá sempre a mesma marca, em qualquer computador.
    pub fn from_id(id: &[u8]) -> Self {
        #[cfg(feature = "demo")]
        if let [n, rest @ ..] = id
            && rest.iter().all(|b| *b == 0)
            && let Some(mark) = DRAWN.get(*n as usize)
        {
            return mark.clone();
        }
        // FNV-1a para resumir o ID e splitmix64 para tirar vários números dele.
        let mut state = id.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
        });
        let mut next = move || {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let shape = &DRAWN[(next() % 9) as usize];
        let cuts = DRAWN[(next() % 9) as usize].cuts;
        let mut unit = || (next() >> 40) as f32 / (1u64 << 24) as f32;
        let [mut a, mut b] = shape.waves;
        a.height *= 0.8 + 0.35 * unit();
        a.phase = unit() * TAU;
        if b.lobes == 0.0 {
            b = Wave { lobes: 3.0, height: 0.03 + 0.05 * unit(), phase: 0.0 };
        }
        b.phase = unit() * TAU;
        Self { waves: [a, b], cuts }
    }

    /// Raio na direção `t`; o maior possível é 1. `soft` alisa ou acentua as ondas.
    fn radius(&self, t: f32, soft: f32) -> f32 {
        let sum: f32 = self.waves.iter().map(|w| w.height * soft).sum();
        let wave: f32 = self.waves.iter().map(|w| w.height * soft * (w.lobes * t + w.phase).cos()).sum();
        (1.0 + wave) / (1.0 + sum)
    }

    /// `size` é o lado do quadro de 200 do desenho; `pulse`, de 0 a 1, empurra as ondas para fora.
    pub fn paint(&self, painter: &Painter, center: Pos2, size: f32, look: Look, color: Color32, pulse: f32) {
        if !painter.clip_rect().expand(size).contains(center) {
            return;
        }
        let k = size / 200.0;
        let steps = (size * 1.6).clamp(120.0, 720.0) as usize;
        let ring = |r: f32, soft: f32| -> Vec<Pos2> {
            let point = |i| {
                let t = i as f32 / steps as f32 * TAU;
                center + vec2(t.cos(), t.sin()) * self.radius(t, soft) * r * k
            };
            (0..steps).map(point).collect()
        };
        if look == Look::Closed {
            painter.add(Shape::closed_line(ring(64.5, 1.0), Stroke::new(3.0 * k, color)));
            return;
        }
        let mut edges = vec![ring(66.0, 1.0)];
        edges.extend(self.cuts.iter().enumerate().map(|(i, cut)| ring(66.0 * cut, 1.0 - 0.25 * i as f32)));
        // Meio pixel para cada lado suaviza as bordas.
        let feather = 0.5 / painter.pixels_per_point();
        let mut mesh = Mesh::default();
        for pair in edges.chunks(2) {
            fill(&mut mesh, center, &pair[0], pair.get(1).map(Vec::as_slice), feather, color);
        }
        painter.add(mesh);
        if look == Look::Speaking {
            for (i, (r, width)) in [(76.0, 3.2), (86.0, 2.2), (96.0, 1.3)].into_iter().enumerate() {
                let push = 1.0 + 0.012 * (i + 1) as f32 * pulse;
                let points = ring(r * push, 1.0 + 0.12 * i as f32);
                painter.add(Shape::closed_line(points, Stroke::new(width * k, color)));
            }
        }
    }
}

/// Preenche entre dois contornos com os mesmos ângulos; sem `inner`, vai até o centro.
fn fill(mesh: &mut Mesh, center: Pos2, outer: &[Pos2], inner: Option<&[Pos2]>, feather: f32, color: Color32) {
    let steps = outer.len() as u32;
    let base = mesh.vertices.len() as u32;
    let mut lanes: Vec<(&[Pos2], f32, Color32)> =
        vec![(outer, feather, Color32::TRANSPARENT), (outer, -feather, color)];
    if let Some(inner) = inner {
        lanes.extend([(inner, feather, color), (inner, -feather, Color32::TRANSPARENT)]);
    }
    for (points, shift, color) in &lanes {
        for p in *points {
            mesh.colored_vertex(*p + (*p - center).normalized() * *shift, *color);
        }
    }
    for lane in 0..lanes.len() as u32 - 1 {
        for i in 0..steps {
            let (a, b) = (base + lane * steps + i, base + lane * steps + (i + 1) % steps);
            mesh.add_triangle(a, b, a + steps);
            mesh.add_triangle(b, b + steps, a + steps);
        }
    }
    if inner.is_none() {
        let middle = mesh.vertices.len() as u32;
        mesh.colored_vertex(center, color);
        for i in 0..steps {
            mesh.add_triangle(base + steps + i, base + steps + (i + 1) % steps, middle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marca_depende_so_do_id() {
        let shape = |id: &[u8]| {
            let m = Mark::from_id(id);
            (0..36).map(|i| (m.radius(i as f32 / 36.0 * TAU, 1.0) * 1e4) as i32).collect::<Vec<_>>()
        };
        assert_eq!(shape(&[7; 32]), shape(&[7; 32]));
        assert_ne!(shape(&[7; 32]), shape(&[8; 32]));
    }

    #[test]
    fn raio_nunca_passa_do_quadro() {
        for n in 0..=255u8 {
            let m = Mark::from_id(&[n; 32]);
            let radii = (0..360).map(|i| m.radius((i as f32).to_radians(), 1.24));
            assert!(radii.into_iter().all(|r| (0.3..=1.0001).contains(&r)));
        }
    }
}
