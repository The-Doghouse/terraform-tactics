//! Movement tools for the AI (§9.4 "advanced movement", #145): the jetpack to reach
//! standing spots that walking can't, and the teleport when nothing can be hit from here.
//!
//! - **Spots** ([`tool_spots`]) are standing places within [`JET_SPAN`] px, on top of the
//!   ground and above the sea.
//! - **Jetpack** ([`jet_plan`]): an *open-loop* flight (select, engage, thrust up and
//!   across, then across only, then coast) chosen by playing each candidate on a cloned
//!   world with the real sim, so the plan is checked by the forward model. It is accepted
//!   only if the worm lands unhurt, on its feet, near the spot. Open-loop steps are
//!   unaffected by the input delay (§9.4): every input is late by the same few ticks.
//! - **Teleport** ([`teleport_target`]): it ends the turn, so it is only for repositioning
//!   when the worm can hurt nobody from where it stands.

use crate::search;
use crate::shot::{Executor, Shot, Step};
use tt_content::weapon::{LaunchKind, MovementSpec};
use tt_content::Content;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{Buttons, Command, IVec2, PlayerId, TickInput, WeaponId, WormId};
use tt_sim::worm::MovementMode;
use tt_sim::World;

/// How far a jetpack flight may go, px either side.
pub const JET_SPAN: i32 = 280;
/// A flight must land this close to its spot, px.
const LAND_WITHIN: i32 = 24;
/// Most ticks one candidate flight is played for (engage, fly and land).
const FLIGHT_TICKS: u64 = 420;
/// Thrust-up ticks tried, then sideways-only ticks.
const UP_TICKS: [u32; 5] = [20, 30, 40, 50, 60];
const SIDE_TICKS: [u32; 5] = [10, 25, 45, 70, 100];

/// The team's first usable weapon matching `pick`.
pub fn tool(
    world: &World,
    content: &Content,
    team: tt_proto::TeamId,
    pick: impl Fn(&LaunchKind<Fx>, &tt_content::weapon::ResolvedWeapon) -> bool,
) -> Option<WeaponId> {
    content
        .weapons
        .iter()
        .filter(|(_, w)| pick(&w.launch, w))
        .map(|(id, _)| id)
        .find(|&id| {
            world
                .weapon_status(content, team, id)
                .is_some_and(|s| s.usable())
        })
}

/// A jetpack the team can use now.
pub fn jetpack(world: &World, content: &Content, team: tt_proto::TeamId) -> Option<WeaponId> {
    tool(world, content, team, |l, _| {
        matches!(l, LaunchKind::Movement(MovementSpec::Jetpack { .. }))
    })
}

/// A teleport the team can use now (a cursor weapon whose effect is `Teleport`).
pub fn teleporter(world: &World, content: &Content, team: tt_proto::TeamId) -> Option<WeaponId> {
    tool(world, content, team, |_, w| {
        w.aim == tt_content::weapon::AimMode::FreeCursor
            && w.effects
                .iter()
                .any(|e| matches!(e, tt_content::weapon::EffectSpec::Teleport))
    })
}

/// Where a worm of radius `r` would stand on the topmost ground of column `x` between rows
/// `top` and `bottom`: the worm's centre, or `None` (no ground, no headroom, or the sea).
pub fn stand_at(world: &World, x: i32, top: i32, bottom: i32) -> Option<Vec2Fx> {
    let t = &world.terrain;
    let r = world.rules.movement.radius;
    let head = (r * 2).ceil_int() as i32 + 1;
    let sea = t.water_level.floor_int() as i32 - 4;
    if x < 8 || x >= t.width() as i32 - 8 {
        return None;
    }
    let fy = (top.max(head)..bottom.min(t.height() as i32 - 1))
        .find(|&y| t.is_solid(x, y + 1) && !t.is_solid(x, y))?;
    if fy >= sea || (fy - head..fy).any(|y| t.is_solid(x, y)) {
        return None;
    }
    Some(Vec2Fx::new(
        Fx::from_int(x) + Fx::HALF,
        Fx::from_int(fy + 1) - r,
    ))
}

