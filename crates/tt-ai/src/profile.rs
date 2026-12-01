//! Difficulty (§9.4): tiers 1–5 are error injection and search budget, not a worse
//! algorithm.

use tt_fixed::Fx;

/// What a difficulty tier configures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Profile {
    /// Tier, 1 (easiest) to 5.
    pub difficulty: u8,
    /// Largest aim error, in hundredths of a degree (uniform ±).
    pub aim_error_cdeg: i32,
    /// Largest power error, as a share of the charge (uniform ±).
    pub power_error: Fx,
    /// Softmax temperature over shot scores (HP). Higher picks worse shots more often.
    pub temperature: Fx,
    /// Candidates kept after the reduced-fidelity filter, for the forward model.
    pub keep: usize,
    /// Forward-simulated ticks allowed per decision (0 = filter only).
    pub sim_budget: u64,
    /// Whether the filter accounts for wind (the forward model always feels it).
    pub wind_aware: bool,
    /// Reaction delay range before each input step, ticks.
    pub reaction: (u32, u32),
    /// Standing spots (within ±160 px, reachable on foot) weighed before shooting; 0 = shoot
    /// from where it stands.
    pub walk_spots: usize,
    /// Forward-simulated ticks for planning movement-tool use (jetpack flights) per turn;
    /// 0 = no tools (tiers 1–3).
    pub tool_budget: u64,
}

impl Profile {
    /// The profile for tier `d` (clamped to 1–5).
    pub fn for_difficulty(d: u8) -> Profile {
        let d = d.clamp(1, 5);
        let (aim, power, temp, keep, budget, wind, reaction) = match d {
            1 => (900, (15, 100), 40, 0, 0, false, (20, 45)),
            2 => (500, (10, 100), 25, 2, 1_200, false, (14, 34)),
            3 => (250, (6, 100), 14, 4, 3_000, true, (10, 24)),
            4 => (120, (3, 100), 8, 6, 6_000, true, (6, 16)),
            _ => (40, (1, 100), 4, 10, 12_000, true, (3, 10)),
        };
        Profile {
            difficulty: d,
            aim_error_cdeg: aim,
            power_error: Fx::from_ratio(power.0, power.1),
            temperature: Fx::from_int(temp),
            keep,
            sim_budget: budget,
            wind_aware: wind,
            reaction,
            walk_spots: match d {
                1 | 2 => 0,
                3 => 2,
                4 => 4,
                _ => 8,
            },
            tool_budget: match d {
                1..=3 => 0,
                4 => 3_000,
                _ => 6_000,
            },
        }
    }
}

impl Default for Profile {
    /// Tier 3.
    fn default() -> Self {
        Profile::for_difficulty(3)
    }
}

/// How watchable an AI turn is (#343): pauses a human can follow, independent of
/// difficulty. [`Pacing::FAST`] (the default) is for soak runs, duels, fixtures and fast
/// lobbies; [`Pacing::WATCHABLE`] is for matches people watch. Waits are input timing
/// only: the decisions don't change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Pacing {
    /// Ticks to sit in the Ready hand-over before starting the turn.
    pub ready: u32,
    /// Ticks to "think" before the first input of a turn.
    pub think: u32,
    /// Ticks after selecting a weapon, so the pick shows.
    pub after_select: u32,
    /// Extra ticks before firing (a range, picked with the AI's own RNG).
    pub before_fire: (u32, u32),
    /// Extra ticks before a walk, drive or movement tool.
    pub before_move: u32,
    /// Sweep the aim at the normal aim speed instead of snapping it.
    pub sweep: bool,
}

impl Pacing {
    /// No added waits: today's timing.
    pub const FAST: Pacing = Pacing {
        ready: 0,
        think: 0,
        after_select: 0,
        before_fire: (0, 0),
        before_move: 0,
        sweep: false,
    };
    /// Pauses a human can follow: about 3–4 s from the hand-over to the shot.
    pub const WATCHABLE: Pacing = Pacing {
        ready: 90,
        think: 60,
        after_select: 30,
        before_fire: (20, 40),
        before_move: 30,
        sweep: true,
    };
}

impl Default for Pacing {
    fn default() -> Self {
        Pacing::FAST
    }
}

/// Most ticks an aim sweep takes before the exact aim is set.
pub const MAX_SWEEP_TICKS: u32 = 60;
