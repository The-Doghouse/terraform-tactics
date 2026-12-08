//! Island detachment and falling debris (§5.2): anchoring rules, exact landing, mass
//! conservation, the `max_debris` cap, sinking, determinism and serialization.

use proptest::prelude::*;
use tt_fixed::Fx;
use tt_proto::{IVec2, MaterialId};
use tt_terrain::{
    materials as m, AffectedRegion, BorderFlags, DebrisConfig, MaterialTable, Terrain,
};

fn terrain(w: u32, h: u32, f: impl FnMut(i32, i32) -> MaterialId) -> Terrain {
    let mut t = Terrain::new(w, h, &MaterialTable::standard());
    t.fill_with(f);
    t
}

fn solid_pixels(t: &Terrain) -> u64 {
    t.chunks().iter().map(|c| c.solid_count as u64).sum()
}

fn in_flight(t: &Terrain) -> u64 {
    t.debris().iter().map(|d| d.pixel_count() as u64).sum()
}

/// Bodies land whole: the exactness tests (shattering has its own).
fn cfg() -> DebrisConfig {
    DebrisConfig {
        shatter: false,
        ..DebrisConfig::default()
    }
}

/// Step until no debris is left (bounded).
fn settle(t: &mut Terrain, cfg: &DebrisConfig) -> (u32, u32) {
    let (mut landed, mut sunk) = (0, 0);
    for _ in 0..10_000 {
        if t.debris().is_empty() {
            return (landed, sunk);
        }
        let r = t.step_debris(cfg);
        landed += r.landed;
        sunk += r.sunk;
    }
    panic!("debris never settled");
}

/// Carve and detach in one go, like the sim will.
fn carve(t: &mut Terrain, c: IVec2, r: u32) -> tt_terrain::DetachReport {
    let reg = t.carve_circle(c, r);
    t.detach_islands(reg, &cfg())
}

/// Metadata maintained incrementally equals a rebuild from pixels.
fn assert_meta_consistent(t: &Terrain) {
    let mut fresh = Terrain::new(t.width(), t.height(), &MaterialTable::standard());
    fresh.fill_with(|x, y| t.material_at(x, y));
    for (a, b) in t.chunks().iter().zip(fresh.chunks()) {
        assert_eq!(a.solid_count, b.solid_count);
        assert_eq!(a.coarse, b.coarse);
    }
}

/// Ground below y=300 and a 40×20 soil block at (180..220, 100..120) hung from a pillar
/// (x 195..205) that reaches up to a bedrock ceiling beam at y 40..50.
fn hanging_block() -> Terrain {
    terrain(400, 400, |x, y| {
        if y >= 300 {
            m::SOIL
        } else if (40..50).contains(&y) && (100..300).contains(&x) {
            m::BEDROCK
        } else if ((50..100).contains(&y) && (195..205).contains(&x))
            || ((100..120).contains(&y) && (180..220).contains(&x))
        {
            m::SOIL // pillar, block
        } else {
            m::AIR
        }
    })
}

#[test]
fn cut_block_falls_lands_and_conserves_mass() {
    let mut t = hanging_block();
    let before = solid_pixels(&t);
    // Cut the pillar just above the block (rows 60..90 of a 10-px-wide pillar).
    let reg = t.carve_poly(&[
        IVec2::new(190, 60),
        IVec2::new(210, 60),
        IVec2::new(210, 90),
        IVec2::new(190, 90),
    ]);
    let carved = reg.changed as u64;
    let rep = t.detach_islands(reg, &cfg());
    assert_eq!((rep.spawned, rep.merged_instantly), (1, 0));
    let d = &t.debris()[0];
    // Block plus the 10 rows of pillar left under the cut.
    assert_eq!(d.pixel_count(), 40 * 20 + 10 * 10);
    assert_eq!(d.top_left(), IVec2::new(180, 90));
    assert_eq!((d.width(), d.height()), (40, 30));
    assert_eq!(solid_pixels(&t) + in_flight(&t), before - carved);
    assert_meta_consistent(&t);

    let (landed, sunk) = settle(&mut t, &cfg());
    assert_eq!((landed, sunk), (1, 0));
    assert_eq!(solid_pixels(&t), before - carved, "mass conserved");
    // The block (bottom 20 rows of the body) now rests directly on the ground at y=300.
    for x in 180..220 {
        assert!(t.is_solid(x, 299), "x={x}");
        assert!(t.is_solid(x, 280));
        assert!(!t.is_solid(x, 279) || (195..205).contains(&x));
    }
    // The pillar stub sits on top of it.
    assert!(t.is_solid(200, 270) && !t.is_solid(200, 269));
    assert_meta_consistent(&t);
}

