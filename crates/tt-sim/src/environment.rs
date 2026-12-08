//! Environmental events (CLAUDE.md §8.2–8.3): scheduling, telegraphing and effects.
//!
//! **Scheduling** runs in the turn machine's `EnvironmentalTick` phase, between turns, on the
//! `ENVIRONMENT` stream:
//! - The match's event count is rolled once, in `environment.eventsPerMatch`.
//! - While events remain and nothing is pending, each turn change has a 1-in-3 chance to
//!   pick one, weighted by `environment.weights`. It may not *start* before
//!   `environment.earliestTurn`.
//! - A picked event is **telegraphed** `announceTurnsAhead` turns early (`EnvAnnounced`, the
//!   HUD banner), then starts (`EnvStarted`). Surprise global damage is bad game feel (§8.3).
//!
//! **Effects** (each tick, after fires):
//! - **Earthquake**: every 6 ticks, grounded worms are jolted into the air (`Quake` shakes
//!   the camera). Unsupported terrain is re-checked by island detachment, one 128-px chunk row
//!   per tick, so the cost is bounded.
//! - **Rain**: fires go out, and with `raisesWater` the sea rises `intensity` px/s.
//! - **Tide**: the sea swings `amplitude` px around its level on a sine of `period` ticks,
//!   and returns to its level when it ends.
//! - **LowGravity**: worms and projectiles fall at `scale` × gravity.
//! - **WaterRise**: the sea rises `px` over `ticks` (tsunami, nuclear test).
//! - **MeteorShower**: every `intervalTicks`, a body of `weapon` falls from above a random
//!   x (`ENVIRONMENT` stream): doomsday, meteor shower.
//!
//! - **AcidRain**: every `intervalTicks`, worms with open sky above take `damage`, and soil
//!   or snow at the top of [`SURFACE_COLUMNS`] random columns dissolves (2 px).
//! - **Snow**: every `intervalTicks`, a 1-px snow crust settles on [`SURFACE_COLUMNS`] random
//!   columns' surfaces.
//! - **Thaw**: every `intervalTicks`, surface ice on [`SURFACE_COLUMNS`] random columns melts.
//! - **Sandstorm**: `windBias` is added to the wind's strength (projectiles feel it), and
//!   visibility drops. **Fog**: visibility only. Visibility is presentation, read by the
//!   renderer from the snapshot, never by the sim.
//!
//! The `SpawnWeather` weapon effect starts an event at once ([`start_now`]): supers are
//! player actions, so they are not telegraphed.
//!
//! Turn-based events end in the `EnvironmentalTick` after their last turn (`EnvEnded`).

use crate::World;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_content::env::{EnvKind, ResolvedEnvEvent};
use tt_content::Content;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::SimEvent;
use tt_terrain::{materials as mat, AffectedRegion, DebrisConfig, IVec2, CHUNK};

/// Random columns per surface pass (acid, snow, thaw): bounded cost per interval.
pub const SURFACE_COLUMNS: u32 = 16;

/// Scheduler settings (state; from the scheme's `environment` section and the content).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EnvRules {
    /// Events happen at all.
    pub enabled: bool,
    /// Events per match, `(min, max)`.
    pub per_match: (u32, u32),
    /// First turn an event may start.
    pub earliest_turn: u32,
    /// Turns of warning.
    pub announce: u32,
    /// `(event index, weight)` for every weighted event.
    pub weights: Vec<(u16, Fx)>,
    /// The event definitions (content `effects`, id order).
    pub events: Vec<ResolvedEnvEvent>,
    /// The chance of an event rises this much per turn past `earliest_turn` (#695).
    pub ramp: Fx,
}

/// A telegraphed event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Pending {
    /// Event index.
    pub event: u16,
    /// Turn number it starts on.
    pub at_turn: u32,
}

/// A running event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Active {
    /// Event index.
    pub event: u16,
    /// Tick it started.
    pub started: u64,
    /// Ticks left (tick-based events).
    pub ticks_left: Option<u32>,
    /// Last turn it covers (turn-based events).
    pub until_turn: Option<u32>,
    /// The tide's current offset on the sea level, px (negative = higher). Applied as a
    /// change, so rises from other sources (tsunami, rain, sudden death) persist (#173).
    pub tide_offset: Fx,
}

