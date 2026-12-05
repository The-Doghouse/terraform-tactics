//! Crater scars (#513): the battlefield remembers the fight. Blasts char their rims and
//! soot the ground around them, rays leave bullet holes and scorch, frost blasts leave
//! rime, acid stains, and a flame that lands burns its spot. Fresh craters glow at the rim
//! and cool over a few seconds.
//!
//! A [`ScarMap`] is a quarter-resolution RGBA8 grid over the terrain (R char, G soot,
//! B frost, A stain) that `terrain.wgsl` samples and paints into the surface band of solid
//! ground. It is derived only from [`SimEvent`]s, so every peer, spectator and replay that
//! sees the same events gets the same scars (a replay seek rebuilds them from its event
//! log). Presentation only: nothing here reaches the sim.

use crate::blasts::Style;
use crate::tracers::TracerStyle;
use glam::Vec2;
use std::collections::BTreeMap;
use tt_proto::{RayEnd, SimEvent, WeaponId};

/// World px per scar cell.
pub const CELL: u32 = 4;
/// At most this many craters glow at once (the newest win).
pub const MAX_HOT: usize = 16;

/// A changed rectangle of cells, `(x0, y0, x1, y1)` (exclusive), and its RGBA8 texels.
pub type Dirty = ((u32, u32, u32, u32), Vec<u8>);

/// What a stamp leaves, one channel of the map each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Black, burnt: crater rims, bolts, flames.
    Char = 0,
    /// A grey wash: around blasts, bullet holes.
    Soot = 1,
    /// Rime: frost blasts and the freeze ray.
    Frost = 2,
    /// A green-yellow stain: acid and poison.
    Stain = 3,
}

/// One mark: full `strength` within `inner` px of `at`, fading out by `outer`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stamp {
    /// Centre, world px.
    pub at: Vec2,
    /// Full strength within this radius, px.
    pub inner: f32,
    /// Nothing past this radius, px.
    pub outer: f32,
    /// What it leaves.
    pub mark: Mark,
    /// 0..1.
    pub strength: f32,
}

/// A crater rim glowing as it cools.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hot {
    /// Centre, world px.
    pub at: Vec2,
    /// Crater radius, px.
    pub radius: f32,
    /// When it went off (the renderer's clock), s.
    pub born: f32,
    /// How long it glows, s.
    pub life: f32,
    /// Glow colour (HDR, linear).
    pub color: [f32; 3],
}

impl Hot {
    /// How bright it glows at `now`: 1 when fresh, easing to 0 at the end of its life.
    pub fn intensity(&self, now: f32) -> f32 {
        let age = now - self.born;
        if !(0.0..self.life).contains(&age) {
            return 0.0;
        }
        (1.0 - age / self.life).powi(2)
    }
}

/// What the renderer knows of the match's weapons, to judge their marks.
#[derive(Clone, Copy, Debug)]
pub struct Looks<'a> {
    /// Blast style per `WeaponId` (#512).
    pub blasts: &'a [Style],
    /// Tracer style per ray weapon (#511).
    pub tracers: &'a BTreeMap<WeaponId, TracerStyle>,
}

impl Looks<'_> {
    fn blast(&self, w: Option<WeaponId>) -> Style {
        w.and_then(|w| self.blasts.get(w.0 as usize).copied())
            .unwrap_or_default()
    }
}

/// Whether `ev` leaves a mark (a replay keeps these to rebuild scars after a seek).
pub fn marks(ev: &SimEvent) -> bool {
    matches!(
        ev,
        SimEvent::Explosion { .. }
            | SimEvent::Ray {
                end: RayEnd::Terrain(_),
                ..
            }
            | SimEvent::FireLanded { .. }
    )
}

