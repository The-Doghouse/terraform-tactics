//! Table-driven trigonometry (CLAUDE.md §3.1). Integer-only, including table generation.
//!
//! The angle domain is divided into [`TRIG_STEPS`] = 16384 steps per turn. Only a quarter
//! wave (4097 entries, `[0, π/2]` inclusive) is stored; the other three quadrants follow by
//! symmetry. Values between steps are linearly interpolated (max error ≈ 1.8e-8).
//!
//! The table is computed at compile time by a Taylor series in Q60 `i128` arithmetic, so it is
//! identical on every host and target: there is no dependency on the platform `libm`, whose
//! `sin` is not guaranteed to be bit-identical across platforms.

use crate::scalar::Fx;

/// Steps per full turn of the sine table.
pub const TRIG_STEPS: u32 = 16384;
const QUARTER: usize = (TRIG_STEPS / 4) as usize; // 4096
const STEP_BITS: u32 = TRIG_STEPS.trailing_zeros(); // 14

const Q60: u32 = 60;
const ONE_Q60: i128 = 1 << Q60;
/// π in Q60, correctly rounded.
const PI_Q60: i128 = 3_622_009_729_038_561_421;
/// π/4 in Q60, correctly rounded.
const PI_4_Q60: i128 = 905_502_432_259_640_355;
/// 1/(2π) in Q64, correctly rounded.
const INV_TAU_Q64: i128 = 2_935_890_503_282_001_226;

/// `sin(k · π/2 / 4096)` for `k` in `0..=4096`, as raw Q32.32.
/// A `static` (not `const`) so the 32 KiB table exists once instead of being copied per use.
pub static SIN_TABLE_QUARTER: [i64; QUARTER + 1] = gen_sin_quarter();

const fn gen_sin_quarter() -> [i64; QUARTER + 1] {
    let mut t = [0i64; QUARTER + 1];
    let mut k = 0;
    while k <= QUARTER {
        // x = (π/2) · k / 4096 = π · k / 8192, in Q60.
        let x = PI_Q60 * k as i128 / (2 * QUARTER as i128);
        let x2 = (x * x) >> Q60;
        let mut term = x;
        let mut sum = x;
        let mut n: i128 = 1;
        while term != 0 {
            term = -((term * x2) >> Q60) / ((2 * n) * (2 * n + 1));
            sum += term;
            n += 1;
        }
        // Q60 → Q32, round to nearest.
        t[k] = ((sum + (1 << 27)) >> 28) as i64;
        k += 1;
    }
    t
}

/// CORDIC iterations; residual angle error ≈ 2⁻³⁶ rad, ~1/16 of Q32 resolution (2⁻³²).
const CORDIC_ITERS: usize = 36;
/// `atan(2^-i)` in Q60.
const ATAN_TABLE: [i128; CORDIC_ITERS] = gen_atan();
/// [`ATAN_TABLE`] narrowed to `i64` for the hot loop (every entry is < 2^60).
const ATAN_TABLE_64: [i64; CORDIC_ITERS] = narrow(ATAN_TABLE);

const fn narrow(t: [i128; CORDIC_ITERS]) -> [i64; CORDIC_ITERS] {
    let mut o = [0i64; CORDIC_ITERS];
    let mut i = 0;
    while i < CORDIC_ITERS {
        o[i] = t[i] as i64;
        i += 1;
    }
    o
}

const fn gen_atan() -> [i128; CORDIC_ITERS] {
    let mut t = [0i128; CORDIC_ITERS];
    t[0] = PI_4_Q60;
    let mut i = 1;
    while i < CORDIC_ITERS {
        let x = ONE_Q60 >> i;
        let x2 = (x * x) >> Q60;
        let mut pow = x;
        let mut sum = 0i128;
        let mut n: i128 = 0;
        while pow != 0 {
            let term = pow / (2 * n + 1);
            sum += if n % 2 == 0 { term } else { -term };
            pow = (pow * x2) >> Q60;
            n += 1;
        }
        t[i] = sum;
        i += 1;
    }
    t
}

/// Sine at table step `i` (any `u32`, taken modulo 16384), raw Q32.32.
#[inline]
fn sample(i: u32) -> i64 {
    let i = i & (TRIG_STEPS - 1);
    let j = (i as usize) & (QUARTER - 1);
    match i >> (STEP_BITS - 2) {
        0 => SIN_TABLE_QUARTER[j],
        1 => SIN_TABLE_QUARTER[QUARTER - j],
        2 => -SIN_TABLE_QUARTER[j],
        _ => -SIN_TABLE_QUARTER[QUARTER - j],
    }
}

