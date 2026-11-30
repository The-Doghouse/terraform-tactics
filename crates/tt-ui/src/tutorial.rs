//! The first-turn tutorial (#68, §11.4): short tips that each wait for the player to do the
//! thing (walk, aim, open the weapon grid, fire, retreat), then a timed one about the wind.
//! Contextual: it only advances on what the game reports in [`Observed`], and only shows on
//! the player's own turns. Finishing it, or turning tips off, sets `settings.ron`
//! `tutorial_done`, so it never shows again.

use crate::input::{Action, Bindings};

/// What the game saw this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Observed {
    /// A local human is playing this turn (tips only show then).
    pub my_turn: bool,
    /// The worm walked.
    pub walked: bool,
    /// The aim changed.
    pub aimed: bool,
    /// The weapon grid is open.
    pub grid_open: bool,
    /// A shot was fired.
    pub fired: bool,
    /// The turn is in Retreat.
    pub retreating: bool,
}

/// The tips, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tip {
    /// Walk left and right.
    Walk,
    /// Aim up and down.
    Aim,
    /// Open the weapon grid.
    Grid,
    /// Charge and fire.
    Fire,
    /// Move away after the shot.
    Retreat,
    /// The wind bar (timed).
    Wind,
}

const TIPS: [Tip; 6] = [
    Tip::Walk,
    Tip::Aim,
    Tip::Grid,
    Tip::Fire,
    Tip::Retreat,
    Tip::Wind,
];

/// How long the last (informational) tip stays, seconds.
const WIND_SECONDS: f32 = 6.0;

/// Tutorial progress for one match.
#[derive(Clone, Debug, Default)]
pub struct Tutorial {
    step: usize,
    /// When the current tip first showed (for timed tips).
    shown_at: Option<f32>,
    /// It saw Retreat start (the Retreat tip waits for it to end).
    in_retreat: bool,
    done: bool,
}

impl Tutorial {
    /// A tutorial at the start, or already finished.
    pub fn new(done: bool) -> Tutorial {
        Tutorial {
            done,
            ..Tutorial::default()
        }
    }

    /// Finished (or turned off): nothing more shows.
    pub fn done(&self) -> bool {
        self.done
    }

    /// Turn tips off for good.
    pub fn finish(&mut self) {
        self.done = true;
    }

    /// The tip waiting for the player, if any.
    pub fn current(&self) -> Option<Tip> {
        (!self.done).then(|| TIPS.get(self.step).copied()).flatten()
    }

    /// Advance on what happened. Returns `true` the frame the tutorial finishes.
    pub fn update(&mut self, o: &Observed, time: f32) -> bool {
        let Some(tip) = self.current() else {
            return false;
        };
        if !o.my_turn {
            return false;
        }
        let shown = *self.shown_at.get_or_insert(time);
        let met = match tip {
            Tip::Walk => o.walked,
            Tip::Aim => o.aimed,
            Tip::Grid => o.grid_open,
            Tip::Fire => o.fired,
            Tip::Retreat => {
                // Shown once Retreat starts; met when it ends.
                if o.retreating {
                    self.in_retreat = true;
                }
                self.in_retreat && !o.retreating
            }
            Tip::Wind => time - shown >= WIND_SECONDS,
        };
        if met {
            self.step += 1;
            self.shown_at = None;
            if self.step >= TIPS.len() {
                self.done = true;
                return true;
            }
        }
        false
    }

    /// The tip's line, with the player's own keys: e.g. "Tip 1/6: Walk with Left / Right".
    /// The Retreat tip only shows while retreating.
    pub fn text(&self, b: &Bindings, o: &Observed) -> Option<String> {
        let tip = self.current()?;
        if !o.my_turn || (tip == Tip::Retreat && !o.retreating) {
            return None;
        }
        let key = |a: Action| {
            b.0.get(&a)
                .and_then(|k| k.first())
                .map_or_else(|| String::from("?"), |k| crate::hud::key_label(&k.0))
        };
        let line = match tip {
            Tip::Walk => format!(
                "Walk with {} / {}",
                key(Action::WalkLeft),
                key(Action::WalkRight)
            ),
            Tip::Aim => format!("Aim with {} / {}", key(Action::AimUp), key(Action::AimDown)),
            Tip::Grid => format!("{} opens the weapon grid", key(Action::WeaponGrid)),
            Tip::Fire => format!("Hold {} to charge, release to fire", key(Action::Fire)),
            Tip::Retreat => String::from("Retreat! You can still move before the turn ends"),
            Tip::Wind => String::from("Mind the wind (bottom): it pushes rockets and grenades"),
        };
        Some(format!("Tip {}/{}: {line}", self.step + 1, TIPS.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mine() -> Observed {
        Observed {
            my_turn: true,
            ..Observed::default()
        }
    }

    #[test]
    fn each_tip_waits_for_its_action_and_the_end_is_reported_once() {
        let b = Bindings::default();
        let mut t = Tutorial::new(false);
        assert_eq!(
            t.text(&b, &mine()).as_deref(),
            Some("Tip 1/6: Walk with Left / Right")
        );
        // Not on someone else's turn, and nothing advances without the action.
        assert_eq!(t.text(&b, &Observed::default()), None);
        t.update(
            &Observed {
                aimed: true,
                ..mine()
            },
            0.0,
        );
        assert_eq!(t.current(), Some(Tip::Walk));
        t.update(
            &Observed {
                walked: true,
                ..mine()
            },
            0.1,
        );
        assert_eq!(t.current(), Some(Tip::Aim));
        t.update(
            &Observed {
                aimed: true,
                ..mine()
            },
            0.2,
        );
        t.update(
            &Observed {
                grid_open: true,
                ..mine()
            },
            0.3,
        );
        assert_eq!(
            t.text(&b, &mine()).as_deref(),
            Some("Tip 4/6: Hold Space to charge, release to fire")
        );
        t.update(
            &Observed {
                fired: true,
                ..mine()
            },
            0.4,
        );
        // Retreat: hidden until it starts, met when it ends.
        assert_eq!(t.text(&b, &mine()), None);
        t.update(
            &Observed {
                retreating: true,
                ..mine()
            },
            0.5,
        );
        assert!(t
            .text(
                &b,
                &Observed {
                    retreating: true,
                    ..mine()
                }
            )
            .is_some());
        t.update(&mine(), 3.0);
        assert_eq!(t.current(), Some(Tip::Wind));
        assert!(!t.update(&mine(), 3.1));
        assert!(t.update(&mine(), 9.2), "finished after the wind tip's time");
        assert!(t.done() && t.current().is_none());
        assert!(!t.update(&mine(), 10.0), "reported once");
    }

    #[test]
    fn tips_use_the_players_keys_and_can_be_turned_off() {
        let mut b = Bindings::default();
        b.0.insert(Action::WalkLeft, vec!["KeyA".into()]);
        let mut t = Tutorial::new(false);
        assert!(t.text(&b, &mine()).unwrap().contains("Walk with A / Right"));
        t.finish();
        assert_eq!(t.text(&b, &mine()), None);
        assert!(Tutorial::new(true).current().is_none());
    }
}