/// Candidate spots for a flight from `from`: every 40 px within [`JET_SPAN`], on ground
/// up to 200 px above or 150 px below.
pub fn tool_spots(world: &World, from: Vec2Fx) -> Vec<Vec2Fx> {
    let (fx, fy) = (from.x.floor_int() as i32, from.y.floor_int() as i32);
    (1..=JET_SPAN / 40)
        .flat_map(|k| [fx + 40 * k, fx - 40 * k])
        .filter_map(|x| stand_at(world, x, fy - 200, fy + 150))
        .collect()
}

/// The best filtered shot from `at` over `shots`.
pub fn value_at(
    world: &World,
    content: &Content,
    me: WormId,
    shots: &[Shot],
    at: Vec2Fx,
    wind: bool,
) -> Fx {
    // Devices (#692) can be set down anywhere: they don't make a spot worth reaching.
    shots
        .iter()
        .filter(|s| !search::places_device(content, s.weapon))
        .map(|s| search::estimate_from(world, content, me, at, s, wind))
        .max()
        .unwrap_or(Fx::ZERO)
}

/// The steps of one jetpack flight toward `dir`.
fn flight(jet: WeaponId, dir: i32, up: u32, side: u32) -> Vec<Step> {
    let across = if dir < 0 {
        Buttons::LEFT
    } else {
        Buttons::RIGHT
    };
    let mut s = vec![
        Step::Cmd(Command::SelectWeapon { weapon: jet }),
        // Engage and thrust in one hold (a jetpack lit on the ground waits, parked, for ↑;
        // #340). FIRE only acts on the press, so holding it through the climb is harmless.
        Step::Hold(Buttons::FIRE | Buttons::UP | across, up),
    ];
    if side > 0 {
        s.push(Step::Hold(across, side));
    }
    s
}

/// A jetpack flight that lands `me` unhurt within [`LAND_WITHIN`] px of `spot`, found by
/// playing candidate flights on a clone of `world` (the forward model). Adds the ticks it
/// simulated to `spent` and stops once that reaches `budget`.
#[allow(clippy::too_many_arguments)]
pub fn jet_plan(
    world: &World,
    content: &Content,
    player: PlayerId,
    players: usize,
    me: WormId,
    jet: WeaponId,
    spot: Vec2Fx,
    spent: &mut u64,
    budget: u64,
) -> Option<Vec<Step>> {
    let start = world.worms.get(me)?;
    let dir = if spot.x < start.pos.x { -1 } else { 1 };
    let hp = start.health;
    let tx = spot.x.floor_int() as i32;
    for &up in &UP_TICKS {
        for &side in &SIDE_TICKS {
            if *spent >= budget {
                return None;
            }
            let steps = flight(jet, dir, up, side);
            let mut sim = world.clone();
            let mut exec = Executor::new(steps.clone());
            let mut flew = false;
            let mut landed = None;
            for _ in 0..FLIGHT_TICKS {
                let mut input = TickInput::empty(sim.tick, players);
                if let Some(slot) = input.players.get_mut(player.0 as usize) {
                    if !exec.is_done() {
                        *slot = exec.next(&sim, me);
                    }
                }
                sim.step(&input, content);
                sim.events.drain().for_each(drop);
                *spent += 1;
                let Some(w) = sim.worms.get(me) else { break };
                if w.motion.mode == MovementMode::Jetpack {
                    flew = true;
                }
                if !w.is_alive() || sim.active.is_none_or(|a| a.worm != me) {
                    break;
                }
                if flew && exec.is_done() && w.motion.mode == MovementMode::Walk {
                    landed = Some((w.pos, w.health));
                    break;
                }
            }
            if let Some((pos, health)) = landed {
                let x = pos.x.floor_int() as i32;
                if (x - tx).abs() <= LAND_WITHIN && health >= hp {
                    return Some(steps);
                }
            }
        }
    }
    None
}

/// A teleport target (a standing spot's centre) from which the best filtered shot is worth
/// at least `min`, scanning the map every 64 px; the best such spot.
pub fn teleport_target(
    world: &World,
    content: &Content,
    me: WormId,
    shots: &[Shot],
    wind: bool,
    min: Fx,
) -> Option<IVec2> {
    let w = world.terrain.width() as i32;
    let h = world.terrain.height() as i32;
    (1..w / 64)
        .filter_map(|k| stand_at(world, k * 64, 0, h))
        .map(|at| (value_at(world, content, me, shots, at, wind), at))
        .filter(|(v, _)| *v >= min)
        .max_by_key(|(v, _)| *v)
        .map(|(_, at)| IVec2::new(at.x.floor_int() as i32, at.y.floor_int() as i32))
}

