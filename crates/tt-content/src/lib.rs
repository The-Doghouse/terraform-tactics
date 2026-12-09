//! Load, validate and index content into sim-ready tables (CLAUDE.md §7, §13.4).
//!
//! - [`weapon`] — the weapon schema, generic over decimals (`f64`, authoring) and `Fx`
//!   (resolved).
//! - [`fixed`] — the one float→fixed conversion (round-half-to-even, integer-exact).
//! - [`validate`] — the single validator shared by loader, editors and API.
//! - [`scheme`] — schemes (§14): rules, weapon override layers, presets.
//! - [`env`] — environmental event definitions (§8.2, `content/effects/`).
//! - [`map`] — imported maps (§6.1, `content/maps/`).
//! - [`team`] — teams and their worm names (`content/teams/<id>/team.ron`; presentation).
//! - [`load`] (feature `std`) — RON parsing and `content/` directory loading.
//!
//! [`Content`] is immutable for a match. Its [`Content::hash`] covers every loaded table
//! (weapons and scheme presets) and is folded into the match seed (§4.2), so peers with
//! different content desync immediately. [`Content::for_match`] derives the match content
//! for one scheme: overridden weapons, [`scheme::SchemeRules`] and the scheme hash that peers
//! and replays compare before a match starts (§7.4).
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

pub mod craft;
pub mod env;
pub mod fixed;
pub mod leader;
#[cfg(feature = "std")]
pub mod load;
pub mod map;
pub mod modifier;
pub mod scheme;
pub mod team;
pub mod theme;
pub mod validate;
pub mod vehicle;
pub mod weapon;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use scheme::{OverrideLayer, Scheme, SchemeRules};
use serde::Serialize;
use tt_fixed::Fx;
use tt_proto::WeaponId;
use validate::Report;
use weapon::{ResolveError, ResolvedWeapon, WeaponDef};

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
    /// Resolved weapon table: the base content, or with [`Content::for_match`] the table
    /// after every override layer.
    pub weapons: WeaponTable,
    /// Authoring weapon definitions, sorted by id (override layers re-resolve from these).
    pub defs: Vec<WeaponDef>,
    /// Scheme presets by id (`content/schemes/`).
    pub schemes: BTreeMap<String, Scheme>,
    /// Environmental events, sorted by id (`content/effects/`); the index is the event's id
    /// in the sim.
    pub effects: Vec<env::ResolvedEnvEvent>,
    /// The match scheme, set by [`Content::for_match`]; `None` = built-in default rules.
    pub scheme: Option<MatchScheme>,
    /// Themes by id (`content/themes/`, §6.4), added by [`Content::add_themes`].
    /// Presentation, except their weather multipliers ([`Content::theme_weather`]).
    pub themes: BTreeMap<String, theme::Theme>,
    /// Each theme's weather multipliers by event id, resolved to [`Fx`]. In the hash.
    pub theme_weather: BTreeMap<String, BTreeMap<String, Fx>>,
    /// Vehicle kinds sorted by id (`content/vehicles/`, §9.2); the index is the kind id in
    /// the sim. Added by [`Content::add_vehicles`]; in the hash.
    pub vehicles: Vec<vehicle::ResolvedVehicle>,
    /// Imported map masks by id (`content/maps/`, §6.1), added by [`Content::add_maps`];
    /// in the hash. Read by the `imported` map type.
    pub maps: tt_terrain::MapAssets,
    /// Crafting (ADR 0005): salvage kinds and recipes, added by [`Content::add_crafting`];
    /// in the hash.
    pub craft: craft::CraftTables,
    /// Match modifiers by id (`content/modifiers/`, #532), added by
    /// [`Content::add_modifiers`]. Setup only: a modifier patches the scheme before
    /// [`Content::for_match`], so the patched scheme (in the replay header) is what peers
    /// share, and modifiers are not in the hash.
    pub modifiers: BTreeMap<String, modifier::Modifier>,
    /// Leader cards (`content/leaders/`, #715), added by [`Content::add_leaders`]; in the
    /// hash.
    pub leaders: leader::LeaderTables,
}

/// The scheme a match runs under.
#[derive(Clone, Debug, PartialEq)]
pub struct MatchScheme {
    /// Scheme id.
    pub id: String,
    /// The scheme as given (replays record it to rebuild the match).
    pub def: Scheme,
    /// The lobby override layer, if any.
    pub lobby: Option<OverrideLayer>,
    /// What the sim reads.
    pub rules: SchemeRules,
    /// Hash of the scheme, the lobby layer and the resolved weapon table (§7.4).
    pub hash: u128,
}