/// Environment state (part of the checksum).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EnvState {
    /// Events still to come this match (`None` until rolled).
    pub remaining: Option<u32>,
    /// The telegraphed event.
    pub pending: Option<Pending>,
    /// Running events.
    pub active: Vec<Active>,
    /// Next chunk row an earthquake re-checks.
    pub quake_row: u32,
    /// Eruption vents (lava pours just above each), px.
    pub vents: Vec<IVec2>,
}

impl World {
    /// Wind strength added by running sandstorms.
    pub fn env_wind_bias(&self) -> Fx {
        self.env.active.iter().fold(Fx::ZERO, |b, a| {
            match self.rules.env.events.get(a.event as usize).map(|e| &e.kind) {
                Some(EnvKind::Sandstorm { wind_bias, .. }) => b + *wind_bias,
                _ => b,
            }
        })
    }

    /// Visibility `0..=1` from running fog and sandstorms (presentation reads this).
    pub fn env_visibility(&self) -> Fx {
        self.env.active.iter().fold(Fx::ONE, |v, a| {
            match self.rules.env.events.get(a.event as usize).map(|e| &e.kind) {
                Some(EnvKind::Sandstorm { visibility, .. } | EnvKind::Fog { visibility, .. }) => {
                    v.min(*visibility)
                }
                _ => v,
            }
        })
    }

    /// Gravity multiplier from running `LowGravity` events.
    pub fn env_gravity(&self) -> Fx {
        self.env.active.iter().fold(Fx::ONE, |g, a| {
            match self.rules.env.events.get(a.event as usize).map(|e| &e.kind) {
                Some(EnvKind::LowGravity { scale, .. }) => g * *scale,
                _ => g,
            }
        })
    }
}

fn start(world: &mut World, event: u16, next_turn: u32) {
    let Some(def) = world.rules.env.events.get(event as usize) else {
        return;
    };
    let (ticks_left, until_turn) = match def.kind {
        EnvKind::Earthquake { duration_ticks, .. } => (Some(duration_ticks), None),
        EnvKind::WaterRise { ticks, .. } => (Some(ticks), None),
        EnvKind::Rain { turns, .. }
        | EnvKind::Tide { turns, .. }
        | EnvKind::MeteorShower { turns, .. }
        | EnvKind::AcidRain { turns, .. }
        | EnvKind::Snow { turns, .. }
        | EnvKind::Thaw { turns, .. }
        | EnvKind::Sandstorm { turns, .. }
        | EnvKind::Fog { turns, .. }
        | EnvKind::Eruption { turns, .. }
        | EnvKind::LowGravity { turns, .. } => (None, Some(next_turn + turns.max(1) - 1)),
    };
    if let EnvKind::Eruption { vents, .. } = def.kind {
        let mut rng = world.rng.fork(crate::rng_domains::ENVIRONMENT);
        let w = world.terrain.width().max(1) as u64;
        let mut found = Vec::new();
        for _ in 0..vents * 4 {
            if found.len() >= vents as usize {
                break;
            }
            let x = rng.below(w) as i32;
            if let Some(top) = top_solid(&world.terrain, x) {
                if Fx::from_int(top) < world.terrain.water_level {
                    found.push(IVec2::new(x, top));
                }
            }
        }
        world.env.vents = found;
    }
    world.env.active.push(Active {
        event,
        started: world.tick,
        ticks_left,
        until_turn,
        tide_offset: Fx::ZERO,
    });
    world.events.push(SimEvent::EnvStarted { event });
}

/// Start event `event` now, during the current turn (the `SpawnWeather` effect).
pub fn start_now(world: &mut World, event: u16) {
    let current = world.turn.turn_number.max(1);
    start(world, event, current);
}

