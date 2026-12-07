//! Team speech banks (§16): content, so players can add their own.
//!
//! `content/teams/<bank>/speech.ron`:
//! ```ron
//! SpeechBank(
//!     name: "Classic",
//!     pitch: 1.0, formant: 1.3, speed: 1.0, timbre: Natural,
//!     lines: { turnStart: ["Let's go!", "My turn!"], hurt: ["Ow!"], death: ["Bye bye"] },
//! )
//! ```
//! Each line is spoken from its own letters by [`crate::voice`] in the team's voice, in a mood
//! that follows the cue (#517). A cue a bank leaves out falls back ([`SpeechCue`] → a cue it
//! has, [`fallback`]): a scream when flung says the "hurt" lines, a gurgle the "death" ones.
//! A team's speech bank sits in its team folder, so banks and teams pair up by folder name.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use tt_proto::SpeechCue;

/// One team voice.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechBank {
    /// Display name.
    pub name: String,
    /// Voice pitch multiplier (1 = [`BASE_PITCH_HZ`]).
    #[serde(default = "one")]
    pub pitch: f32,
    /// Formant scale (#517): above 1 a smaller head, brighter vowels.
    #[serde(default = "mole_head")]
    pub formant: f32,
    /// Speaking rate (#517): above 1 faster.
    #[serde(default = "one")]
    pub speed: f32,
    /// The voice's character (#517).
    #[serde(default)]
    pub timbre: Timbre,
    /// Lines per cue; one is picked at random each time.
    #[serde(default)]
    pub lines: BTreeMap<SpeechCue, Vec<String>>,
}

fn one() -> f32 {
    1.0
}

fn mole_head() -> f32 {
    1.3
}

/// A mole's speaking pitch at `pitch: 1.0`, Hz.
pub const BASE_PITCH_HZ: f32 = 190.0;

/// A voice's character (#517).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Timbre {
    /// A plain voiced buzz.
    #[default]
    #[serde(alias = "Natural")]
    Natural,
    /// Rough: a growl an octave down and some grit.
    #[serde(alias = "Gruff")]
    Gruff,
    /// Monotone square-wave notes with a metallic ring.
    #[serde(alias = "Robot")]
    Robot,
    /// Half whisper.
    #[serde(alias = "Breathy")]
    Breathy,
    /// Thin, through a helmet radio.
    #[serde(alias = "Radio")]
    Radio,
}

/// Every cue a voice can be asked for, in order.
pub const CUES: [SpeechCue; 13] = [
    SpeechCue::TurnStart,
    SpeechCue::Fire,
    SpeechCue::Hurt,
    SpeechCue::Hit,
    SpeechCue::FriendlyFire,
    SpeechCue::Miss,
    SpeechCue::Death,
    SpeechCue::Victory,
    SpeechCue::Hurry,
    SpeechCue::Flung,
    SpeechCue::Drowning,
    SpeechCue::Kill,
    SpeechCue::CrateGet,
];

/// The cue whose lines stand in when a bank has none for `cue` (#517).
pub fn fallback(cue: SpeechCue) -> Option<SpeechCue> {
    match cue {
        SpeechCue::Flung => Some(SpeechCue::Hurt),
        SpeechCue::Drowning => Some(SpeechCue::Death),
        SpeechCue::Kill => Some(SpeechCue::Hit),
        _ => None,
    }
}

/// Speech bank loading failure.
#[derive(Debug, thiserror::Error)]
pub enum SpeechError {
    /// File system.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// RON syntax or schema.
    #[error("{path}: {message}")]
    Parse {
        /// File.
        path: String,
        /// Parser message.
        message: String,
    },
}

impl SpeechBank {
    /// Parse a bank from RON text.
    pub fn from_ron(src: &str) -> Result<SpeechBank, String> {
        ron::from_str(src).map_err(|e| e.to_string())
    }

    /// Every `<root>/teams/*/speech.ron`, in directory-name order (missing = none).
    pub fn load_all(root: &Path) -> Result<Vec<SpeechBank>, SpeechError> {
        let dir = root.join("teams");
        let mut dirs: Vec<_> = match std::fs::read_dir(&dir) {
            Ok(rd) => rd.filter_map(|e| e.ok().map(|e| e.path())).collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        dirs.sort();
        let mut out = Vec::new();
        for d in dirs {
            let f = d.join("speech.ron");
            if !f.is_file() {
                continue;
            }
            let src = std::fs::read_to_string(&f)?;
            out.push(Self::from_ron(&src).map_err(|message| SpeechError::Parse {
                path: f.display().to_string(),
                message,
            })?);
        }
        Ok(out)
    }

    /// The lines spoken for `cue`: its own, else its [`fallback`]'s.
    pub fn lines_for(&self, cue: SpeechCue) -> &[String] {
        match self.lines.get(&cue) {
            Some(l) if !l.is_empty() => l,
            _ => fallback(cue)
                .and_then(|f| self.lines.get(&f))
                .map_or(&[], |l| l.as_slice()),
        }
    }

    /// This bank's voice.
    pub fn voice(&self) -> crate::voice::Voice {
        crate::voice::Voice {
            pitch_hz: BASE_PITCH_HZ * self.pitch,
            formant: self.formant,
            speed: self.speed,
            timbre: self.timbre,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_banks_parse_and_cover_the_basics() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        let banks = SpeechBank::load_all(&root).expect("banks");
        // Every team folder has its own bank (#517), so team i speaks with team i's voice.
        let teams = std::fs::read_dir(root.join("teams"))
            .expect("teams")
            .filter(|e| e.as_ref().is_ok_and(|e| e.path().is_dir()))
            .count();
        assert_eq!(banks.len(), teams, "a speech.ron in every team folder");
        for b in &banks {
            for cue in CUES {
                assert!(!b.lines_for(cue).is_empty(), "{}: {cue:?}", b.name);
            }
        }
        // Each team sounds different.
        for (i, a) in banks.iter().enumerate() {
            for b in &banks[i + 1..] {
                assert!(
                    a.voice() != b.voice(),
                    "{} and {} share a voice",
                    a.name,
                    b.name
                );
            }
        }
    }
}
