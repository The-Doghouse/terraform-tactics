//! Load, validate and index content into sim-ready tables (CLAUDE.md §7, §13.4).
//!
//! - [`weapon`] — the weapon schema, generic over decimals (`f64`, authoring) and `Fx`
//!   (resolved).
//! - [`fixed`] — the one float→fixed conversion (round-half-to-even, integer-exact).
//! - [`validate`] — the single validator shared by loader, editors and API.
//! - [`load`] (feature `std`) — RON parsing and `content/` directory loading.
//!
//! [`Content`] is immutable for a match. Its [`Content::hash`] covers every resolved table and
//! is folded into the match seed (§4.2), so peers with different content desync immediately.
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

pub mod fixed;
#[cfg(feature = "std")]
pub mod load;
pub mod validate;
pub mod weapon;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use serde::Serialize;
use tt_proto::WeaponId;
use validate::Report;
use weapon::{ResolveError, ResolvedWeapon, WeaponDef};

// Pre-wired dependency edge (CLAUDE.md §2). Remove once materials load from content.
use tt_terrain as _;

/// Version of the content hash's canonical encoding; bump if [`Content::hash`] would change
/// for the same files (e.g. a field is added to a resolved table).
pub const CONTENT_FORMAT: u32 = 1;

/// Resolved weapons, sorted by id; [`WeaponId`] is the index.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct WeaponTable {
    weapons: Vec<ResolvedWeapon>,
    #[serde(skip)]
    by_id: BTreeMap<String, WeaponId>,
}

impl WeaponTable {
    fn new(mut weapons: Vec<ResolvedWeapon>) -> WeaponTable {
        weapons.sort_by(|a, b| a.id.cmp(&b.id));
        let by_id = weapons
            .iter()
            .enumerate()
            .map(|(i, w)| (w.id.clone(), WeaponId(i as u16)))
            .collect();
        WeaponTable { weapons, by_id }
    }

    /// Weapon by index.
    pub fn get(&self, id: WeaponId) -> Option<&ResolvedWeapon> {
        self.weapons.get(id.0 as usize)
    }

    /// Index of the weapon with string id `id`.
    pub fn id_of(&self, id: &str) -> Option<WeaponId> {
        self.by_id.get(id).copied()
    }

    /// Number of weapons.
    pub fn len(&self) -> usize {
        self.weapons.len()
    }

    /// No weapons loaded.
    pub fn is_empty(&self) -> bool {
        self.weapons.is_empty()
    }

    /// All weapons in id order.
    pub fn iter(&self) -> impl Iterator<Item = (WeaponId, &ResolvedWeapon)> {
        self.weapons
            .iter()
            .enumerate()
            .map(|(i, w)| (WeaponId(i as u16), w))
    }
}

/// Immutable, sim-ready content for one match: resolved tables plus their hash. Passed to
/// `World::step` by reference (CLAUDE.md §4.2).
///
/// `Content::default()` is the empty set with hash 0 (unit tests and fixtures).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Content {
    /// Hash of all loaded content, folded into the match seed so peers with different
    /// content desync immediately and loudly (§4.2).
    pub hash: u128,
    /// Resolved weapon table (scheme overrides are applied later, #34).
    pub weapons: WeaponTable,
}

/// Why a definition set could not become [`Content`].
#[derive(Clone, Debug, PartialEq)]
pub enum BuildError {
    /// The validator found errors.
    Invalid(Report),
    /// A value could not be represented in fixed point.
    Resolve(Vec<ResolveError>),
}

impl core::fmt::Display for BuildError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            BuildError::Invalid(r) => {
                write!(f, "{} content error(s)", r.errors.len())?;
                for e in &r.errors {
                    write!(f, "\n  {}: {}", e.path, e.message)?;
                }
                Ok(())
            }
            BuildError::Resolve(es) => {
                write!(f, "{} unrepresentable value(s)", es.len())?;
                for e in es {
                    write!(f, "\n  {}: {}", e.path, e.error)?;
                }
                Ok(())
            }
        }
    }
}

impl Content {
    /// Validate, resolve and hash a set of definitions. On success also returns the report
    /// (warnings and balance hints).
    pub fn build(weapons: &[WeaponDef]) -> Result<(Content, Report), BuildError> {
        if weapons.len() > u16::MAX as usize {
            let mut r = Report::default();
            r.errors.push(validate::Issue {
                path: String::from("weapons"),
                message: String::from("too many weapons"),
            });
            return Err(BuildError::Invalid(r));
        }
        let report = validate::validate_weapons(weapons);
        if !report.ok {
            return Err(BuildError::Invalid(report));
        }
        let mut resolved = Vec::with_capacity(weapons.len());
        let mut errors = Vec::new();
        for w in weapons {
            match w.resolve() {
                Ok(r) => resolved.push(r),
                Err(e) => errors.extend(e),
            }
        }
        if !errors.is_empty() {
            return Err(BuildError::Resolve(errors));
        }
        let weapons = WeaponTable::new(resolved);
        let hash = hash_tables(&weapons);
        Ok((Content { hash, weapons }, report))
    }
}

