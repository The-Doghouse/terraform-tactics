//! Themes (CLAUDE.md §6.4): content, one per `content/themes/<id>.ron`.
//!
//! A theme is how a map *looks and sounds*: the terrain palette per material, the sky and
//! its parallax layers, the ambience bed and the particle tint. It is also one thing the
//! sim sees: **`weather`**, multipliers on the scheme's environmental-event weights,
//! applied when the scheme's `environment.themeBias` is on (§8.3). Theme and map type are
//! independent axes: any theme works with any map type.
//!
//! Only `weather` reaches the sim, so only `weather` is in the content hash. The rest is
//! presentation, like graphics styles (§10.5): two peers may differ in it without a desync.
//!
//! ```ron
//! Theme(
//!     id: "desert", name: "Desert",
//!     sky: (top: "#3c6fb5", bottom: "#f3d9a8", sun: Some((x: 0.78, y: 0.16, radius: 0.045, color: "#fff0c0"))),
//!     layers: [(shape: Mountains, color: "#d9b48a", haze: 0.45, parallax: 0.12, base_y: -40, amplitude: 260, wavelength: 520, seed: 23)],
//!     materials: { "soil": (base: "#d8b070", dark: "#9a7040", accent: "#e8cc90", crust: 5, grass: 0) },
//!     outline: "#2a1a0a", ambience: "ambience/wind", particle_tint: "#e0c090",
//!     weather: { "sandstorm": 3.0, "rain": 0.3 },
//! )
//! ```

use crate::fixed::decimal_to_fx;
use crate::validate::{Issue, Report};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;

/// Maximum parallax layers (matches the renderer's uniform array).
pub const MAX_LAYERS: usize = 8;

/// The theme ids every install ships (§6.4).
pub const SHIPPED: [&str; 8] = [
    "grassland",
    "desert",
    "arctic",
    "volcanic",
    "urban",
    "jungle",
    "alien",
    "underwater",
];

/// An sRGB colour, written `"#rrggbb"`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(transparent)]
pub struct Color(pub String);

impl Color {
    /// `0xRRGGBB`, or `None` if the text is not `#rrggbb`.
    pub fn rgb(&self) -> Option<u32> {
        let h = self.0.strip_prefix('#')?;
        if h.len() != 6 {
            return None;
        }
        u32::from_str_radix(h, 16).ok()
    }
}

/// A theme definition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Theme {
    /// Stable id, `snake_case` (`MapParams::theme`).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Sky gradient and sun.
    pub sky: Sky,
    /// Parallax layers, far → near (non-decreasing `parallax`).
    #[serde(default)]
    pub layers: Vec<Layer>,
    /// How each terrain material looks, by material name (`"soil"`, `"rock"`, …). Missing
    /// materials keep the default look.
    #[serde(default)]
    pub materials: BTreeMap<String, MaterialLook>,
    /// Terrain edge outline colour.
    pub outline: Color,
    /// Looping ambience cue (`tt-audio`).
    pub ambience: String,
    /// Music track cue, `music/<track>` (`tt_audio::music`, #408). Empty plays none.
    #[serde(default)]
    pub music: String,
    /// Tint applied to cosmetic particles (dust, debris).
    #[serde(alias = "particle_tint")]
    pub particle_tint: Color,
    /// Multipliers on scheme event weights when `themeBias` is on, by event id (missing =
    /// 1). `0` rules an event out on this theme.
    #[serde(default)]
    pub weather: BTreeMap<String, f64>,
}

/// Sky gradient and sun.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Sky {
    /// Colour at the top of the screen.
    pub top: Color,
    /// Colour at the horizon.
    pub bottom: Color,
    /// The sun (or moon, or light from the surface).
    #[serde(default)]
    pub sun: Option<Sun>,
}

