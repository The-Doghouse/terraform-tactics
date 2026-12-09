//! Schemes (CLAUDE.md §7.4, §14): the full rule configuration of a match.
//!
//! A [`Scheme`] is authoring data (RON on disk under `content/schemes/`, JSON over the API),
//! with every section defaulted so presets list only what they change. It is turned into
//! a match by [`crate::Content::for_match`]:
//!
//! 1. **Weapon overrides** resolve in the order `base → theme → scheme → lobby` (§7.4).
//!    Each layer is a map `weapon id → WeaponOverride` applied to the authoring weapon
//!    ([`WeaponOverride::apply`]). The result is validated by the same validator as
//!    shipped content, then resolved to fixed point **once** into a flat `WeaponTable`.
//!    Overrides never add or remove weapons, so `WeaponId`s are the same in every scheme.
//! 2. The parts the sim reads become [`SchemeRules`] (fixed point).
//! 3. The **scheme hash** covers the whole scheme (including sections no system reads yet)
//!    and the resolved weapon table. Peers and replays compare it at match start, and a
//!    mismatch refuses the match (§7.4).
//!
//! Overrides scale authoring decimals in `f64`. That is deterministic on every supported
//! target: IEEE-754 binary64 with round-to-nearest, and Rust never fuses multiply-adds
//! implicitly. The result then goes through the single documented decimal→fixed
//! conversion. See `docs/adr/0002-schemes-and-match-content.md`.

use crate::validate::{Issue, Report};
use crate::weapon::{Ammo, EffectSpec, ImpactBehaviour, LaunchKind, WeaponDef};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;
use tt_proto::MapSize;

/// A scheme (§14). Every section has defaults (the `intermediate` feel).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct Scheme {
    /// Stable id, `snake_case` (`"pro"`). Equals the file stem for shipped presets.
    pub id: String,
    /// Display name.
    pub name: String,
    /// One-line description for the scheme picker.
    pub description: String,
    /// Teams, worms, health and timers.
    #[serde(rename = "match", alias = "rules")]
    pub rules: MatchRules,
    /// What happens when the match runs long.
    #[serde(alias = "sudden_death")]
    pub sudden_death: SuddenDeath,
    /// Gravity, wind, falls.
    pub physics: Physics,
    /// Crate drops.
    pub crates: Crates,
    /// Mines (§9.3).
    pub mines: Mines,
    /// Default map for lobbies using this scheme.
    pub map: SchemeMap,
    /// Environmental events (§8.3).
    #[serde(alias = "env")]
    pub environment: Environment,
    /// AI players.
    pub ai: AiRules,
    /// Per-weapon overrides (§7.4), by weapon id.
    #[serde(alias = "weapon_overrides")]
    pub weapons: BTreeMap<String, WeaponOverride>,
    /// Vehicles.
    pub vehicles: Vehicles,
    /// Crafting (ADR 0005).
    pub crafting: Crafting,
    /// Leaders (#715): a leader card dealt to each team.
    pub leaders: Leaders,
    /// The weapon draft before the first turn (#716).
    pub draft: Draft,
    /// Everything else.
    pub misc: Misc,
    /// Match modifiers rolled or picked for this match (#532), already applied to the
    /// sections above: listed for the HUD and the intro reels, never applied again.
    pub modifiers: Vec<String>,
}

impl Default for Scheme {
    fn default() -> Self {
        Scheme {
            id: String::from("custom"),
            name: String::from("Custom"),
            description: String::new(),
            rules: MatchRules::default(),
            sudden_death: SuddenDeath::default(),
            physics: Physics::default(),
            crates: Crates::default(),
            mines: Mines::default(),
            map: SchemeMap::default(),
            environment: Environment::default(),
            ai: AiRules::default(),
            weapons: BTreeMap::new(),
            vehicles: Vehicles::default(),
            crafting: Crafting::default(),
            leaders: Leaders::default(),
            draft: Draft::default(),
            misc: Misc::default(),
            modifiers: Vec::new(),
        }
    }
}

/// Match rules.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct MatchRules {
    /// Teams in a match, `2..=8`.
    pub teams: u8,
    /// Moles per team, `1..=8`. Schemes from before #403 say `wormsPerTeam`.
    #[serde(
        alias = "moles_per_team",
        alias = "worms_per_team",
        alias = "wormsPerTeam"
    )]
    pub moles_per_team: u8,
    /// Starting health per mole, HP (`wormHealth` before #403).
    #[serde(alias = "mole_health", alias = "worm_health", alias = "wormHealth")]
    pub mole_health: f64,
    /// Share this much HP across the team instead of `moleHealth` each (`None` = off).
    #[serde(alias = "team_health_pool")]
    pub team_health_pool: Option<f64>,
    /// Aiming time per turn, seconds.
    #[serde(alias = "turn_time_s")]
    pub turn_time_s: f64,
    /// Movement time after firing, seconds.
    #[serde(alias = "retreat_time_s")]
    pub retreat_time_s: f64,
    /// Hand-over before each turn, seconds (#263): the clock waits for the player's first
    /// key, or this long. 0 = none.
    #[serde(alias = "ready_time_s")]
    pub ready_time_s: f64,
    /// Pause between turns, seconds (#342): nobody has control while the last turn's
    /// outcome shows. 0 = none.
    #[serde(alias = "turn_gap_s")]
    pub turn_gap_s: f64,
    /// Round length before sudden death, minutes (0 = turn-count trigger only).
    #[serde(alias = "round_time_limit_min")]
    pub round_time_limit_min: f64,
    /// Several teams share one keyboard.
    #[serde(alias = "hot_seat")]
    pub hot_seat: bool,
}

impl Default for MatchRules {
    fn default() -> Self {
        MatchRules {
            teams: 2,
            moles_per_team: 4,
            mole_health: 100.0,
            team_health_pool: None,
            turn_time_s: 45.0,
            retreat_time_s: 3.0,
            ready_time_s: 5.0,
            turn_gap_s: 2.0,
            round_time_limit_min: 15.0,
            hot_seat: true,
        }
    }
}

/// Sudden-death mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum SuddenDeathMode {
    /// The sea rises every turn.
    #[default]
    WaterRise,
    /// Every worm drops to 1 HP.
    HealthTo1,
    /// Meteors fall every turn. Schemes saved before the rename say `Armageddon`.
    #[serde(alias = "Armageddon")]
    Doomsday,
    /// A storm closes in from both sides of the map, `stormPxPerTurn` a turn; moles caught
    /// in it are hurt at every turn's end (#695).
    Storm,
    /// The ground crumbles (#711): every turn the land within `collapsePxPerTurn` more of
    /// the sea turns to pouring sand and slumps into it.
    Collapse,
    /// No sudden death.
    None,
}

