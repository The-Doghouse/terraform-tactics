//! Crates (CLAUDE.md §9.1).
//!
//! - **Drop:** in the turn machine's `CrateDrop` phase, a roll of [`CrateRules::rate`] on the
//!   `CRATES` stream decides whether a crate drops.
//!   - **Contents:** a trap (`trap_chance`, needs the `crate_trap` blast weapon), a vehicle
//!     call-in (`vehicle_chance`, evenly among the kinds the match allows), health
//!     (3 in 10 when `health > 0`), or one use of a weapon picked by `crate_probability`.
//!     `Fragment` weapons and the scheme's `crates.exclusions` are never picked. The weights
//!     are resolved from the match content into [`CrateRules::weights`] once, at match start.
//!   - **Landing spot:** the top surface of a random column, above water and clear of the
//!     map edge, that the living worms can get to (§9.1). When the drop roll passes, a
//!     [`ReachField`] is built over the current terrain (≤ ~17 ms on Huge maps, see #131)
//!     and the candidate must lie in the area holding the most living, grounded worms. If
//!     no worm stands on reachable ground, or [`REACH_TRIES`] candidates miss, the first
//!     candidate that passed the basic rule is used instead. The crate starts above the
//!     map and parachutes straight down to it.
//! - **Fall:** under a parachute the crate drifts down at [`PARACHUTE_SPEED`]. Once it
//!   lands, or is knocked by a blast, it falls like any body. Water drowns it.
//! - **Pickup:** the first living worm (index order) touching a crate collects it. A weapon
//!   adds one use (infinite stays infinite), health heals, and a trap runs the effects of
//!   the trap weapon. Emits `CrateCollected`.
//!
//! Crates never hold a turn: they can still be floating down when the next turn starts.

use crate::body;
use crate::effects::{self, EffectCtx};
use crate::World;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_content::weapon::{Ammo, LaunchKind, Tag};
use tt_content::Content;
use tt_fixed::{Fx, Vec2Fx};
use tt_mapgen::{ReachField, ReachRules};
use tt_proto::{Boon, CrateContents, CrateId, IVec2, SimEvent, WeaponId};

/// Crate collision radius, px.
pub const RADIUS: Fx = Fx::from_int(7);

/// Descent speed under a parachute, px/tick.
pub const PARACHUTE_SPEED: Fx = Fx::from_raw(5 << 30); // 1.25

/// Height above the top of the map that crates start from at most, px.
const START_ABOVE: i32 = 24;

/// Crates start at most this far above where they land, px (#346: about 3 s under the
/// parachute, so the pause between turns can wait for them).
const DROP_HEIGHT: i32 = 240;

/// Landing spots stay this far from the left/right edges, px.
const EDGE_MARGIN: i32 = 32;

/// Candidate columns tried for a reachable landing spot before falling back.
pub const REACH_TRIES: u32 = 32;

/// Crate tuning (state; from the scheme and the match content).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CrateRules {
    /// Drop chance per turn end (0 = never).
    pub rate: Fx,
    /// HP in a health crate (0 = no health crates).
    pub health: Fx,
    /// Chance a crate is a trap.
    pub trap_chance: Fx,
    /// `(weapon, crate_probability)` for every weapon a crate may hold, in id order.
    pub weights: Vec<(WeaponId, Fx)>,
    /// What a trap crate does (the `crate_trap` weapon), if loaded.
    pub trap_blast: Option<WeaponId>,
    /// Chance a crate holds a vehicle call-in (`crates.vehicleCrateChance`).
    pub vehicle_chance: Fx,
    /// The call-ins a vehicle crate may hold, in id order: those whose vehicle the match
    /// allows (empty when vehicles are off).
    pub vehicle_calls: Vec<WeaponId>,
    /// Chance a crate holds a utility boon (`crates.utilityChance`, #365).
    pub utility_chance: Fx,
    /// Chance a crate holds fuel (`crates.fuelChance`, #365).
    pub fuel_chance: Fx,
    /// The jetpack a fuel crate refills or gives, if the content has one.
    pub jetpack: Option<WeaponId>,
    /// Donor cards (#567): a team's last mole leaves its weapons behind in a crate.
    pub donor: bool,
    /// Chance a crate lands near the team with the least total health (#695).
    pub underdog: Fx,
    /// `(from turn, weights)` bands replacing `weights` from that turn on, in turn order
    /// (`crates.tiers`, #695).
    pub tiers: Vec<(u32, Vec<(WeaponId, Fx)>)>,
    /// Loot caches at setup (`crates.caches`, #694).
    pub caches: bool,
}

impl CrateRules {
    /// Weights from the match content: non-`Fragment` weapons with a positive crate
    /// probability and limited ammo (a crate of an infinite weapon would be empty), minus
    /// `exclusions`.
    pub fn from_content(
        content: &Content,
        exclusions: &[alloc::string::String],
    ) -> Vec<(WeaponId, Fx)> {
        let calls = Self::vehicle_calls(content);
        content
            .weapons
            .iter()
            .filter(|(id, w)| {
                w.crate_probability > Fx::ZERO
                    && w.ammo != Ammo::Infinite
                    && !w.tags.contains(&Tag::Fragment)
                    && !exclusions.contains(&w.id)
                    // A call-in the match can't use would be an empty crate.
                    && (!matches!(w.launch, LaunchKind::VehicleEntry(_)) || calls.contains(id))
            })
            .map(|(id, w)| (id, w.crate_probability))
            .collect()
    }

    /// The scheme's crate tiers as weight tables (#695): each base weight times the
    /// tier's scale for the weapon's id, else its category, else 1. Zero weights drop out.
    pub fn tiers(
        content: &Content,
        base: &[(WeaponId, Fx)],
        tiers: &[tt_content::scheme::CrateTier],
    ) -> Vec<(u32, Vec<(WeaponId, Fx)>)> {
        let mut out: Vec<(u32, Vec<(WeaponId, Fx)>)> = tiers
            .iter()
            .map(|t| {
                let scale = |id: WeaponId| {
                    let w = content.weapons.get(id);
                    let by_id = w.and_then(|w| t.scale.get(&w.id));
                    let by_cat = w
                        .and_then(|w| t.scale.get(tt_content::modifier::category_name(w.category)));
                    by_id
                        .or(by_cat)
                        .and_then(|v| tt_content::fixed::decimal_to_fx(*v).ok())
                        .unwrap_or(Fx::ONE)
                };
                let weights = base
                    .iter()
                    .map(|(id, w)| (*id, *w * scale(*id)))
                    .filter(|(_, w)| *w > Fx::ZERO)
                    .collect();
                (t.from_turn, weights)
            })
            .collect();
        out.sort_by_key(|(from, _)| *from);
        out
    }

    /// The weapon weights in force on turn `turn`: the last tier reached, else the base.
    pub fn weights_at(&self, turn: u32) -> &[(WeaponId, Fx)] {
        self.tiers
            .iter()
            .rev()
            .find(|(from, _)| *from <= turn)
            .map_or(&self.weights[..], |(_, w)| &w[..])
    }

    /// The first jetpack weapon (a `Movement(Jetpack)` launch), for fuel crates.
    pub fn jetpack(content: &Content) -> Option<WeaponId> {
        content
            .weapons
            .iter()
            .find(|(_, w)| {
                matches!(
                    w.launch,
                    LaunchKind::Movement(tt_content::weapon::MovementSpec::Jetpack { .. })
                )
            })
            .map(|(id, _)| id)
    }

