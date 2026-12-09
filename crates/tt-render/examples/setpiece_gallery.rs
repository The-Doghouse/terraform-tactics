//! Set pieces (#696), for review: `cargo run -p tt-render --example setpiece_gallery`
//! (run `cargo xtask assets` first). Three rows, each a set piece built by `tt_mapgen`'s own
//! builders and set off by a blast, then stepped by the real sim with its events fed to
//! the renderer as the app does (the first frame shows each before): a boulder on a chain under a shelf falling on a mole; a
//! wooden dam breached, flooding the valley below; an ammo dump going up in a chain; and a
//! geyser and a lava vent erupting under a mole (#730).
//! Writes `target/screenshots/setpiece_gallery.png`.

use glam::Vec2;
use std::path::Path;
use tt_content::weapon::EffectSpec;
use tt_mapgen::setpieces::{build_dam, hang_boulder};
use tt_proto::{DamageSource, Fx, IVec2, PlayerId, SimEvent, TickInput, Vec2Fx};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::scene::{Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::TeamSetup;
use tt_sim::{Content, World};
use tt_terrain::{materials as m, MaterialTable, Terrain};

const CELL: (u32, u32) = (420, 280);

struct Row {
    world: World,
    blast: IVec2,
    blast_r: i32,
    centre: Vec2,
    ticks: [u32; 4],
    /// Erupt this vent (#730) instead of the blast.
    vent: Option<tt_sim::vents::Vent>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let content = tt_content::load::workspace_content();
    let gpu = Gpu::new_headless()?;
    let dirs =
        tt_render::style::GraphicsStyle::default().atlas_dirs(&root.join("assets/generated"));
    let rows = vec![
        boulder(&content)?,
        dam(&content)?,
        dump(&content)?,
        vent(&content, false)?,
        vent(&content, true)?,
    ];
    let mut frames = Vec::new();
    for mut row in rows {
        let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, CELL);
        r.set_background(&BackgroundTheme::grassland());
        r.set_terrain(&gpu, &row.world.terrain, &TerrainPalette::grassland());
        r.load_sprites_with(&gpu, &mut |name: &str| {
            let found = dirs.iter().map(|d| d.join(name)).find(|p| p.exists());
            std::fs::read(found.unwrap_or_else(|| dirs[dirs.len() - 1].join(name)))
        })?;
        r.set_weapons(&content);
        let mut prev = SceneSnapshot::capture(&row.world, &content);
        let mut time = 0.0f32;
        for tick in 0..=row.ticks[3] {
            if tick == 1 {
                match row.vent {
                    Some(v) => tt_sim::vents::erupt(&mut row.world, v),
                    None => blast(&mut row.world, &content, row.blast, row.blast_r),
                }
            }
            if tick > 0 {
                row.world
                    .step(&TickInput::empty(row.world.tick, 2), &content);
            }
            let events: Vec<SimEvent> = row.world.events.drain().collect();
            r.lighting().on_events(&events, time);
            r.scar(&events, Some(time));
            r.scene().state.read_terrain(&events, &row.world.terrain);
            r.scene().state.on_events(&events);
            r.sync_terrain(&gpu, &row.world.terrain);
            let snap = SceneSnapshot::capture(&row.world, &content);
            r.scene().prepare(&prev, &snap, 1.0, Echo::default(), time);
            prev = snap;
            let frame = FrameParams {
                camera: Camera::new(row.centre, 1.0, Vec2::new(CELL.0 as f32, CELL.1 as f32)),
                time,
                ..Default::default()
            };
            let px = render_rgba(&gpu, &mut r, &frame)?;
            if row.ticks.contains(&tick) {
                frames.push(px);
            }
            time += 1.0 / 60.0;
        }
    }
    let cols = 4u32;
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
    let path = root.join("target/screenshots/setpiece_gallery.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}

fn ground(t: &mut Terrain, x0: i32, x1: i32, y: i32) {
    for x in x0..x1 {
        for yy in y..t.height() as i32 {
            t.set(x, yy, if yy < y + 4 { m::SOIL } else { m::ROCK });
        }
    }
}

fn settle(content: &Content, t: Terrain, moles: &[IVec2]) -> Result<World, String> {
    let mut t = t;
    t.finish_tick();
    let mut w = World::with_terrain(7, content, t);
    let teams = [0, 1].map(|p| TeamSetup {
        player: PlayerId(p),
        worms: 1,
    });
    w.setup_match(&teams, moles, Fx::from_int(100))
        .map_err(|e| format!("{e:?}"))?;
    w.rules.trees = 0;
    for _ in 0..90 {
        w.step(&TickInput::empty(w.tick, 2), content);
        w.events.drain().for_each(drop);
    }
    Ok(w)
}

fn blast(w: &mut World, content: &Content, at: IVec2, r: i32) {
    let Some(bazooka) = content.weapons.id_of("bazooka") else {
        return;
    };
    let Some(mut spec) = content.weapons.get(bazooka).and_then(|wp| {
        wp.effects.iter().find_map(|e| match e {
            EffectSpec::Explosion(x) => Some(x.clone()),
            _ => None,
        })
    }) else {
        return;
    };
    spec.terrain_radius_px = Fx::from_int(r);
    spec.radius_px = Fx::from_int(r);
    tt_sim::projectile::explode(
        w,
        Vec2Fx::from_ints(at.x, at.y),
        &spec,
        DamageSource::Weapon {
            weapon: bazooka,
            by: None,
        },
        None,
    );
}

fn boulder(content: &Content) -> Result<Row, Box<dyn std::error::Error>> {
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    ground(&mut t, 0, 1024, 380);
    for x in 300..340 {
        for y in 150..380 {
            t.set(x, y, m::ROCK);
        }
    }
    for x in 340..560 {
        for y in 150..175 {
            t.set(x, y, if y < 154 { m::SOIL } else { m::ROCK });
        }
    }
    hang_boulder(&mut t, 520, 174, 22, 14);
    let world = settle(content, t, &[IVec2::new(520, 379), IVec2::new(900, 379)])?;
    Ok(Row {
        world,
        blast: IVec2::new(520, 186),
        blast_r: 12,
        centre: Vec2::new(500.0, 260.0),
        ticks: [0, 18, 32, 90],
        vent: None,
    })
}

fn dam(content: &Content) -> Result<Row, Box<dyn std::error::Error>> {
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    ground(&mut t, 0, 400, 400);
    ground(&mut t, 400, 1024, 300);
    ground(&mut t, 700, 1024, 250);
    let crest = build_dam(&mut t, 400, 1, 276, 10, 290, m::WOOD);
    let world = settle(content, t, &[IVec2::new(150, 399), IVec2::new(800, 249)])?;
    Ok(Row {
        world,
        blast: IVec2::new(crest.x, crest.y + 14),
        blast_r: 14,
        centre: Vec2::new(420.0, 300.0),
        ticks: [0, 120, 480, 1500],
        vent: None,
    })
}

fn dump(content: &Content) -> Result<Row, Box<dyn std::error::Error>> {
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    ground(&mut t, 0, 1024, 380);
    let mut world = settle(content, t, &[IVec2::new(250, 379), IVec2::new(900, 379)])?;
    let points: Vec<IVec2> = (0..6).map(|k| IVec2::new(470 + k * 12, 379)).collect();
    world.place_barrels(content, &points);
    for _ in 0..30 {
        world.step(&TickInput::empty(world.tick, 2), content);
        world.events.drain().for_each(drop);
    }
    Ok(Row {
        world,
        blast: IVec2::new(456, 372),
        blast_r: 30,
        centre: Vec2::new(500.0, 300.0),
        ticks: [0, 12, 26, 70],
        vent: None,
    })
}

fn vent(content: &Content, lava: bool) -> Result<Row, Box<dyn std::error::Error>> {
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    ground(&mut t, 0, 1024, 380);
    let at = tt_mapgen::setpieces::build_vent(&mut t, 500, 380);
    let world = settle(content, t, &[IVec2::new(504, 374), IVec2::new(900, 379)])?;
    Ok(Row {
        world,
        blast: at,
        blast_r: 0,
        centre: Vec2::new(500.0, 270.0),
        ticks: [0, 8, 36, if lava { 240 } else { 110 }],
        vent: Some(tt_sim::vents::Vent {
            at,
            lava,
            period: 3,
            countdown: 3,
        }),
    })
}
