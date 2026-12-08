//! Every kind of blast over time (#512), for review: `cargo run -p tt-render --example
//! blast_gallery` (run `cargo xtask assets` first). One row per weapon, its blast fed to the
//! scene as the sim would (`Explosion` with the weapon, then `TerrainCarved`) over a flat
//! field; columns at 0.03, 0.08, 0.15, 0.3, 0.6, 1.2, 2.5 and 4 s. The last row is a frozen
//! mole and a poisoned one. Writes `target/screenshots/blast_gallery.png`.

use glam::Vec2;
use std::path::Path;
use tt_proto::{Fx, IVec2, PlayerId, SimEvent, TickInput, Vec2Fx};
use tt_render::blasts::Style;
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::scene::{Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::TeamSetup;
use tt_sim::World;
use tt_terrain::{materials as m, MaterialTable, Terrain};

/// One cell of the sheet, px.
const CELL: (u32, u32) = (220, 170);
/// Seconds after the blast for each column.
const TIMES: [f32; 8] = [0.03, 0.08, 0.15, 0.3, 0.6, 1.2, 2.5, 4.0];
/// The weapons, one per row, and the style to force where no shipped weapon blows up that
/// way (ice, electric and nuclear blasts are for scheme- or API-made weapons; #512).
const WEAPONS: [(&str, Option<Style>, Option<i32>); 13] = [
    ("shotgun", None, None),
    ("bazooka", None, None),
    ("dynamite", None, None),
    ("barrel_blast", None, None),
    ("lava_bomb", None, None),
    ("acid_flask", None, None),
    ("railgun", None, None),
    ("thunder_grenade", None, None),
    ("cluster_fragment", None, None),
    ("mole_bomb", None, None),
    ("freeze_ray", Some(Style::Ice), Some(40)),
    ("lightning_rod", Some(Style::Electric), Some(40)),
    ("nuclear_test", Some(Style::Nuclear), Some(140)),
];
/// Where the blasts go off: on the ground.
const AT: IVec2 = IVec2::new(512, 300);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let content = tt_content::load::workspace_content();
    let gpu = Gpu::new_headless()?;
    let mut world = field(&content)?;
    let mut rows = Vec::new();
    for (name, style, radius) in WEAPONS {
        rows.push(blast(&root, &gpu, &content, &world, name, style, radius)?);
        println!("{name}: done");
    }
    rows.push(status(&root, &gpu, &content, &mut world)?);

    let (w, h) = (CELL.0 * TIMES.len() as u32, CELL.1 * rows.len() as u32);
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
    let suffix = std::env::args()
        .nth(1)
        .map(|s| format!("_{s}"))
        .unwrap_or_default();
    let path = root.join(format!("target/screenshots/blast_gallery{suffix}.png"));
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}

/// A flat field with two moles off to the side, landed.
fn field(content: &tt_sim::Content) -> Result<World, Box<dyn std::error::Error>> {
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
        .setup_match(
            &teams,
            &[IVec2::new(150, 290), IVec2::new(900, 290)],
            Fx::from_int(100),
        )
        .map_err(|e| format!("{e:?}"))?;
    for _ in 0..90 {
        world.step(&TickInput::empty(world.tick, 2), content);
        world.events.drain().for_each(drop);
    }
    Ok(world)
}

fn renderer(
    root: &Path,
    gpu: &Gpu,
    content: &tt_sim::Content,
    world: &World,
) -> Result<Renderer, Box<dyn std::error::Error>> {
    let mut r = Renderer::new(gpu, CAPTURE_FORMAT, CELL);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(gpu, &world.terrain, &TerrainPalette::grassland());
    // `-- <style>` draws the sheet in that graphics style (#550).
    let style = std::env::args()
        .nth(1)
        .and_then(|s| tt_render::style::GraphicsStyle::from_id(&s, tt_render::style::SEPIA))
        .unwrap_or_default();
    r.set_style(style);
    // Each file from the style's own directory if it has one, else the classic atlas's.
    let dirs = match std::env::var("ATLAS_STYLE") {
        Ok(a) => tt_render::style::GraphicsStyle::from_id(&a, tt_render::style::SEPIA)
            .unwrap_or_default()
            .atlas_dirs(&root.join("assets/generated")),
        Err(_) => style.atlas_dirs(&root.join("assets/generated")),
    };
    r.load_sprites_with(gpu, &mut |name: &str| {
        let found = dirs.iter().map(|d| d.join(name)).find(|p| p.exists());
        std::fs::read(found.unwrap_or_else(|| dirs[dirs.len() - 1].join(name)))
    })?;
    r.set_weapons(content);
    Ok(r)
}

