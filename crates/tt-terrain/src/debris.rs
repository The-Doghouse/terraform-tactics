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
//! Unanchored components are removed from the grid and become [`FallingDebris`]: rigid
//! bodies (#520). Cut loose by a blast ([`Terrain::detach_islands_blast`]) they are thrown
//! away from it, tumbling; otherwise they drop. Each tick [`Terrain::step_debris`] turns each
//! by its spin (re-sampling its mask, lifting up to two pixels to pivot over a corner) and
//! moves it pixel by pixel, testing only the faces it leads with. Touching ground it bounces
//! a little, grips, and is turned by where it touched: held up on both sides of its centre
//! of mass and slow, it **lands** and is painted back into the grid (only into air, never
//! more pixels than it has); touching on one side only, it tips over that corner. After
//! [`SETTLE_CONTACTS`] collisions it lands wherever it is. Debris that falls below the map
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
    /// Hard landings break big bodies (#520).
    pub shatter: bool,
}

impl Default for DebrisConfig {
    /// 16 bodies, 0.25 px/tick² (900 px/s² at 60 Hz), 12 px/tick terminal velocity.
    fn default() -> Self {
        DebrisConfig {
            max_debris: 16,
            gravity: Fx::from_raw(1 << 30),
            max_fall_speed: Fx::from_int(12),
            shatter: true,
        }
    }
}

/// A detached piece of terrain in flight: a rigid body that falls, drifts, spins and tips
/// over corners (#520).
///
/// It keeps the mask it was cut loose with (`src`) and its pose: an integer-exact
/// `centre` (with sub-pixel accumulation), velocity, angle and spin. The pixels it covers at
/// that pose (`pixels`, the *raster*) are resampled from the mask by inverse nearest-neighbour
/// rotation with the fixed-point trig tables whenever the angle changes, so no error builds
/// up however long it tumbles. Collision, crushing and drawing all read the raster.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FallingDebris {
    serial: u32,
    /// Mask as cut loose: row-major material ids, 0 = not part of the body.
    src: Vec<u8>,
    src_w: u32,
    src_h: u32,
    /// World position of the mask's pivot pixel corner `(src_w / 2, src_h / 2)`.
    centre: Vec2Fx,
    vel: Vec2Fx,
    /// Rotation, radians, clockwise on screen (+x turns toward +y).
    angle: Fx,
    /// Radians per tick.
    spin: Fx,
    /// Collisions so far: a body settles after [`SETTLE_CONTACTS`] whatever it's doing.
    contacts: u16,
    // The raster at `angle`, relative to `floor(centre)`.
    off: IVec2,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    /// Raster pixels with an empty 4-neighbour: the only ones that can enter terrain first.
    edges: Vec<(u16, u16)>,
    /// The edge pixels facing each way (empty below, above, left, right): a one-pixel move
    /// can only bring the faces it leads with into terrain.
    faces: [Vec<(u16, u16)>; 4],
    /// Pixels in the mask (its mass).
    count: u32,
    /// Centre of mass relative to `floor(centre)`, and the mean squared distance of the
    /// raster's pixels from it (the radius of gyration, squared).
    com: Vec2Fx,
    gyr2: Fx,
    /// Times its ancestors shattered: pieces of a shattered body don't shatter again.
    gen: u8,
    /// How hard it last hit the ground this tick, px/tick (zero if it didn't).
    hit: Fx,
}

/// What one fall step did to a body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fall {
    Falling,
    Landed,
    Sunk,
    /// Hit the ground hard enough to break into pieces.
    Shatter,
}

/// A landing hard enough to see and hear (#520), from [`Terrain::step_debris`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DebrisImpact {
    /// The middle of the body's underside.
    pub at: IVec2,
    /// The body's mass, pixels.
    pub pixels: u32,
    /// How fast it hit, px/tick.
    pub speed: Fx,
    /// It broke into pieces.
    pub shattered: bool,
}

/// Slowest ground hit reported as a [`DebrisImpact`], px/tick.
pub const IMPACT_SPEED: Fx = Fx::from_int(2);
/// Slowest hit that shatters a body, px/tick (a fall of about 70 px).
pub const SHATTER_SPEED: Fx = Fx::from_int(6);
/// Smallest body that shatters, pixels.
pub const SHATTER_MIN_PX: u32 = 160;
/// Pieces smaller than this become dust (gone), pixels.
const DUST_PX: u32 = 6;

