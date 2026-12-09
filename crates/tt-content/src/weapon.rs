//! Weapon schema: the behaviour-node taxonomy (CLAUDE.md §7.1–7.2).
//!
//! Every type is generic over its number type `N`:
//! - [`WeaponDef`] = `Weapon<f64>`: the authoring form (RON on disk, JSON over the API).
//!   Validated by [`crate::validate`].
//! - [`ResolvedWeapon`] = `Weapon<Fx>`: what the sim reads, produced **once** at load by
//!   [`WeaponDef::resolve`] using [`crate::fixed::decimal_to_fx`].
//!
//! A weapon is composed from four node kinds, and the sim walks them:
//! [`LaunchKind`] (how it leaves the worm), [`ImpactBehaviour`] (what a launched body does
//! on contact), [`EffectSpec`] (what happens where it lands, in list order) and [`AimMode`].
//! `docs/behaviour-nodes.md` explains how to add a node.
//!
//! Field names are `camelCase` over JSON (§13.3); the `snake_case` spelling of §7.1 is
//! accepted as an alias so RON files read naturally. Enums use serde's default external
//! tagging (postcard-compatible; see `tt-proto`). Adding a variant is backwards compatible
//! for existing files.
//!
//! Every node's decimal fields are listed once, in its `map` function: [`Weapon::map`] turns
//! a `Weapon<N>` into a `Weapon<M>` given a per-field function that also receives the field's
//! JSON path. Resolve maps `f64 → Fx`, and the validator maps to `()` to enumerate fields.

use crate::fixed::{decimal_to_fx, ConvError};
use alloc::format;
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
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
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
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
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
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum Ammo {
    /// Unlimited.
    Infinite,
    /// This many uses per match.
    Limited(u32),
}

/// Hold-to-charge launch power.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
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
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all_fields = "camelCase")]
pub enum AimMode<N> {
    /// Crosshair angle in degrees, 0 = horizontal facing, +90 = straight up.
    #[serde(rename_all = "camelCase")]
    Angular {
        /// Lowest angle, degrees.
        #[serde(alias = "min_deg")]
        min_deg: N,
        /// Highest angle, degrees.
        #[serde(alias = "max_deg")]
        max_deg: N,
    },
    /// Cursor anywhere on the map (air strikes, teleport, girders). The `Target` command
    /// places the cursor and fires.
    FreeCursor,
    /// Left or right only (the crosshair stays level).
    DirectionOnly,
    /// Angular aim plus a target picked with `Target` before firing (homing weapons).
    Trajectory,
    /// No aiming.
    None,
}

/// Timed fuse.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Fuse<N> {
    /// Default fuse, seconds.
    pub seconds: N,
    /// Player may set 1–5 s with the number keys (§11.3).
    #[serde(default)]
    pub adjustable: bool,
}

/// How a weapon is launched (§7.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(bound(deserialize = "N: Deserialize<'de> + Default"))]
pub enum LaunchKind<N> {
    /// A simulated body fired from the muzzle (§4.5).
    Projectile(ProjectileSpec<N>),
    /// Instant swept rays from the muzzle (§4.5).
    Hitscan(HitscanSpec<N>),
    /// A strike at arm's length: effects run `reachPx` in front of the worm, which is
    /// immune to its own blow.
    Melee(MeleeSpec<N>),
    /// A body dropped at the worm's feet with no launch speed (dynamite, mines).
    Placed(ProjectileSpec<N>),
    /// Bodies dropped from above the map onto the cursor target (needs `FreeCursor` aim).
    AirStrike(AirStrikeSpec<N>),
    /// Summon a creature or object. **Not simulated yet** (entities land with #33).
    Summon(SummonSpec),
    /// No launch: effects run on the worm itself, or at the cursor with `FreeCursor` aim
    /// (health boost, pass turn, teleport, girder).
    Utility,
    /// Board a vehicle. **Not simulated yet** (vehicles land with #55).
    VehicleEntry(VehicleEntrySpec),
    /// A movement tool (§4.4): puts the worm into a movement mode. Using one does not count
    /// as a shot: the worm keeps control and may still pick a weapon this turn.
    Movement(MovementSpec<N>),
    /// The worm sacrifices itself: it dies on the spot, and its body flies along the aim
    /// as `projectile` at `speed`, going off on contact or after `rangePx` (self-destruct).
    Dash(DashSpec<N>),
}

impl<N> LaunchKind<N> {
    /// The body this launch spawns, for kinds that spawn projectiles.
    pub fn projectile_spec(&self) -> Option<&ProjectileSpec<N>> {
        match self {
            LaunchKind::Projectile(p) | LaunchKind::Placed(p) => Some(p),
            LaunchKind::AirStrike(a) => Some(&a.projectile),
            LaunchKind::Dash(d) => Some(&d.projectile),
            _ => None,
        }
    }
}

