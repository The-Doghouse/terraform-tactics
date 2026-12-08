//! Crafting content (ADR 0005, #591): salvage (`content/salvage/<id>.ron`) and recipes
//! (`content/recipes/<id>.ron`).
//!
//! ```ron
//! Salvage(id: "powder", name: "Powder", icon: "salvage/powder", rarity: Common)
//! Recipe(
//!     id: "grenade_pack", name: "Grenade pack",
//!     inputs: {"powder": 2, "scrap": 1},
//!     output: Ammo(weapon: "grenade", count: 2),
//! )
//! ```
//!
//! Salvage is what players call "materials"; in code the word is taken by terrain
//! materials (`MaterialId`). Both tables are integer-only, sorted by id (a [`SalvageId`] or
//! [`RecipeId`] is the index), and part of the content hash. [`resolve`] turns recipes'
//! string ids into indices once, at load.

use crate::validate::{Issue, Report};
use crate::weapon::{Ammo, Tag, WeaponDef};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_proto::{RecipeId, SalvageId, WeaponId};

/// Most of one salvage kind a recipe can ask for, or an output can give.
pub const MAX_COUNT: u8 = 99;

/// How rare a salvage kind is: drop tables and the UI's colour follow it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum Rarity {
    /// Found everywhere.
    Common,
    /// Found now and then.
    Uncommon,
    /// Found seldom.
    Rare,
}

/// A crafting material.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Salvage {
    /// Stable id, `snake_case`.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Sprite atlas region (presentation).
    pub icon: String,
    /// How rare it is.
    pub rarity: Rarity,
}

/// A boon a recipe can give (the same as a utility crate's, #365).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum RecipeBoon {
    /// Crate contents show for the rest of the turn.
    CrateSpy,
    /// More seconds on the turn clock.
    ExtraTime,
}

/// A weapon mod (#693): crafted, then applied to the team's next projectile shot, which
/// flies as a private `~<weapon>/+<mod>` copy of its weapon ([`mod_copy`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum WeaponMod {
    /// Scatters four bomblets where it goes off.
    Cluster,
    /// Sets the ground alight where it goes off.
    Incendiary,
    /// Ignores the wind and hits a fifth harder.
    Heavy,
    /// Bounces on a 3 s fuse instead of going off on contact.
    Bouncy,
}

impl WeaponMod {
    /// Every mod, in order.
    pub const ALL: [WeaponMod; 4] = [
        WeaponMod::Cluster,
        WeaponMod::Incendiary,
        WeaponMod::Heavy,
        WeaponMod::Bouncy,
    ];

    /// The mod's key in copy ids (`~bazooka/+cluster`).
    pub fn key(self) -> &'static str {
        match self {
            WeaponMod::Cluster => "cluster",
            WeaponMod::Incendiary => "incendiary",
            WeaponMod::Heavy => "heavy",
            WeaponMod::Bouncy => "bouncy",
        }
    }

    /// Its name for players.
    pub fn name(self) -> &'static str {
        match self {
            WeaponMod::Cluster => "Cluster tip",
            WeaponMod::Incendiary => "Incendiary",
            WeaponMod::Heavy => "Heavy round",
            WeaponMod::Bouncy => "Bouncing round",
        }
    }
}

/// The id of `weapon`'s copy under `m` (#693).
pub fn mod_id(weapon: &str, m: WeaponMod) -> String {
    format!("~{weapon}/+{}", m.key())
}

/// Whether a weapon takes mods: a thrown or launched body the player fires (not a
/// fragment, a vehicle's gun, or a walking bomb).
pub fn moddable(w: &WeaponDef) -> bool {
    use crate::weapon::{ImpactBehaviour, LaunchKind};
    matches!(&w.launch, LaunchKind::Projectile(p) if !matches!(p.impact, ImpactBehaviour::Walk { .. }))
        && w.category == crate::weapon::Category::Projectile
        && !w.tags.contains(&Tag::Fragment)
        && !w.tags.contains(&Tag::VehicleOnly)
        && !w.id.starts_with('~')
}

