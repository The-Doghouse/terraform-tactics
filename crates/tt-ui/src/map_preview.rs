//! A small picture of the map a match setup will play on (#674), for the Custom match and
//! Host screens: the game's own pipeline (`tt_mapgen::generate_map_with`) run on the setup's
//! map type, theme, size and seed, so rerolling the seed shows the very map you'll get.

use crate::map_editor::colour;
use egui::Color32;
use tt_content::Content;
use tt_mapgen::{generate_map_with, Registry, Requirements};
use tt_proto::{Fx, MapParams, MapSize, MapTypeId, ThemeId};
use tt_terrain::{materials as m, MaterialTable};

/// Widest preview, px.
pub const WIDTH: usize = 480;

/// `"small"` … `"huge"` as a [`MapSize`] (medium for anything else).
pub fn size_of(s: &str) -> MapSize {
    match s {
        "small" => MapSize::Small,
        "large" => MapSize::Large,
        "huge" => MapSize::Huge,
        _ => MapSize::Medium,
    }
}

/// The map params the game builds for this setup: the chosen map type and theme, else the
/// scheme's, else wildlands in grassland (as `tt-app`'s `host_setup` does).
pub fn params(
    content: &Content,
    scheme: &str,
    map: Option<&str>,
    theme: Option<&str>,
    size: &str,
    seed: u64,
) -> MapParams {
    let scheme_map = content.schemes.get(scheme).map(|s| &s.map);
    let pick = |arg: Option<&str>, from: Option<&String>, default: &str| {
        arg.map(str::to_owned)
            .or_else(|| from.filter(|s| !s.is_empty()).cloned())
            .unwrap_or_else(|| default.into())
    };
    let params = MapParams {
        map_type: MapTypeId(pick(map, scheme_map.map(|m| &m.map_type), "wildlands")),
        theme: ThemeId(pick(theme, scheme_map.map(|m| &m.theme), "grassland")),
        size: size_of(size),
        seed,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: scheme_map
            .and_then(|m| tt_content::fixed::decimal_to_fx(m.object_density).ok())
            .unwrap_or(Fx::ZERO),
        bridges: 0,
        custom: Default::default(),
    };
    content.resolve_map(params)
}

/// Generate the map and draw it at most [`WIDTH`] px wide: sky, sea, ground by material
/// with its open surfaces lit. `None` if it can't generate.
pub fn image(content: &Content, params: &MapParams) -> Option<egui::ColorImage> {
    let g = generate_map_with(
        &Registry::standard(),
        params,
        &MaterialTable::standard(),
        &content.maps,
        &Requirements::for_match(2, 4),
    )
    .ok()?;
    let t = &g.terrain;
    let (w, h) = (t.width() as usize, t.height() as usize);
    let scale = w.div_ceil(WIDTH).max(1);
    let (tw, th) = (w / scale, h / scale);
    let sea = t.water_level.floor_int().max(0) as usize;
    let mut img = egui::ColorImage::filled([tw, th], Color32::BLACK);
    for y in 0..th {
        for x in 0..tw {
            let (mx, my) = ((x * scale) as i32, (y * scale) as i32);
            let id = t.material_at(mx, my);
            let c = if id == m::AIR {
                if my as usize >= sea {
                    [38, 62, 96]
                } else {
                    let k = my as f32 / h as f32;
                    [
                        (120.0 + 50.0 * k) as u8,
                        (140.0 + 40.0 * k) as u8,
                        (165.0 + 25.0 * k) as u8,
                    ]
                }
            } else {
                let c = colour(id);
                // Ground open to the air above catches the light, so the silhouette reads.
                if t.material_at(mx, my - scale as i32) == m::AIR {
                    c.map(|v| v.saturating_add(40))
                } else {
                    c
                }
            };
            img.pixels[y * tw + x] = Color32::from_rgb(c[0], c[1], c[2]);
        }
    }
    Some(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rerolling_the_seed_draws_another_map() {
        let content = tt_content::load::workspace_content();
        let a = params(
            &content,
            "intermediate",
            Some("wildlands"),
            None,
            "small",
            1,
        );
        let b = params(
            &content,
            "intermediate",
            Some("wildlands"),
            None,
            "small",
            2,
        );
        let (ia, ib) = (
            image(&content, &a).expect("a"),
            image(&content, &b).expect("b"),
        );
        assert!(ia.size[0] <= WIDTH && ia.size[0] > 100);
        assert_ne!(ia.pixels, ib.pixels, "a new seed, a new map");
        let again = image(&content, &a).expect("again");
        assert_eq!(ia.pixels, again.pixels, "the same seed, the same map");
    }
}
