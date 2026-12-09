//! Turn state machine (CLAUDE.md §4.3): a wrapper over ticks, not a separate clock.
//!
//! ```text
//! Idle → Deploy(team) → Aim → Charge → Fire → Flight → Settle → Retreat → EndTurn
//!                              ↑_________________________|   (multi-shot weapons)
//!              any state falls through to Settle on timeout
//! EndTurn → SuddenDeathCheck → CrateDrop → EnvironmentalTick → Deploy(next team)
//! ```
//!
//! - **Aim/Charge**: the active worm takes input and the turn timer runs. The turn ends
//!   (→ Settle → EndTurn) on timeout, `SkipTurn`, `Surrender`, or when the active worm is
//!   hurt.
//! - **Fire/Flight**: entered via [`fired`] (weapons, #20). Nobody has control. Flight ends
//!   when no projectiles remain.
//! - **Settle**: waits until the world is quiet **or** `settle_timeout_ticks` pass, so an
//!   oscillating body cannot hang the match. Quiet means every living worm is grounded, and
//!   there are no projectiles, falling debris, moving objects, burning fuses or flames.
//! - **Retreat**: the shooter may move for `retreat_ticks`, then a final Settle.
//! - **EndTurn**: win check, SuddenDeathCheck (`crate::sudden_death`), CrateDrop (`crate::crates`), EnvironmentalTick
//!   (`crate::environment`), then Deploy. Deploy ticks poison on every living worm (never below 1 HP)
//!   and picks the next living team and that team's next living worm (sequential order). If
//!   that worm is frozen, it thaws by one turn and the team's turn is skipped.
//!
//! The machine does not know who is controlling: hot-seat, AI and remote players all arrive
//! as `TickInput` (§4.3).

use crate::world::{ActiveWorm, World};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{Command, IVec2, PlayerId, SimEvent, TeamId, TickInput, WormId};

/// Turn timing rules (scheme `match.turn_time_s` etc.; #34 sets them from schemes).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TurnRules {
    /// Aiming time per turn, ticks.
    pub turn_ticks: u32,
    /// Movement time after firing, ticks.
    pub retreat_ticks: u32,
    /// Hard cap on any single Settle, ticks (`scheme.settle_timeout_ticks`).
    pub settle_timeout_ticks: u32,
    /// The Ready hand-over before each turn, ticks (`match.readyTimeS`; 0 = none).
    pub ready_ticks: u32,
    /// The pause between turns, ticks (`match.turnGapS`; 0 = none, #342).
    pub interlude_ticks: u32,
}

impl Default for TurnRules {
    fn default() -> Self {
        TurnRules {
            turn_ticks: 45 * 60,
            retreat_ticks: 3 * 60,
            settle_timeout_ticks: 10 * 60,
            ready_ticks: 0,
            interlude_ticks: 0,
        }
    }
}

/// Where a Settle goes once the world is quiet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AfterSettle {
    /// Back to aiming (a multi-shot weapon has uses left).
    Aim,
    /// The shooter gets retreat time.
    Retreat,
    /// The turn is over.
    #[default]
    EndTurn,
}

/// The current phase (§4.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TurnPhase {
    /// No match running (before [`World::setup_match`], unit tests, legacy replays).
    #[default]
    Idle,
    /// The weapon draft before the first turn (#716, [`crate::draft`]): the state is in
    /// [`TurnState::draft`].
    Draft,
    /// Choose the team's worm and hand over control.
    Deploy {
        /// Team about to play.
        team: TeamId,
    },
    /// The pause between turns (#342): nobody has control while the last turn's outcome
    /// shows, then the next team deploys.
    Interlude {
        /// Ticks until the next team deploys.
        ticks_left: u32,
        /// Ticks spent so far (crates still parachuting hold it, up to
        /// [`CRATE_WAIT_CAP_TICKS`] past the gap; #346).
        waited: u32,
    },
    /// Hand-over (#263): the turn clock waits until the active player presses something,
    /// or `ticks_left` runs out. The worm doesn't move meanwhile.
    Ready {
        /// Ticks until the turn starts anyway.
        ticks_left: u32,
    },
    /// Active worm moves and aims; turn timer runs.
    Aim,
    /// Holding fire to charge (weapons, #20).
    Charge,
    /// The shot leaves the worm (weapons, #20).
    Fire,
    /// Projectiles in flight.
    Flight,
    /// Waiting for the world to come to rest.
    Settle {
        /// Ticks spent settling.
        ticks: u32,
        /// What follows.
        then: AfterSettle,
    },
    /// Post-shot movement.
    Retreat {
        /// Ticks remaining.
        ticks_left: u32,
    },
    /// Turn finished: check for a winner.
    EndTurn,
    /// The doomed moles blow up, one at a time (#519, [`crate::reckoning`]): a beat on
    /// each, its blast, then a wait for the world to settle. Moles doomed by a blast join
    /// the queue.
    Reckoning {
        /// Ticks spent on the current step.
        ticks: u32,
        /// Waiting for the last blast to settle (else counting down to the next).
        settling: bool,
    },
    /// Sudden-death trigger check (stub).
    SuddenDeathCheck,
    /// Crate drop (stub, #32).
    CrateDrop,
    /// Environmental events (stub, #42).
    EnvironmentalTick,
    /// The match is over.
    MatchOver {
        /// Winner, or `None` for a draw.
        winner: Option<TeamId>,
    },
}

/// Turn bookkeeping (state; part of the checksum).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TurnState {
    /// Current phase.
    pub phase: TurnPhase,
    /// Turns started so far (the first turn is 1).
    pub turn_number: u32,
    /// Team whose turn it is.
    pub team: Option<TeamId>,
    /// Worm whose turn it is (also during Flight/Settle, when it has no control).
    pub worm: Option<WormId>,
    /// Aiming ticks left this turn.
    pub turn_ticks_left: u32,
    /// The worm's health when its turn started (any loss ends the turn).
    pub start_health: Fx,
    /// Where Flight's Settle leads (set by [`fired`]).
    pub after_flight: AfterSettle,
    /// Selected weapon (`SelectWeapon`), if any.
    pub weapon: Option<tt_proto::WeaponId>,
    /// Ticks `FIRE` has been held in `Charge` (charge = held / `charge_ticks`).
    pub charge_held: u32,
    /// Fuse chosen with `SetFuse`, seconds (0 = the weapon's default).
    pub fuse_seconds: u8,
    /// Shots fired this turn.
    pub shots: u32,
    /// Cursor target from the `Target` command (air strikes, teleport, homing), px.
    pub target: Option<tt_proto::IVec2>,
    /// Low gravity for the active worm this turn (`LowGravity` tool), as a multiplier.
    pub low_gravity: Option<Fx>,
    /// Crate contents are shown for the rest of this turn (`CrateSpy`, #363).
    pub crate_spy: bool,
    /// Instant utilities used this turn, one entry per use (they aren't shots, but still
    /// get only `usesPerTurn` each, #170/#363).
    pub instant_uses: alloc::vec::Vec<tt_proto::WeaponId>,
    /// A rallying cry's weapon damage multiplier for the rest of the turn (#715).
    #[serde(default)]
    pub rally: Option<Fx>,
    /// Sentries (#692) have fired at this turn's end.
    #[serde(default)]
    pub sentries_fired: bool,
    /// A laser sight for this turn (#524): hitscan fires with no spread.
    #[serde(default)]
    pub laser: bool,
    /// Quick feet for this turn (#524): the turn's mole walks twice as fast.
    #[serde(default)]
    pub quick: bool,
    /// The weapon draft (#716), dealt at setup; kept after it ends so its picks can be
    /// shown.
    #[serde(default)]
    pub draft: Option<crate::draft::Draft>,
    /// Sudden death has started (`crate::sudden_death`).
    pub sudden_death: bool,
    /// How far the sudden-death storm has closed in from each side, px (#695).
    pub storm: i32,
    /// Turns the storm has blown (#695): its damage grows with them.
    pub storm_turns: u8,
    /// How far above the sea the ground has crumbled to sand in a `Collapse` sudden death,
    /// px (#711).
    #[serde(default)]
    pub collapse: i32,
    /// Ticks spent in the current Flight (capped at [`FLIGHT_CAP_TICKS`]).
    pub flight_ticks: u32,
    /// The turn's worm has moved or fired: `Command::SelectWorm` no longer switches.
    pub worm_committed: bool,
    /// A bullet burst still firing (#453); it holds Flight until its last round.
    pub burst: Option<Burst>,
    /// A plane still delivering an air strike (#662); it holds Flight until its last drop.
    pub strike: Option<Strike>,
    /// A blowtorch or drill still digging (#669); it holds Flight until it's done.
    pub dig: Option<Dig>,
    /// Recipes crafted this turn (ADR 0005).
    pub crafts: u8,
}

