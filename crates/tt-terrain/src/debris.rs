//! Island detachment and falling debris (§5.2).
//!
//! # Detachment
//! After an edit, [`Terrain::detach_islands`] finds solid components that lost their support.
//! A component (8-connected [`MaterialFlags::SOLID`] pixels) is **anchored** if it touches:
//!
//! - a map edge flagged in [`BorderFlags`],
//! - the bottom row of the map (the sea bed: open-bottom maps stand on it),
//! - any non-destructible solid pixel (bedrock, which nothing can carve away), or
//! - the edge of the search window (see below), where its support is unknown.
//!
//! Only components with a pixel adjacent to the edited region can have just lost support, so
//! the flood fill is seeded there. It is confined to the chunks overlapping the region plus a
//! one-chunk halo: a piece that extends past the halo is assumed anchored. That bounds the
//! cost of one detachment pass to `(region chunks + 2)²` chunks regardless of map size.
//!
//! # Falling
//! Unanchored components are removed from the grid and become [`FallingDebris`]: a material
//! bitmap that falls straight down under gravity (no rotation, no sideways motion). Each tick
//! [`Terrain::step_debris`] moves every body pixel by pixel; it **lands** the moment any of its
//! down-facing pixels would enter a solid pixel — exact, concave shapes included — and its
//! pixels are painted back into the grid (only into air). Debris that falls below the map
//! sinks and is removed. Bodies do not collide with each other.
//!
//! At most [`DebrisConfig::max_debris`] bodies fall at once. When a detachment would exceed
//! the cap, the largest components become bodies and the rest drop to rest **instantly**
//! (lowest first), which bounds worst-case per-tick cost.
//!
//! # Determinism
//! Integer pixel motion with an [`Fx`] sub-pixel accumulator; bodies are stepped in creation
//! order. In-flight debris is part of [`Terrain::state_hash`] and of serialization.

use crate::carve::AffectedRegion;
use crate::grid::{BorderFlags, Terrain, CHUNK};
use crate::material::MaterialFlags;
use alloc::vec;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{IVec2, MaterialId};

/// Debris physics and limits. Defaults are placeholders until schemes land (#34).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DebrisConfig {
    /// Maximum simultaneous falling bodies (`scheme.max_debris`).
    pub max_debris: u32,
    /// Downward acceleration, px/tick².
    pub gravity: Fx,
    /// Terminal velocity, px/tick.
    pub max_fall_speed: Fx,
}

impl Default for DebrisConfig {
    /// 16 bodies, 0.25 px/tick² (900 px/s² at 60 Hz), 12 px/tick terminal velocity.
    fn default() -> Self {
        DebrisConfig {
            max_debris: 16,
            gravity: Fx::from_raw(1 << 30),
            max_fall_speed: Fx::from_int(12),
        }
    }
}

/// A detached piece of terrain falling straight down.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FallingDebris {
    serial: u32,
    /// Left column of the bitmap.
    x: i32,
    /// Top row of the bitmap, with sub-pixel precision.
    y: Fx,
    vel_y: Fx,
    width: u32,
    height: u32,
    /// Row-major material ids; 0 = not part of the body.
    pixels: Vec<u8>,
    /// Local `(x, y)` of pixels whose lower neighbour is not part of the body: the only
    /// pixels that can hit something when moving down.
    bottoms: Vec<(u16, u16)>,
    count: u32,
}

/// What one fall step did to a body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fall {
    Falling,
    Landed,
    Sunk,
}

impl FallingDebris {
    fn from_spans(t: &Terrain, spans: &[(i32, i32, i32)], min: IVec2, max: IVec2) -> Self {
        let (w, h) = ((max.x - min.x) as u32, (max.y - min.y) as u32);
        let mut pixels = vec![0u8; (w * h) as usize];
        let mut count = 0;
        for &(y, x0, x1) in spans {
            for x in x0..=x1 {
                let i = ((y - min.y) as u32 * w + (x - min.x) as u32) as usize;
                pixels[i] = t.material_at(x, y).0;
                count += 1;
            }
        }
        let mut bottoms = Vec::new();
        for ly in 0..h {
            for lx in 0..w {
                let i = (ly * w + lx) as usize;
                let below_empty = ly + 1 == h || pixels[i + w as usize] == 0;
                if pixels[i] != 0 && below_empty {
                    bottoms.push((lx as u16, ly as u16));
                }
            }
        }
        FallingDebris {
            serial: 0,
            x: min.x,
            y: Fx::from_int(min.y),
            vel_y: Fx::ZERO,
            width: w,
            height: h,
            pixels,
            bottoms,
            count,
        }
    }

