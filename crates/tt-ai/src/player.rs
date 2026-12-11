//! [`AiPlayer`]: plans a shot whenever its worm may aim, then feeds the plan's inputs.

use crate::moves;
use crate::profile::{Pacing, Profile, MAX_SWEEP_TICKS};
use crate::search::{self, Scored};
use crate::shot::{Executor, Shot, Step};
use tt_content::craft::RecipeOutput;
use tt_content::weapon::EffectSpec;
use tt_content::Content;
use tt_fixed::Fx;
use tt_proto::{Command, PlayerId, PlayerInput, RecipeId, WeaponId};
use tt_rng::Pcg64;
use tt_sim::crafting::RecipeStatus;
use tt_sim::turn::TurnPhase;
use tt_sim::World;

/// What the last decision looked at (for tests, logs and tuning).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Decision {
    /// The shot chosen, before error was applied.
    pub chosen: Shot,
    /// The shot planned, after aim and power error.
    pub planned: Shot,
    /// Its score (forward model if it was simulated, else the filter's).
    pub score: Fx,
    /// Candidates enumerated.
    pub candidates: usize,
    /// Candidates played through the forward model.
    pub simulated: usize,
    /// Forward-simulated ticks spent.
    pub ticks: u64,
}

/// A movement-tool plan (#145): the steps to perform it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolMove {
    /// Fly a jetpack to a better spot, then plan a shot from there.
    Jetpack(Vec<Step>),
    /// Swing on the grappling rope to a better spot, then plan a shot from there (#273).
    Rope(Vec<Step>),
    /// Teleport to a spot with a shot for next turn (ends the turn).
    Teleport(Vec<Step>),
}

/// An AI-controlled player. Feed it the world every tick; it answers with that player's
/// input. Deterministic for a given seed, world and profile.
///
/// Serializable (all but its deadline), so a browser can plan in a worker and hand the
/// player back (#377).
#[derive(serde::Serialize, serde::Deserialize)]
pub struct AiPlayer {
    /// Difficulty settings.
    pub profile: Profile,
    rng: Pcg64,
    exec: Option<Executor>,
    #[serde(skip)]
    deadline: Option<Box<dyn FnMut() -> bool + Send>>,
    /// The most recent decision.
    pub last: Option<Decision>,
    /// The turn it last walked in (one walk per turn, then it shoots).
    walked: Option<u32>,
    /// The turn it last considered driving its vehicle (#275).
    drove: Option<u32>,
    /// The turn it last considered crafting (#610).
    crafted: Option<u32>,
    /// The turn it last considered its leader's special (#715).
    specialled: Option<u32>,
    /// Nothing to do: send `SkipTurn` next.
    skip: bool,
    /// The turn a `SkipTurn` went out in: it lands after the input delay, so nothing more
    /// is planned that turn meanwhile.
    skipped: Option<u32>,
    /// The plan in hand ends in a shot (not a walk).
    shooting: bool,
    /// A shot's inputs are all sent: wait for the sim to show it (input delay, #186)
    /// before planning again. `(turn, shots then, give up at tick)`.
    awaiting: Option<(u32, u32, u64)>,
    /// How watchable its turns are (#343).
    pacing: Pacing,
    /// The turn whose Ready hand-over it is sitting in, and the tick it started.
    ready_since: Option<(u32, u64)>,
    /// The turn it last paused to think in.
    thought: Option<u32>,
}

/// Ticks to wait for a sent shot to show up in the world before planning again: more than
/// the largest input delay (§12.1: 8 ticks).
const AWAIT_SHOT_TICKS: u64 = 30;

impl core::fmt::Debug for AiPlayer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AiPlayer")
            .field("profile", &self.profile)
            .field("last", &self.last)
            .finish_non_exhaustive()
    }
}

impl AiPlayer {
    /// A new AI with `profile`, seeded for its own choices and jitter.
    pub fn new(profile: Profile, seed: u64) -> AiPlayer {
        AiPlayer {
            profile,
            rng: Pcg64::from_seed(seed),
            exec: None,
            deadline: None,
            last: None,
            walked: None,
            drove: None,
            crafted: None,
            specialled: None,
            skip: false,
            skipped: None,
            shooting: false,
            awaiting: None,
            pacing: Pacing::FAST,
            ready_since: None,
            thought: None,
        }
    }

    /// Pace its turns so people can follow them (#343). The default is
    /// [`Pacing::FAST`].
    pub fn with_pacing(mut self, pacing: Pacing) -> AiPlayer {
        self.pacing = pacing;
        self
    }

    /// Stop the forward-model search early once `expired()` returns `true` (for hosts that
    /// enforce `scheme.ai_think_ms` in wall time). The filter still runs, so a shot is
    /// always chosen.
    pub fn with_deadline(mut self, expired: impl FnMut() -> bool + Send + 'static) -> AiPlayer {
        self.deadline = Some(Box::new(expired));
        self
    }

    /// The draft (#716): the free card worth most to it, after the hand-over's pause (so a
    /// watchable AI seems to think). Taking the best card is also denying it.
    fn draft_input(&mut self, world: &World, content: &Content, player: PlayerId) -> PlayerInput {
        let Some(d) = &world.turn.draft else {
            return PlayerInput::EMPTY;
        };
        let Some(team) = d.picking() else {
            return PlayerInput::EMPTY;
        };
        if world.teams[team.0 as usize].player != player {
            return PlayerInput::EMPTY;
        }
        let key = 1_000 + u32::from(d.next);
        let since = match self.ready_since {
            Some((k, at)) if k == key => at,
            _ => {
                self.ready_since = Some((key, world.tick));
                world.tick
            }
        };
        // Lingering on a card for more than the pick's clock would only let it time out.
        let wait = u64::from(self.pacing.ready).min(u64::from(world.rules.draft.pick_ticks) / 2);
        if world.tick < since + wait {
            return PlayerInput::EMPTY;
        }
        let n = d.pool.len() as i64;
        let best = d
            .pool
            .iter()
            .zip(&d.taken)
            .enumerate()
            .filter(|(_, (_, t))| t.is_none())
            .max_by_key(|(i, (w, _))| {
                (
                    draft_value(content, **w) + 3 * (n - *i as i64),
                    -(*i as i64),
                )
            })
            .map(|(_, (w, _))| *w);
        match best {
            Some(weapon) => PlayerInput {
                command: Some(Command::SelectWeapon { weapon }),
                ..PlayerInput::EMPTY
            },
            None => PlayerInput::EMPTY,
        }
    }

