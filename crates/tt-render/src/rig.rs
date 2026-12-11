//! The mole rig (#442): the mole is drawn as parts (body, tail, feet, paw, eyes, mouth) whose
//! offsets, turns and squash are worked out continuously every rendered frame from a gait
//! phase, the pose and a few springs. Nothing steps between frames: walking is a smooth cycle
//! driven by distance, poses blend through springs, and a visual spring smooths the sim's
//! whole-pixel steps. Presentation only (§10.3); the 8-bit style keeps the stepped frames.
//!
//! Moles act (#516): each weapon is held and used its own way ([`Hold`]), the eyes follow
//! what's happening ([`Frame::look`]), moles cower from danger ([`PoseKind::Cower`]), and a
//! hurt mole wears a bandage, stoops and, near death, trembles ([`Frame::hp`]).

use glam::Vec2;
use std::f32::consts::{FRAC_PI_2, PI};

/// How a mole holds and uses the selected weapon (#516), judged from its content.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hold {
    /// Held level along the aim, kicking with each round: guns, beams, the flamethrower.
    #[default]
    Gun,
    /// On the shoulder, rocking back on firing: bazooka, mortar, homing missile.
    Shoulder,
    /// Wound back while charging, then thrown: grenades, flasks, sticky bombs.
    Throw,
    /// Raised behind, then swung through with a smear: bat, uppercut, flame fist.
    Swing,
    /// Knelt down and set on the ground: dynamite, mines, the mole bomb.
    Plant,
    /// A radio at its ear: air strikes, call-ins, supers.
    Radio,
    /// Carried over its head: girders and bridges.
    Carry,
    /// The paw thrust along the aim: ropes, teleports, utilities.
    Point,
    /// Puffing itself up, trembling: self-destruct.
    Brace,
}

impl Hold {
    /// Seconds its action lasts after it fires.
    pub fn act_s(self) -> f32 {
        match self {
            Hold::Gun => 0.14,
            Hold::Shoulder | Hold::Throw => 0.35,
            Hold::Swing => 0.32,
            Hold::Plant => 0.6,
            Hold::Radio => 0.9,
            Hold::Carry => 0.45,
            Hold::Point => 0.4,
            Hold::Brace => 0.5,
        }
    }
}

/// Something a mole does on its own (#516): a reaction to a shot, an idle, or an emote.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reaction {
    /// Idle: looking about.
    LookAround,
    /// Idle: scratching its head.
    Scratch,
    /// Idle: a big yawn and a stretch.
    Yawn,
    /// Idle: digging a little.
    Dig,
    /// The turn's mole, idle with the clock running down: a look at its watch.
    Watch,
    /// A teammate hurt an enemy: paws up.
    Cheer,
    /// Its team hurt itself: a paw over its eyes.
    Facepalm,
    /// It just killed an enemy: a fist pump.
    Celebrate,
    /// An emote: a wave.
    Wave,
    /// An emote: laughing.
    Laugh,
    /// An emote: pointing ahead.
    Point,
    /// An emote: a little dance.
    Dance,
}

impl Reaction {
    /// The emotes players can send, in the order G cycles them.
    pub const EMOTES: [Reaction; 4] = [
        Reaction::Wave,
        Reaction::Laugh,
        Reaction::Point,
        Reaction::Dance,
    ];

    /// Seconds it lasts.
    pub fn seconds(self) -> f32 {
        match self {
            Reaction::LookAround => 2.2,
            Reaction::Scratch => 1.4,
            Reaction::Yawn => 1.8,
            Reaction::Dig => 1.6,
            Reaction::Watch => 1.2,
            Reaction::Cheer => 1.4,
            Reaction::Facepalm | Reaction::Celebrate | Reaction::Laugh => 1.6,
            Reaction::Wave => 1.5,
            Reaction::Point => 1.3,
            Reaction::Dance => 2.4,
        }
    }

    /// An idle: it gives way to anything else.
    pub fn idle(self) -> bool {
        self <= Reaction::Watch
    }

