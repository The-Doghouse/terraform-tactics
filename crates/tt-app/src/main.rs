//! Terraform Tactics — the game binary (CLAUDE.md §2, §4.1, §10).
//!
//! A local hot-seat match (Phase 2): `--teams N` teams of 4 on a generated `classic_hills`
//! map, one keyboard (§11.3 controls; F1–F3 select bazooka/grenade/shotgun). The match is
//! recorded live and auto-saved to `~/.terraform-tactics/replays/` when it ends or on quit;
//! verify it with `cargo xtask verify-replay <file>`. Right/middle-drag pans, wheel zooms,
//! Esc quits, Enter starts a new match after one ends. `--debug-carve` re-enables
//! click-to-carve. FPS, sim and GPU timings are shown in the title bar.
//!
//! `--headless [--frames N] [--out FILE]` runs the same game offscreen with scripted clicks
//! and writes a PNG (for machines without a display, and for CI smoke tests).
#![forbid(unsafe_code)]

mod game;

use anyhow::{Context, Result};
use game::{Game, HostMode, MatchConfig, NetMode};
use glam::Vec2;
use std::sync::Arc;
use std::time::Instant;
use tt_proto::MapSize;
use tt_render::{Gpu, Renderer};
use tt_ui::input::KeyName;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

// Pre-wired dependency edges (CLAUDE.md §2). Remove a line once the crate is used for real.
use tt_audio::{AudioEngine, SpeechBank, Volumes};
use tt_content as _;
use tt_fixed as _;
use tt_mapgen as _;
use tt_replay as _;

struct Args {
    headless: bool,
    frames: u32,
    out: std::path::PathBuf,
    seed: u64,
    size: MapSize,
    vsync: bool,
    teams: u8,
    debug_carve: bool,
    scheme: String,
    map_type: Option<String>,
    theme: Option<String>,
    ai_teams: u8,
    ai_level: u8,
    net: NetMode,
}

impl Args {
    fn match_config(&self) -> MatchConfig {
        MatchConfig {
            seed: self.seed,
            size: self.size,
            teams: self.teams,
            debug_carve: self.debug_carve || self.headless,
            scheme: self.scheme.clone(),
            map_type: self.map_type.clone(),
            theme: self.theme.clone(),
            ai_teams: self.ai_teams,
            ai_level: self.ai_level,
            // The windowed game hosts on tokio; the headless renderer pumps the host
            // itself so its scripted frames are exact.
            host: if self.headless {
                HostMode::Inline
            } else {
                HostMode::Background
            },
            net: self.net.clone(),
        }
    }
}