/// A launched body.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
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
    #[cfg_attr(feature = "openapi", schema(value_type = Option<f64>))]
    pub launch_speed: Option<N>,
    /// Collision response.
    pub impact: ImpactBehaviour<N>,
    /// Particle trail effect name.
    #[serde(default)]
    pub trail: Option<String>,
    /// Keeps flying under the sea instead of splashing out (torpedoes). Gravity, drag and
    /// wind still apply as given.
    #[serde(default)]
    pub underwater: bool,
}

/// An instant ray, e.g. shotgun or handgun.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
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
    /// Worms a ray passes through (hitting each) before it stops (0 = stop at the first).
    #[serde(default)]
    pub pierce: u32,
    /// Ticks between rays (#453): 0 fires them all at once (a shotgun's volley); more fires
    /// them one by one as a burst (a minigun's stream of rounds).
    #[serde(default, alias = "interval_ticks")]
    pub interval_ticks: u32,
}

fn one() -> u32 {
    1
}

/// A melee strike.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MeleeSpec<N> {
    /// Distance from the worm's centre to the strike point along the aim, px.
    #[serde(alias = "reach_px")]
    pub reach_px: N,
}

/// Bombs from the sky.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
#[serde(bound(deserialize = "N: Deserialize<'de> + Default"))]
pub struct AirStrikeSpec<N> {
    /// The dropped body.
    pub projectile: ProjectileSpec<N>,
    /// Bodies dropped.
    pub count: u32,
    /// Horizontal gap between bodies, px (centred on the target).
    #[serde(alias = "spacing_px")]
    pub spacing_px: N,
    /// Initial downward speed, px per tick.
    pub speed: N,
    /// Delivered by a plane passing over at this speed, px per tick (#662): it comes in from
    /// the side the shooter faces away from, and the bodies leave it one by one along its
    /// path, carrying its speed, timed to land across the target. `None`: they fall
    /// straight down from the sky (the anvil).
    #[serde(
        default,
        alias = "plane_speed",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<f64>))]
    pub plane_speed: Option<N>,
    /// How much of the plane's speed each body keeps as it leaves, 0–1 (#662): bombs all of
    /// it; a carpet's bouncing bombs a little, so they don't roll on past the target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<f64>))]
    pub carry: Option<N>,
}

/// Movement tools (§7.3 movement family).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all_fields = "camelCase")]
pub enum MovementSpec<N> {
    /// Grappling rope: shoot along the aim, swing with ←/→, climb with ↑/↓, release with Jump.
    #[serde(rename_all = "camelCase")]
    Rope {
        /// Longest rope, px.
        #[serde(alias = "max_length_px")]
        max_length_px: N,
        /// Climb speed, px per tick.
        #[serde(alias = "climb_speed")]
        climb_speed: N,
    },
    /// Bungee: armed on use; when the worm next falls, an elastic cord from where it left
    /// the ground catches it. Jump releases.
    #[serde(rename_all = "camelCase")]
    Bungee {
        /// Cord length before it stretches, px.
        #[serde(alias = "rest_length_px")]
        rest_length_px: N,
    },
    /// Jetpack: ↑ thrusts up, ←/→ sideways, each thrusting tick burns fuel. Jump or landing
    /// ends it.
    #[serde(rename_all = "camelCase")]
    Jetpack {
        /// Thrust ticks available.
        #[serde(alias = "fuel_ticks")]
        fuel_ticks: u32,
        /// Upward acceleration while thrusting, px/tick².
        thrust: N,
    },
    /// Parachute: fall no faster than `fallSpeed`, drift with ←/→, no fall damage. Jump
    /// closes it.
    #[serde(rename_all = "camelCase")]
    Parachute {
        /// Maximum descent, px per tick.
        #[serde(alias = "fall_speed")]
        fall_speed: N,
    },
    /// Low gravity for the active worm for the rest of the turn.
    #[serde(rename_all = "camelCase")]
    LowGravity {
        /// Gravity multiplier.
        scale: N,
    },
}

/// A self-sacrificing dash.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
#[serde(bound(deserialize = "N: Deserialize<'de> + Default"))]
pub struct DashSpec<N> {
    /// The flying body (sprite, gravity, impact).
    pub projectile: ProjectileSpec<N>,
    /// Flight speed, px per tick.
    pub speed: N,
    /// Distance after which it goes off by itself, px.
    #[serde(alias = "range_px")]
    pub range_px: N,
}

/// Summoned entity (stub; see [`LaunchKind::Summon`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SummonSpec {
    /// Entity kind id.
    pub entity: String,
}

/// Vehicle boarding (stub; see [`LaunchKind::VehicleEntry`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct VehicleEntrySpec {
    /// Vehicle kind id.
    pub vehicle: String,
}

