//! How moles use their weapons (#516), for review: `cargo run -p tt-render --example
//! mole_actions` (run `cargo xtask assets` first). One row per weapon: on a flat field a mole
//! aims it (or charges it), then fires; the other mole, close by and nearly dead, wears a
//! bandage, trembles and watches the shot. Columns: three while aiming or charging, then five
//! after the shot (the dynamite row's last two come once its fuse is short, so the shooter
//! cowers). Writes `target/screenshots/mole_actions.png`.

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
const CELL: (u32, u32) = (220, 160);
/// The weapons, one per row.
const WEAPONS: [&str; 9] = [
    "grenade",
    "bazooka",
    "shotgun",
    "minigun",
    "baseball_bat",
    "dynamite",
    "air_strike",
    "girder",
    "teleport",
];
/// Where the two moles stand, and the ground.
const SHOOTER: IVec2 = IVec2::new(400, 294);
const OTHER: IVec2 = IVec2::new(446, 294);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let content = tt_content::load::workspace_content();
    let gpu = Gpu::new_headless()?;
    let mut rows: Vec<Vec<Vec<u8>>> = Vec::new();
    for name in WEAPONS {
        rows.push(act(&root, &gpu, &content, name)?);
        println!("{name}: done");
    }
    let cols = rows.iter().map(Vec::len).max().unwrap_or(1) as u32;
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
    let path = root.join("target/screenshots/mole_actions.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}

/// A fresh duel where the first mole uses `name`: the frames for its row.
fn act(
    root: &Path,
    gpu: &Gpu,
    content: &tt_sim::Content,
    name: &str,
) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    for x in 0..1024 {
        for y in 300..512 {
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
        .setup_match(&teams, &[SHOOTER, OTHER], Fx::from_int(100))
        .map_err(|e| format!("{e:?}"))?;
    let mut r = Renderer::new(gpu, CAPTURE_FORMAT, CELL);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(gpu, &world.terrain, &TerrainPalette::grassland());
    r.load_sprites(gpu, &root.join("assets/generated"))?;
    let id = content.weapons.id_of(name).ok_or(name.to_string())?;
    let weapon = content.weapons.get(id).ok_or(name.to_string())?;
    let charges = weapon.charge.is_some();
    let cursor = matches!(
        weapon.aim,
        tt_content::weapon::AimMode::FreeCursor | tt_content::weapon::AimMode::Trajectory
    );
    let after: &[u64] = if name == "dynamite" {
        &[3, 12, 24, 150, 220]
    } else {
        &[2, 5, 9, 15, 24]
    };

    let mut prev = SceneSnapshot::capture(&world, content);
    let mut frames = Vec::new();
    let mut plan: Vec<(Buttons, Option<Command>, bool)> = Vec::new();
    let mut started = false;
    let mut idle_since = 0u64;
    let mut fired_at: Option<u64> = None;
    for t in 0..4000u64 {
        let settled = world
            .active
            .and_then(|a| world.worms.get(a.worm))
            .is_some_and(|w| w.vel == tt_proto::Vec2Fx::ZERO);
        // The mole at SHOOTER plays; a weapon not yet allowed (`delayTurns`) skips turns.
        let mine = world
            .active
            .and_then(|a| world.worms.get(a.worm))
            .is_some_and(|w| (w.pos.x.floor_int() - SHOOTER.x as i64).abs() < 20);
        if world.turn.phase == TurnPhase::Aim
            && settled
            && plan.is_empty()
            && fired_at.is_none()
            && (started && t > idle_since + 30 || !mine)
        {
            plan.push((Buttons::empty(), Some(Command::SkipTurn), false));
            started = false;
            frames.clear();
        }
        if plan.is_empty() && fired_at.is_none() && started {
            idle_since = idle_since.max(t);
        } else {
            idle_since = t;
        }
        if !started && plan.is_empty() && mine && world.turn.phase == TurnPhase::Aim && settled {
            started = true;
            // The other mole is nearly dead: bandaged and trembling.
            let me = world.active.ok_or("active")?.worm;
            let other = world
                .worms
                .iter()
                .find(|(i, _)| *i != me)
                .map(|(i, _)| i)
                .ok_or("other")?;
            if let Some(w) = world.worms.get_mut(other) {
                w.health = Fx::from_int(8);
            }
            let quiet = || (Buttons::empty(), None, false);
            let snap = || (Buttons::empty(), None, true);
            plan.push((
                Buttons::empty(),
                Some(Command::SelectWeapon { weapon: id }),
                false,
            ));
            plan.push((Buttons::RIGHT, None, false));
            plan.push(quiet());
            plan.push((
                Buttons::empty(),
                Some(Command::SetAim {
                    angle: AimAngle(30 * 100),
                }),
                false,
            ));
            plan.extend(std::iter::repeat_n(quiet(), 20));
            plan.push(snap());
            if charges {
                // Hold FIRE: snap a third and four fifths through the charge, then let go.
                plan.extend(std::iter::repeat_n((Buttons::FIRE, None, false), 18));
                plan.push((Buttons::FIRE, None, true));
                plan.extend(std::iter::repeat_n((Buttons::FIRE, None, false), 28));
                plan.push((Buttons::FIRE, None, true));
                plan.push(quiet());
            } else {
                plan.extend(std::iter::repeat_n(quiet(), 10));
                plan.push(snap());
                plan.extend(std::iter::repeat_n(quiet(), 10));
                plan.push(snap());
                if cursor {
                    let at = match name {
                        "girder" => IVec2::new(SHOOTER.x + 30, SHOOTER.y - 30),
                        "teleport" => IVec2::new(SHOOTER.x - 120, SHOOTER.y - 6),
                        _ => IVec2::new(OTHER.x + 200, OTHER.y - 100),
                    };
                    plan.push((Buttons::empty(), Some(Command::Target { at }), false));
                } else {
                    plan.push((Buttons::FIRE, None, false));
                }
            }
            plan.reverse();
        }
        let (buttons, command, keep) = plan.pop().unwrap_or((Buttons::empty(), None, false));
        let me = world.active.map_or(0, |a| a.player.0 as usize);
        let mut input = TickInput::empty(world.tick, 2);
        input.players[me] = PlayerInput { buttons, command };
        world.step(&input, content);
        let events: Vec<_> = world.events.drain().collect();
        if fired_at.is_none()
            && events
                .iter()
                .any(|e| matches!(e, tt_proto::SimEvent::Fired { .. }))
        {
            fired_at = Some(t);
        }
        r.scene().state.on_events(&events);
        let cur = SceneSnapshot::capture(&world, content);
        r.sync_terrain(gpu, &world.terrain);
        let at = Vec2::new(SHOOTER.x as f32 + 18.0, SHOOTER.y as f32 - 16.0);
        // Four rendered frames per tick, so the springs see a display's frame rate.
        for k in 0..4 {
            let alpha = (k + 1) as f32 / 4.0;
            let time = (t as f32 + alpha) / 60.0;
            let frame = FrameParams {
                camera: Camera::new(at, 3.2, Vec2::new(CELL.0 as f32, CELL.1 as f32)),
                time,
                ..Default::default()
            };
            r.scene().prepare(&prev, &cur, alpha, Echo::default(), time);
            let snap =
                k == 3 && (keep || fired_at.is_some_and(|t0| t > t0 && after.contains(&(t - t0))));
            let px = render_rgba(gpu, &mut r, &frame)?;
            if snap {
                frames.push(px);
            }
        }
        if fired_at.is_some_and(|t0| t - t0 >= *after.last().unwrap_or(&0)) {
            return Ok(frames);
        }
        prev = cur;
    }
    Err(format!("{name}: never fired").into())
}