    /// This tick's input for `player` (one of `players` in the match).
    pub fn input(
        &mut self,
        world: &World,
        content: &Content,
        player: PlayerId,
        players: usize,
    ) -> PlayerInput {
        // The weapon draft (#716): pick when it's this player's pick, after a beat.
        if world.turn.phase == TurnPhase::Draft {
            return self.draft_input(world, content, player);
        }
        let Some(active) = world.active.filter(|a| a.player == player) else {
            self.exec = None;
            return PlayerInput::EMPTY;
        };
        match world.turn.phase {
            // The hand-over (#263): a harmless press starts the turn at once.
            TurnPhase::Ready { .. } => {
                // Watchable pacing sits in it a moment first, so the hand-over shows.
                let turn = world.turn.turn_number;
                let since = match self.ready_since {
                    Some((t, at)) if t == turn => at,
                    _ => {
                        self.ready_since = Some((turn, world.tick));
                        world.tick
                    }
                };
                if world.tick < since + u64::from(self.pacing.ready) {
                    return PlayerInput::EMPTY;
                }
                return PlayerInput {
                    buttons: tt_proto::Buttons::FINE,
                    ..PlayerInput::EMPTY
                };
            }
            TurnPhase::Aim => {
                if self.needs_plan(world, player) {
                    self.prepare(world, content, player, players);
                }
            }
            TurnPhase::Charge | TurnPhase::Fire => {}
            TurnPhase::Retreat { .. } => {
                self.exec = None;
                let flee = search::retreat_input(world, active.worm);
                // Nothing to run from: grab a crate close by, as a player would (#713).
                if flee.buttons.is_empty() {
                    if let Some(dir) = retreat_pickup(world, active.worm) {
                        return PlayerInput {
                            buttons: dir,
                            ..PlayerInput::EMPTY
                        };
                    }
                }
                return flee;
            }
            _ => {
                self.exec = None;
                return PlayerInput::EMPTY;
            }
        }
        if self.skip {
            self.skip = false;
            self.exec = None;
            self.skipped = Some(world.turn.turn_number);
            return PlayerInput {
                command: Some(Command::SkipTurn),
                ..PlayerInput::EMPTY
            };
        }
        match &mut self.exec {
            Some(e) => {
                let out = e.next(world, active.worm);
                if e.is_done() && self.shooting {
                    // Everything for this shot is sent; it reaches the sim `delay` ticks
                    // from now. Don't plan a second one in the meantime.
                    self.shooting = false;
                    self.awaiting = Some((
                        world.turn.turn_number,
                        world.turn.shots,
                        world.tick + AWAIT_SHOT_TICKS,
                    ));
                }
                out
            }
            None => PlayerInput::EMPTY,
        }
    }

    /// A sent shot hasn't reached the world yet (same turn, no new shot, not timed out).
    fn awaiting_shot(&self, world: &World) -> bool {
        self.awaiting.is_some_and(|(turn, shots, until)| {
            world.turn.turn_number == turn && world.turn.shots == shots && world.tick < until
        })
    }

    /// Whether `player`'s worm may aim and this AI has no plan in hand: the moment to
    /// [`AiPlayer::prepare`] one (hosts can do that on a worker thread with a world copy).
    pub fn needs_plan(&self, world: &World, player: PlayerId) -> bool {
        // On its feet (not mid-flight after a jetpack plan, or knocked into the air).
        let standing = world
            .active
            .and_then(|a| world.worms.get(a.worm))
            .is_some_and(|w| {
                matches!(
                    w.motion.mode,
                    tt_sim::worm::MovementMode::Walk | tt_sim::worm::MovementMode::Riding
                )
            });
        standing
            && world.active.is_some_and(|a| a.player == player)
            && matches!(world.turn.phase, TurnPhase::Aim)
            && self.exec.as_ref().is_none_or(Executor::is_done)
            && !self.skip
            && self.skipped != Some(world.turn.turn_number)
            && !self.awaiting_shot(world)
    }

    /// Plan the next step for `player`'s worm without producing input: a walk to a better
    /// spot (once per turn), else a shot, else a skip. [`AiPlayer::input`] then executes it.
    pub fn prepare(&mut self, world: &World, content: &Content, player: PlayerId, players: usize) {
        if world.active.is_none_or(|a| a.player != player) {
            return;
        }
        let turn = world.turn.turn_number;
        self.plan(world, content, player, players);
        // The first plan of a turn starts with a moment to "think" (#343).
        if self.thought != Some(turn) {
            self.thought = Some(turn);
            if let (Some(e), t @ 1..) = (&mut self.exec, self.pacing.think) {
                e.push_front(Step::Wait(t));
            }
        }
    }

    fn plan(&mut self, world: &World, content: &Content, player: PlayerId, players: usize) {
        let Some(active) = world.active.filter(|a| a.player == player) else {
            return;
        };
        let turn = world.turn.turn_number;
        let lo = self.profile.reaction.0 + self.pacing.before_move;
        // Craft first (#610), once a turn, so a new weapon is there for the search.
        if self.crafted != Some(turn) && self.profile.difficulty >= 2 {
            self.crafted = Some(turn);
            if let Some(recipe) = craft_choice(world, content, active.worm) {
                self.exec = Some(Executor::new([
                    Step::Wait(lo),
                    Step::Cmd(Command::Craft { recipe }),
                    // Let it land (the input delay) before planning with the new stock.
                    Step::Wait(CRAFT_SETTLE_TICKS),
                ]));
                self.shooting = false;
                return;
            }
        }
        // A leader's instant special (#715), once a turn: select it and press FIRE. It isn't
        // a shot, so the turn goes on and plans again.
        if self.specialled != Some(turn) && self.profile.difficulty >= 2 {
            self.specialled = Some(turn);
            if let Some(weapon) = special_choice(world, content, active.worm) {
                self.exec = Some(Executor::new([
                    Step::Wait(lo),
                    Step::Cmd(Command::SelectWeapon { weapon }),
                    Step::Hold(tt_proto::Buttons::FIRE, 1),
                    Step::Wait(CRAFT_SETTLE_TICKS),
                ]));
                self.shooting = false;
                return;
            }
        }
        if self.walked != Some(turn) && self.profile.walk_spots > 0 {
            // A leader in danger blinks out (#720); that ends the turn.
            if self.profile.difficulty >= 2 {
                if let Some(steps) = blink_escape(world, content, active.worm) {
                    self.walked = Some(turn);
                    self.exec = Some(Executor::new(core::iter::once(Step::Wait(lo)).chain(steps)));
                    self.shooting = true;
                    return;
                }
            }
            self.walked = Some(turn);
            if let Some(x) = self.better_spot(world, content, active.worm) {
                // A long walk goes quicker with quick walk (#726).
                let far = world
                    .worms
                    .get(active.worm)
                    .is_some_and(|w| (w.pos.x.floor_int() as i32 - x).abs() > QUICK_WALK_PX);
                let quick = if far && self.profile.difficulty >= 2 {
                    boost_of(world, content, active.worm, BoostKind::Quick)
                } else {
                    None
                };
                let mut steps = vec![Step::Wait(lo)];
                if let Some(weapon) = quick {
                    steps.extend([
                        Step::Cmd(Command::SelectWeapon { weapon }),
                        Step::Hold(tt_proto::Buttons::FIRE, 1),
                        Step::Wait(CRAFT_SETTLE_TICKS),
                    ]);
                }
                steps.push(Step::WalkTo(x));
                self.exec = Some(Executor::new(steps));
                self.shooting = false;
                return;
            }
            if let Some(steps) = self.vehicle_move(world, content, active.worm) {
                self.exec = Some(Executor::new(core::iter::once(Step::Wait(lo)).chain(steps)));
                self.shooting = false;
                return;
            }
            if let Some(m) = self.tool_move(world, content, player, players, active.worm) {
                let teleport = matches!(m, ToolMove::Teleport(_));
                let steps = match m {
                    ToolMove::Jetpack(s) | ToolMove::Rope(s) | ToolMove::Teleport(s) => s,
                };
                self.exec = Some(Executor::new(core::iter::once(Step::Wait(lo)).chain(steps)));
                // A teleport ends the turn like a shot; a flight lands and plans again.
                self.shooting = teleport;
                return;
            }
        }
        // Riding: drive somewhere better first (#275), once a turn. This is outside the walk
        // gate above, so a vehicle called in this turn can still move before it fires.
        if self.drove != Some(turn) && world.vehicle_of(active.worm).is_some() {
            self.drove = Some(turn);
            if let Some(steps) = self.drive_move(world, content, player, players, active.worm) {
                self.exec = Some(Executor::new(core::iter::once(Step::Wait(lo)).chain(steps)));
                self.shooting = false;
                return;
            }
        }
        let decided = self.decide(world, content, player, players);
        // Nothing worth shooting: the Engineer walls off a hurt mole instead (#720).
        if self.profile.difficulty >= 2
            && decided
                .as_ref()
                .is_none_or(|d| d.score < Fx::from_int(WALL_BEFORE_SCORE))
        {
            if let Some(steps) = wall_plan(world, content, active.worm) {
                self.exec = Some(Executor::new(core::iter::once(Step::Wait(lo)).chain(steps)));
                self.shooting = true;
                self.awaiting = None;
                return;
            }
        }
        match decided {
            Some(d) => {
                let aim = world.worms.get(active.worm).map_or(Fx::ZERO, |w| w.aim);
                let mut steps: Vec<Step> = Vec::new();
                // A boost first (#726), when the shot is worth it: double damage before a
                // big hit, the laser sight before a spread-out hitscan shot.
                if self.profile.difficulty >= 2 {
                    if let Some(boost) = boost_for_shot(world, content, active.worm, &d) {
                        steps.extend([
                            Step::Wait(lo),
                            Step::Cmd(Command::SelectWeapon { weapon: boost }),
                            Step::Hold(tt_proto::Buttons::FIRE, 1),
                            Step::Wait(CRAFT_SETTLE_TICKS),
                        ]);
                    }
                }
                steps.extend(self.steps(&d.planned, aim));
                self.exec = Some(Executor::new(steps));
                self.shooting = true;
                self.awaiting = None;
            }
            None => {
                self.exec = None;
                self.skip = true;
            }
        }
    }

