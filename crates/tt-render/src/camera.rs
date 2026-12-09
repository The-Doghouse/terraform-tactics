//! Camera data and controller (§10.4). Plain data: no GPU types.
//!
//! World space is the terrain's pixel space (+x right, +y down). The camera maps a world point
//! to the screen with `screen = (world - center) * zoom + viewport / 2`.

use glam::{Mat4, Vec2};

/// What the GPU needs to draw a view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// World point at the centre of the screen.
    pub center: Vec2,
    /// Screen pixels per world pixel.
    pub zoom: f32,
    /// Output size in physical pixels.
    pub viewport: Vec2,
}

impl Camera {
    /// A camera centred on `center`.
    pub fn new(center: Vec2, zoom: f32, viewport: Vec2) -> Camera {
        Camera {
            center,
            zoom,
            viewport,
        }
    }

    /// World → clip-space matrix (orthographic, y down in world maps to y up in clip).
    pub fn view_proj(&self) -> Mat4 {
        // clip.x = (x - cx) * 2z / vw ;  clip.y = -(y - cy) * 2z / vh  (world y-down → clip y-up)
        let sx = 2.0 * self.zoom / self.viewport.x;
        let sy = -2.0 * self.zoom / self.viewport.y;
        Mat4::from_cols(
            glam::Vec4::new(sx, 0.0, 0.0, 0.0),
            glam::Vec4::new(0.0, sy, 0.0, 0.0),
            glam::Vec4::new(0.0, 0.0, 1.0, 0.0),
            glam::Vec4::new(-self.center.x * sx, -self.center.y * sy, 0.0, 1.0),
        )
    }

    /// World point → screen pixel.
    pub fn world_to_screen(&self, w: Vec2) -> Vec2 {
        (w - self.center) * self.zoom + self.viewport * 0.5
    }

    /// Screen pixel → world point.
    pub fn screen_to_world(&self, s: Vec2) -> Vec2 {
        (s - self.viewport * 0.5) / self.zoom + self.center
    }

    /// Visible world rectangle `(min, max)`, expanded by `margin` world pixels (for culling
    /// terrain chunks and sprites).
    pub fn visible_rect(&self, margin: f32) -> (Vec2, Vec2) {
        let half = self.viewport / (2.0 * self.zoom) + Vec2::splat(margin);
        (self.center - half, self.center + half)
    }
}

/// One step of a critically damped spring towards 0: offset `x` and velocity `v` after `dt`
/// seconds at natural frequency `w`, in closed form (exact for any `dt`).
fn spring(x: Vec2, v: Vec2, w: f32, dt: f32) -> (Vec2, Vec2) {
    let e = (-w * dt).exp();
    let k = v + w * x;
    ((x + k * dt) * e, (v - w * k * dt) * e)
}

/// Shake frequency of a small blast and of the biggest (#590), radians per second of the
/// noise's phase.
const FAST_SHAKE_HZ: f32 = 40.0;
const SLOW_SHAKE_HZ: f32 = 17.0;
/// Trauma past which the view starts to roll (#590): only the heaviest blasts.
pub const ROLL_FROM: f32 = 0.55;
/// The roll at full trauma, radians (about 1.5°).
pub const MAX_ROLL: f32 = 0.026;
/// The kick spring's frequency (Hz) and damping ratio (#590).
const KICK_HZ: f32 = 4.2;
/// The furthest past the centre, as a share of the half-view, a followed target can get
/// before the view is pinned to it; past `keep_in_view` it is drawn after the target at
/// [`KEEP_RATE`] instead.
pub const HARD_KEEP: f32 = 0.95;
/// How fast the view closes on a target past `keep_in_view`, per second.
pub const KEEP_RATE: f32 = 30.0;
/// A followed target faster than this (world px/s) may stretch the bounds before it leaves
/// the map.
pub const FAST_TARGET_PX_S: f32 = 120.0;
const KICK_DAMPING: f32 = 0.38;