/// A hitscan burst in progress (`HitscanSpec::interval_ticks` > 0): one ray per interval,
/// along the aim it was fired with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Burst {
    /// Who's firing.
    pub worm: WormId,
    /// With what.
    pub weapon: tt_proto::WeaponId,
    /// Rays still to fire.
    pub rays_left: u32,
    /// Ticks until the next ray.
    pub next_in: u32,
    /// Aim when the burst was fired, degrees (+up).
    pub aim: Fx,
    /// Facing when the burst was fired: −1 or 1.
    pub facing: i32,
}

/// A plane delivering an air strike (#662): it flies level at `y`, moving `vx` px a tick,
/// and drops body `next` when it passes `first + spacing × next` (along its way).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Strike {
    /// Who called it.
    pub worm: WormId,
    /// With what.
    pub weapon: tt_proto::WeaponId,
    /// Where the plane is, px.
    pub x: Fx,
    /// Its altitude, px.
    pub y: Fx,
    /// Its speed, px per tick: negative flying left.
    pub vx: Fx,
    /// Where it lets the first body go, px.
    pub first: Fx,
    /// Between drops, px along its way (positive).
    pub spacing: Fx,
    /// The next body to drop.
    pub next: u32,
    /// Bodies in all.
    pub count: u32,
}

/// A mole digging with a tool (#669): every tick its face eats `speed` px further along
/// `dir` with a disk of `radius`, carrying the mole along, until `left` px are dug, the mole
/// is stopped (FIRE or Jump), blocked by something it can't dig, or can't act any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Dig {
    /// Who digs.
    pub worm: WormId,
    /// With what.
    pub weapon: tt_proto::WeaponId,
    /// Which way, a unit vector.
    pub dir: Vec2Fx,
    /// Px still to dig.
    pub left: Fx,
    /// Px a tick.
    pub speed: Fx,
    /// Tunnel radius, px.
    pub radius: Fx,
    /// HP a tick to a mole in the face.
    pub damage: Fx,
    /// Ticks dug so far.
    pub ticks: u32,
}

/// Longest a Flight may last, ticks: 60 s, the lifetime of any projectile (§4.5). Only
/// something that keeps spawning new bodies could reach it.
pub const FLIGHT_CAP_TICKS: u32 = 60 * 60;

/// One team in [`World::setup_match`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TeamSetup {
    /// Player controlling the team (hot-seat: several teams may share a player).
    pub player: PlayerId,
    /// Worms in the team.
    pub worms: u8,
}

/// Why a match could not be set up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupError {
    /// Fewer than two teams, or a team without worms.
    BadTeams,
    /// Not enough spawn points for every worm.
    NotEnoughSpawns,
    /// A match is already running.
    AlreadyStarted,
}

/// Worms start at least this far apart (px) when the map has room; see [`spread_points`].
pub const SPAWN_SPREAD_PX: i64 = 150;

/// Choose `n` of `points` (already shuffled) spread as far apart as the map allows (#172).
///
/// Min-distance rejection in the given order, starting at [`SPAWN_SPREAD_PX`]. If not enough
/// points pass, the distance shrinks by an eighth and the pass starts over from nothing,
/// down to 0 (which accepts anything). Starting over matters on sparse ground: picks made at
/// a wide spacing that can't fit everyone would otherwise stay and crowd the rest (#56
/// found enemies 39 px apart on `ice_shelf`). So the result is the widest spacing on that
/// ladder at which every worm fits, and the layout stays random. The order of acceptance
/// is the order worms are dealt to teams, round-robin, so the first-accepted points are
/// shared out evenly. Integer-only and RNG-free: the randomness is the caller's shuffle.
pub fn spread_points(points: &[IVec2], n: usize) -> Vec<IVec2> {
    let want = n.min(points.len());
    let mut d = SPAWN_SPREAD_PX;
    loop {
        let d2 = d * d;
        let mut out: Vec<IVec2> = Vec::with_capacity(want);
        for p in points {
            if out.len() >= want {
                break;
            }
            let far = |q: &IVec2| {
                let (dx, dy) = ((p.x - q.x) as i64, (p.y - q.y) as i64);
                dx * dx + dy * dy >= d2
            };
            if out.iter().all(far) {
                out.push(*p);
            }
        }
        if out.len() >= want || d == 0 {
            return out;
        }
        d = d * 7 / 8;
    }
}

/// Highest phase transitions per tick (stub phases chain within one tick).
const MAX_TRANSITIONS: u32 = 16;

impl World {
    /// Create teams and worms on shuffled spawn points and start the first turn.
    ///
    /// Spawn assignment and the starting team come from the `TURN_ORDER` RNG sub-stream.
    /// Mapgen's candidates are dense (20 px apart), so worms are spread out: see
    /// [`spread_points`].
    pub fn setup_match(
        &mut self,
        teams: &[TeamSetup],
        spawns: &[IVec2],
        health: Fx,
    ) -> Result<(), SetupError> {
        if self.turn.phase != TurnPhase::Idle || !self.teams.is_empty() {
            return Err(SetupError::AlreadyStarted);
        }
        if teams.len() < 2 || teams.len() > 8 || teams.iter().any(|t| t.worms == 0) {
            return Err(SetupError::BadTeams);
        }
        let total: usize = teams.iter().map(|t| t.worms as usize).sum();
        if spawns.len() < total {
            return Err(SetupError::NotEnoughSpawns);
        }
        let mut rng = self.rng.fork(crate::rng_domains::TURN_ORDER);
        let mut points: Vec<IVec2> = spawns.to_vec();
        rng.shuffle(&mut points);
        // On a map with sides (#530, forts), each team starts on its own: team i on side
        // i mod sides, its points spread over that side, laid out in the order the deal
        // below takes them. Else (or if a side is short) spread over the whole map.
        let points = self
            .sided_points(&points, teams)
            .unwrap_or_else(|| spread_points(&points, total));
        for (i, t) in teams.iter().enumerate() {
            self.teams
                .push(crate::entities::Team::new(i as u8, t.player));
        }
        crate::crafting::stock(self);
        // Interleave so no team gets a cluster of adjacent points.
        let mut placed = alloc::vec![0u8; teams.len()];
        let mut k = 0;
        while k < total {
            for (i, t) in teams.iter().enumerate() {
                if placed[i] < t.worms {
                    // `teamHealthPool`: the team's pool split evenly across its worms.
                    let hp = self
                        .rules
                        .team_health_pool
                        .map_or(health, |pool| (pool / t.worms as i32).floor().max(Fx::ONE));
                    let id = self.spawn_worm(TeamId(i as u8), points[k], hp);
                    self.teams[i].worms.push(id);
                    placed[i] += 1;
                    k += 1;
                }
            }
        }
        crate::leaders::deal(self);
        // Warp pipes (#717), clear of where the moles stand.
        let pipes = self.rules.pipes;
        let at: Vec<IVec2> = points[..total].to_vec();
        crate::pipes::place(self, pipes, &at);
        // Living trees (#718): saplings now, growing as the match goes on.
        let trees = self.rules.trees;
        crate::flora::plant(self, trees, &at);
        crate::crates::place_caches(self);
        let first = TeamId(rng.below(teams.len() as u64) as u8);
        // A weapon draft first, if the scheme has one (#716).
        match crate::draft::deal(self, first) {
            Some(d) => {
                self.turn.draft = Some(d);
                self.turn.phase = TurnPhase::Draft;
            }
            None => self.turn.phase = TurnPhase::Deploy { team: first },
        }
        Ok(())
    }