    /// A standing spot (its x) worth walking to first: reachable on foot (same
    /// [`ReachField`](tt_mapgen::ReachField) area), within ±160 px, whose best filtered shot
    /// beats the best from here by at least 10 HP. `None` = shoot from here.
    pub fn better_spot(
        &mut self,
        world: &World,
        content: &Content,
        me: tt_proto::WormId,
    ) -> Option<i32> {
        let worm = world.worms.get(me)?;
        let r = world.rules.movement.radius;
        let feet = tt_proto::IVec2::new(
            worm.pos.x.floor_int() as i32,
            (worm.pos.y + r).floor_int() as i32 - 1,
        );
        let field = tt_mapgen::ReachField::new(&world.terrain, &tt_mapgen::ReachRules::default());
        let home = field.component_at(feet)?;
        let shots = search::candidates(world, content, worm.team);
        let wind = self.profile.wind_aware;
        let best_from = |at: tt_fixed::Vec2Fx| {
            shots
                .iter()
                .map(|s| search::estimate_from(world, content, me, at, s, wind))
                .max()
                .unwrap_or(Fx::ZERO)
        };
        // A vent erupting at this turn's end (#730) makes a spot over it worth less, so it
        // steps off one rather than end its turn there.
        let here = best_from(worm.pos) - vent_risk(world, feet);
        let mut best: Option<(Fx, i32)> = None;
        // Spots: 40, -40, 80, -80, … then every resting crate within reach (#694), so it
        // goes for a cache or crate a short walk away when nothing better holds it.
        // A spot is a column and, for a crate, the height it rests at: a cache in a
        // room (#713) stands on the room's floor, not the roof over it.
        let mut xs: Vec<(i32, Option<i32>)> = (1..=self.profile.walk_spots as i32)
            .map(|k| {
                (
                    feet.x + 40 * ((k + 1) / 2) * if k % 2 == 1 { 1 } else { -1 },
                    None,
                )
            })
            .collect();
        xs.extend(
            world
                .crates
                .iter()
                .filter(|(_, c)| c.resting)
                .map(|(_, c)| (c.pos.x.floor_int() as i32, Some(c.pos.y.floor_int() as i32)))
                .filter(|&(x, _)| (x - feet.x).abs() <= CRATE_WALK_PX && (x - feet.x).abs() > 8)
                // Only with time to walk there (at under 1 px a tick, with stops) and
                // still aim and fire after.
                .filter(|&(x, _)| {
                    let walk = (x - feet.x).unsigned_abs() * 2;
                    walk + CRATE_SHOT_TICKS <= world.turn.turn_ticks_left
                }),
        );
        // Beside each enemy a walk away, holding a placed charge (#720: the Sapper's
        // satchel): walk up, set it down, retreat.
        let placer = shots.iter().any(|s| {
            content
                .weapons
                .get(s.weapon)
                .is_some_and(|w| matches!(w.launch, tt_content::weapon::LaunchKind::Placed(_)))
        });
        if placer {
            for (_, o) in world.worms.iter() {
                if !o.is_alive() || o.team == worm.team {
                    continue;
                }
                let ex = o.pos.x.floor_int() as i32;
                for x in [ex - 14, ex + 14] {
                    let walk = (x - feet.x).unsigned_abs();
                    if walk <= PLACE_WALK_PX
                        && walk * 2 + CRATE_SHOT_TICKS <= world.turn.turn_ticks_left
                    {
                        xs.push((x, None));
                    }
                }
            }
        }
        for (x, at) in xs {
            if self.expired() {
                break;
            }
            // Ground in that column near our height (walkable spots stay close in y), or
            // under the crate.
            let (top, bottom) = at.map_or((feet.y - 40, feet.y + 80), |y| (y - 12, y + 24));
            let ground = (top..bottom)
                .find(|&y| world.terrain.is_solid(x, y + 1) && !world.terrain.is_solid(x, y));
            let Some(fy) = ground else { continue };
            if field.component_at(tt_proto::IVec2::new(x, fy)) != Some(home) {
                continue;
            }
            // Reachable in the field may mean a jump or a drop; `WalkTo` only walks. Skip
            // spots whose path climbs a wall, falls far, or wades into the sea (#188).
            if !search::safe_walk(world, worm.pos, x) {
                continue;
            }
            let centre =
                tt_fixed::Vec2Fx::new(Fx::from_int(x) + Fx::HALF, Fx::from_int(fy + 1) - r);
            let loot = pickups_on_the_way(world, feet.x, x, fy);
            // A pickup is certain where a better shot is a guess (#713): a walk that
            // collects something needs no margin over staying, only to come out ahead.
            let margin = if loot > Fx::ZERO {
                Fx::ONE
            } else {
                Fx::from_int(10)
            };
            // Scored net of the margin it must clear.
            let v =
                best_from(centre) + loot - vent_risk(world, tt_proto::IVec2::new(x, fy)) - margin;
            if best.is_none_or(|(b, _)| v > b) {
                best = Some((v, x));
            }
        }
        best.filter(|(v, _)| *v >= here).map(|(_, x)| x)
    }