/// Collision response of a projectile (§4.5).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all_fields = "camelCase")]
pub enum ImpactBehaviour<N> {
    /// Run `effects` on first contact.
    Detonate,
    /// Bounce until the fuse runs out (or `max_bounces`, 0 = unlimited).
    #[serde(rename_all = "camelCase")]
    Bounce {
        /// Velocity kept along the normal, `0..=1`.
        restitution: N,
        /// Bounces before detonating; 0 = only the fuse detonates it.
        #[serde(default, alias = "max_bounces")]
        max_bounces: u32,
    },
    /// Stick to whatever it hits; the fuse detonates it.
    Stick,
    /// On hitting terrain, keep flying through it, carving a tunnel, for `depth` px, then
    /// detonate. Hitting a worm detonates at once.
    #[serde(rename_all = "camelCase")]
    Dig {
        /// Tunnel length, px.
        depth: N,
        /// Tunnel width, px (default 12).
        #[serde(default, alias = "width_px")]
        #[cfg_attr(feature = "openapi", schema(value_type = Option<f64>))]
        width_px: Option<N>,
    },
    /// Detonate, then scatter `count` bodies of weapon `spawn` (see [`ClusterSpec`] for the
    /// effect form, which also sets speed and spread).
    #[serde(rename_all = "camelCase")]
    Cluster {
        /// Weapon id of the bomblets.
        spawn: String,
        /// How many.
        count: u32,
    },
    /// Run the effects at every contact and keep going (a falling statue): stops after
    /// `count` smashes.
    #[serde(rename_all = "camelCase")]
    Smash {
        /// Contacts before it is spent.
        count: u32,
    },
    /// Reflect off terrain `count` times keeping its speed (a pinball, #524), then detonate
    /// on the next contact; a worm or object sets it off at once, and so does its fuse.
    #[serde(rename_all = "camelCase")]
    Ricochet {
        /// Reflections before the next contact sets it off.
        count: u32,
    },
    /// Pass through `count` worms, running the effects on each, then detonate on the next
    /// worm or on terrain.
    #[serde(rename_all = "camelCase")]
    Pierce {
        /// Worms passed through.
        count: u32,
    },
    /// A walking bomb (#490): on landing it marches along the ground, climbing small steps,
    /// hopping when blocked and turning back after hopping in place. Touching a worm, the
    /// fuse running out or its owner pressing FIRE sets it off. With `fly`, that first FIRE
    /// instead launches it into flight steered with ←/→, and FIRE again sets it off.
    #[serde(rename_all = "camelCase")]
    Walk {
        /// Walking speed, px/tick.
        speed: N,
        /// Upward speed of a hop, px/tick.
        hop: N,
        /// Steered flight on the first FIRE.
        #[serde(default)]
        fly: Option<FlySpec<N>>,
    },
}

/// Steered flight for a [`ImpactBehaviour::Walk`] bomb.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct FlySpec<N> {
    /// Flight speed, px/tick.
    pub speed: N,
    /// Turn rate while ←/→ is held, degrees per tick.
    #[serde(alias = "turn_deg")]
    pub turn_deg: N,
    /// Ticks of flight before it drops and walks again (0 = until it goes off).
    #[serde(default, alias = "fuel_ticks")]
    pub fuel_ticks: u32,
}

/// What a weapon does where it lands (§7.2), applied in list order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(bound(deserialize = "N: Deserialize<'de> + Default"))]
pub enum EffectSpec<N> {
    /// Damage, knockback and a crater.
    Explosion(ExplosionSpec<N>),
    /// Scatter bodies of another weapon.
    Cluster(ClusterSpec<N>),
    /// Scatter flames that burn worms they touch (`amount` HP/s; more flames with
    /// `radiusPx`). The turn waits for them to burn out.
    Burn(StatusSpec<N>),
    /// Poison worms in `radiusPx`: `amount` HP at every turn start until healed (≥ 1 HP).
    Poison(StatusSpec<N>),
    /// Freeze worms in `radiusPx` for `turns` of their own turns, which they skip.
    Freeze(StatusSpec<N>),
    /// Knockback without damage or crater.
    Push(PushSpec<N>),
    /// Move the firing worm to the effect point (nearest free spot).
    Teleport,
    /// Restore health.
    Heal(HealSpec<N>),
    /// Add terrain (girders, bridges).
    TerrainPaint(PaintSpec<N>),
    /// Spawn map objects (mines, oil barrels) at the effect point (§9.3).
    SpawnEntity(SpawnEntitySpec<N>),
    /// In flight: steer towards the picked target (needs `Trajectory` or `FreeCursor` aim).
    /// Does nothing on landing.
    Homing(HomingSpec<N>),
    /// Carve a tunnel along the shot direction.
    Drill(DrillSpec<N>),
    /// A ray from the effect point along the shot: every worm on it up to terrain takes
    /// `damagePerTick × durationTicks`.
    Beam(BeamSpec<N>),
    /// Start an environmental event (content `effects/<event>`) at once (supers).
    SpawnWeather(SpawnWeatherSpec),
    /// Show every crate's contents on the HUD for the rest of the turn (#363).
    CrateSpy,
    /// Shield the firing worm's whole team: every worm takes `factor` × damage from
    /// weapons, falls and the environment until the team's next `turns` turns start (#363).
    Shield(ShieldSpec<N>),
    /// Bring the firing worm's most recently fallen teammate back at `hp` beside it (#715).
    Revive(ReviveSpec<N>),
    /// The firing worm's team deals `factor` × damage with weapons for the rest of this
    /// turn (#715).
    Rally(RallySpec<N>),
    /// A lingering gas cloud (#524) that drifts with the wind, poisons moles inside it and
    /// hurts them at every turn's end, thinning out over `turns` turns.
    Cloud(CloudSpec<N>),
    /// A gravity well (#524) pulling moles, objects, rounds and flames toward it for
    /// `ticks`, then collapsing (with `blast`'s effects, if set).
    Attract(AttractSpec<N>),
    /// A boost for the rest of this turn (#524): a laser sight or quick feet.
    Buff(BuffSpec),
}

