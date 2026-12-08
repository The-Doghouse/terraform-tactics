//! Themed music (#408), synthesized like the rest of the placeholder audio: no files, nothing
//! to license, and presentation only.
//!
//! A [`Song`] is a small description: tempo, key, a chord per bar, step patterns for the bass,
//! chords and drums, and which instruments play. The lead melody is composed from a seed: two
//! motifs, repeated and varied over the song in an A A' B A form, with strong beats landing on
//! chord tones. [`render`] plays a song into a stereo loop with a small reverb. Every note,
//! and the reverb's tail, wraps around the loop's end, so it repeats without a seam.
//!
//! [`TRACKS`] are the menu track plus one per theme. A theme names its own
//! (`music: "music/<id>"`, §6.4) and `AudioEngine::set_music` cross-fades to it.
//!
//! The same song plays in a [`Voicing`] chosen by the graphics style (#441), so the sound
//! matches the look: acoustic and orchestral instruments in a hall for the "remastered"
//! classic look, a chiptune with pulse leads, a triangle bass and noise drums for 8-bit,
//! and the clean synth palette for vector and flat.

use crate::synth::RATE;
use std::collections::BTreeMap;
use std::f32::consts::TAU;
use std::rc::Rc;

/// Every track: the menu's, then one per shipped theme.
pub const TRACKS: &[&str] = &[
    "menu",
    "grassland",
    "desert",
    "arctic",
    "volcanic",
    "urban",
    "jungle",
    "alien",
    "underwater",
];

/// One stereo sample.
pub type Stereo = [f32; 2];

/// How a song is voiced (#441): which instruments play its parts, and the room.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Voicing {
    /// Strings, piano, woodwinds, horns, an upright bass and orchestral or hand
    /// percussion, in a hall: the classic ("remastered") and mono looks.
    #[default]
    Orchestral,
    /// Pulse leads, a stepped triangle bass, noise drums and fast chord arpeggios, dry:
    /// the 8-bit look.
    Chip,
    /// The clean synth palette (squares, saws, FM, pads): the vector and flat looks.
    Synth,
}

impl Voicing {
    /// The voicing for a graphics style id (`tt_render::style::IDS`).
    pub fn for_style(id: &str) -> Voicing {
        match id {
            "pixel8" => Voicing::Chip,
            "vector" | "flat" => Voicing::Synth,
            _ => Voicing::Orchestral,
        }
    }

    /// The instrument that plays a part written for `inst`.
    fn inst(self, inst: Inst) -> Inst {
        use Inst::*;
        match self {
            Voicing::Synth => inst,
            Voicing::Orchestral => match inst {
                Square | Keys => Piano,
                Pluck => Harp,
                Bell => Celesta,
                Pad => Strings,
                Fm => Clarinet,
                Brass => Horn,
                // A held bass is the low strings, sawing under it all (#671).
                SubBass => Strings,
                SawBass | FunkBass => Upright,
                other => other,
            },
            Voicing::Chip => match inst {
                Square | Pluck | Keys | Marimba => Pulse25,
                Fm | Flute | Bell => Pulse12,
                Pad | Brass => Pulse50,
                SawBass | SubBass | FunkBass | Upright => Triangle,
                Strings | Piano | Horn | Clarinet | Harp => Pulse25,
                Celesta => Pulse12,
                other => other,
            },
        }
    }

    /// The drum that plays a part written for `d`.
    fn drum(self, d: Drum) -> Drum {
        use Drum::*;
        match self {
            Voicing::Synth => d,
            // The orchestra's snare is a field drum, not brushes (#671); hats tick soft.
            Voicing::Orchestral => match d {
                Kick => GranCassa,
                Clap => Snare,
                Hat | OpenHat => Brush,
                other => other,
            },
            Voicing::Chip => match d {
                Kick | Taiko | HandLo | GranCassa => ChipKick,
                Tom(f) => ChipTom(f),
                HandHi => ChipTom(330.0),
                Snare | Clap | Brush => ChipNoise(0.16),
                Hat | Shaker | Block => ChipNoise(0.035),
                OpenHat => ChipNoise(0.12),
                Crash => ChipNoise(0.5),
                other => other,
            },
        }
    }

    /// Level of a (voiced) drum: the hall's brushes and shakers sit back under the strings.
    fn drum_gain(self, d: Drum) -> f32 {
        match (self, d) {
            (Voicing::Orchestral, Drum::Shaker | Drum::Brush) => 0.55,
            (Voicing::Orchestral, Drum::Crash) => 0.6,
            _ => 1.0,
        }
    }

    /// Reverb send for a song written with `wet`.
    fn reverb(self, wet: f32) -> f32 {
        match self {
            Voicing::Orchestral => (wet * 1.3).clamp(0.3, 0.6),
            Voicing::Chip => 0.0,
            Voicing::Synth => wet,
        }
    }
}

struct Rng(u32);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
    /// Uniform in `[0, 1)`.
    fn unit(&mut self) -> f32 {
        (self.next() >> 8) as f32 / (1u32 << 24) as f32
    }
    /// Uniform in `[-1, 1)`.
    fn signed(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() as usize) % n.max(1)
    }
}

fn midi_hz(m: f32) -> f32 {
    440.0 * 2f32.powf((m - 69.0) / 12.0)
}

/// A pitched instrument.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Inst {
    /// A soft square with a quick decay: bright and bouncy.
    Square,
    /// A plucked string (Karplus–Strong).
    Pluck,
    /// An inharmonic FM bell.
    Bell,
    /// Wooden bars: a fundamental and a fourth partial.
    #[allow(dead_code)]
    // in the palette for writing songs; #671's martial score doesn't use it
    Marimba,
    /// A filtered saw bass.
    SawBass,
    /// A round sine bass.
    SubBass,
    /// A saw bass with a resonant filter snapping shut.
    #[allow(dead_code)]
    // in the palette for writing songs; #671's martial score doesn't use it
    FunkBass,
    /// Detuned saws through a slow low-pass.
    Pad,
    /// An electric piano: gentle FM with tremolo.
    Keys,
    /// A wobbling FM lead.
    Fm,
    /// A slow-swelling brass-ish saw.
    Brass,
    /// A breathy sine with vibrato.
    Flute,
    /// A bowed string section: detuned saws, slow bow, vibrato, a warm body (#441).
    Strings,
    /// A piano: slightly inharmonic partials, two strings a note, a felt hammer.
    Piano,
    /// A French horn: a dark, swelling brass tone.
    Horn,
    /// A clarinet: odd harmonics and breath.
    Clarinet,
    /// An upright bass, plucked.
    Upright,
    /// Chip pulse waves, 12.5%, 25% and 50% duty, with stepped volume.
    Pulse12,
    /// See [`Inst::Pulse12`].
    Pulse25,
    /// See [`Inst::Pulse12`].
    Pulse50,
    /// The chip's 4-bit stepped triangle (bass).
    Triangle,
    /// A concert harp: a soft-plucked string with a wooden body (#457).
    Harp,
    /// A celesta: struck steel bars over wooden resonators, a music-box shimmer (#457).
    Celesta,
}

/// A drum.
#[derive(Clone, Copy, Debug)]
enum Drum {
    Kick,
    Snare,
    Hat,
    OpenHat,
    #[allow(dead_code)] // in the palette for writing songs; #671's martial score doesn't use it
    Shaker,
    #[allow(dead_code)] // in the palette for writing songs; #671's martial score doesn't use it
    Clap,
    /// A big low drum.
    Taiko,
    /// A pitched tom, Hz.
    Tom(f32),
    /// Hand drums: a low and a high (bongo, doumbek).
    HandLo,
    HandHi,
    /// A wooden click.
    #[allow(dead_code)]
    // in the palette for writing songs; #671's martial score doesn't use it
    Block,
    /// The orchestra's bass drum (gran cassa): low, soft, long (#441).
    GranCassa,
    /// Brushes on a snare.
    Brush,
    /// Chip kick: a triangle diving in pitch.
    ChipKick,
    /// Chip tom: a triangle falling from a pitch, Hz.
    ChipTom(f32),
    /// Chip noise burst, s long.
    ChipNoise(f32),
    /// A crash cymbal (a suspended cymbal in the hall): a bright wash ringing out (#650).
    Crash,
}

/// A two-pole state-variable filter (Chamberlin), low-pass output.
struct Svf {
    low: f32,
    band: f32,
}

impl Svf {
    fn new() -> Svf {
        Svf {
            low: 0.0,
            band: 0.0,
        }
    }
    /// One sample at `cutoff` Hz with damping `q` (2 = none, small = resonant).
    fn low(&mut self, x: f32, cutoff: f32, q: f32) -> f32 {
        // 2 sin(πf/R) ≈ 2πf/R well below Nyquist, and the cutoff is capped there.
        let f = TAU * cutoff.min(RATE as f32 / 8.0) / RATE as f32;
        self.low += f * self.band;
        let high = x - self.low - q * self.band;
        self.band += f * high;
        self.low
    }
    /// One sample of the band-pass output: a resonance at `cutoff`.
    fn band(&mut self, x: f32, cutoff: f32, q: f32) -> f32 {
        self.low(x, cutoff, q);
        self.band
    }
}

/// Slow random wander in `[-1, 1]`: a smoothed noise for the drift of a player's pitch or
/// bow pressure, so held notes aren't machine-steady (#457).
struct Drift {
    v: f32,
    target: f32,
    left: usize,
}

impl Drift {
    fn new(rng: &mut Rng) -> Drift {
        Drift {
            v: rng.signed() * 0.5,
            target: rng.signed(),
            left: 0,
        }
    }
    fn next(&mut self, rng: &mut Rng, every: usize) -> f32 {
        if self.left == 0 {
            self.target = rng.signed();
            self.left = every;
        }
        self.left -= 1;
        self.v += (self.target - self.v) / every as f32;
        self.v
    }
}

/// Sum of sine partials: `f(t, amps)` sets each partial's amplitude and returns the overall
/// gain. It runs at a control rate (every [`CONTROL`] samples) with both interpolated
/// between, and each partial is a rotating phasor rather than a `sin` call, so a note of
/// a dozen partials costs little. Partials above 9 kHz are skipped (#457).
fn additive(n: usize, freqs: &[f32], mut f: impl FnMut(f32, &mut [f32]) -> f32) -> Vec<f32> {
    let m = freqs.len();
    let rot: Vec<(f32, f32)> = freqs
        .iter()
        .map(|&h| {
            let w = TAU * h / RATE as f32;
            (w.cos(), w.sin())
        })
        .collect();
    let live: Vec<bool> = freqs.iter().map(|&h| h < 9000.0).collect();
    let mut z: Vec<(f32, f32)> = vec![(1.0, 0.0); m];
    let (mut a0, mut a1) = (vec![0.0f32; m], vec![0.0f32; m]);
    let mut g0 = f(0.0, &mut a0);
    let mut g1 = g0;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let r = i % CONTROL;
        if r == 0 {
            a0.copy_from_slice(&a1);
            g0 = g1;
            if i == 0 {
                f(0.0, &mut a0);
            }
            g1 = f(secs(i + CONTROL), &mut a1);
            if i == 0 {
                g0 = g1.min(g0);
            }
        }
        let u = r as f32 / CONTROL as f32;
        let mut v = 0.0;
        for k in 0..m {
            if !live[k] {
                continue;
            }
            let (c, s) = z[k];
            let (rc, rs) = rot[k];
            z[k] = (c * rc - s * rs, c * rs + s * rc);
            v += z[k].1 * (a0[k] + (a1[k] - a0[k]) * u);
        }
        // Renormalise the phasors now and then so rounding can't grow them.
        if r == 0 {
            for q in z.iter_mut() {
                let len = (q.0 * q.0 + q.1 * q.1).sqrt();
                *q = (q.0 / len, q.1 / len);
            }
        }
        out.push(v * (g0 + (g1 - g0) * u));
    }
    out
}

/// Samples between control-rate updates in [`additive`].
const CONTROL: usize = 32;

/// A band-limited saw step (PolyBLEP).
fn blep_saw(phase: f32, dt: f32) -> f32 {
    let mut v = 2.0 * phase - 1.0;
    if phase < dt {
        let t = phase / dt;
        v -= t + t - t * t - 1.0;
    } else if phase > 1.0 - dt {
        let t = (phase - 1.0) / dt;
        v -= t * t + t + t + 1.0;
    }
    v
}

/// Attack–decay–sustain–release envelope at `t` seconds of a note held `hold` seconds.
fn adsr(t: f32, hold: f32, a: f32, d: f32, s: f32, r: f32) -> f32 {
    let on = |t: f32| {
        if t < a {
            t / a
        } else if t < a + d {
            1.0 - (1.0 - s) * (t - a) / d
        } else {
            s
        }
    };
    if t <= hold {
        on(t)
    } else {
        (on(hold) * (1.0 - (t - hold) / r)).max(0.0)
    }
}

fn secs(n: usize) -> f32 {
    n as f32 / RATE as f32
}

/// `n` samples of `f(t)`, `t` in seconds.
fn samples(n: usize, f: impl FnMut(f32) -> f32) -> Vec<f32> {
    (0..n).map(secs).map(f).collect()
}

fn len_s(seconds: f32) -> usize {
    (seconds * RATE as f32) as usize
}