/// Sudden death.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct SuddenDeath {
    /// Turn number that starts it (0 = only the round time limit).
    #[serde(alias = "trigger_turn")]
    pub trigger_turn: u32,
    /// What happens.
    pub mode: SuddenDeathMode,
    /// Water rise per turn in `WaterRise`, px.
    #[serde(alias = "water_rise_px_per_turn")]
    pub water_rise_px_per_turn: f64,
    /// How far the `Storm` closes in from each side per turn, px (#695).
    #[serde(alias = "storm_px_per_turn")]
    pub storm_px_per_turn: f64,
    /// How much higher above the sea the ground crumbles each turn in `Collapse`, px (#711).
    #[serde(alias = "collapse_px_per_turn")]
    pub collapse_px_per_turn: f64,
}

impl Default for SuddenDeath {
    fn default() -> Self {
        SuddenDeath {
            trigger_turn: 40,
            mode: SuddenDeathMode::WaterRise,
            water_rise_px_per_turn: 20.0,
            storm_px_per_turn: 64.0,
            collapse_px_per_turn: 24.0,
        }
    }
}

/// Physics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct Physics {
    /// Gravity multiplier (1 = standard).
    pub gravity: f64,
    /// Largest wind strength, `0..=1` (0 = no wind).
    #[serde(alias = "wind_range")]
    pub wind_range: f64,
    /// Mid-turn wind drift per step, `0..=1` (0 = steady).
    #[serde(alias = "wind_drift")]
    pub wind_drift: f64,
    /// Fall damage multiplier (0 = no fall damage).
    #[serde(alias = "fall_damage_scale")]
    pub fall_damage_scale: f64,
    /// Knockback multiplier: how far blasts and pushes throw moles, crates and objects
    /// (#574; 1 = standard, 0 = nothing is thrown).
    #[serde(alias = "knockback_scale")]
    pub knockback_scale: f64,
    /// Highest step a walking worm climbs, px.
    #[serde(alias = "max_step_px")]
    pub max_step_px: u8,
    /// Surface friction multiplier.
    #[serde(alias = "friction_scale")]
    pub friction_scale: f64,
}

impl Default for Physics {
    fn default() -> Self {
        Physics {
            gravity: 1.0,
            wind_range: 1.0,
            wind_drift: 0.0,
            fall_damage_scale: 1.0,
            knockback_scale: 1.0,
            max_step_px: 7,
            friction_scale: 1.0,
        }
    }
}

/// Crate drops (§9.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct Crates {
    /// Chance of a drop at each turn end, `0..=1`.
    pub rate: f64,
    /// HP in a health crate.
    #[serde(alias = "health_amount")]
    pub health_amount: f64,
    /// Chance a crate is a trap, `0..=1`.
    #[serde(alias = "trap_chance")]
    pub trap_chance: f64,
    /// Chance a crate holds a vehicle, `0..=1`.
    #[serde(alias = "vehicle_crate_chance")]
    pub vehicle_crate_chance: f64,
    /// Chance a crate holds a utility boon (crate spy, extra time), `0..=1` (#365).
    #[serde(alias = "utility_chance")]
    pub utility_chance: f64,
    /// Chance a crate holds fuel (vehicle or jetpack), `0..=1` (#365).
    #[serde(alias = "fuel_chance")]
    pub fuel_chance: f64,
    /// Weapon ids never found in crates.
    pub exclusions: Vec<String>,
    /// Chance a crate drops near the team with the least total health instead of anywhere
    /// (#695: a way back for the team behind), `0..=1`.
    pub underdog: f64,
    /// Crate weapon weights by turn band (#695): from each tier's `fromTurn` on (the last
    /// one reached applies), weights are multiplied by its `scale`, keyed by weapon id or
    /// category (`super`, `air`, …). The opening, midgame and endgame drop different arms.
    pub tiers: Vec<CrateTier>,
    /// Loot caches at setup (#694): one in each structure room and a rich one on the
    /// contested ground between the teams, at least three, all reachable.
    pub caches: bool,
}

/// One band of [`Crates::tiers`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct CrateTier {
    /// First turn the tier applies.
    #[serde(alias = "from_turn")]
    pub from_turn: u32,
    /// Weight multipliers by weapon id or category name, `0..=20`.
    pub scale: BTreeMap<String, f64>,
}

impl Default for Crates {
    fn default() -> Self {
        Crates {
            rate: 0.3,
            health_amount: 25.0,
            trap_chance: 0.05,
            vehicle_crate_chance: 0.0,
            utility_chance: 0.0,
            fuel_chance: 0.0,
            exclusions: Vec::new(),
            underdog: 0.0,
            tiers: Vec::new(),
            caches: false,
        }
    }
}

/// Proximity mines (§9.3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct Mines {
    /// Fuse after a mine senses a worm, seconds (`0..=5`).
    #[serde(alias = "fuse_seconds")]
    pub fuse_seconds: f64,
    /// Chance a triggered mine is a dud, `0..=1`.
    #[serde(alias = "dud_chance")]
    pub dud_chance: f64,
    /// A worm closer than this (edge to centre) triggers a mine, px.
    #[serde(alias = "trigger_radius_px")]
    pub trigger_radius_px: f64,
}

impl Default for Mines {
    fn default() -> Self {
        Mines {
            fuse_seconds: 1.0,
            dud_chance: 0.1,
            trigger_radius_px: 24.0,
        }
    }
}

/// Default map settings for lobbies on this scheme.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct SchemeMap {
    /// Map generator id (§6.1).
    #[serde(alias = "map_type")]
    pub map_type: String,
    /// Theme id (§6.4).
    pub theme: String,
    /// Size.
    pub size: MapSize,
    /// Closed cave.
    pub cavern: bool,
    /// Mines, barrels and scenery, `0..=1`.
    #[serde(alias = "object_density")]
    pub object_density: f64,
    /// Warp pipe pairs (#717), `0..=3`.
    pub pipes: u8,
    /// Trees planted at the start, growing as the match goes on (#718), `0..=12`.
    pub trees: u8,
}

impl Default for SchemeMap {
    fn default() -> Self {
        SchemeMap {
            map_type: String::from("wildlands"),
            theme: String::from("grassland"),
            size: MapSize::Medium,
            cavern: false,
            // Mines and barrels as an accent, not clutter (#537).
            object_density: 0.15,
            pipes: 0,
            trees: 0,
        }
    }
}

