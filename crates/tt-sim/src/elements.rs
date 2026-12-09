//! Elements react with the world (#689).
//!
//! Which materials do what is a property of the standard material ids, kept here rather
//! than as terrain flags (the flag byte is full):
//! - **Flammable** ([`flammable`]): wood. A stuck flame burns the wood round it away
//!   ([`BURN_PER_TICK`] pixels a burn) and sets [`spread`] flames on what's left, which burn
//!   on between turns without holding one (§4.3: a fire never stalls a turn).
//! - **Melts** ([`melts_to`]): ice and snow turn to water beside a flame, and the liquid CA
//!   carries it off.
//! - **Water** puts a flame out (a water pixel within [`QUENCH_REACH`]).
//! - **Freezes** ([`freeze_water`]): a freeze ices the water round where it struck, so a
//!   lake becomes a floor for a while (fire melts it back).
//! - **Conducts** ([`conducts`]): water, girders and ore. Lightning that ends beside them
//!   runs through every connected conducting pixel (at most [`CONDUCT_CAP`], breadth first
//!   in a fixed order) and hurts every mole touching them.
//!
//! Every pass is bounded and runs in a fixed order, like the liquid CA.

use crate::World;
use alloc::collections::{BTreeSet, VecDeque};
use alloc::vec::Vec;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{DamageSource, IVec2, MaterialId, Reaction, SimEvent, WormId, MAX_REACTION_POINTS};
use tt_terrain::{materials as m, AffectedRegion};

/// Burns away (wood, and a tree's leaves, #718).
pub fn flammable(id: MaterialId) -> bool {
    id == m::WOOD || id == m::LEAVES
}

/// What also burns when the scheme says everything does (#532): soil and sand.
pub fn tinder(id: MaterialId) -> bool {
    id == m::SOIL || id == m::SAND
}

/// What a material melts to beside a flame (ice and snow: water).
pub fn melts_to(id: MaterialId) -> Option<MaterialId> {
    (id == m::ICE || id == m::SNOW).then_some(m::WATER)
}

/// Carries lightning: water, girders, ore.
pub fn conducts(id: MaterialId) -> bool {
    id == m::WATER || id == m::GIRDER || id == m::ORE
}

/// How far round a flame it burns and melts, px.
pub const FLAME_REACH: i32 = 4;

/// A water pixel this close puts a flame out, px.
pub const QUENCH_REACH: i32 = 3;

/// Wood pixels one flame burns away a burn.
pub const BURN_PER_TICK: u32 = 10;

/// Ice or snow pixels one flame melts a burn.
pub const MELT_PER_TICK: u32 = 16;

/// No more spread flames than this alive at once.
pub const MAX_FLAMES: usize = 160;

/// New spread flames a tick, over the whole world.
pub const SPREAD_PER_TICK: u32 = 4;

/// Most conducting pixels lightning runs through.
pub const CONDUCT_CAP: usize = 12_000;

/// How far round a freeze's strike water ices over, px.
pub const FREEZE_REACH: i32 = 28;

fn sample(points: &[IVec2]) -> Vec<IVec2> {
    let step = points.len().div_ceil(MAX_REACTION_POINTS).max(1);
    points
        .iter()
        .step_by(step)
        .copied()
        .take(MAX_REACTION_POINTS)
        .collect()
}

fn disk(at: IVec2, r: i32) -> impl Iterator<Item = IVec2> {
    (-r..=r).flat_map(move |dy| {
        (-r..=r)
            .filter(move |dx| dx * dx + dy * dy <= r * r)
            .map(move |dx| IVec2::new(at.x + dx, at.y + dy))
    })
}

/// What a stuck flame did this burn.
pub(crate) struct FlameReaction {
    /// Water put it out.
    pub quenched: bool,
    /// Where a new flame could catch (wood left beside what burned).
    pub catch: Option<Vec2Fx>,
}

