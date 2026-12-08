//! Hidden interiors (#649): every room of a map structure sits behind its facade until a
//! mole is inside, then the facade fades and the room shows (a dim back wall, a lamp's
//! glow); it closes again when nobody is in. A blast that reaches into a room opens it for
//! good. Presentation only: the sim says where the rooms are (`World::structures`) and
//! never hears of this.

use glam::Vec2;
use tt_proto::{Room, SimEvent, Structure};

/// The most rooms the terrain shader takes (the rest stay open).
pub const MAX_ROOMS: usize = 24;
/// Seconds for a facade to fade out as a mole steps in.
pub const OPEN_S: f32 = 0.3;
/// Seconds for it to close behind the last mole out.
pub const CLOSE_S: f32 = 0.6;

/// One room's state.
#[derive(Clone, Copy, Debug)]
pub struct RoomState {
    /// The room.
    pub room: Room,
    /// The material id its walls are made of (the facade's look).
    pub wall: u8,
    /// How much of the facade shows: 1 closed, 0 open.
    pub hide: f32,
    /// Opened for good by a blast.
    pub breached: bool,
    /// How its facade looks: 0 a wall with windows and doors (houses, keeps, bunkers),
    /// 1 seamless (rooms inside solid masses: igloos, tombs, temples, mine galleries),
    /// 2 portholes (pods, wrecks).
    pub style: u8,
}

/// The facade style of a structure kind (see [`RoomState::style`]).
pub fn facade_style(kind: tt_proto::StructureKind) -> u8 {
    use tt_proto::StructureKind::*;
    match kind {
        House | Keep | Adobe | Bunker => 0,
        Igloo | Pyramid | Temple | MineShaft => 1,
        Pod | Wreck => 2,
    }
}

/// Every room of the attached map.
#[derive(Clone, Debug, Default)]
pub struct Veils {
    /// The rooms, in structure order.
    pub rooms: Vec<RoomState>,
    last: Option<f32>,
}

impl Veils {
    /// Take the map's structures (at match start, restart or replay); every room closed.
    pub fn set(&mut self, structures: &[Structure]) {
        self.rooms = structures
            .iter()
            .flat_map(|s| {
                s.rooms.iter().map(|&room| RoomState {
                    room,
                    wall: s.wall.0,
                    hide: 1.0,
                    breached: false,
                    style: facade_style(s.kind),
                })
            })
            .collect();
        self.last = None;
    }

    /// Advance to `now` (seconds): rooms with a living mole inside (`moles`, world px)
    /// open, the rest close, and craters among `events` breach the rooms they reach.
    pub fn update(&mut self, events: &[SimEvent], moles: &[Vec2], now: f32) {
        let dt = self.last.map_or(1.0, |l| (now - l).clamp(0.0, 0.25));
        self.last = Some(now);
        for r in &mut self.rooms {
            for e in events {
                if let SimEvent::TerrainCarved { center, radius } = e {
                    let rr = i32::from(*radius);
                    let cx = center.x.clamp(r.room.min.x, r.room.max.x - 1);
                    let cy = center.y.clamp(r.room.min.y, r.room.max.y - 1);
                    let (dx, dy) = ((center.x - cx) as i64, (center.y - cy) as i64);
                    if dx * dx + dy * dy <= (rr as i64 + 1).pow(2) {
                        r.breached = true;
                    }
                }
            }
            let inside = moles.iter().any(|m| {
                let p = tt_proto::IVec2::new(m.x.round() as i32, m.y.round() as i32);
                r.room.contains(p, 2)
            });
            let target = if inside || r.breached { 0.0 } else { 1.0 };
            let rate = if target < r.hide { OPEN_S } else { CLOSE_S };
            let step = dt / rate;
            r.hide = if target < r.hide {
                (r.hide - step).max(target)
            } else {
                (r.hide + step).min(target)
            };
        }
    }

    /// Whether `p` (world px) is inside a room whose facade mostly shows, so what's there
    /// (a crate, a mine) stays a surprise.
    pub fn hides(&self, p: Vec2) -> bool {
        let q = tt_proto::IVec2::new(p.x.round() as i32, p.y.round() as i32);
        self.rooms
            .iter()
            .any(|r| r.hide > 0.5 && r.room.contains(q, 0))
    }

    /// The shader's view: up to [`MAX_ROOMS`] rects (min xy, max xy) and looks
    /// (hide, wall material, facade style, 0), and how many.
    pub fn uniform(&self) -> ([[f32; 4]; MAX_ROOMS], [[f32; 4]; MAX_ROOMS], u32) {
        let mut rect = [[0.0; 4]; MAX_ROOMS];
        let mut look = [[0.0; 4]; MAX_ROOMS];
        let n = self.rooms.len().min(MAX_ROOMS);
        for (i, r) in self.rooms.iter().take(n).enumerate() {
            rect[i] = [
                r.room.min.x as f32,
                r.room.min.y as f32,
                r.room.max.x as f32,
                r.room.max.y as f32,
            ];
            look[i] = [r.hide, f32::from(r.wall), f32::from(r.style), 0.0];
        }
        (rect, look, n as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_proto::{IVec2, MaterialId, StructureKind};

    fn house() -> Vec<Structure> {
        let room = Room {
            min: IVec2::new(100, 70),
            max: IVec2::new(160, 100),
        };
        vec![Structure {
            kind: StructureKind::House,
            bounds: room,
            rooms: vec![room],
            wall: MaterialId(14),
        }]
    }

    #[test]
    fn a_room_opens_while_a_mole_is_in_and_closes_after() {
        let mut v = Veils::default();
        v.set(&house());
        v.update(&[], &[Vec2::new(10.0, 99.0)], 0.0);
        assert_eq!(v.rooms[0].hide, 1.0, "closed with nobody in");
        assert!(v.hides(Vec2::new(130.0, 90.0)));
        let mut t = 0.0;
        for _ in 0..30 {
            t += 1.0 / 60.0;
            v.update(&[], &[Vec2::new(130.0, 99.0)], t);
        }
        assert_eq!(v.rooms[0].hide, 0.0, "open with a mole inside");
        assert!(!v.hides(Vec2::new(130.0, 90.0)));
        for _ in 0..60 {
            t += 1.0 / 60.0;
            v.update(&[], &[], t);
        }
        assert_eq!(v.rooms[0].hide, 1.0, "closed again");
    }

    #[test]
    fn a_blast_into_a_room_opens_it_for_good() {
        let mut v = Veils::default();
        v.set(&house());
        v.update(&[], &[], 0.0);
        let blast = SimEvent::TerrainCarved {
            center: IVec2::new(80, 85),
            radius: 25,
        };
        v.update(&[blast], &[], 0.1);
        assert!(v.rooms[0].breached);
        for k in 0..60 {
            v.update(&[], &[], 0.2 + k as f32 / 60.0);
        }
        assert_eq!(v.rooms[0].hide, 0.0);
        // A blast elsewhere breaches nothing.
        let mut w = Veils::default();
        w.set(&house());
        w.update(
            &[SimEvent::TerrainCarved {
                center: IVec2::new(20, 20),
                radius: 25,
            }],
            &[],
            0.0,
        );
        assert!(!w.rooms[0].breached);
    }
}
