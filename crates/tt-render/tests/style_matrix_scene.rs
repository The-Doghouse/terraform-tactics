//! The scripted scene for the graphics-style screenshot matrix (§10.5, #121), shared by the
//! `style_matrix` test and example: one theme's background and palette over a generated
//! `classic_hills` map, with a blast's light, rendered in one style. Each user takes what it
//! needs (the weather gallery too, #440).
#![allow(dead_code)]

use glam::Vec2;
use tt_proto::{Fx, SimEvent, Vec2Fx};
use tt_render::background::BackgroundTheme;
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::style::GraphicsStyle;
use tt_render::terrain::TerrainPalette;
use tt_render::{FrameParams, Gpu, Renderer};

/// Every theme, by id.
pub fn themes() -> Vec<tt_content::theme::Theme> {
    let c = tt_content::load::workspace_content();
    c.themes.into_values().collect()
}

/// The theme's scene in `style` at `size`: RGBA8 rows, and any wgpu validation error.
pub fn render(
    gpu: &Gpu,
    theme: &tt_content::theme::Theme,
    style: GraphicsStyle,
    size: (u32, u32),
) -> (Vec<u8>, Option<String>) {
    render_with(gpu, theme, style, size, |_| {})
}

/// [`render`], with `prep` run on the renderer just before the frame (weather, #440).
pub fn render_with(
    gpu: &Gpu,
    theme: &tt_content::theme::Theme,
    style: GraphicsStyle,
    size: (u32, u32),
    prep: impl FnOnce(&mut Renderer),
) -> (Vec<u8>, Option<String>) {
    let params = tt_proto::MapParams {
        map_type: tt_proto::MapTypeId("classic_hills".into()),
        theme: tt_proto::ThemeId(theme.id.clone()),
        size: tt_proto::MapSize::Small,
        seed: 7,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: Fx::ZERO,
        bridges: 0,
        custom: Default::default(),
    };
    let map = tt_mapgen::generate_map(
        &tt_mapgen::Registry::standard(),
        &params,
        &tt_terrain::MaterialTable::standard(),
        &tt_mapgen::Requirements::for_match(2, 2),
    )
    .expect("map");
    let t = &map.terrain;
    let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut r = Renderer::new(gpu, CAPTURE_FORMAT, size);
    r.set_style(style);
    r.set_background(&BackgroundTheme::from_theme(theme));
    r.set_terrain(gpu, t, &TerrainPalette::from_theme(theme));
    let (w, h) = (t.width() as f32, t.height() as f32);
    let zoom = (size.0 as f32 / w).min(size.1 as f32 / h);
    let frame = FrameParams {
        camera: Camera::new(
            Vec2::new(w, h) * 0.5,
            zoom,
            Vec2::new(size.0 as f32, size.1 as f32),
        ),
        time: 0.1,
        water_level: Some(tt_render::scene::to_f32(t.water_level)),
        ..FrameParams::default()
    };
    r.lighting().on_events(
        &[SimEvent::Explosion {
            pos: Vec2Fx::from_ints(w as i32 / 2, h as i32 / 2),
            radius: Fx::from_int(40),
            shake: Fx::ZERO,
            weapon: None,
        }],
        0.05,
    );
    prep(&mut r);
    let px = render_rgba(gpu, &mut r, &frame).expect("render");
    let err = pollster::block_on(scope.pop()).map(|e| e.to_string());
    (px, err)
}

/// Luminance spread of an image: `(standard deviation, max − min)`, `0..=1`.
pub fn contrast(px: &[u8]) -> (f32, f32) {
    let lum: Vec<f32> = px
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0)
        .collect();
    let n = lum.len().max(1) as f32;
    let mean = lum.iter().sum::<f32>() / n;
    let sd = (lum.iter().map(|l| (l - mean) * (l - mean)).sum::<f32>() / n).sqrt();
    let (lo, hi) = lum
        .iter()
        .fold((1.0f32, 0.0f32), |(a, b), &l| (a.min(l), b.max(l)));
    (sd, hi - lo)
}

#[allow(dead_code)]
fn main() {}