impl<N> EffectSpec<N> {
    /// Variant name (paths and messages).
    pub fn kind(&self) -> &'static str {
        match self {
            EffectSpec::Explosion(_) => "Explosion",
            EffectSpec::Cluster(_) => "Cluster",
            EffectSpec::Burn(_) => "Burn",
            EffectSpec::Poison(_) => "Poison",
            EffectSpec::Freeze(_) => "Freeze",
            EffectSpec::Push(_) => "Push",
            EffectSpec::Teleport => "Teleport",
            EffectSpec::Heal(_) => "Heal",
            EffectSpec::TerrainPaint(_) => "TerrainPaint",
            EffectSpec::SpawnEntity(_) => "SpawnEntity",
            EffectSpec::Homing(_) => "Homing",
            EffectSpec::Drill(_) => "Drill",
            EffectSpec::Beam(_) => "Beam",
            EffectSpec::SpawnWeather(_) => "SpawnWeather",
            EffectSpec::CrateSpy => "CrateSpy",
            EffectSpec::Shield(_) => "Shield",
            EffectSpec::Revive(_) => "Revive",
            EffectSpec::Rally(_) => "Rally",
            EffectSpec::Cloud(_) => "Cloud",
            EffectSpec::Attract(_) => "Attract",
            EffectSpec::Buff(_) => "Buff",
        }
    }
}

/// An explosion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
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

/// Bomblets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ClusterSpec<N> {
    /// Weapon id of the bomblets (must launch a body).
    pub spawn: String,
    /// How many.
    pub count: u32,
    /// Launch speed, px per tick.
    pub speed: N,
    /// Fan half-angle around straight up, degrees.
    #[serde(alias = "spread_deg")]
    pub spread_deg: N,
}

/// Status effects on worms in a radius (stub).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct StatusSpec<N> {
    /// Affected radius, px.
    #[serde(alias = "radius_px")]
    pub radius_px: N,
    /// Damage per turn (Burn, Poison), HP.
    #[serde(default)]
    pub amount: N,
    /// Turns it lasts (0 = until cured).
    #[serde(default)]
    pub turns: u32,
}

/// A team-wide damage shield.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ShieldSpec<N> {
    /// Damage taken is multiplied by this (0.5 = half), `[0, 1)`.
    pub factor: N,
    /// The team's own turns it lasts: it drops as the `turns`-th next one starts.
    pub turns: u32,
}

/// Knockback only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PushSpec<N> {
    /// Affected radius, px (measured from the worm's edge).
    #[serde(alias = "radius_px")]
    pub radius_px: N,
    /// Knockback multiplier (as [`ExplosionSpec::knockback`]).
    pub force: N,
    /// Falloff from centre to edge.
    #[serde(default)]
    pub falloff: Falloff,
    /// Push along the shot direction instead of away from the centre.
    #[serde(default)]
    pub directional: bool,
}

/// Healing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HealSpec<N> {
    /// HP restored.
    pub amount: N,
    /// Worms within this radius are healed; 0 = only the firing worm.
    #[serde(default, alias = "radius_px")]
    pub radius_px: N,
    /// Heal every living mole of the firing worm's team instead (#715).
    #[serde(default)]
    pub team: bool,
}

/// Bring back a fallen teammate (#715).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ReviveSpec<N> {
    /// Health it comes back with.
    pub hp: N,
}

/// A gas cloud (#524).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct CloudSpec<N> {
    /// Its reach at first, px; it thins (shrinks) by an equal share every turn.
    #[serde(alias = "radius_px")]
    pub radius_px: N,
    /// Poison a mole inside it catches, HP per turn (it never stacks past this).
    pub poison: N,
    /// Damage to each mole inside it at every turn's end, HP.
    pub damage: N,
    /// Turns it lingers.
    pub turns: u32,
    /// How fast the wind carries it, px/tick at full wind.
    pub drift: N,
}

/// A gravity well (#524).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AttractSpec<N> {
    /// Its reach, px.
    #[serde(alias = "radius_px")]
    pub radius_px: N,
    /// Pull at its centre, px/tick² (falling off to nothing at the edge).
    pub strength: N,
    /// How long it pulls, ticks.
    pub ticks: u32,
    /// Weapon id whose effects run where it collapses (usually a `Fragment` blast).
    #[serde(default)]
    pub blast: Option<String>,
}