/// One note of `inst` at `hz`, held `hold` seconds (it may ring longer).
fn note(inst: Inst, hz: f32, hold: f32, rng: &mut Rng) -> Vec<f32> {
    let dt = hz / RATE as f32;
    match inst {
        Inst::Square => {
            let n = len_s(hold + 0.12);
            let mut ph = 0.0f32;
            let mut f = Svf::new();
            samples(n, |t| {
                ph = (ph + dt) % 1.0;
                let sq = blep_saw(ph, dt) - blep_saw((ph + 0.5) % 1.0, dt);
                let env = adsr(t, hold, 0.004, 0.12, 0.45, 0.1);
                f.low(sq, 900.0 + 3500.0 * env, 1.2) * env * 0.5
            })
        }
        Inst::Pluck => {
            // Karplus–Strong: a noise burst circulating through a damped delay line.
            let period = ((RATE as f32 / hz) as usize).max(2);
            let mut line: Vec<f32> = (0..period).map(|_| rng.signed() * 0.6).collect();
            let n = len_s(hold.max(0.5) + 1.2);
            let mut out = Vec::with_capacity(n);
            let mut prev = 0.0f32;
            for i in 0..n {
                let j = i % period;
                let v = line[j];
                let damped = 0.5 * (v + prev) * 0.996;
                prev = v;
                line[j] = damped;
                out.push(v);
            }
            out
        }
        Inst::Bell => {
            let n = len_s(2.6);
            let (mut pc, mut pm) = (0.0f32, 0.0f32);
            samples(n, |t| {
                pc += TAU * hz / RATE as f32;
                pm += TAU * hz * 3.5 / RATE as f32;
                let index = 2.6 * (-t * 3.0).exp();
                (pc + index * pm.sin()).sin() * (-t * 2.2).exp() * 0.5
            })
        }
        Inst::Marimba => {
            // Rosewood bars (#457): the fundamental, the tuned overtone near 3.9× and one
            // near 9.2×, the low notes ringing longer, a yarn mallet's thump.
            let n = len_s(1.2);
            let freqs = [hz, hz * 3.93, hz * 9.2];
            let mut mallet = Svf::new();
            let ring = 2.2 + hz / 180.0;
            let mut out = additive(n, &freqs, |t, amps| {
                amps[0] = (-t * ring).exp();
                amps[1] = 0.28 * (-t * ring * 4.0).exp();
                amps[2] = 0.07 * (-t * ring * 9.0).exp();
                (t / 0.002).min(1.0) * 0.6
            });
            for (i, v) in out.iter_mut().enumerate().take(len_s(0.008)) {
                *v += mallet.low(rng.signed(), 900.0, 1.0)
                    * 0.25
                    * (1.0 - i as f32 / len_s(0.008) as f32);
            }
            out
        }
        Inst::SawBass => {
            let n = len_s(hold + 0.08);
            let mut ph = 0.0f32;
            let mut f = Svf::new();
            samples(n, |t| {
                ph = (ph + dt) % 1.0;
                let env = adsr(t, hold, 0.005, 0.15, 0.7, 0.06);
                f.low(blep_saw(ph, dt), 260.0 + 900.0 * (-t * 9.0).exp(), 1.0) * env * 0.8
            })
        }
        Inst::SubBass => {
            let n = len_s(hold + 0.1);
            samples(n, |t| {
                let w = TAU * hz * t;
                let env = adsr(t, hold, 0.01, 0.2, 0.8, 0.08);
                (w.sin() + 0.25 * (2.0 * w).sin()) * env * 0.8
            })
        }
        Inst::FunkBass => {
            let n = len_s(hold + 0.05);
            let mut ph = 0.0f32;
            let mut f = Svf::new();
            samples(n, |t| {
                ph = (ph + dt) % 1.0;
                let env = adsr(t, hold, 0.003, 0.1, 0.6, 0.04);
                let cut = 300.0 + 2400.0 * (-t * 14.0).exp();
                f.low(blep_saw(ph, dt), cut, 0.35) * env * 0.6
            })
        }
        Inst::Pad => {
            let n = len_s(hold + 1.2);
            let det = [0.995f32, 1.0, 1.006];
            let mut ph = [rng.unit(), rng.unit(), rng.unit()];
            let mut f = Svf::new();
            samples(n, |t| {
                let mut v = 0.0;
                for k in 0..3 {
                    let d = dt * det[k];
                    ph[k] = (ph[k] + d) % 1.0;
                    v += blep_saw(ph[k], d);
                }
                let env = adsr(t, hold, 0.6, 0.5, 0.8, 1.1);
                f.low(v / 3.0, 500.0 + 700.0 * env, 1.3) * env * 0.5
            })
        }
        Inst::Keys => {
            let n = len_s(hold + 0.6);
            samples(n, |t| {
                let w = TAU * hz * t;
                let index = 1.2 * (-t * 4.0).exp();
                let env = adsr(t, hold, 0.004, 0.8, 0.35, 0.5);
                let trem = 1.0 + 0.15 * (TAU * 5.0 * t).sin();
                (w + index * w.sin()).sin() * env * trem * 0.45
            })
        }
        Inst::Fm => {
            let n = len_s(hold + 0.3);
            let mut pc = 0.0f32;
            samples(n, |t| {
                let vib = 1.0 + 0.012 * (TAU * 5.5 * t).sin() * (t * 3.0).min(1.0);
                pc += TAU * hz * vib / RATE as f32;
                let env = adsr(t, hold, 0.03, 0.2, 0.7, 0.25);
                (pc + (1.5 + env) * (pc * 1.414).sin()).sin() * env * 0.4
            })
        }
        Inst::Brass => {
            let n = len_s(hold + 0.2);
            let mut ph = 0.0f32;
            let mut f = Svf::new();
            samples(n, |t| {
                ph = (ph + dt) % 1.0;
                let env = adsr(t, hold, 0.08, 0.2, 0.8, 0.15);
                f.low(blep_saw(ph, dt), 300.0 + 1800.0 * env, 1.1) * env * 0.5
            })
        }
        Inst::Strings => {
            // A section (#457): five players, each a band-limited saw with their own tuning,
            // drifting pitch and vibrato that comes in after the bow settles; the bow's hiss
            // on the attack; then the instrument bodies (three wooden resonances) and a
            // tone that opens as the bow presses in.
            let n = len_s(hold + 0.7);
            let players = 5;
            let tune: Vec<f32> = (0..players).map(|_| 1.0 + rng.signed() * 0.004).collect();
            let rates: Vec<f32> = (0..players).map(|_| 4.8 + rng.unit() * 1.2).collect();
            let starts: Vec<f32> = (0..players).map(|_| rng.unit() * 0.04).collect();
            let mut ph: Vec<f32> = (0..players).map(|_| rng.unit()).collect();
            let mut drift: Vec<Drift> = (0..players).map(|_| Drift::new(rng)).collect();
            let (mut tone, mut b1, mut b2, mut b3, mut hiss, mut hp) = (
                Svf::new(),
                Svf::new(),
                Svf::new(),
                Svf::new(),
                Svf::new(),
                Svf::new(),
            );
            let mut out = Vec::with_capacity(n);
            let mut wander = vec![0.0f32; players];
            for i in 0..n {
                let t = secs(i);
                if i % CONTROL == 0 {
                    for k in 0..players {
                        wander[k] = drift[k].next(rng, 75);
                    }
                }
                let mut v = 0.0;
                for k in 0..players {
                    if t < starts[k] {
                        continue;
                    }
                    let tk = t - starts[k];
                    let vib = 0.0045
                        * (TAU * rates[k] * tk + k as f32).sin()
                        * ((tk - 0.25).max(0.0) * 2.0).min(1.0);
                    let d = dt * tune[k] * (1.0 + vib + 0.002 * wander[k]);
                    ph[k] = (ph[k] + d) % 1.0;
                    // Each player's bow lands a moment apart.
                    v += blep_saw(ph[k], d) * (tk / 0.12).min(1.0);
                }
                v /= players as f32;
                let env = adsr(t, hold, 0.18, 0.3, 0.85, 0.55);
                let bow =
                    hiss.band(rng.signed(), 3200.0, 0.7) * (0.05 + 0.25 * (-t * 12.0).exp()) * env;
                let x = v + bow;
                let body = 0.6 * b1.band(x, 290.0, 0.6)
                    + 0.5 * b2.band(x, 520.0, 0.7)
                    + 0.35 * b3.band(x, 2600.0, 0.9);
                let warm = tone.low(x, (hz * 5.0).clamp(900.0, 3000.0) * (0.6 + 0.5 * env), 1.2);
                let y = 0.55 * warm + 0.6 * body;
                // Take off the rumble below the instruments.
                out.push((y - hp.low(y, 70.0, 1.4)) * 0.7);
            }
            out
        }
        Inst::Piano => {
            // Up to 14 partials below 8 kHz, stretched like a real string's, each from two
            // strings a hair apart (the beating of a piano's unisons), the upper ones bright
            // for the hammer's first instant; a felt thump; dampers on release (#457).
            let n = len_s(hold + 1.4);
            let top = ((8000.0 / hz) as usize).clamp(4, 14);
            let mut freqs = Vec::with_capacity(top * 2);
            let mut base = Vec::with_capacity(top * 2);
            let mut decays = Vec::with_capacity(top * 2);
            for k in 1..=top {
                let kf = k as f32;
                let fk = hz * kf * (1.0 + 0.0004 * kf * kf).sqrt();
                for detune in [1.0, 1.0 + 0.0007 / kf.sqrt()] {
                    freqs.push(fk * detune);
                    base.push(0.5 / kf.powf(1.3));
                    decays.push(0.8 + 0.5 * kf + hz / 400.0);
                }
            }
            let mut out = additive(n, &freqs, |t, amps| {
                let strike = (-t * 30.0).exp();
                for k in 0..amps.len() {
                    let kf = (k / 2 + 1) as f32;
                    amps[k] = base[k]
                        * (-t * decays[k]).exp()
                        * (1.0 + 0.8 * (kf / 6.0).min(1.0) * strike);
                }
                let damp = if t < hold {
                    1.0
                } else {
                    (-(t - hold) * 7.0).exp()
                };
                damp * 0.45
            });
            let mut hammer = Svf::new();
            let thump = len_s(0.012);
            for (i, v) in out.iter_mut().enumerate() {
                if i < thump {
                    *v += hammer.low(rng.signed(), 1800.0, 1.2)
                        * (1.0 - i as f32 / thump as f32)
                        * 0.135;
                }
                *v *= (secs(i) / 0.002).min(1.0);
            }
            out
        }
        Inst::Horn => {
            // A French horn (#457): harmonics falling steeply (a dark tone), the upper ones
            // blooming in as the note swells, a breath of air, late vibrato.
            let n = len_s(hold + 0.35);
            let freqs: Vec<f32> = (1..=12).map(|k| hz * k as f32).collect();
            let mut air = Svf::new();
            let mut drift = Drift::new(rng);
            let wander = 1.0 + 0.0015 * drift.next(rng, 1);
            let mut out = additive(n, &freqs, |t, amps| {
                let env = adsr(t, hold, 0.09, 0.25, 0.8, 0.28);
                let bloom = env * env;
                for (k, a) in amps.iter_mut().enumerate() {
                    let kf = (k + 1) as f32;
                    let f = hz * kf;
                    let dark = if f > 700.0 {
                        (-(f - 700.0) / 900.0).exp()
                    } else {
                        1.0
                    };
                    *a = dark / kf.powf(1.1) * if k < 2 { 1.0 } else { bloom };
                }
                env * 0.45 * wander
            });
            for (i, v) in out.iter_mut().enumerate() {
                let t = secs(i);
                let env = adsr(t, hold, 0.09, 0.25, 0.8, 0.28);
                *v += air.band(rng.signed(), hz * 2.0, 1.0) * 0.03 * env;
            }
            out
        }
        Inst::Clarinet => {
            // A clarinet (#457): odd harmonics strong, even ones faint, all rolling off above
            // 1.5 kHz, the upper ones arriving a moment after the reed speaks; breath; a
            // gentle late vibrato.
            let n = len_s(hold + 0.2);
            let vib_rate = 4.8 + rng.unit() * 0.8;
            let freqs: Vec<f32> = (1..=14).map(|k| hz * k as f32).collect();
            let mut breath = Svf::new();
            let mut out = additive(n, &freqs, |t, amps| {
                for (k, a) in amps.iter_mut().enumerate() {
                    let kf = (k + 1) as f32;
                    let f = hz * kf;
                    let odd = if k % 2 == 0 {
                        1.0 / kf.powf(0.9)
                    } else {
                        0.06 / kf
                    };
                    let roll = if f > 1500.0 {
                        (-(f - 1500.0) / 1100.0).exp()
                    } else {
                        1.0
                    };
                    let speak = (t / (0.015 * kf.sqrt())).min(1.0);
                    *a = odd * roll * speak;
                }
                let vib =
                    1.0 + 0.04 * (TAU * vib_rate * t).sin() * ((t - 0.35).max(0.0) * 2.0).min(1.0);
                adsr(t, hold, 0.045, 0.1, 0.85, 0.15) * 0.4 * vib
            });
            for (i, v) in out.iter_mut().enumerate() {
                let t = secs(i);
                *v += breath.band(rng.signed(), hz * 2.5, 0.8)
                    * 0.05
                    * adsr(t, hold, 0.03, 0.1, 0.7, 0.1);
            }
            out
        }
        Inst::Harp => {
            // Karplus–Strong with a soft, finger-plucked excitation (low-passed noise, with
            // the pluck point's comb), a gentle loss filter, and a wooden soundboard.
            let period = (RATE as f32 / hz).max(2.0);
            let len = period.floor() as usize;
            let frac = period - len as f32;
            let mut ex = Svf::new();
            let raw: Vec<f32> = (0..len)
                .map(|_| ex.low(rng.signed(), hz * 6.0, 1.4))
                .collect();
            let pick = (len / 7).max(1);
            let mut line: Vec<f32> = (0..len)
                .map(|i| 0.9 * (raw[i] - raw[(i + len - pick) % len]))
                .collect();
            let n = len_s(hold.max(0.6) + 2.2);
            let decay = 0.9985 - hz / 400_000.0;
            let mut prev = 0.0f32;
            let (mut b1, mut b2) = (Svf::new(), Svf::new());
            (0..n)
                .map(|i| {
                    let j = i % len;
                    let v = line[j];
                    // Linear-interpolated fractional delay keeps the pitch in tune.
                    let s = v * (1.0 - frac * 0.5) + prev * frac * 0.5;
                    line[j] = (0.5 * (v + prev)) * decay;
                    prev = v;
                    let body = 0.4 * b1.band(s, 240.0, 0.8) + 0.25 * b2.band(s, 1100.0, 1.0);
                    (s + body) * 0.7
                })
                .collect()
        }
        Inst::Celesta => {
            // Struck steel bars over resonators: a clear fundamental, the octave and a
            // high, quickly fading partial; a felt hammer's tick.
            let n = len_s(2.4);
            let freqs = [hz, hz * 2.0, hz * 4.0, hz * 6.1];
            let mut hammer = Svf::new();
            let mut out = additive(n, &freqs, |t, amps| {
                amps[0] = (-t * (1.4 + hz / 1500.0)).exp();
                amps[1] = 0.22 * (-t * 3.5).exp();
                amps[2] = 0.12 * (-t * 9.0).exp();
                amps[3] = 0.05 * (-t * 22.0).exp();
                (t / 0.0015).min(1.0) * 0.55
            });
            for (i, v) in out.iter_mut().enumerate().take(len_s(0.006)) {
                *v += hammer.low(rng.signed(), 2500.0, 1.3)
                    * 0.15
                    * (1.0 - i as f32 / len_s(0.006) as f32);
            }
            out
        }
        Inst::Upright => {
            // A muted Karplus–Strong pluck over a round fundamental.
            let period = ((RATE as f32 / hz) as usize).max(2);
            let mut line: Vec<f32> = (0..period).map(|_| rng.signed() * 0.5).collect();
            let n = len_s(hold.max(0.3) + 0.4);
            let mut prev = 0.0f32;
            (0..n)
                .map(|i| {
                    let t = secs(i);
                    let j = i % period;
                    let v = line[j];
                    line[j] = 0.5 * (v + prev) * 0.993;
                    prev = v;
                    let env = adsr(t, hold, 0.004, 0.4, 0.5, 0.12);
                    (0.5 * v + 0.6 * (TAU * hz * t).sin() * (-t * 3.0).exp()) * env * 0.8
                })
                .collect()
        }
        Inst::Pulse12 | Inst::Pulse25 | Inst::Pulse50 => {
            let duty = match inst {
                Inst::Pulse12 => 0.125,
                Inst::Pulse25 => 0.25,
                _ => 0.5,
            };
            let n = len_s(hold + 0.05);
            let mut ph = 0.0f32;
            samples(n, |t| {
                ph = (ph + dt) % 1.0;
                let p = blep_saw(ph, dt) - blep_saw((ph + 1.0 - duty) % 1.0, dt);
                // The chip's 4-bit volume: the envelope moves in steps.
                let env = (adsr(t, hold, 0.002, 0.25, 0.6, 0.04) * 15.0).round() / 15.0;
                p * env * 0.3
            })
        }
        Inst::Triangle => {
            let n = len_s(hold + 0.02);
            let mut ph = 0.0f32;
            samples(n, |t| {
                ph = (ph + dt) % 1.0;
                let tri = 4.0 * (ph - 0.5).abs() - 1.0;
                let stepped = (tri * 7.5).round() / 7.5;
                stepped * if t < hold { 1.0 } else { 0.0 } * 0.55
            })
        }
        Inst::Flute => {
            let n = len_s(hold + 0.25);
            let mut pc = 0.0f32;
            let mut breath = Svf::new();
            samples(n, |t| {
                let vib = 1.0 + 0.006 * (TAU * 5.0 * t).sin() * (t * 2.0).min(1.0);
                pc += TAU * hz * vib / RATE as f32;
                let env = adsr(t, hold, 0.07, 0.1, 0.85, 0.2);
                // Breath all through, and a chiff of air as the note speaks (#457).
                let air =
                    breath.band(rng.signed(), hz * 2.0, 0.9) * (0.06 + 0.35 * (-t * 25.0).exp());
                (pc.sin() + 0.12 * (2.0 * pc).sin() + 0.04 * (3.0 * pc).sin() + air) * env * 0.45
            })
        }
    }
}