    /// The call-in weapons the match can use: vehicles are enabled and the kind is in the
    /// scheme's `allowedKinds` (empty = all). None without a scheme.
    pub fn vehicle_calls(content: &Content) -> Vec<WeaponId> {
        let Some(m) = &content.scheme else {
            return Vec::new();
        };
        let v = &m.def.vehicles;
        if !v.enabled {
            return Vec::new();
        }
        content
            .weapons
            .iter()
            .filter(|(_, w)| match &w.launch {
                LaunchKind::VehicleEntry(e) => {
                    content.vehicle_id(&e.vehicle).is_some()
                        && (v.allowed_kinds.is_empty() || v.allowed_kinds.contains(&e.vehicle))
                }
                _ => false,
            })
            .map(|(id, _)| id)
            .collect()
    }
}

/// A crate in the world.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CratePickup {
    /// Centre, px.
    pub pos: Vec2Fx,
    /// Velocity, px/tick.
    pub vel: Vec2Fx,
    /// On the ground.
    pub resting: bool,
    /// Still under its parachute.
    pub parachute: bool,
    /// What is inside.
    pub contents: CrateContents,
    /// A loot cache placed at setup (#694), drawn as a chest.
    #[serde(default)]
    pub cache: bool,
}

/// The `CrateDrop` phase: maybe drop one crate.
pub(crate) fn drop_phase(world: &mut World) {
    let rules = &world.rules.crates;
    if rules.rate <= Fx::ZERO {
        return;
    }
    let mut rng = world.rng.fork(crate::rng_domains::CRATES);
    // A supply beacon (#692) makes the drop certain.
    let beacon = crate::devices::beacon_waiting(world);
    if rng.unit() >= rules.rate && !beacon {
        return;
    }
    let health_ok = rules.health > Fx::ZERO;
    let vehicles = rules.vehicle_chance > Fx::ZERO && !rules.vehicle_calls.is_empty();
    // Utility and fuel are rolled only when the scheme asks for them, so schemes without
    // them keep their crate draws (#365).
    let fuel_ok = rules.jetpack.is_some() || !rules.vehicle_calls.is_empty();
    let salvage = crate::crafting::crate_contents(world, &mut rng);
    let rules = &world.rules.crates;
    let contents = if let Some(s) = salvage {
        s
    } else if rules.trap_blast.is_some() && rng.unit() < rules.trap_chance {
        CrateContents::Trap
    } else if rules.utility_chance > Fx::ZERO && rng.unit() < rules.utility_chance {
        CrateContents::Utility(match rng.below(2) {
            0 => Boon::CrateSpy,
            _ => Boon::ExtraTime,
        })
    } else if fuel_ok && rules.fuel_chance > Fx::ZERO && rng.unit() < rules.fuel_chance {
        CrateContents::Fuel
    } else if vehicles && rng.unit() < rules.vehicle_chance {
        let n = rules.vehicle_calls.len() as u64;
        CrateContents::Weapon(rules.vehicle_calls[rng.below(n) as usize])
    } else if health_ok && rng.below(10) < 3 {
        CrateContents::Health(rules.health.ceil_int().clamp(0, u16::MAX as i64) as u16)
    } else {
        let weights = rules.weights_at(world.turn.turn_number);
        let total = weights.iter().fold(Fx::ZERO, |a, (_, w)| a + *w);
        if total <= Fx::ZERO {
            if !health_ok {
                return;
            }
            CrateContents::Health(rules.health.ceil_int().clamp(0, u16::MAX as i64) as u16)
        } else {
            let mut pick = rng.unit() * total;
            let mut chosen = weights[weights.len() - 1].0;
            for (id, w) in weights {
                if pick < *w {
                    chosen = *id;
                    break;
                }
                pick -= *w;
            }
            CrateContents::Weapon(chosen)
        }
    };
    // A way back for the team behind (#695): rolled only when the scheme asks.
    let underdog = world.rules.crates.underdog;
    let near = if underdog > Fx::ZERO && rng.unit() < underdog {
        underdog_column(world, &mut rng)
    } else {
        None
    };
    let called = if beacon {
        crate::devices::beacon_column(world)
    } else {
        None
    };
    let Some((x, top)) = called.or(near).or_else(|| landing_column(world, &mut rng)) else {
        return;
    };
    let y = (top - DROP_HEIGHT).max(-START_ABOVE);
    let pos = Vec2Fx::new(Fx::from_int(x) + Fx::HALF, Fx::from_int(y));
    let id = world.crates.insert(CratePickup {
        pos,
        vel: Vec2Fx::ZERO,
        resting: false,
        parachute: true,
        contents,
        cache: false,
    });
    world.events.push(SimEvent::CrateDropped { id, pos });
}

/// How far from a mole of the team behind an underdog crate may land, px.
pub const UNDERDOG_REACH_PX: i32 = 160;

/// The team with the least total health among those still in the game (ties to the lower
/// id), if more than one is.
pub fn underdog_team(world: &World) -> Option<tt_proto::TeamId> {
    let mut totals: Vec<(tt_proto::TeamId, Fx)> = Vec::new();
    for (_, w) in world.worms.iter().filter(|(_, w)| w.is_alive()) {
        match totals.iter_mut().find(|(t, _)| *t == w.team) {
            Some((_, h)) => *h += w.health,
            None => totals.push((w.team, w.health)),
        }
    }
    if totals.len() < 2 {
        return None;
    }
    totals.sort_by(|a, b| a.1.cmp(&b.1).then(a.0 .0.cmp(&b.0 .0)));
    Some(totals[0].0)
}

/// A landing column within [`UNDERDOG_REACH_PX`] of a living mole of the team behind,
/// on ground it can reach when the field says so (#695).
fn underdog_column(world: &World, rng: &mut tt_rng::Pcg64) -> Option<(i32, i32)> {
    let team = underdog_team(world)?;
    let r = world.rules.movement.radius;
    let moles: Vec<IVec2> = world
        .worms
        .iter()
        .filter(|(_, w)| w.is_alive() && w.team == team)
        .map(|(_, w)| {
            IVec2::new(
                w.pos.x.floor_int() as i32,
                (w.pos.y + r).floor_int() as i32 - 1,
            )
        })
        .collect();
    let mole = moles[rng.below(moles.len() as u64) as usize];
    let t = &world.terrain;
    let (w, h) = (t.width() as i32, t.height() as i32);
    let water = t.water_level.floor_int().clamp(0, h as i64) as i32;
    let reach = ReachRules {
        max_step: world.rules.movement.max_step_px as u32,
        ..ReachRules::default()
    };
    let field = ReachField::new(t, &reach);
    let home = field.component_at(mole);
    let mut fallback = None;
    for _ in 0..REACH_TRIES {
        let dx = rng.below(2 * UNDERDOG_REACH_PX as u64 + 1) as i32 - UNDERDOG_REACH_PX;
        let x = (mole.x + dx).clamp(EDGE_MARGIN, w - 1 - EDGE_MARGIN);
        let Some(top) = (0..h).find(|&y| t.is_solid(x, y)) else {
            continue;
        };
        if top <= 0 || top >= water - 4 {
            continue;
        }
        if home.is_none() || field.component_at(IVec2::new(x, top - 1)) == home {
            return Some((x, top));
        }
        fallback.get_or_insert((x, top));
    }
    fallback
}

