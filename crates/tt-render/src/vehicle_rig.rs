//! Vehicles as rigs (#589): every kind is a set of parts (`veh/<kind>/*` in the atlas, drawn
//! by `cargo xtask assets` in the same frame as the kind's whole sprite) posed every frame
//! from a little spring state, as the moles are (#442). Treads and wheels roll with the
//! distance driven, a tank's turret follows its rider's aim and its barrel recoils, rotors
//! and fans spin up and down, the mech walks, the drill bit turns, and every hull rides on
//! a suspension spring that landings and bumps kick and leans into its acceleration.
//!
//! Pure presentation: [`VehAnim::step`] reads only snapshots, and [`pose`] is a function of
//! its arguments. Positions are in the kind's art units (its whole sprite's pixels) relative
//! to its base pivot, facing right; the scene scales, mirrors and turns them.

use glam::Vec2;
use std::f32::consts::TAU;

/// A vehicle kind's rig, judged from its sprite name (`veh/<kind>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Tracks, road wheels, hull, a turret and barrel aimed by the rider.
    Tank,
    /// A body with a main and a tail rotor.
    Helicopter,
    /// A rubber skirt under a deck with a fan.
    Hovercraft,
    /// A body on two walking legs.
    Mech,
    /// A hull with a propeller.
    Submarine,
    /// Tracks, road wheels, a cab and a turning bit.
    DrillRig,
}

impl Kind {
    /// The rig for a vehicle drawn with `sprite`, if it has one.
    pub fn of(sprite: &str) -> Option<Kind> {
        Some(match sprite.strip_prefix("veh/")? {
            "tank" => Kind::Tank,
            "helicopter" => Kind::Helicopter,
            "hovercraft" => Kind::Hovercraft,
            "mech" => Kind::Mech,
            "submarine" => Kind::Submarine,
            "drill_rig" => Kind::DrillRig,
            _ => return None,
        })
    }

    /// The parts it needs from the atlas (an older atlas without them draws the whole
    /// sprite instead).
    pub fn needs(self) -> &'static str {
        match self {
            Kind::Tank => "veh/tank/turret",
            Kind::Helicopter => "veh/helicopter/blade",
            Kind::Hovercraft => "veh/hovercraft/fan",
            Kind::Mech => "veh/mech/leg",
            Kind::Submarine => "veh/submarine/prop",
            Kind::DrillRig => "veh/drill_rig/bit",
        }
    }

    /// Where the rider shows, in art units from the base: a tank's hatch (its head pokes
    /// out), else the window it looks out of (its eyes peer through).
    pub fn rider_seat(self) -> (Vec2, bool) {
        match self {
            Kind::Tank => (Vec2::new(-2.5, -21.5), true),
            Kind::Helicopter => (Vec2::new(3.0, -10.5), false),
            Kind::Hovercraft => (Vec2::new(4.0, -9.5), false),
            Kind::Mech => (Vec2::new(4.0, -21.5), false),
            Kind::Submarine => (Vec2::new(7.0, -5.5), false),
            Kind::DrillRig => (Vec2::new(-4.0, -12.0), false),
        }
    }
}

/// Road wheel radius, art units.
const WHEEL_R: f32 = 2.0;
/// A tank's turret ring, art units from the base.
const TURRET: Vec2 = Vec2::new(-2.0, -15.0);
/// The mech's hips.
const HIPS: [Vec2; 2] = [Vec2::new(5.0, -12.5), Vec2::new(-5.0, -12.5)];
/// Art units walked per mech stride.
const STRIDE: f32 = 16.0;
/// The mech's leg, hip to sole, art units (`veh/mech/leg`).
const LEG: f32 = 12.5;

/// One posed part.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    /// Atlas region.
    pub name: &'static str,
    /// Where its pivot goes, art units from the base pivot, facing right.
    pub at: Vec2,
    /// Turn, radians (+ clockwise), facing right.
    pub rot: f32,
    /// Scale of its drawn size.
    pub scale: Vec2,
    /// Brightness (far parts sit in shade).
    pub shade: f32,
    /// Opacity (rotor blur).
    pub alpha: f32,
}

impl Part {
    fn at(name: &'static str, at: Vec2) -> Part {
        Part {
            name,
            at,
            rot: 0.0,
            scale: Vec2::ONE,
            shade: 1.0,
            alpha: 1.0,
        }
    }
    fn rot(mut self, r: f32) -> Part {
        self.rot = r;
        self
    }
    fn scale(mut self, s: Vec2) -> Part {
        self.scale = s;
        self
    }
    fn shade(mut self, s: f32) -> Part {
        self.shade = s;
        self
    }
    fn alpha(mut self, a: f32) -> Part {
        self.alpha = a;
        self
    }
}

