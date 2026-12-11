//! [`World`]: the complete simulation state, and [`World::step`].

use crate::arena::Arena;
use crate::checksum::Fnv128;
use crate::entities::{Projectile, Team, Worm};
use crate::turn::{TurnPhase, TurnRules, TurnState};
use crate::wind::{Wind, WindRules};
use crate::worm::{Intent, MovementParams};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_content::Content;
use tt_fixed::Fx;
use tt_mapgen::{generate_map_with, GeneratedMap, MapGenError, Registry, Requirements};
use tt_proto::{
    Buttons, Command, IVec2, MapParams, PlayerId, ProjectileId, SimEvent, TeamId, TickInput,
    WormId, SIM_VERSION,
};
use tt_rng::Pcg64;
use tt_terrain::{AffectedRegion, DebrisConfig, MaterialTable, Terrain};

/// Largest radius a debug carve may request (keeps a hostile peer from stalling the sim).
pub const MAX_DEBUG_CARVE_RADIUS: u16 = 200;

/// Match-wide rules (state). Built from the content's scheme by [`Rules::for_content`]; with
/// no scheme they are the built-in defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rules {
    /// Honour `Command::DebugCarve` (Phase 1 demo, dev builds). Off in real matches.
    pub debug_input: bool,
    /// Worm movement constants (§4.4).
    pub movement: MovementParams,
    /// Turn timers (§4.3).
    pub turn: TurnRules,
    /// Wind range, drift and strength (§8.1).
    pub wind: WindRules,
    /// Mines and barrels (§9.3).
    pub objects: crate::objects::ObjectRules,
    /// Crate drops (§9.1).
    pub crates: crate::crates::CrateRules,
    /// Vehicle settings (§9.2).
    pub vehicles: crate::vehicles::VehicleRules,
    /// Environmental events (§8.3).
    pub env: crate::environment::EnvRules,
    /// Liquid terrain (§8.2).
    pub liquid: crate::liquid::LiquidRules,
    /// Sudden death (§4.3, §14).
    pub sudden_death: crate::sudden_death::SuddenDeathRules,
    /// `misc.artilleryMode`: worms can't walk or jump, and movement tools are unavailable.
    pub artillery: bool,
    /// `misc.friendlyFire` off: weapons don't hurt the shooter's teammates.
    pub no_friendly_fire: bool,
    /// `misc.deferredDeath` (#519): moles out of health stay in the world until the turn is
    /// over, then blow up ([`crate::reckoning`]).
    pub deferred_death: bool,
    /// The blast a doomed mole goes off with (the `death_blast` weapon), if loaded.
    pub death_blast: Option<tt_proto::WeaponId>,
    /// `misc.wormSelect`: which worm plays each turn.
    pub worm_select: WormSelect,
    /// `match.teamHealthPool`: each team's HP, split evenly across its worms at setup
    /// (replacing `wormHealth`).
    pub team_health_pool: Option<Fx>,
    /// Crafting (ADR 0005).
    pub craft: crate::crafting::CraftRules,
    /// Fire burns soil, sand and snow too (#532, `misc.everythingBurns`).
    pub everything_burns: bool,
    /// Leader cards to deal (#715); empty = no leaders.
    #[serde(default)]
    pub leaders: alloc::vec::Vec<tt_content::leader::ResolvedLeader>,
    /// Warp pipe pairs to place at setup (#717).
    #[serde(default)]
    pub pipes: u8,
    /// Trees to plant at setup (#718).
    #[serde(default)]
    pub trees: u8,
    /// What grows here (#718), from the map's theme.
    #[serde(default)]
    pub flora: crate::flora::Flora,
    /// The weapon draft (#716).
    #[serde(default)]
    pub draft: crate::draft::DraftRules,
}

/// Which worm of a team plays its turn (`misc.wormSelect`, §14).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WormSelect {
    /// The team's worms in turn.
    #[default]
    Sequential,
    /// A random living worm.
    Random,
    /// As `Sequential`, but the player may switch worms (`Command::SelectWorm`) until the
    /// chosen worm has moved or fired.
    Manual,
}

