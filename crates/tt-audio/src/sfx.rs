//! Weapon and impact sounds (#514), synthesized at startup like the rest of the bank.
//!
//! [`synth`](crate::synth) makes the interface beeps and beds from one noise source and a
//! sine; these are built in layers, the way sound designers build them from recordings:
//!
//! - an **explosion** is a transient crack, a sub-bass thump, a body of noise whose filter
//!   closes as it fades, a tail of debris landing, and (for big ones) a far rumble, all
//!   through a small room; element **layers** (fire, ice, electric, acid, holy, nuclear) play
//!   on top of the size;
//! - a **gun** is a crack, a body at the calibre's pitch, a mechanical click and a room tail;
//! - **throws, swings, impacts, tools and placements** each get their own short recipe.
//!
//! Everything is mono `f32` at [`RATE`]: deterministic per seed, presentation only.

use crate::synth::RATE;
use std::f32::consts::{PI, TAU};

// ------------------------------------------------------------------------------ toolkit

/// A small xorshift noise source.
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9) | 1)
    }
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
    fn unit(&mut self) -> f32 {
        self.next() * 0.5 + 0.5
    }
}

fn n(seconds: f32) -> usize {
    (seconds.max(0.0) * RATE as f32) as usize
}

fn sec(i: usize) -> f32 {
    i as f32 / RATE as f32
}

/// An RBJ biquad filter.
#[derive(Clone, Copy)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

#[derive(Clone, Copy)]
enum Mode {
    Low,
    High,
    Band,
}

impl Biquad {
    fn new(mode: Mode, freq: f32, q: f32) -> Biquad {
        let mut f = Biquad {
            b: [0.0; 3],
            a: [0.0; 2],
            z: [0.0; 2],
        };
        f.set(mode, freq, q);
        f
    }

    fn set(&mut self, mode: Mode, freq: f32, q: f32) {
        let w = TAU * freq.clamp(10.0, RATE as f32 * 0.45) / RATE as f32;
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q.max(0.05));
        let a0 = 1.0 + alpha;
        let (b0, b1, b2) = match mode {
            Mode::Low => ((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0),
            Mode::High => ((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0),
            Mode::Band => (alpha, 0.0, -alpha),
        };
        self.b = [b0 / a0, b1 / a0, b2 / a0];
        self.a = [-2.0 * c / a0, (1.0 - alpha) / a0];
    }

    fn run(&mut self, x: f32) -> f32 {
        // Transposed direct form II.
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Exponential decay with a short linear attack.
fn env(t: f32, attack: f32, decay: f32) -> f32 {
    if t < attack {
        t / attack.max(1e-4)
    } else {
        (-(t - attack) * decay).exp()
    }
}

/// Soft saturation.
fn sat(x: f32, drive: f32) -> f32 {
    (x * drive).tanh() / drive.tanh().max(1e-3)
}

/// `src` mixed into `out` starting `at` seconds in, at `gain` (grows `out` as needed).
fn add(out: &mut Vec<f32>, src: &[f32], at: f32, gain: f32) {
    let start = n(at);
    if out.len() < start + src.len() {
        out.resize(start + src.len(), 0.0);
    }
    for (o, s) in out[start..].iter_mut().zip(src) {
        *o += s * gain;
    }
}

/// Filtered noise: `len` seconds, the filter's cutoff following `cutoff(t)`, shaped by
/// `amp(t)`.
fn noise(
    len: f32,
    seed: u32,
    mode: Mode,
    q: f32,
    cutoff: impl Fn(f32) -> f32,
    amp: impl Fn(f32) -> f32,
) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut f = Biquad::new(mode, cutoff(0.0), q);
    (0..n(len))
        .map(|i| {
            let t = sec(i);
            if i % 32 == 0 {
                f.set(mode, cutoff(t), q);
            }
            f.run(r.next()) * amp(t)
        })
        .collect()
}

/// A sine whose frequency follows `freq(t)`, shaped by `amp(t)`.
fn tone(len: f32, freq: impl Fn(f32) -> f32, amp: impl Fn(f32) -> f32) -> Vec<f32> {
    let mut ph = 0.0f32;
    (0..n(len))
        .map(|i| {
            let t = sec(i);
            ph = (ph + TAU * freq(t) / RATE as f32) % TAU;
            ph.sin() * amp(t)
        })
        .collect()
}

/// A plucked string (Karplus–Strong) at `freq`, `len` seconds.
fn pluck(len: f32, freq: f32, damp: f32, seed: u32) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let p = (RATE as f32 / freq).max(2.0) as usize;
    let mut line: Vec<f32> = (0..p).map(|_| r.next()).collect();
    (0..n(len))
        .map(|i| {
            let k = i % p;
            let next = line[(k + 1) % p];
            let v = line[k];
            line[k] = (v + next) * 0.5 * damp;
            v
        })
        .collect()
}

/// A metallic clang: inharmonic partials above `base`, each decaying at its own rate.
fn clang(len: f32, base: f32, decay: f32, seed: u32) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let ratios = [1.0, 2.76, 5.4, 8.93, 13.34];
    let mut out = vec![0.0; n(len)];
    for (k, ratio) in ratios.iter().enumerate() {
        let f = base * ratio * (1.0 + r.next() * 0.01);
        let d = decay * (1.0 + k as f32 * 0.8);
        let g = 0.5 / (k as f32 + 1.0);
        let s = tone(len, |_| f, |t| env(t, 0.001, d) * g);
        add(&mut out, &s, 0.0, 1.0);
    }
    out
}

/// Sparse grains of band-passed noise over `len` seconds, thinning out: rubble landing,
/// fire crackle, tinkling shards.
#[allow(clippy::too_many_arguments)]
fn grains(
    len: f32,
    per_s: f32,
    band: (f32, f32),
    grain_s: f32,
    seed: u32,
    gain: f32,
    thin: f32,
) -> Vec<f32> {
    let mut r = Rng::new(seed ^ 0xA5A5);
    let mut out = vec![0.0; n(len)];
    let count = (len * per_s) as usize;
    for g in 0..count {
        // Earlier grains are denser and louder.
        let t = len * r.unit().powf(thin);
        let f = band.0 + (band.1 - band.0) * r.unit();
        let d = grain_s * (0.5 + r.unit());
        let s = noise(
            d,
            seed.wrapping_add(g as u32 * 7919),
            Mode::Band,
            4.0,
            |_| f,
            |u| env(u, 0.0005, 6.0 / d),
        );
        let loud = gain * (0.4 + 0.6 * r.unit()) * (1.0 - t / len).max(0.1);
        add(&mut out, &s, t, loud);
    }
    out
}

