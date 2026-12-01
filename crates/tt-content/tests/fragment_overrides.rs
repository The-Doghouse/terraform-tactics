//! Scheme weapon overrides reach fragment and blast weapons (#174).

use std::path::Path;
use tt_content::scheme::{apply_layers, OverrideLayer, WeaponOverride};
use tt_content::weapon::{EffectSpec, ImpactBehaviour, LaunchKind, WeaponDef};
use tt_content::Content;

fn base() -> Content {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    tt_content::load::load_dir(&root).expect("content").0
}

fn def<'a>(defs: &'a [WeaponDef], id: &str) -> &'a WeaponDef {
    defs.iter()
        .find(|w| w.id == id)
        .unwrap_or_else(|| panic!("{id}"))
}

/// The weapon ids `w` runs.
fn children(w: &WeaponDef) -> Vec<String> {
    let mut out = Vec::new();
    if let LaunchKind::Projectile(p) = &w.launch {
        if let ImpactBehaviour::Cluster { spawn, .. } = &p.impact {
            out.push(spawn.clone());
        }
    }
    for e in &w.effects {
        match e {
            EffectSpec::Cluster(c) => out.push(c.spawn.clone()),
            EffectSpec::SpawnEntity(s) => out.push(s.blast.clone()),
            _ => {}
        }
    }
    out
}

fn boom(w: &WeaponDef) -> (f64, f64) {
    w.effects
        .iter()
        .find_map(|e| match e {
            EffectSpec::Explosion(x) => Some((x.damage, x.radius_px)),
            _ => None,
        })
        .expect("an explosion")
}

fn layer(entries: &[(&str, WeaponOverride)]) -> OverrideLayer {
    entries
        .iter()
        .map(|(id, o)| (id.to_string(), o.clone()))
        .collect()
}

#[test]
fn an_absolute_damage_scales_the_fragments_by_the_same_ratio() {
    // pro: `turnip_bomb: (damage: 50.0)` lowers the parent from 75; each fragment did 60.
    let c = base();
    let (parent, frag) = (
        boom(def(&c.defs, "turnip_bomb")),
        boom(def(&c.defs, "turnip_fragment")),
    );
    let l = layer(&[(
        "turnip_bomb",
        WeaponOverride {
            damage: Some(50.0),
            ..Default::default()
        },
    )]);
    let (defs, r) = apply_layers(&c.defs, &[("pro", &l)]);
    assert!(r.ok, "{r:?}");
    let bomb = def(&defs, "turnip_bomb");
    assert_eq!(children(bomb), ["~turnip_bomb/turnip_fragment"]);
    let copy = boom(def(&defs, "~turnip_bomb/turnip_fragment"));
    assert_eq!(copy.0, frag.0 * 50.0 / parent.0);
    assert_eq!(copy.1, frag.1, "radius untouched");
    assert_eq!(
        boom(def(&defs, "turnip_fragment")),
        frag,
        "the shared one is untouched"
    );
}

#[test]
fn a_shared_fragment_is_scaled_only_for_the_overridden_parent() {
    // blast_zone: cluster_bomb ×1.25 damage, ×1.4 radius; mortar shares cluster_fragment.
    let c = base();
    let frag = boom(def(&c.defs, "cluster_fragment"));
    let l = layer(&[(
        "cluster_bomb",
        WeaponOverride {
            damage_scale: Some(1.25),
            radius_scale: Some(1.4),
            ..Default::default()
        },
    )]);
    let (defs, r) = apply_layers(&c.defs, &[("blast_zone", &l)]);
    assert!(r.ok, "{r:?}");
    let copy = boom(def(&defs, "~cluster_bomb/cluster_fragment"));
    assert_eq!(copy, (frag.0 * 1.25, frag.1 * 1.4));
    assert_eq!(children(def(&defs, "mortar")), ["cluster_fragment"]);
    assert_eq!(boom(def(&defs, "cluster_fragment")), frag);
}

#[test]
fn a_mine_weapons_scale_does_not_reach_map_mines() {
    let c = base();
    let blast = boom(def(&c.defs, "mine_blast"));
    let l = layer(&[(
        "mine",
        WeaponOverride {
            damage_scale: Some(2.0),
            ..Default::default()
        },
    )]);
    let (defs, _) = apply_layers(&c.defs, &[("s", &l)]);
    assert_eq!(boom(def(&defs, "~mine/mine_blast")).0, blast.0 * 2.0);
    assert_eq!(
        boom(def(&defs, "mine_blast")),
        blast,
        "map mines and other mine weapons"
    );
}

#[test]
fn a_fragments_own_override_wins_in_either_order() {
    let c = base();
    let l = layer(&[
        (
            "cluster_bomb",
            WeaponOverride {
                damage_scale: Some(2.0),
                ..Default::default()
            },
        ),
        (
            "cluster_fragment",
            WeaponOverride {
                damage: Some(7.0),
                ..Default::default()
            },
        ),
    ]);
    let (defs, r) = apply_layers(&c.defs, &[("s", &l)]);
    assert!(r.ok, "{r:?}");
    assert_eq!(children(def(&defs, "cluster_bomb")), ["cluster_fragment"]);
    assert_eq!(boom(def(&defs, "cluster_fragment")).0, 7.0);
    assert!(defs.iter().all(|w| !w.id.starts_with('~')));
}

#[test]
fn two_layers_reuse_the_parents_copy() {
    let c = base();
    let frag = boom(def(&c.defs, "cluster_fragment"));
    let twice = layer(&[(
        "cluster_bomb",
        WeaponOverride {
            damage_scale: Some(2.0),
            ..Default::default()
        },
    )]);
    let (defs, r) = apply_layers(&c.defs, &[("scheme", &twice), ("lobby", &twice)]);
    assert!(r.ok, "{r:?}");
    assert_eq!(
        boom(def(&defs, "~cluster_bomb/cluster_fragment")).0,
        frag.0 * 4.0
    );
    assert_eq!(defs.iter().filter(|w| w.id.starts_with('~')).count(), 1);
}

#[test]
fn presets_resolve_and_shipped_weapon_ids_do_not_move() {
    let c = base();
    for preset in ["pro", "blast_zone", "intermediate", "beginner"] {
        let m = c.for_preset(preset).expect(preset);
        for w in c.defs.iter() {
            assert_eq!(
                m.weapons.id_of(&w.id),
                c.weapons.id_of(&w.id),
                "{preset}: {}",
                w.id
            );
        }
    }
    // pro's turnip_bomb now runs its private, weaker fragments.
    let pro = c.for_preset("pro").expect("pro");
    assert!(pro.weapons.id_of("~turnip_bomb/turnip_fragment").is_some());
}