    /// Tiers 4–5 (#145): a jetpack flight to a spot walking can't reach whose best shot
    /// beats the best from here by at least 10 HP; else, when nothing can be hit from here,
    /// a teleport to a spot with a shot worth at least 20 HP. Flights are checked on the
    /// forward model within [`Profile::tool_budget`] ticks.
    pub fn tool_move(
        &mut self,
        world: &World,
        content: &Content,
        player: PlayerId,
        players: usize,
        me: tt_proto::WormId,
    ) -> Option<ToolMove> {
        if self.profile.tool_budget == 0 {
            return None;
        }
        let worm = world.worms.get(me)?;
        if worm.motion.mode != tt_sim::worm::MovementMode::Walk {
            return None;
        }
        let shots = search::candidates(world, content, worm.team);
        let wind = self.profile.wind_aware;
        let here = moves::value_at(world, content, me, &shots, worm.pos, wind);
        let jet = moves::jetpack(world, content, worm.team);
        let rope = moves::rope(world, content, worm.team);
        if jet.is_some() || rope.is_some() {
            let r = world.rules.movement.radius;
            let feet = tt_proto::IVec2::new(
                worm.pos.x.floor_int() as i32,
                (worm.pos.y + r).floor_int() as i32 - 1,
            );
            let field =
                tt_mapgen::ReachField::new(&world.terrain, &tt_mapgen::ReachRules::default());
            let home = field.component_at(feet);
            // Spots every 40 px, plus where resting crates and caches lie (#713): a flight
            // that lands by one is worth what it holds as well as the shot from there.
            let mut targets = moves::tool_spots(world, worm.pos);
            for (_, c) in world.crates.iter().filter(|(_, c)| c.resting) {
                let (cx, cy) = (c.pos.x.floor_int() as i32, c.pos.y.floor_int() as i32);
                if (cx - feet.x).abs() <= moves::JET_SPAN {
                    targets.extend(moves::stand_at(world, cx, cy - 40, cy + 24));
                }
            }
            let mut spots: Vec<(Fx, tt_fixed::Vec2Fx)> = targets
                .into_iter()
                .filter(|at| {
                    // Only where walking can't take it (or not safely).
                    let x = at.x.floor_int() as i32;
                    let fy = (at.y + r).floor_int() as i32 - 1;
                    home.is_none()
                        || field.component_at(tt_proto::IVec2::new(x, fy)) != home
                        || !search::safe_walk(world, worm.pos, x)
                })
                .map(|at| {
                    let (x, fy) = (at.x.floor_int() as i32, (at.y + r).floor_int() as i32 - 1);
                    let loot = pickups_on_the_way(world, x - 12, x + 12, fy);
                    (
                        moves::value_at(world, content, me, &shots, at, wind) + loot,
                        at,
                    )
                })
                .filter(|(v, _)| *v >= here + Fx::from_int(10))
                .collect();
            // Best first; ties to the nearer spot.
            spots.sort_by_key(|(v, at)| (-*v, (at.x - worm.pos.x).abs()));
            let mut spent = 0;
            for (_, at) in spots.into_iter().take(2) {
                if self.expired() {
                    break;
                }
                if let Some(jet) = jet {
                    if let Some(steps) = moves::jet_plan(
                        world,
                        content,
                        player,
                        players,
                        me,
                        jet,
                        at,
                        &mut spent,
                        self.profile.tool_budget,
                    ) {
                        return Some(ToolMove::Jetpack(pick_up_after(world, steps, at)));
                    }
                }
                // No jetpack, or it can't make the trip: the rope (#273).
                if let Some(rope) = rope {
                    if let Some(steps) = moves::rope_plan(
                        world,
                        content,
                        player,
                        players,
                        me,
                        rope,
                        at,
                        &mut spent,
                        self.profile.tool_budget * 2,
                    ) {
                        return Some(ToolMove::Rope(pick_up_after(world, steps, at)));
                    }
                }
            }
        }
        if here < Fx::from_int(5) {
            let tp = moves::teleporter(world, content, worm.team)?;
            let at = moves::teleport_target(world, content, me, &shots, wind, Fx::from_int(20))?;
            return Some(ToolMove::Teleport(vec![
                Step::Cmd(Command::SelectWeapon { weapon: tp }),
                Step::Cmd(Command::Target { at }),
            ]));
        }
        None
    }

    /// A drive for the vehicle `me` rides, if one ends somewhere its best vehicle-weapon
    /// shot beats staying by 10 HP (#275). Drives are open-loop and checked on the forward
    /// model ([`moves::drive_plan`]), within the profile's tool budget (tiers 4 and 5).
    pub fn drive_move(
        &mut self,
        world: &World,
        content: &Content,
        player: PlayerId,
        players: usize,
        me: tt_proto::WormId,
    ) -> Option<Vec<Step>> {
        if self.profile.tool_budget == 0 {
            return None;
        }
        let worm = world.worms.get(me)?;
        let (_, v) = world.vehicle_of(me)?;
        let kind = content.vehicles.get(v.kind.0 as usize)?;
        let shots = search::candidates_with(world, content, worm.team, search::Arms::Riding(kind));
        let wind = self.profile.wind_aware;
        let budget = self.profile.tool_budget * 2;
        let mut spent = 0;
        let mut ends = moves::drive_ends(
            world, content, player, players, me, &shots, wind, &mut spent, budget,
        );
        // The filter ranks the drives; the forward model has the last word on the best
        // three and on staying put (the filter alone overrates some spots, #275).
        ends.sort_by_key(|e| core::cmp::Reverse(e.0));
        let here = moves::forward_value(
            world, content, player, players, me, &shots, wind, &mut spent,
        )
        .unwrap_or(Fx::ZERO);
        let mut best: Option<(Fx, Vec<Step>)> = None;
        for (_, sim, steps) in ends.into_iter().take(3) {
            if spent >= budget || self.expired() {
                break;
            }
            let Some(v) =
                moves::forward_value(&sim, content, player, players, me, &shots, wind, &mut spent)
            else {
                continue;
            };
            if best.as_ref().is_none_or(|(b, _)| v > *b) {
                best = Some((v, steps));
            }
        }
        let (value, steps) = best?;
        (value >= here + Fx::from_int(10)).then_some(steps)
    }