/// One drum hit.
fn hit(d: Drum, rng: &mut Rng) -> Vec<f32> {
    let tone = |n: usize, f0: f32, f1: f32, decay: f32, sweep: f32| {
        let mut ph = 0.0f32;
        (0..n)
            .map(move |i| {
                let t = secs(i);
                let f = f1 + (f0 - f1) * (-t * sweep).exp();
                ph += TAU * f / RATE as f32;
                ph.sin() * (-t * decay).exp()
            })
            .collect::<Vec<f32>>()
    };
    let mut noise = |n: usize, decay: f32, hp: bool| {
        let mut lp = 0.0f32;
        samples(n, |t| {
            let x = rng.signed();
            lp += 0.25 * (x - lp);
            let v = if hp { x - lp } else { lp };
            v * (-t * decay).exp()
        })
    };
    let add = |a: Vec<f32>, b: Vec<f32>, gb: f32| {
        let n = a.len().max(b.len());
        (0..n)
            .map(|i| a.get(i).copied().unwrap_or(0.0) + gb * b.get(i).copied().unwrap_or(0.0))
            .collect::<Vec<f32>>()
    };
    match d {
        Drum::Kick => add(
            tone(len_s(0.4), 150.0, 45.0, 9.0, 30.0),
            noise(400, 200.0, true),
            0.3,
        ),
        Drum::Snare => add(
            noise(len_s(0.25), 16.0, true),
            tone(len_s(0.15), 220.0, 180.0, 22.0, 20.0),
            0.5,
        )
        .into_iter()
        .map(|v| v * 0.7)
        .collect(),
        Drum::Hat => noise(len_s(0.06), 70.0, true)
            .into_iter()
            .map(|v| v * 0.35)
            .collect(),
        Drum::OpenHat => noise(len_s(0.3), 11.0, true)
            .into_iter()
            .map(|v| v * 0.25)
            .collect(),
        Drum::Shaker => {
            let n = noise(len_s(0.08), 40.0, true);
            n.iter()
                .enumerate()
                .map(|(i, v)| v * (secs(i) / 0.012).min(1.0) * 0.25)
                .collect()
        }
        Drum::Clap => {
            let n = noise(len_s(0.25), 14.0, true);
            n.iter()
                .enumerate()
                .map(|(i, v)| {
                    let t = secs(i);
                    // Three quick slaps, then the tail.
                    let slap = if t < 0.03 {
                        ((t * 100.0) % 1.0 < 0.5) as u8 as f32
                    } else {
                        1.0
                    };
                    v * slap * 0.6
                })
                .collect()
        }
        Drum::Taiko => add(
            tone(len_s(0.9), 110.0, 62.0, 4.5, 12.0),
            noise(len_s(0.1), 30.0, false),
            0.6,
        ),
        Drum::Tom(f) => tone(len_s(0.5), f * 1.4, f, 7.0, 18.0)
            .into_iter()
            .map(|v| v * 0.8)
            .collect(),
        Drum::HandLo => add(
            tone(len_s(0.3), 190.0, 140.0, 12.0, 30.0),
            noise(300, 80.0, true),
            0.4,
        )
        .into_iter()
        .map(|v| v * 0.7)
        .collect(),
        Drum::HandHi => add(
            tone(len_s(0.18), 420.0, 360.0, 22.0, 40.0),
            noise(500, 60.0, true),
            0.6,
        )
        .into_iter()
        .map(|v| v * 0.55)
        .collect(),
        Drum::Crash => {
            // Bright noise and a cluster of inharmonic square partials (a cymbal's metal),
            // a soft attack, ringing out over two seconds.
            let n = len_s(2.2);
            let ring = [345.0f32, 527.0, 811.0, 1043.0, 1377.0, 1789.0];
            let mut ph = [0.0f32; 6];
            let wash = noise(n, 1.6, true);
            (0..n)
                .map(|i| {
                    let t = secs(i);
                    let mut m = 0.0;
                    for (p, f) in ph.iter_mut().zip(ring) {
                        *p = (*p + f / RATE as f32) % 1.0;
                        m += if *p < 0.5 { 1.0 } else { -1.0 };
                    }
                    let attack = (t / 0.006).min(1.0);
                    (wash[i] * 0.6 + m * 0.03 * (-t * 3.0).exp()) * attack * 0.45
                })
                .collect()
        }
        Drum::Block => tone(len_s(0.08), 1100.0, 1000.0, 45.0, 10.0)
            .into_iter()
            .map(|v| v * 0.4)
            .collect(),
        Drum::GranCassa => add(
            tone(len_s(1.0), 70.0, 48.0, 3.5, 8.0),
            noise(len_s(0.08), 40.0, false),
            0.4,
        )
        .into_iter()
        .map(|v| v * 0.8)
        .collect(),
        Drum::Brush => {
            let n = noise(len_s(0.22), 12.0, true);
            n.iter()
                .enumerate()
                .map(|(i, v)| v * (secs(i) / 0.015).min(1.0) * 0.3)
                .collect()
        }
        Drum::ChipKick | Drum::ChipTom(_) => {
            let (f0, f1, len) = match d {
                Drum::ChipTom(f) => (f * 1.6, f, 0.18),
                _ => (220.0, 40.0, 0.12),
            };
            let mut ph = 0.0f32;
            samples(len_s(len), |t| {
                let f = f1 + (f0 - f1) * (-t * 30.0).exp();
                ph = (ph + f / RATE as f32) % 1.0;
                let tri = 4.0 * (ph - 0.5).abs() - 1.0;
                (tri * 7.5).round() / 7.5 * 0.7
            })
        }
        Drum::ChipNoise(len) => {
            // A 15-bit LFSR, sampled and held at a chip-ish rate, in 4-bit volume steps.
            let mut lfsr: u16 = 1;
            let mut v = 0.0f32;
            let hold = (RATE / 11_025).max(1) as usize;
            (0..len_s(len))
                .map(|i| {
                    if i % hold == 0 {
                        let bit = (lfsr ^ (lfsr >> 1)) & 1;
                        lfsr = (lfsr >> 1) | (bit << 14);
                        v = if lfsr & 1 == 1 { 1.0 } else { -1.0 };
                    }
                    let env = ((1.0 - secs(i) / len).max(0.0) * 15.0).round() / 15.0;
                    v * env * 0.3
                })
                .collect()
        }
    }
}

/// A pitched part: an instrument, a 16-step pattern per bar and how it sits in the mix.
#[derive(Clone, Copy)]
struct Part {
    inst: Inst,
    /// 16 steps a bar. `R` root, `F` fifth, `O` octave, `T` third, `X` the whole chord,
    /// `a` the next chord tone of an arpeggio, `-` holds, `.` rests.
    pattern: &'static str,
    /// Octave offset from the song's root.
    octave: i32,
    gain: f32,
    /// −1 (left) to 1 (right).
    pan: f32,
}

/// The generated lead.
#[derive(Clone, Copy)]
struct Lead {
    inst: Inst,
    octave: i32,
    /// Chance a beat has notes at all.
    density: f32,
    /// Longest note, in steps (a sparse lead lets notes ring).
    max_len: usize,
    gain: f32,
    pan: f32,
}

/// A song description.
struct Song {
    bpm: f32,
    /// MIDI note of the tonic.
    root: i32,
    /// Semitones of the scale's degrees.
    scale: &'static [i32],
    /// The chord per bar, as a scale degree (0 = tonic); the progression repeats.
    chords: &'static [i32],
    /// Add the seventh to chords.
    sevenths: bool,
    /// The form, a slot per bar (#650): set from the tempo by [`form_for`].
    form: Vec<Slot>,
    /// Delay of the off 16ths, as a fraction of a step.
    swing: f32,
    parts: Vec<Part>,
    lead: Option<Lead>,
    drums: Vec<(Drum, &'static str, f32)>,
    /// Reverb send, 0–1.
    reverb: f32,
    seed: u32,
}

#[allow(dead_code)] // in the palette for writing songs; #671's martial score doesn't use it
const MAJOR: &[i32] = &[0, 2, 4, 5, 7, 9, 11];
const MINOR: &[i32] = &[0, 2, 3, 5, 7, 8, 10];
const DORIAN: &[i32] = &[0, 2, 3, 5, 7, 9, 10];
#[allow(dead_code)] // in the palette for writing songs; #671's martial score doesn't use it
const LYDIAN: &[i32] = &[0, 2, 4, 6, 7, 9, 11];
const PHRYGIAN_DOM: &[i32] = &[0, 1, 4, 5, 7, 8, 10];
const WHOLE_TONE: &[i32] = &[0, 2, 4, 6, 8, 10];

fn song(id: &str) -> Option<Song> {
    let mut s = written(id)?;
    s.form = form_for(s.bpm, cfg!(target_arch = "wasm32"));
    Some(s)
}

/// A section of the form (#650).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sec {
    /// The bed alone, the rhythm and bass joining halfway, a hint of the motif.
    Intro,
    /// The motif and its answer, ending on the dominant.
    A,
    /// The same, ornamented, home to the tonic.
    A2,
    /// A contrasting idea over its own progression, the climax.
    B,
    /// The motif back, home.
    A3,
    /// The breakdown: drums out, the counter-melody alone over the bed.
    Break,
    /// The build: everything climbing back in over the B progression, a roll into the
    /// next pass.
    Build,
    /// The wind-down, leading round into the intro.
    Outro,
}

/// Where a bar sits in the form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slot {
    sec: Sec,
    /// Which pass through A A' B A'' (0 first); the bridges and the outro take the pass
    /// before them.
    pass: usize,
    /// The bar within its four-bar section.
    bar: usize,
}

/// The form at `bpm` (#650): the intro, then passes of A A' B A'' with a bridge
/// (breakdown and build) between them, then the outro, which leads back into the intro.
/// Two passes, or three when two would be under two minutes, so every track runs two to
/// three minutes before it repeats. `short` (the browser, which renders on the main
/// thread) plays one pass.
fn form_for(bpm: f32, short: bool) -> Vec<Slot> {
    let bar_s = 240.0 / bpm;
    let passes = if short {
        1
    } else if 48.0 * bar_s >= 120.0 {
        2
    } else {
        3
    };
    let mut out = Vec::new();
    let mut push = |sec: Sec, pass: usize| out.extend((0..4).map(|bar| Slot { sec, pass, bar }));
    push(Sec::Intro, 0);
    for pass in 0..passes {
        if pass > 0 {
            push(Sec::Break, pass - 1);
            push(Sec::Build, pass - 1);
        }
        for sec in [Sec::A, Sec::A2, Sec::B, Sec::A3] {
            push(sec, pass);
        }
    }
    push(Sec::Outro, passes - 1);
    out
}

