//! `classic_hills` and the generation pipeline: golden snapshots, determinism, seed sweep,
//! validation and fallback.
//!
//! **Golden hashes.** `GOLDEN` pins the terrain `state_hash` and spawn count for fixed
//! seeds. If one changes, map generation changed — which changes the simulation: bump
//! `SIM_VERSION`, re-bless replays and update the table with a justification (CLAUDE.md §19).
//! CI runs this on every determinism target, so it also guards cross-platform drift.

use std::collections::BTreeMap;
use tt_fixed::Fx;
use tt_mapgen::{
    generate_map, solid_fraction, GenContext, MapGenError, MapGenerator, ParamSchema, Registry,
    Rejection, Requirements, MAX_ATTEMPTS,
};
use tt_proto::{MapParams, MapSize, MapTypeId, ParamValue, ThemeId};
use tt_rng::Pcg64;
use tt_terrain::{BorderFlags, MaterialTable, Terrain};

fn params(seed: u64, size: MapSize) -> MapParams {
    MapParams {
        map_type: MapTypeId("classic_hills".into()),
        theme: ThemeId("grassland".into()),
        size,
        seed,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: Fx::ZERO,
        bridges: 0,
        custom: BTreeMap::new(),
    }
}

fn with(mut p: MapParams, key: &str, v: ParamValue) -> MapParams {
    p.custom.insert(key.into(), v);
    p
}

fn gen(p: &MapParams) -> Result<tt_mapgen::GeneratedMap, MapGenError> {
    generate_map(
        &Registry::standard(),
        p,
        &MaterialTable::standard(),
        &Requirements::default(),
    )
}

/// Every spawn point is air with solid ground directly below, above the sea, in bounds.
fn assert_spawns_valid(t: &Terrain, spawns: &[tt_proto::IVec2]) {
    let water = t.water_level.floor_int();
    for p in spawns {
        assert!(p.x >= 0 && (p.x as u32) < t.width() && p.y >= 0, "{p:?}");
        assert!(!t.is_solid(p.x, p.y), "feet inside ground at {p:?}");
        assert!(t.is_solid(p.x, p.y + 1), "no ground below {p:?}");
        assert!((p.y as i64) < water, "spawn underwater at {p:?}");
    }
}

/// (seed, size, terrain state_hash, spawn count). See the module docs before editing.
const GOLDEN: &[(u64, MapSize, u128, usize)] = &[
    (1, MapSize::Small, 0x448e4a32527840fd18a115a205671b08, 68),
    (42, MapSize::Medium, 0xfccc8a0299eef6b35c1ff0e482b44084, 132),
    (
        0xDEAD_BEEF,
        MapSize::Large,
        0x9f5b7f4c80cab29f98b8c87e022dfabd,
        124,
    ),
];

#[test]
fn golden_snapshots() {
    let mut actual = Vec::new();
    for &(seed, size, _, _) in GOLDEN {
        let m = gen(&params(seed, size)).unwrap();
        actual.push((seed, size, m.terrain.state_hash(), m.spawn_points.len()));
    }
    for (g, a) in GOLDEN.iter().zip(&actual) {
        assert_eq!(
            (g.2, g.3),
            (a.2, a.3),
            "seed {} {:?}: got hash {:#034x}, spawns {}",
            g.0,
            g.1,
            a.2,
            a.3
        );
    }
}

#[test]
fn deterministic_and_seed_sensitive() {
    let p = params(7, MapSize::Small);
    let (a, b) = (gen(&p).unwrap(), gen(&p).unwrap());
    assert_eq!(a, b);
    let c = gen(&params(8, MapSize::Small)).unwrap();
    assert_ne!(a.terrain.state_hash(), c.terrain.state_hash());
    // Custom params matter.
    let d = gen(&with(p.clone(), "roughness", ParamValue::Fx(Fx::ONE))).unwrap();
    assert_ne!(a.terrain.state_hash(), d.terrain.state_hash());
    // Explicit defaults equal omitted defaults.
    let e = gen(&with(
        with(p, "roughness", ParamValue::Fx(Fx::HALF)),
        "peakCount",
        ParamValue::Int(4),
    ))
    .unwrap();
    assert_eq!(a, e);
}

#[test]
fn seed_sweep_every_size_and_variant() {
    let before = tt_fixed::saturation_count();
    let full = Requirements::default();
    // The minimum size only has room for a small match.
    let tiny = Requirements::for_match(2, 2);
    let sizes = [
        (MapSize::Small, 24, full),
        (MapSize::Medium, 12, full),
        (MapSize::Large, 6, full),
        (MapSize::Huge, 3, full),
        (
            MapSize::Custom {
                width: 256,
                height: 128,
            },
            24,
            tiny,
        ),
        (
            MapSize::Custom {
                width: 8192,
                height: 2400,
            },
            1,
            full,
        ),
    ];
    let variants: [fn(MapParams) -> MapParams; 6] = [
        |p| p,
        |p| with(p, "roughness", ParamValue::Fx(Fx::ZERO)),
        |p| {
            with(
                with(p, "roughness", ParamValue::Fx(Fx::ONE)),
                "peakCount",
                ParamValue::Int(12),
            )
        },
        |p| with(p, "peakCount", ParamValue::Int(1)),
        |p| MapParams { cavern: true, ..p },
        |p| MapParams {
            water_level: Fx::from_ratio(45, 100),
            ..p
        },
    ];
    for (size, seeds, req) in sizes {
        for seed in 0..seeds {
            for (vi, v) in variants.iter().enumerate() {
                let p = v(params(seed * 1000 + vi as u64, size));
                let m = generate_map(&Registry::standard(), &p, &MaterialTable::standard(), &req)
                    .unwrap_or_else(|e| panic!("{size:?} seed {seed} v{vi}: {e}"));
                let t = &m.terrain;
                assert!(!m.stats.fell_back);
                assert_eq!((t.width(), t.height()), size.dims());
                let f = solid_fraction(t);
                assert!(f >= req.solid_fraction.0 && f <= req.solid_fraction.1);
                assert!(m.spawn_points.len() >= req.min_spawn_points as usize);
                assert_spawns_valid(t, &m.spawn_points);
                assert_eq!(t.border == BorderFlags::all(), p.cavern);
            }
        }
    }
    assert_eq!(
        tt_fixed::saturation_count(),
        before,
        "Fx saturated during mapgen"
    );
}

