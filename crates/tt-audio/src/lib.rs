//! kira-backed mixer driven by sim events (CLAUDE.md §16).
//!
//! - [`plan`] — `SimEvent`s → [`plan::PlayRequest`]s: bus, cue, pan and distance gain from the
//!   camera ([`plan::Listener`]). Pure and unit-tested, with no device.
//! - [`engine`] — [`AudioEngine`]: kira with four buses (SFX, voice, music, ambience), per-bus
//!   volumes, a looping wind ambience bed, and playback of plans. It runs silent without an
//!   output device.
//! - [`synth`] — placeholder sounds synthesized at startup. Recorded audio can replace them
//!   later without changing cue names.
//! - [`sfx`] — layered weapon, impact and explosion sounds (#514).
//! - [`music`] — themed music tracks (#408), composed and synthesized on first use.
//! - [`speech`] — team speech banks (`content/teams/*/speech.ron`): each team's voice and lines.
//! - [`voice`] — the procedural formant voice that speaks them (#517).
//!
//! Weapon cues come from content (`Weapon::sounds`). The app passes them in
//! ([`plan::Context`]) because this crate depends only on `tt-proto` (CLAUDE.md §2). Audio is
//! never in the determinism path.
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod engine;
pub mod master;
pub mod music;
pub mod plan;
pub mod sfx;
pub mod speech;
pub mod synth;
pub mod voice;

pub use engine::{ambience_bed, music_track, resolve_cue, AudioEngine, Intensity, Volumes};
pub use plan::{Bus, Context, Listener, LoopSource, PlayRequest, Surface, Throttle};
pub use speech::SpeechBank;
