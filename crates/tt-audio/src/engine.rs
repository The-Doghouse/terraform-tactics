//! The kira mixer: four buses, a synthesized sound bank, and playback of [`plan`] requests.
//!
//! Without an audio device (CI, headless runs, a machine with no output) [`AudioEngine::new`]
//! still succeeds and the engine is silent: [`AudioEngine::is_live`] reports which.

use crate::plan::{plan, Bus, Context, Listener, PlayRequest, Throttle};
use crate::speech::SpeechBank;
use crate::{music, sfx, synth};
use kira::effect::compressor::CompressorBuilder;
use kira::effect::filter::{FilterBuilder, FilterMode};
use kira::sound::static_sound::{StaticSoundData, StaticSoundSettings};
use kira::track::{MainTrackBuilder, TrackBuilder, TrackHandle};
use kira::{AudioManager, AudioManagerSettings, Decibels, DefaultBackend, Frame, Panning, Tween};
use std::collections::BTreeMap;
use std::sync::Arc;
use tt_proto::{SimEvent, SpeechCue};

/// Linear volumes `0..=1` per bus (from `settings.ron`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Volumes {
    /// Everything.
    pub master: f32,
    /// Weapons, explosions, pickups.
    pub sfx: f32,
    /// Speech.
    pub voice: f32,
    /// Music.
    pub music: f32,
    /// Ambient beds.
    pub ambience: f32,
}

impl Default for Volumes {
    fn default() -> Self {
        Volumes {
            master: 0.8,
            sfx: 1.0,
            voice: 0.8,
            music: 0.6,
            ambience: 0.5,
        }
    }
}

/// Linear 0..=1 → dB (−60 = silent).
pub fn to_db(v: f32) -> f32 {
    if v <= 0.001 {
        -60.0
    } else {
        (20.0 * v.log10()).max(-60.0)
    }
}

fn data(samples: Vec<f32>) -> StaticSoundData {
    let frames: Arc<[Frame]> = samples.into_iter().map(Frame::from_mono).collect();
    StaticSoundData {
        sample_rate: synth::RATE,
        frames,
        settings: StaticSoundSettings::default(),
        slice: None,
    }
}

/// The chip voicing's sound effects (#441): held at a quarter of the rate and quantized to
/// 6 bits, like an old console's sampler.
fn crush(samples: Vec<f32>) -> Vec<f32> {
    let mut held = 0.0;
    samples
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            if i % 4 == 0 {
                held = (v * 31.0).round() / 31.0;
            }
            held
        })
        .collect()
}

/// Placeholder bank in `voicing`: cue → variations. The stings follow the voicing, and the
/// chip crushes every effect.
/// Every bank's lines for every cue, spoken (#517): each in its team's voice and its cue's
/// mood (a cue the bank leaves out says its fallback's lines in its own mood), as the 8-bit
/// style's blips when `chip`. `voices -- DIR` writes them for review.
pub fn voices(speech: &[SpeechBank], chip: bool) -> BTreeMap<(usize, SpeechCue, usize), Vec<f32>> {
    let mut out = BTreeMap::new();
    for (bi, b) in speech.iter().enumerate() {
        let v = b.voice();
        for cue in crate::speech::CUES {
            for (li, line) in b.lines_for(cue).iter().enumerate() {
                let seed = (bi as u32) << 16 ^ (li as u32) << 8 ^ cue as u32;
                let s = crate::voice::speak(line, &v, crate::voice::mood_of(cue), chip, seed);
                out.insert((bi, cue, li), s);
            }
        }
    }
    out
}

fn bank(voicing: music::Voicing) -> BTreeMap<&'static str, Vec<StaticSoundData>> {
    takes(voicing)
        .into_iter()
        .map(|(cue, v)| (cue, v.into_iter().map(data).collect()))
        .collect()
}

/// Every cue's takes as mono samples at [`synth::RATE`], as the bank plays them in
/// `voicing` (`sound_check -- wav DIR` writes them out for review, #514).
pub fn takes(voicing: music::Voicing) -> BTreeMap<&'static str, Vec<Vec<f32>>> {
    let mut b: BTreeMap<&'static str, Vec<Vec<f32>>> = BTreeMap::new();
    let chip = voicing == music::Voicing::Chip;
    let synth_kit = voicing == music::Voicing::Synth;
    let mut add = |cue, v: Vec<Vec<f32>>| {
        b.insert(cue, v);
    };
    // Explosions in layers (#514): four sizes, four takes each, and element layers on top.
    // The chip and the synth have their own (#651).
    for (i, cue) in [
        "explode/small",
        "explode/medium",
        "explode/large",
        "explode/huge",
    ]
    .into_iter()
    .enumerate()
    {
        let size = i as u8;
        add(
            cue,
            (0..4)
                .map(|k| {
                    let seed = 11 + k + 7 * i as u32;
                    if chip {
                        sfx::chip_explosion(size, seed)
                    } else if synth_kit {
                        sfx::synth_explosion(size, seed)
                    } else {
                        sfx::explosion(size, seed)
                    }
                })
                .collect(),
        );
    }
    // Impacts by surface (#651): bullets stopping on it, rounds bouncing off it.
    for surface in crate::plan::Surface::ALL {
        add(
            surface.cue(),
            (0..4).map(|k| sfx::impact(surface, 300 + k)).collect(),
        );
    }
    for (layer, cue) in sfx::BLAST_LAYERS.iter().zip(BLAST_CUES) {
        add(
            cue,
            (0..2)
                .map(|k| sfx::blast_layer(layer, 50 + k).unwrap_or_default())
                .collect(),
        );
    }
    // Loops that follow live things (#514).
    for kind in sfx::LOOPS {
        let cue = LOOP_CUES[sfx::LOOPS.iter().position(|k| *k == kind).unwrap_or(0)];
        add(cue, vec![sfx::loop_sound(kind, 140).unwrap_or_default()]);
    }
    // Spot sounds over the ambience beds (#562): birds, calls, thumps, horns.
    for cue in synth::SPOT_CUES {
        add(cue, synth::spot_takes(cue));
    }
    // Weapons, a sound per family (#514).
    let takes = |f: fn(u32) -> Vec<f32>, n: u32, seed: u32| (0..n).map(|k| f(seed + k)).collect();
    // Guns in the chip's and the synth's own sound (#651), by weight.
    let gun = |orchestral: fn(u32) -> Vec<f32>, weight: u8, n: u32, seed: u32| -> Vec<Vec<f32>> {
        (0..n)
            .map(|k| {
                if chip {
                    sfx::chip_gun(weight, seed + k)
                } else if synth_kit {
                    sfx::synth_gun(weight, seed + k)
                } else {
                    orchestral(seed + k)
                }
            })
            .collect()
    };
    add("fire/generic", gun(sfx::handgun, 0, 3, 3));
    add("fire/handgun", gun(sfx::handgun, 0, 4, 60));
    add("fire/shotgun", gun(sfx::shotgun, 2, 3, 63));
    add("fire/smg", gun(sfx::burst_round, 0, 5, 65));
    add("fire/minigun", gun(sfx::burst_round, 1, 5, 69));
    add("fire/railgun", gun(sfx::railgun, 2, 3, 73));
    add("fire/bow", takes(sfx::bow, 2, 75));
    add("fire/mortar", takes(sfx::mortar, 2, 77));
    add("fire/rocket", takes(sfx::rocket, 3, 79));
    add("fire/throw", takes(sfx::throw, 3, 82));
    add("fire/flame", takes(sfx::flamethrower, 2, 85));
    add("fire/zap", takes(sfx::zap, 2, 87));
    add("fire/rope", takes(sfx::rope, 2, 89));
    add("fire/jet", takes(sfx::jet, 2, 91));
    add("fire/fuse", vec![synth::hiss(0.9, 32)]);
    add("fire/super", vec![synth::power_up()]);
    add("air/plane", takes(sfx::plane, 2, 93));
    add("melee/swing", takes(sfx::swing, 3, 95));
    add("melee/uppercut", takes(sfx::uppercut, 2, 130));
    add("melee/nudge", takes(sfx::nudge, 2, 132));
    add("melee/flame_fist", takes(sfx::flame_fist, 2, 134));
    add("melee/self_destruct", takes(sfx::wind_up, 1, 98));
    add("place/girder", takes(sfx::girder, 2, 99));
    add("place/drill", takes(sfx::drill, 2, 101));
    add("place/mine", takes(sfx::place_mine, 2, 103));
    add("place/mole", takes(sfx::place_mole, 2, 105));
    add("place/heal", takes(sfx::heal, 1, 107));
    add("place/chute", takes(sfx::chute, 2, 108));
    add("place/bungee", takes(sfx::rope, 2, 110));
    add("move/whoosh", vec![synth::whoosh(33), synth::whoosh(34)]);
    // Impacts.
    add("hit/punch", takes(sfx::punch, 3, 112));
    add("hit/bat", takes(sfx::bat_hit, 2, 115));
    add("hit/bullet", takes(sfx::ricochet, 5, 117));
    add("hit/pellet", takes(sfx::pellets, 2, 120));
    add("hit/arrow", takes(sfx::arrow_hit, 2, 122));
    add("bounce", takes(sfx::bounce, 6, 124));
    add("splash", takes(sfx::splash, 3, 128));
    // Interface and the rest.
    add("pickup", vec![synth::chime()]);
    add("mine/beep", vec![synth::beep(1200.0)]);
    add("ui/deny", vec![synth::deny()]);
    add("ui/tick", vec![synth::tick()]);
    add("ui/turn", vec![synth::turn_chime()]);
    add("ui/select", vec![synth::select()]);
    add("ui/hover", vec![synth::hover()]);
    add("ui/click", vec![synth::click()]);
    add("ui/open", vec![synth::pane_open()]);
    // Responsive (#586): the aim's 5° ticks, a setting's detent, a charge let go, a crate.
    add("ui/aim", vec![synth::aim_tick()]);
    add("ui/tally", vec![synth::tally_tick()]);
    add("ui/setting", vec![synth::detent()]);
    add("fire/release", vec![synth::release()]);
    add("pickup/crate", vec![synth::crate_get()]);
    // Moles' feet (#586): steps by surface, landings and jumps, a few takes each.
    for cue in synth::STEP_CUES {
        let surface = &cue["foley/step/".len()..];
        add(
            cue,
            (0..synth::STEP_TAKES)
                .map(|t| synth::step(surface, t))
                .collect(),
        );
    }
    add("foley/land", (0..3).map(synth::land).collect());
    // Falling terrain (#520).
    add(
        "debris/thud",
        (0..synth::ROCK_TAKES)
            .map(|t| synth::rock(t, false))
            .collect(),
    );
    add(
        "debris/shatter",
        (0..synth::ROCK_TAKES)
            .map(|t| synth::rock(t, true))
            .collect(),
    );
    add("foley/jump", (0..3).map(synth::hop).collect());
    // Picking a weapon up sounds like it (#586).
    for cue in synth::EQUIP_CUES {
        add(cue, vec![synth::equip(&cue["equip/".len()..])]);
    }
    add("ui/close", vec![synth::pane_close()]);
    add(
        "ui/intro",
        music::sting("intro", voicing).into_iter().collect(),
    );
    add(
        "ui/fanfare",
        music::sting("fanfare", voicing).into_iter().collect(),
    );
    add(
        "ui/defeat",
        music::sting("defeat", voicing).into_iter().collect(),
    );
    add("ui/crate", vec![synth::crate_drop()]);
    // The round running out and sudden death (#647).
    add(
        "ui/warning",
        music::sting("warning", voicing).into_iter().collect(),
    );
    add(
        "ui/sudden",
        music::sting("sudden", voicing).into_iter().collect(),
    );
    add("fire/charge", vec![synth::charge()]);
    add("mine/fizzle", vec![synth::fizzle(10)]);
    add("teleport", vec![synth::zap()]);
    // Mastered (#651): one-shots finished (no DC, no click in or out), every cue brought to
    // its level in the mix sheet, then the chip's crush.
    for (cue, v) in b.iter_mut() {
        let looped = cue.starts_with("loop/");
        for take in v.iter_mut() {
            let mut t = std::mem::take(take);
            if !looped {
                finish_one_shot(&mut t);
            }
            if let Some(target) = level_of(cue) {
                set_level(&mut t, target);
            }
            *take = if chip { crush(t) } else { t };
        }
    }
    b
}

