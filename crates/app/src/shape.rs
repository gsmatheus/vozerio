//! The voice shape: each person is one of the nine Figma shapes, with its own color.
//!
//! Hollow means microphone closed; filled, open; with echoes that swell and recede, speaking.

use crate::{outlines::OUTLINES, theme::*};
use eframe::egui::{Color32, Context, Id, Mesh, Painter, Pos2, Rect, Shape, Stroke, Ui, Vec2, pos2, vec2};
use std::time::Duration;

/// Side of the box the outlines were drawn in.
const BOX: f32 = 124.0;

/// How often what follows the sound is redrawn: about 30 times a second is enough for the echo to
/// move smoothly, whatever the screen's refresh rate.
pub const PACE: Duration = Duration::from_millis(30);

/// Delay and duration, in milliseconds, of each shape's back-and-forth in the prototype.
const BEAT: [(f32, f32); 9] = [
    (80.0, 420.0),
    (140.0, 490.0),
    (200.0, 560.0),
    (80.0, 630.0),
    (140.0, 420.0),
    (200.0, 490.0),
    (80.0, 560.0),
    (140.0, 630.0),
    (200.0, 420.0),
];

#[derive(Clone, Copy, Default)]
pub struct Voice {
    pub closed: bool,
    pub speaking: bool,
    /// Volume from 0 to 1, when the person can be heard; without it, echoes follow the design's beat.
    pub level: Option<f32>,
}

/// The same ID always gives the same shape, on any computer.
pub fn of(user: &[u8]) -> usize {
    #[cfg(feature = "demo")]
    if let [n, rest @ ..] = user
        && rest.iter().all(|b| *b == 0)
    {
        return *n as usize % OUTLINES.len();
    }
    // FNV-1a, with the final bits mixed.
    let mut h = user.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    });
    h = (h ^ (h >> 31)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((h >> 32) % OUTLINES.len() as u64) as usize
}

/// Follows a level at the pace the screen is redrawn. `animate_value_with_time` would ask for a new
/// frame at once on every change of volume, that is, all the time.
pub fn follow(ctx: &Context, id: Id, target: f32) -> f32 {
    let share = 1.0 - (-ctx.input(|i| i.unstable_dt).min(0.1) / 0.05).exp();
    ctx.data_mut(|data| {
        let value = data.get_temp_mut_or(id, target);
        *value += (target - *value) * share;
        *value
    })
}

/// The side of the shape inside a box of side `side` of the design, which leaves
/// room around it for the echo of someone speaking.
pub fn in_box(side: f32) -> f32 {
    side * 0.62
}

/// Draws the shape in a box of side `size` centered on `center`.
pub fn paint(ui: &Ui, id: Id, center: Pos2, size: f32, shape: usize, voice: Voice) {
    if !ui.clip_rect().expand(size).contains(center) {
        return;
    }
    let ctx = ui.ctx();
    let amp = ctx.animate_bool_with_time(id.with("speaking"), voice.speaking && !voice.closed, 0.2);
    // Opening and closing the microphone crossfades between filled and hollow.
    let open = ctx.animate_bool_with_time(id.with("open"), !voice.closed, 0.15);
    let painter = ui.painter();
    let k = size / BOX;
    let outline = &OUTLINES[shape];
    let points: Vec<Pos2> =
        outline.iter().map(|[x, y]| center + (vec2(*x, *y) - Vec2::splat(BOX / 2.0)) * k).collect();
    if open < 1.0 {
        let width = (4.0 * k).max(1.0);
        // The design's stroke sits inside the outline.
        let inner = offset(&points, -width / 2.0);
        let color = pal(ctx).soft.gamma_multiply(1.0 - open);
        painter.add(Shape::closed_line(inner, Stroke::new(width, color)));
    }
    if open == 0.0 {
        return;
    }
    let color = VOICES[shape].gamma_multiply(open);
    let middle = bounds(&points).center();
    let mut grown = 1.0;
    if amp > 0.0 {
        let beat = match voice.level {
            Some(level) => follow(ctx, id.with("volume"), level.clamp(0.0, 1.0)),
            None => beat(shape, ctx.input(|i| i.time)),
        };
        let lerp = |a: f32, b: f32| a + (b - a) * beat;
        // Outer echo first.
        for (extra, alpha) in [(lerp(0.08, 0.52), 0.2), (lerp(0.04, 0.26), 0.3)] {
            let echo = scaled(&points, middle, 1.0 + extra * amp);
            fill(painter, &echo, middle, color.gamma_multiply(alpha * amp));
        }
        grown = 1.0 + 0.04 * beat * amp;
        ctx.request_repaint_after(PACE);
    }
    fill(painter, &scaled(&points, middle, grown), middle, color);
}