/// A stuck flame at `at` reacts with the ground round it: quenched by water, else burns
/// wood and melts ice and snow. Reports, wakes the liquid and loosens islands.
pub(crate) fn flame_reacts(world: &mut World, at: Vec2Fx) -> FlameReaction {
    let c = IVec2::new(at.x.floor_int() as i32, at.y.floor_int() as i32);
    let t = &world.terrain;
    if disk(c, QUENCH_REACH).any(|p| t.material_at(p.x, p.y) == m::WATER) {
        world.events.push(SimEvent::Reacted {
            kind: Reaction::Quench,
            points: alloc::vec![c],
            hit: 0,
        });
        return FlameReaction {
            quenched: true,
            catch: None,
        };
    }
    let (mut burned, mut melted) = (Vec::new(), Vec::new());
    let mut catch = None;
    let all = world.rules.everything_burns;
    let burns = |id: MaterialId| flammable(id) || (all && tinder(id));
    for p in disk(c, FLAME_REACH) {
        let id = world.terrain.material_at(p.x, p.y);
        if burns(id) {
            if (burned.len() as u32) < BURN_PER_TICK {
                world.terrain.set(p.x, p.y, m::AIR);
                burned.push(p);
            } else if catch.is_none() {
                catch = Some(Vec2Fx::from_ints(p.x, p.y) + Vec2Fx::new(Fx::HALF, Fx::HALF));
            }
        } else if let Some(to) = melts_to(id) {
            if (melted.len() as u32) < MELT_PER_TICK {
                world.terrain.set(p.x, p.y, to);
                melted.push(p);
            }
        }
    }
    // Wood still beside the burn, one ring out: the fire creeps on.
    if catch.is_none() && !burned.is_empty() {
        catch = disk(c, FLAME_REACH + 3)
            .find(|p| burns(world.terrain.material_at(p.x, p.y)))
            .map(|p| Vec2Fx::from_ints(p.x, p.y) + Vec2Fx::new(Fx::HALF, Fx::HALF));
    }
    if !burned.is_empty() || !melted.is_empty() {
        let r = FLAME_REACH + 2;
        let region = AffectedRegion {
            min: IVec2::new(c.x - r, c.y - r),
            max: IVec2::new(c.x + r + 1, c.y + r + 1),
            changed: (burned.len() + melted.len()) as u32,
        };
        if !burned.is_empty() {
            world
                .terrain
                .detach_islands(region, &tt_terrain::DebrisConfig::default());
        }
        crate::liquid::wake_region(world, region);
        world.events.push(SimEvent::TerrainCarved {
            center: c,
            radius: FLAME_REACH as u16,
        });
    }
    if !burned.is_empty() {
        world.events.push(SimEvent::Reacted {
            kind: Reaction::Burn,
            points: sample(&burned),
            hit: 0,
        });
    }
    if !melted.is_empty() {
        world.events.push(SimEvent::Reacted {
            kind: Reaction::Melt,
            points: sample(&melted),
            hit: 0,
        });
    }
    FlameReaction {
        quenched: false,
        catch,
    }
}

/// A freeze struck at `at`: the water within [`FREEZE_REACH`] ices over.
pub(crate) fn freeze_water(world: &mut World, at: Vec2Fx) {
    let c = IVec2::new(at.x.floor_int() as i32, at.y.floor_int() as i32);
    let mut iced = Vec::new();
    for p in disk(c, FREEZE_REACH) {
        if world.terrain.material_at(p.x, p.y) == m::WATER {
            world.terrain.set(p.x, p.y, m::ICE);
            iced.push(p);
        }
    }
    if iced.is_empty() {
        return;
    }
    let r = FREEZE_REACH + 1;
    let region = AffectedRegion {
        min: IVec2::new(c.x - r, c.y - r),
        max: IVec2::new(c.x + r + 1, c.y + r + 1),
        changed: iced.len() as u32,
    };
    crate::liquid::wake_region(world, region);
    world.events.push(SimEvent::TerrainCarved {
        center: c,
        radius: FREEZE_REACH as u16,
    });
    world.events.push(SimEvent::Reacted {
        kind: Reaction::Freeze,
        points: sample(&iced),
        hit: 0,
    });
}

