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

/// The aim passing each 5° (#586): a tiny ratchet tick, felt more than heard.
pub fn aim_tick() -> Vec<f32> {
    mix(
        sweep(0.018, 3200.0, 2900.0, 120.0, 0.05),
        noise_burst(0.012, 200.0, 5000.0, 0x3a1, 0.04),
    )
}

/// The health tally counting down (#567): a quick wooden tick, lower than the aim's, so a
/// run of them reads as a counter rolling.
pub fn tally_tick() -> Vec<f32> {
    mix(
        sweep(0.03, 1400.0, 1100.0, 90.0, 0.1),
        noise_burst(0.01, 120.0, 3200.0, 0x5b7, 0.05),
    )
}

/// A setting stepped (fuse, bounce, girder angle; #586): a dial's detent, a low knock
/// and a bright click on top.
pub fn detent() -> Vec<f32> {
    let knock = sweep(0.05, 420.0, 240.0, 50.0, 0.22);
    let click = mix(
        sweep(0.02, 2600.0, 2400.0, 90.0, 0.12),
        noise_burst(0.015, 150.0, 6000.0, 0x7d3, 0.1),
    );
    mix_at(knock, click, 0.004)
}

/// A charge let go (#586): a soft, low thunk as the power is spent.
pub fn release() -> Vec<f32> {
    mix(
        sweep(0.12, 190.0, 70.0, 22.0, 0.35),
        noise_burst(0.05, 60.0, 1400.0, 0x1f9, 0.18),
    )
}