/// The song as written, before its form is set.
fn written(id: &str) -> Option<Song> {
    use Drum::*;
    use Inst::*;
    let p = |inst, pattern, octave, gain, pan| Part {
        inst,
        pattern,
        octave,
        gain,
        pan,
    };
    Some(match id {
        // The score is martial and dramatic (#671): minor and modal keys, low strings and
        // horns, a low piano ostinato, taiko, toms and a marching snare. No bells, marimbas
        // or bouncing leads.
        //
        // Before battle: a slow minor hymn, low strings under a horn, a distant drum.
        "menu" => Song {
            bpm: 72.0,
            root: 50,
            scale: MINOR,
            chords: &[0, 5, 2, 6],
            sevenths: false,
            form: Vec::new(),
            swing: 0.0,
            parts: vec![
                p(Pad, "X---------------", -1, 0.5, 0.0),
                p(SubBass, "R---------------", -2, 0.5, 0.0),
                p(Keys, "R...R...F...R...", -1, 0.22, 0.35),
            ],
            lead: Some(Lead {
                inst: Brass,
                octave: 0,
                density: 0.35,
                max_len: 8,
                gain: 0.3,
                pan: -0.2,
            }),
            drums: vec![
                (Taiko, "x...............", 0.7),
                (Tom(80.0), "..........x.x...", 0.35),
            ],
            reverb: 0.45,
            seed: 11,
        },
        // A march into the field: driving low strings, a marching snare, horns over it.
        "grassland" => Song {
            bpm: 104.0,
            root: 52,
            scale: MINOR,
            chords: &[0, 5, 6, 4],
            sevenths: false,
            form: Vec::new(),
            swing: 0.0,
            parts: vec![
                p(SawBass, "R.RRR.RRF.FFR.RR", -2, 0.45, 0.0),
                p(Pad, "X-------X-------", -1, 0.4, 0.0),
                p(Keys, "R.R.R.R.F.F.O.O.", -1, 0.2, 0.4),
            ],
            lead: Some(Lead {
                inst: Brass,
                octave: 0,
                density: 0.6,
                max_len: 6,
                gain: 0.32,
                pan: -0.2,
            }),
            drums: vec![
                (Kick, "x.......x.......", 0.8),
                (Snare, "x..x..x.x.x.x.xx", 0.45),
                (Taiko, "x...........x...", 0.8),
                (Tom(110.0), "..............xx", 0.45),
            ],
            reverb: 0.3,
            seed: 21,
        },
        // Heat and dread: a drone in the Phrygian dominant, war drums, a reed lamenting.
        "desert" => Song {
            bpm: 92.0,
            root: 50,
            scale: PHRYGIAN_DOM,
            chords: &[0, 1, 0, 6],
            sevenths: false,
            form: Vec::new(),
            swing: 0.06,
            parts: vec![
                p(SubBass, "R---------------", -2, 0.5, 0.0),
                p(Pad, "X---------------", -1, 0.35, 0.0),
                p(SawBass, "R..R..R.R..R..F.", -2, 0.3, 0.3),
            ],
            lead: Some(Lead {
                inst: Fm,
                octave: 0,
                density: 0.6,
                max_len: 6,
                gain: 0.32,
                pan: -0.25,
            }),
            drums: vec![
                (Taiko, "x.....x...x.....", 1.0),
                (HandLo, "x..x..x.x..x....", 0.7),
                (Tom(140.0), "...x.....x...x.x", 0.4),
            ],
            reverb: 0.35,
            seed: 31,
        },
        // Cold and vast: slow minor strings, a lone horn, a bass drum like distant guns.
        "arctic" => Song {
            bpm: 66.0,
            root: 49,
            scale: MINOR,
            chords: &[0, 3, 5, 4],
            sevenths: false,
            form: Vec::new(),
            swing: 0.0,
            parts: vec![
                p(Pad, "X---------------", -1, 0.45, 0.0),
                p(SubBass, "R---------------", -2, 0.45, 0.0),
                p(Keys, "R.......F.......", -1, 0.2, 0.4),
            ],
            lead: Some(Lead {
                inst: Brass,
                octave: 0,
                density: 0.35,
                max_len: 8,
                gain: 0.3,
                pan: -0.3,
            }),
            drums: vec![
                (Kick, "x...............", 0.7),
                (Tom(70.0), "........x.....x.", 0.35),
            ],
            reverb: 0.55,
            seed: 41,
        },
        // Molten and relentless: low brass stabs over taiko and toms.
        "volcanic" => Song {
            bpm: 84.0,
            root: 45,
            scale: MINOR,
            chords: &[0, 5, 6, 0],
            sevenths: false,
            form: Vec::new(),
            swing: 0.0,
            parts: vec![
                p(SawBass, "R---R---R-R-F---", -2, 0.5, 0.0),
                p(Brass, "X-------X-------", -1, 0.35, 0.0),
                p(Keys, "RRR.RRR.RRR.FFO.", -1, 0.18, 0.35),
            ],
            lead: Some(Lead {
                inst: Brass,
                octave: 0,
                density: 0.5,
                max_len: 6,
                gain: 0.32,
                pan: -0.2,
            }),
            drums: vec![
                (Taiko, "x.....x.x.......", 1.0),
                (Tom(90.0), "........x...x.xx", 0.6),
                (Tom(140.0), "....x.......x...", 0.45),
                (Snare, "............xxxx", 0.3),
            ],
            reverb: 0.4,
            seed: 51,
        },
        // A ruined city: a hard ostinato, a backbeat like artillery, brass in the dark.
        "urban" => Song {
            bpm: 100.0,
            root: 47,
            scale: MINOR,
            chords: &[0, 5, 3, 4],
            sevenths: false,
            form: Vec::new(),
            swing: 0.0,
            parts: vec![
                p(SawBass, "RRRRRRRRFFFFRROO", -2, 0.4, 0.0),
                p(Pad, "X---------------", -1, 0.35, 0.0),
            ],
            lead: Some(Lead {
                inst: Brass,
                octave: 0,
                density: 0.5,
                max_len: 6,
                gain: 0.32,
                pan: -0.25,
            }),
            drums: vec![
                (Kick, "x.....x...x.....", 0.9),
                (Snare, "....x.......x...", 0.6),
                (Tom(100.0), "............x.xx", 0.4),
                (Hat, "x.x.x.x.x.x.x.x.", 0.25),
            ],
            reverb: 0.3,
            seed: 61,
        },
        // Hunted in the green: war drums, a pizzicato ostinato, a reed and the strings.
        "jungle" => Song {
            bpm: 108.0,
            root: 50,
            scale: DORIAN,
            chords: &[0, 6, 3, 0],
            sevenths: false,
            form: Vec::new(),
            swing: 0.04,
            parts: vec![
                p(SawBass, "R..R..F.R..R..O.", -2, 0.45, 0.0),
                p(Pad, "X-------X-------", -1, 0.35, 0.0),
            ],
            lead: Some(Lead {
                inst: Fm,
                octave: 0,
                density: 0.6,
                max_len: 4,
                gain: 0.3,
                pan: -0.3,
            }),
            drums: vec![
                (Taiko, "x.....x...x.....", 0.9),
                (HandLo, "x.....x...x.....", 0.6),
                (HandHi, "..x.x...x.x.xx..", 0.5),
                (Tom(120.0), "...........x.xxx", 0.45),
            ],
            reverb: 0.35,
            seed: 71,
        },
        // Wrong and threatening: whole-tone strings, a low pulse, distant impacts.
        "alien" => Song {
            bpm: 76.0,
            root: 46,
            scale: WHOLE_TONE,
            chords: &[0, 1, 2, 1],
            sevenths: false,
            form: Vec::new(),
            swing: 0.0,
            parts: vec![
                p(Pad, "X---------------", -1, 0.4, 0.0),
                p(SubBass, "R-------R-------", -2, 0.5, 0.0),
                p(Fm, "a..a..a.a..a..a.", -1, 0.14, 0.5),
            ],
            lead: Some(Lead {
                inst: Pad,
                octave: 0,
                density: 0.4,
                max_len: 8,
                gain: 0.28,
                pan: -0.4,
            }),
            drums: vec![
                (Taiko, "x...............", 0.7),
                (Tom(75.0), "........x.......", 0.4),
            ],
            reverb: 0.5,
            seed: 81,
        },
        // The deep: slow minor strings, a sunken horn, the pressure of a bass drum.
        "underwater" => Song {
            bpm: 66.0,
            root: 46,
            scale: MINOR,
            chords: &[0, 5, 3, 4],
            sevenths: false,
            form: Vec::new(),
            swing: 0.0,
            parts: vec![
                p(Pad, "X---------------", -1, 0.5, 0.0),
                p(SubBass, "R---------------", -2, 0.45, 0.0),
                p(Keys, "R.......R.......", -1, 0.18, 0.4),
            ],
            lead: Some(Lead {
                inst: Brass,
                octave: -1,
                density: 0.3,
                max_len: 8,
                gain: 0.3,
                pan: -0.3,
            }),
            drums: vec![(Kick, "x.......x.......", 0.5)],
            reverb: 0.55,
            seed: 91,
        },
        _ => return None,
    })
}

impl Song {
    fn step_s(&self) -> f32 {
        60.0 / self.bpm / 4.0
    }
    fn bars(&self) -> usize {
        self.form.len()
    }
    fn loop_len(&self) -> usize {
        len_s(self.step_s() * 16.0 * self.bars() as f32)
    }
    /// Where bar `bar` sits in the form (it repeats past the end).
    fn slot(&self, bar: usize) -> Slot {
        self.form[bar % self.form.len()]
    }
    /// The last pass's index.
    fn last_pass(&self) -> usize {
        self.form.iter().map(|s| s.pass).max().unwrap_or(0)
    }
    /// MIDI note of scale degree `deg` in octave `oct` (degrees past the scale wrap upwards).
    fn pitch(&self, deg: i32, oct: i32) -> f32 {
        let n = self.scale.len() as i32;
        (self.root + 12 * (oct + deg.div_euclid(n)) + self.scale[deg.rem_euclid(n) as usize]) as f32
    }
    /// The chord degrees in bar `bar`. B and the build leave home for their own
    /// progression, ending on the dominant to lead back in: vi IV ii V in a major key,
    /// VI III iv v in a minor one (#454). The outro turns on the dominant into the intro.
    fn chord(&self, bar: usize) -> Vec<i32> {
        let slot = self.slot(bar);
        let d = match slot.sec {
            Sec::B | Sec::Build => match (self.scale.len(), self.scale.get(2)) {
                (7, Some(4)) => [5, 3, 1, 4][slot.bar],
                (7, _) => [5, 2, 3, 4][slot.bar],
                _ => self.chords[(slot.bar + 2) % self.chords.len()],
            },
            Sec::Outro if slot.bar == 3 && self.scale.len() == 7 => 4,
            _ => self.chords[slot.bar % self.chords.len()],
        };
        let mut c = vec![d, d + 2, d + 4];
        if self.sevenths {
            c.push(d + 6);
        }
        c
    }
    /// Sample offset of step `step` (counted from the loop's start), with swing.
    fn at(&self, step: usize) -> usize {
        let s = step as f32 + if step % 2 == 1 { self.swing } else { 0.0 };
        len_s(s * self.step_s())
    }
}

/// A stereo loop being mixed: everything wraps around its end.
struct Mix {
    buf: Vec<Stereo>,
}

