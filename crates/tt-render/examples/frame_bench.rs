//! GPU frame cost on a heavy scene (#587): a large wildlands map, 8 teams of 4, blasts
//! every half second (craters, lights, particles, smoke), weather and the sea in view.
//!
//! `cargo run --release -p tt-render --example frame_bench [-- WIDTHxHEIGHT [STYLE [QUALITY
//! [cluster]]]]` (default 2560x1440 classic high; `-- 1920x1080 classic low`).
//! `WGPU_POWER_PREF=low` measures the integrated GPU. `cluster` (#550) adds 24 blasts at
//! once in view every 1.5 s, the worst a cluster bomb or a meteor shower throws at it.
//! Prints the mean GPU time of every pass, the CPU cost of building the scene, and the
//! whole frame's wall time with the GPU waited on.

use glam::Vec2;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;
use tt_proto::{Fx, IVec2, MapParams, MapSize, MapTypeId, PlayerId, SimEvent, ThemeId, TickInput};
use tt_render::camera::Camera;
use tt_render::capture::CAPTURE_FORMAT;
use tt_render::scene::{Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::TeamSetup;
use tt_sim::{MapRequirements, World};

const WARMUP: u32 = 60;
const FRAMES: u32 = 300;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let size = args
        .first()
        .and_then(|s| s.split_once('x'))
        .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
        .unwrap_or((2560u32, 1440u32));
    let style = args
        .get(1)
        .and_then(|s| tt_render::style::GraphicsStyle::from_id(s, [0.9, 0.75, 0.55]))
        .unwrap_or_default();
    let quality = match args.get(2).map(String::as_str) {
        Some("medium") => tt_render::Quality::Medium,
        Some("low") => tt_render::Quality::Low,
        _ => tt_render::Quality::High,
    };
    let cluster = args.get(3).is_some_and(|a| a == "cluster");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (content, _) = tt_content::load::load_dir(&root.join("content"))?;
    let theme = content.themes.get("grassland").ok_or("theme")?;
    let map = MapParams {
        map_type: MapTypeId("wildlands".into()),
        theme: ThemeId("grassland".into()),
        size: MapSize::Large,
        seed: 7,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: Fx::from_ratio(15, 100),
        bridges: 1,
        custom: Default::default(),
    };
    let (mut world, spawns) =
        World::generate(7, &content, &map, &MapRequirements::for_match(8, 4))?;
    let teams: Vec<TeamSetup> = (0..8)
        .map(|i| TeamSetup {
            player: PlayerId(i),
            worms: 4,
        })
        .collect();
    world
        .setup_match(&teams, &spawns, Fx::from_int(100))
        .map_err(|e| format!("{e:?}"))?;

    let gpu = Gpu::new_headless()?;
    println!("adapter: {}", gpu.describe());
    println!(
        "size: {}x{}, style: {style:?}, quality: {quality:?}",
        size.0, size.1
    );
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, size);
    r.set_style(style);
    r.set_quality(&gpu, quality);
    r.set_background(&BackgroundTheme::from_theme(theme));
    r.set_terrain(&gpu, &world.terrain, &TerrainPalette::from_theme(theme));
    r.set_weapons(&content);
    if let Err(e) = r.load_sprites(&gpu, &root.join("assets/generated")) {
        println!("sprites: {e} (fallback boxes; run `cargo xtask assets`)");
    }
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
    let view = tex.create_view(&Default::default());

    let blast = content.weapons.id_of("bazooka");
    let f = tt_render::scene::to_f32;
    let level = f(world.terrain.water_level);
    let (w, h) = (world.terrain.width() as i32, world.terrain.height() as i32);
    let mut prev = SceneSnapshot::capture(&world, &content);
    let (mut gpu_ms, mut cpu_ms, mut wall_ms) = (BTreeMap::<&str, f64>::new(), 0.0, 0.0);
    let mut samples = 0u32;
    let mut worst = 0.0f64;
    for t in 0..(WARMUP + FRAMES) as u64 {
        let start = Instant::now();
        world.step(&TickInput::empty(t, 8), &content);
        let mut events: Vec<SimEvent> = world.events.drain().collect();
        // A blast on the surface every 30 ticks, walking across the map.
        if t % 30 == 0 {
            let x = (w / 2 + ((t as i32 / 30) * 97) % 900 - 450).clamp(40, w - 40);
            let y = (0..h)
                .find(|&y| world.terrain.is_solid(x, y))
                .unwrap_or(h / 2);
            let c = IVec2::new(x, y);
            world.terrain.carve_circle(c, 40);
            let pos = tt_proto::Vec2Fx::new(Fx::from_int(x), Fx::from_int(y));
            events.push(SimEvent::TerrainCarved {
                center: c,
                radius: 40,
            });
            events.push(SimEvent::Explosion {
                pos,
                radius: Fx::from_int(44),
                shake: Fx::from_ratio(6, 10),
                weapon: blast,
            });
        }
        let time = t as f32 / 60.0;
        // 24 at once round the middle of the view (#550).
        if cluster && t % 90 == 45 {
            let cx = w as f32 / 2.0 + (time * 0.7).sin() * 200.0;
            for k in 0..24 {
                let x = (cx + (k as f32 - 11.5) * 22.0) as i32;
                let y = (0..h)
                    .find(|&y| world.terrain.is_solid(x, y))
                    .unwrap_or(h / 2);
                events.push(SimEvent::Explosion {
                    pos: tt_proto::Vec2Fx::new(Fx::from_int(x), Fx::from_int(y)),
                    radius: Fx::from_int(20),
                    shake: Fx::from_ratio(2, 10),
                    weapon: blast,
                });
            }
        }
        let cur = SceneSnapshot::capture(&world, &content);
        r.scene().state.read_terrain(&events, &world.terrain);
        r.scene().state.on_events(&events);
        r.scar(&events, Some(time));
        r.lighting().on_events(&events, time);
        r.sync_terrain(&gpu, &world.terrain);
        // Look across the middle of the map at play zoom, the sea along the bottom.
        let zoom = size.1 as f32 / 400.0;
        let centre = Vec2::new(
            w as f32 / 2.0 + (time * 0.7).sin() * 200.0,
            level - size.1 as f32 / zoom * 0.3,
        );
        let cam = Camera::new(centre, zoom, Vec2::new(size.0 as f32, size.1 as f32));
        r.scene().state.view = Some(cam.visible_rect(48.0));
        r.scene().prepare(&prev, &cur, 1.0, Echo::default(), time);
        let cpu = start.elapsed().as_secs_f64() * 1e3;
        let frame = FrameParams {
            camera: cam,
            time,
            water_level: Some(level),
            ..Default::default()
        };
        r.render(&gpu, &view, &frame);
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        let wall = start.elapsed().as_secs_f64() * 1e3;
        if t >= WARMUP as u64 {
            samples += 1;
            cpu_ms += cpu;
            wall_ms += wall;
            worst = worst.max(wall);
            for p in r.timings() {
                *gpu_ms.entry(p.name).or_default() += p.ms as f64;
            }
        }
        prev = cur;
    }
    let n = samples as f64;
    let mut rows: Vec<_> = gpu_ms.iter().map(|(k, v)| (*k, v / n)).collect();
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    let total: f64 = rows.iter().map(|r| r.1).sum();
    println!("GPU per pass (mean ms over {samples} frames):");
    for (name, ms) in &rows {
        println!("  {name:<22} {ms:7.3}");
    }
    println!("  {:<22} {total:7.3}", "TOTAL");
    println!("CPU scene build  {:7.3} ms", cpu_ms / n);
    println!(
        "wall frame       {:7.3} ms (worst {worst:.2}) -> {:.0} fps",
        wall_ms / n,
        1e3 / (wall_ms / n)
    );
    Ok(())
}
