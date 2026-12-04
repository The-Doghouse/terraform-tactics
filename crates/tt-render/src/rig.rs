//! The mole rig (#442): the mole is drawn as parts (body, tail, feet, paw, eyes, mouth) whose
//! offsets, turns and squash are worked out continuously every rendered frame from a gait
//! phase, the pose and a few springs. Nothing steps between frames: walking is a smooth cycle
//! driven by distance, poses blend through springs, and a visual spring smooths the sim's
//! whole-pixel steps. Presentation only (§10.3); the 8-bit style keeps the stepped frames.

use glam::Vec2;

/// What the mole is doing, as the scene judges it from the snapshot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PoseKind {
    /// Standing still: breathing and blinking.
    Idle,
    /// Walking (the gait runs on distance).
    Walk,
    /// Just landed.
    Land,
    /// Kicked back by its own shot.
    Recoil,
    /// Aiming, degrees (+up).
    Aim(f32),
    /// Winners hop (#423): the hop's height, px.
    Cheer(f32),
    /// Flinching from a hit.
    Hurt,
    /// On a rope.
    Rope,
    /// Jetpack lit.
    Jetpack,
    /// Under a parachute.
    Parachute,
    /// Crouching before a jump (#477), 0..1 through the windup.
    Crouch(f32),
    /// Thrown by a blast (#487): flailing as it tumbles (the scene spins it).
    Tumble,
    /// Jumping (rising) or falling.
    Air {
        /// Moving up.
        rising: bool,
    },
    /// Dying, 0..1 through it.
    Die(f32),
    /// Drowning, 0..1 through it.
    Drown(f32),
}

impl PoseKind {
    fn airborne(self) -> bool {
        matches!(
            self,
            PoseKind::Air { .. }
                | PoseKind::Tumble
                | PoseKind::Parachute
                | PoseKind::Rope
                | PoseKind::Jetpack
        )
    }
}

/// A damped spring on one value, stepped in closed-form-stable small steps.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spring {
    /// Current value.
    pub x: f32,
    /// Its velocity, per second.
    pub v: f32,
}

impl Spring {
    /// Move towards `target` with angular frequency `w` (rad/s) and damping ratio `zeta`.
    pub fn step(&mut self, target: f32, w: f32, zeta: f32, dt: f32) {
        // Semi-implicit Euler in sub-steps of at most 4 ms: stable for these stiffnesses.
        let n = (dt / 0.004).ceil().clamp(1.0, 64.0);
        let h = dt / n;
        for _ in 0..n as usize {
            let a = -w * w * (self.x - target) - 2.0 * zeta * w * self.v;
            self.v += a * h;
            self.x += self.v * h;
        }
    }
}

/// One mole's animation state, kept between frames.
#[derive(Clone, Debug, Default)]
pub struct RigState {
    lean: Spring,
    squash: Spring,
    /// The drawn feet height, following the sim's (#442): whole-pixel steps glide.
    feet_y: Option<Spring>,
    /// How much it is walking, 0..1 (blends the gait into idle).
    gait: f32,
    last: Option<PoseKind>,
}

impl RigState {
    /// The feet's drawn height for the sim's `y`: eased while it stands, exact otherwise.
    pub fn smooth_feet(&mut self, y: f32, standing: bool, dt: f32) -> f32 {
        match (&mut self.feet_y, standing) {
            (Some(s), true) if (s.x - y).abs() < 14.0 => {
                s.step(y, 32.0, 1.0, dt);
                s.x
            }
            _ => {
                self.feet_y = standing.then_some(Spring { x: y, v: 0.0 });
                y
            }
        }
    }
}

/// Eyes, by expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Eyes {
    /// Open, looking ahead.
    Open,
    /// Shut for a blink.
    Blink,
    /// Screwed shut: hurt, recoil.
    Squint,
    /// Crosses: dying.
    Cross,
}

/// A drawn part: atlas region, where its pivot goes relative to the feet (facing right, y
/// down, world px), its turn (radians, clockwise on screen) and its scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    /// Region name.
    pub name: &'static str,
    /// Pivot position relative to the feet.
    pub at: Vec2,
    /// Turn, radians.
    pub rot: f32,
    /// Scale of the region's size.
    pub scale: Vec2,
    /// Brightness multiplier (the far foot sits in shade).
    pub shade: f32,
}