/// Sine of a binary angle: `phase` is a Q0.64 fraction of a full turn.
#[inline]
fn sin_phase(phase: u64) -> Fx {
    let idx = (phase >> (64 - STEP_BITS)) as u32;
    // 32-bit interpolation weight from the next bits below the index.
    let w = ((phase >> (64 - STEP_BITS - 32)) & 0xFFFF_FFFF) as i128;
    let a = sample(idx) as i128;
    let b = sample(idx.wrapping_add(1)) as i128;
    Fx::from_raw((a + (((b - a) * w + (1 << 31)) >> 32)) as i64)
}

/// Radians → Q0.64 binary turn fraction (wrapping, exact for negative angles).
#[inline]
fn rad_to_phase(rad: Fx) -> u64 {
    // Q32 * Q64 = Q96; >> 32 gives Q64 turns. The low 64 bits are the fraction of a turn.
    ((rad.raw() as i128 * INV_TAU_Q64) >> 32) as u64
}

const QUARTER_TURN: u64 = 1 << 62;

impl Fx {
    /// Sine of `self` radians.
    #[inline]
    pub fn sin(self) -> Fx {
        sin_phase(rad_to_phase(self))
    }

    /// Cosine of `self` radians.
    #[inline]
    pub fn cos(self) -> Fx {
        sin_phase(rad_to_phase(self).wrapping_add(QUARTER_TURN))
    }

    /// `(sin, cos)` of `self` radians, sharing the phase computation.
    #[inline]
    pub fn sin_cos(self) -> (Fx, Fx) {
        let p = rad_to_phase(self);
        (sin_phase(p), sin_phase(p.wrapping_add(QUARTER_TURN)))
    }

    /// Four-quadrant arctangent of `y / x`, in radians, range `(-π, π]`. `atan2(0, 0) == 0`.
    ///
    /// Fixed-iteration CORDIC in vectoring mode on `i64`. The input vector is first normalized
    /// so its larger component has 61 significant bits, so small vectors keep full angular
    /// precision; the angle accumulates in Q60.
    pub fn atan2(y: Fx, x: Fx) -> Fx {
        let (mut xv, mut yv) = (x.raw() as i128, y.raw() as i128);
        // Exact results on the axes (straight aim must be exactly straight).
        if yv == 0 {
            return if xv >= 0 { Fx::ZERO } else { Fx::PI };
        }
        if xv == 0 {
            return if yv > 0 {
                Fx::FRAC_PI_2
            } else {
                -Fx::FRAC_PI_2
            };
        }
        // Rotate into the right half-plane; remember the π offset.
        let mut offset: i64 = 0;
        if xv < 0 {
            xv = -xv;
            yv = -yv;
            offset = if y.raw() >= 0 {
                PI_Q60 as i64
            } else {
                -(PI_Q60 as i64)
            };
        }
        // Normalize the larger component to 61 bits (angle is scale-invariant). With CORDIC
        // gain (≈1.647) and the √2 from max-norm, magnitudes stay below 2^62.3: no overflow.
        let m = xv.unsigned_abs().max(yv.unsigned_abs());
        let shift = 61 - (128 - m.leading_zeros()) as i32;
        let (mut xv, mut yv) = if shift >= 0 {
            ((xv << shift) as i64, (yv << shift) as i64)
        } else {
            ((xv >> -shift) as i64, (yv >> -shift) as i64)
        };
        let mut z: i64 = 0;
        for (i, &a) in ATAN_TABLE_64.iter().enumerate() {
            // Branchless: the rotation direction is a coin flip, so a branch would mispredict
            // ~50% of the time. `m` is 0 when yv > 0 (rotate clockwise), else -1 (negate).
            let m = -((yv <= 0) as i64);
            let (dx, dy) = (yv >> i, xv >> i);
            xv += (dx ^ m) - m;
            yv -= (dy ^ m) - m;
            z += (a ^ m) - m;
        }
        // |z| <= ~1.75·2^60 and |offset| <= π·2^60: the sum fits in i64.
        let total = z + offset;
        // Q60 → Q32, round to nearest.
        let mut r = (total + (1 << 27)) >> 28;
        // Keep the documented range (-π, π]: -π (from rounding) folds to +π.
        if r <= -Fx::PI.raw() {
            r = Fx::PI.raw();
        }
        Fx::from_raw(r)
    }

    /// Arctangent of `self`, range `(-π/2, π/2)`.
    #[inline]
    pub fn atan(self) -> Fx {
        Fx::atan2(self, Fx::ONE)
    }
}

