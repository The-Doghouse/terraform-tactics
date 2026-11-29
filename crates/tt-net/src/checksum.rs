//! Checksum exchange (§3.4): compare every peer's `World::checksum` per tick.

use std::collections::BTreeMap;
use tt_proto::PlayerId;

/// How many reported ticks to remember. Checksums arrive in tick order per player, so a
/// tick this far behind the newest can only be waiting on a dropped player.
pub const WINDOW: usize = 1024;

/// A checksum disagreement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Desync {
    /// The tick.
    pub tick: u64,
    /// Every player's reported checksum at that tick (`None` = not reported yet).
    pub values: Vec<Option<u128>>,
}

/// Collects per-player checksums and reports the first disagreement at each tick.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChecksumBook {
    players: usize,
    ticks: BTreeMap<u64, Vec<Option<u128>>>,
    desynced: Option<u64>,
}

impl ChecksumBook {
    /// For `players` players.
    pub fn new(players: usize) -> Self {
        ChecksumBook {
            players,
            ticks: BTreeMap::new(),
            desynced: None,
        }
    }

    /// First tick found to disagree, if any.
    pub fn first_desync(&self) -> Option<u64> {
        self.desynced
    }

    /// Record `player`'s checksum at `tick`. Returns a [`Desync`] the first time two reports
    /// for a tick differ (later reports for an already-desynced tick are ignored). A player
    /// reporting the same tick twice keeps its first value.
    pub fn record(&mut self, player: PlayerId, tick: u64, value: u128) -> Option<Desync> {
        let p = player.0 as usize;
        if p >= self.players {
            return None;
        }
        let row = self
            .ticks
            .entry(tick)
            .or_insert_with(|| vec![None; self.players]);
        if row[p].is_some() {
            return None;
        }
        row[p] = Some(value);
        let mismatch = row.iter().flatten().any(|&v| v != value);
        let complete = row.iter().all(Option::is_some);
        let out = mismatch.then(|| Desync {
            tick,
            values: row.clone(),
        });
        if mismatch {
            // Keep the row out of further comparisons; remember the earliest bad tick.
            self.ticks.remove(&tick);
            self.desynced = Some(self.desynced.map_or(tick, |d| d.min(tick)));
        } else if complete {
            self.ticks.remove(&tick);
        }
        while self.ticks.len() > WINDOW {
            self.ticks.pop_first();
        }
        out
    }

    /// Ticks still waiting for some player's checksum.
    pub fn pending(&self) -> usize {
        self.ticks.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agreeing_reports_clear_and_disagreement_reports_once() {
        let mut b = ChecksumBook::new(3);
        for p in 0..3u8 {
            assert_eq!(b.record(PlayerId(p), 30, 7), None);
        }
        assert_eq!(b.pending(), 0);
        assert_eq!(b.record(PlayerId(0), 60, 1), None);
        let d = b.record(PlayerId(2), 60, 2).expect("desync");
        assert_eq!(d.tick, 60);
        assert_eq!(d.values, [Some(1), None, Some(2)]);
        // The late third report for the same tick is not a second desync.
        assert_eq!(b.record(PlayerId(1), 60, 1), None);
        assert_eq!(b.first_desync(), Some(60));
    }

    #[test]
    fn duplicates_and_unknown_players_are_ignored_and_memory_is_bounded() {
        let mut b = ChecksumBook::new(2);
        assert_eq!(b.record(PlayerId(0), 1, 5), None);
        assert_eq!(b.record(PlayerId(0), 1, 6), None, "first value kept");
        assert_eq!(b.record(PlayerId(9), 1, 6), None);
        for t in 0..(WINDOW as u64 * 2) {
            b.record(PlayerId(0), 100 + t, t as u128);
        }
        assert_eq!(b.pending(), WINDOW);
    }
}
