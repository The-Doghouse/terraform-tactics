//! Map generators, one module per map type (CLAUDE.md §6).
//!
//! # Usage
//! ```
//! use tt_mapgen::{generate_map, Registry, Requirements};
//! # use tt_proto::{MapParams, MapSize, MapTypeId, ThemeId};
//! # use tt_terrain::MaterialTable;
//! # use tt_fixed::Fx;
//! let params = MapParams {
//!     map_type: MapTypeId("classic_hills".into()),
//!     theme: ThemeId("grassland".into()),
//!     size: MapSize::Small,
//!     seed: 42,
//!     water_level: Fx::from_ratio(1, 10),
//!     cavern: false,
//!     object_density: Fx::ZERO,
//!     bridges: 0,
//!     custom: Default::default(),
//! };
//! let map = generate_map(
//!     &Registry::standard(),
//!     &params,
//!     &MaterialTable::standard(),
//!     &Requirements::for_match(2, 4),
//! )
//! .unwrap();
//! assert!(map.spawn_points.len() >= 8);
//! ```
//!
//! # Pipeline (§6.2)
//! [`generate_map`] checks the common [`MapParams`] fields, resolves the generator's
//! [`ParamSchema`], then runs up to [`MAX_ATTEMPTS`] attempts. Each attempt gets its own RNG
//! forked from `Pcg64::from_seed(params.seed)`, runs [`MapGenerator::generate`], solves spawn
//! points and validates. If every attempt fails, the same is tried with `classic_hills` and
//! default parameters (§6.3). Everything is a pure function of the inputs.
//!
//! Not yet part of the pipeline (later issues): theme material assignment and object
//! placement (`theme` and `bridges` are accepted but ignored; `object_density` yields
//! [`GeneratedMap::object_points`]), and full
//! reachability validation (#40).
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]
#![warn(missing_docs)]

extern crate alloc;

pub mod canyon;
pub mod cavern;
pub mod classic_hills;
mod error;
pub mod floating_platforms;
pub mod forts;
pub mod ice_shelf;
pub mod imported;
pub mod maze;
pub mod multi_island;
pub mod noise;
mod params;
pub mod reach;
pub mod scenery;
pub mod sculpt;
pub mod setpieces;
pub mod sky_arena;
mod spawn;
pub mod structures;
pub mod tunnels;
pub mod volcano;
pub mod wildlands;

pub use classic_hills::ClassicHills;
pub use error::{MapGenError, Rejection};
pub use params::{ParamDef, ParamKind, ParamSchema, ResolvedParams};
pub use reach::{OpenAir, ReachField, ReachRules};
pub use scenery::{place_scenery, Prop};
pub use spawn::{object_points, solve_spawn_points, SpawnRules, OBJECT_SPAWN_CLEARANCE};

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_proto::{IVec2, MapParams, MapSize, MapTypeId};
use tt_rng::Pcg64;
use tt_terrain::{MapAssets, MaterialTable, Terrain};

/// Attempts per generator before falling back (§6.3).
pub const MAX_ATTEMPTS: u32 = 8;

/// Smallest supported map (one 256×128 strip is the least a 2-worm match needs).
pub const MIN_SIZE: (u32, u32) = (256, 128);

/// RNG domain for per-attempt generators: FNV-1a 64 of `"mapgen_attempt"`, the same scheme
/// as `tt-sim::rng_domains`. Never change: it changes every map.
pub const ATTEMPT_DOMAIN: u64 = fnv1a64("mapgen_attempt");

const fn fnv1a64(name: &str) -> u64 {
    let b = name.as_bytes();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < b.len() {
        h = (h ^ b[i] as u64).wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    h
}

/// Everything a generator reads besides its RNG.
#[derive(Clone, Copy, Debug)]
pub struct GenContext<'a> {
    /// The request (size, water level, cavern flag, …), already validated.
    pub params: &'a MapParams,
    /// `params.custom` resolved against the generator's schema (defaults filled in).
    pub custom: &'a ResolvedParams,
    /// Material table for the new [`Terrain`]. Generators use the ids in
    /// [`tt_terrain::materials`], so a content-supplied table must keep those ids.
    pub materials: &'a MaterialTable,
    /// Imported map masks from content, by id (read by the `imported` type).
    pub maps: &'a MapAssets,
}

