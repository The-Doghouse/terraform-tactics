//! True debris (#513): clods thrown out of a crater in the colours of the ground they came
//! from, bouncing and settling on the terrain, then fading.
//!
//! Right after a carve, the ground around a crater is what was blown out of it, so the
//! scene samples a ring just outside each crater ([`Ground::sample`]) for its materials,
//! and the surface around it for the clods to land on. That needs the terrain when the
//! events arrive (`SceneState::read_terrain`), so it stays presentation: the sim and its
//! events are untouched, and without a terrain the debris falls back to the theme's tint.

use glam::Vec2;
use std::sync::Arc;
use tt_proto::IVec2;
use tt_terrain::Terrain;

/// At most this many clods at once; the oldest go first.
pub const MAX_CLODS: usize = 400;
/// Seconds a clod lies still before it fades.
pub const REST_S: f32 = 4.0;
/// Seconds it takes to fade.
pub const FADE_S: f32 = 1.0;
/// Gravity on clods, px/s².
pub const GRAVITY: f32 = 640.0;

/// How a material's debris looks, from the terrain palette (linear RGB).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MatColors {
    /// Its fill.
    pub base: [f32; 3],
    /// Its shadow tone, for variety.
    pub dark: [f32; 3],
    /// Grass on top, if it grows any (a few clods come out green).
    pub grass: Option<[f32; 3]>,
}

impl MatColors {
    /// Every material's debris colours from a terrain palette.
    pub fn table(p: &crate::terrain::TerrainPalette) -> [MatColors; 16] {
        let rgb = |c: [f32; 4]| [c[0], c[1], c[2]];
        let mut out = [MatColors::default(); 16];
        for (o, l) in out.iter_mut().zip(p.looks.iter()) {
            *o = MatColors {
                base: rgb(l.base),
                dark: rgb(l.dark),
                grass: (l.params[3] > 0.0 && l.params[2] > 0.0).then(|| rgb(l.accent)),
            };
        }
        out
    }
}

/// The ground around one crater: what it's made of, and where the surface is.
#[derive(Clone, Debug)]
pub struct Ground {
    x0: f32,
    step: f32,
    /// Top of the ground per column (`f32::INFINITY`: none, so things fall through).
    tops: Vec<f32>,
    /// The materials round the rim and how much of each, most first.
    pub colors: Vec<(MatColors, f32)>,
}

impl Ground {
    /// Read the ground round a crater at `center` of `radius` px, just after it was carved.
    pub fn sample(t: &Terrain, center: IVec2, radius: f32, looks: &[MatColors; 16]) -> Ground {
        let r = radius.clamp(2.0, 120.0);
        let (cx, cy) = (center.x as f32, center.y as f32);
        // Materials on two rings just outside the rim.
        let mut counts = [0u32; 16];
        for ring in [r + 3.0, r + 8.0] {
            for k in 0..32 {
                let a = k as f32 / 32.0 * std::f32::consts::TAU;
                let (x, y) = ((cx + a.cos() * ring) as i32, (cy + a.sin() * ring) as i32);
                if t.solid_at(x, y) {
                    let m = t.material_at(x, y).0 as usize;
                    if m < 16 {
                        counts[m] += 1;
                    }
                }
            }
        }
        let total: u32 = counts.iter().sum();
        let mut colors: Vec<(MatColors, f32)> = counts
            .iter()
            .enumerate()
            .filter(|(_, &n)| n > 0)
            .map(|(m, &n)| (looks[m], n as f32 / total.max(1) as f32))
            .collect();
        colors.sort_by(|a, b| b.1.total_cmp(&a.1));
        colors.truncate(3);
        // The surface over a span either side as far as clods are thrown, every 2 px: from
        // the blast's level, up out of solid ground or down onto it, within a few radii.
        let step = 2.0;
        let reach = 2.0 * r + 160.0;
        let x0 = cx - reach;
        let n = (2.0 * reach / step) as usize + 1;
        let span = (4.0 * r + 40.0) as i32;
        let start = (cy - r) as i32;
        let tops = (0..n)
            .map(|i| {
                let x = (x0 + i as f32 * step) as i32;
                if t.solid_at(x, start) {
                    (1..span)
                        .find(|d| !t.solid_at(x, start - d))
                        .map_or(f32::INFINITY, |d| (start - d + 1) as f32)
                } else {
                    (1..span)
                        .find(|d| t.solid_at(x, start + d))
                        .map_or(f32::INFINITY, |d| (start + d) as f32)
                }
            })
            .collect();
        Ground {
            x0,
            step,
            tops,
            colors,
        }
    }

