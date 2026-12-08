//! Lava and the sea (#515), for review: `cargo run -p tt-render --example sink_gallery`
//! (run `cargo xtask assets` first). A mole drops into a lava pool (heavy glowing blobs,
//! embers, a cooling crust) while a barrel and a mine drop into the sea beside it (a splash,
//! then they sink as ghosts, rocking and fading, trailing bubbles). The real sim steps tick
//! by tick, its events fed to the renderer. Writes `target/screenshots/sink_gallery.png`.

use glam::Vec2;
use std::path::Path;
use tt_proto::{Fx, IVec2, PlayerId, SimEvent, TickInput, Vec2Fx};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::scene::{Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::TeamSetup;
use tt_sim::World;
use tt_terrain::{materials as m, MaterialTable, Terrain};

/// One cell of the sheet, px.
const CELL: (u32, u32) = (420, 280);
/// Ticks after the blast for each cell.
const TICKS: [u32; 12] = [20, 30, 36, 40, 44, 50, 60, 75, 95, 125, 170, 230];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let content = tt_content::load::workspace_content();
    let gpu = Gpu::new_headless()?;
    let mut world = scene(&content)?;
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, CELL);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(&gpu, &world.terrain, &TerrainPalette::grassland());
    let dirs =
        tt_render::style::GraphicsStyle::default().atlas_dirs(&root.join("assets/generated"));
    r.load_sprites_with(&gpu, &mut |name: &str| {
        let found = dirs.iter().map(|d| d.join(name)).find(|p| p.exists());
        std::fs::read(found.unwrap_or_else(|| dirs[dirs.len() - 1].join(name)))
    })?;
    r.set_weapons(&content);

    let mut prev = SceneSnapshot::capture(&world, &content);
    let mut frames = Vec::new();
    let mut time = 0.0f32;
    let mut log = Vec::new();
    for tick in 0..=*TICKS.last().unwrap_or(&0) {
        if tick > 0 {
            world.step(&TickInput::empty(world.tick, 2), &content);
        }
        let events: Vec<SimEvent> = world.events.drain().collect();
        for e in &events {
            if matches!(e, SimEvent::DebrisLanded { .. } | SimEvent::Damaged { .. }) {
                log.push(format!("tick {tick}: {e:?}"));
            }
        }
        r.lighting().on_events(&events, time);
        r.scar(&events, Some(time));
        r.scene().state.read_terrain(&events, &world.terrain);
        r.scene().state.on_events(&events);
        r.sync_terrain(&gpu, &world.terrain);
        let snap = SceneSnapshot::capture(&world, &content);
        r.scene().prepare(&prev, &snap, 1.0, Echo::default(), time);
        prev = snap;
        let frame = FrameParams {
            camera: Camera::new(
                Vec2::new(480.0, 240.0),
                1.0,
                Vec2::new(CELL.0 as f32, CELL.1 as f32),
            ),
            time,
            ..Default::default()
        };
        let px = render_rgba(&gpu, &mut r, &frame)?;
        if TICKS.contains(&tick) {
            frames.push(px);
        }
        time += 1.0 / 60.0;
    }
    for l in &log {
        println!("{l}");
    }
    let cols = 4u32;
    let rows = (frames.len() as u32).div_ceil(cols);
    let (w, h) = (CELL.0 * cols, CELL.1 * rows);
    let mut sheet = vec![0u8; (w * h * 4) as usize];
    for (i, px) in frames.iter().enumerate() {
        let (col, row) = (i as u32 % cols, i as u32 / cols);
        for y in 0..CELL.1 {
            let src = (y * CELL.0 * 4) as usize;
            let dst = (((row * CELL.1 + y) * w + col * CELL.0) * 4) as usize;
            sheet[dst..dst + (CELL.0 * 4) as usize]
                .copy_from_slice(&px[src..src + (CELL.0 * 4) as usize]);
        }
    }
    let path = root.join("target/screenshots/sink_gallery.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}

/// Rock with a lava pool at x 340–440 (surface y 250) and the sea to the right of x 500
/// (level 300); a mole above the lava, a barrel and a mine above the sea.
fn scene(content: &tt_sim::Content) -> Result<World, Box<dyn std::error::Error>> {
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    for x in 0..1024 {
        let floor = if x < 500 { 250 } else { 420 };
        for y in floor..512 {
            let lava = (340..440).contains(&x) && y < 290;
            t.set(
                x,
                y,
                if lava {
                    m::LAVA
                } else if y < floor + 4 {
                    m::SOIL
                } else {
                    m::ROCK
                },
            );
        }
    }
    t.water_level = Fx::from_int(300);
    t.finish_tick();
    let mut world = World::with_terrain(4, content, t);
    let teams = [0, 1].map(|p| TeamSetup {
        player: PlayerId(p),
        worms: 1,
    });
    world
        .setup_match(
            &teams,
            &[IVec2::new(150, 240), IVec2::new(200, 240)],
            Fx::from_int(100),
        )
        .map_err(|e| format!("{e:?}"))?;
    for _ in 0..30 {
        world.step(&TickInput::empty(world.tick, 2), content);
        world.events.drain().for_each(drop);
    }
    // Drop one mole over the lava, and a barrel and a mine over the sea.
    if let Some((_, w)) = world.worms.iter_mut().next() {
        w.pos = Vec2Fx::from_ints(390, 150);
        w.vel = Vec2Fx::ZERO;
        w.motion.mode = tt_sim::worm::MovementMode::Air;
    }
    let blast = content
        .weapons
        .id_of("barrel_blast")
        .ok_or("barrel_blast")?;
    let mine = content.weapons.id_of("mine_blast").ok_or("mine_blast")?;
    world.spawn_object(
        tt_content::weapon::EntityKind::Barrel,
        Vec2Fx::from_ints(560, 230),
        Vec2Fx::ZERO,
        blast,
        true,
        None,
    );
    world.spawn_object(
        tt_content::weapon::EntityKind::Mine,
        Vec2Fx::from_ints(610, 220),
        Vec2Fx::ZERO,
        mine,
        true,
        None,
    );
    Ok(world)
}