/// One map type (§6).
pub trait MapGenerator: Send + Sync {
    /// Stable id, e.g. `"classic_hills"` (the value of [`MapParams::map_type`]).
    fn id(&self) -> &'static str;
    /// Display name.
    fn name(&self) -> &'static str;
    /// Parameters read from [`MapParams::custom`]; drives validation, UI and OpenAPI.
    fn params_schema(&self) -> &'static ParamSchema;
    /// Produce terrain. Must be a pure function of `ctx` and the draws from `rng`, and must
    /// size the terrain to `ctx.params.size.dims()`. Validation happens in the pipeline.
    fn generate(&self, ctx: &GenContext<'_>, rng: &mut Pcg64) -> Terrain;
    /// [`MapGenerator::generate`], plus the structures it built into the terrain, with
    /// their rooms (#530: a fort's keep and towers get back walls and facades like any
    /// structure, §6.5). The pipeline calls this; the default builds none.
    fn generate_built(
        &self,
        ctx: &GenContext<'_>,
        rng: &mut Pcg64,
    ) -> (Terrain, Vec<tt_proto::Structure>) {
        (self.generate(ctx, rng), Vec::new())
    }
    /// Reject a request the schema can't (e.g. a name that refers to nothing) before any
    /// attempt is made. The default accepts everything.
    fn check(&self, _ctx: &GenContext<'_>) -> Result<(), MapGenError> {
        Ok(())
    }
    /// Attempts before giving up. Generators that ignore their RNG return 1.
    fn max_attempts(&self) -> u32 {
        MAX_ATTEMPTS
    }
    /// Whether a failed request falls back to `classic_hills` (§6.3). `false` for maps
    /// chosen on purpose (`imported`), which fail with the validation error instead.
    fn fallback(&self) -> bool {
        true
    }
    /// A lower solid-fraction floor than [`Requirements::solid_fraction`], for map types
    /// that are sparse by design (floating platforms, sky arenas). `None` (the default)
    /// keeps the requirement's floor. The ceiling and every other check still apply.
    fn min_solid_fraction(&self) -> Option<Fx> {
        None
    }
    /// A lower reachability floor than [`Requirements::min_reachable`], for map types whose
    /// areas are separated by design (islands, floating platforms) and need movement tools
    /// to cross. `None` (the default) keeps the requirement's floor.
    fn min_reachable_fraction(&self) -> Option<Fx> {
        None
    }
    /// Whether the theme shapes the land (#469: `wildlands` builds snow crusts, lava lakes,
    /// ruined cities…). Other types make the same terrain under every theme.
    fn reads_theme(&self) -> bool {
        false
    }
    /// How many sides the map is split into for the teams (#530): 0 (the default) deals
    /// spawns across the whole map; `forts` says 2, so each team starts in its own fort
    /// (`World::sides`, `GeneratedMap::sides`).
    fn sides(&self) -> u8 {
        0
    }
}

/// The set of available generators, ordered by id.
pub struct Registry {
    gens: Vec<Box<dyn MapGenerator>>,
}

impl core::fmt::Debug for Registry {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list()
            .entries(self.gens.iter().map(|g| g.id()))
            .finish()
    }
}

impl Registry {
    /// No generators.
    pub fn empty() -> Registry {
        Registry { gens: Vec::new() }
    }

    /// Every shipped generator.
    pub fn standard() -> Registry {
        let mut r = Registry::empty();
        r.register(Box::new(ClassicHills));
        r.register(Box::new(multi_island::MultiIsland));
        r.register(Box::new(cavern::Cavern));
        r.register(Box::new(tunnels::Tunnels));
        r.register(Box::new(floating_platforms::FloatingPlatforms));
        r.register(Box::new(sky_arena::SkyArena));
        r.register(Box::new(canyon::Canyon));
        r.register(Box::new(forts::Forts));
        r.register(Box::new(maze::Maze));
        r.register(Box::new(ice_shelf::IceShelf));
        r.register(Box::new(volcano::Volcano));
        r.register(Box::new(wildlands::Wildlands));
        r.register(Box::new(imported::Imported));
        r
    }

    /// Add `generator`, replacing one with the same id. Returns the replaced generator.
    pub fn register(&mut self, generator: Box<dyn MapGenerator>) -> Option<Box<dyn MapGenerator>> {
        match self.gens.binary_search_by(|g| g.id().cmp(generator.id())) {
            Ok(i) => Some(core::mem::replace(&mut self.gens[i], generator)),
            Err(i) => {
                self.gens.insert(i, generator);
                None
            }
        }
    }

