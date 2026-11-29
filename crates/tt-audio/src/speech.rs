//! Team speech banks (§16): content, so players can add their own.
//!
//! `content/teams/<bank>/speech.ron`:
//! ```ron
//! SpeechBank(
//!     name: "Classic",
//!     pitch: 1.0,
//!     lines: { turnStart: ["Let's go!", "My turn!"], hurt: ["Ow!"], death: ["Bye bye"] },
//! )
//! ```
//! Until recorded clips exist, each line is spoken as synthesized gibberish (two syllables per
//! word) at the bank's pitch; the text is kept for chat bubbles.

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
    /// Voice pitch multiplier (1 = normal).
    #[serde(default = "one")]
    pub pitch: f32,
    /// Lines per cue; one is picked at random each time.
    #[serde(default)]
    pub lines: BTreeMap<SpeechCue, Vec<String>>,
}

fn one() -> f32 {
    1.0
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

    /// Syllables to babble for a line (two per word, at least two).
    pub fn syllables(line: &str) -> usize {
        (line.split_whitespace().count() * 2).max(2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_banks_parse_and_cover_the_basics() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        let banks = SpeechBank::load_all(&root).expect("banks");
        assert!(banks.len() >= 3, "{}", banks.len());
        for b in &banks {
            for cue in [
                SpeechCue::TurnStart,
                SpeechCue::Hurt,
                SpeechCue::Death,
                SpeechCue::Victory,
            ] {
                assert!(
                    b.lines.get(&cue).is_some_and(|l| !l.is_empty()),
                    "{}: {cue:?}",
                    b.name
                );
            }
        }
        assert_eq!(SpeechBank::syllables("Bye bye"), 4);
    }
}
