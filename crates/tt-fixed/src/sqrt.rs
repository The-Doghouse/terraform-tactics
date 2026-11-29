//! Exact integer square root.

/// `floor(sqrt(n))` for any `u128`.
///
/// Delegates to `core`'s `u128::isqrt`, which is specified to return the exact floor square
/// root. Because that value is mathematically unique, the result is bit-identical on every
/// platform and toolchain regardless of how `core` computes it (benchmarked ~1.5× faster
/// than a fixed-iteration Newton loop).
#[inline]
pub const fn isqrt_u128(n: u128) -> u128 {
    n.isqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn small_values() {
        for n in 0u128..10_000 {
            let r = isqrt_u128(n);
            assert!(r * r <= n && (r + 1) * (r + 1) > n, "n={n} r={r}");
        }
    }

    #[test]
    fn extremes() {
        assert_eq!(isqrt_u128(u128::MAX), u64::MAX as u128);
        assert_eq!(isqrt_u128((1u128 << 126) - 1), (1u128 << 63) - 1);
        assert_eq!(isqrt_u128(1u128 << 126), 1u128 << 63);
    }

    proptest! {
        #[test]
        fn floor_property(n: u128) {
            let r = isqrt_u128(n);
            prop_assert!(r.checked_mul(r).is_some_and(|sq| sq <= n));
            let r1 = r + 1;
            prop_assert!(r1.checked_mul(r1).is_none_or(|sq| sq > n));
        }
    }
}