    /// Stable id for presentation (interpolation, sprite caching); unique per terrain.
    pub fn serial(&self) -> u32 {
        self.serial
    }

    /// Integer pixel position of the bitmap's top-left corner.
    pub fn top_left(&self) -> IVec2 {
        IVec2::new(self.x, self.y.floor_int() as i32)
    }

    /// Exact position of the top-left corner (for render interpolation).
    pub fn position(&self) -> Vec2Fx {
        Vec2Fx::new(Fx::from_int(self.x), self.y)
    }

    /// Downward velocity, px/tick.
    pub fn velocity_y(&self) -> Fx {
        self.vel_y
    }

    /// Bitmap width.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Bitmap height.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Row-major material ids (`width × height`), 0 = empty: upload as an `R8Uint` sprite.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Material at local `(x, y)` (air outside the bitmap).
    pub fn material_at(&self, x: u32, y: u32) -> MaterialId {
        if x < self.width && y < self.height {
            MaterialId(self.pixels[(y * self.width + x) as usize])
        } else {
            MaterialId::AIR
        }
    }

    /// Number of non-empty pixels.
    pub fn pixel_count(&self) -> u32 {
        self.count
    }

    /// Would moving down by one pixel from top row `top` overlap solid terrain?
    fn blocked_below(&self, t: &Terrain, top: i32) -> bool {
        self.bottoms
            .iter()
            .any(|&(lx, ly)| t.is_solid(self.x + lx as i32, top + ly as i32 + 1))
    }

    /// Below the map: nothing left to land on.
    fn sunk(&self, t: &Terrain, top: i64) -> bool {
        top >= t.height() as i64 && !t.border.contains(BorderFlags::BOTTOM)
    }

    fn advance(&mut self, t: &Terrain, cfg: &DebrisConfig) -> Fall {
        self.vel_y = (self.vel_y + cfg.gravity).min(cfg.max_fall_speed);
        let from = self.y.floor_int();
        let target = self.y + self.vel_y;
        let to = target.floor_int();
        let mut top = from;
        // At least one probe per tick, so terrain painted under a slow body still stops it.
        loop {
            if self.blocked_below(t, top as i32) {
                self.y = Fx::from_i64(top);
                self.vel_y = Fx::ZERO;
                return Fall::Landed;
            }
            if top >= to {
                break;
            }
            top += 1;
        }
        self.y = target;
        if self.sunk(t, to) {
            Fall::Sunk
        } else {
            Fall::Falling
        }
    }

    /// Fall with no time limit until landing or sinking.
    fn drop_to_rest(&mut self, t: &Terrain) -> Fall {
        let mut top = self.y.floor_int();
        loop {
            if self.sunk(t, top) {
                return Fall::Sunk;
            }
            if self.blocked_below(t, top as i32) {
                self.y = Fx::from_i64(top);
                self.vel_y = Fx::ZERO;
                return Fall::Landed;
            }
            top += 1;
        }
    }
}

/// Result of [`Terrain::detach_islands`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DetachReport {
    /// New falling bodies.
    pub spawned: u32,
    /// Components dropped to rest instantly because of the `max_debris` cap.
    pub merged_instantly: u32,
    /// Instantly dropped components that fell below the map.
    pub sunk: u32,
    /// Pixels changed (removed components plus instant re-merges).
    pub region: AffectedRegion,
}

/// Result of [`Terrain::step_debris`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DebrisStepReport {
    /// Bodies that landed and merged back into the grid.
    pub landed: u32,
    /// Bodies that fell below the map and were removed.
    pub sunk: u32,
    /// Pixels painted by landings.
    pub region: AffectedRegion,
}

