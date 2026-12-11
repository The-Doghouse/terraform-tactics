//! `wildlands` (#469): every theme makes valid, varied maps without falling back, and the
//! landscape actually has its features.

use tt_fixed::Fx;
use tt_mapgen::{generate_map, Registry, Requirements};
use tt_proto::{MapParams, MapSize, MapTypeId, ThemeId};
use tt_terrain::{materials as m, MaterialTable};

fn params(theme: &str, seed: u64, size: MapSize) -> MapParams {
    MapParams {
        map_type: MapTypeId("wildlands".into()),
        theme: ThemeId(theme.into()),
        size,
        seed,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: Fx::from_ratio(3, 10),
        bridges: 0,
        custom: Default::default(),
    }
}

const THEMES: [&str; 8] = [
    "grassland",
    "desert",
    "arctic",
    "volcanic",
    "urban",
    "jungle",
    "alien",
    "underwater",
];

#[test]
fn every_theme_makes_valid_maps_without_falling_back() {
    let reg = Registry::standard();
    let mats = MaterialTable::standard();
    for theme in THEMES {
        for seed in 1..=3 {
            let map = generate_map(
                &reg,
                &params(theme, seed, MapSize::Small),
                &mats,
                &Requirements::for_match(4, 4),
            )
            .unwrap_or_else(|e| panic!("{theme} {seed}: {e:?}"));
            assert!(!map.stats.fell_back, "{theme} {seed} fell back");
            assert_eq!(map.stats.map_type.0, "wildlands");
            assert!(map.spawn_points.len() >= 16, "{theme} {seed}");
        }
    }
}

#[test]
fn the_same_request_makes_the_same_map() {
    let reg = Registry::standard();
    let mats = MaterialTable::standard();
    let p = params("grassland", 42, MapSize::Small);
    let a = generate_map(&reg, &p, &mats, &Requirements::default()).unwrap();
    let b = generate_map(&reg, &p, &mats, &Requirements::default()).unwrap();
    assert_eq!(a.terrain.state_hash(), b.terrain.state_hash());
    let other = generate_map(
        &reg,
        &params("grassland", 43, MapSize::Small),
        &mats,
        &Requirements::default(),
    )
    .unwrap();
    assert_ne!(a.terrain.state_hash(), other.terrain.state_hash());
}

#[test]
fn the_landscape_has_caves_islands_and_theme_lakes() {
    let reg = Registry::standard();
    let mats = MaterialTable::standard();
    let (mut caves, mut anchors, mut lava, mut ice) = (0u32, 0u32, 0u32, 0u32);
    for (theme, seed) in [
        ("grassland", 1),
        ("grassland", 2),
        ("volcanic", 3),
        ("volcanic", 4),
        ("arctic", 5),
        ("arctic", 6),
    ] {
        let map = generate_map(
            &reg,
            &params(theme, seed, MapSize::Medium),
            &mats,
            &Requirements::default(),
        )
        .unwrap();
        let t = &map.terrain;
        let (w, h) = (t.width() as i32, t.height() as i32);
        for x in (0..w).step_by(8) {
            // Air under ground in this column: a cave, tunnel, overhang or arch.
            let top = (0..h).find(|&y| t.is_solid(x, y)).unwrap_or(h);
            if (top + 40..h - 40)
                .any(|y| !t.is_solid(x, y) && t.material_at(x, y) == m::AIR && t.is_solid(x, y - 1))
            {
                caves += 1;
            }
            for y in (0..h).step_by(4) {
                match t.material_at(x, y) {
                    m::BEDROCK => anchors += 1,
                    m::LAVA if theme == "volcanic" => lava += 1,
                    m::ICE if theme == "arctic" => ice += 1,
                    _ => {}
                }
            }
        }
    }
    assert!(caves > 100, "caves {caves}");
    assert!(anchors > 0, "floating islands are anchored");
    assert!(
        lava > 0 || ice > 0,
        "theme lakes or ice: lava {lava} ice {ice}"
    );
}

/// #728: maps are worth exploring. Cave systems open onto the surface, so a fair number
/// of the spawn points (all of them in the main reachable area) are under ground; water
/// stands in lakes on the land, above the sea; and the land stands at many heights.
#[test]
fn every_map_has_caves_lakes_and_high_and_low_ground() {
    let reg = Registry::standard();
    let mats = MaterialTable::standard();
    let mut lakes = 0;
    for (theme, seed) in [
        ("grassland", 1),
        ("grassland", 2),
        ("desert", 3),
        ("jungle", 4),
        ("alien", 5),
        ("urban", 6),
    ] {
        let map = generate_map(
            &reg,
            &params(theme, seed, MapSize::Medium),
            &mats,
            &Requirements::default(),
        )
        .unwrap();
        let t = &map.terrain;
        let (w, h) = (t.width() as i32, t.height() as i32);
        let water = t.water_level.floor_int().clamp(0, h as i64) as i32;
        let sheltered = map
            .spawn_points
            .iter()
            .filter(|p| (0..p.y - 30).any(|y| t.is_solid(p.x, y)))
            .count();
        let mut tops = Vec::new();
        let mut lake_px = 0;
        for x in (0..w).step_by(4) {
            if let Some(top) = (0..water).find(|&y| t.is_solid(x, y)) {
                tops.push(top);
            }
            lake_px += (0..water - 8)
                .filter(|&y| t.material_at(x, y) == m::WATER)
                .count();
        }
        if lake_px > 200 {
            lakes += 1;
        }
        tops.sort_unstable();
        let spread = tops[tops.len() * 9 / 10] - tops[tops.len() / 10];
        assert!(
            sheltered >= 15,
            "{theme} {seed}: {sheltered} spawns under ground"
        );
        assert!(
            spread > h / 6,
            "{theme} {seed}: tops spread only {spread} px"
        );
    }
    assert!(lakes >= 4, "lakes on only {lakes} of 6 maps");
}