/// What a [`EffectSpec::Buff`] grants for the rest of the turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum BuffKind {
    /// Hitscan weapons fire with no spread, and a long laser shows the aim.
    LaserSight,
    /// The turn's mole walks twice as fast.
    QuickWalk,
}

/// A turn boost (#524).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BuffSpec {
    /// What it grants.
    pub kind: BuffKind,
}

/// A rallying cry (#715).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RallySpec<N> {
    /// Weapon damage multiplier for the rest of the turn.
    pub factor: N,
}

/// Terrain deposition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PaintSpec<N> {
    /// Material name from the material table (`"girder"`, `"concrete"`, …).
    pub material: String,
    /// Shape, centred on the effect point.
    pub shape: PaintShape<N>,
    /// Material id for `material`, filled in by [`WeaponDef::resolve`] (not serialized).
    #[serde(skip)]
    pub material_id: u8,
}

/// Painted shape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all_fields = "camelCase")]
pub enum PaintShape<N> {
    /// A disk.
    #[serde(rename_all = "camelCase")]
    Circle {
        /// Radius, px.
        #[serde(alias = "radius_px")]
        radius_px: N,
    },
    /// A bar along the shot direction (horizontal for cursor weapons).
    #[serde(rename_all = "camelCase")]
    Bar {
        /// Length, px.
        #[serde(alias = "length_px")]
        length_px: N,
        /// Thickness, px.
        #[serde(alias = "thickness_px")]
        thickness_px: N,
    },
}

/// Map object kinds (§9.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum EntityKind {
    /// Proximity mine: arms, senses worms, runs a fuse (scheme `mines`), may be a dud.
    Mine,
    /// Oil barrel: takes blast damage and explodes when it runs out (chain reactions).
    Barrel,
    /// Sentry (#692): fires a round at the nearest enemy in its cone at each turn's end.
    Sentry,
    /// Shield dome (#692): halves blasts from outside it on the moles inside.
    Dome,
    /// Launch pad (#692): flings a mole that walks onto it.
    LaunchPad,
    /// Supply beacon (#692): the next crate drop lands on it.
    Beacon,
    /// Decoy (#692): draws enemy homing shots.
    Decoy,
}

/// Objects to spawn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SpawnEntitySpec<N> {
    /// What.
    pub entity: EntityKind,
    /// How many.
    pub count: u32,
    /// Scatter speed, px per tick (0 = dropped in place; more = thrown in a fan upwards).
    #[serde(default)]
    pub speed: N,
    /// Weapon id whose effects run when the object goes off (usually a `Fragment` weapon
    /// holding the explosion). It must not spawn objects itself.
    pub blast: String,
    /// Mine fuse once triggered, seconds; `None` = the scheme's mine fuse.
    #[serde(default, alias = "fuse_seconds")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<f64>))]
    pub fuse_seconds: Option<N>,
}

/// Homing flight.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HomingSpec<N> {
    /// Fraction of the velocity turned towards the target each tick, `0..=1`.
    pub strength: N,
    /// Ticks of plain ballistic flight before homing starts.
    #[serde(default, alias = "delay_ticks")]
    pub delay_ticks: u32,
    /// Powered speed once locked on, px/tick (#500): it ignores gravity and wind and eases
    /// to this speed. Without it, homing only turns a ballistic flight.
    #[serde(default)]
    pub cruise: Option<N>,
    /// Ticks it homes for once locked on, then it flies on ballistic and can miss (#500;
    /// 0 = until it hits).
    #[serde(default, alias = "lock_ticks")]
    pub lock_ticks: u32,
}

/// A tunnel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DrillSpec<N> {
    /// Tunnel length from the effect point, px.
    #[serde(alias = "length_px")]
    pub length_px: N,
    /// Tunnel radius, px.
    #[serde(alias = "radius_px")]
    pub radius_px: N,
    /// Always dig straight down (pneumatic drill) instead of along the shot.
    #[serde(default)]
    pub down: bool,
    /// Dig over time at this many px a tick, the mole moving with the face (#669); `None`
    /// carves the whole tunnel at once.
    #[serde(default, alias = "speed_px")]
    pub speed_px: Option<N>,
    /// HP a tick to a mole in the face while digging over time.
    #[serde(default)]
    pub damage: Option<N>,
}

/// A continuous ray (stub).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BeamSpec<N> {
    /// Range, px.
    #[serde(alias = "range_px")]
    pub range_px: N,
    /// Damage per tick while the beam touches a worm, HP.
    #[serde(alias = "damage_per_tick")]
    pub damage_per_tick: N,
    /// Ticks the beam lasts.
    #[serde(alias = "duration_ticks")]
    pub duration_ticks: u32,
}

/// Environmental event to start (stub).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SpawnWeatherSpec {
    /// Event id (`"earthquake"`, …).
    pub event: String,
}

