//! Terrain correctness: shapes vs brute force, metadata consistency, queries, determinism.

use proptest::prelude::*;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{IVec2, MaterialId};
use tt_terrain::{materials as m, BorderFlags, Mask, MaterialTable, PaintMode, Terrain, CHUNK};

fn table() -> MaterialTable {
    MaterialTable::standard()
}

/// 300×200 (non-chunk-aligned), ground (soil) below y=120, a bedrock pillar at x 200..210.
fn ground() -> Terrain {
    let mut t = Terrain::new(300, 200, &table());
    t.fill_with(|x, y| {
        if (200..210).contains(&x) && y >= 60 {
            m::BEDROCK
        } else if y >= 120 {
            m::SOIL
        } else {
            m::AIR
        }
    });
    t
}

fn snapshot(t: &Terrain) -> Vec<u8> {
    let mut v = Vec::new();
    for y in 0..t.height() as i32 {
        for x in 0..t.width() as i32 {
            v.push(t.material_at(x, y).0);
        }
    }
    v
}

/// Rebuild a terrain from the same pixels: its metadata must equal the incrementally
/// maintained one, except revision counters.
fn assert_meta_consistent(t: &Terrain) {
    let mut fresh = Terrain::new(t.width(), t.height(), &table());
    fresh.water_level = t.water_level;
    fresh.border = t.border;
    fresh.fill_with(|x, y| t.material_at(x, y));
    for (a, b) in t.chunks().iter().zip(fresh.chunks()) {
        assert_eq!(a.solid_count, b.solid_count, "solid_count");
        assert_eq!(a.coarse, b.coarse, "coarse mask");
    }
    assert_eq!(
        t.state_hash(),
        fresh.state_hash(),
        "state_hash must depend only on pixels"
    );
}

#[test]
fn carve_circle_matches_brute_force() {
    let mut t = ground();
    let before = snapshot(&t);
    let (c, r) = (IVec2::new(150, 125), 44);
    let reg = t.carve_circle(c, r);
    let mut expected = before.clone();
    let mut changed = 0;
    for y in 0..200i32 {
        for x in 0..300i32 {
            let i = (y * 300 + x) as usize;
            let inside = (x - c.x).pow(2) + (y - c.y).pow(2) <= (r as i32).pow(2);
            if inside && before[i] == m::SOIL.0 {
                expected[i] = 0;
                changed += 1;
            }
        }
    }
    assert_eq!(snapshot(&t), expected);
    assert_eq!(reg.changed, changed);
    assert!(reg.min.x >= c.x - 44 && reg.max.x <= c.x + 45 && reg.min.y >= 120);
    assert_meta_consistent(&t);
}

#[test]
fn indestructible_survives_and_oob_is_clipped() {
    let mut t = ground();
    t.carve_circle(IVec2::new(205, 150), 30);
    for y in 120..180 {
        assert_eq!(t.material_at(205, y), m::BEDROCK);
    }
    // Entirely off-map carves are no-ops.
    assert!(t.carve_circle(IVec2::new(-500, -500), 40).is_empty());
    let r = t.carve_circle(IVec2::new(0, 199), 20);
    assert!(r.min.x >= 0 && r.max.y <= 200);
    assert_meta_consistent(&t);
}

#[test]
fn revisions_bump_only_touched_chunks() {
    let mut t = Terrain::new(4 * CHUNK, 2 * CHUNK, &table());
    t.fill_with(|_, y| if y > 64 { m::SOIL } else { m::AIR });
    let before: Vec<u32> = t.chunks().iter().map(|c| c.revision).collect();
    t.carve_circle(IVec2::new(64, 100), 10); // inside chunk (0,0) only
    let after: Vec<u32> = t.chunks().iter().map(|c| c.revision).collect();
    assert_ne!(before[0], after[0]);
    assert_eq!(&before[1..], &after[1..]);
    // A no-op carve (air) bumps nothing.
    let b2 = after.clone();
    t.carve_circle(IVec2::new(300, 10), 5);
    assert_eq!(
        b2,
        t.chunks().iter().map(|c| c.revision).collect::<Vec<_>>()
    );
}