    /// Vehicles (#270), once a turn: call one in when its weapons' best filtered shot beats
    /// the best on foot by at least 10 HP, or get out (E) when riding and the on-foot
    /// shots are that much better (never out of a submerged submarine). Submarines are not
    /// called in: they launch elsewhere, so a shot from here says nothing. The AI doesn't
    /// drive yet; it fires from where the vehicle stands.
    pub fn vehicle_move(
        &mut self,
        world: &World,
        content: &Content,
        me: tt_proto::WormId,
    ) -> Option<Vec<Step>> {
        use search::Arms;
        let worm = world.worms.get(me)?;
        let wind = self.profile.wind_aware;
        let value = |arms: Arms<'_>| {
            let shots = search::candidates_with(world, content, worm.team, arms);
            moves::value_at(world, content, me, &shots, worm.pos, wind)
        };
        let foot = value(Arms::Foot);
        if let Some((_, v)) = world.vehicle_of(me) {
            let k = content.vehicles.get(v.kind.0 as usize)?;
            let riding = value(Arms::Riding(k));
            let leave =
                foot >= riding + Fx::from_int(10) && world.vehicle_toggle_available(content, me);
            return leave.then(|| vec![Step::Cmd(Command::ToggleVehicle)]);
        }
        if worm.motion.mode != tt_sim::worm::MovementMode::Walk || !world.rules.vehicles.enabled {
            return None;
        }
        let allowed = |kind: &str| {
            content.scheme.as_ref().is_none_or(|s| {
                let k = &s.def.vehicles.allowed_kinds;
                k.is_empty() || k.iter().any(|x| x == kind)
            })
        };
        let mut best: Option<(Fx, tt_proto::WeaponId)> = None;
        for (id, w) in content.weapons.iter() {
            let tt_content::weapon::LaunchKind::VehicleEntry(e) = &w.launch else {
                continue;
            };
            let Some(k) = content
                .vehicle_id(&e.vehicle)
                .and_then(|i| content.vehicles.get(i as usize))
            else {
                continue;
            };
            let usable = world
                .weapon_status(content, worm.team, id)
                .is_some_and(|s| s.usable());
            if !usable
                || !allowed(&e.vehicle)
                || matches!(k.movement, tt_content::vehicle::Movement::Submarine { .. })
            {
                continue;
            }
            let v = value(Arms::Riding(k));
            if v >= foot + Fx::from_int(10) && best.is_none_or(|(b, _)| v > b) {
                best = Some((v, id));
            }
        }
        let (_, call) = best?;
        Some(vec![
            Step::Cmd(Command::SelectWeapon { weapon: call }),
            Step::Hold(tt_proto::Buttons::FIRE, 1),
        ])
    }

    /// The wall-clock deadline (if any) has passed.
    fn expired(&mut self) -> bool {
        self.deadline.as_mut().is_some_and(|d| d())
    }

    /// The shot's steps with a reaction delay before each, plus the pacing's waits and aim
    /// sweep (#343). `aim` is the worm's aim now, degrees.
    fn steps(&mut self, shot: &Shot, aim: Fx) -> Vec<Step> {
        let (lo, hi) = self.profile.reaction;
        let pace = self.pacing;
        let mut out = Vec::new();
        for s in shot.steps() {
            let mut wait = lo + self.rng.below(u64::from(hi.saturating_sub(lo)) + 1) as u32;
            let fires = matches!(&s, Step::Hold(b, _) if b.contains(tt_proto::Buttons::FIRE))
                || matches!(&s, Step::Cmd(Command::Target { .. }));
            if fires && pace.before_fire.1 > 0 {
                let (a, b) = pace.before_fire;
                wait += a + self.rng.below(u64::from(b.saturating_sub(a)) + 1) as u32;
            }
            out.push(Step::Wait(wait));
            // Sweep towards the aim at the normal aim speed (1°/tick), so it can be seen;
            // the exact `SetAim` after it keeps the shot what was planned.
            if let (true, Step::Cmd(Command::SetAim { angle })) = (pace.sweep, &s) {
                let to = Fx::from_ratio(i64::from(angle.0), 100);
                let d = to - aim;
                let n = d.abs().floor_int().min(i64::from(MAX_SWEEP_TICKS)) as u32;
                if n > 0 {
                    let b = if d > Fx::ZERO {
                        tt_proto::Buttons::UP
                    } else {
                        tt_proto::Buttons::DOWN
                    };
                    out.push(Step::Hold(b, n));
                }
            }
            let select = matches!(&s, Step::Cmd(Command::SelectWeapon { .. }));
            out.push(s);
            if select && pace.after_select > 0 {
                out.push(Step::Wait(pace.after_select));
            }
        }
        out
    }

    /// Plan one shot for the active worm of `player` (§9.4 steps 1–4) and apply the
    /// difficulty's error. `None` if there is nothing it can do (then it skips the turn).
    pub fn decide(
        &mut self,
        world: &World,
        content: &Content,
        player: PlayerId,
        players: usize,
    ) -> Option<Decision> {
        let me = world.active.filter(|a| a.player == player)?.worm;
        let team = world.worms.get(me)?.team;
        let shots = search::candidates(world, content, team);
        let candidates = shots.len();
        // The filter pass is the bulk of the work at high tiers (~1,600 candidates): it
        // honours the deadline too, keeping what it scored so far (#189).
        let mut scored: Vec<Scored> = Vec::with_capacity(shots.len());
        for (i, shot) in shots.into_iter().enumerate() {
            if i % 64 == 63 && self.expired() {
                break;
            }
            scored.push(Scored {
                score: search::estimate(world, content, me, &shot, self.profile.wind_aware)
                    - search::ammo_cost(world, content, team, shot.weapon),
                shot,
            });
        }
        if scored.is_empty() {
            return None;
        }
        // Ammo a shot costs: nothing for infinite weapons, else one of the few left. Ties
        // go to the cheaper shot (then enumeration order: a stable sort is deterministic),
        // so the AI doesn't spend a limited weapon where an infinite one does as well (#187).
        let costly = |s: &Scored| {
            world
                .weapon_status(content, team, s.shot.weapon)
                .and_then(|st| st.ammo)
                .is_some()
        };
        scored.sort_by_key(|s| (core::cmp::Reverse(s.score), costly(s)));
        let (mut simulated, mut ticks, mut any_fired) = (0, 0, false);
        if self.profile.sim_budget > 0 && self.profile.keep > 0 {
            scored.truncate(self.profile.keep);
            for s in scored.iter_mut() {
                if ticks >= self.profile.sim_budget || self.expired() {
                    break;
                }
                let (score, used, fired) =
                    search::simulate(world, content, player, players, me, &s.shot);
                s.score = score - search::ammo_cost(world, content, team, s.shot.weapon);
                ticks += used;
                simulated += 1;
                any_fired |= fired;
                // A bouncing weapon: try it on the other bounce setting too, and keep the
                // better (#502).
                if tt_sim::firing::bounces(content, s.shot.weapon)
                    && ticks < self.profile.sim_budget
                    && !self.expired()
                {
                    let low_now = world
                        .teams
                        .get(team.0 as usize)
                        .is_some_and(|t| t.low_bounce);
                    let alt = Shot {
                        bounce: Some(!low_now),
                        ..s.shot
                    };
                    let (score, used, _) =
                        search::simulate(world, content, player, players, me, &alt);
                    let score = score - search::ammo_cost(world, content, team, alt.weapon);
                    ticks += used;
                    if score > s.score {
                        s.shot = alt;
                        s.score = score;
                    }
                }
            }
            // Not one shot even fires (the worm can't act): skip rather than re-planning
            // all turn (#181).
            if simulated > 0 && !any_fired {
                self.last = None;
                return None;
            }
            // Only shots the forward model has seen compete.
            scored.truncate(simulated.max(1));
        } else {
            scored.truncate(self.profile.keep.max(8));
        }
        // Nothing worth doing (every shot scores 0 or worse): don't waste limited ammo or
        // hurt yourself. Fire an infinite weapon that at least does no harm, else pass.
        let best = scored.iter().map(|s| s.score).max().unwrap_or(Fx::ZERO);
        if best <= Fx::ZERO {
            scored.retain(|s| s.score >= Fx::ZERO && !costly(s));
            if scored.is_empty() {
                self.last = None;
                return None;
            }
        }
        let chosen = search::choose(&scored, self.profile.temperature, &mut self.rng)?;
        let score = scored
            .iter()
            .find(|s| s.shot == chosen)
            .map_or(Fx::ZERO, |s| s.score);
        let planned = self.with_error(content, chosen);
        let d = Decision {
            chosen,
            planned,
            score,
            candidates,
            simulated,
            ticks,
        };
        self.last = Some(d.clone());
        Some(d)
    }

    /// Nudge aim and charge by the profile's error (cursor targets by up to 1 px per
    /// 0.1° of aim error).
    fn with_error(&mut self, content: &Content, mut s: Shot) -> Shot {
        let e = self.profile.aim_error_cdeg.max(0);
        let jitter = |rng: &mut Pcg64, max: i32| -> i32 {
            if max == 0 {
                0
            } else {
                rng.below(2 * max as u64 + 1) as i32 - max
            }
        };
        if let Some(t) = s.target.as_mut() {
            t.x += jitter(&mut self.rng, e / 10);
        } else {
            let aim = s.aim_cdeg as i32 + jitter(&mut self.rng, e);
            s.aim_cdeg = aim.clamp(-9000, 9000) as i16;
        }
        if let Some(c) = content
            .weapons
            .get(s.weapon)
            .and_then(|w| w.charge.as_ref())
        {
            if s.hold > 0 {
                let max = (self.profile.power_error * Fx::from_int(c.charge_ticks as i32))
                    .floor_int() as i32;
                let hold = s.hold as i32 + jitter(&mut self.rng, max);
                s.hold = hold.clamp(1, c.charge_ticks as i32) as u32;
            }
        }
        s
    }
}
/// Ticks the AI waits after crafting before it plans again: past the longest input delay.
const CRAFT_SETTLE_TICKS: u32 = 10;

