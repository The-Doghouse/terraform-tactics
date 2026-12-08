//! Team hats (#518), for review: `cargo run -p tt-render --example hat_gallery` (run
//! `cargo xtask assets` first). One mole wears each hat in turn: facing right at rest,
//! facing left, then mid-dance (the head turns and bobs, and the hat with it). Writes
//! `target/screenshots/hat_gallery.png`.

use glam::Vec2;
use std::path::Path;
use tt_proto::{Fx, IVec2, PlayerId};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::rig::Reaction;
use tt_render::scene::{hat_region, Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::TeamSetup;
use tt_sim::World;
use tt_terrain::{materials as m, MaterialTable, Terrain};

/// One cell of the sheet, px.
const CELL: (u32, u32) = (150, 150);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let content = tt_content::load::workspace_content();
    let gpu = Gpu::new_headless()?;
    let mut t = Terrain::new(512, 512, &MaterialTable::standard());
    for x in 0..512 {
        for y in 300..512 {
            t.set(x, y, m::SOIL);
        }
    }
    t.finish_tick();
    let mut world = World::with_terrain(4, &content, t);
    let teams = [0, 1].map(|p| TeamSetup {
        player: PlayerId(p),
        worms: 1,
    });
    world
        .setup_match(
            &teams,
            &[IVec2::new(250, 294), IVec2::new(450, 294)],
            Fx::from_int(100),
        )
        .map_err(|e| format!("{e:?}"))?;
    // Spawns are shuffled: put the hat-wearer in view and the other mole well away.
    for (team, x) in [(0, 250), (1, 450)] {
        let id = world.teams[team].worms[0];
        if let Some(w) = world.worms.get_mut(id) {
            w.pos = tt_proto::Vec2Fx::from_ints(x, 290);
        }
    }
    for _ in 0..60 {
        world.step(&tt_proto::TickInput::empty(world.tick, 2), &content);
        world.events.drain().for_each(drop);
    }
    let palette = world.teams[0].palette_index;
    let hats = tt_content::team::HATS;
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, CELL);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(&gpu, &world.terrain, &TerrainPalette::grassland());
    // `-- pixel8` (or another style) loads that style's atlas.
    let style = std::env::args().nth(1);
    let base = root.join("assets/generated");
    let dir = style.as_ref().map_or(base.clone(), |s| base.join(s));
    // The style's own files first, the rest from classic.
    r.load_sprites_with(&gpu, &mut |name: &str| {
        std::fs::read(dir.join(name)).or_else(|_| std::fs::read(base.join(name)))
    })?;
    if let Some(s) = style
        .as_deref()
        .and_then(|s| tt_render::style::GraphicsStyle::from_id(s, [1.0, 0.8, 0.6]))
    {
        r.set_style(s);
    }
    let base = SceneSnapshot::capture(&world, &content);
    let mut time = 0.0f32;
    let mut rows: Vec<Vec<Vec<u8>>> = vec![Vec::new(); 3];
    for hat in hats {
        for (row, cells) in rows.iter_mut().enumerate() {
            let mut snap = base.clone();
            if let Some(t) = snap.teams.iter_mut().find(|t| t.palette == palette) {
                t.hat = hat_region(hat);
            }
            if row == 1 {
                for w in snap.worms.iter_mut().filter(|w| w.palette == palette) {
                    w.facing = -w.facing;
                }
            }
            if row == 2 {
                r.scene().state.emote(palette, Reaction::EMOTES[3]);
            }
            let settle = if row == 2 { 0.7 } else { 0.4 };
            let t0 = time;
            let mut px = Vec::new();
            while time - t0 < settle {
                let frame = FrameParams {
                    camera: Camera::new(
                        Vec2::new(250.0, 282.0),
                        4.5,
                        Vec2::new(CELL.0 as f32, CELL.1 as f32),
                    ),
                    time,
                    ..Default::default()
                };
                r.scene().prepare(&snap, &snap, 1.0, Echo::default(), time);
                px = render_rgba(&gpu, &mut r, &frame)?;
                time += 1.0 / 60.0;
            }
            cells.push(px);
        }
        time += 3.0;
    }
    let cols = hats.len() as u32;
    let (w, h) = (CELL.0 * cols, CELL.1 * rows.len() as u32);
    let mut sheet = vec![0u8; (w * h * 4) as usize];
    for (row, frames) in rows.iter().enumerate() {
        for (col, px) in frames.iter().enumerate() {
            for y in 0..CELL.1 {
                let src = (y * CELL.0 * 4) as usize;
                let dst = (((row as u32 * CELL.1 + y) * w + col as u32 * CELL.0) * 4) as usize;
                sheet[dst..dst + (CELL.0 * 4) as usize]
                    .copy_from_slice(&px[src..src + (CELL.0 * 4) as usize]);
            }
        }
    }
    let path = root.join("target/screenshots/hat_gallery.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}