#[test]
fn anchors_keep_components_in_place() {
    // Bedrock pixel inside an island anchors it.
    let mut t = terrain(300, 300, |x, y| {
        if y >= 250 {
            m::SOIL
        } else if (100..140).contains(&x) && (100..120).contains(&y) {
            if x == 120 && y == 110 {
                m::BEDROCK
            } else {
                m::SOIL
            }
        } else {
            m::AIR
        }
    });
    let rep = carve(&mut t, IVec2::new(100, 110), 5);
    assert_eq!(rep.spawned, 0);

    // A ledge attached to the left map edge: anchored only if the LEFT border is flagged.
    let ledge = |border| {
        let mut t = terrain(300, 300, |x, y| {
            if y >= 250 || (x < 60 && (100..120).contains(&y)) {
                m::SOIL
            } else {
                m::AIR
            }
        });
        t.border = border;
        let rep = carve(&mut t, IVec2::new(62, 110), 5); // bites the ledge's tip
        rep.spawned
    };
    assert_eq!(ledge(BorderFlags::LEFT), 0);
    assert_eq!(ledge(BorderFlags::empty()), 1);

    // Ground reaching the bottom row stands on the sea bed even with no borders.
    let mut t = terrain(300, 300, |_, y| if y >= 200 { m::SOIL } else { m::AIR });
    assert_eq!(carve(&mut t, IVec2::new(150, 200), 30).spawned, 0);
}

#[test]
fn diagonal_contact_keeps_attachment() {
    // A block touching the ground column only diagonally stays (8-connectivity).
    let mut t = terrain(200, 200, |x, y| {
        if y >= 150
            || (x == 100 && y >= 120)
            || ((101..121).contains(&x) && (100..120).contains(&y))
        {
            m::SOIL
        } else {
            m::AIR
        }
    });
    // Block's bottom-left (101,119) touches the post's top (100,120) diagonally.
    let rep = carve(&mut t, IVec2::new(130, 110), 2);
    assert_eq!(rep.spawned, 0);
    // Removing the post's top pixel frees it.
    let reg = t.carve_circle(IVec2::new(100, 120), 0);
    assert_eq!(reg.changed, 1);
    assert_eq!(t.detach_islands(reg, &cfg()).spawned, 1);
}

#[test]
fn concave_body_lands_exactly_around_a_spike() {
    // A Π-shaped body (crossbar 30 wide, legs 5 wide × 20 tall) dropped over a 6-px spike
    // that fits between the legs: it must stop when the crossbar hits the spike, not the legs.
    let mut t = terrain(200, 300, |x, y| {
        if y >= 250 || ((97..103).contains(&x) && y >= 200) {
            m::SOIL
        } else if ((85..115).contains(&x) && (50..55).contains(&y))
            || (((85..90).contains(&x) || (110..115).contains(&x)) && (55..75).contains(&y))
        {
            m::ROCK // crossbar, legs
        } else if (98..102).contains(&x) && (20..50).contains(&y) {
            m::SOIL // hanger
        } else {
            m::AIR
        }
    });
    // Anchor the hanger with a bedrock pixel at its top.
    t.set(100, 20, m::BEDROCK);
    let rep = carve(&mut t, IVec2::new(100, 40), 4);
    assert_eq!(rep.spawned, 1);
    settle(&mut t, &cfg());
    // Crossbar bottom row rests on the spike top (y=200): crossbar occupies 195..200.
    assert!(t.is_solid(100, 199) && t.material_at(100, 199) == m::ROCK);
    // The 5-row hanger stub below the cut fell with it and sits on the crossbar.
    assert_eq!(t.material_at(100, 194), m::SOIL);
    assert_eq!(t.material_at(100, 189), m::AIR);
    // Legs hang beside the spike, above the ground.
    assert_eq!(t.material_at(87, 219), m::ROCK);
    assert_eq!(t.material_at(87, 220), m::AIR);
    assert_meta_consistent(&t);
}

#[test]
fn halo_limits_search_and_assumes_far_support() {
    // A 1000-px slab held up by one pillar: the slab reaches past the halo, so cutting the
    // pillar does not drop it (support beyond the window is assumed).
    let mut t = terrain(1600, 600, |x, y| {
        if y >= 500
            || ((795..805).contains(&x) && y >= 300)
            || ((300..1300).contains(&x) && (280..300).contains(&y))
        {
            m::SOIL
        } else {
            m::AIR
        }
    });
    let reg = t.carve_circle(IVec2::new(800, 400), 20);
    assert_eq!(t.detach_islands(reg, &cfg()).spawned, 0);
    // A whole-map region sees the far ends too and drops it.
    let all = AffectedRegion {
        min: IVec2::new(0, 0),
        max: IVec2::new(1600, 600),
        changed: 1,
    };
    assert_eq!(t.detach_islands(all, &cfg()).spawned, 1);
}