/// A connected component found by the flood fill.
struct Component {
    spans: Vec<(i32, i32, i32)>,
    min: IVec2,
    max: IVec2,
    count: u32,
}

/// Search window and visited set for one detachment pass.
struct Window {
    x0: i32,
    y0: i32,
    x1: i32, // exclusive
    y1: i32, // exclusive
    visited: Vec<u64>,
    /// Pixels of components proven anchored.
    anchored: Vec<u64>,
}

impl Window {
    #[inline]
    fn bit(&self, x: i32, y: i32) -> usize {
        ((y - self.y0) * (self.x1 - self.x0) + (x - self.x0)) as usize
    }
    #[inline]
    fn seen(&self, x: i32, y: i32) -> bool {
        let b = self.bit(x, y);
        self.visited[b >> 6] & (1 << (b & 63)) != 0
    }
    #[inline]
    fn mark(&mut self, x: i32, y: i32) {
        let b = self.bit(x, y);
        self.visited[b >> 6] |= 1 << (b & 63);
    }
    #[inline]
    fn anchored_at(&self, x: i32, y: i32) -> bool {
        let b = self.bit(x, y);
        self.anchored[b >> 6] & (1 << (b & 63)) != 0
    }
    #[inline]
    fn mark_anchored(&mut self, x: i32, y: i32) {
        let b = self.bit(x, y);
        self.anchored[b >> 6] |= 1 << (b & 63);
    }
}

impl Terrain {
    /// Falling bodies, in creation order.
    pub fn debris(&self) -> &[FallingDebris] {
        &self.debris
    }

    /// Detach components that lost support after an edit touching `region` (§5.2).
    /// Call once per edit (or once per tick with the union of the tick's edits).
    pub fn detach_islands(&mut self, region: AffectedRegion, cfg: &DebrisConfig) -> DetachReport {
        let mut report = DetachReport::default();
        if region.is_empty() {
            return report;
        }
        let (w, h) = (self.width() as i32, self.height() as i32);
        // Seeds: the region grown by one pixel (8-neighbours of changed pixels).
        let (sx0, sy0) = ((region.min.x - 1).max(0), (region.min.y - 1).max(0));
        let (sx1, sy1) = ((region.max.x + 1).min(w), (region.max.y + 1).min(h));
        if sx0 >= sx1 || sy0 >= sy1 {
            return report;
        }
        // Window: chunks overlapping the seed rect plus a one-chunk halo.
        let c = CHUNK as i32;
        let mut win = Window {
            x0: (sx0 / c - 1).max(0) * c,
            y0: (sy0 / c - 1).max(0) * c,
            x1: (((sx1 - 1) / c + 2) * c).min(w),
            y1: (((sy1 - 1) / c + 2) * c).min(h),
            visited: Vec::new(),
            anchored: Vec::new(),
        };
        let area = ((win.x1 - win.x0) * (win.y1 - win.y0)) as usize;
        win.visited = vec![0u64; area.div_ceil(64)];
        win.anchored = vec![0u64; area.div_ceil(64)];

        let mut comps = Vec::new();
        let mut stack = Vec::new();
        for y in sy0..sy1 {
            for x in sx0..sx1 {
                if self.is_solid(x, y) && !win.seen(x, y) {
                    if let Some(comp) = self.flood(&mut win, &mut stack, x, y) {
                        comps.push(comp);
                    }
                }
            }
        }
        if comps.is_empty() {
            return report;
        }

        // Lift every component out of the grid first (they are disjoint).
        let mut bodies: Vec<FallingDebris> = Vec::with_capacity(comps.len());
        for comp in &comps {
            bodies.push(FallingDebris::from_spans(
                self,
                &comp.spans,
                comp.min,
                comp.max,
            ));
            for &(y, x0, x1) in &comp.spans {
                self.write_span(y as u32, x0 as u32, x1 as u32, |_| 0);
            }
            self.refresh_coarse(comp.min, comp.max);
            report.region = report.region.union(AffectedRegion {
                min: comp.min,
                max: comp.max,
                changed: comp.count,
            });
        }

        // Largest become live bodies (ties: discovery order); the rest drop instantly.
        let mut order: Vec<usize> = (0..bodies.len()).collect();
        order.sort_by_key(|&i| (core::cmp::Reverse(bodies[i].count), i));
        let room = (cfg.max_debris as usize).saturating_sub(self.debris.len());
        let (live, instant) = order.split_at(room.min(order.len()));
        let mut instant: Vec<usize> = instant.to_vec();
        // Lowest bottom edge first, so stacked pieces land on each other in order.
        instant.sort_by_key(|&i| (core::cmp::Reverse(comps[i].max.y), i));
        let mut live: Vec<usize> = live.to_vec();
        live.sort_unstable(); // creation order = discovery order
        for i in instant {
            let mut d = bodies[i].clone();
            match d.drop_to_rest(self) {
                Fall::Landed => {
                    report.region = report.region.union(self.merge_debris(&d));
                }
                _ => report.sunk += 1,
            }
            report.merged_instantly += 1;
        }
        for i in live {
            let mut d = core::mem::replace(&mut bodies[i], FallingDebris::empty());
            d.serial = self.debris_serial;
            self.debris_serial = self.debris_serial.wrapping_add(1);
            self.debris.push(d);
            report.spawned += 1;
        }
        report
    }

