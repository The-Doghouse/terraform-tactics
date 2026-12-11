//! Terraform Tactics — the game binary (CLAUDE.md §2, §4.1, §10).
//!
//! The game opens on its main menu (§11.1): play locally, host, join, or change settings.
//! Any match flag on the command line (`--teams`, `--map`, `--host`, `--join`, …) skips the
//! menu and starts that match, as before; F1–F3 select bazooka/grenade/shotgun. The match is
//! recorded live and auto-saved to `~/.terraform-tactics/replays/` when it ends or on quit;
//! verify it with `cargo xtask verify-replay <file>`. Right/middle-drag pans, wheel zooms,
//! Esc returns to the menu, Enter starts a new match after one ends. `--debug-carve` re-enables
//! click-to-carve. FPS, sim and GPU timings are shown in the title bar.
//!
//! `--headless [--frames N] [--out FILE]` runs the same game offscreen with scripted clicks
//! and writes a PNG (for machines without a display, and for CI smoke tests).
#![forbid(unsafe_code)]

#[cfg(any(target_arch = "wasm32", test))]
mod ai_worker;
mod backdrop;
mod confetti;
mod files;
mod game;
mod gamepad;
mod perf;
mod playback;
mod quality;
mod splash;
#[cfg(target_arch = "wasm32")]
mod web;

use anyhow::{Context, Result};
use game::{Game, HostMode, MatchConfig, NetMode};
use glam::Vec2;
use std::sync::Arc;
use tt_proto::MapSize;
use tt_render::{Gpu, Renderer};
use tt_ui::input::KeyName;
use web_time::Instant;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

// Pre-wired dependency edges (CLAUDE.md §2). Remove a line once the crate is used for real.
use tt_audio::{AudioEngine, Volumes};
use tt_content as _;
use tt_fixed as _;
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
    /// `--modifiers` (#532).
    modifiers: game::Modifiers,
    net: NetMode,
    /// A match flag was given: skip the menu and start that match.
    direct: bool,
    /// `--replay FILE`: watch a saved match instead (#362).
    replay: Option<std::path::PathBuf>,
    /// `--webgl` (`?webgl` in the browser): use WebGL2 even where WebGPU works (#376).
    webgl: bool,
}