/// The mix sheet (#651): each cue's level, as the loudness of its loudest 400 ms
/// ([`crate::master::loudest_400ms`], LUFS), before the planner's distance and the bus.
/// Explosions step up with size; guns sit by weight (a shotgun over a pistol, a burst's
/// rounds under both); impacts and foley sit under the action; the interface is soft and
/// even. Ambience spots keep their own variety (`None`).
pub fn level_of(cue: &str) -> Option<f32> {
    let exact = [
        ("explode/small", -15.0),
        ("explode/medium", -13.0),
        ("explode/large", -11.5),
        ("explode/huge", -10.0),
        ("fire/shotgun", -12.0),
        ("fire/railgun", -12.0),
        ("fire/handgun", -15.0),
        ("fire/generic", -15.0),
        ("fire/smg", -16.5),
        ("fire/minigun", -17.0),
        ("fire/bow", -17.0),
        ("fire/mortar", -13.0),
        ("fire/rocket", -13.0),
        ("fire/super", -13.0),
        ("fire/throw", -18.0),
        ("fire/flame", -15.0),
        ("fire/zap", -13.0),
        ("fire/rope", -19.0),
        ("fire/jet", -15.0),
        ("fire/fuse", -18.0),
        ("fire/charge", -20.0),
        ("fire/release", -22.0),
        ("air/plane", -14.0),
        ("melee/self_destruct", -12.0),
        ("melee/flame_fist", -15.0),
        ("melee/swing", -18.0),
        ("melee/uppercut", -16.0),
        ("melee/nudge", -19.0),
        ("place/girder", -16.0),
        ("place/drill", -15.0),
        ("place/mine", -19.0),
        ("place/mole", -17.0),
        ("place/heal", -17.0),
        ("place/chute", -20.0),
        ("place/bungee", -19.0),
        ("move/whoosh", -17.0),
        ("hit/punch", -15.0),
        ("hit/bat", -14.0),
        ("hit/bullet", -18.0),
        ("hit/pellet", -21.0),
        ("hit/arrow", -16.0),
        ("impact/metal", -18.0),
        ("impact/flesh", -18.0),
        ("impact/sand", -22.0),
        ("impact/snow", -22.0),
        ("bounce", -21.0),
        ("splash", -14.0),
        ("teleport", -16.0),
        ("mine/beep", -20.0),
        ("mine/fizzle", -20.0),
        ("debris/thud", -14.0),
        ("debris/shatter", -13.0),
        ("pickup", -18.0),
        ("pickup/crate", -18.0),
        ("foley/land", -22.0),
        ("foley/jump", -33.0),
        ("ui/turn", -20.0),
        ("ui/crate", -20.0),
        ("ui/deny", -21.0),
        ("ui/tick", -26.0),
        ("ui/select", -26.0),
        ("ui/click", -27.0),
        ("ui/open", -26.0),
        ("ui/close", -26.0),
        ("ui/setting", -28.0),
        ("ui/hover", -37.0),
        ("ui/aim", -40.0),
        ("ui/tally", -36.0),
        ("loop/whistle", -14.0),
        ("loop/fuse", -18.0),
        ("loop/walker", -20.0),
    ];
    if let Some((_, l)) = exact.iter().find(|(c, _)| *c == cue) {
        return Some(*l);
    }
    let family = [
        ("blast/", -15.0),
        ("impact/", -19.0),
        ("foley/step/", -32.0),
        ("equip/", -21.0),
        ("loop/", -16.0),
    ];
    if let Some((_, l)) = family.iter().find(|(f, _)| cue.starts_with(f)) {
        return Some(*l);
    }
    // The stings, matched to the music's loudness.
    matches!(
        cue,
        "ui/intro" | "ui/fanfare" | "ui/defeat" | "ui/warning" | "ui/sudden"
    )
    .then_some(-13.0)
}

/// The peak no effect goes over (−0.4 dBFS), before the buses.
pub const SFX_CEILING: f32 = 0.95;

