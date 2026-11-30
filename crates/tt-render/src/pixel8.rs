//! The 8-bit style's palette (§10.5, #122): 32 sRGB colours per theme, which tonemap
//! quantizes the scene to with ordered dithering.
//!
//! Sixteen entries are fixed so every theme can show them exactly: black, white, two greys,
//! the eight team colours (§11.4: team colours must never merge), fire orange and yellow,
//! and two sea blues. The other sixteen come from the theme: the sky and parallax layer
//! colours first, then material colours picked by farthest-point sampling so they spread
//! over what the theme actually shows.

use crate::background::BackgroundTheme;
use crate::scene::TEAM_COLORS;
use crate::terrain::TerrainPalette;

/// Colours in a pixel8 palette.
pub const PALETTE_SIZE: usize = 32;

/// Virtual screen height the 8-bit style renders at, in its own pixels (approximately: the
/// block size is a whole number of screen pixels).
pub const VIRTUAL_HEIGHT: f32 = 320.0;

/// Screen pixels per 8-bit pixel at a viewport `height`: a whole number, at least 1.
pub fn block_px(height: f32) -> f32 {
    (height / VIRTUAL_HEIGHT).round().max(1.0)
}

fn to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn srgb3(c: [f32; 3]) -> [f32; 3] {
    c.map(to_srgb)
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    // The same weights tonemap matches with.
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    2.0 * d[0] * d[0] + 4.0 * d[1] * d[1] + 3.0 * d[2] * d[2]
}

/// The theme's palette, sRGB, alpha 1.
pub fn palette(bg: &BackgroundTheme, terrain: &TerrainPalette) -> [[f32; 4]; PALETTE_SIZE] {
    let mut fixed: Vec<[f32; 3]> = vec![
        [0.05, 0.05, 0.07],
        [1.0, 1.0, 1.0],
        [0.36, 0.36, 0.38],
        [0.68, 0.68, 0.70],
    ];
    fixed.extend(TEAM_COLORS);
    fixed.extend([
        [1.0, 0.55, 0.12],
        [1.0, 0.88, 0.35],
        [0.22, 0.55, 0.78],
        [0.06, 0.20, 0.40],
    ]);
    let mut cand: Vec<[f32; 3]> = Vec::new();
    let mid = |a: [f32; 3], b: [f32; 3]| {
        [
            (a[0] + b[0]) * 0.5,
            (a[1] + b[1]) * 0.5,
            (a[2] + b[2]) * 0.5,
        ]
    };
    cand.push(srgb3(bg.sky_top));
    cand.push(srgb3(bg.sky_bottom));
    cand.push(srgb3(mid(bg.sky_top, bg.sky_bottom)));
    for l in &bg.layers {
        cand.push(srgb3(l.color));
    }
    for look in &terrain.looks {
        for c in [look.base, look.dark, look.accent] {
            let c = [c[0], c[1], c[2]];
            cand.push(srgb3(c));
            cand.push(srgb3(c.map(|v| v * 0.6))); // the shaded side
        }
    }
    let mut out = fixed;
    // The sky and parallax layers are large flat areas, so they get their own colours
    // first (unless one already matches closely); materials then fill the rest.
    let mut must = vec![srgb3(bg.sky_top), srgb3(bg.sky_bottom)];
    must.extend(bg.layers.iter().map(|l| srgb3(l.color)));
    for c in must {
        if out.len() < PALETTE_SIZE && out.iter().all(|&p| dist(c, p) > 0.004) {
            out.push(c);
        }
    }
    while out.len() < PALETTE_SIZE {
        // Farthest from everything chosen so far; ties keep the earliest candidate.
        let mut best: Option<([f32; 3], f32)> = None;
        for &c in &cand {
            let d = out
                .iter()
                .map(|&p| dist(c, p))
                .fold(f32::INFINITY, f32::min);
            if best.is_none_or(|(_, bd)| d > bd) {
                best = Some((c, d));
            }
        }
        match best {
            Some((c, d)) if d > 1e-6 => out.push(c),
            // Fewer distinct theme colours than slots: repeat black (harmless).
            _ => out.push([0.05, 0.05, 0.07]),
        }
    }
    let mut p = [[0.0; 4]; PALETTE_SIZE];
    for (dst, c) in p.iter_mut().zip(out) {
        *dst = [c[0], c[1], c[2], 1.0];
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_gets_team_colours_and_its_own_colours() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        let (c, _) = tt_content::load::load_dir(&root).expect("content");
        let mut seen = Vec::new();
        for t in c.themes.values() {
            let p = palette(
                &BackgroundTheme::from_theme(t),
                &TerrainPalette::from_theme(t),
            );
            for team in TEAM_COLORS {
                assert!(
                    p.iter().any(|e| e[..3] == team),
                    "{}: team colour {team:?}",
                    t.id
                );
            }
            assert_eq!(
                palette(
                    &BackgroundTheme::from_theme(t),
                    &TerrainPalette::from_theme(t)
                ),
                p
            );
            seen.push(p);
        }
        assert!(seen.windows(2).all(|w| w[0] != w[1]), "themes differ");
        assert_eq!(block_px(1080.0), 3.0);
        assert_eq!(block_px(540.0), 2.0);
        assert_eq!(block_px(180.0), 1.0);
    }
}