    /// Generator by id.
    pub fn get(&self, id: &str) -> Option<&dyn MapGenerator> {
        self.gens
            .binary_search_by(|g| g.id().cmp(id))
            .ok()
            .map(|i| &*self.gens[i])
    }

    /// All generators, ordered by id.
    pub fn iter(&self) -> impl Iterator<Item = &dyn MapGenerator> {
        self.gens.iter().map(|g| &**g)
    }
}

/// What a generated map must offer to be accepted (§6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Requirements {
    /// Minimum number of spawn points (`teams * worms_per_team`).
    pub min_spawn_points: u32,
    /// Spawn geometry.
    pub spawn: SpawnRules,
    /// Inclusive band for the non-air pixel fraction.
    pub solid_fraction: (Fx, Fx),
    /// Share of spawn points that must lie in one reachable area
    /// (`scheme.min_reachable_pct`, default 70%). When it applies (is non-zero), only the
    /// spawn points in that area are kept, so every worm starts where the others can get.
    pub min_reachable: Fx,
    /// Worm movement envelope for the reachability check.
    pub reach: ReachRules,
}

impl Requirements {
    /// Requirements for a match with `teams × worms_per_team` worms.
    pub fn for_match(teams: u32, worms_per_team: u32) -> Requirements {
        Requirements {
            min_spawn_points: teams.saturating_mul(worms_per_team),
            ..Requirements::default()
        }
    }
}

impl Default for Requirements {
    /// 4 teams × 4 worms, default spawn rules, solid fraction `[0.12, 0.75]`, 70% of
    /// spawn points reachable from each other.
    fn default() -> Self {
        Requirements {
            min_spawn_points: 16,
            spawn: SpawnRules::default(),
            solid_fraction: (Fx::from_ratio(12, 100), Fx::from_ratio(75, 100)),
            min_reachable: Fx::from_ratio(70, 100),
            reach: ReachRules::default(),
        }
    }
}

/// Measurements of a generated map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapStats {
    /// Generator that produced the map (differs from the request after a fallback).
    pub map_type: MapTypeId,
    /// `true` if the requested generator failed and `classic_hills` was used.
    pub fell_back: bool,
    /// Total attempts, including failed ones.
    pub attempts: u32,
    /// Non-air pixels / all pixels.
    pub solid_fraction: Fx,
}

/// A validated map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedMap {
    /// The terrain, water level and borders set.
    pub terrain: Terrain,
    /// Valid spawn positions (worm feet), column-major order; see [`solve_spawn_points`].
    pub spawn_points: Vec<IVec2>,
    /// Where to put map objects (mines, barrels), by `object_density`. Spawn points near
    /// them have already been removed; see [`object_points`].
    pub object_points: Vec<IVec2>,
    /// Where set pieces' barrels stand (#696): the sim puts an oil barrel on each.
    pub barrel_points: Vec<IVec2>,
    /// The set pieces placed (#696), for presentation, tools and tests.
    pub set_pieces: Vec<setpieces::SetPiece>,
    /// Geysers and lava vents (#730), for the sim to erupt.
    pub vents: Vec<setpieces::VentPoint>,
    /// Sides the teams start on (#530, [`MapGenerator::sides`]): 0 for anywhere.
    pub sides: u8,
    /// Bases of the scenery props already stamped into `terrain` (#367); see
    /// [`place_scenery`]. Imported maps get none.
    pub scenery: Vec<IVec2>,
    /// Theme structures stamped into `terrain` (#649) and their rooms; see
    /// [`structures::place_structures`]. Imported maps get none.
    pub structures: Vec<tt_proto::Structure>,
    /// Measurements.
    pub stats: MapStats,
}

/// Non-air pixel fraction (from chunk metadata: no grid walk).
pub fn solid_fraction(t: &Terrain) -> Fx {
    let solid: u64 = t.chunks().iter().map(|c| c.solid_count as u64).sum();
    let total = t.width() as i64 * t.height() as i64;
    Fx::from_ratio(solid as i64, total)
}