const FNV128_OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
const FNV128_PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

/// FNV-1a-128 over the canonical (postcard) encoding of the resolved tables. Hashing the
/// *resolved* form means formatting, comments and field order in files do not matter, but
/// every value the sim can see does.
fn hash_tables(weapons: &WeaponTable) -> u128 {
    #[derive(Serialize)]
    struct Canonical<'a> {
        format: u32,
        weapons: &'a [ResolvedWeapon],
    }
    let bytes = postcard::to_allocvec(&Canonical {
        format: CONTENT_FORMAT,
        weapons: &weapons.weapons,
    })
    // Resolved tables use only postcard-supported serde features (see tt-proto's tagging
    // rule); failure is a programming error, made loud by hashing a marker instead.
    .unwrap_or_else(|_| b"<unencodable content>".to_vec());
    bytes.iter().fold(FNV128_OFFSET, |h, &b| {
        (h ^ b as u128).wrapping_mul(FNV128_PRIME)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use weapon::*;

    pub(crate) fn bazooka() -> WeaponDef {
        Weapon {
            id: "bazooka".into(),
            name: "Bazooka".into(),
            category: Category::Projectile,
            icon: "weapons/bazooka".into(),
            ammo: Ammo::Infinite,
            uses_per_turn: 1,
            ends_turn: true,
            delay_turns: 0,
            crate_probability: 0.0,
            charge: Some(Charge {
                min_power: 0.0,
                max_power: 1.0,
                charge_ticks: 60,
            }),
            aim: AimMode::Angular {
                min_deg: -90.0,
                max_deg: 90.0,
            },
            fuse: None,
            launch: LaunchKind::Projectile(ProjectileSpec {
                sprite: "proj/rocket".into(),
                mass: 1.0,
                drag: 0.002,
                wind_factor: 1.0,
                gravity_scale: 1.0,
                launch_speed: None,
                impact: ImpactBehaviour::Detonate,
                trail: Some("smoke".into()),
            }),
            effects: alloc::vec![EffectSpec::Explosion(ExplosionSpec {
                damage: 45.0,
                radius_px: 44.0,
                falloff: Falloff::Linear,
                knockback: 1.0,
                terrain_radius_px: 44.0,
                shake: 0.6,
            })],
            sounds: Sounds {
                fire: "fire/rocket".into(),
                impact: "explode/medium".into(),
            },
            tags: alloc::vec![Tag::Standard, Tag::WindAffected],
        }
    }

    #[test]
    fn build_indexes_by_sorted_id_and_hashes() {
        let mut b = bazooka();
        b.id = "aardvark".into();
        let (c, report) = Content::build(&[bazooka(), b]).expect("valid");
        assert!(report.ok);
        assert_eq!(c.weapons.id_of("aardvark"), Some(WeaponId(0)));
        assert_eq!(c.weapons.id_of("bazooka"), Some(WeaponId(1)));
        assert_ne!(c.hash, 0);
        let drag = match &c.weapons.get(WeaponId(1)).expect("bazooka").launch {
            LaunchKind::Projectile(p) => p.drag,
            LaunchKind::Hitscan(_) => unreachable!(),
        };
        assert_eq!(drag.raw(), 8_589_935); // round(0.002 × 2^32)
    }

    #[test]
    fn hash_ignores_order_but_sees_every_value() {
        let mut b = bazooka();
        b.id = "b2".into();
        let h1 = Content::build(&[bazooka(), b.clone()]).expect("ok").0.hash;
        let h2 = Content::build(&[b.clone(), bazooka()]).expect("ok").0.hash;
        assert_eq!(h1, h2);
        b.sounds.fire = "other".into();
        let h3 = Content::build(&[bazooka(), b]).expect("ok").0.hash;
        assert_ne!(h1, h3);
    }

    #[test]
    fn invalid_content_does_not_build() {
        let mut b = bazooka();
        b.uses_per_turn = 0;
        assert!(matches!(
            Content::build(&[b]),
            Err(BuildError::Invalid(r)) if r.errors[0].path == "bazooka.usesPerTurn"
        ));
    }
}