fn end(world: &mut World, a: &Active) {
    if let Some(EnvKind::Eruption { .. }) = world
        .rules
        .env
        .events
        .get(a.event as usize)
        .map(|e| &e.kind)
    {
        world.env.vents.clear();
    }
    if let Some(EnvKind::Tide { .. }) = world
        .rules
        .env
        .events
        .get(a.event as usize)
        .map(|e| &e.kind)
    {
        // Take the tide's swing back out; whatever else moved the sea stays.
        world.terrain.water_level = (world.terrain.water_level - a.tide_offset).max(Fx::ZERO);
    }
    world.events.push(SimEvent::EnvEnded { event: a.event });
}

/// The `EnvironmentalTick` phase: expire, start and schedule events.
pub(crate) fn tick_phase(world: &mut World) {
    let played = world.turn.turn_number;
    let next = played + 1;
    // Expire turn-based events whose last turn has been played.
    let (done, keep): (Vec<Active>, Vec<Active>) = world
        .env
        .active
        .iter()
        .partition(|a| a.until_turn.is_some_and(|u| u <= played));
    world.env.active = keep;
    for a in &done {
        end(world, a);
    }
    let r = &world.rules.env;
    if !r.enabled || r.weights.is_empty() {
        return;
    }
    let mut rng = world.rng.fork(crate::rng_domains::ENVIRONMENT);
    if world.env.remaining.is_none() {
        let (lo, hi) = r.per_match;
        world.env.remaining = Some(lo + rng.below((hi.max(lo) - lo + 1) as u64) as u32);
    }
    if let Some(p) = world.env.pending {
        if p.at_turn <= next {
            world.env.pending = None;
            start(world, p.event, next);
        }
        return;
    }
    let announce = r.announce;
    let starts = next + announce;
    if world.env.remaining.unwrap_or(0) == 0 || starts < r.earliest_turn {
        return;
    }
    // 1 in 3 a turn, rising by `ramp` a turn once events may start (#695). Without a ramp
    // the draw is the one it always was.
    let skip = if r.ramp > Fx::ZERO {
        let past = Fx::from_int((starts - r.earliest_turn).min(10_000) as i32);
        let chance = (Fx::ONE / Fx::from_int(3) + r.ramp * past).min(Fx::ONE);
        rng.unit() >= chance
    } else {
        rng.below(3) != 0
    };
    if skip {
        return;
    }
    let total = r.weights.iter().fold(Fx::ZERO, |a, (_, w)| a + *w);
    if total <= Fx::ZERO {
        return;
    }
    let mut pick = rng.unit() * total;
    let mut event = r.weights[r.weights.len() - 1].0;
    for (id, w) in &r.weights {
        if pick < *w {
            event = *id;
            break;
        }
        pick -= *w;
    }
    world.env.remaining = world.env.remaining.map(|n| n - 1);
    world.events.push(SimEvent::EnvAnnounced {
        event,
        turns: announce,
    });
    if announce == 0 {
        start(world, event, next);
    } else {
        world.env.pending = Some(Pending {
            event,
            at_turn: starts,
        });
    }
}