fn check_common(p: &MapParams) -> Result<(), MapGenError> {
    let (w, h) = p.size.dims();
    let (max_w, max_h) = MapSize::MAX;
    if w < MIN_SIZE.0 || h < MIN_SIZE.1 || w > max_w || h > max_h {
        return Err(MapGenError::InvalidSize {
            width: w,
            height: h,
        });
    }
    let unit = |key: &str, v: Fx| {
        if v < Fx::ZERO || v > Fx::ONE {
            Err(MapGenError::InvalidParam {
                key: key.to_string(),
                reason: "must be in [0, 1]",
            })
        } else {
            Ok(())
        }
    };
    unit("waterLevel", p.water_level)?;
    unit("objectDensity", p.object_density)
}

/// Most grain steps a map gets to settle in (#521): far more than any shipped map needs.
pub const SETTLE_STEPS: u32 = 6000;

/// A passing attempt: the terrain, its spawn points, its solid fraction and the structures
/// the generator built.
type Attempt = (Terrain, Vec<IVec2>, Fx, Vec<tt_proto::Structure>);

/// Run one generator for up to [`MapGenerator::max_attempts`] attempts.
fn attempts(
    gen: &dyn MapGenerator,
    ctx: &GenContext<'_>,
    req: &Requirements,
    made: &mut u32,
) -> Result<Attempt, Rejection> {
    let params = ctx.params;
    let mut base = Pcg64::from_seed(params.seed);
    let mut last = Rejection::SolidFraction(Fx::ZERO);
    for _ in 0..gen.max_attempts().max(1) {
        *made += 1;
        let mut rng = base.fork(ATTEMPT_DOMAIN);
        let (mut terrain, built) = gen.generate_built(ctx, &mut rng);
        // Sand and snow pour to rest before anything is judged (#521), so maps start still.
        terrain.settle_grains(SETTLE_STEPS);
        debug_assert_eq!((terrain.width(), terrain.height()), params.size.dims());
        let frac = solid_fraction(&terrain);
        let floor = gen
            .min_solid_fraction()
            .map_or(req.solid_fraction.0, |f| f.min(req.solid_fraction.0));
        if frac < floor || frac > req.solid_fraction.1 {
            last = Rejection::SolidFraction(frac);
            continue;
        }
        let mut spawns = solve_spawn_points(&terrain, &req.spawn);
        let need_reach = gen
            .min_reachable_fraction()
            .map_or(req.min_reachable, |f| f.min(req.min_reachable));
        if need_reach > Fx::ZERO && !spawns.is_empty() {
            let field = ReachField::new(&terrain, &req.reach);
            let (main, share) = field
                .main_component(&spawns)
                .unwrap_or((u32::MAX, Fx::ZERO));
            if share < need_reach {
                last = Rejection::Unreachable(share);
                continue;
            }
            spawns.retain(|&p| field.component_at(p) == Some(main));
        } else if !spawns.is_empty() {
            // Areas apart by design (#743): every spawn a flying mole can reach from the
            // sky is kept, wherever it is; sealed pockets are not.
            let air = reach::OpenAir::new(&terrain);
            spawns.retain(|&p| air.reaches(p));
        }
        if (spawns.len() as u64) < req.min_spawn_points as u64 {
            last = Rejection::TooFewSpawnPoints {
                found: spawns.len() as u32,
                required: req.min_spawn_points,
            };
            continue;
        }
        return Ok((terrain, spawns, frac, built));
    }
    Err(last)
}

/// Generate and validate a map (§6.2–6.3). See the [crate docs](crate) for the pipeline.
/// No imported maps are available; see [`generate_map_with`].
pub fn generate_map(
    registry: &Registry,
    params: &MapParams,
    materials: &MaterialTable,
    req: &Requirements,
) -> Result<GeneratedMap, MapGenError> {
    generate_map_with(registry, params, materials, &MapAssets::new(), req)
}

