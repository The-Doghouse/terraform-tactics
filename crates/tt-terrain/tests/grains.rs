//! Granular ground (#521): sand and snow pour to their angle of repose and rest.

use tt_terrain::{materials as m, AffectedRegion, IVec2, MaterialId, MaterialTable, Terrain};

fn floor(w: u32, h: u32) -> Terrain {
    let mut t = Terrain::new(w, h, &MaterialTable::standard());
    for x in 0..w as i32 {
        for y in h as i32 - 10..h as i32 {
            t.set(x, y, m::ROCK);
        }
    }
    t
}

fn count(t: &Terrain, mat: MaterialId) -> usize {
    (0..t.height() as i32)
        .flat_map(|y| (0..t.width() as i32).map(move |x| (x, y)))
        .filter(|&(x, y)| t.material_at(x, y) == mat)
        .count()
}

fn all(t: &Terrain) -> AffectedRegion {
    AffectedRegion {
        min: IVec2::new(0, 0),
        max: IVec2::new(t.width() as i32, t.height() as i32),
        changed: 1,
    }
}

/// Run until rest; returns the steps it took.
fn run(t: &mut Terrain, budget: usize) -> u32 {
    let mut steps = 0;
    while t.grains_awake() > 0 {
        t.step_grains(budget, steps & 1 == 1);
        steps += 1;
        assert!(steps < 20_000, "never rests");
    }
    steps
}

/// The pile's height at each column.
fn profile(t: &Terrain, mat: MaterialId) -> Vec<i32> {
    (0..t.width() as i32)
        .map(|x| {
            (0..t.height() as i32)
                .filter(|&y| t.material_at(x, y) == mat)
                .count() as i32
        })
        .collect()
}

/// A column of `mat` 60 wide and 80 tall on a floor, poured until it rests.
fn tower(mat: MaterialId) -> (Terrain, usize) {
    let mut t = floor(400, 200);
    for x in 170..230 {
        for y in 110..190 {
            t.set(x, y, mat);
        }
    }
    let before = count(&t, mat);
    t.wake_grains(all(&t));
    run(&mut t, 4096);
    (t, before)
}

#[test]
fn sand_slumps_to_a_low_slope_and_snow_to_45_degrees() {
    for (mat, run_per_drop) in [(m::SAND, 2), (m::SNOW, 1)] {
        let (t, before) = tower(mat);
        assert_eq!(count(&t, mat), before, "{mat:?}: no grain is lost or made");
        let p = profile(&t, mat);
        // No step between neighbouring columns steeper than the repose allows, give or
        // take the ragged edge of a pile.
        let steep = p
            .windows(run_per_drop + 1)
            .filter(|w| (w[0] - w[run_per_drop]).abs() > 2)
            .count();
        assert!(steep <= 2, "{mat:?}: {steep} steep steps: {p:?}");
        let peak = *p.iter().max().unwrap();
        assert!(peak < 80, "{mat:?} slumped: peak {peak}");
        let wide = p.iter().filter(|&&h| h > 0).count();
        let want = if mat == m::SAND { 150 } else { 100 };
        assert!(wide > want, "{mat:?} spread to {wide} columns");
    }
    // Sand spreads wider than snow.
    let (sand, snow) = (tower(m::SAND).0, tower(m::SNOW).0);
    let width = |t: &Terrain, mat| profile(t, mat).iter().filter(|&&h| h > 0).count();
    assert!(width(&sand, m::SAND) > width(&snow, m::SNOW));
}

#[test]
fn soil_holds_any_slope_and_nothing_wakes_it() {
    let (t, before) = tower(m::SOIL);
    assert_eq!(count(&t, m::SOIL), before);
    assert_eq!(*profile(&t, m::SOIL).iter().max().unwrap(), 80);
}

#[test]
fn a_crater_in_a_dune_pours_back_in_and_rests() {
    let mut t = floor(300, 200);
    for x in 0..300 {
        for y in 140..190 {
            t.set(x, y, m::SAND);
        }
    }
    t.finish_tick();
    let calm = t.state_hash();
    let region = t.carve_circle(IVec2::new(150, 150), 30);
    t.wake_grains(region);
    assert!(t.grains_awake() > 0);
    let steps = run(&mut t, 2048);
    assert!(steps > 10, "it poured for {steps} steps");
    // The hole's walls slumped: the rim is lower than the untouched dune.
    let p = profile(&t, m::SAND);
    assert!(p[150 - 30] < 50 && p[150] > 0, "{:?}", &p[100..200]);
    // At rest, the hash no longer carries awake grains.
    t.finish_tick();
    assert_ne!(t.state_hash(), calm);
    assert_eq!(t.grains_awake(), 0);
}

#[test]
fn grains_sink_through_water_and_the_water_rises() {
    let mut t = floor(100, 100);
    for x in 40..60 {
        for y in 70..90 {
            t.set(x, y, m::WATER);
        }
        t.set(x, 60, m::SAND);
    }
    t.set(39, 70, m::ROCK);
    let water = count(&t, m::WATER);
    t.wake_grains(all(&t));
    let mut displaced = 0;
    for i in 0..200 {
        displaced += t.step_grains(4096, i & 1 == 1).displaced.len();
    }
    assert_eq!(count(&t, m::WATER), water);
    assert!(displaced > 0);
    assert_eq!(t.material_at(50, 89), m::SAND, "on the bottom");
}

#[test]
fn settle_brings_a_map_to_rest_and_is_deterministic() {
    let build = || {
        let mut t = floor(256, 160);
        for x in 0..256 {
            let top = 30 + (x - 128i32).abs() * 3 / 4;
            for y in top..150 {
                t.set(x, y, if y < top + 12 { m::SAND } else { m::SOIL });
            }
        }
        t
    };
    let (mut a, mut b) = (build(), build());
    let steps = a.settle_grains(10_000);
    assert!(steps > 0 && steps < 10_000);
    b.settle_grains(10_000);
    assert_eq!(a.state_hash(), b.state_hash());
    // Nothing left to move.
    a.wake_grains(all(&a));
    assert_eq!(a.grains_awake(), 0);
}