    /// [`World::setup_match`]'s points on a map with sides (#530): `None` without sides or
    /// when some side lacks room for its teams.
    fn sided_points(&self, points: &[IVec2], teams: &[TeamSetup]) -> Option<Vec<IVec2>> {
        let sides = self.sides as usize;
        if sides < 2 {
            return None;
        }
        let w = self.terrain.width().max(1) as i32;
        let side_of = |p: &IVec2| ((p.x.max(0) as usize * sides) / w as usize).min(sides - 1);
        let mut queues: Vec<Vec<IVec2>> = Vec::new();
        for s in 0..sides {
            let want: usize = teams
                .iter()
                .enumerate()
                .filter(|(i, _)| i % sides == s)
                .map(|(_, t)| t.worms as usize)
                .sum();
            let pts: Vec<IVec2> = points.iter().copied().filter(|p| side_of(p) == s).collect();
            if pts.len() < want {
                return None;
            }
            // Reversed, so popping takes them in spread order.
            let mut q = spread_points(&pts, want);
            q.truncate(want);
            q.reverse();
            queues.push(q);
        }
        // The same deal as `setup_match`: round by round, team by team.
        let mut placed = alloc::vec![0u8; teams.len()];
        let total: usize = teams.iter().map(|t| t.worms as usize).sum();
        let mut out = Vec::with_capacity(total);
        while out.len() < total {
            for (i, t) in teams.iter().enumerate() {
                if placed[i] < t.worms {
                    out.push(queues[i % sides].pop()?);
                    placed[i] += 1;
                }
            }
        }
        Some(out)
    }

    fn team_alive(&self, team: TeamId) -> bool {
        self.teams.get(team.0 as usize).is_some_and(|t| {
            !t.surrendered
                && t.worms
                    .iter()
                    .any(|&w| self.worms.get(w).is_some_and(|w| w.is_alive()))
        })
    }

    /// The world has come to rest: every living worm grounded, nothing in flight, no
    /// falling terrain.
    pub fn is_quiet(&self) -> bool {
        self.vehicles_quiet()
            && self.projectiles.iter().all(|(_, p)| p.weather)
            && self.terrain.debris().is_empty()
            && self.objects.iter().all(|(_, o)| o.is_quiet())
            && self.fires.iter().all(|(_, f)| f.spread)
            && self.pipes.trips.is_empty()
            && self.hazards.wells.is_empty()
            && self.worms.iter().all(|(_, w)| {
                matches!(
                    w.motion.mode,
                    crate::worm::MovementMode::Walk
                        | crate::worm::MovementMode::Riding
                        | crate::worm::MovementMode::Dead
                )
            })
    }

    fn active_worm_hurt(&self) -> bool {
        self.turn.worm.is_none_or(|id| {
            self.worms
                .get(id)
                .is_none_or(|w| !w.is_alive() || w.health < self.turn.start_health)
        })
    }

    fn settle(&mut self, then: AfterSettle) {
        self.active = None;
        self.turn.phase = TurnPhase::Settle { ticks: 0, then };
    }
}

/// A weapon was fired (#20 calls this). `more_shots`: the weapon has uses left this turn, so
/// play returns to Aim after the world settles; otherwise the shooter gets retreat time.
pub fn fired(world: &mut World, more_shots: bool) {
    if matches!(
        world.turn.phase,
        TurnPhase::Aim | TurnPhase::Charge | TurnPhase::Fire
    ) {
        world.active = None;
        world.turn.phase = TurnPhase::Flight;
        world.turn.flight_ticks = 0;
        world.turn.worm_committed = true;
        world.turn.after_flight = if more_shots {
            AfterSettle::Aim
        } else {
            AfterSettle::Retreat
        };
    }
}

/// The turn ends without a shot to watch (a weapon that does nothing, e.g. pass turn): like
/// `Command::SkipTurn`, no Flight and no retreat.
pub(crate) fn pass(world: &mut World) {
    world.turn.worm_committed = true;
    world.settle(AfterSettle::EndTurn);
}

/// Before physics: apply the active player's turn commands and run instant transitions.
pub(crate) fn pre_step(world: &mut World, input: &TickInput) {
    // Ready: the active player's first press or command starts the turn, and then counts
    // as this tick's input like any other (#263).
    if let (Some(team), TurnPhase::Ready { .. }) = (world.turn.team, world.turn.phase) {
        let player = world.teams[team.0 as usize].player;
        let now = input.get(player);
        let pressed = now.buttons & !world.prev_input.get(player).buttons;
        if !pressed.is_empty() || now.command.is_some() {
            world.turn.phase = TurnPhase::Aim;
        }
    }
    if let (Some(team), TurnPhase::Aim | TurnPhase::Charge) = (world.turn.team, world.turn.phase) {
        let player = world.teams[team.0 as usize].player;
        match &input.get(player).command {
            Some(Command::SkipTurn) => world.settle(AfterSettle::EndTurn),
            Some(Command::SelectWorm { worm }) => world.select_worm(team, *worm),
            Some(Command::Surrender) => {
                world.teams[team.0 as usize].surrendered = true;
                world.settle(AfterSettle::EndTurn);
            }
            _ => {}
        }
    }
    transitions(world);
}

/// After physics: timers, settle detection, end-of-turn conditions.
pub(crate) fn post_step(world: &mut World) {
    match world.turn.phase {
        TurnPhase::Ready { ticks_left } => {
            world.turn.phase = match ticks_left.saturating_sub(1) {
                0 => TurnPhase::Aim,
                t => TurnPhase::Ready { ticks_left: t },
            };
        }
        TurnPhase::Interlude { ticks_left, waited } => {
            let ticks_left = ticks_left.saturating_sub(1);
            let waited = waited + 1;
            // A crate still under its parachute holds the next turn until it lands (#346),
            // capped so a snagged one can't hang the match.
            let crate_falling = world.crates.iter().any(|(_, c)| c.parachute);
            // So does what a vent threw (#730), until it lands.
            let thrown = world.vents.erupted && !world.is_quiet();
            let capped = waited >= world.rules.turn.interlude_ticks + CRATE_WAIT_CAP_TICKS;
            world.turn.phase = if ticks_left == 0 && (!(crate_falling || thrown) || capped) {
                world.next_deploy()
            } else {
                TurnPhase::Interlude { ticks_left, waited }
            };
        }
        TurnPhase::Aim | TurnPhase::Charge => {
            world.turn.turn_ticks_left = world.turn.turn_ticks_left.saturating_sub(1);
            if world.turn.turn_ticks_left == 0 || world.active_worm_hurt() || world.decided() {
                world.settle(AfterSettle::EndTurn);
            }
        }
        TurnPhase::Flight => {
            // Placed charges and charges at rest with a burning fuse (dynamite, a grenade that
            // came to rest) don't hold the shooter: retreat runs while they tick down (#141).
            // Flight is capped like Settle, so nothing can hold it forever (#167).
            world.turn.flight_ticks += 1;
            let quiet = world.projectiles_waiting_only()
                && world.turn.burst.is_none()
                && world.turn.strike.is_none()
                && world.turn.dig.is_none();
            if quiet || world.turn.flight_ticks >= FLIGHT_CAP_TICKS {
                world.turn.burst = None;
                world.turn.strike = None;
                world.turn.dig = None;
                let then = world.turn.after_flight;
                world.settle(then);
            }
        }
        TurnPhase::Settle { ticks, then } => {
            let ticks = ticks + 1;
            // Before Retreat or another shot, fused charges at rest may still be ticking; the
            // final Settle before the turn ends waits for them.
            let quiet = if matches!(then, AfterSettle::EndTurn) {
                world.is_quiet()
            } else {
                world.is_quiet_but_fuses()
            };
            if quiet || ticks >= world.rules.turn.settle_timeout_ticks {
                world.turn.phase = match then {
                    AfterSettle::Aim if !world.active_worm_hurt() => TurnPhase::Aim,
                    AfterSettle::Retreat
                        if !world.active_worm_hurt() && world.rules.turn.retreat_ticks > 0 =>
                    {
                        TurnPhase::Retreat {
                            ticks_left: world.rules.turn.retreat_ticks,
                        }
                    }
                    _ => TurnPhase::EndTurn,
                };
                if matches!(world.turn.phase, TurnPhase::Aim | TurnPhase::Retreat { .. }) {
                    world.give_control();
                }
            } else {
                world.turn.phase = TurnPhase::Settle { ticks, then };
            }
        }
        TurnPhase::Retreat { ticks_left } => {
            let ticks_left = ticks_left.saturating_sub(1);
            if ticks_left == 0 || world.active_worm_hurt() {
                world.settle(AfterSettle::EndTurn);
            } else {
                world.turn.phase = TurnPhase::Retreat { ticks_left };
            }
        }
        _ => {}
    }
    transitions(world);
}