fn parse_args() -> Result<Args> {
    let mut a = Args {
        headless: false,
        frames: 600,
        out: "target/screenshots/app.png".into(),
        seed: 1,
        size: MapSize::Medium,
        vsync: true,
        teams: 2,
        debug_carve: false,
        scheme: "intermediate".into(),
        map_type: None,
        theme: None,
        ai_teams: 0,
        ai_level: 3,
        net: NetMode::Local,
    };
    let mut host_bind: Option<std::net::SocketAddr> = None;
    let mut remote = 1u8;
    let mut via_relay = false;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--headless" => a.headless = true,
            "--no-vsync" => a.vsync = false,
            "--frames" => a.frames = it.next().context("--frames N")?.parse()?,
            "--out" => a.out = it.next().context("--out FILE")?.into(),
            "--seed" => a.seed = it.next().context("--seed S")?.parse()?,
            "--teams" => a.teams = it.next().context("--teams N")?.parse()?,
            "--debug-carve" => a.debug_carve = true,
            "--scheme" => a.scheme = it.next().context("--scheme ID")?,
            "--map" => a.map_type = Some(it.next().context("--map TYPE")?),
            "--theme" => a.theme = Some(it.next().context("--theme ID")?),
            "--ai" => a.ai_teams = it.next().context("--ai N")?.parse()?,
            "--ai-level" => a.ai_level = it.next().context("--ai-level 1-5")?.parse()?,
            "--host" => host_bind = Some(it.next().context("--host ADDR:PORT")?.parse()?),
            "--host-via-relay" => {
                host_bind = Some(it.next().context("--host-via-relay ADDR:PORT")?.parse()?);
                via_relay = true;
            }
            "--remote" => remote = it.next().context("--remote N")?.parse()?,
            "--join" => {
                let code = it.next().context("--join LOBBY_CODE")?;
                a.net = NetMode::Join(code.parse().map_err(|e| anyhow::anyhow!("{e}"))?);
            }
            "--size" => {
                a.size = match it
                    .next()
                    .context("--size small|medium|large|huge")?
                    .as_str()
                {
                    "small" => MapSize::Small,
                    "medium" => MapSize::Medium,
                    "large" => MapSize::Large,
                    "huge" => MapSize::Huge,
                    s => anyhow::bail!("unknown size {s}"),
                }
            }
            "-h" | "--help" => {
                println!(
                    "terraform-tactics [--seed S] [--size small|medium|large|huge] [--teams 2-8] [--scheme ID]"
                );
                println!(
                    "                  [--map TYPE] [--theme grassland|desert|arctic|volcanic|urban|jungle|alien|underwater]"
                );
                println!("                  [--ai N (the last N teams are AI)] [--ai-level 1-5]");
                println!("                  [--host ADDR:PORT [--remote N (the last N teams join over QUIC)]]");
                println!("                  [--host-via-relay RELAY_ADDR:PORT [--remote N]]");
                println!("                  [--join LOBBY_CODE]");
                println!("                  [--no-vsync] [--debug-carve] [--headless [--frames N] [--out FILE]]");
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown argument {other} (try --help)"),
        }
    }
    if let Some(bind) = host_bind {
        a.net = NetMode::Host {
            bind,
            remote,
            via_relay,
        };
    }
    Ok(a)
}

fn main() -> Result<()> {
    let args = parse_args()?;
    if args.headless {
        return headless(&args);
    }
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = App { args, state: None };
    event_loop.run_app(&mut app)?;
    Ok(())
}

// ----------------------------------------------------------------------------- headless

fn headless(args: &Args) -> Result<()> {
    use tt_render::capture::{render_png, CAPTURE_FORMAT};
    let gpu = Gpu::new_headless()?;
    let size = (1920u32, 1080u32);
    let mut renderer = Renderer::new(&gpu, CAPTURE_FORMAT, size);
    let mut game = Game::new(
        &args.match_config(),
        Vec2::new(size.0 as f32, size.1 as f32),
    )?;
    renderer.set_background(&game.background());
    renderer.set_palette(&gpu, &game.palette());
    load_sprites(&mut renderer, &gpu);
    println!("adapter: {}", gpu.describe());
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("headless"),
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
    let view = target.create_view(&Default::default());
    let (mut sim_ms, mut ticks, mut sync_ms, mut worst_sync) = (0.0, 0u32, 0.0, 0.0f64);
    let t0 = Instant::now();
    for f in 0..args.frames {
        // Scripted clicks sweeping across the screen.
        if f % 24 == 0 && f < args.frames * 3 / 4 {
            let k = (f / 24) as f32;
            game.click(Vec2::new(
                200.0 + (k * 233.0) % 1500.0,
                520.0 + (k * 97.0) % 300.0,
            ));
        }
        let s = game.update(1.0 / 144.0);
        sim_ms += s.sim_ms;
        ticks += s.ticks;
        let ts = Instant::now();
        renderer.sync_terrain(&gpu, &game.world.terrain);
        let dt = ts.elapsed().as_secs_f64() * 1e3;
        sync_ms += dt;
        worst_sync = worst_sync.max(dt);
        prepare_scene(&mut renderer, &mut game);
        renderer.render(&gpu, &view, &game.frame_params());
    }
    let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    let wall = t0.elapsed().as_secs_f64() * 1e3;
    println!(
        "{} frames in {:.1} ms ({:.0} fps uncapped) | sim {:.4} ms/tick over {ticks} ticks | terrain sync avg {:.3} ms, worst {:.3} ms",
        args.frames,
        wall,
        args.frames as f64 / wall * 1e3,
        sim_ms / ticks.max(1) as f64,
        sync_ms / args.frames as f64,
        worst_sync
    );
    for t in renderer.timings() {
        println!("gpu pass {:<12} {:.4} ms", t.name, t.ms);
    }
    println!(
        "world tick {} checksum {:#034x}",
        game.world.tick,
        game.world.checksum()
    );
    render_png(&gpu, &mut renderer, &game.frame_params(), &args.out)?;
    println!("wrote {}", args.out.display());
    Ok(())
}

