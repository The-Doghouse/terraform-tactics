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
const UP_TICKS: [u32; 3] = [20, 40, 60];
const SIDE_TICKS: [u32; 4] = [10, 25, 45, 70];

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
    shots
        .iter()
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
        // Engage and thrust in one hold: a separate FIRE tap would end with an idle
        // release tick, and a jetpack on the ground with no thrust lands at once. FIRE only
        // acts on the press, so holding it through the climb is harmless.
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