/// Damage falloff curve.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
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
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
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
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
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
    /// Fired only from a vehicle (§9.2): selectable only while riding a vehicle that lists
    /// it, never in crates. UIs hide it on foot.
    VehicleOnly,
    /// Spawned by another weapon (cluster bomblets). Never selectable, never in crates:
    /// must have `ammo: Limited(0)` and `crateProbability: 0`. UIs hide it.
    Fragment,
    /// A leader's special (#715): `ammo: Limited(0)` and never in crates. The team whose
    /// dealt leader names it gets its rounds, and only the leader can use it.
    Leader,
}

// ------------------------------------------------------------------------------ mapping

/// Per-field function used by [`Weapon::map`]: `(json path, value) → new value`.
pub type MapFn<'a, N, M> = dyn FnMut(&str, N) -> M + 'a;

fn at(path: &str, field: &str) -> String {
    format!("{path}.{field}")
}

impl<N: Copy> ProjectileSpec<N> {
    fn map<M>(&self, p: &str, f: &mut MapFn<'_, N, M>) -> ProjectileSpec<M> {
        ProjectileSpec {
            sprite: self.sprite.clone(),
            mass: f(&at(p, "mass"), self.mass),
            drag: f(&at(p, "drag"), self.drag),
            wind_factor: f(&at(p, "windFactor"), self.wind_factor),
            gravity_scale: f(&at(p, "gravityScale"), self.gravity_scale),
            launch_speed: self.launch_speed.map(|v| f(&at(p, "launchSpeed"), v)),
            impact: match &self.impact {
                ImpactBehaviour::Detonate => ImpactBehaviour::Detonate,
                ImpactBehaviour::Bounce {
                    restitution,
                    max_bounces,
                } => ImpactBehaviour::Bounce {
                    restitution: f(&at(p, "impact.restitution"), *restitution),
                    max_bounces: *max_bounces,
                },
                ImpactBehaviour::Stick => ImpactBehaviour::Stick,
                ImpactBehaviour::Dig { depth, width_px } => ImpactBehaviour::Dig {
                    depth: f(&at(p, "impact.depth"), *depth),
                    width_px: width_px.map(|v| f(&at(p, "impact.widthPx"), v)),
                },
                ImpactBehaviour::Cluster { spawn, count } => ImpactBehaviour::Cluster {
                    spawn: spawn.clone(),
                    count: *count,
                },
                ImpactBehaviour::Pierce { count } => ImpactBehaviour::Pierce { count: *count },
                ImpactBehaviour::Ricochet { count } => ImpactBehaviour::Ricochet { count: *count },
                ImpactBehaviour::Smash { count } => ImpactBehaviour::Smash { count: *count },
                ImpactBehaviour::Walk { speed, hop, fly } => ImpactBehaviour::Walk {
                    speed: f(&at(p, "impact.speed"), *speed),
                    hop: f(&at(p, "impact.hop"), *hop),
                    fly: fly.as_ref().map(|x| FlySpec {
                        speed: f(&at(p, "impact.fly.speed"), x.speed),
                        turn_deg: f(&at(p, "impact.fly.turnDeg"), x.turn_deg),
                        fuel_ticks: x.fuel_ticks,
                    }),
                },
            },
            trail: self.trail.clone(),
            underwater: self.underwater,
        }
    }
}

impl<N: Copy> LaunchKind<N> {
    fn map<M>(&self, f: &mut MapFn<'_, N, M>) -> LaunchKind<M> {
        let p = "launch";
        match self {
            LaunchKind::Projectile(s) => LaunchKind::Projectile(s.map(p, f)),
            LaunchKind::Placed(s) => LaunchKind::Placed(s.map(p, f)),
            LaunchKind::Hitscan(h) => LaunchKind::Hitscan(HitscanSpec {
                range_px: f(&at(p, "rangePx"), h.range_px),
                spread_deg: f(&at(p, "spreadDeg"), h.spread_deg),
                rays: h.rays,
                pierce: h.pierce,
                interval_ticks: h.interval_ticks,
            }),
            LaunchKind::Melee(m) => LaunchKind::Melee(MeleeSpec {
                reach_px: f(&at(p, "reachPx"), m.reach_px),
            }),
            LaunchKind::AirStrike(a) => LaunchKind::AirStrike(AirStrikeSpec {
                projectile: a.projectile.map("launch.projectile", f),
                count: a.count,
                spacing_px: f(&at(p, "spacingPx"), a.spacing_px),
                speed: f(&at(p, "speed"), a.speed),
                plane_speed: a.plane_speed.map(|v| f(&at(p, "planeSpeed"), v)),
                carry: a.carry.map(|v| f(&at(p, "carry"), v)),
            }),
            LaunchKind::Summon(s) => LaunchKind::Summon(s.clone()),
            LaunchKind::Utility => LaunchKind::Utility,
            LaunchKind::VehicleEntry(v) => LaunchKind::VehicleEntry(v.clone()),
            LaunchKind::Movement(m) => LaunchKind::Movement(match m {
                MovementSpec::Rope {
                    max_length_px,
                    climb_speed,
                } => MovementSpec::Rope {
                    max_length_px: f(&at(p, "maxLengthPx"), *max_length_px),
                    climb_speed: f(&at(p, "climbSpeed"), *climb_speed),
                },
                MovementSpec::Bungee { rest_length_px } => MovementSpec::Bungee {
                    rest_length_px: f(&at(p, "restLengthPx"), *rest_length_px),
                },
                MovementSpec::Jetpack { fuel_ticks, thrust } => MovementSpec::Jetpack {
                    fuel_ticks: *fuel_ticks,
                    thrust: f(&at(p, "thrust"), *thrust),
                },
                MovementSpec::Parachute { fall_speed } => MovementSpec::Parachute {
                    fall_speed: f(&at(p, "fallSpeed"), *fall_speed),
                },
                MovementSpec::LowGravity { scale } => MovementSpec::LowGravity {
                    scale: f(&at(p, "scale"), *scale),
                },
            }),
            LaunchKind::Dash(d) => LaunchKind::Dash(DashSpec {
                projectile: d.projectile.map("launch.projectile", f),
                speed: f(&at(p, "speed"), d.speed),
                range_px: f(&at(p, "rangePx"), d.range_px),
            }),
        }
    }
}