// ----------------------------------------------------------------------------- windowed

struct State {
    window: Arc<Window>,
    gpu: Gpu,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
    game: Game,
    last: Instant,
    cursor: Vec2,
    dragging: bool,
    stat_frames: u32,
    stat_time: f64,
    stat_sim: f64,
    /// Sound (silent without an output device).
    audio: AudioEngine,
}

struct App {
    args: Args,
    state: Option<State>,
}

impl App {
    fn init(&mut self, el: &ActiveEventLoop) -> Result<State> {
        let attrs = Window::default_attributes()
            .with_title("Terraform Tactics")
            .with_inner_size(winit::dpi::LogicalSize::new(1600.0, 900.0));
        let window = Arc::new(el.create_window(attrs)?);
        let (gpu, surface) = Gpu::new(|inst| inst.create_surface(window.clone()).ok())?;
        let surface = surface.context("could not create a window surface")?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&gpu.adapter, size.width.max(1), size.height.max(1))
            .context("surface is not supported by the adapter")?;
        let caps = surface.get_capabilities(&gpu.adapter);
        if let Some(f) = caps.formats.iter().find(|f| f.is_srgb()) {
            config.format = *f;
        }
        config.present_mode = if self.args.vsync {
            wgpu::PresentMode::AutoVsync
        } else {
            wgpu::PresentMode::AutoNoVsync
        };
        surface.configure(&gpu.device, &config);
        let mut renderer = Renderer::new(&gpu, config.format, (config.width, config.height));
        let game = Game::new(
            &self.args.match_config(),
            Vec2::new(config.width as f32, config.height as f32),
        )?;
        renderer.set_background(&game.background());
        renderer.set_palette(&gpu, &game.palette());
        load_sprites(&mut renderer, &gpu);
        Ok(State {
            window,
            gpu,
            surface,
            config,
            renderer,
            game,
            last: Instant::now(),
            cursor: Vec2::ZERO,
            dragging: false,
            stat_frames: 0,
            stat_time: 0.0,
            stat_sim: 0.0,
            audio: new_audio(&game_settings_audio()),
        })
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.state.is_none() {
            match self.init(el) {
                Ok(s) => self.state = Some(s),
                Err(e) => {
                    eprintln!("startup failed: {e:#}");
                    el.exit();
                }
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => {
                quit(&mut st.game);
                el.exit();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    let key = key_name(code);
                    match event.state {
                        ElementState::Pressed => st.game.input.key_down(key),
                        ElementState::Released => st.game.input.key_up(&key),
                    }
                }
            }
            WindowEvent::Focused(false) => st.game.input.clear(),
            WindowEvent::Resized(size) if size.width > 0 && size.height > 0 => {
                st.config.width = size.width;
                st.config.height = size.height;
                st.surface.configure(&st.gpu.device, &st.config);
                st.renderer.resize(&st.gpu, (size.width, size.height));
                st.game.camera.camera.viewport = Vec2::new(size.width as f32, size.height as f32);
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = Vec2::new(position.x as f32, position.y as f32);
                if st.dragging {
                    st.game.camera.pan_screen(p - st.cursor);
                }
                st.cursor = p;
            }
            WindowEvent::MouseInput { state, button, .. } => match (button, state) {
                (MouseButton::Left, ElementState::Pressed) => {
                    // Cursor weapons take the click (§11.3); otherwise debug carve if enabled.
                    if !st.game.click_target(st.cursor) && st.game.header.debug_input {
                        st.game.click(st.cursor)
                    }
                }
                (MouseButton::Right | MouseButton::Middle, s) => {
                    st.dragging = s == ElementState::Pressed
                }
                _ => {}
            },
            WindowEvent::MouseWheel { delta, .. } => {
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 60.0,
                };
                st.game.camera.zoom_at(1.15f32.powf(lines), st.cursor);
            }
            WindowEvent::RedrawRequested => {
                let now = Instant::now();
                let dt = (now - st.last).as_secs_f64();
                st.last = now;
                for a in st.game.ui_actions() {
                    // No menu yet: Pause (Esc) quits, as before.
                    if a == tt_ui::input::UiAction::Pause {
                        quit(&mut st.game);
                        el.exit();
                    }
                }
                // Enter after the match: a new match with the next seed.
                if st.game.is_over()
                    && st
                        .game
                        .input
                        .held_buttons()
                        .contains(tt_proto::Buttons::JUMP)
                {
                    self.args.seed += 1;
                    let vp = st.game.camera.camera.viewport;
                    match Game::new(&self.args.match_config(), vp) {
                        Ok(g) => {
                            st.game = g;
                            st.renderer.set_background(&st.game.background());
                            st.renderer.set_terrain(
                                &st.gpu,
                                &st.game.world.terrain,
                                &st.game.palette(),
                            );
                        }
                        Err(e) => eprintln!("new match: {e}"),
                    }
                }
                st.game.update_cursor(dt as f32);
                let stats = st.game.update(dt);
                let ctx = st.game.audio_context();
                st.audio
                    .on_events(&st.game.frame_events, &st.game.listener(), &ctx);
                st.renderer.sync_terrain(&st.gpu, &st.game.world.terrain);
                prepare_scene(&mut st.renderer, &mut st.game);
                match st.surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(frame)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                        let view = frame.texture.create_view(&Default::default());
                        st.renderer.render(&st.gpu, &view, &st.game.frame_params());
                        st.window.pre_present_notify();
                        st.gpu.queue.present(frame);
                    }
                    wgpu::CurrentSurfaceTexture::Timeout
                    | wgpu::CurrentSurfaceTexture::Occluded => {}
                    _ => st.surface.configure(&st.gpu.device, &st.config),
                }
                st.stat_frames += 1;
                st.stat_time += dt;
                st.stat_sim += stats.sim_ms;
                if st.stat_time >= 0.5 {
                    let gpu_ms: f32 = st.renderer.timings().iter().map(|t| t.ms).sum();
                    // Until the HUD's net status (§11.2), a pause shows in the title.
                    let paused = st
                        .game
                        .paused_for()
                        .map(|p| format!(" | PAUSED: waiting for peer {}", p.0))
                        .unwrap_or_default();
                    st.window.set_title(&format!(
                        "Terraform Tactics — {:.0} fps | frame {:.2} ms | sim {:.3} ms/frame | gpu {:.3} ms | tick {}{paused}",
                        st.stat_frames as f64 / st.stat_time,
                        st.stat_time * 1e3 / st.stat_frames as f64,
                        st.stat_sim / st.stat_frames as f64,
                        gpu_ms,
                        st.game.world.tick
                    ));
                    (st.stat_frames, st.stat_time, st.stat_sim) = (0, 0.0, 0.0);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _el: &ActiveEventLoop) {
        if let Some(st) = &self.state {
            st.window.request_redraw();
        }
    }
}