/// Swings between "Falando" (speaking, 0) and "Falando alto" (speaking loudly, 1).
fn beat(shape: usize, seconds: f64) -> f32 {
    let (wait, travel) = BEAT[shape % BEAT.len()];
    let period = wait + travel + 50.0 + travel;
    let t = (seconds * 1000.0 % f64::from(period)) as f32;
    let ease = |x: f32| {
        let x = x.clamp(0.0, 1.0);
        x * x * (3.0 - 2.0 * x)
    };
    if t < wait + travel { ease((t - wait) / travel) } else { 1.0 - ease((t - wait - travel - 50.0) / travel) }
}

fn scaled(points: &[Pos2], middle: Pos2, by: f32) -> Vec<Pos2> {
    points.iter().map(|p| middle + (*p - middle) * by).collect()
}

fn bounds(points: &[Pos2]) -> Rect {
    points.iter().fold(Rect::NOTHING, |mut r, p| {
        r.extend_with(*p);
        r
    })
}

/// Outward direction of the outline at each point.
fn normals(points: &[Pos2]) -> Vec<Vec2> {
    let n = points.len();
    let area: f32 = (0..n).map(|i| points[i].to_vec2()).zip((0..n).map(|i| points[(i + 1) % n].to_vec2()))
        .map(|(a, b)| a.x * b.y - a.y * b.x)
        .sum();
    let side = if area > 0.0 { 1.0 } else { -1.0 };
    (0..n)
        .map(|i| {
            let along = points[(i + 1) % n] - points[(i + n - 1) % n];
            vec2(along.y, -along.x).normalized() * side
        })
        .collect()
}

fn offset(points: &[Pos2], by: f32) -> Vec<Pos2> {
    points.iter().zip(normals(points)).map(|(p, n)| *p + n * by).collect()
}

/// Fills an outline that is fully visible from its middle, with a feathered edge.
fn fill(painter: &Painter, points: &[Pos2], middle: Pos2, color: Color32) {
    let feather = 0.5 / painter.pixels_per_point();
    let n = points.len() as u32;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(pos2(middle.x, middle.y), color);
    for (p, normal) in points.iter().zip(normals(points)) {
        mesh.colored_vertex(*p - normal * feather, color);
        mesh.colored_vertex(*p + normal * feather, Color32::TRANSPARENT);
    }
    for i in 0..n {
        let (inner, outer) = (1 + 2 * i, 2 + 2 * i);
        let (next_inner, next_outer) = (1 + 2 * ((i + 1) % n), 2 + 2 * ((i + 1) % n));
        mesh.add_triangle(0, inner, next_inner);
        mesh.add_triangle(inner, outer, next_inner);
        mesh.add_triangle(outer, next_outer, next_inner);
    }
    painter.add(mesh);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_depends_only_on_the_id() {
        assert_eq!(of(&[7; 32]), of(&[7; 32]));
        let used: std::collections::BTreeSet<_> = (1..=200u8).map(|n| of(&[n; 32])).collect();
        assert_eq!(used.len(), OUTLINES.len(), "every shape is used");
    }

    /// The fill starts at the middle, so every edge must wind the same way as seen from there.
    #[test]
    fn outlines_seen_from_the_middle() {
        for outline in OUTLINES {
            let points: Vec<Pos2> = outline.iter().map(|[x, y]| pos2(*x, *y)).collect();
            let middle = bounds(&points).center();
            let turns: Vec<f32> = (0..points.len())
                .map(|i| {
                    let (a, b) = (points[i] - middle, points[(i + 1) % points.len()] - middle);
                    a.x * b.y - a.y * b.x
                })
                .collect();
            assert!(turns.iter().all(|t| *t > 0.0) || turns.iter().all(|t| *t < 0.0));
        }
    }

    #[test]
    fn beat_stays_between_zero_and_one() {
        for shape in 0..9 {
            for ms in 0..3000 {
                assert!((0.0..=1.0).contains(&beat(shape, f64::from(ms) / 1000.0)));
            }
        }
    }
}