impl<N: Copy> StatusSpec<N> {
    fn map<M>(&self, p: &str, f: &mut MapFn<'_, N, M>) -> StatusSpec<M> {
        StatusSpec {
            radius_px: f(&at(p, "radiusPx"), self.radius_px),
            amount: f(&at(p, "amount"), self.amount),
            turns: self.turns,
        }
    }
}

impl<N: Copy> EffectSpec<N> {
    fn map<M>(&self, p: &str, f: &mut MapFn<'_, N, M>) -> EffectSpec<M> {
        match self {
            EffectSpec::Explosion(x) => EffectSpec::Explosion(ExplosionSpec {
                damage: f(&at(p, "damage"), x.damage),
                radius_px: f(&at(p, "radiusPx"), x.radius_px),
                falloff: x.falloff,
                knockback: f(&at(p, "knockback"), x.knockback),
                terrain_radius_px: f(&at(p, "terrainRadiusPx"), x.terrain_radius_px),
                shake: f(&at(p, "shake"), x.shake),
            }),
            EffectSpec::Cluster(c) => EffectSpec::Cluster(ClusterSpec {
                spawn: c.spawn.clone(),
                count: c.count,
                speed: f(&at(p, "speed"), c.speed),
                spread_deg: f(&at(p, "spreadDeg"), c.spread_deg),
            }),
            EffectSpec::Burn(s) => EffectSpec::Burn(s.map(p, f)),
            EffectSpec::Poison(s) => EffectSpec::Poison(s.map(p, f)),
            EffectSpec::Freeze(s) => EffectSpec::Freeze(s.map(p, f)),
            EffectSpec::Push(s) => EffectSpec::Push(PushSpec {
                radius_px: f(&at(p, "radiusPx"), s.radius_px),
                force: f(&at(p, "force"), s.force),
                falloff: s.falloff,
                directional: s.directional,
            }),
            EffectSpec::Teleport => EffectSpec::Teleport,
            EffectSpec::Heal(h) => EffectSpec::Heal(HealSpec {
                amount: f(&at(p, "amount"), h.amount),
                radius_px: f(&at(p, "radiusPx"), h.radius_px),
                team: h.team,
            }),
            EffectSpec::TerrainPaint(t) => EffectSpec::TerrainPaint(PaintSpec {
                material: t.material.clone(),
                material_id: t.material_id,
                shape: match &t.shape {
                    PaintShape::Circle { radius_px } => PaintShape::Circle {
                        radius_px: f(&at(p, "shape.radiusPx"), *radius_px),
                    },
                    PaintShape::Bar {
                        length_px,
                        thickness_px,
                    } => PaintShape::Bar {
                        length_px: f(&at(p, "shape.lengthPx"), *length_px),
                        thickness_px: f(&at(p, "shape.thicknessPx"), *thickness_px),
                    },
                },
            }),
            EffectSpec::SpawnEntity(e) => EffectSpec::SpawnEntity(SpawnEntitySpec {
                entity: e.entity,
                count: e.count,
                speed: f(&at(p, "speed"), e.speed),
                blast: e.blast.clone(),
                fuse_seconds: e.fuse_seconds.map(|v| f(&at(p, "fuseSeconds"), v)),
            }),
            EffectSpec::Homing(h) => EffectSpec::Homing(HomingSpec {
                strength: f(&at(p, "strength"), h.strength),
                delay_ticks: h.delay_ticks,
                cruise: h.cruise.map(|c| f(&at(p, "cruise"), c)),
                lock_ticks: h.lock_ticks,
            }),
            EffectSpec::Drill(d) => EffectSpec::Drill(DrillSpec {
                length_px: f(&at(p, "lengthPx"), d.length_px),
                radius_px: f(&at(p, "radiusPx"), d.radius_px),
                down: d.down,
                speed_px: d.speed_px.map(|v| f(&at(p, "speedPx"), v)),
                damage: d.damage.map(|v| f(&at(p, "damage"), v)),
            }),
            EffectSpec::Beam(b) => EffectSpec::Beam(BeamSpec {
                range_px: f(&at(p, "rangePx"), b.range_px),
                damage_per_tick: f(&at(p, "damagePerTick"), b.damage_per_tick),
                duration_ticks: b.duration_ticks,
            }),
            EffectSpec::SpawnWeather(s) => EffectSpec::SpawnWeather(s.clone()),
            EffectSpec::CrateSpy => EffectSpec::CrateSpy,
            EffectSpec::Shield(s) => EffectSpec::Shield(ShieldSpec {
                factor: f(&at(p, "factor"), s.factor),
                turns: s.turns,
            }),
            EffectSpec::Revive(r) => EffectSpec::Revive(ReviveSpec {
                hp: f(&at(p, "hp"), r.hp),
            }),
            EffectSpec::Rally(r) => EffectSpec::Rally(RallySpec {
                factor: f(&at(p, "factor"), r.factor),
            }),
            EffectSpec::Cloud(c) => EffectSpec::Cloud(CloudSpec {
                radius_px: f(&at(p, "radiusPx"), c.radius_px),
                poison: f(&at(p, "poison"), c.poison),
                damage: f(&at(p, "damage"), c.damage),
                turns: c.turns,
                drift: f(&at(p, "drift"), c.drift),
            }),
            EffectSpec::Attract(a) => EffectSpec::Attract(AttractSpec {
                radius_px: f(&at(p, "radiusPx"), a.radius_px),
                strength: f(&at(p, "strength"), a.strength),
                ticks: a.ticks,
                blast: a.blast.clone(),
            }),
            EffectSpec::Buff(b) => EffectSpec::Buff(b.clone()),
        }
    }
}

