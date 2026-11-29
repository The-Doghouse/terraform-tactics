//! The [`Fx`] Q32.32 scalar.

use crate::saturation::record;
use core::fmt;
use core::iter::Sum;
use core::ops::{Add, AddAssign, Div, DivAssign, Mul, MulAssign, Neg, Sub, SubAssign};
use serde::{Deserialize, Serialize};

/// Number of fractional bits.
pub(crate) const FRAC_BITS: u32 = 32;
const ONE_RAW: i64 = 1 << FRAC_BITS;
const FRAC_MASK: i64 = ONE_RAW - 1;

/// A Q32.32 fixed-point number: 32 integer bits (signed) and 32 fractional bits in an `i64`.
///
/// Resolution is 2⁻³² ≈ 2.3e-10; range is ±2,147,483,648.
///
/// # Semantics
/// - `+ - * /` and negation **saturate** to [`Fx::MIN`]/[`Fx::MAX`] instead of wrapping, and
///   each saturation increments the process-wide counter ([`crate::saturation_count`]).
/// - Multiplication rounds to nearest (ties toward +∞); division truncates toward zero.
/// - Division by zero saturates toward the sign of the dividend (`0 / 0 == 0`) and counts as a
///   saturation; it never panics.
/// - Serializes as its raw `i64` (CLAUDE.md §3.1), never as a decimal string.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
#[repr(transparent)]
pub struct Fx(i64);

impl Fx {
    /// 0.
    pub const ZERO: Fx = Fx(0);
    /// 1.
    pub const ONE: Fx = Fx(ONE_RAW);
    /// -1.
    pub const NEG_ONE: Fx = Fx(-ONE_RAW);
    /// 0.5.
    pub const HALF: Fx = Fx(ONE_RAW / 2);
    /// 2.
    pub const TWO: Fx = Fx(ONE_RAW * 2);
    /// Largest representable value (≈ 2147483647.99999999977).
    pub const MAX: Fx = Fx(i64::MAX);
    /// Smallest representable value (-2147483648).
    pub const MIN: Fx = Fx(i64::MIN);
    /// Smallest positive value, 2⁻³².
    pub const EPSILON: Fx = Fx(1);
    /// π, correctly rounded.
    pub const PI: Fx = Fx(13_493_037_705);
    /// 2π, correctly rounded.
    pub const TAU: Fx = Fx(26_986_075_409);
    /// π/2, correctly rounded.
    pub const FRAC_PI_2: Fx = Fx(6_746_518_852);
    /// π/180 (radians per degree), correctly rounded.
    pub const RAD_PER_DEG: Fx = Fx(74_961_321);
    /// 180/π (degrees per radian), correctly rounded.
    pub const DEG_PER_RAD: Fx = Fx(246_083_499_208);

    // ----------------------------------------------------------------- construction

    /// Wraps a raw Q32.32 bit pattern.
    #[inline]
    pub const fn from_raw(raw: i64) -> Fx {
        Fx(raw)
    }

    /// The raw Q32.32 bit pattern. This is the canonical encoding for checksums and the wire.
    #[inline]
    pub const fn raw(self) -> i64 {
        self.0
    }

    /// Exact conversion from an `i32` (always representable).
    #[inline]
    pub const fn from_int(v: i32) -> Fx {
        Fx((v as i64) << FRAC_BITS)
    }

    /// Conversion from an `i64`, saturating if `v` is outside the `i32` range.
    #[inline]
    pub fn from_i64(v: i64) -> Fx {
        if v > i32::MAX as i64 {
            record();
            Fx::MAX
        } else if v < i32::MIN as i64 {
            record();
            Fx::MIN
        } else {
            Fx(v << FRAC_BITS)
        }
    }

    /// `num / den` as a fixed-point value (truncated toward zero, saturating).
    ///
    /// The integer-only way to write a non-integral constant: `Fx::from_ratio(3, 4) == 0.75`.
    #[inline]
    pub fn from_ratio(num: i64, den: i64) -> Fx {
        div_raw((num as i128) << FRAC_BITS, den as i128)
    }

    // ----------------------------------------------------------------- rounding

    /// Largest integer ≤ `self`, as an `i32`-range integer.
    #[inline]
    pub const fn floor_int(self) -> i64 {
        self.0 >> FRAC_BITS
    }

    /// Smallest integer ≥ `self`.
    #[inline]
    pub const fn ceil_int(self) -> i64 {
        // (raw + FRAC_MASK) >> 32 without overflow at the top of the range.
        (self.0 >> FRAC_BITS) + ((self.0 & FRAC_MASK != 0) as i64)
    }