/// Driving (#275): how long the candidate drives hold their controls, ticks.
const DRIVE_TICKS: [u32; 4] = [30, 60, 110, 170];
/// Ticks after a drive for the vehicle to come to rest before it's judged.
const DRIVE_SETTLE: u32 = 90;

/// The open-loop drives tried for a vehicle that moves like `m`: left and right for each of
/// [`DRIVE_TICKS`], with the kind's "up" control where it has one (a walker's jump, a
/// helicopter's climb, a submarine's rise or dive).
pub fn drive_plans(m: &tt_content::vehicle::Movement<Fx>) -> Vec<Vec<Step>> {
    use tt_content::vehicle::Movement as M;
    let extras: &[Buttons] = match m {
        M::Rotor { .. } => &[Buttons::V_UP],
        M::Walker { .. } => &[Buttons::empty(), Buttons::JUMP],
        M::Submarine { .. } => &[Buttons::empty(), Buttons::V_UP, Buttons::V_DOWN],
        _ => &[Buttons::empty()],
    };
    let mut out = Vec::new();
    for &t in &DRIVE_TICKS {
        for dir in [Buttons::LEFT, Buttons::RIGHT] {
            for &x in extras {
                // Then wait for it to come to rest, so the live AI judges its shot from where
                // the forward model did.
                out.push(vec![Step::Hold(dir | x, t), Step::Wait(DRIVE_SETTLE)]);
            }
        }
    }
    out
}

/// Every safe end of [`drive_plans`] for the vehicle `me` rides, played on clones of
/// `world` (the forward model): `(filter value of the best shot from there, the world after
/// the drive, the steps)`. Safe means `me` still rides the same vehicle, unhurt, with the
/// hull at 90% of its health or more. Adds the ticks it simulated to `spent`, stopping at
/// `budget`.
#[allow(clippy::too_many_arguments)]
pub fn drive_ends(
    world: &World,
    content: &Content,
    player: PlayerId,
    players: usize,
    me: WormId,
    shots: &[Shot],
    wind: bool,
    spent: &mut u64,
    budget: u64,
) -> Vec<(Fx, World, Vec<Step>)> {
    let Some((vid, v)) = world.vehicle_of(me) else {
        return Vec::new();
    };
    let Some(kind) = content.vehicles.get(v.kind.0 as usize) else {
        return Vec::new();
    };
    let Some(hp) = world.worms.get(me).map(|w| w.health) else {
        return Vec::new();
    };
    let hull = v.health;
    let mut out = Vec::new();
    for steps in drive_plans(&kind.movement) {
        if *spent >= budget {
            break;
        }
        let mut sim = world.clone();
        let mut exec = Executor::new(steps.clone());
        // The steps end with the settle wait.
        while !exec.is_done() {
            let mut input = TickInput::empty(sim.tick, players);
            if let Some(slot) = input.players.get_mut(player.0 as usize) {
                *slot = exec.next(&sim, me);
            }
            sim.step(&input, content);
            sim.events.drain().for_each(drop);
            *spent += 1;
            if sim.active.is_none_or(|a| a.worm != me) {
                break;
            }
        }
        let Some(w) = sim.worms.get(me) else { continue };
        let still = sim
            .vehicle_of(me)
            .is_some_and(|(id, nv)| id == vid && nv.health * 10 >= hull * 9);
        if !w.is_alive() || w.health < hp || !still || sim.active.is_none_or(|a| a.worm != me) {
            continue;
        }
        let value = value_at(&sim, content, me, shots, w.pos, wind);
        out.push((value, sim, steps));
    }
    out
}

/// What the forward model says `me` can do from `world`: its best two filtered shots played
/// on clones with the real sim, the best score among those that fire. `None` if none fires.
/// Adds the ticks to `spent`.
#[allow(clippy::too_many_arguments)]
pub fn forward_value(
    world: &World,
    content: &Content,
    player: PlayerId,
    players: usize,
    me: WormId,
    shots: &[Shot],
    wind: bool,
    spent: &mut u64,
) -> Option<Fx> {
    let at = world.worms.get(me)?.pos;
    let mut ranked: Vec<(Fx, &Shot)> = shots
        .iter()
        .map(|s| (search::estimate_from(world, content, me, at, s, wind), s))
        .collect();
    ranked.sort_by_key(|r| core::cmp::Reverse(r.0));
    ranked
        .iter()
        .take(2)
        .filter_map(|(_, s)| {
            let (score, ticks, fired) = search::simulate(world, content, player, players, me, s);
            *spent += ticks;
            fired.then_some(score)
        })
        .max()
}

