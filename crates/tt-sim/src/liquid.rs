//! Liquid terrain (lava, water pixels): a deterministic cellular automaton (CLAUDE.md §8.2,
//! §21 "Lava/water CA").
//!
//! Liquid pixels are terrain materials (`LIQUID` flag). Only **active** cells are processed:
//! - [`LiquidState::active`] is ordered bottom-up, then left to right. That fixed order is
//!   the determinism contract, and it lets a column fall in one pass.
//! - The CA steps once every [`CA_INTERVAL`] ticks (1/6 rate) and processes at most
//!   [`CA_BUDGET`] cells. The rest wait for the next step, so the worst-case cost per tick
//!   is bounded however much lava there is.
//! - Each cell tries to move **down**, then **diagonally down** (the side it tries first
//!   alternates with the step parity, so neither side is favoured). Then **sideways**:
//!   - under pressure (liquid on top), into either free side;
//!   - otherwise one step toward the nearest **drop** within [`SPREAD`] px along its row
//!     (an open cell with air below it).
//!
//!   The drop doesn't move while a cell walks toward it, so nothing oscillates. A cell
//!   with no drop in reach settles. Piles therefore level out into puddles, and every
//!   flow terminates.
//! - A cell that moved wakes the liquid within ±[`WAKE`] px of where it was (3 rows). A
//!   cell that could not move goes inactive.
//! - Craters wake the liquid in their region ([`wake_region`]), so lava pours into fresh
//!   holes.
//!
//! Worms touching a hazardous liquid pixel (lava) take [`LiquidRules::lava_damage_per_s`],
//! applied on CA steps.

use crate::World;
use alloc::collections::BTreeSet;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;
use tt_proto::{DamageSource, MaterialId};
use tt_terrain::{AffectedRegion, MaterialFlags, Terrain};

/// Ticks between CA steps.
pub const CA_INTERVAL: u64 = 6;
/// Most cells processed per CA step.
pub const CA_BUDGET: usize = 4096;
/// Half-width of the area a moving cell wakes (3 rows tall), px.
pub const WAKE: i32 = 8;
/// How far an uncovered cell looks along its row for a drop, px.
pub const SPREAD: i32 = 48;

/// Liquid tuning (state).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LiquidRules {
    /// Damage to a worm touching lava, HP per second.
    pub lava_damage_per_s: Fx,
}

impl Default for LiquidRules {
    fn default() -> Self {
        LiquidRules {
            lava_damage_per_s: Fx::from_int(10),
        }
    }
}

/// Active cells, keyed `(u32::MAX − y, x)` so iteration runs bottom-up, then left to right.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LiquidState {
    /// Cells that may move.
    pub active: BTreeSet<(u32, u32)>,
    /// CA steps run (side-preference parity).
    pub steps: u64,
}

fn key(x: i32, y: i32) -> (u32, u32) {
    (u32::MAX - y as u32, x as u32)
}

fn in_bounds(t: &Terrain, x: i32, y: i32) -> bool {
    x >= 0 && y >= 0 && x < t.width() as i32 && y < t.height() as i32
}

fn is_liquid(t: &Terrain, x: i32, y: i32) -> bool {
    in_bounds(t, x, y)
        && t.material_flags(t.material_at(x, y))
            .contains(MaterialFlags::LIQUID)
}

fn is_air(t: &Terrain, x: i32, y: i32) -> bool {
    in_bounds(t, x, y) && t.material_at(x, y) == MaterialId(0)
}

impl LiquidState {
    /// Mark the liquid cell at `(x, y)` as able to move.
    pub fn wake(&mut self, t: &Terrain, x: i32, y: i32) {
        if is_liquid(t, x, y) {
            self.active.insert(key(x, y));
        }
    }
}

/// Wake every liquid cell in `region` and a 1-px border (after a crater or paint).
pub fn wake_region(world: &mut World, region: AffectedRegion) {
    if region.is_empty() {
        return;
    }
    // Sand and snow round the edit may pour (#521).
    world.terrain.wake_grains(region);
    wake_liquid(world, region);
}

