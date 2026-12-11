//! A planned shot and the input steps that perform it.

use tt_fixed::Fx;
use tt_proto::{AimAngle, Buttons, Command, IVec2, PlayerInput, WeaponId};
use tt_sim::World;

/// One way to take the turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Shot {
    /// Weapon to use.
    pub weapon: WeaponId,
    /// Facing, `-1` or `1`.
    pub facing: i32,
    /// Aim in hundredths of a degree (+ is up), for aimed weapons.
    pub aim_cdeg: i16,
    /// Ticks to hold `FIRE` for charge weapons (`0` = tap: fixed-power weapons).
    pub hold: u32,
    /// Cursor target for cursor weapons (air strikes); fires on confirm.
    pub target: Option<IVec2>,
    /// Fuse seconds for weapons with an adjustable fuse (`None` = the weapon's default).
    pub fuse: Option<u8>,
    /// The bounce setting to fire with: `Some(true)` low (#502). `None` keeps the team's.
    #[serde(default)]
    pub bounce: Option<bool>,
}

/// One input step of a plan.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Step {
    /// Do nothing for this many ticks (reaction time).
    Wait(u32),
    /// Send a command.
    Cmd(Command),
    /// Turn to face this way: one careful tap, then wait for it to show (input delay).
    Face(i32),
    /// Hold buttons for this many ticks, then release for one.
    Hold(Buttons, u32),
    /// Walk until the worm's x is within 3 px of this, it stops making progress, or 300
    /// ticks pass.
    WalkTo(i32),
    /// Set the team's bounce setting (low when `true`): `CycleVariant` if it differs, after
    /// the weapon is selected (#502).
    Bounce(bool),
}

/// Ticks to wait for a facing tap to show in the world (more than the largest input
/// delay, §12.1).
const FACE_WAIT: u32 = 12;

impl Shot {
    /// The steps that perform this shot from the Aim phase.
    pub fn steps(&self) -> Vec<Step> {
        let mut s = vec![
            Step::Cmd(Command::SelectWeapon {
                weapon: self.weapon,
            }),
            Step::Face(self.facing),
        ];
        if let Some(seconds) = self.fuse {
            s.push(Step::Cmd(Command::SetFuse { seconds }));
        }
        if let Some(low) = self.bounce {
            s.push(Step::Bounce(low));
        }
        if let Some(at) = self.target {
            s.push(Step::Cmd(Command::Target { at }));
            // A strike fires on the target; a homing shot (#688) picks it, then is aimed
            // and fired as usual.
            if self.hold == 0 {
                return s;
            }
        }
        s.push(Step::Cmd(Command::SetAim {
            angle: AimAngle(self.aim_cdeg),
        }));
        s.push(Step::Hold(Buttons::FIRE, self.hold.max(1)));
        s
    }
}

/// Runs a list of steps, one [`PlayerInput`] per tick.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Executor {
    steps: std::collections::VecDeque<Step>,
    /// Ticks into the current step.
    progress: u32,
    /// The release tick after a `Hold`.
    releasing: bool,
    /// Walking: last x and how many ticks it has not changed.
    stuck: (i32, i32),
}

impl Executor {
    /// Put `step` before the rest of the plan.
    pub fn push_front(&mut self, step: Step) {
        self.steps.push_front(step);
    }

    /// Start a new plan.
    pub fn new(steps: impl IntoIterator<Item = Step>) -> Executor {
        Executor {
            steps: steps.into_iter().collect(),
            progress: 0,
            releasing: false,
            stuck: (i32::MIN, 0),
        }
    }

    /// Whether every step has run.
    pub fn is_done(&self) -> bool {
        self.steps.is_empty() && !self.releasing
    }

    /// The input for this tick for the worm `worm` in `world`.
    pub fn next(&mut self, world: &World, worm: tt_proto::WormId) -> PlayerInput {
        let mut out = PlayerInput::EMPTY;
        if self.releasing {
            self.releasing = false;
            return out;
        }
        let Some(step) = self.steps.front().cloned() else {
            return out;
        };
        let mut done = false;
        match step {
            Step::Wait(n) => {
                self.progress += 1;
                done = self.progress >= n;
            }
            Step::Cmd(c) => {
                out.command = Some(c);
                done = true;
            }
            Step::Bounce(low) => {
                // Toggle once if the team's setting differs; then wait for it to show.
                let team = world.worms.get(worm).map(|w| w.team);
                let now = team
                    .and_then(|t| world.teams.get(t.0 as usize))
                    .map(|t| t.low_bounce);
                if now == Some(low) || self.progress >= FACE_WAIT {
                    done = true;
                } else {
                    if self.progress == 0 {
                        out.command = Some(Command::CycleVariant);
                    }
                    self.progress += 1;
                }
            }
            Step::Face(f) => {
                // Tap once (careful step: turns without moving a pixel), then wait for the
                // world to show it: input reaches the sim `delay` ticks later (up to 8).
                // Holding until the facing changed walked the worm off its planned spot
                // (#185). Re-tap once in case the tap was lost; give up after 24 ticks.
                let facing = world.worms.get(worm).map(|w| w.motion.facing.sign());
                if facing == Some(f) || self.progress >= FACE_WAIT * 2 {
                    done = true;
                } else {
                    if self.progress.is_multiple_of(FACE_WAIT) {
                        let dir = if f < 0 { Buttons::LEFT } else { Buttons::RIGHT };
                        out.buttons = dir | Buttons::FINE;
                    }
                    self.progress += 1;
                }
            }
            Step::WalkTo(x) => {
                let here = world.worms.get(worm).map(|w| w.pos.x.floor_int() as i32);
                match here {
                    Some(h) if (h - x).abs() > 3 && self.progress < 300 => {
                        out.buttons = if x < h { Buttons::LEFT } else { Buttons::RIGHT };
                        // Stuck (a wall or a step too high): after `HOP_AFTER` ticks without
                        // a pixel of progress, tap Jump and leap it the way a player would
                        // (#713; `search::safe_walk` allows rises up to `HOP_RISE_PX`); the
                        // age goes negative to cover the crouch and the leap. Give up after
                        // 30 ticks stuck past that. `stuck` packs the last x and its age.
                        let (last, age) = self.stuck;
                        self.stuck = if last == h {
                            (h, age + 1)
                        } else {
                            (h, age.min(0))
                        };
                        if self.stuck.1 == HOP_AFTER {
                            out.buttons |= Buttons::JUMP;
                            self.stuck.1 = -HOP_TICKS;
                        }
                        self.progress += 1;
                        done = self.stuck.1 > 30 || self.progress >= 300;
                    }
                    _ => done = true,
                }
                if done {
                    self.stuck = (i32::MIN, 0);
                }
            }
            Step::Hold(b, n) => {
                out.buttons = b;
                self.progress += 1;
                if self.progress >= n {
                    done = true;
                    self.releasing = true;
                }
            }
        }
        if done {
            self.steps.pop_front();
            self.progress = 0;
        }
        out
    }
}

/// Ticks stuck against a wall before a walk hops it (#713): longer than the input delay
/// (up to 8), so the worm has really stopped.
const HOP_AFTER: i32 = 10;
/// Ticks a hop takes: the crouch (27) and the leap, with room to spare.
const HOP_TICKS: i32 = 80;

/// Charge power for holding `hold` of `charge_ticks` (the sim's exact rule).
pub fn power_for(min: Fx, max: Fx, hold: u32, charge_ticks: u32) -> Fx {
    let held = hold.min(charge_ticks.max(1));
    min + (max - min) * Fx::from_ratio(held as i64, charge_ticks.max(1) as i64)
}
