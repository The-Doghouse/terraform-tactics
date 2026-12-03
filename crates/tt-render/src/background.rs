//! Background pass (§10.2 step 2): sky gradient, sun glow and N parallax layers.
//!
//! A [`BackgroundTheme`] is presentation data (§6.4): sky colours plus up to
//! [`MAX_LAYERS`] procedural silhouette layers (hills, mountains, skyline, canopy, clouds).
//! All layers are drawn with **one** instanced draw call: instance `i` is a screen-wide quad
//! clipped to layer `i`'s vertical band, so empty sky above a layer costs nothing.
//!
//! Parallax: a layer with factor `p` scrolls at `p ×` camera speed and zooms by
//! `mix(viewport_h / 1080, zoom, p)`; `p = 1` is locked to the world, `p = 0` to the screen
//! (authored in virtual-1080p pixels, §10.2). Layer heights
//! are in layer pixels relative to an anchor (by default the terrain's centre, set by
//! [`crate::Renderer::set_terrain`]).
//!
//! Themes are content (`content/themes/*.ron`, §6.4): [`BackgroundTheme::from_theme`]
//! converts one. The built-ins remain as the fallback when no content is loaded (tools,
//! tests) and match the shipped files.

use bytemuck::{Pod, Zeroable};

/// Maximum parallax layers per theme (uniform array size in `background.wgsl`).
pub const MAX_LAYERS: usize = 8;

/// Procedural silhouette shape for a layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerShape {
    /// Smooth rolling fBm hills.
    Hills,
    /// Ridged, sharp-peaked mountains.
    Mountains,
    /// Blocky building skyline.
    Skyline,
    /// Bumpy tree canopy.
    Canopy,
    /// Soft drifting cloud band (alpha-blended, not a solid silhouette).
    Clouds,
}

impl LayerShape {
    const fn id(self) -> f32 {
        match self {
            LayerShape::Hills => 0.0,
            LayerShape::Mountains => 1.0,
            LayerShape::Skyline => 2.0,
            LayerShape::Canopy => 3.0,
            LayerShape::Clouds => 4.0,
        }
    }
}

/// One parallax layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParallaxLayer {
    /// Silhouette generator.
    pub shape: LayerShape,
    /// Linear RGB fill colour.
    pub color: [f32; 3],
    /// Opacity in `[0, 1]`.
    pub opacity: f32,
    /// Scroll factor in `[0, 1]`: 0 = fixed to screen, 1 = fixed to world.
    pub parallax: f32,
    /// Silhouette base (cloud band centre) in layer px relative to the anchor; +y is down.
    pub base_y: f32,
    /// Peak height above the base (cloud band half-thickness), layer px. Must be > 0.
    pub amplitude: f32,
    /// Horizontal feature size, layer px. Must be > 0.
    pub wavelength: f32,
    /// Noise seed (different seeds give different silhouettes).
    pub seed: u32,
    /// Horizontal drift in layer px per second (clouds; 0 for static layers).
    pub drift: f32,
}

/// Sky gradient, sun and parallax layers for one theme.
#[derive(Clone, Debug, PartialEq)]
pub struct BackgroundTheme {
    /// Theme id, e.g. `"grassland"` (matches `tt_proto::ThemeId`).
    pub id: String,
    /// Linear sky colour at the top of the screen.
    pub sky_top: [f32; 3],
    /// Linear sky colour at the horizon / bottom of the screen.
    pub sky_bottom: [f32; 3],
    /// Sun centre in screen UV (`(0,0)` top-left); fixed to the screen.
    pub sun_pos: [f32; 2],
    /// Sun disc radius as a fraction of screen height (0 disables the sun).
    pub sun_radius: f32,
    /// Linear sun colour (HDR; > 1 blooms once post lands).
    pub sun_color: [f32; 3],
    /// Layers ordered far → near (non-decreasing `parallax`). At most [`MAX_LAYERS`].
    pub layers: Vec<ParallaxLayer>,
}

