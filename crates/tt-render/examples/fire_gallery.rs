//! Flames over time (#551), for review: `cargo run -p tt-render --example fire_gallery`
//! (run `cargo xtask assets` first). A patch of flames by a mole on a flat field, lit by their own
//! firelight: calm, in a wind each way, guttering out as their burn runs down, and falling.
//! Columns step through the animation. Writes `target/screenshots/fire_gallery.png`.

use glam::Vec2;
use std::path::Path;
use tt_proto::{Fx, IVec2, PlayerId, TickInput};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::lighting::fire_lights;
use tt_render::scene::{Echo, FireSnap, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::TeamSetup;
use tt_sim::World;
use tt_terrain::{materials as m, MaterialTable, Terrain};

/// One cell of the sheet, px.
const CELL: (u32, u32) = (240, 150);
/// Columns: seconds into the row.
const TIMES: [f32; 6] = [0.0, 0.1, 0.2, 0.3, 0.45, 0.6];
/// The ground's top.
const GROUND: f32 = 300.0;

/// A row: its wind, whether the flames are stuck, and their burn per column.
struct Row {
    wind: f32,
    stuck: bool,
    burn: fn(usize) -> f32,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let content = tt_content::load::workspace_content();
    let gpu = Gpu::new_headless()?;
    let world = field(&content)?;
    let rows = [
        Row {
            wind: 0.0,
            stuck: true,
            burn: |_| 1.0,
        },
        Row {
            wind: 1.0,
            stuck: true,
            burn: |_| 1.0,
        },
        Row {
            wind: -1.0,
            stuck: true,
            burn: |_| 0.8,
        },
        Row {
            wind: 0.3,
            stuck: true,
            burn: |c| 0.4 - 0.07 * c as f32,
        },
        Row {
            wind: 0.0,
            stuck: false,
            burn: |_| 1.0,
        },
    ];
    let mut sheet_rows = Vec::new();
    for row in &rows {
        let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, CELL);
        r.set_background(&BackgroundTheme::grassland());
        r.set_terrain(&gpu, &world.terrain, &TerrainPalette::grassland());
        r.load_sprites(&gpu, &root.join("assets/generated"))?;
        let mut snap = SceneSnapshot::capture(&world, &content);
        snap.wind = row.wind;
        let mut frames = Vec::new();
        let mut time = 0.0f32;
        let mut next = 0;
        while next < TIMES.len() {
            let burn = (row.burn)(next).max(0.0);
            snap.fires = (0..7)
                .map(|k| {
                    let x = 840.0 + k as f32 * 6.0 + (k % 2) as f32 * 2.0;
                    let y = if row.stuck {
                        GROUND - 2.0
                    } else {
                        GROUND - 40.0 + (k % 3) as f32 * 8.0
                    };
                    FireSnap {
                        pos: Vec2::new(x, y),
                        burn: burn * (0.8 + 0.2 * ((k * 5) % 3) as f32 / 2.0),
                        stuck: row.stuck,
                        seed: k,
                    }
                })
                .collect();
            r.lighting().set_steady(fire_lights(&snap.fires, time, 12));
            let frame = FrameParams {
                camera: Camera::new(
                    Vec2::new(872.0, GROUND - 16.0),
                    2.6,
                    Vec2::new(CELL.0 as f32, CELL.1 as f32),
                ),
                time,
                ..Default::default()
            };
            r.scene().prepare(&snap, &snap, 1.0, Echo::default(), time);
            let px = render_rgba(&gpu, &mut r, &frame)?;
            if time >= TIMES[next] - 1e-3 {
                frames.push(px);
                next += 1;
            }
            time += 1.0 / 60.0;
        }
        sheet_rows.push(frames);
    }

    let (w, h) = (
        CELL.0 * TIMES.len() as u32,
        CELL.1 * sheet_rows.len() as u32,
    );
    let mut sheet = vec![0u8; (w * h * 4) as usize];
    for (row, frames) in sheet_rows.iter().enumerate() {
        for (col, px) in frames.iter().enumerate() {
            for y in 0..CELL.1 {
                let src = (y * CELL.0 * 4) as usize;
                let dst = (((row as u32 * CELL.1 + y) * w + col as u32 * CELL.0) * 4) as usize;
                sheet[dst..dst + (CELL.0 * 4) as usize]
                    .copy_from_slice(&px[src..src + (CELL.0 * 4) as usize]);
            }
        }
    }
    let path = root.join("target/screenshots/fire_gallery.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}

/// A flat field with two moles, one beside the flames for scale, landed.
fn field(content: &tt_sim::Content) -> Result<World, Box<dyn std::error::Error>> {
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    for x in 0..1024 {
        for y in GROUND as i32..512 {
            t.set(x, y, m::SOIL);
        }
    }
    t.finish_tick();
    let mut world = World::with_terrain(4, content, t);
    let teams = [0, 1].map(|p| TeamSetup {
        player: PlayerId(p),
        worms: 1,
    });
    world
        .setup_match(
            &teams,
            &[IVec2::new(150, 290), IVec2::new(900, 290)],
            Fx::from_int(100),
        )
        .map_err(|e| format!("{e:?}"))?;
    for _ in 0..90 {
        world.step(&TickInput::empty(world.tick, 2), content);
        world.events.drain().for_each(drop);
    }
    Ok(world)
}