/// Environmental events (§8.3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct Environment {
    /// Events happen at all.
    pub enabled: bool,
    /// Events per match, `(min, max)`.
    #[serde(alias = "events_per_match")]
    pub events_per_match: (u32, u32),
    /// First turn an event may fire.
    #[serde(alias = "earliest_turn")]
    pub earliest_turn: u32,
    /// Relative weight per event id.
    pub weights: BTreeMap<String, f64>,
    /// Themes favour their own events (volcanic → eruption).
    #[serde(alias = "theme_bias")]
    pub theme_bias: bool,
    /// Turns of warning before an event lands.
    #[serde(alias = "announce_turns_ahead")]
    pub announce_turns_ahead: u32,
    /// How much the chance of an event rises with each turn past `earliestTurn` (#695:
    /// the battlefield grows wilder as the match goes on). At 0 every turn has a 1-in-3
    /// chance; at 0.05 the chance reaches 1 twenty turns in.
    pub ramp: f64,
}

impl Default for Environment {
    fn default() -> Self {
        Environment {
            enabled: false,
            events_per_match: (2, 5),
            earliest_turn: 3,
            weights: BTreeMap::new(),
            theme_bias: true,
            announce_turns_ahead: 1,
            ramp: 0.0,
        }
    }
}

/// AI players (§9.4).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct AiRules {
    /// Default difficulty for AI slots, `1..=5`.
    pub difficulty: u8,
    /// Planning budget per turn, ms.
    #[serde(alias = "think_ms")]
    pub think_ms: u32,
    /// AI takes over dropped players.
    #[serde(alias = "takeover_on_drop")]
    pub takeover_on_drop: bool,
}

impl Default for AiRules {
    fn default() -> Self {
        AiRules {
            difficulty: 3,
            think_ms: 400,
            takeover_on_drop: true,
        }
    }
}

/// The weapon draft (#716): before the first turn, a pool of limited weapons is dealt face
/// up and the teams take turns picking from it, in snake order, until each has `picks`.
/// Every pick is one more round of it for the team.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct Draft {
    /// Draft at all.
    pub enabled: bool,
    /// Picks per team (1..=8).
    #[serde(alias = "picks")]
    pub picks: u8,
    /// Cards dealt (2..=24); never fewer than the picks need.
    #[serde(alias = "pool_size")]
    pub pool_size: u8,
    /// Seconds for each pick before the top card is taken for the team (3..=60).
    #[serde(alias = "pick_seconds")]
    pub pick_seconds: f64,
}

impl Default for Draft {
    fn default() -> Draft {
        Draft {
            enabled: false,
            picks: 3,
            pool_size: 10,
            pick_seconds: 12.0,
        }
    }
}

/// Leaders (#715): at match start each team is dealt a leader card at random.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct Leaders {
    /// Deal leaders at all.
    pub enabled: bool,
    /// Leader ids to deal from; empty = every loaded leader.
    pub pool: Vec<String>,
}

/// Crafting (ADR 0005): salvage drops and recipes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct Crafting {
    /// Salvage drops and crafting are on.
    pub enabled: bool,
    /// Scales every drop chance, `0..=5`.
    #[serde(alias = "drop_rate")]
    pub drop_rate: f64,
    /// Salvage a fallen mole drops from its team's pouch, `0..=20`.
    #[serde(alias = "death_drop")]
    pub death_drop: u8,
    /// Crafts allowed per turn, `0..=10`.
    #[serde(alias = "per_turn")]
    pub per_turn: u8,
    /// Recipe ids allowed (empty = all).
    pub recipes: Vec<String>,
    /// Salvage every team starts with, by kind (`0..=99` each).
    #[serde(alias = "starting_salvage")]
    pub starting_salvage: BTreeMap<String, u8>,
    /// Chance a crate holds salvage instead, `0..=1`.
    #[serde(alias = "crate_salvage_chance")]
    pub crate_salvage_chance: f64,
}

impl Default for Crafting {
    fn default() -> Self {
        Crafting {
            enabled: false,
            drop_rate: 1.0,
            death_drop: 2,
            per_turn: 1,
            recipes: Vec::new(),
            starting_salvage: BTreeMap::new(),
            crate_salvage_chance: 0.15,
        }
    }
}

/// Vehicles (§9.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct Vehicles {
    /// Vehicles appear at all.
    pub enabled: bool,
    /// Allowed vehicle kinds (empty = all).
    #[serde(alias = "allowed_kinds")]
    pub allowed_kinds: Vec<String>,
    /// Fuel multiplier.
    #[serde(alias = "fuel_scale")]
    pub fuel_scale: f64,
    /// Riders keep their vehicle between turns.
    #[serde(alias = "persist_between_turns")]
    pub persist_between_turns: bool,
    /// Per-kind stat overrides, by vehicle id (§7.4 for vehicles; see
    /// `Content::for_match`).
    pub overrides: BTreeMap<String, VehicleOverride>,
}

impl Default for Vehicles {
    fn default() -> Self {
        Vehicles {
            enabled: false,
            allowed_kinds: Vec::new(),
            fuel_scale: 1.0,
            persist_between_turns: false,
            overrides: BTreeMap::new(),
        }
    }
}

/// One vehicle kind's overrides in a scheme. Every field is optional; a field that doesn't
/// apply to the kind (e.g. `jump` on a tank) is an error.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct VehicleOverride {
    /// Hit points.
    pub health: Option<f64>,
    /// Multiplier on explosive damage it takes.
    #[serde(alias = "damage_scale")]
    pub damage_scale: Option<f64>,
    /// Fuel, ticks (0 = needs none).
    #[serde(alias = "fuel_ticks")]
    pub fuel_ticks: Option<u32>,
    /// Movement speed, px/tick: driving, walking, swimming or drilling speed, or a
    /// helicopter's top speed.
    pub speed: Option<f64>,
    /// Jump speed, px/tick (walkers only).
    pub jump: Option<f64>,
}

/// How the next worm is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum WormSelect {
    /// Each team's worms in order.
    #[default]
    Sequential,
    /// Random worm each turn.
    Random,
    /// The player picks.
    Manual,
}

