//! The sea reacting (#515), for review: `cargo run -p tt-render --example wave_gallery`
//! (run `cargo xtask assets` first). A heavy splash lands in the sea near the shore; a
//! frame every [`EVERY`] seconds shows the crater, the crown, rings spreading both ways and
//! coming back off the shore, then the calm. Writes `target/screenshots/wave_gallery.png`.

use glam::Vec2;
use std::path::Path;
use tt_proto::{Fx, MapParams, MapSize, MapTypeId, SimEvent, ThemeId, Vec2Fx};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::scene::{Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::{MapRequirements, World};

const CELL: (u32, u32) = (480, 270);
const COLS: u32 = 4;
const FRAMES: [f32; 8] = [0.0, 0.08, 0.2, 0.4, 0.7, 1.1, 1.8, 3.5];
const ZOOM: f32 = 1.4;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (content, _) = tt_content::load::load_dir(&root.join("content"))?;
    let map = MapParams {
        map_type: MapTypeId("multi_island".into()),
        theme: ThemeId("grassland".into()),
        size: MapSize::Small,
        seed: 3,
        water_level: Fx::from_ratio(1, 5),
        cavern: false,
        object_density: Fx::ZERO,
        bridges: 0,
        custom: Default::default(),
    };
    let (world, _) = World::generate(3, &content, &map, &MapRequirements::for_match(2, 1))?;
    let t = &world.terrain;
    let sea = tt_render::scene::to_f32(t.water_level);
    // Open sea next to a shore: the first open column at the waterline, then 120 px in.
    let y = sea as i32 + 1;
    let shore = (0..t.width() as i32 - 200)
        .find(|&x| !t.is_solid(x, y) && (x + 1..x + 200).all(|x| !t.is_solid(x, y)))
        .ok_or_else(|| format!("no open sea at y {y} (height {})", t.height()))?;
    let at = Vec2::new(shore as f32 + 120.0, sea);

    let gpu = Gpu::new_headless()?;
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, CELL);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(&gpu, t, &TerrainPalette::grassland());
    r.load_sprites(&gpu, &root.join("assets/generated"))?;
    let snap = SceneSnapshot::capture(&world, &content);
    let cam = Camera::new(
        at - Vec2::new(0.0, 30.0),
        ZOOM,
        Vec2::new(CELL.0 as f32, CELL.1 as f32),
    );
    let mut frames = Vec::new();
    let mut next = 0;
    let mut time = 0.0f32;
    let splash = [SimEvent::Splash {
        pos: Vec2Fx::from_ints(at.x as i32, at.y as i32),
        strength: Fx::ONE,
    }];
    r.scene().state.read_terrain(&[], t);
    while next < FRAMES.len() {
        if time == 0.0 {
            r.scene().state.on_events(&splash);
        }
        r.scene().prepare(&snap, &snap, 1.0, Echo::default(), time);
        if time + 1e-4 >= FRAMES[next] {
            let frame = FrameParams {
                camera: cam,
                time,
                water_level: Some(sea),
                ..Default::default()
            };
            frames.push(render_rgba(&gpu, &mut r, &frame)?);
            next += 1;
        }
        time += 1.0 / 60.0;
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
    let out = root.join("target/screenshots/wave_gallery.png");
    std::fs::create_dir_all(out.parent().ok_or("path")?)?;
    let file = std::io::BufWriter::new(std::fs::File::create(&out)?);
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", out.display());
    Ok(())
}