/// The marks `ev` leaves, and the glow of its rim if it has one.
pub fn stamps(ev: &SimEvent, looks: &Looks<'_>, out: &mut Vec<Stamp>) -> Option<Hot> {
    let f = crate::scene::to_f32;
    let v = |p: tt_proto::Vec2Fx| Vec2::new(f(p.x), f(p.y));
    let mut put = |at: Vec2, inner: f32, outer: f32, mark: Mark, strength: f32| {
        out.push(Stamp {
            at,
            inner,
            outer,
            mark,
            strength,
        })
    };
    match ev {
        SimEvent::Explosion {
            pos,
            radius,
            weapon,
            ..
        } => {
            let (at, r) = (v(*pos), f(*radius).clamp(4.0, 400.0));
            let style = looks.blast(*weapon);
            let hot = |life: f32, color: [f32; 3]| {
                (r >= 8.0).then_some(Hot {
                    at,
                    radius: r,
                    born: 0.0,
                    life,
                    color,
                })
            };
            match style {
                Style::Puff => {
                    put(at, r * 0.5, r * 1.4, Mark::Soot, 0.55);
                    None
                }
                Style::Ice => {
                    put(at, r, r * 1.8, Mark::Frost, 1.0);
                    None
                }
                Style::Acid => {
                    put(at, r, r * 1.7, Mark::Stain, 1.0);
                    put(at, r, r * 1.3, Mark::Soot, 0.3);
                    None
                }
                Style::Fire => {
                    put(at, r, r * 1.4, Mark::Char, 1.0);
                    put(at, r, r * 2.5, Mark::Soot, 1.0);
                    hot(4.0, [3.6, 1.1, 0.25])
                }
                Style::Nuclear => {
                    put(at, r, r * 1.45, Mark::Char, 1.0);
                    put(at, r, r * 2.8, Mark::Soot, 1.0);
                    hot(5.0, [3.8, 1.6, 0.5])
                }
                Style::Electric => {
                    put(at, r, r * 1.25, Mark::Char, 0.9);
                    put(at, r, r * 2.0, Mark::Soot, 0.8);
                    hot(1.5, [1.2, 1.8, 3.6])
                }
                Style::Holy => {
                    put(at, r, r * 1.25, Mark::Char, 0.7);
                    put(at, r, r * 2.0, Mark::Soot, 0.6);
                    hot(2.5, [3.4, 2.6, 1.0])
                }
                Style::Frag => {
                    put(at, r, r * 1.3, Mark::Char, 1.0);
                    put(at, r, r * 2.2, Mark::Soot, 0.9);
                    hot(2.5, [3.2, 1.2, 0.3])
                }
            }
        }
        SimEvent::Ray {
            weapon,
            to,
            end: RayEnd::Terrain(_),
            ..
        } => {
            let at = v(*to);
            match looks
                .tracers
                .get(weapon)
                .copied()
                .unwrap_or(TracerStyle::Bullet)
            {
                TracerStyle::Bullet | TracerStyle::Burst => put(at, 1.5, 5.0, Mark::Soot, 0.7),
                TracerStyle::Rail => {
                    put(at, 2.0, 6.0, Mark::Char, 0.8);
                    put(at, 3.0, 12.0, Mark::Soot, 0.5);
                }
                TracerStyle::Bolt => {
                    put(at, 3.0, 9.0, Mark::Char, 0.9);
                    put(at, 4.0, 16.0, Mark::Soot, 0.5);
                }
                TracerStyle::Frost => put(at, 4.0, 12.0, Mark::Frost, 1.0),
                TracerStyle::Flame => {
                    put(at, 3.0, 10.0, Mark::Char, 0.8);
                    put(at, 4.0, 18.0, Mark::Soot, 0.5);
                }
            }
            None
        }
        SimEvent::FireLanded { pos } => {
            let at = v(*pos);
            put(at, 2.0, 8.0, Mark::Char, 0.7);
            put(at, 3.0, 16.0, Mark::Soot, 0.4);
            None
        }
        _ => None,
    }
}

/// The scars over one terrain, a cell per [`CELL`] × [`CELL`] world px.
#[derive(Clone, Debug)]
pub struct ScarMap {
    w: u32,
    h: u32,
    px: Vec<[u8; 4]>,
    /// Cells changed since the last upload: `(x0, y0, x1, y1)`, exclusive.
    dirty: Option<(u32, u32, u32, u32)>,
    /// Craters still glowing, oldest first.
    pub hot: Vec<Hot>,
    scratch: Vec<Stamp>,
}

impl ScarMap {
    /// Clean scars over `width` × `height` world px.
    pub fn new(width: u32, height: u32) -> ScarMap {
        let (w, h) = (width.div_ceil(CELL).max(1), height.div_ceil(CELL).max(1));
        ScarMap {
            w,
            h,
            px: vec![[0; 4]; (w * h) as usize],
            dirty: None,
            hot: Vec::new(),
            scratch: Vec::new(),
        }
    }

