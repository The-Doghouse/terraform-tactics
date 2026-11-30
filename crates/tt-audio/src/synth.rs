//! Placeholder sounds, synthesized at startup (no asset files): good enough to hear every
//! event, and replaced by recorded audio without touching anything else (cue names stay).
//!
//! Everything is mono `f32` at [`RATE`], built from noise, sines and envelopes. A tiny local
//! xorshift supplies the noise; this is presentation, never in the determinism path.

use std::f32::consts::TAU;

/// Sample rate of every synthesized sound, Hz.
pub const RATE: u32 = 44_100;

struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

fn samples(seconds: f32) -> usize {
    (seconds * RATE as f32) as usize
}

/// One-pole low-pass filtered noise with an exponential decay (explosions, splashes).
fn noise_burst(seconds: f32, decay: f32, cutoff: f32, seed: u32, gain: f32) -> Vec<f32> {
    let mut n = Noise(seed | 1);
    let a = (-TAU * cutoff / RATE as f32).exp();
    let mut lp = 0.0f32;
    (0..samples(seconds))
        .map(|i| {
            let t = i as f32 / RATE as f32;
            lp = a * lp + (1.0 - a) * n.next();
            lp * (-t * decay).exp() * gain
        })
        .collect()
}

/// A sine sweeping from `f0` to `f1` Hz with a decay (zaps, beeps, thumps).
fn sweep(seconds: f32, f0: f32, f1: f32, decay: f32, gain: f32) -> Vec<f32> {
    let mut phase = 0.0f32;
    (0..samples(seconds))
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let f = f0 + (f1 - f0) * (t / seconds);
            phase += TAU * f / RATE as f32;
            phase.sin() * (-t * decay).exp() * gain
        })
        .collect()
}

fn mix(a: Vec<f32>, b: Vec<f32>) -> Vec<f32> {
    let n = a.len().max(b.len());
    (0..n)
        .map(|i| a.get(i).copied().unwrap_or(0.0) + b.get(i).copied().unwrap_or(0.0))
        .collect()
}

/// Explosion: a low thump plus rumbling noise; `size` 0 (small) ..= 3 (huge).
pub fn explosion(size: u8, seed: u32) -> Vec<f32> {
    let s = size.min(3) as f32;
    let len = 0.6 + 0.5 * s;
    let thump = sweep(0.35 + 0.1 * s, 90.0 - 12.0 * s, 35.0, 6.0, 0.6);
    let rumble = noise_burst(len, 4.5 - 0.8 * s, 900.0 - 180.0 * s, seed, 0.9);
    mix(thump, rumble)
}

/// A gunshot crack.
pub fn shot(seed: u32) -> Vec<f32> {
    mix(
        noise_burst(0.18, 28.0, 5000.0, seed, 0.8),
        sweep(0.08, 300.0, 120.0, 40.0, 0.4),
    )
}

/// A rocket/launch whoosh.
pub fn launch(seed: u32) -> Vec<f32> {
    let mut n = Noise(seed | 1);
    let len = samples(0.45);
    (0..len)
        .map(|i| {
            let t = i as f32 / len as f32;
            let env = (t * 8.0).min(1.0) * (1.0 - t);
            n.next() * env * 0.5
        })
        .collect()
}

/// A throw "fwip".
pub fn throw() -> Vec<f32> {
    sweep(0.12, 500.0, 900.0, 18.0, 0.35)
}

/// A dull bounce knock.
pub fn bounce() -> Vec<f32> {
    sweep(0.07, 220.0, 120.0, 45.0, 0.5)
}

/// Water splash.
pub fn splash(seed: u32) -> Vec<f32> {
    noise_burst(0.5, 6.0, 2500.0, seed, 0.6)
}

/// Pickup chime (two rising notes).
pub fn chime() -> Vec<f32> {
    let mut a = sweep(0.12, 880.0, 880.0, 10.0, 0.3);
    a.extend(sweep(0.2, 1320.0, 1320.0, 8.0, 0.3));
    a
}

/// Short beep (mine armed/triggered).
pub fn beep(freq: f32) -> Vec<f32> {
    sweep(0.09, freq, freq, 12.0, 0.35)
}

/// Clock tick (each of the turn's last seconds): a short, bright click.
pub fn tick() -> Vec<f32> {
    sweep(0.035, 1900.0, 1700.0, 60.0, 0.3)
}

/// Turn chime: two soft bell notes, a fourth apart.
pub fn turn_chime() -> Vec<f32> {
    let mut a = sweep(0.16, 660.0, 660.0, 9.0, 0.22);
    a.extend(sweep(0.3, 880.0, 880.0, 7.0, 0.22));
    a
}

/// A crate on its way down (#346): a soft falling two-note call.
pub fn crate_drop() -> Vec<f32> {
    let mut a = sweep(0.14, 784.0, 784.0, 10.0, 0.2);
    a.extend(sweep(0.32, 587.0, 523.0, 6.0, 0.2));
    a
}

/// Weapon select: a quick low click.
pub fn select() -> Vec<f32> {
    sweep(0.05, 900.0, 700.0, 40.0, 0.25)
}

/// Charging whine: rising pitch over a full charge (1 s), sustained (stopped on release).
pub fn charge() -> Vec<f32> {
    mix(
        sweep(1.2, 180.0, 900.0, 0.0, 0.12),
        sweep(1.2, 360.0, 1800.0, 0.0, 0.04),
    )
}

