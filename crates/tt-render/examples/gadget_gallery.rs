//! Gadgets in the world (#600), for review: `cargo run -p tt-render --example gadget_gallery`
//! (run `cargo xtask assets` first). A mole on a hillside with mines, a barrel and lit
//! dynamite around it, at play size; a grenade then throws them about, so the sheet shows
//! them lying on the slope, their lights and fuse, and tumbling.
//! Writes `target/screenshots/gadget_gallery.png`, one frame every [`EVERY`] ticks.

use glam::Vec2;
use std::path::Path;
use tt_content::weapon::EntityKind;
use tt_fixed::Vec2Fx;
use tt_proto::{Fx, MapParams, MapSize, MapTypeId, PlayerId, ThemeId, TickInput};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::scene::{to_f32, Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::TeamSetup;
use tt_sim::{MapRequirements, World};

/// One cell of the sheet, px.
const CELL: (u32, u32) = (320, 200);
/// Columns per row.
const COLS: u32 = 6;
/// Rows.
const ROWS: u32 = 5;
/// Ticks between frames.
const EVERY: u64 = 12;
/// Camera zoom: a mole about a fifth of the cell's height, as at play zoom on a laptop.
const ZOOM: f32 = 2.2;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let content = tt_content::load::workspace_content();
    let map = MapParams {
        map_type: MapTypeId("classic_hills".into()),
        theme: ThemeId("grassland".into()),
        size: MapSize::Small,
        seed: 4,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: Fx::ZERO,
        bridges: 0,
        custom: Default::default(),
    };
    let (mut world, spawns) =
        World::generate(4, &content, &map, &MapRequirements::for_match(2, 1))?;
    let teams = [0, 1].map(|p| TeamSetup {
        player: PlayerId(p),
        worms: 1,
    });
    world
        .setup_match(&teams, &spawns, Fx::from_int(100))
        .map_err(|e| format!("{e:?}"))?;
    let me = world
        .worms
        .iter()
        .next()
        .map(|(_, w)| w.pos)
        .ok_or("mole")?;
    let (mx, my) = (me.x.floor_int() as i32, me.y.floor_int() as i32);
    // Dropped a little above the ground at `dx` from the mole, to land on the slope.
    let above = |world: &World, dx: i32| {
        let x = mx + dx;
        let ground = (my - 60..my + 120)
            .find(|&y| world.terrain.is_solid(x, y))
            .unwrap_or(my);
        Vec2Fx::from_ints(x, ground - 14)
    };
    let mine_blast = content.weapons.id_of("mine_blast").ok_or("mine_blast")?;
    let barrel_blast = content
        .weapons
        .id_of("barrel_blast")
        .ok_or("barrel_blast")?;
    for dx in [-46, 34] {
        let p = above(&world, dx);
        world.spawn_object(EntityKind::Mine, p, Vec2Fx::ZERO, mine_blast, true, None);
    }
    // One right by the mole: it senses it and its fuse burns (fast blinking).
    let p = above(&world, 14);
    world.spawn_object(EntityKind::Mine, p, Vec2Fx::ZERO, mine_blast, true, None);
    let p = above(&world, 60);
    world.spawn_object(
        EntityKind::Barrel,
        p,
        Vec2Fx::ZERO,
        barrel_blast,
        true,
        None,
    );
    let dynamite = content.weapons.id_of("dynamite").ok_or("dynamite")?;
    let p = above(&world, -22);
    world.spawn_projectile(&content, dynamite, p, Vec2Fx::ZERO, None, Some(300));
    let grenade = content.weapons.id_of("grenade").ok_or("grenade")?;

    let gpu = Gpu::new_headless()?;
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, CELL);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(&gpu, &world.terrain, &TerrainPalette::grassland());
    r.load_sprites(&gpu, &root.join("assets/generated"))?;
    r.set_weapons(&content);

    let centre = Vec2::new(to_f32(me.x) + 8.0, to_f32(me.y) - 6.0);
    let mut frames = Vec::new();
    let mut prev = SceneSnapshot::capture(&world, &content);
    for t in 0..(ROWS * COLS) as u64 * EVERY {
        // A grenade lobbed in among them halfway through.
        if t == 150 {
            let p = above(&world, 44) - Vec2Fx::from_ints(0, 30);
            world.spawn_projectile(&content, grenade, p, Vec2Fx::ZERO, None, Some(40));
        }
        let input = TickInput::empty(world.tick, 2);
        world.step(&input, &content);
        let events: Vec<_> = world.events.drain().collect();
        r.scene().state.on_events(&events);
        let cur = SceneSnapshot::capture(&world, &content);
        r.sync_terrain(&gpu, &world.terrain);
        let time = t as f32 / 60.0;
        let frame = FrameParams {
            camera: Camera::new(centre, ZOOM, Vec2::new(CELL.0 as f32, CELL.1 as f32)),
            time,
            ..Default::default()
        };
        r.scene().prepare(&prev, &cur, 1.0, Echo::default(), time);
        let px = render_rgba(&gpu, &mut r, &frame)?;
        if t % EVERY == 0 {
            frames.push(px);
        }
        prev = cur;
    }
    let (w, h) = (CELL.0 * COLS, CELL.1 * ROWS);
    let mut sheet = vec![0u8; (w * h * 4) as usize];
    for (i, px) in frames.iter().enumerate() {
        let (row, col) = (i as u32 / COLS, i as u32 % COLS);
        for y in 0..CELL.1 {
            let src = (y * CELL.0 * 4) as usize;
            let dst = (((row * CELL.1 + y) * w + col * CELL.0) * 4) as usize;
            sheet[dst..dst + (CELL.0 * 4) as usize]
                .copy_from_slice(&px[src..src + (CELL.0 * 4) as usize]);
        }
    }
    let path = root.join("target/screenshots/gadget_gallery.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}
