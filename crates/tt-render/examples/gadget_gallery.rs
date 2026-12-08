//! Gadgets in the world (#600), for review: `cargo run -p tt-render --example gadget_gallery`
//! (run `cargo xtask assets` first). Two scenes at play size, one frame every [`EVERY`]
//! ticks:
//! - rows 1–5: a mole on a hillside with mines, a barrel and lit dynamite around it; a
//!   grenade then throws them about, so the sheet shows them lying on the slope, their
//!   lights and fuse, and tumbling;
//! - rows 6–7: the mole lights a jetpack, thrusts up, steers right and coasts down;
//! - row 8: thrown rounds lying beside the mole, to judge their size.
//!
//! Writes `target/screenshots/gadget_gallery.png`.

use glam::Vec2;
use std::path::Path;
use tt_content::weapon::EntityKind;
use tt_content::Content;
use tt_fixed::Vec2Fx;
use tt_proto::{
    Buttons, Command, Fx, MapParams, MapSize, MapTypeId, PlayerId, PlayerInput, ThemeId, TickInput,
};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::scene::{to_f32, Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::{TeamSetup, TurnPhase};
use tt_sim::{MapRequirements, World};

/// One cell of the sheet, px.
const CELL: (u32, u32) = (320, 200);
/// Columns per row.
const COLS: u32 = 6;
/// Ticks between frames.
const EVERY: u64 = 12;
/// Camera zoom: a mole about a fifth of the cell's height, as at play zoom on a laptop.
const ZOOM: f32 = 2.2;

type Frames = Vec<Vec<u8>>;

/// The hillside with two one-mole teams; returns the world and the first mole's position.
fn hillside(content: &Content) -> Result<(World, Vec2Fx), Box<dyn std::error::Error>> {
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
    let (mut world, spawns) = World::generate(4, content, &map, &MapRequirements::for_match(2, 1))?;
    let teams = [0, 1].map(|p| TeamSetup {
        player: PlayerId(p),
        worms: 1,
    });
    world
        .setup_match(&teams, &spawns, Fx::from_int(100))
        .map_err(|e| format!("{e:?}"))?;
    world.turn.turn_number += 20; // past every weapon's delay
    let me = world
        .worms
        .iter()
        .next()
        .map(|(_, w)| w.pos)
        .ok_or("mole")?;
    Ok((world, me))
}

/// Step `world` for `ticks`, feeding the turn's player `input(t)` and calling `each(t,
/// world)` before every step; keep a frame every [`EVERY`] ticks with the camera easing
/// to `centre`.
fn film(
    content: &Content,
    world: &mut World,
    ticks: u64,
    mut centre: impl FnMut(&SceneSnapshot) -> Vec2,
    mut input: impl FnMut(u64, &World) -> PlayerInput,
    mut each: impl FnMut(u64, &mut World),
) -> Result<Frames, Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let gpu = Gpu::new_headless()?;
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, CELL);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(&gpu, &world.terrain, &TerrainPalette::grassland());
    r.load_sprites(&gpu, &root.join("assets/generated"))?;
    r.set_weapons(content);
    let mut frames = Vec::new();
    let mut prev = SceneSnapshot::capture(world, content);
    let mut cam: Option<Vec2> = None;
    for t in 0..ticks {
        each(t, world);
        let mut tick = TickInput::empty(world.tick, 2);
        let player = world.active.map_or(0, |a| a.player.0 as usize);
        tick.players[player] = input(t, world);
        world.step(&tick, content);
        let events: Vec<_> = world.events.drain().collect();
        r.scene().state.on_events(&events);
        let cur = SceneSnapshot::capture(world, content);
        r.sync_terrain(&gpu, &world.terrain);
        let want = centre(&cur);
        let c = cam.get_or_insert(want).lerp(want, 0.15);
        cam = Some(c);
        let time = t as f32 / 60.0;
        let frame = FrameParams {
            camera: Camera::new(c, ZOOM, Vec2::new(CELL.0 as f32, CELL.1 as f32)),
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
    Ok(frames)
}

/// Mines, a barrel and dynamite on the slope round the mole, then a grenade among them.
fn gadgets(content: &Content) -> Result<Frames, Box<dyn std::error::Error>> {
    let (mut world, me) = hillside(content)?;
    let (mx, my) = (me.x.floor_int() as i32, me.y.floor_int() as i32);
    // Dropped a little above the ground at `dx` from the mole, to land on the slope.
    let above = move |world: &World, dx: i32| {
        let x = mx + dx;
        let ground = (my - 60..my + 120)
            .find(|&y| world.terrain.is_solid(x, y))
            .unwrap_or(my);
        Vec2Fx::from_ints(x, ground - 14)
    };
    let id = |w: &str| content.weapons.id_of(w).ok_or(format!("no {w}"));
    let (mine_blast, barrel_blast) = (id("mine_blast")?, id("barrel_blast")?);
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
    let p = above(&world, -22);
    world.spawn_projectile(content, id("dynamite")?, p, Vec2Fx::ZERO, None, Some(300));
    let grenade = id("grenade")?;
    let centre = Vec2::new(to_f32(me.x) + 8.0, to_f32(me.y) - 6.0);
    film(
        content,
        &mut world,
        5 * COLS as u64 * EVERY,
        |_| centre,
        |_, _| PlayerInput::default(),
        |t, world| {
            // A grenade lobbed in among them halfway through.
            if t == 150 {
                let p = above(world, 44) - Vec2Fx::from_ints(0, 30);
                world.spawn_projectile(content, grenade, p, Vec2Fx::ZERO, None, Some(40));
            }
        },
    )
}

/// Thrown rounds lying by the mole on long fuses, to judge their size against it.
fn lineup(content: &Content) -> Result<Frames, Box<dyn std::error::Error>> {
    let (mut world, me) = hillside(content)?;
    let (mx, my) = (me.x.floor_int() as i32, me.y.floor_int() as i32);
    // Fused rounds only (impact rounds would go off where they're set down), set out on
    // the mole's left away from it.
    let rounds = [
        "grenade",
        "cluster_bomb",
        "sticky_bomb",
        "thunder_grenade",
        "turnip_bomb",
    ];
    for (i, w) in rounds.iter().enumerate() {
        let Some(id) = content.weapons.id_of(w) else {
            continue;
        };
        let x = mx - 90 + i as i32 * 16;
        let ground = (my - 80..my + 160)
            .find(|&y| world.terrain.is_solid(x, y))
            .unwrap_or(my);
        let p = Vec2Fx::from_ints(x, ground - 8);
        world.spawn_projectile(content, id, p, Vec2Fx::ZERO, None, Some(3000));
    }
    let centre = Vec2::new(to_f32(me.x) - 40.0, to_f32(me.y) - 6.0);
    film(
        content,
        &mut world,
        COLS as u64 * EVERY,
        |_| centre,
        |_, _| PlayerInput::default(),
        |_, _| {},
    )
}

/// The mole lights a jetpack, thrusts up, steers right, then coasts down.
fn jetpack(content: &Content) -> Result<Frames, Box<dyn std::error::Error>> {
    let (mut world, _) = hillside(content)?;
    let jet = content.weapons.id_of("jetpack").ok_or("jetpack")?;
    let mut lit: Option<u64> = None;
    film(
        content,
        &mut world,
        2 * COLS as u64 * EVERY,
        |cur| {
            // The mole wearing the jetpack, else the turn's mole.
            let me = cur.active.map(|a| a.worm);
            cur.worms
                .iter()
                .find(|w| w.jetpack)
                .or_else(|| cur.worms.iter().find(|w| Some(w.id) == me))
                .map_or(Vec2::ZERO, |w| w.pos - Vec2::new(0.0, 20.0))
        },
        |t, world| {
            let (buttons, command) = match lit.map(|l| t - l) {
                None if world.turn.phase != TurnPhase::Aim || t < 10 => (Buttons::empty(), None),
                None if world.turn.weapon != Some(jet) => (
                    Buttons::empty(),
                    Some(Command::SelectWeapon { weapon: jet }),
                ),
                None => {
                    lit = Some(t);
                    (Buttons::FIRE, None)
                }
                Some(s) if s < 4 => (Buttons::empty(), None),
                Some(s) if s < 50 => (Buttons::UP, None),
                Some(s) if s < 80 => (Buttons::UP | Buttons::RIGHT, None),
                Some(_) => (Buttons::empty(), None),
            };
            PlayerInput { buttons, command }
        },
        |_, _| {},
    )
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let content = tt_content::load::workspace_content();
    let mut frames = gadgets(&content)?;
    frames.extend(jetpack(&content)?);
    frames.extend(lineup(&content)?);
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
    let path = root.join("target/screenshots/gadget_gallery.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}