/// Everything else (§14 `misc`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct Misc {
    /// Worms cannot move; only aim and fire.
    #[serde(alias = "artillery_mode")]
    pub artillery_mode: bool,
    /// Which mole plays next (`wormSelect` before #403).
    #[serde(alias = "mole_select", alias = "worm_select", alias = "wormSelect")]
    pub mole_select: WormSelect,
    /// Teams place their moles before the first turn.
    #[serde(
        alias = "place_moles_manually",
        alias = "place_worms_manually",
        alias = "placeWormsManually"
    )]
    pub place_moles_manually: bool,
    /// Weapons hurt your own team.
    #[serde(alias = "friendly_fire")]
    pub friendly_fire: bool,
    /// Dead worms leave their ammo for others.
    #[serde(alias = "donor_cards")]
    pub donor_cards: bool,
    /// A mole that falls into the sea is put back on the nearest land instead of drowning
    /// (#523); leaving the map still kills.
    #[serde(alias = "anti_sink")]
    pub anti_sink: bool,
    /// Moles bump into each other (#573): one can't walk through another, a falling one
    /// slides off another's head, and one thrown hard knocks the one it hits.
    #[serde(alias = "mole_collision", alias = "wormCollision")]
    pub mole_collision: bool,
    /// Red flecks when a mole is hit (#523). Presentation only.
    pub blood: bool,
    /// A mole out of health stays in the world until the turn is over, can still be thrown
    /// about or into the sea, then blows itself up, perhaps taking others with it (#519).
    /// Off, moles die the moment their health runs out.
    #[serde(alias = "deferred_death")]
    pub deferred_death: bool,
    /// Save a replay when the match ends.
    #[serde(alias = "replay_auto_save")]
    pub replay_auto_save: bool,
    /// Players may show the trajectory hint (C): a dotted arc of the shot (#257).
    #[serde(alias = "trajectory_hint")]
    pub trajectory_hint: bool,
    /// Fire burns the ground itself (#532's "Tinderbox"): soil, sand and snow catch like
    /// wood (§7.3, #689).
    #[serde(alias = "everything_burns")]
    pub everything_burns: bool,
}

impl Default for Misc {
    fn default() -> Self {
        Misc {
            artillery_mode: false,
            mole_select: WormSelect::Sequential,
            place_moles_manually: false,
            friendly_fire: true,
            donor_cards: false,
            anti_sink: false,
            mole_collision: true,
            blood: true,
            deferred_death: true,
            replay_auto_save: true,
            trajectory_hint: false,
            everything_burns: false,
        }
    }
}

/// Per-weapon override (§7.4). Absent fields keep the weapon's value.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct WeaponOverride {
    /// Starting ammo.
    pub ammo: Option<Ammo>,
    /// Set every explosion's centre damage, HP (applied before `damageScale`).
    pub damage: Option<f64>,
    /// Multiply every damage amount (explosions, status effects, beams; not heals).
    /// Reaches the weapon's fragments and blasts too (see [`apply_layers`]).
    #[serde(alias = "damage_scale")]
    pub damage_scale: Option<f64>,
    /// Multiply every effect radius (explosion, crater, push, status). Reaches the weapon's
    /// fragments and blasts too.
    #[serde(alias = "radius_scale")]
    pub radius_scale: Option<f64>,
    /// Maximum charge power, `0..=1` (charge weapons only).
    pub power: Option<f64>,
    /// Turns before the weapon becomes available.
    #[serde(alias = "delay_turns")]
    pub delay_turns: Option<u32>,
    /// Crate weight, `0..=1`.
    #[serde(alias = "crate_probability")]
    pub crate_probability: Option<f64>,
    /// Uses per turn.
    #[serde(alias = "uses_per_turn")]
    pub uses_per_turn: Option<u32>,
    /// Whether using it ends the turn.
    #[serde(alias = "ends_turn")]
    pub ends_turn: Option<bool>,
    /// Default fuse, seconds (fused weapons only).
    #[serde(alias = "fuse_seconds")]
    pub fuse_seconds: Option<f64>,
    /// Wind factor of the launched body (projectile weapons only).
    #[serde(alias = "wind_factor")]
    pub wind_factor: Option<f64>,
    /// Bomblets per cluster (cluster weapons only).
    #[serde(alias = "cluster_count")]
    pub cluster_count: Option<u32>,
    /// Homing strength (homing weapons only).
    #[serde(alias = "homing_strength")]
    pub homing_strength: Option<f64>,
}

impl WeaponOverride {
    /// Apply to `w`. Returns the names of fields that do not apply to this weapon (e.g.
    /// `fuseSeconds` on an unfused weapon), which the validator reports as errors.
    pub fn apply(&self, w: &mut WeaponDef) -> Vec<&'static str> {
        let mut misfit = Vec::new();
        if let Some(a) = self.ammo {
            w.ammo = a;
        }
        if let Some(d) = self.delay_turns {
            w.delay_turns = d;
        }
        if let Some(p) = self.crate_probability {
            w.crate_probability = p;
        }
        if let Some(u) = self.uses_per_turn {
            w.uses_per_turn = u;
        }
        if let Some(e) = self.ends_turn {
            w.ends_turn = e;
        }
        if let Some(p) = self.power {
            match &mut w.charge {
                Some(c) => c.max_power = p,
                None => misfit.push("power"),
            }
        }
        if let Some(s) = self.fuse_seconds {
            match &mut w.fuse {
                Some(f) => f.seconds = s,
                None => misfit.push("fuseSeconds"),
            }
        }
        if let Some(wf) = self.wind_factor {
            match projectile_mut(&mut w.launch) {
                Some(p) => p.wind_factor = wf,
                None => misfit.push("windFactor"),
            }
        }
        let mut explosions = 0;
        let mut clusters = 0;
        let mut homing = 0;
        if let Some(ImpactBehaviour::Cluster { count, .. }) =
            projectile_mut(&mut w.launch).map(|p| &mut p.impact)
        {
            clusters += 1;
            if let Some(n) = self.cluster_count {
                *count = n;
            }
        }
        for e in &mut w.effects {
            match e {
                EffectSpec::Explosion(x) => {
                    explosions += 1;
                    if let Some(d) = self.damage {
                        x.damage = d;
                    }
                    if let Some(s) = self.damage_scale {
                        x.damage *= s;
                    }
                    if let Some(s) = self.radius_scale {
                        x.radius_px *= s;
                        x.terrain_radius_px *= s;
                    }
                }
                EffectSpec::Burn(st) | EffectSpec::Poison(st) | EffectSpec::Freeze(st) => {
                    if let Some(s) = self.damage_scale {
                        st.amount *= s;
                    }
                    if let Some(s) = self.radius_scale {
                        st.radius_px *= s;
                    }
                }
                EffectSpec::Push(p) => {
                    if let Some(s) = self.radius_scale {
                        p.radius_px *= s;
                    }
                }
                // A beam is damage; a heal is not, so `damageScale` leaves heals alone.
                EffectSpec::Beam(b) => {
                    if let Some(s) = self.damage_scale {
                        b.damage_per_tick *= s;
                    }
                }
                EffectSpec::Cluster(c) => {
                    clusters += 1;
                    if let Some(n) = self.cluster_count {
                        c.count = n;
                    }
                }
                EffectSpec::Homing(h) => {
                    homing += 1;
                    if let Some(s) = self.homing_strength {
                        h.strength = s;
                    }
                }
                _ => {}
            }
        }
        if self.damage.is_some() && explosions == 0 {
            misfit.push("damage");
        }
        if self.cluster_count.is_some() && clusters == 0 {
            misfit.push("clusterCount");
        }
        if self.homing_strength.is_some() && homing == 0 {
            misfit.push("homingStrength");
        }
        misfit
    }
}

