//! Input-delay auto-tuning (§12.1): 3 ticks by default, tuned from RTT within 2–8.
//!
//! A client's input for tick `t + delay` leaves when it reaches tick `t`, and must be at the
//! host before the host closes that tick. The host is about half an RTT ahead of the client
//! (frames take that long to arrive), and the input needs another half to travel back, so
//! the delay must cover one RTT plus a tick of slack. RTT is smoothed TCP-style
//! (RFC 6298: `srtt`, `rttvar`) and the estimate is `srtt + 2·rttvar`.
//!
//! The delay rises at once when the estimate needs it, and falls by one tick only after
//! [`LOWER_AFTER`] consecutive samples agree, so a single fast ping can't cause stalls.

/// Smallest delay, ticks.
pub const MIN_DELAY: u32 = 2;
/// Largest delay, ticks (beyond this the sim stalls instead).
pub const MAX_DELAY: u32 = 8;
/// Delay before any RTT is known.
pub const DEFAULT_DELAY: u32 = 3;
/// Consecutive lower-target samples needed to lower the delay by one tick.
pub const LOWER_AFTER: u32 = 16;

/// One tick, µs (rounded up, so a steady RTT of exactly N ticks needs N, not N + 1).
const TICK_US: u64 = 16_667;

/// Smoothed RTT and the delay it implies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelayTuner {
    /// Smoothed RTT, µs (`None` before the first sample).
    srtt: Option<u64>,
    /// RTT mean deviation, µs.
    rttvar: u64,
    delay: u32,
    lower_streak: u32,
}

impl Default for DelayTuner {
    fn default() -> Self {
        Self::new(DEFAULT_DELAY)
    }
}

impl DelayTuner {
    /// Start at `initial` ticks (clamped to the range).
    pub fn new(initial: u32) -> Self {
        DelayTuner {
            srtt: None,
            rttvar: 0,
            delay: initial.clamp(MIN_DELAY, MAX_DELAY),
            lower_streak: 0,
        }
    }

    /// Current delay, ticks.
    pub fn delay(&self) -> u32 {
        self.delay
    }

    /// Smoothed RTT, µs.
    pub fn srtt_us(&self) -> Option<u64> {
        self.srtt
    }

    /// The delay this RTT estimate calls for.
    fn target(&self) -> u32 {
        let est = self.srtt.unwrap_or(0) + 2 * self.rttvar;
        let ticks = est.div_ceil(TICK_US) + 1;
        (ticks.min(MAX_DELAY as u64) as u32).max(MIN_DELAY)
    }

    /// Feed one RTT measurement; returns the (possibly changed) delay.
    pub fn sample(&mut self, rtt_us: u64) -> u32 {
        match self.srtt {
            None => {
                self.srtt = Some(rtt_us);
                self.rttvar = rtt_us / 2;
            }
            Some(s) => {
                self.rttvar = (3 * self.rttvar + s.abs_diff(rtt_us)) / 4;
                self.srtt = Some((7 * s + rtt_us) / 8);
            }
        }
        let target = self.target();
        if target > self.delay {
            self.delay = target;
            self.lower_streak = 0;
        } else if target < self.delay {
            self.lower_streak += 1;
            if self.lower_streak >= LOWER_AFTER {
                self.delay -= 1;
                self.lower_streak = 0;
            }
        } else {
            self.lower_streak = 0;
        }
        self.delay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle(rtt_ms: u64) -> u32 {
        let mut t = DelayTuner::default();
        for _ in 0..500 {
            t.sample(rtt_ms * 1000);
        }
        t.delay()
    }

    #[test]
    fn steady_rtt_maps_to_delay_within_range() {
        assert_eq!(settle(0), MIN_DELAY);
        assert_eq!(settle(10), MIN_DELAY); // 1 tick + 1
        assert_eq!(settle(40), 4); // 3 ticks + 1
        assert_eq!(settle(100), 7);
        assert_eq!(settle(200), MAX_DELAY);
        assert_eq!(settle(2000), MAX_DELAY);
    }

    #[test]
    fn rises_at_once_falls_slowly() {
        let mut t = DelayTuner::default();
        for _ in 0..50 {
            t.sample(10_000);
        }
        assert_eq!(t.delay(), MIN_DELAY);
        // One spike raises it immediately.
        let high = t.sample(150_000);
        assert!(high > MIN_DELAY + 2, "{high}");
        // Fast samples bring it back down, but never before LOWER_AFTER samples and never
        // by more than one tick per sample.
        let mut prev = high;
        let mut first_drop = None;
        for i in 1..=400 {
            let d = t.sample(10_000);
            assert!(d <= prev && prev - d <= 1, "sample {i}: {prev} -> {d}");
            if d < prev && first_drop.is_none() {
                first_drop = Some(i);
            }
            prev = d;
        }
        assert!(first_drop.unwrap() >= LOWER_AFTER as usize);
        assert_eq!(prev, MIN_DELAY);
    }

    #[test]
    fn jitter_raises_the_delay() {
        let mut steady = DelayTuner::default();
        let mut jittery = DelayTuner::default();
        for i in 0..400u64 {
            steady.sample(40_000);
            jittery.sample(if i % 2 == 0 { 10_000 } else { 70_000 });
        }
        assert!(jittery.delay() > steady.delay());
    }
}