impl Content {
    /// The scheme hash (0 without a scheme).
    pub fn scheme_hash(&self) -> u128 {
        self.scheme.as_ref().map_or(0, |s| s.hash)
    }

    /// Derive the content for a match under `scheme`, with an optional lobby override layer.
    /// Overrides resolve in the order base → theme (none yet, #41) → scheme → lobby, are
    /// validated like shipped content and resolved once into a flat table (§7.4).
    pub fn for_match(
        &self,
        scheme: &Scheme,
        lobby: Option<&OverrideLayer>,
    ) -> Result<Content, BuildError> {
        let mut report = scheme::validate_scheme(scheme, &self.defs);
        let ids: alloc::collections::BTreeSet<&str> =
            self.effects.iter().map(|e| e.id.as_str()).collect();
        report.merge(scheme_env_refs(scheme, &ids));
        report.merge(scheme_craft_refs(scheme, &self.craft));
        report.merge(scheme_leader_refs(scheme, &self.leaders));
        if !report.ok {
            return Err(BuildError::Invalid(report));
        }
        let empty = OverrideLayer::new();
        let scheme_label = alloc::format!("{}.weapons", scheme.id);
        let (mut defs, mut r) = scheme::apply_layers(
            &self.defs,
            &[
                ("theme", &empty),
                (&scheme_label, &scheme.weapons),
                ("lobby", lobby.unwrap_or(&empty)),
            ],
        );
        // Weapon mods (#693): a private copy of every moddable weapon per mod a recipe
        // makes, when the match crafts. `~` sorts last, so shipped ids don't move.
        if scheme.crafting.enabled {
            let mods: alloc::collections::BTreeSet<craft::WeaponMod> = self
                .craft
                .recipes
                .iter()
                .filter_map(|rc| match rc.output {
                    craft::RecipeOutput::Mod { kind } => Some(kind),
                    _ => None,
                })
                .collect();
            let copies: Vec<WeaponDef> = defs
                .iter()
                .filter(|w| craft::moddable(w))
                .flat_map(|w| mods.iter().map(move |m| craft::mod_copy(w, *m)))
                .collect();
            defs.extend(copies);
        }
        if r.ok {
            r.merge(validate::validate_weapons(&defs));
        }
        if !r.ok {
            return Err(BuildError::Invalid(r));
        }
        let weapons = WeaponTable::new(resolve_all(&defs)?);
        let rules = scheme.rules().map_err(BuildError::Invalid)?;
        // Vehicle overrides are part of the scheme, which the scheme hash covers.
        let vehicles =
            vehicle::apply_overrides(&self.vehicles, &scheme.vehicles.overrides, &scheme.id)
                .map_err(BuildError::Invalid)?;
        #[derive(Serialize)]
        struct Canonical<'a> {
            format: u32,
            scheme: &'a Scheme,
            lobby: Option<&'a OverrideLayer>,
            weapons: &'a [ResolvedWeapon],
        }
        let hash = fnv128(
            &postcard::to_allocvec(&Canonical {
                format: CONTENT_FORMAT,
                scheme,
                lobby,
                weapons: &weapons.weapons,
            })
            .unwrap_or_else(|_| b"<unencodable scheme>".to_vec()),
        );
        Ok(Content {
            hash: self.hash,
            weapons,
            defs: self.defs.clone(),
            schemes: self.schemes.clone(),
            effects: self.effects.clone(),
            themes: self.themes.clone(),
            theme_weather: self.theme_weather.clone(),
            vehicles,
            maps: self.maps.clone(),
            craft: self.craft.clone(),
            modifiers: self.modifiers.clone(),
            leaders: self.leaders.clone(),
            scheme: Some(MatchScheme {
                id: scheme.id.clone(),
                def: scheme.clone(),
                lobby: lobby.cloned(),
                rules,
                hash,
            }),
        })
    }

    /// [`Content::for_preset`] with match modifiers (#532) applied to the preset first, by
    /// id, in order. Unknown ids are errors.
    pub fn for_preset_with(&self, id: &str, modifiers: &[String]) -> Result<Content, BuildError> {
        if modifiers.is_empty() {
            return self.for_preset(id);
        }
        let s = self.preset(id)?;
        let mut picked = Vec::new();
        for m in modifiers {
            match self.modifiers.get(m) {
                Some(m) => picked.push(m),
                None => {
                    let mut r = Report::default();
                    r.errors.push(validate::Issue {
                        path: m.clone(),
                        message: String::from("unknown match modifier"),
                    });
                    return Err(BuildError::Invalid(r));
                }
            }
        }
        self.for_match(&modifier::apply(s, &picked, &self.defs), None)
    }

    /// The ids `n` modifiers rolled for a match with `seed` (#532; see [`modifier::roll`]).
    pub fn roll_modifiers(&self, seed: u64, n: usize) -> Vec<String> {
        modifier::roll(seed, n, &self.modifiers)
            .into_iter()
            .map(|m| m.id.clone())
            .collect()
    }

    /// Check and add match modifiers (#532). Not hashed.
    pub fn add_modifiers(&mut self, mods: &[modifier::Modifier]) -> Result<Report, BuildError> {
        let mut report = Report::default();
        let events: Vec<&str> = self.effects.iter().map(|e| e.id.as_str()).collect();
        for m in mods {
            report.merge(modifier::validate(m, &self.defs, &events));
            if self.modifiers.contains_key(&m.id) {
                report.errors.push(validate::Issue {
                    path: alloc::format!("{}.id", m.id),
                    message: String::from("duplicate modifier id"),
                });
            }
            self.modifiers.insert(m.id.clone(), m.clone());
        }
        report.ok = report.errors.is_empty();
        if !report.ok {
            return Err(BuildError::Invalid(report));
        }
        Ok(report)
    }

    fn preset(&self, id: &str) -> Result<&Scheme, BuildError> {
        self.schemes.get(id).ok_or_else(|| {
            let mut r = Report::default();
            r.errors.push(validate::Issue {
                path: String::from(id),
                message: String::from("unknown scheme preset"),
            });
            BuildError::Invalid(r)
        })
    }

    /// [`Content::for_match`] with the preset `id`.
    pub fn for_preset(&self, id: &str) -> Result<Content, BuildError> {
        let s = self.schemes.get(id).ok_or_else(|| {
            let mut r = Report::default();
            r.errors.push(validate::Issue {
                path: String::from(id),
                message: String::from("unknown scheme preset"),
            });
            BuildError::Invalid(r)
        })?;
        self.for_match(s, None)
    }
}