fn projectile_mut(l: &mut LaunchKind<f64>) -> Option<&mut crate::weapon::ProjectileSpec<f64>> {
    match l {
        LaunchKind::Projectile(p) | LaunchKind::Placed(p) => Some(p),
        LaunchKind::AirStrike(a) => Some(&mut a.projectile),
        _ => None,
    }
}

/// One override layer: weapon id → override.
pub type OverrideLayer = BTreeMap<String, WeaponOverride>;

/// Apply override `layers` in order to a copy of `base`. Errors (unknown weapon ids,
/// fields that do not fit a weapon) are reported with `<layer>.<weaponId>.<field>` paths.
///
/// **Fragments and blasts (#174).** A weapon's damage and radius overrides also reach the
/// weapons it runs (`Cluster` effects and impacts, `SpawnEntity` blasts), recursively: its
/// `damageScale` and `radiusScale`, and an absolute `damage` as the ratio it changed the
/// weapon's first explosion by. Children can be shared (`cluster_fragment` by cluster bomb
/// and mortar, `mine_blast` by every mine), so the parent gets a private copy,
/// `~<parent>/<child>`. `~` sorts after every letter, so the copies go at the end of the
/// weapon table and shipped `WeaponId`s don't move. A child with its own override in the
/// same layer keeps just that one, whatever the iteration order.
pub fn apply_layers(
    base: &[WeaponDef],
    layers: &[(&str, &OverrideLayer)],
) -> (Vec<WeaponDef>, Report) {
    let mut out: Vec<WeaponDef> = base.to_vec();
    let mut r = Report::default();
    for (name, layer) in layers {
        for (id, ov) in layer.iter() {
            let Some(i) = out.iter().position(|w| &w.id == id) else {
                r.errors.push(Issue {
                    path: format!("{name}.{id}"),
                    message: format!("unknown weapon {id:?}"),
                });
                continue;
            };
            let before = first_explosion(&out[i]);
            for field in ov.apply(&mut out[i]) {
                r.errors.push(Issue {
                    path: format!("{name}.{id}.{field}"),
                    message: String::from("does not apply to this weapon"),
                });
            }
            let absolute = match (ov.damage, before) {
                (Some(d), Some(b)) if b > 0.0 => d / b,
                _ => 1.0,
            };
            let damage = absolute * ov.damage_scale.unwrap_or(1.0);
            let radius = ov.radius_scale.unwrap_or(1.0);
            if damage != 1.0 || radius != 1.0 {
                propagate(&mut out, i, damage, radius, layer, 0);
            }
        }
    }
    r.ok = r.errors.is_empty();
    (out, r)
}

/// The centre damage of `w`'s first explosion.
fn first_explosion(w: &WeaponDef) -> Option<f64> {
    w.effects.iter().find_map(|e| match e {
        EffectSpec::Explosion(x) => Some(x.damage),
        _ => None,
    })
}

/// The weapon ids `w` runs, mutably (to repoint them at private copies).
fn child_refs(w: &mut WeaponDef) -> Vec<&mut String> {
    let mut out = Vec::new();
    if let Some(ImpactBehaviour::Cluster { spawn, .. }) =
        projectile_mut(&mut w.launch).map(|p| &mut p.impact)
    {
        out.push(spawn);
    }
    for e in &mut w.effects {
        match e {
            EffectSpec::Cluster(c) => out.push(&mut c.spawn),
            EffectSpec::SpawnEntity(sp) => out.push(&mut sp.blast),
            _ => {}
        }
    }
    out
}

/// Scale the children of `out[parent]` by `damage` and `radius`, on private copies; see
/// [`apply_layers`]. Depth-limited (validation already rejects cycles).
fn propagate(
    out: &mut Vec<WeaponDef>,
    parent: usize,
    damage: f64,
    radius: f64,
    layer: &OverrideLayer,
    depth: u32,
) {
    if depth >= 4 {
        return;
    }
    let pid = out[parent].id.clone();
    let mut refs: Vec<String> = child_refs(&mut out[parent])
        .into_iter()
        .map(|s| s.clone())
        .collect();
    refs.dedup();
    for child in refs {
        let base_id = String::from(child.rsplit('/').next().unwrap_or(&child));
        if layer.contains_key(&child) || layer.contains_key(&base_id) {
            continue; // its own override wins
        }
        let private = format!("~{pid}/{base_id}");
        let at = match out.iter().position(|w| w.id == private) {
            Some(i) => i, // already this parent's copy (an earlier layer)
            None => {
                let Some(src) = out.iter().position(|w| w.id == child) else {
                    continue; // unknown: validation reports it
                };
                let mut copy = out[src].clone();
                copy.id = private.clone();
                out.push(copy);
                out.len() - 1
            }
        };
        for r in child_refs(&mut out[parent]) {
            if *r == child {
                *r = private.clone();
            }
        }
        let scale = WeaponOverride {
            damage_scale: (damage != 1.0).then_some(damage),
            radius_scale: (radius != 1.0).then_some(radius),
            ..WeaponOverride::default()
        };
        let _ = scale.apply(&mut out[at]);
        propagate(out, at, damage, radius, layer, depth + 1);
    }
}

