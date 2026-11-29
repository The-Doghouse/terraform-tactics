//! #40: the worm-movement reachability field (§6.3).

use tt_fixed::Fx;
use tt_mapgen::{ReachField, ReachRules};
use tt_proto::IVec2;
use tt_terrain::{materials as m, MaterialTable, Terrain};

/// A 512×256 map: flat ground at y = 200 (feet at 199), plus `extra` painted on top.
fn map(extra: impl Fn(i32, i32) -> Option<tt_proto::MaterialId>) -> Terrain {
    let mut t = Terrain::new(512, 256, &MaterialTable::standard());
    t.water_level = Fx::from_int(250);
    t.fill_with(|x, y| extra(x, y).unwrap_or(if y >= 200 { m::ROCK } else { m::AIR }));
    t
}

fn same_area(t: &Terrain, a: IVec2, b: IVec2) -> bool {
    let f = ReachField::new(t, &ReachRules::default());
    let (ca, cb) = (f.component_at(a), f.component_at(b));
    assert!(
        ca.is_some() && cb.is_some(),
        "{a:?} → {ca:?}, {b:?} → {cb:?}"
    );
    ca == cb
}

#[test]
fn flat_ground_is_one_area() {
    let t = map(|_, _| None);
    assert!(same_area(&t, IVec2::new(20, 199), IVec2::new(490, 199)));
}

#[test]
fn a_jumpable_ledge_connects_and_a_cliff_still_connects_by_dropping() {
    // A plateau 20 px up on the right: within a forward jump.
    let low = map(|x, y| (x >= 256 && y >= 180).then_some(m::ROCK));
    assert!(same_area(&low, IVec2::new(100, 199), IVec2::new(400, 179)));
    // 150 px up: too high to climb, but a worm on top can drop off, so it is connected.
    let high = map(|x, y| (x >= 256 && y >= 50).then_some(m::ROCK));
    assert!(same_area(&high, IVec2::new(100, 199), IVec2::new(400, 49)));
}

#[test]
fn a_sealed_pocket_is_its_own_area() {
    // A closed chamber inside a thick rock band.
    let t = map(|x, y| {
        if (60..=140).contains(&y) {
            let chamber = (300..400).contains(&x) && (90..120).contains(&y);
            Some(if chamber { m::AIR } else { m::ROCK })
        } else {
            None
        }
    });
    assert!(!same_area(&t, IVec2::new(100, 59), IVec2::new(350, 119)));
}

#[test]
fn lava_can_be_waded_but_water_cannot() {
    // A 200-px-wide pit, too wide to jump, filled with lava or water.
    let pit = |fill| {
        move |x: i32, y: i32| ((150..350).contains(&x) && (200..230).contains(&y)).then_some(fill)
    };
    let lava = map(pit(m::LAVA));
    assert!(same_area(&lava, IVec2::new(50, 199), IVec2::new(450, 199)));
    let water = map(pit(m::WATER));
    let f = ReachField::new(&water, &ReachRules::default());
    assert_ne!(
        f.component_at(IVec2::new(50, 199)),
        f.component_at(IVec2::new(450, 199))
    );
}

#[test]
fn main_component_reports_the_share() {
    let t = map(|x, y| {
        // A wall of rock from y = 0 down to the ground, splitting the map, plus a sealed top.
        ((250..260).contains(&x) && y < 200).then_some(m::BEDROCK)
    });
    let f = ReachField::new(&t, &ReachRules::default());
    let pts = [
        IVec2::new(50, 199),
        IVec2::new(100, 199),
        IVec2::new(150, 199),
        IVec2::new(400, 199),
    ];
    let (_, share) = f.main_component(&pts).expect("some");
    assert!(share >= Fx::from_ratio(3, 4));
}