    /// Span flood fill from `(x, y)` within the window (8-connected). Returns the component
    /// if it is unanchored.
    ///
    /// Stops as soon as the component is known to be anchored, and records the pixels it
    /// reached as anchored, so a later flood that touches them stops too. (A later flood can
    /// never touch an *unanchored* component's pixels: that would make them one component.)
    /// In the common case — a crater in the main landmass — the first span already reaches
    /// the window edge, so the pass costs one row run instead of the whole window.
    fn flood(
        &self,
        win: &mut Window,
        stack: &mut Vec<(i32, i32)>,
        x: i32,
        y: i32,
    ) -> Option<Component> {
        let w = self.width() as i32;
        let b = self.border;
        let mut comp = Component {
            spans: Vec::new(),
            min: IVec2::new(i32::MAX, i32::MAX),
            max: IVec2::new(i32::MIN, i32::MIN),
            count: 0,
        };
        // Solid pixel already proven anchored by an earlier flood (only solid pixels are
        // ever marked).
        let known = |win: &Window, x: i32, y: i32| win.anchored_at(x, y);
        // Fast path: a seed touching a known-anchored pixel is anchored. Seeds are visited
        // row-major, so this resolves the solid rim around a crater pixel by pixel.
        let touches_known = (y - 1..=y + 1).any(|ny| {
            (ny >= win.y0 && ny < win.y1)
                && (x - 1..=x + 1).any(|nx| nx >= win.x0 && nx < win.x1 && known(win, nx, ny))
        });
        if touches_known {
            win.mark(x, y);
            win.mark_anchored(x, y);
            return None;
        }
        stack.clear();
        stack.push((x, y));
        while let Some((x, y)) = stack.pop() {
            if win.seen(x, y) || !self.is_solid(x, y) {
                continue;
            }
            let (mut l, mut r) = (x, x);
            while l > win.x0 && !win.seen(l - 1, y) && self.is_solid(l - 1, y) {
                l -= 1;
            }
            while r + 1 < win.x1 && !win.seen(r + 1, y) && self.is_solid(r + 1, y) {
                r += 1;
            }
            for xx in l..=r {
                win.mark(xx, y);
            }
            comp.spans.push((y, l, r));
            let mut anchored = (l == win.x0 && (win.x0 > 0 || b.contains(BorderFlags::LEFT)))
                || (r == win.x1 - 1 && (win.x1 < w || b.contains(BorderFlags::RIGHT)))
                || (y == win.y0 && (win.y0 > 0 || b.contains(BorderFlags::TOP)))
                // Window bottom: unknown support, or the map's bottom row (sea bed).
                || y == win.y1 - 1
                || (l > win.x0 && known(win, l - 1, y))
                || (r + 1 < win.x1 && known(win, r + 1, y))
                || (l..=r).any(|xx| {
                    !self
                        .material_flags(self.material_at(xx, y))
                        .contains(MaterialFlags::DESTRUCTIBLE)
                });
            // 8-connected neighbours: rows above and below, one pixel wider on each side.
            let (nx0, nx1) = ((l - 1).max(win.x0), (r + 1).min(win.x1 - 1));
            for ny in [y - 1, y + 1] {
                if anchored || ny < win.y0 || ny >= win.y1 {
                    continue;
                }
                let mut nx = nx0;
                while nx <= nx1 {
                    if !self.is_solid(nx, ny) {
                        nx += 1;
                    } else if win.seen(nx, ny) {
                        if win.anchored_at(nx, ny) {
                            anchored = true;
                            break;
                        }
                        nx += 1;
                    } else {
                        stack.push((nx, ny));
                        // The span fill covers the rest of this run.
                        while nx <= nx1 && self.is_solid(nx, ny) && !win.seen(nx, ny) {
                            nx += 1;
                        }
                    }
                }
            }
            if anchored {
                for &(sy, sl, sr) in &comp.spans {
                    for sx in sl..=sr {
                        win.mark_anchored(sx, sy);
                    }
                }
                return None;
            }
            comp.count += (r - l + 1) as u32;
            comp.min = IVec2::new(comp.min.x.min(l), comp.min.y.min(y));
            comp.max = IVec2::new(comp.max.x.max(r + 1), comp.max.y.max(y + 1));
        }
        Some(comp)
    }

