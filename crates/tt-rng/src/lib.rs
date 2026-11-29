//! PCG64 and deterministic distributions (CLAUDE.md §3.3).
//!
//! [`Pcg64`] is the PCG XSL-RR 128/64 generator (O'Neill), bit-compatible with
//! `rand_pcg::Lcg128Xsl64`. It is plain data — part of `World` state and therefore of the
//! checksum — and every distribution here consumes a documented, value-independent-of-platform
//! number of outputs, so two peers drawing the same sequence of calls stay in lockstep.
//!
//! # Sub-streams
//! Independent systems must not share one sequence, or adding a particle effect would shift
//! weapon spread. Two derivations are provided:
//!
//! - [`Pcg64::stream`]`(domain)` is a **pure function** of the parent's state and `domain`; it
//!   does not advance the parent. Use it to derive long-lived per-system generators once (e.g.
//!   at match start) and store them in state.
//! - [`Pcg64::fork`]`(domain)` advances the parent by exactly one step and returns a child.
//!   Use it for per-event generators (one explosion's debris) so the parent's position — not
//!   how many draws the child makes — determines what happens next.
//!
//! Domains are `const u64`s defined in `tt-sim::rng_domains`.
//!
//! # Not for presentation
//! Cosmetic randomness (particles, idle animations) uses the renderer's own RNG, never one
//! that lives in `World` (CLAUDE.md §3.3).
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]
#![warn(missing_docs)]

use serde::{Deserialize, Serialize};
use tt_fixed::Fx;

const MULTIPLIER: u128 = 0x2360_ED05_1FC6_5DA4_4385_DF64_9FCC_F645;

/// PCG XSL-RR 128/64: 128-bit LCG state, 64-bit output. Period 2¹²⁸ per stream, 2¹²⁷ streams.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Pcg64 {
    state: u128,
    /// Always odd.
    increment: u128,
}

impl core::fmt::Debug for Pcg64 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "Pcg64 {{ state: {:#034x}, inc: {:#034x} }}",
            self.state, self.increment
        )
    }
}