impl Mix {
    fn add(&mut self, at: usize, s: &[f32], gain: f32, pan: f32) {
        let n = self.buf.len();
        // Constant-power pan.
        let a = (pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
        let (l, r) = (a.cos() * gain, a.sin() * gain);
        let mut j = at % n;
        for v in s {
            let o = &mut self.buf[j];
            o[0] += v * l;
            o[1] += v * r;
            j += 1;
            if j == n {
                j = 0;
            }
        }
    }
}

/// Two-bar melodic rhythms (#454): note starts and lengths in 16th steps. Lyrical ones for
/// sparse leads, busier dance and march figures for dense ones; every one ends on a long note
/// so phrases breathe.
const SPARSE_RHYTHMS: &[&[(usize, usize)]] = &[
    &[(0, 6), (6, 2), (8, 4), (12, 4), (16, 8), (24, 8)],
    &[(0, 8), (8, 4), (12, 4), (16, 12), (28, 4)],
    &[(0, 6), (6, 2), (8, 6), (14, 2), (16, 6), (22, 2), (24, 8)],
    &[(0, 4), (4, 2), (6, 2), (8, 8), (16, 4), (20, 4), (24, 8)],
];
const DENSE_RHYTHMS: &[&[(usize, usize)]] = &[
    &[
        (0, 2),
        (2, 2),
        (4, 4),
        (8, 2),
        (10, 2),
        (12, 4),
        (16, 2),
        (18, 2),
        (20, 2),
        (22, 2),
        (24, 8),
    ],
    &[
        (0, 3),
        (3, 3),
        (6, 2),
        (8, 4),
        (14, 2),
        (16, 3),
        (19, 3),
        (22, 2),
        (24, 8),
    ],
    &[
        (0, 2),
        (4, 2),
        (6, 2),
        (8, 2),
        (10, 4),
        (14, 2),
        (16, 2),
        (20, 2),
        (22, 2),
        (24, 6),
        (30, 2),
    ],
    &[
        (0, 4),
        (4, 4),
        (8, 3),
        (11, 1),
        (12, 4),
        (16, 4),
        (20, 4),
        (24, 8),
    ],
    &[
        (0, 3),
        (3, 1),
        (4, 2),
        (6, 2),
        (8, 4),
        (12, 3),
        (15, 1),
        (16, 4),
        (20, 4),
        (24, 8),
    ],
];

/// A melodic line: pitches (scale degrees) on a rhythm, written so it sings. It starts on a
/// chord tone, a leap is answered by a step back the other way (gap fill), it leans toward
/// `peak` in its middle and comes down to `end`, repeated notes are rare, and every strong
/// beat lands on a chord tone of its bar.
fn line(
    song: &Song,
    rhythm: &[(usize, usize)],
    bar0: usize,
    start: i32,
    peak: i32,
    end: i32,
    rng: &mut Rng,
) -> Vec<i32> {
    let n = song.scale.len() as i32;
    let snap = |deg: i32, bar: usize| {
        let chord = song.chord(bar);
        (deg - 3..=deg + 3)
            .filter(|d| chord.iter().any(|c| (d - c).rem_euclid(n) == 0))
            .min_by_key(|d| ((d - deg).abs(), *d))
            .unwrap_or(deg)
    };
    let last = rhythm.len().saturating_sub(1).max(1);
    let mut out: Vec<i32> = Vec::with_capacity(rhythm.len());
    let mut prev_step = 0i32;
    let mut deg = snap(start, bar0);
    for (i, &(s, _)) in rhythm.iter().enumerate() {
        let bar = bar0 + s / 16;
        if i > 0 {
            // Where the line is heading: up to the peak through its middle, then down to the
            // end note.
            let t = i as f32 / last as f32;
            let goal = if t < 0.55 { peak } else { end };
            let pull = (goal - deg).signum();
            let step = if prev_step.abs() >= 2 {
                // Gap fill: after a leap, a step back.
                -prev_step.signum()
            } else {
                let r = rng.unit();
                if r < 0.24 {
                    // A leap of a third or fourth toward the goal (or a surprise away).
                    let dir = if pull != 0 && rng.unit() < 0.8 {
                        pull
                    } else {
                        -pull.max(1)
                    };
                    dir * (2 + rng.below(2) as i32)
                } else if r < 0.27 && prev_step != 0 {
                    0
                } else if pull != 0 && rng.unit() < 0.6 {
                    pull
                } else if rng.unit() < 0.5 {
                    1
                } else {
                    -1
                }
            };
            deg += step;
            prev_step = step;
        }
        deg = deg.clamp(-3, 2 * n + 2);
        if s % 8 == 0 {
            let to = snap(deg, bar);
            // Snapping onto the note just played would stall the line: take the next chord
            // tone the way it was going instead.
            deg = if out.last() == Some(&to) {
                let dir = if prev_step < 0 { -1 } else { 1 };
                let chord = song.chord(bar);
                (1..=4)
                    .map(|k| to + dir * k)
                    .find(|d| chord.iter().any(|c| (d - c).rem_euclid(n) == 0))
                    .unwrap_or(to)
            } else {
                to
            };
        }
        out.push(deg);
    }
    // The phrase lands on its end note.
    if let Some(l) = out.last_mut() {
        *l = snap(end, bar0 + rhythm.last().map_or(0, |r| r.0) / 16);
    }
    out
}

/// `rhythm` with its second bar cut to a cadence: what fits before step 24, then one long note.
fn cadence(rhythm: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = rhythm
        .iter()
        .filter(|r| r.0 < 24)
        .map(|&(s, l)| (s, l.min(24 - s)))
        .collect();
    out.push((24, 8));
    out
}

/// Passing tones (#454): where a melody leaps a third over a note of 4 steps or more, split
/// that note and step through the gap on the off-beat.
fn ornament(notes: &mut Vec<(usize, usize, i32)>) {
    let mut out = Vec::with_capacity(notes.len() * 2);
    for i in 0..notes.len() {
        let (s, l, d) = notes[i];
        match notes.get(i + 1) {
            Some(&(_, _, next)) if l >= 4 && (next - d).abs() == 2 => {
                let half = l / 2;
                out.push((s, half, d));
                out.push((s + half, l - half, d + (next - d).signum()));
            }
            _ => out.push((s, l, d)),
        }
    }
    *notes = out;
}

/// A melody note: `(step, length in steps, scale degree, gain)`.
type MelodyNote = (usize, usize, i32, f32);

/// The lead melody over the whole form (#454, #650).
///
/// Each four-bar section is a question and an answer: a two-bar motif, then the motif again
/// (sequenced) ending on a long cadence note. A ends on the dominant (a half cadence), A' on
/// the tonic, and A' is ornamented with passing tones. B is a contrasting motif higher up,
/// climbing to the song's highest note before falling back to the dominant. A'' brings the
/// opening back and closes on the tonic. The motif stays the same through every pass (it's
/// the tune) while the answers are new each time, and the last pass climbs a step higher.
/// The intro hints at the motif; the outro answers it once more, home; the bridges leave
/// the lead out.
fn compose(song: &Song, lead: &Lead, rng: &mut Rng) -> Vec<MelodyNote> {
    let n = song.scale.len() as i32;
    let (mine, other) = if lead.max_len >= 6 || lead.density < 0.5 {
        (SPARSE_RHYTHMS, DENSE_RHYTHMS)
    } else {
        (DENSE_RHYTHMS, SPARSE_RHYTHMS)
    };
    let ra = mine[rng.below(mine.len())];
    // B contrasts: from the other family, so a busy song opens up and a lyrical one moves.
    let rb = other[rng.below(other.len())];
    let home = n; // the tonic, an octave up: the middle of the lead's range
    let dominant = home + 4;
    // The motif's pitches, made once and reused, so A is recognisable each time.
    let rise = 3 + rng.below(3) as i32;
    let motif = line(song, ra, 4, home, home + rise, home + 2, rng);
    let last = song.last_pass();
    let mut notes = Vec::new();
    for bar0 in (0..song.bars()).step_by(4) {
        let slot = song.slot(bar0);
        let base = bar0 * 16;
        let lift = i32::from(slot.pass == last && last > 0);
        let mut gain = 1.0;
        let mut sec: Vec<(usize, usize, i32)> = Vec::new();
        match slot.sec {
            Sec::B => {
                // A new idea, higher, reaching the climax in its third bar.
                let q = line(
                    song,
                    rb,
                    bar0,
                    home + 2,
                    home + rise + 2 + lift,
                    home + 4,
                    rng,
                );
                let ans = cadence(rb);
                let a = line(
                    song,
                    &ans,
                    bar0 + 2,
                    home + 4,
                    home + rise + 3 + lift,
                    dominant,
                    rng,
                );
                sec.extend(rb.iter().zip(&q).map(|(&(st, l), &d)| (st, l, d)));
                sec.extend(ans.iter().zip(&a).map(|(&(st, l), &d)| (st + 32, l, d)));
            }
            Sec::A | Sec::A2 | Sec::A3 => {
                // The motif, then its answer a step higher or lower, ending on the
                // dominant (A) or the tonic.
                let shift = if rng.unit() < 0.5 { 1 } else { -1 };
                let end = if slot.sec == Sec::A { dominant } else { home };
                let ans = cadence(ra);
                let a = line(
                    song,
                    &ans,
                    bar0 + 2,
                    home + shift,
                    home + rise + shift + lift,
                    end,
                    rng,
                );
                // Keep the motif's opening notes (its identity), let the rest follow the
                // chords.
                sec.extend(ra.iter().zip(&motif).map(|(&(st, l), &d)| (st, l, d)));
                sec.extend(ans.iter().zip(&a).map(|(&(st, l), &d)| (st + 32, l, d)));
                if slot.sec == Sec::A2 || (slot.sec == Sec::A3 && slot.pass > 0) {
                    ornament(&mut sec);
                }
            }
            Sec::Intro => {
                // The motif's first bar, quietly, in the third bar; the dominant held
                // into A.
                sec.extend(
                    ra.iter()
                        .zip(&motif)
                        .filter(|(r, _)| r.0 < 16)
                        .map(|(&(st, l), &d)| (st + 32, l, d)),
                );
                sec.push((48, 16, dominant));
                gain = 0.6;
            }
            Sec::Outro => {
                // The answer once more, home.
                let ans = cadence(ra);
                let a = line(song, &ans, bar0, home + 1, home + rise, home, rng);
                sec.extend(ans.iter().zip(&a).map(|(&(st, l), &d)| (st, l, d)));
                gain = 0.7;
            }
            Sec::Break | Sec::Build => {}
        }
        // Strong beats sit on the section's own chords (the motif was written over A's).
        for note in &mut sec {
            if note.0 % 8 == 0 {
                let chord = song.chord(bar0 + note.0 / 16);
                if !chord.iter().any(|c| (note.2 - c).rem_euclid(n) == 0) {
                    note.2 = (note.2 - 3..=note.2 + 3)
                        .filter(|d| chord.iter().any(|c| (d - c).rem_euclid(n) == 0))
                        .min_by_key(|d| ((d - note.2).abs(), *d))
                        .unwrap_or(note.2);
                }
            }
        }
        notes.extend(sec.into_iter().map(|(st, l, d)| (base + st, l, d, gain)));
    }
    // Long notes may not run into the next.
    for i in 0..notes.len() {
        if let Some(&(next, _, _, _)) = notes.get(i + 1) {
            notes[i].1 = notes[i].1.min(next - notes[i].0).max(1);
        }
    }
    notes
}

/// The counter-melody (#650), an octave under the lead: a chord tone every half bar (every
/// bar in the breakdown, where it sings alone), moving by step where it can and against
/// the lead's direction, never doubling the lead's note or rising past it. It enters on
/// the second pass, carries the breakdown, and answers in the outro.
fn counter(song: &Song, lead: &[MelodyNote], lead_oct: i32, oct: i32) -> Vec<MelodyNote> {
    let n = song.scale.len() as i32;
    let lead_at = |step: usize| {
        lead.iter()
            .rev()
            .find(|x| x.0 <= step)
            .map(|x| song.pitch(x.2, lead_oct))
    };
    let mut prev = n + 2;
    let mut out = Vec::new();
    for bar in 0..song.bars() {
        let slot = song.slot(bar);
        let (len, gain) = match slot.sec {
            Sec::Break => (16, 1.25),
            Sec::A | Sec::A2 | Sec::A3 | Sec::B if slot.pass > 0 => (8, 1.0),
            Sec::Outro if slot.bar < 2 => (8, 0.7),
            _ => continue,
        };
        let chord = song.chord(bar);
        for half in (0..16).step_by(len) {
            let s = bar * 16 + half;
            let now = lead_at(s);
            let dir = match (now, lead_at(s + len)) {
                (Some(a), Some(b)) => (b - a).signum() as i32,
                _ => 0,
            };
            let score = |c: i32| -> i32 {
                let mv = c - prev;
                let mut k = mv.abs() * 10;
                if mv == 0 {
                    k += 15;
                }
                if mv.abs() > 3 {
                    k += 40;
                }
                if dir != 0 && mv.signum() == dir {
                    k += 25;
                }
                if let Some(l) = now {
                    let p = song.pitch(c, oct);
                    if ((l - p) as i32).rem_euclid(12) == 0 {
                        k += 30;
                    }
                    if p > l - 3.0 {
                        k += 60;
                    }
                }
                k
            };
            let best = (n - 3..=2 * n)
                .filter(|d| chord.iter().any(|c| (d - c).rem_euclid(n) == 0))
                .min_by_key(|&c| (score(c), c));
            if let Some(c) = best {
                out.push((s, len, c, gain));
                prev = c;
            }
        }
    }
    out
}

/// A chord's notes (MIDI, root position) voiced as close to the last chord as they can be
/// (#650): every inversion, an octave down or not, scored by how far the voices move and
/// how far the whole drifts from root position, so the chords glide instead of jumping in
/// blocks.
fn voice_lead(root_pos: &[f32], prev: Option<&[f32]>) -> Vec<f32> {
    let Some(prev) = prev.filter(|p| p.len() == root_pos.len()) else {
        return root_pos.to_vec();
    };
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len().max(1) as f32;
    let home = mean(root_pos);
    let mut best: Option<(f32, Vec<f32>)> = None;
    for rot in 0..root_pos.len() {
        for shift in [-12.0, 0.0] {
            let mut c: Vec<f32> = root_pos
                .iter()
                .enumerate()
                .map(|(i, &m)| m + shift + if i < rot { 12.0 } else { 0.0 })
                .collect();
            c.sort_by(f32::total_cmp);
            let cost = c.iter().zip(prev).map(|(a, b)| (a - b).abs()).sum::<f32>()
                + 0.5 * (mean(&c) - home).abs();
            if best.as_ref().is_none_or(|(b, _)| cost < *b) {
                best = Some((cost, c));
            }
        }
    }
    best.map_or_else(|| root_pos.to_vec(), |b| b.1)
}

/// A hall (#457): a short pre-delay, a few early reflections off near walls, then
/// Freeverb's tail (eight damped combs in parallel, four all-passes in series) per channel,
/// the right channel's lines a little longer for width. The loop is run through twice and
/// the second pass kept, so the tail from the end rings into the start.
#[allow(clippy::needless_range_loop)] // reads behind `i` around the loop's end
fn reverb(buf: &mut [Stereo], wet: f32) {
    if wet <= 0.0 {
        return;
    }
    let n = buf.len();
    let combs = [1116usize, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
    let alls = [556usize, 441, 341, 225];
    let pre = len_s(0.018);
    // Early reflections: (delay s, gain, which channel's input).
    let early: [(f32, f32, usize); 6] = [
        (0.011, 0.55, 0),
        (0.017, 0.5, 1),
        (0.023, 0.42, 1),
        (0.031, 0.38, 0),
        (0.043, 0.3, 0),
        (0.057, 0.24, 1),
    ];
    let out: Vec<Stereo> = {
        let mut out = vec![[0.0f32; 2]; n];
        for ch in 0..2 {
            let spread = ch * 23;
            let mut c: Vec<(Vec<f32>, usize, f32)> = combs
                .iter()
                .map(|&l| (vec![0.0; l + spread], 0usize, 0.0f32))
                .collect();
            let mut a: Vec<(Vec<f32>, usize)> = alls
                .iter()
                .map(|&l| (vec![0.0; l + spread], 0usize))
                .collect();
            let mut hp = Svf::new();
            for pass in 0..2 {
                for i in 0..n {
                    let src = |d: usize, c: usize| buf[(i + n * 2 - d) % n][c];
                    // Dry input after the pre-delay, low end trimmed so the tail stays clear.
                    let dry = src(pre, ch);
                    let x = (dry - hp.low(dry, 180.0, 1.4)) * 0.06;
                    let mut er = 0.0;
                    for &(d, g, from) in &early {
                        er += src(len_s(d), if ch == 0 { from } else { 1 - from }) * g;
                    }
                    let mut y = 0.0;
                    for (line, pos, lp) in c.iter_mut() {
                        let v = line[*pos];
                        *lp = v * 0.55 + *lp * 0.45;
                        line[*pos] = x + *lp * 0.86;
                        *pos += 1;
                        if *pos == line.len() {
                            *pos = 0;
                        }
                        y += v;
                    }
                    for (line, pos) in a.iter_mut() {
                        let v = line[*pos];
                        line[*pos] = y + v * 0.5;
                        *pos += 1;
                        if *pos == line.len() {
                            *pos = 0;
                        }
                        y = v - y;
                    }
                    if pass == 1 {
                        out[i][ch] = y + er * 0.12;
                    }
                }
            }
        }
        out
    };
    for (s, r) in buf.iter_mut().zip(out) {
        s[0] += r[0] * wet;
        s[1] += r[1] * wet;
    }
}

/// The short stings (not loops) the music's instruments also play: `"intro"`, under the
/// title card (#422), and `"fanfare"`, at a match's end (#423).
pub const STINGS: &[&str] = &["intro", "fanfare", "defeat", "warning", "sudden"];

/// A sting's note: `(at s, instrument, midi, hold s, gain, pan)`.
type StingNote = (f32, Inst, f32, f32, f32, f32);

/// Sting `id` (one of [`STINGS`]) in `voicing`, mono at [`RATE`], peaking near 0.6.
pub fn sting(id: &str, voicing: Voicing) -> Option<Vec<f32>> {
    sting_in(id, voicing, 0)
}

/// Sting `id` moved `shift` semitones, into a track's key (#650).
pub fn sting_in(id: &str, voicing: Voicing, shift: i32) -> Option<Vec<f32>> {
    let mut rng = Rng(0x5eed_1234);
    // Notes, then drums `(at s, drum, gain)`, then the length in s.
    let (notes, drums, len): (Vec<StingNote>, Vec<(f32, Drum, f32)>, f32) = match id {
        // The logotype falls (a rising whoosh of toms), lands at 0.75 s on a taiko and a
        // held brass chord, and the mole pops up at 0.9 s to a run of bells.
        "intro" => {
            let mut n = Vec::new();
            for (i, m) in [48.0, 55.0, 60.0, 64.0, 67.0].into_iter().enumerate() {
                n.push((0.75, Inst::Brass, m, 1.3, 0.22, -0.4 + 0.2 * i as f32));
            }
            n.push((0.75, Inst::SubBass, 36.0, 1.2, 0.5, 0.0));
            for (i, m) in [72.0, 76.0, 79.0, 84.0, 88.0].into_iter().enumerate() {
                n.push((
                    0.9 + 0.08 * i as f32,
                    Inst::Bell,
                    m,
                    0.3,
                    0.2,
                    0.5 - 0.25 * i as f32,
                ));
            }
            n.push((1.4, Inst::Pluck, 79.0, 0.4, 0.2, 0.3));
            n.push((1.55, Inst::Pluck, 84.0, 0.6, 0.2, -0.3));
            let mut d: Vec<_> = (0..6)
                .map(|i| {
                    (
                        0.3 + 0.07 * i as f32,
                        Drum::Tom(110.0 + 30.0 * i as f32),
                        0.25,
                    )
                })
                .collect();
            d.push((0.75, Drum::Taiko, 1.0));
            d.push((0.75, Drum::OpenHat, 0.3));
            (n, d, 3.2)
        }
        // A brass arpeggio up to a held major chord, with a bell on top.
        "fanfare" => {
            let mut n = Vec::new();
            for (i, m) in [60.0, 64.0, 67.0].into_iter().enumerate() {
                n.push((
                    0.14 * i as f32,
                    Inst::Brass,
                    m,
                    0.12,
                    0.3,
                    -0.3 + 0.3 * i as f32,
                ));
            }
            for (i, m) in [60.0, 64.0, 67.0, 72.0].into_iter().enumerate() {
                n.push((0.45, Inst::Brass, m, 1.1, 0.2, -0.3 + 0.2 * i as f32));
            }
            n.push((0.45, Inst::SubBass, 36.0, 1.0, 0.45, 0.0));
            for (i, m) in [84.0, 88.0, 91.0, 96.0].into_iter().enumerate() {
                n.push((
                    0.45 + 0.06 * i as f32,
                    Inst::Bell,
                    m,
                    0.3,
                    0.15,
                    0.4 - 0.25 * i as f32,
                ));
            }
            let d = vec![
                (0.0, Drum::Snare, 0.3),
                (0.14, Drum::Snare, 0.3),
                (0.28, Drum::Snare, 0.35),
                (0.45, Drum::Taiko, 0.9),
                (0.45, Drum::OpenHat, 0.3),
            ];
            (n, d, 2.6)
        }
        // A match lost to the AI (#650): a horn line falling to the tonic over a soft
        // timpani roll, landing on a dark minor chord in the strings, quietly.
        "defeat" => {
            let mut n = Vec::new();
            for (i, (at, m)) in [(0.0, 67.0), (0.38, 63.0), (0.76, 62.0)]
                .into_iter()
                .enumerate()
            {
                n.push((at, Inst::Horn, m, 0.36, 0.26 - 0.02 * i as f32, -0.1));
            }
            n.push((1.14, Inst::Horn, 60.0, 1.3, 0.26, -0.1));
            for (i, m) in [48.0, 55.0, 60.0, 63.0].into_iter().enumerate() {
                n.push((1.14, Inst::Strings, m, 1.5, 0.15, -0.3 + 0.2 * i as f32));
            }
            n.push((1.14, Inst::SubBass, 36.0, 1.5, 0.4, 0.0));
            let mut d: Vec<_> = (0..14)
                .map(|i| (0.08 * i as f32, Drum::Tom(68.0), 0.05 + 0.012 * i as f32))
                .collect();
            d.push((1.14, Drum::Taiko, 0.45));
            (n, d, 3.0)
        }
        // The round running out (#647): two low horn calls a fourth apart over a soft
        // timpani roll, unresolved, so it says "soon" without alarm.
        "warning" => {
            let mut n = Vec::new();
            for (at, m) in [(0.0, 50.0), (0.42, 55.0)] {
                n.push((at, Inst::Horn, m, 0.34, 0.32, -0.15));
                n.push((at, Inst::Horn, m + 12.0, 0.34, 0.12, 0.15));
            }
            n.push((0.42, Inst::SubBass, 43.0, 0.8, 0.35, 0.0));
            let mut d: Vec<_> = (0..10)
                .map(|i| (0.05 * i as f32, Drum::Tom(70.0), 0.06 + 0.02 * i as f32))
                .collect();
            d.push((0.42, Drum::Taiko, 0.55));
            (n, d, 2.2)
        }
        // Sudden death (#647): taiko hits into a dark held minor chord in low brass and
        // strings, the top voice falling a semitone.
        "sudden" => {
            let mut n = Vec::new();
            for (i, m) in [38.0, 45.0, 50.0, 53.0].into_iter().enumerate() {
                n.push((0.5, Inst::Brass, m, 1.6, 0.24, -0.3 + 0.2 * i as f32));
            }
            for (i, m) in [62.0, 65.0].into_iter().enumerate() {
                n.push((0.5, Inst::Strings, m, 1.6, 0.16, -0.4 + 0.8 * i as f32));
            }
            n.push((1.3, Inst::Strings, 61.0, 0.9, 0.14, 0.4));
            n.push((0.5, Inst::SubBass, 26.0, 1.8, 0.5, 0.0));
            let d = vec![
                (0.0, Drum::Taiko, 0.7),
                (0.25, Drum::Taiko, 0.8),
                (0.5, Drum::Taiko, 1.0),
                (0.5, Drum::OpenHat, 0.25),
                (1.5, Drum::Taiko, 0.5),
            ];
            (n, d, 3.0)
        }
        _ => return None,
    };
    let mut mix = Mix {
        buf: vec![[0.0; 2]; len_s(len)],
    };
    for (at, inst, m, hold, gain, pan) in notes {
        mix.add(
            len_s(at),
            &note(
                voicing.inst(inst),
                midi_hz(m + shift as f32),
                hold,
                &mut rng,
            ),
            gain,
            pan,
        );
    }
    for (at, d, gain) in drums {
        mix.add(len_s(at), &hit(voicing.drum(d), &mut rng), gain, 0.0);
    }
    // The buffer ends in silence, so the reverb's wrap-around adds nothing at the start.
    reverb(&mut mix.buf, voicing.reverb(0.35));
    let mut out: Vec<f32> = mix.buf.iter().map(|s| (s[0] + s[1]) * 0.5).collect();
    // Fade the last 0.3 s, so nothing that rings past the end clicks.
    let fade = len_s(0.3).min(out.len());
    let n = out.len();
    for (k, v) in out[n - fade..].iter_mut().enumerate() {
        *v *= 1.0 - k as f32 / fade as f32;
    }
    let peak = out.iter().fold(0.0f32, |p, v| p.max(v.abs()));
    if peak > 0.0 {
        out.iter_mut()
            .for_each(|v| *v = (*v / peak * 0.8).tanh() * 0.6 / 0.8f32.tanh());
    }
    Some(out)
}

/// The chip's way to play a chord on one voice (#441): a pulse cycling through its notes
/// every 1/30 s.
fn chip_arp(hzs: &[f32], hold: f32) -> Vec<f32> {
    let n = len_s(hold + 0.03);
    let mut ph = 0.0f32;
    samples(n, |t| {
        let hz = hzs[((t * 30.0) as usize) % hzs.len().max(1)];
        let dt = hz / RATE as f32;
        ph = (ph + dt) % 1.0;
        let p = blep_saw(ph, dt) - blep_saw((ph + 0.5) % 1.0, dt);
        let env = (adsr(t, hold, 0.002, 0.3, 0.55, 0.03) * 15.0).round() / 15.0;
        p * env * 0.22
    })
}

/// The loudness every track is mastered to, LUFS (#650).
pub const TRACK_LUFS: f32 = -16.0;
/// The tension layer's loudness: under the track, adding drive.
pub const TENSION_LUFS: f32 = -20.0;
/// The sudden-death layer's loudness: it takes over as the track ducks.
pub const DREAD_LUFS: f32 = -17.0;

/// What a part does in the arrangement (#650).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Bass,
    /// Held chords under everything.
    Bed,
    /// Arpeggios, comping, ostinatos.
    Rhythm,
    Lead,
    Counter,
}

impl Part {
    fn role(&self) -> Role {
        use Inst::*;
        if matches!(self.inst, SawBass | SubBass | FunkBass | Upright | Triangle) {
            Role::Bass
        } else if self.pattern.contains('X') && self.pattern.matches('-').count() >= 6 {
            Role::Bed
        } else {
            Role::Rhythm
        }
    }
}

impl Role {
    /// Everything but the bass is high-passed, so the low end belongs to the bass and the
    /// kick (#650), Hz.
    fn highpass(self) -> f32 {
        match self {
            Role::Bass => 0.0,
            Role::Bed => 140.0,
            Role::Rhythm => 170.0,
            Role::Lead => 190.0,
            Role::Counter => 150.0,
        }
    }
}

/// How loud a part in `role` plays at `step` of the form, 0 to about 1.1 (#650): the
/// arrangement. Each pass is a little fuller than the last, every four-bar phrase swells
/// to its middle, the breakdown strips back to the bed and the counter-melody, the build
/// climbs, and the outro thins out. An added bed (`auto_bed`, for songs written without
/// one) waits for the second pass.
fn level(song: &Song, role: Role, step: usize, auto_bed: bool) -> f32 {
    let slot = song.slot(step / 16);
    let t = (slot.bar * 16 + step % 16) as f32 / 64.0;
    let last = song.last_pass().max(1) as f32;
    let pass = 0.86 + 0.14 * slot.pass as f32 / last;
    let swell = 1.0 + 0.07 * (std::f32::consts::PI * t).sin();
    match slot.sec {
        Sec::Intro => match role {
            Role::Bed => 0.55 + 0.3 * t,
            Role::Rhythm | Role::Bass if slot.bar >= 2 => 0.6,
            Role::Lead => 1.0,
            _ => 0.0,
        },
        Sec::A | Sec::A2 | Sec::A3 | Sec::B => {
            if role == Role::Bed && auto_bed && slot.pass == 0 {
                0.0
            } else {
                pass * swell
            }
        }
        Sec::Break => match role {
            Role::Bed | Role::Counter => 1.0,
            Role::Rhythm => 0.45,
            Role::Bass => 0.6,
            Role::Lead => 0.0,
        },
        Sec::Build => {
            let r = 0.4 + 0.6 * t;
            match role {
                Role::Bed => 0.7 + 0.3 * t,
                Role::Rhythm => r,
                Role::Bass => r.max(0.7),
                _ => 0.0,
            }
        }
        Sec::Outro => {
            let fall = 1.0 - 0.5 * t;
            match role {
                Role::Bed => 0.1 + 0.9 * fall,
                Role::Rhythm => 0.8 * fall,
                Role::Bass => 0.75,
                Role::Lead | Role::Counter => 1.0,
            }
        }
    }
}

/// How loud drum `index` (written as `drum`) plays at `step` (#650): out in the intro,
/// the hats held back in the first A, lighter through B, only the light ones in the
/// breakdown, climbing back through the build (the kick from its third bar), fading in
/// the outro.
fn drum_level(song: &Song, index: usize, drum: Drum, step: usize) -> f32 {
    let slot = song.slot(step / 16);
    let t = (slot.bar * 16 + step % 16) as f32 / 64.0;
    let last = song.last_pass().max(1) as f32;
    let pass = 0.86 + 0.14 * slot.pass as f32 / last;
    let light = matches!(
        drum,
        Drum::Hat | Drum::Shaker | Drum::Block | Drum::OpenHat | Drum::HandHi
    );
    match slot.sec {
        Sec::Intro => 0.0,
        Sec::A | Sec::A2 | Sec::A3 => {
            pass * if slot.pass == 0 && slot.sec == Sec::A && light {
                0.75
            } else {
                1.0
            }
        }
        Sec::B => pass * if index != 0 { 0.75 } else { 1.0 },
        Sec::Break => {
            if light {
                0.35
            } else {
                0.0
            }
        }
        Sec::Build => {
            if index == 0 && slot.bar < 2 {
                0.0
            } else {
                0.35 + 0.65 * t
            }
        }
        Sec::Outro => (0.7 - 0.6 * t).max(0.0),
    }
}

/// A rendered note: (instrument, MIDI note, hold's bits, take, high-pass's bits).
type NoteKey = (Inst, i32, u32, usize, u32);

/// Renders notes for one track, each (instrument, pitch, length, take, high-pass) once:
/// the notes are most of a track's cost.
struct Players {
    voicing: Voicing,
    takes: usize,
    notes: BTreeMap<NoteKey, Rc<Vec<f32>>>,
}

impl Players {
    fn new(voicing: Voicing) -> Players {
        Players {
            voicing,
            // Players (#457): in the hall, each note is one of two takes.
            takes: if voicing == Voicing::Orchestral { 2 } else { 1 },
            notes: BTreeMap::new(),
        }
    }