/// A small room: a Schroeder reverb (four combs, two all-passes), mixed in at `wet`,
/// leaving a tail of about `size` seconds.
fn room(dry: Vec<f32>, size: f32, wet: f32) -> Vec<f32> {
    if wet <= 0.0 {
        return dry;
    }
    let tail = n(size);
    let mut x = dry;
    x.resize(x.len() + tail, 0.0);
    let combs = [1116usize, 1188, 1277, 1356].map(|d| d * RATE as usize / 44_100);
    let fb = (0.001f32).powf(1356.0 / RATE as f32 / size.max(0.05));
    let mut acc = vec![0.0f32; x.len()];
    for d in combs {
        let mut buf = vec![0.0f32; d];
        let mut lp = 0.0f32;
        for (i, a) in acc.iter_mut().enumerate() {
            let y = buf[i % d];
            // Strong damping: the highs die first, as in a real room, so tails stay dark.
            lp = y * 0.35 + lp * 0.65;
            buf[i % d] = x[i] + lp * fb;
            *a += y * 0.25;
        }
    }
    // And the wet signal itself is darkened.
    let mut dark = Biquad::new(Mode::Low, 2500.0, 0.7);
    acc.iter_mut().for_each(|v| *v = dark.run(*v));
    for d in [556usize, 441].map(|d| d * RATE as usize / 44_100) {
        let mut buf = vec![0.0f32; d];
        for (i, v) in acc.iter_mut().enumerate() {
            let b = buf[i % d];
            buf[i % d] = *v + b * 0.5;
            *v = b - *v;
        }
    }
    x.iter().zip(&acc).map(|(d, w)| d + w * wet).collect()
}

/// Scaled so the loudest sample is `peak`, with a fade-out over the last 5 ms.
fn finish(mut v: Vec<f32>, peak: f32) -> Vec<f32> {
    let m = v.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if m > 0.0 {
        for s in &mut v {
            *s *= peak / m;
        }
    }
    let fade = n(0.005).min(v.len());
    let len = v.len();
    for (k, s) in v[len - fade..].iter_mut().enumerate() {
        *s *= 1.0 - k as f32 / fade as f32;
    }
    v
}

// ------------------------------------------------------------------------------ explosions

/// An explosion, `size` 0 (small) ..= 3 (huge), variation `seed`.
pub fn explosion(size: u8, seed: u32) -> Vec<f32> {
    let s = size.min(3) as f32;
    let mut r = Rng::new(seed);
    let len = 0.9 + 0.7 * s;
    let mut out = Vec::new();
    // The crack: a burst of bright noise, a few milliseconds.
    let crack = noise(
        0.03 + 0.01 * s,
        seed,
        Mode::High,
        0.7,
        |_| 1800.0,
        |t| env(t, 0.0003, 160.0 - 25.0 * s),
    );
    add(&mut out, &crack, 0.0, 0.9);
    // The thump: a sine diving into the sub-bass, driven a little.
    let f0 = 95.0 - 14.0 * s + r.next() * 6.0;
    let thump = tone(
        0.35 + 0.25 * s,
        move |t| (f0 * (-t * 7.0).exp()).max(26.0 - 3.0 * s),
        |t| env(t, 0.002, 7.0 - 1.2 * s),
    );
    add(
        &mut out,
        &thump.iter().map(|&x| sat(x, 2.2)).collect::<Vec<_>>(),
        0.0,
        1.0,
    );
    // The body: noise whose low-pass closes as it fades.
    let open = 2600.0 - 350.0 * s;
    let body = noise(
        len,
        seed.wrapping_add(1),
        Mode::Low,
        0.8,
        move |t| 180.0 + open * (-t * (5.0 - s)).exp(),
        |t| env(t, 0.004, 4.5 - 0.9 * s),
    );
    add(&mut out, &body, 0.0, 1.1);
    // Debris landing: grains, thicker for bigger blasts.
    let debris = grains(
        len * 0.9,
        18.0 + 22.0 * s,
        (900.0, 3800.0),
        0.02,
        seed + 2,
        0.35,
        1.8,
    );
    add(&mut out, &debris, 0.08, 1.0);
    // A far rumble rolling on for big ones.
    if size >= 2 {
        let rumble = noise(
            1.2 + 0.8 * s,
            seed + 3,
            Mode::Low,
            0.7,
            |_| 110.0,
            |t| env(t, 0.08, 1.6),
        );
        add(&mut out, &rumble, 0.05, 1.4 + 0.3 * s);
    }
    finish(room(out, 0.5 + 0.25 * s, 0.18), 0.95)
}

/// The element layers that play over an explosion's size (#514): the cue suffix after
/// `blast/`.
pub const BLAST_LAYERS: [&str; 6] = ["fire", "ice", "electric", "acid", "holy", "nuke"];

/// An element layer (one of [`BLAST_LAYERS`]), variation `seed`; `None` for an unknown one.
pub fn blast_layer(kind: &str, seed: u32) -> Option<Vec<f32>> {
    let out = match kind {
        // A whoomp of flame catching, then crackling.
        "fire" => {
            let mut out = noise(
                0.7,
                seed,
                Mode::Low,
                0.9,
                |t| 300.0 + 900.0 * (t * 6.0).min(1.0),
                |t| env(t, 0.06, 3.5),
            );
            let crackle = grains(1.4, 40.0, (1500.0, 5000.0), 0.006, seed + 1, 0.5, 1.2);
            add(&mut out, &crackle, 0.1, 1.0);
            out
        }
        // Glass and ice shattering: a crash, then shards tinkling down.
        "ice" => {
            let mut out = noise(
                0.25,
                seed,
                Mode::High,
                0.7,
                |_| 3000.0,
                |t| env(t, 0.001, 18.0),
            );
            let mut r = Rng::new(seed + 5);
            for k in 0..14 {
                let f = 2200.0 + 4200.0 * r.unit();
                let ping = tone(0.25, move |_| f, |t| env(t, 0.0005, 22.0));
                add(
                    &mut out,
                    &ping,
                    0.03 + 0.5 * r.unit().powf(1.5),
                    0.18 + 0.02 * k as f32 % 0.1,
                );
            }
            out
        }
        // An electric crackle: a buzzing arc and sharp snaps.
        "electric" => {
            let mut r = Rng::new(seed);
            // The arc flickers on and off in 15 ms slices.
            let slice = n(0.015).max(1);
            let mut gate = 1.0f32;
            let mut out: Vec<f32> = (0..n(0.6))
                .map(|i| {
                    let t = sec(i);
                    if i % slice == 0 {
                        gate = if r.unit() < 0.7 { 1.0 } else { 0.15 };
                    }
                    let buzz = ((t * 120.0 * TAU).sin() * 4.0).tanh() * 0.5;
                    let hum = (t * 240.0 * TAU).sin() * 0.2;
                    (buzz + hum) * gate * env(t, 0.002, 5.0)
                })
                .collect();
            let snaps = grains(0.7, 50.0, (2500.0, 7000.0), 0.003, seed + 3, 0.9, 1.0);
            add(&mut out, &snaps, 0.0, 1.0);
            let mut f = Biquad::new(Mode::High, 300.0, 0.7);
            out.iter_mut().for_each(|x| *x = f.run(*x));
            out
        }
        // Acid sizzling: fluttering bright noise.
        "acid" => noise(
            1.3,
            seed,
            Mode::High,
            0.6,
            |_| 2500.0,
            |t| env(t, 0.05, 1.8) * (0.6 + 0.4 * (t * 23.0 * TAU).sin()),
        ),
        // A bright "aah" chord swelling and fading: the thunder grenade's blessing.
        "holy" => {
            let mut out = Vec::new();
            for (k, f) in [440.0, 554.4, 659.3, 880.0].iter().enumerate() {
                let f = *f;
                let mut ph = 0.0f32;
                let voice: Vec<f32> = (0..n(1.6))
                    .map(|i| {
                        let t = sec(i);
                        // Vibrato on the frequency, integrated into the phase.
                        let vib = 1.0 + 0.004 * (t * 5.5 * TAU + k as f32).sin();
                        ph = (ph + f * vib / RATE as f32) % 1.0;
                        // A saw, rich enough for the vowel filter to shape.
                        (ph * 2.0 - 1.0) * env(t, 0.25, 1.4)
                    })
                    .collect();
                add(&mut out, &voice, 0.0, 0.25);
            }
            // Formants of "ah".
            let (mut a, mut b) = (
                Biquad::new(Mode::Band, 750.0, 3.0),
                Biquad::new(Mode::Band, 1150.0, 4.0),
            );
            out = out
                .iter()
                .map(|&x| a.run(x) * 1.2 + b.run(x) * 0.8)
                .collect();
            room(out, 1.6, 0.5)
        }
        // A nuclear blast's second wave: a long, deep roll and a late roar.
        "nuke" => {
            let mut out = noise(
                4.0,
                seed,
                Mode::Low,
                0.7,
                |t| 60.0 + 200.0 * (-t * 0.8).exp(),
                |t| env(t, 0.3, 0.9),
            );
            let roar = noise(
                2.5,
                seed + 1,
                Mode::Low,
                0.8,
                |t| 500.0 * (-t).exp() + 150.0,
                |t| env(t, 0.05, 1.4),
            );
            add(&mut out, &roar, 0.6, 1.2);
            out
        }
        _ => return None,
    };
    Some(finish(out, 0.75))
}