/// Smooth follow with lookahead, zoom easing, explosion auto-zoom and trauma-based shake.
///
/// Follow and zoom are critically damped springs (#409): they ease in and out, never
/// overshoot, and keep their velocity when the target jumps (a worm hands over to its
/// projectile) instead of lurching. The spring is stepped in closed form, so behaviour is
/// identical at 60 and 144 fps.
#[derive(Clone, Debug)]
pub struct CameraController {
    /// Current (unshaken) camera.
    pub camera: Camera,
    /// What to follow (world px), e.g. the active worm or a projectile in flight.
    pub target: Option<Vec2>,
    /// Target velocity (world px/s) for lookahead.
    pub target_velocity: Vec2,
    /// Seconds of lookahead along `target_velocity`.
    pub lookahead_s: f32,
    /// Follow stiffness: the spring's natural frequency (1/s). Higher is snappier.
    pub follow_rate: f32,
    /// Zoom the controller eases towards.
    pub target_zoom: f32,
    /// Zoom spring frequency (1/s), in log-zoom space.
    pub zoom_rate: f32,
    /// Allowed zoom range.
    pub zoom_limits: (f32, f32),
    /// Shake amount in `[0, 1]`; the offset scales with trauma².
    pub trauma: f32,
    /// Trauma lost per second.
    pub trauma_decay: f32,
    /// Maximum shake offset in screen pixels at trauma 1.
    pub max_shake_px: f32,
    /// The view's roll this frame (radians, #590): only heavy shakes (trauma past
    /// [`ROLL_FROM`]) tilt the picture, swaying slowly, up to [`MAX_ROLL`].
    pub roll: f32,
    /// The player's shake strength (`settings.ron` `shake`, #590): `0` turns shake and kicks
    /// off, `1` is full.
    pub shake_strength: f32,
    /// Cinematic auto-zoom on explosions (toggleable, §10.4).
    pub auto_zoom: bool,
    /// Peak extra zoom of an explosion punch at full shake (0.12 = 12% closer).
    pub punch_zoom: f32,
    /// Punch decay rate (1/s).
    pub punch_rate: f32,
    /// Bounds the centre is clamped to (world px), typically the map rectangle.
    pub bounds: Option<(Vec2, Vec2)>,
    /// The player took the camera (pan or zoom): `target` is not followed until
    /// [`CameraController::release`]. The game releases it on centre-camera, a new turn, or a
    /// shot (§10.4).
    pub manual: bool,
    /// A soft zone round the centre, as a fraction of the half-view on each axis (#585):
    /// a target moving inside it doesn't move the camera, so a mole's small steps don't
    /// make the world swim. Zero follows exactly (projectiles).
    pub dead_zone: Vec2,
    /// The target is never let further from the centre than this fraction of the half-view
    /// (#585): however fast it goes, it stays on screen.
    pub keep_in_view: f32,
    /// A long flight to a new target (a turn's hand-over) pulls back as it goes and settles
    /// in as it arrives, so the player sees where the camera is going (#585).
    pub swoop: bool,
    /// Where the target was last frame: a jump (a new thing to follow) eases over instead of
    /// being held on screen at once.
    last_target: Option<Vec2>,
    /// The camera has caught up with this target (it was within `keep_in_view`): from then
    /// on it's held on screen.
    locked: bool,
    /// The bounds were stretched to follow something off the map and the camera is easing
    /// back inside them (#585).
    easing_back: bool,
    shake_offset: Vec2,
    /// The kick (#590): a springy screen offset a blast pushes away from itself, or a heavy
    /// landing pushes down, that wobbles back. Screen px, and its velocity.
    kick: Vec2,
    kick_vel: Vec2,
    /// The shake's frequency (Hz-ish): small blasts rattle fast, big ones rumble slow.
    shake_hz: f32,
    /// The follow spring's velocity (world px/s).
    velocity: Vec2,
    /// The zoom spring's velocity (log zoom per second).
    zoom_velocity: f32,
    /// Current punch (extra zoom fraction) and the world point it zooms about.
    punch: (f32, Vec2),
    rng: u64,
    time: f32,
}

impl CameraController {
    /// A controller around an initial camera.
    pub fn new(camera: Camera) -> CameraController {
        CameraController {
            camera,
            target: None,
            target_velocity: Vec2::ZERO,
            lookahead_s: 0.35,
            follow_rate: 9.0,
            target_zoom: camera.zoom,
            zoom_rate: 6.0,
            zoom_limits: (0.25, 4.0),
            trauma: 0.0,
            roll: 0.0,
            trauma_decay: 1.6,
            max_shake_px: 18.0,
            shake_strength: 1.0,
            auto_zoom: true,
            punch_zoom: 0.12,
            punch_rate: 5.0,
            bounds: None,
            manual: false,
            dead_zone: Vec2::ZERO,
            keep_in_view: 0.8,
            swoop: true,
            last_target: None,
            locked: false,
            easing_back: false,
            shake_offset: Vec2::ZERO,
            kick: Vec2::ZERO,
            kick_vel: Vec2::ZERO,
            shake_hz: FAST_SHAKE_HZ,
            velocity: Vec2::ZERO,
            zoom_velocity: 0.0,
            punch: (0.0, Vec2::ZERO),
            rng: 0x9E37_79B9_7F4A_7C15,
            time: 0.0,
        }
    }

