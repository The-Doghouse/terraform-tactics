//! Map objects: proximity mines and oil barrels (CLAUDE.md §9.3).
//!
//! Objects live in [`World::objects`] and persist across turns. Each tick, in index order:
//! - **Physics:** an unsupported object falls (gravity, swept against the terrain) and comes
//!   to rest on first contact. If the ground under a resting object is removed, it falls
//!   again. Water or leaving the map sinks it (`Splash`).
//! - **Mines** arm after `arm_ticks` (mapgen mines start armed). An armed mine with a living
//!   worm within the trigger radius (`Rules::objects`) starts its fuse and emits
//!   `MineTriggered`. When the fuse runs out, a roll on the `MINES` stream decides whether it
//!   is a **dud** (`MineDud`, inert from then on) or goes off.
//! - **Barrels** take blast damage. At zero health they go off after a short chain delay, so
//!   chains stay bounded and run in a fixed order.
//! - Going off removes the object and runs the effects of its **blast weapon** (data: usually
//!   a `Fragment` weapon holding the explosion) through [`crate::effects::run`].
//!
//! Blasts ([`crate::effects::blast`]) fling objects, damage barrels and trigger mines.
//! Projectiles and hitscan rays stop on objects. The world is not quiet while an object is
//! moving or a fuse is burning.

use crate::body;
use crate::effects::{self, EffectCtx};
use crate::World;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_content::weapon::EntityKind;
use tt_content::Content;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{ObjectId, SimEvent, WeaponId};

/// Collision radius of every object, px.
pub const RADIUS: Fx = Fx::from_int(5);

/// Ticks between a barrel running out of health and going off (chain-reaction pacing).
pub const CHAIN_DELAY_TICKS: u32 = 4;

/// Object tuning (state; from the scheme's `mines` section).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ObjectRules {
    /// Mine fuse once triggered, ticks.
    pub mine_fuse_ticks: u32,
    /// Chance a mine is a dud when its fuse runs out.
    pub dud_chance: Fx,
    /// A worm whose edge is this close to a mine's centre triggers it, px.
    pub trigger_px: Fx,
    /// Ticks before a placed mine arms.
    pub arm_ticks: u32,
    /// Barrel health, HP of blast damage.
    pub barrel_health: Fx,
}

impl Default for ObjectRules {
    fn default() -> Self {
        ObjectRules {
            mine_fuse_ticks: 60,
            dud_chance: Fx::from_ratio(1, 10),
            trigger_px: Fx::from_int(24),
            arm_ticks: 2 * crate::TICKS_PER_SECOND,
            barrel_health: Fx::from_int(15),
        }
    }
}

/// A mine or oil barrel.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MapObject {
    /// What it is.
    pub kind: EntityKind,
    /// Centre, px.
    pub pos: Vec2Fx,
    /// Velocity, px/tick (0 while resting).
    pub vel: Vec2Fx,
    /// On the ground.
    pub resting: bool,
    /// Weapon whose effects run when it goes off.
    pub blast: WeaponId,
    /// Ticks until a mine arms (0 = armed).
    pub arm_ticks: u32,
    /// Burning fuse, ticks left (`None` = not triggered).
    pub fuse: Option<u32>,
    /// Mine fuse override, ticks (`None` = `ObjectRules::mine_fuse_ticks`).
    pub fuse_ticks: Option<u32>,
    /// A dud mine: inert.
    pub dud: bool,
    /// Barrel or device health left.
    pub health: Fx,
    /// The mole that placed it (devices, #692: its team owns it, and it's credited).
    #[serde(default)]
    pub owner: Option<tt_proto::WormId>,
    /// The weapon that placed it (a sentry's rounds are drawn as it).
    #[serde(default)]
    pub weapon: Option<WeaponId>,
    /// The way a device faces, -1 or +1 (0 for mines and barrels).
    #[serde(default)]
    pub facing: i8,
    /// Ticks a launch pad rests after a fling.
    #[serde(default)]
    pub cooldown: u32,
}

impl MapObject {
    /// Not moving and no fuse burning.
    pub fn is_quiet(&self) -> bool {
        self.resting && self.fuse.is_none()
    }
}

