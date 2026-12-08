//! Air strikes delivered by plane (#662), for review: `cargo run -p tt-render --example
//! strike_gallery [-- WEAPON]` (run `cargo xtask assets` first). A real match calls in the
//! strike (default the carpet bomb) on a mole; the plane flies in, lets its load go as it
//! passes and flies on. The sim steps tick by tick, its events fed to the renderer as the app
//! does. Writes `target/screenshots/strike_gallery-<weapon>.png`.

use glam::Vec2;
use std::path::Path;
use tt_proto::{Buttons, Command, Fx, IVec2, PlayerId, PlayerInput, SimEvent, TickInput};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::scene::{Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::TeamSetup;
use tt_sim::World;
use tt_terrain::{materials as m, MaterialTable, Terrain};

/// One cell of the sheet, px.
const CELL: (u32, u32) = (480, 300);
/// Ticks after the call for each cell.
const TICKS: [u32; 12] = [2, 40, 80, 100, 115, 130, 150, 175, 205, 250, 320, 420];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let weapon = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "carpet_bomb".into());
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

    let wid = content.weapons.id_of(&weapon).ok_or("no such weapon")?;
    world.turn.turn_number = 40; // past every strike's opening delay
    let me = world.active.map_or(0, |a| a.player.0 as usize);
    let input = |world: &mut World, command: Option<Command>| {
        let mut i = TickInput::empty(world.tick, 2);
        i.players[me] = PlayerInput {
            buttons: Buttons::empty(),
            command,
        };
        world.step(&i, &content);
    };
    input(&mut world, Some(Command::SelectWeapon { weapon: wid }));
    world.events.drain().for_each(drop);
    let target = IVec2::new(640, 326);
    let mut prev = SceneSnapshot::capture(&world, &content);
    let mut frames = Vec::new();
    let mut time = 0.0f32;
    for tick in 0..=*TICKS.last().unwrap_or(&0) {
        let command = (tick == 0).then_some(Command::Target { at: target });
        input(&mut world, command);
        let events: Vec<SimEvent> = world.events.drain().collect();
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
                Vec2::new(600.0, 110.0),
                0.75,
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
    let path = root.join(format!("target/screenshots/strike_gallery-{weapon}.png"));
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}

/// Rolling ground at y ≈ 330 on a 1280 × 512 map, a mole on each side.
fn scene(content: &tt_sim::Content) -> Result<World, Box<dyn std::error::Error>> {
    let mut t = Terrain::new(1280, 512, &MaterialTable::standard());
    for x in 0..1280 {
        let top = 330 + ((x as f32 / 90.0).sin() * 12.0) as i32;
        for y in top..512 {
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
            &[IVec2::new(300, 310), IVec2::new(660, 310)],
            Fx::from_int(100),
        )
        .map_err(|e| format!("{e:?}"))?;
    for _ in 0..90 {
        world.step(&TickInput::empty(world.tick, 2), content);
        world.events.drain().for_each(drop);
    }
    Ok(world)
}