/// Slowest landing that bounces rather than settles, px/tick.
const LAND_SPEED: Fx = Fx::from_raw(3i64 << 31); // 1.5
/// Share of the impact speed a body bounces back with.
const RESTITUTION: Fx = Fx::from_raw((1i64 << 32) / 5); // 0.2
/// Sideways speed kept through a contact with the ground.
const GRIP: Fx = Fx::from_raw((7i64 << 32) / 10); // 0.7
/// Fastest spin, radians/tick.
const MAX_SPIN: Fx = Fx::from_raw((1i64 << 32) / 10);
/// Spin slower than this, with the body held up on both sides, has stopped.
const REST_SPIN: Fx = Fx::from_raw((1i64 << 32) / 100);
/// Collisions after which a body lands wherever it is.
pub const SETTLE_CONTACTS: u16 = 240;
/// How far a turning body may lift over the corner it pivots on, px.
const PIVOT_LIFT: i32 = 2;
/// Bodies this far past a map side are gone.
const SIDE_MARGIN: i32 = 256;

impl FallingDebris {
    fn from_spans(t: &Terrain, spans: &[(i32, i32, i32)], min: IVec2, max: IVec2) -> Self {
        let (w, h) = ((max.x - min.x) as u32, (max.y - min.y) as u32);
        let mut src = vec![0u8; (w * h) as usize];
        let mut count = 0;
        for &(y, x0, x1) in spans {
            for x in x0..=x1 {
                let i = ((y - min.y) as u32 * w + (x - min.x) as u32) as usize;
                src[i] = t.material_at(x, y).0;
                count += 1;
            }
        }
        let mut d = FallingDebris {
            serial: 0,
            src,
            src_w: w,
            src_h: h,
            centre: Vec2Fx::new(
                Fx::from_int(min.x + (w / 2) as i32),
                Fx::from_int(min.y + (h / 2) as i32),
            ),
            vel: Vec2Fx::ZERO,
            angle: Fx::ZERO,
            spin: Fx::ZERO,
            contacts: 0,
            off: IVec2::new(0, 0),
            width: 0,
            height: 0,
            pixels: Vec::new(),
            edges: Vec::new(),
            faces: Default::default(),
            count,
            com: Vec2Fx::ZERO,
            gyr2: Fx::ONE,
            gen: 0,
            hit: Fx::ZERO,
        };
        d.rasterize();
        d
    }