impl<N: Copy> Weapon<N> {
    /// Map every decimal field through `f(path, value)` (paths are relative to the weapon,
    /// e.g. `launch.impact.restitution`, `effects[0].damage`). Non-numeric fields are cloned.
    pub fn map<M>(&self, f: &mut MapFn<'_, N, M>) -> Weapon<M> {
        let crate_probability = f("crateProbability", self.crate_probability);
        let charge = self.charge.as_ref().map(|c| Charge {
            min_power: f("charge.minPower", c.min_power),
            max_power: f("charge.maxPower", c.max_power),
            charge_ticks: c.charge_ticks,
        });
        let aim = match &self.aim {
            AimMode::Angular { min_deg, max_deg } => AimMode::Angular {
                min_deg: f("aim.minDeg", *min_deg),
                max_deg: f("aim.maxDeg", *max_deg),
            },
            AimMode::FreeCursor => AimMode::FreeCursor,
            AimMode::DirectionOnly => AimMode::DirectionOnly,
            AimMode::Trajectory => AimMode::Trajectory,
            AimMode::None => AimMode::None,
        };
        let fuse = self.fuse.as_ref().map(|x| Fuse {
            seconds: f("fuse.seconds", x.seconds),
            adjustable: x.adjustable,
        });
        let launch = self.launch.map(f);
        let effects = self
            .effects
            .iter()
            .enumerate()
            .map(|(i, e)| e.map(&format!("effects[{i}]"), f))
            .collect();
        Weapon {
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
        }
    }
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

/// Id of a material name in the standard table, if it exists.
pub fn material_id(name: &str) -> Option<u8> {
    let table = tt_terrain::MaterialTable::standard();
    (0..table.len())
        .find(|&i| {
            table
                .get(tt_proto::MaterialId(i as u8))
                .is_some_and(|m| m.name == name)
        })
        .map(|i| i as u8)
}

impl WeaponDef {
    /// Convert every decimal to [`Fx`] (round-half-to-even; see [`crate::fixed`]) and look up
    /// material names. Run [`crate::validate`] first; this only reports values that cannot
    /// be represented.
    pub fn resolve(&self) -> Result<ResolvedWeapon, Vec<ResolveError>> {
        let mut errors = Vec::new();
        let mut w = self.map(&mut |path, v| {
            decimal_to_fx(v).unwrap_or_else(|error| {
                errors.push(ResolveError {
                    path: format!("{}.{path}", self.id),
                    error,
                });
                Fx::ZERO
            })
        });
        for e in &mut w.effects {
            if let EffectSpec::TerrainPaint(p) = e {
                // Unknown names are validation errors; air (0) is a harmless fallback.
                p.material_id = material_id(&p.material).unwrap_or(0);
            }
        }
        if errors.is_empty() {
            Ok(w)
        } else {
            Err(errors)
        }
    }
}
