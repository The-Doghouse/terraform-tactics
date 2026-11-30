//! #148: per-kind vehicle overrides in schemes (§7.4 for vehicles).

use std::path::Path;
use tt_content::load::load_dir;
use tt_content::scheme::VehicleOverride;
use tt_content::vehicle::Movement;
use tt_content::{BuildError, Content};
use tt_fixed::Fx;

fn base() -> Content {
    load_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content"))
        .expect("content")
        .0
}

fn kind<'c>(c: &'c Content, id: &str) -> &'c tt_content::vehicle::ResolvedVehicle {
    &c.vehicles[c.vehicle_id(id).expect("kind") as usize]
}

#[test]
fn overrides_resolve_into_the_match_and_the_scheme_hash() {
    let b = base();
    let mut s = b.schemes["vehicles_only"].clone();
    let plain = b.for_match(&s, None).expect("plain");
    s.vehicles.overrides.insert(
        "tank".into(),
        VehicleOverride {
            health: Some(300.0),
            speed: Some(1.5),
            ..Default::default()
        },
    );
    s.vehicles.overrides.insert(
        "mech".into(),
        VehicleOverride {
            jump: Some(6.0),
            fuel_ticks: Some(100),
            ..Default::default()
        },
    );
    s.vehicles.overrides.insert(
        "helicopter".into(),
        VehicleOverride {
            speed: Some(2.0),
            damage_scale: Some(0.5),
            ..Default::default()
        },
    );
    let c = b.for_match(&s, None).expect("overridden");
    let tank = kind(&c, "tank");
    assert_eq!(tank.health, Fx::from_int(300));
    assert!(
        matches!(tank.movement, Movement::Tracked { speed, .. } if speed == Fx::from_ratio(3, 2))
    );
    let mech = kind(&c, "mech");
    assert_eq!(mech.fuel_ticks, 100);
    assert!(matches!(mech.movement, Movement::Walker { jump, .. } if jump == Fx::from_int(6)));
    let heli = kind(&c, "helicopter");
    assert_eq!(heli.damage_scale, Fx::HALF);
    assert!(matches!(heli.movement, Movement::Rotor { max_speed, .. } if max_speed == Fx::TWO));
    // The base table is untouched, and the scheme hash tells the two apart.
    assert_eq!(kind(&b, "tank").health, Fx::from_int(150));
    assert_ne!(c.scheme_hash(), plain.scheme_hash());
}

#[test]
fn bad_overrides_are_errors() {
    let b = base();
    let mut s = b.schemes["vehicles_only"].clone();
    s.vehicles.overrides.insert(
        "tank".into(),
        VehicleOverride {
            jump: Some(3.0),
            ..Default::default()
        },
    );
    s.vehicles
        .overrides
        .insert("zeppelin".into(), VehicleOverride::default());
    s.vehicles.overrides.insert(
        "mech".into(),
        VehicleOverride {
            health: Some(0.0),
            ..Default::default()
        },
    );
    let Err(BuildError::Invalid(r)) = b.for_match(&s, None) else {
        panic!("must fail");
    };
    let paths: Vec<&str> = r.errors.iter().map(|e| e.path.as_str()).collect();
    // Range errors come first (the scheme validator), so check each class on its own.
    assert!(
        paths
            .iter()
            .any(|p| p.ends_with("vehicles.overrides.mech.health")),
        "{paths:?}"
    );
    s.vehicles.overrides.remove("mech");
    let Err(BuildError::Invalid(r)) = b.for_match(&s, None) else {
        panic!("must fail");
    };
    let paths: Vec<&str> = r.errors.iter().map(|e| e.path.as_str()).collect();
    assert!(
        paths
            .iter()
            .any(|p| p.ends_with("vehicles.overrides.tank.jump")),
        "{paths:?}"
    );
    assert!(
        paths
            .iter()
            .any(|p| p.ends_with("vehicles.overrides.zeppelin")),
        "{paths:?}"
    );
}

#[test]
fn scheme_ron_accepts_overrides() {
    let s = tt_content::load::parse_scheme(
        r#"Scheme(id: "x", name: "X", vehicles: (enabled: true, overrides: { "tank": (health: 200, fuel_ticks: 10) }))"#,
    )
    .expect("parse");
    let o = &s.vehicles.overrides["tank"];
    assert_eq!((o.health, o.fuel_ticks), (Some(200.0), Some(10)));
}