#[test]
fn cap_makes_largest_live_and_drops_the_rest_instantly() {
    // Ten blocks of increasing width hung from one horizontal strip; cutting the strip off
    // its post frees the strip+blocks as one piece, so hang each block by its own thread
    // and cut all threads with one wide carve.
    let mut t = terrain(1000, 400, |x, y| {
        let i = (x - 40) / 90; // block index 0..9
        let bx = x - 40 - i * 90;
        let hung = (0..10).contains(&i) && x >= 40;
        let thread = hung && (40..80).contains(&y) && bx == 0;
        let block = hung && (80..100).contains(&y) && bx < 10 + 6 * i; // (10 + 6i) × 20
        if y >= 350 || ((30..40).contains(&y) && x < 970) || thread || block {
            m::SOIL
        } else {
            m::AIR
        }
    });
    t.border = BorderFlags::LEFT; // the strip hangs off the left wall
    let before = solid_pixels(&t);
    let reg = t.carve_capsule(IVec2::new(0, 60), IVec2::new(999, 60), 3);
    let carved = reg.changed as u64;
    let cfg3 = DebrisConfig {
        max_debris: 3,
        ..cfg()
    };
    let rep = t.detach_islands(reg, &cfg3);
    assert_eq!((rep.spawned, rep.merged_instantly, rep.sunk), (3, 7, 0));
    // Live bodies are the three widest blocks, in discovery (x) order.
    let widths: Vec<u32> = t.debris().iter().map(|d| d.width()).collect();
    assert_eq!(widths, [10 + 6 * 7, 10 + 6 * 8, 10 + 6 * 9]);
    // Instant ones already rest on the ground.
    assert!(t.is_solid(45, 349) && t.is_solid(45, 330) && !t.is_solid(45, 320));
    assert_eq!(solid_pixels(&t) + in_flight(&t), before - carved);
    // A second detachment with the cap full drops everything instantly.
    let reg = t.carve_circle(IVec2::new(980, 35), 30);
    let _ = t.detach_islands(reg, &cfg3);
    assert_eq!(t.debris().len(), 3);
    settle(&mut t, &cfg3);
    assert_meta_consistent(&t);
}

#[test]
fn debris_off_the_bottom_sinks() {
    // An island over open sea (no ground below), held by a bedrock-anchored thread.
    let mut t = terrain(300, 300, |x, y| {
        if (140..160).contains(&x) && (100..120).contains(&y) {
            m::SOIL
        } else if x == 150 && (50..100).contains(&y) {
            if y == 50 {
                m::BEDROCK
            } else {
                m::SOIL
            }
        } else {
            m::AIR
        }
    });
    let before = solid_pixels(&t);
    let rep = carve(&mut t, IVec2::new(150, 80), 2);
    assert_eq!(rep.spawned, 1);
    let lost = t.debris()[0].pixel_count() as u64;
    assert_eq!(settle(&mut t, &cfg()), (0, 1));
    assert_eq!(solid_pixels(&t), before - 5 - lost);
    // With a floor border it lands on the floor instead.
    let mut t = terrain(300, 300, |x, y| {
        if (140..160).contains(&x) && (100..120).contains(&y) {
            m::SOIL
        } else {
            m::AIR
        }
    });
    t.border = BorderFlags::BOTTOM;
    let all = AffectedRegion {
        min: IVec2::new(0, 0),
        max: IVec2::new(300, 300),
        changed: 1,
    };
    // The island touches no border and no bottom row: unanchored.
    assert_eq!(t.detach_islands(all, &cfg()).spawned, 1);
    assert_eq!(settle(&mut t, &cfg()), (1, 0));
    assert!(t.is_solid(150, 299) && t.is_solid(150, 280) && !t.is_solid(150, 279));
}

#[test]
fn fall_follows_gravity_and_terminal_velocity() {
    let mut t = hanging_block();
    let reg = t.carve_circle(IVec2::new(200, 75), 12);
    t.detach_islands(reg, &cfg());
    let c = cfg();
    let y0 = t.debris()[0].position().y;
    t.step_debris(&c);
    assert_eq!(t.debris()[0].velocity_y(), c.gravity);
    assert_eq!(t.debris()[0].position().y, y0 + c.gravity);
    for _ in 0..30 {
        t.step_debris(&c);
    }
    if let Some(d) = t.debris().first() {
        assert!(d.velocity_y() <= c.max_fall_speed);
    }
}