impl World {
    /// Add an object at `pos` moving at `vel`. `armed` mines skip the arming delay (mapgen);
    /// `fuse_ticks` overrides the scheme's mine fuse.
    pub fn spawn_object(
        &mut self,
        kind: EntityKind,
        pos: Vec2Fx,
        vel: Vec2Fx,
        blast: WeaponId,
        armed: bool,
        fuse_ticks: Option<u32>,
    ) -> ObjectId {
        let r = &self.rules.objects;
        self.objects.insert(MapObject {
            kind,
            pos,
            vel,
            resting: false,
            blast,
            arm_ticks: if armed || kind != EntityKind::Mine {
                0
            } else {
                r.arm_ticks
            },
            fuse: None,
            fuse_ticks,
            dud: false,
            health: if crate::devices::is_device(kind) {
                crate::devices::health_of(kind)
            } else {
                r.barrel_health
            },
            owner: None,
            weapon: None,
            facing: 0,
            cooldown: 0,
        })
    }

    /// Trigger mine `id` (sensing or a blast): start its fuse unless already burning or dud.
    pub(crate) fn trigger_object(&mut self, id: ObjectId) {
        let fuse_default = self.rules.objects.mine_fuse_ticks;
        let Some(o) = self.objects.get_mut(id) else {
            return;
        };
        if o.fuse.is_some() || o.dud {
            return;
        }
        let pos = o.pos;
        match o.kind {
            EntityKind::Mine => {
                o.fuse = Some(o.fuse_ticks.unwrap_or(fuse_default));
                self.events.push(SimEvent::MineTriggered { id, pos });
            }
            // Barrels and devices (#692) go off after a beat, so chains stay ordered.
            _ => o.fuse = Some(CHAIN_DELAY_TICKS),
        }
    }
}

/// Advance every object one tick, in index order.
pub(crate) fn step_all(world: &mut World, content: &Content) {
    let ids: Vec<ObjectId> = world.objects.iter().map(|(id, _)| id).collect();
    for id in ids {
        step_one(world, content, id);
    }
}

fn step_one(world: &mut World, content: &Content, id: ObjectId) {
    let Some(mut o) = world.objects.get(id).cloned() else {
        return;
    };
    // Physics.
    if o.resting && !body::supported(world, o.pos, RADIUS) {
        o.resting = false;
    }
    if !o.resting {
        body::fall(world, &mut o.vel);
        o.resting = body::sweep(world, &mut o.pos, &mut o.vel, RADIUS);
    }
    if body::lost(world, o.pos) {
        world.objects.remove(id);
        return;
    }
    // Arming and sensing (mines only).
    if o.kind == EntityKind::Mine && !o.dud {
        if o.arm_ticks > 0 {
            o.arm_ticks -= 1;
        } else if o.fuse.is_none() {
            let reach = world.rules.objects.trigger_px + world.rules.movement.radius;
            let near = world
                .worms
                .iter()
                .any(|(_, w)| w.is_present() && (w.pos - o.pos).length() <= reach);
            if near {
                if let Some(slot) = world.objects.get_mut(id) {
                    *slot = o.clone();
                }
                world.trigger_object(id);
                let Some(cur) = world.objects.get(id).cloned() else {
                    return;
                };
                o = cur;
            }
        }
    }
    // Launch pads (#692) fling whoever steps on them.
    if o.kind == EntityKind::LaunchPad && o.fuse.is_none() {
        crate::devices::pad(world, id, &mut o);
    }
    // Fuse.
    match o.fuse {
        Some(0) => {
            if o.kind == EntityKind::Mine {
                let mut rng = world.rng.fork(crate::rng_domains::MINES);
                if rng.unit() < world.rules.objects.dud_chance {
                    o.fuse = None;
                    o.dud = true;
                    world.events.push(SimEvent::MineDud { id, pos: o.pos });
                    if let Some(slot) = world.objects.get_mut(id) {
                        *slot = o;
                    }
                    return;
                }
            }
            go_off(world, content, id, &o);
            return;
        }
        Some(n) => o.fuse = Some(n - 1),
        None => {}
    }
    if let Some(slot) = world.objects.get_mut(id) {
        *slot = o;
    }
}

/// Remove object `id` and run its blast weapon's effects where it was.
fn go_off(world: &mut World, content: &Content, id: ObjectId, o: &MapObject) {
    world.objects.remove(id);
    crate::crafting::object(
        world,
        o.pos,
        o.kind == tt_content::weapon::EntityKind::Barrel,
    );
    let ctx = EffectCtx {
        weapon: o.blast,
        owner: None,
        dir: Vec2Fx::ZERO,
        immune: None,
    };
    effects::run(world, content, &ctx, o.pos);
}