impl World {
    /// Every projectile is a charge waiting on its fuse: placed, or at rest (resting or
    /// stuck), with the fuse still burning.
    fn projectiles_waiting_only(&self) -> bool {
        self.projectiles.iter().all(|(_, p)| {
            p.weather || ((p.placed || p.resting || p.stuck) && p.fuse_ticks.is_some())
        })
    }

    /// [`World::is_quiet`], except that charges at rest with a burning fuse don't count.
    fn is_quiet_but_fuses(&self) -> bool {
        self.projectiles_waiting_only()
            && self.vehicles_quiet()
            && self.terrain.debris().is_empty()
            && self.objects.iter().all(|(_, o)| o.is_quiet())
            && self.fires.iter().all(|(_, f)| f.spread)
            && self.hazards.wells.is_empty()
            && self.worms.iter().all(|(id, w)| {
                matches!(
                    w.motion.mode,
                    crate::worm::MovementMode::Walk
                        | crate::worm::MovementMode::Riding
                        | crate::worm::MovementMode::Dead
                ) || (self.turn.worm == Some(id)
                    && w.motion.mode == crate::worm::MovementMode::Rope)
            })
    }

    /// At most one team is still in the game (the turn need not continue).
    fn decided(&self) -> bool {
        (0..self.teams.len() as u8)
            .filter(|&t| self.team_alive(TeamId(t)))
            .count()
            <= 1
    }

    /// With friendly fire off, a weapon's damage to `victim` is dropped when another worm
    /// of the victim's team fired it (the shooter still hurts itself).
    pub(crate) fn friendly_spared(&self, victim: WormId, source: tt_proto::DamageSource) -> bool {
        let tt_proto::DamageSource::Weapon { by: Some(by), .. } = source else {
            return false;
        };
        let team = |id| self.worms.get(id).map(|w| w.team);
        self.rules.no_friendly_fire
            && by != victim
            && team(by).is_some()
            && team(by) == team(victim)
    }

    /// `Command::SelectWorm` under `wormSelect: Manual`: switch the turn to another living
    /// worm of `team`, while the current one hasn't moved or fired.
    fn select_worm(&mut self, team: TeamId, worm: WormId) {
        let ok = self.rules.worm_select == crate::world::WormSelect::Manual
            && self.turn.phase == TurnPhase::Aim
            && !self.turn.worm_committed
            && self.turn.worm != Some(worm)
            && self.teams[team.0 as usize].worms.contains(&worm)
            && self
                .worms
                .get(worm)
                .is_some_and(|w| w.is_alive() && w.frozen_turns == 0);
        if !ok {
            return;
        }
        self.turn.worm = Some(worm);
        self.turn.start_health = self.worms.get(worm).map_or(Fx::ZERO, |w| w.health);
        if let Some(i) = self.teams[team.0 as usize]
            .worms
            .iter()
            .position(|&w| w == worm)
        {
            let n = self.teams[team.0 as usize].worms.len();
            self.teams[team.0 as usize].next_worm = ((i + 1) % n) as u32;
        }
        self.give_control();
        self.events.push(SimEvent::TurnStarted { team, worm });
    }

    fn give_control(&mut self) {
        if let (Some(team), Some(worm)) = (self.turn.team, self.turn.worm) {
            self.active = Some(ActiveWorm {
                player: self.teams[team.0 as usize].player,
                worm,
            });
        }
    }

    /// Where the turn goes after the between-turn phases: the next living team deploys.
    fn next_deploy(&self) -> TurnPhase {
        match self.next_living_team(self.turn.team) {
            Some(team) => TurnPhase::Deploy { team },
            None => TurnPhase::EndTurn,
        }
    }

    /// The team that plays next, after `after` (read-only; presentation shows it during
    /// the Interlude, #342).
    pub fn next_living_team(&self, after: Option<TeamId>) -> Option<TeamId> {
        let n = self.teams.len();
        let start = after.map_or(0, |t| t.0 as usize + 1);
        (0..n)
            .map(|k| TeamId(((start + k) % n) as u8))
            .find(|&t| self.team_alive(t))
    }

    /// Poison ticks for every living worm at the start of each turn (never below 1 HP).
    fn tick_poison(&mut self) {
        let ids: alloc::vec::Vec<tt_proto::WormId> = self.worms.iter().map(|(id, _)| id).collect();
        for id in ids {
            let Some(w) = self.worms.get_mut(id) else {
                continue;
            };
            if w.is_alive() && w.poison > Fx::ZERO {
                let dmg = w.poison.min(w.health - Fx::ONE).max(Fx::ZERO);
                crate::worm::damage(w, id, dmg, tt_proto::DamageSource::Poison, &mut self.events);
            }
        }
    }

    /// A team shield counts the team's own turns: it drops as the last one starts (#363).
    fn tick_shields(&mut self, team: TeamId) {
        let ids = self.teams[team.0 as usize].worms.clone();
        for id in ids {
            let Some(w) = self.worms.get_mut(id) else {
                continue;
            };
            if w.shield_turns == 0 {
                continue;
            }
            w.shield_turns -= 1;
            if w.shield_turns == 0 {
                w.shield_factor = Fx::ONE;
                if w.is_alive() {
                    self.events.push(SimEvent::Shielded { worm: id, turns: 0 });
                }
            }
        }
    }

    /// Start `team`'s turn now (tests).
    #[cfg(test)]
    pub(crate) fn deploy_for_test(&mut self, team: TeamId) {
        self.deploy(team);
    }