/// How far the AI walks for a crate or cache (#694), px.
const CRATE_WALK_PX: i32 = 300;
/// Ticks a crate walk leaves for planning, aiming and firing after it.
const CRATE_SHOT_TICKS: u32 = 15 * 60;

/// How far the AI walks in retreat for a crate (#713), px: what the shortest retreat
/// (2 s) walks with room to spare.
const RETREAT_PICKUP_PX: i32 = 90;

/// The way to walk in retreat for the nearest resting crate within [`RETREAT_PICKUP_PX`]
/// that a safe walk reaches at about this height (#713), with no live charge or shot near
/// (the caller only asks when there's nothing to run from).
fn retreat_pickup(world: &World, me: tt_proto::WormId) -> Option<tt_proto::Buttons> {
    let worm = world.worms.get(me)?;
    if worm.motion.mode != tt_sim::worm::MovementMode::Walk {
        return None;
    }
    let (wx, wy) = (worm.pos.x.floor_int() as i32, worm.pos.y.floor_int() as i32);
    let x = world
        .crates
        .iter()
        .filter(|(_, c)| c.resting)
        .map(|(_, c)| (c.pos.x.floor_int() as i32, c.pos.y.floor_int() as i32))
        .filter(|&(x, y)| (x - wx).abs() <= RETREAT_PICKUP_PX && (y - wy).abs() <= 40)
        .filter(|&(x, _)| search::safe_walk(world, worm.pos, x))
        .min_by_key(|&(x, _)| (x - wx).abs())?
        .0;
    Some(if x < wx {
        tt_proto::Buttons::LEFT
    } else {
        tt_proto::Buttons::RIGHT
    })
}

/// A flight to `at` (#713) that lands beside a resting crate or cache walks on to it:
/// the flight only lands within 24 px of its mark, and a crate is collected by touch.
fn pick_up_after(world: &World, mut steps: Vec<Step>, at: tt_fixed::Vec2Fx) -> Vec<Step> {
    let near = world
        .crates
        .iter()
        .filter(|(_, c)| c.resting)
        .map(|(_, c)| c.pos)
        .filter(|p| {
            (p.x - at.x).abs() <= Fx::from_int(40) && (p.y - at.y).abs() <= Fx::from_int(30)
        })
        .min_by_key(|p| (p.x - at.x).abs());
    if let Some(p) = near {
        steps.push(Step::WalkTo(p.x.floor_int() as i32));
    }
    steps
}

/// What the crates and materials resting along a walk from `from_x` to `to_x` near
/// ground height `fy` are worth, in HP-ish points (#693): a crate 12, a cache 22, each
/// material 3. So
/// the AI walks over what lies close by, the way a player would.
fn pickups_on_the_way(world: &World, from_x: i32, to_x: i32, fy: i32) -> Fx {
    let (lo, hi) = (from_x.min(to_x) - 8, from_x.max(to_x) + 8);
    let near = |p: tt_fixed::Vec2Fx| {
        let (x, y) = (p.x.floor_int() as i32, p.y.floor_int() as i32);
        (lo..=hi).contains(&x) && (fy - 30..=fy + 12).contains(&y)
    };
    // A cache (#694) is worth more: a weapon from the late-match table.
    let crates: i64 = world
        .crates
        .iter()
        .filter(|(_, c)| c.resting && near(c.pos))
        .map(|(_, c)| if c.cache { 30 } else { 12 })
        .sum();
    let mats: i64 = if world.rules.craft.enabled {
        world
            .craft
            .drops
            .iter()
            .filter(|(_, d)| d.resting && near(d.pos))
            .map(|(_, d)| i64::from(d.count))
            .sum()
    } else {
        0
    };
    Fx::from_int((crates + 3 * mats).min(1000) as i32)
}

/// What a drafted round of `weapon` is worth to the AI (#716): its biggest blast, a
/// call-in like a strong blast, the rest a little.
fn draft_value(content: &Content, weapon: WeaponId) -> i64 {
    let Some(w) = content.weapons.get(weapon) else {
        return 0;
    };
    if matches!(w.launch, tt_content::weapon::LaunchKind::VehicleEntry(_)) {
        return 60;
    }
    w.effects
        .iter()
        .filter_map(|e| match e {
            EffectSpec::Explosion(x) => Some(x.damage.floor_int()),
            EffectSpec::Cluster(_) | EffectSpec::Burn(_) => Some(40),
            _ => None,
        })
        .max()
        .unwrap_or(15)
        .min(100)
}

