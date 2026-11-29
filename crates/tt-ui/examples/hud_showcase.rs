//! HUD over a live match: `cargo run -p tt-ui --example hud_showcase --release`
//! (run `cargo xtask assets` first). Writes `target/screenshots/hud_*.png`.

use glam::Vec2;
use std::path::Path;
use tt_proto::{
    Buttons, Command, Fx, MapParams, MapSize, MapTypeId, PlayerId, PlayerInput, ThemeId, TickInput,
};
use tt_render::camera::Camera;
use tt_render::capture::{render_png, CAPTURE_FORMAT};
use tt_render::hud::HudBatch;
use tt_render::scene::{Echo, SceneSnapshot};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_sim::turn::TeamSetup;
use tt_sim::{MapRequirements, World};
use tt_ui::hud::{HudState, HudStyle};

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
        World::generate(4, &content, &map, &MapRequirements::for_match(3, 3))?;
    let teams: Vec<TeamSetup> = (0..3)
        .map(|p| TeamSetup {
            player: PlayerId(p),
            worms: 3,
        })
        .collect();
    world
        .setup_match(&teams, &spawns, Fx::from_int(100))
        .map_err(|e| format!("{e:?}"))?;

    let gpu = Gpu::new_headless()?;
    let size = (1600u32, 900u32);
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, size);
    r.set_background(&BackgroundTheme::grassland());
    r.set_terrain(&gpu, &world.terrain, &TerrainPalette::grassland());
    r.load_sprites(&gpu, &root.join("assets/generated"))?;

    let bazooka = content.weapons.id_of("bazooka").ok_or("bazooka")?;
    let mut hud = HudState::default();
    let mut batch = HudBatch::default();
    let out = root.join("target/screenshots");
    let mut prev = SceneSnapshot::capture(&world, &content);
    for t in 0..1400u64 {
        let me = world.active.map_or(0, |a| a.player.0 as usize);
        let (buttons, command) = match t % 400 {
            2 => (
                Buttons::empty(),
                Some(Command::SelectWeapon { weapon: bazooka }),
            ),
            10..=40 => (Buttons::UP, None),
            50..=95 => (Buttons::FIRE, None),
            _ => (Buttons::empty(), None),
        };
        let mut input = TickInput::empty(t, 3);
        input.players[me] = PlayerInput { buttons, command };
        world.step(&input, &content);
        let events: Vec<_> = world.events.drain().collect();
        r.scene().state.on_events(&events);
        let cur = SceneSnapshot::capture(&world, &content);
        let shot = match t {
            75 => Some("hud_charge.png"),
            1300 => Some("hud_later.png"),
            _ => None,
        };
        hud.build(
            &mut batch,
            &prev,
            &cur,
            1.0,
            &Camera::new(
                Vec2::new(1024.0, 470.0),
                0.85,
                Vec2::new(size.0 as f32, size.1 as f32),
            ),
            None,
            t as f32 / 60.0,
            1.0 / 60.0,
            HudStyle::default(),
        );
        if let Some(name) = shot {
            r.sync_terrain(&gpu, &world.terrain);
            let time = t as f32 / 60.0;
            r.scene().prepare(&prev, &cur, 1.0, Echo::default(), time);
            r.hud().prepare(&batch);
            let frame = FrameParams {
                camera: Camera::new(
                    Vec2::new(1024.0, 470.0),
                    0.85,
                    Vec2::new(size.0 as f32, size.1 as f32),
                ),
                time,
                ..Default::default()
            };
            render_png(&gpu, &mut r, &frame, &out.join(name))?;
        }
        prev = cur;
    }
    println!("wrote {}/hud_{{charge,later}}.png", out.display());
    Ok(())
}