/// `w`'s copy under `m` (#693): a hidden fragment (no ammo, never in crates) whose
/// flight or blast the mod changes. Its ammo is the original's; the sim swaps it in.
pub fn mod_copy(w: &WeaponDef, m: WeaponMod) -> WeaponDef {
    use crate::weapon::{ClusterSpec, EffectSpec, Fuse, ImpactBehaviour, LaunchKind, StatusSpec};
    let mut c = w.clone();
    c.id = mod_id(&w.id, m);
    c.name = format!("{} ({})", w.name, m.name());
    c.ammo = Ammo::Limited(0);
    c.crate_probability = 0.0;
    if !c.tags.contains(&Tag::Fragment) {
        c.tags.push(Tag::Fragment);
    }
    let LaunchKind::Projectile(p) = &mut c.launch else {
        return c;
    };
    match m {
        WeaponMod::Cluster => c.effects.push(EffectSpec::Cluster(ClusterSpec {
            spawn: String::from("cluster_fragment"),
            count: 4,
            speed: 3.5,
            spread_deg: 50.0,
        })),
        WeaponMod::Incendiary => c.effects.push(EffectSpec::Burn(StatusSpec {
            radius_px: 60.0,
            amount: 8.0,
            turns: 0,
        })),
        WeaponMod::Heavy => {
            p.wind_factor = 0.0;
            for e in &mut c.effects {
                if let EffectSpec::Explosion(x) = e {
                    // Rounded by hand: `f64::round` needs std (no_std chain, ADR 0001).
                    x.damage = ((x.damage * 1.2) + 0.5) as i64 as f64;
                }
            }
        }
        WeaponMod::Bouncy => {
            if !matches!(p.impact, ImpactBehaviour::Bounce { .. }) {
                p.impact = ImpactBehaviour::Bounce {
                    restitution: 0.55,
                    max_bounces: 0,
                };
            }
            if c.fuse.is_none() {
                c.fuse = Some(Fuse {
                    seconds: 3.0,
                    adjustable: true,
                });
            }
        }
    }
    c
}

/// What a recipe makes. `W` is how it names a weapon and `S` salvage: string ids when
/// authored, indices when resolved.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all_fields = "camelCase")]
pub enum RecipeOutput<W, S = String> {
    /// Uses of a weapon, added to the team's ammo.
    #[cfg_attr(feature = "openapi", schema(rename_all = "camelCase"))]
    Ammo {
        /// The weapon.
        weapon: W,
        /// How many uses.
        count: u8,
    },
    /// Health for the turn's mole, which also cures poison.
    #[cfg_attr(feature = "openapi", schema(rename_all = "camelCase"))]
    Heal {
        /// HP.
        hp: u16,
    },
    /// The team shield (#363): damage to the team's moles scaled to `percent` for `turns`
    /// of its own turns.
    #[cfg_attr(feature = "openapi", schema(rename_all = "camelCase"))]
    Shield {
        /// Damage taken, percent of normal, `0..=100`.
        percent: u8,
        /// The team's own turns it lasts.
        turns: u8,
    },
    /// A one-off boon.
    #[cfg_attr(feature = "openapi", schema(rename_all = "camelCase"))]
    Boon {
        /// Which.
        boon: RecipeBoon,
    },
    /// A weapon mod for the team's next projectile shot (#693).
    #[cfg_attr(feature = "openapi", schema(rename_all = "camelCase"))]
    Mod {
        /// Which.
        kind: WeaponMod,
    },
    /// Salvage (#693): refine common materials into a rare one.
    #[cfg_attr(feature = "openapi", schema(rename_all = "camelCase"))]
    Salvage {
        /// The kind.
        kind: S,
        /// How many.
        count: u8,
    },
}

/// A recipe. `S` names salvage and `W` weapons: strings when authored, indices when
/// resolved.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Recipe<S: Ord, W> {
    /// Stable id, `snake_case`.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Salvage it takes, by kind.
    pub inputs: BTreeMap<S, u8>,
    /// What it makes.
    pub output: RecipeOutput<W, S>,
}

/// Authoring form.
pub type RecipeDef = Recipe<String, String>;
/// Sim form: salvage and weapons as indices.
pub type ResolvedRecipe = Recipe<SalvageId, WeaponId>;

fn issue(path: String, message: impl Into<String>) -> Issue {
    Issue {
        path,
        message: message.into(),
    }
}