#[cfg(test)]
#[allow(clippy::float_arithmetic, clippy::cast_precision_loss)]
mod tests {
    //! Floats appear here only as a test oracle; they never touch the implementation.
    use super::*;
    use proptest::prelude::*;

    const SCALE: f64 = 4294967296.0;

    fn to_f(x: Fx) -> f64 {
        x.raw() as f64 / SCALE
    }

    fn from_f(v: f64) -> Fx {
        Fx::from_raw((v * SCALE).round() as i64)
    }

    #[test]
    fn table_endpoints() {
        assert_eq!(SIN_TABLE_QUARTER[0], 0);
        assert_eq!(SIN_TABLE_QUARTER[QUARTER], 1 << 32);
        // Monotonic over the quarter wave.
        assert!(SIN_TABLE_QUARTER.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn table_matches_oracle() {
        for (k, &v) in SIN_TABLE_QUARTER.iter().enumerate() {
            let exact = (core::f64::consts::FRAC_PI_2 * k as f64 / QUARTER as f64).sin();
            // Table entries are correctly rounded Q32 values (allow 1 ulp for oracle error).
            assert!((v as f64 - exact * SCALE).abs() <= 1.0, "k={k}");
        }
    }

    #[test]
    fn exact_quadrants() {
        assert_eq!(Fx::ZERO.sin(), Fx::ZERO);
        assert_eq!(Fx::ZERO.cos(), Fx::ONE);
        assert!((Fx::FRAC_PI_2.sin() - Fx::ONE).abs().raw() < 16);
        assert!(Fx::PI.sin().abs().raw() < 16);
        assert!((Fx::PI.cos() + Fx::ONE).abs().raw() < 16);
    }

    #[test]
    fn atan_table_matches_oracle() {
        for (i, &v) in ATAN_TABLE.iter().enumerate() {
            let exact = (2f64.powi(-(i as i32))).atan() * (1u64 << 60) as f64;
            let tol = (exact * 4e-16).max(4.0); // f64 oracle precision vs. Q60 units
            assert!(
                ((v as f64) - exact).abs() <= tol,
                "i={i} v={v} exact={exact}"
            );
        }
    }

    #[test]
    fn atan2_axes_and_range() {
        let one = Fx::ONE;
        assert_eq!(Fx::atan2(Fx::ZERO, Fx::ZERO), Fx::ZERO);
        assert_eq!(Fx::atan2(Fx::ZERO, one), Fx::ZERO);
        assert_eq!(Fx::atan2(Fx::ZERO, -one), Fx::PI);
        assert_eq!(Fx::atan2(one, Fx::ZERO), Fx::FRAC_PI_2);
        assert_eq!(Fx::atan2(-one, Fx::ZERO), -Fx::FRAC_PI_2);
        // Extreme magnitudes keep precision.
        assert!(
            (Fx::atan2(Fx::EPSILON, Fx::EPSILON) - Fx::PI / 4)
                .abs()
                .raw()
                < 4
        );
        assert!((Fx::atan2(Fx::MAX, Fx::MAX) - Fx::PI / 4).abs().raw() < 4);
        assert!(Fx::atan2(Fx::MIN, Fx::MIN) > -Fx::PI);
    }

    proptest! {
        #[test]
        fn sin_cos_accuracy(raw in -(200i64 << 32)..(200i64 << 32)) {
            let x = Fx::from_raw(raw);
            let (s, c) = x.sin_cos();
            prop_assert!((to_f(s) - to_f(x).sin()).abs() < 3e-8);
            prop_assert!((to_f(c) - to_f(x).cos()).abs() < 3e-8);
            prop_assert_eq!(s, x.sin());
            prop_assert_eq!(c, x.cos());
        }

        #[test]
        fn atan2_accuracy(y: i64, x: i64) {
            let got = Fx::atan2(Fx::from_raw(y), Fx::from_raw(x));
            let want = (y as f64).atan2(x as f64);
            let mut err = (to_f(got) - want).abs();
            if err > core::f64::consts::PI { err = (err - core::f64::consts::TAU).abs(); }
            prop_assert!(err < 2e-9, "y={y} x={x} got={got:?} want={want}");
            prop_assert!(got > -Fx::PI && got <= Fx::PI);
        }

        #[test]
        fn atan_roundtrip(a in -1.5f64..1.5) {
            let x = from_f(a);
            let back = Fx::atan2(x.sin(), x.cos());
            prop_assert!((back - x).abs().raw() < 200);
        }
    }
}
