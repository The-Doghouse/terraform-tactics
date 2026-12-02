//! Audition the placeholder bank: `cargo run -p tt-audio --example sound_check`.
//! Plays each explosion size, a shot, a pickup and one speech line, panned left to right,
//! then four seconds of every theme ambience bed, then ten seconds of every music track
//! (`-- music` plays only the music).

use std::time::Duration;
use tt_audio::{AudioEngine, Context, Listener, SpeechBank, Volumes};
use tt_proto::{EntityId, Fx, SimEvent, TeamId, Vec2Fx, WormId};

fn main() {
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
        },
        SimEvent::Explosion {
            pos: Vec2Fx::from_ints(400, 300),
            radius: Fx::from_int(44),
            shake: Fx::ZERO,
        },
        SimEvent::Explosion {
            pos: Vec2Fx::from_ints(700, 300),
            radius: Fx::from_int(75),
            shake: Fx::ZERO,
        },
        SimEvent::Explosion {
            pos: Vec2Fx::from_ints(950, 300),
            radius: Fx::from_int(110),
            shake: Fx::ZERO,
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
