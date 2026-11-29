//! Integer/fixed-point value noise and fractal Brownian motion.
//!
//! Lattice values come from a hash of `(seed, cell)` — no tables, no floats — and are
//! interpolated with the quintic fade `6t⁵ − 15t⁴ + 10t³` in [`Fx`]. Every function is a pure
//! function of its arguments and bit-identical on every target.
//!
//! All outputs are in `[-1, 1]` (fBm is normalized by the sum of octave amplitudes).

use tt_fixed::Fx;

/// SplitMix64 finalizer.
#[inline]
const fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Hash of a 2D lattice point.
#[inline]
fn lattice_hash(seed: u64, ix: i64, iy: i64) -> u64 {
    let a = (ix as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let b = (iy as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    mix64(seed ^ mix64(a ^ b.rotate_left(29)))
}

/// Lattice value uniformly distributed in `[-1, 1)` with 32 fractional bits.
#[inline]
fn lattice(seed: u64, ix: i64, iy: i64) -> Fx {
    // Top 33 bits → [0, 2^33), shifted to [-2^32, 2^32) raw, i.e. [-1, 1).
    Fx::from_raw((lattice_hash(seed, ix, iy) >> 31) as i64 - (1i64 << 32))
}

/// Quintic fade `6t⁵ − 15t⁴ + 10t³` for `t ∈ [0, 1]`: C² continuous at lattice points.
#[inline]
pub fn fade(t: Fx) -> Fx {
    t * t * t * (t * (t * 6 - Fx::from_int(15)) + Fx::from_int(10))
}

/// 1D value noise at `x` (lattice spacing 1). Output in `[-1, 1)`.
pub fn value_1d(seed: u64, x: Fx) -> Fx {
    let ix = x.floor_int();
    let t = fade(x.fract());
    lattice(seed, ix, 0).lerp(lattice(seed, ix + 1, 0), t)
}

/// 2D value noise at `(x, y)` (lattice spacing 1). Output in `[-1, 1)`.
pub fn value_2d(seed: u64, x: Fx, y: Fx) -> Fx {
    let (ix, iy) = (x.floor_int(), y.floor_int());
    let (tx, ty) = (fade(x.fract()), fade(y.fract()));
    let top = lattice(seed, ix, iy).lerp(lattice(seed, ix + 1, iy), tx);
    let bottom = lattice(seed, ix, iy + 1).lerp(lattice(seed, ix + 1, iy + 1), tx);
    top.lerp(bottom, ty)
}

/// Octave parameters for [`fbm_1d`] / [`ridged_1d`] / [`fbm_2d`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Octaves {
    /// Number of octaves (≥ 1; clamped to 1..=16).
    pub count: u32,
    /// Amplitude multiplier per octave ("persistence"), `(0, 1]`.
    pub gain: Fx,
}

impl Octaves {
    /// Frequency doubles every octave.
    const LACUNARITY: i32 = 2;

    fn count(self) -> u32 {
        self.count.clamp(1, 16)
    }
}

/// Per-octave seed, so octaves don't share lattice values at the origin.
#[inline]
fn octave_seed(seed: u64, o: u32) -> u64 {
    mix64(seed.wrapping_add((o as u64 + 1).wrapping_mul(0xD1B5_4A32_D192_ED03)))
}

/// Normalized sum over octaves of `amp · f(octave_seed, freq)`.
fn fractal(seed: u64, oct: Octaves, mut f: impl FnMut(u64, Fx) -> Fx) -> Fx {
    let (mut sum, mut norm) = (Fx::ZERO, Fx::ZERO);
    let (mut amp, mut freq) = (Fx::ONE, Fx::ONE);
    for o in 0..oct.count() {
        sum += f(octave_seed(seed, o), freq) * amp;
        norm += amp;
        amp *= oct.gain;
        freq *= Octaves::LACUNARITY;
    }
    if norm.is_zero() {
        Fx::ZERO
    } else {
        sum / norm
    }
}

/// 1D fractal Brownian motion: summed value-noise octaves. Output in `[-1, 1]`.
pub fn fbm_1d(seed: u64, x: Fx, oct: Octaves) -> Fx {
    fractal(seed, oct, |s, freq| value_1d(s, x * freq))
}

/// 1D ridged fBm: each octave is `2(1 − |n|)² − 1`, so zero crossings of the base noise
/// become sharp crests. Output in `[-1, 1]`.
pub fn ridged_1d(seed: u64, x: Fx, oct: Octaves) -> Fx {
    fractal(seed, oct, |s, freq| {
        let r = Fx::ONE - value_1d(s, x * freq).abs(); // [0, 1], 1 on ridges
        r * r * 2 - Fx::ONE // sharpen, back to [-1, 1]
    })
}

/// 2D fractal Brownian motion. Output in `[-1, 1]`.
pub fn fbm_2d(seed: u64, x: Fx, y: Fx, oct: Octaves) -> Fx {
    fractal(seed, oct, |s, freq| value_2d(s, x * freq, y * freq))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fx(n: i64, d: i64) -> Fx {
        Fx::from_ratio(n, d)
    }

    #[test]
    fn fade_endpoints_and_monotone() {
        assert_eq!(fade(Fx::ZERO), Fx::ZERO);
        assert_eq!(fade(Fx::ONE), Fx::ONE);
        assert_eq!(fade(Fx::HALF), Fx::HALF);
        let mut prev = Fx::ZERO;
        for i in 0..=256 {
            let v = fade(fx(i, 256));
            assert!(v >= prev);
            prev = v;
        }
    }

    #[test]
    fn noise_hits_lattice_and_is_bounded() {
        for i in -50..50 {
            let x = Fx::from_int(i);
            assert_eq!(value_1d(7, x), lattice(7, i as i64, 0));
            for j in 0..64 {
                let x = x + fx(j, 64);
                for v in [
                    value_1d(7, x),
                    value_2d(7, x, fx(j * 3, 7)),
                    fbm_1d(
                        7,
                        x,
                        Octaves {
                            count: 5,
                            gain: Fx::HALF,
                        },
                    ),
                    ridged_1d(
                        7,
                        x,
                        Octaves {
                            count: 5,
                            gain: Fx::HALF,
                        },
                    ),
                    fbm_2d(
                        7,
                        x,
                        x,
                        Octaves {
                            count: 3,
                            gain: Fx::HALF,
                        },
                    ),
                ] {
                    assert!(v >= Fx::NEG_ONE && v <= Fx::ONE, "{v:?}");
                }
            }
        }
    }

    #[test]
    fn noise_is_continuous() {
        // Adjacent samples 1/1024 apart differ by at most ~2·(15/8)/1024 (max slope of the
        // fade times the max lattice step).
        let step = fx(1, 1024);
        let limit = fx(4, 1024);
        let mut x = Fx::from_int(-3);
        let mut prev = value_1d(99, x);
        for _ in 0..8 * 1024 {
            x += step;
            let v = value_1d(99, x);
            assert!((v - prev).abs() <= limit, "jump at {x:?}");
            prev = v;
        }
    }

    #[test]
    fn seeds_differ() {
        let x = fx(12345, 100);
        assert_ne!(value_1d(1, x), value_1d(2, x));
        let o = Octaves {
            count: 4,
            gain: Fx::HALF,
        };
        assert_ne!(fbm_1d(1, x, o), fbm_1d(2, x, o));
    }

    #[test]
    fn no_saturation() {
        let before = tt_fixed::saturation_count();
        let o = Octaves {
            count: 8,
            gain: Fx::HALF,
        };
        for i in 0..2000 {
            let x = fx(i * 37 - 30000, 13);
            let _ = fbm_1d(3, x, o);
            let _ = ridged_1d(3, x, o);
            let _ = fbm_2d(3, x, -x, o);
        }
        assert_eq!(tt_fixed::saturation_count(), before);
    }
}