/// `Canvas::drop_loose` (#728) clears ground nothing holds up, of any size, and keeps
/// what stands on the bottom row or holds bedrock.
#[test]
fn loose_ground_is_cleared_and_anchored_ground_kept() {
    use tt_mapgen::sculpt::{Canvas, Op};
    let mut c = Canvas::new(400, 200);
    c.ellipse(100, 60, 60, 20, Op::Fill(m::SOIL)); // big, hanging: goes
    c.ellipse(300, 60, 30, 10, Op::Fill(m::SOIL)); // with a bedrock core: stays
    c.disc(300, 60, 3, Op::Fill(m::BEDROCK));
    for x in 0..400 {
        c.column(x, 170, 200, Op::Fill(m::ROCK)); // the land: stays
    }
    c.drop_loose();
    assert!(!c.solid(100, 60));
    assert!(c.solid(320, 60));
    assert!(c.solid(10, 190));
}

/// The owner's direction (#738): land that towers over the moles, as in W.M.D. Measured
/// as the land's mean height over the sea (columns with ground above it) and its highest
/// point, against the map's height. Before #738: mean 18%, peak 55%; after: 28%, 67%.
#[test]
fn the_land_towers_over_the_sea() {
    let reg = Registry::standard();
    let mats = MaterialTable::standard();
    let (mut mean_sum, mut peak_sum, mut n) = (0i64, 0i64, 0i64);
    for theme in THEMES {
        for seed in 1..=2 {
            let map = generate_map(
                &reg,
                &params(theme, seed, MapSize::Medium),
                &mats,
                &Requirements::for_match(4, 4),
            )
            .unwrap();
            let t = &map.terrain;
            let (w, h) = (t.width() as i32, t.height() as i32);
            let sea = t.water_level.floor_int() as i32;
            // The first ground from the top that stands on more ground: floating islands
            // and thin bridges aren't the land's height.
            let land_top = |x: i32| {
                (0..sea).find(|&y| {
                    (y..(y + 120).min(sea))
                        .step_by(8)
                        .all(|yy| t.is_solid(x, yy))
                })
            };
            let tops: Vec<i32> = (0..w).step_by(4).filter_map(land_top).collect();
            let mean =
                tops.iter().map(|&y| (sea - y) as i64).sum::<i64>() / tops.len().max(1) as i64;
            let peak = tops.iter().map(|&y| (sea - y) as i64).max().unwrap_or(0);
            mean_sum += mean * 100 / h as i64;
            peak_sum += peak * 100 / h as i64;
            n += 1;
        }
    }
    let (mean, peak) = (mean_sum / n, peak_sum / n);
    eprintln!("land height: mean {mean}% peak {peak}% of the map's height");
    assert!(mean >= 24, "the land should stand tall: mean {mean}%");
    assert!(peak >= 62, "the peaks should tower: {peak}%");
}

/// The owner (#743): the map isn't walkable end to end. Moles start spread over areas a
/// mole can't walk between (rope, jetpack, teleport and helicopter territory), and every
/// start is open to the sky, so movement tools reach it.
#[test]
fn moles_start_across_areas_no_walk_joins() {
    let reg = Registry::standard();
    let mats = MaterialTable::standard();
    let (mut share_sum, mut split, mut n) = (0i64, 0, 0i64);
    for theme in THEMES {
        for seed in 1..=2 {
            let map = generate_map(
                &reg,
                &params(theme, seed, MapSize::Medium),
                &mats,
                &Requirements::for_match(4, 4),
            )
            .unwrap();
            let t = &map.terrain;
            let air = tt_mapgen::OpenAir::new(t);
            for &p in &map.spawn_points {
                assert!(air.reaches(p), "{theme} {seed}: {p:?} sealed in");
            }
            let field = tt_mapgen::ReachField::new(t, &Requirements::for_match(4, 4).reach);
            let (_, share) = field.main_component(&map.spawn_points).unwrap();
            let pct = (share * 100).floor_int();
            eprintln!(
                "{theme} {seed}: largest walkable area holds {pct}% of {} starts",
                map.spawn_points.len()
            );
            share_sum += pct;
            split += i32::from(pct < 80);
            n += 1;
        }
    }
    let mean = share_sum / n;
    eprintln!("mean {mean}%, {split} of {n} maps split");
    assert!(
        mean <= 75,
        "the largest walkable area should not hold most starts: {mean}%"
    );
    assert!(
        split * 2 >= n as i32,
        "most maps split into areas: {split} of {n}"
    );
}