/// Save the replay (if any ticks were played) and report where.
fn quit(game: &mut Game) {
    match game.save_replay() {
        Ok(Some(p)) => println!("replay saved: {}", p.display()),
        Ok(None) => {}
        Err(e) => eprintln!("replay: {e}"),
    }
}

/// End screen lines under the winner banner.
fn end_screen(game: &Game, batch: &mut tt_render::hud::HudBatch, viewport: Vec2) {
    if !game.is_over() {
        return;
    }
    let size = (16.0 * viewport.y / 1080.0).max(14.0);
    let mut y = viewport.y * 0.4 + 90.0 * viewport.y / 1080.0;
    let saved = game
        .saved_replay
        .as_ref()
        .map(|p| format!("Replay saved: {}", p.display()));
    for line in saved
        .iter()
        .map(String::as_str)
        .chain(["Enter: new match    Esc: quit"])
    {
        batch.text_centered(line, viewport.x / 2.0, y, size, [1.0, 1.0, 1.0, 1.0]);
        y += size * 1.8;
    }
}

/// Feed this frame's events, interpolated snapshots and HUD to the renderer.
fn prepare_scene(renderer: &mut Renderer, game: &mut Game) {
    renderer
        .lighting()
        .on_events(&game.frame_events, game.time());
    // Lava glow for whatever is on screen.
    let view = game.camera.render_camera().visible_rect(64.0);
    let lava = tt_render::lighting::lava_lights(&game.world.terrain, (view.0, view.1), 24);
    renderer.lighting().set_steady(lava);
    let scene = renderer.scene();
    scene.state.on_events(&game.frame_events);
    let (prev, cur) = &game.snapshots;
    scene.prepare(prev, cur, game.alpha(), game.echo(), game.time());
    game.build_hud();
    let vp = game.camera.camera.viewport;
    let mut batch = std::mem::take(&mut game.hud.1);
    end_screen(game, &mut batch, vp);
    renderer.hud().prepare(&batch);
    game.hud.1 = batch;
}