/// What a recipe is worth to the AI now, in HP-ish points (#610). Heals count the health
/// they'd restore to a hurt mole (or cure poison), shields a flat amount per turn, ammo half
/// its weapon's blast damage per round; boons are worth nothing to it.
fn craft_value(
    world: &World,
    content: &Content,
    worm: tt_proto::WormId,
    out: &RecipeOutput<WeaponId, tt_proto::SalvageId>,
) -> i64 {
    match out {
        RecipeOutput::Heal { hp } => world.worms.get(worm).map_or(0, |w| {
            let health = w.health.floor_int();
            let missing = (100 - health).clamp(0, i64::from(*hp));
            // Only worth it once hurt; poison makes it worth more.
            let poison = if w.poison > Fx::ZERO { 15 } else { 0 };
            if health >= 60 && poison == 0 {
                0
            } else {
                missing + poison
            }
        }),
        RecipeOutput::Shield { turns, .. } => 8 * i64::from(*turns),
        // A call-in is worth a lot to it: vehicles' weapons beat most shots (#270).
        RecipeOutput::Ammo { weapon, count }
            if matches!(
                content.weapons.get(*weapon).map(|w| &w.launch),
                Some(tt_content::weapon::LaunchKind::VehicleEntry(_))
            ) =>
        {
            30 * i64::from(*count)
        }
        RecipeOutput::Ammo { weapon, count } => {
            let punch = content.weapons.get(*weapon).map_or(0, |w| {
                w.effects
                    .iter()
                    .filter_map(|e| match e {
                        EffectSpec::Explosion(x) => Some(x.damage.floor_int()),
                        _ => None,
                    })
                    .max()
                    .unwrap_or(20)
            });
            punch.min(60) / 2 * i64::from(*count)
        }
        RecipeOutput::Boon { .. } => 0,
        // Weapon mods (#693): the next shot hits harder or wider; the forward model plays
        // the modded shot, so the AI aims with it.
        RecipeOutput::Mod { kind } => {
            let base = match kind {
                tt_content::craft::WeaponMod::Cluster => 12,
                tt_content::craft::WeaponMod::Incendiary => 12,
                // Worth most in a strong wind it would otherwise fight.
                tt_content::craft::WeaponMod::Heavy => {
                    8 + (world.wind.current.abs() * Fx::from_int(10)).floor_int()
                }
                tt_content::craft::WeaponMod::Bouncy => 11,
            };
            // Each team has a favourite (a fixed hash of team and mod), so teams play
            // differently rather than all reaching for the same one.
            let team = world.worms.get(worm).map_or(0, |w| u32::from(w.team.0));
            let taste = (team.wrapping_mul(2_654_435_761) ^ (*kind as u32).wrapping_mul(40_503))
                .wrapping_mul(2_246_822_519)
                >> 29;
            base + i64::from(taste)
        }
        // Refining is worth it with plenty to spare (the craft check needs the inputs).
        RecipeOutput::Salvage { .. } => 12,
    }
}

/// Which of its leader's instant specials (#715) the turn's mole `worm` should play now,
/// if any: bring back the fallen, heal a hurt team, shield one under fire, or cry war with
/// an enemy in reach. Shots and movement specials go through the search like any weapon.
pub fn special_choice(
    world: &World,
    content: &Content,
    worm: tt_proto::WormId,
) -> Option<tt_proto::WeaponId> {
    use tt_content::weapon::EffectSpec;
    let me = world.worms.get(worm)?;
    let team = me.team;
    let card = world.leader_card(team)?;
    if !world.may_use_special(team, worm, card.special) {
        return None;
    }
    let st = world.weapon_status(content, team, card.special)?;
    if !st.usable() {
        return None;
    }
    let w = content.weapons.get(card.special)?;
    if !tt_sim::firing::instant(w) {
        return None;
    }
    let mine: Vec<&tt_sim::entities::Worm> = world
        .worms
        .iter()
        .map(|(_, w)| w)
        .filter(|w| w.team == team && w.is_alive())
        .collect();
    let missing: i64 = mine
        .iter()
        .map(|w| (100 - w.health.round_int()).max(0))
        .sum();
    let weakest = mine
        .iter()
        .map(|w| w.health.round_int())
        .min()
        .unwrap_or(100);
    let near_enemy = world.worms.iter().any(|(_, o)| {
        o.team != team && o.is_alive() && (o.pos - me.pos).length() < Fx::from_int(500)
    });
    let want = w.effects.iter().any(|e| match e {
        EffectSpec::Revive(_) => world.last_fallen(team).is_some(),
        EffectSpec::Heal(h) if h.team => missing >= 40 || mine.iter().any(|w| w.poison > Fx::ZERO),
        EffectSpec::Shield(_) => weakest < 50 && mine.iter().all(|w| w.shield_turns == 0),
        EffectSpec::Rally(_) => near_enemy,
        _ => false,
    });
    want.then_some(card.special)
}

/// The leader's special, if it's this worm's to play now and `pick` likes it (#720).
fn own_special(
    world: &World,
    content: &Content,
    me: tt_proto::WormId,
    pick: impl Fn(&tt_content::weapon::ResolvedWeapon) -> bool,
) -> Option<WeaponId> {
    let team = world.worms.get(me)?.team;
    let card = world.leader_card(team)?;
    let w = content.weapons.get(card.special)?;
    (pick(w)
        && world.may_use_special(team, me, card.special)
        && world
            .weapon_status(content, team, card.special)
            .is_some_and(|s| s.usable()))
    .then_some(card.special)
}

/// Living enemies' centres.
fn enemies_of(world: &World, team: tt_proto::TeamId) -> Vec<tt_fixed::Vec2Fx> {
    world
        .worms
        .iter()
        .filter(|(_, o)| o.is_alive() && o.team != team)
        .map(|(_, o)| o.pos)
        .collect()
}

/// Leader in danger: this hurt and an enemy this close (#720).
const BLINK_DANGER: [(i64, i32); 2] = [(55, 320), (80, 140)];
/// Blink lands at least this far from every enemy, px.
const BLINK_CLEAR_PX: i32 = 300;

/// The Scout's Blink out of danger (#720): when the leader is hurt with an enemy close, a
/// teleport to the standing spot farthest from every enemy (at least [`BLINK_CLEAR_PX`]),
/// well above the sea. It ends the turn, like any teleport.
pub fn blink_escape(world: &World, content: &Content, me: tt_proto::WormId) -> Option<Vec<Step>> {
    let worm = world.worms.get(me)?;
    let wid = own_special(world, content, me, |w| {
        w.effects.iter().any(|e| matches!(e, EffectSpec::Teleport))
    })?;
    let enemies = enemies_of(world, worm.team);
    let dist = |p: tt_fixed::Vec2Fx| {
        enemies
            .iter()
            .map(|e| (*e - p).length().floor_int())
            .min()
            .unwrap_or(i64::MAX)
    };
    let near = dist(worm.pos);
    let hp = worm.health.round_int();
    if !BLINK_DANGER
        .iter()
        .any(|&(h, d)| hp <= h && near < i64::from(d))
    {
        return None;
    }
    let (w, h) = (world.terrain.width() as i32, world.terrain.height() as i32);
    let sea = world.terrain.water_level - Fx::from_int(40);
    let at = (1..w / 48)
        .filter_map(|k| moves::stand_at(world, k * 48, 0, h))
        .filter(|at| at.y < sea)
        .map(|at| (dist(at), at))
        .filter(|(d, _)| *d >= i64::from(BLINK_CLEAR_PX))
        .max_by_key(|(d, _)| *d)?
        .1;
    Some(vec![
        Step::Cmd(Command::SelectWeapon { weapon: wid }),
        Step::Cmd(Command::Target {
            at: tt_proto::IVec2::new(at.x.floor_int() as i32, at.y.floor_int() as i32),
        }),
    ])
}

/// A wall goes up instead of a shot worth less than this (#720).
const WALL_BEFORE_SCORE: i32 = 35;

/// A mole this hurt is worth walling off (#720).
const WALL_HURT_HP: i64 = 75;
/// From enemies at most this far, px.
const WALL_REACH_PX: i64 = 600;