/// [`generate_map`] with content's imported map masks (`Content::maps`), which the
/// `imported` type reads.
pub fn generate_map_with(
    registry: &Registry,
    params: &MapParams,
    materials: &MaterialTable,
    maps: &MapAssets,
    req: &Requirements,
) -> Result<GeneratedMap, MapGenError> {
    check_common(params)?;
    let gen = registry
        .get(&params.map_type.0)
        .ok_or_else(|| MapGenError::UnknownMapType(params.map_type.0.clone()))?;
    let custom = gen.params_schema().resolve(&params.custom)?;
    let ctx = GenContext {
        params,
        custom: &custom,
        materials,
        maps,
    };
    gen.check(&ctx)?;
    let mut made = 0;
    let min_spawns = req.min_spawn_points as usize;
    let done = |(mut terrain, mut spawn_points, solid_fraction, built): Attempt,
                id: &str,
                made,
                fell_back| {
        // Structures first (#649), so objects and props keep clear of them. A forts map
        // (#530) is its own structure.
        // Rooms the generator built (#530) keep mines and barrels out, so the moles who
        // start in them keep their spawns.
        let keep_out: Vec<tt_proto::Room> =
            built.iter().flat_map(|s| s.rooms.iter().copied()).collect();
        let structures = if !built.is_empty() {
            built
        } else if id == imported::ID || id == forts::ID || params.object_density <= Fx::ZERO {
            Vec::new()
        } else {
            let want = (terrain.width() as usize / 1400).clamp(1, 4);
            structures::place_structures(
                &mut terrain,
                &params.theme.0,
                want,
                params.seed,
                &mut spawn_points,
                min_spawns,
            )
        };
        // Set pieces (#696) next, on open ground the structures left. A forts map (#530)
        // is the set piece.
        let set_pieces =
            if id == imported::ID || id == forts::ID || params.object_density <= Fx::ZERO {
                setpieces::SetPieces::default()
            } else {
                let want = (terrain.width() as usize / 1400).clamp(1, 3);
                setpieces::place_set_pieces(
                    &mut terrain,
                    &params.theme.0,
                    params.seed,
                    &mut spawn_points,
                    min_spawns,
                    want,
                )
            };
        let mut object_points = object_points(
            &terrain,
            &mut spawn_points,
            params.object_density,
            params.seed,
            min_spawns,
            &keep_out,
        );
        // Not on top of a dump's barrels.
        object_points.retain(|p| {
            set_pieces
                .barrels
                .iter()
                .all(|b| (b.x - p.x).abs() > 16 || (b.y - p.y).abs() > 16)
        });
        // Imported maps are exactly what their author drew.
        let scenery = if id == imported::ID {
            Vec::new()
        } else {
            place_scenery(
                &mut terrain,
                &params.theme.0,
                params.object_density,
                params.seed,
                &mut spawn_points,
                &object_points,
                min_spawns,
            )
        };
        // Rooms add spawns, dams flood ground and props can plug a gap: where areas are apart by design (#743),
        // keep only spawns a flying mole can reach from the sky (none sealed by a room's
        // walls, a reservoir or the sea).
        let spread = registry
            .get(id)
            .and_then(|g| g.min_reachable_fraction())
            .is_some_and(|f| f == Fx::ZERO);
        if spread {
            let air = reach::OpenAir::new(&terrain);
            let open: Vec<IVec2> = spawn_points
                .iter()
                .copied()
                .filter(|&p| air.reaches(p))
                .collect();
            if open.len() >= min_spawns.min(spawn_points.len()) {
                spawn_points = open;
            }
        }
        GeneratedMap {
            object_points,
            barrel_points: set_pieces.barrels,
            vents: set_pieces.vents,
            // The generator that made it (a fallback map has no sides).
            sides: registry.get(id).map_or(0, |g| g.sides()),
            set_pieces: set_pieces.pieces,
            scenery,
            structures,
            terrain,
            spawn_points,
            stats: MapStats {
                map_type: MapTypeId(String::from(id)),
                fell_back,
                attempts: made,
                solid_fraction,
            },
        }
    };
    let mut last = match attempts(gen, &ctx, req, &mut made) {
        Ok(m) => return Ok(done(m, gen.id(), made, false)),
        Err(r) => r,
    };
    if gen.id() != classic_hills::ID && gen.fallback() {
        if let Some(fallback) = registry.get(classic_hills::ID) {
            let fb_params = MapParams {
                map_type: MapTypeId(String::from(classic_hills::ID)),
                custom: BTreeMap::new(),
                ..params.clone()
            };
            let fb_custom = fallback.params_schema().resolve(&fb_params.custom)?;
            let fb_ctx = GenContext {
                params: &fb_params,
                custom: &fb_custom,
                materials,
                maps,
            };
            match attempts(fallback, &fb_ctx, req, &mut made) {
                Ok(m) => return Ok(done(m, fallback.id(), made, true)),
                Err(r) => last = r,
            }
        }
    }
    Err(MapGenError::Unplayable {
        attempts: made,
        last,
    })
}
