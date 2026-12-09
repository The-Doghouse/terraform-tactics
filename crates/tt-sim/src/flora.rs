//! Living trees (#718): terrain that changes on its own. Saplings are planted at setup
//! (`map.trees`, on the `TREES` stream) on open ground, at least [`TREE_SPACING`] apart, and
//! every second turn's end each living tree grows a stage, up to [`STAGES`], by stamping
//! its shape into **air only** (never onto a mole, an object or a crate). The shape follows
//! the map's theme ([`Flora`]): broadleaf trees of wood and [`m::LEAVES`], snowy pines,
//! cacti, dead trees, crystal spires and coral. Because a tree is terrain, everything else
//! follows from the systems already there: it gives cover, a blast through its trunk drops
//! the crown as falling debris (#520), and flames spread through wood and leaves (#689).
//! A tree whose trunk base is gone stops growing.

use crate::world::World;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_proto::{IVec2, MaterialId, SimEvent};
use tt_terrain::materials as m;

/// Growth stages: sapling, young, grown, full.
pub const STAGES: u8 = 4;
/// The tallest a tree grows, px (so trees never wall off a whole line of fire).
pub const MAX_HEIGHT: i32 = 90;
/// Trees stand at least this far apart, px.
pub const TREE_SPACING: i32 = 120;

/// What grows on this map, by its theme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Flora {
    /// Wood trunk and branches, a round crown of leaves (grassland, jungle, urban).
    #[default]
    Broadleaf,
    /// A wood trunk under tiers of leaves, capped with snow (arctic).
    Pine,
    /// A green column with arms (desert).
    Cactus,
    /// Bare wood: trunk and crooked branches (volcanic).
    Dead,
    /// A faceted spire of crystal (alien).
    Crystal,
    /// Branching coral (underwater).
    Coral,
}

impl Flora {
    /// What grows on a theme's maps.
    pub fn for_theme(theme: &str) -> Flora {
        match theme {
            "arctic" => Flora::Pine,
            "desert" => Flora::Cactus,
            "volcanic" => Flora::Dead,
            "alien" => Flora::Crystal,
            "underwater" => Flora::Coral,
            _ => Flora::Broadleaf,
        }
    }
}

/// One tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Tree {
    /// The ground at the foot of its trunk, px.
    pub root: IVec2,
    /// Drives its shape (lean, lobes, arms).
    pub seed: u32,
    /// Stages grown, `1..=STAGES`.
    pub stage: u8,
    /// Still growing (its trunk base stands).
    pub alive: bool,
}

/// The map's trees (state, in the checksum).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FloraState {
    /// Trees in planting order.
    pub trees: Vec<Tree>,
}

/// Plant `count` saplings on open, level ground above the sea, away from `avoid` (the
/// spawn points) and the warp pipes, each [`TREE_SPACING`] from the others with room
/// above to grow full height.
pub fn plant(world: &mut World, count: u8, avoid: &[IVec2]) {
    if count == 0 {
        return;
    }
    let t = &world.terrain;
    let (w, h) = (t.width() as i32, t.height() as i32);
    let sea = t.water_level.floor_int() as i32;
    let solid = |x: i32, y: i32| t.solid_at(x, y);
    let mut spots: Vec<IVec2> = Vec::new();
    let mut x = 40;
    while x < w - 40 {
        if let Some(y) = (0..h).find(|&y| solid(x, y)) {
            let ground = t.material_at(x, y);
            let soft = ground == m::SOIL || ground == m::SAND || ground == m::SNOW;
            let level = (-3..=3).all(|dx| solid(x + dx, y + 2) && !solid(x + dx, y - 2));
            let room = (-14..=14).step_by(4).all(|dx| {
                (3..=MAX_HEIGHT + 6)
                    .step_by(3)
                    .all(|dy| !solid(x + dx, y - dy))
            });
            if soft && level && room && y > MAX_HEIGHT + 10 && y < sea - 6 {
                spots.push(IVec2::new(x, y));
            }
        }
        x += 6;
    }
    let mouths: Vec<IVec2> = world
        .pipes
        .pipes
        .iter()
        .flat_map(|p| p.ends.map(|m| m.at))
        .collect();
    let mut rng = world.rng.fork(crate::rng_domains::TREES);
    let mut trees: Vec<Tree> = Vec::new();
    for _ in 0..count {
        let free: Vec<IVec2> = spots
            .iter()
            .copied()
            .filter(|p| {
                avoid
                    .iter()
                    .all(|a| (a.x - p.x).abs() >= 40 || (a.y - p.y).abs() >= 60)
                    && mouths.iter().all(|a| (a.x - p.x).abs() >= 40)
                    && trees.iter().all(|t| (t.root.x - p.x).abs() >= TREE_SPACING)
            })
            .collect();
        if free.is_empty() {
            break;
        }
        let root = free[rng.below(free.len() as u64) as usize];
        trees.push(Tree {
            root,
            seed: rng.next_u64() as u32,
            stage: 0,
            alive: true,
        });
    }
    world.flora.trees = trees;
    // Saplings from the start.
    grow(world);
}