#[test]
fn debris_is_part_of_hash_and_serialization() {
    let mut t = hanging_block();
    let plain = t.state_hash();
    let reg = t.carve_circle(IVec2::new(200, 75), 12);
    t.detach_islands(reg, &cfg());
    t.step_debris(&cfg());
    t.finish_tick();
    let a = t.state_hash();
    let bytes = postcard::to_allocvec(&t).unwrap();
    let back: Terrain = postcard::from_bytes(&bytes).unwrap();
    assert_eq!(back, t);
    assert_eq!(back.state_hash(), a);
    // Moving debris changes the hash.
    t.step_debris(&cfg());
    assert_ne!(t.state_hash(), a);
    assert_ne!(plain, a);
}

#[test]
fn liquids_are_not_mass() {
    // A soil block standing in a water pocket on the ground: the water does not hold it up
    // or join it to anything, but the block itself rests on the ground and stays.
    let mut t = terrain(300, 300, |x, y| {
        if y >= 250 {
            m::SOIL
        } else if (100..200).contains(&x) && (230..250).contains(&y) {
            if (140..160).contains(&x) {
                m::SOIL
            } else {
                m::WATER
            }
        } else {
            m::AIR
        }
    });
    assert_eq!(carve(&mut t, IVec2::new(150, 225), 3).spawned, 0);
    // A block held only by water falls through it (and lands on the ground, into air only:
    // the water pixels it passes stay water).
    let mut t = terrain(300, 300, |x, y| {
        if y >= 250 {
            m::SOIL
        } else if (100..200).contains(&x) && (200..250).contains(&y) {
            if (140..160).contains(&x) && (200..210).contains(&y) {
                m::SOIL
            } else {
                m::WATER
            }
        } else {
            m::AIR
        }
    });
    let all = AffectedRegion {
        min: IVec2::new(0, 0),
        max: IVec2::new(300, 300),
        changed: 1,
    };
    assert_eq!(t.detach_islands(all, &cfg()).spawned, 1);
    settle(&mut t, &cfg());
    assert_eq!(t.material_at(150, 249), m::WATER, "merge paints air only");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Random craters into scaffolding: detachment + falling is deterministic, keeps
    /// metadata consistent, never loses or duplicates mass except through carving or sinking,
    /// and never saturates.
    #[test]
    fn random_destruction_is_deterministic(
        craters in proptest::collection::vec((0..400i32, 0..300i32, 2..40u32), 1..10),
        max_debris in 0..6u32,
    ) {
        let c = DebrisConfig { max_debris, ..DebrisConfig::default() };
        let run = || {
            let sat = tt_fixed::saturation_count();
            // Fragile scaffolding: three strips of short slabs on thin posts over the ground,
            // so most craters sever something.
            let mut t = terrain(400, 300, |x, y| {
                let strip = [100, 160, 210].iter().any(|&s| (s..s + 8).contains(&y));
                let slab = x % 70 < 55;
                let post = x % 35 < 3 && (100..260).contains(&y);
                if y >= 260 || (strip && slab) || post { m::SOIL } else { m::AIR }
            });
            let mut accounted = solid_pixels(&t) as i64;
            for &(x, y, r) in &craters {
                let reg = t.carve_circle(IVec2::new(x, y), r);
                accounted -= reg.changed as i64;
                let before = solid_pixels(&t) as i64 + in_flight(&t) as i64;
                let rep = t.detach_islands(reg, &c);
                let after = solid_pixels(&t) as i64 + in_flight(&t) as i64;
                // Instant merges may overlap nothing (merge paints air only) or sink.
                prop_assert!(after <= before);
                accounted -= before - after;
                for _ in 0..20 {
                    let s = t.step_debris(&c);
                    let _ = s;
                }
                t.finish_tick();
                let _ = rep;
            }
            settle(&mut t, &c);
            prop_assert!(t.debris().is_empty());
            prop_assert!(solid_pixels(&t) as i64 <= accounted);
            prop_assert_eq!(tt_fixed::saturation_count(), sat);
            Ok(t)
        };
        let a = run()?;
        let b = run()?;
        assert_meta_consistent(&a);
        prop_assert_eq!(a.state_hash(), b.state_hash());
        let _ = Fx::ZERO;
    }
}

