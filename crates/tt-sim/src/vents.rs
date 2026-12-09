//! Geysers and lava vents (#730): set pieces that act on their own. Mapgen builds each in a
//! low rock rim and picks its schedule (`tt_mapgen::setpieces::VentPoint`); here, at every
//! turn's end (`EnvironmentalTick`), each vent counts a turn down. One turn ahead it rumbles
//! (`SimEvent::VentRumbling`, so the HUD can warn and the AI can step off), and at zero it
//! erupts (`SimEvent::VentErupted`):
//!
//! - everything present in its column ([`COLUMN_HALF`] px either side, [`COLUMN_PX`] up)
//!   is thrown straight up: moles (a fresh fling, so the first landing is free, as after a
//!   blast), objects and crates;
//! - a geyser only throws (about 150 px); a lava vent throws lower, burns each mole in the
//!   column [`LAVA_DAMAGE`] HP and leaves a blob of lava over its mouth for the liquid
//!   automaton (§8.2) to pour down the slope.
//!
//! An eruption holds the Interlude until what it threw has landed (`VentState::erupted`).
//! Integer and fixed-point only; no RNG (the schedule was rolled by mapgen).

use crate::world::World;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{DamageSource, IVec2, SimEvent};
use tt_terrain::materials as m;

/// Half the width of the column an eruption throws, px.
pub const COLUMN_HALF: i32 = 16;
/// How high above the mouth the column reaches, px.
pub const COLUMN_PX: i32 = 180;
/// HP a lava vent burns each mole in its column.
pub const LAVA_DAMAGE: i32 = 20;
/// Lava pixels a lava vent leaves over its mouth.
pub const LAVA_PIXELS: i32 = 140;

/// One vent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Vent {
    /// Its mouth, px.
    pub at: IVec2,
    /// Lava rather than water.
    pub lava: bool,
    /// Turns between eruptions.
    pub period: u8,
    /// Turn ends until the next eruption (1: it erupts at the end of this turn).
    pub countdown: u8,
}

impl Vent {
    /// Whether `p` (px) is inside this vent's column.
    pub fn covers(&self, p: IVec2) -> bool {
        (p.x - self.at.x).abs() <= COLUMN_HALF
            && p.y <= self.at.y + 6
            && p.y >= self.at.y - COLUMN_PX
    }
}

/// The map's vents (state, in the checksum).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VentState {
    /// Every vent, in placement order.
    pub vents: Vec<Vent>,
    /// A vent erupted at this turn's end: the Interlude waits for what it threw.
    pub erupted: bool,
}

impl VentState {
    /// The vents from mapgen's points.
    pub fn from_points(points: &[tt_mapgen::setpieces::VentPoint]) -> VentState {
        VentState {
            vents: points
                .iter()
                .map(|p| Vent {
                    at: p.at,
                    lava: p.lava,
                    period: p.period.max(1),
                    countdown: p.first.max(1),
                })
                .collect(),
            erupted: false,
        }
    }

    /// Vents erupting at the end of the coming turn (countdown 1), for the HUD and the AI.
    pub fn due(&self) -> impl Iterator<Item = &Vent> {
        self.vents.iter().filter(|v| v.countdown == 1)
    }
}

/// The turn's end: count down, rumble a turn ahead, erupt at zero. Returns whether any
/// vent erupted.
pub(crate) fn turn_end(world: &mut World) -> bool {
    let mut erupted = false;
    for i in 0..world.vents.vents.len() {
        let v = &mut world.vents.vents[i];
        v.countdown = v.countdown.saturating_sub(1);
        let vent = *v;
        if vent.countdown == 0 {
            world.vents.vents[i].countdown = vent.period;
            erupt(world, vent);
            erupted = true;
        }
        // Telegraph a turn ahead (also right after an eruption, if its period is 1).
        if world.vents.vents[i].countdown == 1 {
            world.events.push(SimEvent::VentRumbling {
                at: vent.at,
                lava: vent.lava,
            });
        }
    }
    world.vents.erupted |= erupted;
    erupted
}

/// Erupt `v` now.
pub fn erupt(world: &mut World, v: Vent) {
    // Lift, px/tick: a geyser throws ~150 px (v² / 2g at 0.12 px/tick²), lava ~100.
    let lift = if v.lava {
        Fx::from_int(5)
    } else {
        Fx::from_int(6)
    };
    let kick = |p: Vec2Fx| -> Vec2Fx {
        // Pushed a little out from the middle, so a mole doesn't land back in the mouth.
        let dx = p.x - Fx::from_int(v.at.x);
        let side = dx / Fx::from_int(COLUMN_HALF) * Fx::from_ratio(3, 4);
        Vec2Fx::new(side, -lift)
    };
    let px = |p: Vec2Fx| IVec2::new(p.x.floor_int() as i32, p.y.floor_int() as i32);
    let ids: Vec<_> = world
        .worms
        .iter()
        .filter(|(_, w)| w.is_present() && v.covers(px(w.pos)))
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        let Some(w) = world.worms.get_mut(id) else {
            continue;
        };
        if matches!(w.motion.mode, crate::worm::MovementMode::Riding) {
            continue; // the vehicle shields its rider
        }
        let k = kick(w.pos);
        // Cancel any fall first, so the throw is the same however it was moving.
        w.vel.y = w.vel.y.min(Fx::ZERO);
        crate::worm::knock(w, k);
        if v.lava {
            let dmg = Fx::from_int(LAVA_DAMAGE);
            crate::worm::damage(w, id, dmg, DamageSource::Environment, &mut world.events);
        }
    }
    for (_, o) in world.objects.iter_mut() {
        if v.covers(px(o.pos)) {
            o.vel = kick(o.pos);
            o.resting = false;
        }
    }
    for (_, c) in world.crates.iter_mut() {
        if v.covers(px(c.pos)) && !c.parachute {
            c.vel = kick(c.pos);
            c.resting = false;
        }
    }
    if v.lava {
        // A blob over the mouth, filled bottom-up, for the automaton to pour away.
        let mut left = LAVA_PIXELS;
        'fill: for dy in 0..24 {
            for dx in [0, -1, 1, -2, 2, -3, 3, -4, 4] {
                if left == 0 {
                    break 'fill;
                }
                let (x, y) = (v.at.x + dx, v.at.y - dy);
                if world.terrain.material_at(x, y) == m::AIR {
                    crate::liquid::pour(world, x, y, m::LAVA);
                    left -= 1;
                }
            }
        }
    }
    world.events.push(SimEvent::VentErupted {
        at: v.at,
        lava: v.lava,
    });
}