/// Earliest `t ∈ [0, 1]` at which the segment `a → a + d` (thickened by `r`) touches an
/// object, and which one.
pub(crate) fn first_hit(world: &World, a: Vec2Fx, d: Vec2Fx, r: Fx) -> Option<(Fx, ObjectId)> {
    let mut best: Option<(Fx, ObjectId)> = None;
    for (id, o) in world.objects.iter() {
        if let Some(t) = crate::projectile::segment_disk(a, d, o.pos, RADIUS + r) {
            if best.is_none_or(|(b, _)| t < b) {
                best = Some((t, id));
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_proto::{IVec2, TeamId, TickInput};
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    fn content() -> Content {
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
        World::with_terrain(11, c, t)
    }

    fn run(w: &mut World, c: &Content, n: u32) -> Vec<SimEvent> {
        let mut out = Vec::new();
        for _ in 0..n {
            w.step(&TickInput::empty(w.tick, 0), c);
            out.extend(w.events.drain());
        }
        out
    }

    fn blast(c: &Content, id: &str) -> WeaponId {
        c.weapons.id_of(id).expect(id)
    }

    fn put(w: &mut World, c: &Content, kind: EntityKind, x: i32, armed: bool) -> ObjectId {
        let b = blast(
            c,
            if kind == EntityKind::Mine {
                "mine_blast"
            } else {
                "barrel_blast"
            },
        );
        w.spawn_object(
            kind,
            Vec2Fx::from_ints(x, 280),
            Vec2Fx::ZERO,
            b,
            armed,
            None,
        )
    }

    fn booms(ev: &[SimEvent]) -> usize {
        ev.iter()
            .filter(|e| matches!(e, SimEvent::Explosion { .. }))
            .count()
    }

    #[test]
    fn objects_fall_and_rest_and_keep_the_world_quiet() {
        let c = content();
        let mut w = world(&c);
        let id = put(&mut w, &c, EntityKind::Barrel, 500, true);
        assert!(!w.is_quiet());
        run(&mut w, &c, 60);
        let o = w.objects.get(id).expect("barrel");
        assert!(o.resting);
        assert!((o.pos.y - Fx::from_int(295)).abs() < Fx::ONE, "{:?}", o.pos);
        assert!(w.is_quiet());
        // Remove the ground: it falls again.
        w.terrain.carve_circle(IVec2::new(500, 310), 30);
        run(&mut w, &c, 30);
        assert!(w.objects.get(id).expect("b").pos.y > Fx::from_int(310));
    }

    #[test]
    fn a_worm_triggers_an_armed_mine_which_explodes_after_its_fuse() {
        let c = content();
        let mut w = world(&c);
        w.rules.objects.dud_chance = Fx::ZERO;
        let id = put(&mut w, &c, EntityKind::Mine, 500, true);
        run(&mut w, &c, 30);
        assert!(
            w.objects.get(id).is_some() && w.is_quiet(),
            "nobody near: nothing"
        );
        let worm = w.spawn_worm(TeamId(0), IVec2::new(515, 299), Fx::from_int(100));
        let ev = run(&mut w, &c, 10);
        assert!(ev
            .iter()
            .any(|e| matches!(e, SimEvent::MineTriggered { .. })));
        assert!(!w.is_quiet(), "a burning fuse holds the turn");
        let ev = run(&mut w, &c, 70);
        assert_eq!(booms(&ev), 1);
        assert!(w.objects.get(id).is_none());
        assert!(w.worms.get(worm).expect("w").health < Fx::from_int(100));
    }

    #[test]
    fn unarmed_mines_wait_and_duds_fizzle() {
        let c = content();
        let mut w = world(&c);
        w.rules.objects.dud_chance = Fx::ONE;
        let id = put(&mut w, &c, EntityKind::Mine, 500, false);
        w.spawn_worm(TeamId(0), IVec2::new(510, 299), Fx::from_int(100));
        let arm = w.rules.objects.arm_ticks;
        let ev = run(&mut w, &c, arm - 5);
        assert!(
            !ev.iter()
                .any(|e| matches!(e, SimEvent::MineTriggered { .. })),
            "arming"
        );
        let ev = run(&mut w, &c, 120);
        assert!(ev.iter().any(|e| matches!(e, SimEvent::MineDud { .. })));
        assert_eq!(booms(&ev), 0);
        assert!(w.objects.get(id).expect("dud stays").dud);
        assert!(w.is_quiet());
    }

    #[test]
    fn barrels_chain_and_blasts_fling_and_set_off_mines() {
        let c = content();
        let mut w = world(&c);
        w.rules.objects.dud_chance = Fx::ZERO;
        let a = put(&mut w, &c, EntityKind::Barrel, 400, true);
        let b = put(&mut w, &c, EntityKind::Barrel, 450, true);
        let m = put(&mut w, &c, EntityKind::Mine, 640, true);
        run(&mut w, &c, 60);
        // Blow up the first barrel with a bazooka-sized explosion.
        let bz = c.weapons.id_of("bazooka").expect("bz");
        crate::effects::run(
            &mut w,
            &c,
            &EffectCtx {
                weapon: bz,
                owner: None,
                dir: Vec2Fx::ZERO,
                immune: None,
            },
            Vec2Fx::from_ints(390, 295),
        );
        let ev = run(&mut w, &c, 300);
        assert!(
            w.objects.get(a).is_none() && w.objects.get(b).is_none(),
            "chained"
        );
        assert!(booms(&ev) >= 2);
        // The mine 190 px away was out of reach of all of it.
        assert!(w.objects.get(m).is_some());
        // A direct hit on the mine sets it off.
        let at = w.objects.get(m).expect("m").pos;
        crate::effects::run(
            &mut w,
            &c,
            &EffectCtx {
                weapon: bz,
                owner: None,
                dir: Vec2Fx::ZERO,
                immune: None,
            },
            at + Vec2Fx::from_ints(20, 0),
        );
        run(&mut w, &c, 200);
        assert!(w.objects.get(m).is_none());
    }

    #[test]
    fn projectiles_and_rays_stop_on_objects() {
        let c = content();
        let mut w = world(&c);
        let b = put(&mut w, &c, EntityKind::Barrel, 600, true);
        run(&mut w, &c, 60);
        let y = w.objects.get(b).expect("b").pos.y;
        w.spawn_projectile(
            &c,
            c.weapons.id_of("bazooka").expect("bz"),
            Vec2Fx::new(Fx::from_int(560), y),
            Vec2Fx::from_ints(8, 0),
            None,
            None,
        );
        let ev = run(&mut w, &c, 120);
        let first = ev.iter().find_map(|e| match e {
            SimEvent::Explosion { pos, .. } => Some(*pos),
            _ => None,
        });
        let x = first.expect("hit").x;
        assert!(
            (x - Fx::from_int(593)).abs() < Fx::from_int(4),
            "on the barrel: {x:?}"
        );
        assert!(w.objects.get(b).is_none(), "and the barrel went too");
    }

    #[test]
    fn mapgen_places_objects_away_from_spawns() {
        let c = content();
        let map = tt_proto::MapParams {
            map_type: tt_proto::MapTypeId("classic_hills".into()),
            theme: tt_proto::ThemeId("grassland".into()),
            size: tt_proto::MapSize::Small,
            seed: 5,
            water_level: Fx::from_ratio(1, 10),
            cavern: false,
            object_density: Fx::from_ratio(6, 10),
            bridges: 0,
            custom: Default::default(),
        };
        let req = crate::MapRequirements::for_match(2, 4);
        let (w, spawns) = World::generate(5, &c, &map, &req).expect("map");
        let n = w.objects.iter().count();
        assert!(n >= 8, "{n} objects");
        assert!(spawns.len() >= 8, "the match still fits");
        let kinds: alloc::collections::BTreeSet<_> =
            w.objects.iter().map(|(_, o)| o.kind).collect();
        assert_eq!(kinds.len(), 2, "mines and barrels");
        for (_, o) in w.objects.iter() {
            for s in &spawns {
                let d = o.pos - Vec2Fx::from_ints(s.x, s.y);
                assert!(d.length() > Fx::from_int(55), "no worm starts by an object");
            }
        }
        // Deterministic, and density 0 places nothing.
        let (w2, _) = World::generate(5, &c, &map, &req).expect("map");
        assert_eq!(w2.checksum(), w.checksum());
        let none = tt_proto::MapParams {
            object_density: Fx::ZERO,
            ..map
        };
        let (w3, _) = World::generate(5, &c, &none, &req).expect("map");
        assert_eq!(w3.objects.iter().count(), 0);
    }
}