impl Rules {
    /// Rules for `content`: its scheme's (gravity and fall damage are multipliers on the
    /// built-in values), or the defaults without one.
    pub fn for_content(content: &Content) -> Rules {
        let mut r = Rules::default();
        if let Some(s) = &content.scheme {
            let s = &s.rules;
            r.turn.turn_ticks = s.turn_ticks;
            r.turn.retreat_ticks = s.retreat_ticks;
            r.turn.ready_ticks = s.ready_ticks;
            r.turn.interlude_ticks = s.interlude_ticks;
            r.movement.gravity *= s.gravity;
            r.movement.fall_damage_scale *= s.fall_damage_scale;
            r.movement.knockback_scale = s.knockback_scale;
            r.movement.max_step_px = s.max_step_px;
            r.wind.range = s.wind_range;
            r.wind.drift = s.wind_drift;
            r.objects.mine_fuse_ticks = s.mine_fuse_ticks;
            r.objects.dud_chance = s.mine_dud_chance;
            r.objects.trigger_px = s.mine_trigger_px;
            r.crates.rate = s.crate_rate;
            r.crates.health = s.crate_health;
            r.crates.trap_chance = s.crate_trap_chance;
        }
        r.env.events = content.effects.clone();
        if let Some(m) = &content.scheme {
            let e = &m.def.environment;
            r.env.enabled = e.enabled;
            r.env.per_match = e.events_per_match;
            r.env.earliest_turn = e.earliest_turn;
            r.env.ramp = tt_content::fixed::decimal_to_fx(e.ramp).unwrap_or(Fx::ZERO);
            r.env.announce = e.announce_turns_ahead;
            r.env.weights = m
                .rules
                .env_weights
                .iter()
                .filter_map(|(id, w)| Some((content.effect_id(id)?, *w)))
                .collect();
            r.craft = crate::crafting::CraftRules::from_content(content);
            r.leaders = crate::leaders::pool(content, &m.def.leaders);
            r.pipes = m.def.map.pipes.min(3);
            r.trees = m.def.map.trees.min(12);
            let d = &m.def.draft;
            r.draft = crate::draft::DraftRules {
                enabled: d.enabled,
                picks: d.picks,
                pool_size: d.pool_size,
                pick_ticks: (tt_content::fixed::decimal_to_fx(d.pick_seconds)
                    .unwrap_or(Fx::from_int(12))
                    * 60)
                    .round_int()
                    .clamp(1, 60 * 60) as u32,
            };
            r.crates.weights =
                crate::crates::CrateRules::from_content(content, &m.def.crates.exclusions);
            r.crates.trap_blast = content.weapons.id_of("crate_trap");
            r.crates.vehicle_calls = crate::crates::CrateRules::vehicle_calls(content);
            r.crates.vehicle_chance =
                tt_content::fixed::decimal_to_fx(m.def.crates.vehicle_crate_chance)
                    .unwrap_or(Fx::ZERO);
            r.crates.utility_chance =
                tt_content::fixed::decimal_to_fx(m.def.crates.utility_chance).unwrap_or(Fx::ZERO);
            r.crates.fuel_chance =
                tt_content::fixed::decimal_to_fx(m.def.crates.fuel_chance).unwrap_or(Fx::ZERO);
            r.crates.jetpack = crate::crates::CrateRules::jetpack(content);
            r.crates.underdog =
                tt_content::fixed::decimal_to_fx(m.def.crates.underdog).unwrap_or(Fx::ZERO);
            r.crates.caches = m.def.crates.caches;
            r.crates.tiers =
                crate::crates::CrateRules::tiers(content, &r.crates.weights, &m.def.crates.tiers);
            let v = &m.def.vehicles;
            r.vehicles.enabled = v.enabled;
            r.vehicles.persist = v.persist_between_turns;
            r.vehicles.fuel_scale =
                tt_content::fixed::decimal_to_fx(v.fuel_scale).unwrap_or(Fx::ONE);
            r.team_health_pool = m
                .def
                .rules
                .team_health_pool
                .and_then(|p| tt_content::fixed::decimal_to_fx(p).ok());
            let misc = &m.def.misc;
            r.artillery = misc.artillery_mode;
            r.no_friendly_fire = !misc.friendly_fire;
            r.movement.anti_sink = misc.anti_sink;
            r.crates.donor = misc.donor_cards;
            r.everything_burns = misc.everything_burns;
            r.movement.collide = misc.mole_collision;
            r.deferred_death = misc.deferred_death;
            r.death_blast = content.weapons.id_of("death_blast");
            r.worm_select = match misc.mole_select {
                tt_content::scheme::WormSelect::Sequential => WormSelect::Sequential,
                tt_content::scheme::WormSelect::Random => WormSelect::Random,
                tt_content::scheme::WormSelect::Manual => WormSelect::Manual,
            };
            let sd = &m.def.sudden_death;
            use crate::sudden_death::SuddenDeathKind as K;
            use tt_content::scheme::SuddenDeathMode as M;
            r.sudden_death = crate::sudden_death::SuddenDeathRules {
                mode: match sd.mode {
                    M::WaterRise => Some(K::WaterRise),
                    M::HealthTo1 => Some(K::HealthTo1),
                    M::Doomsday => Some(K::Doomsday),
                    M::Storm => Some(K::Storm),
                    M::Collapse => Some(K::Collapse),
                    M::None => None,
                },
                trigger_turn: sd.trigger_turn,
                // Minutes → ticks, through the one decimal → fixed conversion.
                round_ticks: tt_content::fixed::decimal_to_fx(m.def.rules.round_time_limit_min)
                    .map_or(0, |min| {
                        (min * Fx::from_int(60 * TICKS_PER_SECOND as i32))
                            .floor_int()
                            .max(0) as u64
                    }),
                rise: tt_content::fixed::decimal_to_fx(sd.water_rise_px_per_turn)
                    .unwrap_or(Fx::ZERO),
                doomsday: content.effect_id("doomsday"),
                storm: tt_content::fixed::decimal_to_fx(sd.storm_px_per_turn).unwrap_or(Fx::ZERO),
                collapse: tt_content::fixed::decimal_to_fx(sd.collapse_px_per_turn)
                    .unwrap_or(Fx::ZERO),
            };
        }
        r
    }