    /// Paint a body's pixels at its current position, into air only.
    fn merge_debris(&mut self, d: &FallingDebris) -> AffectedRegion {
        let (w, h) = (self.width() as i32, self.height() as i32);
        let top = d.top_left();
        let mut min = IVec2::new(i32::MAX, i32::MAX);
        let mut max = IVec2::new(i32::MIN, i32::MIN);
        let mut changed = 0;
        for ly in 0..d.height as i32 {
            let y = top.y + ly;
            if y < 0 || y >= h {
                continue;
            }
            let row =
                &d.pixels[(ly as u32 * d.width) as usize..((ly as u32 + 1) * d.width) as usize];
            let mut lx = 0usize;
            while lx < row.len() {
                if row[lx] == 0 {
                    lx += 1;
                    continue;
                }
                let start = lx;
                while lx < row.len() && row[lx] != 0 {
                    lx += 1;
                }
                // Clip the run [start, lx) to the map.
                let x0 = (d.x + start as i32).max(0);
                let x1 = (d.x + lx as i32 - 1).min(w - 1);
                if x0 > x1 {
                    continue;
                }
                let mut src = row[(x0 - d.x) as usize..=(x1 - d.x) as usize].iter();
                let n = self.write_span(y as u32, x0 as u32, x1 as u32, |old| {
                    let new = src.next().copied().unwrap_or(0);
                    if old == 0 {
                        new
                    } else {
                        old
                    }
                });
                if n > 0 {
                    changed += n;
                    min = IVec2::new(min.x.min(x0), min.y.min(y));
                    max = IVec2::new(max.x.max(x1 + 1), max.y.max(y + 1));
                }
            }
        }
        if changed == 0 {
            return AffectedRegion::default();
        }
        self.refresh_coarse(min, max);
        AffectedRegion { min, max, changed }
    }

    /// Advance every falling body by one tick; land or sink them (§5.2). `tt-sim` calls this
    /// once per `World::step`, before [`Terrain::finish_tick`].
    pub fn step_debris(&mut self, cfg: &DebrisConfig) -> DebrisStepReport {
        let mut report = DebrisStepReport::default();
        if self.debris.is_empty() {
            return report;
        }
        let bodies = core::mem::take(&mut self.debris);
        let mut keep = Vec::with_capacity(bodies.len());
        for mut d in bodies {
            match d.advance(self, cfg) {
                Fall::Falling => keep.push(d),
                Fall::Landed => {
                    report.region = report.region.union(self.merge_debris(&d));
                    report.landed += 1;
                }
                Fall::Sunk => report.sunk += 1,
            }
        }
        self.debris = keep;
        report
    }
}

impl FallingDebris {
    fn empty() -> Self {
        FallingDebris {
            serial: 0,
            x: 0,
            y: Fx::ZERO,
            vel_y: Fx::ZERO,
            width: 0,
            height: 0,
            pixels: Vec::new(),
            bottoms: Vec::new(),
            count: 0,
        }
    }
}