    fn deploy(&mut self, team: TeamId) {
        self.tick_poison();
        self.tick_shields(team);
        let t = &self.teams[team.0 as usize];
        let n = t.worms.len();
        let start = match self.rules.worm_select {
            crate::world::WormSelect::Random if n > 0 => {
                let mut rng = self.rng.fork(crate::rng_domains::WORM_SELECT);
                rng.below(n as u64) as usize
            }
            _ => t.next_worm as usize,
        };
        let t = &self.teams[team.0 as usize];
        let pick = (0..n)
            .map(|k| (start + k) % n)
            .find(|&i| self.worms.get(t.worms[i]).is_some_and(|w| w.is_alive()));
        let Some(i) = pick else {
            // No living worm (cannot happen for a living team); end the turn.
            self.turn.phase = TurnPhase::EndTurn;
            return;
        };
        let worm = t.worms[i];
        self.teams[team.0 as usize].next_worm = ((i + 1) % n) as u32;
        self.turn.turn_number += 1;
        self.turn.team = Some(team);
        // A frozen worm thaws by one turn and its team's turn is skipped.
        if let Some(w) = self.worms.get_mut(worm).filter(|w| w.frozen_turns > 0) {
            w.frozen_turns -= 1;
            let turns = w.frozen_turns;
            self.events.push(SimEvent::Frozen { worm, turns });
            self.turn.worm = None;
            self.turn.phase = TurnPhase::EndTurn;
            return;
        }
        self.turn.worm = Some(worm);
        self.turn.worm_committed = false;
        self.turn.turn_ticks_left = self.rules.turn.turn_ticks;
        self.turn.start_health = self.worms.get(worm).map_or(Fx::ZERO, |w| w.health);
        self.turn.phase = match self.rules.turn.ready_ticks {
            0 => TurnPhase::Aim,
            t => TurnPhase::Ready { ticks_left: t },
        };
        self.turn.weapon = None;
        self.turn.charge_held = 0;
        // The team's own fuse setting carries over (#491).
        self.turn.fuse_seconds = self.teams[team.0 as usize].fuse_seconds;
        self.turn.shots = 0;
        self.turn.crafts = 0;
        self.turn.burst = None;
        self.turn.strike = None;
        self.turn.dig = None;
        self.turn.target = None;
        self.turn.low_gravity = None;
        self.turn.crate_spy = false;
        self.turn.instant_uses.clear();
        self.turn.rally = None;
        self.turn.sentries_fired = false;
        self.turn.laser = false;
        self.turn.quick = false;
        crate::leaders::regen(self, team);
        // Utility crate boons saved for this team's turn (#365).
        for boon in core::mem::take(&mut self.teams[team.0 as usize].boons) {
            crate::crates::grant(self, boon);
        }
        self.wind.roll(&self.rules.wind);
        self.vents.erupted = false;
        self.give_control();
        self.events.push(SimEvent::TurnStarted { team, worm });
    }
}

/// Most ticks a parachuting crate can hold the pause between turns past its length (#346).
pub const CRATE_WAIT_CAP_TICKS: u32 = 360;

