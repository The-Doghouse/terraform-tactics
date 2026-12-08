//! Teams (§13.2, #278): who plays, as content, one per `content/teams/<id>/team.ron`, beside
//! the team's speech bank (`speech.ron`, `tt-audio`).
//!
//! ```ron
//! TeamDef(
//!     id: "pirate",
//!     name: "Pirates",
//!     mole_names: ["Bones", "Gully", "Patch", "Salty", "Hook", "Bilge", "Rum", "Squawk"],
//!     hat: Some("tricorn"),
//! )
//! ```
//!
//! A team is presentation (names on the HUD); the sim never sees it, so it is not in the
//! content hash. Worm names must be unique within the team, and there must be enough of
//! them for the largest team ([`MAX_WORMS`]).

use crate::validate::{Issue, Report};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

/// Worms per team at most (§14), so a team names at least this many.
pub const MAX_WORMS: usize = 8;
/// Longest name, characters (nameplates stay readable).
pub const MAX_NAME: usize = 16;

/// A team.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TeamDef {
    /// Stable id, `snake_case` (its directory under `content/teams/`).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Mole names, in the order moles are named (`wormNames` before #403).
    #[serde(alias = "mole_names", alias = "worm_names", alias = "wormNames")]
    pub mole_names: Vec<String>,
    /// What its moles wear on their heads (#518): one of [`HATS`], or none.
    #[serde(default)]
    pub hat: Option<String>,
}

/// Hats a team can wear (#518), drawn as `hat/<id>` by `cargo xtask assets`.
pub const HATS: [&str; 12] = [
    "antenna",
    "army",
    "beanie",
    "cowboy",
    "crown",
    "headband",
    "helmet",
    "horns",
    "space_helmet",
    "toque",
    "top_hat",
    "tricorn",
];

/// Validate one team.
pub fn validate_team(t: &TeamDef) -> Report {
    let mut r = Report::default();
    let id = if t.id.is_empty() { "<no id>" } else { &t.id };
    let mut err = |field: &str, message: String| {
        r.errors.push(Issue {
            path: format!("{id}.{field}"),
            message,
        })
    };
    let ok_id = {
        let mut c = t.id.chars();
        matches!(c.next(), Some('a'..='z')) && c.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
    };
    if !ok_id {
        err("id", String::from("must be snake_case"));
    }
    if t.name.trim().is_empty() || t.name.chars().count() > MAX_NAME * 2 {
        err("name", format!("must be 1 to {} characters", MAX_NAME * 2));
    }
    if t.mole_names.len() < MAX_WORMS {
        err(
            "wormNames",
            format!(
                "needs at least {MAX_WORMS} names (one per worm), has {}",
                t.mole_names.len()
            ),
        );
    }
    if let Some(h) = &t.hat {
        if !HATS.contains(&h.as_str()) {
            err(
                "hat",
                format!("{h:?} isn't a hat (one of {})", HATS.join(", ")),
            );
        }
    }
    for (i, n) in t.mole_names.iter().enumerate() {
        if n.trim().is_empty() || n.chars().count() > MAX_NAME {
            err(
                &format!("wormNames[{i}]"),
                format!("must be 1 to {MAX_NAME} characters"),
            );
        }
        if t.mole_names[..i].contains(n) {
            err(&format!("wormNames[{i}]"), format!("{n:?} is used twice"));
        }
    }
    r.ok = r.errors.is_empty();
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn team() -> TeamDef {
        TeamDef {
            id: "pirate".into(),
            name: "Pirates".into(),
            mole_names: ["A", "B", "C", "D", "E", "F", "G", "H"]
                .iter()
                .map(|s| (*s).into())
                .collect(),
            hat: Some("tricorn".into()),
        }
    }

    #[test]
    fn validation() {
        assert!(validate_team(&team()).ok);
        let mut t = team();
        t.mole_names[3] = "A".into();
        t.mole_names.pop();
        t.id = "Bad Id".into();
        t.hat = Some("fez".into());
        let r = validate_team(&t);
        assert_eq!(r.errors.len(), 4, "{r:?}");
    }
}