    /// It hops while it does it, px.
    pub fn hop(self, t: f32) -> f32 {
        match self {
            Reaction::Cheer => 3.0 * (t * PI * 4.0).sin().abs() * (1.0 - t),
            Reaction::Celebrate => 2.0 * (t * PI * 3.0).sin().abs() * (1.0 - t),
            Reaction::Dance => 1.5 * (t * PI * 8.0).sin().abs(),
            _ => 0.0,
        }
    }

    /// An emote's name, as sent over chat (`/emote <name>`).
    pub fn name(self) -> &'static str {
        match self {
            Reaction::Wave => "wave",
            Reaction::Laugh => "laugh",
            Reaction::Point => "point",
            Reaction::Dance => "dance",
            _ => "",
        }
    }

    /// The emote with `name`.
    pub fn emote(name: &str) -> Option<Reaction> {
        Reaction::EMOTES.into_iter().find(|e| e.name() == name)
    }
}

/// Where the weapon in the paw goes (#516), relative to the feet (facing right, y down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grip {
    /// Where the weapon is held from.
    pub at: Vec2,
    /// Which way it points, radians (+ up, facing right).
    pub angle: f32,
    /// How far its centre sits beyond `at` along `angle`, as a fraction of its length.
    pub reach: f32,
    /// A swing's smear: how far back (radians) the blur trails the weapon.
    pub smear: f32,
    /// Draw this region instead of the weapon (the radio).
    pub sprite: Option<&'static str>,
}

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
    /// Aiming (or charging) the selected weapon (#516).
    Aim {
        /// Degrees (+up).
        deg: f32,
        /// How it is held.
        hold: Hold,
        /// Charge, 0..1.
        charge: f32,
    },
    /// Using a weapon just fired (#516), `t` 0..1 through [`Hold::act_s`].
    Act {
        /// Degrees (+up) it was aimed at.
        deg: f32,
        /// How it is held.
        hold: Hold,
        /// Progress, 0..1.
        t: f32,
    },
    /// Reacting, idling or emoting (#516), `t` 0..1 through [`Reaction::seconds`].
    React {
        /// What.
        what: Reaction,
        /// Progress, 0..1.
        t: f32,
    },
    /// Cowering from a lit charge, a mine about to go or a shot about to land (#516).
    Cower {
        /// +1 when the danger is behind it (it leans forward, away), −1 when in front.
        away: f32,
    },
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
    /// Where the weapon in its paw goes this frame (#516), if it holds one.
    pub grip: Option<Grip>,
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
    /// Which way it looks (#516), facing right, y down: the shot in flight, else the mole
    /// whose turn it is. `None` looks ahead.
    pub look: Option<Vec2>,
    /// Hit points (#516): under [`HURT_HP`] it wears a bandage and stoops, under
    /// [`WEAK_HP`] it trembles.
    pub hp: f32,
    /// Its health ran out and it waits for the Reckoning (#567): x-eyed, shaking hard.
    pub doomed: bool,
}

/// Under this many hit points a mole wears a bandage and stoops when idle (#516).
pub const HURT_HP: f32 = 30.0;
/// Under this many it trembles (#516).
pub const WEAK_HP: f32 = 10.0;
/// The shoulder, relative to the body's pivot at rest.
const SHOULDER: Vec2 = Vec2::new(3.0, -10.0);
/// Shoulder to palm, px.
const ARM: f32 = 4.0;
/// Where a shouldered launcher rests: high on the chest, clear of the snout.
const SHOULDERED: Vec2 = Vec2::new(0.5, -11.0);
/// A radio is held to the side of the head, the paw under it.
const RADIO: Vec2 = Vec2::new(-5.0, -18.5);
const RADIO_PAW: Vec2 = Vec2::new(-4.0, -15.0);
/// A throw reaches from higher up and further (#516), so the wind-up clears the head.
const THROW_SHOULDER: Vec2 = Vec2::new(1.0, -12.0);
const THROW_ARM: f32 = 6.5;

/// A unit vector at `a` radians (+ up), y down.
fn dir(a: f32) -> Vec2 {
    Vec2::new(a.cos(), -a.sin())
}