/// #520: a slab that lands with its end on a post tips over it and falls off, rather than
/// balancing in the air.
#[test]
fn a_slab_landing_on_a_post_tips_over_it() {
    let mut t = terrain(400, 320, |x, y| {
        let ground = y >= 300;
        let post = (100..106).contains(&x) && y >= 200;
        let slab = (95..155).contains(&x) && (150..160).contains(&y);
        if ground || post || slab {
            m::SOIL
        } else {
            m::AIR
        }
    });
    let all = AffectedRegion {
        min: IVec2::new(0, 0),
        max: IVec2::new(400, 320),
        changed: 1,
    };
    t.detach_islands(all, &cfg());
    assert_eq!(t.debris().len(), 1);
    let mut turned = Fx::ZERO;
    for _ in 0..2000 {
        if t.debris().is_empty() {
            break;
        }
        if let Some(d) = t.debris().first() {
            turned = turned.max(d.angle().abs());
        }
        t.step_debris(&cfg());
    }
    assert!(t.debris().is_empty(), "it came to rest");
    assert!(turned > Fx::from_ratio(1, 2), "it turned: {turned:?}");
    // Nothing is left balanced level on the post.
    assert!(
        (110..160).all(|x| !t.is_solid(x, 195)),
        "not balanced on the post"
    );
    // It ended on the ground to the post's right.
    let landed = (106..220)
        .flat_map(|x| (240..300).map(move |y| (x, y)))
        .filter(|&(x, y)| t.is_solid(x, y))
        .count();
    assert!(landed > 300, "on the ground: {landed}");
}

/// #520: a blast throws what it cuts loose away from itself, tumbling, and a level body
/// falling flat onto flat ground lands without turning.
#[test]
fn a_blast_throws_debris_tumbling_and_a_flat_drop_stays_level() {
    let slab = |x: i32, y: i32| {
        if y >= 300 || ((200..240).contains(&x) && (100..110).contains(&y)) {
            m::SOIL
        } else {
            m::AIR
        }
    };
    let all = AffectedRegion {
        min: IVec2::new(0, 0),
        max: IVec2::new(400, 320),
        changed: 1,
    };
    // Blast to its lower left: thrown up and right, turning clockwise.
    let mut t = terrain(400, 320, slab);
    t.detach_islands_blast(
        all,
        &cfg(),
        tt_fixed::Vec2Fx::from_ints(190, 120),
        Fx::from_int(60),
    );
    let d = &t.debris()[0];
    assert!(d.velocity().x > Fx::ZERO, "{:?}", d.velocity());
    assert!(d.velocity().y < Fx::ZERO, "{:?}", d.velocity());
    assert!(d.spin() > Fx::ZERO, "{:?}", d.spin());
    let x0 = d.top_left().x;
    for _ in 0..10 {
        t.step_debris(&cfg());
    }
    assert!(t.debris()[0].top_left().x > x0, "it drifts");
    assert!(t.debris()[0].angle() > Fx::ZERO, "it tumbles");
    // No blast: straight down, level, and it lands as it was.
    let mut t = terrain(400, 320, slab);
    t.detach_islands(all, &cfg());
    settle(&mut t, &cfg());
    for x in 200..240 {
        for y in 290..300 {
            assert!(t.is_solid(x, y), "landed level at ({x}, {y})");
        }
    }
}

/// #520: a big slab dropped from high breaks into pieces on the ground; a short drop
/// doesn't. Either way nothing is made, and dust is all that's lost.
#[test]
fn a_hard_landing_shatters_a_big_body() {
    let drop = |top: i32| {
        let mut t = terrain(400, 420, |x, y| {
            if y >= 400 || ((150..230).contains(&x) && (top..top + 20).contains(&y)) {
                m::SOIL
            } else {
                m::AIR
            }
        });
        let before = solid_pixels(&t);
        t.detach_islands(
            AffectedRegion {
                min: IVec2::new(0, 0),
                max: IVec2::new(400, 420),
                changed: 1,
            },
            &DebrisConfig::default(),
        );
        let (mut shattered, mut impacts) = (0, Vec::new());
        for _ in 0..3000 {
            if t.debris().is_empty() {
                break;
            }
            let r = t.step_debris(&DebrisConfig::default());
            shattered += r.shattered;
            impacts.extend(r.impacts);
        }
        assert!(t.debris().is_empty());
        (shattered, impacts, before, solid_pixels(&t))
    };
    let (shattered, impacts, before, after) = drop(20);
    assert_eq!(shattered, 1, "it broke once");
    assert!(impacts
        .iter()
        .any(|i| i.shattered && i.speed >= Fx::from_int(6)));
    assert!(
        after <= before && after + 40 >= before,
        "{before} -> {after}"
    );
    let (shattered, _, before, after) = drop(355);
    assert_eq!(shattered, 0, "a short drop doesn't break it");
    assert_eq!(before, after);
}