    /// Nearest integer, ties toward +∞.
    #[inline]
    pub const fn round_int(self) -> i64 {
        (self.0 >> FRAC_BITS) + ((self.0 & FRAC_MASK) >= ONE_RAW / 2) as i64
    }

    /// Integer part toward zero.
    #[inline]
    pub const fn trunc_int(self) -> i64 {
        if self.0 < 0 {
            -((-(self.0 as i128) >> FRAC_BITS) as i64)
        } else {
            self.0 >> FRAC_BITS
        }
    }

    /// `floor(self)` as an `Fx`.
    #[inline]
    pub const fn floor(self) -> Fx {
        Fx(self.0 & !FRAC_MASK)
    }

    /// `ceil(self)` as an `Fx` (saturating at the top of the range).
    #[inline]
    pub fn ceil(self) -> Fx {
        if self.0 & FRAC_MASK == 0 {
            self
        } else {
            self.floor() + Fx::ONE
        }
    }

    /// Nearest integer as an `Fx`, ties toward +∞ (saturating).
    #[inline]
    pub fn round(self) -> Fx {
        (self + Fx::HALF).floor()
    }

    /// Fractional part, always in `[0, 1)`: `self - self.floor()`.
    #[inline]
    pub const fn fract(self) -> Fx {
        Fx(self.0 & FRAC_MASK)
    }

    // ----------------------------------------------------------------- misc

    /// Absolute value (saturating: `|MIN| == MAX`).
    #[inline]
    pub fn abs(self) -> Fx {
        if self.0 < 0 {
            -self
        } else {
            self
        }
    }

    /// -1, 0 or 1.
    #[inline]
    pub const fn signum(self) -> Fx {
        Fx::from_int(self.0.signum() as i32)
    }

    /// `true` if strictly negative.
    #[inline]
    pub const fn is_negative(self) -> bool {
        self.0 < 0
    }

    /// `true` if exactly zero.
    #[inline]
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }

    /// Clamp to `[lo, hi]`. Requires `lo <= hi`.
    #[inline]
    pub fn clamp(self, lo: Fx, hi: Fx) -> Fx {
        debug_assert!(lo <= hi);
        Ord::clamp(self, lo, hi)
    }

    /// Linear interpolation `self + (to - self) * t`.
    #[inline]
    pub fn lerp(self, to: Fx, t: Fx) -> Fx {
        self + (to - self) * t
    }

    /// Multiply then divide with a single rounding step, `self * num / den`, using a 128-bit
    /// intermediate (no intermediate saturation).
    #[inline]
    pub fn mul_div(self, num: Fx, den: Fx) -> Fx {
        div_raw(self.0 as i128 * num.0 as i128, den.0 as i128)
    }

    /// Square root. Negative inputs return zero (and count as a saturation). Exact: the result
    /// is `floor(sqrt(self) * 2^32) / 2^32`.
    #[inline]
    pub fn sqrt(self) -> Fx {
        if self.0 <= 0 {
            if self.0 < 0 {
                record();
            }
            return Fx::ZERO;
        }
        // sqrt(raw / 2^32) * 2^32 == sqrt(raw * 2^32)
        let r = crate::sqrt::isqrt_u128((self.0 as u128) << FRAC_BITS);
        Fx(r as i64) // r < 2^48, always fits
    }

    /// Saturating add returning whether it saturated, without touching the counter.
    #[inline]
    pub const fn overflowing_add(self, rhs: Fx) -> (Fx, bool) {
        match self.0.checked_add(rhs.0) {
            Some(v) => (Fx(v), false),
            None => (if rhs.0 > 0 { Fx::MAX } else { Fx::MIN }, true),
        }
    }

    /// Saturating multiply returning whether it saturated, without touching the counter.
    #[inline]
    pub const fn overflowing_mul(self, rhs: Fx) -> (Fx, bool) {
        let p = self.0 as i128 * rhs.0 as i128;
        // Round to nearest, ties toward +inf. Cannot overflow i128: |p| <= 2^126.
        let r = (p + (1i128 << (FRAC_BITS - 1))) >> FRAC_BITS;
        clamp_i128(r)
    }

    /// Convert degrees to radians.
    #[inline]
    pub fn deg_to_rad(self) -> Fx {
        self * Fx::RAD_PER_DEG
    }

    /// Convert radians to degrees.
    #[inline]
    pub fn rad_to_deg(self) -> Fx {
        self * Fx::DEG_PER_RAD
    }
}

