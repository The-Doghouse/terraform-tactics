//! Granular ground (#521), for review: `cargo run -p tt-render --example sand_gallery` (run
//! `cargo xtask assets` first). A desert dune on rock with a mole on its crest; a bazooka
//! blast in its flank. The real sim steps tick by tick, its events fed to the renderer as
//! the app does: the crater's walls pour back in, grains trickling and dust hanging, the mole
//! sliding down with the sand. Writes `target/screenshots/sand_gallery.png`.

use glam::Vec2;
use std::path::Path;
use tt_proto::{DamageSource, Fx, IVec2, PlayerId, SimEvent, TickInput, Vec2Fx};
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
const TICKS: [u32; 12] = [1, 10, 20, 30, 45, 60, 80, 100, 130, 170, 230, 320];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let content = tt_content::load::workspace_content();
    let gpu = Gpu::new_headless()?;
    let mut world = scene(&content)?;
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, CELL);
    let desert = content.themes.get("desert").ok_or("desert")?;
    r.set_background(&BackgroundTheme::from_theme(desert));
    r.set_terrain(&gpu, &world.terrain, &TerrainPalette::from_theme(desert));
    let dirs =
        tt_render::style::GraphicsStyle::default().atlas_dirs(&root.join("assets/generated"));
    r.load_sprites_with(&gpu, &mut |name: &str| {
        let found = dirs.iter().map(|d| d.join(name)).find(|p| p.exists());
        std::fs::read(found.unwrap_or_else(|| dirs[dirs.len() - 1].join(name)))
    })?;
    r.set_weapons(&content);

    // The blast in the dune's flank.
    let bazooka = content.weapons.id_of("bazooka").ok_or("bazooka")?;
    let spec = content
        .weapons
        .get(bazooka)
        .and_then(|w| {
            w.effects.iter().find_map(|e| match e {
                tt_content::weapon::EffectSpec::Explosion(x) => Some(x.clone()),
                _ => None,
            })
        })
        .ok_or("explosion")?;
    tt_sim::projectile::explode(
        &mut world,
        Vec2Fx::from_ints(430, 260),
        &spec,
        DamageSource::Weapon {
            weapon: bazooka,
            by: None,
        },
        None,
    );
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
            if matches!(e, SimEvent::Damaged { .. }) {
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
                Vec2::new(470.0, 250.0),
                1.3,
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
    let path = root.join("target/screenshots/sand_gallery.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}

/// Rock under a sand dune rising to y = 200 at x = 480; a mole on its crest and one far off.
fn scene(content: &tt_sim::Content) -> Result<World, Box<dyn std::error::Error>> {
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    for x in 0..1024i32 {
        let top = 200 + (x - 480).abs() * 2 / 5;
        for y in top.min(360)..512 {
            t.set(x, y, if y < 330 { m::SAND } else { m::ROCK });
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
            &[IVec2::new(470, 195), IVec2::new(900, 300)],
            Fx::from_int(100),
        )
        .map_err(|e| format!("{e:?}"))?;
    for (team, x, y) in [(0, 470, 190), (1, 900, 300)] {
        let id = world.teams[team].worms[0];
        if let Some(w) = world.worms.get_mut(id) {
            w.pos = Vec2Fx::from_ints(x, y);
        }
    }
    for _ in 0..40 {
        world.step(&TickInput::empty(world.tick, 2), content);
        world.events.drain().for_each(drop);
    }
    Ok(world)
}