/// Per-tick effects of running events.
pub(crate) fn step(world: &mut World, content: &Content) {
    if world.env.active.is_empty() {
        return;
    }
    let actives = world.env.active.clone();
    let mut keep = Vec::with_capacity(actives.len());
    for mut a in actives {
        let Some(kind) = world
            .rules
            .env
            .events
            .get(a.event as usize)
            .map(|e| e.kind.clone())
        else {
            continue;
        };
        match kind {
            EnvKind::Earthquake { magnitude, .. } => quake(world, magnitude),
            EnvKind::Rain {
                intensity,
                raises_water,
                ..
            } => {
                world.fires = crate::arena::Arena::new();
                if raises_water {
                    let rise = intensity / crate::TICKS_PER_SECOND as i32;
                    world.terrain.water_level = (world.terrain.water_level - rise).max(Fx::ZERO);
                }
            }
            EnvKind::Tide {
                amplitude_px,
                period_ticks,
                ..
            } => {
                let t = (world.tick - a.started) % period_ticks.max(1) as u64;
                let angle = Fx::TAU * Fx::from_ratio(t as i64, period_ticks.max(1) as i64);
                let offset = -(amplitude_px * angle.sin());
                world.terrain.water_level += offset - a.tide_offset;
                a.tide_offset = offset;
            }
            EnvKind::LowGravity { .. } => {} // read through `World::env_gravity`
            EnvKind::Eruption { rate, .. } => {
                if world.tick.is_multiple_of(crate::liquid::CA_INTERVAL) {
                    // Stack lava over each vent (3 px wide): the column's weight drives flow.
                    for v in world.env.vents.clone() {
                        for k in 0..rate as i32 {
                            let x = v.x + k % 3 - 1;
                            let y = (1..=24)
                                .map(|d| v.y - d)
                                .find(|&y| world.terrain.material_at(x, y) == mat::AIR);
                            if let Some(y) = y {
                                crate::liquid::pour(world, x, y, mat::LAVA);
                            }
                        }
                    }
                }
            }
            // Read through `World::env_wind_bias` / `env_visibility`.
            EnvKind::Sandstorm { .. } | EnvKind::Fog { .. } => {}
            EnvKind::AcidRain {
                damage,
                interval_ticks,
                ..
            } => {
                if due(world, &a, interval_ticks) {
                    acid(world, damage);
                }
            }
            EnvKind::Snow { interval_ticks, .. } => {
                if due(world, &a, interval_ticks) {
                    surface_pass(world, |t, x, top| {
                        if top > 0 {
                            t.set(x, top - 1, mat::SNOW);
                            // Snow settling on a steep slope slides off it (#521).
                            t.wake_grains_at(x, top - 1);
                        }
                    });
                }
            }
            EnvKind::Thaw { interval_ticks, .. } => {
                if due(world, &a, interval_ticks) {
                    surface_pass(world, |t, x, top| {
                        if t.material_at(x, top) == mat::ICE {
                            t.set(x, top, mat::AIR);
                            t.wake_grains_at(x, top);
                        }
                    });
                }
            }
            EnvKind::WaterRise { px, ticks } => {
                let rise = px / ticks.max(1) as i32;
                world.terrain.water_level = (world.terrain.water_level - rise).max(Fx::ZERO);
            }
            EnvKind::MeteorShower {
                weapon,
                interval_ticks,
                ..
            } => {
                let every = interval_ticks.max(1) as u64;
                if (world.tick - a.started).is_multiple_of(every) {
                    if let Some(wid) = content.weapons.id_of(&weapon) {
                        let mut rng = world.rng.fork(crate::rng_domains::ENVIRONMENT);
                        let w = world.terrain.width().max(1) as u64;
                        let x = Fx::from_int(rng.below(w) as i32) + Fx::HALF;
                        let drift = rng.triangular(Fx::ONE);
                        let id = world.spawn_projectile(
                            content,
                            wid,
                            Vec2Fx::new(x, -Fx::from_int(32)),
                            Vec2Fx::new(drift, Fx::from_int(3)),
                            None,
                            None,
                        );
                        if let Some(p) = world.projectiles.get_mut(id) {
                            p.weather = true;
                        }
                    }
                }
            }
        }
        match a.ticks_left {
            Some(1) | Some(0) => end(world, &a),
            Some(n) => {
                a.ticks_left = Some(n - 1);
                keep.push(a);
            }
            None => keep.push(a),
        }
    }
    world.env.active = keep;
}

fn due(world: &World, a: &Active, every: u32) -> bool {
    (world.tick - a.started).is_multiple_of(every.max(1) as u64)
}

/// The topmost solid pixel of column `x`, if any.
fn top_solid(t: &tt_terrain::Terrain, x: i32) -> Option<i32> {
    (0..t.height() as i32).find(|&y| t.is_solid(x, y))
}