/// Feet of every living worm, for the reachability check (airborne worms simply miss the
/// field's ground nodes and are ignored).
fn living_feet(world: &World) -> Vec<IVec2> {
    let r = world.rules.movement.radius;
    world
        .worms
        .iter()
        .filter(|(_, w)| w.is_alive())
        .map(|(_, w)| {
            IVec2::new(
                w.pos.x.floor_int() as i32,
                (w.pos.y + r).floor_int() as i32 - 1,
            )
        })
        .collect()
}

/// A column whose top surface is a valid landing spot: above the sea, below the map top,
/// and (preferably) reachable by the living worms. See the module docs.
fn landing_column(world: &World, rng: &mut tt_rng::Pcg64) -> Option<(i32, i32)> {
    let t = &world.terrain;
    let (w, h) = (t.width() as i32, t.height() as i32);
    let water = t.water_level.floor_int().clamp(0, h as i64) as i32;
    let span = (w - 2 * EDGE_MARGIN).max(1) as u64;
    let feet = living_feet(world);
    let reach = ReachRules {
        max_step: world.rules.movement.max_step_px as u32,
        ..ReachRules::default()
    };
    let field = (!feet.is_empty()).then(|| ReachField::new(t, &reach));
    let main = field
        .as_ref()
        .and_then(|f| f.main_component(&feet))
        .map(|(c, _)| c);
    let mut fallback = None;
    for _ in 0..REACH_TRIES {
        let x = EDGE_MARGIN + rng.below(span) as i32;
        let Some(top) = (0..h).find(|&y| t.is_solid(x, y)) else {
            continue;
        };
        if top <= 0 || top >= water - 4 {
            continue;
        }
        let (Some(f), Some(main)) = (&field, main) else {
            return Some((x, top)); // nobody to reach: the basic rule decides
        };
        if f.component_at(IVec2::new(x, top - 1)) == Some(main) {
            return Some((x, top));
        }
        fallback.get_or_insert((x, top));
    }
    fallback
}

/// At least this many loot caches on a map with caches on (#694).
pub const MIN_CACHES: usize = 3;
/// A cache stands at least this far from any mole at setup, px, so nobody starts on one.
const CACHE_CLEAR_PX: i32 = 48;
/// Caches stand at least this far apart, px.
const CACHE_APART_PX: i32 = 40;

/// Place the loot caches (#694) once the moles stand on the map: a cache in each
/// structure room, a rich one at the contested ground between the teams (the middle of
/// their centroids), and more on the surface either side of it until there are
/// [`MIN_CACHES`]. Every one is on ground the moles can reach and clear of them; contents
/// come from the `CACHES` stream. Caches sit at rest, with no parachute or drop event.
pub(crate) fn place_caches(world: &mut World) {
    if !world.rules.crates.caches {
        return;
    }
    let mut rng = world.rng.fork(crate::rng_domains::CACHES);
    let t = &world.terrain;
    let feet = living_feet(world);
    let reach = ReachRules {
        max_step: world.rules.movement.max_step_px as u32,
        ..ReachRules::default()
    };
    let field = ReachField::new(t, &reach);
    let main = field.main_component(&feet).map(|(c, _)| c);
    let sea = t.water_level.floor_int() as i32;
    let mut spots: Vec<(i32, i32, bool)> = Vec::new();
    let ok = |spots: &[(i32, i32, bool)], x: i32, top: i32| {
        top > 0
            && top < sea - 4
            && (main.is_none() || field.component_at(IVec2::new(x, top - 1)) == main)
            && feet
                .iter()
                .all(|f| (f.x - x).abs() + (f.y - top).abs() >= CACHE_CLEAR_PX)
            && spots
                .iter()
                .all(|&(sx, sy, _)| (sx - x).abs() + (sy - top).abs() >= CACHE_APART_PX)
    };
    // In each room: the floor under its middle, else nearer a wall.
    for s in &world.structures {
        for r in &s.rooms {
            let mid = (r.min.x + r.max.x) / 2;
            for x in [mid, r.min.x + 8, r.max.x - 8] {
                let floor = ((r.min.y + r.max.y) / 2..r.max.y + 6).find(|&y| t.is_solid(x, y));
                if let Some(top) = floor.filter(|&top| ok(&spots, x, top)) {
                    spots.push((x, top, false));
                    break;
                }
            }
        }
    }
    // The contested ground: between the teams' centroids.
    let mut centroids: Vec<i64> = Vec::new();
    for team in &world.teams {
        let xs: Vec<i64> = team
            .worms
            .iter()
            .filter_map(|&w| world.worms.get(w))
            .map(|w| w.pos.x.floor_int())
            .collect();
        if !xs.is_empty() {
            centroids.push(xs.iter().sum::<i64>() / xs.len() as i64);
        }
    }
    let width = t.width() as i32;
    let mid = if centroids.is_empty() {
        width / 2
    } else {
        (centroids.iter().sum::<i64>() / centroids.len() as i64) as i32
    };
    let mut rich = true;
    let step = (width / 8).max(CACHE_APART_PX);
    for k in 0..16i32 {
        if !rich && spots.len() >= MIN_CACHES {
            break;
        }
        // mid, mid + w/8, mid - w/8, mid + w/4, …
        let off = step * ((k + 1) / 2) * if k % 2 == 1 { 1 } else { -1 };
        let Some((x, top)) = donor_column(world, mid + off) else {
            continue;
        };
        if ok(&spots, x, top) {
            spots.push((x, top, rich));
            rich = false;
        }
    }
    for (x, top, rich) in spots {
        let contents = cache_contents(world, &mut rng, rich);
        let pos = Vec2Fx::new(Fx::from_int(x) + Fx::HALF, Fx::from_int(top) - RADIUS);
        world.crates.insert(CratePickup {
            pos,
            vel: Vec2Fx::ZERO,
            resting: true,
            parachute: false,
            contents,
            cache: true,
        });
    }
}

/// What a cache holds (#694): a weapon from the late-match crate table (a rich cache
/// rolls twice and keeps the rarer), or, with crafting on, now and then two rare
/// materials.
fn cache_contents(world: &World, rng: &mut tt_rng::Pcg64, rich: bool) -> CrateContents {
    let craft = &world.rules.craft;
    if craft.enabled && !rich && rng.unit() < Fx::from_ratio(35, 100) {
        if let Some(k) = craft.kinds.crystal.or(craft.kinds.scrap) {
            let k = match craft.kinds.alien_alloy {
                Some(a) if rng.below(3) == 0 => a,
                _ => k,
            };
            return CrateContents::Salvage(k, 2);
        }
    }
    let weights = world.rules.crates.weights_at(u32::MAX);
    let total = weights.iter().fold(Fx::ZERO, |a, (_, w)| a + *w);
    if total <= Fx::ZERO {
        return CrateContents::Health(50);
    }
    let mut roll = || {
        let mut pick = rng.unit() * total;
        for (id, w) in weights {
            if pick < *w {
                return (*id, *w);
            }
            pick -= *w;
        }
        weights[weights.len() - 1]
    };
    let first = roll();
    let chosen = if rich {
        let second = roll();
        if second.1 < first.1 {
            second
        } else {
            first
        }
    } else {
        first
    };
    CrateContents::Weapon(chosen.0)
}