/// Play `events` at 0.5 s and snap the columns, framing `at` at `zoom`.
fn play(
    gpu: &Gpu,
    r: &mut Renderer,
    snap: &SceneSnapshot,
    events: &[SimEvent],
    at: Vec2,
    zoom: f32,
    terrain: &Terrain,
) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
    let t0 = 0.5;
    let mut time = 0.0f32;
    let mut frames = Vec::new();
    let mut next = 0;
    let mut fed = false;
    while next < TIMES.len() {
        if !fed && time >= t0 {
            r.lighting().on_events(events, time);
            r.scar(events, Some(time));
            r.scene().state.read_terrain(events, terrain);
            r.scene().state.on_events(events);
            fed = true;
        }
        let frame = FrameParams {
            camera: Camera::new(at, zoom, Vec2::new(CELL.0 as f32, CELL.1 as f32)),
            time,
            ..Default::default()
        };
        r.scene().prepare(snap, snap, 1.0, Echo::default(), time);
        let px = render_rgba(gpu, r, &frame)?;
        if fed && time - t0 >= TIMES[next] - 1e-3 {
            frames.push(px);
            next += 1;
        }
        time += 1.0 / 60.0;
    }
    Ok(frames)
}

fn blast(
    root: &Path,
    gpu: &Gpu,
    content: &tt_sim::Content,
    world: &World,
    name: &str,
    style: Option<Style>,
    radius: Option<i32>,
) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
    let id = content.weapons.id_of(name).ok_or(name.to_string())?;
    let w = content.weapons.get(id).ok_or(name.to_string())?;
    let radius = w
        .effects
        .iter()
        .find_map(|e| match e {
            tt_content::weapon::EffectSpec::Explosion(x) => Some(x.radius_px),
            _ => None,
        })
        .or(radius.map(Fx::from_int))
        .unwrap_or(Fx::from_int(40));
    let r_px = tt_render::scene::to_f32(radius);
    let mut r = renderer(root, gpu, content, world)?;
    if let Some(s) = style {
        r.scene().state.blast_styles[id.0 as usize] = s;
        r.lighting().blast_styles[id.0 as usize] = s;
    }
    let snap = SceneSnapshot::capture(world, content);
    let pos = Vec2Fx::from_ints(AT.x, AT.y);
    let events = [
        SimEvent::Explosion {
            pos,
            radius,
            shake: Fx::HALF,
            weapon: Some(id),
        },
        SimEvent::TerrainCarved {
            center: AT,
            radius: r_px as u16,
        },
    ];
    let zoom = (CELL.1 as f32 / (r_px * 4.5)).clamp(0.4, 2.5);
    let at = Vec2::new(AT.x as f32, AT.y as f32 - r_px * 0.9);
    // The crater it leaves (the columns all come after the blast), so the scars and clods
    // see the ground as a match would.
    let mut terrain = world.terrain.clone();
    if !matches!(style, Some(Style::Ice | Style::Electric | Style::Nuclear)) {
        terrain.carve_circle(AT, r_px as u32);
    }
    terrain.finish_tick();
    r.set_terrain(gpu, &terrain, &TerrainPalette::grassland());
    play(gpu, &mut r, &snap, &events, at, zoom, &terrain)
}

/// A frozen mole beside a poisoned one.
fn status(
    root: &Path,
    gpu: &Gpu,
    content: &tt_sim::Content,
    world: &mut World,
) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
    let ids: Vec<_> = world.worms.iter().map(|(i, _)| i).collect();
    let spots = [(ids[0], 500), (ids[1], 530)];
    for (id, x) in spots {
        if let Some(w) = world.worms.get_mut(id) {
            w.pos = Vec2Fx::from_ints(x, 294);
        }
    }
    if let Some(w) = world.worms.get_mut(ids[0]) {
        w.frozen_turns = 2;
    }
    if let Some(w) = world.worms.get_mut(ids[1]) {
        w.poison = Fx::from_int(5);
    }
    let mut r = renderer(root, gpu, content, world)?;
    let snap = SceneSnapshot::capture(world, content);
    let terrain = world.terrain.clone();
    play(
        gpu,
        &mut r,
        &snap,
        &[],
        Vec2::new(515.0, 280.0),
        3.0,
        &terrain,
    )
}