    /// Top of the ground at `x` (`f32::INFINITY` off the sampled span or over a drop).
    pub fn top(&self, x: f32) -> f32 {
        let i = ((x - self.x0) / self.step).round();
        if i < 0.0 || i as usize >= self.tops.len() {
            return f32::INFINITY;
        }
        self.tops[i as usize]
    }

    /// A clod's colour for random numbers `a`, `b` in 0..1: a material picked by weight,
    /// shaded between its fill and its dark tone, now and then grass.
    pub fn color(&self, a: f32, b: f32) -> Option<[f32; 3]> {
        let mut acc = 0.0;
        let pick = self
            .colors
            .iter()
            .find(|(_, w)| {
                acc += w;
                a <= acc
            })
            .or(self.colors.first())?
            .0;
        if let Some(g) = pick.grass {
            if b > 0.82 {
                return Some(g);
            }
        }
        let t = b * 0.6;
        Some(std::array::from_fn(|i| {
            pick.base[i] * (1.0 - t) + pick.dark[i] * t
        }))
    }
}

/// One clod in flight or at rest.
#[derive(Clone, Debug)]
pub struct Clod {
    /// Centre, world px.
    pub pos: Vec2,
    /// px/s.
    pub vel: Vec2,
    /// Radians.
    pub angle: f32,
    /// Radians per second.
    pub spin: f32,
    /// Across, px.
    pub size: f32,
    /// Linear RGB.
    pub color: [f32; 3],
    /// Which `fx/clod/<n>`.
    pub shape: u8,
    /// Seconds since it was thrown.
    pub age: f32,
    /// When it came to rest, if it has.
    pub rest: Option<f32>,
    ground: Arc<Ground>,
}

impl Clod {
    /// A clod thrown from `pos` at `vel`, landing on `ground`.
    pub fn new(
        pos: Vec2,
        vel: Vec2,
        size: f32,
        color: [f32; 3],
        shape: u8,
        spin: f32,
        ground: Arc<Ground>,
    ) -> Clod {
        Clod {
            pos,
            vel,
            angle: 0.0,
            spin,
            size,
            color,
            shape,
            age: 0.0,
            rest: None,
            ground,
        }
    }

    /// Advance `dt` seconds: fly, bounce off the ground and walls, come to rest.
    pub fn step(&mut self, dt: f32) {
        self.age += dt;
        if self.rest.is_some() {
            return;
        }
        let half = self.size * 0.4;
        self.vel.y += GRAVITY * dt;
        let nx = self.pos.x + self.vel.x * dt;
        // A wall: the ground ahead rises above it.
        if self.ground.top(nx) < self.pos.y + half - 3.0
            && self.ground.top(self.pos.x) >= self.pos.y
        {
            self.vel.x *= -0.4;
        } else {
            self.pos.x = nx;
        }
        self.pos.y += self.vel.y * dt;
        self.angle += self.spin * dt;
        let top = self.ground.top(self.pos.x);
        if self.vel.y > 0.0 && self.pos.y + half >= top {
            self.pos.y = top - half;
            if self.vel.y > 45.0 {
                self.vel.y *= -0.35;
                self.vel.x *= 0.6;
                self.spin *= -0.6;
            } else {
                self.vel = Vec2::ZERO;
                self.spin = 0.0;
                self.rest = Some(self.age);
            }
        }
    }

    /// Opacity: whole until it has rested [`REST_S`], then fading over [`FADE_S`].
    pub fn alpha(&self) -> f32 {
        match self.rest {
            Some(at) => (1.0 - (self.age - at - REST_S) / FADE_S).clamp(0.0, 1.0),
            None => 1.0,
        }
    }

