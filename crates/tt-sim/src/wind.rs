//! Wind (CLAUDE.md §8.1).
//!
//! Wind is a signed strength in `[-range, range]` (−1 = full left, +1 = full right; the HUD
//! bar shows it directly). It is re-rolled at every turn start, eases from the old value to
//! the new one at `change_rate` per tick, and can drift during a turn (`drift`). Projectiles
//! accelerate by `current × max_accel × wind_factor` px/tick².
//!
//! `Wind` owns its RNG. It is seeded once from the root RNG's `WIND` sub-stream, so no other
//! system's draws can shift the wind sequence (§3.3).

use crate::rng_domains;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;
use tt_rng::Pcg64;

/// Wind rules (scheme `physics.wind_range`, `physics.wind_drift`; #34 sets them).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WindRules {
    /// Largest |wind| a roll can produce, `0..=1` (0 disables wind).
    pub range: Fx,
    /// Projectile acceleration at |wind| = 1 and `wind_factor` 1, px/tick².
    pub max_accel: Fx,
    /// How fast `current` follows `target`, per tick.
    pub change_rate: Fx,
    /// Largest change to `target` per drift step during a turn (0 = no drift).
    pub drift: Fx,
    /// Ticks between drift steps.
    pub drift_interval_ticks: u32,
}

impl Default for WindRules {
    fn default() -> Self {
        WindRules {
            range: Fx::ONE,
            max_accel: Fx::from_ratio(1, 20), // 0.05 px/tick², ~40% of gravity
            change_rate: Fx::from_ratio(1, 45),
            drift: Fx::ZERO,
            drift_interval_ticks: 30,
        }
    }
}

/// Wind state (part of the checksum).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Wind {
    /// Strength now, `[-range, range]`.
    pub current: Fx,
    /// Strength `current` is moving towards.
    pub target: Fx,
    /// Ticks until the next drift step.
    pub drift_in: u32,
    /// The wind's own random stream.
    pub rng: Pcg64,
}

impl Wind {
    /// Calm wind with its stream derived from the world's root RNG.
    pub fn new(root: &Pcg64) -> Wind {
        Wind {
            current: Fx::ZERO,
            target: Fx::ZERO,
            drift_in: 0,
            rng: root.stream(rng_domains::WIND),
        }
    }

    /// New target for a new turn (uniform in `[-range, range]`).
    pub fn roll(&mut self, rules: &WindRules) {
        let r = rules.range.clamp(Fx::ZERO, Fx::ONE);
        self.target = if r.is_zero() {
            Fx::ZERO
        } else {
            self.rng.fx_in(-r, r)
        };
        self.drift_in = rules.drift_interval_ticks;
    }

    /// Advance one tick: drift the target (if enabled) and ease `current` towards it.
    pub fn step(&mut self, rules: &WindRules, drifting: bool) {
        if drifting && rules.drift > Fx::ZERO {
            self.drift_in = self.drift_in.saturating_sub(1);
            if self.drift_in == 0 {
                self.drift_in = rules.drift_interval_ticks.max(1);
                let r = rules.range.clamp(Fx::ZERO, Fx::ONE);
                self.target = (self.target + self.rng.triangular(rules.drift)).clamp(-r, r);
            }
        }
        let d = self.target - self.current;
        let step = rules.change_rate.max(Fx::ZERO);
        self.current = if d.abs() <= step {
            self.target
        } else {
            self.current + step * d.signum()
        };
    }

    /// Horizontal acceleration for a body with `wind_factor` 1, px/tick².
    pub fn accel(&self, rules: &WindRules) -> Fx {
        self.current * rules.max_accel
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolls_stay_in_range_and_vary() {
        let rules = WindRules {
            range: Fx::HALF,
            ..WindRules::default()
        };
        let mut w = Wind::new(&Pcg64::from_seed(1));
        let mut seen = alloc::vec::Vec::new();
        for _ in 0..200 {
            w.roll(&rules);
            assert!(w.target.abs() <= Fx::HALF);
            seen.push(w.target);
        }
        seen.sort();
        assert!(seen[0] < -Fx::from_ratio(2, 5) && seen[199] > Fx::from_ratio(2, 5));
    }

    #[test]
    fn current_eases_to_target() {
        let rules = WindRules::default();
        let mut w = Wind::new(&Pcg64::from_seed(2));
        w.target = Fx::ONE;
        w.step(&rules, false);
        assert_eq!(w.current, rules.change_rate);
        for _ in 0..100 {
            w.step(&rules, false);
        }
        assert_eq!(w.current, Fx::ONE);
    }

    #[test]
    fn drift_only_when_enabled_and_drifting() {
        let rules = WindRules {
            drift: Fx::from_ratio(1, 5),
            drift_interval_ticks: 10,
            ..WindRules::default()
        };
        let mut w = Wind::new(&Pcg64::from_seed(3));
        w.roll(&rules);
        let t0 = w.target;
        for _ in 0..50 {
            w.step(&rules, false);
        }
        assert_eq!(w.target, t0, "no drift between turns");
        for _ in 0..50 {
            w.step(&rules, true);
        }
        assert_ne!(w.target, t0);
        assert!(w.target.abs() <= Fx::ONE);
    }

    #[test]
    fn zero_range_is_calm() {
        let rules = WindRules {
            range: Fx::ZERO,
            ..WindRules::default()
        };
        let mut w = Wind::new(&Pcg64::from_seed(4));
        w.roll(&rules);
        w.step(&rules, true);
        assert_eq!(w.accel(&rules), Fx::ZERO);
    }
}
