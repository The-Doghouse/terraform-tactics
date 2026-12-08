//! Vehicles in motion (#589), for review: `cargo run -p tt-render --example vehicle_motion`
//! (run `cargo xtask assets` first). One row per kind, at play size, a frame every
//! [`EVERY`] ticks: a mole hops in, then it drives, flies, walks or dives, and the armed
//! ones fire (the tank's turret swings up to the aim first). The drill rig is badly hurt,
//! so it smokes. Writes `target/screenshots/vehicle_motion.png`.

use glam::Vec2;
use std::path::Path;
use tt_content::Content;
use tt_fixed::Vec2Fx;
use tt_proto::{
    AimAngle, Buttons, Command, Fx, MapParams, MapSize, MapTypeId, PlayerId, PlayerInput, ThemeId,
    TickInput, VehicleKindId,
};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::scene::{Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::TeamSetup;
use tt_sim::{MapRequirements, World};

/// One cell of the sheet, px.
const CELL: (u32, u32) = (320, 200);
/// Columns per row.
const COLS: u32 = 7;
/// Ticks between frames.
const EVERY: u64 = 14;
/// Camera zoom, as at play zoom on a laptop.
const ZOOM: f32 = 2.0;

/// The buttons a kind's script holds at tick `t` after boarding, and a command.
fn script(kind: &str, t: u64) -> (Buttons, Option<Command>) {
    let fire = if t == 70 {
        Buttons::FIRE
    } else {
        Buttons::empty()
    };
    match kind {
        "tank" => {
            let aim = (t == 4).then_some(Command::SetAim {
                angle: AimAngle(3500),
            });
            let drive = if (12..60).contains(&t) {
                Buttons::V_RIGHT
            } else {
                Buttons::empty()
            };
            (drive | fire, aim)
        }
        "helicopter" => {
            let b = match t {
                0..=40 => Buttons::V_UP,
                41..=75 => Buttons::V_UP | Buttons::V_RIGHT,
                _ => Buttons::V_RIGHT,
            };
            (b, None)
        }
        "mech" => {
            let b = match t {
                8..=55 => Buttons::V_RIGHT,
                58..=60 => Buttons::V_UP,
                _ => Buttons::empty(),
            };
            (b, None)
        }
        "submarine" => {
            let b = match t {
                0..=50 => Buttons::V_RIGHT | Buttons::V_DOWN,
                _ => Buttons::V_RIGHT | Buttons::V_UP,
            };
            (b, None)
        }
        _ => {
            let b = if (8..80).contains(&t) {
                Buttons::V_RIGHT
            } else {
                Buttons::empty()
            };
            (b, None)
        }
    }
}

/// Film one kind: board it at the turn's mole (a submarine at the sea), then run its script.
fn film(content: &Content, kind: usize) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let name = content.vehicles[kind].id.clone();
    let map = MapParams {
        map_type: MapTypeId("classic_hills".into()),
        theme: ThemeId("grassland".into()),
        size: MapSize::Small,
        seed: 6,
        water_level: Fx::from_ratio(1, 8),
        cavern: false,
        object_density: Fx::ZERO,
        bridges: 0,
        custom: Default::default(),
    };
    let (mut world, spawns) = World::generate(6, content, &map, &MapRequirements::for_match(2, 1))?;
    let teams = [0, 1].map(|p| TeamSetup {
        player: PlayerId(p),
        worms: 1,
    });
    world
        .setup_match(&teams, &spawns, Fx::from_int(100))
        .map_err(|e| format!("{e:?}"))?;
    world.turn.turn_number += 20;
    // Wait for the turn to start.
    for _ in 0..30 {
        let tick = TickInput::empty(world.tick, 2);
        world.step(&tick, content);
    }
    let worm = world.active.ok_or("no turn")?.worm;
    let me = world.worms.get(worm).ok_or("mole")?.pos;
    let feet = if name == "submarine" {
        // In the sea, clear of the shore.
        let sea = world.terrain.water_level.floor_int() as i32;
        let x = (0..world.terrain.width() as i32)
            .find(|&x| (sea..sea + 40).all(|y| !world.terrain.is_solid(x, y)))
            .ok_or("no open sea")?;
        Vec2Fx::from_ints(x + 40, sea + 30)
    } else {
        // Dropped from a little above, so it settles onto the slope (#604).
        me - Vec2Fx::from_ints(0, 20)
    };
    let id = world
        .spawn_vehicle(content, VehicleKindId(kind as u16), feet)
        .ok_or("spawn")?;
    if name == "drill_rig" {
        if let Some(v) = world.vehicles.get_mut(id) {
            v.health /= Fx::from_int(5);
        }
    }
    if name == "submarine" {
        if let Some(w) = world.worms.get_mut(worm) {
            w.pos = feet - Vec2Fx::from_ints(0, 12);
        }
    }
    // The scene sees the mole on foot first, a little to the side, so it hops in (#589).
    if name != "submarine" {
        if let Some(w) = world.worms.get_mut(worm) {
            w.pos.x -= Fx::from_int(28);
        }
    }
    let before = SceneSnapshot::capture(&world, content);
    world.board(content, worm, id);
    let player = world.active.map_or(0, |a| a.player.0 as usize);

    let gpu = Gpu::new_headless()?;
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, CELL);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(&gpu, &world.terrain, &TerrainPalette::grassland());
    r.load_sprites(&gpu, &root.join("assets/generated"))?;
    r.set_weapons(content);
    r.scene()
        .prepare(&before, &before, 1.0, Echo::default(), 0.0);
    let mut prev = before;
    let mut cam: Option<Vec2> = None;
    let mut frames = Vec::new();
    for t in 0..COLS as u64 * EVERY {
        let (buttons, command) = script(&name, t);
        let mut tick = TickInput::empty(world.tick, 2);
        tick.players[player] = PlayerInput { buttons, command };
        world.step(&tick, content);
        let events: Vec<_> = world.events.drain().collect();
        r.scene().state.read_terrain(&events, &world.terrain);
        r.scene().state.on_events(&events);
        let cur = SceneSnapshot::capture(&world, content);
        r.sync_terrain(&gpu, &world.terrain);
        let want = cur
            .vehicles
            .iter()
            .find(|v| v.id == id)
            .map_or(Vec2::ZERO, |v| v.pos - Vec2::new(0.0, 12.0));
        let c = *cam.get_or_insert(want);
        let c = c.lerp(want, 0.2);
        cam = Some(c);
        let time = t as f32 / 60.0;
        let frame = FrameParams {
            camera: Camera::new(c, ZOOM, Vec2::new(CELL.0 as f32, CELL.1 as f32)),
            time,
            water_level: cur.sea_y,
            ..Default::default()
        };
        r.scene().prepare(&prev, &cur, 1.0, Echo::default(), time);
        let px = render_rgba(&gpu, &mut r, &frame)?;
        // The first frame catches the hop in; then every `EVERY` ticks.
        if t == 8 || (t % EVERY == EVERY - 1 && t > EVERY) {
            frames.push(px);
        }
        prev = cur;
    }
    Ok(frames)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let content = tt_content::load::workspace_content();
    let mut rows = Vec::new();
    for k in 0..content.vehicles.len() {
        rows.push(film(&content, k)?);
    }
    let (w, h) = (CELL.0 * COLS, CELL.1 * rows.len() as u32);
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
    let path = root.join("target/screenshots/vehicle_motion.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}
