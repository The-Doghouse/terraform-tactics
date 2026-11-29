//! Weapon schema (CLAUDE.md §7.1–7.2).
//!
//! Every type is generic over its number type `N`:
//! - [`WeaponDef`] = `Weapon<f64>`: the authoring form (RON on disk, JSON over the API).
//!   Validated by [`crate::validate`].
//! - [`ResolvedWeapon`] = `Weapon<Fx>`: what the sim reads, produced **once** at load by
//!   [`WeaponDef::resolve`] using [`crate::fixed::decimal_to_fx`].
//!
//! Field names are `camelCase` over JSON (§13.3); the `snake_case` spelling of §7.1 is
//! accepted as an alias so RON files read naturally. Enums use serde's default external
//! tagging (postcard-compatible; see `tt-proto`).
//!
//! The behaviour-node taxonomy is deliberately partial here: launch kinds, impacts and effects
//! needed by the first weapons (#20). #27 adds the remaining variants; adding a variant is
//! backwards compatible for existing files.

use crate::fixed::{decimal_to_fx, ConvError};
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;

/// Authoring form: decimals as `f64`.
pub type WeaponDef = Weapon<f64>;
/// Sim form: decimals resolved to [`Fx`].
pub type ResolvedWeapon = Weapon<Fx>;

/// A weapon: composed behaviour nodes (§7.2). The sim walks `launch` then `effects`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Weapon<N> {
    /// Stable id, `snake_case` (`"bazooka"`). Unique within loaded content.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Weapon-grid category.
    pub category: Category,
    /// Icon region name in the UI atlas.
    #[serde(default)]
    pub icon: String,
    /// Starting ammo.
    pub ammo: Ammo,
    /// Shots per turn before the turn (optionally) ends.
    #[serde(alias = "uses_per_turn")]
    pub uses_per_turn: u32,
    /// Whether using the weapon ends the turn (after `usesPerTurn`).
    #[serde(alias = "ends_turn")]
    pub ends_turn: bool,
    /// Turns before the weapon becomes available.
    #[serde(default, alias = "delay_turns")]
    pub delay_turns: u32,
    /// Relative weight in weapon crates, `0..=1`.
    #[serde(default, alias = "crate_probability")]
    pub crate_probability: N,
    /// Hold-to-charge power, or `None` for fixed-power weapons.
    #[serde(default)]
    pub charge: Option<Charge<N>>,
    /// How the player aims.
    pub aim: AimMode<N>,
    /// Timed fuse, or `None` for impact/instant weapons.
    #[serde(default)]
    pub fuse: Option<Fuse<N>>,
    /// How the weapon leaves the worm.
    pub launch: LaunchKind<N>,
    /// What happens on detonation/hit, in order.
    #[serde(default)]
    pub effects: Vec<EffectSpec<N>>,
    /// Sound cue names.
    #[serde(default)]
    pub sounds: Sounds,
    /// Free-form classification flags.
    #[serde(default)]
    pub tags: Vec<Tag>,
}

/// Weapon-grid category (§7.3 families).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[allow(missing_docs)]
pub enum Category {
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
}

/// Starting ammunition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ammo {
    /// Unlimited.
    Infinite,
    /// This many uses per match.
    Limited(u32),
}

/// Hold-to-charge launch power.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Charge<N> {
    /// Power at zero charge, `0..=1`.
    #[serde(alias = "min_power")]
    pub min_power: N,
    /// Power at full charge, `min_power..=1`.
    #[serde(alias = "max_power")]
    pub max_power: N,
    /// Ticks from empty to full (60 = 1 s).
    #[serde(alias = "charge_ticks")]
    pub charge_ticks: u32,
}

/// Aiming mode (§7.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all_fields = "camelCase")]
pub enum AimMode<N> {
    /// Crosshair angle in degrees, 0 = horizontal facing, +90 = straight up.
    Angular {
        /// Lowest angle, degrees.
        #[serde(alias = "min_deg")]
        min_deg: N,
        /// Highest angle, degrees.
        #[serde(alias = "max_deg")]
        max_deg: N,
    },
    /// Cursor anywhere on the map (air strikes, teleport).
    FreeCursor,
    /// Left or right only.
    DirectionOnly,
    /// Pick a target for homing.
    Trajectory,
    /// No aiming.
    None,
}

/// Timed fuse.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fuse<N> {
    /// Default fuse, seconds.
    pub seconds: N,
    /// Player may set 1–5 s with the number keys (§11.3).
    #[serde(default)]
    pub adjustable: bool,
}

