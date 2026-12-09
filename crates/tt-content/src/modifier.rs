//! Match modifiers (#532): a roll of rule changes before a match, so no two matches with
//! one scheme play alike.
//!
//! A modifier is content (`content/modifiers/<id>.ron`): a name, a line on what it does, an
//! icon and a typed [`Patch`] onto the scheme. The host rolls them from the match seed
//! ([`roll`], its own stream of a splitmix generator, never the sim's RNG) or the player
//! picks them, and [`apply`] patches the scheme before the match content is built. The
//! patched scheme travels in the replay header like any scheme, so peers and replays get it
//! without the modifier files: modifiers are setup, not part of the content hash.
//!
//! `tags` and `excludes` keep pairs apart that make no sense together (two gravity changes,
//! "no free weapons" with "free-for-all"): a roll never picks a modifier whose tags another
//! picked one excludes, or the other way round.

use crate::scheme::{Scheme, SuddenDeathMode, WeaponOverride};
use crate::validate::{Issue, Report};
use crate::weapon::{Ammo, Category, LaunchKind, Tag, WeaponDef};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

/// One modifier.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Modifier {
    /// Stable id, `snake_case`; the file stem.
    pub id: String,
    /// Display name.
    pub name: String,
    /// One line on what changes.
    pub description: String,
    /// HUD icon (an atlas region).
    #[serde(default)]
    pub icon: String,
    /// What it is, for exclusions (`gravity`, `ammo`, `crates`, …).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Tags it can't be rolled with.
    #[serde(default)]
    pub excludes: Vec<String>,
    /// The change.
    pub patch: Patch,
}

/// Every free (infinite) weapon but these stays free under `freeWeapons: Some(n)`.
const ALWAYS_FREE: [&str; 2] = ["bazooka", "pass_turn"];

/// A typed change to a scheme. Absent fields change nothing. `…Scale` multiply the
/// scheme's value; the rest set it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct Patch {
    /// × gravity.
    pub gravity_scale: Option<f64>,
    /// × wind range.
    pub wind_scale: Option<f64>,
    /// Wind drift mid-turn.
    pub wind_drift: Option<f64>,
    /// × fall damage.
    pub fall_damage_scale: Option<f64>,
    /// × knockback.
    pub knockback_scale: Option<f64>,
    /// Ground friction.
    pub friction_scale: Option<f64>,
    /// × mole health.
    pub mole_health_scale: Option<f64>,
    /// Turn time, s.
    pub turn_time_s: Option<f64>,
    /// Crate rate.
    pub crate_rate: Option<f64>,
    /// Health crates heal this much.
    pub health_amount: Option<f64>,
    /// Chance a crate is a trap.
    pub trap_chance: Option<f64>,
    /// Chance a crate holds a vehicle.
    pub vehicle_crate_chance: Option<f64>,
    /// Sudden death after this many turns.
    pub sudden_death_turn: Option<u32>,
    /// Sudden death's kind.
    pub sudden_death_mode: Option<SuddenDeathMode>,
    /// × the round's time limit.
    pub round_time_scale: Option<f64>,
    /// Turn environment events on with this many a match.
    pub events_per_match: Option<(u32, u32)>,
    /// Event weights to add (turns events on).
    pub event_weights: BTreeMap<String, f64>,
    /// Fire burns the ground (`misc.everythingBurns`).
    pub everything_burns: Option<bool>,
    /// Draft weapons before the first turn (#716), this many picks per team.
    pub draft_picks: Option<u8>,
    /// Mines' dud chance.
    pub mine_dud_chance: Option<f64>,
    /// × the map's mines and barrels.
    pub object_density_scale: Option<f64>,
    /// × every weapon's damage.
    pub damage_scale: Option<f64>,
    /// × every weapon's blast radius.
    pub radius_scale: Option<f64>,
    /// Free weapons become this many a match (but the bazooka and pass).
    pub free_weapons: Option<u32>,
    /// Movement tools: only the rope, and it's free.
    pub rope_only: Option<bool>,
    /// Every weapon of these categories gets this ammo (`Super`, `Air`, …).
    pub category_ammo: BTreeMap<String, Ammo>,
    /// Every weapon of these categories gets this crate weight.
    pub category_crate_weight: BTreeMap<String, f64>,
    /// Per-weapon overrides, merged over the scheme's.
    pub weapons: BTreeMap<String, WeaponOverride>,
}