/// Why a [`BackgroundTheme`] is unusable.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum BackgroundError {
    /// More than [`MAX_LAYERS`] layers.
    #[error("{0} layers exceeds the maximum of {MAX_LAYERS}")]
    TooManyLayers(usize),
    /// Layers must be ordered far → near so nearer layers draw on top.
    #[error("layer {0} has a smaller parallax than the layer behind it")]
    Unordered(usize),
    /// A field is outside its range.
    #[error("layer {index}: {field} out of range")]
    OutOfRange {
        /// Layer index.
        index: usize,
        /// Field name.
        field: &'static str,
    },
}

/// Theme ids with a built-in placeholder background (§6.4).
pub const BUILTIN_THEMES: [&str; 8] = [
    "grassland",
    "desert",
    "arctic",
    "volcanic",
    "urban",
    "jungle",
    "alien",
    "underwater",
];

/// sRGB hex → linear RGB.
fn lin(c: u32) -> [f32; 3] {
    let ch = |s: u32| {
        let v = ((c >> s) & 0xFF) as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    [ch(16), ch(8), ch(0)]
}

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// Compact layer constructor for the presets.
#[allow(clippy::too_many_arguments)]
fn layer(
    shape: LayerShape,
    color: [f32; 3],
    opacity: f32,
    parallax: f32,
    base_y: f32,
    amplitude: f32,
    wavelength: f32,
    seed: u32,
) -> ParallaxLayer {
    ParallaxLayer {
        shape,
        color,
        opacity,
        parallax,
        base_y,
        amplitude,
        wavelength,
        seed,
        drift: if shape == LayerShape::Clouds {
            6.0
        } else {
            0.0
        },
    }
}

impl BackgroundTheme {
    /// The built-in placeholder for `id`, or `None` if there is none.
    pub fn builtin(id: &str) -> Option<BackgroundTheme> {
        use LayerShape::*;
        // The Painted Diorama palettes (#462), mirrored by `content/themes/*.ron`:
        // sky top, horizon, sun colour, sun position, cloud, far / mid / near colours and
        // their haze, and the near plane's shape.
        type Row = (u32, u32, u32, [f32; 2], u32, [u32; 3], [f32; 3], LayerShape);
        let (top, bottom, sun, sun_pos, cloud_c, [far, mid, near], [hf, hm, hn], near_shape): Row =
            match id {
                "grassland" => (
                    0x3b6db3,
                    0xf1d9a8,
                    0xfff1c9,
                    [0.78, 0.22],
                    0xfff8ee,
                    [0x94abc6, 0x7a9e88, 0x4f7d4a],
                    [0.35, 0.2, 0.05],
                    Hills,
                ),
                "desert" => (
                    0x3d6fb3,
                    0xf7d7a0,
                    0xfff0c2,
                    [0.22, 0.26],
                    0xfff3e2,
                    [0xd9b896, 0xc99a6c, 0xa86f42],
                    [0.35, 0.2, 0.05],
                    Mountains,
                ),
                "arctic" => (
                    0x203a68,
                    0xf0c8b8,
                    0xffe0c8,
                    [0.7, 0.42],
                    0xffeee6,
                    [0x9fb5d3, 0x7f9bbf, 0xe6eef8],
                    [0.3, 0.18, 0.05],
                    Mountains,
                ),
                "volcanic" => (
                    0x1d1220,
                    0xd9612c,
                    0xffb760,
                    [0.3, 0.42],
                    0xc88a6a,
                    [0x6b3a36, 0x45282a, 0x241818],
                    [0.3, 0.15, 0.03],
                    Mountains,
                ),
                "urban" => (
                    0x3a3f63,
                    0xe8a37c,
                    0xffd2a8,
                    [0.75, 0.3],
                    0xffe6d6,
                    [0x8d7c90, 0x5f576f, 0x3e3a4a],
                    [0.3, 0.18, 0.05],
                    Skyline,
                ),
                "jungle" => (
                    0x3f7f86,
                    0xdbe7b6,
                    0xfbf3c4,
                    [0.25, 0.2],
                    0xf6fbe8,
                    [0x92b39c, 0x4f7f5e, 0x2f5a3a],
                    [0.3, 0.15, 0.04],
                    Canopy,
                ),
                "alien" => (
                    0x120f2e,
                    0x47307a,
                    0xb9fff0,
                    [0.75, 0.22],
                    0x6a5a9a,
                    [0x3c4080, 0x2a2c5c, 0x1a1a3a],
                    [0.3, 0.15, 0.04],
                    Mountains,
                ),
                "underwater" => (
                    0x0d3b5c,
                    0x43a3b2,
                    0xd8fff6,
                    [0.5, 0.06],
                    0xffffff,
                    [0x2f7689, 0x245a6c, 0x1a4050],
                    [0.3, 0.15, 0.04],
                    Canopy,
                ),
                _ => return None,
            };
        let (sky_top, sky_bottom) = (lin(top), lin(bottom));
        // Aerial perspective: far layers fade towards the horizon colour.
        let haze = |c: u32, t: f32| mix3(lin(c), sky_bottom, t);
        let cloud = haze(cloud_c, 0.35);
        let (cloud_opacity, sun_radius) = match id {
            "volcanic" => (0.55, 0.05),
            "underwater" => (0.0, 0.09),
            "alien" => (0.4, 0.07),
            _ => (0.75, 0.045),
        };
        let mut layers = Vec::with_capacity(5);
        if cloud_opacity > 0.0 {
            layers.push(layer(
                Clouds,
                cloud,
                cloud_opacity,
                0.05,
                -420.0,
                80.0,
                360.0,
                11,
            ));
        }
        layers.push(layer(
            Mountains,
            haze(far, hf),
            1.0,
            0.12,
            -40.0,
            260.0,
            520.0,
            23,
        ));
        layers.push(layer(
            Hills,
            haze(mid, hm),
            1.0,
            0.25,
            80.0,
            180.0,
            380.0,
            37,
        ));
        let near_wl = match near_shape {
            Skyline => 46.0,
            Canopy => 160.0,
            _ => 300.0,
        };
        layers.push(layer(
            near_shape,
            haze(near, hn),
            1.0,
            0.42,
            150.0,
            150.0,
            near_wl,
            41,
        ));
        Some(BackgroundTheme {
            id: BUILTIN_THEMES.iter().copied().find(|t| *t == id)?.into(),
            sky_top,
            sky_bottom,
            sun_pos,
            sun_radius,
            sun_color: lin(sun).map(|c| c * 3.0),
            layers,
        })
    }

    /// Convert a content theme (§6.4). Invalid colours (which content validation already
    /// rejects) render as magenta, so they are obvious rather than fatal.
    pub fn from_theme(t: &tt_content::theme::Theme) -> BackgroundTheme {
        use tt_content::theme::LayerShape as S;
        let c = |c: &tt_content::theme::Color| lin(c.rgb().unwrap_or(0xff00ff));
        let sky_bottom = c(&t.sky.bottom);
        let layers = t
            .layers
            .iter()
            .take(MAX_LAYERS)
            .map(|l| ParallaxLayer {
                shape: match l.shape {
                    S::Hills => LayerShape::Hills,
                    S::Mountains => LayerShape::Mountains,
                    S::Skyline => LayerShape::Skyline,
                    S::Canopy => LayerShape::Canopy,
                    S::Clouds => LayerShape::Clouds,
                },
                // Aerial perspective, mixed in linear space like the built-ins.
                color: mix3(c(&l.color), sky_bottom, l.haze as f32),
                opacity: l.opacity as f32,
                parallax: l.parallax as f32,
                base_y: l.base_y as f32,
                amplitude: l.amplitude as f32,
                wavelength: l.wavelength as f32,
                seed: l.seed,
                drift: l.drift as f32,
            })
            .collect();
        let (sun_pos, sun_radius, sun_color) = match &t.sky.sun {
            Some(s) => (
                [s.x as f32, s.y as f32],
                s.radius as f32,
                c(&s.color).map(|v| v * s.intensity as f32),
            ),
            None => ([0.0; 2], 0.0, [0.0; 3]),
        };
        BackgroundTheme {
            id: t.id.clone(),
            sky_top: c(&t.sky.top),
            sky_bottom,
            sun_pos,
            sun_radius,
            sun_color,
            layers,
        }
    }

    /// The built-in for `id`, falling back to `grassland` for unknown ids (presentation
    /// must never fail a match).
    pub fn builtin_or_default(id: &str) -> BackgroundTheme {
        Self::builtin(id).unwrap_or_else(Self::grassland)
    }

    /// The default placeholder theme.
    pub fn grassland() -> BackgroundTheme {
        Self::builtin("grassland").unwrap_or_else(|| BackgroundTheme {
            id: "grassland".into(),
            sky_top: [0.06, 0.16, 0.42],
            sky_bottom: [0.62, 0.78, 0.95],
            sun_pos: [0.0; 2],
            sun_radius: 0.0,
            sun_color: [0.0; 3],
            layers: Vec::new(),
        })
    }

    /// Check layer count, ordering and ranges.
    pub fn validate(&self) -> Result<(), BackgroundError> {
        if self.layers.len() > MAX_LAYERS {
            return Err(BackgroundError::TooManyLayers(self.layers.len()));
        }
        let mut prev = 0.0f32;
        for (index, l) in self.layers.iter().enumerate() {
            let bad = |field| Err(BackgroundError::OutOfRange { index, field });
            if !(0.0..=1.0).contains(&l.parallax) {
                return bad("parallax");
            }
            if !(0.0..=1.0).contains(&l.opacity) {
                return bad("opacity");
            }
            if l.amplitude.is_nan() || l.amplitude <= 0.0 {
                return bad("amplitude");
            }
            if l.wavelength.is_nan() || l.wavelength <= 0.0 {
                return bad("wavelength");
            }
            if !l.base_y.is_finite() || !l.drift.is_finite() {
                return bad("base_y/drift");
            }
            if l.parallax < prev {
                return Err(BackgroundError::Unordered(index));
            }
            prev = l.parallax;
        }
        Ok(())
    }

    pub(crate) fn gpu(&self, anchor: [f32; 2]) -> BackgroundUniform {
        let mut layers = [LayerGpu::zeroed(); MAX_LAYERS];
        let n = self.layers.len().min(MAX_LAYERS);
        // Snow on the peaks of mountain layers in the cold and temperate themes (#460).
        let snow = match self.id.as_str() {
            "arctic" => 1.0,
            "grassland" => 0.4,
            _ => 0.0,
        };
        for (dst, l) in layers.iter_mut().zip(&self.layers) {
            let w = if l.shape == LayerShape::Mountains {
                snow
            } else {
                0.0
            };
            *dst = LayerGpu {
                color: [l.color[0], l.color[1], l.color[2], l.opacity],
                shape: [l.shape.id(), l.parallax, l.base_y, l.amplitude],
                noise: [l.wavelength, (l.seed % 65_536) as f32, l.drift, w],
            };
        }
        BackgroundUniform {
            anchor: [anchor[0], anchor[1], n as f32, 0.0],
            sky_top: [self.sky_top[0], self.sky_top[1], self.sky_top[2], 1.0],
            sky_bottom: [
                self.sky_bottom[0],
                self.sky_bottom[1],
                self.sky_bottom[2],
                1.0,
            ],
            sun: [self.sun_pos[0], self.sun_pos[1], self.sun_radius, 0.0],
            sun_color: [self.sun_color[0], self.sun_color[1], self.sun_color[2], 1.0],
            layers,
        }
    }

    /// Number of layers actually drawn.
    pub fn layer_count(&self) -> u32 {
        self.layers.len().min(MAX_LAYERS) as u32
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct LayerGpu {
    color: [f32; 4],
    shape: [f32; 4],
    noise: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct BackgroundUniform {
    anchor: [f32; 4],
    sky_top: [f32; 4],
    sky_bottom: [f32; 4],
    sun: [f32; 4],
    sun_color: [f32; 4],
    layers: [LayerGpu; MAX_LAYERS],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_theme_is_valid() {
        for id in BUILTIN_THEMES {
            let t = BackgroundTheme::builtin(id).expect(id);
            assert_eq!(t.id, id);
            t.validate().unwrap_or_else(|e| panic!("{id}: {e}"));
            assert!(t.layer_count() >= 3, "{id}");
        }
    }

    #[test]
    fn shipped_theme_files_match_the_builtins() {
        let c = tt_content::load::workspace_content();
        let close = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 2e-3);
        for id in BUILTIN_THEMES {
            let file = BackgroundTheme::from_theme(&c.themes[id]);
            let built = BackgroundTheme::builtin(id).expect("builtin");
            file.validate().expect("valid");
            assert!(close(&file.sky_top, &built.sky_top), "{id} sky_top");
            assert!(
                close(&file.sky_bottom, &built.sky_bottom),
                "{id} sky_bottom"
            );
            assert!(close(&file.sun_color, &built.sun_color), "{id} sun");
            assert_eq!(file.layers.len(), built.layers.len(), "{id} layers");
            for (i, (a, b)) in file.layers.iter().zip(&built.layers).enumerate() {
                assert!(close(&a.color, &b.color), "{id} layer {i} colour");
                assert_eq!((a.shape, a.seed), (b.shape, b.seed), "{id} layer {i}");
                assert!(close(
                    &[
                        a.opacity,
                        a.parallax,
                        a.base_y,
                        a.amplitude,
                        a.wavelength,
                        a.drift
                    ],
                    &[
                        b.opacity,
                        b.parallax,
                        b.base_y,
                        b.amplitude,
                        b.wavelength,
                        b.drift
                    ]
                ));
            }
        }
    }

    #[test]
    fn theme_palettes_override_named_materials() {
        let c = tt_content::load::workspace_content();
        let grass = crate::terrain::TerrainPalette::grassland();
        let desert = crate::terrain::TerrainPalette::from_theme(&c.themes["desert"]);
        let soil = tt_terrain::materials::SOIL.0 as usize;
        assert_ne!(desert.looks[soil].base, grass.looks[soil].base);
        assert_eq!(
            desert.looks[soil].params[0], grass.looks[soil].params[0],
            "pattern kept"
        );
        let from_file = crate::terrain::TerrainPalette::from_theme(&c.themes["grassland"]);
        for (a, b) in from_file.looks.iter().zip(&grass.looks) {
            assert!(a
                .base
                .iter()
                .zip(&b.base)
                .all(|(x, y)| (x - y).abs() < 1e-4));
        }
    }

    #[test]
    fn unknown_theme_falls_back_to_grassland() {
        assert!(BackgroundTheme::builtin("nope").is_none());
        assert_eq!(BackgroundTheme::builtin_or_default("nope").id, "grassland");
    }

    #[test]
    fn validation_rejects_bad_layers() {
        let mut t = BackgroundTheme::grassland();
        t.layers.swap(0, 2);
        assert!(matches!(t.validate(), Err(BackgroundError::Unordered(_))));

        let mut t = BackgroundTheme::grassland();
        t.layers[0].wavelength = 0.0;
        assert!(matches!(
            t.validate(),
            Err(BackgroundError::OutOfRange {
                field: "wavelength",
                ..
            })
        ));

        let mut t = BackgroundTheme::grassland();
        let l = t.layers[0];
        t.layers = vec![l; MAX_LAYERS + 1];
        assert_eq!(t.validate(), Err(BackgroundError::TooManyLayers(9)));
    }

    #[test]
    fn uniform_layout_matches_wgsl() {
        // 5 vec4 header + 8 layers × 3 vec4, all 16-byte aligned (std140-compatible).
        assert_eq!(size_of::<BackgroundUniform>(), (5 + MAX_LAYERS * 3) * 16);
        let u = BackgroundTheme::grassland().gpu([10.0, 20.0]);
        assert_eq!(
            u.anchor[2],
            BackgroundTheme::grassland().layer_count() as f32
        );
    }
}