    /// Size in cells.
    pub fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }

    /// The cell over world point `p` (zero outside the map).
    pub fn at(&self, p: Vec2) -> [u8; 4] {
        let (x, y) = ((p.x / CELL as f32).floor(), (p.y / CELL as f32).floor());
        if x < 0.0 || y < 0.0 || x >= self.w as f32 || y >= self.h as f32 {
            return [0; 4];
        }
        self.px[(y as u32 * self.w + x as u32) as usize]
    }

    /// Leave one mark. Marks build up: a second blast on the same rim darkens it further.
    pub fn stamp(&mut self, s: &Stamp) {
        let c = CELL as f32;
        let outer = s.outer.max(s.inner + 0.5);
        let x0 = ((s.at.x - outer) / c).floor().max(0.0) as u32;
        let y0 = ((s.at.y - outer) / c).floor().max(0.0) as u32;
        let x1 = (((s.at.x + outer) / c).ceil().max(0.0) as u32).min(self.w);
        let y1 = (((s.at.y + outer) / c).ceil().max(0.0) as u32).min(self.h);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let ch = s.mark as usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let p = Vec2::new((x as f32 + 0.5) * c, (y as f32 + 0.5) * c);
                let d = p.distance(s.at);
                if d >= outer {
                    continue;
                }
                let u = ((d - s.inner) / (outer - s.inner)).clamp(0.0, 1.0);
                let k = s.strength.clamp(0.0, 1.0) * (1.0 - u * u * (3.0 - 2.0 * u));
                let n = (k * 255.0) as u32;
                if n == 0 {
                    continue;
                }
                let cell = &mut self.px[(y * self.w + x) as usize];
                let cur = cell[ch] as u32;
                cell[ch] = (cur.max(n) + cur.min(n) / 4).min(255) as u8;
                // Fire melts rime; rime doesn't cover char.
                if s.mark == Mark::Char {
                    cell[Mark::Frost as usize] =
                        (cell[Mark::Frost as usize] as f32 * (1.0 - k)) as u8;
                }
            }
        }
        self.dirty = Some(match self.dirty {
            Some((a, b, c2, d)) => (a.min(x0), b.min(y0), c2.max(x1), d.max(y1)),
            None => (x0, y0, x1, y1),
        });
    }

    /// Mark the map from a tick's (or a frame's) events. `now` starts craters glowing;
    /// `None` (rebuilding after a replay seek) leaves them cold.
    pub fn apply(&mut self, events: &[SimEvent], looks: &Looks<'_>, now: Option<f32>) {
        let mut scratch = std::mem::take(&mut self.scratch);
        for ev in events {
            scratch.clear();
            let hot = stamps(ev, looks, &mut scratch);
            for s in &scratch {
                self.stamp(s);
            }
            if let (Some(mut h), Some(now)) = (hot, now) {
                h.born = now;
                if self.hot.len() >= MAX_HOT {
                    self.hot.remove(0);
                }
                self.hot.push(h);
            }
        }
        self.scratch = scratch;
    }

    /// The changed rectangle and its texels (RGBA8, row-major), if anything changed since
    /// the last call.
    pub fn take_dirty(&mut self) -> Option<Dirty> {
        let (x0, y0, x1, y1) = self.dirty.take()?;
        let mut out = Vec::with_capacity(((x1 - x0) * (y1 - y0) * 4) as usize);
        for y in y0..y1 {
            let row = (y * self.w) as usize;
            for c in &self.px[row + x0 as usize..row + x1 as usize] {
                out.extend_from_slice(c);
            }
        }
        Some(((x0, y0, x1, y1), out))
    }

    /// The glowing craters at `now` for the shader: `(x, y, radius, intensity)` and colours,
    /// dropping those gone cold.
    pub fn glow(&mut self, now: f32) -> Vec<([f32; 4], [f32; 4])> {
        self.hot.retain(|h| now - h.born < h.life);
        self.hot
            .iter()
            .map(|h| {
                let [r, g, b] = h.color;
                ([h.at.x, h.at.y, h.radius, h.intensity(now)], [r, g, b, 0.0])
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_proto::{Fx, MaterialId, Vec2Fx};

    fn boom(x: i32, y: i32, r: i32, weapon: Option<WeaponId>) -> SimEvent {
        SimEvent::Explosion {
            pos: Vec2Fx::from_ints(x, y),
            radius: Fx::from_int(r),
            shake: Fx::HALF,
            weapon,
        }
    }

    #[test]
    fn a_blast_chars_its_rim_and_soots_further_out() {
        let tracers = BTreeMap::new();
        let looks = Looks {
            blasts: &[],
            tracers: &tracers,
        };
        let mut m = ScarMap::new(512, 256);
        m.apply(&[boom(200, 128, 40, None)], &looks, Some(1.0));
        let rim = m.at(Vec2::new(242.0, 128.0));
        let near = m.at(Vec2::new(260.0, 128.0));
        let far = m.at(Vec2::new(300.0, 128.0));
        assert!(rim[0] > 150, "charred rim: {rim:?}");
        assert!(
            near[0] < rim[0] && near[1] > 30,
            "soot beyond the char: {near:?}"
        );
        assert_eq!(far, [0; 4], "untouched far away");
        // The rim glows, then cools.
        let fresh = m.glow(1.1);
        assert_eq!(fresh.len(), 1);
        assert!(fresh[0].0[3] > 0.8);
        assert!(m.glow(1.0 + 2.0)[0].0[3] < 0.2);
        assert!(m.glow(1.0 + 10.0).is_empty(), "cold");
        // A rebuild leaves no glow.
        let mut cold = ScarMap::new(512, 256);
        cold.apply(&[boom(200, 128, 40, None)], &looks, None);
        assert!(cold.hot.is_empty());
        assert_eq!(cold.at(Vec2::new(242.0, 128.0)), rim, "the same scar");
    }

    #[test]
    fn styles_leave_their_own_marks_and_build_up() {
        let tracers = BTreeMap::from([(WeaponId(1), TracerStyle::Frost)]);
        let blasts = [Style::Ice, Style::Fire, Style::Acid];
        let looks = Looks {
            blasts: &blasts,
            tracers: &tracers,
        };
        let mut m = ScarMap::new(512, 256);
        m.apply(&[boom(100, 100, 30, Some(WeaponId(0)))], &looks, None);
        let ice = m.at(Vec2::new(134.0, 100.0));
        assert!(ice[2] > 150 && ice[0] == 0, "rime, no char: {ice:?}");
        // Fire over it melts the rime.
        m.apply(&[boom(100, 100, 30, Some(WeaponId(1)))], &looks, None);
        let burnt = m.at(Vec2::new(134.0, 100.0));
        assert!(burnt[0] > 150 && burnt[2] < ice[2] / 2, "{burnt:?}");
        m.apply(&[boom(400, 100, 30, Some(WeaponId(2)))], &looks, None);
        assert!(m.at(Vec2::new(434.0, 100.0))[3] > 150, "acid stains");
        // A second hit on a soot ring darkens it.
        let before = m.at(Vec2::new(100.0, 160.0))[1];
        m.apply(&[boom(100, 100, 30, Some(WeaponId(1)))], &looks, None);
        assert!(m.at(Vec2::new(100.0, 160.0))[1] > before);
        // A freeze ray's end rimes; a bullet's sooted; a flame scorches.
        let ray = |w: u16, x: i32| SimEvent::Ray {
            weapon: WeaponId(w),
            from: Vec2Fx::from_ints(0, 0),
            to: Vec2Fx::from_ints(x, 220),
            end: RayEnd::Terrain(MaterialId(1)),
        };
        m.apply(&[ray(1, 300), ray(7, 360)], &looks, None);
        assert!(m.at(Vec2::new(300.0, 220.0))[2] > 150);
        assert!(m.at(Vec2::new(360.0, 220.0))[1] > 100);
        m.apply(
            &[SimEvent::FireLanded {
                pos: Vec2Fx::from_ints(480, 220),
            }],
            &looks,
            None,
        );
        assert!(m.at(Vec2::new(480.0, 220.0))[0] > 100);
    }

    #[test]
    fn only_what_changed_is_uploaded() {
        let tracers = BTreeMap::new();
        let looks = Looks {
            blasts: &[],
            tracers: &tracers,
        };
        let mut m = ScarMap::new(1024, 512);
        assert!(m.take_dirty().is_none());
        m.apply(&[boom(500, 250, 20, None)], &looks, None);
        let ((x0, y0, x1, y1), data) = m.take_dirty().expect("dirty");
        assert!(x0 > 0 && x1 < m.size().0 && y0 > 0 && y1 < m.size().1);
        assert_eq!(data.len() as u32, (x1 - x0) * (y1 - y0) * 4);
        assert!(m.take_dirty().is_none(), "taken");
        // Off the map: nothing, and no panic.
        m.apply(&[boom(-900, -900, 20, None)], &looks, None);
        assert!(m.take_dirty().is_none());
        assert!(marks(&boom(0, 0, 1, None)));
        assert!(!marks(&SimEvent::SuddenDeath));
    }
}