    /// Following something fast that the view has caught up with (a shot in flight): the
    /// map's bounds don't hold the view back from it.
    fn chasing(&self) -> bool {
        !self.manual
            && self.target.is_some()
            && self.locked
            && self.target_velocity.length() > FAST_TARGET_PX_S
    }

    /// Add shake (e.g. from a `SimEvent::Explosion`'s `shake`), clamped to 1, scaled by the
    /// player's [`CameraController::shake_strength`].
    pub fn add_trauma(&mut self, amount: f32) {
        let amount = amount * self.shake_strength.clamp(0.0, 1.0);
        self.trauma = (self.trauma + amount).clamp(0.0, 1.0);
    }

    /// Kick the view (#590) by an impulse in screen px/s, scaled by the shake strength: it
    /// springs out and wobbles back.
    pub fn kick(&mut self, impulse: Vec2) {
        self.kick_vel += impulse * self.shake_strength.clamp(0.0, 1.0);
    }

    /// A heavy landing or a slam (#590), `amount` in `[0, 1]`: the view bumps down and
    /// back, with a short rattle.
    pub fn thump(&mut self, amount: f32) {
        let a = amount.clamp(0.0, 1.0);
        self.kick(Vec2::new(0.0, 520.0 * a));
        self.add_trauma(0.18 * a);
    }

    /// React to a `SimEvent::Explosion` at `pos` (world px) with strength `shake` in
    /// `[0, 1]`: add trauma and, when [`CameraController::auto_zoom`] is on and the blast is
    /// on screen, a brief zoom punch about the blast point.
    pub fn on_explosion(&mut self, pos: Vec2, shake: f32) {
        let shake = shake.clamp(0.0, 1.0);
        // Far blasts are felt less: full within a screen, fading over the next two.
        let half = self.camera.viewport / (2.0 * self.camera.zoom);
        let away = ((pos - self.camera.center) / half.max(Vec2::ONE)).length();
        let near = (1.0 - (away - 1.0).max(0.0) / 2.0).clamp(0.0, 1.0);
        self.add_trauma(shake * (0.35 + 0.65 * near));
        // The kick: the picture is shoved away from the blast (the view lurches towards
        // it, so everything on screen jumps away from where it went off), harder for bigger
        // blasts.
        let dir = (pos - self.camera.center)
            .try_normalize()
            .unwrap_or(Vec2::Y);
        self.kick(dir * 1100.0 * shake * near);
        // Bigger blasts shake slower and heavier.
        let hz = FAST_SHAKE_HZ + (SLOW_SHAKE_HZ - FAST_SHAKE_HZ) * shake;
        if self.trauma < 0.05 || hz < self.shake_hz {
            self.shake_hz = hz;
        }
        let (min, max) = self.camera.visible_rect(0.0);
        let on_screen = pos.cmpge(min).all() && pos.cmple(max).all();
        let amount = self.punch_zoom * shake * self.shake_strength.clamp(0.0, 1.0);
        if self.auto_zoom && on_screen && amount > self.punch.0 {
            self.punch = (amount, pos);
        }
    }

    /// Free pan by a screen-space delta (middle-drag). Takes the camera
    /// ([`CameraController::manual`]).
    pub fn pan_screen(&mut self, delta_px: Vec2) {
        self.manual = true;
        self.camera.center -= delta_px / self.camera.zoom;
    }

    /// Hand the camera back to the follow target.
    pub fn release(&mut self) {
        self.manual = false;
    }

    /// Zoom by `factor` keeping the world point under `anchor_px` fixed (mouse wheel). Takes
    /// the camera, or following would drag the anchor away.
    pub fn zoom_at(&mut self, factor: f32, anchor_px: Vec2) {
        self.manual = true;
        let before = self.camera.screen_to_world(anchor_px);
        let z = (self.camera.zoom * factor).clamp(self.zoom_limits.0, self.zoom_limits.1);
        self.camera.zoom = z;
        self.target_zoom = z;
        self.zoom_velocity = 0.0;
        let after = self.camera.screen_to_world(anchor_px);
        self.camera.center += before - after;
    }