/// Wake only the liquid in `region` and a 1-px border: a new world's map, whose grains map
/// generation already settled (props such as a snowman stand until disturbed).
pub fn wake_liquid(world: &mut World, region: AffectedRegion) {
    if region.is_empty() {
        return;
    }
    let t = &world.terrain;
    for y in (region.min.y - 1).max(0)..(region.max.y + 1).min(t.height() as i32) {
        for x in (region.min.x - 1).max(0)..(region.max.x + 1).min(t.width() as i32) {
            if is_liquid(t, x, y) {
                world.liquid.active.insert(key(x, y));
            }
        }
    }
}

/// Place a liquid pixel (eruptions) and wake it. Only into air.
pub fn pour(world: &mut World, x: i32, y: i32, m: MaterialId) {
    if is_air(&world.terrain, x, y) {
        world.terrain.set(x, y, m);
        world.liquid.active.insert(key(x, y));
    }
}

/// One tick: every [`CA_INTERVAL`] ticks, run a budgeted CA step and burn worms in lava.
pub(crate) fn step(world: &mut World) {
    if !world.tick.is_multiple_of(CA_INTERVAL) {
        return;
    }
    let parity = world.liquid.steps & 1 == 1;
    world.liquid.steps += 1;
    let mut batch = Vec::with_capacity(CA_BUDGET.min(world.liquid.active.len()));
    while batch.len() < CA_BUDGET {
        match world.liquid.active.pop_first() {
            Some(k) => batch.push(k),
            None => break,
        }
    }
    let mut woken: Vec<(u32, u32)> = Vec::new();
    for (ry, x) in batch {
        let (x, y) = (x as i32, (u32::MAX - ry) as i32);
        let t = &mut world.terrain;
        if !is_liquid(t, x, y) {
            continue; // already moved by a neighbour, or carved
        }
        let m = t.material_at(x, y);
        let (first, second) = if parity { (1, -1) } else { (-1, 1) };
        let pressure = is_liquid(t, x, y - 1);
        let target = [(0, 1), (first, 1), (second, 1)]
            .into_iter()
            .chain(
                pressure
                    .then_some([(first, 0), (second, 0)])
                    .into_iter()
                    .flatten(),
            )
            .map(|(dx, dy)| (x + dx, y + dy))
            .find(|&(nx, ny)| is_air(t, nx, ny))
            .or_else(|| toward_drop(t, x, y).map(|s| (x + s, y)));
        if let Some((nx, ny)) = target {
            t.set(x, y, MaterialId(0));
            t.set(nx, ny, m);
            woken.push(key(nx, ny));
            // Wake liquid near the vacated cell: neighbours may fall into it, and cells
            // a few px away may now see a drop.
            for dy in -1..=1 {
                for dx in -WAKE..=WAKE {
                    if is_liquid(t, x + dx, y + dy) {
                        woken.push(key(x + dx, y + dy));
                    }
                }
            }
        }
    }
    world.liquid.active.extend(woken);
    burn(world);
}

/// Grains awake at most per tick (#521).
pub const GRAIN_BUDGET: usize = 3072;

/// One tick of granular ground (#521, `tt_terrain::grains`): pour the awake sand and snow,
/// wake liquid a sinking grain pushed up, and report where it poured.
pub(crate) fn pour_grains(world: &mut World) {
    if world.terrain.grains_awake() == 0 {
        return;
    }
    let parity = world.tick & 1 == 1;
    let step = world.terrain.step_grains(GRAIN_BUDGET, parity);
    for (x, y) in step.displaced {
        world.liquid.wake(&world.terrain, x, y);
    }
    if step.moved == 0 {
        return;
    }
    // Group the sample by material, a few points each.
    let mut by: Vec<(MaterialId, Vec<tt_proto::IVec2>)> = Vec::new();
    for (x, y) in step.streams {
        let m = world.terrain.material_at(x, y);
        let i = match by.iter().position(|(k, _)| *k == m) {
            Some(i) => i,
            None => {
                by.push((m, Vec::new()));
                by.len() - 1
            }
        };
        if by[i].1.len() < tt_proto::MAX_POUR_POINTS {
            by[i].1.push(tt_proto::IVec2::new(x, y));
        }
    }
    let n = by.len().max(1) as u32;
    for (material, points) in by {
        world.events.push(tt_proto::SimEvent::GrainsPoured {
            points,
            material,
            moved: step.moved / n,
        });
    }
}