// ------------------------------------------------------------------------------ guns

/// One gun's shot. `calibre` 0 (pistol) ..= 2 (shotgun); a burst gun's round is lighter.
fn gunshot(seed: u32, body_hz: f32, body_len: f32, low: f32, tail: f32) -> Vec<f32> {
    let mut out = noise(
        0.012,
        seed,
        Mode::High,
        0.7,
        |_| 2500.0,
        |t| env(t, 0.0002, 260.0),
    );
    let body = noise(
        body_len,
        seed + 1,
        Mode::Band,
        1.1,
        move |t| body_hz * (1.0 - t * 1.5).max(0.5),
        |t| env(t, 0.0008, 4.0 / body_len),
    );
    add(&mut out, &body, 0.0, 1.4);
    if low > 0.0 {
        let thump = tone(
            0.12,
            |t| 140.0 * (-t * 12.0).exp() + 50.0,
            |t| env(t, 0.001, 30.0),
        );
        add(&mut out, &thump, 0.0, low);
    }
    finish(room(out, tail, 0.22), 0.9)
}

/// A handgun shot.
pub fn handgun(seed: u32) -> Vec<f32> {
    gunshot(seed, 1500.0, 0.09, 0.4, 0.35)
}

/// A shotgun blast, then the pump.
pub fn shotgun(seed: u32) -> Vec<f32> {
    let mut out = gunshot(seed, 900.0, 0.22, 1.0, 0.6);
    for (at, f) in [(0.42, 2200.0), (0.56, 1700.0)] {
        let click = noise(
            0.03,
            seed + 9,
            Mode::Band,
            3.0,
            move |_| f,
            |t| env(t, 0.0005, 120.0),
        );
        add(&mut out, &click, at, 0.35);
    }
    finish(out, 0.9)
}

/// One round of a burst gun: short and snappy.
pub fn burst_round(seed: u32) -> Vec<f32> {
    gunshot(seed, 1900.0, 0.05, 0.15, 0.15)
}

/// The railgun: a charging whine snapping into a metallic zap.
pub fn railgun(seed: u32) -> Vec<f32> {
    let whine = tone(
        0.16,
        |t| 300.0 + 2200.0 * (t / 0.16).powi(2),
        |t| 0.25 * (t / 0.16),
    );
    let mut out = whine;
    let zap: Vec<f32> = (0..n(0.45))
        .map(|i| {
            let t = sec(i);
            // FM: a bright, ringing carrier.
            let m = (t * 740.0 * TAU).sin() * 6.0 * (-t * 8.0).exp();
            (t * 1900.0 * TAU + m).sin() * env(t, 0.001, 9.0)
        })
        .collect();
    add(&mut out, &zap, 0.16, 0.8);
    let crack = noise(
        0.02,
        seed,
        Mode::High,
        0.7,
        |_| 3000.0,
        |t| env(t, 0.0002, 200.0),
    );
    add(&mut out, &crack, 0.16, 0.9);
    finish(room(out, 0.6, 0.25), 0.9)
}

/// A bow: the string's pluck and the arrow's swish.
pub fn bow(seed: u32) -> Vec<f32> {
    let mut out = pluck(0.4, 98.0, 0.996, seed);
    let swish = noise(
        0.18,
        seed + 1,
        Mode::Band,
        1.5,
        |t| 1800.0 + 3000.0 * t,
        |t| (t / 0.18 * PI).sin(),
    );
    add(&mut out, &swish, 0.02, 0.4);
    finish(out, 0.8)
}

/// A mortar's hollow thunk.
pub fn mortar(seed: u32) -> Vec<f32> {
    let mut out = tone(
        0.3,
        |t| 160.0 * (-t * 6.0).exp() + 55.0,
        |t| env(t, 0.001, 12.0),
    );
    let puff = noise(
        0.25,
        seed,
        Mode::Low,
        0.8,
        |_| 700.0,
        |t| env(t, 0.002, 14.0),
    );
    add(&mut out, &puff, 0.0, 0.9);
    finish(room(out, 0.4, 0.2), 0.9)
}

/// A rocket leaving the tube: an ignition pop and a roaring whoosh away.
pub fn rocket(seed: u32) -> Vec<f32> {
    let mut out = noise(
        0.02,
        seed,
        Mode::High,
        0.7,
        |_| 1500.0,
        |t| env(t, 0.0003, 150.0),
    );
    let roar = noise(
        0.7,
        seed + 1,
        Mode::Band,
        0.8,
        |t| 600.0 + 1400.0 * (-t * 3.0).exp(),
        |t| env(t, 0.02, 3.5),
    );
    add(&mut out, &roar, 0.005, 1.3);
    finish(out, 0.85)
}

/// A throw: a swish that rises as the arm comes over.
pub fn throw(seed: u32) -> Vec<f32> {
    let out = noise(
        0.2,
        seed,
        Mode::Band,
        2.0,
        |t| 700.0 + 2500.0 * t / 0.2,
        |t| (t / 0.2 * PI).sin().powi(2),
    );
    finish(out, 0.6)
}

/// A melee swing: a fast, low swoosh.
pub fn swing(seed: u32) -> Vec<f32> {
    let out = noise(
        0.22,
        seed,
        Mode::Band,
        1.6,
        |t| 300.0 + 1500.0 * (t / 0.22),
        |t| (t / 0.22 * PI).sin().powi(3),
    );
    finish(out, 0.75)
}