#[inline]
const fn clamp_i128(r: i128) -> (Fx, bool) {
    if r > i64::MAX as i128 {
        (Fx::MAX, true)
    } else if r < i64::MIN as i128 {
        (Fx::MIN, true)
    } else {
        (Fx(r as i64), false)
    }
}

/// `n / d` where `n` is already scaled by 2^32, truncating, saturating.
#[inline]
fn div_raw(n: i128, d: i128) -> Fx {
    if d == 0 {
        record();
        return match n.signum() {
            1 => Fx::MAX,
            -1 => Fx::MIN,
            _ => Fx::ZERO,
        };
    }
    let (v, sat) = clamp_i128(n / d);
    if sat {
        record();
    }
    v
}

#[inline]
fn sat((v, s): (Fx, bool)) -> Fx {
    if s {
        record();
    }
    v
}

// --------------------------------------------------------------------- operators

impl Add for Fx {
    type Output = Fx;
    #[inline]
    fn add(self, rhs: Fx) -> Fx {
        sat(self.overflowing_add(rhs))
    }
}

impl Sub for Fx {
    type Output = Fx;
    #[inline]
    fn sub(self, rhs: Fx) -> Fx {
        sat(match self.0.checked_sub(rhs.0) {
            Some(v) => (Fx(v), false),
            None => (if rhs.0 < 0 { Fx::MAX } else { Fx::MIN }, true),
        })
    }
}

impl Mul for Fx {
    type Output = Fx;
    #[inline]
    fn mul(self, rhs: Fx) -> Fx {
        sat(self.overflowing_mul(rhs))
    }
}

impl Div for Fx {
    type Output = Fx;
    #[inline]
    #[allow(clippy::suspicious_arithmetic_impl)] // the shift is the Q32 rescale of the dividend
    fn div(self, rhs: Fx) -> Fx {
        div_raw((self.0 as i128) << FRAC_BITS, rhs.0 as i128)
    }
}

impl Mul<i32> for Fx {
    type Output = Fx;
    #[inline]
    fn mul(self, rhs: i32) -> Fx {
        sat(clamp_i128(self.0 as i128 * rhs as i128))
    }
}

impl Div<i32> for Fx {
    type Output = Fx;
    #[inline]
    fn div(self, rhs: i32) -> Fx {
        div_raw(self.0 as i128, rhs as i128)
    }
}

impl Neg for Fx {
    type Output = Fx;
    #[inline]
    fn neg(self) -> Fx {
        match self.0.checked_neg() {
            Some(v) => Fx(v),
            None => {
                record();
                Fx::MAX
            }
        }
    }
}

macro_rules! assign_ops {
    ($($tr:ident $m:ident $op:tt $rhs:ty),*) => {$(
        impl $tr<$rhs> for Fx {
            #[inline]
            fn $m(&mut self, rhs: $rhs) { *self = *self $op rhs; }
        }
    )*};
}
assign_ops!(AddAssign add_assign + Fx, SubAssign sub_assign - Fx, MulAssign mul_assign * Fx,
            DivAssign div_assign / Fx, MulAssign mul_assign * i32, DivAssign div_assign / i32);

impl Sum for Fx {
    fn sum<I: Iterator<Item = Fx>>(iter: I) -> Fx {
        iter.fold(Fx::ZERO, |a, b| a + b)
    }
}

impl From<i32> for Fx {
    #[inline]
    fn from(v: i32) -> Fx {
        Fx::from_int(v)
    }
}

// --------------------------------------------------------------------- formatting

impl fmt::Display for Fx {
    /// Exact decimal rendering (integer-only). Precision defaults to 6 places, truncated;
    /// `{:.N}` selects up to 10 places.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let places = f.precision().unwrap_or(6).min(10);
        let neg = self.0 < 0;
        let mag = (self.0 as i128).unsigned_abs();
        let int = mag >> FRAC_BITS;
        let frac = mag & FRAC_MASK as u128;
        let scale = 10u128.pow(places as u32);
        let digits = (frac * scale) >> FRAC_BITS; // truncated
        if neg {
            f.write_str("-")?;
        }
        if places == 0 {
            write!(f, "{int}")
        } else {
            write!(f, "{int}.{digits:0width$}", width = places)
        }
    }
}

