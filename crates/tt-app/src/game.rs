//! Window-agnostic game state: the sim, its fixed-step clock, camera and local input.
//!
//! Phase 1: local input feeds `TickInput` directly. With netcode (#46/#47) the same
//! `TickInput`s flow through the in-process host instead; nothing else changes.

use glam::Vec2;
use tt_proto::{Command, IVec2, MapParams, MapSize, MapTypeId, ThemeId, TickInput};
use tt_render::camera::{Camera, CameraController};
use tt_render::scene::{Echo, SceneSnapshot};
use tt_sim::{Content, MapRequirements, World, TICKS_PER_SECOND};
use tt_ui::input::{InputMapper, MapContext, Settings, UiAction};

/// Fixed sim step in seconds.
pub const STEP_S: f64 = 1.0 / TICKS_PER_SECOND as f64;
/// Never simulate more than this many ticks per frame (spiral-of-death guard).
const MAX_STEPS_PER_FRAME: u32 = 8;
/// Crater radius for a click (bazooka-sized).
pub const CLICK_RADIUS: u16 = 44;

/// Per-frame stats for the title bar / headless report.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStats {
    /// Sim ticks run this frame.
    pub ticks: u32,
    /// Wall time spent in `World::step` this frame (ms).
    pub sim_ms: f64,
}

/// The running game.
pub struct Game {
    /// Simulation state.
    pub world: World,
    /// Immutable content.
    pub content: Content,
    /// Camera.
    pub camera: CameraController,
    /// Map parameters the match was generated from (theme drives the background).
    pub map: MapParams,
    /// Local keyboard mapping (§11.3).
    pub input: InputMapper,
    /// Snapshots before and after the last sim tick (render interpolates between them).
    pub snapshots: (SceneSnapshot, SceneSnapshot),
    /// Sim events from this frame's ticks, for the renderer and audio.
    pub frame_events: Vec<tt_proto::SimEvent>,
    /// HUD animation state and this frame's HUD (§11.2).
    pub hud: (tt_ui::hud::HudState, tt_render::hud::HudBatch),
    last_dt: f32,
    accumulator: f64,
    pending: Vec<Command>,
    time: f64,
}

impl Game {
    /// A new match on a generated map.
    pub fn new(seed: u64, size: MapSize, viewport: Vec2) -> anyhow::Result<Game> {
        let content = Content::default();
        let map = MapParams {
            map_type: MapTypeId("classic_hills".into()),
            theme: ThemeId("grassland".into()),
            size,
            seed,
            water_level: tt_proto::Fx::from_ratio(1, 10),
            cavern: false,
            object_density: tt_proto::Fx::ZERO,
            bridges: 0,
            custom: Default::default(),
        };
        let (mut world, _spawns) =
            World::generate(seed, &content, &map, &MapRequirements::for_match(2, 4))
                .map_err(|e| anyhow::anyhow!("map generation failed: {e}"))?;
        world.rules.debug_input = true; // Phase 1 click-to-carve demo
        let (w, h) = (world.terrain.width() as f32, world.terrain.height() as f32);
        let zoom = (viewport.x / w).max(viewport.y / h) * 1.02;
        let mut camera = CameraController::new(Camera::new(Vec2::new(w, h) * 0.5, zoom, viewport));
        camera.bounds = Some((Vec2::new(-64.0, -400.0), Vec2::new(w + 64.0, h + 64.0)));
        camera.zoom_limits = (zoom * 0.8, 6.0);
        Ok(Game {
            world,
            content,
            camera,
            map,
            input: InputMapper::new(load_settings()),
            snapshots: Default::default(),
            frame_events: Vec::new(),
            hud: Default::default(),
            last_dt: 0.0,
            accumulator: 0.0,
            pending: Vec::new(),
            time: 0.0,
        })
    }

    /// Queue a crater at a screen position (applied on the next sim tick).
    pub fn click(&mut self, screen: Vec2) {
        let w = self.camera.render_camera().screen_to_world(screen);
        self.pending.push(Command::DebugCarve {
            at: IVec2::new(w.x.floor() as i32, w.y.floor() as i32),
            radius: CLICK_RADIUS,
        });
    }

    /// Advance wall-clock time by `dt` seconds: run whole sim ticks, update the camera.
    pub fn update(&mut self, dt: f64) -> FrameStats {
        self.time += dt;
        self.last_dt = dt as f32;
        self.accumulator = (self.accumulator + dt).min(STEP_S * MAX_STEPS_PER_FRAME as f64);
        let mut stats = FrameStats::default();
        self.frame_events.clear();
        if self.snapshots.1.tick == 0 && self.snapshots.1.worms.is_empty() {
            let s = SceneSnapshot::capture(&self.world, &self.content);
            self.snapshots = (s.clone(), s);
        }
        while self.accumulator >= STEP_S {
            self.accumulator -= STEP_S;
            // Local input goes to whichever player controls the active worm (hot-seat: the
            // keyboard plays every local team). One command per player per tick; the rest
            // wait for later ticks.
            let players = self
                .world
                .teams
                .iter()
                .map(|t| t.player.0 as usize + 1)
                .max()
                .unwrap_or(1);
            let mut input = TickInput::empty(self.world.tick, players);
            let slot = self.world.active.map_or(0, |a| a.player.0 as usize);
            let mut mine = self.input.next_tick().input;
            if mine.command.is_none() && !self.pending.is_empty() {
                mine.command = Some(self.pending.remove(0));
            }
            input.players[slot] = mine;
            let t0 = std::time::Instant::now();
            self.world.step(&input, &self.content);
            stats.sim_ms += t0.elapsed().as_secs_f64() * 1e3;
            stats.ticks += 1;
            for e in self.world.events.drain() {
                if let tt_proto::SimEvent::TerrainCarved { radius, .. } = e {
                    self.camera.add_trauma((radius as f32 / 120.0).min(0.6));
                }
                self.frame_events.push(e);
            }
            let next = SceneSnapshot::capture(&self.world, &self.content);
            self.snapshots.0 = std::mem::replace(&mut self.snapshots.1, next);
        }
        self.camera.update(dt as f32);
        stats
    }