/// Every second turn's end: each living tree grows a stage.
pub fn turn_end(world: &mut World) {
    if world.turn.turn_number.is_multiple_of(2) {
        grow(world);
    }
}

/// Grow every living tree one stage, stamping the new shape into air.
pub fn grow(world: &mut World) {
    let kind = world.rules.flora;
    for i in 0..world.flora.trees.len() {
        let mut tree = world.flora.trees[i];
        if !tree.alive || tree.stage >= STAGES {
            continue;
        }
        // A tree whose trunk base is gone (cut, burnt, blown away) is dead.
        if tree.stage > 0 && !world.terrain.solid_at(tree.root.x, tree.root.y - 1) {
            world.flora.trees[i].alive = false;
            continue;
        }
        // Growth reshapes the tree: what the last stage had and this one doesn't (a
        // sapling's tuft below the crown) goes, where it's still the tree's.
        let old = if tree.stage > 0 {
            shape(kind, &tree)
        } else {
            Vec::new()
        };
        tree.stage += 1;
        let pixels = shape(kind, &tree);
        for (p, mat) in &old {
            // Kept only as the same material (a sapling's leaves become trunk).
            let kept = pixels
                .binary_search_by_key(&(p.y, p.x), |(q, _)| (q.y, q.x))
                .is_ok_and(|k| pixels[k].1 == *mat);
            if !kept && world.terrain.material_at(p.x, p.y) == *mat {
                world.terrain.set(p.x, p.y, m::AIR);
            }
        }
        let mut placed = 0u32;
        for (p, mat) in &pixels {
            if stamp(world, *p, *mat) {
                placed += 1;
            }
        }
        world.flora.trees[i] = tree;
        if placed > 0 {
            let top = shape_top(&tree);
            world.events.push(SimEvent::TreeGrew {
                at: IVec2::new(tree.root.x, top),
                stage: tree.stage,
                pixels: placed,
            });
        }
    }
}

/// Set one pixel of a tree if it's air, out of the sea, and clear of moles, objects and
/// crates.
fn stamp(world: &mut World, p: IVec2, mat: MaterialId) -> bool {
    let t = &world.terrain;
    if t.material_at(p.x, p.y) != m::AIR {
        return false;
    }
    if p.y >= t.water_level.floor_int() as i32 {
        return false;
    }
    let near = |c: tt_fixed::Vec2Fx, r: i32| {
        let dx = c.x.floor_int() as i32 - p.x;
        let dy = c.y.floor_int() as i32 - p.y;
        dx * dx + dy * dy <= r * r
    };
    let r = world.rules.movement.radius.floor_int() as i32 + 2;
    if world
        .worms
        .iter()
        .any(|(_, w)| w.is_present() && near(w.pos, r))
        || world.objects.iter().any(|(_, o)| near(o.pos, 8))
        || world.crates.iter().any(|(_, c)| near(c.pos, 10))
    {
        return false;
    }
    world.terrain.set(p.x, p.y, mat)
}

/// A small hash of the tree's seed and `k`, `0..n`.
fn roll(seed: u32, k: u32, n: u32) -> i32 {
    let mut x = seed ^ k.wrapping_mul(0x9e37_79b9);
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    (x % n.max(1)) as i32
}

/// The tree's height at its stage, px.
fn height(tree: &Tree) -> i32 {
    let full = 70 + roll(tree.seed, 1, 21); // 70..=90
    (full * i32::from(tree.stage) / i32::from(STAGES)).clamp(10, MAX_HEIGHT)
}

/// The topmost row a tree reaches.
fn shape_top(tree: &Tree) -> i32 {
    tree.root.y - height(tree)
}