/// The category a crate-tier or modifier key names, if it names one.
pub fn category_of(name: &str) -> Option<Category> {
    use Category::*;
    [
        Projectile,
        Hitscan,
        Melee,
        Placed,
        Air,
        TerrainTool,
        Movement,
        Utility,
        Elemental,
        Super,
    ]
    .into_iter()
    .find(|c| category_name(*c) == name)
}

/// A category's key in crate tiers and modifiers (`super`, `terrainTool`, …).
pub fn category_name(c: Category) -> &'static str {
    match c {
        Category::Projectile => "projectile",
        Category::Hitscan => "hitscan",
        Category::Melee => "melee",
        Category::Placed => "placed",
        Category::Air => "air",
        Category::TerrainTool => "terrainTool",
        Category::Movement => "movement",
        Category::Utility => "utility",
        Category::Elemental => "elemental",
        Category::Super => "super",
    }
}

fn shown(w: &WeaponDef) -> bool {
    !w.tags.contains(&Tag::Fragment)
        && !w.tags.contains(&Tag::VehicleOnly)
        && !matches!(w.launch, LaunchKind::VehicleEntry(_))
}

/// `scheme` with `mods` applied in order, and their ids listed in `modifiers`.
pub fn apply(scheme: &Scheme, mods: &[&Modifier], defs: &[WeaponDef]) -> Scheme {
    let mut s = scheme.clone();
    for m in mods {
        let p = &m.patch;
        let mul = |v: &mut f64, k: Option<f64>| {
            if let Some(k) = k {
                *v *= k;
            }
        };
        mul(&mut s.physics.gravity, p.gravity_scale);
        mul(&mut s.physics.wind_range, p.wind_scale);
        s.physics.wind_range = s.physics.wind_range.min(1.0);
        mul(&mut s.physics.fall_damage_scale, p.fall_damage_scale);
        mul(&mut s.physics.knockback_scale, p.knockback_scale);
        mul(&mut s.rules.mole_health, p.mole_health_scale);
        if let (Some(pool), Some(k)) = (s.rules.team_health_pool.as_mut(), p.mole_health_scale) {
            *pool *= k;
        }
        mul(&mut s.rules.round_time_limit_min, p.round_time_scale);
        let set = |v: &mut f64, k: Option<f64>| {
            if let Some(k) = k {
                *v = k;
            }
        };
        set(&mut s.physics.wind_drift, p.wind_drift);
        set(&mut s.physics.friction_scale, p.friction_scale);
        set(&mut s.rules.turn_time_s, p.turn_time_s);
        set(&mut s.crates.rate, p.crate_rate);
        set(&mut s.crates.health_amount, p.health_amount);
        set(&mut s.crates.trap_chance, p.trap_chance);
        set(&mut s.crates.vehicle_crate_chance, p.vehicle_crate_chance);
        set(&mut s.mines.dud_chance, p.mine_dud_chance);
        if let Some(k) = p.object_density_scale {
            s.map.object_density = (s.map.object_density.max(0.1) * k).min(1.0);
        }
        if let Some(t) = p.sudden_death_turn {
            s.sudden_death.trigger_turn = t;
        }
        if let Some(mode) = p.sudden_death_mode {
            s.sudden_death.mode = mode;
        }
        if let Some(n) = p.events_per_match {
            s.environment.enabled = true;
            s.environment.events_per_match = n;
        }
        if !p.event_weights.is_empty() {
            s.environment.enabled = true;
            for (k, w) in &p.event_weights {
                s.environment.weights.insert(k.clone(), *w);
            }
        }
        if let Some(n) = p.draft_picks {
            s.draft.enabled = true;
            s.draft.picks = n.clamp(1, 8);
            s.draft.pool_size = s.draft.pool_size.max(n.clamp(1, 8) * 3).min(24);
        }
        if let Some(b) = p.everything_burns {
            s.misc.everything_burns = b;
        }
        if p.vehicle_crate_chance.is_some_and(|c| c > 0.0) {
            s.vehicles.enabled = true;
        }
        // Weapon-wide changes, over whatever the scheme says per weapon.
        for w in defs.iter().filter(|w| shown(w)) {
            let o = s.weapons.entry(w.id.clone()).or_default();
            // Supers are already map-sized; scaling them would only break them.
            let scaled = w.category != Category::Super;
            if let (Some(k), true) = (p.damage_scale, scaled) {
                o.damage_scale = Some(o.damage_scale.unwrap_or(1.0) * k);
            }
            if let (Some(k), true) = (p.radius_scale, scaled) {
                o.radius_scale = Some(o.radius_scale.unwrap_or(1.0) * k);
            }
            let ammo = o.ammo.unwrap_or(w.ammo);
            if let Some(n) = p.free_weapons {
                if ammo == Ammo::Infinite
                    && w.category != Category::Movement
                    && !ALWAYS_FREE.contains(&w.id.as_str())
                {
                    o.ammo = Some(Ammo::Limited(n));
                }
            }
            if p.rope_only == Some(true) && w.category == Category::Movement {
                o.ammo = Some(if w.id == "grapple_rope" {
                    Ammo::Infinite
                } else {
                    Ammo::Limited(0)
                });
            }
            if let Some(a) = p.category_ammo.get(category_name(w.category)) {
                o.ammo = Some(*a);
            }
            if let Some(c) = p.category_crate_weight.get(category_name(w.category)) {
                o.crate_probability = Some(*c);
            }
        }
        for (id, o) in &p.weapons {
            s.weapons.insert(id.clone(), o.clone());
        }
        // Drop the empty overrides the loop made.
        s.weapons.retain(|_, o| *o != WeaponOverride::default());
        s.modifiers.push(m.id.clone());
    }
    s
}