#[test]
fn water_level_is_fraction_from_bottom() {
    let mut p = params(3, MapSize::Small);
    p.water_level = Fx::from_ratio(1, 4);
    let t = gen(&p).unwrap().terrain;
    assert_eq!(t.water_level, Fx::from_int(768 - 192));
    p.water_level = Fx::ZERO;
    assert_eq!(gen(&p).unwrap().terrain.water_level, Fx::from_int(768));
}

#[test]
fn rejects_invalid_requests() {
    let p = params(1, MapSize::Small);
    type IsExpected = fn(&MapGenError) -> bool;
    let cases: Vec<(MapParams, IsExpected)> = vec![
        (
            MapParams {
                map_type: MapTypeId("nope".into()),
                ..p.clone()
            },
            |e| matches!(e, MapGenError::UnknownMapType(_)),
        ),
        (
            MapParams {
                size: MapSize::Custom {
                    width: 9000,
                    height: 512,
                },
                ..p.clone()
            },
            |e| matches!(e, MapGenError::InvalidSize { .. }),
        ),
        (
            MapParams {
                size: MapSize::Custom {
                    width: 512,
                    height: 64,
                },
                ..p.clone()
            },
            |e| matches!(e, MapGenError::InvalidSize { .. }),
        ),
        (
            MapParams {
                water_level: Fx::from_int(2),
                ..p.clone()
            },
            |e| matches!(e, MapGenError::InvalidParam { .. }),
        ),
        (with(p.clone(), "peak_count", ParamValue::Int(3)), |e| {
            matches!(e, MapGenError::UnknownParam(_))
        }),
        (with(p.clone(), "peakCount", ParamValue::Int(99)), |e| {
            matches!(e, MapGenError::InvalidParam { .. })
        }),
    ];
    for (p, ok) in cases {
        let e = gen(&p).unwrap_err();
        assert!(ok(&e), "unexpected error {e:?}");
    }
}

/// A generator that always produces an empty map.
struct Void;
static NO_PARAMS: ParamSchema = ParamSchema { params: &[] };
impl MapGenerator for Void {
    fn id(&self) -> &'static str {
        "void"
    }
    fn name(&self) -> &'static str {
        "Void"
    }
    fn params_schema(&self) -> &'static ParamSchema {
        &NO_PARAMS
    }
    fn generate(&self, ctx: &GenContext<'_>, _: &mut Pcg64) -> Terrain {
        let (w, h) = ctx.params.size.dims();
        Terrain::new(w, h, ctx.materials)
    }
}

#[test]
fn failing_generator_falls_back_to_classic_hills() {
    let mut reg = Registry::standard();
    assert!(reg.register(Box::new(Void)).is_none());
    assert_eq!(
        reg.iter().map(|g| g.id()).collect::<Vec<_>>(),
        [
            "canyon",
            "cavern",
            "classic_hills",
            "floating_platforms",
            "forts",
            "ice_shelf",
            "imported",
            "maze",
            "multi_island",
            "sky_arena",
            "tunnels",
            "void",
            "volcano",
            "wildlands"
        ]
    );
    let p = MapParams {
        map_type: MapTypeId("void".into()),
        ..params(5, MapSize::Small)
    };
    let m = generate_map(
        &reg,
        &p,
        &MaterialTable::standard(),
        &Requirements::default(),
    )
    .unwrap();
    assert!(m.stats.fell_back);
    assert_eq!(m.stats.map_type.0, "classic_hills");
    assert_eq!(m.stats.attempts, MAX_ATTEMPTS + 1);

    // Without the fallback registered: unplayable.
    let mut reg = Registry::empty();
    reg.register(Box::new(Void));
    let e = generate_map(
        &reg,
        &p,
        &MaterialTable::standard(),
        &Requirements::default(),
    )
    .unwrap_err();
    assert_eq!(
        e,
        MapGenError::Unplayable {
            attempts: MAX_ATTEMPTS,
            last: Rejection::SolidFraction(Fx::ZERO)
        }
    );
}

#[test]
fn impossible_requirements_are_unplayable() {
    let req = Requirements::for_match(64, 64);
    let e = generate_map(
        &Registry::standard(),
        &params(1, MapSize::Small),
        &MaterialTable::standard(),
        &req,
    )
    .unwrap_err();
    assert!(
        matches!(e, MapGenError::Unplayable { attempts, last: Rejection::TooFewSpawnPoints { required: 4096, .. } } if attempts == MAX_ATTEMPTS),
        "{e:?}"
    );
}
