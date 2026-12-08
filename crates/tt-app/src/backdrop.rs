//! The main menu's backdrop (#412): a small generated map in a random theme, with idle moles
//! and a slowly drifting camera, drawn by the game's own renderer behind the menus.
//!
//! It is an ordinary local [`Game`] that never steps ([`Game::idle`]): no AI, no input, no
//! replay. Building one generates a map, so it's made off the window thread like a match.

use crate::game::{Game, HostMode, MatchConfig, NetMode};
use tt_proto::MapSize;

/// Themes the backdrop picks from.
pub const THEMES: [&str; 8] = [
    "grassland",
    "desert",
    "arctic",
    "volcanic",
    "urban",
    "jungle",
    "alien",
    "underwater",
];
/// Map types that look good from afar.
const MAPS: [&str; 4] = ["wildlands", "classic_hills", "multi_island", "canyon"];

/// The backdrop's match for `seed`: theme and map type follow from it.
pub fn config(seed: u64) -> MatchConfig {
    MatchConfig {
        modifiers: Default::default(),
        seed,
        size: MapSize::Small,
        teams: 3,
        debug_carve: false,
        scheme: "intermediate".into(),
        map_type: Some(MAPS[(seed / THEMES.len() as u64 % MAPS.len() as u64) as usize].into()),
        theme: Some(THEMES[(seed % THEMES.len() as u64) as usize].into()),
        ai_teams: 0,
        ai_level: 1,
        host: HostMode::Inline,
        net: NetMode::Local,
    }
}

/// A seed from the clock, so each visit to the menu looks different.
pub fn fresh_seed() -> u64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Build the backdrop.
pub fn build(seed: u64, viewport: glam::Vec2) -> Result<Game, String> {
    Game::new(&config(seed), viewport).map_err(|e| format!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backdrop_idles_without_stepping() {
        let mut g = build(5, glam::Vec2::new(1280.0, 720.0)).unwrap();
        let tick = g.world.tick;
        let x0 = {
            g.idle(0.0);
            g.camera.camera.center.x
        };
        for _ in 0..600 {
            g.idle(1.0 / 60.0);
        }
        assert_eq!(g.world.tick, tick, "nothing steps");
        assert!(!g.snapshots.1.worms.is_empty(), "moles to look at");
        assert!(
            (g.camera.camera.center.x - x0).abs() > 10.0,
            "the camera drifts"
        );
        assert!(g.time() > 9.9, "the clock runs, so idle animations play");
    }

    #[test]
    fn seeds_cover_every_theme() {
        let themes: std::collections::BTreeSet<_> =
            (0..8).map(|s| config(s).theme.unwrap()).collect();
        assert_eq!(themes.len(), THEMES.len());
    }
}
