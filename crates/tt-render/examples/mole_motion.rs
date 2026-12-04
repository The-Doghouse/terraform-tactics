//! The mole in motion (#442), for review: `cargo run -p tt-render --example mole_motion`
//! (run `cargo xtask assets` first). The active mole walks, jumps, lands, then aims up and
//! down, then a bazooka blast beside it throws it (#487); the camera stays close on it.
//! Writes `target/screenshots/mole_motion.png`: a contact sheet of frames, one every 4 ticks
//! (rows: walking, the jump and landing, aiming; then every 8 ticks, the blast: tumbling,
//! bouncing, sliding), so how smoothly it moves can be judged from one image.

use glam::Vec2;
use std::path::Path;
use tt_proto::{
    Buttons, Fx, MapParams, MapSize, MapTypeId, PlayerId, PlayerInput, ThemeId, TickInput,
};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::scene::{Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::TeamSetup;
use tt_sim::{MapRequirements, World};

/// One cell of the sheet, px.
const CELL: (u32, u32) = (200, 200);
/// Columns per row.
const COLS: u32 = 10;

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

    let gpu = Gpu::new_headless()?;
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, CELL);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(&gpu, &world.terrain, &TerrainPalette::grassland());
    r.load_sprites(&gpu, &root.join("assets/generated"))?;

    let bazooka = content.weapons.id_of("bazooka").ok_or("bazooka")?;
    // Ticks to capture (every 4th), with the buttons held at each tick.
    let script = |t: u64| -> Buttons {
        match t {
            0..=39 => Buttons::RIGHT,
            40..=59 => Buttons::LEFT,
            60..=61 => Buttons::JUMP, // a crouch, then the leap (#477)
            62..=139 => Buttons::empty(),
            140..=179 => Buttons::UP,
            _ => Buttons::DOWN,
        }
    };
    let rows = [(0u64, 40u64), (56, 136), (140, 220), (224, 304)];
    // The mole the sheet follows: the first one to play.
    let mut hero = None;
    let blast = content
        .weapons
        .get(bazooka)
        .and_then(|w| {
            w.effects.iter().find_map(|e| match e {
                tt_content::weapon::EffectSpec::Explosion(x) => Some(x.clone()),
                _ => None,
            })
        })
        .ok_or("bazooka blast")?;
    let mut frames: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut prev = SceneSnapshot::capture(&world, &content);
    let mut cam: Option<Vec2> = None;
    for t in 0..304u64 {
        if t == 224 {
            // A bazooka blast just behind it, at point blank.
            let id = hero.ok_or("no mole played")?;
            let at = world.worms.get(id).ok_or("hero")?.pos + tt_proto::Vec2Fx::from_ints(-8, 2);
            tt_sim::projectile::explode(
                &mut world,
                at,
                &blast,
                tt_proto::DamageSource::Environment,
                None,
            );
        }
        let me = world.active.map_or(0, |a| a.player.0 as usize);
        let mut input = TickInput::empty(world.tick, 2);
        input.players[me] = PlayerInput {
            buttons: script(t),
            command: (t == 138).then_some(tt_proto::Command::SelectWeapon { weapon: bazooka }),
        };
        world.step(&input, &content);
        if hero.is_none() {
            hero = world.active.map(|a| a.worm);
        }
        let events: Vec<_> = world.events.drain().collect();
        r.scene().state.on_events(&events);
        let cur = SceneSnapshot::capture(&world, &content);
        r.sync_terrain(&gpu, &world.terrain);
        // Four rendered frames per tick, interpolated, as a 240 Hz display would show it.
        for k in 0..4 {
            let alpha = (k + 1) as f32 / 4.0;
            let time = (t as f32 + alpha) / 60.0;
            let pos = cur
                .worms
                .iter()
                .find(|w| Some(w.id) == hero)
                .map_or(Vec2::ZERO, |w| w.pos);
            // A steady camera, so the sheet shows the mole's motion and not the camera's.
            let c = *cam.get_or_insert(pos);
            let c = c.lerp(pos, 0.15);
            cam = Some(c);
            let frame = FrameParams {
                camera: Camera::new(c, 5.0, Vec2::new(CELL.0 as f32, CELL.1 as f32)),
                time,
                ..Default::default()
            };
            r.scene().prepare(&prev, &cur, alpha, Echo::default(), time);
            let every = if t >= 224 { 8 } else { 4 };
            let keep = k == 3 && t % every == 0 && rows.iter().any(|&(a, b)| (a..b).contains(&t));
            if keep {
                frames.push((t, render_rgba(&gpu, &mut r, &frame)?));
            } else {
                render_rgba(&gpu, &mut r, &frame)?;
            }
        }
        prev = cur;
    }

    let (w, h) = (CELL.0 * COLS, CELL.1 * rows.len() as u32);
    let mut sheet = vec![0u8; (w * h * 4) as usize];
    for (row, &(a, b)) in rows.iter().enumerate() {
        let picked: Vec<_> = frames.iter().filter(|(t, _)| (a..b).contains(t)).collect();
        for (col, (_, px)) in picked.iter().take(COLS as usize).enumerate() {
            for y in 0..CELL.1 {
                let src = (y * CELL.0 * 4) as usize;
                let dst = (((row as u32 * CELL.1 + y) * w + col as u32 * CELL.0) * 4) as usize;
                sheet[dst..dst + (CELL.0 * 4) as usize]
                    .copy_from_slice(&px[src..src + (CELL.0 * 4) as usize]);
            }
        }
    }
    let path = root.join("target/screenshots/mole_motion.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}
