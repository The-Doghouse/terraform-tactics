//! Signature weapons' hazards (#524), for review: `cargo run -p tt-render --example
//! hazard_gallery` (run `cargo xtask assets` first). A stink bomb's cloud drifting over a
//! mole, a black hole dragging two moles in and collapsing. Writes
//! `target/screenshots/hazard_gallery.png`.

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
const CELL: (u32, u32) = (720, 300);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let content = tt_content::load::workspace_content();
    let gpu = Gpu::new_headless()?;
    let dirs =
        tt_render::style::GraphicsStyle::default().atlas_dirs(&root.join("assets/generated"));
    let mut frames = Vec::new();
    // A stink bomb's cloud over team 1's mole, drifting downwind.
    let mut world = scene(&content)?;
    world.wind.current = Fx::from_ratio(1, 2);
    effect(
        &content,
        &mut world,
        "stink_bomb",
        1,
        Vec2Fx::from_ints(380, 285),
    );
    frames.extend(film(
        &gpu,
        &dirs,
        &content,
        "grassland",
        &mut world,
        &[10, 120],
        None,
    )?);
    // A black hole between the moles: pulling, then collapsing.
    let mut world = scene(&content)?;
    effect(
        &content,
        &mut world,
        "black_hole",
        0,
        Vec2Fx::from_ints(470, 270),
    );
    frames.extend(film(
        &gpu,
        &dirs,
        &content,
        "grassland",
        &mut world,
        &[30, 160],
        None,
    )?);
    let cols = 2u32;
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
    let path = root.join("target/screenshots/hazard_gallery.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}

/// Step `world` and render it at each tick in `at`, after a bazooka blast at `blast`.
fn film(
    gpu: &Gpu,
    dirs: &[std::path::PathBuf],
    content: &tt_sim::Content,
    theme: &str,
    world: &mut World,
    at: &[u32],
    blast: Option<Vec2Fx>,
) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
    let mut r = Renderer::new(gpu, CAPTURE_FORMAT, CELL);
    let th = content.themes.get(theme).ok_or("theme")?;
    r.set_background(&BackgroundTheme::from_theme(th));
    r.set_terrain(gpu, &world.terrain, &TerrainPalette::from_theme(th));
    r.load_sprites_with(gpu, &mut |name: &str| {
        let found = dirs.iter().map(|d| d.join(name)).find(|p| p.exists());
        std::fs::read(found.unwrap_or_else(|| dirs[dirs.len() - 1].join(name)))
    })?;
    r.set_weapons(content);
    if let Some(p) = blast {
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
            world,
            p,
            &spec,
            DamageSource::Weapon {
                weapon: bazooka,
                by: None,
            },
            None,
        );
    }
    let mut prev = SceneSnapshot::capture(world, content);
    let mut out = Vec::new();
    let mut time = 0.0f32;
    for tick in 0..=*at.last().unwrap_or(&0) {
        if tick > 0 {
            world.step(&TickInput::empty(world.tick, 2), content);
        }
        let events: Vec<SimEvent> = world.events.drain().collect();
        r.lighting().on_events(&events, time);
        r.scar(&events, Some(time));
        r.scene().state.read_terrain(&events, &world.terrain);
        r.scene().state.on_events(&events);
        r.sync_terrain(gpu, &world.terrain);
        let snap = SceneSnapshot::capture(world, content);
        r.scene().prepare(&prev, &snap, 1.0, Echo::default(), time);
        prev = snap;
        let frame = FrameParams {
            camera: Camera::new(
                Vec2::new(480.0, 255.0),
                0.85,
                Vec2::new(CELL.0 as f32, CELL.1 as f32),
            ),
            time,
            ..Default::default()
        };
        let px = render_rgba(gpu, &mut r, &frame)?;
        if at.contains(&tick) {
            out.push(px);
        }
        time += 1.0 / 60.0;
    }
    Ok(out)
}

/// Flat soil at y 300: team 0's mole at 160 by its sentry, team 1's under its dome at
/// 380 and one on its pad at 560; a beacon at 700, a decoy at 820.
fn scene(content: &tt_sim::Content) -> Result<World, Box<dyn std::error::Error>> {
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    for x in 0..1024i32 {
        for y in 300..512 {
            t.set(x, y, if y < 340 { m::SOIL } else { m::ROCK });
        }
    }
    t.water_level = Fx::from_int(480);
    t.finish_tick();
    let mut world = World::with_terrain(4, content, t);
    let teams = [(0, 1), (1, 2)].map(|(p, n)| TeamSetup {
        player: PlayerId(p),
        worms: n,
    });
    world
        .setup_match(
            &teams,
            &[
                IVec2::new(160, 299),
                IVec2::new(380, 299),
                IVec2::new(560, 299),
            ],
            Fx::from_int(100),
        )
        .map_err(|e| format!("{e:?}"))?;
    let place = [(0, 160), (1, 380), (1, 560)];
    for (i, (team, x)) in place.iter().enumerate() {
        let k = if i == 2 { 1 } else { 0 };
        let id = world.teams[*team].worms[k];
        if let Some(w) = world.worms.get_mut(id) {
            w.pos = Vec2Fx::from_ints(*x, 295);
        }
    }
    for _ in 0..12 {
        world.step(&TickInput::empty(world.tick, 2), content);
        world.events.drain().for_each(drop);
    }
    Ok(world)
}

/// Run `weapon`'s effect `i` at `at`, credited to team 0's mole.
fn effect(content: &tt_sim::Content, world: &mut World, weapon: &str, i: usize, at: Vec2Fx) {
    let Some(id) = content.weapons.id_of(weapon) else {
        return;
    };
    let Some(e) = content.weapons.get(id).map(|w| w.effects[i].clone()) else {
        return;
    };
    let ctx = tt_sim::effects::EffectCtx {
        weapon: id,
        owner: Some(world.teams[0].worms[0]),
        dir: Vec2Fx::ZERO,
        immune: None,
    };
    tt_sim::effects::apply(world, content, &ctx, at, &e);
}