/// An uppercut: a swoosh climbing fast.
pub fn uppercut(seed: u32) -> Vec<f32> {
    let out = noise(
        0.18,
        seed,
        Mode::Band,
        2.0,
        |t| 500.0 + 3500.0 * (t / 0.18).powi(2),
        |t| (t / 0.18 * PI).sin().powi(2),
    );
    finish(out, 0.75)
}

/// A nudge: a small, soft push of air.
pub fn nudge(seed: u32) -> Vec<f32> {
    let out = noise(
        0.14,
        seed,
        Mode::Band,
        1.2,
        |_| 600.0,
        |t| (t / 0.14 * PI).sin().powi(2),
    );
    finish(out, 0.45)
}

/// A flaming fist: a swing that catches fire.
pub fn flame_fist(seed: u32) -> Vec<f32> {
    let mut out = swing(seed);
    let whoomp = noise(
        0.5,
        seed + 1,
        Mode::Low,
        0.9,
        |t| 300.0 + 1500.0 * (t * 8.0).min(1.0),
        |t| env(t, 0.03, 5.0),
    );
    add(&mut out, &whoomp, 0.08, 0.8);
    finish(out, 0.8)
}

/// A flamethrower's roar.
pub fn flamethrower(seed: u32) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut lp = Biquad::new(Mode::Low, 1200.0, 0.7);
    let out: Vec<f32> = (0..n(0.9))
        .map(|i| {
            let t = sec(i);
            let flutter = 0.7 + 0.3 * (t * 17.0 * TAU).sin();
            lp.run(r.next()) * flutter * env(t, 0.05, 2.5)
        })
        .collect();
    let mut out = out;
    add(
        &mut out,
        &grains(0.9, 30.0, (2000.0, 5000.0), 0.005, seed + 1, 0.3, 1.0),
        0.0,
        1.0,
    );
    finish(out, 0.75)
}

/// A freeze ray or lightning zap: a falling FM sweep with grit.
pub fn zap(seed: u32) -> Vec<f32> {
    let mut out: Vec<f32> = (0..n(0.4))
        .map(|i| {
            let t = sec(i);
            let f = 2400.0 * (-t * 5.0).exp() + 300.0;
            let m = (t * f * 0.5 * TAU).sin() * 3.0;
            (t * f * TAU + m).sin() * env(t, 0.002, 7.0)
        })
        .collect();
    add(
        &mut out,
        &grains(0.35, 40.0, (3000.0, 7000.0), 0.003, seed, 0.5, 1.0),
        0.0,
        1.0,
    );
    finish(out, 0.7)
}

// ------------------------------------------------------------------------------ hits

/// A bat's crack on a mole: a hollow wooden knock and a thud.
pub fn bat_hit(seed: u32) -> Vec<f32> {
    let mut out = noise(
        0.12,
        seed,
        Mode::Band,
        6.0,
        |_| 950.0,
        |t| env(t, 0.0005, 35.0),
    );
    let thud = tone(
        0.15,
        |t| 180.0 * (-t * 10.0).exp() + 60.0,
        |t| env(t, 0.001, 22.0),
    );
    add(&mut out, &thud, 0.0, 0.9);
    finish(out, 0.9)
}

/// A punch: a fleshy thud.
pub fn punch(seed: u32) -> Vec<f32> {
    let mut out = tone(
        0.16,
        |t| 160.0 * (-t * 14.0).exp() + 55.0,
        |t| env(t, 0.001, 20.0),
    );
    let slap = noise(
        0.06,
        seed,
        Mode::Band,
        1.2,
        |_| 1400.0,
        |t| env(t, 0.0005, 60.0),
    );
    add(&mut out, &slap, 0.0, 0.8);
    finish(out, 0.85)
}

/// A bullet striking: a tick and a falling ricochet whine.
pub fn ricochet(seed: u32) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let f0 = 2800.0 + 900.0 * r.unit();
    let mut out = noise(
        0.03,
        seed,
        Mode::High,
        0.8,
        |_| 3500.0,
        |t| env(t, 0.0003, 120.0),
    );
    let whine = tone(
        0.3,
        move |t| f0 * (1.0 - t * 1.6),
        |t| env(t, 0.004, 10.0) * 0.35,
    );
    add(&mut out, &whine, 0.01, 1.0);
    finish(out, 0.55)
}

/// Pellets peppering: a cluster of small ticks.
pub fn pellets(seed: u32) -> Vec<f32> {
    finish(
        grains(0.12, 90.0, (1500.0, 4500.0), 0.008, seed, 1.0, 1.0),
        0.6,
    )
}

/// An arrow thudding into its mark.
pub fn arrow_hit(seed: u32) -> Vec<f32> {
    let mut out = noise(
        0.08,
        seed,
        Mode::Band,
        5.0,
        |_| 600.0,
        |t| env(t, 0.0005, 40.0),
    );
    let twang = pluck(0.3, 196.0, 0.99, seed + 1);
    add(&mut out, &twang, 0.0, 0.25);
    finish(out, 0.75)
}

/// A projectile bouncing off the ground: a short knock, pitched by `seed`.
pub fn bounce(seed: u32) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let f = 180.0 + 80.0 * r.unit();
    let mut out = tone(0.09, move |t| f * (1.0 - t * 2.0), |t| env(t, 0.0005, 45.0));
    let tick = noise(
        0.03,
        seed,
        Mode::Band,
        2.0,
        |_| 1200.0,
        |t| env(t, 0.0003, 120.0),
    );
    add(&mut out, &tick, 0.0, 0.6);
    finish(out, 0.6)
}

/// Something falling into water: a plop, then spray.
pub fn splash(seed: u32) -> Vec<f32> {
    let mut out = tone(
        0.12,
        |t| 400.0 + 900.0 * t / 0.12,
        |t| env(t, 0.002, 25.0) * 0.6,
    );
    let spray = noise(
        0.6,
        seed,
        Mode::High,
        0.6,
        |t| 1500.0 + 2000.0 * t,
        |t| env(t, 0.01, 6.0),
    );
    add(&mut out, &spray, 0.02, 1.0);
    finish(out, 0.7)
}

// ------------------------------------------------------------------------------ tools

/// A girder or bridge dropped into place: a heavy metallic clank.
pub fn girder(seed: u32) -> Vec<f32> {
    let mut out = clang(1.0, 160.0, 4.0, seed);
    let hit = noise(
        0.05,
        seed,
        Mode::Low,
        0.8,
        |_| 900.0,
        |t| env(t, 0.0005, 60.0),
    );
    add(&mut out, &hit, 0.0, 1.2);
    finish(room(out, 0.5, 0.2), 0.85)
}

/// A drill or drill rig biting: a grinding motor.
pub fn drill(seed: u32) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut lp = Biquad::new(Mode::Band, 900.0, 1.0);
    let out: Vec<f32> = (0..n(0.8))
        .map(|i| {
            let t = sec(i);
            let saw = ((t * 85.0) % 1.0) * 2.0 - 1.0;
            let grit = lp.run(r.next()) * (0.5 + 0.5 * (t * 85.0 * TAU).sin());
            (saw * 0.4 + grit) * env(t, 0.03, 2.5)
        })
        .collect();
    finish(out, 0.7)
}

