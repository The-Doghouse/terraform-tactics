//! Confetti at the end of a match (#423): screen-space paper bits in the winner's colours,
//! fired from both bottom corners and fluttering down. Presentation only; it runs on the
//! game's frame clock and draws into the HUD batch.

use glam::Vec2;
use tt_render::hud::{HudBatch, Rgba};

/// Pieces per burst.
const PIECES: usize = 180;
/// Gravity and the air's drag on paper, per second.
const GRAVITY: f32 = 520.0;
const DRAG: f32 = 1.6;

struct Piece {
    pos: Vec2,
    vel: Vec2,
    /// Turns about its long axis, which is what makes paper flicker.
    spin: f32,
    spin_rate: f32,
    /// Side-to-side flutter phase.
    sway: f32,
    size: f32,
    color: Rgba,
}

/// The confetti in the air.
#[derive(Default)]
pub struct Confetti {
    pieces: Vec<Piece>,
    last: Option<f32>,
}

impl Confetti {
    /// Fire a burst over a `viewport` (px), in `colors`, at `time` (s).
    pub fn burst(&mut self, viewport: Vec2, colors: &[Rgba], time: f32) {
        if colors.is_empty() {
            return;
        }
        let mut seed = 0x2545_f491u32 ^ time.to_bits();
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        let speed = viewport.y * 2.1;
        for i in 0..PIECES {
            // Half from each bottom corner, up and inwards.
            let left = i % 2 == 0;
            let x = if left { 0.0 } else { viewport.x };
            let angle = (60.0 + 25.0 * rnd()).to_radians();
            let dir = Vec2::new(if left { angle.cos() } else { -angle.cos() }, -angle.sin());
            self.pieces.push(Piece {
                pos: Vec2::new(x, viewport.y + 10.0),
                vel: dir * speed * (0.55 + 0.6 * rnd()),
                spin: rnd() * std::f32::consts::TAU,
                spin_rate: 6.0 + 10.0 * rnd(),
                sway: rnd() * std::f32::consts::TAU,
                size: viewport.y / 1080.0 * (14.0 + 10.0 * rnd()),
                color: colors[(rnd() * colors.len() as f32) as usize % colors.len()],
            });
        }
        self.last.get_or_insert(time);
    }

    /// Move everything on to `time` (s), and drop what fell off the bottom.
    pub fn step(&mut self, time: f32, viewport: Vec2) {
        let dt = self.last.map_or(0.0, |l| (time - l).clamp(0.0, 0.1));
        self.last = Some(time);
        let drag = (-DRAG * dt).exp();
        for p in &mut self.pieces {
            p.vel.y += GRAVITY * dt;
            p.vel *= drag;
            p.sway += dt * 3.0;
            p.spin += p.spin_rate * dt;
            p.pos += (p.vel + Vec2::new(p.sway.sin() * 40.0, 0.0)) * dt;
        }
        self.pieces
            .retain(|p| p.pos.y < viewport.y + 40.0 || p.vel.y < 0.0);
    }

    /// Whether any is in the air.
    pub fn active(&self) -> bool {
        !self.pieces.is_empty()
    }

    /// Draw it: each piece is a strip whose width follows its spin, so it flickers.
    pub fn draw(&self, batch: &mut HudBatch) {
        for p in &self.pieces {
            let w = p.size * p.spin.cos().abs().max(0.15);
            let h = p.size * 0.55;
            let shade = 0.75 + 0.25 * p.spin.sin().abs();
            let c = [
                p.color[0] * shade,
                p.color[1] * shade,
                p.color[2] * shade,
                1.0,
            ];
            batch.rect(p.pos - Vec2::new(w, h) / 2.0, Vec2::new(w, h), c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_rises_then_falls_out_of_sight() {
        let vp = Vec2::new(1280.0, 720.0);
        let mut c = Confetti::default();
        c.burst(vp, &[[1.0, 0.5, 0.0, 1.0]], 0.0);
        assert!(c.active());
        let mut t = 0.0;
        let mut highest = vp.y;
        while c.active() && t < 30.0 {
            t += 1.0 / 60.0;
            c.step(t, vp);
            highest = c.pieces.iter().map(|p| p.pos.y).fold(highest, f32::min);
        }
        assert!(
            (0.0..vp.y * 0.3).contains(&highest),
            "it flies well up the screen, not off it ({highest})"
        );
        assert!(!c.active(), "and it's all gone after {t} s");
        assert!(t > 2.0, "but not at once ({t} s)");
    }
}