/// What a vehicle is doing this frame, as the scene reads it from its snapshots.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Drive {
    /// Velocity, px/tick (world).
    pub vel: Vec2,
    /// On the ground.
    pub grounded: bool,
    /// Ridden, with fuel if it burns any: engines and rotors run.
    pub running: bool,
    /// The rider's aim, radians (+up), if ridden.
    pub aim: Option<f32>,
    /// Seconds since the rider last fired, if it has.
    pub since_fired: Option<f32>,
    /// World px per art unit.
    pub k: f32,
}

/// A vehicle's animation state, kept across frames by the scene.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VehAnim {
    /// Art units rolled along the ground (signed): wheels and treads turn with it.
    pub rolled: f32,
    /// Art units walked (the mech's gait).
    pub walked: f32,
    /// Rotor, fan or propeller angle, radians.
    pub spin: f32,
    /// Its speed, rad/s: spins up and runs down.
    pub spin_rate: f32,
    /// Suspension: the hull's drop below rest, world px, and its speed.
    pub bob: f32,
    bob_v: f32,
    /// Lean into acceleration (or a helicopter's nose-down), radians, and its speed.
    pub lean: f32,
    lean_v: f32,
    /// The turret's aim as drawn, radians (+up), easing to the rider's.
    pub aim: f32,
    /// Last frame's velocity.
    last_vel: Vec2,
    /// Last frame's grounded state.
    last_grounded: bool,
    /// Has stepped once.
    started: bool,
}

/// A damped spring step: `x` towards `target` at stiffness `k` (1/s²) and damping `c` (1/s).
fn spring(x: &mut f32, v: &mut f32, target: f32, k: f32, c: f32, dt: f32) {
    let a = k * (target - *x) - c * *v;
    *v += a * dt;
    *x += *v * dt;
}

impl VehAnim {
    /// Advance by `dt` seconds of a vehicle of `kind` doing `d`.
    pub fn step(&mut self, kind: Kind, d: &Drive, dt: f32) {
        let dt = dt.clamp(0.0, 0.1);
        if !self.started {
            self.started = true;
            self.last_vel = d.vel;
            self.last_grounded = d.grounded;
            self.aim = d.aim.unwrap_or(0.0);
        }
        let k = d.k.max(0.01);
        // Ticks per second: the snapshot's velocity is per tick.
        let per_s = 60.0;
        let dx = d.vel.x * per_s * dt / k;
        if d.grounded || matches!(kind, Kind::Hovercraft) {
            self.rolled += dx;
        }
        if d.grounded {
            self.walked += dx.abs();
        }
        // Landing: the suspension takes the hit, by how fast it came down.
        if d.grounded && !self.last_grounded && self.last_vel.y > 0.6 {
            self.bob_v += self.last_vel.y.min(8.0) * 9.0;
        }
        // Bumps while driving: a change of vertical speed on the ground jolts it.
        if d.grounded && self.last_grounded {
            let jolt = (d.vel.y - self.last_vel.y).abs();
            if jolt > 0.25 {
                self.bob_v += jolt.min(3.0) * 6.0;
            }
        }
        spring(&mut self.bob, &mut self.bob_v, 0.0, 260.0, 14.0, dt);
        self.bob = self.bob.clamp(-3.0, 4.0);
        // Lean: ground vehicles squat back as they pull away and pitch forward braking; a
        // helicopter dips its nose into its speed; a submarine pitches with its climb.
        let accel = (d.vel.x - self.last_vel.x) / dt.max(1e-3) / per_s;
        let target = match kind {
            Kind::Helicopter => (d.vel.x * 0.16).clamp(-0.3, 0.3),
            Kind::Submarine => (d.vel.y * 0.25).clamp(-0.3, 0.3) * d.vel.x.signum(),
            _ => (-accel * 0.6).clamp(-0.08, 0.08),
        };
        spring(&mut self.lean, &mut self.lean_v, target, 90.0, 11.0, dt);
        // Rotors and fans spin up when it runs and wind down after.
        let want = if d.running {
            match kind {
                Kind::Helicopter => 46.0,
                Kind::Hovercraft => 30.0,
                Kind::Submarine => 14.0 * (0.3 + d.vel.length().min(2.0) / 2.0),
                Kind::DrillRig => 18.0,
                _ => 0.0,
            }
        } else {
            0.0
        };
        let ease = 1.0 - (-dt * if want > self.spin_rate { 1.6 } else { 0.7 }).exp();
        self.spin_rate += (want - self.spin_rate) * ease;
        self.spin = (self.spin + self.spin_rate * dt).rem_euclid(TAU);
        // The turret swings to the rider's aim at a turret's pace.
        if let Some(a) = d.aim {
            self.aim += (a - self.aim) * (1.0 - (-dt * 14.0).exp());
        }
        self.last_vel = d.vel;
        self.last_grounded = d.grounded;
    }
}

