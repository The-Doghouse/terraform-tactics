//! Render a showcase terrain headlessly:
//! `cargo run -p tt-render --example terrain_showcase --release`
//! Writes target/screenshots/terrain_{wide,zoom}.png, then the same ground after a fight
//! (scorched, sooted, rimed and stained craters, three still glowing; #513) as
//! terrain_fight{,_zoom}.png (terrain_fight_before.png is the close-up before), and
//! prints sync/GPU timings.

use glam::Vec2;
use tt_proto::{Fx, IVec2, MaterialId, RayEnd, SimEvent, Vec2Fx};
use tt_render::camera::Camera;
use tt_render::capture::{render_png, CAPTURE_FORMAT};
use tt_render::terrain::TerrainPalette;
use tt_render::{FrameParams, Gpu, Renderer};
use tt_terrain::{materials as m, MaterialTable, PaintMode, Terrain};

/// The showcase's ground line.
fn height(x: f64) -> f64 {
    380.0 + 110.0 * (x * 0.0031).sin() + 55.0 * (x * 0.0113 + 1.3).sin() + 18.0 * (x * 0.041).sin()
}

/// The showcase's craters: x, radius, and the weapon whose blast made it.
const CRATERS: [(i32, i32, &str); 6] = [
    (560, 44, "bazooka"),
    (640, 30, "grenade"),
    (1000, 70, "lava_bomb"),
    (1380, 40, "freeze_ray"),
    (1820, 52, "acid_flask"),
    (260, 36, "dynamite"),
];

fn showcase() -> Terrain {
    let (w, h) = (2048u32, 768u32);
    let mut t = Terrain::new(w, h, &MaterialTable::standard());
    t.fill_with(|x, y| {
        let (xf, yf) = (x as f64, y as f64);
        let top = height(xf);
        if y as u32 >= h - 24 {
            m::BEDROCK
        } else if yf > top + 120.0 + 30.0 * (xf * 0.02).sin() {
            m::ROCK
        } else if yf > top {
            m::SOIL
        } else {
            m::AIR
        }
    });
    // Ice ledge, lava pocket, girders, concrete bridge.
    t.paint_capsule(
        IVec2::new(1500, 300),
        IVec2::new(1700, 330),
        14,
        m::ICE,
        PaintMode::OnlyAir,
    );
    t.carve_circle(IVec2::new(820, 560), 60);
    t.paint_poly(
        &[
            IVec2::new(762, 570),
            IVec2::new(880, 570),
            IVec2::new(880, 640),
            IVec2::new(762, 640),
        ],
        m::LAVA,
        PaintMode::OnlyAir,
    );
    t.paint_capsule(
        IVec2::new(300, 230),
        IVec2::new(460, 205),
        5,
        m::GIRDER,
        PaintMode::OnlyAir,
    );
    t.paint_capsule(
        IVec2::new(1080, 300),
        IVec2::new(1260, 300),
        6,
        m::CONCRETE,
        PaintMode::OnlyAir,
    );
    // Battle damage: craters and a tunnel.
    for (x, r, _) in CRATERS {
        let y = height(x as f64) as i32 + 6;
        t.carve_circle(IVec2::new(x, y), r as u32);
    }
    t.carve_capsule(IVec2::new(1100, 520), IVec2::new(1400, 470), 14);
    t.finish_tick();
    t
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let gpu = Gpu::new_headless()?;
    let size = (1920, 1080);
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, size);
    let mut terrain = showcase();
    let t0 = std::time::Instant::now();
    let s = r.set_terrain(&gpu, &terrain, &TerrainPalette::grassland());
    println!(
        "initial upload: {:?} in {:.2} ms",
        s,
        t0.elapsed().as_secs_f64() * 1e3
    );

    // Incremental: one bazooka crater.
    terrain.carve_circle(IVec2::new(700, 520), 44);
    terrain.finish_tick();
    let t0 = std::time::Instant::now();
    let s = r.sync_terrain(&gpu, &terrain);
    println!(
        "crater sync: {:?} in {:.3} ms",
        s,
        t0.elapsed().as_secs_f64() * 1e3
    );

    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/screenshots");
    let vp = Vec2::new(size.0 as f32, size.1 as f32);
    let wide = FrameParams {
        camera: Camera::new(Vec2::new(1024.0, 400.0), 0.94, vp),
        time: 1.0,
        ..Default::default()
    };
    // Warm the timing ring.
    for _ in 0..8 {
        render_png(&gpu, &mut r, &wide, &out.join("terrain_wide.png"))?;
    }
    for t in r.timings() {
        println!("gpu pass {:<12} {:.4} ms", t.name, t.ms);
    }
    let zoom = FrameParams {
        camera: Camera::new(Vec2::new(760.0, 470.0), 3.0, vp),
        time: 1.0,
        ..Default::default()
    };
    render_png(&gpu, &mut r, &zoom, &out.join("terrain_zoom.png"))?;
    println!("wrote {}/terrain_{{wide,zoom}}.png", out.display());

    // After a fight (#513): the same craters, scarred by the blasts that made them (as the
    // app does with each frame's events). Three went off just now, so their rims glow.
    let fight_zoom = FrameParams {
        camera: Camera::new(Vec2::new(900.0, 470.0), 2.2, vp),
        time: 1.0,
        ..zoom
    };
    render_png(
        &gpu,
        &mut r,
        &fight_zoom,
        &out.join("terrain_fight_before.png"),
    )?;
    let content = tt_content::load::workspace_content();
    r.set_weapons(&content);
    let id = |w: &str| content.weapons.id_of(w);
    let boom = |x: i32, y: i32, r: i32, w: &str| SimEvent::Explosion {
        pos: Vec2Fx::from_ints(x, y),
        radius: Fx::from_int(r),
        shake: Fx::HALF,
        weapon: id(w),
    };
    let ground = |x: i32| height(x as f64) as i32;
    let mut old: Vec<SimEvent> = CRATERS
        .iter()
        .filter(|(_, _, w)| !matches!(*w, "grenade" | "lava_bomb"))
        .map(|&(x, r, w)| boom(x, ground(x) + 6, r, w))
        .collect();
    // A minigun's rounds stitched up a slope, and napalm flames that landed and burned.
    for k in 0..14 {
        let x = 1480 + k * 6 + (k % 3) * 2;
        old.push(SimEvent::Ray {
            weapon: id("minigun").unwrap_or(tt_proto::WeaponId(0)),
            from: Vec2Fx::from_ints(1400, 200),
            to: Vec2Fx::from_ints(x, ground(x) + 1),
            end: RayEnd::Terrain(MaterialId(1)),
        });
    }
    for x in [930, 948, 1063, 1081, 1097] {
        old.push(SimEvent::FireLanded {
            pos: Vec2Fx::from_ints(x, ground(x) - 1),
        });
    }
    r.scar(&old, Some(-100.0));
    let fresh = [
        boom(640, ground(640) + 6, 30, "grenade"),
        boom(1000, ground(1000) + 6, 70, "lava_bomb"),
        boom(700, 520, 44, "bazooka"),
    ];
    r.scar(&fresh, Some(0.6));
    let at = |frame: &FrameParams| FrameParams {
        time: 1.0,
        ..*frame
    };
    render_png(&gpu, &mut r, &at(&wide), &out.join("terrain_fight.png"))?;
    render_png(
        &gpu,
        &mut r,
        &at(&fight_zoom),
        &out.join("terrain_fight_zoom.png"),
    )?;
    println!("wrote {}/terrain_fight{{,_zoom}}.png", out.display());
    Ok(())
}
