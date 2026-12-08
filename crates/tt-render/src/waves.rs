//! The sea's surface as a height field (#515): splashes and wakes push it, waves spread
//! along it, damp out, and reflect off the shore. The water pass reads it (the surface, the
//! mirror and the foam line all follow it). Presentation only: it never touches the sim.
//!
//! One row of cells, [`CELL`] world px wide, spanning the map and [`MARGIN`] px either side
//! (the sea runs on past the map's edges, #584). A cell whose surface is inside solid
//! ground is shore: held at rest, so a wave reaching it bounces back.

/// World px per cell.
pub const CELL: f32 = 4.0;
/// How far the field runs past each side of the map, world px.
pub const MARGIN: f32 = 1024.0;
/// The most cells (the GPU texture's width).
pub const MAX_CELLS: usize = 4096;
/// Wave speed, world px/s.
const SPEED: f32 = 150.0;
/// Velocity damping, 1/s: a big splash's rings are gone in a few seconds.
const DAMP: f32 = 1.3;
/// Height pulled back to rest, 1/s² (so nothing drifts).
const REST: f32 = 0.6;
/// Sub-steps' length, s (stable for `SPEED`/`CELL`).
const STEP: f32 = 1.0 / 240.0;
/// The tallest a wave is drawn, world px either way.
const MAX_H: f32 = 22.0;

/// The surface's height field.
#[derive(Clone, Debug, Default)]
pub struct Waves {
    /// World x of cell 0's left edge.
    x0: f32,
    /// Displacement, world px (+ down, like world y).
    h: Vec<f32>,
    /// Its rate, px/s.
    v: Vec<f32>,
    /// Shore cells, held at rest.
    shore: Vec<bool>,
    /// The sea level the shore was found at.
    level: Option<f32>,
    /// Time not yet stepped, s.
    left: f32,
    /// Something moved since the last upload.
    pub dirty: bool,
}

impl Waves {
    /// Size the field for a map `width` px wide; a new width starts it calm.
    pub fn resize(&mut self, width: f32) {
        let n = (((width + 2.0 * MARGIN) / CELL).ceil() as usize).min(MAX_CELLS);
        if n != self.h.len() {
            self.x0 = -MARGIN;
            self.h = vec![0.0; n];
            self.v = vec![0.0; n];
            self.shore = vec![false; n];
            self.level = None;
            self.dirty = true;
        }
    }

    /// Find the shore at sea level `level` (world y): cells whose surface is solid.
    /// Cheap enough to redo whenever the terrain or the level changes.
    pub fn find_shore(&mut self, terrain: &tt_terrain::Terrain, level: f32) {
        let y = level.round() as i32;
        for (i, s) in self.shore.iter_mut().enumerate() {
            let x = (self.x0 + (i as f32 + 0.5) * CELL) as i32;
            *s = (0..terrain.width() as i32).contains(&x)
                && (terrain.is_solid(x, y) || terrain.is_solid(x, y + 1));
        }
        self.level = Some(level);
    }

    /// The sea level the shore was last found at.
    pub fn level(&self) -> Option<f32> {
        self.level
    }

    /// Cells.
    pub fn len(&self) -> usize {
        self.h.len()
    }

    /// No field (no map yet).
    pub fn is_empty(&self) -> bool {
        self.h.is_empty()
    }

    /// World x of cell 0's left edge.
    pub fn x0(&self) -> f32 {
        self.x0
    }

    /// The heights, world px (+ down), for the GPU.
    pub fn heights(&self) -> &[f32] {
        &self.h
    }

    /// The displacement at world `x`, interpolated.
    pub fn height_at(&self, x: f32) -> f32 {
        if self.h.is_empty() {
            return 0.0;
        }
        let f = ((x - self.x0) / CELL - 0.5).clamp(0.0, (self.h.len() - 1) as f32);
        let i = f.floor() as usize;
        let j = (i + 1).min(self.h.len() - 1);
        let t = f - i as f32;
        self.h[i] * (1.0 - t) + self.h[j] * t
    }

    /// Something hit the surface at world `x`: push it down (a crater that rebounds into
    /// a crown and spreads as rings) by `depth` px over a `width` px wide patch.
    pub fn splash(&mut self, x: f32, depth: f32, width: f32) {
        self.push(x, depth * 16.0, width);
    }