impl fmt::Debug for Fx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fx({self:.10})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Reference: exact rational a/2^32 arithmetic in i128.
    fn ref_mul(a: i64, b: i64) -> i128 {
        (a as i128 * b as i128 + (1i128 << 31)) >> 32
    }

    fn clamp(v: i128) -> i64 {
        v.clamp(i64::MIN as i128, i64::MAX as i128) as i64
    }

    #[test]
    fn constants() {
        assert_eq!(Fx::from_int(3) / Fx::from_int(4), Fx::from_ratio(3, 4));
        assert_eq!(Fx::HALF + Fx::HALF, Fx::ONE);
        assert_eq!(Fx::FRAC_PI_2 * 2 - Fx::PI, Fx::from_raw(-1)); // PI rounded up, PI/2 down
        assert!((Fx::from_int(180) * Fx::RAD_PER_DEG - Fx::PI).abs().raw() <= 180);
    }

    #[test]
    fn rounding_helpers() {
        let x = Fx::from_ratio(-5, 2); // -2.5
        assert_eq!(x.floor_int(), -3);
        assert_eq!(x.ceil_int(), -2);
        assert_eq!(x.round_int(), -2); // ties toward +inf
        assert_eq!(x.trunc_int(), -2);
        assert_eq!(x.fract(), Fx::HALF);
        assert_eq!(Fx::from_ratio(7, 2).round_int(), 4);
        assert_eq!(Fx::MAX.ceil_int(), i32::MAX as i64 + 1);
        assert_eq!(Fx::MIN.trunc_int(), i32::MIN as i64);
    }

    #[test]
    fn saturation_is_counted() {
        let before = crate::saturation_count();
        assert_eq!(Fx::MAX + Fx::ONE, Fx::MAX);
        assert_eq!(Fx::MIN - Fx::ONE, Fx::MIN);
        assert_eq!(Fx::MAX * Fx::TWO, Fx::MAX);
        assert_eq!(-Fx::MIN, Fx::MAX);
        assert_eq!(Fx::ONE / Fx::ZERO, Fx::MAX);
        assert_eq!(-Fx::ONE / Fx::ZERO, Fx::MIN);
        assert_eq!(Fx::ZERO / Fx::ZERO, Fx::ZERO);
        assert_eq!(Fx::from_i64(1 << 40), Fx::MAX);
        // Counter is process-global and other tests run in parallel, so only check a lower bound.
        assert!(crate::saturation_count() >= before + 8);
    }

    #[test]
    fn display() {
        extern crate std;
        use std::format;
        assert_eq!(format!("{}", Fx::from_ratio(-3, 2)), "-1.500000");
        assert_eq!(format!("{:.3}", Fx::PI), "3.141");
        assert_eq!(format!("{:.0}", Fx::from_int(-7)), "-7");
        assert_eq!(format!("{:?}", Fx::ONE), "Fx(1.0000000000)");
        assert_eq!(format!("{}", Fx::MIN), "-2147483648.000000");
    }

    #[test]
    fn serde_is_raw_i64() {
        let v = Fx::from_ratio(1, 3);
        assert_eq!(serde_json::to_string(&v).unwrap(), v.raw().to_string());
        let bytes = postcard::to_allocvec(&v).unwrap();
        assert_eq!(postcard::from_bytes::<Fx>(&bytes).unwrap(), v);
    }

    proptest! {
        #[test]
        fn add_matches_reference(a: i64, b: i64) {
            prop_assert_eq!((Fx(a) + Fx(b)).0, clamp(a as i128 + b as i128));
            prop_assert_eq!((Fx(a) - Fx(b)).0, clamp(a as i128 - b as i128));
        }

        #[test]
        fn mul_matches_reference(a: i64, b: i64) {
            prop_assert_eq!((Fx(a) * Fx(b)).0, clamp(ref_mul(a, b)));
        }

        #[test]
        fn div_matches_reference(a: i64, b in any::<i64>().prop_filter("nonzero", |b| *b != 0)) {
            prop_assert_eq!((Fx(a) / Fx(b)).0, clamp(((a as i128) << 32) / b as i128));
        }

        #[test]
        fn mul_is_commutative(a: i64, b: i64) {
            prop_assert_eq!(Fx(a) * Fx(b), Fx(b) * Fx(a));
        }

        #[test]
        fn int_mul_div_roundtrip(a in -1_000_000i32..1_000_000, b in -1000i32..1000) {
            let x = Fx::from_int(a);
            prop_assert_eq!(x * b, Fx::from_int(a * b));
            if b != 0 {
                prop_assert_eq!((x * b) / b, x);
            }
        }

        #[test]
        fn floor_fract_decompose(a: i64) {
            prop_assert_eq!(Fx(a).floor().0 + Fx(a).fract().0, a);
        }

        #[test]
        fn sqrt_exact(a in 0i64..i64::MAX) {
            let r = Fx(a).sqrt().0 as i128;
            let n = (a as i128) << 32;
            prop_assert!(r * r <= n && (r + 1) * (r + 1) > n);
        }
    }
}