    /// Scale the environmental-event weights by `theme`'s weather multipliers (§8.3
    /// `themeBias`), when the match scheme asks for it. Events the scheme does not weight
    /// stay impossible; a multiplier of 0 rules one out.
    pub fn apply_theme_bias(&mut self, content: &Content, theme: &str) {
        let on = content
            .scheme
            .as_ref()
            .is_some_and(|s| s.def.environment.theme_bias);
        let Some(bias) = content.theme_weather.get(theme).filter(|_| on) else {
            return;
        };
        for (id, w) in &mut self.env.weights {
            let name = content.effects.get(*id as usize).map(|e| e.id.as_str());
            if let Some(m) = name.and_then(|n| bias.get(n)) {
                *w *= *m;
            }
        }
    }
}

/// Which worm a player is controlling. Set by the turn state machine (#18); `None` between
/// turns. Exactly one worm receives movement intent per tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ActiveWorm {
    /// Controlling player (index into `TickInput::players`).
    pub player: PlayerId,
    /// The worm.
    pub worm: WormId,
}

/// Simulation rate.
pub const TICKS_PER_SECOND: u32 = 60;

/// Duration of one tick, `1/60 s`, in seconds.
pub const TICK: Fx = Fx::from_raw((1i64 << 32) / TICKS_PER_SECOND as i64);

/// How often lockstep peers and replays record [`World::checksum`]: every tick in debug
/// builds, every 30 ticks in release (§3.4). Peers must agree, so the session handshake
/// should exchange the interval rather than assume both builds match.
pub const CHECKSUM_INTERVAL: u64 = if cfg!(debug_assertions) { 1 } else { 30 };

/// Events produced during a tick, drained by render/audio. **Not** part of the checksum.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EventQueue {
    events: Vec<SimEvent>,
}

impl EventQueue {
    /// Queue an event.
    #[inline]
    pub fn push(&mut self, e: SimEvent) {
        self.events.push(e);
    }

    /// Take all queued events, leaving the queue empty (allocation is reused by the caller's
    /// `Vec` swap pattern if desired).
    pub fn drain(&mut self) -> impl Iterator<Item = SimEvent> + '_ {
        self.events.drain(..)
    }

    /// The queued events, without taking them.
    pub fn iter(&self) -> impl Iterator<Item = &SimEvent> + '_ {
        self.events.iter()
    }

    /// Number of queued events.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// `true` if empty.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

/// Health counters. **Not** part of the checksum; tests and soak runs assert they stay zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Diagnostics {
    /// `Fx` saturations observed during stepping (process-global counter, see `tt-fixed`).
    pub saturations: u64,
    /// Inputs whose `tick` did not match the tick being simulated (a netcode bug).
    pub input_tick_mismatches: u64,
}

/// The complete simulation state (§4.2).
///
/// Every serialized field is state: it is part of [`World::checksum`], of desync dumps and
/// of replay snapshots. `events` and `diagnostics` are presentation/health side channels and
/// are skipped.
///
/// Terrain, wind, turn state, crates, vehicles, mines and ropes are added by their own issues
/// (#8, #21, #18, ...). Terrain must contribute a cached per-chunk hash to the checksum rather
/// than serializing its full grid each time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct World {
    /// `SIM_VERSION` this world was created with; replays/peers with another version are
    /// rejected before simulating.
    pub sim_version: u32,
    /// Ticks simulated so far. The next `step` simulates tick `self.tick`.
    pub tick: u64,
    /// Root RNG. Systems derive sub-streams from it (see [`crate::rng_domains`]).
    pub rng: Pcg64,
    /// Wind (§8.1).
    pub wind: Wind,
    /// Teams.
    pub teams: Vec<Team>,
    /// Worms.
    pub worms: Arena<tt_proto::WormId, Worm>,
    /// Projectiles in flight.
    pub projectiles: Arena<ProjectileId, Projectile>,
    /// Mines and oil barrels (§9.3).
    pub objects: Arena<tt_proto::ObjectId, crate::objects::MapObject>,
    /// Crates (§9.1).
    pub crates: Arena<tt_proto::CrateId, crate::crates::CratePickup>,
    /// Vehicles (§9.2), in index order.
    pub vehicles: Arena<tt_proto::VehicleId, crate::vehicles::Vehicle>,
    /// Burning flames (`Burn`).
    pub fires: Arena<tt_proto::FireId, crate::fires::Flame>,
    /// Crafting (ADR 0005): salvage drops and their RNG.
    pub craft: crate::crafting::CraftState,
    /// Environmental events (§8).
    pub env: crate::environment::EnvState,
    /// Moving liquid cells.
    pub liquid: crate::liquid::LiquidState,
    /// Previous tick's input, for press-edge and double-tap detection (§4.4).
    pub prev_input: TickInput,
    /// The worm being controlled, if any.
    pub active: Option<ActiveWorm>,
    /// Turn state machine (§4.3).
    pub turn: TurnState,
    /// The destructible map (§5). Contributes `Terrain::state_hash()` to the checksum.
    pub terrain: Terrain,
    /// The map's structures and their rooms (#649), from mapgen. Static, and only for
    /// presentation (the facades that hide rooms): not part of the checksum, since the
    /// terrain already holds their walls.
    pub structures: Vec<tt_proto::Structure>,
    /// Sides of the map the teams start on (#530, mapgen's `GeneratedMap::sides`): 0 deals
    /// spawns across the whole map; `forts` maps say 2, one fort a team. It only steers
    /// `setup_match`, whose result (where every mole stands) is in the checksum, and it
    /// comes from the map's params like the terrain, so it isn't hashed itself.
    pub sides: u8,
    /// Warp pipes (#717) and what's passing through them.
    pub pipes: crate::pipes::PipeState,
    /// Geysers and lava vents (#730).
    pub vents: crate::vents::VentState,
    /// Living trees (#718).
    pub flora: crate::flora::FloraState,
    /// Gas clouds and gravity wells (#524).
    pub hazards: crate::hazards::HazardState,
    /// Match rules.
    pub rules: Rules,
    /// Sim → presentation events for this tick.
    #[serde(skip)]
    pub events: EventQueue,
    /// Health counters.
    #[serde(skip)]
    pub diagnostics: Diagnostics,
}