/// How a weapon is launched (§7.2). More kinds land with #27.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(bound(deserialize = "N: Deserialize<'de> + Default"))]
pub enum LaunchKind<N> {
    /// A simulated body (§4.5).
    Projectile(ProjectileSpec<N>),
    /// Instant swept ray (§4.5).
    Hitscan(HitscanSpec<N>),
}

/// A launched body.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectileSpec<N> {
    /// Sprite region name.
    pub sprite: String,
    /// Mass (knockback/bounce response).
    pub mass: N,
    /// Linear drag per tick.
    pub drag: N,
    /// Multiplier on wind force (0 = unaffected).
    #[serde(alias = "wind_factor")]
    pub wind_factor: N,
    /// Multiplier on scheme gravity.
    #[serde(alias = "gravity_scale")]
    pub gravity_scale: N,
    /// Launch speed at full power, px per tick; `None` = the sim's standard launch speed.
    #[serde(default, alias = "launch_speed")]
    pub launch_speed: Option<N>,
    /// Collision response.
    pub impact: ImpactBehaviour<N>,
    /// Particle trail effect name.
    #[serde(default)]
    pub trail: Option<String>,
}

/// An instant ray, e.g. shotgun or handgun.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HitscanSpec<N> {
    /// Maximum range, px.
    #[serde(alias = "range_px")]
    pub range_px: N,
    /// Random spread half-angle, degrees.
    #[serde(default, alias = "spread_deg")]
    pub spread_deg: N,
    /// Rays per use.
    #[serde(default = "one")]
    pub rays: u32,
    /// Rays that pass through worms/terrain before stopping (0 = stop at first hit).
    #[serde(default)]
    pub pierce: u32,
}

fn one() -> u32 {
    1
}

/// Collision response of a projectile (§4.5).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all_fields = "camelCase")]
pub enum ImpactBehaviour<N> {
    /// Run `effects` on first contact.
    Detonate,
    /// Bounce until the fuse runs out (or `max_bounces`, 0 = unlimited).
    Bounce {
        /// Velocity kept along the normal, `0..=1`.
        restitution: N,
        /// Bounces before detonating; 0 = only the fuse detonates it.
        #[serde(default, alias = "max_bounces")]
        max_bounces: u32,
    },
    /// Stick to whatever it hits; the fuse detonates it.
    Stick,
    /// Burrow `depth` px before detonating.
    Dig {
        /// Tunnel length, px.
        depth: N,
    },
    /// Detonate and spawn `count` copies of weapon `spawn`.
    Cluster {
        /// Weapon id of the bomblets.
        spawn: String,
        /// How many.
        count: u32,
    },
    /// Pass through `count` worms before detonating.
    Pierce {
        /// Worms passed through.
        count: u32,
    },
}

/// What a weapon does when it goes off (§7.2). More effects land with #27.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(bound(deserialize = "N: Deserialize<'de> + Default"))]
pub enum EffectSpec<N> {
    /// Damage, knockback and a crater.
    Explosion(ExplosionSpec<N>),
}

/// An explosion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplosionSpec<N> {
    /// Damage at the centre, HP.
    pub damage: N,
    /// Damage radius, px.
    #[serde(alias = "radius_px")]
    pub radius_px: N,
    /// Damage falloff from centre to edge.
    #[serde(default)]
    pub falloff: Falloff,
    /// Knockback multiplier.
    #[serde(default)]
    pub knockback: N,
    /// Crater radius, px (0 = no terrain damage).
    #[serde(alias = "terrain_radius_px")]
    pub terrain_radius_px: N,
    /// Screen shake `0..=1` (presentation hint).
    #[serde(default)]
    pub shake: N,
}

/// Damage falloff curve.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Falloff {
    /// Full damage across the radius.
    None,
    /// Linear to zero at the edge.
    #[default]
    Linear,
    /// Quadratic to zero at the edge.
    Quadratic,
}

/// Sound cue names (presentation only; not part of the content hash's sim meaning but hashed
/// anyway so peers agree on everything loaded).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sounds {
    /// Played on launch.
    #[serde(default)]
    pub fire: String,
    /// Played on impact/detonation.
    #[serde(default)]
    pub impact: String,
}

/// Classification flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[allow(missing_docs)]
pub enum Tag {
    Standard,
    WindAffected,
    Super,
    CrateOnly,
    Fire,
    Ice,
    Movement,
    Terrain,
}

// ------------------------------------------------------------------------------ resolve

/// A field that failed float→fixed conversion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolveError {
    /// Path of the field, e.g. `bazooka.charge.maxPower`.
    pub path: String,
    /// Why.
    pub error: ConvError,
}

struct Cx<'a> {
    id: &'a str,
    errors: Vec<ResolveError>,
}