/// Rope (#273): aim angles tried, degrees up from level, toward the spot.
const ROPE_AIMS: [i16; 2] = [60, 75];
/// Climb ticks tried first (a shorter rope swings higher), then swing ticks toward the spot.
const ROPE_CLIMB: [u32; 3] = [40, 80, 120];
const ROPE_SWING: [u32; 3] = [20, 40, 70];
/// Most ticks one candidate swing is played for (fire, swing, release, fly and land).
const ROPE_TICKS: u64 = 420;

/// A grappling rope the team can use now.
pub fn rope(world: &World, content: &Content, team: tt_proto::TeamId) -> Option<WeaponId> {
    tool(world, content, team, |l, _| {
        matches!(l, LaunchKind::Movement(MovementSpec::Rope { .. }))
    })
}

/// The steps of one rope swing toward `dir`: select, face, aim up at `aim` degrees, fire,
/// climb for `climb` ticks (so the swing rises), swing for `swing`, then let go with Jump.
/// Open-loop, so the lockstep input delay doesn't change it (§9.4).
fn swing(rope: WeaponId, dir: i32, aim: i16, swing: u32, climb: u32) -> Vec<Step> {
    let across = if dir < 0 {
        Buttons::LEFT
    } else {
        Buttons::RIGHT
    };
    let mut s = vec![
        Step::Cmd(Command::SelectWeapon { weapon: rope }),
        Step::Face(dir),
        Step::Cmd(Command::SetAim {
            angle: tt_proto::AimAngle(aim * 100),
        }),
        Step::Hold(Buttons::FIRE, 1),
    ];
    if climb > 0 {
        s.push(Step::Hold(Buttons::UP, climb));
    }
    s.push(Step::Hold(across, swing));
    s.push(Step::Hold(Buttons::JUMP, 1));
    s
}

/// A rope swing that lands `me` unhurt within [`LAND_WITHIN`] px of `spot`, found like
/// [`jet_plan`]: each candidate played on a clone of `world` with the real sim. Adds the
/// ticks it simulated to `spent` and stops once that reaches `budget`.
#[allow(clippy::too_many_arguments)]
pub fn rope_plan(
    world: &World,
    content: &Content,
    player: PlayerId,
    players: usize,
    me: WormId,
    rope: WeaponId,
    spot: Vec2Fx,
    spent: &mut u64,
    budget: u64,
) -> Option<Vec<Step>> {
    let start = world.worms.get(me)?;
    let dir = if spot.x < start.pos.x { -1 } else { 1 };
    let hp = start.health;
    let tx = spot.x.floor_int() as i32;
    for &aim in &ROPE_AIMS {
        for &cl in &ROPE_CLIMB {
            for &sw in &ROPE_SWING {
                if *spent >= budget {
                    return None;
                }
                let steps = swing(rope, dir, aim, sw, cl);
                let mut sim = world.clone();
                let mut exec = Executor::new(steps.clone());
                let mut roped = false;
                let mut landed = None;
                for _ in 0..ROPE_TICKS {
                    let mut input = TickInput::empty(sim.tick, players);
                    if let Some(slot) = input.players.get_mut(player.0 as usize) {
                        if !exec.is_done() {
                            *slot = exec.next(&sim, me);
                        }
                    }
                    sim.step(&input, content);
                    sim.events.drain().for_each(drop);
                    *spent += 1;
                    let Some(w) = sim.worms.get(me) else { break };
                    if w.motion.mode == MovementMode::Rope {
                        roped = true;
                    }
                    if !w.is_alive() || sim.active.is_none_or(|a| a.worm != me) {
                        break;
                    }
                    if roped && exec.is_done() && w.motion.mode == MovementMode::Walk {
                        landed = Some((w.pos, w.health));
                        break;
                    }
                }
                if let Some((pos, health)) = landed {
                    let x = pos.x.floor_int() as i32;
                    if (x - tx).abs() <= LAND_WITHIN && health >= hp {
                        return Some(steps);
                    }
                }
            }
        }
    }
    None
}
