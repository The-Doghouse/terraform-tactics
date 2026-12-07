//! Procedural mole voices (#517): each line is spoken from its own letters by a small formant
//! synthesizer, so "Fire in the hole!" has that rhythm and those vowels, in the team's voice
//! and with a pitch contour for the moment (a rising cheer, a falling groan, a scream when
//! flung, a gurgle when drowning).
//!
//! The source is a band-limited buzz at the voice's pitch (or noise for breath); three
//! resonators shape it into the vowel the letter names. Consonants are short noise bursts
//! (s, f, h), stops (a closure then a click) or voiced murmurs (m, n, l, r). Presentation
//! only; the randomness is a seeded xorshift, never the sim's.

use crate::speech::Timbre;
use std::f32::consts::{PI, TAU};
use tt_proto::SpeechCue;

const RATE: f32 = crate::synth::RATE as f32;

/// A team's voice, from its speech bank.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Voice {
    /// Base pitch, Hz.
    pub pitch_hz: f32,
    /// Formant scale: above 1 a smaller head (brighter vowels), below 1 a bigger one.
    pub formant: f32,
    /// Speaking rate: above 1 faster.
    pub speed: f32,
    /// The voice's character.
    pub timbre: Timbre,
}

/// How a line is said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    /// Plain speech, falling gently.
    Neutral,
    /// Loud and high, falling at the end.
    Shout,
    /// Rising, happy.
    Cheer,
    /// A short, sharp ouch.
    Yelp,
    /// High, wavering and falling away (thrown by a blast).
    Scream,
    /// Low and falling.
    Groan,
    /// A groan through water: bubbling and wobbling.
    Gurgle,
    /// Quiet, falling, embarrassed.
    Sheepish,
    /// Quick and pressing.
    Urgent,
}

/// The mood each cue is said in.
pub fn mood_of(cue: SpeechCue) -> Mood {
    match cue {
        SpeechCue::Fire => Mood::Shout,
        SpeechCue::Hit | SpeechCue::Victory | SpeechCue::Kill | SpeechCue::CrateGet => Mood::Cheer,
        SpeechCue::Hurt => Mood::Yelp,
        SpeechCue::Flung => Mood::Scream,
        SpeechCue::Death | SpeechCue::Miss => Mood::Groan,
        SpeechCue::Drowning => Mood::Gurgle,
        SpeechCue::FriendlyFire => Mood::Sheepish,
        SpeechCue::Hurry => Mood::Urgent,
        _ => Mood::Neutral,
    }
}

struct Rng(u32);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

/// One stretch of speech.
#[derive(Clone, Copy, Debug)]
enum Seg {
    /// Voiced, gliding from one vowel's formants to another's, at a level.
    Voiced {
        from: [f32; 3],
        to: [f32; 3],
        secs: f32,
        level: f32,
        stress: bool,
    },
    /// Noise in a band (Hz centre), with some voicing under it (0..1).
    Hiss { centre: f32, secs: f32, voiced: f32 },
    /// A stop: silence, then a click.
    Stop { secs: f32 },
    /// A pause.
    Gap { secs: f32 },
}

/// Formants (Hz) of a vowel letter, for an adult-sized head (scaled by [`Voice::formant`]).
fn vowel(c: char) -> [f32; 3] {
    match c {
        'a' => [730.0, 1090.0, 2440.0],
        'e' => [530.0, 1840.0, 2480.0],
        'i' | 'y' => [300.0, 2250.0, 3000.0],
        'o' => [570.0, 840.0, 2410.0],
        _ => [320.0, 870.0, 2240.0], // u
    }
}

const MURMUR: [f32; 3] = [280.0, 1100.0, 2300.0];

