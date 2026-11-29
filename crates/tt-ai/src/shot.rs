//! A planned shot and the input steps that perform it.

use tt_fixed::Fx;
use tt_proto::{AimAngle, Buttons, Command, IVec2, PlayerInput, WeaponId};
use tt_sim::World;

/// One way to take the turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
}

/// One input step of a plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Do nothing for this many ticks (reaction time).
    Wait(u32),
    /// Send a command.
    Cmd(Command),
    /// Tap left or right until the worm faces this way (at most a few ticks).
    Face(i32),
    /// Hold buttons for this many ticks, then release for one.
    Hold(Buttons, u32),
}

impl Shot {
    /// The steps that perform this shot from the Aim phase.
    pub fn steps(&self) -> Vec<Step> {
        let mut s = vec![
            Step::Cmd(Command::SelectWeapon {
                weapon: self.weapon,
            }),
            Step::Face(self.facing),
        ];
        if let Some(at) = self.target {
            s.push(Step::Cmd(Command::Target { at }));
            return s;
        }
        s.push(Step::Cmd(Command::SetAim {
            angle: AimAngle(self.aim_cdeg),
        }));
        s.push(Step::Hold(Buttons::FIRE, self.hold.max(1)));
        s
    }
}

/// Runs a list of steps, one [`PlayerInput`] per tick.
#[derive(Clone, Debug, Default)]
pub struct Executor {
    steps: std::collections::VecDeque<Step>,
    /// Ticks into the current step.
    progress: u32,
    /// The release tick after a `Hold`.
    releasing: bool,
}

impl Executor {
    /// Start a new plan.
    pub fn new(steps: impl IntoIterator<Item = Step>) -> Executor {
        Executor {
            steps: steps.into_iter().collect(),
            progress: 0,
            releasing: false,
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
            Step::Face(f) => {
                let facing = world.worms.get(worm).map(|w| w.motion.facing.sign());
                if facing == Some(f) || self.progress >= 4 {
                    done = true;
                } else {
                    // Press, and check the facing again next tick.
                    out.buttons = if f < 0 { Buttons::LEFT } else { Buttons::RIGHT };
                    self.progress += 1;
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

/// Charge power for holding `hold` of `charge_ticks` (the sim's exact rule).
pub fn power_for(min: Fx, max: Fx, hold: u32, charge_ticks: u32) -> Fx {
    let held = hold.min(charge_ticks.max(1));
    min + (max - min) * Fx::from_ratio(held as i64, charge_ticks.max(1) as i64)
}
