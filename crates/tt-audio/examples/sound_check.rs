//! Audition the placeholder bank: `cargo run -p tt-audio --example sound_check`.
//! Plays each explosion size, a shot, a pickup and one speech line, panned left to right,
//! then four seconds of every theme ambience bed, then ten seconds of every music track
//! (`-- music` plays only the music).
//!
//! `-- wav DIR` instead writes every cue's takes as WAV files (`DIR/<cue>-<take>.wav`, `/` in
//! cue names as `_`), in the orchestral and chip voicings, for review without a device (#514).
//! It also writes every team's lines (`DIR/voices/<team>-<cue>-<line>.wav`, and `-chip`, #517).

use std::time::Duration;
use tt_audio::{AudioEngine, Context, Listener, SpeechBank, Volumes};
use tt_proto::{EntityId, Fx, SimEvent, TeamId, Vec2Fx, WormId};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "wav") {
        let dir = std::path::PathBuf::from(args.get(i + 1).map_or("target/sounds", |s| s));
        write_wavs(&dir);
        return;
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    let speech = SpeechBank::load_all(&root).unwrap_or_default();
    let mut audio = AudioEngine::new(speech, Volumes::default());
    println!("audio device live: {}", audio.is_live());
    let l = Listener {
        center: [500.0, 300.0],
        half_extent: [500.0, 300.0],
    };
    let ctx = Context::default();
    let worm = WormId(EntityId {
        index: 0,
        generation: 0,
    });
    let events = [
        SimEvent::Explosion {
            pos: Vec2Fx::from_ints(100, 300),
            radius: Fx::from_int(15),
            shake: Fx::ZERO,
            weapon: None,
        },
        SimEvent::Explosion {
            pos: Vec2Fx::from_ints(400, 300),
            radius: Fx::from_int(44),
            shake: Fx::ZERO,
            weapon: None,
        },
        SimEvent::Explosion {
            pos: Vec2Fx::from_ints(700, 300),
            radius: Fx::from_int(75),
            shake: Fx::ZERO,
            weapon: None,
        },
        SimEvent::Explosion {
            pos: Vec2Fx::from_ints(950, 300),
            radius: Fx::from_int(110),
            shake: Fx::ZERO,
            weapon: None,
        },
        SimEvent::TurnStarted {
            team: TeamId(0),
            worm,
        },
    ];
    let music_only = std::env::args().any(|a| a == "music");
    for e in events.iter().filter(|_| !music_only) {
        let r = audio.on_events(std::slice::from_ref(e), &l, &ctx);
        println!(
            "{:?}",
            r.iter().map(|r| (&r.cue, r.pan)).collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(900));
    }
    for bed in tt_audio::synth::AMBIENCE_BEDS
        .iter()
        .filter(|_| !music_only)
    {
        println!("ambience: {bed}");
        audio.set_ambience(&format!("ambience/{bed}"));
        std::thread::sleep(Duration::from_secs(4));
    }
    audio.set_ambience("ambience/none");
    for track in tt_audio::music::TRACKS {
        println!("music: {track}");
        audio.set_music(&format!("music/{track}"));
        for _ in 0..100 {
            audio.update();
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Every cue's takes as 16-bit mono WAVs under `dir`.
fn write_wavs(dir: &std::path::Path) {
    for (voicing, sub) in [
        (tt_audio::music::Voicing::Orchestral, "orchestral"),
        (tt_audio::music::Voicing::Chip, "chip"),
    ] {
        let out = dir.join(sub);
        std::fs::create_dir_all(&out).expect("create the WAV folder");
        let mut n = 0;
        for (cue, takes) in tt_audio::engine::takes(voicing) {
            for (k, s) in takes.iter().enumerate() {
                let path = out.join(format!("{}-{k}.wav", cue.replace('/', "_")));
                std::fs::write(&path, wav(s)).expect("write a WAV");
                n += 1;
            }
        }
        println!("{n} files in {}", out.display());
    }
    // Every team's lines, in the team's voice (#517).
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    let speech = SpeechBank::load_all(&root).unwrap_or_default();
    let out = dir.join("voices");
    std::fs::create_dir_all(&out).expect("create the WAV folder");
    let mut n = 0;
    for (chip, tag) in [(false, ""), (true, "-chip")] {
        for ((bank, cue, line), s) in tt_audio::engine::voices(&speech, chip) {
            let team = speech[bank].name.to_lowercase();
            let path = out.join(format!("{team}-{cue:?}-{line}{tag}.wav"));
            std::fs::write(&path, wav(&s)).expect("write a WAV");
            n += 1;
        }
    }
    println!("{n} files in {}", out.display());
}

/// A 16-bit mono PCM WAV at the synth's rate.
fn wav(samples: &[f32]) -> Vec<u8> {
    let rate = tt_audio::synth::RATE;
    let data = (samples.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + data as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    b
}
