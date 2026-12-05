//! How moles react, emote and idle (#516), for review: `cargo run -p tt-render --example
//! mole_reactions` (run `cargo xtask assets` first). Two moles of one team stand by one of
//! the other. Rows: the team hurting the enemy (a cheer), killing it (the shooter's fist pump)
//! and hurting itself (a facepalm); then the four emotes; then idles over half a minute.
//! Writes `target/screenshots/mole_reactions.png`.

use glam::Vec2;
use std::path::Path;
use tt_proto::{DamageSource, Fx, IVec2, PlayerId, SimEvent, WormId};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::rig::Reaction;
use tt_render::scene::{Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::TeamSetup;
use tt_sim::World;
use tt_terrain::{materials as m, MaterialTable, Terrain};

/// One cell of the sheet, px.
const CELL: (u32, u32) = (300, 160);
/// Columns per row.
const COLS: usize = 6;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let content = tt_content::load::workspace_content();
    let gpu = Gpu::new_headless()?;
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    for x in 0..1024 {
        for y in 300..512 {
            t.set(x, y, m::SOIL);
        }
    }
    t.finish_tick();
    let mut world = World::with_terrain(4, &content, t);
    let teams = [0, 1].map(|p| TeamSetup {
        player: PlayerId(p),
        worms: 2,
    });
    let spots = [
        IVec2::new(380, 294),
        IVec2::new(450, 294),
        IVec2::new(410, 294),
        IVec2::new(700, 294),
    ];
    world
        .setup_match(&teams, &spots, Fx::from_int(100))
        .map_err(|e| format!("{e:?}"))?;
    // Spawns are shuffled: put the first team's two moles side by side, an enemy beside
    // them and the other enemy far off.
    let places = [
        (world.teams[0].worms[0], 380),
        (world.teams[0].worms[1], 410),
        (world.teams[1].worms[0], 450),
        (world.teams[1].worms[1], 700),
    ];
    for (id, x) in places {
        if let Some(w) = world.worms.get_mut(id) {
            w.pos = tt_proto::Vec2Fx::from_ints(x, 290);
        }
    }
    // Let them land.
    for _ in 0..90 {
        let input = tt_proto::TickInput::empty(world.tick, 2);
        world.step(&input, &content);
        world.events.drain().for_each(drop);
    }
    let team = |i: usize| world.teams[i].worms.clone();
    let (ours, theirs) = (team(0), team(1));
    let palette = world.teams[0].palette_index;
    let bazooka = content.weapons.id_of("bazooka").ok_or("bazooka")?;
    let hit = |by: WormId, worm: WormId| SimEvent::Damaged {
        worm,
        amount: 20,
        source: DamageSource::Weapon {
            weapon: bazooka,
            by: Some(by),
        },
    };

    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, CELL);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(&gpu, &world.terrain, &TerrainPalette::grassland());
    r.load_sprites(&gpu, &root.join("assets/generated"))?;
    let snap = SceneSnapshot::capture(&world, &content);
    let enemy = theirs[0];

    // (seconds into the row, events to feed at its start, emote to play at its start)
    let mut rows: Vec<Vec<Vec<u8>>> = Vec::new();
    let mut time = 0.0f32;
    let run = |r: &mut Renderer,
               time: &mut f32,
               events: &[SimEvent],
               emotes: &[Reaction],
               snaps: &[f32]|
     -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
        r.scene().state.on_events(events);
        let mut frames = Vec::new();
        let t0 = *time;
        let end = snaps.last().copied().unwrap_or(0.0);
        let mut next = 0;
        let mut emoted = 0;
        while *time - t0 <= end + 0.05 {
            if emoted < emotes.len() && *time - t0 >= emoted as f32 * 2.6 {
                r.scene().state.emote(palette, emotes[emoted]);
                emoted += 1;
            }
            let frame = FrameParams {
                camera: Camera::new(
                    Vec2::new(415.0, 280.0),
                    3.0,
                    Vec2::new(CELL.0 as f32, CELL.1 as f32),
                ),
                time: *time,
                ..Default::default()
            };
            r.scene().prepare(&snap, &snap, 1.0, Echo::default(), *time);
            let px = render_rgba(&gpu, r, &frame)?;
            if next < snaps.len() && *time - t0 >= snaps[next] - 1e-3 {
                frames.push(px);
                next += 1;
            }
            *time += 1.0 / 60.0;
        }
        Ok(frames)
    };
    // Settle the springs first.
    run(&mut r, &mut time, &[], &[], &[1.0])?;
    let mut reactions = run(&mut r, &mut time, &[hit(ours[0], enemy)], &[], &[0.6, 1.0])?;
    reactions.extend(run(
        &mut r,
        &mut time,
        &[SimEvent::Died {
            worm: enemy,
            source: DamageSource::Weapon {
                weapon: bazooka,
                by: Some(ours[0]),
            },
        }],
        &[],
        &[0.6, 1.0],
    )?);
    // Let the fist pump finish first: a stronger feeling isn't cut short by a weaker one.
    run(&mut r, &mut time, &[], &[], &[1.2])?;
    reactions.extend(run(
        &mut r,
        &mut time,
        &[hit(ours[0], ours[1])],
        &[],
        &[1.0, 1.4],
    )?);
    rows.push(reactions);
    rows.push(run(
        &mut r,
        &mut time,
        &[],
        &Reaction::EMOTES,
        &[0.5, 2.9, 3.2, 5.6, 8.1, 8.6],
    )?);
    rows.push(run(
        &mut r,
        &mut time,
        &[],
        &[],
        &[6.5, 9.0, 12.0, 15.5, 20.0, 26.0],
    )?);

    let (w, h) = (CELL.0 * COLS as u32, CELL.1 * rows.len() as u32);
    let mut sheet = vec![0u8; (w * h * 4) as usize];
    for (row, frames) in rows.iter().enumerate() {
        for (col, px) in frames.iter().take(COLS).enumerate() {
            for y in 0..CELL.1 {
                let src = (y * CELL.0 * 4) as usize;
                let dst = (((row as u32 * CELL.1 + y) * w + col as u32 * CELL.0) * 4) as usize;
                sheet[dst..dst + (CELL.0 * 4) as usize]
                    .copy_from_slice(&px[src..src + (CELL.0 * 4) as usize]);
            }
        }
    }
    let path = root.join("target/screenshots/mole_reactions.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}