/// A mine or charge put down: a metal clink and an arming beep.
pub fn place_mine(seed: u32) -> Vec<f32> {
    let mut out = clang(0.25, 900.0, 18.0, seed);
    let beep = tone(0.08, |_| 1760.0, |t| env(t, 0.002, 25.0) * 0.35);
    add(&mut out, &beep, 0.18, 1.0);
    finish(out, 0.6)
}

/// A plane passing over (air strikes): an engine drone that rises and falls in pitch.
pub fn plane(seed: u32) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let len = 1.8;
    let mut lp = Biquad::new(Mode::Low, 900.0, 0.8);
    let mut ph = 0.0f32;
    let out: Vec<f32> = (0..n(len))
        .map(|i| {
            let t = sec(i);
            let x = t / len;
            // Doppler: higher coming in, lower going away.
            let f = 110.0 * (1.15 - 0.3 * x);
            ph = (ph + f / RATE as f32) % 1.0;
            let saw = ph * 2.0 - 1.0;
            let loud = (x * PI).sin().powf(1.5);
            (lp.run(saw * 0.7 + r.next() * 0.3)) * loud
        })
        .collect();
    finish(out, 0.7)
}

/// A parachute snapping open: a cloth flap.
pub fn chute(seed: u32) -> Vec<f32> {
    finish(
        noise(
            0.35,
            seed,
            Mode::Band,
            0.9,
            |_| 700.0,
            |t| env(t, 0.01, 8.0) * (0.6 + 0.4 * (t * 30.0 * TAU).sin()),
        ),
        0.6,
    )
}

/// A rope fired: a whip-crack and a thunk as the hook bites.
pub fn rope(seed: u32) -> Vec<f32> {
    let mut out = noise(
        0.12,
        seed,
        Mode::Band,
        1.5,
        |t| 1500.0 + 4000.0 * t,
        |t| (t / 0.12 * PI).sin(),
    );
    let thunk = tone(0.08, |t| 300.0 * (1.0 - t * 4.0), |t| env(t, 0.0005, 50.0));
    add(&mut out, &thunk, 0.13, 0.7);
    finish(out, 0.6)
}

/// A jetpack lighting: a pop and a hiss of thrust.
pub fn jet(seed: u32) -> Vec<f32> {
    let mut out = noise(
        0.02,
        seed,
        Mode::Low,
        0.7,
        |_| 1500.0,
        |t| env(t, 0.0005, 120.0),
    );
    let thrust = noise(
        0.5,
        seed + 1,
        Mode::Band,
        0.7,
        |_| 1100.0,
        |t| env(t, 0.03, 4.0),
    );
    add(&mut out, &thrust, 0.0, 1.0);
    finish(out, 0.65)
}

/// A walking bomb set down: a squeak and two little steps.
pub fn place_mole(seed: u32) -> Vec<f32> {
    let mut out = tone(
        0.12,
        |t| 900.0 + 700.0 * (t * 30.0).sin(),
        |t| env(t, 0.005, 18.0) * 0.4,
    );
    for at in [0.15, 0.27] {
        add(&mut out, &bounce(seed + (at * 100.0) as u32), at, 0.5);
    }
    finish(out, 0.6)
}

/// A heal: a warm rising shimmer.
pub fn heal(seed: u32) -> Vec<f32> {
    let mut out = Vec::new();
    for (k, f) in [523.3, 659.3, 784.0, 1046.5].iter().enumerate() {
        let f = *f;
        let s = tone(0.6, move |_| f, |t| env(t, 0.02, 4.0) * 0.3);
        add(&mut out, &s, 0.07 * k as f32, 1.0);
    }
    let shimmer = noise(
        0.6,
        seed,
        Mode::High,
        0.7,
        |_| 6000.0,
        |t| env(t, 0.05, 5.0) * 0.1,
    );
    add(&mut out, &shimmer, 0.0, 1.0);
    finish(out, 0.55)
}

/// A self-destruct winding up: a rising whine.
pub fn wind_up(_seed: u32) -> Vec<f32> {
    finish(
        tone(
            0.7,
            |t| 200.0 + 1600.0 * (t / 0.7).powi(2),
            |t| (t / 0.7).min(1.0) * 0.5,
        ),
        0.6,
    )
}

// ------------------------------------------------------------------------------ loops

/// The loops that follow a live entity (#514): the cue suffix after `loop/`.
pub const LOOPS: [&str; 16] = [
    "rocket", "whistle", "fuse", "jetpack", "walker", "flight", "tank", "rotor", "hover", "sub",
    "mech", "drill", "pour", "plane", "hammer", "torch",
];

/// `v` made seamless: its last `xfade` seconds faded into its start, and that much cut off,
/// so playing it on repeat has no seam.
fn seamless(mut v: Vec<f32>, xfade: f32) -> Vec<f32> {
    let k = n(xfade).min(v.len() / 2);
    let len = v.len() - k;
    for i in 0..k {
        let a = i as f32 / k as f32;
        // Equal-power: the tail fades out as the head fades in.
        v[i] = v[i] * (a * PI / 2.0).sin() + v[len + i] * (a * PI / 2.0).cos();
    }
    v.truncate(len);
    v
}