/// The body's pivot (its bottom) relative to the feet.
const BODY: Vec2 = Vec2::new(-1.0, 0.5);
/// The head's centre relative to the body's pivot, at rest.
const HEAD: Vec2 = Vec2::new(0.0, -17.5);
/// The paw's palm relative to the body's pivot, at rest.
const PAW: Vec2 = Vec2::new(5.8, -8.0);
/// The tail's root relative to the feet.
const TAIL: Vec2 = Vec2::new(-6.0, -4.5);
/// Feet centres relative to the feet origin: near and far.
const FOOT: Vec2 = Vec2::new(1.5, -1.0);
/// World px walked per full gait cycle (two steps).
pub const STRIDE: f32 = 20.0;

/// Inputs for one frame.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    /// The pose.
    pub kind: PoseKind,
    /// Distance walked so far, px (the gait's phase).
    pub walked: f32,
    /// Seconds since the last frame.
    pub dt: f32,
    /// Scene clock, s.
    pub time: f32,
    /// A per-mole offset so moles breathe and blink out of step.
    pub index: u32,
}

/// Step the springs for this frame and lay out the parts, back to front.
pub fn pose(st: &mut RigState, f: Frame) -> Vec<Part> {
    let Frame {
        kind,
        walked,
        dt,
        time,
        index,
    } = f;
    let prev = st.last.replace(kind);
    let changed = prev.is_some_and(|p| std::mem::discriminant(&p) != std::mem::discriminant(&kind));
    // Transitions kick the springs: a landing squashes, a jump stretches, a hit jolts, a
    // shot rocks it back.
    if changed {
        match kind {
            PoseKind::Land => st.squash.v -= 3.5,
            PoseKind::Air { rising: true } if !prev.is_some_and(PoseKind::airborne) => {
                // Out of a crouch it springs harder.
                let sprung = matches!(prev, Some(PoseKind::Crouch(_)));
                st.squash.v += if sprung { 4.5 } else { 2.5 }
            }
            PoseKind::Hurt => {
                st.squash.v -= 2.0;
                st.lean.v -= 5.0;
            }
            PoseKind::Recoil => st.lean.v -= 7.0,
            _ => {}
        }
    }
    let walking = kind == PoseKind::Walk;
    st.gait += ((walking as u8 as f32) - st.gait) * (dt * 10.0).min(1.0);
    let g = st.gait;
    let phase = walked / STRIDE * std::f32::consts::TAU;

    // Targets per pose: lean (radians, + forward), stretch (y scale − 1), tail swing,
    // whether the feet dangle, eyes and mouth.
    let mut lean = 0.0;
    let mut stretch = 0.0;
    let mut tail = 0.0;
    let mut dangle = 0.0;
    let mut mouth = false;
    let mut eyes = Eyes::Open;
    let mut sink = 0.0;
    let mut paw_aim = None;
    match kind {
        PoseKind::Idle | PoseKind::Walk | PoseKind::Land => {}
        PoseKind::Crouch(t) => {
            // Gathering itself: it squats lower and leans in as the leap nears, tail
            // cocked, then the jump's stretch kick releases it.
            let k = (t * 1.6).min(1.0);
            stretch = -0.24 * k;
            lean = 0.18 * k;
            tail = -0.35 * k;
            sink = 1.0 * k;
        }
        PoseKind::Recoil => eyes = Eyes::Squint,
        PoseKind::Aim(a) => {
            let k = (a / 90.0).clamp(-1.0, 1.0);
            lean = -0.3 * k;
            stretch = 0.04 * k.max(0.0);
            tail = -0.25 * k;
            paw_aim = Some(a.to_radians());
        }
        PoseKind::Cheer(hop) => {
            stretch = if hop > 0.5 { 0.1 } else { -0.06 };
            tail = -0.4 * (time * 9.0).sin();
            paw_aim = Some(1.2);
        }
        PoseKind::Hurt => {
            lean = -0.25;
            eyes = Eyes::Squint;
            mouth = true;
        }
        PoseKind::Rope => {
            stretch = 0.12;
            tail = -0.5;
            dangle = 1.0;
            paw_aim = Some(1.4);
        }
        PoseKind::Jetpack => {
            lean = 0.35;
            tail = -0.6;
            dangle = 0.6;
        }
        PoseKind::Parachute => {
            stretch = 0.06;
            lean = -0.05;
            dangle = 1.0;
            paw_aim = Some(1.3);
        }
        PoseKind::Tumble => {
            eyes = Eyes::Squint;
            mouth = true;
            dangle = 1.0;
            stretch = 0.08 * (time * 17.0).sin();
            tail = 0.6 * (time * 23.0).sin();
        }
        PoseKind::Air { rising } => {
            if rising {
                stretch = 0.12;
                tail = -0.45;
                lean = 0.15;
            } else {
                lean = -0.12;
                tail = 0.35;
                dangle = 1.0;
            }
        }
        PoseKind::Die(t) => {
            eyes = Eyes::Cross;
            mouth = t < 0.3;
            lean = 0.2 * (t * 18.0).sin() * (1.0 - t);
            stretch = -0.35 * t;
            sink = 3.0 * t;
        }
        PoseKind::Drown(t) => {
            mouth = true;
            eyes = if (t * 8.0) as i32 % 2 == 0 {
                Eyes::Squint
            } else {
                Eyes::Open
            };
            lean = 0.35 * (t * 25.0).sin();
            stretch = 0.1;
            paw_aim = Some(1.5);
        }
    }
    // The gait: the body leans into the walk, bobs twice a cycle, the tail swings.
    lean += g * (0.1 + 0.03 * (2.0 * phase).sin());
    tail += g * 0.3 * phase.sin();
    // Breathing while it stands about.
    let breath = (1.0 - g) * 0.025 * (0.5 - 0.5 * (time * 1.55 + index as f32 * 1.7).cos());
    st.lean.step(lean, 16.0, 0.9, dt);
    st.squash.step(stretch, 22.0, 0.35, dt);

    let sy = 1.0 + st.squash.x + breath;
    let sx = 1.0 - 0.5 * (st.squash.x + breath);
    let bob = g * 0.8 * (0.5 - 0.5 * (2.0 * phase).cos());
    let body_at = BODY + Vec2::new(0.0, sink - bob);
    let rot = st.lean.x;
    // A point on the body (relative to its pivot, at rest) after squash and lean.
    let on_body = |p: Vec2| body_at + Vec2::from_angle(rot).rotate(Vec2::new(p.x * sx, p.y * sy));

    // Blinks now and then, out of step between moles.
    let period = 3.1 + (index % 5) as f32 * 0.45;
    if eyes == Eyes::Open && (time + index as f32 * 1.7).rem_euclid(period) < 0.13 {
        eyes = Eyes::Blink;
    }

    // Feet: each steps on an arc, half a cycle apart; dangling feet hang below.
    let foot = |off: f32| {
        let p = phase + off;
        let reach = g * 2.6 * p.sin();
        let lift = g * 1.6 * p.cos().max(0.0);
        FOOT + Vec2::new(
            reach - 4.5 * (off != 0.0) as u8 as f32,
            -lift + dangle * 1.5 + sink,
        )
    };
    let paw = match paw_aim {
        // Reaching along the aim (or up, for tools), from the shoulder.
        Some(a) => {
            let shoulder = Vec2::new(3.0, -10.0);
            on_body(shoulder) + Vec2::new(a.cos(), -a.sin()) * 4.0
        }
        None => on_body(PAW + Vec2::new(g * 1.2 * phase.sin(), 0.0)),
    };
    let head = on_body(HEAD);
    let eyes_name = match eyes {
        Eyes::Open => "mole/eyes/open",
        Eyes::Blink => "mole/eyes/blink",
        Eyes::Squint => "mole/eyes/squint",
        Eyes::Cross => "mole/eyes/cross",
    };
    let one = Vec2::ONE;
    let mut parts = vec![
        Part {
            name: "mole/tail",
            at: TAIL + Vec2::new(0.0, sink - bob * 0.5),
            rot: tail,
            scale: one,
            shade: 1.0,
        },
        Part {
            name: "mole/foot",
            at: foot(std::f32::consts::PI),
            rot: 0.0,
            scale: one,
            shade: 0.7,
        },
        Part {
            name: "mole/body",
            at: body_at,
            rot,
            scale: Vec2::new(sx, sy),
            shade: 1.0,
        },
        Part {
            name: eyes_name,
            at: head,
            rot,
            scale: one,
            shade: 1.0,
        },
    ];
    if mouth {
        parts.push(Part {
            name: "mole/mouth",
            at: head,
            rot,
            scale: one,
            shade: 1.0,
        });
    }
    parts.push(Part {
        name: "mole/foot",
        at: foot(0.0),
        rot: 0.0,
        scale: one,
        shade: 1.0,
    });
    parts.push(Part {
        name: "mole/paw",
        at: paw,
        rot: paw_aim.map_or(rot, |a| -a),
        scale: one,
        shade: 1.0,
    });
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(kind: PoseKind, walked: f32, time: f32) -> Frame {
        Frame {
            kind,
            walked,
            dt: 1.0 / 60.0,
            time,
            index: 0,
        }
    }

    #[test]
    fn walking_moves_the_feet_smoothly_and_never_jumps() {
        let mut st = RigState::default();
        let mut last: Option<Vec<Part>> = None;
        for i in 0..240 {
            let p = pose(
                &mut st,
                frame(PoseKind::Walk, i as f32 * 0.5, i as f32 / 60.0),
            );
            if let Some(l) = &last {
                for (a, b) in l.iter().zip(&p) {
                    // Eyes change for blinks; the parts stay in order.
                    let eyes = |n: &str| n.starts_with("mole/eyes/");
                    assert!(a.name == b.name || (eyes(a.name) && eyes(b.name)));
                    let d = (a.at - b.at).length();
                    assert!(d < 0.6, "{} moved {d} px in a frame", a.name);
                    assert!((a.rot - b.rot).abs() < 0.08, "{} turned", a.name);
                }
            }
            last = Some(p);
        }
        // The near foot swings both ways over a stride.
        let xs: Vec<f32> = (0..40)
            .map(|i| {
                let mut st = RigState {
                    gait: 1.0,
                    ..Default::default()
                };
                pose(&mut st, frame(PoseKind::Walk, i as f32 * 0.5, 0.0))
                    .iter()
                    .rfind(|p| p.name == "mole/foot")
                    .map(|p| p.at.x)
                    .unwrap_or_default()
            })
            .collect();
        let (lo, hi) = xs
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)));
        assert!(hi - lo > 4.0, "{lo}..{hi}");
    }

    #[test]
    fn a_landing_squashes_then_settles() {
        let mut st = RigState::default();
        for i in 0..10 {
            pose(
                &mut st,
                frame(PoseKind::Air { rising: false }, 0.0, i as f32 / 60.0),
            );
        }
        let mut min = 1.0f32;
        for i in 0..90 {
            let kind = if i < 8 {
                PoseKind::Land
            } else {
                PoseKind::Idle
            };
            let p = pose(&mut st, frame(kind, 0.0, 1.0 + i as f32 / 60.0));
            let body = p.iter().find(|p| p.name == "mole/body").expect("body");
            min = min.min(body.scale.y);
        }
        assert!(min < 0.95, "squashed to {min}");
        assert!(st.squash.x.abs() < 0.02, "settled at {}", st.squash.x);
    }

    #[test]
    fn step_ups_glide_and_teleports_snap() {
        let mut st = RigState::default();
        assert_eq!(st.smooth_feet(100.0, true, 0.016), 100.0);
        let y = st.smooth_feet(93.0, true, 0.016);
        assert!(y > 93.5 && y < 100.0, "{y}");
        for _ in 0..30 {
            st.smooth_feet(93.0, true, 0.016);
        }
        assert!((st.smooth_feet(93.0, true, 0.016) - 93.0).abs() < 0.2);
        assert_eq!(st.smooth_feet(40.0, true, 0.016), 40.0, "a big jump snaps");
        assert_eq!(st.smooth_feet(45.0, false, 0.016), 45.0, "exact in the air");
    }

    #[test]
    fn every_pose_names_parts_the_atlas_draws() {
        let names = [
            "mole/tail",
            "mole/foot",
            "mole/body",
            "mole/paw",
            "mole/mouth",
            "mole/eyes/open",
            "mole/eyes/blink",
            "mole/eyes/squint",
            "mole/eyes/cross",
        ];
        for kind in [
            PoseKind::Idle,
            PoseKind::Walk,
            PoseKind::Land,
            PoseKind::Recoil,
            PoseKind::Aim(45.0),
            PoseKind::Cheer(3.0),
            PoseKind::Hurt,
            PoseKind::Rope,
            PoseKind::Jetpack,
            PoseKind::Parachute,
            PoseKind::Air { rising: true },
            PoseKind::Die(0.5),
            PoseKind::Drown(0.5),
        ] {
            let mut st = RigState::default();
            for p in pose(&mut st, frame(kind, 3.0, 1.0)) {
                assert!(names.contains(&p.name), "{}", p.name);
                assert!(p.at.is_finite() && p.rot.is_finite());
            }
        }
    }
}