/// Finish a one-shot (#651): DC blocked (a 10 Hz high-pass), a 0.6 ms fade in and a 6 ms
/// fade out (raised cosine), so it starts and ends at rest without a click.
fn finish_one_shot(v: &mut [f32]) {
    let k = (-std::f32::consts::TAU * 10.0 / synth::RATE as f32).exp();
    let (mut x1, mut y1) = (0.0f32, 0.0f32);
    for s in v.iter_mut() {
        let y = *s - x1 + k * y1;
        x1 = *s;
        y1 = y;
        *s = y;
    }
    let ramp =
        |n: usize| move |i: usize| 0.5 - 0.5 * (std::f32::consts::PI * i as f32 / n as f32).cos();
    let fin = (synth::RATE as usize * 6 / 10_000).min(v.len());
    let r = ramp(fin);
    for (i, s) in v.iter_mut().take(fin).enumerate() {
        *s *= r(i);
    }
    let fout = (synth::RATE as usize * 6 / 1000).min(v.len());
    let r = ramp(fout);
    let n = v.len();
    for (i, s) in v[n - fout..].iter_mut().enumerate() {
        *s *= r(fout - i - 1);
    }
}

/// Bring a take to `target` ([`level_of`]), limited at [`SFX_CEILING`] if that would
/// clip.
fn set_level(v: &mut Vec<f32>, target: f32) {
    // Limiting takes some level back, so set it again (a few rounds; a transient's
    // peak is what a shot's loudness is made of).
    for _ in 0..4 {
        let now = crate::master::loudest_400ms(v);
        if now <= -69.0 || (now - target).abs() < 0.2 {
            return;
        }
        let g = 10f32.powf((target - now) / 20.0);
        v.iter_mut().for_each(|s| *s *= g);
        if v.iter().any(|s| s.abs() > SFX_CEILING) {
            let mut st: Vec<music::Stereo> = v.iter().map(|&s| [s, s]).collect();
            crate::master::limit(&mut st, SFX_CEILING, 0.0015, 0.04);
            *v = st.into_iter().map(|s| s[0]).collect();
        }
    }
}

/// Every key [`bank`] fills, so cue resolution can be checked without synthesizing.
const KEYS: &[&str] = &[
    "explode/small",
    "explode/medium",
    "explode/large",
    "explode/huge",
    "blast/fire",
    "blast/ice",
    "blast/electric",
    "blast/acid",
    "blast/holy",
    "blast/nuke",
    "loop/rocket",
    "loop/whistle",
    "loop/fuse",
    "loop/jetpack",
    "loop/walker",
    "loop/flight",
    "loop/tank",
    "loop/rotor",
    "loop/hover",
    "loop/sub",
    "loop/mech",
    "loop/drill",
    "loop/pour",
    "loop/plane",
    "loop/hammer",
    "loop/torch",
    "fire/generic",
    "fire/handgun",
    "fire/shotgun",
    "fire/smg",
    "fire/minigun",
    "fire/railgun",
    "fire/bow",
    "fire/mortar",
    "fire/rocket",
    "fire/throw",
    "fire/flame",
    "fire/zap",
    "fire/rope",
    "fire/jet",
    "fire/fuse",
    "fire/super",
    "air/plane",
    "melee/swing",
    "melee/uppercut",
    "melee/nudge",
    "melee/flame_fist",
    "melee/self_destruct",
    "place/girder",
    "place/drill",
    "place/mine",
    "place/mole",
    "place/heal",
    "place/chute",
    "place/bungee",
    "move/whoosh",
    "hit/punch",
    "hit/bat",
    "hit/bullet",
    "hit/pellet",
    "hit/arrow",
    "bounce",
    "splash",
    "pickup",
    "mine/beep",
    "ui/deny",
    "ui/tick",
    "ui/turn",
    "ui/select",
    "ui/hover",
    "ui/click",
    "ui/open",
    "ui/close",
    "ui/aim",
    "ui/tally",
    "ui/setting",
    "fire/release",
    "pickup/crate",
    "foley/step/soft",
    "foley/step/hard",
    "foley/step/snow",
    "foley/step/metal",
    "foley/step/ice",
    "foley/land",
    "debris/thud",
    "debris/shatter",
    "foley/jump",
    "equip/gun",
    "equip/shoulder",
    "equip/throw",
    "equip/swing",
    "equip/plant",
    "equip/radio",
    "equip/carry",
    "equip/point",
    "equip/brace",
    "ui/intro",
    "ui/fanfare",
    "ui/defeat",
    "impact/dirt",
    "impact/rock",
    "impact/sand",
    "impact/snow",
    "impact/ice",
    "impact/metal",
    "impact/wood",
    "impact/liquid",
    "impact/flesh",
    "ui/crate",
    "ui/warning",
    "ui/sudden",
    "fire/charge",
    "mine/fizzle",
    "teleport",
    "spot/birds",
    "spot/calls",
    "spot/thump",
    "spot/horn",
];

/// The loops' cues (`loop/<kind>`, #514), in [`sfx::LOOPS`] order.
pub const LOOP_CUES: [&str; 16] = [
    "loop/rocket",
    "loop/whistle",
    "loop/fuse",
    "loop/jetpack",
    "loop/walker",
    "loop/flight",
    "loop/tank",
    "loop/rotor",
    "loop/hover",
    "loop/sub",
    "loop/mech",
    "loop/drill",
    "loop/pour",
    "loop/plane",
    "loop/hammer",
    "loop/torch",
];

/// The element layers' cues (`blast/<layer>`, #514), in [`sfx::BLAST_LAYERS`] order.
pub const BLAST_CUES: [&str; 6] = [
    "blast/fire",
    "blast/ice",
    "blast/electric",
    "blast/acid",
    "blast/holy",
    "blast/nuke",
];

/// Whether the bank has a sound of its own for `cue` (no family fallback, #514).
pub fn has_cue(cue: &str) -> bool {
    KEYS.contains(&cue)
}

/// The bank key a cue plays: itself, else its family (`explode/*` → medium, the quake →
/// large, a nudge → punch, other hits → ricochet, melee → swing, placing → throw, anything
/// else → the generic shot).
pub fn resolve_cue(cue: &str) -> &'static str {
    if let Some(k) = KEYS.iter().find(|k| **k == cue) {
        return k;
    }
    match cue {
        crate::plan::QUAKE_CUE => "explode/large",
        c if c.starts_with("explode/") => "explode/medium",
        "hit/nudge" => "hit/punch",
        c if c.starts_with("hit/") => "hit/bullet",
        c if c.starts_with("melee/") => "melee/swing",
        c if c.starts_with("place/") => "fire/throw",
        _ => "fire/generic",
    }
}

/// One loop playing for a live source (#514): its sound, or nothing in a silent engine.
struct LoopVoice {
    handle: Option<kira::sound::static_sound::StaticSoundHandle>,
    muffled: bool,
}

struct Live {
    /// Kept alive: dropping the manager stops all sound.
    _manager: AudioManager,
    buses: [TrackHandle; 4],
    /// Inside the SFX bus: a low-passed track for far-off sounds (#514).
    far: TrackHandle,
    /// Starts the music and its layers on the same sample (#650).
    clock: kira::clock::ClockHandle,
    /// A cave's reverb (#651): the SFX and voice buses send to it by how enclosed the
    /// camera is ([`AudioEngine::set_enclosure`]).
    room: kira::track::SendTrackHandle,
}

/// A rendered track and what plays over it (#650).
struct Track {
    main: StaticSoundData,
    tension: StaticSoundData,
    dread: StaticSoundData,
    victory: StaticSoundData,
    defeat: StaticSoundData,
}

impl Track {
    fn from_score(s: music::Score) -> Track {
        Track {
            main: stereo_data(s.main),
            tension: stereo_data(s.tension),
            dread: stereo_data(s.dread),
            victory: data(s.victory),
            defeat: data(s.defeat),
        }
    }
}

/// The music plays this much under its mastered level, dB, so the louder masters (#650)
/// sit where the old tracks did against the effects.
const MUSIC_TRIM_DB: f32 = -1.5;
/// Under the sudden-death layer the track drops this much, dB.
const DREAD_DUCK_DB: f32 = 6.0;
/// How long the game's layers take to come in or go, seconds.
const LAYER_FADE_S: f32 = 1.5;

/// How intense the music is (#650): `tension` 0–1 brings in the tension layer (the last
/// seconds of a turn, the round's last minute), `dread` the sudden-death layer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Intensity {
    /// The tension layer's level, 0–1.
    pub tension: f32,
    /// Sudden death: the dread layer over a ducked track.
    pub dread: bool,
}