/// A crate opened (#586): a bright rising arpeggio with a shimmer over it.
pub fn crate_get() -> Vec<f32> {
    let mut a = sweep(0.07, 784.0, 784.0, 14.0, 0.24);
    a = mix_at(a, sweep(0.07, 988.0, 988.0, 14.0, 0.24), 0.06);
    a = mix_at(a, sweep(0.32, 1175.0, 1175.0, 6.0, 0.26), 0.12);
    a = mix_at(a, sweep(0.3, 2350.0, 2350.0, 9.0, 0.07), 0.12);
    mix_at(a, noise_burst(0.25, 12.0, 9000.0, 0x5ee, 0.05), 0.1)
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

/// Menu hover (#424): a soft, high tick.
pub fn hover() -> Vec<f32> {
    sweep(0.03, 2400.0, 2200.0, 60.0, 0.06)
}

/// Menu click (#424): a short two-tone blip.
pub fn click() -> Vec<f32> {
    let mut a = sweep(0.025, 900.0, 900.0, 40.0, 0.18);
    a.extend(sweep(0.05, 1350.0, 1300.0, 30.0, 0.16));
    a
}

/// A pane sliding (#588): band-passed noise swept up (`open`) or down, ending in a soft
/// wooden latch.
fn swish(open: bool) -> Vec<f32> {
    let len = samples(0.2);
    let mut n = Noise(if open { 0x51ed } else { 0x2c1b });
    let (mut lp, mut hp_in, mut hp) = (0.0f32, 0.0f32, 0.0f32);
    let mut out: Vec<f32> = (0..len)
        .map(|i| {
            let t = i as f32 / len as f32;
            let k = if open { t } else { 1.0 - t };
            let cutoff = 700.0 + 3800.0 * k * k;
            let a = (-TAU * cutoff / RATE as f32).exp();
            lp = lp * a + n.next() * (1.0 - a);
            // A gentle high-pass keeps it airy, not rumbly.
            hp = 0.97 * (hp + lp - hp_in);
            hp_in = lp;
            let env = (t * 6.0).min(1.0) * (1.0 - t).powf(1.6);
            hp * env * 0.55
        })
        .collect();
    // The latch: a short low knock as the pane lands.
    let knock = sweep(0.05, if open { 520.0 } else { 440.0 }, 260.0, 60.0, 0.22);
    let at = out.len() - samples(0.06);
    for (i, k) in knock.into_iter().enumerate() {
        if let Some(o) = out.get_mut(at + i) {
            *o += k;
        } else {
            out.push(k);
        }
    }
    out
}

/// `b` mixed into `a` starting `at` seconds in.
fn mix_at(mut a: Vec<f32>, b: Vec<f32>, at: f32) -> Vec<f32> {
    let off = samples(at);
    if a.len() < off + b.len() {
        a.resize(off + b.len(), 0.0);
    }
    for (i, x) in b.into_iter().enumerate() {
        a[off + i] += x;
    }
    a
}

/// A bright metallic click: a high noise tick with two inharmonic rings.
fn metal_click(seed: u32, f: f32, gain: f32) -> Vec<f32> {
    let tick = noise_burst(0.02, 220.0, 9000.0, seed, gain * 0.9);
    let ring = mix(
        sweep(0.06, f, f * 0.98, 70.0, gain * 0.35),
        sweep(0.05, f * 1.53, f * 1.5, 90.0, gain * 0.2),
    );
    mix(tick, ring)
}

/// Picking a weapon up (#586), by how it's held (`rig::Hold` in the app): `gun`, `shoulder`,
/// `throw`, `swing`, `plant`, `radio`, `carry`, `point` or `brace`. Unknown names give the
/// gun's rack.
pub fn equip(kind: &str) -> Vec<f32> {
    match kind {
        // A slide racked back and forward: two clicks and the scrape between.
        "gun" => {
            let a = metal_click(0x11, 2300.0, 0.45);
            let a = mix_at(a, noise_burst(0.06, 30.0, 3500.0, 0x12, 0.08), 0.02);
            mix_at(a, metal_click(0x13, 3100.0, 0.5), 0.085)
        }
        // A heavy tube settling on the shoulder, then its latch.
        "shoulder" => {
            let thud = mix(
                sweep(0.14, 150.0, 85.0, 22.0, 0.55),
                noise_burst(0.08, 40.0, 900.0, 0x21, 0.3),
            );
            mix_at(thud, metal_click(0x22, 1700.0, 0.35), 0.1)
        }
        // A pin pulled: a click and a thin ring.
        "throw" => {
            let a = metal_click(0x31, 2900.0, 0.35);
            mix_at(a, sweep(0.28, 3400.0, 3350.0, 14.0, 0.12), 0.015)
        }
        // A quick swish through the air.
        "swing" => {
            let len = samples(0.16);
            let mut n = Noise(0x41);
            let mut lp = 0.0f32;
            (0..len)
                .map(|i| {
                    let t = i as f32 / len as f32;
                    let cutoff = 600.0 + 3000.0 * (1.0 - (2.0 * t - 1.0).abs());
                    let a = (-TAU * cutoff / RATE as f32).exp();
                    lp = lp * a + n.next() * (1.0 - a);
                    lp * (t * std::f32::consts::PI).sin() * 0.8
                })
                .collect()
        }
        // Something set down with care, and a fuse's first tick.
        "plant" => {
            let a = mix(
                sweep(0.1, 180.0, 120.0, 30.0, 0.4),
                noise_burst(0.06, 50.0, 1200.0, 0x51, 0.2),
            );
            mix_at(a, sweep(0.03, 1900.0, 1900.0, 80.0, 0.12), 0.12)
        }
        // A radio keyed: squelch, then a short beep.
        "radio" => {
            let sq = noise_burst(0.09, 18.0, 4200.0, 0x61, 0.22);
            mix_at(sq, sweep(0.07, 1050.0, 1050.0, 8.0, 0.18), 0.08)
        }
        // A girder hefted: a clank of inharmonic partials.
        "carry" => mix(
            mix(
                sweep(0.35, 380.0, 375.0, 9.0, 0.25),
                sweep(0.3, 913.0, 905.0, 12.0, 0.16),
            ),
            mix(
                sweep(0.25, 1460.0, 1450.0, 16.0, 0.1),
                noise_burst(0.03, 120.0, 5000.0, 0x71, 0.3),
            ),
        ),
        // A tool readied: a quick zip and a click.
        "point" => {
            let zip = sweep(0.08, 700.0, 2600.0, 10.0, 0.16);
            mix_at(zip, metal_click(0x81, 2600.0, 0.25), 0.07)
        }
        // Taking a deep breath in: filtered noise swelling up.
        "brace" => {
            let len = samples(0.35);
            let mut n = Noise(0x91);
            let mut lp = 0.0f32;
            (0..len)
                .map(|i| {
                    let t = i as f32 / len as f32;
                    let a = (-TAU * (500.0 + 1200.0 * t) / RATE as f32).exp();
                    lp = lp * a + n.next() * (1.0 - a);
                    lp * t * (1.0 - t).sqrt() * 1.4
                })
                .collect()
        }
        _ => equip("gun"),
    }
}

/// The `equip/<kind>` cues, one per family [`equip`] knows.
pub const EQUIP_CUES: [&str; 9] = [
    "equip/gun",
    "equip/shoulder",
    "equip/throw",
    "equip/swing",
    "equip/plant",
    "equip/radio",
    "equip/carry",
    "equip/point",
    "equip/brace",
];

/// A footstep on `surface` (#586): `soft` (soil, grass, sand), `hard` (rock, concrete),
/// `snow` (a crunch), `metal` (a girder's ring) or `ice` (a glassy tap); `take` varies it so
/// a walk never machine-guns.
pub fn step(surface: &str, take: u32) -> Vec<f32> {
    let seed = 0x5e00 + take * 7919;
    let pitch = 1.0 + (take % 3) as f32 * 0.07 - 0.07;
    match surface {
        "hard" => mix(
            noise_burst(0.05, 90.0, 3800.0 * pitch, seed, 0.3),
            sweep(0.04, 900.0 * pitch, 700.0 * pitch, 80.0, 0.08),
        ),
        "snow" => {
            // Many tiny grains packed over ~70 ms.
            let len = samples(0.09);
            let mut n = Noise(seed | 1);
            let mut lp = 0.0f32;
            let a = (-TAU * 2600.0 * pitch / RATE as f32).exp();
            (0..len)
                .map(|i| {
                    let t = i as f32 / len as f32;
                    lp = lp * a + n.next() * (1.0 - a);
                    let grain = if n.next() > 0.6 { 1.0 } else { 0.25 };
                    lp * grain * (t * 12.0).min(1.0) * (1.0 - t).powi(2) * 0.6
                })
                .collect()
        }
        "metal" => mix(
            noise_burst(0.03, 140.0, 6000.0, seed, 0.2),
            mix(
                sweep(0.18, 1240.0 * pitch, 1230.0 * pitch, 22.0, 0.07),
                sweep(0.14, 2010.0 * pitch, 2000.0 * pitch, 30.0, 0.04),
            ),
        ),
        "ice" => mix(
            noise_burst(0.03, 160.0, 7000.0, seed, 0.18),
            sweep(0.08, 2600.0 * pitch, 2500.0 * pitch, 45.0, 0.07),
        ),
        // Soil, grass and sand: a soft padded thud with a little grit.
        _ => mix(
            sweep(0.06, 140.0 * pitch, 90.0 * pitch, 45.0, 0.22),
            noise_burst(0.05, 70.0, 1400.0 * pitch, seed, 0.16),
        ),
    }
}

/// Footstep surfaces, as `foley/step/<surface>` cues with [`STEP_TAKES`] takes each.
pub const STEP_CUES: [&str; 5] = [
    "foley/step/soft",
    "foley/step/hard",
    "foley/step/snow",
    "foley/step/metal",
    "foley/step/ice",
];
/// Takes per footstep surface.
pub const STEP_TAKES: u32 = 4;

/// Landing from a jump or a fall (#586): a body-weight thump with a scuff.
pub fn land(take: u32) -> Vec<f32> {
    let seed = 0x1a4d + take * 104_729;
    mix(
        sweep(0.16, 120.0, 60.0, 20.0, 0.5),
        noise_burst(0.1, 35.0, 1600.0, seed, 0.28),
    )
}

/// Takes of each falling-rock cue.
pub const ROCK_TAKES: u32 = 3;

/// Falling terrain hits the ground (#520): a deep stony thud, then gravel settling. A
/// `shatter` cracks first and rattles longer, a rubble cascade.
pub fn rock(take: u32, shatter: bool) -> Vec<f32> {
    let seed = 0x5e11u32.wrapping_add(take.wrapping_mul(2_654_435_761));
    let mut n = Noise(seed | 1);
    let thud = mix(
        sweep(0.35, 95.0, 38.0, 9.0, 0.6),
        noise_burst(0.22, 18.0, 700.0, seed, 0.4),
    );
    let mut out = if shatter {
        // A sharp crack over the thud.
        mix(thud, noise_burst(0.06, 70.0, 5200.0, seed ^ 0x77, 0.55))
    } else {
        thud
    };
    // Gravel: short grains, thinning out.
    let grains = if shatter { 34 } else { 14 };
    let span = if shatter { 0.9 } else { 0.45 };
    for i in 0..grains as u32 {
        let k = i as f32 / grains as f32;
        let at = 0.04 + span * k * k.sqrt() + n.next().abs() * 0.03;
        let cut = 1800.0 + n.next().abs() * 3500.0;
        let gain = 0.16 * (1.0 - k) + 0.03;
        let g = noise_burst(
            0.025,
            160.0,
            cut,
            seed.wrapping_add(i.wrapping_mul(7919)),
            gain,
        );
        out = mix_at(out, g, at);
    }
    out
}

/// Pushing off for a jump (#586): a short scuff and a lift of air.
pub fn hop(take: u32) -> Vec<f32> {
    let seed = 0x40b0 + take * 15_485_863;
    let scuff = noise_burst(0.05, 60.0, 2000.0, seed, 0.2);
    mix_at(scuff, sweep(0.1, 300.0, 520.0, 18.0, 0.07), 0.01)
}

/// The weapon pane slides open (#588).
pub fn pane_open() -> Vec<f32> {
    swish(true)
}

/// The weapon pane slides shut (#588).
pub fn pane_close() -> Vec<f32> {
    swish(false)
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

/// A dull body blow (punch, bat, nudge).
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

/// A soft wind bed, seamlessly loopable.
pub fn wind_loop(seconds: f32, seed: u32) -> Vec<f32> {
    let len = samples(seconds + LOOP_FADE_S);
    let noise = lp_noise(len, 400.0, seed);
    let bed = (0..len)
        .map(|i| {
            let t = i as f32 / len as f32;
            noise[i] * (0.6 + 0.4 * (TAU * t).sin().abs())
        })
        .collect();
    looped(normalize(bed, 0.3))
}

/// How much longer than its loop a bed is rendered: the tail is crossfaded into the head.
const LOOP_FADE_S: f32 = 0.5;

/// Length of every ambience bed's loop, s. Long enough that its noise doesn't pattern; the
/// bed holds no recognisable event, those are [`spots`] (#562).
pub const BED_S: f32 = 12.0;

/// Make a bed rendered `LOOP_FADE_S` longer than its loop loop seamlessly: its tail is
/// crossfaded (equal power) into its head, so the last sample runs straight into the first.
fn looped(mut raw: Vec<f32>) -> Vec<f32> {
    let fade = samples(LOOP_FADE_S).min(raw.len() / 2);
    let n = raw.len() - fade;
    for i in 0..fade {
        let t = i as f32 / fade as f32 * std::f32::consts::FRAC_PI_2;
        raw[i] = raw[i] * t.sin() + raw[n + i] * t.cos();
    }
    raw.truncate(n);
    raw
}

/// Scale so the loudest sample is `peak`.
fn normalize(mut v: Vec<f32>, peak: f32) -> Vec<f32> {
    let m = v.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if m > 0.0 {
        v.iter_mut().for_each(|s| *s *= peak / m);
    }
    v
}

/// `len` samples of one-pole low-passed noise (unscaled).
fn lp_noise(len: usize, cutoff: f32, seed: u32) -> Vec<f32> {
    let mut n = Noise(seed | 1);
    let a = (-TAU * cutoff / RATE as f32).exp();
    let mut lp = 0.0f32;
    (0..len)
        .map(|_| {
            lp = a * lp + (1.0 - a) * n.next();
            lp
        })
        .collect()
}

/// Add `s` into `out` starting at `at` seconds (clipped at the end).
fn add_at(out: &mut [f32], at: f32, s: &[f32]) {
    let start = samples(at);
    for (o, v) in out.iter_mut().skip(start).zip(s) {
        *o += v;
    }
}

/// Mix `b` into `a` at relative level `gain` (both full length).
fn layer(mut a: Vec<f32>, b: &[f32], gain: f32) -> Vec<f32> {
    for (x, y) in a.iter_mut().zip(b) {
        *x += y * gain;
    }
    a
}

/// The ambience beds the synth makes. Theme `ambience` cues name one as `ambience/<bed>`
/// (§6.4); [`ambience`] renders it.
pub const AMBIENCE_BEDS: &[&str] = &[
    "wind", "blizzard", "meadow", "jungle", "rumble", "hum", "deep", "city",
];

/// A seamlessly looping ambience bed ([`BED_S`] long), or `None` for a name not in
/// [`AMBIENCE_BEDS`]. Each is peak-normalized so beds sit at similar loudness.
pub fn ambience(bed: &str) -> Option<Vec<f32>> {
    let len = samples(BED_S + LOOP_FADE_S);
    let secs = BED_S + LOOP_FADE_S;
    // Events start after the head's crossfade window and before the loop's end, so the
    // crossfade neither dims nor doubles one.
    let mut times = Noise(0x5eed ^ bed.len() as u32);
    let mut when = |n: usize| -> Vec<f32> {
        let span = BED_S - LOOP_FADE_S - 0.6;
        let mut v: Vec<f32> = (0..n)
            .map(|k| LOOP_FADE_S + (k as f32 + 0.5 * (times.next() + 1.0)) * span / n as f32)
            .collect();
        v.sort_by(f32::total_cmp);
        v
    };
    let swell = |period: f32, depth: f32| -> Vec<f32> {
        (0..len)
            .map(|i| {
                let t = i as f32 / RATE as f32 / secs;
                1.0 - depth + depth * (TAU * t * period).sin().abs()
            })
            .collect()
    };
    let shaped = |v: Vec<f32>, env: &[f32]| -> Vec<f32> {
        v.into_iter().zip(env).map(|(s, e)| s * e).collect()
    };
    let bed = match bed {
        "wind" => return Some(wind_loop(BED_S, 99)),
        // Arctic: a hard, bright gale with fast gusts over a low roar.
        "blizzard" => {
            let gusts = swell(3.0, 0.7);
            let hiss = shaped(normalize(lp_noise(len, 1800.0, 41), 1.0), &gusts);
            normalize(
                layer(hiss, &normalize(lp_noise(len, 250.0, 42), 1.0), 0.6),
                0.4,
            )
        }
        // Grassland: a light breeze with leaves stirring in its gusts. The birds are spots
        // (#562), so no birdsong repeats with the loop.
        "meadow" => {
            let breeze = shaped(normalize(lp_noise(len, 300.0, 43), 1.0), &swell(3.0, 0.45));
            let leaves = shaped(normalize(lp_noise(len, 2600.0, 44), 1.0), &swell(5.0, 0.8));
            normalize(layer(breeze, &leaves, 0.12), 0.3)
        }
        // Jungle: dense insects pulsing over a humid hush (the calls are spots, #562).
        "jungle" => {
            let mut out = normalize(lp_noise(len, 500.0, 45), 0.12);
            let mut phase = 0.0f32;
            for (i, o) in out.iter_mut().enumerate() {
                let t = i as f32 / RATE as f32;
                phase += TAU * 4300.0 / RATE as f32;
                let pulse = (TAU * 28.0 * t).sin().max(0.0).powi(4);
                let swell = 0.5 + 0.5 * (TAU * t / secs).sin().abs();
                *o += phase.sin() * pulse * swell * 0.05;
            }
            normalize(out, 0.3)
        }
        // Volcanic: a deep ground rumble with slow heaves (the thumps are spots, #562).
        "rumble" => {
            let heave = swell(2.0, 0.5);
            let out = shaped(normalize(lp_noise(len, 90.0, 46), 1.0), &heave);
            normalize(out, 0.45)
        }
        // Alien: a beating drone with a faint rising shimmer.
        "hum" => {
            let mut out: Vec<f32> = (0..len)
                .map(|i| {
                    let t = i as f32 / RATE as f32;
                    let w = |f: f32| (TAU * f * t).sin();
                    w(110.0) + w(110.5) * 0.8 + w(165.0) * 0.4 + w(331.0) * 0.1
                })
                .collect();
            for at in when(2) {
                add_at(&mut out, at, &sweep(1.4, 700.0, 1600.0, 1.5, 0.25));
            }
            normalize(out, 0.25)
        }
        // Underwater: a muffled swell with bubbles rising.
        "deep" => {
            let mut out = shaped(normalize(lp_noise(len, 180.0, 47), 1.0), &swell(1.0, 0.4));
            let mut r = Noise(48);
            for at in when(14) {
                let f = 600.0 + 250.0 * r.next();
                add_at(&mut out, at, &sweep(0.06, f, f * 2.5, 35.0, 0.5));
            }
            normalize(out, 0.3)
        }
        // Urban: traffic hush over a low drone (the horns are spots, #562).
        "city" => {
            let hush = normalize(lp_noise(len, 700.0, 49), 1.0);
            let out = layer(hush, &normalize(lp_noise(len, 110.0, 50), 1.0), 0.8);
            normalize(out, 0.3)
        }
        _ => return None,
    };
    Some(looped(bed))
}

/// A bed's spot sounds (#562): one-shots the engine plays over the bed at random times, with
/// a random take, pan, level and a slight pitch change, so the soundscape never repeats.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spots {
    /// The cue in the bank (one of [`SPOT_CUES`]).
    pub cue: &'static str,
    /// Seconds between one spot and the next, drawn evenly from this range.
    pub gap_s: (f32, f32),
    /// Level range, dB.
    pub gain_db: (f32, f32),
    /// Chance that another one answers from elsewhere 0.6–2.5 s later.
    pub answer: f32,
}

/// Every spot cue [`spot_takes`] makes.
pub const SPOT_CUES: &[&str] = &["spot/birds", "spot/calls", "spot/thump", "spot/horn"];

/// The spots played over `bed` (one of [`AMBIENCE_BEDS`]), if any.
pub fn spots(bed: &str) -> Option<Spots> {
    let (cue, gap_s, gain_db, answer) = match bed {
        "meadow" => ("spot/birds", (3.0, 11.0), (-18.0, -8.0), 0.35),
        "jungle" => ("spot/calls", (5.0, 14.0), (-14.0, -6.0), 0.3),
        "rumble" => ("spot/thump", (9.0, 22.0), (-10.0, -3.0), 0.0),
        "city" => ("spot/horn", (10.0, 26.0), (-18.0, -10.0), 0.25),
        _ => return None,
    };
    Some(Spots {
        cue,
        gap_s,
        gain_db,
        answer,
    })
}

/// One tone of `seconds`, its frequency following `f(u)` for `u` in 0..1, with a little
/// second harmonic (`bright`) and a soft envelope (`attack` as a fraction of the note).
fn note(seconds: f32, attack: f32, bright: f32, f: impl Fn(f32) -> f32) -> Vec<f32> {
    let n = samples(seconds).max(1);
    let mut phase = 0.0f32;
    (0..n)
        .map(|i| {
            let u = i as f32 / n as f32;
            phase += TAU * f(u) / RATE as f32;
            let env = (u / attack.max(1e-3)).min(1.0) * (1.0 - u).powf(1.4);
            (phase.sin() + bright * (2.0 * phase).sin()) * env
        })
        .collect()
}

/// Put `notes` (start s, samples) into one buffer.
fn phrase(notes: Vec<(f32, Vec<f32>)>) -> Vec<f32> {
    let end = notes
        .iter()
        .map(|(at, v)| samples(*at) + v.len())
        .max()
        .unwrap_or(0);
    let mut out = vec![0.0; end];
    for (at, v) in &notes {
        add_at(&mut out, *at, v);
    }
    out
}

/// Heard from across the field: the top dulled and a faint slap back off the land.
fn distant(v: Vec<f32>, cutoff: f32, peak: f32) -> Vec<f32> {
    let a = (-TAU * cutoff / RATE as f32).exp();
    let mut lp = 0.0f32;
    let dry: Vec<f32> = v
        .into_iter()
        .map(|x| {
            lp = a * lp + (1.0 - a) * x;
            lp
        })
        .collect();
    let mut out = dry.clone();
    out.resize(dry.len() + samples(0.3), 0.0);
    add_at(
        &mut out,
        0.11,
        &dry.iter().map(|x| x * 0.16).collect::<Vec<_>>(),
    );
    add_at(
        &mut out,
        0.23,
        &dry.iter().map(|x| x * 0.06).collect::<Vec<_>>(),
    );
    normalize(out, peak)
}

/// One bird's call (#562): `kind` 0 a two-note whistle, 1 a falling trill, 2 a caroled
/// phrase, 3 a few sharp chips; `seed` varies pitch, length and rhythm.
pub fn bird(kind: u32, seed: u32) -> Vec<f32> {
    let mut r = Noise(seed.wrapping_mul(2_654_435_761) | 1);
    let mut rv = || r.next();
    let notes = match kind % 4 {
        0 => {
            let base = 2900.0 + 350.0 * rv();
            let mut v = vec![
                (0.0, note(0.3, 0.25, 0.08, |u| base * (1.04 - 0.05 * u))),
                (
                    0.4,
                    note(0.36, 0.2, 0.08, |u| {
                        base * 0.85 * (1.0 - 0.05 * u) * (1.0 + 0.012 * (TAU * 9.0 * u).sin())
                    }),
                ),
            ];
            if rv() > 0.2 {
                let more = 1.15 + 0.3 * rv().abs();
                v.push((more, note(0.3, 0.25, 0.08, |u| base * (1.04 - 0.05 * u))));
                v.push((
                    more + 0.4,
                    note(0.36, 0.2, 0.08, |u| base * 0.85 * (1.0 - 0.05 * u)),
                ));
            }
            v
        }
        1 => {
            let count = 7 + (rv().abs() * 7.0) as usize;
            let top = 4700.0 + 400.0 * rv();
            let space = 0.055 + 0.015 * rv().abs();
            (0..count)
                .map(|i| {
                    let fi = top - i as f32 * 1300.0 / count as f32;
                    let level =
                        0.45 + 0.55 * (std::f32::consts::PI * i as f32 / count as f32).sin();
                    let v = note(0.045, 0.1, 0.2, move |u| fi + 600.0 * (1.0 - u) - 250.0 * u);
                    (i as f32 * space, v.into_iter().map(|x| x * level).collect())
                })
                .collect()
        }
        2 => {
            let count = 3 + (rv().abs() * 3.0) as usize;
            let mut at = 0.0;
            (0..count)
                .map(|_| {
                    let pitch = 2500.0 + 700.0 * rv();
                    let len = 0.12 + 0.08 * rv().abs();
                    let arc = 0.12 + 0.12 * rv();
                    let start = at;
                    at += len + 0.07 + 0.09 * rv().abs();
                    let v = note(len, 0.15, 0.12, move |u| {
                        pitch * (1.0 + arc * (std::f32::consts::PI * u).sin())
                    });
                    (start, v)
                })
                .collect()
        }
        _ => {
            let count = 2 + (rv().abs() * 3.0) as usize;
            let pitch = 4800.0 + 500.0 * rv();
            let mut at = 0.0;
            (0..count)
                .map(|_| {
                    let start = at;
                    at += 0.14 + 0.22 * rv().abs();
                    (
                        start,
                        note(0.03, 0.05, 0.3, move |u| pitch * (1.15 - 0.4 * u)),
                    )
                })
                .collect()
        }
    };
    distant(phrase(notes), 6500.0, 0.35)
}

/// The takes of a spot cue (one of [`SPOT_CUES`]); empty for any other name.
pub fn spot_takes(cue: &str) -> Vec<Vec<f32>> {
    match cue {
        // Four kinds of bird, three voices each.
        "spot/birds" => (0..12).map(|k| bird(k % 4, 100 + k)).collect(),
        // Jungle: hooting runs and a parrot's squawk.
        "spot/calls" => (0..4u32)
            .map(|k| {
                let mut r = Noise(300 + k);
                if k % 2 == 0 {
                    let p = 750.0 + 450.0 * r.next().abs();
                    let reps = 2 + (r.next().abs() * 3.0) as usize;
                    let notes = (0..reps)
                        .map(|i| {
                            let v = note(0.22, 0.2, 0.15, move |u| p * (1.5 - 0.5 * u));
                            (i as f32 * 0.3, v)
                        })
                        .collect();
                    distant(phrase(notes), 3000.0, 0.35)
                } else {
                    let p = 1500.0 + 300.0 * r.next();
                    let mut n = Noise(400 + k);
                    let squawk: Vec<f32> = note(0.28, 0.08, 0.6, move |u| p * (1.1 - 0.25 * u))
                        .into_iter()
                        .map(|x| x * (0.7 + 0.3 * n.next()))
                        .collect();
                    distant(
                        phrase(vec![(0.0, squawk.clone()), (0.36, squawk)]),
                        3500.0,
                        0.35,
                    )
                }
            })
            .collect(),
        // Volcanic: a deep thump from somewhere under the ground.
        "spot/thump" => (0..3u32)
            .map(|k| {
                let mut r = Noise(500 + k);
                let f = 52.0 + 8.0 * r.next();
                let mut v = sweep(0.8, f, f * 0.55, 4.5, 0.6);
                add_at(
                    &mut v,
                    0.0,
                    &normalize(lp_noise(samples(0.5), 140.0, 510 + k), 0.25),
                );
                normalize(v, 0.45)
            })
            .collect(),
        // Urban: a car horn a few streets away, now and then a double honk.
        "spot/horn" => (0..3u32)
            .map(|k| {
                let mut r = Noise(600 + k);
                let p = 400.0 + 120.0 * r.next();
                let len = 0.25 + 0.3 * r.next().abs();
                let honk = mix(
                    note(len, 0.05, 0.4, move |_| p),
                    note(len, 0.05, 0.4, move |_| p * 1.26),
                );
                let notes = if k == 1 {
                    vec![(0.0, honk.clone()), (len + 0.12, honk)]
                } else {
                    vec![(0.0, honk)]
                };
                distant(phrase(notes), 1800.0, 0.3)
            })
            .collect(),
        _ => Vec::new(),
    }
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
    fn equip_sounds_are_short_audible_and_never_clip() {
        // #586.
        for cue in EQUIP_CUES {
            let s = equip(&cue["equip/".len()..]);
            let peak = s.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            let secs = s.len() as f32 / RATE as f32;
            assert!((0.05..0.95).contains(&peak), "{cue}: peak {peak}");
            assert!(secs < 0.5, "{cue}: {secs} s");
        }
        for cue in STEP_CUES {
            for t in 0..STEP_TAKES {
                let s = step(&cue["foley/step/".len()..], t);
                let peak = s.iter().fold(0.0f32, |m, x| m.max(x.abs()));
                assert!((0.03..0.9).contains(&peak), "{cue} take {t}: {peak}");
            }
        }
        for s in [land(0), hop(0)] {
            let peak = s.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!((0.03..0.95).contains(&peak), "feet: {peak}");
        }
        for s in [pane_open(), pane_close()] {
            let peak = s.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!((0.03..0.95).contains(&peak), "pane: {peak}");
        }
    }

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

    #[test]
    fn spots_are_varied_and_every_bed_naming_one_has_takes() {
        for bed in AMBIENCE_BEDS {
            if let Some(sp) = spots(bed) {
                assert!(SPOT_CUES.contains(&sp.cue), "{bed}: {}", sp.cue);
                assert!(
                    sp.gap_s.0 >= 2.0 && sp.gap_s.1 > sp.gap_s.0,
                    "{bed}: sparse"
                );
            }
        }
        for cue in SPOT_CUES {
            let takes = spot_takes(cue);
            assert!(takes.len() >= 3, "{cue}: {} takes", takes.len());
            for t in &takes {
                let peak = t.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                assert!(peak > 0.1 && peak <= 0.5, "{cue}: peak {peak}");
                assert!(t.len() < samples(4.0), "{cue}: a spot is short");
            }
            // No two takes are the same sound.
            for (i, a) in takes.iter().enumerate() {
                for b in &takes[i + 1..] {
                    assert!(a != b, "{cue}: duplicate takes");
                }
            }
        }
        assert!(spot_takes("spot/lounge").is_empty());
        // The four birds sound different: their lengths and pitches spread out.
        let lens: Vec<usize> = (0..4).map(|k| bird(k, 1).len()).collect();
        assert!(lens.iter().max() > lens.iter().min(), "{lens:?}");
    }

    #[test]
    fn beds_hold_no_repeating_events() {
        // #562: the meadow bed is a breeze, not a loop of chirps. Chirps are bursts of high
        // frequencies; the breeze's high band (its sample-to-sample change) stays even, the
        // loudest 50 ms under 1.8 times the average (the old chirping bed scored 2.35).
        let s = ambience("meadow").expect("meadow");
        let win = samples(0.05);
        let d: Vec<f32> = s.windows(2).map(|w| w[1] - w[0]).collect();
        let rms: Vec<f32> = d
            .chunks(win)
            .map(|c| (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).sqrt())
            .collect();
        let mean = rms.iter().sum::<f32>() / rms.len() as f32;
        let top = rms.iter().fold(0.0f32, |m, v| m.max(*v));
        assert!(
            top < mean * 1.8,
            "a burst stands out of the bed: {top} vs {mean}"
        );
    }

    #[test]
    fn every_ambience_bed_loops_seamlessly_at_a_similar_level() {
        let loop_len = samples(BED_S);
        for bed in AMBIENCE_BEDS {
            let s = ambience(bed).unwrap_or_else(|| panic!("{bed} has no bed"));
            assert_eq!(s.len(), loop_len, "{bed}");
            let peak = s.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!((0.2..=0.5).contains(&peak), "{bed}: peak {peak}");
            let rms = (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
            assert!(rms > 0.01, "{bed}: nearly silent ({rms})");
            // The wrap is no bigger a jump than the bed's ordinary sample-to-sample steps.
            let max_step = s
                .windows(2)
                .map(|w| (w[1] - w[0]).abs())
                .fold(0.0, f32::max);
            let wrap = (s[0] - s[s.len() - 1]).abs();
            assert!(
                wrap <= max_step * 1.01,
                "{bed}: wrap {wrap} > step {max_step}"
            );
        }
        assert!(
            ambience("ambience/wind").is_none(),
            "takes the bed, not the cue"
        );
        assert!(ambience("lounge").is_none());
    }
}