impl World {
    /// A new world for a match.
    ///
    /// The content hash is folded into the root RNG seed, so two peers with different content
    /// diverge on the very first random draw instead of subtly later (§4.2).
    pub fn new(match_seed: u64, content: &Content) -> World {
        // A minimal all-air terrain: worlds without a map (unit tests, legacy replays).
        Self::with_terrain(
            match_seed,
            content,
            Terrain::new(128, 128, &MaterialTable::standard()),
        )
    }

    /// A new world on an existing terrain. Rules come from the content's scheme, and both
    /// the content hash and the scheme hash are folded into the seed, so peers that differ in
    /// either diverge from the first tick (§4.2, §7.4).
    pub fn with_terrain(match_seed: u64, content: &Content, terrain: Terrain) -> World {
        let h = content.hash;
        let sh = content.scheme_hash();
        let folded = match_seed
            ^ (h as u64)
            ^ ((h >> 64) as u64).rotate_left(17)
            ^ (sh as u64).rotate_left(29)
            ^ ((sh >> 64) as u64).rotate_left(41);
        let rng = Pcg64::from_seed(folded);
        let craft = crate::crafting::CraftState::new(&rng);
        let mut world = World {
            sim_version: SIM_VERSION,
            tick: 0,
            wind: Wind::new(&rng),
            rng,
            teams: Vec::new(),
            worms: Arena::new(),
            projectiles: Arena::new(),
            objects: Arena::new(),
            crates: Arena::new(),
            vehicles: Arena::new(),
            fires: Arena::new(),
            craft,
            env: crate::environment::EnvState::default(),
            liquid: crate::liquid::LiquidState::default(),
            prev_input: TickInput::default(),
            active: None,
            turn: TurnState::default(),
            terrain,
            structures: Vec::new(),
            sides: 0,
            pipes: Default::default(),
            vents: Default::default(),
            flora: Default::default(),
            hazards: Default::default(),
            rules: Rules::for_content(content),
            events: EventQueue::default(),
            diagnostics: Diagnostics::default(),
        };
        // Any liquid the map starts with may still need to flow (one full scan, once).
        let (w, h) = (world.terrain.width() as i32, world.terrain.height() as i32);
        let region = tt_terrain::AffectedRegion {
            min: IVec2::new(0, 0),
            max: IVec2::new(w, h),
            changed: 1,
        };
        crate::liquid::wake_liquid(&mut world, region);
        world
    }

    /// A new world with a generated, validated map (§6). Returns the spawn points too.
    /// The `imported` type reads `content.maps`.
    pub fn generate(
        match_seed: u64,
        content: &Content,
        map: &MapParams,
        req: &Requirements,
    ) -> Result<(World, Vec<IVec2>), MapGenError> {
        let GeneratedMap {
            terrain,
            spawn_points,
            object_points,
            barrel_points,
            structures,
            vents,
            sides,
            ..
        } = generate_map_with(
            &Registry::standard(),
            map,
            &MaterialTable::standard(),
            &content.maps,
            req,
        )?;
        let mut world = Self::with_terrain(match_seed, content, terrain);
        world.structures = structures;
        world.sides = sides;
        world.rules.apply_theme_bias(content, &map.theme.0);
        world.rules.flora = crate::flora::Flora::for_theme(&map.theme.0);
        world.place_map_objects(content, &object_points);
        world.place_barrels(content, &barrel_points);
        world.vents = crate::vents::VentState::from_points(&vents);
        Ok((world, spawn_points))
    }

