//! Sprites + particles over a live match: `cargo run -p tt-render --example scene_showcase --release`
//! (run `cargo xtask assets` first for real art). Writes `target/screenshots/scene_*.png`.

use glam::Vec2;
use std::path::Path;
use tt_proto::{
    Buttons, Command, Fx, MapParams, MapSize, MapTypeId, PlayerId, PlayerInput, ThemeId, TickInput,
};
use tt_render::camera::Camera;
use tt_render::capture::{render_png, CAPTURE_FORMAT};
use tt_render::scene::{Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::TeamSetup;
use tt_sim::{MapRequirements, World};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (content, _) = tt_content::load::load_dir(&root.join("content"))?;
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
        World::generate(4, &content, &map, &MapRequirements::for_match(2, 4))?;
    let teams = [
        TeamSetup {
            player: PlayerId(0),
            worms: 4,
        },
        TeamSetup {
            player: PlayerId(1),
            worms: 4,
        },
    ];
    world
        .setup_match(&teams, &spawns, Fx::from_int(100))
        .map_err(|e| format!("{e:?}"))?;
    // Vehicles (§9.2): a tank with the first worm aboard, and an empty helicopter.
    let worm_ids: Vec<_> = world.worms.iter().map(|(id, _)| id).collect();
    for (i, kind) in ["tank", "helicopter"].iter().enumerate() {
        let (Some(k), Some(&w)) = (content.vehicle_id(kind), worm_ids.get(i * 4)) else {
            continue;
        };
        let feet = world.worms.get(w).ok_or("worm")?.pos
            + tt_fixed::Vec2Fx::new(Fx::from_int(if i == 0 { 0 } else { 40 }), Fx::from_int(5));
        if let Some(v) = world.spawn_vehicle(&content, tt_proto::VehicleKindId(k), feet) {
            if i == 0 {
                world.board(&content, w, v);
            }
        }
    }

    let gpu = Gpu::new_headless()?;
    let size = (1600, 900);
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, size);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(&gpu, &world.terrain, &TerrainPalette::grassland());
    if let Err(e) = r.load_sprites(&gpu, &root.join("assets/generated")) {
        println!("sprites: {e} (using fallback boxes; run `cargo xtask assets`)");
    }

    let bazooka = content.weapons.id_of("bazooka").ok_or("bazooka")?;
    let out = root.join("target/screenshots");
    let mut prev = SceneSnapshot::capture(&world, &content);
    let mut shots = 0;
    let mut boom_at: Option<Vec2> = None;
    for t in 0..400u64 {
        // Active player: select bazooka, aim ~35° up, charge 45 ticks, release.
        let me = world.active.map_or(0, |a| a.player.0 as usize);
        let (buttons, command) = match t {
            2 => (
                Buttons::empty(),
                Some(Command::SelectWeapon { weapon: bazooka }),
            ),
            10..=44 => (Buttons::UP, None),
            50..=95 => (Buttons::FIRE, None),
            _ => (Buttons::empty(), None),
        };
        let mut input = TickInput::empty(t, 2);
        input.players[me] = PlayerInput { buttons, command };
        world.step(&input, &content);
        let events: Vec<_> = world.events.drain().collect();
        for e in &events {
            if let tt_proto::SimEvent::Explosion { pos, .. } = e {
                let f = |v: Fx| v.raw() as f32 / 4_294_967_296.0;
                boom_at = Some(Vec2::new(f(pos.x), f(pos.y)));
            }
        }
        r.scene().state.on_events(&events);
        let cur = SceneSnapshot::capture(&world, &content);
        r.sync_terrain(&gpu, &world.terrain);
        let time = t as f32 / 60.0;
        r.lighting().on_events(&events, time);
        let focus = cur
            .projectiles
            .first()
            .map(|p| p.pos)
            .or(boom_at)
            .or_else(|| {
                cur.active
                    .and_then(|a| cur.worms.iter().find(|w| w.id == a.worm))
                    .map(|w| w.pos)
            })
            .unwrap_or(Vec2::new(1024.0, 500.0));
        let frame = FrameParams {
            camera: Camera::new(focus, 1.6, Vec2::new(size.0 as f32, size.1 as f32)),
            time,
            ..Default::default()
        };
        r.scene().prepare(&prev, &cur, 1.0, Echo::default(), time);
        let name = match t {
            40 => Some("scene_aim.png"),
            _ if !cur.projectiles.is_empty() && shots == 0 && t > 110 => {
                shots = 1;
                Some("scene_flight.png")
            }
            _ if events
                .iter()
                .any(|e| matches!(e, tt_proto::SimEvent::Explosion { .. })) =>
            {
                shots = 2;
                None
            }
            _ => None,
        };
        let boom_frame = shots == 2 && name.is_none();
        if let Some(n) = name {
            render_png(&gpu, &mut r, &frame, &out.join(n))?;
        } else if boom_frame {
            // A few frames after the explosion so particles have spread; the flash frame
            // shows lights + bloom + aberration at their peak.
            for k in 0..8 {
                let f = FrameParams {
                    time: time + k as f32 / 60.0,
                    ..frame
                };
                r.scene().prepare(&prev, &cur, 1.0, Echo::default(), f.time);
                if k == 2 {
                    render_png(&gpu, &mut r, &f, &out.join("scene_flash.png"))?;
                    let off = FrameParams {
                        post: tt_render::post::PostParams::OFF,
                        ..f
                    };
                    render_png(&gpu, &mut r, &off, &out.join("scene_flash_nopost.png"))?;
                }
                render_png(&gpu, &mut r, &f, &out.join("scene_boom.png"))?;
            }
            shots = 3;
        } else {
            // Keep the GPU particle simulation advancing.
            let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: CAPTURE_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            r.render(&gpu, &tex.create_view(&Default::default()), &frame);
        }
        prev = cur;
    }
    // The sea: a view straddling the water line.
    let f = |v: Fx| v.raw() as f32 / 4_294_967_296.0;
    let level = f(world.terrain.water_level);
    let sea = FrameParams {
        camera: Camera::new(
            Vec2::new(world.terrain.width() as f32 * 0.5, level - 120.0),
            1.2,
            Vec2::new(size.0 as f32, size.1 as f32),
        ),
        time: 3.0,
        water_level: Some(level),
        ..Default::default()
    };
    render_png(&gpu, &mut r, &sea, &out.join("scene_water.png"))?;
    // Lava: fill a valley and let it glow.
    let cx = world.terrain.width() as i32 / 2;
    let top = (0..world.terrain.height() as i32)
        .find(|&y| world.terrain.is_solid(cx, y))
        .unwrap_or(400);
    for y in (top - 30)..top {
        for x in (cx - 60)..(cx + 60) {
            tt_sim::liquid::pour(&mut world, x, y, tt_terrain::materials::LAVA);
        }
    }
    for t in 0..600u64 {
        world.step(&TickInput::empty(world.tick, 2), &content);
        let _ = t;
    }
    world.terrain.finish_tick();
    r.sync_terrain(&gpu, &world.terrain);
    let cam = Camera::new(
        Vec2::new(cx as f32, top as f32 - 40.0),
        2.0,
        Vec2::new(size.0 as f32, size.1 as f32),
    );
    let lights = tt_render::lighting::lava_lights(&world.terrain, cam.visible_rect(64.0), 24);
    r.lighting().set_steady(lights);
    let lava = FrameParams {
        camera: cam,
        time: 4.0,
        ..Default::default()
    };
    render_png(&gpu, &mut r, &lava, &out.join("scene_lava.png"))?;
    for t in r.timings() {
        println!("gpu pass {:<12} {:.4} ms", t.name, t.ms);
    }
    println!(
        "wrote {}/scene_{{aim,flight,flash,flash_nopost,boom,water,lava}}.png",
        out.display()
    );
    Ok(())
}
