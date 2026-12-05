//! Replay playback (§15, #362): drive a [`World`] from a saved replay's input log, with
//! pause, speed, single-tick steps and seeking.
//!
//! The world steps exactly as it did in the match (`World::step` with the logged
//! `TickInput`), so playback is the same pure function the verifier runs. Seeking goes back
//! to the newest snapshot at or before the target and steps forward. Snapshots are taken
//! every [`SNAPSHOT_TICKS`] the first time playback passes them. Recorded checksums are
//! compared as the ticks go by, and the first mismatch is kept for the HUD.

use std::collections::BTreeMap;
use tt_content::Content;
use tt_proto::TickInput;
use tt_sim::World;

/// Ticks between seek snapshots: 30 s of match time.
pub const SNAPSHOT_TICKS: u64 = 1800;
/// Playback speeds, slowest first.
pub const SPEEDS: [f64; 6] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0];
/// Seconds per sim tick.
const STEP_S: f64 = 1.0 / 60.0;

/// The playback state next to the world it drives.
pub struct Playback {
    inputs: Vec<TickInput>,
    /// Last tick the replay reaches.
    pub final_tick: u64,
    expected: BTreeMap<u64, u128>,
    /// `snapshots[i]` is the world at tick `i * SNAPSHOT_TICKS`.
    snapshots: Vec<World>,
    /// Index into [`SPEEDS`].
    pub speed: usize,
    /// Stopped (single steps still work).
    pub paused: bool,
    acc: f64,
    /// First tick whose checksum differed from the recording, if any.
    pub mismatch: Option<u64>,
    /// Bookmarked ticks (F5 during the match, `.bookmarks` beside the replay).
    pub bookmarks: Vec<u64>,
    /// Every event that left a scar (#513), with its tick, as far as playback has got: a
    /// seek replaces the terrain and rebuilds its scars from these.
    scar_log: Vec<(u64, tt_proto::SimEvent)>,
    /// The last tick whose events are in `scar_log`.
    logged_to: u64,
}

impl Playback {
    /// Playback of `inputs` (one per tick from 0) from `start`, the replay's tick-0 world.
    pub fn new(
        inputs: Vec<TickInput>,
        checksums: &[(u64, u128)],
        final_tick: u64,
        final_checksum: u128,
        start: &World,
        bookmarks: Vec<u64>,
    ) -> Playback {
        let mut expected: BTreeMap<u64, u128> = checksums.iter().copied().collect();
        expected.insert(final_tick, final_checksum);
        Playback {
            final_tick: final_tick.min(inputs.len() as u64),
            inputs,
            expected,
            snapshots: vec![start.clone()],
            speed: 2,
            paused: false,
            acc: 0.0,
            mismatch: None,
            bookmarks,
            scar_log: Vec::new(),
            logged_to: 0,
        }
    }

    /// The speed multiplier.
    pub fn rate(&self) -> f64 {
        SPEEDS[self.speed]
    }

    /// Faster (`+1`) or slower (`-1`), within [`SPEEDS`].
    pub fn change_speed(&mut self, by: i32) {
        self.speed = (self.speed as i32 + by).clamp(0, SPEEDS.len() as i32 - 1) as usize;
    }

    /// Whether the replay has been played to its end.
    pub fn at_end(&self, world: &World) -> bool {
        world.tick >= self.final_tick
    }

    /// How many ticks to step for `dt` seconds of wall time at the current speed (none while
    /// paused or at the end). At most `cap`, so a slow frame can't snowball.
    pub fn due(&mut self, dt: f64, cap: u32) -> u32 {
        if self.paused {
            self.acc = 0.0;
            return 0;
        }
        self.acc += dt * self.rate();
        let n = (self.acc / STEP_S).floor().min(cap as f64);
        self.acc = (self.acc - n * STEP_S).min(STEP_S * cap as f64);
        n as u32
    }

    /// Step `world` one tick. Returns false at the end of the replay.
    pub fn step(&mut self, world: &mut World, content: &Content) -> bool {
        let t = world.tick;
        if t >= self.final_tick {
            return false;
        }
        if t.is_multiple_of(SNAPSHOT_TICKS) && self.snapshots.len() as u64 == t / SNAPSHOT_TICKS {
            self.snapshots.push(world.clone());
        }
        world.step(&self.inputs[t as usize], content);
        if world.tick > self.logged_to {
            self.logged_to = world.tick;
            let tick = world.tick;
            self.scar_log.extend(
                world
                    .events
                    .iter()
                    .filter(|e| tt_render::scars::marks(e))
                    .map(|e| (tick, e.clone())),
            );
        }
        if let Some(want) = self.expected.get(&world.tick) {
            if *want != world.checksum() && self.mismatch.is_none() {
                self.mismatch = Some(world.tick);
            }
        }
        true
    }

    /// Jump to `target` (clamped to the replay): restore the newest snapshot at or before it
    /// and step forward. Events from the skipped ticks are dropped.
    pub fn seek(&mut self, world: &mut World, content: &Content, target: u64) {
        let target = target.min(self.final_tick);
        if target != world.tick {
            let i = ((target / SNAPSHOT_TICKS) as usize).min(self.snapshots.len() - 1);
            if target < world.tick || (i as u64) * SNAPSHOT_TICKS > world.tick {
                *world = self.snapshots[i].clone();
            }
            while world.tick < target && self.step(world, content) {}
            world.events.drain().for_each(drop);
        }
        self.acc = 0.0;
    }

