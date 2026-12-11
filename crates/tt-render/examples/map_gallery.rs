//! `cargo run -p tt-render --example map_gallery --release [-- TYPE [SEEDS] [SIZE] [THEME]]`: whole
//! generated maps rendered in the classic style with their theme's sky, terrain and sea
//! (#469), one PNG per theme and seed in `target/screenshots/map-<type>-<theme>-<seed>.png`,
//! for reviewing map generation. `TYPE` defaults to `wildlands`, `SEEDS` to `1..=2`, `SIZE`
//! to `medium`; a fourth argument renders only that theme.

use glam::Vec2;
use tt_proto::{Fx, MapParams, MapSize, MapTypeId, ThemeId};
use tt_render::background::BackgroundTheme;
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::style::GraphicsStyle;
use tt_render::terrain::TerrainPalette;
use tt_render::{FrameParams, Gpu, Renderer};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let map_type = args.first().cloned().unwrap_or_else(|| "wildlands".into());
    let seeds: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(2);
    let size = match args.get(2).map(String::as_str) {
        Some("small") => MapSize::Small,
        Some("large") => MapSize::Large,
        Some("huge") => MapSize::Huge,
        _ => MapSize::Medium,
    };
    let content = tt_content::load::workspace_content();
    let gpu = Gpu::new_headless()?;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/screenshots");
    std::fs::create_dir_all(&dir)?;
    let only = args.get(3).cloned();
    for theme in content.themes.values() {
        if only.as_ref().is_some_and(|t| *t != theme.id) {
            continue;
        }
        for seed in 1..=seeds {
            let params = MapParams {
                map_type: MapTypeId(map_type.clone()),
                theme: ThemeId(theme.id.clone()),
                size,
                seed,
                water_level: Fx::from_ratio(1, 10),
                cavern: false,
                object_density: Fx::from_ratio(3, 10),
                bridges: 0,
                custom: Default::default(),
            };
            let map = tt_mapgen::generate_map(
                &tt_mapgen::Registry::standard(),
                &params,
                &tt_terrain::MaterialTable::standard(),
                &tt_mapgen::Requirements::for_match(4, 4),
            )?;
            let t = &map.terrain;
            let (w, h) = (t.width() as f32, t.height() as f32);
            let out = (1920u32, (1920.0 * h / w).round() as u32);
            let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, out);
            r.set_style(GraphicsStyle::Classic);
            r.set_background(&BackgroundTheme::from_theme(theme));
            r.set_background_anchor(Vec2::new(w * 0.5, h));
            r.set_terrain(&gpu, t, &TerrainPalette::from_theme(theme));
            r.scene().state.set_structures(&map.structures);
            let frame = FrameParams {
                camera: Camera::new(
                    Vec2::new(w, h) * 0.5,
                    out.0 as f32 / w,
                    Vec2::new(out.0 as f32, out.1 as f32),
                ),
                time: 0.1,
                water_level: Some(tt_render::scene::to_f32(t.water_level)),
                ..FrameParams::default()
            };
            let px = render_rgba(&gpu, &mut r, &frame)?;
            let path = dir.join(format!("map-{map_type}-{}-{seed}.png", theme.id));
            let mut enc = png::Encoder::new(
                std::io::BufWriter::new(std::fs::File::create(&path)?),
                out.0,
                out.1,
            );
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()?.write_image_data(&px)?;
            println!(
                "{} ({} attempts{})",
                path.display(),
                map.stats.attempts,
                if map.stats.fell_back {
                    ", FELL BACK"
                } else {
                    ""
                }
            );
        }
    }
    Ok(())
}