/// Run instant transitions until the machine reaches a phase that waits for ticks.
fn transitions(world: &mut World) {
    for _ in 0..MAX_TRANSITIONS {
        match world.turn.phase {
            TurnPhase::Deploy { team } => {
                if world.team_alive(team) {
                    world.deploy(team);
                } else {
                    world.turn.phase = TurnPhase::EndTurn;
                }
            }
            // Sentries (#692) fire once as the turn ends, before the Reckoning, so a mole
            // they finish off is reckoned with like any other.
            TurnPhase::EndTurn if !world.turn.sentries_fired => {
                world.turn.sentries_fired = true;
                crate::devices::sentries(world);
                // Gas clouds (#524) hurt who's inside and thin out.
                crate::hazards::turn_end(world);
            }
            TurnPhase::EndTurn if crate::reckoning::pending(world) => {
                world.active = None;
                world.turn.phase = TurnPhase::Reckoning {
                    ticks: 0,
                    settling: false,
                };
            }
            TurnPhase::EndTurn => {
                world.active = None;
                crate::vehicles::end_turn(world);
                let living: Vec<TeamId> = (0..world.teams.len() as u8)
                    .map(TeamId)
                    .filter(|&t| world.team_alive(t))
                    .collect();
                world.turn.phase = if living.len() <= 1 {
                    let winner = living.first().copied();
                    world.events.push(SimEvent::MatchEnded { winner });
                    TurnPhase::MatchOver { winner }
                } else {
                    TurnPhase::SuddenDeathCheck
                };
            }
            TurnPhase::SuddenDeathCheck => {
                crate::sudden_death::check_phase(world);
                world.turn.phase = TurnPhase::CrateDrop;
            }
            TurnPhase::CrateDrop => {
                crate::crates::drop_phase(world);
                world.turn.phase = TurnPhase::EnvironmentalTick;
            }
            TurnPhase::EnvironmentalTick => {
                crate::environment::tick_phase(world);
                crate::flora::turn_end(world);
                let erupted = crate::vents::turn_end(world);
                let crate_falling = world.crates.iter().any(|(_, c)| c.parachute);
                world.turn.phase = match world.rules.turn.interlude_ticks {
                    0 if !crate_falling && !erupted => world.next_deploy(),
                    t => TurnPhase::Interlude {
                        ticks_left: t.max(1),
                        waited: 0,
                    },
                };
            }
            _ => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities::Projectile;
    use crate::Content;
    use tt_fixed::Vec2Fx;
    use tt_proto::PlayerInput;
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    fn content() -> Content {
        tt_content::load::workspace_content()
    }

    /// Closest pair of worms from different teams, and from the same team (px).
    fn closest(w: &World) -> (i64, i64) {
        let worms: Vec<_> = w.worms.iter().map(|(_, w)| (w.team, w.pos)).collect();
        let (mut enemy, mut own) = (i64::MAX, i64::MAX);
        for (i, a) in worms.iter().enumerate() {
            for b in &worms[i + 1..] {
                let (dx, dy) = ((a.1.x - b.1.x).floor_int(), (a.1.y - b.1.y).floor_int());
                let d = ((dx * dx + dy * dy) as u64).isqrt() as i64;
                if a.0 == b.0 {
                    own = own.min(d);
                } else {
                    enemy = enemy.min(d);
                }
            }
        }
        (enemy, own)
    }

    #[test]
    fn spread_points_spaces_them_out_and_never_repeats() {
        let line: Vec<IVec2> = (0..100).map(|i| IVec2::new(i * 20, 0)).collect();
        let gaps = |p: &[IVec2]| {
            let mut xs: Vec<i32> = p.iter().map(|p| p.x).collect();
            xs.sort();
            xs.windows(2).map(|w| w[1] - w[0]).min().unwrap()
        };
        // 8 on a 1980 px line: optimal spacing is ~283 px; within ¾ of farthest-point.
        let p = spread_points(&line, 8);
        assert_eq!(p.len(), 8);
        assert!(gaps(&p) >= 140, "gap {}", gaps(&p));
        // 40: optimal is ~50 px.
        let p = spread_points(&line, 40);
        assert_eq!(p.len(), 40);
        assert!(gaps(&p) >= 20);
        // More than there are: all of them, none twice.
        let all = spread_points(&line, 500);
        assert_eq!(all.len(), 100);
        assert_eq!(gaps(&all), 20);
        // The shuffle decides: another order, another layout.
        let mut rev = line.clone();
        rev.reverse();
        assert_ne!(spread_points(&rev, 8), spread_points(&line, 8));
    }

    #[test]
    fn worms_spawn_spread_out_on_every_map_type() {
        // #172: 4 × 4 worms on Small maps used to put enemies 20 px apart almost every match.
        let c = content();
        let teams: Vec<TeamSetup> = (0..4)
            .map(|i| TeamSetup {
                player: PlayerId(i),
                worms: 4,
            })
            .collect();
        let req = tt_mapgen::Requirements::for_match(4, 4);
        for map_type in [
            "classic_hills",
            "multi_island",
            "cavern",
            "tunnels",
            "floating_platforms",
            "sky_arena",
            "canyon",
            "maze",
            "ice_shelf",
            "volcano",
        ] {
            let mut worst = (i64::MAX, i64::MAX);
            for seed in 1..=6u64 {
                let map = tt_proto::MapParams {
                    map_type: tt_proto::MapTypeId(map_type.into()),
                    theme: tt_proto::ThemeId("grassland".into()),
                    size: tt_proto::MapSize::Small,
                    seed,
                    water_level: Fx::from_ratio(1, 10),
                    cavern: false,
                    object_density: Fx::ZERO,
                    bridges: 0,
                    custom: Default::default(),
                };
                let (mut w, spawns) = World::generate(seed, &c, &map, &req).expect("map");
                w.setup_match(&teams, &spawns, Fx::from_int(100))
                    .expect("setup");
                let (e, o) = closest(&w);
                worst = (worst.0.min(e), worst.1.min(o));
            }
            std::println!(
                "{map_type}: closest enemy {} px, teammate {} px",
                worst.0,
                worst.1
            );
            // Islands are apart by design, so 16 worms share four mesa tops (~1000 px of
            // standing room on Small): 36 px there, up from 20 before #193.
            let floor = if map_type == "multi_island" { 36 } else { 50 };
            assert!(worst.0 >= floor, "{map_type}: enemies {} px apart", worst.0);
            assert!(
                worst.1 >= floor,
                "{map_type}: teammates {} px apart",
                worst.1
            );
        }
    }

    /// A projectile that never resolves on its own: stuck, no fuse.
    fn stuck_round() -> Projectile {
        let bazooka = content().weapons.id_of("bazooka").expect("bazooka");
        let mut p = Projectile::new(bazooka, Vec2Fx::from_ints(10, 10), Vec2Fx::ZERO);
        p.stuck = true;
        p
    }

    fn flat_world() -> (World, Vec<IVec2>) {
        let mut t = Terrain::new(1024, 256, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 200..256 {
                t.set(x, y, m::SOIL);
            }
        }
        t.finish_tick();
        let mut w = World::with_terrain(9, &content(), t);
        w.rules.turn = TurnRules {
            turn_ticks: 120,
            retreat_ticks: 30,
            settle_timeout_ticks: 90,
            ready_ticks: 0,
            interlude_ticks: 0,
        };
        let spawns = (0..8).map(|i| IVec2::new(60 + i * 110, 199)).collect();
        (w, spawns)
    }

    fn two_teams() -> World {
        let (mut w, spawns) = flat_world();
        let teams = [
            TeamSetup {
                player: PlayerId(0),
                worms: 2,
            },
            TeamSetup {
                player: PlayerId(1),
                worms: 2,
            },
        ];
        w.setup_match(&teams, &spawns, Fx::from_int(100))
            .expect("setup");
        w
    }

    fn tick(w: &mut World, f: impl Fn(&mut TickInput)) -> Vec<SimEvent> {
        let mut i = TickInput::empty(w.tick, 2);
        f(&mut i);
        w.step(&i, &content());
        w.events.drain().collect()
    }

    #[test]
    fn placed_charges_let_the_shooter_retreat_during_the_fuse() {
        let c = content();
        let mut w = two_teams();
        w.rules.turn.retreat_ticks = 240;
        w.rules.turn.settle_timeout_ticks = 900;
        while !matches!(w.turn.phase, TurnPhase::Aim) {
            idle(&mut w, 1);
        }
        let active = w.active.expect("active");
        let p = active.player.0 as usize;
        let dynamite = c.weapons.id_of("dynamite").expect("dynamite");
        tick(&mut w, cmd(p, Command::SelectWeapon { weapon: dynamite }));
        tick(&mut w, |i| i.players[p].buttons = tt_proto::Buttons::FIRE);
        let mut n = 0;
        while !matches!(w.turn.phase, TurnPhase::Retreat { .. }) && n < 200 {
            idle(&mut w, 1);
            n += 1;
        }
        assert!(
            matches!(w.turn.phase, TurnPhase::Retreat { .. }),
            "no retreat: {:?}",
            w.turn.phase
        );
        assert!(!w.projectiles.is_empty(), "the charge is still ticking");
        // Run away from the charge (towards the far side of the map from the worm's start).
        let x0 = w.worms.get(active.worm).expect("worm").pos.x;
        let away = if x0 < Fx::from_int(512) {
            tt_proto::Buttons::RIGHT
        } else {
            tt_proto::Buttons::LEFT
        };
        let mut boom = false;
        while matches!(w.turn.phase, TurnPhase::Retreat { .. }) {
            let ev = tick(&mut w, |i| i.players[p].buttons = away);
            boom |= ev.iter().any(|e| matches!(e, SimEvent::Explosion { .. }));
        }
        // The final settle waits for the charge.
        let mut guard = 0;
        while !w.projectiles.is_empty() && guard < 900 {
            boom |= idle(&mut w, 1)
                .iter()
                .any(|e| matches!(e, SimEvent::Explosion { .. }));
            guard += 1;
        }
        assert!(boom, "the dynamite went off");
        let worm = w.worms.get(active.worm).expect("worm");
        assert_eq!(worm.health, Fx::from_int(100), "the placer got away");
    }

    fn idle(w: &mut World, n: u32) -> Vec<SimEvent> {
        (0..n).flat_map(|_| tick(w, |_| {})).collect()
    }

    fn cmd(player: usize, c: Command) -> impl Fn(&mut TickInput) {
        move |i| {
            i.players[player] = PlayerInput {
                buttons: tt_proto::Buttons::empty(),
                command: Some(c.clone()),
            }
        }
    }

    fn until_aim(w: &mut World) {
        while w.turn.phase != TurnPhase::Aim {
            idle(w, 1);
        }
    }

    #[test]
    fn artillery_mode_pins_worms_and_removes_movement_tools() {
        let c = content();
        let mut w = two_teams();
        w.rules.artillery = true;
        until_aim(&mut w);
        let a = w.active.expect("active");
        let p = a.player.0 as usize;
        let x0 = w.worms.get(a.worm).expect("w").pos;
        for _ in 0..60 {
            tick(&mut w, |i| {
                i.players[p].buttons = tt_proto::Buttons::RIGHT | tt_proto::Buttons::JUMP
            });
        }
        let now = w.worms.get(a.worm).expect("w");
        assert_eq!(now.pos.x, x0.x, "no walking");
        assert!(now.pos.y >= x0.y, "no jumping");
        let team = w.turn.team.expect("team");
        let rope = c.weapons.id_of("grapple_rope").expect("rope");
        let bazooka = c.weapons.id_of("bazooka").expect("bazooka");
        assert!(!w.weapon_status(&c, team, rope).expect("s").usable());
        assert!(w.weapon_status(&c, team, bazooka).expect("s").usable());
    }

    #[test]
    fn friendly_fire_off_spares_teammates_but_not_enemies_or_the_shooter() {
        let c = content();
        let mut w = two_teams();
        w.rules.no_friendly_fire = true;
        until_aim(&mut w);
        let bazooka = c.weapons.id_of("bazooka").expect("bazooka");
        let team0: Vec<WormId> = w.teams[0].worms.clone();
        let team1: Vec<WormId> = w.teams[1].worms.clone();
        let hit = |w: &mut World, victim: WormId, by: WormId| {
            let at = w.worms.get(victim).expect("v").pos;
            let source = tt_proto::DamageSource::Weapon {
                weapon: bazooka,
                by: Some(by),
            };
            crate::effects::blast(
                w,
                at,
                Fx::from_int(10),
                tt_content::weapon::Falloff::None,
                Fx::from_int(30),
                Fx::ZERO,
                None,
                source,
                None,
            );
            w.worms.get(victim).expect("v").health
        };
        let hp = Fx::from_int(100);
        assert_eq!(hit(&mut w, team0[1], team0[0]), hp, "teammate spared");
        assert!(hit(&mut w, team1[0], team0[0]) < hp, "enemy hurt");
        assert!(
            hit(&mut w, team0[0], team0[0]) < hp,
            "the shooter still hurts itself"
        );
        w.rules.no_friendly_fire = false;
        assert!(hit(&mut w, team0[1], team0[0]) < hp, "on by default");
    }

    #[test]
    fn manual_worm_select_switches_until_the_worm_moves() {
        let mut w = two_teams();
        w.rules.worm_select = crate::world::WormSelect::Manual;
        until_aim(&mut w);
        let a = w.active.expect("active");
        let p = a.player.0 as usize;
        let team = w.turn.team.expect("team");
        let other = *w.teams[team.0 as usize]
            .worms
            .iter()
            .find(|&&x| x != a.worm)
            .expect("teammate");
        tick(&mut w, cmd(p, Command::SelectWorm { worm: other }));
        assert_eq!(w.active.map(|x| x.worm), Some(other));
        assert_eq!(w.turn.worm, Some(other));
        // Once it has moved, the choice is fixed.
        tick(&mut w, |i| i.players[p].buttons = tt_proto::Buttons::LEFT);
        tick(&mut w, cmd(p, Command::SelectWorm { worm: a.worm }));
        assert_eq!(w.turn.worm, Some(other));
        // An enemy worm is never selectable, and Sequential ignores the command.
        let mut w = two_teams();
        until_aim(&mut w);
        let a = w.active.expect("active");
        let p = a.player.0 as usize;
        let team = w.turn.team.expect("team");
        let mate = *w.teams[team.0 as usize]
            .worms
            .iter()
            .find(|&&x| x != a.worm)
            .expect("teammate");
        tick(&mut w, cmd(p, Command::SelectWorm { worm: mate }));
        assert_eq!(w.turn.worm, Some(a.worm), "Sequential: no switching");
    }

    #[test]
    fn random_worm_select_picks_living_worms_deterministically() {
        let picks = |seed: u64| {
            let mut w = two_teams();
            w.rng = tt_rng::Pcg64::from_seed(seed);
            w.rules.worm_select = crate::world::WormSelect::Random;
            let mut out = Vec::new();
            for _ in 0..4 {
                until_aim(&mut w);
                out.push(w.turn.worm.expect("worm"));
                let p = w.active.expect("a").player.0 as usize;
                tick(&mut w, cmd(p, Command::SkipTurn));
                while w.turn.phase == TurnPhase::Aim {
                    idle(&mut w, 1);
                }
            }
            out
        };
        assert_eq!(picks(5), picks(5));
        let all: Vec<_> = (0..4).map(picks).collect();
        assert!(all.windows(2).any(|p| p[0] != p[1]), "varies with the seed");
    }

    #[test]
    fn a_team_health_pool_is_split_across_the_team() {
        let (mut w, spawns) = flat_world();
        w.rules.team_health_pool = Some(Fx::from_int(250));
        let teams = [
            TeamSetup {
                player: PlayerId(0),
                worms: 2,
            },
            TeamSetup {
                player: PlayerId(1),
                worms: 3,
            },
        ];
        w.setup_match(&teams, &spawns, Fx::from_int(100))
            .expect("setup");
        let hp = |t: usize| -> Vec<Fx> {
            w.teams[t]
                .worms
                .iter()
                .map(|&id| w.worms.get(id).expect("w").health)
                .collect()
        };
        assert_eq!(hp(0), [Fx::from_int(125); 2]);
        assert_eq!(hp(1), [Fx::from_int(83); 3], "rounded down");
    }

    #[test]
    fn setup_validates_and_places_every_worm() {
        let (mut w, spawns) = flat_world();
        let one = [TeamSetup {
            player: PlayerId(0),
            worms: 1,
        }];
        assert_eq!(
            w.setup_match(&one, &spawns, Fx::ONE),
            Err(SetupError::BadTeams)
        );
        let big = [TeamSetup {
            player: PlayerId(0),
            worms: 5,
        }; 2];
        assert_eq!(
            w.setup_match(&big, &spawns, Fx::ONE),
            Err(SetupError::NotEnoughSpawns)
        );
        let w = two_teams();
        assert_eq!(w.worms.len(), 4);
        assert!(w.teams.iter().all(|t| t.worms.len() == 2));
        assert!(matches!(w.turn.phase, TurnPhase::Deploy { .. }));
    }

    #[test]
    fn first_tick_deploys_and_hands_control() {
        let mut w = two_teams();
        let ev = idle(&mut w, 1);
        assert_eq!(w.turn.phase, TurnPhase::Aim);
        assert_eq!(w.turn.turn_number, 1);
        let team = w.turn.team.expect("team");
        let active = w.active.expect("active");
        assert_eq!(active.player, w.teams[team.0 as usize].player);
        assert!(ev
            .iter()
            .any(|e| matches!(e, SimEvent::TurnStarted { worm, .. } if *worm == active.worm)));
    }

    #[test]
    fn timeout_passes_the_turn_and_rotates_worms() {
        let mut w = two_teams();
        idle(&mut w, 1);
        let (t1, w1) = (w.turn.team, w.turn.worm);
        idle(&mut w, 120); // turn timer
        assert!(matches!(w.turn.phase, TurnPhase::Aim), "{:?}", w.turn.phase);
        assert_ne!(w.turn.team, t1, "other team's turn");
        idle(&mut w, 125);
        assert_eq!(w.turn.team, t1, "back to the first team");
        assert_ne!(w.turn.worm, w1, "with its next worm");
        assert_eq!(w.turn.turn_number, 3);
    }

    #[test]
    fn only_the_active_player_can_skip() {
        let mut w = two_teams();
        idle(&mut w, 1);
        let team = w.turn.team.expect("team");
        let me = w.teams[team.0 as usize].player.0 as usize;
        tick(&mut w, cmd(1 - me, Command::SkipTurn));
        assert_eq!(w.turn.team, Some(team), "other player's skip ignored");
        tick(&mut w, cmd(me, Command::SkipTurn));
        idle(&mut w, 2);
        assert_ne!(w.turn.team, Some(team));
        assert_eq!(w.turn.phase, TurnPhase::Aim);
    }

    #[test]
    fn firing_goes_through_flight_settle_retreat() {
        let mut w = two_teams();
        idle(&mut w, 1);
        let team = w.turn.team;
        // A projectile is in flight until #19 removes it; simulate that by hand.
        let p = w.projectiles.insert(stuck_round());
        fired(&mut w, false);
        assert_eq!(w.active, None);
        idle(&mut w, 5);
        assert_eq!(w.turn.phase, TurnPhase::Flight);
        w.projectiles.remove(p);
        idle(&mut w, 2);
        assert!(
            matches!(w.turn.phase, TurnPhase::Retreat { .. }),
            "{:?}",
            w.turn.phase
        );
        assert!(w.active.is_some(), "shooter can retreat");
        idle(&mut w, 31);
        assert_eq!(w.turn.phase, TurnPhase::Aim);
        assert_ne!(w.turn.team, team);
    }

    #[test]
    fn multi_shot_weapons_return_to_aim() {
        let mut w = two_teams();
        idle(&mut w, 1);
        let team = w.turn.team;
        fired(&mut w, true);
        idle(&mut w, 2);
        assert_eq!(w.turn.phase, TurnPhase::Aim);
        assert_eq!(w.turn.team, team);
        assert!(w.active.is_some());
    }

    #[test]
    fn settle_has_a_hard_cap() {
        let mut w = two_teams();
        idle(&mut w, 1);
        // A projectile that never resolves keeps the world from going quiet.
        w.projectiles.insert(stuck_round());
        let team = w.turn.team;
        let me = w.teams[team.expect("t").0 as usize].player.0 as usize;
        tick(&mut w, cmd(me, Command::SkipTurn));
        idle(&mut w, 88);
        assert!(matches!(w.turn.phase, TurnPhase::Settle { .. }));
        idle(&mut w, 1);
        assert_ne!(w.turn.team, team, "turn passed despite the stuck body");
    }

    #[test]
    fn getting_hurt_ends_the_turn() {
        let mut w = two_teams();
        idle(&mut w, 1);
        let (team, worm) = (w.turn.team, w.turn.worm.expect("worm"));
        let mut ev = crate::world::EventQueue::default();
        crate::worm::damage(
            w.worms.get_mut(worm).expect("w"),
            worm,
            Fx::from_int(5),
            tt_proto::DamageSource::Fall,
            &mut ev,
        );
        idle(&mut w, 3);
        assert_ne!(w.turn.team, team);
    }

    #[test]
    fn surrender_ends_the_match() {
        let mut w = two_teams();
        idle(&mut w, 1);
        let team = w.turn.team.expect("team");
        let me = w.teams[team.0 as usize].player.0 as usize;
        tick(&mut w, cmd(me, Command::Surrender));
        let ev = idle(&mut w, 3);
        let winner = Some(TeamId(1 - team.0));
        assert_eq!(w.turn.phase, TurnPhase::MatchOver { winner });
        assert!(ev.contains(&SimEvent::MatchEnded { winner }));
        assert_eq!(w.active, None);
        // Nothing restarts.
        idle(&mut w, 200);
        assert_eq!(w.turn.phase, TurnPhase::MatchOver { winner });
    }

    #[test]
    fn last_team_standing_wins_and_mutual_destruction_draws() {
        let mut w = two_teams();
        idle(&mut w, 1);
        let mut ev = crate::world::EventQueue::default();
        let kill = |w: &mut World, team: usize, ev: &mut crate::world::EventQueue| {
            for id in w.teams[team].worms.clone() {
                crate::worm::damage(
                    w.worms.get_mut(id).expect("w"),
                    id,
                    Fx::from_int(1000),
                    tt_proto::DamageSource::Environment,
                    ev,
                );
            }
        };
        let mut draw = w.clone();
        kill(&mut w, 1, &mut ev);
        idle(&mut w, 3);
        assert_eq!(
            w.turn.phase,
            TurnPhase::MatchOver {
                winner: Some(TeamId(0))
            }
        );
        kill(&mut draw, 0, &mut ev);
        kill(&mut draw, 1, &mut ev);
        idle(&mut draw, 3);
        assert_eq!(draw.turn.phase, TurnPhase::MatchOver { winner: None });
    }

    #[test]
    fn idle_worlds_stay_idle() {
        let (mut w, _) = flat_world();
        idle(&mut w, 10);
        assert_eq!(w.turn.phase, TurnPhase::Idle);
        assert_eq!(w.active, None);
    }

    #[test]
    fn the_next_turn_waits_for_a_falling_crate_but_not_forever() {
        // #346: a crate dropped between turns lands before the next turn starts.
        let mut w = two_teams();
        w.rules.turn.interlude_ticks = 10;
        w.rules.crates.rate = Fx::ONE;
        w.rules.crates.health = Fx::from_int(25);
        while w.active.is_none() {
            tick(&mut w, |_| {});
        }
        let p = w.active.expect("active").player.0 as usize;
        tick(&mut w, cmd(p, Command::SkipTurn));
        let (mut waited, mut dropped, mut collected) = (0, 0, 0);
        loop {
            let ev = tick(&mut w, |_| {});
            for e in &ev {
                match e {
                    SimEvent::CrateDropped { .. } => dropped += 1,
                    SimEvent::CrateCollected { .. } => collected += 1,
                    _ => {}
                }
            }
            if ev.iter().any(|e| matches!(e, SimEvent::TurnStarted { .. })) {
                break;
            }
            waited += 1;
            assert!(waited < 2000);
        }
        assert!(dropped >= 1, "a crate dropped");
        // It landed: on the ground, or on a worm that picked it up.
        assert!(collected >= 1 || w.crates.iter().count() >= 1);
        assert!(w.crates.iter().all(|(_, c)| !c.parachute), "and it landed");
        assert!(waited > 30, "the wait covered the fall: {waited}");

        // A crate that never lands holds the pause only up to the cap.
        let p = w.active.expect("active").player.0 as usize;
        tick(&mut w, cmd(p, Command::SkipTurn));
        let mut n = 0;
        loop {
            for (_, c) in w.crates.iter_mut() {
                if c.parachute {
                    c.pos.y = -Fx::from_int(20); // keep it in the air
                }
            }
            let ev = tick(&mut w, |_| {});
            if ev.iter().any(|e| matches!(e, SimEvent::TurnStarted { .. })) {
                break;
            }
            n += 1;
            assert!(n < 10 + CRATE_WAIT_CAP_TICKS + 400, "capped");
        }
    }

    #[test]
    fn the_interlude_pauses_between_turns_with_nobody_in_control() {
        // #342: a beat between turns; a decided match skips it.
        let mut w = two_teams();
        w.rules.turn.interlude_ticks = 50;
        while w.active.is_none() {
            tick(&mut w, |_| {});
        }
        let p = w.active.expect("active").player.0 as usize;
        tick(&mut w, cmd(p, Command::SkipTurn));
        let mut n = 0;
        while !matches!(w.turn.phase, TurnPhase::Interlude { .. }) && n < 2000 {
            tick(&mut w, |_| {});
            n += 1;
        }
        assert!(matches!(w.turn.phase, TurnPhase::Interlude { .. }));
        let first = w.turn.team;
        let mut gap = 0;
        while matches!(w.turn.phase, TurnPhase::Interlude { .. }) {
            assert!(w.active.is_none(), "nobody has control");
            tick(&mut w, |_| {});
            gap += 1;
        }
        assert!((50..=52).contains(&gap), "{gap}");
        tick(&mut w, |_| {});
        assert!(w.active.is_some());
        assert_ne!(w.turn.team, first, "the next team plays");
        // A decided match ends without a pause.
        let them: Vec<_> = w
            .worms
            .iter()
            .filter(|(_, x)| x.team != w.turn.team.expect("team"))
            .map(|(id, _)| id)
            .collect();
        for id in them {
            if let Some(x) = w.worms.get_mut(id) {
                x.health = Fx::ZERO;
                x.motion.mode = crate::worm::MovementMode::Dead;
            }
        }
        let p = w.active.expect("active").player.0 as usize;
        tick(&mut w, cmd(p, Command::SkipTurn));
        for _ in 0..200 {
            if matches!(w.turn.phase, TurnPhase::MatchOver { .. }) {
                break;
            }
            assert!(!matches!(w.turn.phase, TurnPhase::Interlude { .. }));
            tick(&mut w, |_| {});
        }
        assert!(matches!(w.turn.phase, TurnPhase::MatchOver { .. }));
    }

    #[test]
    fn ready_waits_for_the_first_press_or_times_out() {
        // #263: the turn clock doesn't run during the hand-over; any press or command
        // starts it, and a silent player gets it anyway after `ready_ticks`.
        let (mut w, spawns) = flat_world();
        w.rules.turn.ready_ticks = 40;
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
        w.setup_match(&teams, &spawns, Fx::from_int(100))
            .expect("setup");
        let mut i = TickInput::empty(w.tick, 2);
        w.step(&i, &content());
        assert!(
            matches!(w.turn.phase, TurnPhase::Ready { .. }),
            "{:?}",
            w.turn.phase
        );
        let clock = w.turn.turn_ticks_left;
        // A held-over key (held before Ready) doesn't count; nor does nothing.
        for _ in 0..10 {
            i.tick = w.tick;
            w.step(&i, &content());
        }
        assert!(matches!(w.turn.phase, TurnPhase::Ready { .. }));
        assert_eq!(w.turn.turn_ticks_left, clock, "the clock waits");
        let p = w.teams[w.turn.team.unwrap().0 as usize].player;
        let mut press = TickInput::empty(w.tick, 2);
        press.players[p.0 as usize].buttons = tt_proto::Buttons::FINE;
        w.step(&press, &content());
        assert_eq!(w.turn.phase, TurnPhase::Aim, "a press starts the turn");
        // Next turn: nobody presses; it starts after 40 ticks.
        let mut skip = TickInput::empty(w.tick, 2);
        skip.players[p.0 as usize].command = Some(Command::SkipTurn);
        w.step(&skip, &content());
        let mut n = 0;
        while !matches!(w.turn.phase, TurnPhase::Ready { .. }) && n < 2000 {
            let e = TickInput::empty(w.tick, 2);
            w.step(&e, &content());
            n += 1;
        }
        let mut waited = 0;
        while matches!(w.turn.phase, TurnPhase::Ready { .. }) {
            let e = TickInput::empty(w.tick, 2);
            w.step(&e, &content());
            waited += 1;
        }
        assert_eq!(w.turn.phase, TurnPhase::Aim);
        assert!((39..=40).contains(&waited), "{waited}");
    }
}