fn resolve_all(defs: &[WeaponDef]) -> Result<Vec<ResolvedWeapon>, BuildError> {
    let mut resolved = Vec::with_capacity(defs.len());
    let mut errors = Vec::new();
    for w in defs {
        match w.resolve() {
            Ok(r) => resolved.push(r),
            Err(e) => errors.extend(e),
        }
    }
    if errors.is_empty() {
        Ok(resolved)
    } else {
        Err(BuildError::Resolve(errors))
    }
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
        Content::build_with_schemes(weapons, &[])
    }

    /// [`Content::build`] plus scheme presets, each validated against the weapons.
    pub fn build_with_schemes(
        weapons: &[WeaponDef],
        schemes: &[Scheme],
    ) -> Result<(Content, Report), BuildError> {
        Content::build_all(weapons, schemes, &[])
    }

    /// Index of environmental event `id`.
    pub fn effect_id(&self, id: &str) -> Option<u16> {
        self.effects
            .iter()
            .position(|e| e.id == id)
            .map(|i| i as u16)
    }

    /// Weapons, scheme presets and environmental events. Scheme weights must name loaded
    /// events.
    pub fn build_all(
        weapons: &[WeaponDef],
        schemes: &[Scheme],
        effects: &[env::EnvEventDef],
    ) -> Result<(Content, Report), BuildError> {
        if weapons.len() > u16::MAX as usize {
            let mut r = Report::default();
            r.errors.push(validate::Issue {
                path: String::from("weapons"),
                message: String::from("too many weapons"),
            });
            return Err(BuildError::Invalid(r));
        }
        let mut report = validate::validate_weapons(weapons);
        let mut fx_ids = alloc::collections::BTreeSet::new();
        for e in effects {
            report.merge(env::validate_event(e));
            if !fx_ids.insert(e.id.as_str()) {
                report.errors.push(validate::Issue {
                    path: alloc::format!("{}.id", e.id),
                    message: String::from("duplicate event id"),
                });
            }
        }
        report.merge(env_refs(weapons, effects));
        let mut by_id = BTreeMap::new();
        for sc in schemes {
            report.merge(scheme::validate_scheme(sc, weapons));
            report.merge(scheme_env_refs(sc, &fx_ids));
            if by_id.insert(sc.id.clone(), sc.clone()).is_some() {
                report.errors.push(validate::Issue {
                    path: alloc::format!("{}.id", sc.id),
                    message: String::from("duplicate scheme id"),
                });
            }
        }
        report.ok = report.errors.is_empty();
        if !report.ok {
            return Err(BuildError::Invalid(report));
        }
        let mut defs = weapons.to_vec();
        defs.sort_by(|a, b| a.id.cmp(&b.id));
        let weapons = WeaponTable::new(resolve_all(&defs)?);
        let mut fx_defs = effects.to_vec();
        fx_defs.sort_by(|a, b| a.id.cmp(&b.id));
        let mut resolved_fx = Vec::with_capacity(fx_defs.len());
        let mut errors = Vec::new();
        for e in &fx_defs {
            match e.resolve() {
                Ok(r) => resolved_fx.push(r),
                Err(e) => errors.extend(e),
            }
        }
        if !errors.is_empty() {
            return Err(BuildError::Resolve(errors));
        }
        let hash = hash_tables(&weapons, &by_id, &resolved_fx);
        Ok((
            Content {
                hash,
                weapons,
                defs,
                schemes: by_id,
                effects: resolved_fx,
                scheme: None,
                themes: BTreeMap::new(),
                theme_weather: BTreeMap::new(),
                vehicles: Vec::new(),
                maps: BTreeMap::new(),
                craft: craft::CraftTables::default(),
                modifiers: BTreeMap::new(),
                leaders: leader::LeaderTables::default(),
            },
            report,
        ))
    }
}