/// A loop (one of [`LOOPS`]), about 1–2 s, seamless; `None` for an unknown one.
pub fn loop_sound(kind: &str, seed: u32) -> Option<Vec<f32>> {
    let flat = |_: f32| 1.0;
    let out = match kind {
        // Rocket burn: a roaring band of noise with a fast flutter.
        "rocket" => noise(
            1.6,
            seed,
            Mode::Band,
            0.7,
            |_| 900.0,
            |t| 0.8 + 0.2 * (t * 31.0 * TAU).sin(),
        ),
        // A falling bomb's whistle (the app lowers the pitch as it falls).
        "whistle" => {
            let mut out = tone(1.6, |t| 1250.0 + 12.0 * (t * 6.0 * TAU).sin(), |_| 0.5);
            add(
                &mut out,
                &noise(1.6, seed, Mode::Band, 6.0, |_| 1250.0, flat),
                0.0,
                0.6,
            );
            out
        }
        // A lit fuse: hiss and sparks.
        "fuse" => {
            let mut out = noise(
                1.4,
                seed,
                Mode::High,
                0.7,
                |_| 4000.0,
                |t| 0.5 + 0.2 * (t * 9.0 * TAU).sin(),
            );
            add(
                &mut out,
                &grains(1.4, 40.0, (3000.0, 8000.0), 0.004, seed + 1, 0.8, 1.0),
                0.0,
                1.0,
            );
            out
        }
        // A jetpack's thrust: a lower, steadier roar than a rocket.
        "jetpack" => noise(
            1.6,
            seed,
            Mode::Band,
            0.6,
            |_| 600.0,
            |t| 0.85 + 0.15 * (t * 13.0 * TAU).sin(),
        ),
        // A walking bomb's little feet: two soft steps a beat.
        "walker" => {
            let mut out = vec![0.0; n(0.8)];
            for (k, at) in [0.0, 0.2, 0.4, 0.6].iter().enumerate() {
                let f = if k % 2 == 0 { 210.0 } else { 180.0 };
                let step = tone(0.06, move |_| f, |t| env(t, 0.001, 70.0));
                add(&mut out, &step, *at, 0.6);
                add(
                    &mut out,
                    &noise(
                        0.03,
                        seed + k as u32,
                        Mode::Band,
                        2.0,
                        |_| 1500.0,
                        |t| env(t, 0.0005, 120.0),
                    ),
                    *at,
                    0.3,
                );
            }
            return Some(finish_loop(out, 0.55));
        }
        // The super mole's flight: a buzzing propeller-ish drone.
        "flight" => {
            let mut ph = 0.0f32;
            let drone: Vec<f32> = (0..n(1.6))
                .map(|i| {
                    ph = (ph + 140.0 / RATE as f32) % 1.0;
                    (ph * 2.0 - 1.0) * (0.7 + 0.3 * (sec(i) * 24.0 * TAU).sin())
                })
                .collect();
            let mut f = Biquad::new(Mode::Low, 1600.0, 0.8);
            drone.into_iter().map(|x| f.run(x)).collect()
        }
        // Tank treads and a diesel: a low chug and clanking links.
        "tank" => {
            let mut out: Vec<f32> = (0..n(1.6))
                .map(|i| {
                    let t = sec(i);
                    let chug =
                        (t * 55.0 * TAU).sin() * (0.6 + 0.4 * (t * 9.0 * TAU).sin().max(0.0));
                    chug * 0.6
                })
                .collect();
            add(
                &mut out,
                &grains(1.6, 18.0, (700.0, 1800.0), 0.02, seed, 0.5, 1.0),
                0.0,
                1.0,
            );
            out
        }
        // A helicopter rotor: noise chopped at the blade rate.
        "rotor" => noise(
            1.6,
            seed,
            Mode::Low,
            0.8,
            |_| 700.0,
            |t| 0.25 + 0.75 * ((t * 12.5 * TAU).sin() * 0.5 + 0.5).powi(6),
        ),
        // A strike plane's engines (#662): a radial engine's uneven buzz (its firing pulses
        // at 75 Hz, rich in harmonics), the propeller's beat over it, and wind rushing by.
        "plane" => {
            let mut ph = 0.0f32;
            let mut out: Vec<f32> = (0..n(1.6))
                .map(|i| {
                    let t = sec(i);
                    // 75 Hz with a slow wobble: the engines not quite in step.
                    let f = 75.0 * (1.0 + 0.012 * (t * 2.5 * TAU).sin());
                    ph = (ph + f / RATE as f32) % 1.0;
                    // A pulse train: each cylinder's firing a short, bright knock.
                    let pulse = (-(ph * 9.0)).exp() - 0.11;
                    let beat = 0.7 + 0.3 * (t * 18.75 * TAU).sin();
                    pulse * beat
                })
                .collect();
            let mut lp = Biquad::new(Mode::Low, 1600.0, 0.7);
            out.iter_mut().for_each(|s| *s = lp.run(*s));
            add(
                &mut out,
                &noise(1.6, seed, Mode::Band, 0.6, |_| 900.0, |_| 0.25),
                0.0,
                1.0,
            );
            out
        }
        // A hovercraft's fan: a steady, airy hum.
        "hover" => {
            let mut out = noise(1.6, seed, Mode::Band, 0.9, |_| 450.0, flat);
            add(&mut out, &tone(1.6, |_| 95.0, |_| 0.3), 0.0, 1.0);
            out
        }
        // A submarine: a deep hum and a slow sonar ping.
        "sub" => {
            let mut out = tone(1.6, |_| 48.0, |_| 0.5);
            add(
                &mut out,
                &tone(0.6, |_| 1400.0, |t| env(t, 0.002, 6.0) * 0.25),
                0.2,
                1.0,
            );
            out
        }
        // A mech: servos whining up and down.
        "mech" => tone(
            1.6,
            |t| 420.0 + 160.0 * (t * 1.25 * TAU).sin(),
            |t| 0.35 + 0.15 * (t * 2.5 * TAU).sin(),
        ),
        // A drill rig grinding.
        "drill" => drill(seed).into_iter().take(n(1.6)).collect(),
        // A pneumatic drill (#669): a hammer driven 24 times a second, each blow a knock of
        // steel into stone, over the compressor's hiss.
        "hammer" => {
            let len = 1.5;
            let rate = 24.0;
            let mut r = Rng::new(seed);
            let mut body = Biquad::new(Mode::Band, 1400.0, 1.6);
            let mut low = Biquad::new(Mode::Low, 260.0, 0.9);
            let mut out: Vec<f32> = (0..n(len))
                .map(|i| {
                    let t = sec(i);
                    let ph = (t * rate) % 1.0;
                    let hit = (-ph * 38.0).exp();
                    let knock = body.run(r.next()) * hit;
                    let thump = low.run(r.next()) * hit * 2.2;
                    knock * 0.8 + thump
                })
                .collect();
            add(
                &mut out,
                &noise(len, seed + 5, Mode::High, 0.7, |_| 3500.0, |_| 0.12),
                0.0,
                1.0,
            );
            out
        }
        // A blowtorch (#669): a roaring flame, a low turbulent rush that flutters, over a
        // bright hiss where it bites.
        "torch" => {
            let len = 1.7;
            let mut out = noise(
                len,
                seed,
                Mode::Band,
                0.6,
                |t| 520.0 + 160.0 * (t * 3.1 * TAU).sin(),
                |t| 0.75 + 0.2 * (t * 11.0 * TAU).sin() * (t * 2.3 * TAU).sin(),
            );
            add(
                &mut out,
                &noise(len, seed + 3, Mode::Low, 0.8, |_| 180.0, |_| 0.9),
                0.0,
                0.8,
            );
            add(
                &mut out,
                &noise(len, seed + 9, Mode::High, 0.7, |_| 4200.0, |_| 0.22),
                0.0,
                1.0,
            );
            out
        }
        // Pouring sand or snow (#521): a soft, dry hiss of countless grains, swelling and
        // easing, over a low rustle.
        "pour" => {
            let mut out = noise(
                1.8,
                seed,
                Mode::Band,
                0.9,
                |_| 2600.0,
                |t| 0.6 + 0.25 * (t * 1.7 * TAU).sin() + 0.15 * (t * 5.3 * TAU).sin(),
            );
            add(
                &mut out,
                &grains(1.8, 160.0, (1500.0, 6000.0), 0.002, seed + 3, 0.5, 1.0),
                0.0,
                0.7,
            );
            add(
                &mut out,
                &noise(1.8, seed + 7, Mode::Band, 0.8, |_| 420.0, flat),
                0.0,
                0.35,
            );
            out
        }
        _ => return None,
    };
    Some(finish_loop(out, 0.55))
}