    /// Put armed mines and oil barrels on mapgen's object points (§9.3): 7 in 10 are mines,
    /// chosen on the `MINES` stream. Needs the `mine_blast` / `barrel_blast` weapons in
    /// content; without them nothing is placed.
    pub fn place_map_objects(&mut self, content: &Content, points: &[IVec2]) {
        use tt_content::weapon::EntityKind;
        let (Some(mine), Some(barrel)) = (
            content.weapons.id_of("mine_blast"),
            content.weapons.id_of("barrel_blast"),
        ) else {
            return;
        };
        let mut rng = self.rng.fork(crate::rng_domains::MINES);
        let r = crate::objects::RADIUS;
        for p in points {
            let pos = tt_fixed::Vec2Fx::new(
                tt_fixed::Fx::from_int(p.x) + tt_fixed::Fx::HALF,
                tt_fixed::Fx::from_int(p.y + 1) - r,
            );
            let (kind, blast) = if rng.below(10) < 7 {
                (EntityKind::Mine, mine)
            } else {
                (EntityKind::Barrel, barrel)
            };
            self.spawn_object(kind, pos, tt_fixed::Vec2Fx::ZERO, blast, true, None);
        }
    }

    /// Put an oil barrel on each of a set piece's points (#696: an ammo dump). Needs the
    /// `barrel_blast` weapon in content; without it nothing is placed.
    pub fn place_barrels(&mut self, content: &Content, points: &[IVec2]) {
        use tt_content::weapon::EntityKind;
        let Some(barrel) = content.weapons.id_of("barrel_blast") else {
            return;
        };
        let r = crate::objects::RADIUS;
        for p in points {
            let pos = tt_fixed::Vec2Fx::new(
                tt_fixed::Fx::from_int(p.x) + tt_fixed::Fx::HALF,
                tt_fixed::Fx::from_int(p.y + 1) - r,
            );
            let vel = tt_fixed::Vec2Fx::ZERO;
            self.spawn_object(EntityKind::Barrel, pos, vel, barrel, true, None);
        }
    }