impl Content {
    /// Validate, resolve and add vehicle kinds (§9.2), sorted by id. They join
    /// [`Content::hash`] (only when there are any, so content without vehicles keeps its
    /// hash).
    pub fn add_vehicles(&mut self, vehicles: &[vehicle::VehicleDef]) -> Result<Report, BuildError> {
        let mut report = Report::default();
        let mut defs = vehicles.to_vec();
        defs.sort_by(|a, b| a.id.cmp(&b.id));
        for (i, v) in defs.iter().enumerate() {
            report.merge(vehicle::validate_vehicle(v, &self.defs));
            if i > 0 && defs[i - 1].id == v.id {
                report.errors.push(validate::Issue {
                    path: alloc::format!("{}.id", v.id),
                    message: String::from("duplicate vehicle id"),
                });
            }
        }
        // Call-in weapons must name a loaded vehicle.
        for w in &self.defs {
            if let weapon::LaunchKind::VehicleEntry(e) = &w.launch {
                if !defs.iter().any(|v| v.id == e.vehicle) {
                    report.errors.push(validate::Issue {
                        path: alloc::format!("{}.launch.vehicle", w.id),
                        message: alloc::format!("unknown vehicle {:?}", e.vehicle),
                    });
                }
            }
        }
        report.ok = report.errors.is_empty();
        if !report.ok {
            return Err(BuildError::Invalid(report));
        }
        let mut resolved = Vec::with_capacity(defs.len());
        let mut errors = Vec::new();
        for v in &defs {
            match v.resolve() {
                Ok(r) => resolved.push(r),
                Err(e) => errors.extend(e),
            }
        }
        if !errors.is_empty() {
            return Err(BuildError::Resolve(errors));
        }
        // Presets' vehicle overrides must name loaded kinds and fit them.
        for sc in self.schemes.values() {
            if let Err(e) = vehicle::apply_overrides(&resolved, &sc.vehicles.overrides, &sc.id) {
                report.merge(e);
            }
        }
        if !report.ok {
            return Err(BuildError::Invalid(report));
        }
        if !resolved.is_empty() {
            let mut bytes = self.hash.to_le_bytes().to_vec();
            bytes.extend(
                postcard::to_allocvec(&resolved)
                    .unwrap_or_else(|_| b"<unencodable vehicles>".to_vec()),
            );
            self.hash = fnv128(&bytes);
        }
        self.vehicles = resolved;
        Ok(report)
    }