/// A loop made seamless and scaled to `peak` (no fade-out: it repeats).
/// Something hitting `surface` (#651): a bullet stopping on it, a grenade bouncing off it.
/// Every take is detuned and timed a little differently.
pub fn impact(surface: crate::plan::Surface, seed: u32) -> Vec<f32> {
    use crate::plan::Surface::*;
    let mut r = Rng::new(seed ^ 0x1A2B);
    let detune = 1.0 + 0.12 * r.next();
    let click = |hz: f32, decay: f32| {
        noise(
            0.012,
            seed,
            Mode::High,
            0.7,
            move |_| hz,
            move |t| env(t, 0.0002, decay),
        )
    };
    let out = match surface {
        // A dull thud, then the soil crumbling back.
        Dirt => {
            let f = 95.0 * detune;
            let mut o = tone(0.12, move |t| f * (1.0 - t * 2.5), |t| env(t, 0.001, 38.0));
            let puff = noise(
                0.16,
                seed,
                Mode::Low,
                0.8,
                |t| 1400.0 - 5000.0 * t,
                |t| env(t, 0.002, 26.0) * 0.6,
            );
            add(&mut o, &puff, 0.0, 1.0);
            let crumble = grains(0.22, 70.0, (400.0, 1600.0), 0.006, seed, 0.35, 1.5);
            add(&mut o, &crumble, 0.015, 1.0);
            o
        }
        // A sharp crack with a ringing body, then chips skittering.
        Rock => {
            let mut o = click(3000.0, 160.0);
            let body = noise(
                0.08,
                seed.wrapping_add(1),
                Mode::Band,
                6.0,
                move |_| 1700.0 * detune,
                |t| env(t, 0.0005, 55.0) * 0.8,
            );
            add(&mut o, &body, 0.0, 1.0);
            let chips = grains(0.2, 45.0, (2500.0, 6500.0), 0.004, seed, 0.5, 2.0);
            add(&mut o, &chips, 0.02, 1.0);
            o
        }
        // A soft hiss with no edge.
        Sand => noise(
            0.2,
            seed,
            Mode::Band,
            1.2,
            move |t| (3400.0 - 3000.0 * t) * detune,
            |t| env(t, 0.006, 18.0) * 0.8,
        ),
        // A muffled, grainy crunch.
        Snow => {
            let mut o = grains(0.14, 160.0, (600.0, 2200.0), 0.005, seed, 0.9, 1.2);
            let pad = noise(
                0.12,
                seed,
                Mode::Low,
                0.7,
                |_| 900.0,
                |t| env(t, 0.004, 30.0) * 0.4,
            );
            add(&mut o, &pad, 0.0, 1.0);
            o
        }
        // A glassy tink: high inharmonic partials over a tick.
        Ice => {
            let mut o = click(5000.0, 250.0);
            for (k, ratio) in [1.0f32, 1.47, 2.09, 2.83].into_iter().enumerate() {
                let f = 2600.0 * detune * ratio;
                let d = 22.0 + 9.0 * k as f32;
                let s = tone(0.22, move |_| f, move |t| env(t, 0.0005, d) * 0.22);
                add(&mut o, &s, 0.0, 1.0);
            }
            o
        }
        // A clang: a struck plate ringing out.
        Metal => {
            let mut o = click(4000.0, 200.0);
            let ring = clang(0.55, 540.0 * detune, 9.0, seed);
            add(&mut o, &ring, 0.0, 1.0);
            o
        }
        // A hollow knock: two damped modes.
        Wood => {
            let mut o = click(2200.0, 180.0);
            for (f, d, g) in [(410.0, 45.0, 0.7), (960.0, 70.0, 0.4)] {
                let f = f * detune;
                let s = tone(0.12, move |_| f, move |t| env(t, 0.0008, d) * g);
                add(&mut o, &s, 0.0, 1.0);
            }
            o
        }
        // A plip: a rising bubble, then a little spray.
        Liquid => {
            let f = 650.0 * detune;
            let mut o = tone(
                0.05,
                move |t| f + 14_000.0 * t,
                |t| env(t, 0.001, 70.0) * 0.6,
            );
            let spray = noise(
                0.14,
                seed,
                Mode::High,
                0.6,
                |_| 2500.0,
                |t| env(t, 0.004, 30.0) * 0.35,
            );
            add(&mut o, &spray, 0.01, 1.0);
            o
        }
        // A soft thump into a body.
        Flesh => {
            let f = 120.0 * detune;
            let mut o = tone(0.09, move |t| f * (1.0 - t * 3.0), |t| env(t, 0.001, 45.0));
            let slap = noise(
                0.06,
                seed,
                Mode::Low,
                0.8,
                |_| 1800.0,
                |t| env(t, 0.0005, 70.0) * 0.5,
            );
            add(&mut o, &slap, 0.0, 1.0);
            o
        }
    };
    finish(out, 0.7)
}

/// The chip's noise channel (#651): a 15-bit LFSR clocked at `period(t)` samples (longer
/// is lower), its level stepped in sixteen levels by `amp(t)`.
fn lfsr(len: f32, seed: u32, period: impl Fn(f32) -> f32, amp: impl Fn(f32) -> f32) -> Vec<f32> {
    let mut reg: u16 = (seed as u16) | 1;
    let mut count = 0.0f32;
    let mut bit = 1.0f32;
    (0..n(len))
        .map(|i| {
            let t = sec(i);
            count += 1.0;
            if count >= period(t).max(1.0) {
                count = 0.0;
                let fb = (reg ^ (reg >> 1)) & 1;
                reg = (reg >> 1) | (fb << 14);
                bit = if reg & 1 == 1 { 1.0 } else { -1.0 };
            }
            bit * (amp(t) * 15.0).round() / 15.0
        })
        .collect()
}

/// The chip's triangle, its pitch falling: a 4-bit stepped triangle at `freq(t)`.
fn chip_tri(len: f32, freq: impl Fn(f32) -> f32, amp: impl Fn(f32) -> f32) -> Vec<f32> {
    let mut ph = 0.0f32;
    (0..n(len))
        .map(|i| {
            let t = sec(i);
            ph = (ph + freq(t) / RATE as f32) % 1.0;
            let tri = (4.0 * (ph - 0.5).abs() - 1.0) * 8.0;
            tri.round() / 8.0 * amp(t)
        })
        .collect()
}

/// An 8-bit explosion (#651), `size` 0–3: the noise channel sinking in pitch as its level
/// steps down, a triangle diving under it for the bigger ones.
pub fn chip_explosion(size: u8, seed: u32) -> Vec<f32> {
    let len = [0.45, 0.75, 1.1, 1.6][size.min(3) as usize];
    let start = [3.0, 5.0, 7.0, 9.0][size.min(3) as usize];
    let mut out = lfsr(
        len,
        seed,
        move |t| start + 40.0 * t / len,
        move |t| (1.0 - t / len).max(0.0).powf(1.6),
    );
    if size >= 1 {
        let tri = chip_tri(
            len * 0.6,
            |t| 160.0 * (1.0 - t * 1.4).max(0.25),
            move |t| (1.0 - t / (len * 0.6)).max(0.0) * 0.8,
        );
        add(&mut out, &tri, 0.0, 1.0);
    }
    finish(out, 0.8)
}