    /// Advance exactly one tick (§4.1).
    pub fn step(&mut self, input: &TickInput, content: &Content) {
        let sat_before = tt_fixed::saturation_count();
        if input.tick != self.tick {
            self.diagnostics.input_tick_mismatches += 1;
        }
        // Donor cards (#567): who is still in the world before this tick.
        let donors = self
            .rules
            .crates
            .donor
            .then(|| crate::crates::present_teams(self));

        // --- systems run here, in a fixed order (turn → input → movement → projectiles →
        //     terrain → damage → cleanup). Each issue adds its pass. ---
        let debris_cfg = DebrisConfig::default();
        crate::draft::pre_step(self, input);
        crate::turn::pre_step(self, input);
        // Crafting is instant and not a shot (ADR 0005): the turn's player only.
        if let Some(team) = self.turn.team {
            let player = self.teams[team.0 as usize].player;
            if let Some(Command::Craft { recipe }) = &input.get(player).command {
                crate::crafting::craft(self, content, team, *recipe);
            }
        }

        // Debug commands, in player order.
        if self.rules.debug_input {
            let mut edited = AffectedRegion::default();
            for p in &input.players {
                if let Some(Command::DebugCarve { at, radius }) = &p.command {
                    let radius = (*radius).min(MAX_DEBUG_CARVE_RADIUS);
                    edited = edited.union(self.terrain.carve_circle(*at, radius as u32));
                    self.events.push(SimEvent::TerrainCarved {
                        center: *at,
                        radius,
                    });
                }
            }
            if !edited.is_empty() {
                self.terrain.detach_islands(edited, &debris_cfg);
            }
        }

        // Terrain: falling debris, crushing what it falls on first (#520).
        crate::crush::step(self, &debris_cfg);
        let fell = self.terrain.step_debris(&debris_cfg);
        for i in fell.impacts {
            self.events.push(SimEvent::DebrisLanded {
                pos: tt_fixed::Vec2Fx::new(Fx::from_int(i.at.x), Fx::from_int(i.at.y)),
                pixels: i.pixels,
                speed: i.speed,
                shattered: i.shattered,
            });
        }

        // Worms, in arena index order; only the active worm gets intent.
        // No walking or jumping while charging a shot.
        // No walking or jumping while charging a shot, nor while the turn waits in Ready.
        let charging = matches!(self.turn.phase, TurnPhase::Charge | TurnPhase::Ready { .. });
        let intent = self.active.map(|a| {
            let player = |t: &TickInput| t.get(a.player).buttons;
            let mut i = if charging {
                Intent::default()
            } else {
                Intent::from_buttons(player(input), player(&self.prev_input))
            };
            if self.rules.artillery {
                // Artillery: aim and fire only.
                i.dir = 0;
                i.jump = false;
                i.back_jump = false;
            }
            (a.worm, i)
        });
        // Manual worm select: the choice is fixed once the worm moves.
        if intent
            .as_ref()
            .is_some_and(|(_, i)| i.dir != 0 || i.jump || i.back_jump)
        {
            self.turn.worm_committed = true;
        }
        // Low gravity: the movement tool (active worm, this turn) and the environmental
        // event (everyone).
        let env_g = self.env_gravity();
        let mut base = self.rules.movement.clone();
        base.gravity *= env_g;
        // The turn's own mole: low gravity (a tool) and quick feet (#524).
        let low = (self.turn.low_gravity.is_some() || self.turn.quick).then(|| {
            let mut p = base.clone();
            if let Some(g) = self.turn.low_gravity {
                p.gravity *= g;
            }
            if self.turn.quick {
                p.walk_speed *= 2;
            }
            p
        });
        // A shot fired from a rope (#489): through its flight, and its Settle when the turn
        // goes on afterwards (Retreat or another shot), the shooter keeps hanging, idle.
        let hold = match self.turn.phase {
            TurnPhase::Flight => self.turn.worm,
            TurnPhase::Settle { then, .. }
                if !matches!(then, crate::turn::AfterSettle::EndTurn) =>
            {
                self.turn.worm
            }
            _ => None,
        };
        let idle = Intent::default();
        let before: Vec<(WormId, tt_fixed::Vec2Fx)> =
            self.worms.iter().map(|(id, w)| (id, w.pos)).collect();
        for (id, worm) in self.worms.iter_mut() {
            // Inside a warp pipe (#717): out of the world until it comes out.
            if self.pipes.carrying(id) {
                continue;
            }
            let i = intent
                .as_ref()
                .filter(|(w, _)| *w == id)
                .map(|(_, i)| i)
                .or((hold == Some(id)).then_some(&idle));
            let params = match (&low, self.turn.worm) {
                (Some(p), Some(w)) if w == id => p,
                _ => &base,
            };
            crate::worm::step(worm, id, &self.terrain, i, params, &mut self.events);
        }
        crate::pipes::step_worms(self, &before);
        crate::worm::collide(self, &before);
        crate::worm::rope_knock(self);

        // Vehicles: the active rider drives (not while charging), then riders follow.
        let control = self
            .active
            .filter(|_| !charging)
            .filter(|a| {
                self.worms
                    .get(a.worm)
                    .is_some_and(|w| w.motion.mode == crate::worm::MovementMode::Riding)
            })
            .map(|a| (a.worm, input.get(a.player).buttons));
        crate::vehicles::step_all(self, content, control);

        // Aiming and firing (after movement, so the muzzle follows the worm).
        crate::firing::step(self, input, content);

        // Wind drifts only while a turn is being played.
        let drifting = matches!(
            self.turn.phase,
            TurnPhase::Aim
                | TurnPhase::Charge
                | TurnPhase::Fire
                | TurnPhase::Flight
                | TurnPhase::Settle { .. }
                | TurnPhase::Retreat { .. }
        );
        self.wind.step(&self.rules.wind, drifting);

        // Projectiles.
        // Sandstorms push the wind one way.
        let wind =
            self.wind.accel(&self.rules.wind) + self.env_wind_bias() * self.rules.wind.max_accel;
        // The turn's player steers and sets off their own walking bombs (#490).
        let remote = match (self.turn.phase, self.turn.worm) {
            (TurnPhase::Flight, Some(owner)) => {
                let player = self
                    .worms
                    .get(owner)
                    .and_then(|w| self.teams.get(w.team.0 as usize))
                    .map(|t| t.player);
                player.map_or_else(Default::default, |pl| {
                    let now = input.get(pl).buttons;
                    let was = self.prev_input.get(pl).buttons;
                    crate::projectile::Remote {
                        owner: Some(owner),
                        fire: now.contains(Buttons::FIRE) && !was.contains(Buttons::FIRE),
                        dir: now.contains(Buttons::RIGHT) as i32
                            - now.contains(Buttons::LEFT) as i32,
                    }
                })
            }
            _ => Default::default(),
        };
        let shots: Vec<(ProjectileId, tt_fixed::Vec2Fx)> = if self.pipes.pipes.is_empty() {
            Vec::new()
        } else {
            self.projectiles.iter().map(|(id, p)| (id, p.pos)).collect()
        };
        crate::projectile::step_all(self, content, wind, remote);
        crate::pipes::step_projectiles(self, &shots);

        // Mines and barrels.
        crate::objects::step_all(self, content);

        // Crates: parachutes and pickups.
        crate::crates::step_all(self, content);

        // Salvage: fallen moles' shares, drops and pickups (ADR 0005).
        crate::crafting::step_all(self);

        // Fire.
        crate::fires::step_all(self);

        // Gas clouds drift, gravity wells pull (#524).
        crate::hazards::step(self, content);

        // Environmental events.
        crate::environment::step(self, content);

        // Liquid terrain (1/6 rate, budgeted).
        crate::liquid::step(self);

        // Sand and snow pour (#521, every tick, budgeted).
        crate::liquid::pour_grains(self);

        crate::reckoning::step(self, content);
        if let Some(before) = &donors {
            crate::crates::donor_drop(self, before);
        }
        crate::leaders::note_fallen(self);
        crate::draft::post_step(self);
        crate::turn::post_step(self);
        self.terrain.finish_tick();

        self.prev_input.clone_from(input);
        self.tick += 1;
        let sat_after = tt_fixed::saturation_count();
        self.diagnostics.saturations += sat_after.saturating_sub(sat_before) as u64;
    }