/// Smoothstep on `0..1`.
fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Step the springs for this frame and lay out the parts, back to front.
pub fn pose(st: &mut RigState, f: Frame) -> Vec<Part> {
    let Frame {
        kind,
        walked,
        dt,
        time,
        index,
        look,
        hp,
        doomed,
    } = f;
    // Some reactions direct the gaze themselves.
    let look = match kind {
        PoseKind::React {
            what: Reaction::LookAround,
            t,
        } => Some(Vec2::new(
            (t * PI * 2.0).cos(),
            -0.25 + 0.25 * (t * PI * 4.0).sin(),
        )),
        PoseKind::React {
            what: Reaction::Watch | Reaction::Dig,
            ..
        } => Some(Vec2::new(0.7, 0.7)),
        _ => look,
    };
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
            PoseKind::Act { hold, .. } => match hold {
                Hold::Shoulder => st.lean.v -= 8.0,
                Hold::Gun => st.lean.v -= 3.0,
                Hold::Throw | Hold::Swing => st.lean.v += 5.0,
                Hold::Plant => st.squash.v -= 2.5,
                Hold::Brace => st.squash.v += 3.0,
                Hold::Radio | Hold::Carry | Hold::Point => {}
            },
            PoseKind::Cower { .. } => st.squash.v -= 2.0,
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
    // The arm's angle from the shoulder (radians, + up), or where the paw goes instead
    // (relative to the body's pivot at rest) and its turn.
    let mut paw_aim = None;
    let mut paw_at: Option<(Vec2, f32)> = None;
    // The weapon in its paw: its angle, reach, smear and any sprite in its place; `at` is
    // the paw unless `grip_at` says otherwise (relative to the body's pivot at rest).
    let mut grip: Option<(f32, f32, f32, Option<&'static str>)> = None;
    let mut grip_at: Option<Vec2> = None;
    // A shove of the arm along its own line, px (recoil pulls it back, a thrust pushes).
    let mut shove = 0.0;
    let mut tremble: f32 = 0.0;
    match kind {
        PoseKind::Idle if hp < HURT_HP => {
            // Tired: it stoops a little and breathes slower (below).
            lean = 0.06;
            stretch = -0.03;
        }
        PoseKind::Idle | PoseKind::Walk | PoseKind::Land => {}
        PoseKind::React { what, t } => {
            let wobble = |f: f32| (t * f).sin();
            match what {
                Reaction::LookAround => {
                    lean = 0.06 * wobble(PI * 2.0);
                }
                Reaction::Scratch => {
                    paw_at = Some((HEAD + Vec2::new(-1.0 + 0.8 * wobble(70.0), -6.5), -2.4));
                    eyes = Eyes::Squint;
                    lean = 0.05;
                }
                Reaction::Yawn => {
                    let s = (PI * t).sin();
                    stretch = 0.12 * s;
                    lean = -0.12 * s;
                    mouth = s > 0.3;
                    eyes = if s > 0.3 { Eyes::Blink } else { Eyes::Open };
                    paw_aim = Some(1.2 + 0.3 * s);
                }
                Reaction::Dig => {
                    lean = 0.35;
                    stretch = -0.06;
                    sink = 0.6;
                    paw_aim = Some(-1.1 + 0.45 * wobble(28.0));
                }
                Reaction::Watch => {
                    paw_at = Some((HEAD + Vec2::new(5.5, 4.0), -0.6));
                    lean = 0.05;
                    tail = 0.2 * wobble(12.0);
                }
                Reaction::Cheer => {
                    paw_at = Some((HEAD + Vec2::new(3.5, -7.5 - 1.2 * wobble(22.0)), -1.5));
                    stretch = 0.06;
                    mouth = true;
                    tail = -0.4 * wobble(18.0);
                }
                Reaction::Celebrate => {
                    // Three fist pumps.
                    let pump = (t * PI * 6.0).sin().max(0.0);
                    paw_aim = Some(0.4 + 1.1 * pump);
                    eyes = Eyes::Squint;
                    mouth = true;
                    stretch = 0.05 + 0.06 * pump;
                    tail = -0.5 * wobble(20.0);
                }
                Reaction::Facepalm => {
                    let s = ease(t / 0.2);
                    paw_at = Some((HEAD + Vec2::new(4.0, 0.5), -2.0));
                    lean = 0.18 * s + 0.05 * wobble(16.0) * s;
                    stretch = -0.05 * s;
                    eyes = Eyes::Blink;
                    tail = 0.4;
                }
                Reaction::Wave => {
                    let sway = wobble(16.0);
                    paw_at = Some((HEAD + Vec2::new(4.5 + 1.6 * sway, -7.5), -1.6 - 0.35 * sway));
                    mouth = wobble(9.0) > 0.0;
                    lean = -0.05;
                }
                Reaction::Laugh => {
                    lean = -0.15 + 0.05 * wobble(30.0);
                    stretch = 0.05 * wobble(28.0);
                    eyes = Eyes::Squint;
                    mouth = true;
                    paw_at = Some((PAW + Vec2::new(-1.0, -1.5), -0.3));
                }
                Reaction::Point => {
                    paw_aim = Some(0.15);
                    shove = 1.5 * (t * PI * 3.0).sin().abs();
                    mouth = wobble(14.0) > 0.0;
                    lean = 0.08;
                }
                Reaction::Dance => {
                    lean = 0.25 * wobble(PI * 8.0);
                    tail = 0.6 * wobble(PI * 8.0);
                    paw_aim = Some(if wobble(PI * 8.0) > 0.0 { 1.5 } else { -0.3 });
                    mouth = true;
                    eyes = Eyes::Squint;
                }
            }
        }
        PoseKind::Cower { away } => {
            // Ducking, paw over its head, leaning away, eyes screwed shut.
            stretch = -0.18;
            lean = 0.22 * away;
            sink = 0.8;
            tail = 0.5;
            eyes = Eyes::Squint;
            mouth = true;
            paw_at = Some((HEAD + Vec2::new(1.0, -6.0), -2.6));
            tremble = 0.3;
        }
        PoseKind::Aim { deg, hold, charge } => {
            let a = deg.to_radians();
            let k = (deg / 90.0).clamp(-1.0, 1.0);
            lean = -0.3 * k;
            stretch = 0.04 * k.max(0.0);
            tail = -0.25 * k;
            match hold {
                Hold::Gun => {
                    paw_aim = Some(a);
                    grip = Some((a, 0.3, 0.0, None));
                }
                Hold::Shoulder => {
                    // The tube rests on the shoulder; the paw steadies it from below.
                    paw_aim = Some(a - 0.35);
                    grip_at = Some(SHOULDERED);
                    grip = Some((a, 0.2, 0.0, None));
                }
                Hold::Throw => {
                    // The arm winds back over its head as the charge builds.
                    let arm = a + charge * 2.3;
                    lean -= 0.15 * charge;
                    tail -= 0.2 * charge;
                    paw_at = Some((THROW_SHOULDER + dir(arm) * THROW_ARM, -arm));
                    grip = Some((arm, 0.35, 0.0, None));
                }
                Hold::Swing => {
                    let arm = a + 1.9;
                    paw_aim = Some(arm);
                    grip = Some((arm + 0.3, 0.45, 0.0, None));
                }
                Hold::Plant => {
                    paw_aim = Some(-0.9);
                    grip = Some((0.0, 0.0, 0.0, None));
                    stretch -= 0.04;
                }
                Hold::Radio => {
                    paw_at = Some((RADIO_PAW, -FRAC_PI_2));
                    grip_at = Some(RADIO);
                    grip = Some((FRAC_PI_2, 0.0, 0.0, Some("mole/radio")));
                    lean = 0.0;
                }
                Hold::Carry => {
                    paw_at = Some((HEAD + Vec2::new(1.5, -7.0), -FRAC_PI_2));
                    grip_at = Some(HEAD + Vec2::new(0.0, -8.5));
                    grip = Some((0.0, 0.0, 0.0, None));
                    stretch = -0.05;
                    lean = 0.0;
                }
                Hold::Point => paw_aim = Some(a),
                Hold::Brace => {
                    stretch = 0.08;
                    eyes = Eyes::Squint;
                    paw_aim = Some(1.3);
                    tremble = 0.25;
                }
            }
        }
        PoseKind::Act { deg, hold, t } => {
            let a = deg.to_radians();
            let k = (deg / 90.0).clamp(-1.0, 1.0);
            lean = -0.3 * k;
            tail = -0.25 * k;
            match hold {
                Hold::Gun => {
                    let kick = (1.0 - t) * (1.0 - t);
                    lean -= 0.12 * kick;
                    paw_aim = Some(a + 0.25 * kick);
                    shove = -1.2 * kick;
                    grip = Some((a + 0.25 * kick, 0.3, 0.0, None));
                    eyes = Eyes::Squint;
                }
                Hold::Shoulder => {
                    let kick = (1.0 - t) * (1.0 - t);
                    lean -= 0.3 * kick;
                    paw_aim = Some(a - 0.35);
                    shove = -2.0 * kick;
                    grip_at = Some(SHOULDERED - Vec2::new(2.0 * kick, 0.0));
                    grip = Some((a + 0.2 * kick, 0.2, 0.0, None));
                    eyes = Eyes::Squint;
                }
                Hold::Throw => {
                    // A fast overarm release, then the follow-through settling back.
                    let arm = if t < 0.35 {
                        a + 2.3 - 3.2 * ease(t / 0.35)
                    } else {
                        a - 0.9 + 0.6 * ease((t - 0.35) / 0.65)
                    };
                    lean += 0.22 * (PI * t).sin();
                    paw_at = Some((THROW_SHOULDER + dir(arm) * THROW_ARM, -arm));
                    mouth = t < 0.4;
                }
                Hold::Swing => {
                    let s = 1.0 - (1.0 - (t / 0.4).min(1.0)).powi(3);
                    let arm = a + 1.9 - 3.1 * s;
                    lean += 0.25 * (PI * t).sin();
                    paw_aim = Some(arm);
                    grip = Some((arm + 0.3, 0.45, 1.4 * (1.0 - t / 0.55).max(0.0), None));
                    mouth = t < 0.5;
                }
                Hold::Plant => {
                    let s = (PI * t).sin();
                    stretch = -0.28 * s;
                    lean = 0.4 * s;
                    sink = 1.5 * s;
                    paw_aim = Some(-0.9 - 0.6 * s);
                }
                Hold::Radio => {
                    if t < 0.7 {
                        paw_at = Some((RADIO_PAW, -FRAC_PI_2));
                        grip_at = Some(RADIO);
                        grip = Some((FRAC_PI_2, 0.0, 0.0, Some("mole/radio")));
                        lean = 0.08 * (t * PI * 6.0).sin();
                        mouth = (t * 14.0) as i32 % 2 == 0;
                    } else {
                        // Over and out: it points where it called it in.
                        paw_aim = Some(0.5);
                        shove = 1.5 * ((t - 0.7) / 0.3 * PI).sin();
                    }
                }
                Hold::Carry => {
                    paw_aim = Some(1.45 * (1.0 - ease(t)));
                }
                Hold::Point => {
                    paw_aim = Some(a);
                    shove = 1.8 * (PI * t).sin();
                }
                Hold::Brace => {
                    stretch = 0.15;
                    eyes = Eyes::Squint;
                    mouth = true;
                    paw_aim = Some(1.3);
                    tremble = 0.6;
                }
            }
        }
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
    // Breathing while it stands about: slower and deeper when hurt.
    let rate = if hp < HURT_HP { 1.0 } else { 1.55 };
    let depth = if hp < HURT_HP { 0.035 } else { 0.025 };
    let breath = (1.0 - g) * depth * (0.5 - 0.5 * (time * rate + index as f32 * 1.7).cos());
    // A glance up leans it back a touch, down forward.
    if let (Some(d), PoseKind::Idle) = (look, kind) {
        lean += 0.05 * d.y.clamp(-1.0, 1.0);
    }
    let alive = !matches!(kind, PoseKind::Die(_) | PoseKind::Drown(_));
    if alive && hp < WEAK_HP {
        tremble = tremble.max(0.25);
    }
    if alive && doomed {
        eyes = Eyes::Cross;
        tremble = tremble.max(0.55);
    }
    st.lean.step(lean, 16.0, 0.9, dt);
    st.squash.step(stretch, 22.0, 0.35, dt);

    let sy = 1.0 + st.squash.x + breath;
    let sx = 1.0 - 0.5 * (st.squash.x + breath);
    let bob = g * 0.8 * (0.5 - 0.5 * (2.0 * phase).cos());
    let shiver = tremble * (time * 53.0 + index as f32 * 2.3).sin();
    let body_at = BODY + Vec2::new(shiver, sink - bob);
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
    let (paw, paw_rot) = match (paw_at, paw_aim) {
        (Some((p, r)), _) => (on_body(p), r),
        // Reaching along the arm (the aim, or up for tools), from the shoulder.
        (None, Some(a)) => (on_body(SHOULDER) + dir(a) * (ARM + shove), -a),
        (None, None) => (on_body(PAW + Vec2::new(g * 1.2 * phase.sin(), 0.0)), rot),
    };
    st.grip = grip.map(|(angle, reach, smear, sprite)| Grip {
        at: grip_at.map_or(paw, on_body),
        angle,
        reach,
        smear,
        sprite,
    });
    let head = on_body(HEAD);
    let eyes_name = match eyes {
        // Whites with the pupils drawn on their own, so they can look about (#516).
        Eyes::Open => "mole/eyes/white",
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
        // The flak vest and its team patch (#739) ride the body.
        Part {
            name: "mole/vest",
            at: body_at,
            rot,
            scale: Vec2::new(sx, sy),
            shade: 1.0,
        },
        Part {
            name: "mole/vest/patch",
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
    if eyes == Eyes::Open {
        // Looking ahead by default; otherwise towards what it watches, within the whites.
        let off = look
            .and_then(|d| d.try_normalize())
            .map_or(Vec2::new(0.8, 0.2), |d| d * 0.9);
        parts.push(Part {
            name: "mole/pupils",
            at: head + Vec2::from_angle(rot).rotate(off),
            rot,
            scale: one,
            shade: 1.0,
        });
    }
    if alive && hp < HURT_HP {
        parts.push(Part {
            name: "mole/bandage",
            at: head,
            rot,
            scale: one,
            shade: 1.0,
        });
    }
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
        rot: paw_rot,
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
            look: None,
            hp: 100.0,
            doomed: false,
        }
    }

    #[test]
    fn a_doomed_mole_is_x_eyed_and_shakes() {
        // #567: x-eyes and a hard tremble while it waits for the Reckoning.
        let mut st = RigState::default();
        let mut xs = Vec::new();
        for i in 0..30 {
            let p = pose(
                &mut st,
                Frame {
                    doomed: true,
                    ..frame(PoseKind::Idle, 0.0, i as f32 / 60.0)
                },
            );
            assert!(p.iter().any(|p| p.name == "mole/eyes/cross"), "x-eyed");
            assert!(
                !p.iter().any(|p| p.name == "mole/pupils"),
                "no pupils behind the x"
            );
            xs.push(
                p.iter()
                    .find(|p| p.name == "mole/body")
                    .map_or(0.0, |b| b.at.x),
            );
        }
        let span = xs.iter().cloned().fold(f32::MIN, f32::max)
            - xs.iter().cloned().fold(f32::MAX, f32::min);
        assert!(span > 0.6, "it shakes: {span}");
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
            // Pupils come and go with blinks; compare the rest part by part.
            let p: Vec<Part> = p.into_iter().filter(|p| p.name != "mole/pupils").collect();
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

    fn part<'a>(parts: &'a [Part], name: &str) -> Option<&'a Part> {
        parts.iter().find(|p| p.name == name)
    }

    #[test]
    fn pupils_follow_what_it_looks_at() {
        let at = |look| {
            let mut st = RigState::default();
            let f = Frame {
                look,
                ..frame(PoseKind::Idle, 0.0, 0.5)
            };
            let parts = pose(&mut st, f);
            let head = part(&parts, "mole/eyes/white").expect("whites").at;
            part(&parts, "mole/pupils").expect("pupils").at - head
        };
        let ahead = at(None);
        assert!(ahead.x > 0.5, "looks ahead by default: {ahead}");
        let up = at(Some(Vec2::new(0.0, -1.0)));
        let back = at(Some(Vec2::new(-1.0, 0.2)));
        assert!(up.y < -0.6, "up: {up}");
        assert!(back.x < -0.6, "behind: {back}");
        assert!(
            up.length() < 1.0 && back.length() < 1.0,
            "stays in the whites"
        );
    }

    #[test]
    fn a_throw_winds_back_with_the_charge_then_releases_forward() {
        let paw = |kind| {
            let mut st = RigState::default();
            let parts = pose(&mut st, frame(kind, 0.0, 0.5));
            (part(&parts, "mole/paw").expect("paw").at, st.grip)
        };
        let aim = |charge| PoseKind::Aim {
            deg: 20.0,
            hold: Hold::Throw,
            charge,
        };
        let (rest, grip) = paw(aim(0.0));
        let (wound, _) = paw(aim(1.0));
        assert!(grip.is_some(), "the grenade is in its paw");
        assert!(wound.x < rest.x - 3.0, "wound back: {rest} → {wound}");
        let (out, gone) = paw(PoseKind::Act {
            deg: 20.0,
            hold: Hold::Throw,
            t: 0.4,
        });
        assert!(out.x > rest.x - 1.0, "follows through forward: {out}");
        assert!(gone.is_none(), "it has let go");
    }

    #[test]
    fn every_hold_places_its_weapon_sensibly() {
        for hold in [
            Hold::Gun,
            Hold::Shoulder,
            Hold::Throw,
            Hold::Swing,
            Hold::Plant,
            Hold::Radio,
            Hold::Carry,
            Hold::Point,
            Hold::Brace,
        ] {
            let mut st = RigState::default();
            for i in 0..30 {
                let t = i as f32 / 30.0;
                for kind in [
                    PoseKind::Aim {
                        deg: 30.0,
                        hold,
                        charge: t,
                    },
                    PoseKind::Act { deg: 30.0, hold, t },
                ] {
                    for p in pose(&mut st, frame(kind, 0.0, t)) {
                        assert!(p.at.is_finite() && p.at.length() < 30.0, "{hold:?} {p:?}");
                    }
                    if let Some(g) = st.grip {
                        assert!(
                            g.at.length() < 32.0 && g.angle.is_finite(),
                            "{hold:?} {g:?}"
                        );
                    }
                }
            }
        }
        // Carried girders go overhead; radios stand at the ear.
        let mut st = RigState::default();
        let aim = |hold| PoseKind::Aim {
            deg: 0.0,
            hold,
            charge: 0.0,
        };
        pose(&mut st, frame(aim(Hold::Carry), 0.0, 0.0));
        assert!(st.grip.expect("girder").at.y < -24.0);
        pose(&mut st, frame(aim(Hold::Radio), 0.0, 0.0));
        let g = st.grip.expect("radio");
        assert_eq!(g.sprite, Some("mole/radio"));
        assert!(g.at.y < -14.0, "{g:?}");
    }

    #[test]
    fn hurt_moles_wear_a_bandage_and_the_weak_tremble() {
        let body_xs = |hp: f32| {
            let mut st = RigState::default();
            let mut xs = Vec::new();
            let mut bandaged = false;
            for i in 0..30 {
                let f = Frame {
                    hp,
                    ..frame(PoseKind::Idle, 0.0, i as f32 / 60.0)
                };
                let parts = pose(&mut st, f);
                bandaged |= part(&parts, "mole/bandage").is_some();
                xs.push(part(&parts, "mole/body").expect("body").at.x);
            }
            let spread = xs.iter().cloned().fold(f32::MIN, f32::max)
                - xs.iter().cloned().fold(f32::MAX, f32::min);
            (bandaged, spread)
        };
        assert_eq!(body_xs(100.0), (false, 0.0));
        let (bandaged, still) = body_xs(25.0);
        assert!(bandaged && still < 0.01);
        let (bandaged, shaking) = body_xs(5.0);
        assert!(bandaged && shaking > 0.2, "{shaking}");
    }

    #[test]
    fn cowering_ducks_and_covers_its_head() {
        let mut st = RigState::default();
        let mut parts = Vec::new();
        for i in 0..30 {
            parts = pose(
                &mut st,
                frame(PoseKind::Cower { away: -1.0 }, 0.0, i as f32 / 60.0),
            );
        }
        let body = part(&parts, "mole/body").expect("body");
        let paw = part(&parts, "mole/paw").expect("paw");
        let eyes = part(&parts, "mole/eyes/squint").expect("eyes shut");
        assert!(body.scale.y < 0.9, "ducks: {}", body.scale.y);
        assert!(paw.at.y < eyes.at.y, "paw over its head");
        assert!(st.lean.x < -0.1, "leans away from the danger ahead");
    }

    #[test]
    fn every_reaction_poses_and_emotes_round_trip_by_name() {
        let all = [
            Reaction::LookAround,
            Reaction::Scratch,
            Reaction::Yawn,
            Reaction::Dig,
            Reaction::Watch,
            Reaction::Cheer,
            Reaction::Facepalm,
            Reaction::Celebrate,
            Reaction::Wave,
            Reaction::Laugh,
            Reaction::Point,
            Reaction::Dance,
        ];
        for what in all {
            let mut st = RigState::default();
            for i in 0..=20 {
                let t = i as f32 / 20.0;
                for p in pose(&mut st, frame(PoseKind::React { what, t }, 0.0, t)) {
                    assert!(p.at.is_finite() && p.at.length() < 30.0, "{what:?} {p:?}");
                }
                assert!(what.hop(t) >= 0.0 && what.hop(t) < 4.0);
            }
            assert!(what.seconds() > 0.5);
            assert_eq!(what.idle(), what <= Reaction::Watch);
        }
        for e in Reaction::EMOTES {
            assert_eq!(Reaction::emote(e.name()), Some(e));
            assert!(!e.idle());
        }
        assert_eq!(Reaction::emote("cheer"), None, "only emotes go by name");
        // A wave raises the paw above the eyes; a facepalm covers them.
        let paw_vs_eyes = |what| {
            let mut st = RigState::default();
            let parts = pose(&mut st, frame(PoseKind::React { what, t: 0.5 }, 0.0, 0.5));
            let eyes = parts
                .iter()
                .find(|p| p.name.starts_with("mole/eyes/"))
                .expect("eyes")
                .at;
            part(&parts, "mole/paw").expect("paw").at - eyes
        };
        assert!(paw_vs_eyes(Reaction::Wave).y < -1.0);
        assert!(paw_vs_eyes(Reaction::Facepalm).length() < 4.5);
    }

    #[test]
    fn every_pose_names_parts_the_atlas_draws() {
        let names = [
            "mole/tail",
            "mole/foot",
            "mole/body",
            "mole/vest",
            "mole/vest/patch",
            "mole/paw",
            "mole/mouth",
            "mole/eyes/white",
            "mole/pupils",
            "mole/bandage",
            "mole/radio",
            "mole/eyes/blink",
            "mole/eyes/squint",
            "mole/eyes/cross",
        ];
        for kind in [
            PoseKind::Idle,
            PoseKind::Walk,
            PoseKind::Land,
            PoseKind::Recoil,
            PoseKind::Aim {
                deg: 45.0,
                hold: Hold::Gun,
                charge: 0.0,
            },
            PoseKind::Act {
                deg: 30.0,
                hold: Hold::Throw,
                t: 0.3,
            },
            PoseKind::Cower { away: 1.0 },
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