/// The music's loops while they play: the track and its two layers.
struct Playing {
    main: kira::sound::static_sound::StaticSoundHandle,
    tension: kira::sound::static_sound::StaticSoundHandle,
    dread: kira::sound::static_sound::StaticSoundHandle,
}

/// Far-off sounds lose their highs above this, Hz (#514).
const FAR_CUTOFF_HZ: f64 = 900.0;
/// Big blasts duck the music by this much, dB, for [`DUCK_S`] (#514).
const DUCK_DB: f32 = 7.0;
/// How long the music stays ducked after a big blast, seconds.
const DUCK_S: f64 = 0.9;

/// Whether a request is big enough to duck the music: a large blast on screen.
fn ducks(r: &PlayRequest) -> bool {
    !r.muffled
        && matches!(
            r.cue.as_str(),
            "explode/large" | "explode/huge" | "blast/nuke"
        )
}

/// Plays sim events. Presentation only: never in the determinism path (§16).
pub struct AudioEngine {
    live: Option<Live>,
    bank: BTreeMap<&'static str, Vec<StaticSoundData>>,
    speech: Vec<SpeechBank>,
    /// Lines spoken so far per (bank, cue, line), in the current voicing (#517). Each takes a
    /// couple of milliseconds, so they're rendered on first use rather than at startup.
    voice: BTreeMap<(usize, SpeechCue, usize), StaticSoundData>,
    /// The take each cue played last, so it never plays twice running (#651).
    last_take: BTreeMap<&'static str, usize>,
    /// How enclosed the camera is (#651), 0–1.
    enclosure: f32,
    rng: u64,
    volumes: Volumes,
    /// Voice and rumble rate limits, on the engine's own (wall) clock.
    throttle: Throttle,
    started: web_time::Instant,
    /// The charging whine while it plays (#261).
    charge: Option<kira::sound::static_sound::StaticSoundHandle>,
    /// The music is ducked under a big blast until this time (engine clock, s).
    duck_until: Option<f64>,
    /// Loops playing now, by their source's key (#514).
    loops: BTreeMap<u64, LoopVoice>,
    /// The theme's ambience bed (one of [`synth::AMBIENCE_BEDS`]) and its loop while it plays.
    ambience: &'static str,
    ambience_loop: Option<kira::sound::static_sound::StaticSoundHandle>,
    /// Beds rendered so far (synthesized on first use).
    beds: BTreeMap<&'static str, StaticSoundData>,
    /// When the bed's next spot sound plays (#562).
    spots: SpotClock,
    /// The music track wanted (one of [`music::TRACKS`]), and its loops while they play.
    music: Option<&'static str>,
    music_loop: Option<Playing>,
    /// Tracks rendered so far, in [`AudioEngine::voicing`] (the wanted one and the menu's;
    /// a track of two or three minutes is tens of megabytes).
    tracks: BTreeMap<&'static str, Track>,
    /// How intense the music is now (#650).
    intensity: Intensity,
    /// How the music and stings are voiced (#441): follows the graphics style.
    voicing: music::Voicing,
    /// Tracks being rendered on a worker thread (native only; a track takes a few hundred
    /// milliseconds, too long for the window thread).
    #[cfg(not(target_arch = "wasm32"))]
    rendering: BTreeMap<
        &'static str,
        (
            music::Voicing,
            std::sync::mpsc::Receiver<Option<music::Score>>,
        ),
    >,
}

/// One spot sound to play now (#562).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpotPlay {
    /// Which take of the cue.
    pub take: usize,
    /// Pan, −1 (left) to 1 (right).
    pub pan: f32,
    /// Level, dB.
    pub gain_db: f32,
    /// Playback rate (a slight pitch change).
    pub rate: f32,
}

/// When the next spot sound over an ambience bed plays, and how (#562): random gaps from the
/// bed's [`synth::Spots`], a random take never twice running, a random side, level and pitch,
/// and now and then an answer from the other side. Presentation only, on its own RNG.
#[derive(Clone, Debug)]
pub struct SpotClock {
    rng: u64,
    next: Option<f64>,
    last: Option<usize>,
    answer_pan: Option<f32>,
}

impl SpotClock {
    /// A clock seeded with `seed`.
    pub fn new(seed: u64) -> SpotClock {
        SpotClock {
            rng: seed | 1,
            next: None,
            last: None,
            answer_pan: None,
        }
    }

    /// Start over (a new bed): the first spot comes a few seconds after the next call.
    pub fn reset(&mut self) {
        self.next = None;
        self.answer_pan = None;
    }

    fn unit(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 40) as f32 / (1u64 << 24) as f32
    }

    /// The spot to play at `now` (s, any steady clock), if one is due, for a cue of `takes`
    /// takes.
    pub fn due(&mut self, now: f64, sp: &synth::Spots, takes: usize) -> Option<SpotPlay> {
        let Some(at) = self.next else {
            self.next = Some(now + 1.5 + 3.0 * self.unit() as f64);
            return None;
        };
        if now < at || takes == 0 {
            return None;
        }
        let mut take = (self.unit() * takes as f32) as usize % takes;
        if takes > 1 && Some(take) == self.last {
            take = (take + 1) % takes;
        }
        self.last = Some(take);
        let pan = match self.answer_pan.take() {
            Some(p) => p,
            None => (self.unit() * 2.0 - 1.0) * 0.85,
        };
        let gain_db = sp.gain_db.0 + (sp.gain_db.1 - sp.gain_db.0) * self.unit();
        let rate = 0.94 + 0.12 * self.unit();
        let gap = if self.unit() < sp.answer {
            self.answer_pan = Some((-pan * 0.8 + 0.3 * (self.unit() - 0.5)).clamp(-0.9, 0.9));
            0.6 + 1.9 * self.unit()
        } else {
            sp.gap_s.0 + (sp.gap_s.1 - sp.gap_s.0) * self.unit()
        };
        self.next = Some(now + gap as f64);
        Some(SpotPlay {
            take,
            pan,
            gain_db,
            rate,
        })
    }
}

/// How long one music track fades into the next.
const MUSIC_FADE: std::time::Duration = std::time::Duration::from_millis(2000);

/// The track a `music/<id>` cue (§6.4, #408) plays, or `None` if there is no such track.
pub fn music_track(cue: &str) -> Option<&'static str> {
    let id = cue.strip_prefix("music/")?;
    music::TRACKS.iter().copied().find(|t| *t == id)
}

fn stereo_data(samples: Vec<music::Stereo>) -> StaticSoundData {
    let frames: Arc<[Frame]> = samples
        .into_iter()
        .map(|[left, right]| Frame { left, right })
        .collect();
    StaticSoundData {
        sample_rate: synth::RATE,
        frames,
        settings: StaticSoundSettings::default(),
        slice: None,
    }
}

/// How long one ambience bed fades into the next when the theme changes.
const AMBIENCE_FADE: std::time::Duration = std::time::Duration::from_millis(1500);

/// The bed a theme's `ambience` cue (`ambience/<bed>`, §6.4) plays, or `None` if the synth
/// has no such bed.
pub fn ambience_bed(cue: &str) -> Option<&'static str> {
    let bed = cue.strip_prefix("ambience/")?;
    synth::AMBIENCE_BEDS.iter().copied().find(|b| *b == bed)
}

/// A world sound's pitch and level for two uniform draws in `[0, 1)` (#651): ±3% (about
/// half a semitone) and ±1.5 dB.
pub fn variation(a: f32, b: f32) -> (f32, f32) {
    (1.0 + (a * 2.0 - 1.0) * 0.03, (b * 2.0 - 1.0) * 1.5)
}

/// The cave reverb's send for an enclosure (#651): silent in the open, −9 dB deep in a
/// cave, so a blast underground booms and rings.
pub fn room_send_db(enclosed: f32) -> f32 {
    if enclosed < 0.05 {
        Decibels::SILENCE.0
    } else {
        -24.0 + 15.0 * enclosed.clamp(0.0, 1.0)
    }
}

fn bus_index(b: Bus) -> usize {
    match b {
        Bus::Sfx => 0,
        Bus::Voice => 1,
        Bus::Music => 2,
        Bus::Ambience => 3,
    }
}

impl AudioEngine {
    /// Open the default output (silent if there is none) and start the ambience bed.
    pub fn new(speech: Vec<SpeechBank>, volumes: Volumes) -> AudioEngine {
        let mut e = Self::without_output(speech, volumes);
        e.start_output();
        e
    }