/// An 8-bit gunshot (#651): a short, high noise burst and a square blip falling.
/// `weight` 0 (a pistol) to 2 (a shotgun or rail) lengthens and lowers it.
pub fn chip_gun(weight: u8, seed: u32) -> Vec<f32> {
    let w = weight.min(2) as f32;
    let len = 0.12 + 0.12 * w;
    let mut out = lfsr(
        len,
        seed,
        move |t| 1.0 + w + 20.0 * t / len,
        move |t| (1.0 - t / len).max(0.0).powi(2),
    );
    let f0 = 900.0 - 250.0 * w;
    let mut ph = 0.0f32;
    let blip: Vec<f32> = (0..n(0.06))
        .map(|i| {
            let t = sec(i);
            ph = (ph + f0 * (1.0 - t * 8.0).max(0.2) / RATE as f32) % 1.0;
            if ph < 0.5 {
                0.5
            } else {
                -0.5
            }
        })
        .collect();
    add(&mut out, &blip, 0.0, 0.6);
    finish(out, 0.8)
}

/// A synth explosion (#651), `size` 0–3: white noise through a resonant low-pass sweeping
/// down, and a sine sub dropping under it, an analog drum machine's boom.
pub fn synth_explosion(size: u8, seed: u32) -> Vec<f32> {
    let s = size.min(3) as f32;
    let len = 0.7 + 0.7 * s;
    let mut out = noise(
        len,
        seed,
        Mode::Low,
        0.45,
        move |t| 6000.0 * (-t * (5.0 - s)).exp() + 160.0,
        move |t| env(t, 0.002, 3.2 - 0.6 * s),
    );
    let f0 = 110.0 - 12.0 * s;
    let sub = tone(
        len * 0.7,
        move |t| f0 * (-t * 3.0).exp() + 34.0,
        move |t| env(t, 0.003, 4.0 - 0.7 * s) * 0.9,
    );
    add(&mut out, &sub, 0.0, 1.0);
    let out: Vec<f32> = out.into_iter().map(|v| sat(v, 1.8)).collect();
    finish(out, 0.8)
}

/// A synth gunshot (#651): a resonant "pew" of a square falling fast over a noise snap.
/// `weight` 0 (a pistol) to 2 (a shotgun or rail).
pub fn synth_gun(weight: u8, seed: u32) -> Vec<f32> {
    let w = weight.min(2) as f32;
    let len = 0.15 + 0.15 * w;
    let mut out = noise(
        len,
        seed,
        Mode::Band,
        1.5,
        move |t| 4000.0 * (-t * 18.0).exp() + 600.0,
        move |t| env(t, 0.0005, 30.0 - 8.0 * w),
    );
    let f0 = 1800.0 - 500.0 * w;
    let mut ph = 0.0f32;
    let mut lp = Biquad::new(Mode::Low, 3000.0, 2.5);
    let pew: Vec<f32> = (0..n(len))
        .map(|i| {
            let t = sec(i);
            ph = (ph + f0 * (-t * 22.0).exp().max(0.08) / RATE as f32) % 1.0;
            let sq = if ph < 0.5 { 1.0 } else { -1.0 };
            lp.run(sq) * env(t, 0.001, 16.0 - 4.0 * w) * 0.5
        })
        .collect();
    add(&mut out, &pew, 0.0, 1.0);
    finish(out, 0.8)
}

fn finish_loop(v: Vec<f32>, peak: f32) -> Vec<f32> {
    let mut v = seamless(v, 0.15);
    let m = v.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if m > 0.0 {
        v.iter_mut().for_each(|s| *s *= peak / m);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|x| x * x).sum::<f32>() / v.len().max(1) as f32).sqrt()
    }

    #[test]
    fn every_sound_is_bounded_audible_and_ends_quiet() {
        let mut all: Vec<(String, Vec<f32>)> = Vec::new();
        for s in 0..4 {
            all.push((format!("explosion {s}"), explosion(s, 3)));
        }
        for k in BLAST_LAYERS {
            all.push((format!("layer {k}"), blast_layer(k, 3).unwrap()));
        }
        for (name, f) in [
            ("handgun", handgun as fn(u32) -> Vec<f32>),
            ("shotgun", shotgun),
            ("burst", burst_round),
            ("railgun", railgun),
            ("bow", bow),
            ("mortar", mortar),
            ("rocket", rocket),
            ("throw", throw),
            ("swing", swing),
            ("uppercut", uppercut),
            ("nudge", nudge),
            ("flame fist", flame_fist),
            ("flamethrower", flamethrower),
            ("zap", zap),
            ("bat", bat_hit),
            ("punch", punch),
            ("ricochet", ricochet),
            ("pellets", pellets),
            ("arrow", arrow_hit),
            ("bounce", bounce),
            ("splash", splash),
            ("girder", girder),
            ("drill", drill),
            ("mine", place_mine),
            ("plane", plane),
            ("chute", chute),
            ("rope", rope),
            ("jet", jet),
            ("mole", place_mole),
            ("heal", heal),
            ("wind up", wind_up),
        ] {
            all.push((name.into(), f(5)));
        }
        for (name, v) in &all {
            assert!(!v.is_empty(), "{name}: empty");
            assert!(
                v.iter().all(|x| x.is_finite() && x.abs() <= 1.0),
                "{name}: clips"
            );
            assert!(rms(v) > 0.01, "{name}: too quiet ({})", rms(v));
            assert!(v.last().unwrap().abs() < 0.02, "{name}: clicks at the end");
            assert!(v.len() < n(6.0), "{name}: too long");
        }
        assert!(blast_layer("sparkle", 1).is_none());
    }

    #[test]
    fn loops_are_seamless() {
        for kind in LOOPS {
            let v = loop_sound(kind, 4).unwrap();
            assert!(v.len() > n(0.5), "{kind}: too short");
            assert!(
                v.iter().all(|x| x.is_finite() && x.abs() <= 1.0),
                "{kind}: clips"
            );
            assert!(rms(&v) > 0.02, "{kind}: too quiet");
            // The wrap from the last sample to the first is no bigger a step than the
            // loop's ordinary sample-to-sample steps.
            let steps: Vec<f32> = v.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
            let typical = steps.iter().sum::<f32>() / steps.len() as f32;
            let wrap = (v[0] - v[v.len() - 1]).abs();
            let biggest = steps.iter().fold(0.0f32, |m, s| m.max(*s));
            assert!(
                wrap <= biggest.max(typical * 8.0),
                "{kind}: seam {wrap} vs {biggest}"
            );
        }
        assert!(loop_sound("kazoo", 1).is_none());
    }

    #[test]
    fn bigger_blasts_are_longer_and_deeper() {
        let small = explosion(0, 1);
        let huge = explosion(3, 1);
        assert!(huge.len() > small.len() * 2);
        // More of a huge blast's energy sits in the late tail.
        let tail = |v: &[f32]| rms(&v[v.len() / 2..]) / rms(v);
        assert!(tail(&huge) > tail(&small));
    }

    #[test]
    fn variations_differ() {
        assert_ne!(explosion(1, 1), explosion(1, 2));
        assert_ne!(handgun(1), handgun(2));
    }
}