    /// Advance by `dt` seconds of wall-clock time.
    pub fn update(&mut self, dt: f32) {
        self.time += dt;
        let mut swoop = 1.0f32;
        if let (Some(t), false) = (self.target, self.manual) {
            let half = self.camera.viewport / (2.0 * self.camera.zoom.max(1e-3));
            let mut goal = t + self.target_velocity * self.lookahead_s;
            // Inside the soft zone the camera holds; past it, it follows the excess (#585).
            let zone = half * self.dead_zone.clamp(Vec2::ZERO, Vec2::splat(0.9));
            let rel = goal - self.camera.center;
            let excess = rel - rel.clamp(-zone, zone);
            goal = self.camera.center + excess;
            // A long way to go (a turn's hand-over, a far blast): a slower, eased flight
            // instead of a whip pan, easing back to the normal rate as it arrives (#585).
            let dist = excess.length();
            if self.swoop && dist > half.x * 1.5 {
                // At most about half the zoom, in proportion to the way left.
                swoop = (half.x * 1.5 / dist).clamp(0.55, 1.0);
            }
            let rate = self.follow_rate * (half.x * 1.2 / dist.max(1e-3)).clamp(0.45, 1.0);
            // Aim the spring inside the map's bounds, so the view slows into an edge
            // instead of running into the hard clamp below and stopping dead (a lurch on
            // screen). The bounds give way for a target that has left the map.
            if let Some((min, max)) = self.bounds {
                // At the zoom it's heading for when that's wider, so a zoom out doesn't
                // pull the bounds in under it.
                let tz = (self.target_zoom * swoop)
                    .clamp(self.zoom_limits.0, self.zoom_limits.1)
                    .min(self.camera.zoom);
                let wide = self.camera.viewport / (2.0 * tz.max(1e-3));
                let lo = min + wide;
                let hi = (max - wide).max(lo);
                let inside = |v: f32, a: f32, b: f32, at: f32, ta: f32, tb: f32| {
                    if at < ta || at > tb {
                        v
                    } else {
                        v.clamp(a, b)
                    }
                };
                // A fast target the view is locked on (a shot) is followed past the edge
                // as it goes, the bounds giving way below, so the spring never brakes into
                // the edge and then lunges when the shot leaves the map.
                if !self.chasing() {
                    goal.x = inside(goal.x, lo.x, hi.x, t.x, min.x, max.x);
                    goal.y = inside(goal.y, lo.y, hi.y, t.y, min.y, max.y);
                }
            }
            let (x, v) = spring(self.camera.center - goal, self.velocity, rate, dt);
            self.camera.center = goal + x;
            self.velocity = v;
            // However fast it goes, the target stays on screen: past `keep_in_view` the view
            // is drawn after it quickly but smoothly (a hard hold would stop it dead on
            // screen in one frame, a lurch), and never lets it past `HARD_KEEP`.
            let limit = half * self.keep_in_view.clamp(0.1, 1.0);
            let hard = half * HARD_KEEP.max(self.keep_in_view);
            let rel = t - self.camera.center;
            let over = rel - rel.clamp(-limit, limit);
            // Only once caught up, and for the same thing moving on: a jump to a new target
            // eases over instead.
            let moving_on = self
                .last_target
                .is_some_and(|l| (t - l).length() < half.x * 0.2);
            if !moving_on {
                self.locked = false;
            }
            if over == Vec2::ZERO {
                self.locked = true;
            } else if self.locked {
                self.camera.center += over * (1.0 - (-KEEP_RATE * dt).exp());
                let rel = t - self.camera.center;
                self.camera.center += rel - rel.clamp(-hard, hard);
            }
            self.last_target = Some(t);
        } else {
            // A pan holds the camera still; following starts again from rest.
            self.velocity = Vec2::ZERO;
            self.last_target = None;
            self.locked = false;
        }
        let tz = (self.target_zoom * swoop).clamp(self.zoom_limits.0, self.zoom_limits.1);
        // Zoom in log space so in and out feel symmetric.
        let (x, v) = spring(
            Vec2::new(self.camera.zoom.ln() - tz.ln(), 0.0),
            Vec2::new(self.zoom_velocity, 0.0),
            self.zoom_rate,
            dt,
        );
        self.camera.zoom = (tz.ln() + x.x).exp();
        self.zoom_velocity = v.x;
        if let Some((min, max)) = self.bounds {
            let half = self.camera.viewport / (2.0 * self.camera.zoom);
            let mut lo = min + half;
            let mut hi = (max - half).max(lo);
            // What it follows may leave the map (a mole thrown past the edge, #584): the
            // bounds stretch to keep it in view, on the axes it has left by.
            let mut stretched = false;
            if let (Some(t), false) = (self.target, self.manual) {
                // Chasing a fast target: the bounds give way wherever the view is, and it
                // eases back inside once the chase is over.
                if self.chasing() {
                    let c = self.camera.center;
                    if c.x < lo.x || c.x > hi.x || c.y < lo.y || c.y > hi.y {
                        lo = lo.min(c);
                        hi = hi.max(c);
                        stretched = true;
                    }
                }
                if t.x < min.x || t.x > max.x {
                    lo.x = lo.x.min(t.x);
                    hi.x = hi.x.max(t.x);
                    stretched = true;
                }
                if t.y < min.y || t.y > max.y {
                    lo.y = lo.y.min(t.y);
                    hi.y = hi.y.max(t.y);
                    stretched = true;
                }
            }
            self.easing_back |= stretched;
            let clamped = self.camera.center.clamp(lo, hi);
            // Coming back inside the bounds after following something off the map eases
            // instead of snapping (#585); otherwise the bounds are hard.
            let off = clamped - self.camera.center;
            if self.easing_back && off.length() > 4.0 && !self.manual {
                self.camera.center += off * (1.0 - (-10.0 * dt).exp());
            } else {
                self.camera.center = clamped;
                self.easing_back = stretched;
            }
        }
        self.punch.0 *= (-self.punch_rate * dt).exp();
        if self.punch.0 < 1e-4 {
            self.punch.0 = 0.0;
        }
        // The kick: an underdamped spring back to rest (about 4 Hz, a wobble and a half).
        let w = std::f32::consts::TAU * KICK_HZ;
        let steps = (dt / (1.0 / 240.0)).ceil().clamp(1.0, 16.0) as u32;
        let h = dt / steps as f32;
        for _ in 0..steps {
            let acc = -w * w * self.kick - 2.0 * KICK_DAMPING * w * self.kick_vel;
            self.kick_vel += acc * h;
            self.kick += self.kick_vel * h;
        }
        let cap = self.max_shake_px * 1.6;
        self.kick = self.kick.clamp_length_max(cap);
        if self.kick.length_squared() < 0.01 && self.kick_vel.length_squared() < 1.0 {
            self.kick = Vec2::ZERO;
            self.kick_vel = Vec2::ZERO;
        }
        // Shake: smooth noise (two detuned sines per axis with random phase jumps).
        self.trauma = (self.trauma - self.trauma_decay * dt).max(0.0);
        if self.trauma <= 0.0 {
            self.shake_hz = FAST_SHAKE_HZ;
        }
        let s = self.trauma * self.trauma * self.max_shake_px;
        if s > 0.0 {
            let n = |rng: &mut u64| {
                *rng ^= *rng << 13;
                *rng ^= *rng >> 7;
                *rng ^= *rng << 17;
                (*rng >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
            };
            let jitter = Vec2::new(n(&mut self.rng), n(&mut self.rng)) * 0.35;
            let t = self.time * self.shake_hz;
            let base = Vec2::new(
                (t).sin() + (t * 1.7 + 1.3).sin(),
                (t * 1.3 + 0.7).cos() + (t * 2.1).sin(),
            ) * 0.5;
            self.shake_offset = (base + jitter) * s + self.kick;
        } else {
            self.shake_offset = self.kick;
        }
        // Huge blasts tilt the picture too, a slow sway rather than a rattle (#590).
        let heavy = ((self.trauma - ROLL_FROM) / (1.0 - ROLL_FROM)).clamp(0.0, 1.0);
        let t = self.time * SLOW_SHAKE_HZ * 0.6;
        self.roll = MAX_ROLL * heavy * heavy * ((t + 0.4).sin() * 0.7 + (t * 1.9).sin() * 0.3);
    }

    /// The camera to render this frame: shake and explosion punch applied. World-anchored
    /// HUD (nameplates) uses this too so it tracks what is drawn; screen-space HUD ignores
    /// cameras entirely, so it never shakes.
    pub fn render_camera(&self) -> Camera {
        let (p, at) = self.punch;
        let zoom = self.camera.zoom * (1.0 + p);
        // Zoom about `at`: it stays at the same screen position as without the punch.
        let center = at + (self.camera.center - at) / (1.0 + p);
        Camera {
            center: center + self.shake_offset / zoom,
            zoom,
            ..self.camera
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam() -> Camera {
        Camera::new(Vec2::new(1000.0, 500.0), 2.0, Vec2::new(1920.0, 1080.0))
    }

    #[test]
    fn the_bounds_stretch_to_follow_a_mole_off_the_map() {
        // #584: a mole thrown past the edge stays in view on its way to the sea.
        let mut c = CameraController::new(Camera::new(
            Vec2::new(500.0, 300.0),
            1.0,
            Vec2::new(400.0, 300.0),
        ));
        c.bounds = Some((Vec2::ZERO, Vec2::new(1000.0, 600.0)));
        c.target = Some(Vec2::new(1500.0, 300.0));
        for _ in 0..600 {
            c.update(1.0 / 60.0);
        }
        assert!(c.camera.center.x > 1400.0, "{:?}", c.camera.center);
        // Panned by hand, the map's bounds hold.
        c.manual = true;
        c.update(1.0 / 60.0);
        assert!(c.camera.center.x <= 800.0 + 1e-3, "{:?}", c.camera.center);
    }

    #[test]
    fn roundtrip_and_center() {
        let c = cam();
        assert_eq!(c.world_to_screen(c.center), Vec2::new(960.0, 540.0));
        let p = Vec2::new(1234.5, 321.0);
        assert!((c.screen_to_world(c.world_to_screen(p)) - p).length() < 1e-3);
        // view_proj maps the centre to clip origin and top-left world to (-1, +1).
        let vp = c.view_proj();
        let o = vp.project_point3(c.center.extend(0.0));
        assert!(o.truncate().length() < 1e-5);
        let (min, _) = c.visible_rect(0.0);
        let tl = vp.project_point3(min.extend(0.0));
        assert!(
            (tl.x + 1.0).abs() < 1e-5 && (tl.y - 1.0).abs() < 1e-5,
            "{tl}"
        );
    }

    #[test]
    fn a_pan_holds_until_released() {
        let mut c = CameraController::new(Camera::new(Vec2::ZERO, 1.0, Vec2::new(800.0, 600.0)));
        c.target = Some(Vec2::ZERO);
        c.pan_screen(Vec2::new(-400.0, 0.0));
        let panned = c.camera.center;
        assert_eq!(panned, Vec2::new(400.0, 0.0));
        for _ in 0..120 {
            c.target = Some(Vec2::ZERO); // the game keeps setting it every frame
            c.update(1.0 / 60.0);
        }
        assert_eq!(c.camera.center, panned, "a free pan is not pulled back");
        c.release();
        for _ in 0..240 {
            c.update(1.0 / 60.0);
        }
        assert!(c.camera.center.length() < 1.0, "released: follows again");
        c.zoom_at(1.5, Vec2::new(100.0, 100.0));
        assert!(c.manual, "zooming takes the camera too");
    }

    #[test]
    fn zoom_at_keeps_anchor_fixed() {
        let mut k = CameraController::new(cam());
        let anchor = Vec2::new(300.0, 200.0);
        let before = k.camera.screen_to_world(anchor);
        k.zoom_at(1.5, anchor);
        assert!((k.camera.screen_to_world(anchor) - before).length() < 1e-3);
    }

    #[test]
    fn follow_is_frame_rate_independent() {
        let run = |steps: u32| {
            let mut k = CameraController::new(cam());
            k.target = Some(Vec2::new(2000.0, 800.0));
            for _ in 0..steps {
                k.update(1.0 / steps as f32);
            }
            k.camera.center
        };
        assert!((run(60) - run(144)).length() < 0.5);
    }

    #[test]
    fn coming_back_from_off_the_map_eases_instead_of_snapping() {
        let mut c = CameraController::new(Camera::new(
            Vec2::new(500.0, 300.0),
            1.0,
            Vec2::new(400.0, 300.0),
        ));
        c.bounds = Some((Vec2::ZERO, Vec2::new(1000.0, 600.0)));
        c.target = Some(Vec2::new(1500.0, 300.0));
        for _ in 0..300 {
            c.update(1.0 / 60.0);
        }
        // The next thing to follow is back on the map.
        c.target = Some(Vec2::new(500.0, 300.0));
        let mut last = c.camera.center;
        for _ in 0..300 {
            c.update(1.0 / 60.0);
            assert!((c.camera.center - last).length() < 120.0, "a snap");
            last = c.camera.center;
        }
        assert!(
            c.camera.center.x <= 800.0 + 1e-3,
            "back inside: {:?}",
            c.camera.center
        );
    }

    #[test]
    fn a_mole_stepping_inside_the_soft_zone_does_not_move_the_camera() {
        // #585: small steps don't make the world swim; past the zone it follows.
        let mut k = CameraController::new(cam());
        k.dead_zone = Vec2::new(0.3, 0.3);
        let c = k.camera.center;
        let half = k.camera.viewport / (2.0 * k.camera.zoom);
        k.target = Some(c + Vec2::new(half.x * 0.2, 0.0));
        for _ in 0..120 {
            k.update(1.0 / 60.0);
        }
        assert!((k.camera.center - c).length() < 1e-3, "held");
        k.target = Some(c + Vec2::new(half.x * 0.6, 0.0));
        for _ in 0..240 {
            k.update(1.0 / 60.0);
        }
        let rel = k.target.unwrap() - k.camera.center;
        assert!(
            (rel.x - half.x * 0.3).abs() < 1.0,
            "follows to the zone's edge: {rel:?}"
        );
    }

    #[test]
    fn a_shot_crossing_the_edge_of_the_map_glides_on_screen() {
        // A shell flying out past the map's side: the view neither stops at the edge (its
        // screen speed jumping) nor lunges after it once it has left, and it eases back
        // inside when the shot is gone.
        let mut k = CameraController::new(cam());
        let half = k.camera.viewport / (2.0 * k.camera.zoom);
        let c = k.camera.center;
        k.bounds = Some((c - half * 1.5, c + half * 1.5));
        let mut t = c;
        let v = Vec2::new(600.0, -60.0);
        let dt = 1.0 / 144.0;
        let mut screen = Vec::new();
        for _ in 0..(144 * 3) {
            t += v * dt;
            k.target = Some(t);
            k.target_velocity = v;
            k.update(dt);
            screen.push(t - k.camera.center);
        }
        assert!(t.x > c.x + half.x * 3.0, "it left the map");
        for w in screen.windows(3).skip(144) {
            let jerk = ((w[2] - w[1]) - (w[1] - w[0])).length() / dt;
            assert!(jerk < 200.0, "lurched {jerk:.0} px/s");
            assert!(w[2].x.abs() <= half.x * HARD_KEEP + 1e-2);
        }
        // The shot is gone: back inside.
        k.target = None;
        k.target_velocity = Vec2::ZERO;
        for _ in 0..(144 * 3) {
            k.update(dt);
        }
        let (_, max) = k.bounds.unwrap();
        assert!(
            k.camera.center.x <= max.x - half.x + 1.0,
            "eased back inside"
        );
    }

    #[test]
    fn a_fast_target_never_leaves_the_screen() {
        let mut k = CameraController::new(cam());
        let half = k.camera.viewport / (2.0 * k.camera.zoom);
        let mut t = k.camera.center;
        for _ in 0..120 {
            t.x += half.x * 0.15; // very fast: 15% of the half-view a frame
            k.target = Some(t);
            k.update(1.0 / 60.0);
            let rel = t - k.camera.center;
            assert!(rel.x.abs() <= half.x * HARD_KEEP + 1e-2, "{rel:?}");
        }
    }

    #[test]
    fn a_long_hand_over_flies_slower_than_a_short_one() {
        let first_step = |d: f32| {
            let mut k = CameraController::new(cam());
            let c = k.camera.center;
            k.target = Some(c + Vec2::new(d, 0.0));
            for _ in 0..10 {
                k.update(1.0 / 60.0);
            }
            (k.camera.center.x - c.x) / d
        };
        assert!(first_step(4000.0) < first_step(200.0) * 0.8);
    }

    #[test]
    fn follow_eases_in_and_never_overshoots() {
        // #409: critically damped.
        let mut k = CameraController::new(cam());
        let start = k.camera.center;
        let goal = start + Vec2::new(600.0, 0.0);
        k.target = Some(goal);
        let mut last = start.x;
        let mut speeds = Vec::new();
        for _ in 0..240 {
            k.update(1.0 / 60.0);
            assert!(k.camera.center.x <= goal.x + 1e-3, "overshoot");
            speeds.push(k.camera.center.x - last);
            last = k.camera.center.x;
        }
        assert!(speeds[0] < speeds[3], "it accelerates instead of lurching");
        assert!((k.camera.center - goal).length() < 1.0, "and arrives");
        // A jump in the target keeps the motion continuous.
        let before = k.camera.center;
        k.target = Some(goal + Vec2::new(0.0, 400.0));
        k.update(1.0 / 60.0);
        assert!((k.camera.center - before).length() < 8.0, "no jolt");
    }

    #[test]
    fn explosion_punch_keeps_blast_fixed_and_decays() {
        let mut k = CameraController::new(cam());
        k.max_shake_px = 0.0; // isolate the punch
        let blast = Vec2::new(1100.0, 550.0);
        let screen_before = k.camera.world_to_screen(blast);
        k.on_explosion(blast, 1.0);
        let r = k.render_camera();
        assert!(r.zoom > k.camera.zoom);
        assert!((r.world_to_screen(blast) - screen_before).length() < 1e-2);
        for _ in 0..120 {
            k.update(1.0 / 60.0);
        }
        assert_eq!(k.render_camera(), k.camera);
        // Toggled off or off-screen: shake only.
        k.auto_zoom = false;
        k.on_explosion(blast, 1.0);
        assert_eq!(k.render_camera().zoom, k.camera.zoom);
        k.auto_zoom = true;
        k.on_explosion(Vec2::new(-5000.0, 0.0), 1.0);
        assert_eq!(k.render_camera().zoom, k.camera.zoom);
        assert!(k.trauma > 0.0);
    }

    #[test]
    fn a_blast_kicks_the_view_away_from_itself_then_it_settles() {
        // #590.
        let mut k = CameraController::new(Camera::new(Vec2::ZERO, 1.0, Vec2::new(1280.0, 720.0)));
        k.trauma_decay = 100.0; // just the kick
        k.auto_zoom = false;
        k.on_explosion(Vec2::new(-200.0, 0.0), 0.8);
        k.update(1.0 / 60.0);
        let first = k.render_camera().center.x - k.camera.center.x;
        // The view lurches left, toward a blast on the left: the picture jumps right, away.
        assert!(first < -0.5, "kicked: {first}");
        for _ in 0..120 {
            k.update(1.0 / 60.0);
        }
        let rest = k.render_camera().center - k.camera.center;
        assert!(rest.length() < 0.05, "settled: {rest}");
    }

    #[test]
    fn shake_strength_zero_means_no_shake() {
        let mut k = CameraController::new(Camera::new(Vec2::ZERO, 1.0, Vec2::new(1280.0, 720.0)));
        k.shake_strength = 0.0;
        k.on_explosion(Vec2::new(50.0, 0.0), 1.0);
        k.thump(1.0);
        for _ in 0..10 {
            k.update(1.0 / 60.0);
            assert_eq!(k.render_camera().center, k.camera.center);
        }
    }

    #[test]
    fn big_blasts_shake_slower_than_small_ones() {
        let hz = |shake: f32| {
            let mut k =
                CameraController::new(Camera::new(Vec2::ZERO, 1.0, Vec2::new(1280.0, 720.0)));
            k.on_explosion(Vec2::ZERO, shake);
            k.shake_hz
        };
        assert!(hz(1.0) < hz(0.2));
    }

    #[test]
    fn shake_decays_to_zero() {
        let mut k = CameraController::new(cam());
        k.add_trauma(1.0);
        k.update(1.0 / 60.0);
        assert!(k.render_camera().center != k.camera.center);
        for _ in 0..120 {
            k.update(1.0 / 60.0);
        }
        assert_eq!(k.render_camera().center, k.camera.center);
    }

    #[test]
    fn a_long_hand_over_pulls_back_then_settles_in() {
        let mut c = CameraController::new(Camera::new(Vec2::ZERO, 2.0, Vec2::new(1920.0, 1080.0)));
        c.target_zoom = 2.0;
        c.target = Some(Vec2::new(4000.0, 0.0));
        let mut min_zoom = f32::MAX;
        let mut last = c.camera.center;
        for _ in 0..600 {
            c.update(1.0 / 60.0);
            min_zoom = min_zoom.min(c.camera.zoom);
            // Never a jump: at most a fifth of the view a frame.
            let step = (c.camera.center - last).length() * c.camera.zoom;
            assert!(step < 1920.0 * 0.2, "jumped {step} screen px");
            last = c.camera.center;
        }
        assert!(min_zoom < 1.6, "pulled back to {min_zoom}");
        assert!(
            (c.camera.zoom - 2.0).abs() < 0.02,
            "settled in at {}",
            c.camera.zoom
        );
        assert!((c.camera.center.x - 4000.0).abs() < 2.0);
    }
}