    /// The events that left a scar up to and including `tick` (#513), oldest first.
    pub fn scars_until(&self, tick: u64) -> Vec<tt_proto::SimEvent> {
        self.scar_log
            .iter()
            .take_while(|(t, _)| *t <= tick)
            .map(|(_, e)| e.clone())
            .collect()
    }

    /// The first bookmark after `tick`, wrapping to the first one.
    pub fn next_bookmark(&self, tick: u64) -> Option<u64> {
        let mut b = self.bookmarks.clone();
        b.sort_unstable();
        b.iter().copied().find(|&t| t > tick).or(b.first().copied())
    }
}

/// Bookmarks saved beside a replay (`<replay>.bookmarks`, one tick per line), if any.
pub fn read_bookmarks(replay: &std::path::Path) -> Vec<u64> {
    tt_ui::storage::read_to_string(&replay.with_extension("bookmarks"))
        .map(|s| s.lines().filter_map(|l| l.trim().parse().ok()).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first shipped fixture with a map: a short real match.
    fn fixture() -> (tt_replay::Replay, Content, World) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/replays");
        let bytes = std::fs::read(dir.join("hotseat-full-match.ttrp")).expect("fixture");
        let replay = tt_replay::read(&bytes[..]).expect("read");
        let base = crate::game::load_content().expect("content");
        let content = tt_replay::match_content(&replay.header, &base).expect("match content");
        let world = tt_replay::try_initial_world(&replay.header, &content).expect("world");
        (replay, content, world)
    }

    #[test]
    fn playback_matches_the_recording_and_seeks_exactly() {
        let (r, content, mut world) = fixture();
        let start = world.clone();
        let mut p = Playback::new(
            r.inputs.clone(),
            &r.checksums,
            r.final_tick,
            r.final_checksum,
            &start,
            vec![],
        );
        let end = p.final_tick.min(5000);
        while world.tick < end {
            assert!(p.step(&mut world, &content));
        }
        assert_eq!(p.mismatch, None, "plays back exactly");
        let at_end = world.checksum();
        // Back to an earlier tick and forward again: the same world.
        let mid = end / 2;
        p.seek(&mut world, &content, mid);
        assert_eq!(world.tick, mid);
        let mut fresh = start.clone();
        while fresh.tick < mid {
            fresh.step(&r.inputs[fresh.tick as usize], &content);
        }
        assert_eq!(world.checksum(), fresh.checksum(), "seeking back is exact");
        p.seek(&mut world, &content, end);
        assert_eq!(world.checksum(), at_end, "and forward again");
        // Scars (#513): every blast so far is logged once, and a seek hands back those up
        // to the target.
        let blasts = p
            .scars_until(end)
            .iter()
            .filter(|e| matches!(e, tt_proto::SimEvent::Explosion { .. }))
            .count();
        assert!(blasts > 0, "the match had blasts");
        assert!(p.scars_until(mid).len() <= p.scars_until(end).len());
        let again = p.scars_until(end).len();
        p.seek(&mut world, &content, mid);
        p.seek(&mut world, &content, end);
        assert_eq!(
            p.scars_until(end).len(),
            again,
            "re-played ticks aren't logged twice"
        );
        p.seek(&mut world, &content, 0);
        assert_eq!(world.checksum(), start.checksum());
        assert!(p.scars_until(0).is_empty());
        assert!(p.snapshots.len() as u64 >= end / SNAPSHOT_TICKS);
    }

    #[test]
    fn speed_and_pause_set_how_many_ticks_are_due() {
        let (r, _, world) = fixture();
        let mut p = Playback::new(r.inputs, &[], 10, 0, &world, vec![40, 7]);
        assert_eq!(p.due(1.0, 600), 60, "1x");
        p.change_speed(2);
        assert_eq!(p.rate(), 4.0);
        assert_eq!(p.due(0.5, 600), 120);
        p.change_speed(10);
        assert_eq!(p.rate(), 8.0, "clamped");
        assert_eq!(p.due(1.0, 100), 100, "capped per frame");
        p.paused = true;
        assert_eq!(p.due(1.0, 600), 0);
        p.change_speed(-10);
        assert_eq!(p.rate(), 0.25);
        assert_eq!(p.next_bookmark(0), Some(7));
        assert_eq!(p.next_bookmark(7), Some(40));
        assert_eq!(p.next_bookmark(40), Some(7), "wraps");
    }

    #[test]
    fn a_wrong_checksum_is_reported() {
        let (r, content, mut world) = fixture();
        let mut sums = r.checksums.clone();
        sums.retain(|(t, _)| *t > 0 && *t < 300);
        let first = sums[0].0;
        sums[0].1 ^= 1;
        let mut p = Playback::new(
            r.inputs,
            &sums,
            r.final_tick,
            r.final_checksum,
            &world,
            vec![],
        );
        while world.tick < 300 {
            p.step(&mut world, &content);
        }
        assert_eq!(p.mismatch, Some(first));
    }
}