    /// Push the surface down at `x` by `speed` px/s over `width` px (a wake, a splash),
    /// lifting a rim twice as wide by half as much: no water is lost, so what spreads is
    /// rings, not a lasting hollow (a one-signed push would leave a plateau behind the
    /// fronts).
    pub fn push(&mut self, x: f32, speed: f32, width: f32) {
        if self.h.is_empty() {
            return;
        }
        let c = (x - self.x0) / CELL;
        let sigma = (width / CELL).max(0.8);
        let reach = (sigma * 6.0).ceil() as i32;
        for k in -reach..=reach {
            let i = c.floor() as i32 + k;
            if i < 0 || i as usize >= self.h.len() || self.shore[i as usize] {
                continue;
            }
            let d = (i as f32 + 0.5 - c) / sigma;
            let hat = (-0.5 * d * d).exp() - 0.5 * (-0.125 * d * d).exp();
            self.v[i as usize] += speed * hat;
        }
        self.dirty = true;
    }

    /// Run the waves on by `dt` seconds.
    pub fn step(&mut self, dt: f32) {
        if self.h.is_empty() {
            return;
        }
        self.left = (self.left + dt.clamp(0.0, 0.1)).min(0.1);
        let k = (SPEED / CELL) * (SPEED / CELL);
        let n = self.h.len();
        let mut moved = false;
        while self.left >= STEP {
            self.left -= STEP;
            for i in 0..n {
                if self.shore[i] {
                    self.h[i] = 0.0;
                    self.v[i] = 0.0;
                    continue;
                }
                // Open ends let waves run out of the field.
                let l = if i > 0 { self.h[i - 1] } else { self.h[i] };
                let r = if i + 1 < n { self.h[i + 1] } else { self.h[i] };
                let a = k * (l + r - 2.0 * self.h[i]) - DAMP * self.v[i] - REST * self.h[i];
                self.v[i] += a * STEP;
            }
            for i in 0..n {
                self.h[i] = (self.h[i] + self.v[i] * STEP).clamp(-MAX_H, MAX_H);
            }
            moved = true;
        }
        if moved {
            // Settle tiny motion to exactly calm, so an idle sea uploads nothing.
            let busy =
                self.h.iter().any(|h| h.abs() > 0.04) || self.v.iter().any(|v| v.abs() > 0.2);
            if busy {
                self.dirty = true;
            } else if self.h.iter().any(|h| *h != 0.0) {
                self.h.iter_mut().for_each(|h| *h = 0.0);
                self.v.iter_mut().for_each(|v| *v = 0.0);
                self.dirty = true;
            }
        }
    }

    /// The largest displacement anywhere, px.
    pub fn peak(&self) -> f32 {
        self.h.iter().fold(0.0, |m, h| m.max(h.abs()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sea(width: f32) -> Waves {
        let mut w = Waves::default();
        w.resize(width);
        w
    }

    #[test]
    fn a_splash_spreads_as_rings_and_dies_away() {
        let mut w = sea(1024.0);
        w.splash(500.0, 6.0, 8.0);
        w.step(0.1);
        assert!(w.height_at(500.0) > 1.0, "a hollow where it went in");
        // After a while the wave has travelled out both ways.
        for _ in 0..30 {
            w.step(1.0 / 60.0);
        }
        let (l, r) = (
            w.height_at(500.0 - 80.0).abs(),
            w.height_at(500.0 + 80.0).abs(),
        );
        assert!(l > 0.2 && r > 0.2, "rings reach out: {l} {r}");
        assert!((l - r).abs() < 0.2 * l.max(r), "evenly: {l} {r}");
        for _ in 0..600 {
            w.step(1.0 / 60.0);
        }
        assert_eq!(w.peak(), 0.0, "and the sea is calm again");
    }

    #[test]
    fn the_shore_holds_still_and_turns_waves_back() {
        let mut w = sea(1024.0);
        // A wall of shore cells right of x = 600.
        for (i, s) in w.shore.iter_mut().enumerate() {
            *s = w.x0 + (i as f32 + 0.5) * CELL > 600.0;
        }
        w.splash(560.0, 6.0, 6.0);
        let mut back = 0.0f32;
        for f in 0..90 {
            w.step(1.0 / 60.0);
            assert_eq!(w.height_at(640.0), 0.0, "the shore never moves");
            if f > 30 {
                back = back.max(w.height_at(520.0).abs());
            }
        }
        assert!(back > 0.1, "the wave comes back off the shore: {back}");
    }

    #[test]
    fn it_never_overflows_and_stays_bounded() {
        let mut w = sea(512.0);
        for _ in 0..50 {
            w.splash(256.0, 40.0, 30.0);
            w.step(1.0 / 60.0);
        }
        assert!(w.peak() <= MAX_H);
        assert!(w.heights().iter().all(|h| h.is_finite()));
    }
}