    /// Add a worm for `team` standing at spawn point `feet` (the air pixel above the ground,
    /// as produced by mapgen). It starts airborne and settles within a few ticks.
    pub fn spawn_worm(&mut self, team: TeamId, feet: IVec2, health: tt_fixed::Fx) -> WormId {
        let r = self.rules.movement.radius;
        let pos = tt_fixed::Vec2Fx::new(
            tt_fixed::Fx::from_int(feet.x) + tt_fixed::Fx::HALF,
            tt_fixed::Fx::from_int(feet.y + 1) - r,
        );
        let mut w = Worm::new(team, pos, health);
        w.defer_death = self.rules.deferred_death;
        self.worms.insert(w)
    }

    /// FNV-1a-128 over the canonical encoding of all state (§3.4).
    pub fn checksum(&self) -> u128 {
        /// Borrowed view of every state field. Terrain contributes its cached hash instead of
        /// ~20 MB of pixels. **Add new `World` fields here too** (the `checksum_covers_*`
        /// tests catch omissions for the fields they know about).
        #[derive(Serialize)]
        struct View<'a> {
            sim_version: u32,
            tick: u64,
            rng: &'a Pcg64,
            wind: &'a Wind,
            teams: &'a Vec<Team>,
            worms: &'a Arena<tt_proto::WormId, Worm>,
            projectiles: &'a Arena<ProjectileId, Projectile>,
            objects: &'a Arena<tt_proto::ObjectId, crate::objects::MapObject>,
            crates: &'a Arena<tt_proto::CrateId, crate::crates::CratePickup>,
            vehicles: &'a Arena<tt_proto::VehicleId, crate::vehicles::Vehicle>,
            fires: &'a Arena<tt_proto::FireId, crate::fires::Flame>,
            craft: &'a crate::crafting::CraftState,
            env: &'a crate::environment::EnvState,
            liquid: &'a crate::liquid::LiquidState,
            prev_input: &'a TickInput,
            active: &'a Option<ActiveWorm>,
            turn: &'a TurnState,
            terrain: u128,
            rules: &'a Rules,
            pipes: &'a crate::pipes::PipeState,
            vents: &'a crate::vents::VentState,
            flora: &'a crate::flora::FloraState,
            hazards: &'a crate::hazards::HazardState,
        }
        let World {
            sim_version,
            tick,
            rng,
            wind,
            teams,
            worms,
            projectiles,
            objects,
            crates,
            vehicles,
            fires,
            craft,
            env,
            liquid,
            prev_input,
            active,
            turn,
            terrain,
            rules,
            events: _,
            // Presentation only (#649): the walls are in the terrain.
            structures: _,
            // Derived from the map's params; its effect (where moles start) is hashed.
            sides: _,
            pipes,
            vents,
            flora,
            hazards,
            diagnostics: _,
        } = self; // exhaustive: adding a field without deciding its checksum role won't compile
        let mut h = Fnv128::new();
        h.write_value(&View {
            sim_version: *sim_version,
            tick: *tick,
            rng,
            wind,
            teams,
            worms,
            projectiles,
            objects,
            crates,
            vehicles,
            fires,
            craft,
            env,
            liquid,
            prev_input,
            active,
            turn,
            terrain: terrain.state_hash(),
            rules,
            pipes,
            vents,
            flora,
            hazards,
        });
        h.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities::Worm;
    use tt_fixed::Vec2Fx;
    use tt_proto::{Buttons, PlayerInput, TeamId};
    use tt_terrain::{MaterialTable, Terrain};

    fn content() -> Content {
        Content {
            hash: 0x1234,
            ..Default::default()
        }
    }

    fn populated(seed: u64) -> World {
        let mut w = World::new(seed, &content());
        for t in 0..2u8 {
            w.teams.push(Team::new(t, PlayerId(t)));
            for i in 0..4 {
                w.worms.insert(Worm::new(
                    TeamId(t),
                    Vec2Fx::from_ints(100 + 50 * i, 200),
                    Fx::from_int(100),
                ));
            }
        }
        w
    }

    fn input(tick: u64, k: u64) -> TickInput {
        let mut t = TickInput::empty(tick, 2);
        if k.is_multiple_of(3) {
            t.players[0] = PlayerInput {
                buttons: Buttons::LEFT,
                command: None,
            };
        }
        t
    }

    #[test]
    fn tick_constant() {
        assert!((TICK * TICKS_PER_SECOND as i32 - Fx::ONE).abs().raw() < 64);
    }