/// A glowing disc fixed to the screen.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Sun {
    /// Centre, screen UV x (`0..=1`, left to right).
    pub x: f64,
    /// Centre, screen UV y (`0..=1`, top to bottom).
    pub y: f64,
    /// Radius as a share of screen height (`0..=0.5`).
    pub radius: f64,
    /// Colour.
    pub color: Color,
    /// HDR brightness (values above 1 bloom).
    #[serde(default = "three")]
    pub intensity: f64,
}

fn three() -> f64 {
    3.0
}
fn one() -> f64 {
    1.0
}

/// Silhouette generator of a parallax layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum LayerShape {
    /// Rolling hills.
    Hills,
    /// Ridged peaks.
    Mountains,
    /// Blocky city skyline.
    Skyline,
    /// Bumpy tree canopy (or kelp, coral).
    Canopy,
    /// A soft drifting cloud band.
    Clouds,
    /// Rolling hills topped by a tree line of conifers. (#576)
    Forest,
    /// Flat-topped buttes with steep sides. (#576)
    Mesas,
    /// Sand dunes: long windward slopes, steep slip faces. (#576)
    Dunes,
    /// Angular icebergs standing out of a flat sea. (#576)
    Icebergs,
    /// Thin alien needles over low ground. (#576)
    Spires,
    /// Ridged ranges with a smoking volcano cone. (#576)
    Volcano,
    /// A broken skyline: ruined towers and rubble. (#576)
    Ruins,
    /// Kelp strands swaying over a low sea bed. (#576)
    Kelp,
}

/// One parallax layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Layer {
    /// Silhouette.
    pub shape: LayerShape,
    /// Fill colour.
    pub color: Color,
    /// Aerial perspective: how far the colour is mixed towards the sky's horizon colour
    /// (`0..=1`).
    #[serde(default)]
    pub haze: f64,
    /// Opacity (`0..=1`).
    #[serde(default = "one")]
    pub opacity: f64,
    /// Scroll factor (`0` = fixed to the screen, `1` = fixed to the world).
    pub parallax: f64,
    /// Silhouette base, px from the terrain's centre (+ is down).
    #[serde(alias = "base_y")]
    pub base_y: f64,
    /// Peak height above the base, px (> 0).
    pub amplitude: f64,
    /// Horizontal feature size, px (> 0).
    pub wavelength: f64,
    /// Noise seed.
    #[serde(default)]
    pub seed: u32,
    /// Horizontal drift, px per second.
    #[serde(default)]
    pub drift: f64,
}

/// How one terrain material is drawn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MaterialLook {
    /// Main fill colour.
    pub base: Color,
    /// Shadowed / deep colour.
    pub dark: Color,
    /// Highlight colour (grass tufts, glints).
    pub accent: Color,
    /// Crust thickness at exposed edges, px.
    #[serde(default)]
    pub crust: f64,
    /// Grass-tuft amount on top edges (`0..=1`).
    #[serde(default)]
    pub grass: f64,
    /// Glow (HDR multiplier; lava).
    #[serde(default)]
    pub emissive: f64,
}