/// Fall, sink and pickup for every crate, in index order.
pub(crate) fn step_all(world: &mut World, content: &Content) {
    let ids: Vec<CrateId> = world.crates.iter().map(|(id, _)| id).collect();
    for id in ids {
        let Some(mut c) = world.crates.get(id).cloned() else {
            continue;
        };
        if c.resting && !body::supported(world, c.pos, RADIUS) {
            c.resting = false;
        }
        if !c.resting {
            if c.parachute {
                c.vel = Vec2Fx::new(Fx::ZERO, PARACHUTE_SPEED);
            } else {
                body::fall(world, &mut c.vel);
            }
            if body::sweep(world, &mut c.pos, &mut c.vel, RADIUS) {
                c.resting = true;
                c.parachute = false;
            }
        }
        if body::lost(world, c.pos) {
            world.crates.remove(id);
            continue;
        }
        // Pickup by the first living worm touching it.
        let reach = RADIUS + world.rules.movement.radius;
        let taker = world
            .worms
            .iter()
            .find(|(_, w)| w.is_alive() && (w.pos - c.pos).length() <= reach)
            .map(|(wid, w)| (wid, w.team));
        match taker {
            Some((worm, team)) => {
                world.crates.remove(id);
                collect(world, content, id, worm, team, &c);
            }
            None => {
                if let Some(slot) = world.crates.get_mut(id) {
                    *slot = c;
                }
            }
        }
    }
}

fn collect(
    world: &mut World,
    content: &Content,
    id: CrateId,
    worm: tt_proto::WormId,
    team: tt_proto::TeamId,
    c: &CratePickup,
) {
    world.events.push(SimEvent::CrateCollected {
        id,
        worm,
        contents: c.contents,
    });
    match c.contents {
        CrateContents::Weapon(wid) => {
            let _ = world.ammo(content, team, wid); // size the team's table
            if let Some(Some(n)) = world
                .teams
                .get_mut(team.0 as usize)
                .and_then(|t| t.ammo.get_mut(wid.0 as usize))
            {
                *n = n.saturating_add(1);
            }
        }
        CrateContents::Health(hp) => {
            if let Some(w) = world.worms.get_mut(worm) {
                w.health += Fx::from_int(hp as i32);
                world.events.push(SimEvent::Healed { worm, amount: hp });
            }
        }
        CrateContents::Trap => {
            if let Some(blast) = world.rules.crates.trap_blast {
                let ctx = EffectCtx {
                    weapon: blast,
                    owner: None,
                    dir: Vec2Fx::ZERO,
                    immune: None,
                };
                effects::run(world, content, &ctx, c.pos);
            }
        }
        CrateContents::Utility(boon) => {
            // Now, if it's this team's turn and it can still aim; else at its next turn.
            let now = world.turn.team == Some(team)
                && matches!(
                    world.turn.phase,
                    crate::turn::TurnPhase::Ready { .. }
                        | crate::turn::TurnPhase::Aim
                        | crate::turn::TurnPhase::Charge
                );
            if now {
                grant(world, boon);
            } else if let Some(t) = world.teams.get_mut(team.0 as usize) {
                t.boons.push(boon);
            }
        }
        CrateContents::Fuel => refuel(world, content, worm, team),
        CrateContents::Salvage(kind, n) => crate::crafting::give(world, team, kind, n),
        CrateContents::Donor(from) => donate(world, content, from, team),
    }
}

/// Which teams have a mole still in the world (not dead), by team index: [`donor_drop`]
/// compares it before and after a tick.
pub(crate) fn present_teams(world: &World) -> Vec<Option<Vec2Fx>> {
    let mut out = alloc::vec![None; world.teams.len()];
    for (_, w) in world.worms.iter() {
        if w.motion.mode != crate::worm::MovementMode::Dead {
            if let Some(slot) = out.get_mut(w.team.0 as usize) {
                // The first in index order: where a card would fall.
                slot.get_or_insert(w.pos);
            }
        }
    }
    out
}

/// Donor cards (#567): a team whose last mole left the world this tick drops a crate of
/// its remaining weapons where that mole was (`before` from [`present_teams`]), unless the
/// match is decided.
pub(crate) fn donor_drop(world: &mut World, before: &[Option<Vec2Fx>]) {
    let now = present_teams(world);
    let standing = now.iter().filter(|p| p.is_some()).count();
    for (i, was) in before.iter().enumerate() {
        let (Some(at), None) = (was, now.get(i).copied().flatten()) else {
            continue;
        };
        if standing < 2 {
            return;
        }
        let Some((x, top)) = donor_column(world, at.x.floor_int() as i32) else {
            continue;
        };
        let y = (top - DROP_HEIGHT).max(-START_ABOVE);
        let pos = Vec2Fx::new(Fx::from_int(x) + Fx::HALF, Fx::from_int(y));
        let id = world.crates.insert(CratePickup {
            pos,
            vel: Vec2Fx::ZERO,
            resting: false,
            parachute: true,
            contents: CrateContents::Donor(tt_proto::TeamId(i as u8)),
            cache: false,
        });
        world.events.push(SimEvent::CrateDropped { id, pos });
    }
}

/// The column nearest `x` (ties to −x) whose top is dry land, within 512 px, and that
/// top's y.
fn donor_column(world: &World, x: i32) -> Option<(i32, i32)> {
    let t = &world.terrain;
    let w = t.width() as i32;
    let sea = world.terrain.water_level.floor_int() as i32;
    let x = x.clamp(EDGE_MARGIN, (w - EDGE_MARGIN).max(EDGE_MARGIN));
    let top = |x: i32| {
        (0..t.height() as i32)
            .find(|&y| t.is_solid(x, y))
            .filter(|&y| y < sea)
    };
    (0..=512).find_map(|d| {
        [x - d, x + d]
            .into_iter()
            .filter(|&c| (EDGE_MARGIN..w - EDGE_MARGIN).contains(&c))
            .find_map(|c| top(c).map(|y| (c, y)))
    })
}

/// Hand a fallen team's limited weapons to `to` (#567): every round it had left, where
/// `to` doesn't already have infinite ammo. The giver is left with none.
fn donate(world: &mut World, content: &Content, from: tt_proto::TeamId, to: tt_proto::TeamId) {
    if from == to {
        return;
    }
    // Size both tables from content first.
    let _ = world.ammo(content, from, WeaponId(0));
    let _ = world.ammo(content, to, WeaponId(0));
    let Some(given) = world.teams.get(from.0 as usize).map(|t| t.ammo.clone()) else {
        return;
    };
    for (i, n) in given.iter().enumerate() {
        let (Some(n), Some(w)) = (n, content.weapons.get(WeaponId(i as u16))) else {
            continue;
        };
        if *n == 0 || w.tags.contains(&Tag::Fragment) {
            continue;
        }
        if let Some(Some(have)) = world
            .teams
            .get_mut(to.0 as usize)
            .and_then(|t| t.ammo.get_mut(i))
        {
            *have = have.saturating_add(*n);
        }
        if let Some(Some(left)) = world
            .teams
            .get_mut(from.0 as usize)
            .and_then(|t| t.ammo.get_mut(i))
        {
            *left = 0;
        }
    }
}

/// Apply a utility boon to the turn in progress (#365).
pub(crate) fn grant(world: &mut World, boon: Boon) {
    match boon {
        Boon::CrateSpy => world.turn.crate_spy = true,
        Boon::ExtraTime => {
            world.turn.turn_ticks_left = world
                .turn
                .turn_ticks_left
                .saturating_add(tt_proto::EXTRA_TIME_S * 60);
        }
    }
}