    #[test]
    fn same_inputs_same_checksums() {
        let c = content();
        let (mut a, mut b) = (populated(1), populated(1));
        for t in 0..300 {
            a.step(&input(t, t), &c);
            b.step(&input(t, t), &c);
            assert_eq!(a.checksum(), b.checksum(), "diverged at tick {t}");
        }
        assert_eq!(a.diagnostics, Diagnostics::default());
    }

    #[test]
    fn checksum_sensitivity() {
        let base = populated(1).checksum();
        assert_ne!(populated(2).checksum(), base, "seed");
        assert_ne!(
            World::new(
                1,
                &Content {
                    hash: 1,
                    ..Default::default()
                }
            )
            .checksum(),
            World::new(1, &content()).checksum(),
            "content"
        );
        let mut w = populated(1);
        let id = w.worms.ids().nth(3).unwrap();
        w.worms.get_mut(id).unwrap().health -= Fx::EPSILON;
        assert_ne!(w.checksum(), base, "one ulp of health");
        let mut w = populated(1);
        w.rng.next_u64();
        assert_ne!(w.checksum(), base, "rng state");
        let mut w = populated(1);
        w.wind.current += Fx::EPSILON;
        assert_ne!(w.checksum(), base, "wind");
        // Side channels are excluded.
        let mut w = populated(1);
        w.events.push(SimEvent::MatchEnded { winner: None });
        w.diagnostics.saturations = 5;
        assert_eq!(
            w.checksum(),
            base,
            "events/diagnostics must not affect the checksum"
        );
    }

    #[test]
    fn free_list_is_state() {
        // Two worlds with the same live entities but different free lists hand out different
        // ids next, so they must checksum differently.
        let mut a = populated(1);
        let mut b = populated(1);
        let ids: Vec<_> = a.worms.ids().collect();
        a.worms.remove(ids[0]);
        a.worms.remove(ids[1]);
        b.worms.remove(ids[1]);
        b.worms.remove(ids[0]);
        assert_ne!(a.checksum(), b.checksum());
    }

    #[test]
    fn debug_carve_is_gated_and_deterministic() {
        use tt_proto::{Command, IVec2, PlayerInput};
        let mut terrain = Terrain::new(256, 256, &MaterialTable::standard());
        terrain.fill_with(|_, y| {
            if y >= 128 {
                tt_terrain::materials::SOIL
            } else {
                tt_terrain::materials::AIR
            }
        });
        let carve = |tick| {
            let mut t = TickInput::empty(tick, 1);
            t.players[0] = PlayerInput {
                buttons: Default::default(),
                command: Some(Command::DebugCarve {
                    at: IVec2::new(100, 128),
                    radius: 20,
                }),
            };
            t
        };
        let mut off = World::with_terrain(1, &content(), terrain.clone());
        let before = off.checksum();
        off.step(&carve(0), &content());
        assert!(
            off.terrain.is_solid(100, 130),
            "ignored without rules.debug_input"
        );
        let _ = before;
        let run = || {
            let mut w = World::with_terrain(1, &content(), terrain.clone());
            w.rules.debug_input = true;
            w.step(&carve(0), &content());
            w
        };
        let (a, b) = (run(), run());
        assert!(!a.terrain.is_solid(100, 130), "carved");
        assert_eq!(a.checksum(), b.checksum());
        assert_ne!(a.checksum(), off.checksum(), "terrain is in the checksum");
        assert_eq!(a.events.len(), 1);
    }

    #[test]
    fn input_tick_mismatch_is_diagnosed() {
        let mut w = populated(1);
        w.step(&TickInput::empty(5, 2), &content());
        assert_eq!(w.diagnostics.input_tick_mismatches, 1);
    }

    #[test]
    fn snapshot_roundtrip() {
        let mut w = populated(3);
        for t in 0..10 {
            w.step(&input(t, t), &content());
        }
        let bytes = postcard::to_allocvec(&w).unwrap();
        let back: World = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(back.checksum(), w.checksum());
    }

    #[test]
    fn scheme_anti_sink_reaches_the_movement_rules() {
        // #523: misc.antiSink is read, not just validated.
        let base = tt_content::load::workspace_content();
        let mut scheme = base.schemes.get("intermediate").expect("preset").clone();
        assert!(
            !Rules::for_content(&base.for_match(&scheme, None).expect("ok"))
                .movement
                .anti_sink
        );
        scheme.misc.anti_sink = true;
        let c = base.for_match(&scheme, None).expect("ok");
        assert!(Rules::for_content(&c).movement.anti_sink);
    }

    #[test]
    fn golden_checksum() {
        let c = content();
        let mut w = populated(0xC0FFEE);
        for t in 0..120 {
            w.step(&input(t, t), &c);
        }
        assert_eq!(
            w.checksum(),
            GOLDEN,
            "World encoding changed: got {:#034x}",
            w.checksum()
        );
    }

    /// Changes whenever `World`'s state layout or step behaviour changes — that is a sim change
    /// (bump SIM_VERSION, re-bless replays; CLAUDE.md §19).
    const GOLDEN: u128 = 0x058f_3a97_6cf6_3598_6941_fef8_2bea_0a15;
}