/// Validate one theme. `materials` are the known material names and `events` the loaded
/// environmental event ids.
pub fn validate_theme(t: &Theme, materials: &[&str], events: &[&str]) -> Report {
    let mut r = Report::default();
    let id = if t.id.is_empty() { "<no id>" } else { &t.id };
    let mut err = |field: String, msg: String| {
        r.errors.push(Issue {
            path: format!("{id}.{field}"),
            message: msg,
        })
    };
    let ok_id = {
        let mut c = t.id.chars();
        matches!(c.next(), Some('a'..='z')) && c.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
    };
    if !ok_id {
        err("id".into(), "must be snake_case".into());
    }
    if t.name.trim().is_empty() {
        err("name".into(), "must not be empty".into());
    }
    if t.ambience.trim().is_empty() {
        err("ambience".into(), "must not be empty".into());
    }
    let mut colour = |field: String, c: &Color| {
        if c.rgb().is_none() {
            err(field, format!("{:?} is not a #rrggbb colour", c.0));
        }
    };
    colour("sky.top".into(), &t.sky.top);
    colour("sky.bottom".into(), &t.sky.bottom);
    colour("outline".into(), &t.outline);
    colour("particleTint".into(), &t.particle_tint);
    if let Some(s) = &t.sky.sun {
        colour("sky.sun.color".into(), &s.color);
    }
    for (i, l) in t.layers.iter().enumerate() {
        colour(format!("layers[{i}].color"), &l.color);
    }
    for (k, m) in &t.materials {
        colour(format!("materials.{k}.base"), &m.base);
        colour(format!("materials.{k}.dark"), &m.dark);
        colour(format!("materials.{k}.accent"), &m.accent);
    }
    let mut range = |field: String, x: f64, lo: f64, hi: f64| {
        if !(lo..=hi).contains(&x) {
            r.errors.push(Issue {
                path: format!("{id}.{field}"),
                message: format!("{x} is outside {lo}..={hi}"),
            });
        }
    };
    if let Some(s) = &t.sky.sun {
        range("sky.sun.x".into(), s.x, 0.0, 1.0);
        range("sky.sun.y".into(), s.y, 0.0, 1.0);
        range("sky.sun.radius".into(), s.radius, 0.0, 0.5);
        range("sky.sun.intensity".into(), s.intensity, 0.0, 16.0);
    }
    let mut prev = 0.0;
    for (i, l) in t.layers.iter().enumerate() {
        range(format!("layers[{i}].haze"), l.haze, 0.0, 1.0);
        range(format!("layers[{i}].opacity"), l.opacity, 0.0, 1.0);
        range(format!("layers[{i}].parallax"), l.parallax, prev, 1.0);
        range(format!("layers[{i}].baseY"), l.base_y, -4096.0, 4096.0);
        range(format!("layers[{i}].amplitude"), l.amplitude, 1.0, 4096.0);
        range(format!("layers[{i}].wavelength"), l.wavelength, 1.0, 8192.0);
        range(format!("layers[{i}].drift"), l.drift, -500.0, 500.0);
        prev = l.parallax;
    }
    for (k, m) in &t.materials {
        range(format!("materials.{k}.crust"), m.crust, 0.0, 32.0);
        range(format!("materials.{k}.grass"), m.grass, 0.0, 1.0);
        range(format!("materials.{k}.emissive"), m.emissive, 0.0, 16.0);
    }
    for (k, w) in &t.weather {
        range(format!("weather.{k}"), *w, 0.0, 10.0);
    }
    if t.layers.len() > MAX_LAYERS {
        r.errors.push(Issue {
            path: format!("{id}.layers"),
            message: format!(
                "{} layers exceeds the maximum of {MAX_LAYERS}",
                t.layers.len()
            ),
        });
    }
    for k in t.materials.keys() {
        if !materials.contains(&k.as_str()) || k == "air" {
            r.errors.push(Issue {
                path: format!("{id}.materials.{k}"),
                message: format!("unknown material {k:?}"),
            });
        }
    }
    for k in t.weather.keys() {
        if !events.contains(&k.as_str()) {
            r.errors.push(Issue {
                path: format!("{id}.weather.{k}"),
                message: format!("unknown environmental event {k:?}"),
            });
        }
    }
    r.ok = r.errors.is_empty();
    r
}

/// The sim-visible part of a theme: its weather multipliers as [`Fx`], by event id.
pub fn resolve_weather(t: &Theme) -> Result<BTreeMap<String, Fx>, Issue> {
    t.weather
        .iter()
        .map(|(k, v)| {
            decimal_to_fx(*v)
                .map(|f| (k.clone(), f))
                .map_err(|e| Issue {
                    path: format!("{}.weather.{k}", t.id),
                    message: format!("{e:?}"),
                })
        })
        .collect()
}