/// The Engineer's Steel Wall (#720): an upright wall between the team's most hurt mole
/// (under [`WALL_HURT_HP`]) and the nearest enemy at about its height within
/// [`WALL_REACH_PX`] (one with a clear line first), a little in front of the mole. Used
/// instead of a shot worth less than [`WALL_BEFORE_SCORE`].
pub fn wall_plan(world: &World, content: &Content, me: tt_proto::WormId) -> Option<Vec<Step>> {
    use tt_content::weapon::PaintShape;
    let team = world.worms.get(me)?.team;
    let wid = own_special(world, content, me, |w| {
        w.effects.iter().any(|e| {
            matches!(e, EffectSpec::TerrainPaint(p) if matches!(p.shape, PaintShape::Bar { .. }))
        })
    })?;
    let enemies = enemies_of(world, team);
    let mut mine: Vec<&tt_sim::entities::Worm> = world
        .worms
        .iter()
        .map(|(_, w)| w)
        .filter(|w| w.team == team && w.is_alive() && w.health.round_int() <= WALL_HURT_HP)
        .collect();
    mine.sort_by_key(|w| w.health);
    let px =
        |v: tt_fixed::Vec2Fx| tt_proto::IVec2::new(v.x.floor_int() as i32, v.y.floor_int() as i32);
    for m in mine {
        // The nearest enemy within reach at about its height (direct fire comes from
        // there), one with a clear line first.
        let threat = enemies
            .iter()
            .filter(|e| (**e - m.pos).length().floor_int() <= WALL_REACH_PX)
            .filter(|e| (e.y - m.pos.y).abs() < Fx::from_int(150))
            .min_by_key(|e| {
                (
                    world.terrain.first_solid_along_fx(m.pos, **e).is_some(),
                    (**e - m.pos).length(),
                )
            });
        let Some(e) = threat else { continue };
        let dir = if e.x < m.pos.x { -1 } else { 1 };
        let c = px(m.pos);
        let at = tt_proto::IVec2::new(c.x + 18 * dir, c.y - 12);
        // Not into anyone: no mole within reach of the wall's line.
        let clear = world.worms.iter().all(|(_, o)| {
            !o.is_alive() || {
                let p = px(o.pos);
                (p.x - at.x).abs() > 10 || (p.y - at.y).abs() > 38
            }
        });
        if !clear {
            continue;
        }
        let step = world
            .teams
            .get(team.0 as usize)
            .map_or(0, |t| t.girder_step);
        // Upright is step 4 of 8 (`firing::girder_dir`).
        let turns = (4 + 8 - step % 8) % 8;
        let mut steps = vec![Step::Cmd(Command::SelectWeapon { weapon: wid })];
        steps.extend((0..turns).map(|_| Step::Cmd(Command::CycleVariant)));
        steps.push(Step::Wait(14));
        steps.push(Step::Cmd(Command::Target { at }));
        // Placed, the turn is done: nothing else may be selected after a shot.
        steps.push(Step::Wait(30));
        steps.push(Step::Cmd(Command::SkipTurn));
        return Some(steps);
    }
    None
}

/// How far the AI walks to set a placed charge down beside an enemy, px (#720).
pub const PLACE_WALK_PX: u32 = 320;

/// Walks longer than this take quick walk first, when the team has it (#726).
pub const QUICK_WALK_PX: i32 = 120;

/// The instant boosts (#524) the AI plays (#726).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoostKind {
    /// Double damage (`Rally`).
    Rally,
    /// Laser sight.
    Laser,
    /// Quick walk.
    Quick,
}

/// A boost of `kind` the team of `worm` can use now: an instant utility, not a leader's
/// special, with ammo and not refused.
pub fn boost_of(
    world: &World,
    content: &Content,
    worm: tt_proto::WormId,
    kind: BoostKind,
) -> Option<tt_proto::WeaponId> {
    use tt_content::weapon::{BuffKind, EffectSpec, Tag};
    let team = world.worms.get(worm)?.team;
    content.weapons.iter().find_map(|(id, w)| {
        if !tt_sim::firing::instant(w) || w.tags.contains(&Tag::Leader) {
            return None;
        }
        let fits = w.effects.iter().any(|e| match (e, kind) {
            (EffectSpec::Rally(_), BoostKind::Rally) => true,
            (EffectSpec::Buff(b), BoostKind::Laser) => b.kind == BuffKind::LaserSight,
            (EffectSpec::Buff(b), BoostKind::Quick) => b.kind == BuffKind::QuickWalk,
            _ => false,
        });
        let usable = world
            .weapon_status(content, team, id)
            .is_some_and(|s| s.usable());
        (fits && usable).then_some(id)
    })
}

/// The boost worth playing before decision `d` (#726): double damage when the shot is
/// worth 25 HP or more (twice that is a kill or close to it), else the laser sight before
/// a hitscan shot with spread worth 10 or more. Never when the turn has already been
/// boosted.
pub fn boost_for_shot(
    world: &World,
    content: &Content,
    worm: tt_proto::WormId,
    d: &Decision,
) -> Option<tt_proto::WeaponId> {
    use tt_content::weapon::LaunchKind;
    if d.score >= Fx::from_int(25) && world.turn.rally.is_none() {
        if let Some(b) = boost_of(world, content, worm, BoostKind::Rally) {
            return Some(b);
        }
    }
    let w = content.weapons.get(d.planned.weapon)?;
    let spread = match &w.launch {
        LaunchKind::Hitscan(h) => h.spread_deg > Fx::ZERO,
        _ => false,
    };
    if spread && d.score >= Fx::from_int(10) && !world.turn.laser {
        return boost_of(world, content, worm, BoostKind::Laser);
    }
    None
}

/// The recipe the AI crafts now, if any is ready and worth at least 12 points: the best,
/// ties to the lowest id (a pure function of the world, like its shots).
pub fn craft_choice(world: &World, content: &Content, worm: tt_proto::WormId) -> Option<RecipeId> {
    let team = world.worms.get(worm)?.team;
    if !world.rules.craft.enabled {
        return None;
    }
    let mut best: Option<(i64, RecipeId)> = None;
    for (i, r) in content.craft.recipes.iter().enumerate() {
        let id = RecipeId(i as u16);
        if world.recipe_status(content, team, id) != RecipeStatus::Ready {
            continue;
        }
        let mut v = craft_value(world, content, worm, &r.output);
        // Refine only from a surplus: twice every input.
        if matches!(r.output, RecipeOutput::Salvage { .. })
            && world
                .recipe_cost(team, r)
                .iter()
                .any(|(k, n)| world.salvage_of(team, *k) < 2 * u16::from(*n))
        {
            v = 0;
        }
        if v >= 12 && best.is_none_or(|(b, _)| v > b) {
            best = Some((v, id));
        }
    }
    best.map(|(_, id)| id)
}

/// What standing at `feet` costs when a vent erupts at this turn's end (#730): a geyser's
/// throw (12) or a lava vent's burn and lava (30), else nothing.
pub fn vent_risk(world: &World, feet: tt_proto::IVec2) -> Fx {
    world
        .vents
        .due()
        .filter(|v| v.covers(feet))
        .map(|v| Fx::from_int(if v.lava { 30 } else { 12 }))
        .max()
        .unwrap_or(Fx::ZERO)
}