/// Every pixel of a tree at its stage, with its material.
fn shape(kind: Flora, tree: &Tree) -> Vec<(IVec2, MaterialId)> {
    let mut out: Vec<(IVec2, MaterialId)> = Vec::new();
    let (rx, ry) = (tree.root.x, tree.root.y);
    let h = height(tree);
    let s = i32::from(tree.stage);
    let seed = tree.seed;
    // A trunk from the ground to `top`, `w` px wide, leaning `lean` px over its height.
    let trunk = |out: &mut Vec<(IVec2, MaterialId)>, top: i32, w: i32, lean: i32, mat| {
        let len = ry - top;
        for y in top..ry {
            let k = ry - y;
            let cx = rx + lean * k / len.max(1);
            // Wider at the foot.
            let half = (w + i32::from(k < 6)) / 2;
            for x in cx - half..=cx + (w - 1) / 2 + i32::from(k < 6) {
                out.push((IVec2::new(x, y), mat));
            }
        }
    };
    let disc = |out: &mut Vec<(IVec2, MaterialId)>, c: IVec2, r: i32, mat| {
        for y in -r..=r {
            for x in -r..=r {
                if x * x + y * y <= r * r {
                    out.push((IVec2::new(c.x + x, c.y + y), mat));
                }
            }
        }
    };
    let line = |out: &mut Vec<(IVec2, MaterialId)>, a: IVec2, b: IVec2, w: i32, mat| {
        let n = (b.x - a.x).abs().max((b.y - a.y).abs()).max(1);
        for i in 0..=n {
            let p = IVec2::new(a.x + (b.x - a.x) * i / n, a.y + (b.y - a.y) * i / n);
            for dx in 0..w {
                for dy in 0..w {
                    out.push((IVec2::new(p.x + dx - w / 2, p.y + dy - w / 2), mat));
                }
            }
        }
    };
    let lean = roll(seed, 2, 9) - 4;
    let top = ry - h;
    match kind {
        Flora::Broadleaf => {
            let tw = 2 + s;
            let crown_r = [0, 6, 11, 15, 18][s as usize];
            if crown_r == 0 {
                disc(&mut out, IVec2::new(rx, top + 2), 3, m::LEAVES);
                trunk(&mut out, top + 2, 2, 0, m::WOOD);
            } else {
                // The crown first, so its leaves cover the branches inside it: a heart and
                // side lobes, wider than tall, each tree's its own shape.
                let c = IVec2::new(rx + lean, top + crown_r);
                disc(&mut out, c, crown_r, m::LEAVES);
                for (k, side) in [-1, 1].into_iter().enumerate() {
                    let dx = crown_r * (3 + roll(seed, 10 + k as u32, 3)) / 4;
                    let dy = crown_r / 3 + roll(seed, 20 + k as u32, (crown_r / 3 + 1) as u32);
                    disc(
                        &mut out,
                        IVec2::new(c.x + side * dx, c.y + dy),
                        crown_r * 3 / 4,
                        m::LEAVES,
                    );
                }
                let tx = roll(seed, 30, (crown_r + 1) as u32) - crown_r / 2;
                disc(
                    &mut out,
                    IVec2::new(c.x + tx, c.y - crown_r / 3),
                    crown_r * 2 / 3,
                    m::LEAVES,
                );
                trunk(&mut out, c.y, tw, lean, m::WOOD);
                if s >= 2 {
                    for side in [-1, 1] {
                        let from = IVec2::new(rx + lean * 2 / 3, c.y + crown_r);
                        let to = IVec2::new(c.x + side * crown_r, c.y + crown_r / 3);
                        line(&mut out, from, to, 2, m::WOOD);
                    }
                }
            }
        }
        Flora::Pine => {
            trunk(&mut out, top + 4, 2 + s / 2, 0, m::WOOD);
            // Tiers of needles, widest at the bottom, each capped with snow.
            let tiers = 1 + s;
            for k in 0..tiers {
                let y0 = top + 4 + k * (h - 10) / tiers;
                let half = 4 + (k + 1) * (6 + s) / 2;
                let tall = (h - 10) / tiers + 6;
                for dy in 0..tall {
                    let wdt = half * dy / tall.max(1);
                    for dx in -wdt..=wdt {
                        let mat = if dy < 2 { m::SNOW } else { m::LEAVES };
                        out.push((IVec2::new(rx + dx, y0 + dy), mat));
                    }
                }
            }
        }
        Flora::Cactus => {
            let cw = 3 + s;
            trunk(&mut out, top, cw, 0, m::LEAVES);
            disc(&mut out, IVec2::new(rx, top + cw / 2), cw / 2, m::LEAVES);
            if s >= 2 {
                for (k, side) in [-1, 1].into_iter().enumerate() {
                    if s < 3 && k == 1 {
                        break;
                    }
                    let at = ry - h / 3 - roll(seed, 30 + k as u32, (h / 4).max(1) as u32);
                    let reach = 6 + s * 2;
                    let ax = rx + side * reach;
                    line(
                        &mut out,
                        IVec2::new(rx, at),
                        IVec2::new(ax, at),
                        cw - 1,
                        m::LEAVES,
                    );
                    let up = at - (8 + s * 3);
                    line(
                        &mut out,
                        IVec2::new(ax, at),
                        IVec2::new(ax, up),
                        cw - 1,
                        m::LEAVES,
                    );
                    disc(&mut out, IVec2::new(ax, up), (cw - 1) / 2, m::LEAVES);
                }
            }
        }
        Flora::Dead => {
            trunk(&mut out, top, 2 + s / 2 + 1, lean, m::WOOD);
            for k in 0..(s as u32 * 2) {
                let at = ry - h / 3 - roll(seed, 40 + k, (h * 2 / 3).max(1) as u32);
                let side = if k % 2 == 0 { -1 } else { 1 };
                let len = 6 + roll(seed, 50 + k, (8 + s * 3) as u32);
                let bx = rx + lean * (ry - at) / h.max(1);
                line(
                    &mut out,
                    IVec2::new(bx, at),
                    IVec2::new(bx + side * len, at - len * 2 / 3),
                    2,
                    m::WOOD,
                );
            }
        }
        Flora::Crystal => {
            // A spire, and smaller shards beside it.
            for (k, (off, scale)) in [(0, 4), (-7, 2), (8, 3)].into_iter().enumerate() {
                let sh = h * scale / 4;
                let half = 2 + s + scale / 2;
                for dy in 0..sh {
                    let wdt = half * (sh - dy) / sh.max(1);
                    let lean_k = (k as i32 - 1) * dy / 6;
                    for dx in -wdt..=wdt {
                        out.push((IVec2::new(rx + off + dx + lean_k, ry - 1 - dy), m::ORE));
                    }
                }
            }
        }
        Flora::Coral => {
            trunk(&mut out, ry - h / 3, 2 + s / 2, 0, m::ORE);
            let mut tips = alloc::vec![(IVec2::new(rx, ry - h / 3), 0i32)];
            for depth in 0..s {
                let mut next = Vec::new();
                for (k, (p, dir)) in tips.iter().enumerate() {
                    for side in [-1, 1] {
                        let len = h / (3 + depth);
                        let to = IVec2::new(
                            p.x + side * len / 2 + dir * 2 + roll(seed, 60 + k as u32, 5) - 2,
                            p.y - len,
                        );
                        line(&mut out, *p, to, 2, m::ORE);
                        next.push((to, side));
                    }
                }
                tips = next;
            }
        }
    }
    // Sorted (stably: the first material pushed for a pixel wins) and deduplicated, so a
    // pixel is stamped once, in a fixed order.
    out.retain(|(p, _)| p.y < ry);
    out.sort_by_key(|(p, _)| (p.y, p.x));
    out.dedup_by_key(|(p, _)| *p);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::TeamSetup;
    use tt_content::Content;
    use tt_fixed::Fx;
    use tt_proto::PlayerId;
    use tt_terrain::{MaterialTable, Terrain};

    /// Flat soil at y 300 on a 1024-wide map, two moles, no trees yet.
    fn setup(flora: Flora) -> (Content, World) {
        let c = tt_content::load::workspace_content()
            .for_preset("intermediate")
            .expect("scheme");
        let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 300..512 {
                t.set(x, y, m::SOIL);
            }
        }
        t.water_level = Fx::from_int(500);
        t.finish_tick();
        let mut w = World::with_terrain(4, &c, t);
        w.rules.env.enabled = false;
        w.rules.crates.rate = Fx::ZERO;
        w.rules.leaders.clear();
        w.rules.pipes = 0;
        w.rules.trees = 0;
        w.rules.flora = flora;
        let teams = [
            TeamSetup {
                player: PlayerId(0),
                worms: 1,
            },
            TeamSetup {
                player: PlayerId(1),
                worms: 1,
            },
        ];
        w.setup_match(
            &teams,
            &[IVec2::new(200, 299), IVec2::new(800, 299)],
            Fx::from_int(100),
        )
        .expect("setup");
        // Loot caches and map objects block growth near them: none here.
        w.objects = Default::default();
        w.crates = Default::default();
        (c, w)
    }

    fn count(w: &World, mat: MaterialId) -> usize {
        let mut n = 0;
        for y in 0..300 {
            for x in 0..1024 {
                n += usize::from(w.terrain.material_at(x, y) == mat);
            }
        }
        n
    }

    #[test]
    fn saplings_grow_into_trees_apart_and_no_taller_than_the_cap() {
        let (_, mut w) = setup(Flora::Broadleaf);
        plant(&mut w, 4, &[IVec2::new(200, 299), IVec2::new(800, 299)]);
        let n = w.flora.trees.len();
        assert!(n >= 3, "planted {n}");
        for (i, a) in w.flora.trees.iter().enumerate() {
            assert_eq!(a.stage, 1, "saplings from the start");
            for b in &w.flora.trees[i + 1..] {
                assert!((a.root.x - b.root.x).abs() >= TREE_SPACING);
            }
        }
        let sapling = count(&w, m::LEAVES);
        assert!(sapling > 0);
        for _ in 0..6 {
            grow(&mut w);
        }
        assert!(w.flora.trees.iter().all(|t| t.stage == STAGES));
        for t in &w.flora.trees {
            let y = t.root.y - 10;
            let wide = (t.root.x - 12..t.root.x + 12)
                .filter(|&x| w.terrain.material_at(x, y) == m::WOOD)
                .count();
            assert!(wide >= 5, "a full tree's trunk is {wide} px wide");
        }
        assert!(count(&w, m::LEAVES) > sapling * 4, "crowns filled out");
        assert!(count(&w, m::WOOD) > 0, "trunks");
        // Nothing above the cap.
        let top = (0..300)
            .find(|&y| (0..1024).any(|x| w.terrain.material_at(x, y) != m::AIR))
            .expect("something grew");
        assert!(
            top >= 300 - MAX_HEIGHT - 1,
            "tallest tree tops out at {}",
            300 - top
        );
    }

    #[test]
    fn growth_never_buries_a_mole_and_stops_when_the_trunk_is_gone() {
        let (_, mut w) = setup(Flora::Broadleaf);
        w.flora.trees = alloc::vec![Tree {
            root: IVec2::new(500, 300),
            seed: 7,
            stage: 0,
            alive: true,
        }];
        // A mole standing where the crown will be.
        let id = w.teams[0].worms[0];
        w.worms.get_mut(id).expect("worm").pos =
            tt_fixed::Vec2Fx::new(Fx::from_int(500), Fx::from_int(240));
        for _ in 0..STAGES {
            grow(&mut w);
        }
        let r = w.rules.movement.radius.floor_int() as i32;
        for dy in -r..=r {
            for dx in -r..=r {
                if dx * dx + dy * dy <= r * r {
                    assert_eq!(
                        w.terrain.material_at(500 + dx, 240 + dy),
                        m::AIR,
                        "mole kept clear"
                    );
                }
            }
        }
        // Blow the trunk's foot away: it grows no more.
        let mut t = Tree {
            stage: 2,
            ..w.flora.trees[0]
        };
        t.root = IVec2::new(300, 300);
        w.flora.trees = alloc::vec![t];
        for y in 280..300 {
            for x in 290..310 {
                w.terrain.set(x, y, m::AIR);
            }
        }
        grow(&mut w);
        assert!(!w.flora.trees[0].alive);
        assert_eq!(w.flora.trees[0].stage, 2);
    }

    #[test]
    fn every_theme_grows_its_own_flora_and_it_is_deterministic() {
        for flora in [
            Flora::Broadleaf,
            Flora::Pine,
            Flora::Cactus,
            Flora::Dead,
            Flora::Crystal,
            Flora::Coral,
        ] {
            let grown = || {
                let (_, mut w) = setup(flora);
                plant(&mut w, 3, &[]);
                for _ in 0..STAGES {
                    grow(&mut w);
                }
                w.checksum()
            };
            assert_eq!(grown(), grown(), "{flora:?}");
            let (_, mut w) = setup(flora);
            plant(&mut w, 1, &[]);
            for _ in 0..STAGES {
                grow(&mut w);
            }
            let solid = (0..300)
                .flat_map(|y| (0..1024).map(move |x| (x, y)))
                .filter(|&(x, y)| w.terrain.solid_at(x, y))
                .count();
            assert!(solid > 150, "{flora:?} grew {solid} px");
        }
    }

    #[test]
    fn leaves_burn() {
        assert!(crate::elements::flammable(m::LEAVES));
    }
}