/// Run `f(terrain, x, top)` on [`SURFACE_COLUMNS`] random columns' topmost solid pixels.
fn surface_pass(world: &mut World, mut f: impl FnMut(&mut tt_terrain::Terrain, i32, i32)) {
    let mut rng = world.rng.fork(crate::rng_domains::ENVIRONMENT);
    let w = world.terrain.width().max(1) as u64;
    for _ in 0..SURFACE_COLUMNS {
        let x = rng.below(w) as i32;
        if let Some(top) = top_solid(&world.terrain, x) {
            f(&mut world.terrain, x, top);
        }
    }
}

/// Acid: hurt every worm open to the sky, and dissolve soft surface pixels.
fn acid(world: &mut World, damage: Fx) {
    let r = world.rules.movement.radius;
    let ids: Vec<tt_proto::WormId> = world.worms.iter().map(|(id, _)| id).collect();
    for id in ids {
        let Some(w) = world.worms.get(id) else {
            continue;
        };
        let head = w.pos - Vec2Fx::new(Fx::ZERO, r + Fx::ONE);
        let open = w.is_alive()
            && world
                .terrain
                .first_solid_along_fx(head, Vec2Fx::new(head.x, -Fx::ONE))
                .is_none();
        if open {
            if let Some(w) = world.worms.get_mut(id) {
                crate::worm::damage(
                    w,
                    id,
                    damage,
                    tt_proto::DamageSource::Environment,
                    &mut world.events,
                );
            }
        }
    }
    surface_pass(world, |t, x, top| {
        for y in top..top + 2 {
            let m = t.material_at(x, y);
            if m == mat::SOIL || m == mat::SNOW || m == mat::SAND {
                t.set(x, y, mat::AIR);
                t.wake_grains_at(x, y);
            }
        }
    });
}