fn snake(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Check one salvage kind on its own.
pub fn validate_salvage(s: &Salvage) -> Report {
    let mut r = Report::default();
    if !snake(&s.id) {
        r.errors
            .push(issue(format!("{}.id", s.id), "id must be snake_case"));
    }
    if s.name.trim().is_empty() {
        r.errors
            .push(issue(format!("{}.name", s.id), "name is empty"));
    }
    r.ok = r.errors.is_empty();
    r
}

/// Check one recipe against the loaded salvage and weapons.
pub fn validate_recipe(rc: &RecipeDef, salvage: &[Salvage], weapons: &[WeaponDef]) -> Report {
    let mut r = Report::default();
    let id = &rc.id;
    if !snake(id) {
        r.errors
            .push(issue(format!("{id}.id"), "id must be snake_case"));
    }
    if rc.name.trim().is_empty() {
        r.errors.push(issue(format!("{id}.name"), "name is empty"));
    }
    if rc.inputs.is_empty() {
        r.errors.push(issue(
            format!("{id}.inputs"),
            "a recipe takes at least one input",
        ));
    }
    for (s, n) in &rc.inputs {
        if !salvage.iter().any(|k| &k.id == s) {
            r.errors.push(issue(
                format!("{id}.inputs.{s}"),
                format!("unknown salvage {s:?}"),
            ));
        }
        if !(1..=MAX_COUNT).contains(n) {
            r.errors.push(issue(
                format!("{id}.inputs.{s}"),
                format!("count must be 1..={MAX_COUNT}"),
            ));
        }
    }
    match &rc.output {
        RecipeOutput::Ammo { weapon, count } => {
            match weapons.iter().find(|w| &w.id == weapon) {
                None => r.errors.push(issue(
                    format!("{id}.output.weapon"),
                    format!("unknown weapon {weapon:?}"),
                )),
                Some(w) if w.tags.contains(&Tag::Fragment) => r.errors.push(issue(
                    format!("{id}.output.weapon"),
                    "fragments can't be crafted",
                )),
                Some(w) if w.ammo == Ammo::Infinite => r.warnings.push(issue(
                    format!("{id}.output.weapon"),
                    "the weapon has infinite ammo by default; the recipe only matters \
                     under schemes that limit it",
                )),
                Some(_) => {}
            }
            if !(1..=MAX_COUNT).contains(count) {
                r.errors.push(issue(
                    format!("{id}.output.count"),
                    format!("count must be 1..={MAX_COUNT}"),
                ));
            }
        }
        RecipeOutput::Heal { hp } => {
            if !(1..=500).contains(hp) {
                r.errors
                    .push(issue(format!("{id}.output.hp"), "hp must be 1..=500"));
            }
        }
        RecipeOutput::Shield { percent, turns } => {
            if *percent > 100 {
                r.errors.push(issue(
                    format!("{id}.output.percent"),
                    "percent must be 0..=100",
                ));
            }
            if !(1..=10).contains(turns) {
                r.errors
                    .push(issue(format!("{id}.output.turns"), "turns must be 1..=10"));
            }
        }
        RecipeOutput::Boon { .. } | RecipeOutput::Mod { .. } => {}
        RecipeOutput::Salvage { kind, count } => {
            if !salvage.iter().any(|k| &k.id == kind) {
                r.errors.push(issue(
                    format!("{id}.output.kind"),
                    format!("unknown salvage {kind:?}"),
                ));
            }
            if rc.inputs.contains_key(kind) {
                r.errors.push(issue(
                    format!("{id}.output.kind"),
                    "a recipe can't make what it takes",
                ));
            }
            if !(1..=MAX_COUNT).contains(count) {
                r.errors.push(issue(
                    format!("{id}.output.count"),
                    format!("count must be 1..={MAX_COUNT}"),
                ));
            }
        }
    }
    r.ok = r.errors.is_empty();
    r
}

/// Resolve recipes' ids into indices. `salvage` and `weapons` are the id-sorted tables;
/// call after validation (an unknown id is skipped).
pub fn resolve(rc: &RecipeDef, salvage: &[Salvage], weapons: &[WeaponDef]) -> ResolvedRecipe {
    let sid = |s: &str| {
        salvage
            .iter()
            .position(|k| k.id == s)
            .map(|i| SalvageId(i as u16))
    };
    let wid = |w: &str| {
        weapons
            .iter()
            .position(|k| k.id == w)
            .map(|i| WeaponId(i as u16))
    };
    Recipe {
        id: rc.id.clone(),
        name: rc.name.clone(),
        inputs: rc
            .inputs
            .iter()
            .filter_map(|(s, n)| Some((sid(s)?, *n)))
            .collect(),
        output: match &rc.output {
            RecipeOutput::Ammo { weapon, count } => RecipeOutput::Ammo {
                weapon: wid(weapon).unwrap_or_default(),
                count: *count,
            },
            RecipeOutput::Heal { hp } => RecipeOutput::Heal { hp: *hp },
            RecipeOutput::Shield { percent, turns } => RecipeOutput::Shield {
                percent: *percent,
                turns: *turns,
            },
            RecipeOutput::Boon { boon } => RecipeOutput::Boon { boon: *boon },
            RecipeOutput::Mod { kind } => RecipeOutput::Mod { kind: *kind },
            RecipeOutput::Salvage { kind, count } => RecipeOutput::Salvage {
                kind: sid(kind).unwrap_or_default(),
                count: *count,
            },
        },
    }
}

/// The crafting tables of a [`crate::Content`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CraftTables {
    /// Salvage kinds sorted by id; the index is the [`SalvageId`].
    pub salvage: Vec<Salvage>,
    /// Recipes as authored, sorted by id (the API and editors read these).
    pub defs: Vec<RecipeDef>,
    /// Recipes resolved, in the same order; the index is the [`RecipeId`].
    pub recipes: Vec<ResolvedRecipe>,
}