/// SplitMix64: the roll's own small generator, so it never touches the sim's streams.
fn splitmix(x: &mut u64) -> u64 {
    *x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Whether `a` and `b` may be rolled together.
pub fn compatible(a: &Modifier, b: &Modifier) -> bool {
    a.id != b.id
        && !a.excludes.iter().any(|t| b.tags.contains(t))
        && !b.excludes.iter().any(|t| a.tags.contains(t))
}

/// `n` modifiers (at most 3) for the match with `seed`, from `all` (in id order), never two
/// that exclude each other. The same seed always rolls the same.
pub fn roll(seed: u64, n: usize, all: &BTreeMap<String, Modifier>) -> Vec<&Modifier> {
    let mut x = seed ^ 0x6D6F_6469_6669_6572; // "modifier"
    let pool: Vec<&Modifier> = all.values().collect();
    let mut out: Vec<&Modifier> = Vec::new();
    for _ in 0..64 {
        if out.len() >= n.min(3) || pool.is_empty() {
            break;
        }
        let m = pool[(splitmix(&mut x) % pool.len() as u64) as usize];
        if out.iter().all(|o| compatible(o, m)) {
            out.push(m);
        }
    }
    out
}

/// Check one modifier against the loaded weapons and events.
pub fn validate(m: &Modifier, defs: &[WeaponDef], events: &[&str]) -> Report {
    let mut r = Report::default();
    let mut err = |path: String, message: String| r.errors.push(Issue { path, message });
    if m.id.is_empty()
        || !m
            .id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        err(format!("{}.id", m.id), String::from("ids are snake_case"));
    }
    if m.name.is_empty() {
        err(format!("{}.name", m.id), String::from("needs a name"));
    }
    let p = &m.patch;
    for (k, v) in [
        ("gravityScale", p.gravity_scale),
        ("windScale", p.wind_scale),
        ("fallDamageScale", p.fall_damage_scale),
        ("knockbackScale", p.knockback_scale),
        ("moleHealthScale", p.mole_health_scale),
        ("roundTimeScale", p.round_time_scale),
        ("damageScale", p.damage_scale),
        ("radiusScale", p.radius_scale),
        ("objectDensityScale", p.object_density_scale),
    ] {
        if let Some(v) = v {
            if !(0.1..=5.0).contains(&v) {
                err(
                    format!("{}.patch.{k}", m.id),
                    format!("{v} is outside 0.1–5"),
                );
            }
        }
    }
    for (k, v) in [
        ("crateRate", p.crate_rate),
        ("trapChance", p.trap_chance),
        ("vehicleCrateChance", p.vehicle_crate_chance),
        ("mineDudChance", p.mine_dud_chance),
    ] {
        if let Some(v) = v {
            if !(0.0..=1.0).contains(&v) {
                err(format!("{}.patch.{k}", m.id), format!("{v} is outside 0–1"));
            }
        }
    }
    for k in p.event_weights.keys() {
        if !events.contains(&k.as_str()) {
            err(
                format!("{}.patch.eventWeights.{k}", m.id),
                String::from("no such event"),
            );
        }
    }
    for k in p.weapons.keys() {
        if !defs.iter().any(|w| &w.id == k) {
            err(
                format!("{}.patch.weapons.{k}", m.id),
                String::from("no such weapon"),
            );
        }
    }
    let cats = [
        "projectile",
        "hitscan",
        "melee",
        "placed",
        "air",
        "terrainTool",
        "movement",
        "utility",
        "elemental",
        "super",
    ];
    for k in p.category_ammo.keys().chain(p.category_crate_weight.keys()) {
        if !cats.contains(&k.as_str()) {
            err(
                format!("{}.patch.{k}", m.id),
                String::from("no such category"),
            );
        }
    }
    r.ok = r.errors.is_empty();
    r
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::load::workspace_content;

    #[test]
    fn every_shipped_modifier_builds_a_match_on_every_preset() {
        let c = workspace_content();
        assert!(c.modifiers.len() >= 20, "{} modifiers", c.modifiers.len());
        for preset in c.schemes.keys() {
            for id in c.modifiers.keys() {
                let m = c
                    .for_preset_with(preset, core::slice::from_ref(id))
                    .unwrap_or_else(|e| panic!("{preset} + {id}: {e:?}"));
                let s = &m.scheme.as_ref().expect("scheme").def;
                assert_eq!(s.modifiers, core::slice::from_ref(id));
            }
        }
    }

    #[test]
    fn a_roll_is_fixed_by_the_seed_and_never_pairs_exclusions() {
        let c = workspace_content();
        let mut seen = alloc::collections::BTreeSet::new();
        for seed in 0..400u64 {
            let a = c.roll_modifiers(seed, 3);
            assert_eq!(a, c.roll_modifiers(seed, 3));
            assert_eq!(a.len(), 3, "seed {seed}");
            for (i, x) in a.iter().enumerate() {
                for y in &a[i + 1..] {
                    assert!(compatible(&c.modifiers[x], &c.modifiers[y]), "{x} with {y}");
                }
                seen.insert(x.clone());
            }
            c.for_preset_with("intermediate", &a).expect("builds");
        }
        assert_eq!(seen.len(), c.modifiers.len(), "every modifier comes up");
    }

    #[test]
    fn patches_do_what_they_say() {
        let c = workspace_content();
        let def = |ids: &[&str]| {
            let ids: Vec<String> = ids.iter().map(|s| String::from(*s)).collect();
            c.for_preset_with("intermediate", &ids)
                .expect("b")
                .scheme
                .expect("s")
                .def
        };
        let base = c.schemes["intermediate"].clone();
        assert_eq!(
            def(&["moon_base"]).physics.gravity,
            base.physics.gravity * 0.5
        );
        let s = def(&["scavengers"]);
        assert_eq!(s.weapons["shotgun"].ammo, Some(Ammo::Limited(2)));
        assert!(s.weapons.get("bazooka").and_then(|o| o.ammo).is_none());
        let s = def(&["swingers"]);
        assert_eq!(s.weapons["grapple_rope"].ammo, Some(Ammo::Infinite));
        assert_eq!(s.weapons["jetpack"].ammo, Some(Ammo::Limited(0)));
        assert!(def(&["tinderbox"]).misc.everything_burns);
        let s = def(&["glass_moles", "big_bang"]);
        assert_eq!(s.rules.mole_health, base.rules.mole_health * 0.5);
        assert_eq!(s.modifiers, ["glass_moles", "big_bang"]);
        assert!(c
            .for_preset_with("intermediate", &[String::from("nope")])
            .is_err());
    }
}