/// Direction (−1/+1) of the nearest drop along row `y` within [`SPREAD`]: walking over air
/// cells, a cell whose underside is air. Ties go to −x, a **fixed** choice: with an
/// alternating one, a cell exactly between two drops would walk back and forth forever.
fn toward_drop(t: &Terrain, x: i32, y: i32) -> Option<i32> {
    let mut open = [true, true];
    for d in 1..=SPREAD {
        for (i, s) in [-1, 1].into_iter().enumerate() {
            if !open[i] {
                continue;
            }
            let nx = x + s * d;
            if !is_air(t, nx, y) {
                open[i] = false;
            } else if is_air(t, nx, y + 1) {
                return Some(s);
            }
        }
    }
    None
}

/// Worms touching a hazardous liquid take lava damage for one CA interval.
fn burn(world: &mut World) {
    let dmg =
        world.rules.liquid.lava_damage_per_s * CA_INTERVAL as i32 / crate::TICKS_PER_SECOND as i32;
    if dmg <= Fx::ZERO {
        return;
    }
    let r = world.rules.movement.radius.ceil_int() as i32 + 1;
    let ids: Vec<tt_proto::WormId> = world.worms.iter().map(|(id, _)| id).collect();
    for id in ids {
        let Some(w) = world.worms.get(id) else {
            continue;
        };
        if !w.is_alive() {
            continue;
        }
        let (cx, cy) = (w.pos.x.floor_int() as i32, w.pos.y.floor_int() as i32);
        let t = &world.terrain;
        let touching = (-r..=r).any(|dy| {
            (-r..=r).any(|dx| {
                dx * dx + dy * dy <= r * r
                    && in_bounds(t, cx + dx, cy + dy)
                    && t.material_flags(t.material_at(cx + dx, cy + dy))
                        .contains(MaterialFlags::LIQUID | MaterialFlags::HAZARD)
            })
        });
        if touching {
            if let Some(w) = world.worms.get_mut(id) {
                crate::worm::damage(w, id, dmg, DamageSource::Environment, &mut world.events);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Content;
    use tt_proto::{IVec2, TeamId, TickInput};
    use tt_terrain::{materials as m, MaterialTable};

    /// A walled basin: floor at y = 200, walls at x = 100 and x = 300.
    fn basin() -> World {
        let mut t = Terrain::new(512, 256, &MaterialTable::standard());
        for x in 0..512 {
            for y in 200..256 {
                t.set(x, y, m::ROCK);
            }
        }
        for y in 100..200 {
            for x in 95..100 {
                t.set(x, y, m::ROCK);
            }
            for x in 300..305 {
                t.set(x, y, m::ROCK);
            }
        }
        t.finish_tick();
        World::with_terrain(1, &Content::default(), t)
    }

    fn lava(w: &World) -> usize {
        let mut n = 0;
        for y in 0..256 {
            for x in 0..512 {
                if w.terrain.material_at(x, y) == m::LAVA {
                    n += 1;
                }
            }
        }
        n
    }

    fn run(w: &mut World, ticks: u32) {
        for _ in 0..ticks {
            w.step(&TickInput::empty(w.tick, 0), &Content::default());
        }
    }

    #[test]
    fn a_crater_in_a_dune_pours_and_comes_to_rest_deterministically() {
        // #521: a dune with a mole on it; a crater undercuts it and the sand pours.
        let mut t = Terrain::new(512, 256, &MaterialTable::standard());
        for x in 0..512 {
            for y in 200..256 {
                t.set(x, y, m::ROCK);
            }
            for y in 140..200 {
                t.set(x, y, m::SAND);
            }
        }
        t.finish_tick();
        let mut w = World::with_terrain(1, &Content::default(), t);
        assert_eq!(
            w.terrain.grains_awake(),
            0,
            "a new world's map is left at rest"
        );
        w.spawn_worm(TeamId(0), IVec2::new(150, 139), Fx::from_int(100));
        run(&mut w, 30);
        let region = w.terrain.carve_circle(IVec2::new(180, 160), 28);
        wake_region(&mut w, region);
        let mut twin = w.clone();
        let mut poured = 0;
        for _ in 0..600 {
            w.step(&TickInput::empty(w.tick, 0), &Content::default());
            for e in w.events.drain() {
                if let tt_proto::SimEvent::GrainsPoured {
                    points, material, ..
                } = e
                {
                    assert_eq!(material, m::SAND);
                    assert!(!points.is_empty() && points.len() <= tt_proto::MAX_POUR_POINTS);
                    poured += 1;
                }
            }
        }
        assert!(poured > 10, "it poured for {poured} ticks");
        assert_eq!(w.terrain.grains_awake(), 0, "and came to rest");
        // The mole slid in with it, and is still in the world, unburied.
        let (_, mole) = w.worms.iter().next().expect("mole");
        assert!(mole.is_alive());
        let (x, y) = (mole.pos.x.floor_int() as i32, mole.pos.y.floor_int() as i32);
        assert!(!w.terrain.is_solid(x, y), "not buried");
        run(&mut twin, 600);
        assert_eq!(w.checksum(), twin.checksum());
    }

    #[test]
    fn a_blob_falls_spreads_into_a_puddle_and_settles() {
        let run_once = || {
            let mut w = basin();
            for y in 120..140 {
                for x in 190..210 {
                    pour(&mut w, x, y, m::LAVA);
                }
            }
            assert_eq!(lava(&w), 400);
            // Flow is 1 px per CA step (10 px/s): give it time to cover the basin.
            run(&mut w, 6 * 1500);
            assert_eq!(lava(&w), 400, "mass is conserved");
            assert!(w.liquid.active.is_empty(), "everything settled");
            // A puddle on the floor: much wider than tall.
            let row = |y| {
                (100..300)
                    .filter(|&x| w.terrain.material_at(x, y) == m::LAVA)
                    .count()
            };
            assert!(row(199) > 100, "spread out: {}", row(199));
            assert_eq!(row(170), 0, "no tower left");
            w.checksum()
        };
        assert_eq!(run_once(), run_once(), "deterministic");
    }

    #[test]
    fn each_step_is_budgeted() {
        let mut w = basin();
        for y in 0..100 {
            for x in 100..200 {
                pour(&mut w, x, y, m::LAVA);
            }
        }
        let before = w.liquid.active.len();
        assert_eq!(before, 10_000);
        w.tick = 0;
        step(&mut w);
        // At most CA_BUDGET popped; moved cells and their neighbours come back.
        assert!(w.liquid.active.len() >= before - CA_BUDGET);
    }

    #[test]
    fn a_crater_lets_a_settled_pool_drain() {
        let mut w = basin();
        for x in 150..250 {
            for y in 195..200 {
                pour(&mut w, x, y, m::LAVA);
            }
        }
        run(&mut w, 6 * 800);
        assert!(w.liquid.active.is_empty());
        let r = w.terrain.carve_circle(IVec2::new(200, 208), 10);
        wake_region(&mut w, r);
        run(&mut w, 6 * 200);
        let below = (190..210)
            .filter(|&x| (205..225).any(|y| w.terrain.material_at(x, y) == m::LAVA))
            .count();
        assert!(below > 0, "lava poured into the hole");
    }

    #[test]
    fn lava_burns_worms_standing_in_it() {
        let mut w = basin();
        let worm = w.spawn_worm(TeamId(0), IVec2::new(200, 199), Fx::from_int(100));
        run(&mut w, 30);
        for x in 180..220 {
            for y in 196..200 {
                pour(&mut w, x, y, m::LAVA);
            }
        }
        run(&mut w, 60);
        let hp = w.worms.get(worm).expect("w").health;
        assert!(hp < Fx::from_int(95), "burned: {hp:?}");
    }
}