/// The parts of a vehicle of `kind` in `anim`, back to front, facing right, in art units
/// from its base pivot. `d` is what it's doing (for recoil and the rider's aim).
pub fn pose(kind: Kind, anim: &VehAnim, d: &Drive) -> Vec<Part> {
    // The suspension drops the sprung parts (world px → art units); wheels stay put.
    let sag = Vec2::new(0.0, anim.bob / d.k.max(0.01));
    let wheel_rot = anim.rolled / WHEEL_R;
    let recoil = d
        .since_fired
        .map_or(0.0, |s| (-s * 9.0).exp() * f32::from(s < 0.8));
    let wheels = |xs: &[f32], y: f32| -> Vec<Part> {
        xs.iter()
            .map(|&x| Part::at("veh/wheel", Vec2::new(x, y)).rot(wheel_rot))
            .collect()
    };
    let mut p = Vec::new();
    match kind {
        Kind::Tank => {
            p.push(Part::at("veh/tank/tracks", Vec2::ZERO));
            p.extend(wheels(&[-10.0, -5.0, 0.0, 5.0, 10.0], -4.5));
            p.push(Part::at("veh/tank/hull", sag * 0.6));
            // Aim −20°..75°: the barrel never points into its own hull.
            let aim = anim.aim.clamp(-0.35, 1.3);
            let dir = Vec2::new(aim.cos(), -aim.sin());
            let ring = TURRET + sag;
            p.push(Part::at("veh/tank/barrel", ring - dir * recoil * 2.2).rot(-aim));
            p.push(Part::at("veh/tank/turret", ring));
        }
        Kind::DrillRig => {
            p.push(Part::at("veh/drill_rig/tracks", Vec2::ZERO));
            p.extend(wheels(&[-9.0, -4.0, 1.0, 6.0], -4.0));
            p.push(Part::at("veh/drill_rig/cab", sag * 0.6));
            // The bit's spiral steps a frame per half turn: it reads as turning.
            let half = (anim.spin / std::f32::consts::PI) as i32 % 2 == 1;
            let bit = if half {
                "veh/drill_rig/bit1"
            } else {
                "veh/drill_rig/bit"
            };
            p.push(Part::at(bit, Vec2::new(7.0, -10.0) + sag * 0.6));
        }
        Kind::Helicopter => {
            p.push(Part::at("veh/helicopter/body", sag * 0.3));
            // The tail rotor spins in the picture plane.
            p.push(Part::at("veh/helicopter/tail", Vec2::new(18.0, -13.0)).rot(anim.spin * 1.7));
            // The main rotor is seen edge on: two blades foreshortened as they go round, and
            // a faint disc of blur once it's fast.
            let mast = Vec2::new(0.0, -18.5) + sag * 0.3;
            let blur = (anim.spin_rate / 46.0).clamp(0.0, 1.0);
            if blur > 0.2 {
                p.push(
                    Part::at("veh/helicopter/blade", mast)
                        .scale(Vec2::new(1.0, 1.6))
                        .alpha(0.22 * blur),
                );
            }
            for off in [0.0, std::f32::consts::FRAC_PI_2] {
                let c = (anim.spin + off).cos();
                p.push(
                    Part::at("veh/helicopter/blade", mast)
                        .scale(Vec2::new(c.abs().max(0.08), 1.0))
                        .alpha(1.0 - 0.55 * blur),
                );
            }
        }
        Kind::Hovercraft => {
            // The cushion breathes when it runs.
            let breathe = if anim.spin_rate > 1.0 {
                (anim.spin * 0.25).sin() * 0.35
            } else {
                0.0
            };
            p.push(
                Part::at("veh/hovercraft/skirt", Vec2::ZERO)
                    .scale(Vec2::new(1.0, 1.0 + breathe * 0.04)),
            );
            let deck = sag * 0.5 + Vec2::new(0.0, breathe);
            p.push(Part::at("veh/hovercraft/deck", deck));
            p.push(Part::at("veh/hovercraft/fan", Vec2::new(-10.0, -13.0) + deck).rot(anim.spin));
        }
        Kind::Mech => {
            // A planted-foot gait (#589): each leg spends half the stride on the ground,
            // its foot held still while the body walks over it (the leg turns to reach
            // it), then swings forward, lifted, to plant again; the body dips as the
            // stance leg leans. Airborne, both legs tuck forward.
            let walking = (d.vel.x.abs() * 3.0).min(1.0) * f32::from(d.grounded);
            let reach = STRIDE / 4.0 * walking;
            let feet: Vec<(f32, f32)> = (0..2)
                .map(|i| {
                    let u = (anim.walked / STRIDE + 0.5 * i as f32).rem_euclid(1.0);
                    if u < 0.5 {
                        // Stance: from in front to behind, linearly, as the body moves on.
                        (reach * (1.0 - 4.0 * u), 0.0)
                    } else {
                        let s = (u - 0.5) * 2.0;
                        let e = s * s * (3.0 - 2.0 * s);
                        (
                            -reach + 2.0 * reach * e,
                            2.6 * (std::f32::consts::PI * s).sin() * walking,
                        )
                    }
                })
                .collect();
            // The body sits as low as the planted leg's lean lets its hip reach.
            let drop = feet
                .iter()
                .filter(|f| f.1 == 0.0)
                .map(|f| LEG - (LEG * LEG - f.0 * f.0).max(0.0).sqrt())
                .fold(0.0, f32::max);
            let body = sag + Vec2::new(0.0, drop);
            let leg = |hip: Vec2, (dx, lift): (f32, f32), shade: f32| {
                if !d.grounded {
                    return Part::at("veh/mech/leg", hip + body).rot(-0.35).shade(shade);
                }
                // The foot's place below the hip: `dx` along the ground, the sole on it
                // (or lifted); the leg turns to it and shortens when it's drawn up.
                let down = (LEG - lift - drop).max(LEG * 0.5);
                let len = (dx * dx + down * down).sqrt();
                Part::at("veh/mech/leg", hip + body)
                    .rot(-(dx / len).asin())
                    .scale(Vec2::new(1.0, (len / LEG).clamp(0.6, 1.05)))
                    .shade(shade)
            };
            p.push(leg(HIPS[1], feet[1], 0.7));
            p.push(Part::at("veh/mech/body", body));
            p.push(leg(HIPS[0], feet[0], 1.0));
        }
        Kind::Submarine => {
            p.push(Part::at("veh/submarine/hull", sag * 0.2));
            // The propeller is seen from the side: its blades foreshorten as it turns.
            let c = anim.spin.cos();
            p.push(
                Part::at("veh/submarine/prop", Vec2::new(-16.0, -5.0))
                    .scale(Vec2::new(1.0, c.abs().max(0.15))),
            );
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive(vx: f32, grounded: bool) -> Drive {
        Drive {
            vel: Vec2::new(vx, 0.0),
            grounded,
            running: true,
            aim: Some(0.5),
            since_fired: None,
            k: 2.0,
        }
    }

    #[test]
    fn every_kind_is_known_and_poses() {
        for s in [
            "veh/tank",
            "veh/helicopter",
            "veh/hovercraft",
            "veh/mech",
            "veh/submarine",
            "veh/drill_rig",
        ] {
            let k = Kind::of(s).expect(s);
            let parts = pose(k, &VehAnim::default(), &drive(0.0, true));
            assert!(parts.len() >= 2, "{s}");
            assert!(parts.iter().any(|p| p.name == k.needs()), "{s}");
        }
        assert_eq!(Kind::of("veh/unknown"), None);
    }

    #[test]
    fn wheels_roll_with_the_ground_covered() {
        let mut a = VehAnim::default();
        let d = drive(1.0, true);
        for _ in 0..60 {
            a.step(Kind::Tank, &d, 1.0 / 60.0);
        }
        // 60 ticks at 1 px/tick, 2 world px per art unit: 30 art units.
        assert!((a.rolled - 30.0).abs() < 0.5, "{}", a.rolled);
        let w = pose(Kind::Tank, &a, &d)
            .into_iter()
            .find(|p| p.name == "veh/wheel")
            .unwrap();
        assert!((w.rot - 30.0 / WHEEL_R).abs() < 0.3);
    }

    #[test]
    fn a_landing_kicks_the_suspension_and_it_settles() {
        let mut a = VehAnim::default();
        let dt = 1.0 / 60.0;
        let mut d = drive(0.0, false);
        d.vel.y = 4.0;
        a.step(Kind::Tank, &d, dt);
        let d = drive(0.0, true);
        let mut deepest: f32 = 0.0;
        for _ in 0..10 {
            a.step(Kind::Tank, &d, dt);
            deepest = deepest.max(a.bob);
        }
        assert!(deepest > 0.5, "it squats on landing: {deepest}");
        for _ in 0..120 {
            a.step(Kind::Tank, &d, dt);
        }
        assert!(a.bob.abs() < 0.05, "then settles: {}", a.bob);
    }

    #[test]
    fn the_turret_follows_the_aim_and_recoils() {
        let mut a = VehAnim::default();
        let mut d = drive(0.0, true);
        d.aim = Some(0.0);
        a.step(Kind::Tank, &d, 1.0 / 60.0);
        d.aim = Some(0.8);
        for _ in 0..60 {
            a.step(Kind::Tank, &d, 1.0 / 60.0);
        }
        assert!((a.aim - 0.8).abs() < 0.01);
        let barrel = |d: &Drive| {
            pose(Kind::Tank, &a, d)
                .into_iter()
                .find(|p| p.name == "veh/tank/barrel")
                .unwrap()
        };
        let rest = barrel(&d);
        assert!((rest.rot + 0.8).abs() < 0.01, "points up the aim");
        d.since_fired = Some(0.0);
        let kick = barrel(&d);
        assert!((kick.at - rest.at).length() > 1.5, "slides back on firing");
        assert!(kick.at.x < rest.at.x, "back along the barrel");
    }

    #[test]
    fn rotors_spin_up_when_running_and_down_after() {
        let mut a = VehAnim::default();
        let dt = 1.0 / 60.0;
        for _ in 0..240 {
            a.step(Kind::Helicopter, &drive(0.0, false), dt);
        }
        assert!(a.spin_rate > 40.0, "{}", a.spin_rate);
        let mut d = drive(0.0, true);
        d.running = false;
        for _ in 0..600 {
            a.step(Kind::Helicopter, &d, dt);
        }
        assert!(a.spin_rate < 1.0, "{}", a.spin_rate);
    }

    #[test]
    fn a_planted_mech_foot_stays_put_while_the_body_walks_over_it() {
        // #589: during stance the sole's place along the ground doesn't move.
        let mut a = VehAnim::default();
        let d = drive(0.8, true);
        let sole = |a: &VehAnim, x0: f32| {
            let parts = pose(Kind::Mech, a, &d);
            let leg = parts.iter().rfind(|p| p.name == "veh/mech/leg").unwrap();
            // Hip + the leg's length turned by its angle, in ground coordinates.
            let len = LEG * leg.scale.y;
            x0 + leg.at.x - len * leg.rot.sin()
        };
        a.step(Kind::Mech, &d, 1.0 / 60.0);
        // Step to the start of the near leg's stance.
        while (a.walked / STRIDE).rem_euclid(1.0) > 0.02 {
            a.step(Kind::Mech, &d, 1.0 / 60.0);
        }
        let start = a.walked;
        let first = sole(&a, 0.0);
        let mut worst = 0.0f32;
        while (a.walked - start) / STRIDE < 0.45 {
            a.step(Kind::Mech, &d, 1.0 / 60.0);
            // The body has moved on by what it walked.
            worst = worst.max((sole(&a, a.walked - start) - first).abs());
        }
        assert!(worst < 0.35, "the foot slid {worst} units");
    }

    #[test]
    fn the_mech_swings_its_legs_as_it_walks() {
        let mut a = VehAnim::default();
        let d = drive(0.8, true);
        let mut seen = (f32::MAX, f32::MIN);
        for _ in 0..120 {
            a.step(Kind::Mech, &d, 1.0 / 60.0);
            let leg = pose(Kind::Mech, &a, &d)
                .into_iter()
                .rfind(|p| p.name == "veh/mech/leg")
                .unwrap();
            seen = (seen.0.min(leg.rot), seen.1.max(leg.rot));
        }
        assert!(seen.0 < -0.3 && seen.1 > 0.3, "{seen:?}");
    }
}