    /// Faded, or fell away (into the sea or off the sampled ground) long ago.
    pub fn done(&self) -> bool {
        self.alpha() <= 0.0 || (self.rest.is_none() && self.age > 5.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_terrain::{materials as m, MaterialTable};

    fn field() -> Terrain {
        let mut t = Terrain::new(512, 256, &MaterialTable::standard());
        for x in 0..512 {
            for y in 160..256 {
                t.set(x, y, if y < 200 { m::SOIL } else { m::ROCK });
            }
        }
        // A step up on the right.
        for x in 260..512 {
            for y in 120..160 {
                t.set(x, y, m::ROCK);
            }
        }
        t.finish_tick();
        t
    }

    fn looks() -> [MatColors; 16] {
        let mut l = [MatColors::default(); 16];
        l[m::SOIL.0 as usize] = MatColors {
            base: [0.4, 0.25, 0.1],
            dark: [0.2, 0.12, 0.05],
            grass: Some([0.2, 0.6, 0.1]),
        };
        l[m::ROCK.0 as usize] = MatColors {
            base: [0.5, 0.5, 0.5],
            dark: [0.3, 0.3, 0.3],
            grass: None,
        };
        l
    }

    #[test]
    fn the_rim_says_what_was_blown_out_and_where_the_ground_is() {
        let mut t = field();
        let c = IVec2::new(200, 165);
        t.carve_circle(c, 20);
        t.finish_tick();
        let g = Ground::sample(&t, c, 20.0, &looks());
        assert_eq!(
            g.colors[0].0.base,
            [0.4, 0.25, 0.1],
            "soil first: {:?}",
            g.colors
        );
        // The crater floor, the flat beside it, the step up, nothing past the span.
        assert!((g.top(200.0) - 186.0).abs() <= 1.5, "{}", g.top(200.0));
        assert_eq!(g.top(120.0), 160.0);
        assert_eq!(g.top(270.0), 120.0);
        assert_eq!(g.top(-500.0), f32::INFINITY);
        let col = g.color(0.1, 0.1).expect("a colour");
        assert!(col[0] > col[2], "earthy");
        assert_eq!(g.color(0.1, 0.95), Some([0.2, 0.6, 0.1]), "some grass");
    }

    #[test]
    fn clods_fly_bounce_settle_and_fade() {
        let mut t = field();
        let c = IVec2::new(200, 165);
        t.carve_circle(c, 20);
        t.finish_tick();
        let g = Arc::new(Ground::sample(&t, c, 20.0, &looks()));
        let mut clod = Clod::new(
            Vec2::new(200.0, 150.0),
            Vec2::new(-120.0, -220.0),
            3.0,
            [1.0; 3],
            0,
            8.0,
            g.clone(),
        );
        let mut peak = clod.pos.y;
        let mut bounced = false;
        let mut prev_vy = 0.0;
        for _ in 0..240 {
            clod.step(1.0 / 60.0);

            peak = peak.min(clod.pos.y);
            if prev_vy > 0.0 && clod.vel.y < 0.0 {
                bounced = true;
            }
            prev_vy = clod.vel.y;
        }
        assert!(peak < 130.0, "flew up: {peak}");
        assert!(bounced, "bounced");
        let at = clod.rest.expect("came to rest");
        assert!(clod.pos.x < 200.0, "landed to the left");
        assert!(
            (clod.pos.y + 1.2 - g.top(clod.pos.x)).abs() < 0.01,
            "on the ground"
        );
        assert_eq!(clod.alpha(), 1.0);
        clod.age = at + REST_S + FADE_S * 0.5;
        assert!((clod.alpha() - 0.5).abs() < 1e-3);
        clod.age = at + REST_S + FADE_S + 0.1;
        assert!(clod.done());
        // Thrown at the step, it bounces back off the wall.
        let mut wall = Clod::new(
            Vec2::new(250.0, 150.0),
            Vec2::new(200.0, 0.0),
            3.0,
            [1.0; 3],
            0,
            0.0,
            g.clone(),
        );
        for _ in 0..30 {
            wall.step(1.0 / 60.0);
        }
        assert!(wall.pos.x < 260.0 && wall.vel.x <= 0.0, "{:?}", wall.pos);
        // Over a drop with nothing under it, it falls away and is dropped.
        let mut lost = Clod::new(Vec2::new(-400.0, 0.0), Vec2::ZERO, 3.0, [1.0; 3], 0, 0.0, g);
        for _ in 0..400 {
            lost.step(1.0 / 60.0);
        }
        assert!(lost.done() && lost.rest.is_none());
    }
}
