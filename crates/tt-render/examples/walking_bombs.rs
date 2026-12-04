//! Walking bombs (#490), for review: `cargo run -p tt-render --example walking_bombs`
//! (run `cargo xtask assets` first). The first mole drops a mole bomb and the camera
//! follows it marching over the hills (rows 1–2); then a super mole walks, takes off on
//! Fire, is steered with → and dropped with Fire again (rows 3–4).
//! Writes `target/screenshots/walking_bombs.png`, one frame every 8 ticks.

use glam::Vec2;
use std::path::Path;
use tt_proto::{
    Buttons, Command, Fx, MapParams, MapSize, MapTypeId, PlayerId, PlayerInput, ThemeId, TickInput,
};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::scene::{Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::{TeamSetup, TurnPhase};
use tt_sim::{MapRequirements, World};

/// One cell of the sheet, px.
const CELL: (u32, u32) = (240, 180);
/// Columns per row.
const COLS: u32 = 10;
/// Ticks between frames.
const EVERY: u64 = 8;

/// Play one walking bomb `weapon` from the turn's mole, pressing Fire at the ticks in
/// `fire_at` (after launch) and holding → over `steer`; keep a frame every [`EVERY`] ticks
/// for `rows` rows.
fn film(
    weapon: &str,
    fire_at: &[u64],
    steer: std::ops::Range<u64>,
    rows: u32,
) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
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
    world.turn.turn_number += 20; // past every weapon's delay

    let gpu = Gpu::new_headless()?;
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, CELL);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(&gpu, &world.terrain, &TerrainPalette::grassland());
    r.load_sprites(&gpu, &root.join("assets/generated"))?;

    let wid = content.weapons.id_of(weapon).ok_or("weapon")?;
    let mut frames = Vec::new();
    let mut prev = SceneSnapshot::capture(&world, &content);
    let mut cam: Option<Vec2> = None;
    let mut launched: Option<u64> = None;
    let mut player = 0usize;
    for t in 0..2000u64 {
        if let Some(a) = world.active {
            player = a.player.0 as usize;
        }
        let since = launched.map(|l| t - l);
        let (buttons, command) = match since {
            // Wait for the mole to settle on its feet first.
            None if world.turn.phase != TurnPhase::Aim || t < 30 => (Buttons::empty(), None),
            None if world.turn.weapon != Some(wid) => (
                Buttons::empty(),
                Some(Command::SelectWeapon { weapon: wid }),
            ),
            None => {
                launched = Some(t);
                (Buttons::FIRE, None)
            }
            Some(s) if fire_at.contains(&s) => (Buttons::FIRE, None),
            Some(s) if steer.contains(&s) => (Buttons::RIGHT, None),
            Some(_) => (Buttons::empty(), None),
        };
        let mut input = TickInput::empty(world.tick, 2);
        input.players[player] = PlayerInput { buttons, command };
        world.step(&input, &content);
        let events: Vec<_> = world.events.drain().collect();
        r.scene().state.on_events(&events);
        let cur = SceneSnapshot::capture(&world, &content);
        r.sync_terrain(&gpu, &world.terrain);
        let target = cur
            .projectiles
            .first()
            .map(|p| p.pos)
            .or(cam)
            .unwrap_or(Vec2::ZERO);
        let c = cam.get_or_insert(target).lerp(target, 0.2);
        cam = Some(c);
        let time = t as f32 / 60.0;
        let frame = FrameParams {
            camera: Camera::new(c, 4.0, Vec2::new(CELL.0 as f32, CELL.1 as f32)),
            time,
            ..Default::default()
        };
        r.scene().prepare(&prev, &cur, 1.0, Echo::default(), time);
        let px = render_rgba(&gpu, &mut r, &frame)?;
        if since.is_some_and(|s| s % EVERY == 0) {
            frames.push(px);
            if frames.len() as u32 >= rows * COLS {
                break;
            }
        }
        prev = cur;
    }
    Ok(frames)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut frames = film("mole_bomb", &[], 0..0, 2)?;
    frames.extend(film("super_mole", &[80, 200], 120..150, 2)?);
    let rows = frames.len().div_ceil(COLS as usize) as u32;
    let (w, h) = (CELL.0 * COLS, CELL.1 * rows);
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
    let path = root.join("target/screenshots/walking_bombs.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}