    /// Resample the raster from the mask at the current angle.
    fn rasterize(&mut self) {
        let (sw, sh) = (self.src_w as i32, self.src_h as i32);
        let (kx, ky) = (sw / 2, sh / 2);
        let (raw, rw, rh, off) = if self.angle == Fx::ZERO {
            (
                self.src.clone(),
                self.src_w,
                self.src_h,
                IVec2::new(-kx, -ky),
            )
        } else {
            let (s, c) = self.angle.sin_cos();
            // Every corner of the mask is within `r` of the pivot.
            let (hw, hh) = (kx.max(sw - kx) as u64, ky.max(sh - ky) as u64);
            let r = (hw * hw + hh * hh).isqrt() as i32 + 2;
            let side = (2 * r) as u32;
            let mut raw = vec![0u8; (side * side) as usize];
            let x_first = Fx::from_int(-r) + Fx::HALF;
            for oy in -r..r {
                let py = Fx::from_int(oy) + Fx::HALF;
                // Inverse rotation, world offset back into the mask, stepped along the row.
                let mut lx = c * x_first + s * py;
                let mut ly = c * py - s * x_first;
                let row = ((oy + r) as u32 * side) as usize;
                for ox in 0..side as usize {
                    let (ix, iy) = (lx.floor_int() as i32 + kx, ly.floor_int() as i32 + ky);
                    lx += c;
                    ly -= s;
                    if ix < 0 || iy < 0 || ix >= sw || iy >= sh {
                        continue;
                    }
                    let m = self.src[(iy * sw + ix) as usize];
                    if m != 0 {
                        raw[row + ox] = m;
                    }
                }
            }
            (raw, side, side, IVec2::new(-r, -r))
        };
        // Crop to what's there.
        let (mut x0, mut y0, mut x1, mut y1) = (rw, rh, 0u32, 0u32);
        for y in 0..rh {
            for x in 0..rw {
                if raw[(y * rw + x) as usize] != 0 {
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
                }
            }
        }
        if x1 <= x0 {
            (x0, y0, x1, y1) = (0, 0, 0, 0);
        }
        let (w, h) = (x1 - x0, y1 - y0);
        let mut pixels = vec![0u8; (w * h) as usize];
        let (mut sx, mut sy, mut n) = (0i64, 0i64, 0i64);
        for y in 0..h {
            for x in 0..w {
                let m = raw[((y + y0) * rw + x + x0) as usize];
                pixels[(y * w + x) as usize] = m;
                if m != 0 {
                    sx += x as i64;
                    sy += y as i64;
                    n += 1;
                }
            }
        }
        let n = n.max(1);
        // Centre of mass, raster-local, at pixel centres.
        let com = Vec2Fx::new(
            Fx::from_ratio(sx * 2 + n, 2 * n),
            Fx::from_ratio(sy * 2 + n, 2 * n),
        );
        let mut g = Fx::ZERO;
        let mut edges = Vec::new();
        let mut faces: [Vec<(u16, u16)>; 4] = Default::default();
        let at = |x: i64, y: i64| -> u8 {
            if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
                0
            } else {
                pixels[(y as u32 * w + x as u32) as usize]
            }
        };
        for y in 0..h as i64 {
            for x in 0..w as i64 {
                if at(x, y) == 0 {
                    continue;
                }
                let d = Vec2Fx::new(
                    Fx::from_int(x as i32) + Fx::HALF - com.x,
                    Fx::from_int(y as i32) + Fx::HALF - com.y,
                );
                g += d.length_squared() / Fx::from_i64(n);
                let open = [
                    at(x, y + 1) == 0,
                    at(x, y - 1) == 0,
                    at(x - 1, y) == 0,
                    at(x + 1, y) == 0,
                ];
                let p = (x as u16, y as u16);
                if open.contains(&true) {
                    edges.push(p);
                }
                for (f, o) in faces.iter_mut().zip(open) {
                    if o {
                        f.push(p);
                    }
                }
            }
        }
        self.off = IVec2::new(off.x + x0 as i32, off.y + y0 as i32);
        self.com = Vec2Fx::new(
            com.x + Fx::from_int(self.off.x),
            com.y + Fx::from_int(self.off.y),
        );
        self.gyr2 = g.max(Fx::ONE);
        self.width = w;
        self.height = h;
        self.pixels = pixels;
        self.edges = edges;
        self.faces = faces;
    }

    /// Integer anchor the raster hangs from.
    fn anchor(&self) -> IVec2 {
        IVec2::new(
            self.centre.x.floor_int() as i32,
            self.centre.y.floor_int() as i32,
        )
    }

    /// Stable id for presentation (interpolation, sprite caching); unique per terrain.
    pub fn serial(&self) -> u32 {
        self.serial
    }

    /// Integer pixel position of the raster's top-left corner.
    pub fn top_left(&self) -> IVec2 {
        let a = self.anchor();
        IVec2::new(a.x + self.off.x, a.y + self.off.y)
    }

    /// Exact position of the raster's top-left corner (for render interpolation).
    pub fn position(&self) -> Vec2Fx {
        Vec2Fx::new(
            self.centre.x + Fx::from_int(self.off.x),
            self.centre.y + Fx::from_int(self.off.y),
        )
    }

    /// Downward velocity, px/tick.
    pub fn velocity_y(&self) -> Fx {
        self.vel.y
    }

    /// Velocity, px/tick.
    pub fn velocity(&self) -> Vec2Fx {
        self.vel
    }

    /// Rotation, radians, clockwise on screen.
    pub fn angle(&self) -> Fx {
        self.angle
    }

    /// Spin, radians per tick.
    pub fn spin(&self) -> Fx {
        self.spin
    }

    /// Raster width.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Raster height.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The raster: row-major material ids (`width × height`), 0 = empty.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Material at raster-local `(x, y)` (air outside the raster).
    pub fn material_at(&self, x: u32, y: u32) -> MaterialId {
        if x < self.width && y < self.height {
            MaterialId(self.pixels[(y * self.width + x) as usize])
        } else {
            MaterialId::AIR
        }
    }

    /// Number of pixels in the body (its mass, as cut loose).
    pub fn pixel_count(&self) -> u32 {
        self.count
    }

    /// The edge pixels that are in solid terrain with the anchor at `a`.
    fn contacts_at<'a>(
        &'a self,
        t: &'a Terrain,
        a: IVec2,
    ) -> impl Iterator<Item = (u16, u16)> + 'a {
        let (x0, y0) = (a.x + self.off.x, a.y + self.off.y);
        self.edges
            .iter()
            .copied()
            .filter(move |&(lx, ly)| t.is_solid(x0 + lx as i32, y0 + ly as i32))
    }

    /// Would the raster with its anchor at `a` overlap solid terrain?
    fn blocked(&self, t: &Terrain, a: IVec2) -> bool {
        self.contacts_at(t, a).next().is_some()
    }

    /// Moving one pixel from anchor `from` to `to` (clear at `from`), would it hit? Only the
    /// faces it leads with are tested.
    fn blocked_moving(&self, t: &Terrain, from: IVec2, to: IVec2) -> bool {
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        if dx.abs() > 1 || dy.abs() > 1 {
            return self.blocked(t, to);
        }
        let (x0, y0) = (to.x + self.off.x, to.y + self.off.y);
        let hit = |f: &[(u16, u16)]| {
            f.iter()
                .any(|&(lx, ly)| t.is_solid(x0 + lx as i32, y0 + ly as i32))
        };
        (dy > 0 && hit(&self.faces[0]))
            || (dy < 0 && hit(&self.faces[1]))
            || (dx < 0 && hit(&self.faces[2]))
            || (dx > 0 && hit(&self.faces[3]))
    }

    /// Gone: below a map with an open bottom, or far past a side.
    fn sunk(&self, t: &Terrain) -> bool {
        let tl = self.top_left();
        (tl.y >= t.height() as i32 && !t.border.contains(BorderFlags::BOTTOM))
            || tl.x > t.width() as i32 + SIDE_MARGIN
            || tl.x + (self.width as i32) < -SIDE_MARGIN
    }

    /// Set it moving: a blast at `at` of `strength` (HP of damage) throws it away from
    /// itself, lighter bodies faster, and spins it by where it was pushed.
    fn kick(&mut self, at: Vec2Fx, strength: Fx) {
        if strength <= Fx::ZERO {
            return;
        }
        let a = self.anchor();
        let com = Vec2Fx::new(
            Fx::from_int(a.x) + self.com.x,
            Fx::from_int(a.y) + self.com.y,
        );
        let d = com - at;
        let len = d.length();
        if len == Fx::ZERO {
            return;
        }
        let mass = Fx::from_int(self.count.max(1) as i32).sqrt();
        let speed = (strength * Fx::from_ratio(2, 5) / mass).min(Fx::from_int(4));
        let dir = d / len;
        // Up a little more than straight out, so cut-off ledges heave before they fall.
        self.vel = Vec2Fx::new(dir.x * speed, dir.y * speed - speed / 4);
        // It tumbles the way it's thrown (thrown right, it turns clockwise), its near side
        // having taken the harder push; big bodies turn slower.
        let reach = self.gyr2.sqrt().max(Fx::ONE);
        self.spin = (dir.x * speed * 2 / reach).clamp(-MAX_SPIN, MAX_SPIN);
    }

    /// Turn by the spin if nothing's in the way (lifting over the corner it pivots on), else
    /// bounce the spin back.
    fn turn(&mut self, t: &Terrain) {
        if self.spin == Fx::ZERO {
            return;
        }
        let before = (self.angle, self.off, self.width, self.height);
        let (pixels, edges, com, gyr2) = (
            core::mem::take(&mut self.pixels),
            core::mem::take(&mut self.edges),
            self.com,
            self.gyr2,
        );
        self.angle = wrap(self.angle + self.spin);
        self.rasterize();
        let a = self.anchor();
        if !self.blocked(t, a) {
            return;
        }
        for lift in 1..=PIVOT_LIFT {
            if !self.blocked(t, IVec2::new(a.x, a.y - lift)) {
                self.centre.y -= Fx::from_int(lift);
                self.vel.y = self.vel.y.min(Fx::ZERO);
                return;
            }
        }
        // Blocked: back to where it was, the spin bounced.
        (self.angle, self.off, self.width, self.height) = before;
        (self.pixels, self.edges, self.com, self.gyr2) = (pixels, edges, com, gyr2);
        self.spin = -self.spin * Fx::from_ratio(3, 10);
        self.contacts = self.contacts.saturating_add(1);
    }

    fn advance(&mut self, t: &Terrain, cfg: &DebrisConfig) -> Fall {
        self.hit = Fx::ZERO;
        self.vel.y = (self.vel.y + cfg.gravity).min(cfg.max_fall_speed);
        self.turn(t);
        let start = self.centre;
        let from = self.anchor();
        let target = start + self.vel;
        let to = IVec2::new(target.x.floor_int() as i32, target.y.floor_int() as i32);
        let steps = (to.x - from.x).abs().max((to.y - from.y).abs());
        // At least one probe a tick, so a slow body resting on something feels it.
        if steps == 0 {
            self.centre = target;
            if self.vel.y > Fx::ZERO {
                let below = IVec2::new(from.x, from.y + 1);
                if self.blocked_moving(t, from, below) {
                    self.centre.y = start.y;
                    return self.collide(t, from, below, cfg.shatter);
                }
            }
            return self.after_move(t);
        }
        let mut prev = from;
        for i in 1..=steps {
            let k = Fx::from_ratio(i as i64, steps as i64);
            let p = start + self.vel * k;
            let at = IVec2::new(p.x.floor_int() as i32, p.y.floor_int() as i32);
            if at != prev && self.blocked_moving(t, prev, at) {
                let back = Fx::from_ratio((i - 1) as i64, steps as i64);
                self.centre = start + self.vel * back;
                // The exact pose may round a pixel off `prev`: hold it there.
                self.centre = Vec2Fx::new(
                    Fx::from_int(prev.x) + frac(self.centre.x),
                    Fx::from_int(prev.y) + frac(self.centre.y),
                );
                return self.collide(t, prev, at, cfg.shatter);
            }
            prev = at;
        }
        self.centre = target;
        self.after_move(t)
    }

    fn after_move(&mut self, t: &Terrain) -> Fall {
        if self.sunk(t) {
            Fall::Sunk
        } else {
            Fall::Falling
        }
    }

    /// It hit something moving from anchor `at` toward `into`: settle, or bounce and tip.
    fn collide(&mut self, t: &Terrain, at: IVec2, into: IVec2, shatter: bool) -> Fall {
        self.contacts = self.contacts.saturating_add(1);
        let down = into.y > at.y;
        let side_hit = into.x != at.x && self.blocked(t, IVec2::new(into.x, at.y));
        if side_hit {
            self.vel.x = -self.vel.x * Fx::from_ratio(3, 10);
            self.spin *= Fx::from_ratio(4, 5);
        }
        if !down || (side_hit && !self.blocked(t, IVec2::new(at.x, into.y))) {
            if self.contacts >= SETTLE_CONTACTS {
                return Fall::Landed;
            }
            if into.y < at.y {
                self.vel.y = Fx::ZERO; // a ceiling
            }
            return Fall::Falling;
        }
        // Against the ground: where does it touch, relative to its centre of mass?
        let below = IVec2::new(at.x, into.y);
        let (mut lo, mut hi, mut n) = (i32::MAX, i32::MIN, 0);
        for (lx, _) in self.contacts_at(t, below) {
            let x = lx as i32 + self.off.x;
            lo = lo.min(x);
            hi = hi.max(x);
            n += 1;
        }
        let impact = self.vel.y.max(Fx::ZERO);
        self.hit = impact;
        if shatter && impact >= SHATTER_SPEED && self.count >= SHATTER_MIN_PX && self.gen == 0 {
            return Fall::Shatter;
        }
        if n == 0 {
            self.vel.y = Fx::ZERO;
            return Fall::Falling;
        }
        let com_x = self.com.x;
        let supported =
            Fx::from_int(lo) <= com_x + Fx::ONE && com_x <= Fx::from_int(hi + 1) + Fx::ONE;
        if supported && impact < LAND_SPEED && self.spin.abs() < REST_SPIN {
            return Fall::Landed;
        }
        if self.contacts >= SETTLE_CONTACTS {
            return Fall::Landed;
        }
        // Bounce, grip and tip: the push from the ground at the contact turns the body
        // round its centre of mass (an off-centre touch tips it over that corner).
        let mid = Fx::from_ratio((lo + hi) as i64 + 1, 2);
        let lever = com_x - mid;
        let push = impact + impact * RESTITUTION + Fx::from_ratio(1, 8);
        if !supported {
            self.spin = (self.spin + push * lever / self.gyr2).clamp(-MAX_SPIN, MAX_SPIN);
        } else {
            self.spin /= 2;
        }
        self.vel.y = -impact * RESTITUTION;
        if self.vel.y > -Fx::from_ratio(1, 4) {
            self.vel.y = Fx::ZERO;
        }
        self.vel.x *= GRIP;
        Fall::Falling
    }

    /// Break into pieces where it is (#520): Voronoi cells round 2–5 points picked from its
    /// pixels by a hash of its serial and contacts (no RNG), each thrown a little up and out
    /// from the middle, turning. Pieces under [`DUST_PX`] are dust and gone.
    fn shatter(&self) -> Vec<FallingDebris> {
        let tl = self.top_left();
        let (w, h) = (self.width as i32, self.height as i32);
        let solid: Vec<(i32, i32)> = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .filter(|&(x, y)| self.pixels[(y * w + x) as usize] != 0)
            .collect();
        if solid.is_empty() {
            return Vec::new();
        }
        let mut seed = (self.serial as u64) << 16 ^ self.contacts as u64 ^ 0x9e37_79b9_7f4a_7c15;
        let mut next = || {
            seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };
        let k = (self.count / 150).clamp(2, 5) as usize;
        let points: Vec<(i32, i32)> = (0..k)
            .map(|_| solid[(next() % solid.len() as u64) as usize])
            .collect();
        let mut owner = vec![u8::MAX; (w * h) as usize];
        for &(x, y) in &solid {
            let near = points
                .iter()
                .enumerate()
                .min_by_key(|(i, &(px, py))| ((px - x).pow(2) + (py - y).pow(2), *i))
                .map_or(0, |(i, _)| i);
            owner[(y * w + x) as usize] = near as u8;
        }
        let frac_c = Vec2Fx::new(frac(self.centre.x), frac(self.centre.y));
        let com = Vec2Fx::new(
            Fx::from_int(self.anchor().x) + self.com.x,
            Fx::from_int(self.anchor().y) + self.com.y,
        );
        let mut out = Vec::new();
        for piece in 0..k as u8 {
            let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
            let mut n = 0u32;
            for &(x, y) in &solid {
                if owner[(y * w + x) as usize] == piece {
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
                    n += 1;
                }
            }
            if n < DUST_PX {
                continue;
            }
            let (pw, ph) = ((x1 - x0) as u32, (y1 - y0) as u32);
            let mut src = vec![0u8; (pw * ph) as usize];
            for y in y0..y1 {
                for x in x0..x1 {
                    if owner[(y * w + x) as usize] == piece {
                        src[((y - y0) as u32 * pw + (x - x0) as u32) as usize] =
                            self.pixels[(y * w + x) as usize];
                    }
                }
            }
            let mut d = FallingDebris::empty();
            d.src = src;
            d.src_w = pw;
            d.src_h = ph;
            d.count = n;
            d.gen = self.gen.saturating_add(1);
            d.centre = Vec2Fx::new(
                Fx::from_int(tl.x + x0 + (pw / 2) as i32) + frac_c.x,
                Fx::from_int(tl.y + y0 + (ph / 2) as i32) + frac_c.y,
            );
            d.rasterize();
            // Out from the middle, and up off the ground.
            let mid = Vec2Fx::new(
                Fx::from_int(d.anchor().x) + d.com.x,
                Fx::from_int(d.anchor().y) + d.com.y,
            );
            let out_x = ((mid.x - com.x) / Fx::from_int(w.max(2) / 2)).clamp(-Fx::ONE, Fx::ONE);
            let up = self.hit * Fx::from_ratio(3, 20) + Fx::from_ratio((next() % 32) as i64, 64);
            d.vel = Vec2Fx::new(self.vel.x + out_x * Fx::from_ratio(3, 2), -up);
            let turn = Fx::from_ratio(2 + (next() % 5) as i64, 100);
            d.spin = if out_x < Fx::ZERO { -turn } else { turn };
            out.push(d);
        }
        out
    }

    /// Fall straight down with no time limit until landing or sinking.
    fn drop_to_rest(&mut self, t: &Terrain) -> Fall {
        loop {
            if self.sunk(t) {
                return Fall::Sunk;
            }
            let a = self.anchor();
            if self.blocked_moving(t, a, IVec2::new(a.x, a.y + 1)) {
                self.vel = Vec2Fx::ZERO;
                return Fall::Landed;
            }
            self.centre.y += Fx::ONE;
        }
    }
}