    /// Everything but the output: the cue bank and voices are synthesized, and nothing
    /// plays until [`AudioEngine::start_output`]. Browsers only let a page start sound after
    /// the player clicks or presses a key, so the web build opens the output then (#371).
    pub fn without_output(speech: Vec<SpeechBank>, volumes: Volumes) -> AudioEngine {
        let voice = BTreeMap::new();
        AudioEngine {
            live: None,
            bank: bank(music::Voicing::default()),
            speech,
            voice,
            rng: 0x2545_F491_4F6C_DD1D,
            last_take: BTreeMap::new(),
            enclosure: 0.0,
            volumes,
            throttle: Throttle::default(),
            started: web_time::Instant::now(),
            charge: None,
            duck_until: None,
            loops: BTreeMap::new(),
            ambience: "wind",
            ambience_loop: None,
            beds: BTreeMap::new(),
            spots: SpotClock::new(0x9E37_79B9_7F4A_7C15),
            music: None,
            music_loop: None,
            tracks: BTreeMap::new(),
            intensity: Intensity::default(),
            voicing: music::Voicing::default(),
            #[cfg(not(target_arch = "wasm32"))]
            rendering: BTreeMap::new(),
        }
    }

    /// The music track wanted (it plays once rendered and the output is open).
    pub fn music(&self) -> Option<&'static str> {
        self.music
    }

    /// Switch the music to `cue` (`music/<track>`, §6.4), fading the old track out over
    /// [`MUSIC_FADE`] and the new one in. An unknown cue fades the music out; the same track
    /// again does nothing. A track is synthesized on first use, on a worker thread where
    /// there is one, and starts when it is ready ([`AudioEngine::update`]).
    pub fn set_music(&mut self, cue: &str) {
        let track = music_track(cue);
        if track == self.music {
            return;
        }
        self.music = track;
        self.stop_music();
        // Keep the menu's track and the new one; let the rest go.
        self.tracks.retain(|t, _| Some(*t) == track || *t == "menu");
        self.play_music();
    }

    /// Fade the playing track and its layers out over [`MUSIC_FADE`].
    fn stop_music(&mut self) {
        if let Some(mut old) = self.music_loop.take() {
            let fade = Tween {
                duration: MUSIC_FADE,
                ..Tween::default()
            };
            old.main.stop(fade);
            old.tension.stop(fade);
            old.dread.stop(fade);
        }
    }

    /// Set how intense the music is (#650): the layers fade to match over
    /// [`LAYER_FADE_S`]. Call every frame; nothing changes unless it does.
    pub fn set_intensity(&mut self, i: Intensity) {
        let i = Intensity {
            tension: i.tension.clamp(0.0, 1.0),
            dread: i.dread,
        };
        if (i.tension - self.intensity.tension).abs() < 0.02 && i.dread == self.intensity.dread {
            return;
        }
        self.intensity = i;
        self.mix_layers(LAYER_FADE_S);
    }

    /// The intensity the music is set to.
    pub fn intensity(&self) -> Intensity {
        self.intensity
    }

    /// The track's and layers' levels for the intensity, dB: (main, tension, dread).
    fn layer_levels(i: Intensity) -> (f32, f32, f32) {
        let silent = -80.0;
        let tension = if i.tension > 0.001 {
            MUSIC_TRIM_DB + 20.0 * i.tension.log10()
        } else {
            silent
        };
        if i.dread {
            (MUSIC_TRIM_DB - DREAD_DUCK_DB, tension, MUSIC_TRIM_DB)
        } else {
            (MUSIC_TRIM_DB, tension, silent)
        }
    }

    /// Move the playing loops to the intensity's levels over `secs`.
    fn mix_layers(&mut self, secs: f32) {
        let (m, t, d) = Self::layer_levels(self.intensity);
        if let Some(p) = &mut self.music_loop {
            let tw = Tween {
                duration: std::time::Duration::from_secs_f32(secs),
                ..Tween::default()
            };
            p.main.set_volume(Decibels(m), tw);
            p.tension.set_volume(Decibels(t), tw);
            p.dread.set_volume(Decibels(d), tw);
        }
    }

    /// Start the wanted track if it's ready and the output is open, or start rendering it.
    fn play_music(&mut self) {
        let Some(track) = self.music else { return };
        if self.music_loop.is_some() {
            return;
        }
        // Nothing to hear without an output, so nothing is rendered (CI, headless runs).
        if self.live.is_none() {
            return;
        }
        let Some(sound) = self.tracks.get(track) else {
            #[cfg(not(target_arch = "wasm32"))]
            {
                let voicing = self.voicing;
                self.rendering.entry(track).or_insert_with(|| {
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(music::score(track, voicing));
                    });
                    (voicing, rx)
                });
            }
            // No threads in the browser: render now. The output opens on the player's first
            // click, so that's when the menu track is made.
            #[cfg(target_arch = "wasm32")]
            {
                if let Some(sc) = music::score(track, self.voicing) {
                    self.tracks.insert(track, Track::from_score(sc));
                    self.play_music();
                }
            }
            return;
        };
        let Some(l) = &mut self.live else { return };
        // The track and its layers start on the same clock tick, a little ahead, so the
        // four-bar layers stay locked to its bars (#650).
        let mut at = l.clock.time();
        at.ticks += 40;
        let (m, t, d) = Self::layer_levels(self.intensity);
        let fade = Tween {
            duration: MUSIC_FADE,
            ..Tween::default()
        };
        let bus = &mut l.buses[bus_index(Bus::Music)];
        let mut start = |data: &StaticSoundData, db: f32| {
            bus.play(
                data.loop_region(..)
                    .start_time(at)
                    .volume(Decibels(db))
                    .fade_in_tween(fade),
            )
            .ok()
        };
        let (Some(main), Some(tension), Some(dread)) = (
            start(&sound.main, m),
            start(&sound.tension, t),
            start(&sound.dread, d),
        ) else {
            return;
        };
        self.music_loop = Some(Playing {
            main,
            tension,
            dread,
        });
    }

    /// How the music and stings are voiced.
    pub fn voicing(&self) -> music::Voicing {
        self.voicing
    }

    /// Voice the music, stings and effects for the graphics style (#441,
    /// [`music::Voicing::for_style`]). A change re-synthesizes the bank and re-renders the
    /// playing track, which cross-fades in over [`MUSIC_FADE`]; the same voicing again does
    /// nothing.
    pub fn set_voicing(&mut self, voicing: music::Voicing) {
        if voicing == self.voicing {
            return;
        }
        self.voicing = voicing;
        self.bank = bank(voicing);
        self.voice.clear();
        self.tracks.clear();
        #[cfg(not(target_arch = "wasm32"))]
        self.rendering.clear();
        self.stop_music();
        self.play_music();
    }

    /// Collect tracks that finished rendering, and start the wanted one. Call once a frame
    /// ([`AudioEngine::on_events`] does).
    pub fn update(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let voicing = self.voicing;
            let done: Vec<&'static str> = self
                .rendering
                .iter()
                .filter_map(|(t, (v, rx))| rx.try_recv().ok().map(|s| (*t, *v, s)))
                .map(|(t, v, s)| {
                    // A track rendered for a voicing since replaced is dropped.
                    if let (true, Some(s)) = (v == voicing, s) {
                        self.tracks.insert(t, Track::from_score(s));
                    }
                    t
                })
                .collect();
            for t in done {
                self.rendering.remove(t);
            }
        }
        if self.music_loop.is_none() {
            self.play_music();
        }
        let now = self.started.elapsed().as_secs_f64();
        // A spot sound over the bed, when one is due (#562).
        if let (Some(sp), true) = (synth::spots(self.ambience), self.live.is_some()) {
            let takes = self.bank.get(sp.cue).map_or(0, Vec::len);
            if let Some(play) = self.spots.due(now, &sp, takes) {
                let sound = self
                    .bank
                    .get(sp.cue)
                    .and_then(|v| v.get(play.take))
                    .cloned();
                if let (Some(l), Some(sound)) = (&mut self.live, sound) {
                    let s = sound
                        .volume(Decibels(play.gain_db))
                        .panning(Panning(play.pan))
                        .playback_rate(kira::PlaybackRate(play.rate as f64));
                    let _ = l.buses[bus_index(Bus::Ambience)].play(s);
                }
            }
        }
        // The duck under a big blast lets go.
        if self.duck_until.is_some_and(|t| now >= t) {
            self.duck_until = None;
            self.music_volume(0.0, 1200);
        }
    }

    /// Play exactly these loops (#514): start new sources' loops, move the ones still there
    /// (pan, level, Doppler pitch), and fade out the ones whose source is gone. Call every
    /// frame with the frame's sources; an empty list stops them all.
    pub fn set_loops(&mut self, sources: &[crate::plan::LoopSource], listener: &Listener) {
        let want = crate::plan::loop_plan(listener, sources);
        let glide = |ms| Tween {
            duration: std::time::Duration::from_millis(ms),
            ..Tween::default()
        };
        // Gone (or now out of earshot, or switched between near and far): fade out.
        let keep: Vec<(u64, bool)> = want.iter().map(|(k, _, m)| (*k, m.muffled)).collect();
        let stale: Vec<u64> = self
            .loops
            .iter()
            .filter(|(k, v)| !keep.contains(&(**k, v.muffled)))
            .map(|(k, _)| *k)
            .collect();
        for k in stale {
            if let Some(mut v) = self.loops.remove(&k) {
                if let Some(h) = &mut v.handle {
                    h.stop(glide(90));
                }
            }
        }
        for (key, cue, m) in want {
            let voice = self.loops.entry(key).or_insert_with(|| LoopVoice {
                handle: None,
                muffled: m.muffled,
            });
            if voice.handle.is_none() {
                if let (Some(l), Some(sound)) =
                    (&mut self.live, self.bank.get(cue).and_then(|v| v.first()))
                {
                    let s = sound
                        .clone()
                        .loop_region(..)
                        .volume(Decibels(-40.0))
                        .panning(Panning(m.pan))
                        .playback_rate(kira::PlaybackRate(m.rate as f64));
                    voice.handle = if m.muffled {
                        l.far.play(s).ok()
                    } else {
                        l.buses[bus_index(Bus::Sfx)].play(s).ok()
                    };
                }
            }
            if let Some(h) = &mut voice.handle {
                h.set_volume(Decibels(m.gain_db), glide(60));
                h.set_panning(Panning(m.pan), glide(60));
                h.set_playback_rate(kira::PlaybackRate(m.rate as f64), glide(60));
            }
        }
    }

    /// The keys of the loops playing now (#514).
    pub fn loops(&self) -> Vec<u64> {
        self.loops.keys().copied().collect()
    }

    /// Set the music bus to its volume less `duck_db`, over `ms` milliseconds.
    fn music_volume(&mut self, duck_db: f32, ms: u64) {
        let v = self.volumes;
        if let Some(l) = &mut self.live {
            l.buses[bus_index(Bus::Music)].set_volume(
                Decibels(to_db(v.music * v.master) - duck_db),
                Tween {
                    duration: std::time::Duration::from_millis(ms),
                    ..Tween::default()
                },
            );
        }
    }

    /// The ambience bed playing (or that will play once the output opens).
    pub fn ambience(&self) -> &'static str {
        self.ambience
    }

    /// Switch the ambience bed to a theme's `ambience` cue (§6.4), fading the old bed out
    /// and the new one in. An unknown cue plays the wind bed; the same bed again does
    /// nothing.
    pub fn set_ambience(&mut self, cue: &str) {
        let bed = ambience_bed(cue).unwrap_or("wind");
        if bed == self.ambience && (self.ambience_loop.is_some() || self.live.is_none()) {
            return;
        }
        self.ambience = bed;
        self.spots.reset();
        if let Some(mut old) = self.ambience_loop.take() {
            old.stop(Tween {
                duration: AMBIENCE_FADE,
                ..Tween::default()
            });
        }
        self.play_ambience(Some(AMBIENCE_FADE));
    }

    /// Start the current bed looping on the ambience bus (with an optional fade-in).
    fn play_ambience(&mut self, fade: Option<std::time::Duration>) {
        let Some(l) = &mut self.live else { return };
        let bed = self.ambience;
        let sound = self
            .beds
            .entry(bed)
            .or_insert_with(|| data(synth::ambience(bed).unwrap_or_default()));
        let mut s = sound.loop_region(..);
        if let Some(d) = fade {
            s = s.fade_in_tween(Tween {
                duration: d,
                ..Tween::default()
            });
        }
        self.ambience_loop = l.buses[bus_index(Bus::Ambience)].play(s).ok();
    }

    /// Open the default output and start the ambience bed, if it isn't open yet. Returns
    /// whether sound is playing (`false`: no output device, so the engine stays silent).
    pub fn start_output(&mut self) -> bool {
        if self.live.is_some() {
            return true;
        }
        // A limiter on the master, so a pile-up of blasts can't clip (#514).
        let settings = AudioManagerSettings {
            main_track_builder: MainTrackBuilder::new().with_effect(
                CompressorBuilder::new()
                    .threshold(-4.0)
                    .ratio(12.0)
                    .attack_duration(std::time::Duration::from_millis(2))
                    .release_duration(std::time::Duration::from_millis(120)),
            ),
            ..AudioManagerSettings::default()
        };
        self.live = AudioManager::<DefaultBackend>::new(settings)
            .ok()
            .and_then(|mut manager| {
                // A cave's reverb (#651), fed by the SFX and voice buses.
                let room = manager
                    .add_send_track(
                        kira::track::SendTrackBuilder::new().with_effect(
                            kira::effect::reverb::ReverbBuilder::new()
                                .feedback(0.86)
                                .damping(0.55)
                                .stereo_width(1.0)
                                .mix(kira::Mix::WET),
                        ),
                    )
                    .ok()?;
                let room_id = room.id();
                // The SFX bus (#651): rumble under 30 Hz cut (it only eats headroom), then a
                // gentle bus compressor gluing pile-ups together.
                let sfx = manager
                    .add_sub_track(
                        TrackBuilder::new()
                            .with_send(room_id, Decibels::SILENCE)
                            .with_effect(
                                FilterBuilder::new().mode(FilterMode::HighPass).cutoff(30.0),
                            )
                            .with_effect(
                                CompressorBuilder::new()
                                    .threshold(-14.0)
                                    .ratio(2.5)
                                    .attack_duration(std::time::Duration::from_millis(8))
                                    .release_duration(std::time::Duration::from_millis(180))
                                    .makeup_gain(Decibels(1.5)),
                            ),
                    )
                    .ok()?;
                let voice = manager
                    .add_sub_track(TrackBuilder::new().with_send(room_id, Decibels::SILENCE))
                    .ok()?;
                let mut mk = || manager.add_sub_track(TrackBuilder::new()).ok();
                let mut buses = [sfx, voice, mk()?, mk()?];
                let far = buses[bus_index(Bus::Sfx)]
                    .add_sub_track(
                        TrackBuilder::new().with_effect(
                            FilterBuilder::new()
                                .mode(FilterMode::LowPass)
                                .cutoff(FAR_CUTOFF_HZ),
                        ),
                    )
                    .ok()?;
                let mut clock = manager
                    .add_clock(kira::clock::ClockSpeed::TicksPerSecond(1000.0))
                    .ok()?;
                clock.start();
                Some(Live {
                    _manager: manager,
                    buses,
                    far,
                    clock,
                    room,
                })
            });
        self.set_volumes(self.volumes);
        self.play_ambience(None);
        self.play_music();
        self.live.is_some()
    }

    /// Whether an output device is playing.
    pub fn is_live(&self) -> bool {
        self.live.is_some()
    }

    /// Current volumes.
    pub fn volumes(&self) -> Volumes {
        self.volumes
    }

    /// Apply per-bus volumes (master multiplies each).
    pub fn set_volumes(&mut self, v: Volumes) {
        self.volumes = v;
        if let Some(l) = &mut self.live {
            for (i, bus) in [v.sfx, v.voice, v.music, v.ambience]
                .into_iter()
                .enumerate()
            {
                l.buses[i].set_volume(Decibels(to_db(bus * v.master)), Tween::default());
            }
        }
    }

    /// One take of `cue` (#651): never the one it played last (with two or more), and a
    /// world sound (not the interface or a sting) at a slightly different pitch and level
    /// each time, so a burst of fire or a walk never sounds like a loop.
    fn take(&mut self, cue: &str) -> Option<StaticSoundData> {
        let key = resolve_cue(cue);
        let n = self.bank.get(key).map_or(0, Vec::len);
        if n == 0 {
            return None;
        }
        let last = self.last_take.get(key).copied();
        let mut k = self.rand(n);
        if n > 1 && Some(k) == last {
            k = (k + 1 + self.rand(n - 1)) % n;
        }
        self.last_take.insert(key, k);
        let sound = self.bank.get(key)?.get(k)?.clone();
        if key.starts_with("ui/") {
            return Some(sound);
        }
        let (rate, db) = variation(
            self.rand(1 << 16) as f32 / 65536.0,
            self.rand(1 << 16) as f32 / 65536.0,
        );
        Some(
            sound
                .playback_rate(kira::PlaybackRate(f64::from(rate)))
                .volume(Decibels(db)),
        )
    }

    /// How enclosed the camera is, 0 (open sky) to 1 (deep in a cave) (#651): the SFX and
    /// voices send that much into the cave's reverb, eased over a quarter second.
    pub fn set_enclosure(&mut self, enclosed: f32) {
        let e = enclosed.clamp(0.0, 1.0);
        if (e - self.enclosure).abs() < 0.02 {
            return;
        }
        self.enclosure = e;
        if let Some(l) = &mut self.live {
            let db = room_send_db(e);
            let tween = Tween {
                duration: std::time::Duration::from_millis(250),
                ..Tween::default()
            };
            for bus in [Bus::Sfx, Bus::Voice] {
                let _ = l.buses[bus_index(bus)].set_send(l.room.id(), Decibels(db), tween);
            }
        }
    }

    fn rand(&mut self, n: usize) -> usize {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng % n.max(1) as u64) as usize
    }

    /// Play everything this frame's events call for. Returns what was requested (for tests
    /// and debug overlays), whether or not a device is live.
    pub fn on_events(
        &mut self,
        events: &[SimEvent],
        listener: &Listener,
        ctx: &Context,
    ) -> Vec<PlayRequest> {
        self.update();
        let now = self.started.elapsed().as_secs_f64();
        let reqs = self.throttle.filter(plan(events, listener, ctx), now);
        if reqs.iter().any(ducks) {
            if self.duck_until.is_none() {
                self.music_volume(DUCK_DB, 60);
            }
            self.duck_until = Some(now + DUCK_S);
        }
        for r in &reqs {
            let sound = if let Some(rest) = r.cue.strip_prefix("speech:") {
                self.speech_line(rest)
            } else {
                self.take(&r.cue)
            };
            let (Some(sound), Some(l)) = (sound, &mut self.live) else {
                continue;
            };
            let mut s = sound.volume(Decibels(r.gain_db)).panning(Panning(r.pan));
            if r.delay_s > 0.001 {
                s = s.start_time(kira::StartTime::Delayed(
                    std::time::Duration::from_secs_f32(r.delay_s),
                ));
            }
            let _ = if r.muffled && r.bus == Bus::Sfx {
                l.far.play(s)
            } else {
                l.buses[bus_index(r.bus)].play(s)
            };
        }
        reqs
    }

    /// Play a one-shot `cue` heard from world point `pos` (#586: footsteps, landings),
    /// panned and attenuated like an event's sound, `gain_db` on top. Silent when far off.
    pub fn play_at(&mut self, cue: &str, pos: [f32; 2], gain_db: f32, listener: &Listener) {
        let Some((pan, gain, muffled)) = crate::plan::spatial(listener, pos) else {
            return;
        };
        let sound = self.take(cue);
        let (Some(sound), Some(l)) = (sound, &mut self.live) else {
            return;
        };
        let s = sound.volume(Decibels(gain + gain_db)).panning(Panning(pan));
        let _ = if muffled {
            l.far.play(s)
        } else {
            l.buses[bus_index(Bus::Sfx)].play(s)
        };
    }

    /// Start the charging whine (a no-op if it is already playing).
    pub fn start_charge(&mut self) {
        if self.charge.is_some() {
            return;
        }
        let sound = self
            .bank
            .get("fire/charge")
            .and_then(|v| v.first())
            .cloned();
        if let (Some(sound), Some(l)) = (sound, &mut self.live) {
            self.charge = l.buses[bus_index(Bus::Sfx)].play(sound).ok();
        }
    }

    /// Stop the charging whine (released or fired).
    pub fn stop_charge(&mut self) {
        if let Some(mut h) = self.charge.take() {
            h.stop(Tween {
                duration: std::time::Duration::from_millis(40),
                ..Tween::default()
            });
        }
    }

    /// Play an interface cue (e.g. `ui/deny`), centred, on the SFX bus. `charge:start` and
    /// `charge:stop` drive the charging whine.
    pub fn play_ui(&mut self, cue: &str) {
        match cue {
            "charge:start" => return self.start_charge(),
            "charge:stop" => return self.stop_charge(),
            _ => {}
        }
        let key = resolve_cue(cue);
        // The match's last word is sung in the track's key (#650).
        let in_key = self
            .music
            .and_then(|t| self.tracks.get(t))
            .and_then(|t| match key {
                "ui/fanfare" => Some(t.victory.clone()),
                "ui/defeat" => Some(t.defeat.clone()),
                _ => None,
            });
        let sound = in_key.or_else(|| self.bank.get(key).and_then(|v| v.first()).cloned());
        if let (Some(sound), Some(l)) = (sound, &mut self.live) {
            let _ = l.buses[bus_index(Bus::Sfx)].play(sound);
        }
    }

    /// `"<team>:<Cue>"` → a babbled line from that team's bank (banks assigned round-robin).
    fn speech_line(&mut self, rest: &str) -> Option<StaticSoundData> {
        if self.speech.is_empty() {
            return None;
        }
        let (team, cue) = rest.split_once(':')?;
        let bank = team.parse::<usize>().ok()? % self.speech.len();
        let cue = crate::speech::CUES
            .into_iter()
            .find(|c| format!("{c:?}") == cue)?;
        let lines = self.speech[bank].lines_for(cue).len();
        if lines == 0 {
            return None;
        }
        let li = self.rand(lines);
        let chip = self.voicing == music::Voicing::Chip;
        let b = &self.speech[bank];
        let clip = self.voice.entry((bank, cue, li)).or_insert_with(|| {
            let seed = (bank as u32) << 16 ^ (li as u32) << 8 ^ cue as u32;
            let line = &b.lines_for(cue)[li];
            data(crate::voice::speak(
                line,
                &b.voice(),
                crate::voice::mood_of(cue),
                chip,
                seed,
            ))
        });
        Some(clip.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_cue_is_clean_and_on_its_level() {
        // #651: the listen-through, as measurements. Every one-shot starts and ends at
        // rest (no click), carries no DC and stays under the ceiling; every loop's seam is
        // no bigger a step than its own; every cue on the mix sheet sits at its level
        // (a limited take may sit a little under).
        for v in [
            music::Voicing::Orchestral,
            music::Voicing::Chip,
            music::Voicing::Synth,
        ] {
            for (cue, takes) in takes(v) {
                assert!(!takes.is_empty(), "{cue}");
                for (k, t) in takes.iter().enumerate() {
                    let id = format!("{v:?} {cue} take {k}");
                    assert!(t.iter().all(|s| s.is_finite()), "{id}: not finite");
                    let peak = t.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                    assert!(peak <= SFX_CEILING + 1e-4, "{id}: peak {peak}");
                    if cue.starts_with("loop/") {
                        let max_step = t
                            .windows(2)
                            .map(|w| (w[1] - w[0]).abs())
                            .fold(0.0f32, f32::max);
                        let seam = (t[0] - t[t.len() - 1]).abs();
                        assert!(seam <= max_step * 1.5 + 1e-3, "{id}: seam {seam}");
                    } else if v != music::Voicing::Chip {
                        // (The chip's crush holds samples in steps, by design.)
                        assert!(t[0].abs() < 0.02, "{id}: starts at {}", t[0]);
                        let tail = t.iter().rev().take(10).fold(0.0f32, |m, s| m.max(s.abs()));
                        assert!(tail < 0.01, "{id}: ends at {tail}");
                        let mean = t.iter().sum::<f32>() / t.len() as f32;
                        let rms = (t.iter().map(|s| s * s).sum::<f32>() / t.len() as f32).sqrt();
                        assert!(mean.abs() <= 0.05 * rms + 1e-4, "{id}: DC {mean} vs {rms}");
                    }
                    if let (Some(target), false) = (level_of(cue), v == music::Voicing::Chip) {
                        let l = crate::master::loudest_400ms(t);
                        assert!(
                            (target - 3.0..=target + 0.5).contains(&l),
                            "{id}: {l:.1} LUFS, wants {target}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn takes_vary_and_never_repeat() {
        // #651: world sounds shift a little in pitch and level, never twice the same take.
        for k in 0..100 {
            let (a, b) = (k as f32 / 100.0, (k * 37 % 100) as f32 / 100.0);
            let (rate, db) = variation(a, b);
            assert!((0.97..=1.03).contains(&rate) && (-1.5..=1.5).contains(&db));
        }
        let mut e = AudioEngine::without_output(Vec::new(), Volumes::default());
        let mut last = None;
        for _ in 0..200 {
            e.take("explode/medium").expect("a take");
            let now = e.last_take.get("explode/medium").copied();
            assert_ne!(now, last, "the same take twice running");
            last = now;
        }
        assert_eq!(room_send_db(0.0), Decibels::SILENCE.0);
        assert!(room_send_db(1.0) > room_send_db(0.5));
    }

    #[test]
    fn keys_list_exactly_the_bank() {
        let mut keys: Vec<&str> = KEYS.to_vec();
        keys.sort_unstable();
        for v in [music::Voicing::Orchestral, music::Voicing::Chip] {
            let b = bank(v);
            assert_eq!(b.keys().copied().collect::<Vec<_>>(), keys);
        }
    }

    #[test]
    fn the_chip_crushes_effects_and_a_silent_engine_follows_the_style() {
        let c = crush((0..64).map(|i| (i as f32 * 0.37).sin()).collect());
        // Held for four samples, on 6-bit steps.
        assert!(c.chunks(4).all(|q| q.iter().all(|v| *v == q[0])));
        assert!(c
            .iter()
            .all(|v| ((v * 31.0).round() - v * 31.0).abs() < 1e-4));
        let mut e = AudioEngine::without_output(Vec::new(), Volumes::default());
        assert_eq!(e.voicing(), music::Voicing::Orchestral);
        e.set_voicing(music::Voicing::Chip);
        assert_eq!(e.voicing(), music::Voicing::Chip);
    }

    #[test]
    fn a_silent_engine_tracks_loops_as_sources_come_and_go() {
        // #514.
        let l = Listener {
            center: [500.0, 300.0],
            half_extent: [500.0, 300.0],
        };
        let src = |key, x| crate::plan::LoopSource {
            key,
            cue: "loop/rocket",
            pos: [x, 300.0],
            vel: [0.0; 2],
            rate: 1.0,
            gain_db: 0.0,
        };
        let mut e = AudioEngine::without_output(Vec::new(), Volumes::default());
        e.set_loops(&[src(1, 400.0), src(2, 600.0)], &l);
        assert_eq!(e.loops(), [1, 2]);
        // One gone, one out of earshot, one new.
        e.set_loops(&[src(2, 5000.0), src(3, 500.0)], &l);
        assert_eq!(e.loops(), [3]);
        e.set_loops(&[], &l);
        assert!(e.loops().is_empty());
        // Every loop cue is in the bank.
        for cue in LOOP_CUES {
            assert!(has_cue(cue), "{cue}");
        }
    }

    #[test]
    fn every_cue_family_resolves_into_the_bank() {
        let b = bank(music::Voicing::default());
        for cue in [
            "explode/small",
            "explode/huge",
            "explode/weird",
            "fire/rocket",
            "fire/shotgun",
            "fire/mortar",
            "air/plane",
            "place/mine",
            "melee/swing",
            "bounce",
            "splash",
            "pickup",
            "mine/beep",
            "mine/fizzle",
            "teleport",
            "anything",
        ] {
            assert!(b.contains_key(resolve_cue(cue)), "{cue}");
        }
    }

    #[test]
    fn theme_cues_name_beds_and_a_silent_engine_tracks_the_choice() {
        assert_eq!(ambience_bed("ambience/meadow"), Some("meadow"));
        assert_eq!(ambience_bed("meadow"), None, "needs the ambience/ prefix");
        assert_eq!(ambience_bed("ambience/lounge"), None);
        let mut e = AudioEngine::without_output(Vec::new(), Volumes::default());
        assert_eq!(e.ambience(), "wind");
        e.set_ambience("ambience/rumble");
        assert_eq!(e.ambience(), "rumble");
        e.set_ambience("ambience/lounge");
        assert_eq!(e.ambience(), "wind", "unknown beds fall back to wind");
        assert!(
            synth::SPOT_CUES
                .iter()
                .all(|c| e.bank.get(c).is_some_and(|t| t.len() >= 3)),
            "the bank holds every spot cue's takes (#562)"
        );
    }

    #[test]
    fn lines_are_spoken_on_first_use_and_cached() {
        // #517: no line is rendered up front; asking renders and caches it, a cue the bank
        // leaves out speaks its fallback's lines, and a style change re-voices them.
        let mut b = SpeechBank::from_ron(r#"SpeechBank(name: "T", lines: { hurt: ["Ow!"] })"#)
            .expect("bank");
        b.pitch = 1.1;
        let mut e = AudioEngine::without_output(vec![b], Volumes::default());
        assert!(e.voice.is_empty());
        assert!(
            e.speech_line("0:Flung").is_some(),
            "flung falls back to hurt"
        );
        assert!(e.speech_line("0:Victory").is_none(), "no lines, no sound");
        assert_eq!(e.voice.len(), 1);
        e.set_voicing(music::Voicing::Chip);
        assert!(e.voice.is_empty());
    }

    #[test]
    fn spots_come_at_irregular_times_from_both_sides() {
        // #562: ten minutes of meadow: birds every few seconds, never on a beat, from both
        // sides, at varied levels, and never the same take twice running.
        let sp = synth::spots("meadow").expect("meadow has birds");
        let mut c = SpotClock::new(7);
        let (mut plays, mut times) = (Vec::new(), Vec::new());
        let mut t = 0.0;
        while t < 600.0 {
            if let Some(p) = c.due(t, &sp, 12) {
                plays.push(p);
                times.push(t);
            }
            t += 1.0 / 60.0;
        }
        assert!((50..=260).contains(&plays.len()), "{} spots", plays.len());
        let gaps: Vec<f64> = times.windows(2).map(|w| w[1] - w[0]).collect();
        let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
        let sd = (gaps.iter().map(|g| (g - mean).powi(2)).sum::<f64>() / gaps.len() as f64).sqrt();
        assert!(sd > 1.0, "gaps vary: mean {mean} sd {sd}");
        assert!(gaps.iter().all(|g| *g >= 0.5), "never a pile-up");
        assert!(plays.iter().any(|p| p.pan < -0.3) && plays.iter().any(|p| p.pan > 0.3));
        assert!(plays.windows(2).all(|w| w[0].take != w[1].take));
        let (lo, hi) = plays.iter().fold((0.0f32, -99.0f32), |(l, h), p| {
            (l.min(p.gain_db), h.max(p.gain_db))
        });
        assert!(hi - lo > 5.0 && hi <= sp.gain_db.1 && lo >= sp.gain_db.0);
        assert!(plays.iter().all(|p| (0.94..=1.06).contains(&p.rate)));
        // A bed without spots plays none; a reset waits again before the first.
        c.reset();
        assert_eq!(c.due(t, &sp, 12), None);
        assert!(synth::spots("wind").is_none());
    }

    #[test]
    fn music_cues_name_tracks_and_a_silent_engine_tracks_the_choice() {
        assert_eq!(music_track("music/desert"), Some("desert"));
        assert_eq!(music_track("desert"), None, "needs the music/ prefix");
        assert_eq!(music_track("music/polka"), None);
        let mut e = AudioEngine::without_output(Vec::new(), Volumes::default());
        assert_eq!(e.music(), None);
        e.set_music("music/menu");
        assert_eq!(e.music(), Some("menu"));
        e.update();
        assert!(e.tracks.is_empty(), "nothing is rendered without an output");
        e.set_music("music/polka");
        assert_eq!(e.music(), None, "an unknown track is silence");
    }

    #[test]
    fn volumes_map_to_decibels() {
        assert_eq!(to_db(1.0), 0.0);
        assert_eq!(to_db(0.0), -60.0);
        assert!((to_db(0.5) + 6.02).abs() < 0.01);
    }
}
