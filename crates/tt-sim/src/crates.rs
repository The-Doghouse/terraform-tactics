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

use crate::effects::{self, EffectCtx};
use crate::World;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_content::weapon::{Ammo, LaunchKind, Tag};
use tt_content::Content;
use tt_fixed::{Fx, Vec2Fx};
use tt_mapgen::{ReachField, ReachRules};
use tt_proto::{CrateContents, CrateId, IVec2, SimEvent, WeaponId};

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
}

/// The `CrateDrop` phase: maybe drop one crate.
pub(crate) fn drop_phase(world: &mut World) {
    let rules = &world.rules.crates;
    if rules.rate <= Fx::ZERO {
        return;
    }
    let mut rng = world.rng.fork(crate::rng_domains::CRATES);
    if rng.unit() >= rules.rate {
        return;
    }
    let health_ok = rules.health > Fx::ZERO;
    let vehicles = rules.vehicle_chance > Fx::ZERO && !rules.vehicle_calls.is_empty();
    let contents = if rules.trap_blast.is_some() && rng.unit() < rules.trap_chance {
        CrateContents::Trap
    } else if vehicles && rng.unit() < rules.vehicle_chance {
        let n = rules.vehicle_calls.len() as u64;
        CrateContents::Weapon(rules.vehicle_calls[rng.below(n) as usize])
    } else if health_ok && rng.below(10) < 3 {
        CrateContents::Health(rules.health.ceil_int().clamp(0, u16::MAX as i64) as u16)
    } else {
        let total = rules.weights.iter().fold(Fx::ZERO, |a, (_, w)| a + *w);
        if total <= Fx::ZERO {
            if !health_ok {
                return;
            }
            CrateContents::Health(rules.health.ceil_int().clamp(0, u16::MAX as i64) as u16)
        } else {
            let mut pick = rng.unit() * total;
            let mut chosen = rules.weights[rules.weights.len() - 1].0;
            for (id, w) in &rules.weights {
                if pick < *w {
                    chosen = *id;
                    break;
                }
                pick -= *w;
            }
            CrateContents::Weapon(chosen)
        }
    };
    let Some((x, top)) = landing_column(world, &mut rng) else {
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
    });
    world.events.push(SimEvent::CrateDropped { id, pos });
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

/// Fall, sink and pickup for every crate, in index order.
pub(crate) fn step_all(world: &mut World, content: &Content) {
    let ids: Vec<CrateId> = world.crates.iter().map(|(id, _)| id).collect();
    for id in ids {
        let Some(mut c) = world.crates.get(id).cloned() else {
            continue;
        };
        if c.resting
            && !world
                .terrain
                .circle_overlaps(c.pos + Vec2Fx::new(Fx::ZERO, Fx::ONE), RADIUS)
        {
            c.resting = false;
        }
        if !c.resting {
            if c.parachute {
                c.vel = Vec2Fx::new(Fx::ZERO, PARACHUTE_SPEED);
            } else {
                c.vel.y += world.rules.movement.gravity;
                let max = world.rules.movement.max_speed;
                let s = c.vel.length();
                if s > max {
                    c.vel *= max / s;
                }
            }
            let to = c.pos + c.vel;
            match world.terrain.swept_circle(c.pos, to, RADIUS) {
                Some(hit) => {
                    c.pos = hit.pos;
                    c.vel = Vec2Fx::ZERO;
                    c.resting = true;
                    c.parachute = false;
                }
                None => c.pos = to,
            }
        }
        let t = &world.terrain;
        let (w, h) = (
            Fx::from_int(t.width() as i32),
            Fx::from_int(t.height() as i32),
        );
        if c.pos.y >= t.water_level || c.pos.y > h || c.pos.x < -w || c.pos.x > w * 2 {
            if c.pos.y >= t.water_level {
                world.events.push(SimEvent::Splash {
                    pos: c.pos,
                    strength: Fx::HALF,
                });
            }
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use tt_proto::{IVec2, TeamId, TickInput};
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    fn base() -> Content {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        tt_content::load::load_dir(&root).expect("content").0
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
        for id in ["uzi", "mortar", "handgun", "fire_punch", "prod"] {
            assert!(!normal.iter().any(|x| x == id), "{id}");
        }
        // Shopper makes them crate-only (Limited(0)), so there they come in crates.
        let shop = ids("shopper");
        assert!(shop.iter().any(|x| x == "uzi") && shop.iter().any(|x| x == "mortar"));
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
        assert!(ids.contains(&"banana_bomb") && !ids.contains(&"cluster_fragment"));
        assert!(
            !ids.contains(&"bazooka"),
            "crate_probability 0 is never in a crate"
        );
        assert!(w.rules.crates.rate > Fx::ZERO && w.rules.crates.trap_blast.is_some());
        // An exclusion removes a weapon.
        let mut s = c.schemes["intermediate"].clone();
        s.crates.exclusions.push("banana_bomb".into());
        let c2 = base().for_match(&s, None).expect("scheme");
        let w2 = world(&c2);
        assert!(w2
            .rules
            .crates
            .weights
            .iter()
            .all(|(id, _)| c2.weapons.get(*id).expect("w").id != "banana_bomb"));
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
            id: TeamId(0),
            palette_index: 0,
            player: tt_proto::PlayerId(0),
            next_worm: 0,
            surrendered: false,
            worms: alloc::vec![worm],
            ammo: Vec::new(),
        });
        run(&mut w, &c, 20);
        let at = w.worms.get(worm).expect("w").pos;
        let banana = c.weapons.id_of("banana_bomb").expect("b");
        let before = w.ammo(&c, TeamId(0), banana);
        let place = |w: &mut World, contents| {
            w.crates.insert(CratePickup {
                pos: at,
                vel: Vec2Fx::ZERO,
                resting: true,
                parachute: false,
                contents,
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
    fn blasts_knock_crates_out_of_the_sky() {
        let c = base();
        let mut w = world(&c);
        let id = w.crates.insert(CratePickup {
            pos: Vec2Fx::from_ints(500, 100),
            vel: Vec2Fx::ZERO,
            resting: false,
            parachute: true,
            contents: CrateContents::Health(10),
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