/// The fractional part, in `[0, 1)`.
fn frac(v: Fx) -> Fx {
    v - Fx::from_i64(v.floor_int())
}

/// An angle kept in `(-π, π]`.
fn wrap(a: Fx) -> Fx {
    if a > Fx::PI {
        a - Fx::TAU
    } else if a <= -Fx::PI {
        a + Fx::TAU
    } else {
        a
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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DebrisStepReport {
    /// Bodies that broke into pieces.
    pub shattered: u32,
    /// Hard landings, for presentation.
    pub impacts: Vec<DebrisImpact>,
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

    /// [`Terrain::detach_islands`] after a blast at `at` that dealt `strength` HP: the
    /// bodies it cuts loose are thrown away from it, lighter ones faster, tumbling (#520).
    pub fn detach_islands_blast(
        &mut self,
        region: AffectedRegion,
        cfg: &DebrisConfig,
        at: Vec2Fx,
        strength: Fx,
    ) -> DetachReport {
        let first = self.debris.len();
        let report = self.detach_islands(region, cfg);
        for d in &mut self.debris[first..] {
            d.kick(at, strength);
        }
        report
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
        // A turned raster can resample a few pixels more than the body has: paint no more
        // than its mass, so landing never makes terrain.
        let mut budget = d.count;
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
                let x0 = (top.x + start as i32).max(0);
                let x1 = (top.x + lx as i32 - 1).min(w - 1);
                if x0 > x1 {
                    continue;
                }
                let mut src = row[(x0 - top.x) as usize..=(x1 - top.x) as usize].iter();
                let n = self.write_span(y as u32, x0 as u32, x1 as u32, |old| {
                    let new = src.next().copied().unwrap_or(0);
                    if old == 0 && new != 0 && budget > 0 {
                        budget -= 1;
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
        let region = AffectedRegion { min, max, changed };
        // Sand or snow that landed on a slope pours on down it (#521).
        self.wake_grains(region);
        region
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
        let mut pieces = Vec::new();
        for mut d in bodies {
            let fall = d.advance(self, cfg);
            if d.hit >= IMPACT_SPEED {
                let tl = d.top_left();
                report.impacts.push(DebrisImpact {
                    at: IVec2::new(tl.x + d.width as i32 / 2, tl.y + d.height as i32),
                    pixels: d.count,
                    speed: d.hit,
                    shattered: fall == Fall::Shatter,
                });
            }
            match fall {
                Fall::Falling => keep.push(d),
                Fall::Landed => {
                    report.region = report.region.union(self.merge_debris(&d));
                    report.landed += 1;
                }
                Fall::Sunk => report.sunk += 1,
                Fall::Shatter => {
                    pieces.extend(d.shatter());
                    report.shattered += 1;
                }
            }
        }
        // Pieces fly while there's room under the cap; the rest drop where they are.
        for mut p in pieces {
            if keep.len() < cfg.max_debris as usize {
                p.serial = self.debris_serial;
                self.debris_serial = self.debris_serial.wrapping_add(1);
                keep.push(p);
            } else if p.drop_to_rest(self) == Fall::Landed {
                report.region = report.region.union(self.merge_debris(&p));
                report.landed += 1;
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
            src: Vec::new(),
            src_w: 0,
            src_h: 0,
            centre: Vec2Fx::ZERO,
            vel: Vec2Fx::ZERO,
            angle: Fx::ZERO,
            spin: Fx::ZERO,
            contacts: 0,
            off: IVec2::new(0, 0),
            width: 0,
            height: 0,
            pixels: Vec::new(),
            edges: Vec::new(),
            faces: Default::default(),
            count: 0,
            com: Vec2Fx::ZERO,
            gyr2: Fx::ONE,
            gen: 0,
            hit: Fx::ZERO,
        }
    }
}