/// One earthquake tick: jolt grounded worms (every 6 ticks), re-check one chunk row.
fn quake(world: &mut World, magnitude: Fx) {
    if world.tick.is_multiple_of(6) {
        world.events.push(SimEvent::Quake {
            strength: magnitude,
        });
        let mut rng = world.rng.fork(crate::rng_domains::ENVIRONMENT);
        let ids: Vec<tt_proto::WormId> = world.worms.iter().map(|(id, _)| id).collect();
        for id in ids {
            let Some(w) = world.worms.get_mut(id) else {
                continue;
            };
            if w.motion.mode != crate::worm::MovementMode::Walk {
                continue;
            }
            let kick = Vec2Fx::new(
                rng.triangular(magnitude * 3 / 2),
                -(Fx::from_ratio(1, 2) + rng.unit() / 2) * magnitude,
            );
            // Jolted worms bounce and slide like blasted ones (#487).
            crate::worm::knock(w, kick);
        }
    }
    // Settle the terrain one chunk row per tick.
    let rows = world.terrain.height().div_ceil(CHUNK).max(1);
    let row = world.env.quake_row % rows;
    world.env.quake_row = world.env.quake_row.wrapping_add(1);
    let band = AffectedRegion {
        min: IVec2::new(0, (row * CHUNK) as i32),
        max: IVec2::new(world.terrain.width() as i32, ((row + 1) * CHUNK) as i32),
        changed: 1,
    };
    world.terrain.detach_islands(band, &DebrisConfig::default());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::TeamSetup;
    use crate::Content;
    use tt_proto::{Command, PlayerId, TeamId, TickInput};
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    fn content(scheme: &str) -> Content {
        tt_content::load::workspace_content()
            .for_preset(scheme)
            .expect("scheme")
    }

    fn world(c: &Content) -> World {
        let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 300..512 {
                t.set(x, y, m::SOIL);
            }
        }
        t.water_level = Fx::from_int(480);
        t.finish_tick();
        World::with_terrain(42, c, t)
    }

    fn ev(c: &Content, id: &str) -> u16 {
        c.effect_id(id).expect(id)
    }

    fn run(w: &mut World, c: &Content, n: u32) -> Vec<SimEvent> {
        let mut out = Vec::new();
        for _ in 0..n {
            w.step(&TickInput::empty(w.tick, 2), c);
            out.extend(w.events.drain());
        }
        out
    }

    #[test]
    fn theme_bias_scales_scheme_weights_only_when_on() {
        let c = content("blast_zone");
        let weight = |r: &crate::Rules, id: &str| {
            let e = ev(&c, id);
            r.env.weights.iter().find(|(i, _)| *i == e).map(|(_, w)| *w)
        };
        let base = crate::Rules::for_content(&c);
        let mut volcanic = base.clone();
        volcanic.apply_theme_bias(&c, "volcanic");
        let x4 = weight(&base, "eruption").expect("weighted") * Fx::from_int(4);
        assert_eq!(weight(&volcanic, "eruption"), Some(x4));
        let mut arctic = base.clone();
        arctic.apply_theme_bias(&c, "arctic");
        assert_eq!(weight(&arctic, "eruption"), Some(Fx::ZERO));
        // Unknown themes and schemes without themeBias leave the weights alone.
        let mut unknown = base.clone();
        unknown.apply_theme_bias(&c, "no_such_theme");
        assert_eq!(unknown.env.weights, base.env.weights);
        let mut off = c.clone();
        if let Some(s) = off.scheme.as_mut() {
            s.def.environment.theme_bias = false;
        }
        let mut r = crate::Rules::for_content(&off);
        r.apply_theme_bias(&off, "volcanic");
        assert_eq!(r.env.weights, base.env.weights);
    }

    #[test]
    fn events_are_telegraphed_then_start_on_schedule() {
        let c = content("blast_zone");
        let play = || {
            let mut w = world(&c);
            let teams = [
                TeamSetup {
                    player: PlayerId(0),
                    worms: 1,
                },
                TeamSetup {
                    player: PlayerId(1),
                    worms: 1,
                },
            ];
            w.setup_match(
                &teams,
                &[IVec2::new(300, 299), IVec2::new(700, 299)],
                Fx::from_int(100),
            )
            .expect("setup");
            let mut log = Vec::new(); // (turn started so far, event)
            for _ in 0..24 {
                let mut i = TickInput::empty(w.tick, 2);
                let p = w.active.map_or(0, |a| a.player.0 as usize);
                i.players[p].command = Some(Command::SkipTurn);
                w.step(&i, &c);
                // Log each event with the turns played at the tick it fired.
                for t in 0..=500 {
                    if t > 0 {
                        w.step(&TickInput::empty(w.tick, 2), &c);
                    }
                    let played = w.turn.turn_number;
                    for e in w.events.drain() {
                        if matches!(
                            e,
                            SimEvent::EnvAnnounced { .. } | SimEvent::EnvStarted { .. }
                        ) {
                            log.push((played, e));
                        }
                    }
                }
            }
            (log, w.checksum())
        };
        let (log, sum) = play();
        assert_eq!(play().1, sum, "deterministic");
        let announced: Vec<_> = log
            .iter()
            .filter(|(_, e)| matches!(e, SimEvent::EnvAnnounced { .. }))
            .collect();
        let started: Vec<_> = log
            .iter()
            .filter(|(_, e)| matches!(e, SimEvent::EnvStarted { .. }))
            .collect();
        assert!(!started.is_empty(), "{log:?}");
        // blast_zone: 3..=6 events, announced 1 turn ahead, none before turn 2.
        assert!(announced.len() <= 6);
        for (i, (turn, e)) in started.iter().enumerate() {
            let SimEvent::EnvStarted { event } = e else {
                unreachable!()
            };
            let (aturn, ae) = announced[i];
            let SimEvent::EnvAnnounced { event: a, turns } = ae else {
                unreachable!()
            };
            assert_eq!(a, event, "starts what it announced");
            assert_eq!(*turns, 1);
            assert_eq!(*turn, aturn + 1, "one turn later");
            assert!(*turn >= 2);
        }
    }

    #[test]
    fn a_ramp_makes_events_likelier_as_the_match_goes_on() {
        // #695: environment.ramp.
        let c = content("blast_zone");
        let count = |ramp: Fx| {
            let mut w = world(&c);
            w.rules.env.ramp = ramp;
            w.env.remaining = Some(1000);
            let mut n = 0;
            for turn in 0..40 {
                w.turn.turn_number = turn;
                tick_phase(&mut w);
                n += w
                    .events
                    .drain()
                    .filter(|e| matches!(e, SimEvent::EnvAnnounced { .. }))
                    .count();
            }
            n
        };
        let flat = count(Fx::ZERO);
        let steep = count(Fx::ONE);
        // A ramp of 1 makes every turn past the first eligible one announce (or start the
        // pending event): about one announcement every two turns.
        assert!(steep >= 17, "{steep}");
        assert!(steep > flat, "{steep} vs {flat}");
    }

    #[test]
    fn rain_raises_the_sea_and_puts_out_fires() {
        let c = content("blast_zone");
        let mut w = world(&c);
        crate::fires::ignite(
            &mut w,
            Vec2Fx::from_ints(500, 290),
            &tt_content::weapon::StatusSpec {
                radius_px: Fx::from_int(40),
                amount: Fx::from_int(5),
                turns: 0,
            },
            tt_proto::DamageSource::Environment,
        );
        assert!(!w.fires.is_empty());
        start(&mut w, ev(&c, "rain"), 1);
        run(&mut w, &c, 120);
        assert!(w.fires.is_empty(), "rain puts fires out");
        assert!(
            w.terrain.water_level < Fx::from_int(479),
            "{:?}",
            w.terrain.water_level
        );
    }

    #[test]
    fn tides_swing_and_return() {
        let c = content("blast_zone");
        let mut w = world(&c);
        start(&mut w, ev(&c, "tide"), 1);
        let (mut lo, mut hi) = (w.terrain.water_level, w.terrain.water_level);
        for _ in 0..1200 {
            run(&mut w, &c, 1);
            lo = lo.min(w.terrain.water_level);
            hi = hi.max(w.terrain.water_level);
        }
        assert!(hi - lo > Fx::from_int(70), "swung {lo:?}..{hi:?}");
        // End it: the sea returns.
        w.turn.turn_number = 100;
        tick_phase(&mut w);
        assert_eq!(w.terrain.water_level, Fx::from_int(480));
        assert!(w.env.active.is_empty());
    }

    #[test]
    fn a_rise_during_a_tide_is_kept_when_the_tide_ends() {
        let c = content("blast_zone");
        let mut w = world(&c);
        start(&mut w, ev(&c, "tide"), 1);
        run(&mut w, &c, 100);
        // Something else raises the sea 80 px mid-tide (a tsunami, rain, sudden death).
        w.terrain.water_level -= Fx::from_int(80);
        run(&mut w, &c, 237);
        w.turn.turn_number = 100;
        tick_phase(&mut w);
        assert!(w.env.active.is_empty());
        assert_eq!(
            w.terrain.water_level,
            Fx::from_int(400),
            "480 - 80, not back to 480 (#173)"
        );
    }

    #[test]
    fn earthquakes_jolt_worms_and_drop_loose_terrain() {
        let c = content("blast_zone");
        let mut w = world(&c);
        let worm = w.spawn_worm(TeamId(0), IVec2::new(300, 299), Fx::from_int(100));
        // A rock slab floating in the air (unsupported).
        for x in 600..640 {
            for y in 150..160 {
                w.terrain.set(x, y, m::ROCK);
            }
        }
        w.terrain.finish_tick();
        run(&mut w, &c, 30);
        start(&mut w, ev(&c, "earthquake"), 1);
        let mut jolted = false;
        let mut quakes = 0;
        for _ in 0..30 {
            quakes += run(&mut w, &c, 1)
                .iter()
                .filter(|e| matches!(e, SimEvent::Quake { .. }))
                .count();
            jolted |= w.worms.get(worm).expect("w").motion.mode == crate::worm::MovementMode::Air;
        }
        assert_eq!(quakes, 5, "a shake every 6 ticks");
        assert!(jolted, "the grounded worm was thrown up");
        run(&mut w, &c, 300);
        assert!(!w.terrain.is_solid(620, 155), "the slab fell");
        assert!(w.env.active.is_empty(), "240 ticks and done");
    }

    #[test]
    fn low_gravity_slows_everything() {
        let c = content("blast_zone");
        let mut w = world(&c);
        assert_eq!(w.env_gravity(), Fx::ONE);
        start(&mut w, ev(&c, "low_gravity"), 1);
        assert_eq!(w.env_gravity(), Fx::HALF);
    }

    #[test]
    fn acid_rain_hurts_worms_in_the_open_and_dissolves_soil() {
        let c = content("blast_zone");
        let mut w = world(&c);
        let open = w.spawn_worm(TeamId(0), IVec2::new(300, 299), Fx::from_int(100));
        let sheltered = w.spawn_worm(TeamId(0), IVec2::new(700, 299), Fx::from_int(100));
        for x in 680..720 {
            for y in 260..270 {
                w.terrain.set(x, y, m::BEDROCK);
            }
        }
        w.terrain.finish_tick();
        run(&mut w, &c, 20);
        let soil0: usize = (0..1024).filter(|&x| w.terrain.is_solid(x, 300)).count();
        start(&mut w, ev(&c, "acid_rain"), 1);
        run(&mut w, &c, 600);
        assert_eq!(
            w.worms.get(open).expect("o").health,
            Fx::from_int(70),
            "10 hits of 3"
        );
        assert_eq!(
            w.worms.get(sheltered).expect("s").health,
            Fx::from_int(100),
            "under cover"
        );
        let soil1: usize = (0..1024).filter(|&x| w.terrain.is_solid(x, 300)).count();
        assert!(soil1 < soil0, "the surface dissolved");
    }

    #[test]
    fn snow_builds_a_crust_and_thaw_melts_ice() {
        let c = content("blast_zone");
        let mut w = world(&c);
        start(&mut w, ev(&c, "snow"), 1);
        run(&mut w, &c, 600);
        let snowy = (0..1024)
            .filter(|&x| w.terrain.material_at(x, 299) == m::SNOW)
            .count();
        assert!(snowy > 200, "{snowy} columns snowed on");
        let mut w = world(&c);
        for x in 0..1024 {
            w.terrain.set(x, 300, m::ICE);
        }
        w.terrain.finish_tick();
        start(&mut w, ev(&c, "thaw"), 1);
        run(&mut w, &c, 600);
        let ice = (0..1024)
            .filter(|&x| w.terrain.material_at(x, 300) == m::ICE)
            .count();
        assert!(ice < 200, "{ice} ice pixels left");
    }

    #[test]
    fn sandstorms_push_projectiles_and_fog_only_hides() {
        let c = content("blast_zone");
        let mut w = world(&c);
        assert_eq!((w.env_wind_bias(), w.env_visibility()), (Fx::ZERO, Fx::ONE));
        start(&mut w, ev(&c, "sandstorm"), 1);
        let fx = |v| tt_content::fixed::decimal_to_fx(v).expect("fx");
        assert_eq!(w.env_wind_bias(), fx(0.6));
        start(&mut w, ev(&c, "fog"), 1);
        assert_eq!(w.env_visibility(), fx(0.4), "the thickest wins");
        // A wind-affected shot drifts downwind.
        let bz = c.weapons.id_of("bazooka").expect("bz");
        w.wind.current = Fx::ZERO;
        w.spawn_projectile(&c, bz, Vec2Fx::from_ints(500, 50), Vec2Fx::ZERO, None, None);
        run(&mut w, &c, 40);
        let (_, p) = w.projectiles.iter().next().expect("flying");
        assert!(p.pos.x > Fx::from_int(505), "{:?}", p.pos.x);
    }

    #[test]
    fn eruptions_pour_lava_from_vents() {
        let c = content("blast_zone");
        let mut w = world(&c);
        start(&mut w, ev(&c, "eruption"), 1);
        assert_eq!(w.env.vents.len(), 3);
        run(&mut w, &c, 300);
        let lava = (0..1024)
            .flat_map(|x| (200..300).map(move |y| (x, y)))
            .filter(|&(x, y)| w.terrain.material_at(x, y) == m::LAVA)
            .count();
        assert!(lava > 150, "{lava} lava pixels");
    }
}