/// Load the sprite atlas from `assets/generated` (cwd or the workspace), reporting failure.
fn load_sprites(renderer: &mut Renderer, gpu: &Gpu) {
    let candidates = [
        std::path::PathBuf::from("assets/generated"),
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/generated"),
    ];
    let mut last = None;
    for dir in &candidates {
        match renderer.load_sprites(gpu, dir) {
            Ok(()) => return,
            Err(e) => last = Some(e),
        }
    }
    if let Some(e) = last {
        eprintln!("sprites: {e} — drawing placeholder boxes (run `cargo xtask assets`)");
    }
}

/// winit key code → binding name (`KeyCode` variant spelling, e.g. `"ArrowLeft"`).
fn key_name(code: KeyCode) -> KeyName {
    KeyName(format!("{code:?}"))
}

/// Volumes from `settings.ron` (defaults if missing or unreadable).
fn game_settings_audio() -> Volumes {
    let s = tt_ui::input::Settings::load_or_default(&game::data_dir().join("settings.ron"))
        .unwrap_or_default()
        .audio;
    Volumes {
        master: s.master,
        sfx: s.sfx,
        voice: s.voice,
        music: s.music,
        ambience: s.ambience,
    }
}

/// The audio engine with the shipped team speech banks.
fn new_audio(volumes: &Volumes) -> AudioEngine {
    let roots = [
        std::path::PathBuf::from("content"),
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content"),
    ];
    let speech = roots
        .iter()
        .find(|r| r.join("teams").is_dir())
        .map(|r| {
            SpeechBank::load_all(r).unwrap_or_else(|e| {
                eprintln!("speech banks: {e}");
                Vec::new()
            })
        })
        .unwrap_or_default();
    let engine = AudioEngine::new(speech, *volumes);
    if !engine.is_live() {
        eprintln!("audio: no output device, running silent");
    }
    engine
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_names_match_default_bindings() {
        let b = tt_ui::input::Bindings::default();
        for code in [
            KeyCode::ArrowLeft,
            KeyCode::Space,
            KeyCode::Enter,
            KeyCode::Backspace,
            KeyCode::ShiftLeft,
            KeyCode::Digit1,
            KeyCode::F1,
            KeyCode::KeyE,
            KeyCode::Tab,
            KeyCode::Escape,
            KeyCode::Backquote,
            KeyCode::ControlLeft,
        ] {
            let name = key_name(code);
            assert!(b.actions_for(&name).next().is_some(), "{name:?} unbound");
        }
    }
}