/// Victory sting: a rising major arpeggio.
pub fn win() -> Vec<f32> {
    let mut a = Vec::new();
    for f in [523.25, 659.25, 783.99] {
        a.extend(sweep(0.13, f, f, 6.0, 0.25));
    }
    a.extend(sweep(0.7, 1046.5, 1046.5, 3.5, 0.28));
    a
}

/// Refusal buzz (an input the game can't act on): two short falling low notes.
pub fn deny() -> Vec<f32> {
    let mut a = sweep(0.07, 330.0, 300.0, 14.0, 0.3);
    a.extend(sweep(0.11, 247.0, 220.0, 10.0, 0.3));
    a
}

/// Fizzle (dud mine).
pub fn fizzle(seed: u32) -> Vec<f32> {
    noise_burst(0.6, 3.0, 6000.0, seed, 0.25)
}

/// Teleport zap.
pub fn zap() -> Vec<f32> {
    sweep(0.3, 200.0, 2400.0, 3.0, 0.3)
}

/// A sustained hiss (flamethrower, a lit fuse).
pub fn hiss(seconds: f32, seed: u32) -> Vec<f32> {
    let mut n = Noise(seed | 1);
    let len = samples(seconds);
    (0..len)
        .map(|i| {
            let t = i as f32 / len as f32;
            let env = (t * 20.0).min(1.0) * (1.0 - t).powf(0.5);
            n.next() * env * 0.22
        })
        .collect()
}

/// A soft airy whoosh (rope, jetpack, parachute, bungee).
pub fn whoosh(seed: u32) -> Vec<f32> {
    let mut n = Noise(seed | 1);
    let len = samples(0.35);
    let mut lp = 0.0f32;
    (0..len)
        .map(|i| {
            let t = i as f32 / len as f32;
            // Low-pass opening then closing: a swell.
            let a = 0.97 - 0.25 * (t * std::f32::consts::PI).sin();
            lp = a * lp + (1.0 - a) * n.next();
            lp * (t * std::f32::consts::PI).sin() * 0.9
        })
        .collect()
}

/// A bowstring twang.
pub fn twang() -> Vec<f32> {
    mix(
        sweep(0.35, 330.0, 300.0, 9.0, 0.35),
        noise_burst(0.03, 80.0, 3000.0, 21, 0.4),
    )
}

/// A dull body blow (punch, bat, prod).
pub fn thud(seed: u32) -> Vec<f32> {
    mix(
        sweep(0.16, 160.0, 60.0, 22.0, 0.7),
        noise_burst(0.08, 40.0, 1200.0, seed, 0.5),
    )
}

/// A bullet hit: a short tick and a falling ricochet.
pub fn ricochet(seed: u32) -> Vec<f32> {
    mix(
        noise_burst(0.04, 60.0, 6000.0, seed, 0.5),
        sweep(0.22, 2600.0, 900.0, 14.0, 0.18),
    )
}

/// A rising power-up for super weapons.
pub fn power_up() -> Vec<f32> {
    mix(
        sweep(0.7, 120.0, 900.0, 1.5, 0.3),
        sweep(0.7, 180.0, 1350.0, 1.5, 0.15),
    )
}

/// A soft wind bed, seamlessly loopable (both ends fade to the same level).
pub fn wind_loop(seconds: f32, seed: u32) -> Vec<f32> {
    let mut n = Noise(seed | 1);
    let len = samples(seconds);
    let a = (-TAU * 400.0 / RATE as f32).exp();
    let mut lp = 0.0f32;
    (0..len)
        .map(|i| {
            lp = a * lp + (1.0 - a) * n.next();
            let t = i as f32 / len as f32;
            // Slow swell, identical at both ends.
            let swell = 0.6 + 0.4 * (TAU * t).sin().abs();
            lp * swell * 0.35
        })
        .collect()
}

/// Gibberish speech: `syllables` vowel-ish blips around `pitch` Hz.
pub fn babble(syllables: usize, pitch: f32, seed: u32) -> Vec<f32> {
    let mut n = Noise(seed | 1);
    let mut out = Vec::new();
    for _ in 0..syllables.clamp(1, 24) {
        let f = pitch * (1.0 + 0.25 * n.next());
        let len = samples(0.09 + 0.04 * n.next().abs());
        let mut phase = 0.0f32;
        for i in 0..len {
            let t = i as f32 / len as f32;
            phase += TAU * f / RATE as f32;
            // Two partials give a vowel-like timbre; sine-window envelope.
            let v = phase.sin() + 0.4 * (phase * 2.0).sin();
            out.push(v * (std::f32::consts::PI * t).sin() * 0.25);
        }
        out.extend(std::iter::repeat_n(0.0, samples(0.02)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_bounded_and_non_silent() {
        for s in [
            explosion(0, 1),
            explosion(3, 2),
            shot(3),
            launch(4),
            throw(),
            bounce(),
            splash(5),
            chime(),
            beep(1000.0),
            fizzle(6),
            zap(),
            wind_loop(2.0, 7),
            babble(6, 220.0, 8),
        ] {
            assert!(!s.is_empty());
            let peak = s.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(peak > 0.01 && peak <= 1.5, "peak {peak}");
        }
        assert!(
            explosion(3, 1).len() > explosion(0, 1).len(),
            "bigger booms last longer"
        );
    }
}
