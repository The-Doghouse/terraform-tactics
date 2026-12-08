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
    shake_offset: Vec2,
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
            trauma_decay: 1.6,
            max_shake_px: 18.0,
            auto_zoom: true,
            punch_zoom: 0.12,
            punch_rate: 5.0,
            bounds: None,
            manual: false,
            shake_offset: Vec2::ZERO,
            velocity: Vec2::ZERO,
            zoom_velocity: 0.0,
            punch: (0.0, Vec2::ZERO),
            rng: 0x9E37_79B9_7F4A_7C15,
            time: 0.0,
        }
    }

    /// Add shake (e.g. from a `SimEvent::Explosion`'s `shake`), clamped to 1.
    pub fn add_trauma(&mut self, amount: f32) {
        self.trauma = (self.trauma + amount).clamp(0.0, 1.0);
    }

    /// React to a `SimEvent::Explosion` at `pos` (world px) with strength `shake` in
    /// `[0, 1]`: add trauma and, when [`CameraController::auto_zoom`] is on and the blast is
    /// on screen, a brief zoom punch about the blast point.
    pub fn on_explosion(&mut self, pos: Vec2, shake: f32) {
        let shake = shake.clamp(0.0, 1.0);
        self.add_trauma(shake);
        let (min, max) = self.camera.visible_rect(0.0);
        let on_screen = pos.cmpge(min).all() && pos.cmple(max).all();
        let amount = self.punch_zoom * shake;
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
        if let (Some(t), false) = (self.target, self.manual) {
            let goal = t + self.target_velocity * self.lookahead_s;
            let (x, v) = spring(
                self.camera.center - goal,
                self.velocity,
                self.follow_rate,
                dt,
            );
            self.camera.center = goal + x;
            self.velocity = v;
        } else {
            // A pan holds the camera still; following starts again from rest.
            self.velocity = Vec2::ZERO;
        }
        let tz = self
            .target_zoom
            .clamp(self.zoom_limits.0, self.zoom_limits.1);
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
            // bounds stretch to keep it in view.
            if let (Some(t), false) = (self.target, self.manual) {
                lo = lo.min(t);
                hi = hi.max(t);
            }
            self.camera.center = self.camera.center.clamp(lo, hi);
        }
        self.punch.0 *= (-self.punch_rate * dt).exp();
        if self.punch.0 < 1e-4 {
            self.punch.0 = 0.0;
        }
        // Shake: smooth noise (two detuned sines per axis with random phase jumps).
        self.trauma = (self.trauma - self.trauma_decay * dt).max(0.0);
        let s = self.trauma * self.trauma * self.max_shake_px;
        if s > 0.0 {
            let n = |rng: &mut u64| {
                *rng ^= *rng << 13;
                *rng ^= *rng >> 7;
                *rng ^= *rng << 17;
                (*rng >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
            };
            let jitter = Vec2::new(n(&mut self.rng), n(&mut self.rng)) * 0.35;
            let t = self.time * 37.0;
            let base = Vec2::new(
                (t).sin() + (t * 1.7 + 1.3).sin(),
                (t * 1.3 + 0.7).cos() + (t * 2.1).sin(),
            ) * 0.5;
            self.shake_offset = (base + jitter) * s;
        } else {
            self.shake_offset = Vec2::ZERO;
        }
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
}
