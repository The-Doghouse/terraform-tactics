//! `cargo run -p tt-render --example structure_gallery --release [-- SEED]`: every theme's
//! structures (#649) close up, one PNG per structure with its facade closed (left) and
//! open (right), in `target/screenshots/structure-<theme>-<n>.png`, for review.

use glam::Vec2;
use tt_proto::{Fx, MapParams, MapSize, MapTypeId, ThemeId};
use tt_render::background::BackgroundTheme;
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::style::GraphicsStyle;
use tt_render::terrain::TerrainPalette;
use tt_render::{FrameParams, Gpu, Renderer};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let seed: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let content = tt_content::load::workspace_content();
    let gpu = Gpu::new_headless()?;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/screenshots");
    std::fs::create_dir_all(&dir)?;
    let (cw, ch) = (640u32, 400u32);
    for theme in content.themes.values() {
        let params = MapParams {
            map_type: MapTypeId("wildlands".into()),
            theme: ThemeId(theme.id.clone()),
            size: MapSize::Medium,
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
        let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, (cw, ch));
        r.set_style(GraphicsStyle::Classic);
        r.set_background(&BackgroundTheme::from_theme(theme));
        r.set_background_anchor(Vec2::new(t.width() as f32 * 0.5, t.height() as f32));
        r.set_terrain(&gpu, t, &TerrainPalette::from_theme(theme));
        for (n, s) in map.structures.iter().enumerate() {
            let mut sheet = vec![0u8; (cw * 2 * ch * 4) as usize];
            let lo = Vec2::new(s.bounds.min.x as f32, s.bounds.min.y as f32);
            let hi = Vec2::new(s.bounds.max.x as f32, s.bounds.max.y as f32);
            let centre = (lo + hi) * 0.5;
            let zoom = (cw as f32 / (hi.x - lo.x + 80.0)).min(ch as f32 / (hi.y - lo.y + 60.0));
            for (half, hide) in [(0u32, 1.0f32), (1, 0.0)] {
                r.scene().state.set_structures(&map.structures);
                for room in &mut r.scene().state.veils.rooms {
                    room.hide = hide;
                }
                let frame = FrameParams {
                    camera: Camera::new(centre, zoom, Vec2::new(cw as f32, ch as f32)),
                    time: 0.1,
                    water_level: Some(tt_render::scene::to_f32(t.water_level)),
                    ..FrameParams::default()
                };
                let px = render_rgba(&gpu, &mut r, &frame)?;
                for y in 0..ch {
                    let src = (y * cw * 4) as usize;
                    let dst = ((y * cw * 2 + half * cw) * 4) as usize;
                    sheet[dst..dst + (cw * 4) as usize]
                        .copy_from_slice(&px[src..src + (cw * 4) as usize]);
                }
            }
            let path = dir.join(format!("structure-{}-{n}.png", theme.id));
            let mut enc = png::Encoder::new(
                std::io::BufWriter::new(std::fs::File::create(&path)?),
                cw * 2,
                ch,
            );
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()?.write_image_data(&sheet)?;
            println!("{} {:?}", path.display(), s.kind);
        }
    }
    Ok(())
}