/// The line as segments, at speaking rate 1.
fn segments(line: &str) -> Vec<Seg> {
    let chars: Vec<char> = line.to_lowercase().chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let mut first_in_word = true;
    while i < chars.len() {
        let c = chars[i];
        if "aeiouy".contains(c) {
            let start = i;
            while i < chars.len() && "aeiouy".contains(chars[i]) {
                i += 1;
            }
            let (a, b) = (chars[start], chars[i - 1]);
            let secs = 0.085 + 0.025 * (i - start - 1) as f32;
            out.push(Seg::Voiced {
                from: vowel(a),
                to: vowel(b),
                secs: if first_in_word { secs * 1.35 } else { secs },
                level: 1.0,
                stress: first_in_word,
            });
            first_in_word = false;
            continue;
        }
        i += 1;
        match c {
            's' | 'z' | 'x' | 'c' => out.push(Seg::Hiss {
                centre: 6500.0,
                secs: 0.07,
                voiced: if c == 'z' { 0.5 } else { 0.0 },
            }),
            'f' | 'v' => out.push(Seg::Hiss {
                centre: 4200.0,
                secs: 0.055,
                voiced: if c == 'v' { 0.5 } else { 0.0 },
            }),
            'h' => out.push(Seg::Hiss {
                centre: 1600.0,
                secs: 0.045,
                voiced: 0.0,
            }),
            'j' | 'g' if chars.get(i).is_some_and(|n| "ei".contains(*n)) => out.push(Seg::Hiss {
                centre: 3000.0,
                secs: 0.06,
                voiced: 0.5,
            }),
            'p' | 'b' | 't' | 'd' | 'k' | 'g' | 'q' => out.push(Seg::Stop { secs: 0.04 }),
            'm' | 'n' | 'l' | 'r' | 'w' => out.push(Seg::Voiced {
                from: MURMUR,
                to: MURMUR,
                secs: 0.055,
                level: 0.45,
                stress: false,
            }),
            ',' | ';' | ':' => out.push(Seg::Gap { secs: 0.14 }),
            '.' | '!' | '?' => out.push(Seg::Gap { secs: 0.08 }),
            c if c.is_whitespace() => {
                first_in_word = true;
                out.push(Seg::Gap { secs: 0.035 });
            }
            _ => {}
        }
    }
    out
}

/// The pitch multiplier at `u` (0..1 through the line) for a mood.
fn contour(mood: Mood, u: f32, question: bool) -> f32 {
    let base = match mood {
        Mood::Neutral => 1.06 - 0.12 * u,
        Mood::Shout => 1.32 + 0.08 * (PI * u).sin() - 0.25 * u * u,
        Mood::Cheer => 1.05 + 0.6 * u,
        Mood::Yelp => 1.25 + 0.7 * (-6.0 * u).exp(),
        Mood::Scream => 1.9 - 0.6 * u,
        Mood::Groan => 1.0 - 0.38 * u,
        Mood::Gurgle => 0.95 - 0.35 * u,
        Mood::Sheepish => 0.98 - 0.15 * u,
        Mood::Urgent => 1.18 + 0.06 * (TAU * 3.0 * u).sin(),
    };
    if question && u > 0.7 {
        base * (1.0 + 0.9 * (u - 0.7))
    } else {
        base
    }
}