impl Args {
    fn match_config(&self) -> MatchConfig {
        MatchConfig {
            modifiers: self.modifiers.clone(),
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

/// The command line, or in the browser the page's query string as flags
/// (`?scheme=pro&ai=1&seed=3` reads as `--scheme pro --ai 1 --seed 3`, #373).
fn parse_args() -> Result<Args> {
    #[cfg(not(target_arch = "wasm32"))]
    return parse_args_from(std::env::args().skip(1));
    #[cfg(target_arch = "wasm32")]
    return parse_args_from(web::query_args().into_iter());
}

fn parse_args_from(mut it: impl Iterator<Item = String>) -> Result<Args> {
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
        modifiers: game::Modifiers::Off,
        net: NetMode::Local,
        direct: false,
        replay: None,
        webgl: false,
    };
    let mut host_bind: Option<std::net::SocketAddr> = None;
    let mut remote = 1u8;
    let mut via_relay = false;
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--headless" => a.headless = true,
            "--replay" => a.replay = Some(it.next().context("--replay FILE")?.into()),
            "--no-vsync" => a.vsync = false,
            "--webgl" => a.webgl = true,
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
            "--modifiers" => {
                a.modifiers =
                    game::Modifiers::parse(&it.next().context("--modifiers off|1-3|ID,ID")?)
            }
            "--host" => host_bind = Some(it.next().context("--host ADDR:PORT")?.parse()?),
            "--host-via-relay" => {
                host_bind = Some(it.next().context("--host-via-relay ADDR:PORT")?.parse()?);
                via_relay = true;
            }
            "--remote" => remote = it.next().context("--remote N")?.parse()?,
            "--join" => {
                let code = it.next().context("--join LOBBY_CODE")?;
                a.net = NetMode::join(&code).map_err(|e| anyhow::anyhow!("{e}"))?;
            }
            // The browser hosts other browsers over WebRTC (`?host-browser&remote=1`, #401).
            #[cfg(target_arch = "wasm32")]
            "--host-browser" => host_bind = Some(([0, 0, 0, 0], 0).into()),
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
            #[cfg(not(target_arch = "wasm32"))]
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
                println!("                  [--replay FILE (watch a saved match)]");
                println!("                  [--no-vsync] [--debug-carve] [--headless [--frames N] [--out FILE]]");
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown argument {other} (try --help)"),
        }
        // Anything that describes a match skips the menu.
        if !matches!(
            arg.as_str(),
            "--no-vsync" | "--headless" | "--frames" | "--out" | "--webgl"
        ) {
            a.direct = true;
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

#[cfg(not(target_arch = "wasm32"))]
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

/// The browser entry point (`wasm-bindgen` calls `main`). winit's web event loop returns at
/// once and drives the app from the page's animation frames (#373).
#[cfg(target_arch = "wasm32")]
fn main() {
    use winit::platform::web::EventLoopExtWebSys;
    web::install_panic_hook();
    // In the AI worker (`ai-worker.js`, #377) there is no window: the module only serves
    // `tt_ai_worker`.
    if web_sys::window().is_none() {
        return;
    }
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => return web::fatal(&format!("{e:#}")),
    };
    let event_loop = match EventLoop::new() {
        Ok(el) => el,
        Err(e) => return web::fatal(&format!("event loop: {e}")),
    };
    event_loop.set_control_flow(ControlFlow::Poll);
    event_loop.spawn_app(App {
        args,
        state: None,
        pending: None,
    });
}

// ----------------------------------------------------------------------------- headless

#[cfg(not(target_arch = "wasm32"))]
fn headless(args: &Args) -> Result<()> {
    use tt_render::capture::{render_png, CAPTURE_FORMAT};
    let gpu = Gpu::new_headless()?;
    let size = (1920u32, 1080u32);
    let mut renderer = Renderer::new(&gpu, CAPTURE_FORMAT, size);
    let vp = Vec2::new(size.0 as f32, size.1 as f32);
    let mut game = match &args.replay {
        Some(path) => Game::from_replay(path, vp)?,
        None => Game::new(&args.match_config(), vp)?,
    };
    renderer.set_background(&game.background());
    renderer.set_particle_tint(game.particle_tint());
    renderer.set_weapons(&game.content);
    renderer
        .scene()
        .state
        .set_structures(&game.world.structures);
    renderer.set_palette(&gpu, &game.palette());
    files::load_sprites(&mut renderer, &gpu);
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
        // Scripted clicks sweeping across the screen (not over a replay).
        if args.replay.is_none() && f % 24 == 0 && f < args.frames * 3 / 4 {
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
    /// Menus, the lobby, or a match.
    mode: Mode,
    /// The graphics quality, picked by frame time on `Auto` (#587).
    quality: quality::Governor,
    /// How the current match was set up (Enter after it ends replays it with the next seed).
    match_cfg: Option<MatchConfig>,
    /// egui for the menus (§11.1).
    ui: MenuUi,
    last: Instant,
    cursor: Vec2,
    dragging: bool,
    /// Where the right button went down, for telling a click (the weapon wheel, #522) from
    /// a drag (panning).
    right_at: Option<Vec2>,
    stat_frames: u32,
    stat_time: f64,
    stat_sim: f64,
    /// Sound (silent without an output device).
    audio: AudioEngine,
    /// Gamepads (#67).
    pads: gamepad::Pads,
    /// The browser's output was asked for (on the first key or click, #371).
    #[cfg(target_arch = "wasm32")]
    audio_started: bool,
    /// The live scene behind the menus (#412).
    backdrop: Backdrop,
    /// The title card before the menu (#422), while it plays.
    splash: Option<splash::Splash>,
    /// The menus' hover and click sounds (#424).
    menu_sounds: tt_ui::menu::MenuSounds,
    /// Alt is held: Alt+Enter toggles fullscreen (#425).
    alt: bool,
    /// Fades (#424): a match fades in from black from `entered`; leaving it (or restarting)
    /// fades to black first, then does the `leaving` request; the menu fades in from
    /// `menu_from`.
    entered: Instant,
    leaving: Option<(game::Request, Instant)>,
    menu_from: Option<Instant>,
    /// Stale atlases being rebuilt off the window thread (#570).
    #[cfg(not(target_arch = "wasm32"))]
    art_job: Option<std::sync::mpsc::Receiver<std::result::Result<(), String>>>,
}

/// How long the fades to and from black take, s (#424).
const FADE_S: f32 = 0.4;

/// How far a fade that started at `at` has got, 0 to 1.
fn faded(at: Instant) -> f32 {
    (at.elapsed().as_secs_f32() / FADE_S).min(1.0)
}

/// The menus' backdrop (#412): being built off the window thread, or ready to draw.
enum Backdrop {
    Building(std::sync::mpsc::Receiver<std::result::Result<Box<Game>, String>>),
    Ready {
        game: Box<Game>,
        /// Its terrain and theme are what the renderer has (a match replaces them).
        shown: bool,
        clock: Instant,
    },
    /// It couldn't be built; the menus draw on a plain background.
    Off,
}

/// Switch the graphics style live (§10.5): the renderer, its atlas, and the music's
/// voicing, since the sound follows the look (#441).
fn apply_style(
    renderer: &mut Renderer,
    audio: &mut AudioEngine,
    gpu: &Gpu,
    style: tt_render::style::GraphicsStyle,
) {
    renderer.set_style(style);
    audio.set_voicing(tt_audio::music::Voicing::for_style(style.id()));
    files::load_sprites(renderer, gpu);
}

/// Where Auto quality remembers the tier this machine kept up with (#587). Its own file, so
/// writes of `settings.ron` from elsewhere never undo it.
fn quality_file() -> std::path::PathBuf {
    game::data_dir().join("quality")
}

/// Feed the frame's cost to the quality governor (#587) and switch tiers when it says so.
fn govern(governor: &mut quality::Governor, renderer: &mut Renderer, gpu: &Gpu, wall_ms: f32) {
    let t = renderer.timings();
    let gpu_ms = (!t.is_empty()).then(|| t.iter().map(|p| p.ms).sum::<f32>());
    if let Some(q) = governor.frame(wall_ms, gpu_ms) {
        renderer.set_quality(gpu, q);
        if let Err(e) = tt_ui::storage::write(&quality_file(), quality::tier_name(q)) {
            eprintln!("quality: {e}");
        }
    }
}

/// Build the menus' backdrop in the background.
fn start_backdrop(viewport: Vec2) -> Backdrop {
    let (tx, rx) = std::sync::mpsc::channel();
    let seed = backdrop::fresh_seed();
    background(move || {
        let _ = tx.send(backdrop::build(seed, viewport).map(Box::new));
    });
    Backdrop::Building(rx)
}

/// Advance the backdrop and prepare its scene; `true` when there is one to draw.
fn prepare_backdrop(st: &mut State) -> bool {
    if let Backdrop::Building(rx) = &st.backdrop {
        match rx.try_recv() {
            Ok(Ok(game)) => {
                st.backdrop = Backdrop::Ready {
                    game,
                    shown: false,
                    clock: Instant::now(),
                }
            }
            Ok(Err(e)) => {
                eprintln!("menu backdrop: {e}");
                st.backdrop = Backdrop::Off;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => st.backdrop = Backdrop::Off,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }
    let Backdrop::Ready { game, shown, clock } = &mut st.backdrop else {
        return false;
    };
    let dt = clock.elapsed().as_secs_f64().min(0.1);
    *clock = Instant::now();
    game.set_viewport(Vec2::new(st.config.width as f32, st.config.height as f32));
    if !*shown {
        st.renderer
            .set_terrain(&st.gpu, &game.world.terrain, &game.palette());
        st.renderer.set_background(&game.background());
        st.renderer.set_particle_tint(game.particle_tint());
        st.renderer.set_weapons(&game.content);
        st.renderer
            .scene()
            .state
            .set_structures(&game.world.structures);
        st.audio.set_ambience(game.ambience());
        *shown = true;
    }
    game.idle(dt);
    let mut lava = if game.has_lava() {
        let view = game.camera.render_camera().visible_rect(64.0);
        tt_render::lighting::lava_lights(&game.world.terrain, (view.0, view.1), 24)
    } else {
        Vec::new()
    };
    lava.extend(tt_render::lighting::fire_lights(
        &game.snapshots.1.fires,
        game.time(),
        12,
    ));
    st.renderer.lighting().set_steady(lava);
    let (prev, cur) = &game.snapshots;
    st.renderer
        .scene()
        .prepare(prev, cur, game.alpha(), game.echo(), game.time());
    st.renderer
        .hud()
        .prepare(&tt_render::hud::HudBatch::default());
    true
}

/// What the window shows.
enum Mode {
    /// The main menu and its screens.
    Menu,
    /// A match being set up on a worker thread (map generation, waiting for players).
    Starting(std::sync::mpsc::Receiver<Starting>),
    /// A match.
    Playing(Box<Game>),
}

/// Messages from the thread setting a match up.
enum Starting {
    /// The lobby code to share (hosting).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Code(String),
    /// What the setup is waiting for, when it changes (the browser's WebRTC steps, #401).
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    Status(String),
    /// The match, or why it couldn't start.
    Done(std::result::Result<Box<Game>, String>),
}

/// egui and the menu.
struct MenuUi {
    ctx: egui::Context,
    state: egui_winit::State,
    renderer: egui_wgpu::Renderer,
    menu: tt_ui::menu::Menu,
}

struct App {
    args: Args,
    state: Option<State>,
    /// The browser's window, waiting for its GPU (the init is async there, #373).
    #[cfg(target_arch = "wasm32")]
    pending: Option<web::PendingGpu>,
}

/// What the menu can offer, from the loaded content.
fn catalog() -> tt_ui::menu::Catalog {
    let mut c = tt_ui::menu::Catalog::default();
    if let Ok(content) = game::load_content() {
        c.schemes = content
            .schemes
            .values()
            .map(|s| (s.id.clone(), s.name.clone()))
            .collect();
        c.themes = content.themes.keys().cloned().collect();
        c.maps = tt_mapgen::Registry::standard()
            .iter()
            .map(|g| g.id().to_owned())
            .filter(|id| id != tt_mapgen::imported::ID)
            .chain(content.maps.keys().cloned())
            .collect();
    }
    c
}

/// A `MatchConfig` from the menu's choices.
fn config_from(
    setup: &tt_ui::menu::MatchSetup,
    args: &Args,
) -> std::result::Result<MatchConfig, String> {
    use tt_ui::menu::Net;
    let size = match setup.size.as_str() {
        "medium" => MapSize::Medium,
        "large" => MapSize::Large,
        "huge" => MapSize::Huge,
        _ => MapSize::Small,
    };
    let net = match &setup.net {
        Net::Local => NetMode::Local,
        Net::Host {
            bind,
            remote,
            via_relay,
        } => NetMode::Host {
            // The browser hosts over WebRTC and has no address to bind (#401).
            bind: if cfg!(target_arch = "wasm32") {
                ([0, 0, 0, 0], 0).into()
            } else {
                bind.parse()
                    .map_err(|_| format!("{bind:?} isn't an ADDR:PORT"))?
            },
            remote: *remote,
            via_relay: *via_relay,
        },
        Net::Join { code } => NetMode::join(code)?,
    };
    let mut cfg = args.match_config();
    cfg.seed = setup.seed;
    cfg.size = size;
    cfg.teams = setup.teams;
    cfg.scheme = setup.scheme.clone();
    cfg.map_type = setup.map.clone();
    cfg.theme = setup.theme.clone();
    cfg.ai_teams = setup.ai_teams;
    cfg.ai_level = setup.ai_level;
    cfg.modifiers = match setup.modifiers {
        0 => game::Modifiers::Off,
        n => game::Modifiers::Roll(n.min(3)),
    };
    cfg.net = net;
    Ok(cfg)
}

/// Run `job` off the window thread natively. The browser has no threads, so there it runs
/// after the next frame is drawn (the lobby screen shows first, then the frame that runs it
/// waits on map generation, #373).
#[cfg(not(target_arch = "wasm32"))]
fn background(job: impl FnOnce() + Send + 'static) {
    std::thread::spawn(job);
}

/// The browser's [`background`]: the same thread, so the job needn't be `Send` (a `Game`
/// holds its AI worker's JS handle, #377).
#[cfg(target_arch = "wasm32")]
fn background(job: impl FnOnce() + 'static) {
    web::defer(Box::new(job));
}

/// Set a match up on a worker thread: generating a map takes a moment, and hosting or
/// joining waits on other players. The lobby screen shows meanwhile.
#[cfg(not(target_arch = "wasm32"))]
fn start_match(cfg: MatchConfig, viewport: Vec2) -> std::sync::mpsc::Receiver<Starting> {
    let (tx, rx) = std::sync::mpsc::channel();
    let code_tx = tx.clone();
    background(move || {
        let made = Game::new_with(&cfg, viewport, move |code| {
            let _ = code_tx.send(Starting::Code(code.to_string()));
        })
        .map(Box::new)
        .map_err(|e| format!("{e:#}"));
        let _ = tx.send(Starting::Done(made));
    });
    rx
}

/// The browser's [`start_match`]: it can't block, so a match waiting on players is polled
/// once a frame (#401), saying what it waits for on the lobby screen.
#[cfg(target_arch = "wasm32")]
fn start_match(cfg: MatchConfig, viewport: Vec2) -> std::sync::mpsc::Receiver<Starting> {
    let (tx, rx) = std::sync::mpsc::channel();
    background(move || match Game::prepare(&cfg, viewport, |_| {}) {
        Ok(p) => poll_pending(p, tx),
        Err(e) => {
            let _ = tx.send(Starting::Done(Err(format!("{e:#}"))));
        }
    });
    rx
}

/// Poll a match being set up until it starts or fails; while it waits on players, once
/// a frame. It stops when the lobby screen is left (the receiver is gone).
#[cfg(target_arch = "wasm32")]
fn poll_pending(mut p: game::Pending, tx: std::sync::mpsc::Sender<Starting>) {
    loop {
        let r = p.poll();
        let done = match r {
            Ok(None) => None,
            Ok(Some(g)) => Some(Ok(Box::new(g))),
            Err(e) => Some(Err(format!("{e:#}"))),
        };
        if let Some(made) = done {
            web::code_panel(None);
            let _ = tx.send(Starting::Done(made));
            return;
        }
        if p.waits() {
            if tx
                .send(Starting::Status(p.status().unwrap_or_default()))
                .is_err()
            {
                web::code_panel(None);
                return;
            }
            web::defer(Box::new(move || poll_pending(p, tx)));
            return;
        }
    }
}

/// Finish setting up a match that waits on other players (a rematch, #668) off the window
/// thread, like [`start_match`]; the browser polls it once a frame.
fn start_pending(p: game::Pending) -> std::sync::mpsc::Receiver<Starting> {
    let (tx, rx) = std::sync::mpsc::channel();
    #[cfg(not(target_arch = "wasm32"))]
    background(move || {
        let made = p.finish().map(Box::new).map_err(|e| format!("{e:#}"));
        let _ = tx.send(Starting::Done(made));
    });
    #[cfg(target_arch = "wasm32")]
    background(move || poll_pending(p, tx));
    rx
}

/// Load a saved replay on a worker thread (#362), like a match being set up.
fn start_replay(path: std::path::PathBuf, viewport: Vec2) -> std::sync::mpsc::Receiver<Starting> {
    let (tx, rx) = std::sync::mpsc::channel();
    background(move || {
        let made = Game::from_replay(&path, viewport)
            .map(Box::new)
            .map_err(|e| format!("{}: {e:#}", path.display()));
        let _ = tx.send(Starting::Done(made));
    });
    rx
}

/// Saved replays, newest first, labelled for the Replays screen (#362).
fn replay_list() -> Vec<(String, std::path::PathBuf)> {
    let dir = game::data_dir().join("replays");
    let mut v: Vec<(u64, std::path::PathBuf)> = tt_ui::storage::list(&dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.path.extension().is_some_and(|x| x == "ttrp"))
        .map(|e| (e.modified, e.path))
        .collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.0));
    let now = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    v.into_iter()
        .map(|(t, p)| {
            let ago = now.saturating_sub(t);
            let when = match ago {
                0..=119 => "just now".to_string(),
                120..=7199 => format!("{} min ago", ago / 60),
                7200..=172_799 => format!("{} h ago", ago / 3600),
                _ => format!("{} days ago", ago / 86_400),
            };
            let name = p
                .file_stem()
                .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
            (format!("{name}   ({when})"), p)
        })
        .collect()
}

/// The theme's presentation (§6.4): sky and parallax, dust and debris colour, the
/// ambience bed and the music. The terrain palette goes with the terrain itself
/// (`set_terrain`).
fn dress(renderer: &mut Renderer, audio: &mut AudioEngine, game: &Game) {
    renderer.set_background(&game.background());
    renderer.set_particle_tint(game.particle_tint());
    renderer.set_weapons(&game.content);
    // A fresh scene for the match (#661): no animation state from the last one.
    renderer.scene().state.new_match();
    renderer
        .scene()
        .state
        .set_structures(&game.world.structures);
    audio.set_ambience(game.ambience());
    audio.set_music(game.music());
}

/// Hand a freshly set-up match to the renderer and play it.
fn begin(st: &mut State, mut game: Game) {
    // The match replaces the backdrop's terrain and theme (#412).
    if let Backdrop::Ready { shown, .. } = &mut st.backdrop {
        *shown = false;
    }
    // The window may have changed size while the match was set up.
    game.set_viewport(Vec2::new(st.config.width as f32, st.config.height as f32));
    dress(&mut st.renderer, &mut st.audio, &game);
    st.renderer
        .set_terrain(&st.gpu, &game.world.terrain, &game.palette());
    st.mode = Mode::Playing(Box::new(game));
    st.last = Instant::now();
    st.entered = st.last;
    #[cfg(target_arch = "wasm32")]
    web::playing();
}

impl App {
    fn create_window(el: &ActiveEventLoop) -> Result<Arc<Window>> {
        let attrs = Window::default_attributes().with_title("Terraform Tactics");
        #[cfg(not(target_arch = "wasm32"))]
        let attrs = attrs.with_inner_size(winit::dpi::LogicalSize::new(1600.0, 900.0));
        #[cfg(target_arch = "wasm32")]
        let attrs = web::window_attributes(attrs);
        let window = Arc::new(el.create_window(attrs)?);
        #[cfg(target_arch = "wasm32")]
        web::fit_canvas(&window);
        Ok(window)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn init(&mut self, el: &ActiveEventLoop) -> Result<State> {
        let window = Self::create_window(el)?;
        let (gpu, surface) = Gpu::new(|inst| inst.create_surface(window.clone()).ok())?;
        self.finish_init(window, gpu, surface)
    }

    /// Everything after the GPU: surface, renderer, menus, audio.
    fn finish_init(
        &mut self,
        window: Arc<Window>,
        gpu: Gpu,
        surface: Option<wgpu::Surface<'static>>,
    ) -> Result<State> {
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
        let settings = game_settings();
        // The player's graphics style (§10.5) before its atlas loads.
        renderer.set_style(settings.graphics.style());
        // The quality tier (#587): the setting, or on Auto what this machine kept up with.
        let remembered = tt_ui::storage::read_to_string(&quality_file())
            .ok()
            .and_then(|t| quality::parse_tier(&t));
        let governor = quality::Governor::new(settings.graphics.quality, remembered);
        renderer.set_quality(&gpu, governor.tier());
        files::load_sprites(&mut renderer, &gpu);
        let ctx = egui::Context::default();
        tt_ui::menu::apply_style(&ctx);
        let ui = MenuUi {
            state: egui_winit::State::new(
                ctx.clone(),
                egui::ViewportId::ROOT,
                &window,
                Some(window.scale_factor() as f32),
                None,
                Some(gpu.device.limits().max_texture_dimension_2d as usize),
            ),
            renderer: egui_wgpu::Renderer::new(&gpu.device, config.format, Default::default()),
            menu: {
                let m = tt_ui::menu::Menu::new(catalog(), settings.clone());
                match game::load_content() {
                    Ok(c) => m.with_content(Arc::new(c)),
                    Err(_) => m,
                }
            },
            ctx,
        };
        let backdrop_vp = Vec2::new(config.width as f32, config.height as f32);
        let mut st = State {
            window,
            gpu,
            surface,
            config,
            renderer,
            mode: Mode::Menu,
            match_cfg: None,
            ui,
            last: Instant::now(),
            quality: governor,
            cursor: Vec2::ZERO,
            dragging: false,
            right_at: None,
            stat_frames: 0,
            stat_time: 0.0,
            stat_sim: 0.0,
            audio: new_audio(&game_settings_audio()),
            pads: gamepad::Pads::new(),
            #[cfg(target_arch = "wasm32")]
            audio_started: false,
            backdrop: start_backdrop(backdrop_vp),
            splash: None,
            menu_sounds: Default::default(),
            alt: false,
            entered: Instant::now(),
            leaving: None,
            menu_from: None,
            #[cfg(not(target_arch = "wasm32"))]
            art_job: None,
        };
        // Atlases older than this build's art generator draw old or placeholder art (#570):
        // rebuild them in the background from the workspace, else say so.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (dir, jobs) = files::stale_art();
            if !jobs.is_empty() {
                match files::workspace_root() {
                    Some(root) => {
                        eprintln!("sprites: {} is stale, rebuilding it", dir.display());
                        st.ui.menu.note = Some("Updating the art for this build...".into());
                        st.art_job = Some(files::rebuild_art(root, jobs));
                    }
                    None => {
                        st.ui.menu.note = Some(format!(
                            "The art in {} is older than this build: run `cargo xtask assets`",
                            dir.display()
                        ))
                    }
                }
            }
        }
        // Fullscreen as last left (#425). A browser allows it only from a key or click.
        #[cfg(not(target_arch = "wasm32"))]
        set_fullscreen(&st, settings.fullscreen);
        // A different first loading tip each launch (#424).
        st.ui.menu.tip = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as usize);
        // Quick Match's seed and theme (#534).
        st.ui.menu.entropy = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        // The title card (#422): not before a command-line match or replay, nor when the
        // player turned it off.
        let art = files::splash_images();
        if let Some(logo) = art.as_ref().and_then(|a| a.logo.clone()) {
            st.ui.menu.logo = Some(tt_ui::menu::Logo(st.ui.ctx.load_texture(
                "logo",
                logo,
                egui::TextureOptions::LINEAR,
            )));
        }
        if !settings.skip_intro && !self.args.direct && self.args.replay.is_none() {
            st.splash = Some(splash::Splash::new(&st.ui.ctx, art));
        }
        // Match flags on the command line skip the menu (scripts, tests, old habits).
        // It's set up off the window thread like a menu start, so hosting shows the lobby
        // screen (with the code to copy) instead of a frozen window (#265).
        st.ui.menu.set_replays(replay_list());
        if let Some(path) = self.args.replay.clone() {
            let vp = Vec2::new(st.config.width as f32, st.config.height as f32);
            st.ui.menu.lobby("Loading the replay");
            st.mode = Mode::Starting(start_replay(path, vp));
        } else if self.args.direct {
            let vp = Vec2::new(st.config.width as f32, st.config.height as f32);
            let cfg = self.args.match_config();
            st.ui.menu.lobby(match cfg.net {
                NetMode::Local => "Building the map",
                NetMode::Host { .. } => "Waiting for players",
                NetMode::JoinWeb(_) => "Joining",
                #[cfg(target_arch = "wasm32")]
                NetMode::JoinRtc(_) => "Joining",
                NetMode::Join(_) => "Joining",
            });
            st.match_cfg = Some(cfg.clone());
            st.mode = Mode::Starting(start_match(cfg, vp));
        }
        Ok(st)
    }
}

#[cfg(target_arch = "wasm32")]
impl App {
    /// Finish starting up once the browser's GPU is ready.
    fn poll_gpu(&mut self) {
        let Some(ready) = self.pending.as_ref().and_then(web::PendingGpu::take) else {
            return;
        };
        let Some(pending) = self.pending.take() else {
            return;
        };
        let result = ready
            .map_err(anyhow::Error::from)
            .and_then(|(gpu, surface)| self.finish_init(pending.window, gpu, surface));
        match result {
            Ok(st) => {
                st.window.request_redraw();
                self.state = Some(st);
                web::loaded();
            }
            Err(e) => web::fatal(&format!("{e:#}")),
        }
    }
}

/// One frame of the menus (or the lobby screen): poll a match being set up, draw egui,
/// and act on what the player chose.
fn menu_frame(st: &mut State, el: &ActiveEventLoop, args: &Args) {
    // The menus have their own track (#408); a match's theme takes over in `dress`.
    st.audio.set_music("music/menu");
    st.audio.set_intensity(tt_audio::Intensity::default());
    st.audio.set_enclosure(0.0);
    // No match, nothing alive to hear (#514).
    st.audio.set_loops(
        &[],
        &tt_audio::Listener {
            center: [0.0; 2],
            half_extent: [1.0; 2],
        },
    );
    st.audio.update();
    // A pad press while the settings screen waits for a key binds it (#67).
    let menu = &mut st.ui.menu;
    // Otherwise pad presses drive the menus like keys (#522).
    let mut pad_keys = Vec::new();
    st.pads.poll(|key, down| {
        if down && menu.capturing() {
            menu.capture_key(key);
        } else if down {
            pad_keys.extend(tt_ui::menu::pad_menu_key(&key.0));
        }
    });
    let mut msgs = Vec::new();
    if let Mode::Starting(rx) = &st.mode {
        while let Ok(m) = rx.try_recv() {
            msgs.push(m);
        }
    }
    for m in msgs {
        match m {
            Starting::Code(c) => st.ui.menu.set_lobby_code(c),
            Starting::Status(s) if !s.is_empty() => st.ui.menu.set_lobby_status(s),
            Starting::Status(_) => {}
            Starting::Done(Ok(game)) => {
                begin(st, *game);
                return;
            }
            Starting::Done(Err(e)) => {
                st.mode = Mode::Menu;
                st.ui.menu.set_error(e);
            }
        }
    }
    let backdrop = prepare_backdrop(st);
    st.ui.menu.backdrop = backdrop;
    let now = Instant::now();
    let dt = (now - st.last).as_secs_f32();
    st.last = now;
    govern(&mut st.quality, &mut st.renderer, &st.gpu, dt * 1e3);
    // The title card (#422). In the browser it waits for the page's "Click to play", which
    // is also the gesture that lets sound start.
    #[cfg(target_arch = "wasm32")]
    let clicked = web::started();
    #[cfg(not(target_arch = "wasm32"))]
    let clicked = true;
    #[cfg(target_arch = "wasm32")]
    if clicked && !st.audio_started {
        st.audio_started = true;
        st.audio.start_output();
    }
    if let Some(sp) = &mut st.splash {
        if clicked && sp.advance(dt) {
            st.audio.play_ui("ui/intro");
        }
        if sp.done() {
            st.splash = None;
        }
    }
    let mut raw = st.ui.state.take_egui_input(&st.window);
    for (key, modifiers) in pad_keys {
        for pressed in [true, false] {
            raw.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            });
        }
    }
    let mut action = None;
    let menu = &mut st.ui.menu;
    let splash = st.splash.as_ref();
    let fade = st.menu_from.map(faded);
    let mut out = st.ui.ctx.run_ui(raw, |ui| {
        if let Some(sp) = splash {
            // The menu fades in under the card; it takes no input until the card is gone.
            ui.set_opacity(sp.menu_alpha());
            ui.disable();
        }
        action = menu.show(ui);
        if let Some(sp) = splash {
            sp.draw(ui.ctx());
        }
        // Back from a match: the menu fades in from black (#424).
        if let Some(k) = fade {
            ui.ctx()
                .layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    egui::Id::unique("menu-fade"),
                ))
                .rect_filled(
                    ui.ctx().content_rect(),
                    0.0,
                    egui::Color32::from_black_alpha((255.0 * (1.0 - k)) as u8),
                );
        }
    });
    if st.splash.is_none() {
        for cue in st.menu_sounds.frame(&st.ui.ctx, &out.platform_output) {
            st.audio.play_ui(cue);
        }
    }
    if st.menu_from.is_some_and(|at| faded(at) >= 1.0) {
        st.menu_from = None;
    }
    // The browser can't paste into the menu's text fields, so the Join screen takes the
    // invite in the page's code panel (#401).
    #[cfg(target_arch = "wasm32")]
    if matches!(st.mode, Mode::Menu) {
        if st.ui.menu.screen == tt_ui::menu::Screen::Join {
            web::code_panel(Some(&web::Panel {
                title: "Paste the invite your friend sent you (or just open their invite link)."
                    .into(),
                code: None,
                input: Some("tt1-…".into()),
                button: "Join".into(),
                error: None,
            }));
            if let Some(code) = web::take_panel_input() {
                let mut setup = st.ui.menu.setup.clone();
                setup.net = tt_ui::menu::Net::Join { code };
                action = Some(tt_ui::menu::MenuAction::Start(setup));
            }
        } else {
            web::code_panel(None);
        }
    }
    st.ui
        .state
        .handle_platform_output(&st.window, out.platform_output);
    let jobs = st
        .ui
        .ctx
        .tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
    let screen = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [st.config.width, st.config.height],
        pixels_per_point: out.pixels_per_point,
    };
    for (id, deltas) in &out.textures_delta.set {
        for delta in deltas {
            st.ui
                .renderer
                .update_texture(&st.gpu.device, &st.gpu.queue, *id, delta);
        }
    }
    match st.surface.get_current_texture() {
        wgpu::CurrentSurfaceTexture::Success(frame)
        | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
            let view = frame.texture.create_view(&Default::default());
            if let (true, Backdrop::Ready { game, .. }) = (backdrop, &st.backdrop) {
                st.renderer.render(&st.gpu, &view, &game.frame_params());
            }
            let mut enc = st
                .gpu
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("menu"),
                });
            let extra = st.ui.renderer.update_buffers(
                &st.gpu.device,
                &st.gpu.queue,
                &mut enc,
                &jobs,
                &screen,
            );
            {
                let pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("menu"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            // Over the backdrop when there is one (#412).
                            load: if backdrop {
                                wgpu::LoadOp::Load
                            } else {
                                wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                            },
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                let mut pass = pass.forget_lifetime();
                st.ui.renderer.render(&mut pass, &jobs, &screen);
            }
            st.gpu
                .queue
                .submit(extra.into_iter().chain(std::iter::once(enc.finish())));
            st.window.pre_present_notify();
            st.gpu.queue.present(frame);
        }
        wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {}
        _ => st.surface.configure(&st.gpu.device, &st.config),
    }
    for id in &out.textures_delta.free {
        st.ui.renderer.free_texture(id);
    }
    // Every delta is applied above; egui asserts none is dropped unhandled.
    out.textures_delta.clear();
    // The browser's stand-in for worker threads: a job queued last frame runs now, after
    // this frame (the lobby screen) is on screen.
    #[cfg(target_arch = "wasm32")]
    web::run_deferred();
    use tt_ui::menu::{MenuAction, Net};
    match action {
        Some(MenuAction::Start(setup)) => match config_from(&setup, args) {
            Ok(cfg) => {
                // The next Quick Match and custom match start from these choices (#534).
                if setup.net == Net::Local && !cfg!(test) {
                    let mut s = game_settings();
                    s.last_match = st.ui.menu.settings().last_match.clone();
                    if let Err(e) = game::write_settings(&s) {
                        eprintln!("settings: {e}");
                    }
                }
                let status = match setup.net {
                    Net::Local => "Building the map",
                    Net::Host { .. } => "Waiting for players",
                    Net::Join { .. } => "Joining",
                };
                st.ui.menu.lobby(status);
                let vp = Vec2::new(st.config.width as f32, st.config.height as f32);
                st.match_cfg = Some(cfg.clone());
                st.mode = Mode::Starting(start_match(cfg, vp));
            }
            Err(e) => st.ui.menu.set_error(e),
        },
        Some(MenuAction::SaveSettings(s)) => match game::write_settings(&s) {
            Ok(()) => {
                st.audio.set_volumes(game_settings_audio());
                set_fullscreen(st, s.fullscreen);
                // The quality setting (#587) applies at once.
                st.quality.set_setting(s.graphics.quality);
                st.renderer.set_quality(&st.gpu, st.quality.tier());
                // The style picker (#556) applies at once, the backdrop included.
                let style = s.graphics.style();
                if style != st.renderer.style() {
                    apply_style(&mut st.renderer, &mut st.audio, &st.gpu, style);
                    if let Backdrop::Ready { game, .. } = &mut st.backdrop {
                        game.graphics = style;
                        game.input.settings.graphics = s.graphics.clone();
                    }
                }
            }
            Err(e) => st.ui.menu.set_error(e),
        },
        Some(MenuAction::SaveScheme(scheme)) => {
            // Into the content directory, so it is a preset from now on (§11.5).
            let saved = files::save_dir()
                .ok_or_else(|| "no content directory".to_owned())
                .and_then(|dir| {
                    let text =
                        ron::ser::to_string_pretty(&*scheme, ron::ser::PrettyConfig::default())
                            .map_err(|e| e.to_string())?;
                    let path = dir.join("schemes").join(format!("{}.ron", scheme.id));
                    tt_ui::storage::write(
                        &path,
                        format!("// Saved from the scheme editor.\n{text}\n"),
                    )
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                    Ok(path)
                });
            match saved {
                Ok(path) => {
                    st.ui.menu.add_scheme(&scheme.id, &scheme.name);
                    st.ui.menu.note = Some(format!(
                        "Saved scheme {:?} to {}",
                        scheme.id,
                        path.display()
                    ));
                }
                Err(e) => st.ui.menu.note = Some(format!("Couldn't save the scheme: {e}")),
            }
        }
        Some(MenuAction::SaveMap { def, mask }) => {
            // An imported map (§6.1): the definition and its PNG mask, side by side.
            let saved = files::save_dir()
                .ok_or_else(|| "no content directory".to_owned())
                .and_then(|dir| {
                    let maps = dir.join("maps");
                    let text = ron::ser::to_string_pretty(&def, ron::ser::PrettyConfig::default())
                        .map_err(|e| e.to_string())?;
                    let ron_path = maps.join(format!("{}.ron", def.id));
                    let png_path = maps.join(format!("{}.png", def.id));
                    let mut png_bytes = Vec::new();
                    let mut enc = png::Encoder::new(&mut png_bytes, mask.width, mask.height);
                    enc.set_color(png::ColorType::Rgba);
                    enc.set_depth(png::BitDepth::Eight);
                    let px: Vec<u8> = mask.pixels.iter().flatten().copied().collect();
                    enc.write_header()
                        .and_then(|mut w| w.write_image_data(&px))
                        .map_err(|e| e.to_string())?;
                    // The mask first: the definition is what makes the loader look for it.
                    tt_ui::storage::write(&png_path, png_bytes)
                        .map_err(|e| format!("{}: {e}", png_path.display()))?;
                    tt_ui::storage::write(
                        &ron_path,
                        format!("// Saved from the map editor.\n{text}\n"),
                    )
                    .map_err(|e| format!("{}: {e}", ron_path.display()))?;
                    Ok(ron_path)
                });
            match saved {
                Ok(path) => {
                    st.ui.menu.add_map(&def.id);
                    st.ui.menu.note = Some(format!("Saved map {:?} to {}", def.id, path.display()));
                    st.ui.menu.screen = tt_ui::menu::Screen::Main;
                }
                Err(e) => st.ui.menu.note = Some(format!("Couldn't save the map: {e}")),
            }
        }
        // Dropping the receiver abandons the setup; the thread ends on its own.
        Some(MenuAction::WatchReplay(path)) => {
            st.ui.menu.lobby("Loading the replay");
            let vp = Vec2::new(st.config.width as f32, st.config.height as f32);
            st.match_cfg = None;
            st.mode = Mode::Starting(start_replay(path, vp));
        }
        Some(MenuAction::CancelLobby) => st.mode = Mode::Menu,
        Some(MenuAction::Quit) => el.exit(),
        None => {}
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.state.is_none() {
            match self.init(el) {
                Ok(s) => self.state = Some(s),
                Err(e) => {
                    eprintln!("startup failed: {e:#}");
                    el.exit();
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        if self.state.is_none() && self.pending.is_none() {
            match Self::create_window(el) {
                Ok(w) => {
                    let backends = if self.args.webgl {
                        wgpu::Backends::GL
                    } else {
                        Gpu::backends()
                    };
                    self.pending = Some(web::PendingGpu::start(w, backends));
                }
                Err(e) => web::fatal(&format!("startup failed: {e:#}")),
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        #[cfg(target_arch = "wasm32")]
        self.poll_gpu();
        let Some(st) = self.state.as_mut() else {
            return;
        };
        // Browsers allow sound from inside a key or click handler, which this is (#371).
        #[cfg(target_arch = "wasm32")]
        if !st.audio_started
            && matches!(
                &event,
                WindowEvent::KeyboardInput { .. }
                    | WindowEvent::MouseInput {
                        state: ElementState::Pressed,
                        ..
                    }
            )
        {
            st.audio_started = true;
            if !st.audio.start_output() {
                web_sys::console::warn_1(&"audio: no output, running silent".into());
            }
        }
        // Common to every mode.
        match &event {
            WindowEvent::ModifiersChanged(m) => st.alt = m.state().alt_key(),
            // F11 or Alt+Enter: fullscreen, everywhere, before the menu or the game sees it
            // (#425).
            WindowEvent::KeyboardInput {
                event:
                    winit::event::KeyEvent {
                        physical_key: PhysicalKey::Code(code),
                        state: ElementState::Pressed,
                        repeat: false,
                        ..
                    },
                ..
            } if *code == KeyCode::F11
                || (st.alt && matches!(code, KeyCode::Enter | KeyCode::NumpadEnter)) =>
            {
                let on = st.window.fullscreen().is_none();
                set_fullscreen(st, on);
                let mut s = game_settings();
                s.fullscreen = on;
                if let Err(e) = game::write_settings(&s) {
                    eprintln!("settings: {e}");
                }
                st.ui.menu.set_fullscreen(on);
                return;
            }
            // F12: the performance overlay (#578), in a match.
            WindowEvent::KeyboardInput {
                event:
                    winit::event::KeyEvent {
                        physical_key: PhysicalKey::Code(KeyCode::F12),
                        state: ElementState::Pressed,
                        repeat: false,
                        ..
                    },
                ..
            } => {
                if let Mode::Playing(game) = &mut st.mode {
                    game.perf = match game.perf.take() {
                        Some(_) => None,
                        None => Some(Box::default()),
                    };
                }
                return;
            }
            WindowEvent::CloseRequested => {
                if let Mode::Playing(game) = &mut st.mode {
                    quit(game);
                }
                el.exit();
                return;
            }
            WindowEvent::Resized(size) if size.width > 0 && size.height > 0 => {
                st.config.width = size.width;
                st.config.height = size.height;
                st.surface.configure(&st.gpu.device, &st.config);
                st.renderer.resize(&st.gpu, (size.width, size.height));
                if let Mode::Playing(game) = &mut st.mode {
                    game.set_viewport(Vec2::new(size.width as f32, size.height as f32));
                }
            }
            _ => {}
        }
        let Mode::Playing(game) = &mut st.mode else {
            // Rebinding (#67): the next key press binds, as a raw winit name (so Shift and
            // Ctrl bind too), instead of reaching egui.
            if st.ui.menu.capturing() {
                if let WindowEvent::KeyboardInput { event: k, .. } = &event {
                    if let (ElementState::Pressed, false, PhysicalKey::Code(code)) =
                        (k.state, k.repeat, k.physical_key)
                    {
                        st.ui.menu.capture_key(key_name(code));
                        st.window.request_redraw();
                        return;
                    }
                }
            }
            if let (Some(sp), true) = (&mut st.splash, pressed(&event)) {
                sp.skip();
                return;
            }
            if let WindowEvent::RedrawRequested = event {
                menu_frame(st, el, &self.args);
            } else {
                let _ = st.ui.state.on_window_event(&st.window, &event);
            }
            return;
        };
        match event {
            WindowEvent::KeyboardInput { event, .. } => {
                // The chat box takes the keyboard while it's open (§11.2).
                if let Some(line) = game.typing.as_mut() {
                    if event.state == ElementState::Pressed {
                        match event.physical_key {
                            PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter) => {
                                let text = std::mem::take(line);
                                game.typing = None;
                                game.say(&text);
                            }
                            PhysicalKey::Code(KeyCode::Escape) => game.typing = None,
                            PhysicalKey::Code(KeyCode::Backspace) => {
                                line.pop();
                            }
                            _ => {
                                if let Some(t) = &event.text {
                                    for c in t.chars().filter(|c| !c.is_control()) {
                                        if line.chars().count() < tt_net::wire::MAX_CHAT {
                                            line.push(c);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    return;
                }
                // Debug builds: F9 cycles the graphics style, live (§10.5).
                if cfg!(debug_assertions)
                    && event.state == ElementState::Pressed
                    && event.physical_key == PhysicalKey::Code(KeyCode::F9)
                {
                    let tint = game.input.settings.graphics.style();
                    let tint = match tint {
                        tt_render::style::GraphicsStyle::Mono { tint } => tint,
                        _ => tt_render::style::SEPIA,
                    };
                    let next = st.renderer.style().next(tint);
                    apply_style(&mut st.renderer, &mut st.audio, &st.gpu, next);
                    game.graphics = next;
                    game.toast =
                        Some((format!("Graphics style: {}", next.id()), game.time() as f64));
                    game.refused = false;
                    return;
                }
                // Watching a replay (#362): its keys first (repeats step frame by frame).
                if let PhysicalKey::Code(code) = event.physical_key {
                    if event.state == ElementState::Pressed
                        && game.playback.is_some()
                        && game.playback_key(&key_name(code).0)
                    {
                        return;
                    }
                }
                // The pause overlay and the end screen take their keys first (#258).
                if let PhysicalKey::Code(code) = event.physical_key {
                    if event.state == ElementState::Pressed
                        && !event.repeat
                        && game.overlay_key(&key_name(code).0)
                    {
                        return;
                    }
                }
                if let PhysicalKey::Code(code) = event.physical_key {
                    let key = key_name(code);
                    match event.state {
                        ElementState::Pressed => game.input.key_down(key),
                        ElementState::Released => game.input.key_up(&key),
                    }
                }
            }
            WindowEvent::Focused(false) => game.input.clear(),
            WindowEvent::CursorMoved { position, .. } => {
                let p = Vec2::new(position.x as f32, position.y as f32);
                if st.dragging {
                    game.camera.pan_screen(p - st.cursor);
                } else {
                    game.mouse_moved(p);
                }
                st.cursor = p;
            }
            WindowEvent::MouseInput { state, button, .. } => match (button, state) {
                (MouseButton::Left, ElementState::Pressed) => {
                    // Cursor weapons take the click (§11.3); else it fires (#522); else debug
                    // carve if enabled.
                    if !game.click_target(st.cursor) {
                        if game.mouse_fires() {
                            game.mouse_fire(true);
                        } else if game.header.debug_input {
                            game.click(st.cursor)
                        }
                    }
                }
                (MouseButton::Left, ElementState::Released) => game.mouse_fire(false),
                // Right-click opens the weapon wheel where the pointer is (#522); dragging
                // with the right or middle button pans.
                (MouseButton::Right, ElementState::Pressed) => {
                    st.dragging = true;
                    st.right_at = Some(st.cursor);
                }
                (MouseButton::Right, ElementState::Released) => {
                    st.dragging = false;
                    if st
                        .right_at
                        .take()
                        .is_some_and(|at| at.distance(st.cursor) < 6.0)
                    {
                        game.toggle_wheel(st.cursor);
                    }
                }
                (MouseButton::Middle, s) => st.dragging = s == ElementState::Pressed,
                _ => {}
            },
            WindowEvent::MouseWheel { delta, .. } => {
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 60.0,
                };
                game.camera.zoom_at(1.15f32.powf(lines), st.cursor);
            }
            WindowEvent::RedrawRequested => {
                let now = Instant::now();
                let dt = (now - st.last).as_secs_f64();
                st.last = now;
                govern(&mut st.quality, &mut st.renderer, &st.gpu, dt as f32 * 1e3);
                // Gamepad presses go where key presses go (#67): the overlays first (Start is
                // Esc there, South is Enter), else the input mapper.
                st.pads.poll(|key, down| {
                    if down {
                        let as_key = match key.0.as_str() {
                            "PadStart" => "Escape",
                            "PadSouth" => "Enter",
                            k => k,
                        };
                        if game.overlay_key(as_key) {
                            return;
                        }
                        game.input.key_down(key);
                    } else {
                        game.input.key_up(&key);
                    }
                });
                // The right stick aims by pointing; the pads rumble with the action (#522).
                game.stick_moved(st.pads.right_stick().map(Vec2::from));
                for (strength, ms) in game.rumble.drain(..) {
                    st.pads.rumble(strength, ms);
                }
                // (Esc pauses inside `ui_actions`; quitting takes a second key, #258.)
                for a in game.ui_actions() {
                    if a == tt_ui::input::UiAction::Chat {
                        // Release held keys: the worm stops while you type.
                        game.input.clear();
                        game.typing = Some(String::new());
                    }
                }
                // Leaving or restarting fades to black first (#424).
                if let Some(r) = game.request.take() {
                    st.leaving.get_or_insert((r, Instant::now()));
                }
                let mut request = None;
                if let Some((r, at)) = st.leaving {
                    if faded(at) >= 1.0 {
                        request = Some(r);
                        st.leaving = None;
                    }
                }
                if request.is_some() {
                    st.menu_from = Some(Instant::now());
                }
                if request == Some(game::Request::Quit) {
                    let watched = game.playback.is_some();
                    quit(game);
                    st.mode = Mode::Menu;
                    st.ui.menu.set_replays(replay_list());
                    // The match may have written settings (the controls card, quick slots).
                    st.ui.menu.refresh_settings(game_settings());
                    if watched {
                        st.ui.menu.screen = tt_ui::menu::Screen::Replays;
                        return;
                    }
                    st.ui.menu.screen = tt_ui::menu::Screen::Main;
                    st.window.set_title("Terraform Tactics");
                    return;
                }
                // Restart (same seed), a new match with the next seed, or following the
                // host's rematch (#668). A match this machine hosts starts the next on the
                // same session's connections and brings every player along; a joined one
                // follows on its own connection. A replay just starts a match.
                if let Some(
                    r @ (game::Request::Restart | game::Request::NewMatch | game::Request::Follow),
                ) = request
                {
                    quit(game);
                    let vp = game.camera.camera.viewport;
                    let mut cfg = st
                        .match_cfg
                        .clone()
                        .unwrap_or_else(|| self.args.match_config());
                    if r == game::Request::NewMatch {
                        cfg.seed = cfg.seed.wrapping_add(1);
                    }
                    st.match_cfg = Some(cfg.clone());
                    if game.playback.is_some() {
                        match Game::new(&cfg, vp) {
                            Ok(g) => begin(st, g),
                            Err(e) => eprintln!("new match: {e}"),
                        }
                        return;
                    }
                    let Mode::Playing(old) = std::mem::replace(&mut st.mode, Mode::Menu) else {
                        return;
                    };
                    match old.rematch(&cfg) {
                        // Waiting on remote players: the lobby screen shows meanwhile.
                        Ok(p) if p.waits() => {
                            st.ui.menu.lobby(if r == game::Request::Follow {
                                "Joining the rematch"
                            } else {
                                "Starting the rematch"
                            });
                            st.mode = Mode::Starting(start_pending(p));
                        }
                        // A local match: only the map to build.
                        Ok(p) => match p.finish() {
                            Ok(g) => begin(st, g),
                            Err(e) => st.ui.menu.set_error(format!("new match: {e:#}")),
                        },
                        Err(e) => {
                            st.ui.menu.set_replays(replay_list());
                            st.ui.menu.set_error(format!("{e:#}"));
                        }
                    }
                    return;
                }
                game.update_cursor(dt as f32);
                let stats = game.update(dt);
                // For the page (and its smoke test): the tick and any net trouble.
                #[cfg(target_arch = "wasm32")]
                web::match_state(game.world.tick, game.net_status().as_deref());
                st.audio
                    .on_events(&game.frame_events, &game.listener(), game.audio_context());
                st.audio.set_loops(&game.loop_sources(), &game.listener());
                st.audio.set_intensity(game.music_intensity());
                st.audio.set_enclosure(game.enclosure());
                for cue in game.ui_sounds.drain(..) {
                    st.audio.play_ui(cue);
                }
                let ears = game.listener();
                for (cue, pos, db) in game.foley.drain(..) {
                    st.audio.play_at(cue, pos, db, &ears);
                }
                // A replay seek replaced the world (#362): upload its terrain afresh.
                if std::mem::take(&mut game.terrain_reset) {
                    st.renderer
                        .set_terrain(&st.gpu, &game.world.terrain, &game.palette());
                    // Its scars, rebuilt cold from the replay's events (#513).
                    st.renderer
                        .scar(&std::mem::take(&mut game.scar_rebuild), None);
                }
                st.renderer.sync_terrain(&st.gpu, &game.world.terrain);
                game.veil = st
                    .leaving
                    .map_or(1.0 - faded(st.entered), |(_, at)| faded(at));
                prepare_scene(&mut st.renderer, game);
                match st.surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(frame)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                        let view = frame.texture.create_view(&Default::default());
                        st.renderer.render(&st.gpu, &view, &game.frame_params());
                        st.window.pre_present_notify();
                        st.gpu.queue.present(frame);
                    }
                    wgpu::CurrentSurfaceTexture::Timeout
                    | wgpu::CurrentSurfaceTexture::Occluded => {}
                    _ => st.surface.configure(&st.gpu.device, &st.config),
                }
                if let Some(p) = &mut game.perf {
                    p.push(dt as f32 * 1e3, st.renderer.timings());
                    p.quality = Some(st.renderer.quality());
                }
                st.stat_frames += 1;
                st.stat_time += dt;
                st.stat_sim += stats.sim_ms;
                if st.stat_time >= 0.5 {
                    let gpu_ms: f32 = st.renderer.timings().iter().map(|t| t.ms).sum();
                    // Frame stats in the title for debug builds only (#265); the net
                    // status is on the HUD.
                    let paused = game
                        .paused_for()
                        .map(|p| format!(" | PAUSED: waiting for peer {}", p.0))
                        .unwrap_or_default();
                    if cfg!(debug_assertions) {
                        st.window.set_title(&format!(
                        "Terraform Tactics — {:.0} fps | frame {:.2} ms | sim {:.3} ms/frame | gpu {:.3} ms | tick {}{paused}",
                        st.stat_frames as f64 / st.stat_time,
                        st.stat_time * 1e3 / st.stat_frames as f64,
                        st.stat_sim / st.stat_frames as f64,
                        gpu_ms,
                        game.world.tick
                    ));
                    }
                    (st.stat_frames, st.stat_time, st.stat_sim) = (0, 0.0, 0.0);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _el: &ActiveEventLoop) {
        #[cfg(target_arch = "wasm32")]
        self.poll_gpu();
        // Rebuilt atlases (#570) load as soon as they're written.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(st) = &mut self.state {
            let done = st.art_job.as_ref().and_then(|rx| match rx.try_recv() {
                Ok(r) => Some(r),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Some(Err("the art rebuild stopped".into()))
                }
            });
            if let Some(result) = done {
                st.art_job = None;
                st.ui.menu.note = Some(match result {
                    Ok(()) => {
                        files::load_sprites(&mut st.renderer, &st.gpu);
                        "Art updated.".into()
                    }
                    Err(e) => format!("Couldn't update the art ({e}): run `cargo xtask assets`"),
                });
            }
        }
        if let Some(st) = &self.state {
            st.window.request_redraw();
        }
    }
}

/// A key or mouse button going down.
fn pressed(event: &WindowEvent) -> bool {
    matches!(
        event,
        WindowEvent::KeyboardInput {
            event: winit::event::KeyEvent {
                state: ElementState::Pressed,
                repeat: false,
                ..
            },
            ..
        } | WindowEvent::MouseInput {
            state: ElementState::Pressed,
            ..
        }
    )
}

/// Save the replay (if any ticks were played) and report where.
fn quit(game: &mut Game) {
    match game.save_replay() {
        Ok(Some(p)) => println!("replay saved: {}", p.display()),
        Ok(None) => {}
        Err(e) => eprintln!("replay: {e}"),
    }
}

/// The end screen under the winner banner (#264, #423): the stats on a card with the
/// winner's row lit, then key caps for what's next.
fn end_screen(game: &Game, batch: &mut tt_render::hud::HudBatch, viewport: Vec2) {
    if !game.is_over() {
        return;
    }
    let u = ui_unit(game, viewport);
    let size = (16.0 * u).max(14.0);
    let small = (14.0 * u).max(14.0);
    let row_h = size * 1.7;
    let width = tt_render::hud::HudBatch::text_width;
    let header = ["Team", "Damage", "Kills", "Turns", "Best shot"];
    let rows: Vec<[String; 5]> = game
        .stats
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let palette = game.snapshots.1.teams.get(i).map_or(i as u8, |t| t.palette);
            [
                tt_ui::hud::team_label(&game.snapshots.1, palette),
                s.damage.to_string(),
                s.kills.to_string(),
                s.turns.to_string(),
                s.best_shot.to_string(),
            ]
        })
        .collect();
    // Columns as wide as their widest cell, so nothing overlaps at any text size; the
    // team column leaves room for the glyph.
    let gap = 28.0 * u;
    let widths: [f32; 5] = std::array::from_fn(|k| {
        rows.iter()
            .map(|r| width(&r[k], size))
            .fold(width(header[k], small), f32::max)
            + if k == 0 { size * 1.1 } else { 0.0 }
    });
    let pad = 22.0 * u;
    let inner = widths.iter().sum::<f32>() + gap * 4.0;
    let mut cols = [0.0f32; 5];
    let mut x = viewport.x / 2.0 - inner / 2.0;
    for (c, w) in cols.iter_mut().zip(widths) {
        *c = x;
        x += w + gap;
    }
    // Under the winner banner (the HUD draws it at 40% height, three lines of text tall).
    let card_min = Vec2::new(
        cols[0] - pad,
        viewport.y * 0.4 + 3.0 * (18.0 * u).max(14.0) + 40.0 * u,
    );
    // The key caps and the replay's name sit in the card's footer.
    let footer = size * 2.6 + game.saved_replay.as_ref().map_or(0.0, |_| small * 1.6);
    let card = Vec2::new(
        inner + 2.0 * pad,
        (game.stats.len() + 1) as f32 * row_h + 22.0 * u + footer,
    );
    batch.panel(card_min, card, [0.085, 0.067, 0.055, 0.92]);
    let mut y = card_min.y + 12.0 * u;
    let header = ["Team", "Damage", "Kills", "Turns", "Best shot"];
    for (k, h) in header.iter().enumerate() {
        batch.text(h, Vec2::new(cols[k], y), small, [0.62, 0.67, 0.74, 1.0]);
    }
    y += row_h;
    let winner = game.snapshots.1.turn.match_over.flatten();
    for (i, cells) in rows.iter().enumerate() {
        let team = game.snapshots.1.teams.get(i);
        let palette = team.map_or(i as u8, |t| t.palette);
        if winner == Some(palette) {
            let c = tt_render::scene::team_color(palette, game.graphics);
            batch.rect(
                Vec2::new(card_min.x + 6.0 * u, y - size * 0.35),
                Vec2::new(card.x - 12.0 * u, row_h),
                [c[0], c[1], c[2], 0.22],
            );
        }
        let alive = team.is_some_and(|t| t.alive);
        let c = tt_ui::hud::plate_text(palette, if alive { 1.0 } else { 0.6 }, game.graphics);
        batch.icon(
            &format!("glyph/{}", palette % 8),
            Vec2::new(cols[0] + size * 0.45, y + size * 0.5),
            Vec2::splat(size * 0.9),
            false,
            c,
        );
        for (k, cell) in cells.iter().enumerate() {
            let x = if k == 0 {
                cols[0] + size * 1.1
            } else {
                cols[k]
            };
            batch.text(cell, Vec2::new(x, y), size, c);
        }
        y += row_h;
    }
    y += size * 0.9;
    // A joined player follows the host's choice (#668).
    let keys: &[(&str, &str)] = if game.hosts() {
        &[
            ("Enter", "New match"),
            ("R", "Rematch"),
            ("Esc", "Main menu"),
        ]
    } else {
        batch.text_centered(
            game::WAIT_FOR_HOST,
            viewport.x / 2.0,
            y - size * 0.2,
            small,
            [0.85, 0.85, 0.9, 1.0],
        );
        y += size * 1.4;
        &[("Esc", "Main menu")]
    };
    keycap_row(batch, keys, viewport.x / 2.0, y, size, u);
    if let Some(p) = &game.saved_replay {
        batch.text_centered(
            &format!(
                "Replay saved as {}",
                p.file_name().map_or(p.display().to_string(), |f| f
                    .to_string_lossy()
                    .into_owned())
            ),
            viewport.x / 2.0,
            y + size * 2.1,
            small,
            [0.65, 0.7, 0.78, 1.0],
        );
    }
}

/// One HUD unit in screen px for the app's own overlays: 1 at 1080p, times the player's
/// `hud_scale` (§11.4 text scaling, #66), so they scale with the HUD.
fn ui_unit(game: &Game, viewport: Vec2) -> f32 {
    viewport.y / 1080.0 * game.input.settings.hud_scale.clamp(1.0, 2.0)
}

/// The network status strip (§11.2, #265): under the team bar, amber while waiting for a
/// peer and red on a desync. Only shown when there's something to say.
fn net_overlay(game: &mut Game, batch: &mut tt_render::hud::HudBatch, viewport: Vec2) {
    let Some(text) = game.net_status() else {
        return;
    };
    let u = ui_unit(game, viewport);
    let size = (18.0 * u).max(14.0);
    let w = tt_render::hud::HudBatch::text_width(&text, size);
    let y = viewport.y * 0.18;
    let bg = if text.starts_with("Desync") {
        [0.45, 0.05, 0.04, 0.9]
    } else {
        [0.45, 0.3, 0.02, 0.9]
    };
    batch.panel(
        Vec2::new(viewport.x / 2.0 - w / 2.0 - 14.0 * u, y - 8.0 * u),
        Vec2::new(w + 28.0 * u, size + 16.0 * u),
        bg,
    );
    batch.text_centered(&text, viewport.x / 2.0, y, size, [1.0, 1.0, 1.0, 1.0]);
}

/// Online: ping, input delay and lag in the bottom-right corner (#366), amber when slow.
fn net_stats_overlay(game: &Game, batch: &mut tt_render::hud::HudBatch, viewport: Vec2) {
    let Some((text, slow)) = game.net_stats() else {
        return;
    };
    let u = ui_unit(game, viewport);
    let size = (14.0 * u).max(14.0);
    let w = tt_render::hud::HudBatch::text_width(&text, size);
    let at = Vec2::new(viewport.x - w - 22.0 * u, viewport.y - size - 22.0 * u);
    batch.panel(
        at - Vec2::new(8.0 * u, 6.0 * u),
        Vec2::new(w + 16.0 * u, size + 12.0 * u),
        [0.0, 0.0, 0.0, 0.6],
    );
    let color = if slow {
        [1.0, 0.72, 0.25, 1.0]
    } else {
        [0.8, 0.85, 0.9, 1.0]
    };
    batch.text(&text, at, size, color);
}

/// The controls card (#266): every action and its keys, from the player's bindings, laid out
/// to fit the window (#389).
fn help_overlay(game: &Game, batch: &mut tt_render::hud::HudBatch, _viewport: Vec2) {
    use tt_ui::controls::CardRole;
    if !game.help {
        return;
    }
    let card = game.help_layout();
    batch.panel(card.panel.0, card.panel.1, [0.07, 0.055, 0.045, 0.92]);
    for t in &card.texts {
        let color = match t.role {
            CardRole::Title => [1.0, 1.0, 1.0, 1.0],
            CardRole::Label => [0.82, 0.85, 0.9, 1.0],
            CardRole::Keys => [1.0, 0.75, 0.3, 1.0],
            CardRole::Footer => [0.7, 0.72, 0.78, 1.0],
        };
        batch.text(&t.text, t.pos, t.size, color);
    }
}

/// The current tutorial tip (#68), on a plate at the bottom edge just above the wind gauge,
/// clear of the battlefield round the mole at the screen's centre (#510).
fn tutorial_overlay(game: &Game, batch: &mut tt_render::hud::HudBatch, viewport: Vec2) {
    let Some(text) = game.tutorial_text().filter(|_| !game.is_over()) else {
        return;
    };
    let u = ui_unit(game, viewport);
    let size = (20.0 * u).max(14.0);
    let small = (14.0 * u).max(14.0);
    let w = tt_render::hud::HudBatch::text_width(&text, size).max(300.0 * u);
    // The wind gauge's label tops out at 51 units plus a line of small text above the bottom
    // (`tt_ui::hud`, "Wind"); the plate sits a gap above it.
    let height = size + small + 26.0 * u;
    let bottom = viewport.y - 51.0 * u - small - 10.0 * u;
    let y = bottom - height + 10.0 * u;
    batch.panel(
        Vec2::new(viewport.x / 2.0 - w / 2.0 - 16.0 * u, y - 10.0 * u),
        Vec2::new(w + 32.0 * u, size + small + 26.0 * u),
        [0.07, 0.055, 0.045, 0.88],
    );
    batch.text_centered(&text, viewport.x / 2.0, y, size, [1.0, 0.85, 0.4, 1.0]);
    batch.text_centered(
        "Esc, then O: turn tips off",
        viewport.x / 2.0,
        y + size + 8.0 * u,
        small,
        [0.7, 0.72, 0.78, 1.0],
    );
}

/// The pause overlay (#258, #423): dims the scene, with a card of key caps and actions.
fn pause_overlay(game: &Game, batch: &mut tt_render::hud::HudBatch, viewport: Vec2) {
    if !game.paused {
        return;
    }
    let u = ui_unit(game, viewport);
    batch.rect(Vec2::ZERO, viewport, [0.0, 0.0, 0.0, 0.5]);
    let big = (36.0 * u).max(20.0);
    let size = (20.0 * u).max(14.0);
    let small = (15.0 * u).max(14.0);
    let mut rows = vec![
        ("Esc", "Resume"),
        (
            "Q Q",
            if game.local_only {
                "Quit to the menu"
            } else {
                "Leave the match"
            },
        ),
        ("R R", "Restart"),
    ];
    if game.can_surrender() {
        rows.push(("S S", "Surrender"));
    }
    if !game.tutorial.done() {
        rows.push(("O", "Turn the tips off"));
    }
    let note = (!game.local_only).then_some("Online, the match carries on while you're here.");
    let prompt = game.confirm_prompt();
    // The match's time, and how long until sudden death (#647).
    let clock = match_clock(game);
    // The match's modifiers (#532), one line each.
    let mods: Vec<String> = game
        .reel
        .active()
        .iter()
        .map(|m| {
            if m.description.is_empty() {
                m.name.clone()
            } else {
                format!("{} - {}", m.name, m.description)
            }
        })
        .collect();
    let cap_w = rows
        .iter()
        .map(|(k, _)| keycap_width(k, size, u))
        .fold(0.0, f32::max);
    let gap = 14.0 * u;
    let row_h = size * 1.9;
    let content_w = rows
        .iter()
        .map(|(_, l)| cap_w + gap + tt_render::hud::HudBatch::text_width(l, size))
        .chain(note.map(|n| tt_render::hud::HudBatch::text_width(n, small)))
        .chain(std::iter::once(tt_render::hud::HudBatch::text_width(
            &clock, small,
        )))
        .chain(
            mods.iter()
                .map(|m| tt_render::hud::HudBatch::text_width(m, small)),
        )
        .chain(prompt.map(|p| tt_render::hud::HudBatch::text_width(p, size)))
        .fold(
            tt_render::hud::HudBatch::text_width("PAUSED", big),
            f32::max,
        );
    let pad = 28.0 * u;
    let extra = note.map_or(0.0, |_| small * 1.8)
        + prompt.map_or(0.0, |_| size * 2.0)
        + mods.len() as f32 * small * 1.5
        + if mods.is_empty() { 0.0 } else { small * 0.5 };
    let card = Vec2::new(
        content_w + 2.0 * pad,
        pad + big * 1.6 + small * 1.8 + rows.len() as f32 * row_h + extra + pad * 0.6,
    );
    // A little below centre, clear of the turn banners.
    let min = Vec2::new(
        (viewport.x - card.x) / 2.0,
        viewport.y * 0.55 - card.y / 2.0,
    );
    batch.panel(min, card, [0.085, 0.067, 0.055, 0.97]);
    batch.rect(
        min + Vec2::new(12.0 * u, 0.0),
        Vec2::new(card.x - 24.0 * u, 4.0 * u),
        ACCENT,
    );
    let mut y = min.y + pad;
    batch.text_centered("PAUSED", viewport.x / 2.0, y, big, [1.0, 1.0, 1.0, 1.0]);
    y += big * 1.4;
    batch.text_centered(&clock, viewport.x / 2.0, y, small, [0.85, 0.78, 0.66, 1.0]);
    y += small * 2.0;
    for m in &mods {
        batch.text_centered(m, viewport.x / 2.0, y, small, [1.0, 0.8, 0.36, 1.0]);
        y += small * 1.5;
    }
    if !mods.is_empty() {
        y += small * 0.5;
    }
    // Key caps right-aligned in their column, labels after them.
    let left = viewport.x / 2.0 - content_w / 2.0;
    for (key, label) in &rows {
        let w = keycap_width(key, size, u);
        keycap(batch, Vec2::new(left + cap_w - w, y), key, size, u);
        batch.text(
            label,
            Vec2::new(left + cap_w + gap, y),
            size,
            [0.9, 0.92, 0.95, 1.0],
        );
        y += row_h;
    }
    if let Some(n) = note {
        batch.text_centered(n, viewport.x / 2.0, y, small, [0.65, 0.7, 0.78, 1.0]);
        y += small * 1.8;
    }
    // A destructive key waits for its second press (§11.4, #345).
    if let Some(p) = prompt {
        batch.text_centered(
            p,
            viewport.x / 2.0,
            y + size * 0.4,
            size,
            [1.0, 0.8, 0.4, 1.0],
        );
    }
}

/// "Match 3:24 - sudden death in 11:36" (#647).
fn match_clock(game: &Game) -> String {
    use tt_render::scene::RoundClock;
    let mmss = |s: u64| format!("{}:{:02}", s / 60, s % 60);
    let played = mmss(game.world.tick / tt_sim::TICKS_PER_SECOND as u64);
    match RoundClock::of(&game.world) {
        Some(RoundClock::Seconds(s)) => {
            format!("Match {played} - sudden death in {}", mmss(s.ceil() as u64))
        }
        Some(RoundClock::Turns(1)) => format!("Match {played} - sudden death after this turn"),
        Some(RoundClock::Turns(n)) => format!("Match {played} - sudden death in {n} turns"),
        Some(RoundClock::Next) => format!("Match {played} - sudden death after this turn"),
        Some(RoundClock::On) => format!("Match {played} - sudden death"),
        None => format!("Match {played}"),
    }
}

/// The overlays' accent (the logotype's orange).
const ACCENT: [f32; 4] = [1.0, 0.63, 0.24, 1.0];

/// How wide [`keycap`] draws `key`.
fn keycap_width(key: &str, size: f32, u: f32) -> f32 {
    tt_render::hud::HudBatch::text_width(key, size * 0.85).max(size * 0.9) + 14.0 * u
}

/// A key cap (#423): `key` on a light, bevelled plate with its top-left at `at`, as tall
/// as a line of `size` text. Returns its width.
fn keycap(batch: &mut tt_render::hud::HudBatch, at: Vec2, key: &str, size: f32, u: f32) -> f32 {
    let w = keycap_width(key, size, u);
    let h = size * 1.3;
    let top = at - Vec2::new(0.0, size * 0.15);
    batch.panel(
        top + Vec2::new(0.0, 2.0 * u),
        Vec2::new(w, h),
        [0.0, 0.0, 0.0, 0.6],
    );
    batch.panel(top, Vec2::new(w, h), [0.86, 0.88, 0.92, 1.0]);
    batch.text_centered(
        key,
        top.x + w / 2.0,
        top.y + (h - size * 0.85) / 2.0,
        size * 0.85,
        [0.1, 0.11, 0.14, 1.0],
    );
    w
}

/// Key caps and labels in one centred row: `[Enter] New match   [R] Rematch …`.
fn keycap_row(
    batch: &mut tt_render::hud::HudBatch,
    items: &[(&str, &str)],
    center_x: f32,
    y: f32,
    size: f32,
    u: f32,
) {
    let (gap, spacing) = (8.0 * u, 28.0 * u);
    let widths: Vec<f32> = items
        .iter()
        .map(|(k, l)| {
            keycap_width(k, size, u) + gap + tt_render::hud::HudBatch::text_width(l, size)
        })
        .collect();
    let total = widths.iter().sum::<f32>() + spacing * (items.len().max(1) - 1) as f32;
    let mut x = center_x - total / 2.0;
    for ((k, l), w) in items.iter().zip(&widths) {
        let cap = keycap(batch, Vec2::new(x, y), k, size, u);
        batch.text(
            l,
            Vec2::new(x + cap + gap, y),
            size,
            [0.92, 0.94, 0.97, 1.0],
        );
        x += w + spacing;
    }
}

/// The end of the match (#423): confetti in the winner's colours (every team's for a
/// draw), fired once, under the end screen.
fn celebrate(game: &mut Game, batch: &mut tt_render::hud::HudBatch, viewport: Vec2) {
    let time = game.time();
    if game.is_over() && !game.celebrated && game.playback.is_none() {
        game.celebrated = true;
        let cur = &game.snapshots.1;
        let palettes: Vec<u8> = match cur.turn.match_over {
            Some(Some(p)) => vec![p],
            _ => cur.teams.iter().map(|t| t.palette).collect(),
        };
        let mut colors: Vec<[f32; 4]> = palettes
            .iter()
            .map(|&p| {
                let c = tt_render::scene::team_color(p, game.graphics);
                [c[0], c[1], c[2], 1.0]
            })
            .collect();
        // Gold and white go with any team.
        colors.extend([[1.0, 0.84, 0.3, 1.0], [1.0, 1.0, 1.0, 1.0]]);
        game.confetti.burst(viewport, &colors, time);
    }
    if game.confetti.active() {
        game.confetti.step(time, viewport);
        game.confetti.draw(batch);
    }
}

/// The replay readout (#362): top left, on a plate, with a red line if playback stopped
/// matching the recording.
fn replay_overlay(game: &Game, batch: &mut tt_render::hud::HudBatch, viewport: Vec2) {
    let Some((line, warn)) = game.playback_status() else {
        return;
    };
    let u = ui_unit(game, viewport);
    let size = (18.0 * u).max(14.0);
    let small = (14.0 * u).max(14.0);
    let hints = [
        "Space pause  Up/Down speed  Left/Right step",
        "PgUp/PgDn 30 s  Home/End  B bookmark  Esc back",
    ];
    let w = hints
        .iter()
        .map(|h| tt_render::hud::HudBatch::text_width(h, small))
        .fold(tt_render::hud::HudBatch::text_width(&line, size), f32::max);
    // Top left: the team bar is centred and the timer is top right.
    let at = Vec2::new(16.0 * u, 16.0 * u);
    let h = size + 2.0 * (small + 4.0 * u) + 18.0 * u;
    batch.panel(
        at - Vec2::splat(8.0 * u),
        Vec2::new(w + 16.0 * u, h),
        [0.07, 0.055, 0.045, 0.88],
    );
    batch.text(&line, at, size, [1.0, 0.9, 0.5, 1.0]);
    for (i, hint) in hints.iter().enumerate() {
        batch.text(
            hint,
            at + Vec2::new(0.0, size + 6.0 * u + i as f32 * (small + 4.0 * u)),
            small,
            [0.8, 0.82, 0.88, 1.0],
        );
    }
    if let Some(w) = warn {
        let y = at.y + h + 8.0 * u;
        let ww = tt_render::hud::HudBatch::text_width(&w, small);
        batch.panel(
            Vec2::new(at.x - 8.0 * u, y - 6.0 * u),
            Vec2::new(ww + 16.0 * u, small + 12.0 * u),
            [0.45, 0.06, 0.04, 0.9],
        );
        batch.text(&w, Vec2::new(at.x, y), small, [1.0, 1.0, 1.0, 1.0]);
    }
}

/// Why the last input did nothing (#253): centred above the wind bar, on a plate.
fn toast_overlay(game: &Game, batch: &mut tt_render::hud::HudBatch, viewport: Vec2) {
    let Some(text) = game.toast() else {
        return;
    };
    let u = ui_unit(game, viewport);
    let size = (18.0 * u).max(14.0);
    let w = tt_render::hud::HudBatch::text_width(text, size);
    // A refusal shows over the mole that was refused (#575), with a shake as it appears;
    // anything else at the bottom of the screen.
    let (cx, y) = match game.refusal_at() {
        Some(at) => {
            let age = game.toast_age();
            let shake = (age * 60.0).sin() * 6.0 * u * (1.0 - age / 0.3).max(0.0);
            let cx = (at.x + shake).clamp(w / 2.0 + 16.0 * u, viewport.x - w / 2.0 - 16.0 * u);
            (cx, at.y - 92.0 * u)
        }
        None => (viewport.x / 2.0, viewport.y - 130.0 * u),
    };
    batch.panel(
        Vec2::new(cx - w / 2.0 - 12.0 * u, y - 6.0 * u),
        Vec2::new(w + 24.0 * u, size + 12.0 * u),
        [0.35, 0.06, 0.04, 0.85],
    );
    batch.text_centered(text, cx, y, size, [1.0, 0.92, 0.85, 1.0]);
}

/// How long a chat line stays up, seconds (all recent lines show while typing).
const CHAT_SECONDS: f64 = 12.0;

/// Chat (§11.2): the latest lines at the bottom left, on a backing plate, and the line being
/// typed.
fn chat_overlay(game: &Game, batch: &mut tt_render::hud::HudBatch, viewport: Vec2) {
    let u = ui_unit(game, viewport);
    let size = (16.0 * u).max(14.0);
    let typing = game.typing.is_some();
    let recent: Vec<&(String, String, f64)> = game
        .chat
        .iter()
        .rev()
        .filter(|(_, _, t)| typing || f64::from(game.time()) - *t < CHAT_SECONDS)
        .take(6)
        .collect();
    if recent.is_empty() && !typing {
        return;
    }
    let x = 24.0 * u;
    let mut y = viewport.y - 140.0 * u;
    let line_h = size * 1.4;
    let rows = recent.len() + usize::from(typing);
    let width = 640.0 * u;
    batch.panel(
        Vec2::new(x - 8.0, y - line_h * rows as f32 - 6.0),
        Vec2::new(width, line_h * rows as f32 + 12.0),
        [0.085, 0.07, 0.055, 0.6],
    );
    if let Some(line) = &game.typing {
        y -= line_h;
        batch.text(
            &format!("Say: {line}_"),
            Vec2::new(x, y),
            size,
            [1.0, 0.63, 0.24, 1.0],
        );
    }
    for (who, text, _) in recent {
        y -= line_h;
        batch.text(
            &format!("{who}: {text}"),
            Vec2::new(x, y),
            size,
            [1.0, 1.0, 1.0, 1.0],
        );
    }
}

/// Feed this frame's events, interpolated snapshots and HUD to the renderer.
fn prepare_scene(renderer: &mut Renderer, game: &mut Game) {
    renderer
        .lighting()
        .on_events(&game.frame_events, game.time());
    // Lava glow for whatever is on screen, on maps that have lava (#166).
    let mut lava = if game.has_lava() {
        let view = game.camera.render_camera().visible_rect(64.0);
        tt_render::lighting::lava_lights(&game.world.terrain, (view.0, view.1), 24)
    } else {
        Vec::new()
    };
    // Firelight (#551).
    lava.extend(tt_render::lighting::fire_lights(
        &game.snapshots.1.fires,
        game.time(),
        12,
    ));
    renderer.lighting().set_steady(lava);
    renderer.scar(&game.frame_events, Some(game.time()));
    let view = game.camera.render_camera().visible_rect(48.0);
    let scene = renderer.scene();
    scene.state.view = Some(view);
    scene
        .state
        .read_terrain(&game.frame_events, &game.world.terrain);
    scene.state.on_events(&game.frame_events);
    scene
        .state
        .update_rooms(&game.frame_events, &game.snapshots.1, game.time());
    for (team, what) in game.emotes.drain(..) {
        scene.state.emote(team, what);
    }
    let (prev, cur) = &game.snapshots;
    scene.prepare(prev, cur, game.alpha(), game.echo(), game.time());
    game.build_hud();
    let vp = game.camera.camera.viewport;
    let mut batch = std::mem::take(&mut game.hud.1);
    chat_overlay(game, &mut batch, vp);
    net_overlay(game, &mut batch, vp);
    net_stats_overlay(game, &mut batch, vp);
    pause_overlay(game, &mut batch, vp);
    replay_overlay(game, &mut batch, vp);
    tutorial_overlay(game, &mut batch, vp);
    help_overlay(game, &mut batch, vp);
    toast_overlay(game, &mut batch, vp);
    if let Some(p) = &game.perf {
        p.draw(&mut batch, ui_unit(game, vp));
    }
    celebrate(game, &mut batch, vp);
    end_screen(game, &mut batch, vp);
    // The fade to and from black over everything (#424).
    if game.veil > 0.0 {
        batch.rect(Vec2::ZERO, vp, [0.0, 0.0, 0.0, game.veil.min(1.0)]);
    }
    renderer.hud().prepare(&batch);
    game.hud.1 = batch;
}

/// winit key code → binding name (`KeyCode` variant spelling, e.g. `"ArrowLeft"`).
fn key_name(code: KeyCode) -> KeyName {
    KeyName(format!("{code:?}"))
}

/// Borderless fullscreen on the current monitor, or a window (#425). In the browser this
/// asks for the canvas to go fullscreen, which needs a key or click to be handling.
fn set_fullscreen(st: &State, on: bool) {
    if on != st.window.fullscreen().is_some() {
        st.window
            .set_fullscreen(on.then_some(winit::window::Fullscreen::Borderless(None)));
    }
}

/// `settings.ron`, or defaults if it is missing or unreadable.
fn game_settings() -> tt_ui::input::Settings {
    tt_ui::input::Settings::load_or_default(&game::data_dir().join("settings.ron"))
        .unwrap_or_default()
}

/// Volumes from `settings.ron` (defaults if missing or unreadable).
fn game_settings_audio() -> Volumes {
    let s = game_settings().audio;
    Volumes {
        master: s.master,
        sfx: s.sfx,
        voice: s.voice,
        music: s.music,
        ambience: s.ambience,
    }
}

/// The audio engine with the shipped team speech banks, voiced for the player's graphics
/// style (#441).
fn new_audio(volumes: &Volumes) -> AudioEngine {
    let speech = files::speech_banks();
    let voicing = tt_audio::music::Voicing::for_style(game_settings().graphics.style().id());
    // The browser starts sound on the player's first key or click (#371).
    #[cfg(target_arch = "wasm32")]
    {
        let mut engine = AudioEngine::without_output(speech, *volumes);
        engine.set_voicing(voicing);
        engine
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut engine = AudioEngine::new(speech, *volumes);
        engine.set_voicing(voicing);
        if !engine.is_live() {
            eprintln!("audio: no output device, running silent");
        }
        engine
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draw `menu` offscreen through egui-wgpu (as `menu_frame` does) and read it back as
    /// RGBA8.
    fn render_menu(gpu: &Gpu, menu: &mut tt_ui::menu::Menu, size: (u32, u32)) -> Vec<u8> {
        let ctx = egui::Context::default();
        // The logotype's art (#747), as the app loads it.
        menu.logo = files::splash_images()
            .and_then(|a| a.logo)
            .map(|l| tt_ui::menu::Logo(ctx.load_texture("logo", l, egui::TextureOptions::LINEAR)));
        render_ui(gpu, &ctx, size, |ui| {
            let _ = menu.show(ui);
        })
    }

    /// Draw `draw` through egui-wgpu offscreen and read the pixels back.
    fn render_ui(
        gpu: &Gpu,
        ctx: &egui::Context,
        size: (u32, u32),
        mut draw: impl FnMut(&mut egui::Ui),
    ) -> Vec<u8> {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        tt_ui::menu::apply_style(ctx);
        let mut r = egui_wgpu::Renderer::new(&gpu.device, format, Default::default());
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(size.0 as f32, size.1 as f32),
            )),
            ..Default::default()
        };
        // Two passes: the first lays out (sizes and fonts), the second draws settled.
        let mut first = ctx.run_ui(raw.clone(), &mut draw);
        for (id, deltas) in &first.textures_delta.set {
            for d in deltas {
                r.update_texture(&gpu.device, &gpu.queue, *id, d);
            }
        }
        first.textures_delta.clear();
        let mut out = ctx.run_ui(raw, &mut draw);
        let jobs = ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [size.0, size.1],
            pixels_per_point: out.pixels_per_point,
        };
        for (id, deltas) in &out.textures_delta.set {
            for d in deltas {
                r.update_texture(&gpu.device, &gpu.queue, *id, d);
            }
        }
        out.textures_delta.clear();
        let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("menu shot"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        let extra = r.update_buffers(&gpu.device, &gpu.queue, &mut enc, &jobs, &screen);
        {
            let pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("menu shot"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            let mut pass = pass.forget_lifetime();
            r.render(&mut pass, &jobs, &screen);
        }
        let row = (size.0 * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("menu readback"),
            size: (row * size.1) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(size.1),
                },
            },
            wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue
            .submit(extra.into_iter().chain(std::iter::once(enc.finish())));
        let (tx, rx) = std::sync::mpsc::channel();
        buf.map_async(wgpu::MapMode::Read, .., move |res| {
            let _ = tx.send(res.is_ok());
        });
        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        assert!(rx.recv().unwrap_or(false), "map");
        let mapped = buf.get_mapped_range(..).expect("mapped");
        let mut px = Vec::with_capacity((size.0 * size.1 * 4) as usize);
        for y in 0..size.1 as usize {
            let start = y * row as usize;
            px.extend_from_slice(&mapped[start..start + size.0 as usize * 4]);
        }
        px
    }

    #[test]
    #[ignore = "a profile, not a check: cargo test --release -p tt-app --bin terraform-tactics frame_profile -- --ignored --nocapture"]
    fn frame_profile() {
        // Where an app frame's time goes: an all-AI match on a large map at 1080p, driven
        // frame by frame through the window loop's path (update, terrain upload, scene and
        // HUD, render), each phase timed on the CPU. The GPU is waited on every 30 frames.
        let Ok(gpu) = Gpu::new_headless() else {
            eprintln!("skipped: no GPU adapter");
            return;
        };
        let frames: usize = std::env::var("FRAMES")
            .ok()
            .and_then(|f| f.parse().ok())
            .unwrap_or(3600);
        let size = (1920u32, 1080u32);
        let vp = Vec2::new(size.0 as f32, size.1 as f32);
        let mut renderer = Renderer::new(&gpu, tt_render::capture::CAPTURE_FORMAT, size);
        let flags = std::env::var("ARGS").unwrap_or_else(|_| {
            "--headless --seed 7 --teams 4 --ai 4 --ai-level 5 --size large".into()
        });
        let args = parse_args_from(flags.split_whitespace().map(String::from)).expect("args");
        let mut game = Game::new(&args.match_config(), vp).expect("game");
        renderer.set_background(&game.background());
        renderer.set_terrain(&gpu, &game.world.terrain, &game.palette());
        renderer.set_weapons(&game.content);
        renderer
            .scene()
            .state
            .set_structures(&game.world.structures);
        files::load_sprites(&mut renderer, &gpu);
        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("profile target"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: tt_render::capture::CAPTURE_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        const PHASES: [&str; 6] = ["update", "audio", "sync", "scene+hud", "render", "frame"];
        let mut t: Vec<[f64; 6]> = Vec::with_capacity(frames);
        let ms = |a: std::time::Instant| a.elapsed().as_secs_f64() * 1e3;
        for i in 0..frames {
            let f0 = std::time::Instant::now();
            let a = std::time::Instant::now();
            game.update(1.0 / 60.0);
            let update = ms(a);
            let a = std::time::Instant::now();
            std::hint::black_box((game.loop_sources(), game.listener()));
            let audio = ms(a);
            let a = std::time::Instant::now();
            renderer.sync_terrain(&gpu, &game.world.terrain);
            let sync = ms(a);
            let a = std::time::Instant::now();
            prepare_scene(&mut renderer, &mut game);
            let scene = ms(a);
            let a = std::time::Instant::now();
            renderer.render(&gpu, &view, &game.frame_params());
            if i % 30 == 29 {
                let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
            }
            let render = ms(a);
            t.push([update, audio, sync, scene, render, ms(f0)]);
        }
        let mut report = String::new();
        for (k, name) in PHASES.iter().enumerate() {
            let mut v: Vec<f64> = t.iter().map(|r| r[k]).collect();
            v.sort_by(f64::total_cmp);
            let mean = v.iter().sum::<f64>() / v.len() as f64;
            let pct = |p: f64| v[((v.len() - 1) as f64 * p) as usize];
            report += &format!(
                "{name:<10} mean {mean:7.3}  p50 {:7.3}  p95 {:7.3}  p99 {:7.3}  max {:7.3} ms\n",
                pct(0.5),
                pct(0.95),
                pct(0.99),
                pct(1.0)
            );
        }
        let mut worst: Vec<(usize, [f64; 6])> = t.iter().copied().enumerate().collect();
        worst.sort_by(|a, b| b.1[5].total_cmp(&a.1[5]));
        report += "worst frames (update audio sync scene render):\n";
        for (i, r) in worst.iter().take(8) {
            report += &format!(
                "  #{i:<5} {:7.2} = {:6.2} {:5.2} {:6.2} {:6.2} {:6.2}\n",
                r[5], r[0], r[1], r[2], r[3], r[4]
            );
        }
        report += &format!(
            "ticks {} turns {}\n",
            game.world.tick, game.world.turn.turn_number
        );
        eprintln!("{report}");
    }

    #[test]
    fn pause_card_and_end_screen_render_offscreen() {
        // #423: the pause card mid-surrender, then the end screen with its confetti, for
        // review (target/screenshots/play.png, pause.png, end.png). Skipped without a GPU adapter.
        let Ok(gpu) = Gpu::new_headless() else {
            eprintln!("skipped: no GPU adapter");
            return;
        };
        use tt_render::capture::{render_png, CAPTURE_FORMAT};
        let size = (1280u32, 720u32);
        let vp = Vec2::new(size.0 as f32, size.1 as f32);
        let mut renderer = Renderer::new(&gpu, CAPTURE_FORMAT, size);
        let args = parse_args_from(["--headless", "--seed", "5"].map(String::from).into_iter())
            .expect("args");
        let mut game = Game::new(&args.match_config(), vp).expect("game");
        renderer.set_background(&game.background());
        renderer.set_palette(&gpu, &game.palette());
        files::load_sprites(&mut renderer, &gpu);
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/screenshots");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let frame = |game: &mut Game, renderer: &mut Renderer, n: usize| {
            for _ in 0..n {
                game.update(1.0 / 60.0);
                renderer.sync_terrain(&gpu, &game.world.terrain);
                prepare_scene(renderer, game);
            }
        };
        frame(&mut game, &mut renderer, 180);
        // The match at play zoom, no overlay: the art review shot (#437).
        render_png(
            &gpu,
            &mut renderer,
            &game.frame_params(),
            &dir.join("play.png"),
        )
        .expect("png");
        // Every quality tier (#587): Low draws the scene smaller and scales it up, the HUD
        // staying sharp and in place.
        for (q, name) in [
            (tt_render::Quality::Medium, "play-medium.png"),
            (tt_render::Quality::Low, "play-low.png"),
        ] {
            renderer.set_quality(&gpu, q);
            frame(&mut game, &mut renderer, 1);
            render_png(&gpu, &mut renderer, &game.frame_params(), &dir.join(name)).expect("png");
        }
        renderer.set_quality(&gpu, tt_render::Quality::High);
        // The performance overlay (F12, #578), with a few slow frames in its graph.
        let mut p = Box::<perf::PerfGraph>::default();
        for i in 0..perf::HISTORY {
            render_png(
                &gpu,
                &mut renderer,
                &game.frame_params(),
                &dir.join("perf.png"),
            )
            .ok();
            p.push(if i % 37 == 0 { 28.0 } else { 16.7 }, renderer.timings());
            if i > 4 {
                break;
            }
        }
        for i in 0..perf::HISTORY {
            p.push(if i % 37 == 0 { 28.0 } else { 16.7 }, renderer.timings());
        }
        p.quality = Some(renderer.quality());
        game.perf = Some(p);
        frame(&mut game, &mut renderer, 1);
        render_png(
            &gpu,
            &mut renderer,
            &game.frame_params(),
            &dir.join("perf.png"),
        )
        .expect("png");
        game.perf = None;
        game.pause();
        game.overlay_key("KeyS");
        frame(&mut game, &mut renderer, 2);
        render_png(
            &gpu,
            &mut renderer,
            &game.frame_params(),
            &dir.join("pause.png"),
        )
        .expect("png");
        game.overlay_key("KeyS");
        for _ in 0..600 {
            if game.is_over() {
                break;
            }
            frame(&mut game, &mut renderer, 1);
        }
        assert!(game.is_over(), "the surrender ends a two-team match");
        frame(&mut game, &mut renderer, 50);
        assert!(game.confetti.active(), "confetti flies");
        render_png(
            &gpu,
            &mut renderer,
            &game.frame_params(),
            &dir.join("end.png"),
        )
        .expect("png");
        // The weapon wheel (#522), in a fresh match once the turn is ready, the controls
        // card closed, pointing at its second slice.
        let mut game = Game::new(&args.match_config(), vp).expect("game");
        renderer.set_terrain(&gpu, &game.world.terrain, &game.palette());
        for _ in 0..600 {
            if game.world.turn.phase == tt_sim::turn::TurnPhase::Aim {
                break;
            }
            game.input.tap(tt_proto::Buttons::FINE);
            frame(&mut game, &mut renderer, 1);
        }
        frame(&mut game, &mut renderer, 30);
        game.overlay_key("KeyH");
        let c = vp / 2.0;
        game.toggle_wheel(c);
        assert!(game.wheel.is_open(), "the wheel opens on a human's turn");
        let n = game.wheel.entries().len().max(1) as f32;
        let a = std::f32::consts::TAU / n;
        game.mouse_moved(c + Vec2::new(a.sin(), -a.cos()) * 120.0 * vp.y / 1080.0);
        frame(&mut game, &mut renderer, 2);
        render_png(
            &gpu,
            &mut renderer,
            &game.frame_params(),
            &dir.join("wheel.png"),
        )
        .expect("png");
        // The action prompt by the mole, then the power ring while charging (#575), in a
        // fresh match.
        let mut game = Game::new(&args.match_config(), vp).expect("game");
        game.input.settings.seen_controls = true;
        game.input.settings.tutorial_done = true;
        frame(&mut game, &mut renderer, 60);
        // Out of the hand-over with a nudge of the aim.
        game.input.key_down(tt_ui::input::KeyName::from("KeyW"));
        frame(&mut game, &mut renderer, 3);
        game.input.key_up(&tt_ui::input::KeyName::from("KeyW"));
        frame(&mut game, &mut renderer, 90);
        render_png(
            &gpu,
            &mut renderer,
            &game.frame_params(),
            &dir.join("prompt.png"),
        )
        .expect("png");
        game.input.key_down(tt_ui::input::KeyName::from("KeyF"));
        frame(&mut game, &mut renderer, 28);
        render_png(
            &gpu,
            &mut renderer,
            &game.frame_params(),
            &dir.join("charge.png"),
        )
        .expect("png");
        // Crafting (#609): salvage lying by the mole, then the Craft tab, in a fresh match.
        let mut game = Game::new(&args.match_config(), vp).expect("game");
        game.input.settings.seen_controls = true;
        game.input.settings.tutorial_done = true;
        frame(&mut game, &mut renderer, 60);
        game.input.key_down(tt_ui::input::KeyName::from("KeyW"));
        frame(&mut game, &mut renderer, 3);
        game.input.key_up(&tt_ui::input::KeyName::from("KeyW"));
        frame(&mut game, &mut renderer, 30);
        let team = game.world.turn.team.expect("a turn");
        let kinds = game.content.craft.salvage.len();
        let t = &mut game.world.teams[team.0 as usize];
        t.salvage = (0..kinds)
            .map(|i| [4, 1, 0, 3, 2, 0, 1, 5][i % 8])
            .collect();
        let feet = game
            .world
            .worms
            .get(game.world.active.expect("active").worm)
            .expect("mole")
            .pos;
        for i in 0..kinds {
            game.world
                .craft
                .drops
                .insert(tt_sim::crafting::SalvageDrop {
                    pos: feet + tt_proto::Vec2Fx::from_ints(20 + 9 * i as i32, -30),
                    vel: tt_proto::Vec2Fx::ZERO,
                    resting: false,
                    salvage: tt_proto::SalvageId(i as u16),
                    count: 1 + (i % 2) as u8,
                    born: 0,
                });
        }
        frame(&mut game, &mut renderer, 90);
        render_png(
            &gpu,
            &mut renderer,
            &game.frame_params(),
            &dir.join("salvage.png"),
        )
        .expect("png");
        game.input.key_down(tt_ui::input::KeyName::from("KeyK"));
        game.ui_actions();
        frame(&mut game, &mut renderer, 1);
        game.input.key_up(&tt_ui::input::KeyName::from("KeyK"));
        frame(&mut game, &mut renderer, 30);
        assert!(game.grid.open, "K opens the Craft tab");
        render_png(
            &gpu,
            &mut renderer,
            &game.frame_params(),
            &dir.join("craft.png"),
        )
        .expect("png");
        // The Weapons tab with the grenade highlighted: its how-to line (#575).
        game.input.key_down(tt_ui::input::KeyName::from("KeyQ"));
        game.ui_actions();
        frame(&mut game, &mut renderer, 1);
        game.input.key_up(&tt_ui::input::KeyName::from("KeyQ"));
        let entries = game.grid_entries();
        if let Some(c) = game
            .grid
            .position_of(&entries, game.content.weapons.id_of("grenade"))
        {
            game.grid.cursor = c;
        }
        frame(&mut game, &mut renderer, 10);
        render_png(
            &gpu,
            &mut renderer,
            &game.frame_params(),
            &dir.join("grid.png"),
        )
        .expect("png");
    }

    #[test]
    fn every_menu_screen_renders_offscreen() {
        // #63: the menus draw through egui-wgpu; the PNGs are for review
        // (target/screenshots/menu-*.png). Skipped without a GPU adapter.
        let Ok(gpu) = Gpu::new_headless() else {
            eprintln!("skipped: no GPU adapter");
            return;
        };
        use tt_ui::menu::{Menu, Screen};
        let mut menu = Menu::new(catalog(), tt_ui::input::Settings::default())
            .with_content(Arc::new(game::load_content().expect("content")));
        assert!(
            !catalog().schemes.is_empty(),
            "the shipped schemes are offered"
        );
        let size = (1600u32, 900u32);
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/screenshots");
        std::fs::create_dir_all(&dir).expect("mkdir");
        for (name, screen) in [
            ("main", Screen::Main),
            ("deal", Screen::Deal),
            ("play", Screen::Play),
            ("multiplayer", Screen::Multiplayer),
            ("workshop", Screen::Workshop),
            ("host", Screen::Host),
            ("join", Screen::Join),
            ("settings", Screen::Settings),
            ("scheme-editor", Screen::SchemeEditor),
            ("map-editor", Screen::MapEditor),
            ("lobby", Screen::Lobby {
                status: "Waiting for players".into(),
                code: Some("203.0.113.7:7777#9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08\nBrowsers: wt:203.0.113.7:7778#60303ae22b998861bce3b28f33eec1be758a213c86c93c076dbe9f558c11c752".into()),
                error: None,
            }),
        ] {
            if screen == Screen::Deal {
                menu.open_deal();
            } else if screen == Screen::SchemeEditor {
                menu.open_editor();
            } else if screen == Screen::MapEditor {
                menu.open_map_editor();
                if let Some(e) = menu.map_editor_mut() {
                    e.generate();
                }
            } else {
                menu.screen = screen;
            }
            let px = render_menu(&gpu, &mut menu, size);
            // Not blank: the title's accent colour shows somewhere.
            let accent = px.as_chunks::<4>().0.iter().any(|p| p[0] > 200 && (120..200).contains(&p[1]) && p[2] < 110);
            assert!(accent, "{name}: no accent-coloured title");
            let file = std::fs::File::create(dir.join(format!("menu-{name}.png"))).expect("create");
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), size.0, size.1);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().expect("header").write_image_data(&px).expect("png");
        }
        // Each Settings tab (#556).
        menu.screen = Screen::Settings;
        for tab in tt_ui::menu::SettingsTab::ALL {
            menu.set_settings_tab(tab);
            let px = render_menu(&gpu, &mut menu, size);
            let name = format!("{tab:?}").to_lowercase();
            let file = std::fs::File::create(dir.join(format!("menu-settings-{name}.png")))
                .expect("create");
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), size.0, size.1);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()
                .expect("header")
                .write_image_data(&px)
                .expect("png");
        }
        menu.set_settings_tab(tt_ui::menu::SettingsTab::Controls);
        // A laptop's window (#571): the long screens fit, scrolling their bodies.
        let small = (1280u32, 720u32);
        for (name, screen) in [("settings", Screen::Settings), ("play", Screen::Play)] {
            menu.screen = screen;
            let px = render_menu(&gpu, &mut menu, small);
            let file =
                std::fs::File::create(dir.join(format!("menu-{name}-720.png"))).expect("create");
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), small.0, small.1);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()
                .expect("header")
                .write_image_data(&px)
                .expect("png");
        }
        // The intro (#422) as the mole pops up, over a faded-out menu.
        let ctx = egui::Context::default();
        let mut sp = splash::Splash::new(&ctx, files::splash_images());
        for _ in 0..36 {
            sp.advance(0.05);
        }
        menu.screen = Screen::Main;
        let px = render_ui(&gpu, &ctx, size, |ui| {
            ui.set_opacity(sp.menu_alpha());
            let _ = menu.show(ui);
            sp.draw(ui.ctx());
        });
        let accent = px
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 200 && (120..200).contains(&p[1]) && p[2] < 110)
            .count();
        assert!(accent > 1000, "intro: the logotype shows ({accent} px)");
        let file = std::fs::File::create(dir.join("menu-intro.png")).expect("create");
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), size.0, size.1);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .expect("header")
            .write_image_data(&px)
            .expect("png");
        // The settings screen in French (#69): accented text renders, untranslated rows fall
        // back to English.
        let fr = tt_ui::input::Settings {
            language: "fr".into(),
            ..tt_ui::input::Settings::default()
        };
        let mut menu = Menu::new(catalog(), fr);
        menu.screen = Screen::Settings;
        let px = render_menu(&gpu, &mut menu, size);
        let file = std::fs::File::create(dir.join("menu-settings-fr.png")).expect("create");
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), size.0, size.1);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .expect("header")
            .write_image_data(&px)
            .expect("png");
    }

    #[test]
    fn app_overlays_scale_with_hud_scale() {
        // #66: the chat, toasts, pause, end screen, card and tips follow §11.4 text scaling.
        let cfg = MatchConfig {
            modifiers: Default::default(),
            seed: 3,
            size: MapSize::Small,
            teams: 2,
            debug_carve: false,
            scheme: "intermediate".into(),
            map_type: Some("classic_hills".into()),
            theme: Some("grassland".into()),
            ai_teams: 0,
            ai_level: 3,
            host: HostMode::Inline,
            net: NetMode::Local,
        };
        let mut g = Game::new(&cfg, Vec2::new(1920.0, 1080.0)).expect("game");
        let vp = Vec2::new(1920.0, 1080.0);
        assert_eq!(ui_unit(&g, vp), 1.0);
        g.input.settings.hud_scale = 1.5;
        assert_eq!(ui_unit(&g, vp), 1.5);
        g.input.settings.hud_scale = 9.0;
        assert_eq!(ui_unit(&g, vp), 2.0, "clamped");
    }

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
            KeyCode::ControlLeft,
        ] {
            let name = key_name(code);
            assert!(b.actions_for(&name).next().is_some(), "{name:?} unbound");
        }
    }
}