/// What the sim reads from a scheme, in fixed point (the rest is for systems that have not
/// landed yet; it is still covered by the scheme hash).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemeRules {
    /// Worms per team.
    pub worms_per_team: u8,
    /// Starting health per worm, HP.
    pub worm_health: Fx,
    /// Aiming time per turn, ticks.
    pub turn_ticks: u32,
    /// Retreat time, ticks.
    pub retreat_ticks: u32,
    /// Ready hand-over, ticks (#263).
    pub ready_ticks: u32,
    /// Pause between turns, ticks (#342).
    pub interlude_ticks: u32,
    /// Gravity multiplier.
    pub gravity: Fx,
    /// Wind range, `0..=1`.
    pub wind_range: Fx,
    /// Wind drift per step, `0..=1`.
    pub wind_drift: Fx,
    /// Fall damage multiplier.
    pub fall_damage_scale: Fx,
    /// Knockback multiplier (#574).
    pub knockback_scale: Fx,
    /// Crafting is on (ADR 0005).
    pub craft_enabled: bool,
    /// Drop chance scale.
    pub craft_drop_rate: Fx,
    /// Salvage a fallen mole drops from its team's pouch.
    pub craft_death_drop: u8,
    /// Crafts per turn.
    pub craft_per_turn: u8,
    /// Chance a crate holds salvage.
    pub craft_crate_chance: Fx,
    /// Step height, px.
    pub max_step_px: u8,
    /// Mine fuse once triggered, ticks.
    pub mine_fuse_ticks: u32,
    /// Chance a triggered mine is a dud, `0..=1`.
    pub mine_dud_chance: Fx,
    /// Mine trigger radius, px.
    pub mine_trigger_px: Fx,
    /// Crate drop chance per turn end.
    pub crate_rate: Fx,
    /// HP in a health crate.
    pub crate_health: Fx,
    /// Chance a crate is a trap.
    pub crate_trap_chance: Fx,
    /// Environment weights by event id (§8.3), id order.
    pub env_weights: Vec<(String, Fx)>,
}

fn fx(path: &str, v: f64, r: &mut Report) -> Fx {
    crate::fixed::decimal_to_fx(v).unwrap_or_else(|e| {
        r.errors.push(Issue {
            path: String::from(path),
            message: format!("{e}"),
        });
        Fx::ZERO
    })
}

/// Seconds → ticks (60/s), rounded to the nearest tick.
fn ticks(path: &str, s: f64, r: &mut Report) -> u32 {
    (fx(path, s, r) * 60).round_int().clamp(0, u32::MAX as i64) as u32
}

impl Scheme {
    /// The sim-facing rules (run [`validate_scheme`] first).
    pub fn rules(&self) -> Result<SchemeRules, Report> {
        let mut r = Report::default();
        let id = &self.id;
        let out = SchemeRules {
            worms_per_team: self.rules.moles_per_team,
            worm_health: fx(
                &format!("{id}.match.moleHealth"),
                self.rules.mole_health,
                &mut r,
            ),
            turn_ticks: ticks(
                &format!("{id}.match.turnTimeS"),
                self.rules.turn_time_s,
                &mut r,
            ),
            retreat_ticks: ticks(
                &format!("{id}.match.retreatTimeS"),
                self.rules.retreat_time_s,
                &mut r,
            ),
            ready_ticks: ticks(
                &format!("{id}.match.readyTimeS"),
                self.rules.ready_time_s,
                &mut r,
            ),
            interlude_ticks: ticks(
                &format!("{id}.match.turnGapS"),
                self.rules.turn_gap_s,
                &mut r,
            ),
            gravity: fx(
                &format!("{id}.physics.gravity"),
                self.physics.gravity,
                &mut r,
            ),
            wind_range: fx(
                &format!("{id}.physics.windRange"),
                self.physics.wind_range,
                &mut r,
            ),
            wind_drift: fx(
                &format!("{id}.physics.windDrift"),
                self.physics.wind_drift,
                &mut r,
            ),
            fall_damage_scale: fx(
                &format!("{id}.physics.fallDamageScale"),
                self.physics.fall_damage_scale,
                &mut r,
            ),
            craft_enabled: self.crafting.enabled,
            craft_drop_rate: fx(
                &format!("{id}.crafting.dropRate"),
                self.crafting.drop_rate,
                &mut r,
            ),
            craft_death_drop: self.crafting.death_drop,
            craft_per_turn: self.crafting.per_turn,
            craft_crate_chance: fx(
                &format!("{id}.crafting.crateSalvageChance"),
                self.crafting.crate_salvage_chance,
                &mut r,
            ),
            knockback_scale: fx(
                &format!("{id}.physics.knockbackScale"),
                self.physics.knockback_scale,
                &mut r,
            ),
            max_step_px: self.physics.max_step_px,
            mine_fuse_ticks: ticks(
                &format!("{id}.mines.fuseSeconds"),
                self.mines.fuse_seconds,
                &mut r,
            ),
            mine_dud_chance: fx(
                &format!("{id}.mines.dudChance"),
                self.mines.dud_chance,
                &mut r,
            ),
            mine_trigger_px: fx(
                &format!("{id}.mines.triggerRadiusPx"),
                self.mines.trigger_radius_px,
                &mut r,
            ),
            crate_rate: fx(&format!("{id}.crates.rate"), self.crates.rate, &mut r),
            crate_health: fx(
                &format!("{id}.crates.healthAmount"),
                self.crates.health_amount,
                &mut r,
            ),
            crate_trap_chance: fx(
                &format!("{id}.crates.trapChance"),
                self.crates.trap_chance,
                &mut r,
            ),
            env_weights: self
                .environment
                .weights
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        fx(&format!("{id}.environment.weights.{k}"), *v, &mut r),
                    )
                })
                .collect(),
        };
        if r.errors.is_empty() {
            Ok(out)
        } else {
            Err(r)
        }
    }
}