/// A fuel crate (#365): fill the fuel-burning vehicle the collector rides, else its lit
/// jetpack, else give the team one jetpack.
fn refuel(world: &mut World, content: &Content, worm: tt_proto::WormId, team: tt_proto::TeamId) {
    if let Some(vid) = world.vehicle_of(worm).map(|(id, _)| id) {
        let scale = world.rules.vehicles.fuel_scale;
        if let Some(v) = world.vehicles.get_mut(vid) {
            let full = content
                .vehicles
                .get(v.kind.0 as usize)
                .map_or(0, |k| k.fuel_ticks);
            if full > 0 {
                v.fuel = Fx::from_int(full.min(i32::MAX as u32) as i32) * scale;
                return;
            }
        }
    }
    let Some(jet) = world.rules.crates.jetpack else {
        return;
    };
    let full = content.weapons.get(jet).and_then(|w| match &w.launch {
        LaunchKind::Movement(tt_content::weapon::MovementSpec::Jetpack { fuel_ticks, .. }) => {
            Some(*fuel_ticks)
        }
        _ => None,
    });
    if let (Some(full), Some(w)) = (full, world.worms.get_mut(worm)) {
        if let crate::worm::Tool::Jetpack { fuel, .. } = &mut w.motion.tool {
            *fuel = full;
            return;
        }
    }
    let _ = world.ammo(content, team, jet);
    if let Some(Some(n)) = world
        .teams
        .get_mut(team.0 as usize)
        .and_then(|t| t.ammo.get_mut(jet.0 as usize))
    {
        *n = n.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_proto::{IVec2, TeamId, TickInput};
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    fn base() -> Content {
        tt_content::load::workspace_content()
    }

    fn world(c: &Content) -> World {
        let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 300..512 {
                t.set(x, y, m::SOIL);
            }
        }
        t.water_level = Fx::from_int(500);
        t.finish_tick();
        World::with_terrain(21, c, t)
    }

    fn run(w: &mut World, c: &Content, n: u32) -> Vec<SimEvent> {
        let mut out = Vec::new();
        for _ in 0..n {
            w.step(&TickInput::empty(w.tick, 0), c);
            out.extend(w.events.drain());
        }
        out
    }

    #[test]
    fn every_map_gets_reachable_caches_clear_of_the_moles() {
        // #694: at least three, on ground the moles can reach, none under a mole, and one
        // in a structure's room where there is one.
        let c = base().for_preset("intermediate").expect("scheme");
        let teams: Vec<crate::turn::TeamSetup> = (0..2)
            .map(|i| crate::turn::TeamSetup {
                player: tt_proto::PlayerId(i),
                worms: 4,
            })
            .collect();
        let req = crate::MapRequirements::for_match(2, 4);
        let mut in_rooms = 0;
        for (theme, seed) in [
            ("grassland", 1u64),
            ("urban", 2),
            ("desert", 3),
            ("arctic", 4),
        ] {
            let map = tt_proto::MapParams {
                map_type: tt_proto::MapTypeId("wildlands".into()),
                theme: tt_proto::ThemeId(theme.into()),
                size: tt_proto::MapSize::Medium,
                seed,
                water_level: Fx::from_ratio(1, 10),
                cavern: false,
                object_density: Fx::from_ratio(25, 100),
                bridges: 0,
                custom: Default::default(),
            };
            let (mut w, spawns) = World::generate(seed, &c, &map, &req).expect("map");
            w.setup_match(&teams, &spawns, Fx::from_int(100))
                .expect("setup");
            let caches: Vec<_> = w.crates.iter().filter(|(_, k)| k.cache).collect();
            assert!(
                caches.len() >= MIN_CACHES,
                "{theme}: {} caches",
                caches.len()
            );
            let feet = living_feet(&w);
            let field = ReachField::new(&w.terrain, &ReachRules::default());
            let main = field.main_component(&feet).map(|(c, _)| c);
            for (_, k) in &caches {
                assert!(k.resting && !k.parachute);
                let at = IVec2::new(
                    k.pos.x.floor_int() as i32,
                    (k.pos.y + RADIUS).floor_int() as i32 - 1,
                );
                assert_eq!(field.component_at(at), main, "{theme}: unreachable cache");
                assert!(feet
                    .iter()
                    .all(|f| (f.x - at.x).abs() + (f.y - at.y).abs() >= CACHE_CLEAR_PX));
                if w.structures
                    .iter()
                    .any(|s| s.rooms.iter().any(|r| r.contains(at, 2)))
                {
                    in_rooms += 1;
                }
            }
            // Nothing collects one at the start.
            let ev = run(&mut w, &c, 5);
            assert!(!ev
                .iter()
                .any(|e| matches!(e, SimEvent::CrateCollected { .. })));
        }
        assert!(in_rooms >= 1, "some cache sits in a room");
    }

    #[test]
    fn infinite_ammo_weapons_never_come_in_crates() {
        let ids = |preset: &str| {
            let c = base().for_preset(preset).expect("scheme");
            let w = world(&c);
            w.rules
                .crates
                .weights
                .iter()
                .map(|(id, _)| c.weapons.get(*id).expect("w").id.clone())
                .collect::<Vec<_>>()
        };
        // Infinite under the default scheme: a crate of one would hold nothing (#175).
        let normal = ids("intermediate");
        for id in ["smg", "mortar", "handgun", "uppercut", "nudge"] {
            assert!(!normal.iter().any(|x| x == id), "{id}");
        }
        // Shopper makes them crate-only (Limited(0)), so there they come in crates.
        let shop = ids("shopper");
        assert!(shop.iter().any(|x| x == "smg") && shop.iter().any(|x| x == "mortar"));
    }

    #[test]
    fn scheme_weights_skip_fragments_and_exclusions() {
        let c = base().for_preset("intermediate").expect("scheme");
        let w = world(&c);
        let ids: Vec<&str> = w
            .rules
            .crates
            .weights
            .iter()
            .map(|(id, _)| c.weapons.get(*id).expect("w").id.as_str())
            .collect();
        assert!(ids.contains(&"turnip_bomb") && !ids.contains(&"cluster_fragment"));
        assert!(
            !ids.contains(&"bazooka"),
            "crate_probability 0 is never in a crate"
        );
        assert!(w.rules.crates.rate > Fx::ZERO && w.rules.crates.trap_blast.is_some());
        // An exclusion removes a weapon.
        let mut s = c.schemes["intermediate"].clone();
        s.crates.exclusions.push("turnip_bomb".into());
        let c2 = base().for_match(&s, None).expect("scheme");
        let w2 = world(&c2);
        assert!(w2
            .rules
            .crates
            .weights
            .iter()
            .all(|(id, _)| c2.weapons.get(*id).expect("w").id != "turnip_bomb"));
        // No scheme: no crates at all.
        assert_eq!(world(&base()).rules.crates.rate, Fx::ZERO);
    }

    /// Two islands, 400 px of sea apart (well past any jump), worms on one of them.
    fn two_islands(c: &Content, worms_on_left: bool) -> World {
        let mut t = Terrain::new(2048, 512, &MaterialTable::standard());
        for x in (0..900).chain(1300..2048) {
            for y in 300..512 {
                t.set(x, y, m::SOIL);
            }
        }
        t.water_level = Fx::from_int(450);
        t.finish_tick();
        let mut w = World::with_terrain(5, c, t);
        w.rules.crates.rate = Fx::ONE;
        w.rules.crates.health = Fx::from_int(25);
        for k in 0..4 {
            let x = if worms_on_left {
                100 + 200 * k
            } else {
                1400 + 150 * k
            };
            w.spawn_worm(TeamId(k as u8 % 2), IVec2::new(x, 299), Fx::from_int(100));
        }
        run(&mut w, c, 30); // settle
        w
    }

    /// `n` drops; the landing column of each.
    fn drops(w: &mut World, n: u32) -> Vec<i32> {
        (0..n)
            .filter_map(|_| {
                let before = w.crates.len();
                drop_phase(w);
                (w.crates.len() > before).then(|| {
                    let (_, cr) = w.crates.iter().last().expect("new crate");
                    cr.pos.x.floor_int() as i32
                })
            })
            .collect()
    }

    #[test]
    fn underdog_crates_land_by_the_team_behind() {
        // #695: crates.underdog. All four moles stand on the left island; team 1 is behind.
        let c = base().for_preset("intermediate").expect("scheme");
        let mut w = two_islands(&c, true);
        for (_, m) in w.worms.iter_mut() {
            if m.team == TeamId(1) {
                m.health = Fx::from_int(20);
            }
        }
        assert_eq!(underdog_team(&w), Some(TeamId(1)));
        let behind: Vec<i32> = w
            .worms
            .iter()
            .filter(|(_, m)| m.team == TeamId(1))
            .map(|(_, m)| m.pos.x.floor_int() as i32)
            .collect();
        w.rules.crates.underdog = Fx::ONE;
        let xs = drops(&mut w, 30);
        assert!(xs.len() >= 25, "{xs:?}");
        for x in &xs {
            assert!(
                behind.iter().any(|b| (x - b).abs() <= UNDERDOG_REACH_PX),
                "{x} far from {behind:?}"
            );
        }
        // Without it, crates land all over the island.
        w.rules.crates.underdog = Fx::ZERO;
        let anywhere = drops(&mut w, 60);
        assert!(anywhere
            .iter()
            .any(|x| behind.iter().all(|b| (x - b).abs() > UNDERDOG_REACH_PX)));
    }

    #[test]
    fn crate_tiers_change_what_drops_by_turn() {
        // #695: crates.tiers.
        let c = base().for_preset("intermediate").expect("scheme");
        let mut rules = crate::world::Rules::for_content(&c);
        let supers = |ws: &[(WeaponId, Fx)]| {
            ws.iter()
                .filter(|(id, _)| {
                    c.weapons.get(*id).map(|w| w.category)
                        == Some(tt_content::weapon::Category::Super)
                })
                .count()
        };
        assert!(
            supers(&rules.crates.weights) > 0,
            "intermediate crates hold supers"
        );
        let tier = |from: u32, scale: &[(&str, f64)]| tt_content::scheme::CrateTier {
            from_turn: from,
            scale: scale.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        };
        rules.crates.tiers = CrateRules::tiers(
            &c,
            &rules.crates.weights,
            &[tier(12, &[("super", 4.0)]), tier(0, &[("super", 0.0)])],
        );
        assert_eq!(supers(rules.crates.weights_at(1)), 0, "none in the opening");
        assert_eq!(rules.crates.weights_at(11), rules.crates.weights_at(0));
        let late = rules.crates.weights_at(12);
        assert_eq!(supers(late), supers(&rules.crates.weights));
        let w =
            |ws: &[(WeaponId, Fx)], id: WeaponId| ws.iter().find(|(i, _)| *i == id).map(|x| x.1);
        let (sid, sw) = rules
            .crates
            .weights
            .iter()
            .find(|(id, _)| supers(&[(*id, Fx::ONE)]) == 1)
            .copied()
            .expect("a super");
        assert_eq!(w(late, sid), Some(sw * Fx::from_int(4)));
    }

    #[test]
    fn vehicle_crates_hold_call_ins_for_allowed_kinds_only() {
        // #148: crates.vehicleCrateChance.
        let name = |c: &Content, id: WeaponId| c.weapons.get(id).expect("w").id.clone();
        let c = base().for_preset("vehicles_only").expect("scheme");
        let mut w = two_islands(&c, true);
        w.rules = crate::world::Rules::for_content(&c);
        w.rules.crates.rate = Fx::ONE;
        // Only vehicle crates matter here; the scheme's traps would depend on the seed.
        w.rules.crates.trap_chance = Fx::ZERO;
        let calls: Vec<String> = w
            .rules
            .crates
            .vehicle_calls
            .iter()
            .map(|&id| name(&c, id))
            .collect();
        assert_eq!(calls.len(), 6, "{calls:?}");
        assert!(calls.iter().all(|id| id.starts_with("call_")));
        assert_eq!(w.rules.crates.vehicle_chance, Fx::ONE);
        let before = w.crates.len();
        drops(&mut w, 20);
        let got: Vec<String> = w
            .crates
            .iter()
            .skip(before)
            .map(|(_, cr)| match cr.contents {
                CrateContents::Weapon(id) => name(&c, id),
                ref other => alloc::format!("{other:?}"),
            })
            .collect();
        assert!(
            !got.is_empty() && got.iter().all(|id| id.starts_with("call_")),
            "{got:?}"
        );
        assert!(
            got.iter()
                .collect::<alloc::collections::BTreeSet<_>>()
                .len()
                > 1,
            "varied: {got:?}"
        );
        // Only allowed kinds, and none at all with vehicles off.
        let mut s = c.schemes["vehicles_only"].clone();
        s.vehicles.allowed_kinds = alloc::vec!["tank".into()];
        let c2 = base().for_match(&s, None).expect("scheme");
        let r = crate::world::Rules::for_content(&c2);
        let only: Vec<String> = r
            .crates
            .vehicle_calls
            .iter()
            .map(|&id| name(&c2, id))
            .collect();
        assert_eq!(only, ["call_tank"]);
        assert!(r.crates.weights.iter().all(|&(id, _)| {
            let n = name(&c2, id);
            !n.starts_with("call_") || n == "call_tank"
        }));
        let off = base().for_preset("pro").expect("scheme");
        let r = crate::world::Rules::for_content(&off);
        assert!(r.crates.vehicle_calls.is_empty());
        assert!(r
            .crates
            .weights
            .iter()
            .all(|&(id, _)| !name(&off, id).starts_with("call_")));
    }

    #[test]
    fn crates_land_where_the_worms_can_reach() {
        let c = base();
        for left in [true, false] {
            let mut w = two_islands(&c, left);
            let xs = drops(&mut w, 60);
            assert_eq!(xs.len(), 60, "every roll drops a crate");
            for x in xs {
                if left {
                    assert!(x < 900, "crate at {x} on the far island");
                } else {
                    assert!(x >= 1300, "crate at {x} on the far island");
                }
            }
        }
    }

    #[test]
    fn without_grounded_living_worms_the_basic_rule_decides() {
        let c = base();
        // Dead worms do not count: crates land on both islands.
        let mut w = two_islands(&c, true);
        let ids: Vec<_> = w.worms.iter().map(|(id, _)| id).collect();
        for id in ids {
            w.worms.get_mut(id).expect("w").motion.mode = crate::worm::MovementMode::Dead;
        }
        let xs = drops(&mut w, 60);
        assert_eq!(xs.len(), 60);
        assert!(xs.iter().any(|&x| x < 900) && xs.iter().any(|&x| x >= 1300));
        // No worms at all: same.
        let mut w = world(&c);
        w.rules.crates.rate = Fx::ONE;
        w.rules.crates.health = Fx::from_int(25);
        assert_eq!(drops(&mut w, 10).len(), 10);
    }

    #[test]
    fn unreachable_tops_fall_back_instead_of_skipping_the_drop() {
        // Worms live in a sealed bunker under a thick roof: no column's top surface is in
        // their area, so the drop falls back to the basic rule (lands on the roof).
        let c = base();
        let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 100..512 {
                let bunker = (300..700).contains(&x) && (200..260).contains(&y);
                if !bunker {
                    t.set(x, y, m::SOIL);
                }
            }
        }
        t.water_level = Fx::from_int(500);
        t.finish_tick();
        let mut w = World::with_terrain(9, &c, t);
        w.rules.crates.rate = Fx::ONE;
        w.rules.crates.health = Fx::from_int(25);
        w.spawn_worm(TeamId(0), IVec2::new(400, 259), Fx::from_int(100));
        w.spawn_worm(TeamId(1), IVec2::new(600, 259), Fx::from_int(100));
        run(&mut w, &c, 30);
        assert_eq!(drops(&mut w, 8).len(), 8);
    }

    #[test]
    fn reachable_landing_is_deterministic() {
        let c = base();
        let (mut a, mut b) = (two_islands(&c, true), two_islands(&c, true));
        assert_eq!(drops(&mut a, 20), drops(&mut b, 20));
        assert_eq!(a.checksum(), b.checksum());
    }

    #[test]
    fn a_crate_parachutes_onto_the_surface() {
        let c = base();
        let mut w = world(&c);
        w.rules.crates.rate = Fx::ONE;
        w.rules.crates.health = Fx::from_int(25);
        drop_phase(&mut w);
        let (id, cr) = w
            .crates
            .iter()
            .next()
            .map(|(i, c)| (i, c.clone()))
            .expect("dropped");
        // It starts at most DROP_HEIGHT above the ground it lands on (#346).
        assert!(cr.parachute && cr.pos.y >= Fx::from_int(293 - DROP_HEIGHT - 8));
        run(&mut w, &c, 60);
        let mid = w.crates.get(id).expect("c").pos.y;
        assert!(
            mid > cr.pos.y && mid < cr.pos.y + Fx::from_int(80),
            "slow descent: {mid:?}"
        );
        run(&mut w, &c, 400);
        let landed = w.crates.get(id).expect("c");
        assert!(landed.resting && !landed.parachute);
        assert!(
            (landed.pos.y - Fx::from_int(293)).abs() < Fx::ONE,
            "{:?}",
            landed.pos
        );
        assert!(w.is_quiet(), "crates never hold the turn");
    }

    #[test]
    fn contents_follow_the_weights_and_rolls_are_deterministic() {
        let c = base();
        let pick = |seed: u64| {
            let mut w = World::with_terrain(seed, &c, world(&c).terrain.clone());
            w.rules.crates.rate = Fx::ONE;
            w.rules.crates.weights = alloc::vec![(WeaponId(3), Fx::ONE)];
            drop_phase(&mut w);
            let got = w.crates.iter().next().map(|(_, c)| c.contents);
            got
        };
        for s in 0..20 {
            assert_eq!(
                pick(s),
                Some(CrateContents::Weapon(WeaponId(3))),
                "only choice"
            );
            assert_eq!(pick(s), pick(s));
        }
    }

    #[test]
    fn pickups_add_ammo_heal_and_traps_explode() {
        let c = base();
        let mut w = world(&c);
        let worm = w.spawn_worm(TeamId(0), IVec2::new(500, 299), Fx::from_int(100));
        w.teams.push(crate::entities::Team {
            worms: alloc::vec![worm],
            ..crate::entities::Team::new(0, tt_proto::PlayerId(0))
        });
        run(&mut w, &c, 20);
        let at = w.worms.get(worm).expect("w").pos;
        let banana = c.weapons.id_of("turnip_bomb").expect("b");
        let before = w.ammo(&c, TeamId(0), banana);
        let place = |w: &mut World, contents| {
            w.crates.insert(CratePickup {
                pos: at,
                vel: Vec2Fx::ZERO,
                resting: true,
                parachute: false,
                contents,
                cache: false,
            })
        };
        place(&mut w, CrateContents::Weapon(banana));
        let ev = run(&mut w, &c, 1);
        assert!(ev
            .iter()
            .any(|e| matches!(e, SimEvent::CrateCollected { .. })));
        assert_eq!(w.ammo(&c, TeamId(0), banana), before.map(|n| n + 1));
        place(&mut w, CrateContents::Health(25));
        run(&mut w, &c, 1);
        assert_eq!(w.worms.get(worm).expect("w").health, Fx::from_int(125));
        w.rules.crates.trap_blast = c.weapons.id_of("crate_trap");
        place(&mut w, CrateContents::Trap);
        let ev = run(&mut w, &c, 1);
        assert!(ev.iter().any(|e| matches!(e, SimEvent::Explosion { .. })));
        assert!(w.worms.get(worm).expect("w").health < Fx::from_int(125));
        assert!(w.crates.is_empty());
    }

    #[test]
    fn utility_boons_apply_on_your_turn_or_wait_for_it_and_fuel_refills() {
        // #365.
        let c = base();
        let mut w = world(&c);
        let worm = w.spawn_worm(TeamId(0), IVec2::new(500, 299), Fx::from_int(100));
        w.teams.push(crate::entities::Team {
            worms: alloc::vec![worm],
            ..crate::entities::Team::new(0, tt_proto::PlayerId(0))
        });
        w.rules.crates.jetpack = CrateRules::jetpack(&c);
        run(&mut w, &c, 20);
        let at = w.worms.get(worm).expect("w").pos;
        let place = |w: &mut World, contents| {
            w.crates.insert(CratePickup {
                pos: at,
                vel: Vec2Fx::ZERO,
                resting: true,
                parachute: false,
                contents,
                cache: false,
            })
        };
        // Not this team's turn: saved for it.
        place(&mut w, CrateContents::Utility(Boon::CrateSpy));
        run(&mut w, &c, 1);
        assert!(!w.turn.crate_spy);
        assert_eq!(w.teams[0].boons, alloc::vec![Boon::CrateSpy]);
        // Its turn, while aiming: at once.
        w.turn.team = Some(TeamId(0));
        w.turn.phase = crate::turn::TurnPhase::Aim;
        w.turn.turn_ticks_left = 600;
        place(&mut w, CrateContents::Utility(Boon::ExtraTime));
        run(&mut w, &c, 1);
        assert!(w.turn.turn_ticks_left > 600 + tt_proto::EXTRA_TIME_S * 60 - 5);
        // Fuel without a jetpack lit or a vehicle: one jetpack.
        let jet = c.weapons.id_of("jetpack").expect("jetpack");
        assert_eq!(w.rules.crates.jetpack, Some(jet));
        let before = w.ammo(&c, TeamId(0), jet);
        place(&mut w, CrateContents::Fuel);
        run(&mut w, &c, 1);
        assert_eq!(w.ammo(&c, TeamId(0), jet), before.map(|n| n + 1));
        // With one lit: a full tank. (Direct: a worm without control drops its jetpack.)
        w.worms.get_mut(worm).expect("w").motion.tool = crate::worm::Tool::Jetpack {
            fuel: 1,
            thrust: Fx::ONE,
        };
        refuel(&mut w, &c, worm, TeamId(0));
        let full = match &c.weapons.get(jet).expect("j").launch {
            LaunchKind::Movement(tt_content::weapon::MovementSpec::Jetpack {
                fuel_ticks, ..
            }) => *fuel_ticks,
            _ => unreachable!(),
        };
        match &w.worms.get(worm).expect("w").motion.tool {
            crate::worm::Tool::Jetpack { fuel, .. } => assert_eq!(*fuel, full),
            t => panic!("{t:?}"),
        }
    }

    #[test]
    fn utility_and_fuel_crates_drop_only_when_the_scheme_asks() {
        let c = base().for_preset("intermediate").expect("scheme");
        let mut w = world(&c);
        assert!(w.rules.crates.utility_chance > Fx::ZERO && w.rules.crates.fuel_chance > Fx::ZERO);
        w.rules.crates.rate = Fx::ONE;
        w.rules.crates.trap_chance = Fx::ZERO;
        w.rules.craft.crate_chance = Fx::ZERO; // no salvage crates here
        let kinds = |w: &mut World| {
            let mut out = Vec::new();
            for _ in 0..40 {
                w.crates = Default::default();
                drop_phase(w);
                w.rng.next_u64();
                if let Some((_, k)) = w.crates.iter().next() {
                    out.push(k.contents);
                }
            }
            out
        };
        w.rules.crates.utility_chance = Fx::ONE;
        assert!(kinds(&mut w)
            .iter()
            .all(|k| matches!(k, CrateContents::Utility(_))));
        w.rules.crates.utility_chance = Fx::ZERO;
        w.rules.crates.fuel_chance = Fx::ONE;
        assert!(kinds(&mut w).iter().all(|k| *k == CrateContents::Fuel));
        w.rules.crates.fuel_chance = Fx::ZERO;
        assert!(kinds(&mut w)
            .iter()
            .all(|k| !matches!(k, CrateContents::Utility(_) | CrateContents::Fuel)));
    }

    #[test]
    fn blasts_knock_crates_out_of_the_sky() {
        let c = base();
        let mut w = world(&c);
        let id = w.crates.insert(CratePickup {
            pos: Vec2Fx::from_ints(500, 100),
            vel: Vec2Fx::ZERO,
            resting: false,
            parachute: true,
            contents: CrateContents::Health(10),
            cache: false,
        });
        let bz = c.weapons.id_of("bazooka").expect("bz");
        effects::run(
            &mut w,
            &c,
            &EffectCtx {
                weapon: bz,
                owner: None,
                dir: Vec2Fx::ZERO,
                immune: None,
            },
            Vec2Fx::from_ints(480, 110),
        );
        let cr = w.crates.get(id).expect("c");
        assert!(!cr.parachute && cr.vel.x > Fx::ZERO);
    }

    #[test]
    fn a_fallen_team_leaves_a_donor_card_of_its_weapons() {
        // #567: when a team's last mole leaves the world, its remaining weapons drop in a
        // crate where it fell; whoever collects it gets them. Not once the match is decided.
        use crate::turn::TeamSetup;
        let c = base();
        let setup = |n: usize| {
            let mut w = world(&c);
            w.rules.crates.donor = true;
            let teams: Vec<TeamSetup> = (0..n)
                .map(|i| TeamSetup {
                    player: tt_proto::PlayerId(i as u8),
                    worms: 1,
                })
                .collect();
            let spots: Vec<IVec2> = (0..n)
                .map(|i| IVec2::new(250 + 250 * i as i32, 299))
                .collect();
            w.setup_match(&teams, &spots, Fx::from_int(100))
                .expect("setup");
            run(&mut w, &c, 5);
            w
        };
        let kill = |w: &mut World, team: u8| {
            let id = w
                .worms
                .iter()
                .find(|(_, m)| m.team == TeamId(team))
                .map(|(id, _)| id)
                .expect("mole");
            let m = w.worms.get_mut(id).expect("mole");
            crate::worm::die(m, id, tt_proto::DamageSource::Fall, &mut w.events);
        };
        let dyn_id = c.weapons.id_of("dynamite").expect("dynamite");
        let mut w = setup(3);
        let _ = w.ammo(&c, TeamId(1), dyn_id);
        w.teams[1].ammo[dyn_id.0 as usize] = Some(3);
        let had = w.ammo(&c, TeamId(0), dyn_id).expect("limited");
        let before = present_teams(&w);
        let fell = before[1].expect("present").x.floor_int();
        kill(&mut w, 1);
        donor_drop(&mut w, &before);
        let (id, card) = w
            .crates
            .iter()
            .find(|(_, k)| k.contents == CrateContents::Donor(TeamId(1)))
            .map(|(id, k)| (id, k.clone()))
            .expect("a donor card");
        assert!(
            (card.pos.x.floor_int() - fell).abs() <= 1,
            "where it fell: {:?}",
            card.pos
        );
        assert!(card.parachute);
        let me = w
            .worms
            .iter()
            .find(|(_, m)| m.team == TeamId(0))
            .map(|(id, _)| id)
            .expect("me");
        collect(&mut w, &c, id, me, TeamId(0), &card);
        assert_eq!(
            w.ammo(&c, TeamId(0), dyn_id),
            Some(had + 3),
            "its dynamite is ours"
        );
        assert_eq!(w.ammo(&c, TeamId(1), dyn_id), Some(0));
        // And in a running match, from the step itself: thrown off the map, two teams left.
        let mut w = setup(3);
        let id = w
            .worms
            .iter()
            .find(|(_, m)| m.team == TeamId(2))
            .map(|(id, _)| id)
            .expect("mole");
        if let Some(m) = w.worms.get_mut(id) {
            m.pos = tt_proto::Vec2Fx::from_ints(-1500, 100);
            m.motion.mode = crate::worm::MovementMode::Air;
        }
        let evs = run(&mut w, &c, 2);
        assert!(
            evs.iter().any(|e| matches!(e, SimEvent::Died { .. })),
            "it's lost"
        );
        assert!(evs
            .iter()
            .any(|e| matches!(e, SimEvent::CrateDropped { .. })));
        // Decided: the last enemy falling drops nothing.
        let mut w = setup(2);
        kill(&mut w, 1);
        let evs = run(&mut w, &c, 1);
        assert!(!evs
            .iter()
            .any(|e| matches!(e, SimEvent::CrateDropped { .. })));
        // Off by default.
        let mut w = setup(3);
        w.rules.crates.donor = false;
        kill(&mut w, 1);
        let evs = run(&mut w, &c, 1);
        assert!(!evs
            .iter()
            .any(|e| matches!(e, SimEvent::CrateDropped { .. })));
    }

    #[test]
    fn crazy_crates_drop_a_crate_every_turn() {
        use crate::turn::TeamSetup;
        let c = base().for_preset("crazy_crates").expect("scheme");
        let mut w = world(&c);
        let teams = [
            TeamSetup {
                player: tt_proto::PlayerId(0),
                worms: 1,
            },
            TeamSetup {
                player: tt_proto::PlayerId(1),
                worms: 1,
            },
        ];
        w.setup_match(
            &teams,
            &[IVec2::new(300, 299), IVec2::new(700, 299)],
            Fx::from_int(100),
        )
        .expect("setup");
        let mut drops = 0;
        let mut turns = 0;
        for _ in 0..4 {
            let mut i = TickInput::empty(w.tick, 2);
            let me = w.active.map_or(0, |a| a.player.0 as usize);
            i.players[me].command = Some(tt_proto::Command::SkipTurn);
            w.step(&i, &c);
            let mut evs: Vec<SimEvent> = w.events.drain().collect();
            for _ in 0..400 {
                w.step(&TickInput::empty(w.tick, 2), &c);
                evs.extend(w.events.drain());
            }
            drops += evs
                .iter()
                .filter(|e| matches!(e, SimEvent::CrateDropped { .. }))
                .count();
            turns += evs
                .iter()
                .filter(|e| matches!(e, SimEvent::TurnStarted { .. }))
                .count();
        }
        assert!(turns >= 3, "{turns} turns");
        assert_eq!(
            drops + 1,
            turns,
            "rate 1.0: a crate before every turn but the first"
        );
    }
}