    /// Background for this match's theme (placeholder built-ins until #41).
    pub fn background(&self) -> tt_render::BackgroundTheme {
        tt_render::BackgroundTheme::builtin_or_default(&self.map.theme.0)
    }

    /// Drain this frame's key presses: queue sim commands, return presentation actions.
    pub fn ui_actions(&mut self) -> Vec<UiAction> {
        let timed = self
            .world
            .turn
            .weapon
            .and_then(|w| self.content.weapons.get(w))
            .and_then(|w| w.fuse.as_ref())
            .is_some_and(|f| f.adjustable);
        let ctx = MapContext {
            timed_weapon: timed,
            weapons: Some(&self.content.weapons),
        };
        let actions = self.input.take_ui_actions(&ctx);
        for a in &actions {
            if *a == UiAction::CenterCamera {
                if let Some(w) = self.world.active.and_then(|a| self.world.worms.get(a.worm)) {
                    let p = w.pos;
                    let f = |v: tt_proto::Fx| v.raw() as f32 / 4_294_967_296.0;
                    self.camera.camera.center = Vec2::new(f(p.x), f(p.y));
                }
            }
        }
        actions
    }

    /// Interpolation factor between the two snapshots (§4.1).
    pub fn alpha(&self) -> f32 {
        (self.accumulator / STEP_S).clamp(0.0, 1.0) as f32
    }

    /// Presentation-only prediction for the local active worm (§12.4).
    pub fn echo(&self) -> Echo {
        let held = tt_ui::input::LocalEcho {
            held: self.input.held_buttons(),
        };
        let cur = &self.snapshots.1;
        let Some(active) = cur.active else {
            return Echo::default();
        };
        let Some(w) = cur.worms.iter().find(|w| w.id == active.worm) else {
            return Echo::default();
        };
        let (lo, hi) = active.aim_range;
        Echo {
            aim_deg: Some(held.predicted_aim(w.aim_deg, self.alpha(), 1.0, lo, hi)),
            facing: Some(held.predicted_facing(w.facing as i32) as f32),
        }
    }

    /// Lay out this frame's HUD into `self.hud.1`.
    pub fn build_hud(&mut self) {
        let echo = self.echo();
        let camera = self.camera.render_camera();
        let (state, batch) = &mut self.hud;
        let (prev, cur) = &self.snapshots;
        state.build(
            batch,
            prev,
            cur,
            (self.accumulator / STEP_S).clamp(0.0, 1.0) as f32,
            &camera,
            echo.aim_deg,
            self.time as f32,
            self.last_dt,
            tt_ui::hud::HudStyle::default(),
        );
    }

    /// Time in seconds since start (animation clock).
    pub fn time(&self) -> f32 {
        self.time as f32
    }

    /// Frame parameters for the renderer.
    pub fn frame_params(&self) -> tt_render::FrameParams {
        tt_render::FrameParams {
            camera: self.camera.render_camera(),
            time: self.time as f32,
            ..Default::default()
        }
    }
}

/// `~/.terraform-tactics/settings.ron`, or defaults (a broken file is reported, not fatal).
fn load_settings() -> Settings {
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) else {
        return Settings::default();
    };
    let path = std::path::Path::new(&home).join(".terraform-tactics/settings.ron");
    Settings::load_or_default(&path).unwrap_or_else(|e| {
        eprintln!("settings: {}: {e}; using defaults", path.display());
        Settings::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_step_is_frame_rate_independent() {
        let run = |fps: f64, seconds: f64| {
            let mut g = Game::new(3, MapSize::Small, Vec2::new(1280.0, 720.0)).unwrap();
            let frames = (fps * seconds) as u32;
            for _ in 0..frames {
                g.update(1.0 / fps);
            }
            g.world.tick
        };
        let (a, b) = (run(60.0, 2.0), run(144.0, 2.0));
        assert!((a as i64 - b as i64).abs() <= 1, "{a} vs {b}");
    }

    #[test]
    fn click_carves_through_the_sim() {
        let mut g = Game::new(3, MapSize::Small, Vec2::new(1280.0, 720.0)).unwrap();
        // Find a solid pixel under the screen centre column and click it.
        let cam = g.camera.render_camera();
        let x = cam.center.x as i32;
        let y = (0..g.world.terrain.height() as i32)
            .find(|&y| g.world.terrain.is_solid(x, y + 10))
            .unwrap()
            + 10;
        let screen = cam.world_to_screen(Vec2::new(x as f32 + 0.5, y as f32 + 0.5));
        let before = g.world.checksum();
        g.click(screen);
        g.update(STEP_S * 1.01);
        assert!(!g.world.terrain.is_solid(x, y), "carved at the click");
        assert_ne!(g.world.checksum(), before);
    }
}