/// A band-pass resonator (RBJ, constant 0 dB peak), retuned as the formant glides.
#[derive(Clone, Copy, Default)]
struct Reso {
    b0: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Reso {
    fn tune(&mut self, f: f32, q: f32) {
        let w = TAU * f.clamp(60.0, RATE * 0.45) / RATE;
        let alpha = w.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        self.b0 = alpha / a0;
        self.b2 = -alpha / a0;
        self.a1 = -2.0 * w.cos() / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b2 * self.x2 - self.a1 * self.y1 - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// PolyBLEP correction for a saw's step at phase `p` with increment `dt`.
fn blep(p: f32, dt: f32) -> f32 {
    if p < dt {
        let t = p / dt;
        t + t - t * t - 1.0
    } else if p > 1.0 - dt {
        let t = (p - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

/// Speak `line` in `voice` and `mood`. `chip` speaks it as the 8-bit style's square-wave
/// blips instead (#441). `seed` varies the small wobbles between takes.
pub fn speak(line: &str, voice: &Voice, mood: Mood, chip: bool, seed: u32) -> Vec<f32> {
    let segs = segments(line);
    let question = line.trim_end().ends_with('?');
    let rate = voice.speed.max(0.3)
        * match mood {
            Mood::Urgent | Mood::Yelp => 1.25,
            Mood::Scream => 1.1,
            Mood::Groan | Mood::Gurgle => 0.8,
            Mood::Sheepish => 0.9,
            _ => 1.0,
        };
    let total: f32 = segs
        .iter()
        .map(|s| match s {
            Seg::Voiced { secs, .. }
            | Seg::Hiss { secs, .. }
            | Seg::Stop { secs }
            | Seg::Gap { secs } => *secs,
        })
        .sum::<f32>()
        / rate;
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9) | 1);
    let mut out: Vec<f32> = Vec::with_capacity((total * RATE) as usize + 512);
    let mut f = [Reso::default(); 3];
    let mut hiss = Reso::default();
    let (mut phase, mut sub, mut jitter, mut elapsed) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let robot = voice.timbre == Timbre::Robot;
    let mut lp = 0.0f32;
    let mut word_drift = 1.0f32;
    for seg in &segs {
        let secs = match seg {
            Seg::Voiced { secs, .. }
            | Seg::Hiss { secs, .. }
            | Seg::Stop { secs }
            | Seg::Gap { secs } => *secs,
        } / rate;
        let n = (secs * RATE) as usize;
        if let Seg::Voiced { stress: true, .. } = seg {
            // Each word starts a little higher or lower: speech, not a siren.
            word_drift = 1.0 + 0.06 * rng.next();
        }
        // A stepped pitch per syllable for chip and robot voices.
        let step_pitch = {
            let u = (elapsed / total.max(1e-3)).clamp(0.0, 1.0);
            let p = voice.pitch_hz * contour(mood, u, question) * word_drift;
            (12.0 * (p / 440.0).log2()).round()
        };
        for i in 0..n {
            let s = i as f32 / n.max(1) as f32;
            let u = ((elapsed + i as f32 / RATE) / total.max(1e-3)).clamp(0.0, 1.0);
            // Pitch: contour, word drift, a little vibrato and jitter (not for robots).
            let mut f0 = voice.pitch_hz * contour(mood, u, question) * word_drift;
            if robot || chip {
                f0 = 440.0 * 2f32.powf(step_pitch / 12.0);
            } else {
                jitter = 0.995 * jitter + 0.005 * rng.next();
                let vib = match mood {
                    Mood::Scream => 0.06 * (TAU * 7.0 * u * total).sin(),
                    Mood::Gurgle => 0.04 * (TAU * 9.0 * u * total).sin(),
                    _ => 0.012 * (TAU * 5.5 * u * total).sin(),
                };
                let rough = if voice.timbre == Timbre::Gruff {
                    6.0
                } else {
                    2.0
                };
                f0 *= 1.0 + vib + rough * jitter;
            }
            let dt = (f0 / RATE).min(0.45);
            phase += dt;
            if phase >= 1.0 {
                phase -= 1.0;
            }
            sub += dt * 0.5;
            if sub >= 1.0 {
                sub -= 1.0;
            }
            let noise = rng.next();
            let buzz = if chip || robot {
                // Square (chip: duty from the vowel, set below; robot: 50%).
                0.0
            } else {
                2.0 * phase - 1.0 - blep(phase, dt)
            };
            // Edges: ramp each segment in and out so nothing clicks.
            let edge = (s * secs / 0.008).min(1.0) * ((1.0 - s) * secs / 0.008).min(1.0);
            let sample = match *seg {
                Seg::Voiced {
                    from, to, level, ..
                } => {
                    let g = s * s * (3.0 - 2.0 * s);
                    let fm: [f32; 3] =
                        core::array::from_fn(|k| (from[k] + (to[k] - from[k]) * g) * voice.formant);
                    if chip {
                        // Vowel colour as the pulse width: open vowels wide, i narrow.
                        let duty = (0.12 + 0.38 * ((fm[0] / voice.formant) - 280.0) / 450.0)
                            .clamp(0.12, 0.5);
                        let sq = if phase < duty { 1.0 } else { -1.0 };
                        sq * 0.5 * level
                    } else {
                        if i % 32 == 0 {
                            let q = if voice.timbre == Timbre::Breathy {
                                6.0
                            } else {
                                9.0
                            };
                            f[0].tune(fm[0], q * 0.6);
                            f[1].tune(fm[1], q);
                            f[2].tune(fm[2], q * 1.3);
                        }
                        let src = match voice.timbre {
                            Timbre::Natural | Timbre::Radio => buzz,
                            Timbre::Gruff => buzz + 0.35 * (2.0 * sub - 1.0) + 0.12 * noise,
                            Timbre::Breathy => 0.45 * buzz + 0.9 * noise,
                            Timbre::Robot => {
                                let sq = if phase < 0.5 { 1.0 } else { -1.0 };
                                sq * (0.75
                                    + 0.25 * (TAU * 70.0 * (elapsed + i as f32 / RATE)).sin())
                            }
                        };
                        let v = f[0].run(src) + 0.7 * f[1].run(src) + 0.35 * f[2].run(src);
                        v * level * 2.2
                    }
                }
                Seg::Hiss { centre, voiced, .. } => {
                    if chip {
                        // An LFSR-like crackle.
                        (if noise > 0.0 { 0.25 } else { -0.25 }) * (1.0 - s * 0.5)
                    } else {
                        if i == 0 {
                            hiss.tune(centre * voice.formant.sqrt(), 1.4);
                        }
                        let h = hiss.run(noise) * 1.6;
                        let v = if voiced > 0.0 {
                            f[0].run(buzz) * voiced
                        } else {
                            0.0
                        };
                        (h + v) * (PI * s).sin()
                    }
                }
                Seg::Stop { .. } => {
                    // Closure, then a burst in the last fifth.
                    if s > 0.8 {
                        noise * 0.6 * (1.0 - (s - 0.8) / 0.2)
                    } else {
                        0.0
                    }
                }
                Seg::Gap { .. } => 0.0,
            };
            // Gurgling: the voice bubbles on and off.
            let wobble = if mood == Mood::Gurgle {
                0.55 + 0.45 * (TAU * 13.0 * (elapsed + i as f32 / RATE)).sin().abs()
            } else {
                1.0
            };
            let mut x = sample * edge * wobble;
            if voice.timbre == Timbre::Radio && !chip {
                // A helmet radio: thin, with a little crackle.
                lp += 0.35 * (x - lp);
                x = (x - lp) * 1.6 + 0.02 * noise;
            }
            out.push(x);
        }
        elapsed += secs;
    }
    if mood == Mood::Gurgle && !chip {
        // Bubbles rising after the words.
        let mut b = Rng(seed ^ 0xB0B);
        for k in 0..6 {
            let at =
                out.len().saturating_sub((0.4 * RATE) as usize) + (k as f32 * 0.07 * RATE) as usize;
            let fb = 500.0 + 300.0 * b.next();
            let n = (0.05 * RATE) as usize;
            if at + n > out.len() {
                out.resize(at + n, 0.0);
            }
            let mut ph = 0.0f32;
            for j in 0..n {
                let t = j as f32 / n as f32;
                ph += TAU * fb * (1.0 + 1.5 * t) / RATE;
                out[at + j] += ph.sin() * (1.0 - t) * 0.25;
            }
        }
    }
    if chip {
        // Four-bit steps, like the console's.
        out.iter_mut().for_each(|x| *x = (*x * 8.0).round() / 8.0);
    }
    out.extend(std::iter::repeat_n(0.0, (0.05 * RATE) as usize));
    let peak = match mood {
        Mood::Shout | Mood::Scream => 0.42,
        Mood::Sheepish => 0.24,
        _ => 0.34,
    };
    let m = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if m > 0.0 {
        out.iter_mut().for_each(|v| *v *= peak / m);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(timbre: Timbre) -> Voice {
        Voice {
            pitch_hz: 190.0,
            formant: 1.3,
            speed: 1.0,
            timbre,
        }
    }

    /// The fundamental, Hz, of `s` over `[a, b)` s: autocorrelation (80–700 Hz) of the signal
    /// low-passed below the formants.
    fn pitch(s: &[f32], a: f32, b: f32) -> f32 {
        let k = (-TAU * 350.0 / RATE).exp();
        let (mut p, mut q) = (0.0f32, 0.0f32);
        let low: Vec<f32> = s
            .iter()
            .map(|x| {
                p = k * p + (1.0 - k) * x;
                q = k * q + (1.0 - k) * p;
                q
            })
            .collect();
        let w = &low[(a * RATE) as usize..(b * RATE) as usize];
        let (lo, hi) = ((RATE / 700.0) as usize, (RATE / 80.0) as usize);
        let c = |l: usize| {
            w.iter().zip(&w[l..]).map(|(p, q)| p * q).sum::<f32>() / (w.len() - l) as f32
        };
        let best = (lo..hi)
            .max_by(|&x, &y| c(x).total_cmp(&c(y)))
            .unwrap_or(lo);
        RATE / best as f32
    }

    #[test]
    fn lines_follow_their_text_and_stay_bounded() {
        for t in [
            Timbre::Natural,
            Timbre::Gruff,
            Timbre::Robot,
            Timbre::Breathy,
            Timbre::Radio,
        ] {
            for chip in [false, true] {
                let s = speak("Fire in the hole!", &v(t), Mood::Shout, chip, 1);
                let peak = s.iter().fold(0.0f32, |m, x| m.max(x.abs()));
                assert!(s.iter().all(|x| x.is_finite()), "{t:?}");
                assert!((0.3..=0.45).contains(&peak), "{t:?} {chip}: peak {peak}");
            }
        }
        // Longer lines take longer; a faster voice says it sooner.
        let short = speak("Ow!", &v(Timbre::Natural), Mood::Neutral, false, 1).len();
        let long = speak(
            "I will have my revenge",
            &v(Timbre::Natural),
            Mood::Neutral,
            false,
            1,
        );
        assert!(long.len() > short * 3, "{} vs {short}", long.len());
        let quick = Voice {
            speed: 1.5,
            ..v(Timbre::Natural)
        };
        let fast = speak("I will have my revenge", &quick, Mood::Neutral, false, 1);
        assert!(fast.len() < long.len() * 4 / 5);
        // Different lines, different sounds.
        assert_ne!(
            speak("Take that", &v(Timbre::Natural), Mood::Neutral, false, 1),
            speak("Got you", &v(Timbre::Natural), Mood::Neutral, false, 1)
        );
    }

    #[test]
    fn moods_shape_the_pitch() {
        let s = |m| speak("aaaa aaaa aaaa", &v(Timbre::Natural), m, false, 3);
        let (cheer, groan) = (s(Mood::Cheer), s(Mood::Groan));
        let end = |x: &[f32]| x.len() as f32 / RATE - 0.15;
        // A cheer rises; a groan falls.
        assert!(pitch(&cheer, end(&cheer) - 0.1, end(&cheer)) > pitch(&cheer, 0.02, 0.12) * 1.2);
        assert!(pitch(&groan, end(&groan) - 0.1, end(&groan)) < pitch(&groan, 0.02, 0.12) * 0.85);
        // A scream sits far above plain speech.
        let scream = s(Mood::Scream);
        let plain = s(Mood::Neutral);
        assert!(pitch(&scream, 0.05, 0.15) > pitch(&plain, 0.05, 0.15) * 1.5);
        // A low voice is low.
        let deep = Voice {
            pitch_hz: 110.0,
            ..v(Timbre::Natural)
        };
        let low = speak("aaaa", &deep, Mood::Neutral, false, 3);
        assert!(
            pitch(&low, 0.03, 0.12) < 140.0,
            "{}",
            pitch(&low, 0.03, 0.12)
        );
    }
}
