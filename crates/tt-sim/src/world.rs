//! [`World`]: the complete simulation state, and [`World::step`].

use crate::arena::Arena;
use crate::checksum::Fnv128;
use crate::entities::{Projectile, Team, Worm};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_content::Content;
use tt_fixed::Fx;
use tt_proto::{ProjectileId, SimEvent, TickInput, SIM_VERSION};
use tt_rng::Pcg64;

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
    /// Teams.
    pub teams: Vec<Team>,
    /// Worms.
    pub worms: Arena<tt_proto::WormId, Worm>,
    /// Projectiles in flight.
    pub projectiles: Arena<ProjectileId, Projectile>,
    /// Previous tick's input, for press-edge and double-tap detection (§4.4).
    pub prev_input: TickInput,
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
        let h = content.hash;
        let folded = match_seed ^ (h as u64) ^ ((h >> 64) as u64).rotate_left(17);
        World {
            sim_version: SIM_VERSION,
            tick: 0,
            rng: Pcg64::from_seed(folded),
            teams: Vec::new(),
            worms: Arena::new(),
            projectiles: Arena::new(),
            prev_input: TickInput::default(),
            events: EventQueue::default(),
            diagnostics: Diagnostics::default(),
        }
    }

    /// Advance exactly one tick (§4.1).
    pub fn step(&mut self, input: &TickInput, content: &Content) {
        let _ = content; // systems read their tables from here as they land
        let sat_before = tt_fixed::saturation_count();
        if input.tick != self.tick {
            self.diagnostics.input_tick_mismatches += 1;
        }

        // --- systems run here, in a fixed order (turn → input → movement → projectiles →
        //     terrain → damage → cleanup). Each issue adds its pass. ---

        self.prev_input.clone_from(input);
        self.tick += 1;
        let sat_after = tt_fixed::saturation_count();
        self.diagnostics.saturations += sat_after.saturating_sub(sat_before) as u64;
    }

    /// FNV-1a-128 over the canonical encoding of all state (§3.4).
    pub fn checksum(&self) -> u128 {
        let mut h = Fnv128::new();
        h.write_value(self);
        h.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities::Worm;
    use tt_fixed::Vec2Fx;
    use tt_proto::{Buttons, PlayerInput, TeamId};

    fn content() -> Content {
        Content { hash: 0x1234 }
    }

    fn populated(seed: u64) -> World {
        let mut w = World::new(seed, &content());
        for t in 0..2u8 {
            w.teams.push(Team {
                id: TeamId(t),
                palette_index: t,
            });
            for i in 0..4 {
                w.worms.insert(Worm {
                    team: TeamId(t),
                    pos: Vec2Fx::from_ints(100 + 50 * i, 200),
                    vel: Vec2Fx::ZERO,
                    health: Fx::from_int(100),
                });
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
            World::new(1, &Content { hash: 1 }).checksum(),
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
    const GOLDEN: u128 = 0xd05d_5241_b050_7e71_2bef_a1cb_6d1a_0c0a;
}
