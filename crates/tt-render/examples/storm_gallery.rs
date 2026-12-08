//! The sudden-death storm (#695), for review: `cargo run -p tt-render --example
//! storm_gallery` (run `cargo xtask assets` first). The storm closes in on a small map
//! over four steps, each shown at its edge a moment after it moves. Writes
//! `target/screenshots/storm_gallery.png`.

use glam::Vec2;
use std::path::Path;
use tt_proto::{Fx, MapParams, MapSize, MapTypeId, ThemeId};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::scene::{Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::{MapRequirements, World};

const CELL: (u32, u32) = (640, 360);
const COLS: u32 = 2;
const STEPS: [f32; 4] = [120.0, 260.0, 420.0, 560.0];
const ZOOM: f32 = 0.9;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (content, _) = tt_content::load::load_dir(&root.join("content"))?;
    let map = MapParams {
        map_type: MapTypeId("wildlands".into()),
        theme: ThemeId("grassland".into()),
        size: MapSize::Small,
        seed: 4,
        water_level: Fx::from_ratio(1, 5),
        cavern: false,
        object_density: Fx::ZERO,
        bridges: 0,
        custom: Default::default(),
    };
    let (world, _) = World::generate(3, &content, &map, &MapRequirements::for_match(2, 1))?;
    let t = &world.terrain;
    let sea = tt_render::scene::to_f32(t.water_level);
    let gpu = Gpu::new_headless()?;
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, CELL);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(&gpu, t, &TerrainPalette::grassland());
    r.load_sprites(&gpu, &root.join("assets/generated"))?;
    r.scene().state.read_terrain(&[], t);
    let mut snap = SceneSnapshot::capture(&world, &content);
    let mut frames = Vec::new();
    let mut time = 0.0f32;
    for edge in STEPS {
        snap.turn.storm_px = edge;
        // Let it ease in, then look along its edge.
        for _ in 0..150 {
            r.scene().prepare(&snap, &snap, 1.0, Echo::default(), time);
            time += 1.0 / 60.0;
        }
        let cam = Camera::new(
            Vec2::new(edge, t.height() as f32 * 0.55),
            ZOOM,
            Vec2::new(CELL.0 as f32, CELL.1 as f32),
        );
        let frame = FrameParams {
            camera: cam,
            time,
            water_level: Some(sea),
            ..Default::default()
        };
        frames.push(render_rgba(&gpu, &mut r, &frame)?);
    }
    let rows = (frames.len() as u32).div_ceil(COLS);
    let (w, h) = (CELL.0 * COLS, CELL.1 * rows);
    let mut sheet = vec![0u8; (w * h * 4) as usize];
    for (i, f) in frames.iter().enumerate() {
        let (cx, cy) = ((i as u32 % COLS) * CELL.0, (i as u32 / COLS) * CELL.1);
        for row in 0..CELL.1 {
            let src = (row * CELL.0 * 4) as usize;
            let dst = (((cy + row) * w + cx) * 4) as usize;
            sheet[dst..dst + (CELL.0 * 4) as usize]
                .copy_from_slice(&f[src..src + (CELL.0 * 4) as usize]);
        }
    }
    let out = root.join("target/screenshots/storm_gallery.png");
    std::fs::create_dir_all(out.parent().ok_or("path")?)?;
    let file = std::io::BufWriter::new(std::fs::File::create(&out)?);
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", out.display());
    Ok(())
}
