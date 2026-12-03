//! The physics small bodies share: crates, objects and flames rest on the terrain, fall
//! when it goes from under them, and are lost to the sea or off the map.

use crate::World;
use tt_proto::{Fx, SimEvent, Vec2Fx};

/// Whether ground is still under a body of `radius` resting at `pos`.
pub(crate) fn supported(world: &World, pos: Vec2Fx, radius: Fx) -> bool {
    world
        .terrain
        .circle_overlaps(pos + Vec2Fx::new(Fx::ZERO, Fx::ONE), radius)
}

/// Gravity for one tick, capped at the worms' top speed.
pub(crate) fn fall(world: &World, vel: &mut Vec2Fx) {
    vel.y += world.rules.movement.gravity;
    let max = world.rules.movement.max_speed;
    let speed = vel.length();
    if speed > max {
        *vel *= max / speed;
    }
}

/// Move by `vel` for one tick, stopping at the terrain. Returns true when it lands there
/// (`vel` is then zero).
pub(crate) fn sweep(world: &World, pos: &mut Vec2Fx, vel: &mut Vec2Fx, radius: Fx) -> bool {
    let to = *pos + *vel;
    match world.terrain.swept_circle(*pos, to, radius) {
        Some(hit) => {
            *pos = hit.pos;
            *vel = Vec2Fx::ZERO;
            true
        }
        None => {
            *pos = to;
            false
        }
    }
}

/// Whether a body at `pos` has sunk (with a splash) or left the map.
pub(crate) fn lost(world: &mut World, pos: Vec2Fx) -> bool {
    let t = &world.terrain;
    let (w, h) = (
        Fx::from_int(t.width() as i32),
        Fx::from_int(t.height() as i32),
    );
    let sunk = pos.y >= t.water_level;
    if sunk {
        world.events.push(SimEvent::Splash {
            pos,
            strength: Fx::HALF,
        });
    }
    sunk || pos.y > h || pos.x < -w || pos.x > w * 2
}