    /// Validate, resolve and add the crafting tables (ADR 0005): salvage kinds and recipes,
    /// each sorted by id. Recipes must name loaded salvage and weapons, and presets'
    /// `crafting` sections loaded recipes and salvage. They join [`Content::hash`] (only
    /// when there are any, so content without crafting keeps its hash).
    pub fn add_crafting(
        &mut self,
        salvage: &[craft::Salvage],
        recipes: &[craft::RecipeDef],
    ) -> Result<Report, BuildError> {
        let mut report = Report::default();
        let mut kinds = salvage.to_vec();
        kinds.sort_by(|a, b| a.id.cmp(&b.id));
        let mut defs = recipes.to_vec();
        defs.sort_by(|a, b| a.id.cmp(&b.id));
        if kinds.len() > u16::MAX as usize || defs.len() > u16::MAX as usize {
            report.errors.push(validate::Issue {
                path: String::from("crafting"),
                message: String::from("too many salvage kinds or recipes"),
            });
        }
        for (i, s) in kinds.iter().enumerate() {
            report.merge(craft::validate_salvage(s));
            if i > 0 && kinds[i - 1].id == s.id {
                report.errors.push(validate::Issue {
                    path: alloc::format!("{}.id", s.id),
                    message: String::from("duplicate salvage id"),
                });
            }
        }
        for (i, r) in defs.iter().enumerate() {
            report.merge(craft::validate_recipe(r, &kinds, &self.defs));
            if i > 0 && defs[i - 1].id == r.id {
                report.errors.push(validate::Issue {
                    path: alloc::format!("{}.id", r.id),
                    message: String::from("duplicate recipe id"),
                });
            }
        }
        let tables = craft::CraftTables {
            recipes: defs
                .iter()
                .map(|r| craft::resolve(r, &kinds, &self.defs))
                .collect(),
            salvage: kinds,
            defs,
        };
        for sc in self.schemes.values() {
            report.merge(scheme_craft_refs(sc, &tables));
        }
        report.ok = report.errors.is_empty();
        if !report.ok {
            return Err(BuildError::Invalid(report));
        }
        if !tables.salvage.is_empty() || !tables.recipes.is_empty() {
            #[derive(Serialize)]
            struct Canonical<'a> {
                salvage: &'a [craft::Salvage],
                recipes: &'a [craft::ResolvedRecipe],
            }
            let mut bytes = self.hash.to_le_bytes().to_vec();
            bytes.extend(
                postcard::to_allocvec(&Canonical {
                    salvage: &tables.salvage,
                    recipes: &tables.recipes,
                })
                .unwrap_or_else(|_| b"<unencodable crafting>".to_vec()),
            );
            self.hash = fnv128(&bytes);
        }
        self.craft = tables;
        Ok(report)
    }

    /// Check and add leader cards (#715), sorted by id, and fold them into the hash (only
    /// when there are any, so content without leaders keeps its hash).
    pub fn add_leaders(&mut self, defs: &[leader::LeaderDef]) -> Result<Report, BuildError> {
        let mut report = Report::default();
        let mut defs = defs.to_vec();
        defs.sort_by(|a, b| a.id.cmp(&b.id));
        for (i, l) in defs.iter().enumerate() {
            report.merge(leader::validate(l, &self.defs));
            if i > 0 && defs[i - 1].id == l.id {
                report.errors.push(validate::Issue {
                    path: alloc::format!("{}.id", l.id),
                    message: String::from("duplicate leader id"),
                });
            }
        }
        let tables = leader::LeaderTables {
            cards: defs
                .iter()
                .map(|l| leader::resolve(l, &self.defs))
                .collect(),
            defs,
        };
        for sc in self.schemes.values() {
            report.merge(scheme_leader_refs(sc, &tables));
        }
        report.ok = report.errors.is_empty();
        if !report.ok {
            return Err(BuildError::Invalid(report));
        }
        if !tables.cards.is_empty() {
            let mut bytes = self.hash.to_le_bytes().to_vec();
            bytes.extend(
                postcard::to_allocvec(&tables.cards)
                    .unwrap_or_else(|_| b"<unencodable leaders>".to_vec()),
            );
            self.hash = fnv128(&bytes);
        }
        self.leaders = tables;
        Ok(report)
    }

    /// Validate and add imported maps (§6.1): each definition with its decoded mask. They
    /// join [`Content::hash`] (only when there are any, so content without maps keeps its
    /// hash).
    pub fn add_maps(&mut self, maps: &[(map::MapDef, map::Rgba)]) -> Result<Report, BuildError> {
        let mut report = Report::default();
        let mut assets = tt_terrain::MapAssets::new();
        for (def, mask) in maps {
            match def.build(mask) {
                Ok(a) => {
                    if assets.insert(a.id.clone(), a).is_some() {
                        report.errors.push(validate::Issue {
                            path: alloc::format!("{}.id", def.id),
                            message: String::from("duplicate map id"),
                        });
                    }
                }
                Err(r) => report.merge(r),
            }
        }
        report.ok = report.errors.is_empty();
        if !report.ok {
            return Err(BuildError::Invalid(report));
        }
        if !assets.is_empty() {
            let mut bytes = self.hash.to_le_bytes().to_vec();
            bytes.extend(
                postcard::to_allocvec(&assets).unwrap_or_else(|_| b"<unencodable maps>".to_vec()),
            );
            self.hash = fnv128(&bytes);
        }
        self.maps = assets;
        Ok(report)
    }

    /// Let a map type name an imported map: if `params.map_type` is a key of
    /// [`Content::maps`], it becomes type `imported` with custom `map` set to it, sized to
    /// the mask so it plays pixel for pixel. Anything else is returned unchanged.
    pub fn resolve_map(&self, mut params: tt_proto::MapParams) -> tt_proto::MapParams {
        if let Some(a) = self.maps.get(&params.map_type.0) {
            params.custom.insert(
                String::from("map"),
                tt_proto::ParamValue::Text(a.id.clone()),
            );
            params.map_type = tt_proto::MapTypeId(String::from("imported"));
            params.size = tt_proto::MapSize::Custom {
                width: a.mask.width(),
                height: a.mask.height(),
            };
        }
        params
    }

    /// Kind id of vehicle `id`.
    pub fn vehicle_id(&self, id: &str) -> Option<u16> {
        self.vehicles
            .binary_search_by(|v| v.id.as_str().cmp(id))
            .ok()
            .map(|i| i as u16)
    }

    /// Validate and add themes (§6.4). Their weather multipliers join [`Content::hash`]
    /// (only when some theme has any, so content without weather keeps its hash); the rest
    /// is presentation and is not hashed.
    pub fn add_themes(&mut self, themes: &[theme::Theme]) -> Result<Report, BuildError> {
        let table = tt_terrain::MaterialTable::standard();
        let materials: Vec<&str> = (0..table.len())
            .filter_map(|i| table.get(tt_proto::MaterialId(i as u8)))
            .map(|m| m.name.as_str())
            .collect();
        let events: Vec<&str> = self.effects.iter().map(|e| e.id.as_str()).collect();
        let mut report = Report::default();
        let mut by_id = BTreeMap::new();
        let mut weather = BTreeMap::new();
        for t in themes {
            report.merge(theme::validate_theme(t, &materials, &events));
            match theme::resolve_weather(t) {
                Ok(w) => {
                    weather.insert(t.id.clone(), w);
                }
                Err(e) => report.errors.push(e),
            }
            if by_id.insert(t.id.clone(), t.clone()).is_some() {
                report.errors.push(validate::Issue {
                    path: alloc::format!("{}.id", t.id),
                    message: String::from("duplicate theme id"),
                });
            }
        }
        report.ok = report.errors.is_empty();
        if !report.ok {
            return Err(BuildError::Invalid(report));
        }
        weather.retain(|_, w: &mut BTreeMap<String, Fx>| !w.is_empty());
        if !weather.is_empty() {
            let mut bytes = self.hash.to_le_bytes().to_vec();
            bytes.extend(
                postcard::to_allocvec(&weather)
                    .unwrap_or_else(|_| b"<unencodable theme weather>".to_vec()),
            );
            self.hash = fnv128(&bytes);
        }
        self.themes = by_id;
        self.theme_weather = weather;
        Ok(report)
    }
}

