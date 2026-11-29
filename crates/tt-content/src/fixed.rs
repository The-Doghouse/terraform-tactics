//! Decimal → [`Fx`] conversion: the **only** float→fixed conversion in the codebase
//! (CLAUDE.md §7.1).
//!
//! # Rounding rule
//!
//! 1. The decimal text in a content file is parsed to the nearest `f64` (IEEE 754
//!    round-to-nearest-even; Rust's parser is correctly rounded on every platform).
//! 2. That `f64` is converted to Q32.32 **exactly**, rounding half-to-even on the 32nd
//!    fractional bit.
//!
//! Step 2 uses only integer operations on the `f64` bit pattern (no float arithmetic, no
//! `libm`), so the result is identical on every target and in `no_std`.

use tt_fixed::Fx;

/// Why a decimal cannot become an [`Fx`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConvError {
    /// NaN or ±infinity.
    NotFinite,
    /// Magnitude ≥ 2^31 (outside Q32.32).
    OutOfRange,
}

impl core::fmt::Display for ConvError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ConvError::NotFinite => f.write_str("not a finite number"),
            ConvError::OutOfRange => f.write_str("outside the fixed-point range ±2^31"),
        }
    }
}

/// Convert `x` to Q32.32, rounding half-to-even (see the module docs).
pub fn decimal_to_fx(x: f64) -> Result<Fx, ConvError> {
    let bits = x.to_bits();
    let negative = bits >> 63 == 1;
    let exp = ((bits >> 52) & 0x7FF) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    if exp == 0x7FF {
        return Err(ConvError::NotFinite);
    }
    // value = mant × 2^(e − 1075); subnormals use e = 1 without the implicit bit.
    let (mant, e) = if exp == 0 {
        (frac, 1)
    } else {
        (frac | (1u64 << 52), exp)
    };
    // raw = round(value × 2^32) = round(mant × 2^shift)
    let shift = e - 1075 + 32;
    let magnitude: u64 = if mant == 0 {
        0
    } else if shift >= 0 {
        // mant < 2^53, so shift ≥ 11 already exceeds 2^63.
        if shift >= 11 || (mant << shift) >= 1u64 << 63 {
            return Err(ConvError::OutOfRange);
        }
        mant << shift
    } else {
        let k = (-shift) as u32;
        if k > 54 {
            0 // < 2^-1 ulp of Q32.32 even before rounding
        } else {
            let q = mant >> k;
            let r = mant & ((1u64 << k) - 1);
            let half = 1u64 << (k - 1);
            if r > half || (r == half && q & 1 == 1) {
                q + 1
            } else {
                q
            }
        }
    };
    if magnitude >= 1u64 << 63 {
        return Err(ConvError::OutOfRange);
    }
    let raw = magnitude as i64;
    Ok(Fx::from_raw(if negative { -raw } else { raw }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: i64 = 1 << 32;

    fn raw(x: f64) -> i64 {
        decimal_to_fx(x).expect("convertible").raw()
    }

    #[test]
    fn exact_values() {
        assert_eq!(raw(0.0), 0);
        assert_eq!(raw(-0.0), 0);
        assert_eq!(raw(1.0), ONE);
        assert_eq!(raw(-1.0), -ONE);
        assert_eq!(raw(0.5), ONE / 2);
        assert_eq!(raw(44.0), 44 * ONE);
        assert_eq!(raw(-90.0), -90 * ONE);
        assert_eq!(raw(2147483647.0), 2147483647 * ONE);
    }

    #[test]
    fn rounds_half_to_even_on_the_32nd_bit() {
        let ulp = 2f64.powi(-32);
        // Exactly half an ulp: ties to even (0), and 1.5 ulp ties to 2.
        assert_eq!(raw(ulp * 0.5), 0);
        assert_eq!(raw(ulp * 1.5), 2);
        assert_eq!(raw(ulp * 2.5), 2);
        assert_eq!(raw(-ulp * 1.5), -2);
        // Just above half rounds up.
        assert_eq!(raw(ulp * 0.5000001), 1);
        // Tiny and subnormal values round to zero.
        assert_eq!(raw(1e-300), 0);
        assert_eq!(raw(f64::from_bits(1)), 0);
    }

    #[test]
    fn matches_nearest_for_typical_content_decimals() {
        // Reference: round(x × 2^32) computed independently via i128 on the exact f64 value.
        for x in [0.002, 0.6, 1.25, 45.0, 0.1, 3.3, -12.75, 1234.5678] {
            let (m, e) = {
                let b = f64::to_bits(x);
                (
                    (b & ((1 << 52) - 1)) | (1 << 52),
                    ((b >> 52) & 0x7FF) as i32 - 1075,
                )
            };
            let s = e + 32;
            let exact = (m as i128) << (64 + s); // m × 2^s with 64 extra fraction bits
            let q = exact >> 64;
            let r = exact & ((1i128 << 64) - 1);
            let half = 1i128 << 63;
            let want = if r > half || (r == half && q & 1 == 1) {
                q + 1
            } else {
                q
            };
            assert_eq!(raw(x.abs()) as i128, want, "{x}");
        }
    }

    #[test]
    fn rejects_out_of_range() {
        assert_eq!(decimal_to_fx(f64::NAN), Err(ConvError::NotFinite));
        assert_eq!(decimal_to_fx(f64::INFINITY), Err(ConvError::NotFinite));
        assert_eq!(decimal_to_fx(2147483648.0), Err(ConvError::OutOfRange));
        assert_eq!(decimal_to_fx(-1e20), Err(ConvError::OutOfRange));
    }
}