/// SplitMix64 finalizer: a fast bijective avalanche on 64 bits.
#[inline]
const fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl Pcg64 {
    /// Seed from a 128-bit `state` and a `stream` selector (same as `rand_pcg::Pcg64::new`).
    pub const fn new(state: u128, stream: u128) -> Pcg64 {
        let increment = (stream << 1) | 1;
        let mut p = Pcg64 {
            state: state.wrapping_add(increment),
            increment,
        };
        p.step();
        p
    }

    /// Seed from a 64-bit match seed. Equal seeds give equal generators on every platform.
    pub const fn from_seed(seed: u64) -> Pcg64 {
        let lo = mix64(seed);
        let hi = mix64(seed ^ 0x9E37_79B9_7F4A_7C15);
        Pcg64::new(
            ((hi as u128) << 64) | lo as u128,
            0xA02B_DBF7_BB3C_0A7A_C28F_A16A_64AB_F96D,
        )
    }

    #[inline]
    const fn step(&mut self) {
        self.state = self
            .state
            .wrapping_mul(MULTIPLIER)
            .wrapping_add(self.increment);
    }

    /// Next 64 uniformly distributed bits. Consumes one step.
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.step();
        let s = self.state;
        let rot = (s >> 122) as u32;
        (((s >> 64) as u64) ^ (s as u64)).rotate_right(rot)
    }

    /// Next 32 bits (the high half of one `next_u64`). Consumes one step.
    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// Derive an independent generator for `domain` **without advancing `self`**.
    ///
    /// Pure: the same parent state and domain always give the same child. Different domains
    /// give different LCG increments, i.e. genuinely different streams, not offsets of one.
    pub fn stream(&self, domain: u64) -> Pcg64 {
        let s_lo = self.state as u64;
        let s_hi = (self.state >> 64) as u64;
        let d = mix64(domain ^ 0xD1B5_4A32_D192_ED03);
        let lo = mix64(s_lo ^ d);
        let hi = mix64(s_hi ^ d.rotate_left(32) ^ (self.increment as u64));
        let stream = ((mix64(d ^ 0x8CB9_2BA7_2F3D_8DD7) as u128) << 64) | d as u128;
        Pcg64::new(((hi as u128) << 64) | lo as u128, stream)
    }

    /// Advance `self` by exactly one step and derive a child for `domain`.
    ///
    /// The parent's future depends only on how many times it was forked or drawn from, never
    /// on how many values the child consumes.
    pub fn fork(&mut self, domain: u64) -> Pcg64 {
        self.step();
        self.stream(domain)
    }

    /// Canonical 32-byte encoding (little-endian state then increment), for checksums.
    pub fn to_bytes(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out[..16].copy_from_slice(&self.state.to_le_bytes());
        out[16..].copy_from_slice(&self.increment.to_le_bytes());
        out
    }

    // ------------------------------------------------------------------ distributions

    /// Uniform integer in `[0, n)`. `n == 0` returns 0 without consuming.
    ///
    /// Lemire's multiply-shift with rejection: unbiased, usually one draw; the number of draws
    /// depends only on generator output, so it is deterministic.
    #[inline]
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            return 0;
        }
        let mut m = self.next_u64() as u128 * n as u128;
        if (m as u64) < n {
            let threshold = n.wrapping_neg() % n;
            while (m as u64) < threshold {
                m = self.next_u64() as u128 * n as u128;
            }
        }
        (m >> 64) as u64
    }

    /// Uniform integer in the **inclusive** range `[lo, hi]`. Requires `lo <= hi`.
    #[inline]
    pub fn int_in(&mut self, lo: i64, hi: i64) -> i64 {
        debug_assert!(lo <= hi);
        let span = (hi as i128 - lo as i128) as u128 + 1;
        if span > u64::MAX as u128 {
            return self.next_u64() as i64; // full i64 range
        }
        (lo as i128 + self.below(span as u64) as i128) as i64
    }

    /// Uniform [`Fx`] in `[0, 1)` with full 32-bit fractional resolution. One step.
    #[inline]
    pub fn unit(&mut self) -> Fx {
        Fx::from_raw((self.next_u64() >> 32) as i64)
    }

    /// Uniform [`Fx`] in `[lo, hi)` (returns `lo` if `hi <= lo`). Exact: draws a raw value
    /// uniformly from the integer span, so there is no multiplication rounding bias.
    #[inline]
    pub fn fx_in(&mut self, lo: Fx, hi: Fx) -> Fx {
        if hi <= lo {
            return lo;
        }
        let span = (hi.raw() as i128 - lo.raw() as i128) as u64; // < 2^64
        Fx::from_raw((lo.raw() as i128 + self.below(span) as i128) as i64)
    }

    /// Symmetric triangular distribution on `(-spread, spread)`, peaked at 0 — the natural
    /// shape for aim jitter and weapon spread. Two steps.
    #[inline]
    pub fn triangular(&mut self, spread: Fx) -> Fx {
        let a = self.unit();
        let b = self.unit();
        (a - b) * spread
    }

    /// `true` with probability `p` (clamped to `[0, 1]`). One step.
    #[inline]
    pub fn chance(&mut self, p: Fx) -> bool {
        self.unit() < p
    }

    /// Uniform angle in `[0, 2π)` radians. One step.
    #[inline]
    pub fn angle(&mut self) -> Fx {
        self.unit() * Fx::TAU
    }

    /// Index drawn with probability proportional to `weights[i]` (negative weights count as 0).
    /// Returns `None` if every weight is ≤ 0. Sums in `u128`, so it never saturates.
    pub fn weighted_index(&mut self, weights: &[Fx]) -> Option<usize> {
        let w = |x: &Fx| x.raw().max(0) as u128;
        let total: u128 = weights.iter().map(w).sum();
        if total == 0 {
            return None;
        }
        let mut pick = self.below_u128(total);
        for (i, x) in weights.iter().enumerate() {
            let wi = w(x);
            if pick < wi {
                return Some(i);
            }
            pick -= wi;
        }
        None // unreachable: pick < total
    }

    /// Uniform `u128` in `[0, n)`; `n == 0` returns 0.
    fn below_u128(&mut self, n: u128) -> u128 {
        if n == 0 {
            return 0;
        }
        if n <= u64::MAX as u128 {
            return self.below(n as u64) as u128;
        }
        // Rejection on the largest multiple of n that fits.
        let zone = u128::MAX - (u128::MAX % n + 1) % n;
        loop {
            let v = ((self.next_u64() as u128) << 64) | self.next_u64() as u128;
            if v <= zone {
                return v % n;
            }
        }
    }

    /// A uniformly chosen element, or `None` if empty.
    #[inline]
    pub fn choose<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        if items.is_empty() {
            None
        } else {
            items.get(self.below(items.len() as u64) as usize)
        }
    }

    /// Fisher–Yates shuffle in place (`len - 1` draws).
    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.below(i as u64 + 1) as usize;
            items.swap(i, j);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn matches_rand_pcg_reference() {
        // Known-answer vector from rand_pcg's `test_lcg128xsl64_true_values` (Pcg64::new(42, 54)).
        let mut rng = Pcg64::new(42, 54);
        let got: [u64; 6] = core::array::from_fn(|_| rng.next_u64());
        assert_eq!(
            got,
            [
                0x86b1da1d72062b68,
                0x1304aa46c9853d39,
                0xa3670e9e0dd50358,
                0xf9090e529a7dae00,
                0xc85b9fd837996f2c,
                0x606121f8e3919196,
            ]
        );
    }

    #[test]
    fn stream_is_pure_and_domain_separated() {
        let root = Pcg64::from_seed(7);
        let before = root.clone();
        let a1 = root.stream(1);
        let a2 = root.stream(1);
        let b = root.stream(2);
        assert_eq!(root, before, "stream() must not advance the parent");
        assert_eq!(a1, a2);
        assert_ne!(a1, b);
        assert_ne!(
            a1.increment, b.increment,
            "domains must be distinct streams"
        );
    }

    #[test]
    fn fork_isolates_parent_from_child_consumption() {
        let mut p1 = Pcg64::from_seed(99);
        let mut p2 = p1.clone();
        let mut c1 = p1.fork(5);
        for _ in 0..3 {
            c1.next_u64();
        }
        let mut c2 = p2.fork(5);
        for _ in 0..1000 {
            c2.next_u64();
        }
        assert_eq!(p1.next_u64(), p2.next_u64());
    }

    #[test]
    fn adding_a_stream_does_not_shift_another() {
        // The §3.3 guarantee: deriving/using a particle stream leaves weapon spread unchanged.
        let root = Pcg64::from_seed(1234);
        let mut spread_a = root.stream(10);
        let mut particles = root.stream(11);
        for _ in 0..50 {
            particles.next_u64();
        }
        let mut spread_b = root.stream(10);
        assert_eq!(spread_a.next_u64(), spread_b.next_u64());
    }

    #[test]
    fn below_is_unbiased_on_small_n() {
        let mut rng = Pcg64::from_seed(3);
        let mut counts = [0u32; 6];
        for _ in 0..60_000 {
            counts[rng.below(6) as usize] += 1;
        }
        for c in counts {
            assert!((9_500..10_500).contains(&c), "{counts:?}");
        }
    }

    #[test]
    fn weighted_and_edge_cases() {
        let mut rng = Pcg64::from_seed(4);
        assert_eq!(rng.weighted_index(&[]), None);
        assert_eq!(rng.weighted_index(&[Fx::ZERO, -Fx::ONE]), None);
        let w = [Fx::ZERO, Fx::ONE, Fx::ZERO];
        for _ in 0..100 {
            assert_eq!(rng.weighted_index(&w), Some(1));
        }
        let mut counts = [0u32; 2];
        let w = [Fx::ONE, Fx::from_int(3)];
        for _ in 0..40_000 {
            counts[rng.weighted_index(&w).unwrap()] += 1;
        }
        assert!((9_400..10_600).contains(&counts[0]), "{counts:?}");
        // Huge weights do not saturate.
        assert!(rng.weighted_index(&[Fx::MAX, Fx::MAX, Fx::MAX]).is_some());
        assert_eq!(tt_fixed::saturation_count(), 0);
    }

    #[test]
    fn serde_roundtrip_and_bytes() {
        let mut rng = Pcg64::from_seed(5);
        rng.next_u64();
        let bytes = postcard::to_allocvec(&rng).unwrap();
        let back: Pcg64 = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(back, rng);
        assert_eq!(back.to_bytes(), rng.to_bytes());
    }

    #[test]
    fn golden_sequence() {
        // Pins from_seed + every distribution. Changing this changes the simulation.
        let mut rng = Pcg64::from_seed(0x7E44_A1F0);
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |v: i64| {
            for b in v.to_le_bytes() {
                h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        let mut items: [i64; 16] = core::array::from_fn(|i| i as i64);
        for _ in 0..1000 {
            eat(rng.next_u64() as i64);
            eat(rng.below(1000) as i64);
            eat(rng.int_in(-50, 50));
            eat(rng.unit().raw());
            eat(rng.fx_in(Fx::from_int(-3), Fx::from_int(9)).raw());
            eat(rng.triangular(Fx::from_int(5)).raw());
            eat(rng.chance(Fx::HALF) as i64);
            eat(rng.weighted_index(&[Fx::ONE, Fx::TWO, Fx::HALF]).unwrap() as i64);
            rng.shuffle(&mut items);
            eat(items[0]);
            let mut child = rng.fork(42);
            eat(child.next_u64() as i64);
            eat(rng.stream(43).next_u64() as i64);
        }
        assert_eq!(h, GOLDEN, "tt-rng output changed: got {h:#018x}");
    }

    const GOLDEN: u64 = 0x54f1_dda5_a544_b70a;

    proptest! {
        #[test]
        fn int_in_bounds(seed: u64, lo in -1000i64..1000, len in 0i64..1000) {
            let mut rng = Pcg64::from_seed(seed);
            let v = rng.int_in(lo, lo + len);
            prop_assert!(v >= lo && v <= lo + len);
        }

        #[test]
        fn fx_in_bounds(seed: u64, a: i64, b: i64) {
            let (lo, hi) = (Fx::from_raw(a.min(b)), Fx::from_raw(a.max(b)));
            let mut rng = Pcg64::from_seed(seed);
            let v = rng.fx_in(lo, hi);
            prop_assert!(v >= lo && (v < hi || lo == hi));
        }

        #[test]
        fn shuffle_is_permutation(seed: u64, n in 0usize..64) {
            let mut v: alloc_vec::Vec<usize> = (0..n).collect();
            Pcg64::from_seed(seed).shuffle(&mut v);
            v.sort_unstable();
            prop_assert_eq!(v, (0..n).collect::<alloc_vec::Vec<_>>());
        }
    }

    extern crate std;
    use std::vec as alloc_vec;
}