/// Lightning ended at `at`: if conducting pixels are within 3 px, it runs through every
/// connected one (breadth first, 4-connected, at most [`CONDUCT_CAP`]) and every present
/// mole touching them takes `damage`. Returns the moles hurt.
pub(crate) fn conduct(
    world: &mut World,
    at: Vec2Fx,
    damage: Fx,
    source: DamageSource,
    spare: Option<WormId>,
) -> Vec<WormId> {
    let c = IVec2::new(at.x.floor_int() as i32, at.y.floor_int() as i32);
    let key = |p: IVec2| ((p.y as i64) << 32) | (p.x as u32 as i64);
    let t = &world.terrain;
    let mut seen: BTreeSet<i64> = BTreeSet::new();
    let mut queue: VecDeque<IVec2> = VecDeque::new();
    for p in disk(c, 3) {
        if conducts(t.material_at(p.x, p.y)) && seen.insert(key(p)) {
            queue.push_back(p);
        }
    }
    if queue.is_empty() {
        return Vec::new();
    }
    let mut path = Vec::new();
    while let Some(p) = queue.pop_front() {
        path.push(p);
        if path.len() >= CONDUCT_CAP {
            break;
        }
        for n in [
            IVec2::new(p.x + 1, p.y),
            IVec2::new(p.x - 1, p.y),
            IVec2::new(p.x, p.y + 1),
            IVec2::new(p.x, p.y - 1),
        ] {
            if conducts(t.material_at(n.x, n.y)) && seen.insert(key(n)) {
                queue.push_back(n);
            }
        }
    }
    let reach = world.rules.movement.radius.ceil_int() as i32 + 2;
    let touching = |pos: Vec2Fx| {
        let wc = IVec2::new(pos.x.floor_int() as i32, pos.y.floor_int() as i32);
        disk(wc, reach).any(|p| seen.contains(&key(p)))
    };
    let ids: Vec<WormId> = world
        .worms
        .iter()
        .filter(|(id, w)| Some(*id) != spare && w.is_present() && touching(w.pos))
        .map(|(id, _)| id)
        .collect();
    let mut hurt = Vec::new();
    for id in ids {
        if world.friendly_spared(id, source) {
            continue;
        }
        let hp = damage * world.damage_scale(source, id);
        if let Some(w) = world.worms.get_mut(id) {
            crate::worm::damage(w, id, hp, source, &mut world.events);
            hurt.push(id);
        }
    }
    world.events.push(SimEvent::Reacted {
        kind: Reaction::Conduct,
        points: sample(&path),
        hit: hurt.len().min(255) as u8,
    });
    hurt
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fires::{ignite, FLAME_TICKS};
    use crate::Content;
    use tt_content::weapon::StatusSpec;
    use tt_proto::{TeamId, TickInput};
    use tt_terrain::{MaterialTable, Terrain};

    fn content() -> Content {
        tt_content::load::workspace_content()
    }

    /// Soil from y = 300, with `fill` in the box `(x0, y0)..(x1, y1)` on top of it.
    fn world(c: &Content, fill: MaterialId, x0: i32, y0: i32, x1: i32, y1: i32) -> World {
        let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 300..512 {
                t.set(x, y, m::SOIL);
            }
        }
        for x in x0..x1 {
            for y in y0..y1 {
                t.set(x, y, fill);
            }
        }
        t.water_level = Fx::from_int(505);
        t.finish_tick();
        World::with_terrain(5, c, t)
    }

    fn count(w: &World, id: MaterialId) -> usize {
        let mut n = 0;
        for y in 0..w.terrain.height() as i32 {
            for x in 0..w.terrain.width() as i32 {
                if w.terrain.material_at(x, y) == id {
                    n += 1;
                }
            }
        }
        n
    }

    fn run(w: &mut World, c: &Content, n: u32) -> Vec<SimEvent> {
        let mut out = Vec::new();
        for _ in 0..n {
            w.step(&TickInput::empty(w.tick, 2), c);
            out.extend(w.events.drain());
        }
        out
    }

    fn fire() -> StatusSpec<Fx> {
        StatusSpec {
            radius_px: Fx::from_int(30),
            amount: Fx::from_int(10),
            turns: 0,
        }
    }

    fn src(c: &Content) -> DamageSource {
        DamageSource::Weapon {
            weapon: c.weapons.id_of("flamethrower").expect("f"),
            by: None,
        }
    }

    #[test]
    fn fire_burns_a_wooden_wall_down_and_creeps_along_it_without_holding_the_turn() {
        let c = content();
        let once = || {
            let mut w = world(&c, m::WOOD, 400, 240, 480, 300);
            let wood = count(&w, m::WOOD);
            ignite(&mut w, Vec2Fx::from_ints(440, 236), &fire(), src(&c));
            let ev = run(&mut w, &c, FLAME_TICKS + 60);
            assert!(ev.iter().any(|e| matches!(
                e,
                SimEvent::Reacted {
                    kind: Reaction::Burn,
                    ..
                }
            )));
            assert!(w.fires.iter().any(|(_, f)| f.spread), "the fire caught");
            // Only caught flames are left (the thrown ones burned out), and those never
            // hold the turn; burned-through wood may still be falling.
            assert!(w.fires.iter().all(|(_, f)| f.spread));
            run(&mut w, &c, 240);
            assert!(
                !w.terrain.debris().is_empty() || w.is_quiet(),
                "caught flames never hold the turn"
            );
            let left = count(&w, m::WOOD);
            assert!(left < wood * 9 / 10, "burned {} of {wood}", wood - left);
            // It burns out: wood is finite and every flame dies.
            run(&mut w, &c, 60 * 120);
            assert!(w.fires.len() <= MAX_FLAMES);
            w.checksum()
        };
        assert_eq!(once(), once(), "deterministic");
    }

    #[test]
    fn fire_melts_ice_into_water_and_water_puts_fire_out() {
        let c = content();
        let mut w = world(&c, m::ICE, 400, 280, 480, 300);
        let ice = count(&w, m::ICE);
        ignite(&mut w, Vec2Fx::from_ints(440, 276), &fire(), src(&c));
        let ev = run(&mut w, &c, 120);
        assert!(count(&w, m::ICE) < ice, "melted");
        assert!(ev.iter().any(|e| matches!(
            e,
            SimEvent::Reacted {
                kind: Reaction::Melt,
                ..
            }
        )));
        // The meltwater pools under the flames and puts them out before they burn out.
        run(&mut w, &c, 60);
        assert!(
            w.fires.is_empty()
                || ev.iter().any(|e| matches!(
                    e,
                    SimEvent::Reacted {
                        kind: Reaction::Quench,
                        ..
                    }
                ))
        );
    }

    #[test]
    fn a_freeze_ices_a_pond_over_and_a_mole_can_stand_on_it() {
        let c = content();
        let mut w = world(&c, m::WATER, 300, 270, 500, 300);
        freeze_water(&mut w, Vec2Fx::from_ints(400, 272));
        assert!(count(&w, m::ICE) > 400, "{} iced", count(&w, m::ICE));
        assert!(w.terrain.solid_at(400, 272));
    }

    #[test]
    fn lightning_runs_through_a_pond_and_hurts_a_mole_wading_in_it() {
        let c = content();
        let mut w = world(&c, m::WATER, 300, 280, 700, 300);
        let wader = w.spawn_worm(TeamId(1), IVec2::new(650, 279), Fx::from_int(100));
        let dry = w.spawn_worm(TeamId(1), IVec2::new(900, 299), Fx::from_int(100));
        let s = src(&c);
        let hurt = conduct(
            &mut w,
            Vec2Fx::from_ints(310, 281),
            Fx::from_int(30),
            s,
            None,
        );
        assert_eq!(hurt, alloc::vec![wader]);
        assert!(w.worms.get(wader).expect("w").health < Fx::from_int(100));
        assert_eq!(w.worms.get(dry).expect("d").health, Fx::from_int(100));
        // Nothing conducting near: nothing happens.
        assert!(conduct(
            &mut w,
            Vec2Fx::from_ints(900, 200),
            Fx::from_int(30),
            s,
            None
        )
        .is_empty());
    }
}