impl CraftTables {
    /// The id of salvage kind `id`.
    pub fn salvage_id(&self, id: &str) -> Option<SalvageId> {
        self.salvage
            .iter()
            .position(|s| s.id == id)
            .map(|i| SalvageId(i as u16))
    }

    /// The id of recipe `id`.
    pub fn recipe_id(&self, id: &str) -> Option<RecipeId> {
        self.recipes
            .iter()
            .position(|r| r.id == id)
            .map(|i| RecipeId(i as u16))
    }

    /// Recipe `id`.
    pub fn recipe(&self, id: RecipeId) -> Option<&ResolvedRecipe> {
        self.recipes.get(id.0 as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn salvage() -> Vec<Salvage> {
        ["powder", "scrap"]
            .iter()
            .map(|id| Salvage {
                id: String::from(*id),
                name: String::from(*id),
                icon: format!("salvage/{id}"),
                rarity: Rarity::Common,
            })
            .collect()
    }

    fn recipe(inputs: &[(&str, u8)], output: RecipeOutput<String>) -> RecipeDef {
        Recipe {
            id: String::from("test"),
            name: String::from("Test"),
            inputs: inputs.iter().map(|(s, n)| (String::from(*s), *n)).collect(),
            output,
        }
    }

    #[test]
    fn recipes_must_name_loaded_salvage_and_sane_counts() {
        let s = salvage();
        let heal = RecipeOutput::Heal { hp: 25 };
        assert!(validate_recipe(&recipe(&[("powder", 2)], heal.clone()), &s, &[]).ok);
        let bad = validate_recipe(&recipe(&[("gold", 2)], heal.clone()), &s, &[]);
        assert!(bad
            .errors
            .iter()
            .any(|e| e.message.contains("unknown salvage")));
        assert!(!validate_recipe(&recipe(&[("powder", 0)], heal.clone()), &s, &[]).ok);
        assert!(!validate_recipe(&recipe(&[], heal), &s, &[]).ok);
        let ammo = RecipeOutput::Ammo {
            weapon: String::from("nope"),
            count: 1,
        };
        assert!(!validate_recipe(&recipe(&[("scrap", 1)], ammo), &s, &[]).ok);
    }

    #[test]
    fn resolving_turns_ids_into_indices() {
        let s = salvage();
        let r = resolve(
            &recipe(
                &[("scrap", 3), ("powder", 1)],
                RecipeOutput::Heal { hp: 10 },
            ),
            &s,
            &[],
        );
        assert_eq!(r.inputs.get(&SalvageId(0)), Some(&1));
        assert_eq!(r.inputs.get(&SalvageId(1)), Some(&3));
    }
}
