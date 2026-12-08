//! Every ray weapon's shot, for review (#511): `cargo run -p tt-render --example weapon_gallery`
//! (run `cargo xtask assets` first). One row per hitscan or beam weapon: on a flat field, a
//! mole fires it at the other mole, and the row shows a few frames from the shot (1, 2, 4, 7, 12 and 20 ticks
//! after it). Writes `target/screenshots/weapon_gallery.png`.

use glam::Vec2;
use std::path::Path;
use tt_proto::{AimAngle, Buttons, Command, Fx, IVec2, PlayerId, PlayerInput, TickInput};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::scene::{Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::{TeamSetup, TurnPhase};
use tt_sim::World;
use tt_terrain::{materials as m, MaterialTable, Terrain};

/// One cell of the sheet, px.
const CELL: (u32, u32) = (300, 170);
/// Ticks after the shot each column shows.
const AFTER: [u64; 6] = [1, 2, 4, 7, 12, 20];
/// The weapons, one per row.
const WEAPONS: [&str; 8] = [
    "handgun",
    "shotgun",
    "smg",
    "minigun",
    "railgun",
    "freeze_ray",
    "lightning_rod",
    "blowtorch",
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let content = tt_content::load::workspace_content();
    let gpu = Gpu::new_headless()?;
    let mut rows: Vec<Vec<Vec<u8>>> = Vec::new();
    for name in WEAPONS {
        rows.push(shoot(&root, &gpu, &content, name)?);
        println!("{name}: done");
    }
    let cols = AFTER.len() as u32;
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
    let path = root.join("target/screenshots/weapon_gallery.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}

/// A fresh duel where the first mole fires `name` at the other: frames at [`AFTER`].
fn shoot(
    root: &Path,
    gpu: &Gpu,
    content: &tt_sim::Content,
    name: &str,
) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
    // A flat field: the moles 240 px apart, a rock wall beyond the target for the rays that
    // go through it to strike.
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    for x in 0..1024 {
        for y in 300..512 {
            t.set(x, y, m::SOIL);
        }
    }
    for x in 700..740 {
        for y in 180..300 {
            t.set(x, y, m::ROCK);
        }
    }
    t.finish_tick();
    let mut world = World::with_terrain(4, content, t);
    let pair = (IVec2::new(380, 294), IVec2::new(620, 294));
    let teams = [0, 1].map(|p| TeamSetup {
        player: PlayerId(p),
        worms: 1,
    });
    world
        .setup_match(&teams, &[pair.0, pair.1], Fx::from_int(100))
        .map_err(|e| format!("{e:?}"))?;
    let mut r = Renderer::new(gpu, CAPTURE_FORMAT, CELL);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(gpu, &world.terrain, &TerrainPalette::grassland());
    r.load_sprites(gpu, &root.join("assets/generated"))?;
    r.set_weapons(content);
    let weapon = content.weapons.id_of(name).ok_or(name.to_string())?;
    let f = tt_render::scene::to_f32;
    let mut prev = SceneSnapshot::capture(&world, content);
    let mut fired_at: Option<u64> = None;
    let mut frames = Vec::new();
    let mut plan: Vec<(Buttons, Option<Command>)> = Vec::new();
    // When the last try pressed FIRE; a weapon not yet allowed (`delayTurns`) passes the turn.
    let mut tried: Option<u64> = None;
    for t in 0..6000u64 {
        if fired_at.is_none() && plan.is_empty() && tried.is_some_and(|t0| t > t0 + 30) {
            plan = vec![(Buttons::empty(), Some(Command::SkipTurn))];
            tried = None;
        }
        // Once the turn is ready to aim: pick the weapon, face and aim at the other mole,
        // then press FIRE.
        let settled = world
            .active
            .and_then(|a| world.worms.get(a.worm))
            .is_some_and(|w| w.vel == tt_proto::Vec2Fx::ZERO);
        if fired_at.is_none() && plan.is_empty() && world.turn.phase == TurnPhase::Aim && settled {
            let me = world.active.ok_or("active")?.worm;
            let a = world.worms.get(me).ok_or("me")?.pos;
            let b = world
                .worms
                .iter()
                .find(|(id, _)| *id != me)
                .map(|(_, w)| w.pos)
                .ok_or("other")?;
            let (dx, dy) = (f(b.x) - f(a.x), f(b.y) - f(a.y));
            let deg = (-dy).atan2(dx.abs()).to_degrees();
            let face = if dx < 0.0 {
                Buttons::LEFT
            } else {
                Buttons::RIGHT
            };
            plan = vec![
                (Buttons::empty(), Some(Command::SelectWeapon { weapon })),
                (face, None),
                (Buttons::empty(), None),
                (Buttons::empty(), None),
                (
                    Buttons::empty(),
                    Some(Command::SetAim {
                        angle: AimAngle((deg * 100.0) as i16),
                    }),
                ),
                (Buttons::FIRE, None),
            ];
            plan.reverse();
            tried = Some(t + plan.len() as u64);
        }
        let step = plan.pop().unwrap_or((Buttons::empty(), None));
        let me = world.active.map_or(0, |a| a.player.0 as usize);
        let mut input = TickInput::empty(world.tick, 2);
        input.players[me] = PlayerInput {
            buttons: step.0,
            command: step.1,
        };
        world.step(&input, content);
        let events: Vec<_> = world.events.drain().collect();
        if fired_at.is_none()
            && events
                .iter()
                .any(|e| matches!(e, tt_proto::SimEvent::Fired { .. }))
        {
            fired_at = Some(t);
        }
        r.scene().state.read_terrain(&events, &world.terrain);
        r.scene().state.on_events(&events);
        let cur = SceneSnapshot::capture(&world, content);
        r.sync_terrain(gpu, &world.terrain);
        let mid = Vec2::new(
            (pair.0.x + pair.1.x) as f32 / 2.0,
            (pair.0.y + pair.1.y) as f32 / 2.0 - 40.0,
        );
        let time = t as f32 / 60.0;
        let frame = FrameParams {
            camera: Camera::new(mid, 0.9, Vec2::new(CELL.0 as f32, CELL.1 as f32)),
            time,
            ..Default::default()
        };
        r.scene().prepare(&prev, &cur, 1.0, Echo::default(), time);
        let px = render_rgba(gpu, &mut r, &frame)?;
        if let Some(t0) = fired_at {
            if AFTER.contains(&(t - t0)) {
                frames.push(px);
            }
            if t - t0 >= *AFTER.last().unwrap_or(&0) {
                return Ok(frames);
            }
        }
        prev = cur;
    }
    Err(format!("{name}: never fired").into())
}