    /// The note `inst` (as written) plays at `midi` for `hold` s, high-passed at `hp` Hz.
    fn play(&mut self, inst: Inst, midi: f32, hold: f32, hp: f32, rng: &mut Rng) -> Rc<Vec<f32>> {
        let inst = self.voicing.inst(inst);
        let take = rng.below(self.takes);
        // Struck instruments ring the same whatever the hold.
        let hold_key = if matches!(
            inst,
            Inst::Bell | Inst::Marimba | Inst::Celesta | Inst::Harp
        ) {
            0
        } else {
            hold.to_bits()
        };
        self.notes
            .entry((inst, midi as i32, hold_key, take, hp.to_bits()))
            .or_insert_with(|| {
                let mut v = note(inst, midi_hz(midi), hold, rng);
                if hp > 0.0 {
                    crate::master::highpass(&mut v, hp);
                }
                Rc::new(v)
            })
            .clone()
    }
}

/// The written part that adds a bed to songs written without one (#650): strings (a pad
/// in synth, a pulse in chip) holding the chord from the second pass and the bridges.
const AUTO_BED: Part = Part {
    inst: Inst::Pad,
    pattern: "X-------X-------",
    octave: -1,
    gain: 0.2,
    pan: 0.0,
};

/// The main loop of `song` in `voicing`, mastered to [`TRACK_LUFS`].
fn render_main(song: &Song, voicing: Voicing) -> Vec<Stereo> {
    let len = song.loop_len();
    let mut mix = Mix {
        buf: vec![[0.0; 2]; len],
    };
    let mut rng = Rng(song.seed.wrapping_mul(2_654_435_761) | 1);
    let step_s = song.step_s();
    let mut players = Players::new(voicing);
    let human = voicing == Voicing::Orchestral;
    let feel = |at: usize, rng: &mut Rng| -> (usize, f32) {
        if !human {
            return (at, 1.0);
        }
        // A few ms off the grid and a little louder or softer (#457).
        let off = (rng.signed() * 0.006 * RATE as f32) as i64;
        (
            (at as i64 + off).rem_euclid(len as i64) as usize,
            0.9 + 0.2 * rng.unit(),
        )
    };
    let steps = 16 * song.bars();
    let auto_bed = !song.parts.iter().any(|p| p.role() == Role::Bed);
    let mut parts: Vec<Part> = song.parts.clone();
    if auto_bed {
        parts.push(AUTO_BED);
    }
    for part in &parts {
        let role = part.role();
        let pat: Vec<char> = part.pattern.chars().collect();
        let mut arp = 0usize;
        let mut voiced: Option<Vec<f32>> = None;
        for step in 0..steps {
            let ch = pat[step % pat.len()];
            if matches!(ch, '-' | '.') {
                continue;
            }
            let lv = level(song, role, step, auto_bed);
            if lv <= 0.001 {
                continue;
            }
            let mut held = 1;
            while held < 16 && pat[(step + held) % pat.len()] == '-' {
                held += 1;
            }
            let hold = held as f32 * step_s * 0.9;
            let chord = song.chord(step / 16);
            let midis: Vec<f32> = match ch {
                'R' => vec![song.pitch(chord[0], part.octave)],
                'F' => vec![song.pitch(chord[0] + 4, part.octave)],
                'O' => vec![song.pitch(chord[0] + song.scale.len() as i32, part.octave)],
                'T' => vec![song.pitch(chord[0] + 2, part.octave)],
                'X' => {
                    // Voice-led from the last chord (#650).
                    let root: Vec<f32> =
                        chord.iter().map(|&d| song.pitch(d, part.octave)).collect();
                    let v = voice_lead(&root, voiced.as_deref());
                    voiced = Some(v.clone());
                    v
                }
                'a' => {
                    let up = arp % (chord.len() * 2 - 2).max(1);
                    let i = if up < chord.len() {
                        up
                    } else {
                        2 * chord.len() - 2 - up
                    };
                    arp += 1;
                    vec![song.pitch(chord[i], part.octave)]
                }
                _ => continue,
            };
            let accent = if step % 4 == 0 { 1.0 } else { 0.85 };
            let gain = part.gain * accent * lv;
            if voicing == Voicing::Chip && midis.len() > 1 {
                let hzs: Vec<f32> = midis.iter().map(|&m| midi_hz(m)).collect();
                mix.add(song.at(step), &chip_arp(&hzs, hold), gain, part.pan);
                continue;
            }
            for m in midis {
                let s = players.play(part.inst, m, hold, role.highpass(), &mut rng);
                let (at, g) = feel(song.at(step), &mut rng);
                mix.add(at, &s, gain * g, part.pan);
            }
        }
    }
    if let Some(lead) = &song.lead {
        let melody = compose(song, lead, &mut rng);
        for &(step, len, deg, g0) in &melody {
            let lv = level(song, Role::Lead, step, auto_bed);
            if lv <= 0.001 {
                continue;
            }
            let hold = len as f32 * step_s * 0.92;
            let s = players.play(
                lead.inst,
                song.pitch(deg, lead.octave),
                hold,
                Role::Lead.highpass(),
                &mut rng,
            );
            // Phrasing: a note on the beat leans in, the ones between are lighter.
            let lean = if step % 4 == 0 { 1.0 } else { 0.88 };
            let (at, g) = feel(song.at(step), &mut rng);
            mix.add(at, &s, lead.gain * lean * g * g0 * lv, lead.pan);
        }
        // The counter-melody: a flute (a horn under a flute lead), an octave down, across
        // the stage from the lead.
        let inst = if lead.inst == Inst::Flute {
            Inst::Brass
        } else {
            Inst::Flute
        };
        let oct = lead.octave - 1;
        let pan = (-lead.pan * 1.5).clamp(-0.6, 0.6);
        for (step, len, deg, g0) in counter(song, &melody, lead.octave, oct) {
            let lv = level(song, Role::Counter, step, auto_bed);
            let hold = len as f32 * step_s * 0.95;
            let s = players.play(
                inst,
                song.pitch(deg, oct),
                hold,
                Role::Counter.highpass(),
                &mut rng,
            );
            let (at, g) = feel(song.at(step), &mut rng);
            mix.add(at, &s, lead.gain * 0.5 * g * g0 * lv, pan);
        }
    }
    drums(song, voicing, &mut mix, &mut rng);
    reverb(&mut mix.buf, voicing.reverb(song.reverb));
    crate::master::master(&mut mix.buf, TRACK_LUFS);
    mix.buf
}

/// The kit (#454, #650): each drum's pattern at its level, fills into B, the breakdown
/// and the outro, a fill out of the intro, a roll building through the last bar of the
/// build, and a crash on the downbeat each new pass lands on.
fn drums(song: &Song, voicing: Voicing, mix: &mut Mix, rng: &mut Rng) {
    let steps = 16 * song.bars();
    let fill_index = 1.min(song.drums.len().saturating_sub(1));
    let last = song.last_pass();
    for (index, &(written, pattern, gain)) in song.drums.iter().enumerate() {
        let drum = voicing.drum(written);
        let pat: Vec<char> = pattern.chars().collect();
        // Four takes of each drum, picked at random, so repeats don't sound identical.
        let takes: Vec<Vec<f32>> = (0..4).map(|_| hit(drum, rng)).collect();
        for step in 0..steps {
            let ch = pat[step % pat.len()];
            let bar = step / 16;
            let slot = song.slot(bar);
            let next = song.slot(bar + 1);
            let in_bar = step % 16;
            let filler = index == fill_index;
            // A fill in the last bar of a section heading somewhere new.
            let fill = filler
                && slot.bar == 3
                && matches!(slot.sec, Sec::A | Sec::A2 | Sec::A3)
                && matches!(next.sec, Sec::B | Sec::Break | Sec::Outro)
                && matches!(in_bar, 10 | 12 | 13 | 14 | 15);
            let intro_fill = filler && slot.sec == Sec::Intro && slot.bar == 3 && in_bar >= 8;
            let roll = filler && slot.sec == Sec::Build && slot.bar == 3;
            let g = if roll {
                gain * (0.25 + 0.85 * in_bar as f32 / 15.0)
            } else if intro_fill {
                gain * (0.3 + 0.6 * (in_bar - 8) as f32 / 7.0)
            } else if fill {
                gain * (0.7 + 0.06 * in_bar as f32 / 4.0)
            } else if ch == '.' {
                continue;
            } else {
                gain * drum_level(song, index, written, step)
            };
            if g <= 0.001 {
                continue;
            }
            let s = &takes[rng.below(takes.len())];
            let g = g
                * voicing.drum_gain(drum)
                * if ch == 'X' { 1.2 } else { 1.0 }
                * (0.9 + 0.1 * rng.unit());
            let pan = match drum {
                Drum::Hat | Drum::OpenHat | Drum::Shaker => 0.3,
                Drum::HandHi | Drum::Block => -0.25,
                Drum::Tom(_) => 0.2 * rng.signed(),
                _ => 0.0,
            };
            mix.add(song.at(step), s, g, pan);
        }
    }
    // Crashes where a new pass lands, and on the last pass's B (the climax). Only for a
    // kit: a quiet song with a block or no drums stays quiet.
    if song.drums.len() >= 2 {
        let crash = hit(voicing.drum(Drum::Crash), rng);
        for bar in 0..song.bars() {
            let slot = song.slot(bar);
            let lands = (slot.sec == Sec::A && slot.bar == 0 && slot.pass > 0)
                || (slot.sec == Sec::B && slot.bar == 0 && slot.pass == last && last > 0);
            if lands {
                mix.add(
                    song.at(bar * 16),
                    &crash,
                    0.5 * voicing.drum_gain(voicing.drum(Drum::Crash)),
                    0.35,
                );
            }
        }
    }
}

/// A four-bar layer that plays in time over the track (#650): `dread` false is the
/// tension layer (a driving ostinato on the tonic, a pedal, taiko and toms, ticking
/// hats), true the sudden-death layer (a low drone of the tonic and fifth with the minor
/// second creeping in above, a heartbeat, a tolling bell). Both stay on the tonic, so they
/// sit over any chord of the song.
fn render_stem(song: &Song, voicing: Voicing, dread: bool) -> Vec<Stereo> {
    let len = len_s(song.step_s() * 64.0);
    let mut mix = Mix {
        buf: vec![[0.0; 2]; len],
    };
    let mut rng =
        Rng(song.seed.wrapping_mul(0x9E37_79B9) ^ if dread { 0xD4EAD } else { 0x7E45 } | 1);
    let mut players = Players::new(voicing);
    let step_s = song.step_s();
    let tonic = song.root as f32;
    let at = |step: usize| song.at(step);
    let drum = |mix: &mut Mix, d: Drum, step: usize, gain: f32, pan: f32, rng: &mut Rng| {
        let d = voicing.drum(d);
        let s = hit(d, rng);
        mix.add(at(step), &s, gain * voicing.drum_gain(d), pan);
    };
    if !dread {
        for step in (0..64).step_by(2) {
            let m = tonic - 12.0 + if step % 8 == 6 { 7.0 } else { 0.0 };
            let s = players.play(Inst::Square, m, step_s * 1.6, 120.0, &mut rng);
            let g = if step % 4 == 0 { 0.26 } else { 0.18 };
            mix.add(at(step), &s, g, 0.25);
        }
        for step in [0, 32] {
            let s = players.play(Inst::SubBass, tonic - 24.0, step_s * 30.0, 0.0, &mut rng);
            mix.add(at(step), &s, 0.35, 0.0);
        }
        for bar in 0..4 {
            let b = bar * 16;
            for (k, g) in [(0, 0.8), (6, 0.55), (8, 0.7)] {
                drum(&mut mix, Drum::Taiko, b + k, g, 0.0, &mut rng);
            }
            let toms: &[usize] = if bar == 3 {
                &[4, 8, 10, 12, 13, 14, 15]
            } else {
                &[4, 12, 14]
            };
            for (i, &k) in toms.iter().enumerate() {
                let f = 150.0 - 8.0 * i as f32;
                drum(&mut mix, Drum::Tom(f), b + k, 0.4, 0.2, &mut rng);
            }
            for k in (0..16).filter(|k| k % 4 != 1) {
                let g = if k % 4 == 0 { 0.3 } else { 0.18 };
                drum(&mut mix, Drum::Hat, b + k, g, 0.35, &mut rng);
            }
        }
    } else {
        for step in [0, 32] {
            for (m, g, pan) in [(tonic - 12.0, 0.3, -0.25), (tonic - 5.0, 0.24, 0.25)] {
                let s = players.play(Inst::Pad, m, step_s * 31.0, 60.0, &mut rng);
                mix.add(at(step), &s, g, pan);
            }
        }
        let s = players.play(Inst::Pad, tonic + 1.0, step_s * 31.0, 150.0, &mut rng);
        mix.add(at(32), &s, 0.12, 0.4);
        for bar in 0..4 {
            let b = bar * 16;
            drum(&mut mix, Drum::Kick, b, 0.9, 0.0, &mut rng);
            drum(&mut mix, Drum::Kick, b + 3, 0.6, 0.0, &mut rng);
        }
        drum(&mut mix, Drum::Taiko, 0, 0.5, 0.0, &mut rng);
        for step in [0, 32] {
            let s = players.play(Inst::Bell, tonic, step_s * 16.0, 0.0, &mut rng);
            mix.add(at(step), &s, 0.22, -0.3);
        }
    }
    reverb(&mut mix.buf, voicing.reverb(song.reverb));
    crate::master::master(&mut mix.buf, if dread { DREAD_LUFS } else { TENSION_LUFS });
    mix.buf
}

/// A track with everything the game layers over it (#650).
pub struct Score {
    /// The track's loop, mastered to [`TRACK_LUFS`].
    pub main: Vec<Stereo>,
    /// The tension layer: four bars that loop in time with `main`.
    pub tension: Vec<Stereo>,
    /// The sudden-death layer: four bars that loop in time with `main`.
    pub dread: Vec<Stereo>,
    /// The victory sting in the track's key, mono.
    pub victory: Vec<f32>,
    /// The defeat sting in the track's key, mono.
    pub defeat: Vec<f32>,
}

/// The loop for track `id` (one of [`TRACKS`]) in `voicing`, stereo at [`RATE`], mastered
/// to [`TRACK_LUFS`]; `None` for an unknown track.
pub fn render(id: &str, voicing: Voicing) -> Option<Vec<Stereo>> {
    Some(render_main(&song(id)?, voicing))
}

/// Track `id` with its layers and stings (#650); `None` for an unknown track.
pub fn score(id: &str, voicing: Voicing) -> Option<Score> {
    let song = song(id)?;
    let shift = key_shift(song.root);
    Some(Score {
        main: render_main(&song, voicing),
        tension: render_stem(&song, voicing, false),
        dread: render_stem(&song, voicing, true),
        victory: sting_in("fanfare", voicing, shift)?,
        defeat: sting_in("defeat", voicing, shift)?,
    })
}

/// The stings are written in C; this many semitones takes them to the key of a song on
/// `root` (by the shorter way).
fn key_shift(root: i32) -> i32 {
    let d = (root - 60).rem_euclid(12);
    if d > 6 {
        d - 12
    } else {
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VOICINGS: [Voicing; 3] = [Voicing::Orchestral, Voicing::Chip, Voicing::Synth];

    #[test]
    fn each_style_has_its_own_sound() {
        assert_eq!(Voicing::for_style("classic"), Voicing::Orchestral);
        assert_eq!(Voicing::for_style("mono"), Voicing::Orchestral);
        assert_eq!(Voicing::for_style("pixel8"), Voicing::Chip);
        assert_eq!(Voicing::for_style("vector"), Voicing::Synth);
        assert_eq!(Voicing::for_style("flat"), Voicing::Synth);
        // The remastered voicing plays no synth or chip voices; the chip plays only chip.
        let all = [
            Inst::Square,
            Inst::Pluck,
            Inst::Bell,
            Inst::Marimba,
            Inst::SawBass,
            Inst::SubBass,
            Inst::FunkBass,
            Inst::Pad,
            Inst::Keys,
            Inst::Fm,
            Inst::Brass,
            Inst::Flute,
        ];
        for i in all {
            let o = Voicing::Orchestral.inst(i);
            assert!(!matches!(
                o,
                Inst::Square
                    | Inst::SawBass
                    | Inst::FunkBass
                    | Inst::Pad
                    | Inst::Fm
                    | Inst::Brass
                    | Inst::Keys
                    | Inst::Pulse12
                    | Inst::Pulse25
                    | Inst::Pulse50
                    | Inst::Triangle
            ));
            assert!(matches!(
                Voicing::Chip.inst(i),
                Inst::Pulse12 | Inst::Pulse25 | Inst::Pulse50 | Inst::Triangle
            ));
        }
        for d in [
            Drum::Kick,
            Drum::Snare,
            Drum::Hat,
            Drum::Taiko,
            Drum::Tom(100.0),
        ] {
            assert!(matches!(
                Voicing::Chip.drum(d),
                Drum::ChipKick | Drum::ChipTom(_) | Drum::ChipNoise(_)
            ));
        }
    }

    #[test]
    fn stings_are_short_audible_and_end_quietly() {
        for (id, v) in STINGS.iter().flat_map(|id| VOICINGS.map(|v| (id, v))) {
            let s = sting(id, v).unwrap();
            let secs = s.len() as f32 / RATE as f32;
            assert!((2.0..4.0).contains(&secs), "{id} {v:?}: {secs} s");
            let peak = s.iter().fold(0.0f32, |p, v| p.max(v.abs()));
            assert!((0.5..=0.61).contains(&peak), "{id} {v:?}: peak {peak}");
            assert!(
                s[s.len() - 10..].iter().all(|v| v.abs() < 0.01),
                "{id} {v:?} clicks"
            );
        }
        assert!(sting("nope", Voicing::Synth).is_none());
    }

    #[test]
    fn every_track_loops_seamlessly_and_lasts_two_to_three_minutes() {
        for (id, v) in TRACKS.iter().flat_map(|id| VOICINGS.map(|v| (id, v))) {
            let s = render(id, v).unwrap_or_else(|| panic!("{id} has no song"));
            let secs = s.len() as f32 / RATE as f32;
            assert!((120.0..=185.0).contains(&secs), "{id} {v:?}: {secs} s");
            // Mastered (#650): at the loudness target, under the ceiling.
            let l = crate::master::loudness(&s);
            assert!((l - TRACK_LUFS).abs() < 1.0, "{id} {v:?}: {l} LUFS");
            assert!(crate::master::peak(&s) <= crate::master::CEILING + 1e-6);
            let rms =
                |ch: usize| (s.iter().map(|v| v[ch] * v[ch]).sum::<f32>() / s.len() as f32).sqrt();
            for ch in 0..2 {
                assert!(rms(ch) > 0.03, "{id} {v:?}: nearly silent ({})", rms(ch));
            }
            // The wrap is no bigger a jump than the track's ordinary sample-to-sample steps.
            for ch in 0..2 {
                let max_step = s
                    .windows(2)
                    .map(|w| (w[1][ch] - w[0][ch]).abs())
                    .fold(0.0, f32::max);
                let wrap = (s[0][ch] - s[s.len() - 1][ch]).abs();
                assert!(wrap <= max_step, "{id} {v:?}: wrap {wrap} > {max_step}");
            }
        }
        assert!(render("polka", Voicing::Synth).is_none());
    }

    #[test]
    #[ignore = "timing: cargo test --release -p tt-audio music::tests::timing -- --ignored --nocapture"]
    fn timing() {
        for (id, v) in TRACKS.iter().flat_map(|id| VOICINGS.map(|v| (id, v))) {
            let t = std::time::Instant::now();
            let s = render(id, v).unwrap();
            println!(
                "{id} {v:?}: {:.0} ms for {:.1} s",
                t.elapsed().as_secs_f32() * 1e3,
                s.len() as f32 / RATE as f32
            );
        }
    }

    #[test]
    fn the_lead_is_composed_from_its_seed() {
        let song = song("grassland").unwrap();
        let lead = song.lead.unwrap();
        let a = compose(&song, &lead, &mut Rng(5));
        let b = compose(&song, &lead, &mut Rng(5));
        assert_eq!(a, b);
        assert!(a.len() > 16, "{}", a.len());
        // Strong beats sit on chord tones.
        let n = song.scale.len() as i32;
        for &(step, _, deg, _) in &a {
            if step % 8 == 0 {
                let chord = song.chord(step / 16);
                assert!(
                    chord.iter().any(|c| (deg - c).rem_euclid(n) == 0),
                    "{step}: {deg}"
                );
            }
        }
        // Notes don't overlap.
        for w in a.windows(2) {
            assert!(w[0].0 + w[0].1 <= w[1].0, "{w:?}");
        }
        // The bridges leave the lead out; every A section opens with the same motif.
        for &(step, ..) in &a {
            let sec = song.slot(step / 16).sec;
            assert!(!matches!(sec, Sec::Break | Sec::Build), "{step}: {sec:?}");
        }
        let opening = |bar: usize| -> Vec<(usize, i32)> {
            a.iter()
                .filter(|n| n.0 >= bar * 16 && n.0 < bar * 16 + 6)
                .map(|n| (n.0 - bar * 16, n.2))
                .collect()
        };
        let firsts: Vec<usize> = (0..song.bars())
            .filter(|&b| song.slot(b).sec == Sec::A && song.slot(b).bar == 0)
            .collect();
        assert!(firsts.len() >= 2);
        for &b in &firsts[1..] {
            assert_eq!(opening(b), opening(firsts[0]), "bar {b}");
        }
    }

    #[test]
    fn the_form_has_an_intro_passes_bridges_and_an_outro() {
        for id in TRACKS {
            let song = song(id).unwrap();
            let secs: Vec<Sec> = song.form.iter().step_by(4).map(|s| s.sec).collect();
            assert_eq!(secs.first(), Some(&Sec::Intro), "{id}");
            assert_eq!(secs.last(), Some(&Sec::Outro), "{id}");
            let passes = secs.iter().filter(|s| **s == Sec::A).count();
            assert!((2..=3).contains(&passes), "{id}: {passes} passes");
            assert_eq!(
                secs.iter().filter(|s| **s == Sec::Break).count(),
                passes - 1,
                "{id}: a bridge between passes"
            );
            let secs_long = song.loop_len() as f32 / RATE as f32;
            assert!((120.0..=185.0).contains(&secs_long), "{id}: {secs_long} s");
        }
    }

    #[test]
    fn the_counter_melody_sings_under_the_lead_on_chord_tones() {
        for id in TRACKS {
            let song = song(id).unwrap();
            let lead = song.lead.unwrap();
            let melody = compose(&song, &lead, &mut Rng(9));
            let c = counter(&song, &melody, lead.octave, lead.octave - 1);
            assert!(!c.is_empty(), "{id}");
            let n = song.scale.len() as i32;
            for &(step, _, deg, _) in &c {
                let chord = song.chord(step / 16);
                assert!(
                    chord.iter().any(|t| (deg - t).rem_euclid(n) == 0),
                    "{id} {step}"
                );
                // Under the lead's note there.
                if let Some(l) = melody.iter().rev().find(|x| x.0 <= step) {
                    let (p, lp) = (
                        song.pitch(deg, lead.octave - 1),
                        song.pitch(l.2, lead.octave),
                    );
                    assert!(p <= lp, "{id} {step}: {p} over the lead's {lp}");
                }
                // Not in the first pass's A (it enters on the second).
                let slot = song.slot(step / 16);
                assert!(!(slot.sec == Sec::A && slot.pass == 0), "{id} {step}");
            }
            // Mostly by step: the median move is at most a third.
            let mut moves: Vec<i32> = c.windows(2).map(|w| (w[1].2 - w[0].2).abs()).collect();
            moves.sort_unstable();
            assert!(moves[moves.len() / 2] <= 2, "{id}: {moves:?}");
        }
    }

    #[test]
    fn chords_are_voice_led() {
        // C major to F major from root position: the nearest inversion holds C and moves
        // the others by a step or two (C E G -> C F A), not the whole chord up a fourth.
        let v = voice_lead(&[65.0, 69.0, 72.0], Some(&[60.0, 64.0, 67.0]));
        assert_eq!(v, vec![60.0, 65.0, 69.0]);
        let moved: f32 = v
            .iter()
            .zip([60.0, 64.0, 67.0])
            .map(|(a, b)| (a - b).abs())
            .sum();
        assert!(moved <= 3.0);
        assert_eq!(
            voice_lead(&[60.0, 64.0, 67.0], None),
            vec![60.0, 64.0, 67.0]
        );
    }

    #[test]
    fn the_layers_loop_in_time_with_the_track() {
        for id in ["grassland", "underwater"] {
            let sc = score(id, Voicing::Synth).unwrap();
            let bar4 = sc.tension.len();
            assert_eq!(sc.dread.len(), bar4);
            // The track is a whole number of four-bar layers, within a sample a loop.
            let k = (sc.main.len() as f32 / bar4 as f32).round() as usize;
            assert!(sc.main.len().abs_diff(k * bar4) <= k, "{id}");
            for (layer, target) in [(&sc.tension, TENSION_LUFS), (&sc.dread, DREAD_LUFS)] {
                let l = crate::master::loudness(layer);
                assert!((l - target).abs() < 1.0, "{id}: {l}");
            }
            // The stings are in the track's key: the victory isn't the C fanfare unless
            // the track is in C.
            let song = song(id).unwrap();
            assert_eq!(
                key_shift(song.root) == 0,
                sc.victory == sting("fanfare", Voicing::Synth).unwrap(),
                "{id}"
            );
        }
        assert_eq!(key_shift(60), 0);
        assert_eq!(key_shift(55), -5);
        assert_eq!(key_shift(51), 3);
    }
}