impl Cx<'_> {
    fn fx(&mut self, field: &str, v: f64) -> Fx {
        decimal_to_fx(v).unwrap_or_else(|error| {
            self.errors.push(ResolveError {
                path: alloc::format!("{}.{field}", self.id),
                error,
            });
            Fx::ZERO
        })
    }
}

impl WeaponDef {
    /// Convert every decimal to [`Fx`] (round-half-to-even; see [`crate::fixed`]). Run
    /// [`crate::validate`] first; this only reports values that cannot be represented.
    pub fn resolve(&self) -> Result<ResolvedWeapon, Vec<ResolveError>> {
        let mut cx = Cx {
            id: &self.id,
            errors: Vec::new(),
        };
        let charge = self.charge.as_ref().map(|c| Charge {
            min_power: cx.fx("charge.minPower", c.min_power),
            max_power: cx.fx("charge.maxPower", c.max_power),
            charge_ticks: c.charge_ticks,
        });
        let aim = match &self.aim {
            AimMode::Angular { min_deg, max_deg } => AimMode::Angular {
                min_deg: cx.fx("aim.minDeg", *min_deg),
                max_deg: cx.fx("aim.maxDeg", *max_deg),
            },
            AimMode::FreeCursor => AimMode::FreeCursor,
            AimMode::DirectionOnly => AimMode::DirectionOnly,
            AimMode::Trajectory => AimMode::Trajectory,
            AimMode::None => AimMode::None,
        };
        let fuse = self.fuse.as_ref().map(|f| Fuse {
            seconds: cx.fx("fuse.seconds", f.seconds),
            adjustable: f.adjustable,
        });
        let launch = match &self.launch {
            LaunchKind::Projectile(p) => LaunchKind::Projectile(ProjectileSpec {
                sprite: p.sprite.clone(),
                mass: cx.fx("launch.mass", p.mass),
                drag: cx.fx("launch.drag", p.drag),
                wind_factor: cx.fx("launch.windFactor", p.wind_factor),
                gravity_scale: cx.fx("launch.gravityScale", p.gravity_scale),
                launch_speed: p.launch_speed.map(|v| cx.fx("launch.launchSpeed", v)),
                impact: match &p.impact {
                    ImpactBehaviour::Detonate => ImpactBehaviour::Detonate,
                    ImpactBehaviour::Bounce {
                        restitution,
                        max_bounces,
                    } => ImpactBehaviour::Bounce {
                        restitution: cx.fx("launch.impact.restitution", *restitution),
                        max_bounces: *max_bounces,
                    },
                    ImpactBehaviour::Stick => ImpactBehaviour::Stick,
                    ImpactBehaviour::Dig { depth } => ImpactBehaviour::Dig {
                        depth: cx.fx("launch.impact.depth", *depth),
                    },
                    ImpactBehaviour::Cluster { spawn, count } => ImpactBehaviour::Cluster {
                        spawn: spawn.clone(),
                        count: *count,
                    },
                    ImpactBehaviour::Pierce { count } => ImpactBehaviour::Pierce { count: *count },
                },
                trail: p.trail.clone(),
            }),
            LaunchKind::Hitscan(h) => LaunchKind::Hitscan(HitscanSpec {
                range_px: cx.fx("launch.rangePx", h.range_px),
                spread_deg: cx.fx("launch.spreadDeg", h.spread_deg),
                rays: h.rays,
                pierce: h.pierce,
            }),
        };
        let effects = self
            .effects
            .iter()
            .enumerate()
            .map(|(i, e)| match e {
                EffectSpec::Explosion(x) => {
                    let mut f = |name: &str, v| cx.fx(&alloc::format!("effects[{i}].{name}"), v);
                    EffectSpec::Explosion(ExplosionSpec {
                        damage: f("damage", x.damage),
                        radius_px: f("radiusPx", x.radius_px),
                        falloff: x.falloff,
                        knockback: f("knockback", x.knockback),
                        terrain_radius_px: f("terrainRadiusPx", x.terrain_radius_px),
                        shake: f("shake", x.shake),
                    })
                }
            })
            .collect();
        let crate_probability = cx.fx("crateProbability", self.crate_probability);
        if !cx.errors.is_empty() {
            return Err(cx.errors);
        }
        Ok(Weapon {
            id: self.id.clone(),
            name: self.name.clone(),
            category: self.category,
            icon: self.icon.clone(),
            ammo: self.ammo,
            uses_per_turn: self.uses_per_turn,
            ends_turn: self.ends_turn,
            delay_turns: self.delay_turns,
            crate_probability,
            charge,
            aim,
            fuse,
            launch,
            effects,
            sounds: self.sounds.clone(),
            tags: self.tags.clone(),
        })
    }
}