/// Weapons' `SpawnWeather` must name loaded events, and meteor showers must name weapons
/// that launch a body.
fn env_refs(weapons: &[WeaponDef], effects: &[env::EnvEventDef]) -> Report {
    let mut r = Report::default();
    for w in weapons {
        for (i, e) in w.effects.iter().enumerate() {
            if let weapon::EffectSpec::SpawnWeather(s) = e {
                if !effects.iter().any(|x| x.id == s.event) {
                    r.errors.push(validate::Issue {
                        path: alloc::format!("{}.effects[{i}].event", w.id),
                        message: alloc::format!("unknown environmental event {:?}", s.event),
                    });
                }
            }
        }
    }
    for e in effects {
        if let env::EnvKind::MeteorShower { weapon, .. } = &e.kind {
            let ok = weapons
                .iter()
                .find(|w| &w.id == weapon)
                .is_some_and(|w| w.launch.projectile_spec().is_some());
            if !ok {
                r.errors.push(validate::Issue {
                    path: alloc::format!("{}.kind.weapon", e.id),
                    message: alloc::format!("{weapon:?} is not a weapon that launches a body"),
                });
            }
        }
    }
    r.ok = r.errors.is_empty();
    r
}

/// A scheme's `crafting` section must name loaded recipes and salvage (ADR 0005).
/// Scheme `leaders.pool` ids must be loaded leaders (#715).
fn scheme_leader_refs(scheme: &Scheme, leaders: &leader::LeaderTables) -> Report {
    let mut r = Report::default();
    for id in &scheme.leaders.pool {
        if leaders.index_of(id).is_none() {
            r.errors.push(validate::Issue {
                path: alloc::format!("{}.leaders.pool", scheme.id),
                message: alloc::format!("unknown leader {id:?}"),
            });
        }
    }
    r.ok = r.errors.is_empty();
    r
}

