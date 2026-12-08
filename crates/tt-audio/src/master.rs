//! Mixing and mastering for the music (#650): the tools a mastering engineer would reach
//! for, small enough to run on every rendered track.
//!
//! - [`loudness`]: integrated loudness in LUFS (ITU-R BS.1770-4: K-weighting, 400 ms blocks
//!   overlapping by 75%, the absolute gate at −70 LUFS and the relative gate 10 LU down).
//! - [`glue`]: a stereo-linked bus compressor, gentle (2:1), so the mix moves as one.
//! - [`limit`]: a look-ahead peak limiter to a ceiling, with no overshoot.
//! - [`master`]: the chain, to a loudness target.
//! - [`highpass`]: a 12 dB/octave high-pass, for clearing the low end out of everything
//!   that isn't the bass.
//!
//! The music is a loop, so [`glue`] and [`limit`] treat the buffer as circular: their
//! state at the end carries round to the start, and the loop stays seamless.

use crate::music::Stereo;
use crate::synth::RATE;

/// A biquad (direct form I).
#[derive(Clone, Copy)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    x: [f32; 2],
    y: [f32; 2],
}

impl Biquad {
    /// From unnormalized coefficients.
    fn new(b: [f64; 3], a: [f64; 3]) -> Biquad {
        let n = a[0];
        Biquad {
            b: [(b[0] / n) as f32, (b[1] / n) as f32, (b[2] / n) as f32],
            a: [(a[1] / n) as f32, (a[2] / n) as f32],
            x: [0.0; 2],
            y: [0.0; 2],
        }
    }

    /// A high-pass at `hz` with quality `q` (RBJ's cookbook).
    fn highpass(hz: f64, q: f64) -> Biquad {
        let w = 2.0 * std::f64::consts::PI * hz / f64::from(RATE);
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q);
        Biquad::new(
            [(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0],
            [1.0 + alpha, -2.0 * c, 1.0 - alpha],
        )
    }