/// Validate a scheme against the base weapons it will override. The scheme editor and
/// `POST /schemes/validate` use this (§11.5, §13.4).
pub fn validate_scheme(s: &Scheme, base: &[WeaponDef]) -> Report {
    struct E<'a> {
        id: &'a str,
        r: Report,
    }
    impl E<'_> {
        fn err(&mut self, field: &str, msg: String) {
            self.r.errors.push(Issue {
                path: format!("{}.{field}", self.id),
                message: msg,
            });
        }
        fn range(&mut self, field: &str, x: f64, lo: f64, hi: f64) {
            if !(lo..=hi).contains(&x) {
                self.err(field, format!("{x} is outside {lo}..={hi}"));
            }
        }
    }
    let mut e = E {
        id: if s.id.is_empty() { "<no id>" } else { &s.id },
        r: Report::default(),
    };
    let valid_id = {
        let mut c = s.id.chars();
        matches!(c.next(), Some('a'..='z')) && c.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
    };
    if !valid_id {
        e.err(
            "id",
            String::from("must be snake_case: a-z first, then a-z, 0-9, _"),
        );
    }
    let m = &s.rules;
    e.range("match.teams", m.teams as f64, 2.0, 8.0);
    e.range("match.molesPerTeam", m.moles_per_team as f64, 1.0, 8.0);
    e.range("match.moleHealth", m.mole_health, 1.0, 10_000.0);
    if let Some(p) = m.team_health_pool {
        e.range("match.teamHealthPool", p, 1.0, 80_000.0);
    }
    e.range("match.turnTimeS", m.turn_time_s, 1.0, 600.0);
    e.range("match.retreatTimeS", m.retreat_time_s, 0.0, 60.0);
    e.range("match.readyTimeS", m.ready_time_s, 0.0, 30.0);
    e.range("map.pipes", f64::from(s.map.pipes), 0.0, 3.0);
    e.range("map.trees", f64::from(s.map.trees), 0.0, 12.0);
    let d = &s.draft;
    e.range("draft.picks", f64::from(d.picks), 1.0, 8.0);
    e.range("draft.poolSize", f64::from(d.pool_size), 2.0, 24.0);
    e.range("draft.pickSeconds", d.pick_seconds, 3.0, 60.0);
    e.range("match.turnGapS", m.turn_gap_s, 0.0, 10.0);
    e.range(
        "match.roundTimeLimitMin",
        m.round_time_limit_min,
        0.0,
        600.0,
    );
    e.range(
        "suddenDeath.waterRisePxPerTurn",
        s.sudden_death.water_rise_px_per_turn,
        0.0,
        512.0,
    );
    let p = &s.physics;
    e.range("physics.gravity", p.gravity, 0.05, 5.0);
    e.range("physics.windRange", p.wind_range, 0.0, 1.0);
    e.range("physics.windDrift", p.wind_drift, 0.0, 1.0);
    e.range("physics.fallDamageScale", p.fall_damage_scale, 0.0, 10.0);
    e.range("physics.knockbackScale", p.knockback_scale, 0.0, 5.0);
    e.range("physics.maxStepPx", p.max_step_px as f64, 0.0, 32.0);
    e.range("physics.frictionScale", p.friction_scale, 0.0, 10.0);
    let k = &s.crafting;
    e.range("crafting.dropRate", k.drop_rate, 0.0, 5.0);
    e.range("crafting.deathDrop", k.death_drop as f64, 0.0, 20.0);
    e.range("crafting.perTurn", k.per_turn as f64, 0.0, 10.0);
    e.range(
        "crafting.crateSalvageChance",
        k.crate_salvage_chance,
        0.0,
        1.0,
    );
    for (kind, n) in &k.starting_salvage {
        e.range(
            &format!("crafting.startingSalvage.{kind}"),
            *n as f64,
            0.0,
            99.0,
        );
    }
    let c = &s.crates;
    e.range("crates.rate", c.rate, 0.0, 1.0);
    e.range("crates.healthAmount", c.health_amount, 0.0, 10_000.0);
    e.range("crates.trapChance", c.trap_chance, 0.0, 1.0);
    e.range(
        "crates.vehicleCrateChance",
        c.vehicle_crate_chance,
        0.0,
        1.0,
    );
    e.range("crates.utilityChance", c.utility_chance, 0.0, 1.0);
    e.range("crates.fuelChance", c.fuel_chance, 0.0, 1.0);
    e.range("crates.underdog", c.underdog, 0.0, 1.0);
    for (i, t) in c.tiers.iter().enumerate() {
        for (k, v) in &t.scale {
            let at = format!("crates.tiers[{i}].scale.{k}");
            e.range(&at, *v, 0.0, 20.0);
            if crate::modifier::category_of(k).is_none() && !base.iter().any(|w| w.id == *k) {
                e.err(&at, format!("{k:?} is neither a weapon nor a category"));
            }
        }
    }
    e.range(
        "suddenDeath.stormPxPerTurn",
        s.sudden_death.storm_px_per_turn,
        0.0,
        1024.0,
    );
    e.range(
        "suddenDeath.collapsePxPerTurn",
        s.sudden_death.collapse_px_per_turn,
        0.0,
        512.0,
    );
    e.range("environment.ramp", s.environment.ramp, 0.0, 1.0);
    e.range("map.objectDensity", s.map.object_density, 0.0, 1.0);
    e.range("mines.fuseSeconds", s.mines.fuse_seconds, 0.0, 5.0);
    e.range("mines.dudChance", s.mines.dud_chance, 0.0, 1.0);
    e.range(
        "mines.triggerRadiusPx",
        s.mines.trigger_radius_px,
        1.0,
        256.0,
    );
    let env = &s.environment;
    if env.events_per_match.0 > env.events_per_match.1 {
        e.err(
            "environment.eventsPerMatch",
            String::from("min exceeds max"),
        );
    }
    for (k, w) in &env.weights {
        e.range(&format!("environment.weights.{k}"), *w, 0.0, 100.0);
    }
    e.range("ai.difficulty", s.ai.difficulty as f64, 1.0, 5.0);
    e.range("vehicles.fuelScale", s.vehicles.fuel_scale, 0.0, 10.0);
    for (vid, o) in &s.vehicles.overrides {
        let at = |f: &str| format!("vehicles.overrides.{vid}.{f}");
        if let Some(v) = o.health {
            e.range(&at("health"), v, 1.0, 2000.0);
        }
        if let Some(v) = o.damage_scale {
            e.range(&at("damageScale"), v, 0.0, 10.0);
        }
        if let Some(v) = o.fuel_ticks {
            e.range(&at("fuelTicks"), v as f64, 0.0, 36_000.0);
        }
        if let Some(v) = o.speed {
            e.range(&at("speed"), v, 0.05, 16.0);
        }
        if let Some(v) = o.jump {
            e.range(&at("jump"), v, 0.5, 12.0);
        }
    }
    for (wid, o) in &s.weapons {
        if let Some(v) = o.damage_scale {
            e.range(&format!("weapons.{wid}.damageScale"), v, 0.0, 100.0);
        }
        if let Some(v) = o.radius_scale {
            e.range(&format!("weapons.{wid}.radiusScale"), v, 0.0, 100.0);
        }
    }
    let known: alloc::collections::BTreeSet<&str> = base.iter().map(|w| w.id.as_str()).collect();
    for x in &c.exclusions {
        if !known.contains(x.as_str()) {
            e.err("crates.exclusions", format!("unknown weapon {x:?}"));
        }
    }
    let id = e.id;
    let mut r = e.r;
    // Overrides: apply, then validate the result exactly like shipped content.
    let label = format!("{id}.weapons");
    let (weapons, layer_report) = apply_layers(base, &[(&label, &s.weapons)]);
    r.merge(layer_report);
    if r.errors.is_empty() {
        let mut after = crate::validate::validate_weapons(&weapons);
        for i in after.errors.iter_mut().chain(after.warnings.iter_mut()) {
            i.path = format!("{label}: {}", i.path);
        }
        // Base content warnings are not this scheme's business; only report new findings.
        let base_report = crate::validate::validate_weapons(base);
        after.warnings.retain(|w| {
            !base_report
                .warnings
                .iter()
                .any(|b| w.path.ends_with(&b.path) && w.message == b.message)
        });
        // `ammo: Limited(0)` set by this scheme means "crates only" on purpose.
        after.warnings.retain(|w| {
            !s.weapons
                .iter()
                .any(|(wid, o)| o.ammo.is_some() && w.path.ends_with(&format!(" {wid}.ammo")))
        });
        after.balance_hints.clear();
        r.merge(after);
    }
    r.ok = r.errors.is_empty();
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::weapon::*;
    use crate::Content;

    fn grenade() -> WeaponDef {
        let mut w = crate::tests::bazooka();
        w.id = "grenade".into();
        w.fuse = Some(Fuse {
            seconds: 3.0,
            adjustable: true,
        });
        w
    }

    fn content() -> Content {
        Content::build(&[crate::tests::bazooka(), grenade()])
            .expect("ok")
            .0
    }

    fn explosion(c: &Content, id: &str) -> (Fx, Fx) {
        let w = c.weapons.get(c.weapons.id_of(id).expect(id)).expect(id);
        match &w.effects[0] {
            EffectSpec::Explosion(x) => (x.damage, x.radius_px),
            _ => unreachable!(),
        }
    }

    #[test]
    fn layers_apply_in_order_scheme_then_lobby() {
        let base = content();
        let mut s = Scheme {
            id: "test".into(),
            ..Scheme::default()
        };
        s.weapons.insert(
            "bazooka".into(),
            WeaponOverride {
                damage: Some(60.0),
                damage_scale: Some(0.5),
                radius_scale: Some(2.0),
                ..Default::default()
            },
        );
        let m = base.for_match(&s, None).expect("builds");
        assert_eq!(
            explosion(&m, "bazooka"),
            (Fx::from_int(30), Fx::from_int(88))
        );
        // Lobby wins over the scheme; the untouched weapon is unchanged.
        let mut lobby = OverrideLayer::new();
        lobby.insert(
            "bazooka".into(),
            WeaponOverride {
                damage: Some(10.0),
                ammo: Some(Ammo::Limited(3)),
                ..Default::default()
            },
        );
        let l = base.for_match(&s, Some(&lobby)).expect("builds");
        let bz = l
            .weapons
            .get(l.weapons.id_of("bazooka").expect("b"))
            .expect("b");
        assert_eq!(bz.ammo, Ammo::Limited(3));
        assert_eq!(explosion(&l, "bazooka").0, Fx::from_int(10));
        assert_eq!(explosion(&l, "grenade"), explosion(&base, "grenade"));
        // Hashes: deterministic, and sensitive to every layer.
        assert_eq!(
            base.for_match(&s, None).expect("ok").scheme_hash(),
            m.scheme_hash()
        );
        assert_ne!(m.scheme_hash(), l.scheme_hash());
        assert_ne!(m.scheme_hash(), 0);
        assert_eq!(m.hash, base.hash, "content hash is the base content's");
        assert_eq!(base.scheme_hash(), 0);
    }

    #[test]
    fn rules_resolve_to_ticks_and_fixed_point() {
        let mut s = Scheme {
            id: "fast".into(),
            ..Scheme::default()
        };
        s.rules.turn_time_s = 20.5;
        s.physics.gravity = 0.5;
        let r = s.rules().expect("ok");
        assert_eq!(r.turn_ticks, 1230);
        assert_eq!(r.retreat_ticks, 180);
        assert_eq!(r.gravity, Fx::HALF);
        assert_eq!(r.worm_health, Fx::from_int(100));
    }

    #[test]
    fn bad_overrides_and_ranges_are_errors_with_paths() {
        let base = content();
        let mut s = Scheme {
            id: "bad".into(),
            ..Scheme::default()
        };
        s.physics.wind_range = 2.0;
        s.crates.exclusions.push("nuke".into());
        s.weapons.insert(
            "bazooka".into(),
            WeaponOverride {
                fuse_seconds: Some(2.0), // the bazooka has no fuse
                ..Default::default()
            },
        );
        s.weapons.insert("laser".into(), WeaponOverride::default());
        let r = validate_scheme(&s, &base.defs);
        let paths: Vec<&str> = r.errors.iter().map(|i| i.path.as_str()).collect();
        assert!(paths.contains(&"bad.physics.windRange"), "{paths:?}");
        assert!(paths.contains(&"bad.crates.exclusions"), "{paths:?}");
        assert!(
            paths.contains(&"bad.weapons.bazooka.fuseSeconds"),
            "{paths:?}"
        );
        assert!(paths.contains(&"bad.weapons.laser"), "{paths:?}");
        assert!(base.for_match(&s, None).is_err());
        // An override pushing a weapon out of range is caught by the weapon validator.
        let mut s = Scheme {
            id: "huge".into(),
            ..Scheme::default()
        };
        s.weapons.insert(
            "grenade".into(),
            WeaponOverride {
                fuse_seconds: Some(99.0),
                ..Default::default()
            },
        );
        let r = validate_scheme(&s, &base.defs);
        assert_eq!(r.errors.len(), 1, "{:?}", r.errors);
        assert!(
            r.errors[0].path.ends_with("grenade.fuse.seconds"),
            "{:?}",
            r.errors
        );
    }

    #[test]
    fn schemes_roundtrip_json_and_sparse_ron() {
        let s: Scheme = crate::load::parse_scheme(
            r#"Scheme(id: "x", physics: (gravity: 0.5), weapons: { "bazooka": (damage: 50.0) })"#,
        )
        .expect("sparse RON with implicit Some");
        assert_eq!(s.physics.gravity, 0.5);
        assert_eq!(s.physics.max_step_px, 7, "untouched fields default");
        assert_eq!(s.weapons["bazooka"].damage, Some(50.0));
        let json = serde_json::to_string(&s).expect("json");
        assert!(
            json.contains("\"match\""),
            "camelCase + `match` section: {json}"
        );
        let back: Scheme = serde_json::from_str(&json).expect("back");
        assert_eq!(back, s);
    }
}