fn scheme_craft_refs(scheme: &Scheme, craft: &craft::CraftTables) -> Report {
    let mut r = Report::default();
    for id in &scheme.crafting.recipes {
        if craft.recipe_id(id).is_none() {
            r.errors.push(validate::Issue {
                path: alloc::format!("{}.crafting.recipes", scheme.id),
                message: alloc::format!("unknown recipe {id:?}"),
            });
        }
    }
    for id in scheme.crafting.starting_salvage.keys() {
        if craft.salvage_id(id).is_none() {
            r.errors.push(validate::Issue {
                path: alloc::format!("{}.crafting.startingSalvage", scheme.id),
                message: alloc::format!("unknown salvage {id:?}"),
            });
        }
    }
    r.ok = r.errors.is_empty();
    r
}

/// Scheme `environment.weights` keys must be loaded events.
fn scheme_env_refs(s: &Scheme, ids: &alloc::collections::BTreeSet<&str>) -> Report {
    let mut r = Report::default();
    for k in s.environment.weights.keys() {
        if !ids.contains(k.as_str()) {
            r.errors.push(validate::Issue {
                path: alloc::format!("{}.environment.weights.{k}", s.id),
                message: alloc::format!("unknown environmental event {k:?}"),
            });
        }
    }
    r.ok = r.errors.is_empty();
    r
}

const FNV128_OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
const FNV128_PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

fn fnv128(bytes: &[u8]) -> u128 {
    bytes.iter().fold(FNV128_OFFSET, |h, &b| {
        (h ^ b as u128).wrapping_mul(FNV128_PRIME)
    })
}

/// FNV-1a-128 over the canonical (postcard) encoding of the resolved weapon table and the
/// scheme presets. Hashing the *resolved* form means formatting, comments and field order in
/// files do not matter, but every value the sim can see does. Without presets the encoding
/// is the weapons-only one, so weapon-only content keeps its hash.
fn hash_tables(
    weapons: &WeaponTable,
    schemes: &BTreeMap<String, Scheme>,
    effects: &[env::ResolvedEnvEvent],
) -> u128 {
    #[derive(Serialize)]
    struct Canonical<'a> {
        format: u32,
        weapons: &'a [ResolvedWeapon],
    }
    let mut bytes = postcard::to_allocvec(&Canonical {
        format: CONTENT_FORMAT,
        weapons: &weapons.weapons,
    })
    // Resolved tables use only postcard-supported serde features (see tt-proto's tagging
    // rule); failure is a programming error, made loud by hashing a marker instead.
    .unwrap_or_else(|_| b"<unencodable content>".to_vec());
    if !schemes.is_empty() {
        bytes.extend(
            postcard::to_allocvec(schemes).unwrap_or_else(|_| b"<unencodable schemes>".to_vec()),
        );
    }
    if !effects.is_empty() {
        bytes.extend(
            postcard::to_allocvec(effects).unwrap_or_else(|_| b"<unencodable effects>".to_vec()),
        );
    }
    fnv128(&bytes)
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
                underwater: false,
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
            _ => unreachable!(),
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