    /// BS.1770's first stage at this rate: the head's high shelf.
    fn k_shelf() -> Biquad {
        let (g, q, fc) = (
            3.999_843_853_973_347,
            0.707_175_236_955_419_3,
            1_681.974_450_955_532,
        );
        let k = (std::f64::consts::PI * fc / f64::from(RATE)).tan();
        let vh = 10f64.powf(g / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        Biquad::new(
            [
                vh + vb * k / q + k * k,
                2.0 * (k * k - vh),
                vh - vb * k / q + k * k,
            ],
            [
                1.0 + k / q + k * k,
                2.0 * (k * k - 1.0),
                1.0 - k / q + k * k,
            ],
        )
    }

    /// BS.1770's second stage at this rate: the RLB high-pass.
    fn k_highpass() -> Biquad {
        let (q, fc) = (0.500_327_037_325_395_3, 38.135_470_876_139_82);
        let k = (std::f64::consts::PI * fc / f64::from(RATE)).tan();
        Biquad::new(
            [1.0, -2.0, 1.0],
            [
                1.0 + k / q + k * k,
                2.0 * (k * k - 1.0),
                1.0 - k / q + k * k,
            ],
        )
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// High-pass `buf` in place at `hz` (Butterworth, 12 dB/octave).
pub fn highpass(buf: &mut [f32], hz: f32) {
    let mut f = Biquad::highpass(f64::from(hz), std::f64::consts::FRAC_1_SQRT_2);
    for v in buf {
        *v = f.run(*v);
    }
}

/// Integrated loudness of `buf`, LUFS (BS.1770-4); −70 or less for silence.
pub fn loudness(buf: &[Stereo]) -> f32 {
    // K-weighting: the head's shelf, then the RLB high-pass (BS.1770's constants).
    let mut z: Vec<f64> = Vec::with_capacity(buf.len());
    let mut sum = 0.0f64;
    let mut filters = [0usize, 1].map(|_| (Biquad::k_shelf(), Biquad::k_highpass()));
    for s in buf {
        let mut e = 0.0f64;
        for (ch, (shelf, hp)) in filters.iter_mut().enumerate() {
            let k = hp.run(shelf.run(s[ch]));
            e += f64::from(k) * f64::from(k);
        }
        z.push(e);
    }
    // Blocks of 400 ms every 100 ms, by prefix sums.
    let block = (RATE as usize * 4) / 10;
    let hop = RATE as usize / 10;
    if z.len() < block {
        return -70.0;
    }
    let mut prefix = Vec::with_capacity(z.len() + 1);
    prefix.push(0.0f64);
    for e in &z {
        sum += e;
        prefix.push(sum);
    }
    let blocks: Vec<f64> = (0..=(z.len() - block) / hop)
        .map(|k| (prefix[k * hop + block] - prefix[k * hop]) / block as f64)
        .collect();
    let lufs = |m: f64| -0.691 + 10.0 * m.max(1e-20).log10();
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    let above: Vec<f64> = blocks
        .iter()
        .copied()
        .filter(|&m| lufs(m) > -70.0)
        .collect();
    if above.is_empty() {
        return -70.0;
    }
    let gate = lufs(mean(&above)) - 10.0;
    let kept: Vec<f64> = above.into_iter().filter(|&m| lufs(m) > gate).collect();
    lufs(mean(&kept)) as f32
}

/// The loudness of the loudest 400 ms of a mono sound as heard centred in stereo, LUFS
/// (BS.1770's momentary loudness, its maximum; a sound shorter than the window is
/// measured over the window). How one-shot effects are matched (#651).
pub fn loudest_400ms(mono: &[f32]) -> f32 {
    let (mut shelf, mut hp) = (Biquad::k_shelf(), Biquad::k_highpass());
    let block = (RATE as usize * 4) / 10;
    let hop = RATE as usize / 20;
    let mut prefix = Vec::with_capacity(mono.len().max(block) + 1);
    prefix.push(0.0f64);
    let mut sum = 0.0f64;
    for i in 0..mono.len().max(block) {
        let x = mono.get(i).copied().unwrap_or(0.0);
        let k = f64::from(hp.run(shelf.run(x)));
        sum += 2.0 * k * k;
        prefix.push(sum);
    }
    let n = prefix.len() - 1;
    let mut best = 0.0f64;
    let mut at = 0;
    while at + block <= n {
        best = best.max((prefix[at + block] - prefix[at]) / block as f64);
        at += hop;
    }
    (-0.691 + 10.0 * best.max(1e-20).log10()) as f32
}

/// The highest sample of either channel.
pub fn peak(buf: &[Stereo]) -> f32 {
    buf.iter()
        .fold(0.0f32, |m, s| m.max(s[0].abs()).max(s[1].abs()))
}

/// Scale `buf` by `gain`.
fn scale(buf: &mut [Stereo], gain: f32) {
    for s in buf {
        s[0] *= gain;
        s[1] *= gain;
    }
}

/// A stereo-linked bus compressor over a loop: `ratio`:1 above `threshold_db` (dBFS of
/// the detector, an RMS-like level over `attack_s`/`release_s`), and no make-up gain
/// ([`master`] sets the level after). The loop runs through twice and the second pass is
/// applied, so the detector's state at the end carries round to the start.
pub fn glue(buf: &mut [Stereo], threshold_db: f32, ratio: f32, attack_s: f32, release_s: f32) {
    let n = buf.len();
    if n == 0 {
        return;
    }
    let coef = |s: f32| 1.0 - (-1.0 / (s * RATE as f32)).exp();
    let (att, rel) = (coef(attack_s), coef(release_s));
    let slope = 1.0 - 1.0 / ratio.max(1.0);
    let mut env = 0.0f32;
    let mut gains = vec![1.0f32; n];
    for pass in 0..2 {
        for i in 0..n {
            let x2 = (buf[i][0] * buf[i][0]).max(buf[i][1] * buf[i][1]);
            env += (x2 - env) * if x2 > env { att } else { rel };
            if pass == 1 {
                let level = 10.0 * env.max(1e-12).log10();
                let over = (level - threshold_db).max(0.0);
                gains[i] = 10f32.powf(-over * slope / 20.0);
            }
        }
    }
    for (s, g) in buf.iter_mut().zip(gains) {
        s[0] *= g;
        s[1] *= g;
    }
}

/// A look-ahead peak limiter over a loop: no sample comes out above `ceiling`, the gain
/// falls over `lookahead_s` before a peak (so there's no click) and recovers over
/// `release_s`. The gain is the window's minimum need, released, then averaged over the
/// same window: every sample in an average is at most what the peak in its middle needs,
/// so nothing overshoots.
pub fn limit(buf: &mut [Stereo], ceiling: f32, lookahead_s: f32, release_s: f32) {
    let n = buf.len();
    if n == 0 {
        return;
    }
    let l = ((lookahead_s * RATE as f32) as usize).clamp(1, n / 2);
    let need: Vec<f32> = buf
        .iter()
        .map(|s| {
            let p = s[0].abs().max(s[1].abs());
            if p > ceiling {
                ceiling / p
            } else {
                1.0
            }
        })
        .collect();
    if need.iter().all(|&g| g >= 1.0) {
        return;
    }
    // The minimum over [i - l, i + l], circular (a monotonic deque over the doubled range).
    let w = 2 * l + 1;
    let mut m = vec![1.0f32; n];
    let mut dq: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    for j in 0..n + w {
        let v = need[(j + n - l) % n];
        while dq.back().is_some_and(|&k| need[(k + n - l) % n] >= v) {
            dq.pop_back();
        }
        dq.push_back(j);
        while dq.front().is_some_and(|&k| k + w <= j) {
            dq.pop_front();
        }
        if j + 1 >= w {
            // The window ending at j (positions j - w + 1 ..= j, shifted by -l) is centred
            // on sample j - w + 1.
            let centre = (j + 1 - w) % n;
            m[centre] = need[(dq[0] + n - l) % n];
        }
    }
    // Release: the gain may rise only so fast (twice round for the wrap).
    let rel = 1.0 - (-1.0 / (release_s * RATE as f32)).exp();
    // Kept as the reduction (1 − gain), which decays geometrically to nothing: as a gain
    // near 1, f32 would stall a hair under it.
    let keep = 1.0 - rel;
    let mut d = 0.0f32;
    let mut r = vec![1.0f32; n];
    for pass in 0..2 {
        for i in 0..n {
            d = (d * keep).max(1.0 - m[i]);
            if pass == 1 {
                r[i] = 1.0 - d;
            }
        }
    }
    // Average over the centred window (circular prefix sums).
    let mut prefix = vec![0.0f64; 3 * n + 1];
    for k in 0..3 * n {
        prefix[k + 1] = prefix[k] + f64::from(r[k % n]);
    }
    for (i, s) in buf.iter_mut().enumerate() {
        let a = i + n - l;
        let mean = ((prefix[a + w] - prefix[a]) / w as f64) as f32;
        s[0] = (s[0] * mean).clamp(-ceiling, ceiling);
        s[1] = (s[1] * mean).clamp(-ceiling, ceiling);
    }
}

/// The ceiling every track is limited to: −1 dBFS.
pub const CEILING: f32 = 0.891;

/// Master a loop to `target` LUFS: glue it, set its loudness, and limit it to
/// [`CEILING`]. Silence stays silent.
pub fn master(buf: &mut [Stereo], target: f32) {
    let before = loudness(buf);
    if before <= -69.0 {
        return;
    }
    // Bring it near the target first, so the compressor's threshold means the same thing
    // for every track: about 4 dB above the average level, so only the louder moments
    // are held, by 2:1.
    scale(buf, 10f32.powf((target - before) / 20.0));
    glue(buf, target + 4.0, 2.0, 0.012, 0.25);
    // The compressor took some level: set it again, then catch the peaks.
    for _ in 0..2 {
        let now = loudness(buf);
        scale(buf, 10f32.powf((target - now) / 20.0));
        limit(buf, CEILING, 0.004, 0.08);
    }
}

/// Peak-normalize a mono buffer to `to` (stings).
pub fn normalize_mono(buf: &mut [f32], to: f32) {
    let p = buf.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if p > 0.0 {
        let k = to / p;
        buf.iter_mut().for_each(|v| *v *= k);
    }
}

/// A sine at `hz` for `s` seconds, amplitude `a`, in both channels (for tests).
#[cfg(test)]
fn sine(hz: f32, s: f32, a: f32) -> Vec<Stereo> {
    (0..(s * RATE as f32) as usize)
        .map(|i| {
            let v = a * (2.0 * std::f32::consts::PI * hz * i as f32 / RATE as f32).sin();
            [v, v]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudness_matches_bs1770() {
        // BS.1770's reference: a full-scale 997 Hz sine in one channel reads −3.01 LUFS,
        // so one at −18 dBFS in both channels reads −18.0 (−21.01 each, summed).
        let a = 10f32.powf(-18.0 / 20.0);
        let l = loudness(&sine(997.0, 5.0, a));
        assert!((l - -18.0).abs() < 0.1, "{l}");
        let one: Vec<Stereo> = sine(997.0, 5.0, 1.0).iter().map(|s| [s[0], 0.0]).collect();
        assert!((loudness(&one) - -3.01).abs() < 0.1, "{}", loudness(&one));
        assert!(loudness(&vec![[0.0, 0.0]; RATE as usize * 2]) <= -69.0);
    }

    #[test]
    fn the_limiter_never_overshoots_and_leaves_quiet_audio_alone() {
        // Three seconds, so the release (0.08 s) has died away long before it wraps round.
        let mut b = sine(220.0, 3.0, 0.5);
        // A spike well over the ceiling.
        for (k, s) in b.iter_mut().enumerate().skip(20_000).take(300) {
            let v = 1.8 * (k as f32 * 0.3).sin();
            *s = [v, -v];
        }
        let quiet_before = b[18_000];
        let steps = |b: &[Stereo]| {
            b.windows(2)
                .map(|w| (w[1][0] - w[0][0]).abs())
                .fold(0.0, f32::max)
        };
        let raw_step = steps(&b);
        limit(&mut b, CEILING, 0.004, 0.08);
        assert!(peak(&b) <= CEILING + 1e-6, "{}", peak(&b));
        // Before the look-ahead reaches it, nothing changed.
        assert!((b[18_000][0] - quiet_before[0]).abs() < 1e-6);
        // The gain moved smoothly into the spike: no step bigger than the signal's own.
        assert!(steps(&b) <= raw_step, "{} > {raw_step}", steps(&b));
    }

    #[test]
    fn mastering_reaches_the_target_without_clipping() {
        // A loud, peaky mix: a tone with drum-like spikes.
        let mut b = sine(110.0, 6.0, 0.3);
        for k in 0..12 {
            for (j, s) in b
                .iter_mut()
                .skip(k * RATE as usize / 2)
                .take(2000)
                .enumerate()
            {
                let v = 2.5 * (-(j as f32) / 300.0).exp() * (j as f32 * 0.05).sin();
                s[0] += v;
                s[1] += v;
            }
        }
        master(&mut b, -16.0);
        let l = loudness(&b);
        assert!((l - -16.0).abs() < 0.7, "{l} LUFS");
        assert!(peak(&b) <= CEILING + 1e-6);
    }

    #[test]
    fn the_highpass_clears_the_low_end() {
        let mut lo: Vec<f32> = sine(40.0, 1.0, 1.0).iter().map(|s| s[0]).collect();
        let mut hi: Vec<f32> = sine(2000.0, 1.0, 1.0).iter().map(|s| s[0]).collect();
        highpass(&mut lo, 160.0);
        highpass(&mut hi, 160.0);
        let rms =
            |v: &[f32]| (v[4410..].iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        assert!(rms(&lo) < 0.08, "{}", rms(&lo));
        assert!(rms(&hi) > 0.6, "{}", rms(&hi));
    }
}