#[test]
fn capsule_and_poly_match_brute_force() {
    let mut t = Terrain::new(256, 256, &table());
    t.fill_with(|_, _| m::SOIL);
    let (a, b, r) = (IVec2::new(30, 40), IVec2::new(200, 170), 9i64);
    t.carve_capsule(a, b, r as u32);
    for y in 0..256i64 {
        for x in 0..256i64 {
            let (px, py) = ((x - a.x as i64) as f64, (y - a.y as i64) as f64);
            let (dx, dy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
            let tt = ((px * dx + py * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
            let d2 = (px - tt * dx).powi(2) + (py - tt * dy).powi(2);
            // Skip pixels within float noise of the boundary.
            if (d2 - (r * r) as f64).abs() < 1e-6 {
                continue;
            }
            assert_eq!(
                t.material_at(x as i32, y as i32).is_air(),
                d2 < (r * r) as f64,
                "({x},{y})"
            );
        }
    }
    assert_meta_consistent(&t);

    // Axis-aligned rectangle polygon [10,50) × [20,30) carves exactly 40×10 pixels.
    let mut t = Terrain::new(128, 128, &table());
    t.fill_with(|_, _| m::SOIL);
    let rect = [
        IVec2::new(10, 20),
        IVec2::new(50, 20),
        IVec2::new(50, 30),
        IVec2::new(10, 30),
    ];
    assert_eq!(t.carve_poly(&rect).changed, 400);
    assert!(t.material_at(10, 20).is_air() && t.material_at(49, 29).is_air());
    assert!(!t.material_at(50, 25).is_air() && !t.material_at(9, 25).is_air());
    // Triangle: area ≈ ½·60·60 = 1800 (pixel-centre sampling).
    let tri = [IVec2::new(0, 60), IVec2::new(60, 60), IVec2::new(0, 120)];
    let n = t.carve_poly(&tri).changed as i64;
    assert!((n - 1800).abs() <= 60, "{n}");
    assert_meta_consistent(&t);
}

#[test]
fn paint_modes() {
    let mut t = ground();
    // OnlyAir: does not replace soil.
    let r = t.paint_circle(IVec2::new(50, 120), 10, m::SNOW, PaintMode::OnlyAir);
    assert_eq!(t.material_at(50, 125), m::SOIL);
    assert_eq!(t.material_at(50, 115), m::SNOW);
    assert!(r.changed > 0);
    // ReplaceDestructible: replaces soil but not bedrock.
    t.paint_capsule(
        IVec2::new(190, 100),
        IVec2::new(220, 100),
        3,
        m::GIRDER,
        PaintMode::ReplaceDestructible,
    );
    assert_eq!(t.material_at(195, 100), m::GIRDER);
    assert_eq!(t.material_at(205, 100), m::BEDROCK);
    // Mask.
    let mask = Mask::from_fn(5, 3, |x, y| (x + y) % 2 == 0);
    let r = t.paint_mask(IVec2::new(10, 10), &mask, m::CONCRETE, PaintMode::Any);
    assert_eq!(r.changed, 8);
    assert_eq!(t.material_at(10, 10), m::CONCRETE);
    assert_eq!(t.material_at(11, 10), m::AIR);
    assert_meta_consistent(&t);
}

#[test]
fn border_flags() {
    let mut t = ground();
    assert!(!t.is_solid(-1, 50));
    t.border = BorderFlags::LEFT | BorderFlags::TOP;
    assert!(t.is_solid(-1, 50) && t.is_solid(50, -1));
    assert!(!t.is_solid(300, 50) && !t.is_solid(50, 200));
}

#[test]
fn ray_queries() {
    let t = ground();
    let hit = t
        .first_solid_along(IVec2::new(50, 0), IVec2::new(50, 199))
        .unwrap();
    assert_eq!(hit.pixel, IVec2::new(50, 120));
    assert_eq!(hit.before, IVec2::new(50, 119));
    assert!(t
        .first_solid_along(IVec2::new(0, 10), IVec2::new(299, 10))
        .is_none());
    // Horizontal ray into the bedrock pillar.
    assert_eq!(
        t.first_solid_along(IVec2::new(0, 80), IVec2::new(299, 80))
            .unwrap()
            .pixel
            .x,
        200
    );
    // Water/lava are not solid.
    let mut t2 = ground();
    t2.paint_circle(IVec2::new(50, 115), 4, m::LAVA, PaintMode::OnlyAir);
    assert_eq!(
        t2.first_solid_along(IVec2::new(50, 0), IVec2::new(50, 199))
            .unwrap()
            .pixel
            .y,
        120
    );
}

#[test]
fn swept_circle_lands_on_ground_with_up_normal() {
    let t = ground();
    let r = Fx::from_int(5);
    let from = Vec2Fx::new(Fx::from_int(50), Fx::from_int(20));
    let to = Vec2Fx::new(Fx::from_int(50), Fx::from_int(160));
    let hit = t.swept_circle(from, to, r).expect("must hit the ground");
    assert!(!hit.started_inside);
    // Nearest solid pixel centres are (49.5, 120.5) and (50.5, 120.5): dx = 0.5, so contact
    // is at dy = sqrt(25 - 0.25) = 4.97494, i.e. centre y = 115.52506.
    let y = hit.pos.y;
    assert!(
        (y - Fx::from_ratio(11_552_506, 100_000)).abs() < Fx::from_ratio(1, 256),
        "{y:?}"
    );
    assert!(
        !t.circle_overlaps(hit.pos, r),
        "reported position must be free"
    );
    assert_eq!(hit.normal.unwrap().dir, 48, "up is -y");
    // Sideways into the pillar: normal points left (-x, dir 32).
    let hit = t
        .swept_circle(Vec2Fx::from_ints(150, 90), Vec2Fx::from_ints(260, 90), r)
        .unwrap();
    assert_eq!(hit.normal.unwrap().dir, 32);
    // Missing entirely.
    assert!(t
        .swept_circle(Vec2Fx::from_ints(10, 10), Vec2Fx::from_ints(290, 10), r)
        .is_none());
}

#[test]
fn sobel_normals() {
    let t = ground();
    assert_eq!(
        t.normal_at(50, 120).unwrap().dir,
        48,
        "flat ground faces up"
    );
    assert_eq!(
        t.normal_at(200, 80).unwrap().dir,
        32,
        "left face of pillar faces -x"
    );
    assert_eq!(t.normal_at(209, 80).unwrap().dir, 0, "right face faces +x");
    assert!(t.normal_at(50, 10).is_none(), "open air has no normal");
    assert!(t.normal_at(50, 170).is_none(), "deep solid has no normal");
}

#[test]
fn serde_roundtrip_preserves_hash() {
    let mut t = ground();
    t.carve_circle(IVec2::new(100, 130), 20);
    t.finish_tick();
    let bytes = postcard::to_allocvec(&t).unwrap();
    let back: Terrain = postcard::from_bytes(&bytes).unwrap();
    assert_eq!(back, t);
    assert_eq!(back.state_hash(), t.state_hash());
}

#[test]
fn golden_state_hash() {
    let mut t = ground();
    let mut rng = tt_rng::Pcg64::from_seed(8);
    for _ in 0..50 {
        let c = IVec2::new(rng.int_in(0, 299) as i32, rng.int_in(80, 199) as i32);
        t.carve_circle(c, rng.int_in(3, 40) as u32);
    }
    t.paint_capsule(
        IVec2::new(10, 60),
        IVec2::new(120, 90),
        2,
        m::GIRDER,
        PaintMode::OnlyAir,
    );
    t.finish_tick();
    assert_eq!(
        t.state_hash(),
        GOLDEN,
        "terrain behaviour changed: got {:#034x}",
        t.state_hash()
    );
}
const GOLDEN: u128 = 0xd6ea_d511_360c_5085_4a5c_7645_d817_234e;

#[derive(Clone, Debug)]
enum Op {
    Carve(i32, i32, u32),
    Paint(i32, i32, u32, u8),
    Capsule(i32, i32, i32, i32, u32),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (-20..320i32, -20..220i32, 0..60u32).prop_map(|(x, y, r)| Op::Carve(x, y, r)),
        (-20..320i32, -20..220i32, 0..30u32, 0..10u8)
            .prop_map(|(x, y, r, mm)| Op::Paint(x, y, r, mm)),
        (0..300i32, 0..200i32, 0..300i32, 0..200i32, 0..12u32)
            .prop_map(|(a, b, c, d, r)| Op::Capsule(a, b, c, d, r)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// After any edit sequence, incrementally maintained metadata equals a full rebuild, and
    /// replaying the sequence yields the same hash (determinism).
    #[test]
    fn metadata_stays_consistent(ops in proptest::collection::vec(op(), 1..12)) {
        let run = || {
            let mut t = ground();
            for o in &ops {
                match *o {
                    Op::Carve(x, y, r) => { t.carve_circle(IVec2::new(x, y), r); }
                    Op::Paint(x, y, r, mm) => { t.paint_circle(IVec2::new(x, y), r, MaterialId(mm), PaintMode::ReplaceDestructible); }
                    Op::Capsule(a, b, c, d, r) => { t.carve_capsule(IVec2::new(a, b), IVec2::new(c, d), r); }
                }
            }
            t
        };
        let t = run();
        assert_meta_consistent(&t);
        prop_assert_eq!(run().state_hash(), t.state_hash());
    }

    /// The coarse-mask-accelerated ray agrees with a naive per-pixel walk.
    #[test]
    fn ray_matches_naive(ax in 0..300i32, ay in 0..200i32, bx in 0..300i32, by in 0..200i32) {
        let t = ground();
        let fast = t.first_solid_along(IVec2::new(ax, ay), IVec2::new(bx, by)).map(|h| h.pixel);
        // Naive Bresenham.
        let (mut x, mut y) = (ax, ay);
        let (dx, dy) = ((bx - ax).abs(), -(by - ay).abs());
        let (sx, sy) = (if ax < bx { 1 } else { -1 }, if ay < by { 1 } else { -1 });
        let mut err = dx + dy;
        let naive = loop {
            if t.is_solid(x, y) { break Some(IVec2::new(x, y)); }
            if x == bx && y == by { break None; }
            let e2 = 2 * err;
            if e2 >= dy { err += dy; x += sx; }
            if e2 <= dx { err += dx; y += sy; }
        };
        prop_assert_eq!(fast, naive);
    }
}
