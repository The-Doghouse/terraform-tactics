//! Window-agnostic game state: the sim, its fixed-step clock, camera, local input, and the
//! live replay recorder.
//!
//! A match is defined by a [`ReplayHeader`] and built by `tt_replay::initial_world`, the
//! same code path that verifies replays, so a saved match always replays exactly. Hot-seat
//! means one local player per team: the keyboard drives whichever player is active.
//!
//! Every match is host-and-play (§12.2): a `tt_server::Authority` stamps inputs into frames,
//! and the world only ever steps on its frames, through a `tt_net::LockstepClient` that owns
//! every local slot (the hot-seat humans and the AI players). The transport is in-memory; a
//! remote player would just be another peer. There is no singleplayer path that steps the
//! world directly. Local input takes effect `delay` ticks later (2 here, about 33 ms).

pub(crate) use crate::files::{data_dir, load_content, load_teams};
use glam::Vec2;
use std::path::PathBuf;
use tt_net::session::{decode_setup, encode_setup};
#[cfg(not(target_arch = "wasm32"))]
pub use tt_net::LobbyCode;
use tt_net::Mux;
#[cfg(not(target_arch = "wasm32"))]
use tt_net::QuicEndpoint;
use tt_net::{
    LockstepClient, LockstepSim, Manifest, PeerId, SessionClient, SessionEvent, Transport,
};
use tt_proto::{
    Command, IVec2, MapParams, MapSize, MapTypeId, PlayerId, TeamId, ThemeId, TickInput,
};
use tt_render::camera::{Camera, CameraController};
use tt_render::rig::Reaction;
use tt_render::scene::{Echo, SceneSnapshot};
use tt_replay::{PlayerInfo, ReplayHeader, ReplayWriter};
#[cfg(not(target_arch = "wasm32"))]
use tt_server::HostHandle;
use tt_server::{AuthorityConfig, Session, SessionConfig};
use tt_sim::turn::TurnPhase;
use tt_sim::{Content, World, CHECKSUM_INTERVAL, TICKS_PER_SECOND};
use tt_ui::input::{CursorMode, InputMapper, MapContext, Settings, UiAction};

/// Blasts at least this strong (`ExplosionSpec::shake`) flash the screen for a frame or two
/// when on screen (#590).
const FLASH_SHAKE: f32 = 0.7;
/// How long an impact flash takes to fade, s.
const FLASH_S: f64 = 0.12;

/// A landing faster than this (px/tick) bumps the camera (#590): a big drop or a throw.
const HARD_LANDING: f32 = 4.5;

/// Emotes go round the chat relay with this prefix (#516).
const EMOTE_PREFIX: &str = "/emote ";
/// Seconds between a player's emotes.
const EMOTE_GAP_S: f64 = 1.2;

/// The game's link to its host: in-memory for host-and-play, QUIC for a joined match.
#[cfg(not(target_arch = "wasm32"))]
type Link = Box<dyn Transport + Send>;
/// The browser's WebRTC transport holds JS handles, which aren't `Send` (#401).
#[cfg(target_arch = "wasm32")]
type Link = Box<dyn Transport>;

/// No lobby codes in the browser: it can't speak QUIC, so it can't host or join (#378).
/// Uninhabited, so `NetMode::Join` can't be built there.
#[cfg(target_arch = "wasm32")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LobbyCode {}

#[cfg(target_arch = "wasm32")]
impl std::fmt::Display for LobbyCode {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {}
    }
}

/// The codes a host shares (#378): the native QUIC one, and the WebTransport one for
/// browsers when that endpoint opened. Displayed as the native code, then a
/// `Browsers: wt:…` line.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub struct HostCodes {
    /// For `terraform-tactics --join`.
    pub native: LobbyCode,
    /// For the browser build.
    pub browser: Option<tt_net::WtLobbyCode>,
}

#[cfg(not(target_arch = "wasm32"))]
impl std::fmt::Display for HostCodes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.native)?;
        if let Some(b) = &self.browser {
            write!(f, "\nBrowsers: {b}")?;
        }
        Ok(())
    }
}

/// No hosting in the browser (#378): uninhabited there.
#[cfg(target_arch = "wasm32")]
pub type HostCodes = LobbyCode;

/// Fixed sim step in seconds.
pub const STEP_S: f64 = 1.0 / TICKS_PER_SECOND as f64;
/// Never simulate more than this many ticks per frame (spiral-of-death guard).
const MAX_STEPS_PER_FRAME: u32 = 8;
/// Extra ticks a frame a client behind the host steps to catch up (#484): with one a frame
/// due anyway, it runs the backlog at up to 5× speed.
const CATCH_UP_PER_FRAME: u32 = 4;

/// Weapon damage to one mole in a tick that earns a hit-stop (#497), HP.
const HIT_STOP_MIN_HP: u16 = 25;
/// Hit-stop for the smallest such hit and the cap, s.
const HIT_STOP_S: (f64, f64) = (0.06, 0.10);

/// How long the world freezes after a tick's `events` (#497): 60 ms for a weapon hit of
/// 25 HP on one mole, rising to 100 ms at 60 HP and over; none for small hits, falls,
/// drowning or poison.
pub fn hit_stop_for(events: &[tt_proto::SimEvent]) -> f64 {
    let worst = events
        .iter()
        .filter_map(|e| match e {
            tt_proto::SimEvent::Damaged {
                amount,
                source: tt_proto::DamageSource::Weapon { .. },
                ..
            } => Some(*amount),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    if worst < HIT_STOP_MIN_HP {
        return 0.0;
    }
    let t = (f64::from(worst - HIT_STOP_MIN_HP) / 35.0).min(1.0);
    HIT_STOP_S.0 + (HIT_STOP_S.1 - HIT_STOP_S.0) * t
}
/// Frames buffered beyond the input delay before a client counts as behind.
const CATCH_UP_SLACK: usize = 2;
/// The browser plans AI turns on the main thread, so each plan gets at most this long
/// (§9.4's `ai.think_ms` still applies when it's shorter).
#[cfg(target_arch = "wasm32")]
const WEB_THINK_MS: u64 = 60;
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

/// How to set up a local match.
#[derive(Clone, Debug)]
pub struct MatchConfig {
    /// Match seed (map and RNG).
    pub seed: u64,
    /// Map size.
    pub size: MapSize,
    /// Hot-seat teams, 2–8.
    pub teams: u8,
    /// Allow click-to-carve (debug).
    pub debug_carve: bool,
    /// Scheme preset id (`content/schemes/`).
    pub scheme: String,
    /// Map generator id (§6.1); `None` = the scheme's map type.
    pub map_type: Option<String>,
    /// Theme id (§6.4); `None` = the scheme's theme.
    pub theme: Option<String>,
    /// How many teams (the last ones) the AI plays (§9.4).
    pub ai_teams: u8,
    /// AI difficulty, 1–5.
    pub ai_level: u8,
    /// Where the match's authority runs.
    pub host: HostMode,
    /// Local only, hosting remote players over QUIC, or joining someone else's match.
    pub net: NetMode,
    /// Match modifiers (#532).
    pub modifiers: Modifiers,
}

/// Which match modifiers (#532) a match plays with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Modifiers {
    /// None.
    #[default]
    Off,
    /// This many (1–3) rolled from the match seed, so a rematch on the same seed rolls
    /// the same and the next seed rolls new ones.
    Roll(u8),
    /// These, by id.
    Pick(Vec<String>),
}

impl Modifiers {
    /// The modifier ids for a match with `seed`.
    pub fn ids(&self, content: &Content, seed: u64) -> Vec<String> {
        match self {
            Modifiers::Off => Vec::new(),
            Modifiers::Roll(n) => content.roll_modifiers(seed, *n as usize),
            Modifiers::Pick(ids) => ids.clone(),
        }
    }

    /// From a command line or settings value: `off`, `1`–`3`, or ids joined by commas.
    pub fn parse(s: &str) -> Modifiers {
        match s.trim() {
            "" | "off" | "0" => Modifiers::Off,
            n if n.len() == 1 && n.as_bytes()[0].is_ascii_digit() => {
                Modifiers::Roll(n.parse::<u8>().unwrap_or(1).min(3))
            }
            ids => Modifiers::Pick(ids.split(',').map(|s| s.trim().to_string()).collect()),
        }
    }
}

/// The net status line (#265): a desync `(tick, dump dir)` wins; else a pause for
/// `(peer, grace ms)` that this client has seen for `elapsed` seconds.
pub fn net_status_text(
    desync: Option<(u64, Option<PathBuf>)>,
    paused: Option<(PeerId, u64)>,
    elapsed: f64,
) -> Option<String> {
    if let Some((tick, dump)) = desync {
        return Some(match dump {
            Some(dir) => format!(
                "Desync at tick {tick} - match halted. Dump saved to {}",
                dir.display()
            ),
            None => format!("Desync at tick {tick} - match halted"),
        });
    }
    let (peer, grace_ms) = paused?;
    let left = (grace_ms as f64 / 1000.0 - elapsed).max(0.0);
    Some(format!(
        "Waiting for peer {}... (dropping in {} s)",
        peer.0,
        left.ceil() as u64
    ))
}

/// RTT at or above which the net readout turns amber, ms (#366).
pub const NET_SLOW_RTT_MS: u64 = 150;
/// Frames waiting to be stepped at or above which the readout turns amber (#366).
pub const NET_BEHIND_TICKS: usize = 10;

/// The online readout (§11.2, #366): ping, input delay and how many of the host's frames
/// wait to be stepped. The flag is `true` (amber) when the link is slow or this client lags.
pub fn net_stats_text(rtt_ms: Option<u64>, delay: u32, behind: usize) -> (String, bool) {
    let ping = rtt_ms.map_or_else(|| "--".to_owned(), |r| r.to_string());
    let slow = rtt_ms.is_some_and(|r| r > NET_SLOW_RTT_MS) || behind > NET_BEHIND_TICKS;
    (
        format!("PING {ping} ms  DELAY {delay}  BEHIND {behind}"),
        slow,
    )
}

/// What audio needs from a match: fire and impact cues by `WeaponId`, and worm → team.
/// How far [`Game::enclosure`] looks for walls, world px.
pub const ENCLOSE_REACH: f32 = 300.0;

fn audio_context_for(content: &Content, world: &World) -> tt_audio::Context {
    tt_audio::Context {
        fire_cues: content
            .weapons
            .iter()
            .map(|(_, w)| w.sounds.fire.clone())
            .collect(),
        impact_cues: content
            .weapons
            .iter()
            .map(|(_, w)| w.sounds.impact.clone())
            .collect(),
        blast_layers: content
            .weapons
            .iter()
            .map(|(_, w)| blast_layer(w).unwrap_or_default().to_string())
            .collect(),
        team_of: world.worms.iter().map(|(id, w)| (id, w.team.0)).collect(),
        surfaces: (0..=u8::MAX).map(surface_of).collect(),
    }
}

/// What a terrain material sounds like when hit (#651).
fn surface_of(m: u8) -> tt_audio::Surface {
    use tt_audio::Surface;
    use tt_terrain::materials as mat;
    match tt_proto::MaterialId(m) {
        m if m == mat::ROCK
            || m == mat::BEDROCK
            || m == mat::CONCRETE
            || m == mat::BRICK
            || m == mat::STRATA
            || m == mat::ORE =>
        {
            Surface::Rock
        }
        m if m == mat::SAND => Surface::Sand,
        m if m == mat::SNOW => Surface::Snow,
        m if m == mat::ICE => Surface::Ice,
        m if m == mat::GIRDER => Surface::Metal,
        m if m == mat::WOOD || m == mat::LEAVES => Surface::Wood,
        m if m == mat::WATER || m == mat::LAVA => Surface::Liquid,
        _ => Surface::Dirt,
    }
}

/// The element a weapon's blasts sound of over their size (#514), from its content: fire
/// and ice by tag, freezing as ice, poison as acid, a non-fire beam as electricity, the
/// thunder grenade's blessing, and the big supers' long nuclear roll.
fn blast_layer(w: &tt_content::weapon::ResolvedWeapon) -> Option<&'static str> {
    // The same reading as the blast's look (#512), so sight and sound agree.
    use tt_render::blasts::Style;
    match Style::of(w) {
        Style::Holy => Some("blast/holy"),
        Style::Nuclear => Some("blast/nuke"),
        Style::Fire => Some("blast/fire"),
        Style::Ice => Some("blast/ice"),
        Style::Acid => Some("blast/acid"),
        Style::Electric => Some("blast/electric"),
        Style::Frag | Style::Puff => None,
    }
}

/// Any lava on the map, sampled on an 8 px grid (presentation only).
fn map_has_lava(t: &tt_terrain::Terrain) -> bool {
    let lava = tt_terrain::materials::LAVA;
    (0..t.height() as i32).step_by(8).any(|y| {
        (0..t.width() as i32)
            .step_by(8)
            .any(|x| t.material_at(x, y) == lava)
    })
}

/// One team's match stats (#264).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TeamStats {
    /// HP dealt to other teams.
    pub damage: u32,
    /// Enemy worms killed.
    pub kills: u32,
    /// Turns played.
    pub turns: u32,
    /// Most damage to other teams in one turn.
    pub best_shot: u32,
}

/// A request from the pause overlay or the end screen to the window loop (#258).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Leave for the main menu (the replay is saved).
    Quit,
    /// Start this match again (same seed).
    Restart,
    /// A new match with the next seed.
    NewMatch,
    /// The host started a rematch (#668): follow it into the next match ([`Game::rematch`]).
    Follow,
}

impl Game {
    /// Watch a saved replay (§15, #362). The replay must come from this build's sim version
    /// and content (the check `xtask verify-replay` makes). A throwaway local match
    /// supplies the rest of the game's state; it never steps.
    pub fn from_replay(path: &std::path::Path, viewport: Vec2) -> anyhow::Result<Game> {
        let bytes = tt_ui::storage::read(path)?;
        let replay = tt_replay::read(&bytes[..])?;
        let base = load_content()?;
        if replay.header.sim_version != tt_proto::SIM_VERSION {
            anyhow::bail!(
                "this replay was recorded by another version of the game (sim {}; this build is {})",
                replay.header.sim_version,
                tt_proto::SIM_VERSION
            );
        }
        if replay.header.content_hash != base.hash {
            anyhow::bail!(
                "this replay was recorded with different game content (weapons, schemes or effects changed)"
            );
        }
        let content = tt_replay::match_content(&replay.header, &base)?;
        let world = tt_replay::try_initial_world(&replay.header, &content)?;
        let map = replay
            .header
            .map_params
            .clone()
            .ok_or_else(|| anyhow::anyhow!("this replay has no map"))?;
        let cfg = MatchConfig {
            modifiers: Default::default(),
            seed: 1,
            size: MapSize::Small,
            teams: 2,
            debug_carve: false,
            scheme: "intermediate".into(),
            map_type: Some("classic_hills".into()),
            theme: Some("grassland".into()),
            ai_teams: 0,
            ai_level: 1,
            host: HostMode::Inline,
            net: NetMode::Local,
        };
        let mut g = Game::new(&cfg, viewport)?;
        let pb = crate::playback::Playback::new(
            replay.inputs,
            &replay.checksums,
            replay.final_tick,
            replay.final_checksum,
            &world,
            crate::playback::read_bookmarks(path),
        );
        let camera = map_camera(&world, viewport);
        g.audio_ctx = audio_context_for(&content, &world);
        let defs = load_teams();
        g.names = team_names(&world, &defs);
        g.hats = team_hats(&world, &defs);
        g.world = world;
        g.content = content;
        g.header = replay.header;
        g.map = map;
        g.camera = camera;
        g.recorder = None;
        g.saved_replay = Some(path.to_path_buf());
        g.ai.clear();
        g.help_auto_shown = true;
        // Watching isn't playing: no controls card or first-turn tips (not saved).
        g.tutorial.finish();
        g.playback = Some(pb);
        let mut snap = SceneSnapshot::capture(&g.world, &g.content);
        g.label(&mut snap);
        g.snapshots = (snap.clone(), snap);
        Ok(g)
    }

    /// Step a replay being watched (#362): as many ticks as `dt` is worth at its speed.
    fn update_playback(&mut self, dt: f64) -> FrameStats {
        let mut stats = FrameStats::default();
        self.frame_events.clear();
        self.foley.clear();
        self.wall += dt;
        self.time += dt;
        self.last_dt = dt as f32;
        let Some(mut pb) = self.playback.take() else {
            return stats;
        };
        let n = pb.due(dt, 8 * MAX_STEPS_PER_FRAME);
        for _ in 0..n {
            let t0 = web_time::Instant::now();
            if !pb.step(&mut self.world, &self.content) {
                break;
            }
            stats.sim_ms += t0.elapsed().as_secs_f64() * 1e3;
            stats.ticks += 1;
            self.after_tick();
        }
        self.playback = Some(pb);
        self.tally();
        self.follow();
        self.camera.update(dt as f32);
        stats
    }

    /// After a tick, live or played back: camera reactions, the frame's events and the
    /// next snapshot.
    fn after_tick(&mut self) {
        for e in self.world.events.drain() {
            let f = tt_render::scene::to_f32;
            match e {
                // A shot hands a panned camera back to the follow (§10.4).
                tt_proto::SimEvent::Fired { .. } => self.camera.release(),
                tt_proto::SimEvent::Explosion { pos, shake, .. } => {
                    let at = Vec2::new(f(pos.x), f(pos.y));
                    self.camera.on_explosion(at, f(shake));
                    // An impact frame for a big blast on screen (#590): a brief flash.
                    let (min, max) = self.camera.camera.visible_rect(0.0);
                    if f(shake) >= FLASH_SHAKE && at.cmpge(min).all() && at.cmple(max).all() {
                        let k = ((f(shake) - FLASH_SHAKE) / (1.0 - FLASH_SHAKE)).clamp(0.0, 1.0);
                        self.flash = (self.time, self.flash.1.max(0.12 + 0.18 * k));
                    }
                }
                tt_proto::SimEvent::Quake { strength } => {
                    self.camera.add_trauma((f(strength) * 0.12).min(0.5))
                }
                tt_proto::SimEvent::PlanePass { from, vel, .. } => {
                    let now = self.time;
                    self.planes
                        .retain(|p| now - p.2 < f64::from(tt_render::scene::PLANE_S));
                    self.planes.push((
                        [f(from.x), f(from.y)],
                        [f(vel.x) * 60.0, f(vel.y) * 60.0],
                        self.time,
                    ));
                }
                // The ground crumbling in sudden death (#711) shakes the whole view.
                tt_proto::SimEvent::Crumbled { ref points, .. } => {
                    if let Some(p) = points.get(points.len() / 2) {
                        self.camera
                            .on_explosion(Vec2::new(p.x as f32, p.y as f32), 0.45);
                    }
                }
                // Falling terrain lands with weight (#520): a kick by its mass and speed.
                tt_proto::SimEvent::DebrisLanded {
                    pos,
                    pixels,
                    speed,
                    shattered,
                } => {
                    let weight = (pixels as f32).sqrt() / 60.0 * (f(speed) / 8.0).min(1.0);
                    let shake = (weight + if shattered { 0.15 } else { 0.0 }).clamp(0.05, 0.6);
                    self.camera
                        .on_explosion(Vec2::new(f(pos.x), f(pos.y)), shake);
                }
                // Sand and snow pour (#521): the hiss follows the stream while it runs.
                tt_proto::SimEvent::GrainsPoured {
                    ref points, moved, ..
                } if !points.is_empty() => {
                    let n = points.len() as f32;
                    let (sx, sy) = points
                        .iter()
                        .fold((0.0, 0.0), |(x, y), p| (x + p.x as f32, y + p.y as f32));
                    let level = (moved as f32 / 300.0).clamp(0.05, 1.0);
                    // Louder as more pours; a new pour starts from quiet.
                    let old = self
                        .pour
                        .filter(|p| p.1 > self.time)
                        .map_or(0.0, |p| p.2 * 0.9);
                    self.pour = Some(([sx / n, sy / n], self.time + 0.25, old.max(level)));
                }
                _ => {}
            }
            self.frame_events.push(e);
        }
        let mut next = SceneSnapshot::capture(&self.world, &self.content);
        self.label(&mut next);
        self.snapshots.0 = std::mem::replace(&mut self.snapshots.1, next);
        self.feet();
    }

    /// Moles' feet (#586): a footstep every [`STEP_PX`] walked on the ground under them,
    /// a push-off on a jump and a thump on landing, louder the harder it hits. Queued in
    /// [`Game::foley`] for the window to play where they happen.
    fn feet(&mut self) {
        use tt_sim::worm::MovementMode as M;
        let f = tt_render::scene::to_f32;
        let r = f(self.world.rules.movement.radius);
        let t = &self.world.terrain;
        let mut seen = Vec::with_capacity(self.world.worms.len());
        let mut thumps: f32 = 0.0;
        for (id, w) in self.world.worms.iter() {
            if !w.is_present() {
                continue;
            }
            let pos = [f(w.pos.x), f(w.pos.y)];
            let grounded = w.motion.mode == M::Walk;
            let (was_grounded, last_x, mut walked, fall) = self
                .feet
                .iter()
                .find(|(i, ..)| *i == id)
                .map_or((grounded, pos[0], 0.0, 0.0), |&(_, g, x, d, v)| {
                    (g, x, d, v)
                });
            let under = |x: f32| {
                let m = t.material_at(x as i32, (pos[1] + r + 1.5) as i32);
                use tt_terrain::materials as mat;
                match m {
                    m if m == mat::ROCK || m == mat::BEDROCK || m == mat::CONCRETE => {
                        "foley/step/hard"
                    }
                    m if m == mat::SNOW => "foley/step/snow",
                    m if m == mat::GIRDER => "foley/step/metal",
                    m if m == mat::ICE => "foley/step/ice",
                    _ => "foley/step/soft",
                }
            };
            if grounded && was_grounded {
                walked += (pos[0] - last_x).abs();
                if walked >= STEP_PX {
                    walked -= STEP_PX;
                    self.foley.push((under(pos[0]), pos, -4.0));
                }
            } else if grounded && !was_grounded {
                // Landing: louder with the speed it came down at (px/tick).
                if fall > 0.8 {
                    let db = (-10.0 + 4.0 * fall).min(2.0);
                    self.foley.push(("foley/land", pos, db));
                }
                // A hard landing on screen bumps the view (#590).
                if fall > HARD_LANDING {
                    let (min, max) = self.camera.camera.visible_rect(0.0);
                    let p = Vec2::from(pos);
                    if p.cmpge(min).all() && p.cmple(max).all() {
                        thumps = thumps.max((fall - HARD_LANDING) / 6.0);
                    }
                }
                walked = 0.0;
            } else if !grounded && was_grounded && f(w.vel.y) < -1.0 {
                self.foley.push(("foley/jump", pos, -6.0));
            }
            let v = if grounded { 0.0 } else { f(w.vel.y).max(0.0) };
            seen.push((id, grounded, pos[0], walked, v));
        }
        self.feet = seen;
        if thumps > 0.0 {
            self.camera.thump(thumps.min(1.0));
        }
    }

    /// Jump a watched replay to `tick` (#362). The terrain is replaced wholesale, so the
    /// renderer re-uploads it ([`Game::terrain_reset`]).
    fn seek_playback(&mut self, tick: u64) {
        let Some(mut pb) = self.playback.take() else {
            return;
        };
        pb.seek(&mut self.world, &self.content, tick);
        self.scar_rebuild = pb.scars_until(self.world.tick);
        self.playback = Some(pb);
        let mut snap = SceneSnapshot::capture(&self.world, &self.content);
        self.label(&mut snap);
        self.snapshots = (snap.clone(), snap);
        self.terrain_reset = true;
    }

    /// A key while watching a replay (#362). Returns whether it was taken.
    pub fn playback_key(&mut self, key: &str) -> bool {
        let Some(pb) = self.playback.as_mut() else {
            return false;
        };
        let tick = self.world.tick;
        let (paused, end) = (pb.paused, pb.final_tick);
        match key {
            "Space" => pb.paused = !pb.paused,
            "ArrowUp" | "BracketRight" => pb.change_speed(1),
            "ArrowDown" | "BracketLeft" => pb.change_speed(-1),
            "ArrowRight" if paused => {
                if let Some(mut pb) = self.playback.take() {
                    if pb.step(&mut self.world, &self.content) {
                        self.after_tick();
                    }
                    self.playback = Some(pb);
                }
            }
            "ArrowLeft" if paused => self.seek_playback(tick.saturating_sub(1)),
            "PageUp" => self.seek_playback(tick.saturating_sub(crate::playback::SNAPSHOT_TICKS)),
            "PageDown" => self.seek_playback(tick + crate::playback::SNAPSHOT_TICKS),
            "Home" => self.seek_playback(0),
            "End" => self.seek_playback(end),
            "KeyB" => {
                if let Some(b) = pb.next_bookmark(tick) {
                    self.seek_playback(b);
                }
            }
            "Escape" => self.request = Some(Request::Quit),
            // Camera keys (Z, V, zoom) still reach the input mapper.
            "KeyZ" | "KeyV" | "Equal" | "Minus" | "NumpadAdd" | "NumpadSubtract" => return false,
            _ => {}
        }
        true
    }

    /// The replay readout (#362): time and length, tick, speed or state, and a warning
    /// line if playback stopped matching the recording.
    pub fn playback_status(&self) -> Option<(String, Option<String>)> {
        let pb = self.playback.as_ref()?;
        let clock = |t: u64| {
            let s = t / 60;
            format!("{}:{:02}", s / 60, s % 60)
        };
        let state = if pb.at_end(&self.world) {
            "END".to_string()
        } else if pb.paused {
            "PAUSED".to_string()
        } else {
            format!("x{}", pb.rate())
        };
        let line = format!(
            "REPLAY  {} / {}   tick {}   {state}",
            clock(self.world.tick),
            clock(pb.final_tick),
            self.world.tick
        );
        let warn = pb
            .mismatch
            .map(|t| format!("Checksum mismatch at tick {t}: playback differs from the recording"));
        Some((line, warn))
    }

    /// The controls card laid out for the current window and HUD scale (#389).
    pub fn help_layout(&self) -> tt_ui::controls::CardLayout {
        let vp = self.camera.camera.viewport;
        let unit = vp.y / 1080.0 * self.input.settings.hud_scale.clamp(1.0, 2.0);
        let rows = tt_ui::controls::controls_card(&self.input.settings.bindings);
        tt_ui::controls::card_layout(&rows, vp, unit, self.help_page)
    }

    /// A key press while the pause overlay is up or the match is over (#258). Returns
    /// whether the key was taken (the worm doesn't see it).
    pub fn overlay_key(&mut self, key: &str) -> bool {
        // The controls card (#266): any key closes it (and is used up doing so). The first
        // dismissal of the automatic card is remembered.
        if self.help {
            // A card too big for the window comes in pages (#389).
            let pages = self.help_layout().pages;
            if pages > 1 && matches!(key, "PageDown" | "PageUp") {
                self.help_page = if key == "PageDown" {
                    (self.help_page + 1) % pages
                } else {
                    (self.help_page + pages - 1) % pages
                };
                return true;
            }
            self.help = false;
            self.help_page = 0;
            if !self.input.settings.seen_controls {
                self.input.settings.seen_controls = true;
                save_settings(&self.input.settings);
            }
            return true;
        }
        if self.paused {
            // Quit, restart and surrender take the same key twice (§11.4, #345).
            let again = |k: &str, c: Option<(&'static str, f64)>, now: f64| {
                c.is_some_and(|(p, t)| p == k && now - t < CONFIRM_S)
            };
            let (now, c) = (self.wall, self.confirm);
            self.confirm = None;
            match key {
                "Escape" => self.paused = false,
                "KeyQ" if again("KeyQ", c, now) => self.request = Some(Request::Quit),
                // A joined match restarts when its host says (#668).
                "KeyR" if !self.hosts() => self.refuse("Only the host can restart the match"),
                "KeyR" if again("KeyR", c, now) => self.request = Some(Request::Restart),
                "KeyS" if self.local_active_team().is_none() => {
                    self.refuse("You can surrender on your own turn");
                }
                "KeyS" if again("KeyS", c, now) => {
                    self.input.push_command(Command::Surrender);
                    self.paused = false;
                }
                "KeyQ" => self.confirm = Some(("KeyQ", now)),
                "KeyR" => self.confirm = Some(("KeyR", now)),
                "KeyS" => self.confirm = Some(("KeyS", now)),
                "KeyO" => self.tips_off(),
                _ => {}
            }
            return true;
        }
        if self.is_over() {
            match key {
                // The host decides what's next; its rematch brings this player along (#668).
                "Enter" | "NumpadEnter" | "KeyR" if !self.hosts() => {
                    self.say_status(WAIT_FOR_HOST);
                }
                "Enter" | "NumpadEnter" if self.can_restart() => {
                    self.request = Some(Request::NewMatch);
                }
                "KeyR" => self.request = Some(Request::Restart),
                "Escape" => self.request = Some(Request::Quit),
                _ => {}
            }
            return true;
        }
        false
    }

    /// A toast that isn't a refusal (no shake, no deny sound).
    fn say_status(&mut self, text: &str) {
        self.toast = Some((text.into(), self.time));
        self.refused = false;
    }

    /// The pause overlay's pending confirmation, while one waits for its second key.
    pub fn confirm_prompt(&self) -> Option<&'static str> {
        let (k, t) = self.confirm?;
        (self.wall - t < CONFIRM_S).then_some(match k {
            "KeyQ" if self.local_only => "Press Q again to quit to the menu",
            "KeyQ" => "Press Q again to leave the match",
            "KeyR" => "Press R again to restart",
            _ => "Press S again to surrender",
        })
    }

    /// Whether S on the pause overlay can surrender now (a local human's turn).
    pub fn can_surrender(&self) -> bool {
        self.local_active_team().is_some()
    }

    /// Open the pause overlay; held keys are released so nothing keeps moving.
    pub fn pause(&mut self) {
        self.paused = true;
        self.confirm = None;
        self.input.clear();
        if self.sound_state.2 {
            self.sound_state.2 = false;
            self.ui_sounds.push("charge:stop");
        }
    }
}

/// Who plays (§12.2, #231).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum NetMode {
    /// Every team on this machine (hot-seat and AI).
    #[default]
    Local,
    /// Host-and-play, with the last `remote` teams played by peers joining over QUIC on
    /// `bind`. The lobby code to share is printed; the match starts once they have joined.
    Host {
        /// UDP address to listen on, or the relay's address when `via_relay`.
        bind: std::net::SocketAddr,
        /// Teams played remotely (one per peer).
        remote: u8,
        /// Take players through the relay at `bind` (for a host behind NAT, #50).
        via_relay: bool,
    },
    /// Join the match hosted at this lobby code; the host decides the match.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Join(LobbyCode),
    /// Join over WebTransport with a host's browser code (`wt:…`, #378): the browser's way
    /// into a native host (#399), which native players can use too.
    JoinWeb(tt_net::WtLobbyCode),
    /// Join a browser's match with its WebRTC invite (`tt1-…`, #401): browser only.
    #[cfg(target_arch = "wasm32")]
    JoinRtc(tt_net::RtcCode),
}

impl NetMode {
    /// `--join CODE`: a `wt:` code joins over WebTransport, anything else over QUIC. A
    /// browser's invite (`tt1-…`) can only be answered from a browser (#401).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn join(code: &str) -> Result<NetMode, String> {
        if code.trim().starts_with(tt_net::rtccode::PREFIX) || code.contains("join=") {
            Err("that's a browser invite: open it in a browser".into())
        } else if code.trim().starts_with("wt:") {
            code.parse()
                .map(NetMode::JoinWeb)
                .map_err(|e| format!("{e}"))
        } else {
            code.parse().map(NetMode::Join).map_err(|e| format!("{e}"))
        }
    }

    /// `--join CODE` in the browser: a native host's browser code (`wt:…`, #399), or
    /// another browser's invite (#401). Native lobby codes need QUIC, which browsers can't
    /// speak.
    #[cfg(target_arch = "wasm32")]
    pub fn join(code: &str) -> Result<NetMode, String> {
        let code = code.trim();
        // A `wt:` code, alone or as a `?join=` link (where its `#` comes as `%23`).
        let wt = code
            .split("join=")
            .last()
            .map(|c| c.split('&').next().unwrap_or(c).replace("%23", "#"))
            .filter(|c| c.starts_with("wt:"));
        if let Some(wt) = wt {
            return wt.parse().map(NetMode::JoinWeb).map_err(|e| format!("{e}"));
        }
        if !code.starts_with(tt_net::rtccode::PREFIX) && !code.contains("join=") {
            return Err(
                "that's a native lobby code: ask the host for the browser code \
                        (wt:…) it prints too"
                    .into(),
            );
        }
        code.parse()
            .map(NetMode::JoinRtc)
            .map_err(|e: tt_net::rtccode::BadCode| e.to_string())
    }
}

/// Where the authority runs (§12.2). Either way it is the same `tt_server::Authority`; only
/// who calls its `poll` differs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HostMode {
    /// On a tokio runtime in a background thread, on wall time (the windowed game). The
    /// browser has no threads, so there it runs inline.
    #[default]
    Background,
    /// Pumped from [`Game::update`] on the game's own clock: frame-exact and thread-free
    /// (tests, the headless renderer).
    Inline,
}

/// The running authority.
enum Host {
    /// Held for its `Drop`, which stops the host thread with the game.
    #[allow(dead_code)]
    #[cfg(not(target_arch = "wasm32"))]
    Background(HostHandle<Session<Link>>),
    Inline(Box<Session<Link>>),
    /// Someone else hosts (a joined match): nothing to run here.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Remote,
}

/// The world plus the live replay recorder, as the lockstep driver's sim: every frame the
/// authority hands out is recorded as it is stepped.
struct RecordingSim<'a> {
    world: &'a mut World,
    content: &'a Content,
    recorder: &'a mut Option<ReplayWriter<Vec<u8>>>,
    /// The AI worker's input log (#377).
    log: &'a mut Option<Vec<TickInput>>,
}

impl LockstepSim for RecordingSim<'_> {
    fn tick(&self) -> u64 {
        self.world.tick
    }
    fn step(&mut self, input: &TickInput) {
        if let Some(r) = self.recorder.as_mut() {
            if r.input(input).is_err() {
                *self.recorder = None; // in-memory; cannot really fail
            }
        }
        if let Some(log) = self.log.as_mut() {
            log.push(input.clone());
        }
        self.world.step(input, self.content);
    }
    fn checksum(&self) -> u128 {
        self.world.checksum()
    }
}

/// A plan the browser's AI worker owes (#377): where the planned player goes, and the
/// player as sent, to plan on the page instead if the worker fails.
#[cfg(target_arch = "wasm32")]
type OwedPlan = (std::sync::mpsc::Sender<tt_ai::AiPlayer>, Vec<u8>);

/// The establishing shot's length, seconds (#260).
/// World px shown top to bottom at the play zoom (#260, #411, #510). At 400 a standing mole
/// (about 24 world px) fills about 6% of the screen's height, as in the genre's classics; at
/// 720 it filled 3% and read smaller than its nameplate.
pub const PLAY_ZOOM_HEIGHT: f32 = 400.0;
/// While the turn's mole aims an angle-aimed weapon, the camera leads along the aim by this
/// fraction of the view's width, so the tighter play zoom (#510) still shows where it points.
const AIM_LEAD: f32 = 0.22;
/// How far a mole walks between footsteps, world px (#586): a step per half stride.
const STEP_PX: f32 = tt_render::rig::STRIDE / 2.0;

/// What the player gets back from each input (#586): the sound it makes, if any (a bank
/// cue, `equip/*` for the held weapon's equip sound, or none for silent view changes), and
/// what moves or lights up. A match without a wildcard, so an action can't ship without
/// deciding its feedback; `every_action_answers_with_a_cue` checks the sounds exist.
// The table is the contract a test holds the bank to; nothing reads it at run time.
#[cfg_attr(not(test), allow(dead_code))]
pub fn feedback_of(a: tt_ui::input::Action) -> (Option<&'static str>, &'static str) {
    use tt_ui::input::Action::*;
    match a {
        WalkLeft | WalkRight => (
            Some("foley/step/soft"),
            "the mole walks; the camera follows",
        ),
        AimUp | AimDown => (Some("ui/aim"), "the aim line and the AIM chip move"),
        Fine => (None, "the AIM chip shows a decimal"),
        Jump | BackJump => (Some("foley/jump"), "the mole crouches and leaps"),
        WeaponGrid | Craft => (Some("ui/open"), "the pane slides in"),
        Category(_) | QuickSlot(_) | PrevWeapon | NextWeapon | LastWeapon => (
            Some("equip/*"),
            "the weapon panel flashes and the mole holds it",
        ),
        CycleVariant | Fuse(_) => (Some("ui/setting"), "the setting's chip flashes"),
        WeaponWheel => (Some("ui/open"), "the wheel opens round the pointer"),
        Fire => (Some("fire/charge"), "the power ring fills; the shot leaves"),
        Cursor => (None, "the crosshair moves"),
        ConfirmTarget => (Some("fire/generic"), "the strike is called in"),
        ToggleVehicle => (Some("loop/tank"), "the mole climbs in; the engine starts"),
        VehicleUp | VehicleDown | VehicleLeft | VehicleRight => {
            (Some("loop/tank"), "the vehicle moves; its engine revs")
        }
        CenterCamera | ZoomIn | ZoomOut | MapView => (None, "the camera moves"),
        CycleOwnWorms => (Some("ui/select"), "the next mole is marked and followed"),
        ToggleTrajectory => (None, "the arc shows or hides"),
        Pause => (None, "the pause card"),
        Console | Chat => (None, "the chat line opens"),
        Bookmark => (None, "a toast says it's marked"),
        Help => (None, "the controls card"),
        Emote => (None, "the mole emotes"),
    }
}

/// The sound of picking up a weapon held like `hold` (#586).
pub fn equip_cue(hold: tt_render::rig::Hold) -> &'static str {
    use tt_render::rig::Hold;
    match hold {
        Hold::Gun => "equip/gun",
        Hold::Shoulder => "equip/shoulder",
        Hold::Throw => "equip/throw",
        Hold::Swing => "equip/swing",
        Hold::Plant => "equip/plant",
        Hold::Radio => "equip/radio",
        Hold::Carry => "equip/carry",
        Hold::Point => "equip/point",
        Hold::Brace => "equip/brace",
    }
}

/// The soft zone round the turn's mole, as a fraction of the half-view (#585): its steps
/// inside it leave the camera still.
const MOLE_DEAD_ZONE: Vec2 = Vec2::new(0.22, 0.28);
const ESTABLISH_S: f64 = 1.0;

/// A camera showing the whole of `world`'s map, kept within it.
fn map_camera(world: &World, viewport: Vec2) -> CameraController {
    let size = Vec2::new(world.terrain.width() as f32, world.terrain.height() as f32);
    let zoom = map_zoom(viewport, size);
    let mut camera = CameraController::new(Camera::new(size * 0.5, zoom, viewport));
    camera.bounds = Some((Vec2::new(-64.0, -400.0), size + Vec2::splat(64.0)));
    camera.zoom_limits = (zoom * 0.9, max_zoom(viewport));
    camera.target_zoom = zoom;
    camera
}

/// The closest the camera zooms in (#585): moles 2.5 times their play size, whatever the
/// window's size.
fn max_zoom(viewport: Vec2) -> f32 {
    viewport.y / PLAY_ZOOM_HEIGHT * 2.5
}

/// How far ahead along a shot's path the camera keeps in view while it flies (#585), s.
const SHOT_LOOK_S: f32 = 0.9;

/// The zoom that fits a `map` (world px) in `viewport` (screen px), with a small margin.
fn map_zoom(viewport: Vec2, map: Vec2) -> f32 {
    (viewport.x / map.x).min(viewport.y / map.y) * 0.98
}

/// How long the camera holds on a shot's outcome before returning to the shooter (#254).
const FOCUS_HOLD_S: f64 = 1.5;

/// How long a destructive pause key waits for its second press, seconds (#345).
const CONFIRM_S: f64 = 3.0;

/// The running game.
/// Which device has the aim (#522).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Pointer {
    /// The keys (or nothing yet).
    #[default]
    Keys,
    /// The mouse pointer.
    Mouse,
    /// A pad's right stick.
    Stick,
}

/// Aiming by pointing (#522).
#[derive(Clone, Copy, Debug, Default)]
struct PointAim {
    /// Screen px of the mouse pointer, once it has moved.
    mouse: Option<Vec2>,
    /// The right stick's direction when pushed past [`STICK_AIM`].
    stick: Option<Vec2>,
    /// Who has the aim.
    by: Pointer,
    /// When a turn toward the pointer was last sent (sim tick).
    turned_at: Option<u64>,
}

/// How far the right stick must be pushed to aim (#522).
const STICK_AIM: f32 = 0.45;

pub struct Game {
    /// The match definition (also the replay header).
    pub header: ReplayHeader,
    recorder: Option<ReplayWriter<Vec<u8>>>,
    /// Where the replay was saved, once it has been.
    pub saved_replay: Option<PathBuf>,
    /// Directory replays are saved to (default `~/.terraform-tactics/replays`).
    pub replay_dir: PathBuf,
    /// Directory desync dumps go to (default `~/.terraform-tactics/desync`, §3.4).
    pub desync_dir: PathBuf,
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
    /// Strike planes overhead (#662): where each was, its velocity (px/s) and when, so its
    /// engines are heard where it's drawn after the sim is done with it.
    planes: Vec<([f32; 2], [f32; 2], f64)>,
    /// The last impact flash (#590): when, and how bright at its start (alpha).
    flash: (f64, f32),
    /// HUD animation state and this frame's HUD (§11.2).
    pub hud: (tt_ui::hud::HudState, tt_render::hud::HudBatch),
    /// The match's modifiers on screen (#532): reels as it opens, then a badge.
    pub reel: tt_ui::modifiers::ModifierReel,
    /// The Tab weapon grid (§11.2).
    pub grid: tt_ui::weapon_grid::WeaponGrid,
    last_dt: f32,
    accumulator: f64,
    pending: Vec<Command>,
    time: f64,
    /// Seconds of hit-stop left (#497): a heavy hit freezes the world for a beat.
    hit_stop: f64,
    /// AI-controlled players (§9.4). `None` while that AI is planning on a worker thread.
    ai: Vec<(tt_proto::PlayerId, Option<tt_ai::AiPlayer>)>,
    /// The AI planning on a worker thread: its index in `ai`, and where it comes back.
    thinking: Option<(usize, std::sync::mpsc::Receiver<tt_ai::AiPlayer>)>,
    /// Inputs stepped since the AI worker last synced (#377); `None` without a worker.
    pub(crate) worker_log: Option<Vec<TickInput>>,
    /// The browser's AI worker, and the plan it owes: where to send the player, and the
    /// player as sent (to plan here instead if the worker fails).
    #[cfg(target_arch = "wasm32")]
    ai_worker: Option<(crate::ai_worker::AiWorker, Option<OwedPlan>)>,
    /// The local lockstep client, owning every player slot.
    client: LockstepClient<Link>,
    /// Chat lines received, oldest first: `(who, text, game time)` (§11.2).
    pub chat: std::collections::VecDeque<(String, String, f64)>,
    /// Emotes received (#516), for the scene: a team's palette index and which.
    pub emotes: Vec<(u8, Reaction)>,
    /// The next emote G plays, and when the last went out.
    emote_n: usize,
    emoted_at: f64,
    /// The chat line being typed; `Some` while the chat box is open.
    pub typing: Option<String>,
    /// Each local team's last-picked weapon, restored when its turn starts (#251).
    last_weapon: Vec<(tt_proto::TeamId, tt_proto::WeaponId)>,
    /// Each local team's weapon before its current one, for the swap-back key (#501).
    prev_weapon: Vec<(tt_proto::TeamId, tt_proto::WeaponId)>,
    /// Why the last input did nothing, and when it was said (#253).
    pub toast: Option<(String, f64)>,
    /// The toast is a refusal (#575): it shows over the mole.
    pub refused: bool,
    /// The performance overlay (F12, #578), while it shows.
    pub perf: Option<Box<crate::perf::PerfGraph>>,
    /// The end-of-match confetti (#423), fired once when the result is in.
    pub confetti: crate::confetti::Confetti,
    pub celebrated: bool,
    /// How much black covers the frame, 0 to 1: the window loop's fades (#424).
    pub veil: f32,
    /// The graphics style (§10.5): the HUD's team colours follow it. `main` keeps it in step
    /// with the renderer's.
    pub graphics: tt_render::style::GraphicsStyle,
    /// Interface sounds to play this frame (`ui/deny`).
    pub ui_sounds: Vec<&'static str>,
    /// The weapon pane was open last frame (its slide sounds, #588).
    grid_was_open: bool,
    /// Footsteps, landings and jumps to play this frame, where they happen (#586):
    /// `(cue, world position, extra dB)`.
    pub foley: Vec<(&'static str, [f32; 2], f32)>,
    /// Each mole's feet last tick: grounded, x, distance walked since its last step, and
    /// its falling speed (px/tick).
    feet: Vec<(tt_proto::WormId, bool, f32, f32, f32)>,
    /// The grid's highlighted cell last frame: moving it ticks (#586).
    grid_cursor_seen: (usize, usize),
    /// Fire was held last tick (for press edges).
    prev_fire: bool,
    /// A tool or call-in was fired: if no `Fired` arrives by this tick, it couldn't engage.
    tool_watch: Option<(u64, tt_proto::WeaponId)>,
    /// The trajectory hint (C) is on (#257); the scheme must allow it.
    pub trajectory_on: bool,
    /// Replay bookmarks (F5): ticks, saved beside the replay (#257).
    pub bookmarks: Vec<u64>,
    /// The pause overlay is up (Esc, #258). A local match stops stepping meanwhile.
    pub paused: bool,
    /// Watching a saved replay instead of playing (§15, #362): the world steps from its
    /// input log, and nothing goes to the network.
    pub playback: Option<crate::playback::Playback>,
    /// The world was replaced (a replay seek): the renderer must re-upload the terrain.
    pub terrain_reset: bool,
    /// After a seek, the events whose scars the fresh terrain needs back (#513).
    pub scar_rebuild: Vec<tt_proto::SimEvent>,
    /// A destructive pause key pressed once (Q, R or S) and when (wall time): it needs the
    /// same key again within [`CONFIRM_S`] (§11.4, #345).
    confirm: Option<(&'static str, f64)>,
    /// Wall time, seconds: runs while paused too (for confirmations).
    wall: f64,
    /// Interface strings in the player's language (weapon descriptions, #359).
    strings: tt_ui::i18n::Strings,
    /// Every team plays on this machine: pausing stops the match.
    pub local_only: bool,
    /// Game time the match ended, for the end screen's Enter delay (#258).
    pub over_at: Option<f64>,
    /// What the player asked the window loop to do (pause overlay, end screen).
    pub request: Option<Request>,
    /// What audio needs from this match, built once (#166: it was rebuilt every frame).
    audio_ctx: tt_audio::Context,
    /// `(the map has lava, next check at)` (#166).
    lava: (bool, f64),
    /// The controls card is up (H, or automatically on the first local turn, #266).
    pub help: bool,
    /// The controls card's page, when the window is too small for it on one (#389).
    pub help_page: usize,
    /// First-turn tips (#68).
    pub tutorial: tt_ui::tutorial::Tutorial,
    /// The card was shown automatically this match.
    help_auto_shown: bool,
    /// Per-team match stats for the end screen (#264), indexed by team.
    pub stats: Vec<TeamStats>,
    /// Damage the current turn's team has dealt this turn (for the best single shot).
    turn_damage: (Option<TeamId>, u32),
    /// The turn whose weapon was restored (#251), once per turn.
    restored_for: Option<u32>,
    /// The draft board's highlighted card (#716).
    draft_cursor: usize,
    /// Ctrl+Tab's position in the enemy list (#262).
    target_cycle: usize,
    /// The establishing shot is over and play zoom was set (#260).
    established: bool,
    /// Interface-sound state (#261): the last whole second shown, the last weapon held,
    /// and whether the charging whine is on.
    sound_state: (Option<i32>, Option<tt_proto::WeaponId>, bool),
    /// The 5° notch the local player's aim was in last frame: crossing one ticks (#586).
    aim_notch: Option<i32>,
    /// The whole-map view (V) is on: the zoom to go back to.
    map_view: Option<f32>,
    /// Aiming by pointing (#522): the mouse pointer (screen px) and a pad's right stick
    /// (x right, y up; `None` at rest), which of them has the aim, and the tick a turn
    /// toward it was last sent.
    point: PointAim,
    /// Rumble to play this frame (#522): strength `0..=1` and milliseconds. The app drains it
    /// into the pads.
    pub rumble: Vec<(f32, u32)>,
    /// The weapon wheel (#522).
    pub wheel: tt_ui::weapon_wheel::WeaponWheel,
    /// Each local team's weapons, most recently picked first (#522, for the wheel).
    recent: Vec<(tt_proto::TeamId, Vec<tt_proto::WeaponId>)>,
    /// Display names from team content (#259): `(team names, worm id → name)`.
    names: (Vec<String>, Vec<(tt_proto::WormId, String)>),
    /// Sand or snow pouring (#521): where, until when, and how much (0–1), for its hiss.
    pour: Option<([f32; 2], f64, f32)>,
    /// Each team's hat region (#518), by team index, from its team content.
    hats: Vec<Option<&'static str>>,
    host: Host,
    started: web_time::Instant,
    /// The session clock when the match started (the handshake's wall time), so the
    /// netcode's clock never runs backwards.
    clock_base: u64,
    /// An inline host on wall time (the browser, which can't run a background host).
    wall_clock: bool,
    desync_reported: bool,
    /// Where this peer's desync dump went (shown in the net status, #265).
    pub desync_dump: Option<PathBuf>,
    /// The peer the match is paused for, and when this client first saw it (#265).
    pause_seen: Option<(PeerId, f64)>,
    /// The turn the camera last saw (a change releases a manual camera).
    camera_turn: (u32, Option<TeamId>),
    /// What a shot did (#254): `(blast point, hurt worms, hold until)`, followed after the
    /// projectiles are gone.
    focus: Option<(Vec2, Vec<tt_proto::WormId>, f64)>,
    /// The zoom to return to after zooming out to fit several projectiles.
    fit_zoom_from: Option<f32>,
}

impl Game {
    /// A new hot-seat match on a generated map.
    pub fn new(cfg: &MatchConfig, viewport: Vec2) -> anyhow::Result<Game> {
        Game::new_with(cfg, viewport, |code| {
            println!("hosting: join with  terraform-tactics --join {code}");
        })
    }

    /// [`Game::new`], telling `on_code` the lobby code to share when hosting remote players
    /// (before waiting for them to join). Blocks until the match starts; the browser polls
    /// [`Game::prepare`] instead, since it can't wait (#401).
    pub fn new_with(
        cfg: &MatchConfig,
        viewport: Vec2,
        on_code: impl FnOnce(HostCodes),
    ) -> anyhow::Result<Game> {
        Game::prepare(cfg, viewport, on_code)?.finish()
    }

    /// Whether this machine runs the match's host (a local match, or hosting remote
    /// players), so it decides restarts and rematches; a joined match follows its host's.
    pub fn hosts(&self) -> bool {
        !matches!(self.host, Host::Remote)
    }

    /// The host started a rematch on this joined match's connection (#668): the window
    /// loop follows it with [`Game::rematch`].
    pub fn host_rematched(&self) -> bool {
        !self.hosts() && self.client.rematch()
    }

    /// The next match on the same connections (§12.5 rematch, #668), set up like
    /// [`Game::prepare`]: [`Pending::poll`] (or [`Pending::finish`]) runs its handshake.
    ///
    /// - **Hosting** (local or with remote players): this match's session hands its
    ///   transport to a new one for `cfg` (the same match with the seed the player chose),
    ///   which tells every peer to come back ([`tt_net::wire::HostMsg::Rematch`]). The lobby
    ///   code and every connection carry over. Refused when a remote player dropped out.
    /// - **Joined:** once the host's rematch has arrived ([`Game::host_rematched`]), this
    ///   client says hello again on its connection and builds the host's new match.
    ///
    /// Save the replay first; this ends the match.
    pub fn rematch(self: Box<Self>, cfg: &MatchConfig) -> anyhow::Result<Pending> {
        let viewport = self.camera.camera.viewport;
        let base = load_content()?;
        let manifest = Manifest::of(&base);
        let Game { host, client, .. } = *self;
        let session = match host {
            Host::Remote => {
                if !client.rematch() {
                    anyhow::bail!("only the host can start a rematch");
                }
                let joining = client.into_session("remote", manifest);
                return Ok(Pending::new(
                    cfg,
                    viewport,
                    base,
                    None,
                    Some(joining),
                    JOIN_WAIT,
                    None,
                ));
            }
            #[cfg(not(target_arch = "wasm32"))]
            Host::Background(h) => h
                .stop()
                .ok_or_else(|| anyhow::anyhow!("the host thread stopped"))?,
            Host::Inline(s) => *s,
        };
        if !session.can_rematch() {
            anyhow::bail!("a player left during the match: host a new one for a rematch");
        }
        let (header, peers, remote) = host_setup(cfg, &base)?;
        let teams = header.players.len() as u8;
        let session = session
            .rematch(host_session_config(&header, peers, manifest.clone()))
            .ok_or_else(|| anyhow::anyhow!("the host's connection is gone"))?;
        // The local client goes back to the session the same way a remote one does.
        let joining = client.into_session("local", manifest);
        let wait = if remote > 0 {
            JOIN_WAIT
        } else {
            std::time::Duration::ZERO
        };
        Ok(Pending::new(
            cfg,
            viewport,
            base,
            Some(session),
            Some(joining),
            wait,
            Some(teams),
        ))
    }

    /// Everything that doesn't wait on other players: the content, the map, the host and
    /// the local client. [`Pending::poll`] runs the session handshake (§12.5) from there.
    pub fn prepare(
        cfg: &MatchConfig,
        viewport: Vec2,
        on_code: impl FnOnce(HostCodes),
    ) -> anyhow::Result<Pending> {
        // The match content: the scheme's rules and weapon overrides, resolved once (§7.4).
        let base = load_content()?;
        #[cfg(target_arch = "wasm32")]
        if let NetMode::Join(code) = &cfg.net {
            match *code {}
        }
        let pending = |session, client, wait, teams, base| {
            Pending::new(cfg, viewport, base, session, client, wait, teams)
        };
        // The host decides the match: connect, take its setup, and play our slots.
        #[cfg(not(target_arch = "wasm32"))]
        let joined: Option<(Link, String)> = match &cfg.net {
            NetMode::Join(code) => Some((
                Box::new(QuicEndpoint::connect(
                    code,
                    std::time::Duration::from_secs(10),
                )?),
                code.to_string(),
            )),
            NetMode::JoinWeb(code) => Some((
                Box::new(tt_net::WtEndpoint::connect(
                    code,
                    std::time::Duration::from_secs(10),
                )?),
                code.to_string(),
            )),
            _ => None,
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((link, code)) = joined {
            let joining = SessionClient::new(link, PeerId(0), "remote", Manifest::of(&base));
            println!("joined {code}; waiting for the host to start");
            return Ok(pending(None, Some(joining), JOIN_WAIT, None, base));
        }
        // A browser joins another browser over WebRTC (#401): the link opens as the
        // player's reply code is made, and the host's frames arrive over it.
        #[cfg(target_arch = "wasm32")]
        if let NetMode::JoinRtc(invite) = &cfg.net {
            let rtc = std::rc::Rc::new(std::cell::RefCell::new(
                tt_net::RtcEndpoint::join(invite).map_err(|e| anyhow::anyhow!("{e}"))?,
            ));
            let link: Link = Box::new(SharedRtc(rtc.clone()));
            let joining = SessionClient::new(link, PeerId(0), "remote", Manifest::of(&base));
            let mut p = pending(None, Some(joining), JOIN_WAIT, None, base);
            p.browser = Some(BrowserNet::Join {
                rtc,
                status: "Making your reply code".into(),
            });
            return Ok(p);
        }
        // A browser joins a native host over WebTransport (#399). The host assigns this
        // client's id over the connection, so the session client waits for it.
        #[cfg(target_arch = "wasm32")]
        if let NetMode::JoinWeb(code) = &cfg.net {
            let wt = tt_net::WtWebClient::connect(code).map_err(|e| anyhow::anyhow!("{e}"))?;
            let mut p = pending(None, None, JOIN_WAIT, None, base);
            p.browser = Some(BrowserNet::JoinHost {
                wt: Some(wt),
                status: format!("Connecting to {}", code.addr),
            });
            return Ok(p);
        }
        let (header, peers, remote) = host_setup(cfg, &base)?;
        let teams = header.players.len() as u8;
        let mut eps = tt_net::memory_network(2).into_iter();
        let (Some(host_ep), Some(client_ep)) = (eps.next(), eps.next()) else {
            anyhow::bail!("in-memory transport");
        };
        #[cfg(target_arch = "wasm32")]
        let mut browser = None;
        let host_link: Link = match &cfg.net {
            // The browser hosts other browsers over WebRTC (#401): one invite per remote
            // player, answered by the reply code they send back.
            #[cfg(target_arch = "wasm32")]
            NetMode::Host { .. } if remote > 0 => {
                let _ = on_code;
                let rtc = std::rc::Rc::new(std::cell::RefCell::new(tt_net::RtcEndpoint::host()));
                browser = Some(BrowserNet::Host {
                    rtc: rtc.clone(),
                    peers: (0..remote).map(|i| PeerId(2 + i as u16)).collect(),
                    next: 0,
                    error: None,
                    status: String::new(),
                });
                Box::new(Mux {
                    a: host_ep,
                    b: SharedRtc(rtc),
                })
            }
            #[cfg(not(target_arch = "wasm32"))]
            NetMode::Host {
                bind, via_relay, ..
            } if remote > 0 => {
                // QUIC and WebTransport draw from one id sequence, so remote slots fill in
                // arrival order whichever way players come (#378).
                let ids = tt_net::PeerIds::starting_at(2);
                let quic = if *via_relay {
                    QuicEndpoint::host_via_relay(*bind, 2)?
                } else {
                    QuicEndpoint::host_shared(*bind, ids.clone())?
                };
                // Browsers join over WebTransport on the next port (they can't use the UDP
                // relay). Hosting goes on without it if it can't open.
                let web = if *via_relay {
                    None
                } else {
                    let port = if bind.port() == 0 {
                        0
                    } else {
                        bind.port().wrapping_add(1)
                    };
                    match tt_net::WtEndpoint::host_shared(
                        std::net::SocketAddr::new(bind.ip(), port),
                        ids,
                    ) {
                        Ok(w) => Some(w),
                        Err(e) => {
                            eprintln!("hosting: no browser endpoint ({e})");
                            None
                        }
                    }
                };
                if let Some(native) = quic.lobby_code() {
                    on_code(HostCodes {
                        native,
                        browser: web.as_ref().and_then(|w| w.lobby_code()),
                    });
                }
                match web {
                    Some(web) => Box::new(Mux {
                        a: Mux {
                            a: host_ep,
                            b: quic,
                        },
                        b: web,
                    }),
                    None => Box::new(Mux {
                        a: host_ep,
                        b: quic,
                    }),
                }
            }
            _ => Box::new(host_ep),
        };
        let manifest = Manifest::of(&base);
        let session = Session::new(
            host_link,
            host_session_config(&header, peers, manifest.clone()),
        );
        let joining = Some(SessionClient::new(
            Box::new(client_ep) as Link,
            PeerId(0),
            "local",
            manifest,
        ));
        let wait = if remote > 0 {
            println!("waiting for {remote} remote player(s)");
            JOIN_WAIT
        } else {
            std::time::Duration::ZERO
        };
        #[allow(unused_mut)]
        let mut p = pending(Some(session), joining, wait, Some(teams), base);
        #[cfg(target_arch = "wasm32")]
        {
            p.browser = browser;
        }
        Ok(p)
    }

    /// Everything after the session: camera, recorder, AI players for this client's slots.
    fn assemble(
        cfg: &MatchConfig,
        viewport: Vec2,
        (header, content, world): (ReplayHeader, Content, World),
        client: LockstepClient<Link>,
        host: Host,
        clock_ms: u64,
    ) -> anyhow::Result<Game> {
        let seed = header.seed;
        let map = header
            .map_params
            .clone()
            .ok_or_else(|| anyhow::anyhow!("the match has no map"))?;
        // AI plays the last `ai_teams` of this client's slots, leaving a human when every
        // team is local.
        let owned: Vec<PlayerId> = client.slots().to_vec();
        let all_local = owned.len() == header.players.len();
        let ai_count = (cfg.ai_teams as usize).min(owned.len().saturating_sub(all_local as usize));
        let ai = owned
            .iter()
            .rev()
            .take(ai_count)
            .map(|&p| {
                let profile = tt_ai::Profile::for_difficulty(cfg.ai_level);
                (
                    p,
                    Some(
                        tt_ai::AiPlayer::new(profile, seed ^ (0xA1 + p.0 as u64))
                            .with_pacing(tt_ai::Pacing::WATCHABLE),
                    ),
                )
            })
            .collect();
        let mut recorder = ReplayWriter::new(Vec::new(), &header)?;
        recorder.checksum(0, world.checksum())?;
        // Open on the whole map (the establishing shot, #260), then ease to play zoom.
        let camera = map_camera(&world, viewport);
        let audio_ctx = audio_context_for(&content, &world);
        let reel = modifier_reel(&content);
        let settings = load_settings();
        let strings = tt_ui::i18n::Strings::new(&settings.language);
        #[allow(unused_mut)]
        let mut g = Game {
            header,
            recorder: Some(recorder),
            saved_replay: None,
            replay_dir: data_dir().join("replays"),
            desync_dir: data_dir().join("desync"),
            world,
            content,
            camera,
            map,
            graphics: settings.graphics.style(),
            input: InputMapper::new(settings),
            snapshots: Default::default(),
            frame_events: Vec::new(),
            planes: Vec::new(),
            flash: (f64::NEG_INFINITY, 0.0),
            hud: Default::default(),
            reel,
            grid: Default::default(),
            last_dt: 0.0,
            accumulator: 0.0,
            pending: Vec::new(),
            time: 0.0,
            hit_stop: 0.0,
            ai,
            thinking: None,
            worker_log: None,
            #[cfg(target_arch = "wasm32")]
            ai_worker: None,
            client,
            chat: std::collections::VecDeque::new(),
            emotes: Vec::new(),
            emote_n: 0,
            emoted_at: f64::NEG_INFINITY,
            typing: None,
            last_weapon: Vec::new(),
            prev_weapon: Vec::new(),
            toast: None,
            refused: false,
            perf: None,
            confetti: Default::default(),
            celebrated: false,
            veil: 0.0,
            ui_sounds: Vec::new(),
            grid_was_open: false,
            foley: Vec::new(),
            feet: Vec::new(),
            grid_cursor_seen: (0, 0),
            prev_fire: false,
            tool_watch: None,
            trajectory_on: false,
            bookmarks: Vec::new(),
            paused: false,
            point: PointAim::default(),
            rumble: Vec::new(),
            wheel: Default::default(),
            recent: Vec::new(),
            confirm: None,
            wall: 0.0,
            strings,
            local_only: cfg.net == NetMode::Local,
            over_at: None,
            request: None,
            names: (Vec::new(), Vec::new()),
            pour: None,
            hats: Vec::new(),
            established: false,
            target_cycle: 0,
            restored_for: None,
            draft_cursor: 0,
            stats: Vec::new(),
            help: false,
            help_page: 0,
            help_auto_shown: false,
            tutorial: tt_ui::tutorial::Tutorial::default(),
            audio_ctx,
            playback: None,
            terrain_reset: false,
            scar_rebuild: Vec::new(),
            lava: (false, 0.0),
            turn_damage: (None, 0),
            sound_state: (None, None, false),
            aim_notch: None,
            map_view: None,
            host,
            started: web_time::Instant::now(),
            clock_base: clock_ms,
            wall_clock: cfg.host == HostMode::Background,
            desync_reported: false,
            desync_dump: None,
            pause_seen: None,
            camera_turn: (0, None),
            focus: None,
            fit_zoom_from: None,
        };
        #[cfg(target_arch = "wasm32")]
        g.start_ai_worker();
        Ok(g)
    }

    /// The clock the netcode runs on: wall time for a background host, the game's own
    /// accumulated time for an inline one (so tests are frame-exact).
    fn now_ms(&self) -> u64 {
        match self.host {
            #[cfg(not(target_arch = "wasm32"))]
            Host::Background(_) => self.clock_base + self.started.elapsed().as_millis() as u64,
            Host::Remote => self.clock_base + self.started.elapsed().as_millis() as u64,
            Host::Inline(_) if self.wall_clock => {
                self.clock_base + self.started.elapsed().as_millis() as u64
            }
            Host::Inline(_) => self.clock_base + (self.time * 1000.0) as u64,
        }
    }

    /// Run the inline authority (a background one runs by itself), then receive frames.
    fn pump(&mut self) {
        let now = self.now_ms();
        if let Host::Inline(s) = &mut self.host {
            s.poll(now);
        }
        if let Err(e) = self.client.poll(now) {
            eprintln!("net: {e}");
        }
        // The host started the next match (#668): follow it (the window loop does).
        if self.host_rematched() && self.request.is_none() {
            self.request = Some(Request::Follow);
        }
        // A dropped peer's players handed to us (§12.5): our AI plays them from now on.
        for p in self.client.take_adopted() {
            eprintln!("net: taking over player {} (its peer dropped)", p.0 + 1);
            let profile = tt_ai::Profile::for_difficulty(3);
            let ai = tt_ai::AiPlayer::new(profile, self.header.seed ^ (0xA1 + p.0 as u64))
                .with_pacing(tt_ai::Pacing::WATCHABLE);
            self.ai.push((p, Some(ai)));
        }
    }

    /// Send a chat line to every player (the host relays it back here too).
    pub fn say(&mut self, text: &str) {
        if !text.trim().is_empty() {
            let _ = self.client.send_chat(text);
        }
    }

    /// Play the next emote (#516) on this machine's human team: the one playing now if it's
    /// one of ours, else the first. It goes round the chat relay as `/emote <name> <team>`,
    /// so the sim and replays never see it; every peer plays it on arrival.
    pub fn emote(&mut self) {
        if self.time - self.emoted_at < EMOTE_GAP_S || self.playback.is_some() {
            return;
        }
        let ours = |t: tt_proto::TeamId| self.local_human_team(t);
        let team = self.world.turn.team.filter(|&t| ours(t)).or_else(|| {
            (0..self.world.teams.len() as u8)
                .map(tt_proto::TeamId)
                .find(|&t| ours(t))
        });
        let Some(team) = team else {
            return;
        };
        let what = Reaction::EMOTES[self.emote_n % Reaction::EMOTES.len()];
        self.emote_n += 1;
        self.emoted_at = self.time;
        self.say(&format!("{EMOTE_PREFIX}{} {}", what.name(), team.0));
    }

    /// Move received chat lines into [`Game::chat`] (the newest 50 are kept); emotes (#516)
    /// go to [`Game::emotes`] instead, if the team named is one the sender plays.
    fn drain_chat(&mut self) {
        for (_, players, text) in self.client.take_chat() {
            if let Some(rest) = text.strip_prefix(EMOTE_PREFIX) {
                let mut it = rest.split_whitespace();
                let what = it.next().and_then(Reaction::emote);
                let team = it.next().and_then(|t| t.parse::<u8>().ok());
                if let (Some(what), Some(team)) = (what, team) {
                    let theirs = self
                        .world
                        .teams
                        .get(team as usize)
                        .filter(|t| players.contains(&t.player));
                    if let Some(t) = theirs {
                        self.emotes.push((t.palette_index, what));
                    }
                }
                continue;
            }
            let who = match players.first() {
                Some(p) => self
                    .header
                    .players
                    .get(p.0 as usize)
                    .map_or_else(|| format!("Team {}", p.0 + 1), |i| i.name.clone()),
                None => "Spectator".to_owned(),
            };
            self.chat.push_back((who, text, self.time));
            while self.chat.len() > 50 {
                self.chat.pop_front();
            }
        }
    }

    /// Hand this tick's local input to the client: the keyboard drives the active player if
    /// a human plays it, and each AI player answers for itself.
    fn feed_local_input(&mut self) {
        let players = self.header.players.len();
        // While a shot flies, the turn's player still steers it (walking bombs, #490).
        let flying = (self.world.turn.phase == TurnPhase::Flight)
            .then_some(self.world.turn.team)
            .flatten()
            .and_then(|t| self.world.teams.get(t.0 as usize))
            .map(|t| t.player);
        let active = self.world.active.map(|a| a.player).or(flying);
        self.point_aim_tick();
        let mut mine = self.input.next_tick().input;
        self.explain_refusals(&mine);
        if mine.command.is_none() && !self.pending.is_empty() {
            mine.command = Some(self.pending.remove(0));
        }
        let is_ai = |p: PlayerId, ai: &[(PlayerId, Option<tt_ai::AiPlayer>)]| {
            ai.iter().any(|(q, _)| *q == p)
        };
        for t in 0..players {
            let p = PlayerId(t as u8);
            if !is_ai(p, &self.ai) {
                let held = if active == Some(p) {
                    mine.buttons
                } else {
                    Default::default()
                };
                self.client.set_held(p, held);
            }
        }
        // Commands go to the active player (or player 0 before any turn), unless an AI
        // plays it.
        let target = active.unwrap_or(PlayerId(0));
        if let Some(c) = mine.command {
            if !is_ai(target, &self.ai) {
                self.client.queue_command(target, c);
            }
        }
        // AI players answer for themselves.
        self.poll_thinking();
        for k in 0..self.ai.len() {
            let p = self.ai[k].0;
            if p.0 as usize >= players {
                continue;
            }
            // Still thinking, or about to: no input this tick.
            self.client.set_held(p, Default::default());
            let Some(ai) = self.ai[k].1.as_mut() else {
                continue;
            };
            if ai.needs_plan(&self.world, p) && self.thinking.is_some() {
                // Another AI is planning on the worker: wait for it rather than planning
                // here on the game thread, which would hitch the frame (#189).
                continue;
            }
            if ai.needs_plan(&self.world, p) {
                // Plan on a worker thread so the frame never hitches (§9.4: the AI must
                // not stall the game). The turn timer keeps running meanwhile, and the
                // wall-clock deadline (the scheme's `ai.think_ms`) caps the search.
                let think_ms = self
                    .content
                    .scheme
                    .as_ref()
                    .map_or(400, |s| s.def.ai.think_ms.max(1) as u64);
                if let Some(ai) = self.ai[k].1.take() {
                    let (tx, rx) = std::sync::mpsc::channel();
                    // The browser plans in a Web Worker when it has one (#377).
                    #[cfg(target_arch = "wasm32")]
                    let ai = match self.plan_in_worker(ai, p, players, think_ms, tx.clone()) {
                        Ok(()) => {
                            self.thinking = Some((k, rx));
                            continue;
                        }
                        Err(ai) => *ai,
                    };
                    let (world, content) = (self.world.clone(), self.content.clone());
                    // Without a worker, the browser plans here, on a short deadline so the
                    // frame only hitches briefly.
                    #[cfg(target_arch = "wasm32")]
                    let think_ms = think_ms.min(WEB_THINK_MS);
                    let plan = move || {
                        let start = web_time::Instant::now();
                        let deadline = std::time::Duration::from_millis(think_ms);
                        let mut ai = ai.with_deadline(move || start.elapsed() > deadline);
                        ai.prepare(&world, &content, p, players);
                        let _ = tx.send(ai);
                    };
                    #[cfg(not(target_arch = "wasm32"))]
                    std::thread::spawn(plan);
                    #[cfg(target_arch = "wasm32")]
                    plan();
                    self.thinking = Some((k, rx));
                }
                continue;
            }
            let input = ai.input(&self.world, &self.content, p, players);
            self.client.set_held(p, input.buttons);
            if let Some(c) = input.command {
                self.client.queue_command(p, c);
            }
        }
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
        self.camera.shake_strength = self.input.settings.shake.clamp(0.0, 1.0);
        if self.playback.is_some() {
            return self.update_playback(dt);
        }
        self.drain_chat();
        self.wall += dt;
        // Paused locally: nothing steps and no input goes out, so no ticks close (#258).
        if self.paused && self.local_only {
            self.frame_events.clear();
            self.foley.clear();
            self.camera.update(dt as f32);
            return FrameStats::default();
        }
        // Hit-stop (#497): after a heavy hit the world holds still for a beat, the way a
        // fighting game sells an impact. Like a pause, nothing steps and no input goes out,
        // so the authority just waits; only the camera's shake moves. Local matches only:
        // online, it would stall the other players' turns.
        if self.hit_stop > 0.0 {
            self.hit_stop -= dt;
            self.frame_events.clear();
            self.foley.clear();
            self.last_dt = 0.0;
            self.camera.update(dt as f32);
            return FrameStats::default();
        }
        self.time += dt;
        self.last_dt = dt as f32;
        self.accumulator = (self.accumulator + dt).min(STEP_S * MAX_STEPS_PER_FRAME as f64);
        let mut stats = FrameStats::default();
        self.frame_events.clear();
        self.foley.clear();
        if self.snapshots.1.tick == 0 && self.snapshots.1.worms.is_empty() {
            if self.names.0.is_empty() {
                let defs = load_teams();
                self.names = team_names(&self.world, &defs);
                self.hats = team_hats(&self.world, &defs);
            }
            let mut s = SceneSnapshot::capture(&self.world, &self.content);
            self.label(&mut s);
            self.snapshots = (s.clone(), s);
        }
        self.pump();
        // Real time sets the pace; on top of it, a client that has fallen behind the host
        // (a hitch, a slow start, a stall like a dragged window) steps its backlog faster,
        // a few extra ticks a frame, until only the input delay's worth is buffered. Left
        // behind, its input would reach the authority after those ticks had closed, and
        // land late for the rest of the match (#484).
        let mut extra = 0;
        loop {
            let due = self.accumulator >= STEP_S;
            let behind = self.client.buffered() > self.client.delay() as usize + CATCH_UP_SLACK;
            if !(due || (behind && extra < CATCH_UP_PER_FRAME)) || !self.client.ready() {
                break;
            }
            if self.client.desync().is_some() {
                break;
            }
            if due {
                self.accumulator -= STEP_S;
            } else {
                extra += 1;
            }
            self.feed_local_input();
            let t0 = web_time::Instant::now();
            let mut sim = RecordingSim {
                world: &mut self.world,
                content: &self.content,
                recorder: &mut self.recorder,
                log: &mut self.worker_log,
            };
            if let Err(e) = self.client.step(&mut sim) {
                eprintln!("net: {e}");
                break;
            }
            if self.world.tick.is_multiple_of(CHECKSUM_INTERVAL) {
                if let Some(r) = self.recorder.as_mut() {
                    let _ = r.checksum(self.world.tick, self.world.checksum());
                }
            }
            stats.sim_ms += t0.elapsed().as_secs_f64() * 1e3;
            stats.ticks += 1;
            self.after_tick();
            // The input just sent lets the authority close the next tick.
            self.pump();
            self.queue_rumble();
            if self.local_only && self.playback.is_none() {
                self.hit_stop = hit_stop_for(&self.frame_events);
                if self.hit_stop > 0.0 {
                    self.accumulator = 0.0; // the frozen beat isn't made up afterwards
                    break;
                }
            }
        }
        if self.client.desync().is_some() && !self.desync_reported {
            self.desync_reported = true;
            if let Some(d) = self.client.desync().cloned() {
                eprintln!("net: desync at tick {}; the match is halted", d.tick);
                match self.dump_desync(&d) {
                    Ok(Some(dir)) => {
                        eprintln!("net: desync dump in {}", dir.display());
                        self.desync_dump = Some(dir);
                    }
                    Ok(None) => {}
                    Err(e) => eprintln!("net: desync dump: {e}"),
                }
            }
        }
        if self.is_over() {
            // PostMatch (§12.5); sent once.
            if let Err(e) = self
                .client
                .report_over(self.world.tick, self.world.checksum())
            {
                eprintln!("net: {e}");
            }
        }
        if self.is_over() && self.saved_replay.is_none() {
            if let Err(e) = self.save_replay() {
                eprintln!("replay: {e}");
            }
        }
        if self.is_over() && self.over_at.is_none() {
            self.over_at = Some(self.time);
        }
        self.tally();
        // The first local human turn shows the controls card until a key is pressed (#266).
        if !self.input.settings.seen_controls
            && !self.help_auto_shown
            && self.world.turn.phase == TurnPhase::Aim
            && self.local_active_team().is_some()
        {
            self.help_auto_shown = true;
            self.help = true;
        }
        self.restore_weapon();
        self.watch_tool();
        self.ui_audio();
        self.advance_tutorial();
        self.follow();
        self.camera.update(dt as f32);
        self.grid.animate(dt as f32);
        stats
    }

    /// Say why an input did nothing, with a buzz (#253). Shown for 2 s.
    pub fn refuse(&mut self, why: impl Into<String>) {
        self.toast = Some((why.into(), self.time));
        self.refused = true;
        self.ui_sounds.push("ui/deny");
    }

    /// Where a refusal shows (#575): over the turn's mole, in screen px, while it's on
    /// screen and the toast is a refusal; else `None` (the bottom of the screen).
    pub fn refusal_at(&self) -> Option<Vec2> {
        if !self.refused || self.toast().is_none() {
            return None;
        }
        let w = self.world.worms.get(self.world.turn.worm?)?;
        let f = tt_render::scene::to_f32;
        let cam = self.camera.render_camera();
        let at = cam.world_to_screen(Vec2::new(f(w.pos.x), f(w.pos.y)));
        let vp = cam.viewport;
        (at.x > 0.0 && at.x < vp.x && at.y > 120.0 && at.y < vp.y).then_some(at)
    }

    /// How long the toast has shown, s.
    pub fn toast_age(&self) -> f32 {
        self.toast
            .as_ref()
            .map_or(0.0, |(_, t)| (self.time - *t) as f32)
    }

    /// The toast's text while it shows.
    pub fn toast(&self) -> Option<&str> {
        self.toast
            .as_ref()
            .filter(|(_, t)| self.time - *t < 2.0)
            .map(|(s, _)| s.as_str())
    }

    /// The active team, when a human plays it at this client.
    fn local_active_team(&self) -> Option<tt_proto::TeamId> {
        // The turn's team: `World::active` is cleared while a shot settles.
        let team = self.world.turn.team?;
        self.local_human_team(team).then_some(team)
    }

    /// Why selecting `weapon` would be ignored by the sim, if it would. Read-only `World`
    /// queries only, so this is presentation (§11.4).
    fn selection_refusal(
        &self,
        team: tt_proto::TeamId,
        weapon: tt_proto::WeaponId,
    ) -> Option<String> {
        if self.world.turn.shots > 0 {
            return Some(String::from("Can't change weapon after firing"));
        }
        if let Some(why) = self.call_in_refusal(weapon) {
            return Some(why);
        }
        let st = self.world.weapon_status(&self.content, team, weapon)?;
        let name = self
            .content
            .weapons
            .get(weapon)
            .map_or_else(String::new, |w| w.name.clone());
        tt_ui::weapon_grid::refusal(&tt_ui::weapon_grid::GridEntry {
            weapon,
            name,
            category: tt_content::weapon::Category::Utility,
            ammo: st.ammo,
            locked_rounds: st.locked_rounds,
            description: String::new(),
            icon: String::new(),
            slot: None,
            how: String::new(),
            leader_only: self.leader_only(team, weapon),
        })
    }

    /// Whether `weapon` is a leader's special (#715) the turn's mole may not use.
    fn leader_only(&self, team: tt_proto::TeamId, weapon: tt_proto::WeaponId) -> bool {
        let special = self
            .content
            .weapons
            .get(weapon)
            .is_some_and(|w| w.tags.contains(&tt_content::weapon::Tag::Leader));
        special
            && !self
                .world
                .active
                .is_some_and(|a| self.world.may_use_special(team, a.worm, weapon))
    }

    /// Why a vehicle call-in can never work in this match: vehicles are off, or its kind
    /// isn't in the scheme's `allowedKinds` (#339). None for other weapons.
    fn call_in_refusal(&self, weapon: tt_proto::WeaponId) -> Option<String> {
        let tt_content::weapon::LaunchKind::VehicleEntry(e) =
            &self.content.weapons.get(weapon)?.launch
        else {
            return None;
        };
        if self.world.rules.crates.vehicle_calls.contains(&weapon) {
            return None;
        }
        if !self.world.rules.vehicles.enabled {
            return Some(String::from("Vehicles are off in this scheme"));
        }
        let kind = self
            .content
            .vehicle_id(&e.vehicle)
            .and_then(|k| self.content.vehicles.get(k as usize))
            .map_or_else(|| e.vehicle.clone(), |k| k.name.clone());
        Some(format!("{kind} isn't allowed in this scheme"))
    }

    /// Why a call-in pressed now didn't engage, from read-only `World` queries (#339).
    fn call_in_failure(&self, weapon: tt_proto::WeaponId) -> String {
        if let Some(why) = self.call_in_refusal(weapon) {
            return why;
        }
        let worm = self.world.active.and_then(|a| self.world.worms.get(a.worm));
        if worm.is_some_and(|w| w.motion.mode != tt_sim::worm::MovementMode::Walk) {
            return String::from("Only while standing on the ground");
        }
        let sub = self
            .content
            .weapons
            .get(weapon)
            .and_then(|d| match &d.launch {
                tt_content::weapon::LaunchKind::VehicleEntry(e) => self
                    .content
                    .vehicle_id(&e.vehicle)
                    .and_then(|k| self.content.vehicles.get(k as usize)),
                _ => None,
            });
        if let (Some(k), Some(w)) = (sub, worm) {
            if matches!(k.movement, tt_content::vehicle::Movement::Submarine { .. })
                && tt_sim::vehicles::sea_launch_point(&self.world.terrain, w.pos.x, k.radius_px)
                    .is_none()
            {
                return String::from("No open sea deep enough to launch into");
            }
        }
        String::from("No room to call that in here")
    }

    /// Check the local player's input for this tick against what the sim will accept.
    fn explain_refusals(&mut self, input: &tt_proto::PlayerInput) {
        let fire = input.buttons.contains(tt_proto::Buttons::FIRE);
        let pressed = fire && !self.prev_fire;
        self.prev_fire = fire;
        let Some(team) = self.local_active_team() else {
            return;
        };
        if let Some(Command::SelectWeapon { weapon }) = &input.command {
            if Some(*weapon) != self.world.turn.weapon {
                if let Some(why) = self.selection_refusal(team, *weapon) {
                    self.refuse(why);
                }
            }
        }
        // A tool or call-in that can't engage costs nothing and says nothing in the sim;
        // watch for its `Fired`.
        if pressed && self.world.turn.phase == TurnPhase::Aim && self.tool_watch.is_none() {
            if let Some(w) = self.world.turn.weapon {
                let tool = self.content.weapons.get(w).is_some_and(|d| {
                    matches!(
                        d.launch,
                        tt_content::weapon::LaunchKind::Movement(_)
                            | tt_content::weapon::LaunchKind::VehicleEntry(_)
                    ) || tt_sim::firing::instant(d)
                });
                if tool {
                    let deadline = self.world.tick + u64::from(self.client.delay()) + 2;
                    self.tool_watch = Some((deadline, w));
                }
            }
        }
    }

    /// Resolve a pending tool watch: a `Fired` clears it; silence past the deadline means the
    /// tool couldn't engage.
    fn watch_tool(&mut self) {
        let Some((deadline, w)) = self.tool_watch else {
            return;
        };
        if self
            .frame_events
            .iter()
            .any(|e| matches!(e, tt_proto::SimEvent::Fired { .. }))
        {
            self.tool_watch = None;
            return;
        }
        if self.world.tick <= deadline {
            return;
        }
        self.tool_watch = None;
        use tt_content::weapon::{LaunchKind, MovementSpec};
        let why = match self.content.weapons.get(w).map(|d| &d.launch) {
            Some(LaunchKind::Movement(MovementSpec::Rope { .. })) => "Nothing to attach to",
            Some(LaunchKind::Movement(MovementSpec::Parachute { .. })) => "Only while falling",
            Some(LaunchKind::Movement(MovementSpec::LowGravity { .. })) => {
                "Low gravity is already on"
            }
            Some(LaunchKind::Movement(MovementSpec::Bungee { .. })) => "Bungee is already armed",
            Some(LaunchKind::Movement(_)) => "Can't use that here",
            Some(LaunchKind::VehicleEntry(_)) => {
                let why = self.call_in_failure(w);
                self.refuse(why);
                return;
            }
            Some(LaunchKind::Utility) => self.instant_failure(w),
            _ => return,
        };
        self.refuse(why);
    }

    /// Why an instant utility (crate spy, team shield, #363) did nothing.
    fn instant_failure(&self, w: tt_proto::WeaponId) -> &'static str {
        use tt_content::weapon::EffectSpec;
        let Some(d) = self.content.weapons.get(w) else {
            return "Can't use that here";
        };
        let used = self
            .world
            .turn
            .instant_uses
            .iter()
            .filter(|&&u| u == w)
            .count();
        if used >= d.uses_per_turn as usize {
            return "Already used this turn";
        }
        if d.effects.iter().any(|e| matches!(e, EffectSpec::CrateSpy)) && self.world.turn.crate_spy
        {
            return "Crate spy is already on";
        }
        if d.effects.iter().any(|e| matches!(e, EffectSpec::Shield(_))) {
            return "Your team is already shielded";
        }
        if d.effects.iter().any(|e| matches!(e, EffectSpec::Revive(_))) {
            return "Nobody to bring back yet";
        }
        if d.effects.iter().any(|e| matches!(e, EffectSpec::Rally(_))) {
            return "Already fired up this turn";
        }
        for e in &d.effects {
            if let EffectSpec::Buff(b) = e {
                return match b.kind {
                    tt_content::weapon::BuffKind::LaserSight => "The laser sight is already on",
                    tt_content::weapon::BuffKind::QuickWalk => "Already quick on your feet",
                };
            }
        }
        "Can't use that here"
    }

    /// The scheme lets players show the trajectory hint (`misc.trajectoryHint`).
    pub fn trajectory_allowed(&self) -> bool {
        self.content
            .scheme
            .as_ref()
            .is_some_and(|s| s.def.misc.trajectory_hint)
    }

    /// The trajectory hint's points (world px): about 1 s of the current shot's arc,
    /// without wind, while a local human aims a projectile weapon (#257).
    pub fn trajectory(&self) -> Vec<Vec2> {
        if !self.trajectory_on || !self.trajectory_allowed() || self.local_active_team().is_none() {
            return Vec::new();
        }
        if !matches!(self.world.turn.phase, TurnPhase::Aim | TurnPhase::Charge) {
            return Vec::new();
        }
        let (Some(a), Some(weapon)) = (self.world.active, self.world.turn.weapon) else {
            return Vec::new();
        };
        let Some(worm) = self.world.worms.get(a.worm) else {
            return Vec::new();
        };
        let f = tt_render::scene::to_f32;
        let echo = self.echo();
        let aim = echo.aim_deg.unwrap_or(f(worm.aim));
        let facing = echo
            .facing
            .map_or(worm.motion.facing.sign(), |s| if s < 0.0 { -1 } else { 1 });
        // Aiming: full power; charging: the power so far.
        let hold = match (self.world.turn.phase, self.content.weapons.get(weapon)) {
            (TurnPhase::Charge, _) => self.world.turn.charge_held,
            (_, Some(w)) => w.charge.as_ref().map_or(0, |c| c.charge_ticks),
            _ => 0,
        };
        let shot = tt_ai::Shot {
            weapon,
            facing,
            aim_cdeg: (aim * 100.0).round() as i16,
            hold,
            target: None,
            fuse: (self.world.turn.fuse_seconds > 0).then_some(self.world.turn.fuse_seconds),
            bounce: None,
        };
        tt_ai::search::arc(&self.world, &self.content, a.worm, &shot, 60)
            .into_iter()
            .map(|p| Vec2::new(f(p.x), f(p.y)))
            .collect()
    }

    /// What the tutorial sees this frame (#68).
    fn tutorial_observed(&self) -> tt_ui::tutorial::Observed {
        use tt_proto::Buttons as B;
        let held = self.input.held_buttons();
        let aiming = self.world.turn.phase == TurnPhase::Aim;
        tt_ui::tutorial::Observed {
            my_turn: self.local_active_team().is_some() && !self.help && !self.paused,
            walked: aiming && held.intersects(B::LEFT | B::RIGHT),
            aimed: aiming && held.intersects(B::UP | B::DOWN),
            grid_open: self.grid.open,
            fired: self
                .frame_events
                .iter()
                .any(|e| matches!(e, tt_proto::SimEvent::Fired { .. })),
            retreating: matches!(self.world.turn.phase, TurnPhase::Retreat { .. }),
        }
    }

    /// Advance the tips; finishing them is remembered in settings.ron.
    fn advance_tutorial(&mut self) {
        if self.tutorial.done() {
            return;
        }
        if self.input.settings.tutorial_done {
            self.tutorial.finish();
            return;
        }
        let o = self.tutorial_observed();
        if self.tutorial.update(&o, self.time as f32) {
            self.tips_off();
        }
    }

    /// Turn the tips off for good (finished, or O on the pause overlay).
    pub fn tips_off(&mut self) {
        self.tutorial.finish();
        if !self.input.settings.tutorial_done {
            self.input.settings.tutorial_done = true;
            save_settings(&self.input.settings);
        }
    }

    /// The tip to show now, if any. None while the weapon grid is open: it would sit on
    /// top of it (#411).
    pub fn tutorial_text(&self) -> Option<String> {
        if self.grid.open {
            return None;
        }
        self.tutorial
            .text(&self.input.settings.bindings, &self.tutorial_observed())
    }

    /// Interface sounds from this frame's state (#261): the turn chime, a tick for each of
    /// the last 5 seconds, a click on weapon select, the charging whine and the win sting.
    fn ui_audio(&mut self) {
        // The health tally ticks as it counts down (#567), once a frame at most.
        if self.hud.0.take_tally_ticks() > 0 {
            self.ui_sounds.push("ui/tally");
        }
        // The round nearing sudden death, and sudden death itself (#647).
        if let Some(cue) = self.hud.0.take_round_cue() {
            self.ui_sounds.push(cue);
        }
        // The modifier reels tick as they spin and clunk as they land (#532).
        let (tick, land) = self.reel.take_cues();
        if land {
            self.ui_sounds.push("ui/setting");
        } else if tick {
            self.ui_sounds.push("ui/aim");
        }
        // The weapon pane slides open and shut with a swish and a latch (#588).
        if self.grid.open != self.grid_was_open {
            self.grid_was_open = self.grid.open;
            self.ui_sounds.push(if self.grid.open {
                "ui/open"
            } else {
                "ui/close"
            });
        } else if self.grid.open && self.grid.cursor != self.grid_cursor_seen {
            // The highlight moving from cell to cell ticks softly (#586).
            self.ui_sounds.push("ui/hover");
        }
        self.grid_cursor_seen = self.grid.cursor;
        for e in &self.frame_events {
            match e {
                tt_proto::SimEvent::TurnStarted { .. } => self.ui_sounds.push("ui/turn"),
                // Fuse, bounce or girder angle stepped (#491): a dial's detent (#586); the
                // panel's chip flashes too (`HudState`).
                tt_proto::SimEvent::SettingChanged { .. } => self.ui_sounds.push("ui/setting"),
                // A charge taken back (#491): the whine stops (`charge:stop` below) and a
                // soft click confirms it.
                tt_proto::SimEvent::ChargeCancelled { .. } => self.ui_sounds.push("ui/click"),
                // Victory, or (#650) defeat when the local players lost: the AI or someone
                // remote won, or it was a draw. Watching AIs play, it's a victory.
                tt_proto::SimEvent::MatchEnded { winner } => {
                    let humans: Vec<tt_proto::TeamId> = self
                        .header
                        .players
                        .iter()
                        .map(|p| p.team)
                        .filter(|&t| self.local_human_team(t))
                        .collect();
                    let won = humans.is_empty() || winner.is_some_and(|w| humans.contains(&w));
                    self.ui_sounds
                        .push(if won { "ui/fanfare" } else { "ui/defeat" });
                }
                // A crate on its way down between turns (#346): a call and a note; the
                // camera follows it (`follow`).
                tt_proto::SimEvent::CrateDropped { .. } => {
                    self.ui_sounds.push("ui/crate");
                    self.toast = Some((String::from("Crate incoming!"), self.time));
                    self.refused = false;
                }
                _ => {}
            }
        }
        let cur = &self.snapshots.1;
        let (last_second, last_weapon, charging) = self.sound_state;
        let second = cur.turn.seconds_left.map(|s| s.ceil() as i32);
        if let (Some(s), Some(l)) = (second, last_second) {
            if (1..=5).contains(&s) && s < l {
                self.ui_sounds.push("ui/tick");
            }
        }
        let weapon = self.world.turn.weapon;
        if weapon.is_some() && weapon != last_weapon && self.local_active_team().is_some() {
            // Picking a weapon up sounds like it (#586): a gun racks, a launcher clunks onto
            // the shoulder, a grenade's pin pings, a radio squelches.
            let cue = weapon
                .and_then(|w| self.content.weapons.get(w))
                .map_or("ui/select", |w| equip_cue(tt_render::scene::hold_of(w)));
            self.ui_sounds.push(cue);
        }
        // The local player's aim ticks softly at every 5° it crosses (#586), so a sweep
        // can be counted by ear.
        let notch = cur
            .active
            .filter(|a| a.aiming && a.can_act && self.local_active_team().is_some())
            .and_then(|a| cur.worms.iter().find(|w| w.id == a.worm))
            .map(|w| (w.aim_deg / 5.0).floor() as i32);
        if let (Some(n), Some(was)) = (notch, self.aim_notch) {
            if n != was {
                self.ui_sounds.push("ui/aim");
            }
        }
        self.aim_notch = notch;
        let charge = cur.turn.charge.is_some() && !self.paused;
        if charge != charging {
            self.ui_sounds.push(if charge {
                "charge:start"
            } else {
                "charge:stop"
            });
            // Let go to fire (not taken back, not paused): the power is spent with a thunk.
            let cancelled = self
                .frame_events
                .iter()
                .any(|e| matches!(e, tt_proto::SimEvent::ChargeCancelled { .. }));
            if !charge && !cancelled && !self.paused {
                self.ui_sounds.push("fire/release");
            }
        }
        self.sound_state = (second, weapon, charge);
    }

    /// Count this frame's events into [`Game::stats`] (#264). Damage and kills are credited
    /// to the shooter's team, and only against other teams. A turn's total to enemies is
    /// its "shot".
    fn tally(&mut self) {
        use tt_proto::{DamageSource, SimEvent};
        let n = self.world.teams.len();
        if self.stats.len() != n {
            self.stats = vec![TeamStats::default(); n];
        }
        let team_of = |w: &World, id: tt_proto::WormId| w.worms.get(id).map(|w| w.team);
        for e in &self.frame_events {
            match e {
                SimEvent::TurnStarted { team, .. } => {
                    if let Some(s) = self.stats.get_mut(team.0 as usize) {
                        s.turns += 1;
                    }
                    self.turn_damage = (Some(*team), 0);
                }
                SimEvent::Damaged {
                    worm,
                    amount,
                    source: DamageSource::Weapon { by: Some(k), .. },
                } => {
                    let (Some(by), Some(victim)) =
                        (team_of(&self.world, *k), team_of(&self.world, *worm))
                    else {
                        continue;
                    };
                    if by == victim {
                        continue;
                    }
                    if let Some(s) = self.stats.get_mut(by.0 as usize) {
                        s.damage += u32::from(*amount);
                        if self.turn_damage.0 == Some(by) {
                            self.turn_damage.1 += u32::from(*amount);
                            s.best_shot = s.best_shot.max(self.turn_damage.1);
                        }
                    }
                }
                SimEvent::Died {
                    worm,
                    source: DamageSource::Weapon { by: Some(k), .. },
                } => {
                    let (Some(by), Some(victim)) =
                        (team_of(&self.world, *k), team_of(&self.world, *worm))
                    else {
                        continue;
                    };
                    if by != victim {
                        if let Some(s) = self.stats.get_mut(by.0 as usize) {
                            s.kills += 1;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Whether `team` is played by a human at this client (not an AI, not remote).
    fn local_human_team(&self, team: tt_proto::TeamId) -> bool {
        self.header
            .players
            .iter()
            .position(|p| p.team == team)
            .map(|i| tt_proto::PlayerId(i as u8))
            .is_some_and(|p| {
                !self.ai.iter().any(|(a, _)| *a == p) && self.client.slots().contains(&p)
            })
    }

    /// Each local human team starts its turn with the weapon it last picked, or the bazooka
    /// (#251). Presentation-side input: it goes through the lockstep like a key press.
    fn restore_weapon(&mut self) {
        let Some(active) = self.world.active else {
            return;
        };
        let team = self.world.worms.get(active.worm).map(|w| w.team);
        let Some(team) = team else {
            return;
        };
        if let Some(w) = self.world.turn.weapon {
            if self.local_human_team(team) {
                // The wheel's recent weapons (#522).
                let i = match self.recent.iter().position(|(t, _)| *t == team) {
                    Some(i) => i,
                    None => {
                        self.recent.push((team, Vec::new()));
                        self.recent.len() - 1
                    }
                };
                let list = &mut self.recent[i].1;
                if list.first() != Some(&w) {
                    list.retain(|x| *x != w);
                    list.insert(0, w);
                    list.truncate(tt_ui::weapon_wheel::MAX_SLICES);
                }
                match self.last_weapon.iter_mut().find(|(t, _)| *t == team) {
                    Some(e) if e.1 != w => {
                        let before = std::mem::replace(&mut e.1, w);
                        self.prev_weapon.retain(|(t, _)| *t != team);
                        self.prev_weapon.push((team, before));
                    }
                    Some(_) => {}
                    None => self.last_weapon.push((team, w)),
                }
            }
        }
        // Once per turn, when it reaches Aim: a selection during Ready would start the turn
        // for the player (#263).
        let turn = self.world.turn.turn_number;
        if self.restored_for == Some(turn)
            || self.world.turn.phase != TurnPhase::Aim
            || self.world.turn.weapon.is_some()
            || !self.local_human_team(team)
        {
            return;
        }
        self.restored_for = Some(turn);
        let remembered = self
            .last_weapon
            .iter()
            .find(|(t, _)| *t == team)
            .map(|(_, w)| *w);
        let usable = |w: tt_proto::WeaponId| {
            self.world
                .weapon_status(&self.content, team, w)
                .is_some_and(|s| s.usable())
        };
        let pick = remembered
            .filter(|w| usable(*w))
            .or_else(|| self.content.weapons.id_of("bazooka").filter(|w| usable(*w)));
        if let Some(weapon) = pick {
            self.input.push_command(Command::SelectWeapon { weapon });
        }
    }

    /// Camera follows the projectile in flight, else the active worm (§10.4). A new turn
    /// hands a panned camera back.
    /// The window's size changed (or, in the browser, is known for the first time: the
    /// canvas can report its size after the match was built, #376). The zoom limits follow,
    /// and during the establishing shot the whole map stays framed.
    pub fn set_viewport(&mut self, viewport: Vec2) {
        if viewport == self.camera.camera.viewport || viewport.min_element() < 1.0 {
            return;
        }
        self.camera.camera.viewport = viewport;
        let whole = self.whole_map_zoom();
        self.camera.zoom_limits = (whole * 0.9, max_zoom(viewport).max(whole));
        if self.time < ESTABLISH_S {
            self.camera.camera.zoom = whole;
            self.camera.target_zoom = whole;
        }
    }

    /// Advance a match that is only being looked at (the menu's backdrop, #412): the clock
    /// runs, so moles breathe and blink and the sea moves, and the camera drifts slowly
    /// across the map. Nothing steps and no input goes anywhere.
    pub fn idle(&mut self, dt: f64) {
        self.time += dt;
        self.last_dt = dt as f32;
        self.accumulator = 0.0;
        self.frame_events.clear();
        self.foley.clear();
        if self.snapshots.1.worms.is_empty() {
            if self.names.0.is_empty() {
                let defs = load_teams();
                self.names = team_names(&self.world, &defs);
                self.hats = team_hats(&self.world, &defs);
            }
            let mut s = SceneSnapshot::capture(&self.world, &self.content);
            self.label(&mut s);
            self.snapshots = (s.clone(), s);
        }
        let t = &self.world.terrain;
        let (w, h) = (t.width() as f32, t.height() as f32);
        let vp = self.camera.camera.viewport;
        // Most of the map's height on screen, panning to and fro over about 90 s.
        let zoom = (vp.y / (h * 0.85)).max(self.whole_map_zoom());
        self.camera.target_zoom = zoom;
        self.camera.zoom_limits.0 = self.camera.zoom_limits.0.min(zoom);
        let half = vp.x / (2.0 * zoom);
        let swing = (w * 0.5 - half).max(0.0);
        let phase = (self.time as f32) * std::f32::consts::TAU / 90.0;
        self.camera.target = Some(Vec2::new(w * 0.5 - swing * phase.cos(), h * 0.45));
        self.camera.target_velocity = Vec2::ZERO;
        self.camera.manual = false;
        self.camera.update(dt as f32);
    }

    /// The zoom that shows the whole map in the current viewport.
    pub fn whole_map_zoom(&self) -> f32 {
        let t = &self.world.terrain;
        map_zoom(
            self.camera.camera.viewport,
            Vec2::new(t.width() as f32, t.height() as f32),
        )
    }

    /// The zoom play happens at: moles a comfortable size, 1.5 screen px per world px at
    /// 1080p (#260; #411 brought it closer, since at 1:1 the moles read smaller than their
    /// nameplates).
    pub fn play_zoom(&self) -> f32 {
        let (lo, hi) = self.camera.zoom_limits;
        (self.camera.camera.viewport.y / PLAY_ZOOM_HEIGHT).clamp(lo.max(0.5), hi)
    }

    fn follow(&mut self) {
        // Match over (#264): frame the survivors.
        if self.is_over() && !self.camera.manual {
            let f = tt_render::scene::to_f32;
            let alive: Vec<(Vec2, Vec2)> = self
                .world
                .worms
                .iter()
                .filter(|(_, w)| w.is_alive())
                .map(|(_, w)| (Vec2::new(f(w.pos.x), f(w.pos.y)), Vec2::ZERO))
                .collect();
            if !alive.is_empty() {
                self.fit_projectiles(&alive);
                let c = alive.iter().map(|(p, _)| *p).sum::<Vec2>() / alive.len() as f32;
                self.camera.target = Some(c);
                self.camera.target_velocity = Vec2::ZERO;
                return;
            }
        }
        // The establishing shot (#260): the whole map for the first second, then play zoom.
        if !self.established {
            if self.time < ESTABLISH_S {
                let t = &self.world.terrain;
                self.camera.target = Some(Vec2::new(t.width() as f32, t.height() as f32) * 0.5);
                self.camera.target_velocity = Vec2::ZERO;
                return;
            }
            self.established = true;
            self.camera.target_zoom = self.play_zoom();
        }
        // The whole-map view holds the map centre until V again.
        if self.map_view.is_some() {
            let t = &self.world.terrain;
            self.camera.target = Some(Vec2::new(t.width() as f32, t.height() as f32) * 0.5);
            self.camera.target_velocity = Vec2::ZERO;
            return;
        }
        let turn = (self.world.turn.turn_number, self.world.turn.team);
        if self.camera_turn != turn {
            self.camera_turn = turn;
            self.camera.release();
            self.focus = None;
        }
        // Panned away, then moved or aimed the mole: the camera comes back to it (#585).
        use tt_proto::Buttons as B;
        let moving = B::LEFT | B::RIGHT | B::UP | B::DOWN | B::JUMP | B::BACK_JUMP;
        if self.camera.manual
            && self.local_active_team().is_some()
            && self.input.held_buttons().intersects(moving)
        {
            self.camera.release();
        }
        // Exact following unless it's the turn's mole (below).
        self.camera.dead_zone = Vec2::ZERO;
        let f = tt_render::scene::to_f32;
        let v2 = |v: tt_proto::Vec2Fx| Vec2::new(f(v.x), f(v.y));
        // Remember what the shot did: the last blast, and every worm it hurt (#254).
        for e in &self.frame_events {
            match e {
                tt_proto::SimEvent::Explosion { pos, .. } => {
                    let hurt = self.focus.take().map(|(_, h, _)| h).unwrap_or_default();
                    self.focus = Some((v2(*pos), hurt, self.time + FOCUS_HOLD_S));
                }
                // Poison ticks at turn start aren't a shot's outcome.
                tt_proto::SimEvent::Damaged { worm, source, .. }
                    if *source != tt_proto::DamageSource::Poison =>
                {
                    let at = self
                        .world
                        .worms
                        .get(*worm)
                        .map_or(Vec2::ZERO, |w| v2(w.pos));
                    let (_, hurt, until) = self.focus.get_or_insert_with(|| (at, Vec::new(), 0.0));
                    if !hurt.contains(worm) {
                        hurt.push(*worm);
                    }
                    *until = self.time + FOCUS_HOLD_S;
                }
                _ => {}
            }
        }
        if let Some([x, y]) = self.input.steered_cursor() {
            self.camera.target = Some(Vec2::new(x, y));
            self.camera.target_velocity = Vec2::ZERO;
            return;
        }
        // The reckoning (#519): visit each doomed mole for its beat before it goes off; its
        // blast is then the outcome to hold on.
        if let TurnPhase::Reckoning {
            settling: false, ..
        } = self.world.turn.phase
        {
            if let Some((id, w)) = self
                .world
                .worms
                .iter()
                .find(|(_, w)| w.is_present() && w.doom.is_some())
            {
                self.focus = None;
                self.camera.target = Some(self.drawn_worm(id).unwrap_or(v2(w.pos)));
                self.camera.target_velocity = Vec2::ZERO;
                return;
            }
        }
        // Follow what flies, not a charge left burning on the ground (the worm retreats).
        let mut flying: Vec<(Vec2, Vec2)> = self
            .world
            .projectiles
            .iter()
            .filter(|(_, p)| !(p.placed || p.resting || p.stuck))
            .map(|(id, p)| (self.drawn_projectile(id).unwrap_or(v2(p.pos)), v2(p.vel)))
            .collect();
        // A strike's plane on its way in (#662) is followed too, so it's seen coming and
        // letting its load go.
        if let Some(s) = self.world.turn.strike {
            flying.push((
                v2(tt_proto::Vec2Fx::new(s.x, s.y)),
                v2(tt_proto::Vec2Fx::new(s.vx, tt_proto::Fx::ZERO)),
            ));
        }
        self.fit_projectiles(&flying);
        let target = if !flying.is_empty() {
            // Several (a cluster): their centroid.
            let n = flying.len() as f32;
            let c = flying.iter().map(|(p, _)| *p).sum::<Vec2>() / n;
            let v = flying.iter().map(|(_, v)| *v).sum::<Vec2>() / n;
            Some((c, v))
        } else {
            self.outcome_focus()
        }
        .or_else(|| self.falling_crate())
        .or_else(|| {
            // Between turns, stay on the outcome rather than cut back to the last shooter;
            // the next turn's worm takes the camera when it deploys (#347).
            if matches!(
                self.world.turn.phase,
                TurnPhase::Interlude { .. } | TurnPhase::Reckoning { .. }
            ) {
                return None;
            }
            let id = self.world.turn.worm?;
            let w = self.world.worms.get(id)?;
            let lead = self.aim_lead(w);
            // A soft zone round the mole (#585), unless the camera leads along its aim.
            // While the mouse aims it, a wide one: the view mustn't slide under a still
            // pointer and drag the aim after it (#522).
            if lead == Vec2::ZERO {
                self.camera.dead_zone = if self.mouse_aiming(w) {
                    Vec2::splat(0.7)
                } else {
                    MOLE_DEAD_ZONE
                };
            }
            Some((self.drawn_worm(id).unwrap_or(v2(w.pos)) + lead, v2(w.vel)))
        });
        if let Some((p, v)) = target {
            self.camera.target = Some(p);
            self.camera.target_velocity = v * TICKS_PER_SECOND as f32;
        }
    }

    /// Where worm `id` is drawn this frame: between the last two ticks by the interpolation
    /// factor, as the scene draws it (#578). The camera follows that, not the tick's position,
    /// so above 60 Hz it glides with what it follows instead of stepping each tick.
    fn drawn_worm(&self, id: tt_proto::WormId) -> Option<Vec2> {
        let (prev, cur) = &self.snapshots;
        let now = cur.worms.iter().find(|w| w.id == id)?.pos;
        let before = prev
            .worms
            .iter()
            .find(|w| w.id == id)
            .map_or(now, |w| w.pos);
        Some(before.lerp(now, self.alpha()))
    }

    /// Where projectile `id` is drawn this frame (see [`Game::drawn_worm`]).
    fn drawn_projectile(&self, id: tt_proto::ProjectileId) -> Option<Vec2> {
        let (prev, cur) = &self.snapshots;
        let now = cur.projectiles.iter().find(|p| p.id == id)?.pos;
        let before = prev
            .projectiles
            .iter()
            .find(|p| p.id == id)
            .map_or(now, |p| p.pos);
        Some(before.lerp(now, self.alpha()))
    }

    /// The mouse is aiming the turn's mole as it stands (#522).
    fn mouse_aiming(&self, w: &tt_sim::entities::Worm) -> bool {
        self.point.by == Pointer::Mouse
            && matches!(self.world.turn.phase, TurnPhase::Aim | TurnPhase::Charge)
            && w.motion.mode == tt_sim::worm::MovementMode::Walk
    }

    /// How far ahead of the turn's mole the camera looks (#510): along its aim while it aims
    /// an angle-aimed weapon standing still, else nowhere.
    fn aim_lead(&self, w: &tt_sim::entities::Worm) -> Vec2 {
        let angular = self
            .world
            .turn
            .weapon
            .and_then(|id| self.content.weapons.get(id))
            .is_some_and(|wp| matches!(wp.aim, tt_content::weapon::AimMode::Angular { .. }));
        let aiming = matches!(self.world.turn.phase, TurnPhase::Aim | TurnPhase::Charge)
            && w.motion.mode == tt_sim::worm::MovementMode::Walk
            && w.vel == tt_proto::Vec2Fx::ZERO;
        // Not while the mouse aims (#522): the view would slide under a still pointer and
        // drag the aim after it.
        let mouse = self.point.by == Pointer::Mouse;
        if !(angular && aiming) || self.camera.manual || mouse {
            return Vec2::ZERO;
        }
        let f = tt_render::scene::to_f32;
        let r = f(w.aim).to_radians();
        let dir = Vec2::new(r.cos() * w.motion.facing.sign() as f32, -r.sin());
        let view = self.camera.camera.viewport / self.camera.camera.zoom.max(1e-3);
        dir * view.x * AIM_LEAD
    }

    /// Between turns, a crate still under its parachute (the next turn waits for it, #346).
    fn falling_crate(&self) -> Option<(Vec2, Vec2)> {
        if !matches!(self.world.turn.phase, TurnPhase::Interlude { .. }) {
            return None;
        }
        let f = tt_render::scene::to_f32;
        self.world
            .crates
            .iter()
            .find(|(_, c)| c.parachute)
            .map(|(_, c)| {
                (
                    Vec2::new(f(c.pos.x), f(c.pos.y)),
                    Vec2::new(f(c.vel.x), f(c.vel.y)),
                )
            })
    }

    /// While a shot's outcome plays out (at least [`FOCUS_HOLD_S`], and through Settle): the
    /// fastest-moving hurt worm, else the blast point.
    fn outcome_focus(&mut self) -> Option<(Vec2, Vec2)> {
        let (at, hurt, until) = self.focus.as_ref()?;
        let settling = matches!(
            self.world.turn.phase,
            TurnPhase::Flight | TurnPhase::Settle { .. }
        );
        if self.time >= *until && !settling {
            self.focus = None;
            return None;
        }
        // Retreat on a local player's turn (#501): back to the shooter at once, so they see
        // where to run; others' turns keep watching the outcome.
        if matches!(self.world.turn.phase, TurnPhase::Retreat { .. })
            && self.local_active_team().is_some()
        {
            self.focus = None;
            return None;
        }
        let f = tt_render::scene::to_f32;
        let v2 = |v: tt_proto::Vec2Fx| Vec2::new(f(v.x), f(v.y));
        let fastest = hurt
            .iter()
            .filter_map(|id| self.world.worms.get(*id))
            .filter(|w| w.motion.mode != tt_sim::worm::MovementMode::Dead)
            .map(|w| (v2(w.pos), v2(w.vel)))
            .filter(|(_, v)| v.length() > 0.5)
            .max_by(|a, b| a.1.length().total_cmp(&b.1.length()));
        Some(fastest.unwrap_or((*at, Vec2::ZERO)))
    }

    /// Several projectiles in flight: ease the zoom out so they all fit, and back after.
    fn fit_projectiles(&mut self, flying: &[(Vec2, Vec2)]) {
        if self.camera.manual {
            return;
        }
        if flying.is_empty() {
            if let Some(z) = self.fit_zoom_from.take() {
                self.camera.target_zoom = z;
            }
            return;
        }
        // Every shot, and where each will be a moment from now (#585): a fast shot pulls
        // the view back so what it flies at is on screen before it gets there.
        let (mut lo, mut hi) = (flying[0].0, flying[0].0);
        for (p, v) in flying {
            let ahead = *p + *v * TICKS_PER_SECOND as f32 * SHOT_LOOK_S;
            lo = lo.min(*p).min(ahead);
            hi = hi.max(*p).max(ahead);
        }
        let span = (hi - lo) + Vec2::splat(240.0);
        let vp = self.camera.camera.viewport;
        let fit = (vp.x / span.x).min(vp.y / span.y);
        let base = *self.fit_zoom_from.get_or_insert(self.camera.target_zoom);
        self.camera.target_zoom = fit.min(base);
    }

    /// Put team content's names on a snapshot (#259).
    fn label(&self, s: &mut SceneSnapshot) {
        for (t, name) in s.teams.iter_mut().zip(&self.names.0) {
            t.name.clone_from(name);
        }
        for (t, hat) in s.teams.iter_mut().zip(&self.hats) {
            t.hat = *hat;
        }
        for w in &mut s.worms {
            if let Some((_, n)) = self.names.1.iter().find(|(id, _)| *id == w.id) {
                w.name.clone_from(n);
            }
        }
    }

    /// Enter may start a new match: at least 1 s after it ended, so a held or mashed key
    /// can't skip the result (#258).
    pub fn can_restart(&self) -> bool {
        self.over_at.is_some_and(|t| self.time - t >= 1.0)
    }

    /// The match has a winner (or a draw).
    pub fn is_over(&self) -> bool {
        matches!(self.world.turn.phase, TurnPhase::MatchOver { .. })
    }

    /// Write a desync dump (§3.4) to [`Game::desync_dir`]: the replay so far (which ends the
    /// recording; the match is halted anyway), this world's state and the host's report.
    pub fn dump_desync(&mut self, d: &tt_net::Desync) -> anyhow::Result<Option<PathBuf>> {
        use tt_replay::desync::{dump_name, write_dump, DesyncInfo};
        let Some(rec) = self.recorder.take() else {
            return Ok(None);
        };
        let replay = rec.finish(self.world.tick, self.world.checksum())?;
        let info = DesyncInfo {
            tick: d.tick,
            values: d.values.clone(),
        };
        let secs = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .map_or(0, |t| t.as_secs());
        let dir = write_dump(
            &self.desync_dir,
            &dump_name(&info, secs),
            &self.header,
            &info,
            &replay,
            &[("local", &self.world)],
        )?;
        Ok(Some(dir))
    }

    /// The match is paused waiting for this peer to come back (§12.5).
    pub fn paused_for(&self) -> Option<PeerId> {
        self.client.paused().map(|(p, _)| p)
    }

    /// The HUD's network status line, when there is something to say (§11.2, #265): a
    /// desync that halted the match, or a pause waiting for a peer, with the time left
    /// before it is dropped and an AI takes over.
    /// The online readout (#366): `None` in local matches, replays, or with
    /// `settings.ron` `net_stats: false`.
    pub fn net_stats(&self) -> Option<(String, bool)> {
        if self.local_only || self.playback.is_some() || !self.input.settings.net_stats {
            return None;
        }
        Some(net_stats_text(
            self.client.rtt_ms(),
            self.client.delay(),
            self.client.buffered(),
        ))
    }

    pub fn net_status(&mut self) -> Option<String> {
        let desync = self
            .client
            .desync()
            .map(|d| (d.tick, self.desync_dump.clone()));
        let paused = self.client.paused();
        let elapsed = match paused {
            None => {
                self.pause_seen = None;
                0.0
            }
            Some((peer, _)) => match self.pause_seen {
                Some((p, t)) if p == peer => self.time - t,
                _ => {
                    self.pause_seen = Some((peer, self.time));
                    0.0
                }
            },
        };
        net_status_text(desync, paused, elapsed)
    }

    /// The host's session phase (§12.5), when it runs inline.
    #[cfg(test)]
    fn session_phase(&self) -> Option<tt_net::Phase> {
        match &self.host {
            Host::Inline(s) => Some(s.phase()),
            _ => None,
        }
    }

    /// Finish the replay and write it to `~/.terraform-tactics/replays/` (browser storage on
    /// the web, #370). Idempotent.
    pub fn save_replay(&mut self) -> anyhow::Result<Option<PathBuf>> {
        let Some(rec) = self.recorder.take() else {
            return Ok(self.saved_replay.clone());
        };
        if self.world.tick == 0 {
            return Ok(None);
        }
        let bytes = rec.finish(self.world.tick, self.world.checksum())?;
        let dir = self.replay_dir.clone();
        let stamp = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let path = dir.join(format!("match-{stamp}-seed{}.ttrp", self.header.seed));
        tt_ui::storage::write(&path, bytes)?;
        // F5 bookmarks (#257) go beside it, one tick per line.
        if !self.bookmarks.is_empty() {
            let ticks: Vec<String> = self.bookmarks.iter().map(u64::to_string).collect();
            tt_ui::storage::write(&path.with_extension("bookmarks"), ticks.join("\n") + "\n")?;
        }
        self.saved_replay = Some(path.clone());
        Ok(Some(path))
    }

    /// Start the browser's AI worker when this client plays AI slots (#377).
    #[cfg(target_arch = "wasm32")]
    fn start_ai_worker(&mut self) {
        if self.ai.is_empty() {
            return;
        }
        let init = crate::ai_worker::ToWorker::Init {
            header: tt_net::session::encode_setup(&self.header),
            saved: crate::files::saved_files(),
            content_hash: self.content.hash,
        };
        if let Some(w) = crate::ai_worker::AiWorker::start(&init) {
            self.ai_worker = Some((w, None));
            self.worker_log = Some(Vec::new());
        }
    }

    /// Hand `ai` to the worker to plan; it comes back through `tx`. `Err` gives it back
    /// when there's no worker (or the message couldn't be sent).
    #[cfg(target_arch = "wasm32")]
    fn plan_in_worker(
        &mut self,
        ai: tt_ai::AiPlayer,
        player: tt_proto::PlayerId,
        players: usize,
        think_ms: u64,
        tx: std::sync::mpsc::Sender<tt_ai::AiPlayer>,
    ) -> Result<(), Box<tt_ai::AiPlayer>> {
        let Some((w, job)) = self.ai_worker.as_mut() else {
            return Err(Box::new(ai));
        };
        let Ok(bytes) = postcard::to_allocvec(&ai) else {
            return Err(Box::new(ai));
        };
        let msg = crate::ai_worker::ToWorker::Plan {
            inputs: self.worker_log.replace(Vec::new()).unwrap_or_default(),
            checksum: self.world.checksum(),
            ai: bytes.clone(),
            player,
            players,
            think_ms: think_ms.min(crate::ai_worker::WORKER_THINK_MS),
        };
        if !w.send(&msg) {
            self.ai_worker = None;
            self.worker_log = None;
            return Err(Box::new(ai));
        }
        *job = Some((tx, bytes));
        Ok(())
    }

    /// Replies from the AI worker. A failure retires it: the plan it owed is made here,
    /// and later ones too.
    #[cfg(target_arch = "wasm32")]
    fn poll_worker(&mut self) {
        use crate::ai_worker::FromWorker;
        let Some((w, job)) = self.ai_worker.as_mut() else {
            return;
        };
        while let Some(reply) = w.try_recv() {
            match reply {
                FromWorker::Ready => {}
                FromWorker::Planned { ai, ms } => {
                    let Some((tx, _)) = job.take() else { continue };
                    log::info!("ai: planned in the worker in {ms:.0} ms");
                    match postcard::from_bytes::<tt_ai::AiPlayer>(&ai) {
                        Ok(ai) => {
                            let _ = tx.send(ai);
                        }
                        Err(e) => {
                            // Dropping `tx` replaces the AI (see `poll_thinking`).
                            web_sys::console::warn_1(&format!("ai worker: {e}").into());
                        }
                    }
                }
                FromWorker::Failed(e) => {
                    web_sys::console::warn_1(
                        &format!("ai worker: {e}; planning on the page instead").into(),
                    );
                    let owed = job.take();
                    self.ai_worker = None;
                    self.worker_log = None;
                    if let Some((tx, bytes)) = owed {
                        if let Ok(ai) = postcard::from_bytes::<tt_ai::AiPlayer>(&bytes) {
                            let start = web_time::Instant::now();
                            let deadline = std::time::Duration::from_millis(WEB_THINK_MS);
                            let mut ai = ai.with_deadline(move || start.elapsed() > deadline);
                            let players = self.world.teams.len();
                            if let Some((k, _)) = &self.thinking {
                                let p = self.ai[*k].0;
                                ai.prepare(&self.world, &self.content, p, players);
                            }
                            let _ = tx.send(ai);
                        }
                    }
                    return;
                }
            }
        }
    }

    /// Take back an AI that finished planning on its worker thread.
    fn poll_thinking(&mut self) {
        #[cfg(target_arch = "wasm32")]
        self.poll_worker();
        let Some((k, rx)) = &self.thinking else {
            return;
        };
        match rx.try_recv() {
            Ok(ai) => {
                self.ai[*k].1 = Some(ai);
                self.thinking = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                // The worker panicked: replace the AI so the match carries on.
                let p = self.ai[*k].0;
                self.ai[*k].1 = Some(
                    tt_ai::AiPlayer::new(tt_ai::Profile::default(), p.0 as u64)
                        .with_pacing(tt_ai::Pacing::WATCHABLE),
                );
                self.thinking = None;
            }
        }
    }

    /// Background for this match's theme (§6.4): the content theme, or the built-in
    /// placeholder if it is not loaded (presentation never fails a match).
    pub fn background(&self) -> tt_render::BackgroundTheme {
        match self.content.themes.get(&self.map.theme.0) {
            Some(t) => tt_render::BackgroundTheme::from_theme(t),
            None => tt_render::BackgroundTheme::builtin_or_default(&self.map.theme.0),
        }
    }

    /// Dust and debris colour for this match's theme (§6.4), linear RGB; the default soil
    /// brown if the theme is not loaded.
    pub fn particle_tint(&self) -> [f32; 3] {
        self.content.themes.get(&self.map.theme.0).map_or(
            tt_render::scene::DEFAULT_PARTICLE_TINT,
            tt_render::scene::particle_tint,
        )
    }

    /// The ambience cue for this match's theme (§6.4), e.g. `ambience/meadow`; the wind bed
    /// if the theme is not loaded.
    pub fn ambience(&self) -> &str {
        self.content
            .themes
            .get(&self.map.theme.0)
            .map_or("ambience/wind", |t| t.ambience.as_str())
    }

    /// The music cue for this match's theme (§6.4, #408), e.g. `music/desert`; the menu
    /// track if the theme is not loaded or names none.
    pub fn music(&self) -> &str {
        self.content
            .themes
            .get(&self.map.theme.0)
            .map(|t| t.music.as_str())
            .filter(|m| !m.is_empty())
            .unwrap_or("music/menu")
    }

    /// Terrain palette for this match's theme (§6.4), grassland if it is not loaded.
    pub fn palette(&self) -> tt_render::terrain::TerrainPalette {
        match self.content.themes.get(&self.map.theme.0) {
            Some(t) => tt_render::terrain::TerrainPalette::from_theme(t),
            None => tt_render::terrain::TerrainPalette::grassland(),
        }
    }

    /// What the input mapper needs to know about the selected weapon. The cursor is only
    /// live while the local player may aim (Aim phase with a controlled worm).
    fn map_context<'a>(world: &World, content: &'a Content) -> MapContext<'a> {
        let weapon = world.turn.weapon.and_then(|w| content.weapons.get(w));
        let aiming = world.active.is_some() && world.turn.phase == TurnPhase::Aim;
        MapContext {
            timed_weapon: weapon
                .and_then(|w| w.fuse.as_ref())
                .is_some_and(|f| f.adjustable),
            weapons: Some(&content.weapons),
            bounds: Some([world.terrain.width() as f32, world.terrain.height() as f32]),
            vehicle_toggle: world
                .active
                .is_some_and(|a| world.vehicle_toggle_available(content, a.worm)),
            cursor: match weapon {
                Some(w) if aiming => CursorMode::of(&w.aim),
                _ => CursorMode::None,
            },
        }
    }

    /// Advance the targeting cursor by `dt` seconds (Ctrl + arrows), starting on the active
    /// worm. Call once per frame before [`Game::update`].
    pub fn update_cursor(&mut self, dt: f32) {
        let f = tt_render::scene::to_f32;
        let anchor = self
            .world
            .active
            .and_then(|a| self.world.worms.get(a.worm))
            .map_or([0.0, 0.0], |w| [f(w.pos.x), f(w.pos.y)]);
        let ctx = Self::map_context(&self.world, &self.content);
        // A cursor weapon just picked with the mouse in play: the cursor starts under the
        // pointer, not on the mole (#575).
        if self.input.cursor().is_none() && self.point.by == Pointer::Mouse {
            if let Some(m) = self.point.mouse {
                let vp = self.camera.camera.viewport;
                if m.cmpge(Vec2::ZERO).all() && m.cmple(vp).all() {
                    let w = self.camera.render_camera().screen_to_world(m);
                    self.input.place_cursor([w.x, w.y], &ctx, false);
                }
            }
        }
        self.input.update_cursor(dt, &ctx, anchor);
    }

    /// The mouse moved to screen `pos`: the targeting cursor follows it (#262).
    /// Aim by pointing (#522), once a tick before the input goes out: while this machine's
    /// human aims an angle-aimed weapon and the mouse or the right stick has the aim, send
    /// the aim toward it (only when it changes) and, when it points behind the worm, a tap
    /// that turns it round.
    fn point_aim_tick(&mut self) {
        if !self.input.settings.pointer_aim {
            return;
        }
        let walking = self
            .input
            .held_buttons()
            .intersects(tt_proto::Buttons::LEFT | tt_proto::Buttons::RIGHT);
        // Aim keys take the aim back; walking takes the facing back from the mouse until it
        // moves again (a stick keeps aiming while the other stick walks).
        if self.input.aiming_by_keys() || (walking && self.point.by == Pointer::Mouse) {
            self.point.by = Pointer::Keys;
        }
        if self.point.stick.is_some() {
            self.point.by = Pointer::Stick;
        }
        if self.point.by == Pointer::Keys
            || !self.local_human_active()
            || self.grid.open
            || self.wheel.is_open()
        {
            return;
        }
        let phase = self.world.turn.phase;
        if !matches!(phase, TurnPhase::Aim | TurnPhase::Charge) {
            return;
        }
        let Some(weapon) = self
            .world
            .turn
            .weapon
            .and_then(|w| self.content.weapons.get(w))
        else {
            return;
        };
        let tt_content::weapon::AimMode::Angular { min_deg, max_deg } = weapon.aim else {
            return;
        };
        let Some(id) = self.world.active.map(|a| a.worm) else {
            return;
        };
        let Some(w) = self.world.worms.get(id) else {
            return;
        };
        let f = tt_render::scene::to_f32;
        let mole = [f(w.pos.x), f(w.pos.y)];
        let at = match self.point.by {
            Pointer::Mouse => {
                let Some(p) = self.point.mouse else {
                    return;
                };
                let wp = self.camera.render_camera().screen_to_world(p);
                [wp.x, wp.y]
            }
            Pointer::Stick => {
                let Some(d) = self.point.stick else {
                    return;
                };
                [mole[0] + d.x * 100.0, mole[1] - d.y * 100.0]
            }
            Pointer::Keys => return,
        };
        let facing = w.motion.facing.sign();
        let (angle, want) =
            tt_ui::input::point_aim(mole, at, facing, f(min_deg) as f32, f(max_deg) as f32);
        let now = (f(w.aim) * 100.0).round() as i32;
        if (angle.0 as i32 - now).abs() >= 10 {
            self.input.set_aim(angle);
        }
        // Turn round, on foot, not mid-charge, and once per input delay (the sim answers
        // a few ticks later).
        let settle = u64::from(self.client.delay()) + 2;
        let waited = self
            .point
            .turned_at
            .is_none_or(|t| self.world.tick >= t + settle);
        let on_foot = w.motion.mode == tt_sim::worm::MovementMode::Walk;
        if want != facing && phase == TurnPhase::Aim && on_foot && waited && !walking {
            self.input.tap(if want < 0 {
                tt_proto::Buttons::LEFT
            } else {
                tt_proto::Buttons::RIGHT
            });
            self.point.turned_at = Some(self.world.tick);
        }
    }

    /// Whether the left mouse button fires now (#522): this machine's human has the turn
    /// (or steers its walking bomb), with no grid or targeting cursor taking the click.
    pub fn mouse_fires(&self) -> bool {
        if !self.input.settings.pointer_aim
            || self.grid.open
            || self.wheel.is_open()
            || self.input.cursor().is_some()
        {
            return false;
        }
        let flying = self.world.turn.phase == TurnPhase::Flight
            && self
                .world
                .turn
                .team
                .and_then(|t| self.world.teams.get(t.0 as usize))
                .is_some_and(|t| self.client.slots().contains(&t.player));
        self.local_human_active() || flying
    }

    /// Open the weapon wheel at screen `at` (or close it if open) (#522): this machine's
    /// human's turn, before firing, with the grid closed.
    pub fn toggle_wheel(&mut self, at: Vec2) {
        if self.wheel.is_open() {
            self.wheel.close();
            self.ui_sounds.push("ui/close");
        } else if self.cancel_targeting() {
            // A right-click while choosing a target cancels it (#575).
        } else if self.local_human_active()
            && self.world.turn.phase == TurnPhase::Aim
            && self.world.turn.shots == 0
            && !self.grid.open
        {
            let Some(team) = self.world.turn.team else {
                return;
            };
            let recent: Vec<tt_proto::WeaponId> = self
                .recent
                .iter()
                .find(|(t, _)| *t == team)
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            let slots: Vec<tt_proto::WeaponId> = self
                .input
                .settings
                .quick_slots
                .iter()
                .flatten()
                .filter_map(|id| self.content.weapons.id_of(id))
                .collect();
            let entries = tt_ui::weapon_wheel::entries(&self.grid_entries(), &recent, &slots);
            if entries.is_empty() {
                self.refuse("No weapons for the wheel yet");
            } else {
                // It swishes open like the pane (#586).
                self.ui_sounds.push("ui/open");
            }
            self.wheel.open(at, entries);
        }
        self.input
            .set_grid_open(self.grid.open || self.wheel.is_open());
    }

    /// The wheel's HUD scale: the HUD size setting at 1080p, following the window's height.
    fn wheel_scale(&self) -> f32 {
        (self.input.settings.hud_scale.clamp(1.0, 2.0) * self.camera.camera.viewport.y / 1080.0)
            .max(0.5)
    }

    /// Pick the wheel's pointed weapon (#522), as the grid would.
    fn wheel_pick(&mut self) {
        if let Some(weapon) = self.wheel.confirm() {
            self.input.push_command(Command::SelectWeapon { weapon });
        }
        self.input.set_grid_open(self.grid.open);
    }

    /// The left mouse button went down (`true`) or up (#522).
    pub fn mouse_fire(&mut self, down: bool) {
        self.input.set_mouse_fire(down && self.mouse_fires());
    }

    /// A pad's right stick (#522): its direction (x right, y up), or `None` when it rests.
    pub fn stick_moved(&mut self, stick: Option<Vec2>) {
        if self.wheel.is_open() {
            self.wheel.steer(stick.filter(|d| d.length() >= STICK_AIM));
            return;
        }
        self.point.stick = stick.filter(|d| d.length() >= STICK_AIM);
        if self.point.stick.is_none() && self.point.by == Pointer::Stick {
            self.point.by = Pointer::Keys;
        }
    }

    /// Rumble from this tick's events (#522): this machine's shots, blasts by size and
    /// nearness, its moles getting hurt, and hit-stop's heavy hits.
    fn queue_rumble(&mut self) {
        let strength = self.input.settings.rumble.clamp(0.0, 1.0);
        if strength <= 0.0 {
            return;
        }
        let f = tt_render::scene::to_f32;
        let ear = self.camera.camera.center;
        let half = self.camera.camera.viewport / (2.0 * self.camera.camera.zoom.max(1e-3));
        let mine = |t: tt_proto::TeamId, g: &Game| g.local_human_team(t);
        let mut out = Vec::new();
        for e in &self.frame_events {
            match e {
                tt_proto::SimEvent::Fired { worm, .. } => {
                    let team = self.world.worms.get(*worm).map(|w| w.team);
                    if team.is_some_and(|t| mine(t, self)) {
                        out.push((0.35, 70));
                    }
                }
                tt_proto::SimEvent::Explosion { pos, radius, .. } => {
                    let d = Vec2::new(f(pos.x) as f32, f(pos.y) as f32) - ear;
                    let near = 1.0 - (d / half.max(Vec2::ONE)).length().min(1.5) / 1.5;
                    let size = (f(*radius) as f32 / 80.0).min(1.0);
                    if near > 0.0 {
                        out.push((0.25 + 0.75 * size * near, (120.0 + 280.0 * size) as u32));
                    }
                }
                tt_proto::SimEvent::Damaged { worm, amount, .. } => {
                    let team = self.world.worms.get(*worm).map(|w| w.team);
                    if team.is_some_and(|t| mine(t, self)) {
                        let hp = f32::from(*amount);
                        out.push(((0.3 + hp / 60.0).min(1.0), 200));
                    }
                }
                _ => {}
            }
        }
        if hit_stop_for(&self.frame_events) > 0.0 {
            out.push((1.0, 140));
        }
        self.rumble
            .extend(out.into_iter().map(|(s, ms)| ((s * strength).min(1.0), ms)));
    }

    pub fn mouse_moved(&mut self, screen: Vec2) {
        self.point.mouse = Some(screen);
        // The draft board takes the mouse while we pick (#716).
        if self.local_draft_team().is_some() {
            if let Some(i) = self.draft_card_at(screen) {
                if i != self.draft_cursor {
                    self.draft_cursor = i;
                    self.ui_sounds.push("ui/hover");
                }
            }
            return;
        }
        if self.wheel.is_open() {
            self.wheel.point(screen, self.wheel_scale());
            return;
        }
        if self.point.stick.is_none() {
            self.point.by = Pointer::Mouse;
        }
        // An open weapon grid takes the mouse: hovering highlights a cell (#345).
        if self.grid.open {
            if let Some(c) = self.grid_cell_at(screen) {
                self.grid.cursor = c;
            }
            let view = self.craft_view();
            let entries = self.grid_entries();
            let scale = self.input.settings.hud_scale.clamp(1.0, 2.0);
            if let Some(i) =
                self.grid
                    .craft_at(&entries, &view, self.camera.camera.viewport, scale, screen)
            {
                self.grid.craft_cursor = i;
            }
            return;
        }
        let w = self.camera.render_camera().screen_to_world(screen);
        let ctx = Self::map_context(&self.world, &self.content);
        self.input.place_cursor([w.x, w.y], &ctx, false);
    }

    /// The weapon grid cell under screen `pos`, laid out as it is drawn.
    fn grid_cell_at(&self, screen: Vec2) -> Option<(usize, usize)> {
        let entries = self.grid_entries();
        self.grid.cell_at(
            &entries,
            self.camera.camera.viewport,
            self.input.settings.hud_scale.clamp(1.0, 2.0),
            screen,
        )
    }

    /// Ctrl+Tab: the cursor jumps to the next living enemy worm, in arena order (#262).
    fn next_target(&mut self) {
        let Some(team) = self.world.turn.team else {
            return;
        };
        let f = tt_render::scene::to_f32;
        let enemies: Vec<Vec2> = self
            .world
            .worms
            .iter()
            .filter(|(_, w)| w.is_alive() && w.team != team)
            .map(|(_, w)| Vec2::new(f(w.pos.x), f(w.pos.y)))
            .collect();
        if enemies.is_empty() {
            return;
        }
        let at = enemies[self.target_cycle % enemies.len()];
        self.target_cycle = self.target_cycle.wrapping_add(1);
        let ctx = Self::map_context(&self.world, &self.content);
        self.input.place_cursor([at.x, at.y], &ctx, true);
    }

    /// What the cursor weapon would do at the cursor (#262), as world-space rects
    /// `(min, size, colour)`: a paint footprint (green if it can go there, red if blocked),
    /// or a strike's drop lines and impact marks.
    pub fn cursor_preview(&self) -> Vec<(Vec2, Vec2, [f32; 4])> {
        use tt_content::weapon::{EffectSpec, LaunchKind, PaintShape};
        let (Some([cx, cy]), Some(w)) = (
            self.input.cursor(),
            self.world
                .turn
                .weapon
                .and_then(|w| self.content.weapons.get(w)),
        ) else {
            return Vec::new();
        };
        let f = tt_render::scene::to_f32;
        let terrain = &self.world.terrain;
        let mut out = Vec::new();
        for e in &w.effects {
            let EffectSpec::TerrainPaint(p) = e else {
                continue;
            };
            // The painted pixels: a bar at the team's girder angle (#498) or a disk,
            // sampled every 2 px in the shape's own frame.
            let (half, round) = match p.shape {
                PaintShape::Bar {
                    length_px,
                    thickness_px,
                } => (Vec2::new(f(length_px), f(thickness_px)) / 2.0, false),
                PaintShape::Circle { radius_px } => (Vec2::splat(f(radius_px)), true),
            };
            let step = self
                .world
                .turn
                .team
                .and_then(|t| self.world.teams.get(t.0 as usize))
                .map_or(0, |t| t.girder_step);
            let d = tt_sim::firing::girder_dir(step);
            let (ax, ay) = if round {
                (Vec2::X, Vec2::Y)
            } else {
                let ax = Vec2::new(f(d.x), f(d.y));
                (ax, Vec2::new(-ax.y, ax.x))
            };
            let at = |x: f32, y: f32| Vec2::new(cx, cy) + ax * x + ay * y;
            let (mut air, mut all) = (0, 0);
            let mut y = -half.y;
            while y <= half.y {
                let mut x = -half.x;
                while x <= half.x {
                    if !round || (x * x + y * y) <= half.x * half.x {
                        all += 1;
                        let q = at(x, y);
                        air += usize::from(!terrain.is_solid(q.x as i32, q.y as i32));
                    }
                    x += 2.0;
                }
                y += 2.0;
            }
            let r = f(self.world.rules.movement.radius);
            let on_worm = self.world.worms.iter().any(|(_, w)| {
                // The worm's centre in the shape's frame.
                let o = Vec2::new(f(w.pos.x) - cx, f(w.pos.y) - cy);
                let l = Vec2::new(o.dot(ax), o.dot(ay)).abs();
                w.is_alive() && l.x <= half.x + r && l.y <= half.y + r
            });
            let ok = !on_worm && air * 2 >= all.max(1);
            let colour = if ok {
                [0.3, 1.0, 0.45, 0.45]
            } else {
                [1.0, 0.3, 0.25, 0.5]
            };
            if round || step == 0 {
                out.push((Vec2::new(cx, cy) - half, half * 2.0, colour));
            } else {
                // A tilted bar as a row of squares along it.
                let side = Vec2::splat(half.y * 2.0);
                let mut x = -half.x + half.y;
                while x <= half.x - half.y + 0.01 {
                    out.push((at(x, 0.0) - side / 2.0, side, colour));
                    x += half.y.max(1.0);
                }
            }
        }
        // Teleport (#575): a ghost of the mole where it'll appear, green if there's room,
        // with a dashed line down to where it will land.
        if w.effects.iter().any(|e| matches!(e, EffectSpec::Teleport)) {
            let r = f(self.world.rules.movement.radius);
            let blocked = (-1..=1).any(|i| {
                (-1..=1).any(|j| {
                    terrain.is_solid((cx + i as f32 * r) as i32, (cy + j as f32 * r) as i32)
                })
            });
            let c = if blocked {
                [1.0, 0.3, 0.25, 0.8]
            } else {
                [0.45, 1.0, 0.6, 0.8]
            };
            for k in 0..20 {
                let a = k as f32 / 20.0 * std::f32::consts::TAU;
                let p = Vec2::new(cx, cy) + Vec2::new(a.cos(), a.sin()) * (r + 4.0);
                out.push((p - Vec2::splat(1.0), Vec2::splat(2.0), c));
            }
            out.push((
                Vec2::new(cx, cy) - Vec2::splat(r * 0.7),
                Vec2::splat(r * 1.4),
                [c[0], c[1], c[2], 0.25],
            ));
            if !blocked {
                let ground = terrain
                    .first_solid_along(
                        tt_proto::IVec2::new(cx as i32, cy as i32),
                        tt_proto::IVec2::new(cx as i32, terrain.height() as i32),
                    )
                    .map_or(terrain.height() as f32, |h| h.before.y as f32);
                let mut y = cy + r + 6.0;
                while y < ground - 4.0 {
                    out.push((
                        Vec2::new(cx - 0.75, y),
                        Vec2::new(1.5, 4.0),
                        [c[0], c[1], c[2], 0.5],
                    ));
                    y += 9.0;
                }
            }
        }
        if let LaunchKind::AirStrike(a) = &w.launch {
            let n = a.count.max(1) as i32;
            for i in 0..n {
                let x = cx + f(a.spacing_px) * (2 * i - (n - 1)) as f32 / 2.0;
                let ground = terrain
                    .first_solid_along(
                        tt_proto::IVec2::new(x as i32, 0),
                        tt_proto::IVec2::new(x as i32, terrain.height() as i32),
                    )
                    .map_or(terrain.height() as f32, |h| h.before.y as f32);
                // A dashed drop line down to where it lands, and a mark there.
                let mut y = (cy - 240.0).max(0.0);
                while y < ground - 6.0 {
                    out.push((
                        Vec2::new(x - 1.0, y),
                        Vec2::new(2.0, 6.0),
                        [1.0, 0.85, 0.3, 0.8],
                    ));
                    y += 12.0;
                }
                out.push((
                    Vec2::new(x - 4.0, ground - 4.0),
                    Vec2::splat(8.0),
                    [1.0, 0.35, 0.2, 0.85],
                ));
            }
        }
        out
    }

    /// Drop a cursor weapon before it's used (#575): the team goes back to the weapon it
    /// held before, or the bazooka. `false` if there's no target being chosen.
    pub fn cancel_targeting(&mut self) -> bool {
        if self.input.cursor().is_none()
            || !self.local_human_active()
            || self.world.turn.phase != TurnPhase::Aim
            || self.world.turn.shots > 0
        {
            return false;
        }
        let Some(team) = self.world.turn.team else {
            return false;
        };
        let usable = |w: tt_proto::WeaponId| {
            self.world
                .weapon_status(&self.content, team, w)
                .is_some_and(|s| s.usable())
        };
        let cursor_weapon = |w: tt_proto::WeaponId| {
            self.content.weapons.get(w).is_some_and(|wp| {
                tt_ui::input::CursorMode::of(&wp.aim) != tt_ui::input::CursorMode::None
            })
        };
        let back = self
            .prev_weapon
            .iter()
            .find(|(t, _)| *t == team)
            .map(|(_, w)| *w)
            .filter(|w| usable(*w) && !cursor_weapon(*w))
            .or_else(|| self.content.weapons.id_of("bazooka").filter(|w| usable(*w)));
        match back {
            Some(weapon) => {
                self.input.push_command(Command::SelectWeapon { weapon });
                self.ui_sounds.push("ui/close");
                true
            }
            None => false,
        }
    }

    /// Left click at screen `pos`: confirm the targeting cursor there if the selected weapon
    /// uses one. Returns whether it did (otherwise the click is free for other uses).
    pub fn click_target(&mut self, screen: Vec2) -> bool {
        // The draft board (#716): a click takes the card under it.
        if self.world.turn.phase == TurnPhase::Draft {
            if self.local_draft_team().is_some() {
                if let Some(i) = self.draft_card_at(screen) {
                    self.draft_cursor = i;
                    self.draft_pick(i);
                }
            }
            return true;
        }
        // An open weapon wheel takes the click: it picks the slice pointed at (#522).
        if self.wheel.is_open() {
            self.wheel.point(screen, self.wheel_scale());
            self.wheel_pick();
            return true;
        }
        // An open weapon grid takes the click: a cell selects its weapon, as Enter does
        // (#345); a click elsewhere is used up.
        if self.grid.open {
            let scale = self.input.settings.hud_scale.clamp(1.0, 2.0);
            let vp = self.camera.camera.viewport;
            let entries = self.grid_entries();
            if let Some(tab) = self.grid.tab_at(&entries, vp, scale, screen) {
                if tab != self.grid.tab {
                    self.grid.tab = tab;
                    self.ui_sounds.push("ui/click");
                }
                return true;
            }
            let view = self.craft_view();
            if let Some(i) = self.grid.craft_at(&entries, &view, vp, scale, screen) {
                self.grid.craft_cursor = i;
                match self.grid.craft_selected(&view) {
                    tt_ui::weapon_grid::CraftOutcome::Craft(recipe) => {
                        self.input.push_command(Command::Craft { recipe })
                    }
                    tt_ui::weapon_grid::CraftOutcome::Refused(why) => self.refuse(why),
                    tt_ui::weapon_grid::CraftOutcome::None => {}
                }
                self.input.set_grid_open(self.grid.open);
                return true;
            }
            if let Some(c) = self.grid_cell_at(screen) {
                self.grid.cursor = c;
                let entries = self.grid_entries();
                match self
                    .grid
                    .highlighted(&entries)
                    .and_then(tt_ui::weapon_grid::refusal)
                {
                    Some(why) => self.refuse(why),
                    None => {
                        if let Some(weapon) = self.grid.handle(
                            UiAction::GridConfirm,
                            &entries,
                            self.world.turn.weapon,
                        ) {
                            self.input.push_command(Command::SelectWeapon { weapon });
                        }
                        self.input.set_grid_open(self.grid.open);
                    }
                }
            }
            return true;
        }
        let w = self.camera.render_camera().screen_to_world(screen);
        let ctx = Self::map_context(&self.world, &self.content);
        if ctx.cursor == CursorMode::None {
            return false;
        }
        self.input.click_target([w.x, w.y], &ctx);
        true
    }

    /// Drain this frame's key presses: queue sim commands, return presentation actions.
    pub fn ui_actions(&mut self) -> Vec<UiAction> {
        // The weapon draft (#716): the board takes the grid's keys while we pick.
        if self.world.turn.phase == TurnPhase::Draft {
            self.grid.open = false;
            self.wheel.close();
            let mine = self.local_draft_team().is_some();
            self.input.set_grid_open(mine);
            let ctx = Self::map_context(&self.world, &self.content);
            let mut actions = self.input.take_ui_actions(&ctx);
            if mine {
                let n = self.draft_cards();
                actions.retain(|a| match *a {
                    UiAction::GridMove(dx, dy) => {
                        if n > 0 {
                            let cols = tt_ui::hud::DRAFT_COLS.min(n) as i32;
                            let i = self.draft_cursor as i32 + i32::from(dx) + i32::from(dy) * cols;
                            let i = i.clamp(0, n as i32 - 1) as usize;
                            if i != self.draft_cursor {
                                self.draft_cursor = i;
                                self.ui_sounds.push("ui/hover");
                            }
                        }
                        false
                    }
                    UiAction::GridConfirm => {
                        self.draft_pick(self.draft_cursor);
                        false
                    }
                    UiAction::WeaponGrid | UiAction::GridClose | UiAction::Category(_) => false,
                    _ => true,
                });
            }
            return actions;
        }
        // The grid only makes sense while the local player may pick a weapon.
        let can_pick = self.world.active.is_some()
            && self.world.turn.phase == TurnPhase::Aim
            && self.world.turn.shots == 0;
        // Crafting (#609) is allowed in Ready, Aim and Retreat, so the pane may stay open on
        // its Craft tab after a shot.
        let can_craft = self.world.rules.craft.enabled
            && self.world.active.is_some()
            && matches!(
                self.world.turn.phase,
                TurnPhase::Ready { .. } | TurnPhase::Aim | TurnPhase::Retreat { .. }
            );
        self.grid.craft_on = self.world.rules.craft.enabled;
        if !(can_pick || (can_craft && self.grid.tab == tt_ui::weapon_grid::Tab::Craft)) {
            self.grid.open = false;
        }
        if !(can_pick && self.local_human_active()) {
            self.wheel.close();
        }
        self.input
            .set_grid_open(self.grid.open || self.wheel.is_open());
        let riding = self.world.active.is_some_and(|a| {
            self.world
                .worms
                .get(a.worm)
                .is_some_and(|w| w.motion.mode == tt_sim::worm::MovementMode::Riding)
        });
        self.input.set_riding(riding);
        let ctx = Self::map_context(&self.world, &self.content);
        let actions = self.input.take_ui_actions(&ctx);
        // Weapon keys that will do nothing say why (#253).
        if self.local_active_team().is_some() {
            let weapon_key = |a: &UiAction| {
                matches!(
                    a,
                    UiAction::WeaponGrid
                        | UiAction::Category(_)
                        | UiAction::PrevWeapon
                        | UiAction::NextWeapon
                        | UiAction::LastWeapon
                )
            };
            if !can_pick && self.world.turn.shots > 0 && actions.iter().any(weapon_key) {
                self.refuse("Can't change weapon after firing");
            }
            if can_pick && self.grid.open && actions.contains(&UiAction::GridConfirm) {
                let entries = self.grid_entries();
                if let Some(why) = self
                    .grid
                    .highlighted(&entries)
                    .and_then(tt_ui::weapon_grid::refusal)
                {
                    self.refuse(why);
                }
            }
        }
        // The weapon wheel (#522): its key opens and closes it; while open, the grid's keys
        // drive it (arrows point, Enter picks, Esc closes).
        let mut actions = actions;
        if can_pick && self.local_human_active() {
            let screen = self.camera.camera.viewport / 2.0;
            actions.retain(|a| match *a {
                UiAction::WeaponWheel => {
                    self.toggle_wheel(self.point.mouse.unwrap_or(screen));
                    false
                }
                UiAction::GridConfirm if self.wheel.is_open() => {
                    self.wheel_pick();
                    false
                }
                UiAction::GridClose if self.wheel.is_open() => {
                    self.wheel.close();
                    false
                }
                UiAction::GridMove(dx, dy) if self.wheel.is_open() => {
                    self.wheel
                        .steer(Some(Vec2::new(f32::from(dx), -f32::from(dy))));
                    false
                }
                _ => true,
            });
        }
        // The Craft tab takes its own keys first (#609).
        if can_craft && self.local_human_active() {
            let view = self.craft_view();
            let entries = self.grid_entries();
            let was_open = self.grid.open;
            actions.retain(|a| {
                use tt_ui::weapon_grid::{CraftOutcome, Tab};
                let craft_tab = self.grid.open && self.grid.tab == Tab::Craft;
                match *a {
                    UiAction::CraftPane | UiAction::GridTab(_) => {
                        let before = self.grid.tab;
                        self.grid.handle(*a, &entries, self.world.turn.weapon);
                        if self.grid.tab != before {
                            self.ui_sounds.push("ui/hover");
                        }
                        false
                    }
                    UiAction::GridClose if craft_tab => {
                        self.grid.open = false;
                        false
                    }
                    UiAction::GridMove(..) | UiAction::GridConfirm if craft_tab => {
                        let before = self.grid.craft_cursor;
                        match self.grid.handle_craft(*a, &view) {
                            CraftOutcome::Craft(recipe) => {
                                self.input.push_command(Command::Craft { recipe })
                            }
                            CraftOutcome::Refused(why) => self.refuse(why),
                            CraftOutcome::None => {
                                if self.grid.craft_cursor != before {
                                    self.ui_sounds.push("ui/hover");
                                }
                            }
                        }
                        false
                    }
                    _ => true,
                }
            });
            if self.grid.open != was_open {
                self.ui_sounds.push(if self.grid.open {
                    "ui/open"
                } else {
                    "ui/close"
                });
            }
            self.input
                .set_grid_open(self.grid.open || self.wheel.is_open());
        } else if actions.contains(&UiAction::CraftPane) && self.local_active_team().is_some() {
            self.refuse(if self.world.rules.craft.enabled {
                "Can't craft now"
            } else {
                "No crafting in this match"
            });
        }
        if can_pick {
            let entries = self.grid_entries();
            for a in &actions {
                if let Some(weapon) = self.grid.handle(*a, &entries, self.world.turn.weapon) {
                    self.input.push_command(Command::SelectWeapon { weapon });
                }
                if let UiAction::AssignSlot(i) = a {
                    self.assign_slot(*i);
                }
                // Swap back to the weapon held before this one (#501).
                if *a == UiAction::LastWeapon {
                    let team = self.world.turn.team;
                    let before = self
                        .prev_weapon
                        .iter()
                        .find(|(t, _)| Some(*t) == team)
                        .map(|(_, w)| *w);
                    let usable = |w: tt_proto::WeaponId| {
                        team.and_then(|t| self.world.weapon_status(&self.content, t, w))
                            .is_some_and(|s| s.usable())
                    };
                    match before.filter(|w| usable(*w)) {
                        Some(weapon) => self.input.push_command(Command::SelectWeapon { weapon }),
                        None => self.refuse("No weapon to swap back to"),
                    }
                }
            }
            self.input
                .set_grid_open(self.grid.open || self.wheel.is_open());
        }
        for a in &actions {
            // X under `moleSelect: Manual`: switch to the next living teammate before moving.
            if *a == UiAction::CycleOwnWorms
                && self.world.rules.worm_select == tt_sim::WormSelect::Manual
                && self.world.turn.phase == TurnPhase::Aim
                && !self.world.turn.worm_committed
            {
                if let Some(next) = self.next_own_worm() {
                    self.input.push_command(Command::SelectWorm { worm: next });
                    self.ui_sounds.push("ui/select");
                }
            }
            // Esc pauses; quitting takes a second key (§11.4, #258).
            if *a == UiAction::Pause && !self.is_over() {
                self.pause();
            }
            // Keyboard zoom (#260): changes the zoom, not who the camera follows.
            if matches!(a, UiAction::ZoomIn | UiAction::ZoomOut) {
                let k = if *a == UiAction::ZoomIn { 1.25 } else { 0.8 };
                let (lo, hi) = self.camera.zoom_limits;
                self.map_view = None;
                self.fit_zoom_from = None;
                self.camera.target_zoom = (self.camera.target_zoom * k).clamp(lo, hi);
            }
            if *a == UiAction::MapView {
                match self.map_view.take() {
                    Some(z) => self.camera.target_zoom = z,
                    None => {
                        self.map_view = Some(self.camera.target_zoom);
                        self.camera.target_zoom = self.whole_map_zoom();
                    }
                }
            }
            if *a == UiAction::Help {
                self.help = !self.help;
            }
            if *a == UiAction::Emote {
                self.emote();
            }
            if *a == UiAction::NextTarget {
                self.next_target();
            }
            if *a == UiAction::ToggleTrajectory {
                if self.trajectory_allowed() {
                    self.trajectory_on = !self.trajectory_on;
                } else {
                    self.refuse("The trajectory hint is off in this scheme");
                }
            }
            if *a == UiAction::Bookmark {
                self.bookmarks.push(self.world.tick);
                self.toast = Some((format!("Bookmark at tick {}", self.world.tick), self.time));
                self.refused = false;
            }
            if *a == UiAction::CenterCamera {
                self.camera.release();
                if let Some(w) = self.world.active.and_then(|a| self.world.worms.get(a.worm)) {
                    let p = w.pos;
                    let f = tt_render::scene::to_f32;
                    self.camera.camera.center = Vec2::new(f(p.x), f(p.y));
                }
            }
        }
        actions
    }

    /// The next living, unfrozen worm of the turn's team after the current one.
    fn next_own_worm(&self) -> Option<tt_proto::WormId> {
        let team = self.world.turn.team?;
        let worms = &self.world.teams.get(team.0 as usize)?.worms;
        let cur = self.world.turn.worm?;
        let i = worms.iter().position(|&w| w == cur)?;
        (1..worms.len())
            .map(|k| worms[(i + k) % worms.len()])
            .find(|&w| {
                self.world
                    .worms
                    .get(w)
                    .is_some_and(|x| x.is_alive() && x.frozen_turns == 0)
            })
    }

    /// What the weapon grid lists for the team whose turn it is: every non-`Fragment`
    /// weapon with the sim's ammo and delay lock ([`World::weapon_status`]).
    /// The key of the quick slot weapon `id` is pinned to, if any (#501).
    fn slot_key(&self, id: &str) -> Option<String> {
        use tt_ui::input::Action;
        let s = &self.input.settings;
        let i = s
            .quick_slots
            .iter()
            .position(|w| w.as_deref() == Some(id))?;
        let keys = s.bindings.0.get(&Action::QuickSlot(i as u8))?;
        keys.iter()
            .find(|k| !k.0.starts_with("Pad"))
            .map(|k| k.0.clone())
    }

    /// Pin the grid's highlighted weapon to quick slot `slot` and save it (#501); a weapon
    /// already on another slot moves.
    fn assign_slot(&mut self, slot: u8) {
        let entries = self.grid_entries();
        let Some(e) = self.grid.highlighted(&entries) else {
            return;
        };
        let Some(id) = self.content.weapons.get(e.weapon).map(|w| w.id.clone()) else {
            return;
        };
        let slots = &mut self.input.settings.quick_slots;
        if slots.len() <= slot as usize {
            slots.resize(slot as usize + 1, None);
        }
        for s in slots.iter_mut() {
            if s.as_deref() == Some(id.as_str()) {
                *s = None;
            }
        }
        slots[slot as usize] = Some(id.clone());
        save_settings(&self.input.settings);
        let key = self.slot_key(&id).unwrap_or_default();
        self.toast = Some((format!("{key}: {}", e.name), self.time));
        self.refused = false;
        self.ui_sounds.push("ui/select");
    }

    pub fn grid_entries(&self) -> Vec<tt_ui::weapon_grid::GridEntry> {
        let Some(team) = self.world.turn.team else {
            return Vec::new();
        };
        let mut keys = tt_ui::hud::KeyHints::from_bindings(&self.input.settings.bindings);
        keys.mouse = self.input.settings.pointer_aim;
        self.content
            .weapons
            .iter()
            // Fragments are never chosen; vehicle weapons are cycled with R while riding;
            // call-ins the match can't use are hidden (#339).
            .filter(|(id, w)| {
                !w.tags.contains(&tt_content::weapon::Tag::Fragment)
                    && !w.tags.contains(&tt_content::weapon::Tag::VehicleOnly)
                    && (!matches!(w.launch, tt_content::weapon::LaunchKind::VehicleEntry(_))
                        || self.world.rules.crates.vehicle_calls.contains(id))
                    // A leader's special shows only for the team holding it (#715).
                    && (!w.tags.contains(&tt_content::weapon::Tag::Leader)
                        || self.world.special_rounds(team, *id) > 0)
            })
            .filter_map(|(id, w)| {
                let st = self.world.weapon_status(&self.content, team, id)?;
                Some(tt_ui::weapon_grid::GridEntry {
                    weapon: id,
                    name: w.name.clone(),
                    category: w.category,
                    ammo: st.ammo,
                    locked_rounds: st.locked_rounds,
                    description: tt_ui::weapon_grid::description(&self.strings, &w.id),
                    icon: w.icon.clone(),
                    slot: self.slot_key(&w.id),
                    how: tt_ui::weapon_grid::how_to(w, &keys),
                    leader_only: self.leader_only(team, id),
                })
            })
            .collect()
    }

    /// What the weapon pane's Craft tab shows (#609): the turn's team's materials and every
    /// recipe the match allows, each with why it can't be crafted now, if it can't.
    pub fn craft_view(&self) -> tt_ui::weapon_grid::CraftView {
        use tt_content::craft::{RecipeBoon, RecipeOutput};
        use tt_sim::crafting::RecipeStatus;
        use tt_ui::weapon_grid::{CraftEntry, CraftInput, CraftView, PouchItem};
        let Some(team) = self
            .world
            .turn
            .team
            .filter(|_| self.world.rules.craft.enabled)
        else {
            return CraftView::default();
        };
        let craft = &self.content.craft;
        let kind = |k: tt_proto::SalvageId| craft.salvage.get(k.0 as usize);
        let weapon_icon = |id: &str| {
            self.content
                .weapons
                .id_of(id)
                .and_then(|w| self.content.weapons.get(w))
                .map_or_else(|| "crate/utility".to_string(), |w| w.icon.clone())
        };
        let pouch = craft
            .salvage
            .iter()
            .enumerate()
            .map(|(i, s)| PouchItem {
                icon: s.icon.clone(),
                name: s.name.clone(),
                count: self.world.salvage_of(team, tt_proto::SalvageId(i as u16)),
            })
            .collect();
        let entries = craft
            .recipes
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                let id = tt_proto::RecipeId(i as u16);
                let status = self.world.recipe_status(&self.content, team, id);
                if status == RecipeStatus::Barred || status == RecipeStatus::Off {
                    return None;
                }
                let (output, icon) = match &r.output {
                    RecipeOutput::Ammo { weapon, count } => {
                        let w = self.content.weapons.get(*weapon);
                        let name = w.map_or("weapon", |w| w.name.as_str());
                        // "Dynamite x1", not "Dynamite +1 Dynamite".
                        let same = r.name.to_lowercase().contains(&name.to_lowercase());
                        (
                            if same {
                                format!("x{count}")
                            } else {
                                format!("x{count} {name}")
                            },
                            w.map_or_else(|| "crate/weapon".to_string(), |w| w.icon.clone()),
                        )
                    }
                    RecipeOutput::Heal { hp } => {
                        (format!("heals {hp} HP"), weapon_icon("health_boost"))
                    }
                    RecipeOutput::Shield { percent, turns } => (
                        format!(
                            "{percent}% damage, {turns} turn{}",
                            if *turns == 1 { "" } else { "s" }
                        ),
                        weapon_icon("team_shield"),
                    ),
                    RecipeOutput::Boon { boon } => match boon {
                        RecipeBoon::CrateSpy => {
                            ("see inside crates".to_string(), weapon_icon("crate_spy"))
                        }
                        RecipeBoon::ExtraTime => (
                            format!("+{} s this turn", tt_proto::EXTRA_TIME_S),
                            "crate/utility".to_string(),
                        ),
                    },
                    // #693: what the mod does to the next shot.
                    RecipeOutput::Mod { kind: m } => {
                        (mod_line(*m).to_string(), mod_icon(*m).to_string())
                    }
                    RecipeOutput::Salvage { kind: k, count } => (
                        format!(
                            "x{count} {}",
                            kind(*k).map_or("material", |s| s.name.as_str())
                        ),
                        kind(*k).map_or_else(|| "crate/utility".to_string(), |s| s.icon.clone()),
                    ),
                };
                let inputs: Vec<CraftInput> = self
                    .world
                    .recipe_cost(team, r)
                    .iter()
                    .map(|(k, n)| CraftInput {
                        icon: kind(*k).map_or_else(String::new, |s| s.icon.clone()),
                        name: kind(*k).map_or_else(String::new, |s| s.name.clone()),
                        need: *n,
                        have: self.world.salvage_of(team, *k),
                    })
                    .collect();
                let refusal = match status {
                    RecipeStatus::Ready => None,
                    RecipeStatus::NotNow => Some("not now".to_string()),
                    RecipeStatus::Spent => Some("no more crafting this turn".to_string()),
                    RecipeStatus::Loaded => Some("a mod is already loaded".to_string()),
                    _ => Some(format!(
                        "needs {}",
                        inputs
                            .iter()
                            .filter(|i| i.have < u16::from(i.need))
                            .map(|i| format!("{} more {}", u16::from(i.need) - i.have, i.name))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )),
                };
                Some(CraftEntry {
                    recipe: id,
                    name: r.name.clone(),
                    output,
                    icon,
                    inputs,
                    refusal,
                })
            })
            .collect();
        CraftView { entries, pouch }
    }

    /// What audio needs from this match: weapon fire cues (by `WeaponId`) and worm → team.
    pub fn audio_context(&self) -> &tt_audio::Context {
        &self.audio_ctx
    }

    /// Whether the map has lava, so the lava glow scan is worth running (#166). A coarse
    /// whole-map check at the start and, while there is none, once a second (eruptions and
    /// lava bombs add it later).
    pub fn has_lava(&mut self) -> bool {
        if self.lava.0 {
            return true;
        }
        if self.time >= self.lava.1 {
            self.lava = (map_has_lava(&self.world.terrain), self.time + 1.0);
        }
        self.lava.0
    }

    /// How enclosed the view is (#651), 0 under open sky to 1 deep in a cave: of 16 rays
    /// out from the listener, the share that meet solid ground within [`ENCLOSE_REACH`]
    /// px, rays upward counting double (a roof makes a cave). About 600 terrain reads.
    pub fn enclosure(&self) -> f32 {
        let c = self.listener().center;
        let t = &self.world.terrain;
        let water = tt_terrain::materials::WATER;
        let lava = tt_terrain::materials::LAVA;
        let solid = |x: f32, y: f32| {
            let m = t.material_at(x as i32, y as i32);
            m.0 != 0 && m != water && m != lava
        };
        if solid(c[0], c[1]) {
            return 1.0;
        }
        let (mut hit, mut all) = (0.0f32, 0.0f32);
        for k in 0..16 {
            let a = k as f32 * std::f32::consts::TAU / 16.0;
            let (dx, dy) = (a.cos(), a.sin());
            // Screen y grows downward: up is −y.
            let w = if dy < -0.3 { 2.0 } else { 1.0 };
            all += w;
            let mut d = 6.0;
            while d <= ENCLOSE_REACH {
                if solid(c[0] + dx * d, c[1] + dy * d) {
                    hit += w;
                    break;
                }
                d += 8.0;
            }
        }
        // Half the rays blocked is a hollow, not yet a cave.
        ((hit / all - 0.45) / 0.5).clamp(0.0, 1.0)
    }

    /// How intense the music should be (#650): the tension layer through a turn's last
    /// ten seconds and the round's last minute, the dread layer in sudden death, nothing
    /// once the match is over.
    pub fn music_intensity(&self) -> tt_audio::Intensity {
        use tt_render::scene::RoundClock;
        if self.is_over() {
            return tt_audio::Intensity::default();
        }
        let clock = RoundClock::of(&self.world);
        // The turn's last ten seconds, coming in over four.
        let turn = if matches!(self.world.turn.phase, TurnPhase::Aim | TurnPhase::Charge) {
            let left = self.world.turn.turn_ticks_left as f32 / TICKS_PER_SECOND as f32;
            ((10.0 - left) / 4.0).clamp(0.0, 1.0)
        } else {
            0.0
        };
        // The round's last minute, held a little under the turn's.
        let round = match clock {
            Some(RoundClock::Seconds(s)) => ((60.0 - s) / 5.0).clamp(0.0, 1.0) * 0.7,
            Some(RoundClock::Next) => 0.7,
            _ => 0.0,
        };
        tt_audio::Intensity {
            tension: turn.max(round),
            dread: matches!(clock, Some(RoundClock::On)),
        }
    }

    /// The sounds that follow live things this frame (#514): rockets and smoking shells in
    /// flight, falling bombs and meteors (a whistle that drops as they fall), lit fuses on
    /// charges at rest, walking bombs walking or flying, lit jetpacks in the air, and ridden
    /// vehicles' engines (revving with speed). None while paused or after the match.
    pub fn loop_sources(&self) -> Vec<tt_audio::LoopSource> {
        use tt_content::vehicle::Movement;
        use tt_content::weapon::LaunchKind;
        use tt_sim::worm::{MovementMode, Tool};
        let mut out = Vec::new();
        if self.paused || self.is_over() {
            return out;
        }
        let f = tt_render::scene::to_f32;
        let at = |p: tt_proto::Vec2Fx| [f(p.x), f(p.y)];
        // Velocities are px per tick; the mixer wants px per second.
        let per_s = |v: tt_proto::Vec2Fx| [f(v.x) * 60.0, f(v.y) * 60.0];
        let key = |tag: u64, index: u32| (tag << 32) | index as u64;
        for (id, p) in self.world.projectiles.iter() {
            let Some(w) = self.content.weapons.get(p.weapon) else {
                continue;
            };
            let k = key(1, id.0.index);
            let src = |cue, rate, gain_db| tt_audio::LoopSource {
                key: k,
                cue,
                pos: at(p.pos),
                vel: per_s(p.vel),
                rate,
                gain_db,
            };
            let falling = (p.weather || matches!(w.launch, LaunchKind::AirStrike(_)))
                && p.vel.y > tt_proto::Fx::ZERO;
            if let Some(walker) = &p.walker {
                if walker.flight.is_some() {
                    out.push(src("loop/flight", 1.0, -4.0));
                } else if walker.grounded {
                    out.push(src("loop/walker", 1.0, -6.0));
                }
            } else if p.fuse_ticks.is_some() && (p.resting || p.stuck || p.placed) {
                out.push(src("loop/fuse", 1.0, -8.0));
            } else if falling {
                // The whistle drops as it falls.
                let t = (p.age_ticks as f32 / 90.0).min(1.0);
                out.push(src("loop/whistle", 1.3 - 0.45 * t, -8.0));
            } else if !p.resting
                && w.launch.projectile_spec().and_then(|s| s.trail.as_deref()) == Some("smoke")
            {
                out.push(src("loop/rocket", 1.0, -6.0));
            }
        }
        for (id, w) in self.world.worms.iter() {
            let lit = matches!(w.motion.tool, Tool::Jetpack { fuel, .. } if fuel > 0);
            if lit && w.motion.mode != MovementMode::Walk {
                out.push(tt_audio::LoopSource {
                    key: key(2, id.0.index),
                    cue: "loop/jetpack",
                    pos: at(w.pos),
                    vel: per_s(w.vel),
                    rate: 1.0,
                    gain_db: -6.0,
                });
            }
        }
        for (id, v) in self.world.vehicles.iter() {
            if v.rider.is_none() {
                continue;
            }
            let Some(kind) = self.content.vehicles.get(v.kind.0 as usize) else {
                continue;
            };
            let cue = match kind.movement {
                Movement::Tracked { .. } => "loop/tank",
                Movement::Rotor { .. } => "loop/rotor",
                Movement::Hover { .. } => "loop/hover",
                Movement::Walker { .. } => "loop/mech",
                Movement::Submarine { .. } => "loop/sub",
                Movement::Burrow { .. } => "loop/drill",
            };
            // Revs up with speed: idle at 0.85, up to 1.25 at 2 px/tick.
            let speed = f(v.vel.length()).min(2.0);
            out.push(tt_audio::LoopSource {
                key: key(3, id.0.index),
                cue,
                pos: at(v.pos),
                vel: per_s(v.vel),
                rate: 0.85 + 0.2 * speed,
                gain_db: -7.0,
            });
        }
        if let Some((pos, until, level)) = self.pour {
            if self.time < until {
                out.push(tt_audio::LoopSource {
                    key: key(4, 0),
                    cue: "loop/pour",
                    pos,
                    vel: [0.0, 0.0],
                    rate: 0.9 + 0.2 * level,
                    gain_db: -16.0 + 12.0 * level,
                });
            }
        }
        // A tool digging (#669): the pneumatic drill hammers, the blowtorch roars.
        if let Some(d) = self.world.turn.dig {
            if let Some(w) = self.world.worms.get(d.worm) {
                let down = d.dir.y > tt_fixed::Fx::from_ratio(9, 10);
                out.push(tt_audio::LoopSource {
                    key: key(6, d.worm.0.index),
                    cue: if down { "loop/hammer" } else { "loop/torch" },
                    pos: at(w.pos),
                    vel: [0.0, 0.0],
                    rate: 1.0,
                    gain_db: -3.0,
                });
            }
        }
        // Strike planes' engines (#662), where they're drawn, Doppler and all.
        for (i, (from, vel, born)) in self.planes.iter().enumerate() {
            let age = (self.time - born) as f32;
            if age > tt_render::scene::PLANE_S {
                continue;
            }
            out.push(tt_audio::LoopSource {
                key: key(5, i as u32),
                cue: "loop/plane",
                pos: [from[0] + vel[0] * age, from[1] + vel[1] * age],
                vel: *vel,
                rate: 1.0,
                gain_db: -2.0,
            });
        }
        out
    }

    /// The camera as audio's listener.
    pub fn listener(&self) -> tt_audio::Listener {
        let c = self.camera.camera;
        let half = c.viewport / (2.0 * c.zoom);
        tt_audio::Listener {
            center: c.center.to_array(),
            half_extent: half.to_array(),
        }
    }

    /// Interpolation factor between the two snapshots (§4.1).
    pub fn alpha(&self) -> f32 {
        (self.accumulator / STEP_S).clamp(0.0, 1.0) as f32
    }

    /// The active worm is this machine's human player's: not an AI's, not a remote
    /// player's (#157, #411).
    fn local_human_active(&self) -> bool {
        self.world.active.is_some_and(|a| {
            !self.ai.iter().any(|(p, _)| *p == a.player) && self.client.slots().contains(&a.player)
        })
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
        // Only the local human's own worm is predicted: not an AI's, not a remote player's
        // (#157).
        if !self.local_human_active() || self.world.active.is_none_or(|a| a.worm != active.worm) {
            return Echo::default();
        }
        let Some(w) = cur.worms.iter().find(|w| w.id == active.worm) else {
            return Echo::default();
        };
        let (lo, hi) = active.aim_range;
        Echo {
            aim_deg: Some(held.predicted_aim(w.aim_deg, self.alpha(), 1.0, lo, hi)),
            facing: Some(held.predicted_facing(w.facing as i32) as f32),
        }
    }

    /// The team this machine's human is drafting for now (#716), if it's their pick.
    fn local_draft_team(&self) -> Option<tt_proto::TeamId> {
        if self.world.turn.phase != TurnPhase::Draft {
            return None;
        }
        let team = self.world.turn.draft.as_ref()?.picking()?;
        self.local_human_team(team).then_some(team)
    }

    /// Cards on the draft board (#716).
    fn draft_cards(&self) -> usize {
        self.world.turn.draft.as_ref().map_or(0, |d| d.pool.len())
    }

    /// The draft card under screen `pos` (#716), laid out as the HUD draws it.
    fn draft_card_at(&self, screen: Vec2) -> Option<usize> {
        let vp = self.camera.camera.viewport;
        let u = (vp.y / 1080.0).max(0.5) * self.input.settings.hud_scale.clamp(1.0, 2.0);
        tt_ui::hud::draft_card_at(vp, u, self.draft_cards(), screen)
    }

    /// Take draft card `i` (#716): an ordinary `SelectWeapon` through the lockstep.
    fn draft_pick(&mut self, i: usize) {
        let Some(d) = &self.world.turn.draft else {
            return;
        };
        match (d.pool.get(i), d.taken.get(i)) {
            (Some(&weapon), Some(None)) => {
                self.input.push_command(Command::SelectWeapon { weapon });
                self.ui_sounds.push("ui/click");
            }
            (Some(_), Some(Some(_))) => self.refuse("Already taken"),
            _ => {}
        }
    }

    /// Lay out this frame's HUD into `self.hud.1`.
    pub fn build_hud(&mut self) {
        // The draft board's highlight (#716), kept on a free card.
        self.hud.0.pointer = self.point.mouse;
        self.hud.0.draft_cursor = None;
        if self.local_draft_team().is_some() {
            if let Some(d) = &self.world.turn.draft {
                let n = d.pool.len();
                if d.taken.get(self.draft_cursor).is_some_and(|t| t.is_some()) {
                    if let Some(i) = (0..n)
                        .map(|k| (self.draft_cursor + k) % n)
                        .find(|&k| d.taken[k].is_none())
                    {
                        self.draft_cursor = i;
                    }
                }
                self.hud.0.draft_cursor = Some(self.draft_cursor.min(n.saturating_sub(1)));
            }
        }
        self.hud.0.others_turn = self.world.active.is_some() && !self.local_human_active();
        // A new turn: announce whose it is, and say so when it isn't ours to play (#250).
        let started = self.frame_events.iter().rev().find_map(|e| match e {
            tt_proto::SimEvent::TurnStarted { team, worm } => Some((*team, *worm)),
            _ => None,
        });
        if let Some((team, worm)) = started {
            let player = self
                .header
                .players
                .iter()
                .position(|p| p.team == team)
                .map(|i| tt_proto::PlayerId(i as u8));
            let who = match player {
                Some(p) if self.ai.iter().any(|(a, _)| *a == p) => Some("AI"),
                Some(p) if !self.client.slots().contains(&p) => Some("remote"),
                _ => None,
            };
            let (state, _) = &mut self.hud;
            state.announce_turn(&self.snapshots.1, team.0, worm, who, self.time as f32);
        }
        let content = &self.content;
        let weapon_name = |w: tt_proto::WeaponId| {
            content
                .weapons
                .get(w)
                .map_or_else(|| String::from("weapon"), |w| w.name.clone())
        };
        let mut keys = tt_ui::hud::KeyHints::from_bindings(&self.input.settings.bindings);
        keys.mouse = self.input.settings.pointer_aim;
        self.hud.0.set_keys(keys);
        self.hud.0.fine_aim = self.input.held_buttons().contains(tt_proto::Buttons::FINE);
        self.hud.0.on_events(
            &self.frame_events,
            &self.snapshots.1,
            self.time as f32,
            &weapon_name,
        );
        let echo = self.echo();
        let camera = self.camera.render_camera();
        // While it slides away the pane still draws, so it keeps its contents.
        let (entries, craft) = if self.grid.visible() {
            (self.grid_entries(), self.craft_view())
        } else {
            (Vec::new(), Default::default())
        };
        let arc = self.trajectory();
        let preview = self.cursor_preview();
        // The impact flash (#590), first, so the HUD draws over it; faded by the player's
        // shake setting.
        let age = self.time - self.flash.0;
        let flash = (0.0..FLASH_S).contains(&age).then(|| {
            self.flash.1
                * (1.0 - (age / FLASH_S) as f32)
                * self.input.settings.shake.clamp(0.0, 1.0)
        });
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
            tt_ui::hud::HudStyle {
                scale: self.input.settings.hud_scale.clamp(1.0, 2.0),
                graphics: self.graphics,
                health: self.input.settings.health_display,
            },
        );
        // The match's modifiers (#532): reels as it opens, then a badge (off while the
        // weapon pane covers the corner).
        self.reel.draw(
            batch,
            camera.viewport,
            self.input.settings.hud_scale.clamp(1.0, 2.0),
            self.time as f32,
            self.grid.visible(),
            self.help || self.paused,
        );
        if let Some(a) = flash {
            batch.items.insert(
                0,
                tt_render::hud::HudItem::Rect {
                    min: Vec2::ZERO,
                    size: camera.viewport,
                    color: [1.0, 0.94, 0.82, a],
                },
            );
        }
        // Cursor weapon preview (#262): paint footprint or strike drop lines.
        for (min, size, c) in &preview {
            let a = camera.world_to_screen(*min);
            let b = camera.world_to_screen(*min + *size);
            batch.rect(a, (b - a).max(Vec2::splat(2.0)), *c);
        }
        // Trajectory hint (#257): dotted, white over dark, every 3rd tick of the arc.
        for p in arc.iter().step_by(3) {
            let at = camera.world_to_screen(*p);
            batch.rect(
                at - Vec2::splat(2.5),
                Vec2::splat(5.0),
                [0.0, 0.0, 0.0, 0.5],
            );
            batch.rect(
                at - Vec2::splat(1.5),
                Vec2::splat(3.0),
                [1.0, 1.0, 1.0, 0.9],
            );
        }
        self.grid.draw(
            batch,
            &entries,
            Some(&craft),
            self.world.turn.weapon,
            camera.viewport,
            self.input.settings.hud_scale.clamp(1.0, 2.0),
        );
        let wheel_scale =
            (self.input.settings.hud_scale.clamp(1.0, 2.0) * camera.viewport.y / 1080.0).max(0.5);
        self.wheel.draw(batch, camera.viewport, wheel_scale);
        if let Some([x, y]) = self.input.cursor() {
            tt_ui::hud::target_cursor(
                batch,
                &camera,
                Vec2::new(x, y),
                self.time as f32,
                tt_ui::hud::HudStyle {
                    scale: self.input.settings.hud_scale.clamp(1.0, 2.0),
                    graphics: self.graphics,
                    health: self.input.settings.health_display,
                },
            );
        }
    }

    /// Time in seconds since start (animation clock).
    pub fn time(&self) -> f32 {
        self.time as f32
    }

    /// Frame parameters for the renderer.
    pub fn frame_params(&self) -> tt_render::FrameParams {
        let f = tt_render::scene::to_f32;
        tt_render::FrameParams {
            camera: self.camera.render_camera(),
            time: self.time as f32,
            water_level: Some(f(self.world.terrain.water_level)),
            roll: self.camera.roll,
            ..Default::default()
        }
    }
}

/// The reels and badge for the match's modifiers (#532), read from its scheme.
fn modifier_reel(content: &Content) -> tt_ui::modifiers::ModifierReel {
    let mut r = tt_ui::modifiers::ModifierReel::default();
    let ids = content
        .scheme
        .as_ref()
        .map(|s| s.def.modifiers.clone())
        .unwrap_or_default();
    let active = ids
        .iter()
        .map(|id| match content.modifiers.get(id) {
            Some(m) => tt_ui::modifiers::Shown {
                name: m.name.clone(),
                description: m.description.clone(),
            },
            // A modifier this build doesn't know (it came in a header): its id.
            None => tt_ui::modifiers::Shown {
                name: id.clone(),
                description: String::new(),
            },
        })
        .collect();
    r.set(
        active,
        content.modifiers.values().map(|m| m.name.clone()).collect(),
    );
    r
}

/// Which peer plays which players: the local client is `PeerId(1)`, remote peers follow.
type PeerSlots = std::collections::BTreeMap<PeerId, Vec<PlayerId>>;

/// The match a host sets up from `cfg` (§12.5): the header every peer builds its world
/// from, which peer plays which players (the local client `PeerId(1)` the first teams,
/// each remote peer one of the last), and how many teams are remote. Shared by a first
/// match and a rematch (#668), so a rematch's peers are the ones already connected.
fn host_setup(cfg: &MatchConfig, base: &Content) -> anyhow::Result<(ReplayHeader, PeerSlots, u8)> {
    let mods = cfg.modifiers.ids(base, cfg.seed);
    let content = base
        .for_preset_with(&cfg.scheme, &mods)
        .map_err(|e| anyhow::anyhow!("scheme {:?} with {mods:?}: {e}", cfg.scheme))?;
    let (seed, size) = (cfg.seed, cfg.size);
    // Map type and theme: the command line, else the scheme's map section.
    let scheme_map = content.scheme.as_ref().map(|s| &s.def.map);
    let pick = |arg: &Option<String>, from_scheme: Option<&String>, default: &str| {
        arg.clone()
            .or_else(|| from_scheme.filter(|s| !s.is_empty()).cloned())
            .unwrap_or_else(|| default.into())
    };
    let map = MapParams {
        map_type: MapTypeId(pick(
            &cfg.map_type,
            scheme_map.map(|m| &m.map_type),
            "wildlands",
        )),
        theme: ThemeId(pick(&cfg.theme, scheme_map.map(|m| &m.theme), "grassland")),
        size,
        seed,
        water_level: tt_proto::Fx::from_ratio(1, 10),
        cavern: false,
        // Mines and barrels from the scheme (§9.3).
        object_density: content
            .scheme
            .as_ref()
            .and_then(|s| tt_content::fixed::decimal_to_fx(s.def.map.object_density).ok())
            .unwrap_or(tt_proto::Fx::ZERO),
        bridges: 0,
        custom: Default::default(),
    };
    // `--map <id>` may name an imported map (content/maps/).
    let map = content.resolve_map(map);
    let teams = cfg.teams.clamp(2, 8);
    let mut header = ReplayHeader::new(
        &content,
        seed,
        (0..teams)
            .map(|t| PlayerInfo {
                name: format!("Player {}", t + 1),
                team: TeamId(t),
            })
            .collect(),
    );
    header.map_params = Some(map.clone());
    header.debug_input = cfg.debug_carve;
    // Remote players (if hosting) take the last teams, one peer each, after the local
    // client's PeerId(1).
    let remote = match cfg.net {
        NetMode::Host { remote, .. } => remote.min(teams - 1),
        _ => 0,
    };
    let local_teams = teams - remote;
    let mut peers: std::collections::BTreeMap<PeerId, Vec<PlayerId>> =
        [(PeerId(1), (0..local_teams).map(PlayerId).collect())].into();
    for (i, t) in (local_teams..teams).enumerate() {
        peers.insert(PeerId(2 + i as u16), vec![PlayerId(t)]);
    }
    Ok((header, peers, remote))
}

/// The host's session for a match set up by [`host_setup`]. Host-and-play goes through
/// the full session (§12.5): a host and one local client owning every local slot.
fn host_session_config(
    header: &ReplayHeader,
    peers: PeerSlots,
    manifest: Manifest,
) -> SessionConfig {
    SessionConfig {
        authority: AuthorityConfig::new(header.players.len(), peers),
        manifest,
        setup: encode_setup(header),
        checksum_interval: CHECKSUM_INTERVAL,
        expected_checksum: None,
        countdown_ms: 0,
    }
}

/// What a joined player's end screen says instead of offering a rematch (#668).
pub const WAIT_FOR_HOST: &str = "Waiting for the host to start a rematch";

/// How long hosting waits for its players, and joining for the host to start.
const JOIN_WAIT: std::time::Duration = std::time::Duration::from_secs(600);

/// A match waiting on its session handshake (§12.5): for remote players to join, or for
/// the host to start. [`Pending::poll`] advances it without blocking, so the browser can
/// call it once a frame (#401); [`Game::new_with`] loops on it.
pub struct Pending {
    cfg: MatchConfig,
    viewport: Vec2,
    base: Content,
    /// The host, when this machine hosts.
    session: Option<Session<Link>>,
    /// This machine's client (taken when the match starts).
    client: Option<SessionClient<Link>>,
    /// The match built from the host's setup.
    built: Option<(ReplayHeader, Content, World)>,
    t0: web_time::Instant,
    /// Zero: a local match (no waiting, a bounded number of rounds).
    wait: std::time::Duration,
    rounds: u32,
    /// Hosting: the team count the world must have.
    teams: Option<u8>,
    /// The browser's WebRTC signalling (#401).
    #[cfg(target_arch = "wasm32")]
    browser: Option<BrowserNet>,
}

impl Pending {
    fn new(
        cfg: &MatchConfig,
        viewport: Vec2,
        base: Content,
        session: Option<Session<Link>>,
        client: Option<SessionClient<Link>>,
        wait: std::time::Duration,
        teams: Option<u8>,
    ) -> Pending {
        Pending {
            cfg: cfg.clone(),
            viewport,
            base,
            session,
            client,
            built: None,
            t0: web_time::Instant::now(),
            wait,
            rounds: 0,
            teams,
            #[cfg(target_arch = "wasm32")]
            browser: None,
        }
    }

    /// Poll until the match starts (natively: sleeping a little between polls while it
    /// waits on other players). The browser can't block; it polls once a frame instead.
    pub fn finish(mut self) -> anyhow::Result<Game> {
        loop {
            if let Some(g) = self.poll()? {
                return Ok(g);
            }
            #[cfg(not(target_arch = "wasm32"))]
            if self.waits() {
                std::thread::sleep(std::time::Duration::from_millis(4));
            }
        }
    }

    /// Whether it waits on other players (else it is done in a few polls).
    pub fn waits(&self) -> bool {
        !self.wait.is_zero()
    }

    /// What it is waiting for, for the lobby screen (the browser's WebRTC steps).
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub fn status(&self) -> Option<String> {
        #[cfg(target_arch = "wasm32")]
        if let Some(b) = &self.browser {
            return Some(b.status());
        }
        None
    }

    /// One round of the handshake: the game once the host has started the match.
    pub fn poll(&mut self) -> anyhow::Result<Option<Game>> {
        self.rounds += 1;
        if !self.waits() && self.rounds > 64 || self.waits() && self.t0.elapsed() > self.wait {
            match &self.session {
                Some(s) => anyhow::bail!("session handshake stalled ({:?})", s.phase()),
                None => anyhow::bail!("the host didn't start the match"),
            }
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(b) = &mut self.browser {
            b.poll()?;
        }
        let now = self.now_ms();
        if let Some(s) = self.session.as_mut() {
            s.poll(now);
        }
        // A browser joining a native host starts its session once connected (#399).
        #[cfg(target_arch = "wasm32")]
        if self.client.is_none() && self.built.is_none() {
            match self.browser.as_mut().and_then(BrowserNet::take_link) {
                Some(link) => {
                    self.client = Some(SessionClient::new(
                        link,
                        PeerId(0),
                        "remote",
                        Manifest::of(&self.base),
                    ))
                }
                None => return Ok(None),
            }
        }
        let Some(c) = self.client.as_mut() else {
            anyhow::bail!("the match already started");
        };
        while let Some(e) = c.poll()? {
            match e {
                SessionEvent::Setup(a) => {
                    let header: ReplayHeader = decode_setup(&a.setup)?;
                    let content = tt_replay::match_content(&header, &self.base)?;
                    let world = tt_replay::initial_world(&header, &content);
                    c.map_ready(world.checksum())?;
                    self.built = Some((header, content, world));
                }
                SessionEvent::Countdown { .. } => {}
                SessionEvent::Start => return self.start().map(Some),
                SessionEvent::Rejected(r) => anyhow::bail!("the host rejected this client: {r}"),
            }
        }
        Ok(None)
    }

    /// The session clock: 0 throughout a local handshake, wall time when waiting.
    fn now_ms(&self) -> u64 {
        if self.waits() {
            self.t0.elapsed().as_millis() as u64
        } else {
            0
        }
    }

    fn start(&mut self) -> anyhow::Result<Game> {
        let (Some((header, content, world)), Some(c)) = (self.built.take(), self.client.take())
        else {
            anyhow::bail!("session started before the setup");
        };
        let Ok(client) = c.into_lockstep(|_| {}) else {
            anyhow::bail!("session not started");
        };
        let clock = self.now_ms();
        #[cfg(target_arch = "wasm32")]
        if let Some(b) = self.browser.take() {
            b.done();
        }
        let Some(session) = self.session.take() else {
            return Game::assemble(
                &self.cfg,
                self.viewport,
                (header, content, world),
                client,
                Host::Remote,
                clock,
            );
        };
        if let Some(teams) = self.teams {
            if world.teams.len() != teams as usize {
                anyhow::bail!("match setup failed (map too small for {teams} teams?)");
            }
        }
        let host = match self.cfg.host {
            #[cfg(not(target_arch = "wasm32"))]
            HostMode::Background => Host::Background(tt_server::spawn(session, clock)?),
            // No threads in the browser: the same host, pumped from `update` (#373).
            #[cfg(target_arch = "wasm32")]
            HostMode::Background => Host::Inline(Box::new(session)),
            HostMode::Inline => Host::Inline(Box::new(session)),
        };
        Game::assemble(
            &self.cfg,
            self.viewport,
            (header, content, world),
            client,
            host,
            clock,
        )
    }
}

/// The browser's WebRTC endpoint, shared between the transport the session owns and the
/// signalling that adds links to it (#401).
#[cfg(target_arch = "wasm32")]
struct SharedRtc(std::rc::Rc<std::cell::RefCell<tt_net::RtcEndpoint>>);

#[cfg(target_arch = "wasm32")]
impl Transport for SharedRtc {
    fn local_id(&self) -> PeerId {
        self.0.borrow().local_id()
    }
    fn send(
        &mut self,
        to: PeerId,
        channel: tt_net::Channel,
        bytes: &[u8],
    ) -> Result<(), tt_net::TransportError> {
        self.0.borrow_mut().send(to, channel, bytes)
    }
    fn recv(&mut self) -> Option<tt_net::Packet> {
        self.0.borrow_mut().recv()
    }
}

/// The browser's half of copy-paste signalling (#401), shown on the page's code panel
/// (`web::code_panel`).
#[cfg(target_arch = "wasm32")]
enum BrowserNet {
    /// Hosting: invite `peers` one at a time.
    Host {
        rtc: std::rc::Rc<std::cell::RefCell<tt_net::RtcEndpoint>>,
        peers: Vec<PeerId>,
        /// The peer being invited (`peers.len()` once all are connected).
        next: usize,
        /// The last pasted reply's problem.
        error: Option<String>,
        status: String,
    },
    /// Joining: hand the reply back, then wait for the link.
    Join {
        rtc: std::rc::Rc<std::cell::RefCell<tt_net::RtcEndpoint>>,
        status: String,
    },
    /// Joining a native host over WebTransport (#399): no codes to swap, just wait for
    /// the connection and the host's id (`wt` is taken for the session then).
    JoinHost {
        wt: Option<tt_net::WtWebClient>,
        status: String,
    },
}

#[cfg(target_arch = "wasm32")]
impl BrowserNet {
    fn status(&self) -> String {
        match self {
            BrowserNet::Host { status, .. }
            | BrowserNet::Join { status, .. }
            | BrowserNet::JoinHost { status, .. } => status.clone(),
        }
    }

    /// Advance the signalling and update the page's code panel.
    fn poll(&mut self) -> anyhow::Result<()> {
        use crate::web::{code_panel, take_panel_input, Panel};
        match self {
            BrowserNet::Host {
                rtc,
                peers,
                next,
                error,
                status,
            } => {
                let Some(&peer) = peers.get(*next) else {
                    code_panel(None);
                    *status = "Everyone's connected: starting".into();
                    return Ok(());
                };
                let (ordinal, total) = (*next + 1, peers.len());
                let mut ep = rtc.borrow_mut();
                if !ep.peers().contains(&peer) {
                    ep.invite(peer).map_err(|e| anyhow::anyhow!("{e}"))?;
                }
                if ep.connected(peer) {
                    *next += 1;
                    *error = None;
                    return Ok(());
                }
                if let Some(e) = ep.failed(peer) {
                    // A fresh invite: the old one can't be answered again.
                    *error = Some(format!("{e}. Send them this new invite."));
                    ep.invite(peer).map_err(|e| anyhow::anyhow!("{e}"))?;
                }
                let code = match ep.invite_code(peer) {
                    None => {
                        *status = "Making an invite".into();
                        return Ok(());
                    }
                    Some(Err(e)) => anyhow::bail!("couldn't make an invite: {e}"),
                    Some(Ok(c)) => c,
                };
                if let Some(text) = take_panel_input() {
                    match text.parse::<tt_net::RtcCode>() {
                        Ok(reply) => match ep.accept(&reply) {
                            Ok(()) => *error = None,
                            Err(e) => *error = Some(e),
                        },
                        Err(e) => *error = Some(e.to_string()),
                    }
                }
                *status = if total > 1 {
                    format!("Inviting player {ordinal} of {total}")
                } else {
                    "Inviting a player".into()
                };
                // A link to localhost opens the friend's own machine: they open the game
                // at this machine's address and paste the link under Join instead.
                let local = if crate::web::page_is_local() {
                    " This page is on localhost, so your friend opens the game at this \
                     computer's network address and pastes the link under Join."
                } else {
                    ""
                };
                code_panel(Some(&Panel {
                    title: format!(
                        "Send this invite link to your friend{}. They open it (or paste it \
                         under Join), then send you back a reply code.{local}",
                        if total > 1 {
                            format!(" (player {ordinal} of {total})")
                        } else {
                            String::new()
                        }
                    ),
                    code: Some(crate::web::invite_link(&code.to_string())),
                    input: Some("Paste their reply code here".into()),
                    button: "Connect".into(),
                    error: error.clone(),
                }));
            }
            BrowserNet::JoinHost { wt, status } => {
                code_panel(None);
                match wt {
                    Some(c) => {
                        if let Some(e) = c.failed() {
                            anyhow::bail!("couldn't join the host: {e}");
                        }
                    }
                    None => *status = "Connected: waiting for the host to start".into(),
                }
            }
            BrowserNet::Join { rtc, status } => {
                let ep = rtc.borrow();
                if let Some(e) = ep.failed(PeerId(0)) {
                    anyhow::bail!("the connection to the host failed: {e}");
                }
                if ep.connected(PeerId(0)) {
                    code_panel(None);
                    *status = "Connected: waiting for the host to start".into();
                    return Ok(());
                }
                match ep.reply_code() {
                    None => *status = "Making your reply code".into(),
                    Some(Err(e)) => anyhow::bail!("couldn't make a reply: {e}"),
                    Some(Ok(code)) => {
                        *status = "Waiting for the host to connect".into();
                        code_panel(Some(&Panel {
                            title: "Send this reply code back to the host, who pastes it \
                                    and connects."
                                .into(),
                            code: Some(code.to_string()),
                            input: None,
                            button: String::new(),
                            error: None,
                        }));
                    }
                }
            }
        }
        Ok(())
    }

    /// The connection to a native host, once it has assigned this client's id.
    fn take_link(&mut self) -> Option<Link> {
        match self {
            BrowserNet::JoinHost { wt, .. } if wt.as_ref()?.id().is_some() => {
                Some(Box::new(wt.take()?))
            }
            _ => None,
        }
    }

    /// The match started: the panel goes away.
    fn done(self) {
        crate::web::code_panel(None);
    }
}

/// Names for a match: team `i` takes team content `i` (wrapping, with a number so names
/// stay unique), and each worm the next name of its team's list.
pub(crate) fn team_names(
    world: &World,
    defs: &[tt_content::team::TeamDef],
) -> (Vec<String>, Vec<(tt_proto::WormId, String)>) {
    if defs.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let n = world.teams.len();
    let teams: Vec<String> = (0..n)
        .map(|i| {
            let d = &defs[i % defs.len()];
            match i / defs.len() {
                0 => d.name.clone(),
                k => format!("{} {}", d.name, k + 1),
            }
        })
        .collect();
    let mut next = vec![0usize; n];
    let mut worms = Vec::new();
    for (id, w) in world.worms.iter() {
        let t = w.team.0 as usize;
        let (Some(k), Some(d)) = (next.get_mut(t), defs.get(t % defs.len())) else {
            continue;
        };
        let base = d
            .mole_names
            .get(*k % d.mole_names.len().max(1))
            .cloned()
            .unwrap_or_default();
        let name = match t / defs.len() {
            0 => base,
            r => format!("{base} {}", r + 1),
        };
        *k += 1;
        worms.push((id, name));
    }
    (teams, worms)
}

/// Hats for a match (#518): team `i` wears team content `i`'s hat (wrapping, as
/// [`team_names`] names it).
pub(crate) fn team_hats(
    world: &World,
    defs: &[tt_content::team::TeamDef],
) -> Vec<Option<&'static str>> {
    (0..world.teams.len())
        .map(|i| {
            let d = defs.get(i % defs.len().max(1))?;
            tt_render::scene::hat_region(d.hat.as_deref()?)
        })
        .collect()
}

/// Write `settings.ron` (presentation choices such as `seen_controls`). Tests never write
/// to the player's home.
fn save_settings(s: &Settings) {
    if cfg!(test) {
        return;
    }
    // Fullscreen is toggled by the window loop mid-match (#425), so this copy's may be stale.
    let s = Settings {
        fullscreen: load_settings().fullscreen,
        ..s.clone()
    };
    if let Err(e) = write_settings(&s) {
        eprintln!("settings: {e}");
    }
}

/// Write `settings.ron`, or say why it couldn't be written.
pub fn write_settings(s: &Settings) -> Result<(), String> {
    let path = data_dir().join("settings.ron");
    s.to_ron()
        .map_err(|e| e.to_string())
        .and_then(|text| tt_ui::storage::write(&path, text).map_err(|e| e.to_string()))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// `~/.terraform-tactics/settings.ron`, or defaults (a broken file is reported, not fatal).
fn load_settings() -> Settings {
    // Tests don't depend on the player's own file.
    if cfg!(test) {
        return Settings::default();
    }
    let path = data_dir().join("settings.ron");
    Settings::load_or_default(&path).unwrap_or_else(|e| {
        eprintln!("settings: {}: {e}; using defaults", path.display());
        Settings::default()
    })
}

/// What a weapon mod does to the next shot, for the Craft tab (#693).
pub fn mod_line(m: tt_content::craft::WeaponMod) -> &'static str {
    use tt_content::craft::WeaponMod;
    match m {
        WeaponMod::Cluster => "next shot scatters bomblets",
        WeaponMod::Incendiary => "next shot sets fires",
        WeaponMod::Heavy => "next shot ignores wind, +20%",
        WeaponMod::Bouncy => "next shot bounces on a fuse",
    }
}

/// A weapon mod's icon (#693): the weapon whose trick it borrows.
pub fn mod_icon(m: tt_content::craft::WeaponMod) -> &'static str {
    use tt_content::craft::WeaponMod;
    match m {
        WeaponMod::Cluster => "weapons/cluster_bomb",
        WeaponMod::Incendiary => "weapons/napalm_strike",
        WeaponMod::Heavy => "weapons/anvil_drop",
        WeaponMod::Bouncy => "weapons/grenade",
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tt_ui::input::KeyName;

    pub(crate) fn cfg(debug_carve: bool) -> MatchConfig {
        MatchConfig {
            modifiers: Default::default(),
            seed: 3,
            size: MapSize::Small,
            teams: 2,
            debug_carve,
            scheme: "intermediate".into(),
            // Pinned, so the tests don't depend on the preset's map section.
            map_type: Some("classic_hills".into()),
            theme: Some("grassland".into()),
            ai_teams: 0,
            ai_level: 3,
            host: HostMode::Inline,
            net: NetMode::Local,
        }
    }

    /// Run past the input delay, so input given so far has reached the sim (§12.1: local
    /// input lands `delay` ticks after it is given).
    fn through_delay(g: &mut Game) {
        for _ in 0..g.client.delay() {
            g.update(STEP_S);
        }
    }

    fn key(g: &mut Game, k: &str, frames: u32) {
        g.input.key_down(KeyName::from(k));
        g.ui_actions();
        for _ in 0..frames {
            g.update(STEP_S);
        }
        g.input.key_up(&KeyName::from(k));
        g.ui_actions();
        g.update(STEP_S);
    }

    #[test]
    fn teams_wear_their_contents_hats() {
        // #518: the Pirates wear tricorns; Classic wears steel helmets (#673).
        let g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        let defs = load_teams();
        assert_eq!(
            team_hats(&g.world, &defs),
            vec![Some("hat/army"), Some("hat/tricorn")]
        );
        assert!(team_hats(&g.world, &[]).iter().all(Option::is_none));
    }

    #[test]
    fn camera_holds_on_a_shots_outcome_then_returns() {
        // #254.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        while g.world.active.is_none()
            || g.world.turn.phase != TurnPhase::Aim
            || g.time < ESTABLISH_S
        {
            g.update(STEP_S);
        }
        let worm = |g: &Game| {
            let w = g.world.worms.get(g.world.turn.worm.unwrap()).unwrap();
            let f = tt_render::scene::to_f32;
            Vec2::new(f(w.pos.x), f(w.pos.y))
        };
        let far = (worm(&g) + Vec2::new(400.0, -50.0)).round();
        g.frame_events = vec![tt_proto::SimEvent::Explosion {
            pos: tt_proto::Vec2Fx::from_ints(far.x as i32, far.y as i32),
            radius: tt_proto::Fx::from_int(40),
            shake: tt_proto::Fx::from_int(0),
            weapon: None,
        }];
        g.follow();
        assert_eq!(g.camera.target, Some(far));
        for _ in 0..60 {
            g.update(STEP_S); // 1 s: still holding
        }
        assert_eq!(g.camera.target, Some(far), "held on the blast");
        for _ in 0..60 {
            g.update(STEP_S);
        }
        let t = g.camera.target.unwrap();
        // The shooter, leading along its aim (#510).
        let w = g
            .world
            .worms
            .get(g.world.turn.worm.unwrap())
            .unwrap()
            .clone();
        let back = worm(&g) + g.aim_lead(&w);
        assert!(
            (t - back).length() < 2.0,
            "back on the shooter: {t} vs {back}"
        );
    }

    #[test]
    fn a_shot_stays_on_screen_and_the_view_never_jumps() {
        // #585: a full-power bazooka shot, scripted through the keys; every frame the shell
        // is on screen, the view moves smoothly, and the camera ends back on a mole.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        while g.world.active.is_none()
            || g.world.turn.phase != TurnPhase::Aim
            || g.world.turn.weapon.is_none()
            || g.time < ESTABLISH_S + 1.0
        {
            g.update(STEP_S);
        }
        key(&mut g, "F1", 2); // the bazooka
        key(&mut g, "KeyW", 55); // aim up high, clear of any wall
        key(&mut g, "Enter", 40); // most of a charge, released
        let vp = g.camera.camera.viewport;
        let mut seen = 0;
        let mut last = g.camera.render_camera();
        let f = tt_render::scene::to_f32;
        for _ in 0..60 * 8 {
            g.update(STEP_S);
            let cam = g.camera.render_camera();
            let moved = cam.world_to_screen(last.center) - vp * 0.5;
            assert!(moved.length() < vp.x * 0.15, "the view jumped {moved}");
            last = cam;
            for (_, p) in g.world.projectiles.iter() {
                let at = cam.world_to_screen(Vec2::new(f(p.pos.x), f(p.pos.y)));
                let inside = at.cmpge(Vec2::ZERO).all() && at.cmple(vp).all();
                let on_map = f(p.pos.x) >= 0.0 && f(p.pos.x) <= g.world.terrain.width() as f32;
                assert!(inside || !on_map, "the shell at {at} is off screen");
                seen += 1;
            }
        }
        assert!(seen > 10, "the shot flew for {seen} frames");
    }

    #[test]
    fn a_cave_rings_and_the_open_sky_does_not() {
        // #651: the reverb follows how enclosed the view is.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        let (w, h) = (
            g.world.terrain.width() as i32,
            g.world.terrain.height() as i32,
        );
        let rock = tt_terrain::materials::ROCK;
        // Open sky: all air.
        g.world.terrain.fill_with(|_, _| tt_proto::MaterialId(0));
        g.camera.camera.center = Vec2::new(w as f32 / 2.0, h as f32 / 2.0);
        assert_eq!(g.enclosure(), 0.0);
        // A hollow in solid rock, 120 px across.
        let (cx, cy) = (w / 2, h / 2);
        g.world.terrain.fill_with(|x, y| {
            if (x - cx).pow(2) + (y - cy).pow(2) < 60 * 60 {
                tt_proto::MaterialId(0)
            } else {
                rock
            }
        });
        assert_eq!(g.enclosure(), 1.0);
        // A bowl open above (the sky over a crater) is not a cave.
        g.world.terrain.fill_with(|_, y| {
            if y > cy + 40 {
                rock
            } else {
                tt_proto::MaterialId(0)
            }
        });
        assert!(g.enclosure() < 0.3, "{}", g.enclosure());
    }

    #[test]
    fn the_music_tenses_at_the_end_of_a_turn_and_dreads_sudden_death() {
        // #650.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        while g.world.turn.phase != TurnPhase::Aim {
            g.update(STEP_S);
        }
        g.world.turn.turn_ticks_left = 30 * TICKS_PER_SECOND;
        assert_eq!(g.music_intensity(), tt_audio::Intensity::default());
        g.world.turn.turn_ticks_left = 8 * TICKS_PER_SECOND;
        let i = g.music_intensity();
        assert!((0.4..=0.6).contains(&i.tension), "{i:?}");
        g.world.turn.turn_ticks_left = 3 * TICKS_PER_SECOND;
        assert_eq!(g.music_intensity().tension, 1.0);
        assert!(!g.music_intensity().dread);
        if g.world.rules.sudden_death.mode.is_some() {
            g.world.turn.sudden_death = true;
            assert!(g.music_intensity().dread);
        }
    }

    #[test]
    fn a_shell_glides_at_144_hz() {
        // #578: rendering at 144 Hz with uneven frame times, the shell moves by the same
        // amount every frame (no stall, no double step at tick boundaries), and the camera
        // following it doesn't make it shudder on screen.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        while g.world.active.is_none()
            || g.world.turn.phase != TurnPhase::Aim
            || g.world.turn.weapon.is_none()
            || g.time < ESTABLISH_S + 1.0
        {
            g.update(STEP_S);
        }
        key(&mut g, "F1", 2);
        key(&mut g, "KeyW", 55);
        key(&mut g, "Enter", 40);
        let mut track: Vec<(Vec2, Vec2, f32)> = Vec::new(); // drawn, on screen, dt
        for i in 0..144 * 4 {
            // 1/144 s, jittered by up to 15% the way a real compositor delivers frames.
            let dt = (1.0 / 144.0) * (1.0 + 0.15 * ((i * 7919 % 13) as f64 / 6.0 - 1.0));
            g.update(dt);
            let flying: Vec<_> = g.world.projectiles.iter().map(|(id, _)| id).collect();
            if flying.len() != 1 {
                if !track.is_empty() {
                    break;
                }
                continue;
            }
            let Some(at) = g.drawn_projectile(flying[0]) else {
                continue;
            };
            let screen = g.camera.render_camera().world_to_screen(at);
            track.push((at, screen, dt as f32));
        }
        assert!(track.len() > 60, "the shot flew {} frames", track.len());
        // Drop the launch and the last frames (impact).
        let flight = &track[6..track.len() - 6];
        for w in flight.windows(3) {
            let (a, b, c) = (w[0], w[1], w[2]);
            let (d1, d2) = ((b.0 - a.0).length() / b.2, (c.0 - b.0).length() / c.2);
            let ratio = d2 / d1.max(1e-3);
            assert!(
                (0.6..1.67).contains(&ratio),
                "the shell's speed jumped {d1:.0} -> {d2:.0} px/s"
            );
            // On screen: its velocity changes gently (a stalled or doubled frame would
            // change it by its whole speed, hundreds of px/s; the check above catches those
            // in the world). The follow camera's catch-up as the view swoops can change it
            // by up to ~160 px/s in a frame, about a pixel at 144 Hz.
            let jerk = ((c.1 - b.1) / c.2 - (b.1 - a.1) / b.2).length();
            assert!(jerk < 200.0, "on screen it lurched {jerk:.0} px/s");
        }
    }

    #[test]
    fn cursor_weapons_start_at_the_mouse_and_a_right_click_cancels() {
        // #575.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        while g.world.active.is_none()
            || g.world.turn.phase != TurnPhase::Aim
            || g.world.turn.weapon.is_none()
        {
            g.update(STEP_S);
        }
        let held = g.world.turn.weapon;
        let teleport = g.content.weapons.id_of("teleport").unwrap();
        g.mouse_moved(Vec2::new(900.0, 200.0));
        g.input
            .push_command(Command::SelectWeapon { weapon: teleport });
        for _ in 0..8 {
            g.update_cursor(STEP_S as f32);
            g.update(STEP_S);
        }
        assert_eq!(g.world.turn.weapon, Some(teleport));
        let at = g
            .camera
            .render_camera()
            .screen_to_world(Vec2::new(900.0, 200.0));
        let [cx, cy] = g.input.cursor().expect("a cursor");
        assert!(
            (Vec2::new(cx, cy) - at).length() < 40.0,
            "under the mouse: {cx},{cy} vs {at}"
        );
        // The ghost shows where the mole would appear.
        assert!(!g.cursor_preview().is_empty(), "a teleport ghost");
        // The how-to line says to click.
        let e = g
            .grid_entries()
            .into_iter()
            .find(|e| e.weapon == teleport)
            .unwrap();
        assert!(e.how.contains("Click"), "{}", e.how);
        // Right-click: back to the weapon held before, and no wheel.
        g.toggle_wheel(Vec2::new(900.0, 200.0));
        assert!(!g.wheel.is_open());
        for _ in 0..8 {
            g.update_cursor(STEP_S as f32);
            g.update(STEP_S);
        }
        assert_eq!(g.world.turn.weapon, held, "cancelled back");
        // A refusal shows over the mole.
        g.refuse("No");
        let at = g.refusal_at().expect("over the mole");
        let w = g.world.worms.get(g.world.turn.worm.unwrap()).unwrap();
        let f = tt_render::scene::to_f32;
        let mole = g
            .camera
            .render_camera()
            .world_to_screen(Vec2::new(f(w.pos.x), f(w.pos.y)));
        assert!((at - mole).length() < 1.0);
        g.toast = Some(("Crate incoming!".into(), g.time));
        g.refused = false;
        assert!(g.refusal_at().is_none(), "other toasts stay at the bottom");
    }

    #[test]
    fn several_projectiles_zoom_out_to_fit_and_back() {
        // #254: a cluster is framed, not one arbitrary bomblet.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        let z0 = g.camera.target_zoom;
        let span = 1280.0 / z0 * 2.0; // twice the view's width apart
        g.fit_projectiles(&[(Vec2::ZERO, Vec2::ZERO), (Vec2::new(span, 0.0), Vec2::ZERO)]);
        assert!(
            g.camera.target_zoom < z0 * 0.6,
            "{} vs {z0}",
            g.camera.target_zoom
        );
        g.fit_projectiles(&[]);
        assert_eq!(g.camera.target_zoom, z0, "restored");
        // A manual zoom wins.
        g.camera.manual = true;
        g.fit_projectiles(&[(Vec2::ZERO, Vec2::ZERO), (Vec2::new(span, 0.0), Vec2::ZERO)]);
        assert_eq!(g.camera.target_zoom, z0);
    }

    #[test]
    fn trajectory_hint_and_bookmarks() {
        // #257: C draws the arc only where the scheme allows it; F5 marks the tick.
        let aim = |g: &mut Game| {
            while g.world.active.is_none()
                || g.world.turn.phase != TurnPhase::Aim
                || g.world.turn.weapon.is_none()
            {
                g.update(STEP_S);
            }
        };
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        aim(&mut g);
        key(&mut g, "KeyC", 1);
        assert!(!g.trajectory_on);
        assert_eq!(g.toast(), Some("The trajectory hint is off in this scheme"));
        key(&mut g, "F5", 1);
        assert_eq!(g.bookmarks.len(), 1);

        let mut c = cfg(false);
        c.scheme = "beginner".into();
        let mut g = Game::new(&c, Vec2::new(1280.0, 720.0)).unwrap();
        aim(&mut g);
        assert!(g.trajectory().is_empty(), "off until C");
        key(&mut g, "KeyC", 1);
        assert!(g.trajectory_on);
        key(&mut g, "ArrowUp", 150); // near vertical: clear of any slope
        through_delay(&mut g);
        let arc = g.trajectory();
        assert!(arc.len() > 10, "{}", arc.len());
        // It starts at the worm and, at full power, goes somewhere.
        let w = g.world.worms.get(g.world.active.unwrap().worm).unwrap();
        let f = tt_render::scene::to_f32;
        let at = Vec2::new(f(w.pos.x), f(w.pos.y));
        assert!((arc[0] - at).length() < 30.0);
        assert!((arc[arc.len() - 1] - at).length() > 30.0);
        key(&mut g, "KeyC", 1);
        assert!(g.trajectory().is_empty(), "C toggles it off");
    }

    #[test]
    fn pause_stops_a_local_match_and_quitting_takes_a_second_key() {
        // #258.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        for _ in 0..30 {
            g.update(STEP_S);
        }
        key(&mut g, "Escape", 1);
        assert!(g.paused, "Esc pauses");
        assert_eq!(g.request, None, "and doesn't quit");
        let tick = g.world.tick;
        for _ in 0..60 {
            g.update(STEP_S);
        }
        assert_eq!(g.world.tick, tick, "nothing steps while paused");
        assert!(g.overlay_key("KeyE"), "keys go to the overlay");
        assert!(g.overlay_key("Escape"));
        assert!(!g.paused, "Esc resumes");
        for _ in 0..10 {
            g.update(STEP_S);
        }
        assert!(g.world.tick > tick);
        g.pause();
        // Destructive keys take a second press (§11.4, #345).
        g.overlay_key("KeyQ");
        assert_eq!(g.request, None, "one Q only asks");
        assert!(g.confirm_prompt().is_some_and(|p| p.contains("Q again")));
        g.overlay_key("KeyQ");
        assert_eq!(g.request, Some(Request::Quit));
        g.request = None;
        g.overlay_key("KeyR");
        g.overlay_key("KeyQ");
        assert_eq!(g.request, None, "a different key cancels");
        g.overlay_key("KeyR");
        assert_eq!(g.request, None);
        for _ in 0..200 {
            g.update(STEP_S);
        }
        g.overlay_key("KeyR");
        assert_eq!(g.request, None, "too late: it asks again");
        g.overlay_key("KeyR");
        assert_eq!(g.request, Some(Request::Restart));

        // Not paused, not over: keys are the worm's.
        g.request = None;
        g.paused = false;
        assert!(!g.overlay_key("Enter"));
        // Surrender: S twice on your own turn ends it for your team.
        g.pause();
        assert!(g.can_surrender());
        let team = g.world.turn.team.expect("team");
        g.overlay_key("KeyS");
        assert!(g.paused);
        g.overlay_key("KeyS");
        assert!(!g.paused, "it resumes so the surrender goes through");
        for _ in 0..20 {
            g.update(STEP_S);
        }
        assert!(g.world.teams[team.0 as usize].surrendered);
    }

    #[test]
    fn a_new_match_needs_a_fresh_enter_a_second_after_the_end() {
        // #258: a held or mashed Enter can't skip the result.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        g.over_at = Some(g.time);
        g.world.turn.phase = TurnPhase::MatchOver { winner: None };
        assert!(g.overlay_key("Enter"));
        assert_eq!(g.request, None, "too soon");
        g.time += 1.1;
        g.overlay_key("Enter");
        assert_eq!(g.request, Some(Request::NewMatch));
    }

    #[test]
    fn teams_and_worms_take_unique_names_from_content() {
        // #259: an 8-team match has no duplicate names.
        let mut c = cfg(false);
        c.teams = 8;
        let mut g = Game::new(&c, Vec2::new(1280.0, 720.0)).unwrap();
        g.update(STEP_S);
        let s = &g.snapshots.1;
        let teams: Vec<&str> = s.teams.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(teams.len(), 8);
        assert_eq!(
            teams[..3],
            ["Classic", "Pirates", "Robots"],
            "voiced teams first"
        );
        let mut names: Vec<&str> = s.worms.iter().map(|w| w.name.as_str()).collect();
        assert!(names.iter().all(|n| !n.is_empty()));
        let n = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), n, "unique worm names");
        let mut t = teams.clone();
        t.sort_unstable();
        t.dedup();
        assert_eq!(t.len(), 8, "unique team names");
    }

    /// A browser canvas can report its size after the match was built (#376): the camera
    /// takes the real size and still frames the whole map.
    #[test]
    fn a_late_viewport_reframes_the_establishing_shot() {
        let mut g = Game::new(&cfg(false), Vec2::new(1.0, 1.0)).unwrap();
        g.set_viewport(Vec2::new(1280.0, 720.0));
        assert_eq!(g.camera.camera.viewport, Vec2::new(1280.0, 720.0));
        let whole = g.whole_map_zoom();
        assert!((g.camera.camera.zoom - whole).abs() < 1e-4);
        assert!((g.camera.zoom_limits.0 - whole * 0.9).abs() < 1e-4);
        g.set_viewport(Vec2::new(0.0, 0.0));
        assert_eq!(
            g.camera.camera.viewport,
            Vec2::new(1280.0, 720.0),
            "ignores 0×0"
        );
    }

    #[test]
    fn establishing_shot_then_play_zoom_and_keyboard_zoom() {
        // #260.
        let mut g = Game::new(&cfg(false), Vec2::new(1600.0, 900.0)).unwrap();
        let whole = g.whole_map_zoom();
        assert!(
            (g.camera.camera.zoom - whole).abs() < 1e-4,
            "opens on the whole map"
        );
        for _ in 0..30 {
            g.update(STEP_S);
        }
        assert!(
            (g.camera.target_zoom - whole).abs() < 1e-4,
            "still establishing"
        );
        while g.time < ESTABLISH_S + 0.1 {
            g.update(STEP_S);
        }
        let play = g.play_zoom();
        assert!((play - 900.0 / PLAY_ZOOM_HEIGHT).abs() < 1e-3, "{play}");
        assert_eq!(g.camera.target_zoom, play);
        key(&mut g, "Equal", 1);
        assert!((g.camera.target_zoom - play * 1.25).abs() < 1e-4);
        assert!(!g.camera.manual, "keyboard zoom keeps the follow");
        key(&mut g, "Minus", 1);
        assert!((g.camera.target_zoom - play).abs() < 1e-4);
        key(&mut g, "KeyV", 1);
        assert!((g.camera.target_zoom - whole).abs() < 1e-4, "whole map");
        key(&mut g, "KeyV", 1);
        assert!((g.camera.target_zoom - play).abs() < 1e-4, "and back");
    }

    #[test]
    fn pointing_the_mouse_turns_and_aims_the_mole_and_its_button_fires() {
        // #522: through the real input path (mapper → lockstep → sim).
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        for _ in 0..600 {
            g.update(STEP_S);
            if g.world.turn.phase == TurnPhase::Aim && g.world.turn.weapon.is_some() {
                break;
            }
        }
        assert_eq!(g.world.turn.phase, TurnPhase::Aim);
        // Let the camera's hand-over flight finish (#585), so the pointer's screen spot
        // stays over the same world point.
        for _ in 0..90 {
            g.update(STEP_S);
        }
        let id = g.world.turn.worm.unwrap();
        let mole = |g: &Game| g.world.worms.get(id).unwrap().clone();
        let f = tt_render::scene::to_f32;
        let start = mole(&g);
        let facing = start.motion.facing.sign();
        // Point up and behind it, 30° above level.
        let (px, py) = (f(start.pos.x), f(start.pos.y));
        let behind = Vec2::new(
            px - facing as f32 * 100.0,
            py - 100.0 * 30f32.to_radians().tan(),
        );
        let screen = g.camera.render_camera().world_to_screen(behind);
        for _ in 0..40 {
            g.mouse_moved(screen);
            g.update(STEP_S);
        }
        let now = mole(&g);
        assert_eq!(
            now.motion.facing.sign(),
            -facing,
            "turned to face the pointer"
        );
        assert!(
            (f(now.aim) - 30.0).abs() < 1.5,
            "aimed at it: {}",
            f(now.aim)
        );
        // Moving no further than a turn.
        assert!((f(now.pos.x) - px).abs() <= 2.0, "it didn't walk");
        // Holding an aim key takes the aim back; the pointer still has it once moved again.
        g.input.key_down(tt_ui::input::KeyName::from("KeyW"));
        for _ in 0..10 {
            g.update(STEP_S);
        }
        g.input.key_up(&tt_ui::input::KeyName::from("KeyW"));
        assert!(f(mole(&g).aim) > 31.0, "the key aimed higher");
        // Walking away from the pointer isn't fought by a turn back toward it.
        let away = if -facing < 0 { "KeyD" } else { "KeyA" };
        g.input.key_down(tt_ui::input::KeyName::from(away));
        for _ in 0..20 {
            g.update(STEP_S);
        }
        g.input.key_up(&tt_ui::input::KeyName::from(away));
        for _ in 0..10 {
            g.update(STEP_S);
        }
        assert_eq!(
            mole(&g).motion.facing.sign(),
            facing,
            "faces the way it walked"
        );
        // The left button fires (holds FIRE: a charge starts).
        assert!(g.mouse_fires());
        g.mouse_fire(true);
        for _ in 0..12 {
            g.update(STEP_S);
        }
        assert_eq!(g.world.turn.phase, TurnPhase::Charge);
        g.mouse_fire(false);
        for _ in 0..12 {
            g.update(STEP_S);
        }
        assert_ne!(g.world.turn.phase, TurnPhase::Charge, "released, it fired");
    }

    #[test]
    fn the_weapon_wheel_opens_points_and_picks() {
        // #522: the pad's wheel key opens it; pointing and clicking picks through the sim.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        for _ in 0..600 {
            g.update(STEP_S);
            if g.world.turn.phase == TurnPhase::Aim && g.world.turn.weapon.is_some() {
                break;
            }
        }
        let held = g.world.turn.weapon;
        g.input
            .key_down(tt_ui::input::KeyName::from("PadRightThumb"));
        g.ui_actions();
        g.input
            .key_up(&tt_ui::input::KeyName::from("PadRightThumb"));
        assert!(g.wheel.is_open(), "the wheel key opens it");
        // Its slices are the quick slots (bazooka, grenade, shotgun): point at one that isn't
        // held and click.
        let entries = g.wheel.entries().to_vec();
        assert!(entries.len() >= 3);
        let (i, want) = entries
            .iter()
            .enumerate()
            .find(|(_, e)| Some(e.weapon) != held)
            .map(|(i, e)| (i, e.weapon))
            .unwrap();
        let c = g.camera.camera.viewport / 2.0;
        let a = i as f32 * std::f32::consts::TAU / entries.len() as f32;
        let at = c + Vec2::new(a.sin(), -a.cos()) * 120.0;
        g.mouse_moved(at);
        assert_eq!(g.wheel.hovered(), Some(i));
        // While it's open, the mouse button doesn't fire.
        assert!(!g.mouse_fires());
        assert!(g.click_target(at));
        assert!(!g.wheel.is_open());
        for _ in 0..10 {
            g.update(STEP_S);
        }
        assert_eq!(g.world.turn.weapon, Some(want), "picked");
        // Esc (the grid's close) shuts it without picking.
        g.toggle_wheel(c);
        assert!(g.wheel.is_open());
        g.input.key_down(tt_ui::input::KeyName::from("Escape"));
        g.ui_actions();
        assert!(!g.wheel.is_open());
        assert!(!g.paused, "Esc closed the wheel, not paused the game");
    }

    #[test]
    fn rumble_follows_the_action_and_the_setting() {
        // #522.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        let c = g.camera.camera.center;
        let boom = |x: f32| tt_proto::SimEvent::Explosion {
            pos: tt_proto::Vec2Fx::from_ints(x as i32, c.y as i32),
            radius: tt_proto::Fx::from_int(60),
            shake: tt_proto::Fx::ZERO,
            weapon: None,
        };
        g.frame_events = vec![boom(c.x), boom(c.x + 5000.0)];
        g.queue_rumble();
        assert_eq!(g.rumble.len(), 1, "only the blast in view");
        assert!(g.rumble[0].0 > 0.5);
        g.rumble.clear();
        g.input.settings.rumble = 0.0;
        g.queue_rumble();
        assert!(g.rumble.is_empty(), "off");
    }

    #[test]
    fn live_things_get_their_loops() {
        // #514: rockets roar, falling bombs whistle, lit fuses hiss, ridden tanks rumble.
        use tt_proto::{Fx, Vec2Fx};
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        let c = g.content.clone();
        let id = |name: &str| c.weapons.id_of(name).unwrap();
        let p = Vec2Fx::from_ints(300, 100);
        let fast = Vec2Fx::new(Fx::from_int(5), Fx::ZERO);
        let down = Vec2Fx::new(Fx::ZERO, Fx::from_int(3));
        g.world
            .spawn_projectile(&c, id("bazooka"), p, fast, None, None);
        g.world
            .spawn_projectile(&c, id("air_strike"), p, down, None, None);
        let dyn_ = g
            .world
            .spawn_projectile(&c, id("dynamite"), p, Vec2Fx::ZERO, None, None);
        g.world.projectiles.get_mut(dyn_).unwrap().resting = true;
        let tank = c.vehicles.iter().position(|v| v.id == "tank").unwrap() as u16;
        let v = g
            .world
            .spawn_vehicle(&c, tt_proto::VehicleKindId(tank), p)
            .unwrap();
        let rider = g.world.worms.iter().next().unwrap().0;
        g.world.vehicles.get_mut(v).unwrap().rider = Some(rider);
        let mut cues: Vec<&str> = g.loop_sources().iter().map(|s| s.cue).collect();
        cues.sort_unstable();
        assert_eq!(
            cues,
            ["loop/fuse", "loop/rocket", "loop/tank", "loop/whistle"]
        );
        // Keys are distinct, and nothing plays while paused.
        let keys: std::collections::BTreeSet<u64> =
            g.loop_sources().iter().map(|s| s.key).collect();
        assert_eq!(keys.len(), 4);
        g.paused = true;
        assert!(g.loop_sources().is_empty());
    }

    #[test]
    fn every_weapon_sound_has_its_own_voice_and_elements_layer_their_blasts() {
        // #514: no shipped weapon falls back to a family's sound.
        let c = tt_content::load::workspace_content();
        let mut missing = Vec::new();
        for (_, w) in c.weapons.iter() {
            for cue in [&w.sounds.fire, &w.sounds.impact] {
                // Explosions sound by size; an empty cue is silence.
                if cue.is_empty() || cue.starts_with("explode/") {
                    continue;
                }
                // Known families that share a sound on purpose.
                if cue == "hit/nudge" {
                    continue;
                }
                if !tt_audio::engine::has_cue(cue) && !missing.contains(cue) {
                    missing.push(cue.clone());
                }
            }
        }
        assert!(
            missing.is_empty(),
            "cues with no sound of their own: {missing:?}"
        );
        let layer = |id: &str| blast_layer(c.weapons.get(c.weapons.id_of(id).unwrap()).unwrap());
        assert_eq!(layer("bazooka"), None);
        assert_eq!(layer("napalm_strike"), Some("blast/fire"));
        assert_eq!(layer("freeze_ray"), Some("blast/ice"));
        assert_eq!(layer("lightning_rod"), Some("blast/electric"));
        assert_eq!(layer("thunder_grenade"), Some("blast/holy"));
        for cue in [
            "blast/fire",
            "blast/ice",
            "blast/electric",
            "blast/acid",
            "blast/holy",
            "blast/nuke",
        ] {
            assert!(tt_audio::engine::has_cue(cue), "{cue}");
        }
    }

    #[test]
    fn camera_leads_along_the_aim_while_aiming() {
        // #510: at the tighter play zoom the view leans the way the mole aims.
        let mut g = Game::new(&cfg(false), Vec2::new(1600.0, 900.0)).unwrap();
        for _ in 0..600 {
            g.update(STEP_S);
            let ready = g.world.turn.phase == TurnPhase::Aim
                && g.world.turn.weapon.is_some()
                && g.time > ESTABLISH_S + 0.1;
            if ready {
                break;
            }
        }
        assert_eq!(g.world.turn.phase, TurnPhase::Aim, "reached a turn");
        let id = g.world.turn.worm.expect("a mole has the turn");
        let w = g.world.worms.get(id).unwrap().clone();
        let lead = g.aim_lead(&w);
        let view_w = 1600.0 / g.camera.camera.zoom;
        assert!(
            (lead.length() - view_w * AIM_LEAD).abs() < 1.0,
            "{lead} for a view {view_w} wide"
        );
        assert_eq!(
            lead.x.signum(),
            w.motion.facing.sign() as f32,
            "toward the facing side"
        );
        // A manual pan stops it, as it stops the follow.
        g.camera.manual = true;
        assert_eq!(g.aim_lead(&w), Vec2::ZERO);
    }

    #[test]
    fn interface_sounds_follow_the_turn() {
        // #261.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        let mut heard: Vec<&'static str> = Vec::new();
        fn run(g: &mut Game, frames: u32, heard: &mut Vec<&'static str>) {
            for _ in 0..frames {
                g.update(STEP_S);
                heard.append(&mut g.ui_sounds);
            }
        }
        while g.world.active.is_none() || g.world.turn.phase != TurnPhase::Aim {
            g.update(STEP_S);
            heard.append(&mut g.ui_sounds);
        }
        run(&mut g, 20, &mut heard);
        assert!(heard.contains(&"ui/turn"), "{heard:?}");
        // The bazooka comes back to hand with its own sound (#586).
        assert!(
            heard.contains(&"equip/shoulder"),
            "the restored weapon is picked up: {heard:?}"
        );
        heard.clear();
        // Sweep the aim: it ticks as it crosses each 5° (#586).
        g.input.key_down("ArrowUp".into());
        g.ui_actions();
        run(&mut g, 30, &mut heard);
        g.input.key_up(&"ArrowUp".into());
        g.ui_actions();
        run(&mut g, 2, &mut heard);
        let ticks = heard.iter().filter(|c| **c == "ui/aim").count();
        assert!(ticks >= 3, "the aim ticks every 5 degrees: {heard:?}");
        heard.clear();
        // Charge the bazooka: the whine starts and stops.
        g.input.key_down("Enter".into());
        g.ui_actions();
        run(&mut g, 20, &mut heard);
        g.input.key_up(&"Enter".into());
        g.ui_actions();
        run(&mut g, 20, &mut heard);
        let start = heard
            .iter()
            .position(|c| *c == "charge:start")
            .expect("whine starts");
        let stop = heard
            .iter()
            .position(|c| *c == "charge:stop")
            .expect("and stops");
        assert!(start < stop);
        // Letting go fires with a thunk (#586).
        assert!(
            heard[stop..].contains(&"fire/release"),
            "the release thunks: {heard:?}"
        );
        // Let the next turn's clock run down: five ticks.
        while g.world.turn.phase != TurnPhase::Aim || g.snapshots.1.turn.seconds_left.is_none() {
            run(&mut g, 1, &mut heard);
        }
        heard.clear();
        while g.snapshots.1.turn.seconds_left.is_some_and(|s| s > 0.05) {
            run(&mut g, 1, &mut heard);
        }
        let ticks = heard.iter().filter(|c| **c == "ui/tick").count();
        assert_eq!(ticks, 5, "seconds 5..1 tick as they begin: {heard:?}");
    }

    #[test]
    fn every_action_answers_with_a_cue() {
        // #586: every bound action has feedback, and its sound is in the bank.
        let equip = [
            "equip/gun",
            "equip/shoulder",
            "equip/throw",
            "equip/swing",
            "equip/plant",
            "equip/radio",
            "equip/carry",
            "equip/point",
            "equip/brace",
        ];
        for a in tt_ui::input::Bindings::default().0.keys() {
            let (sound, visual) = feedback_of(*a);
            assert!(!visual.is_empty(), "{a:?}");
            match sound {
                Some("equip/*") => {
                    for c in equip {
                        assert!(tt_audio::engine::has_cue(c), "{c}");
                    }
                }
                Some(c) => assert!(tt_audio::engine::has_cue(c), "{a:?}: {c}"),
                None => {}
            }
        }
    }

    #[test]
    fn cursor_weapons_preview_and_jump_to_enemies() {
        // #262.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        while g.world.active.is_none()
            || g.world.turn.phase != TurnPhase::Aim
            || g.world.turn.weapon.is_none()
        {
            g.update(STEP_S);
        }
        let girder = g.content.weapons.id_of("girder").unwrap();
        g.input
            .push_command(Command::SelectWeapon { weapon: girder });
        for _ in 0..10 {
            g.update(STEP_S);
        }
        assert_eq!(g.world.turn.weapon, Some(girder));
        g.update_cursor(STEP_S as f32);
        let f = tt_render::scene::to_f32;
        let me = g.world.worms.get(g.world.active.unwrap().worm).unwrap().pos;
        let me = Vec2::new(f(me.x), f(me.y));
        let ctx = Game::map_context(&g.world, &g.content);
        // In the sky: green. Deep in the ground: red.
        g.input.place_cursor([me.x, me.y - 150.0], &ctx, false);
        let p = g.cursor_preview();
        assert_eq!(p.len(), 1);
        assert!(p[0].2[1] > p[0].2[0], "green in the sky");
        assert!((p[0].1.x - 70.0).abs() < 0.5, "the girder's 70 px bar");
        g.input.place_cursor([me.x, me.y + 80.0], &ctx, false);
        assert!(g.cursor_preview()[0].2[0] > 0.9, "red underground");
        // The mouse moves the cursor too.
        let screen = g
            .camera
            .render_camera()
            .world_to_screen(me - Vec2::new(30.0, 100.0));
        g.mouse_moved(screen);
        let c = g.input.cursor().unwrap();
        assert!((Vec2::new(c[0], c[1]) - (me - Vec2::new(30.0, 100.0))).length() < 1.0);
        // Ctrl+Tab jumps to an enemy, not the grid.
        g.input.key_down("ControlLeft".into());
        key(&mut g, "Tab", 1);
        assert!(!g.grid.open);
        let c = g.input.cursor().unwrap();
        let team = g.world.turn.team.unwrap();
        let on_enemy = g.world.worms.iter().any(|(_, w)| {
            w.team != team
                && (Vec2::new(f(w.pos.x), f(w.pos.y)) - Vec2::new(c[0], c[1])).length() < 1.0
        });
        assert!(on_enemy, "{c:?}");
        g.input.key_up(&"ControlLeft".into());
        // An air strike previews one drop line per bomb, each ending in a mark.
        let strike = g.content.weapons.id_of("air_strike").unwrap();
        g.world.turn.weapon = Some(strike);
        let marks = g
            .cursor_preview()
            .iter()
            .filter(|(_, s, _)| s.x == 8.0)
            .count();
        let tt_content::weapon::LaunchKind::AirStrike(a) =
            &g.content.weapons.get(strike).unwrap().launch
        else {
            panic!("air strike");
        };
        assert_eq!(marks, a.count as usize);
    }

    #[test]
    fn end_screen_stats_and_rematch() {
        // #264.
        use tt_proto::{DamageSource, SimEvent, WeaponId};
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        g.update(STEP_S);
        let of = |t: u8| {
            g.world
                .worms
                .iter()
                .filter(|(_, w)| w.team.0 == t)
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        };
        let (a, b) = (of(0), of(1));
        let by = |k| DamageSource::Weapon {
            weapon: WeaponId(0),
            by: Some(k),
        };
        g.frame_events = vec![
            SimEvent::TurnStarted {
                team: TeamId(0),
                worm: a[0],
            },
            SimEvent::Damaged {
                worm: b[0],
                amount: 30,
                source: by(a[0]),
            },
            SimEvent::Damaged {
                worm: b[1],
                amount: 15,
                source: by(a[0]),
            },
            SimEvent::Damaged {
                worm: a[1],
                amount: 10,
                source: by(a[0]),
            }, // own team
            SimEvent::Died {
                worm: b[0],
                source: by(a[0]),
            },
            SimEvent::Damaged {
                worm: b[1],
                amount: 5,
                source: DamageSource::Fall,
            },
        ];
        g.tally();
        g.frame_events = vec![
            SimEvent::TurnStarted {
                team: TeamId(1),
                worm: b[1],
            },
            SimEvent::Damaged {
                worm: a[0],
                amount: 20,
                source: by(b[1]),
            },
        ];
        g.tally();
        let want0 = TeamStats {
            damage: 45,
            kills: 1,
            turns: 1,
            best_shot: 45,
        };
        let want1 = TeamStats {
            damage: 20,
            kills: 0,
            turns: 1,
            best_shot: 20,
        };
        assert_eq!(g.stats[..2], [want0, want1]);
        // R is a rematch once it's over.
        g.world.turn.phase = TurnPhase::MatchOver {
            winner: Some(TeamId(0)),
        };
        assert!(g.overlay_key("KeyR"));
        assert_eq!(g.request, Some(Request::Restart));
    }

    #[test]
    fn net_status_says_what_the_network_is_doing() {
        // #265.
        assert_eq!(net_status_text(None, None, 0.0), None);
        assert_eq!(
            net_status_text(None, Some((PeerId(2), 30_000)), 6.2).as_deref(),
            Some("Waiting for peer 2... (dropping in 24 s)")
        );
        let dir = PathBuf::from("/tmp/dump");
        assert_eq!(
            net_status_text(Some((812, Some(dir))), Some((PeerId(2), 30_000)), 0.0).as_deref(),
            Some("Desync at tick 812 - match halted. Dump saved to /tmp/dump"),
            "a desync wins"
        );
        // A healthy local match says nothing.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        g.update(STEP_S);
        assert_eq!(g.net_status(), None);
    }

    #[test]
    fn controls_card_opens_on_the_first_turn_and_any_key_closes_it() {
        // #266.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        assert!(!g.input.settings.seen_controls);
        while g.world.turn.phase != TurnPhase::Aim {
            assert!(!g.help, "not before the turn starts");
            g.update(STEP_S);
        }
        assert!(g.help, "shown on the first local turn");
        assert!(g.overlay_key("Space"), "the key is used up closing it");
        assert!(!g.help);
        assert!(g.input.settings.seen_controls, "remembered");
        key(&mut g, "KeyH", 1);
        assert!(g.help, "H opens it");
        assert!(g.overlay_key("KeyH"));
        assert!(!g.help);
        // A small window pages it (#389): PgDn/PgUp flip, other keys still close.
        g.set_viewport(Vec2::new(800.0, 360.0));
        key(&mut g, "KeyH", 1);
        assert!(g.help);
        let pages = g.help_layout().pages;
        assert!(pages > 1, "800 x 360 needs pages");
        assert!(g.overlay_key("PageDown"));
        assert!(g.help && g.help_page == 1);
        assert!(g.overlay_key("PageUp"));
        assert!(g.help && g.help_page == 0);
        assert!(g.overlay_key("Space"));
        assert!(!g.help);
        // Once seen, the next match doesn't open it by itself.
        let mut g2 = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        g2.input.settings.seen_controls = true;
        while g2.world.turn.phase != TurnPhase::Aim {
            g2.update(STEP_S);
        }
        g2.update(STEP_S);
        assert!(!g2.help);
    }

    #[test]
    fn tutorial_tips_follow_play_and_can_be_turned_off() {
        // #68.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        while g.world.turn.phase != TurnPhase::Aim {
            g.update(STEP_S);
        }
        assert!(g.help, "the controls card comes first");
        assert_eq!(g.tutorial_text(), None, "no tip over the card");
        g.overlay_key("Space");
        g.update(STEP_S);
        assert_eq!(
            g.tutorial_text().as_deref(),
            Some("Tip 1/6: Walk with A / D")
        );
        key(&mut g, "ArrowRight", 5);
        assert_eq!(
            g.tutorial_text().as_deref(),
            Some("Tip 2/6: Aim with W / S")
        );
        key(&mut g, "Escape", 1);
        assert!(g.paused);
        g.overlay_key("KeyO");
        assert!(
            g.tutorial.done() && g.input.settings.tutorial_done,
            "off for good"
        );
        g.overlay_key("Escape");
        g.update(STEP_S);
        assert_eq!(g.tutorial_text(), None);
    }

    #[test]
    fn between_turns_the_camera_stays_on_the_outcome() {
        // #347: the turn ends at once (a skip), the outcome is held through the pause, and
        // the camera doesn't cut back to the last shooter; the next-up plate shows.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        while g.time < 3.0 || g.world.active.is_none() || g.world.turn.phase != TurnPhase::Aim {
            g.update(STEP_S);
        }
        g.input.push_command(Command::SkipTurn);
        while !matches!(g.world.turn.phase, TurnPhase::Interlude { .. }) {
            g.update(STEP_S);
        }
        assert!(g.snapshots.1.turn.next_up.is_some(), "who plays next");
        let blast = Vec2::new(77.0, 66.0);
        g.frame_events = vec![tt_proto::SimEvent::Explosion {
            pos: tt_proto::Vec2Fx::new(tt_proto::Fx::from_int(77), tt_proto::Fx::from_int(66)),
            radius: tt_proto::Fx::from_int(20),
            shake: tt_proto::Fx::ZERO,
            weapon: None,
        }];
        g.follow();
        assert_eq!(g.camera.target, Some(blast));
        let start = g.time;
        while matches!(g.world.turn.phase, TurnPhase::Interlude { .. }) {
            g.update(STEP_S);
            // The outcome holds the camera, until a crate still parachuting down takes it
            // (#347): whether one falls depends on the map's seed.
            if matches!(g.world.turn.phase, TurnPhase::Interlude { .. })
                && g.falling_crate().is_none()
            {
                assert_eq!(g.camera.target, Some(blast), "at {:.2} s", g.time - start);
            }
        }
        assert!(g.time - start > 1.0);
    }

    /// What a human gets from selecting `weapon` and tapping Fire (Enter) once (#348): whether the
    /// sim showed a `Fired`, and every toast seen along the way.
    fn tap(scheme: &str, weapon: tt_proto::WeaponId) -> (Game, bool, Vec<String>) {
        let mut g = Game::new(
            &MatchConfig {
                modifiers: Default::default(),
                scheme: scheme.into(),
                ..cfg(false)
            },
            Vec2::new(1280.0, 720.0),
        )
        .unwrap();
        while g.world.active.is_none() || g.world.turn.phase != TurnPhase::Aim {
            g.update(STEP_S);
        }
        let mut fired = false;
        let mut toasts = Vec::new();
        // Only this weapon's `Fired` counts: after a refused pick, Enter fires whatever was
        // already selected.
        let watch = |g: &mut Game, toasts: &mut Vec<String>, fired: &mut bool| {
            *fired |= g
                .frame_events
                .iter()
                .any(|e| matches!(e, tt_proto::SimEvent::Fired { weapon: w, .. } if *w == weapon));
            if let Some(t) = g.toast().map(str::to_owned) {
                if toasts.last() != Some(&t) {
                    toasts.push(t);
                }
            }
        };
        g.input.push_command(Command::SelectWeapon { weapon });
        for _ in 0..12 {
            g.update(STEP_S);
            // As the window loop does: a cursor weapon shows its cursor on the worm.
            g.update_cursor(STEP_S as f32);
            watch(&mut g, &mut toasts, &mut fired);
        }
        g.input.key_down(KeyName::from("Enter"));
        g.ui_actions();
        g.update(STEP_S);
        watch(&mut g, &mut toasts, &mut fired);
        g.input.key_up(&KeyName::from("Enter"));
        g.ui_actions();
        for _ in 0..40 {
            g.update(STEP_S);
            watch(&mut g, &mut toasts, &mut fired);
        }
        (g, fired, toasts)
    }

    #[test]
    fn every_fired_weapon_lets_the_turn_move_on() {
        // #660: a carpet bomb's bomb that came to rest never went off and held the turn in
        // Flight until the cap, the clock running down with nothing happening. Every
        // weapon, fired by a human tap, must let Flight end within 20 s.
        let probe = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        let mut g0 = probe;
        while g0.world.active.is_none() || g0.world.turn.phase != TurnPhase::Aim {
            g0.update(STEP_S);
        }
        for e in g0.grid_entries() {
            let (mut g, fired, _) = tap("intermediate", e.weapon);
            if !fired {
                continue;
            }
            let id = g
                .content
                .weapons
                .get(e.weapon)
                .map_or("?", |w| w.id.as_str())
                .to_owned();
            let mut t = 0.0;
            while g.world.turn.phase == TurnPhase::Flight {
                assert!(t < 20.0, "{id}: still in Flight after 20 s");
                g.update(STEP_S);
                t += STEP_S;
            }
        }
    }

    #[test]
    fn every_listed_weapon_answers_a_human_tap() {
        // #348: tests used AI-shaped input (hold FIRE|UP together, vehicle schemes), so the
        // jetpack and call-in bugs reached players. Every weapon the grid lists, under the
        // default scheme and with vehicles on, either does something lasting or says
        // specifically why not.
        const CATCH_ALL: [&str; 2] = ["Can't use that here", "Can't call that in here"];
        for scheme in ["intermediate", "vehicles_only"] {
            let g = Game::new(
                &MatchConfig {
                    modifiers: Default::default(),
                    scheme: scheme.into(),
                    ..cfg(false)
                },
                Vec2::new(1280.0, 720.0),
            )
            .unwrap();
            let mut g = g;
            while g.world.active.is_none() || g.world.turn.phase != TurnPhase::Aim {
                g.update(STEP_S);
            }
            let entries = g.grid_entries();
            assert!(!entries.is_empty());
            for e in entries {
                let (g, fired, toasts) = tap(scheme, e.weapon);
                let def = g.content.weapons.get(e.weapon).expect("weapon");
                let what = format!("{scheme}/{}: fired {fired}, toasts {toasts:?}", def.id);
                assert!(fired || !toasts.is_empty(), "silent: {what}");
                assert!(
                    toasts.iter().all(|t| !CATCH_ALL.contains(&t.as_str())),
                    "a catch-all refusal: {what}"
                );
                if fired {
                    let worm = g.world.turn.worm.and_then(|w| g.world.worms.get(w));
                    use tt_content::weapon::{LaunchKind, MovementSpec};
                    match &def.launch {
                        // A lit jetpack stays lit after a tap (#340).
                        LaunchKind::Movement(MovementSpec::Jetpack { .. }) => assert!(
                            worm.is_some_and(|w| matches!(
                                w.motion.tool,
                                tt_sim::worm::Tool::Jetpack { .. }
                            )),
                            "the jetpack went out: {what}"
                        ),
                        // A call-in boards its vehicle (#339).
                        LaunchKind::VehicleEntry(_) => assert!(
                            g.world
                                .turn
                                .worm
                                .is_some_and(|w| g.world.vehicle_of(w).is_some()),
                            "no vehicle boarded: {what}"
                        ),
                        _ => {}
                    }
                }
            }
        }
    }

    #[test]
    fn every_sim_event_has_a_presentation() {
        // §11.4 / #252 / #348: every `SimEvent` variant is consumed by the app, audio or HUD,
        // or opted out here with a reason. A new variant fails until it's handled.
        let sources = [
            include_str!("game.rs"),
            include_str!("main.rs"),
            include_str!("../../tt-audio/src/lib.rs"),
            include_str!("../../tt-audio/src/plan.rs"),
            include_str!("../../tt-ui/src/hud.rs"),
            include_str!("../../tt-render/src/scene.rs"),
            include_str!("../../tt-render/src/frame.rs"),
            include_str!("../../tt-render/src/lighting.rs"),
            include_str!("../../tt-render/src/scars.rs"),
        ]
        .concat();
        let proto = include_str!("../../tt-proto/src/event.rs");
        let start = proto.find("pub enum SimEvent").expect("SimEvent");
        let body = &proto[start..];
        let body = &body[..body.find("\n}").expect("end of enum")];
        // Opt-outs: presented from world state in the scene snapshot every frame, so they
        // need no event hook.
        const OPT_OUT: [(&str, &str); 6] = [
            (
                "ProjectileSpawned",
                "the projectile's sprite appears; Fired plays the sound",
            ),
            ("VehicleToggled", "the rider shows in or beside the vehicle"),
            (
                "EnvAnnounced",
                "the event banner (SceneSnapshot::env_incoming)",
            ),
            (
                "EnvStarted",
                "the active-events line (SceneSnapshot::env_active)",
            ),
            ("EnvEnded", "the active-events line drops it"),
            (
                "SuddenDeath",
                "telegraphed on the banner, then SUDDEN DEATH in env_active",
            ),
        ];
        let mut missing = Vec::new();
        for line in body.lines() {
            let l = line.trim_start();
            if line.starts_with("    ") && !line.starts_with("     ") {
                let name: String = l.chars().take_while(|c| c.is_alphanumeric()).collect();
                if name.is_empty() || !name.starts_with(|c: char| c.is_uppercase()) {
                    continue;
                }
                let used = sources.contains(&format!("SimEvent::{name}"))
                    || OPT_OUT.iter().any(|(n, _)| *n == name);
                if !used {
                    missing.push(name);
                }
            }
        }
        assert!(
            missing.is_empty(),
            "SimEvent variants with no presentation: {missing:?}"
        );
    }

    #[test]
    fn every_pickable_weapon_has_a_description() {
        // #359: the weapon grid's header says what the highlighted weapon does.
        let g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        let missing: Vec<&str> = g
            .content
            .weapons
            .iter()
            .filter(|(_, w)| {
                !w.tags.contains(&tt_content::weapon::Tag::Fragment)
                    && !w.tags.contains(&tt_content::weapon::Tag::VehicleOnly)
                    && !w.id.starts_with('~')
            })
            .filter(|(_, w)| !tt_ui::i18n::Strings::has("en-US", &format!("weapon-desc-{}", w.id)))
            .map(|(_, w)| w.id.as_str())
            .collect();
        assert!(missing.is_empty(), "no description: {missing:?}");
        let mut g = g;
        while g.world.active.is_none() {
            g.update(STEP_S);
        }
        assert!(g.grid_entries().iter().all(|e| !e.description.is_empty()));
        let mut grid = tt_ui::weapon_grid::WeaponGrid::default();
        let entries = g.grid_entries();
        let bazooka = g.content.weapons.id_of("bazooka");
        grid.handle(UiAction::WeaponGrid, &entries, bazooka);
        let mut b = tt_render::hud::HudBatch::default();
        grid.draw(&mut b, &entries, None, None, Vec2::new(1920.0, 1080.0), 1.0);
        let shown = b.items.iter().any(|i| {
            matches!(i, tt_render::hud::HudItem::Text { text, .. } if text.starts_with("Rocket that explodes"))
        });
        assert!(shown, "the header shows the bazooka's description");
    }

    #[test]
    fn call_ins_follow_the_scheme() {
        // #339: a scheme without vehicles lists no call-ins, and one picked anyway (a quick
        // slot) says why; the default scheme lists them, with a tank.
        let ready = |scheme: &str| {
            let mut g = Game::new(
                &MatchConfig {
                    modifiers: Default::default(),
                    scheme: scheme.into(),
                    ..cfg(false)
                },
                Vec2::new(1280.0, 720.0),
            )
            .unwrap();
            while g.world.active.is_none() || g.world.turn.phase != TurnPhase::Aim {
                g.update(STEP_S);
            }
            g
        };
        let is_call = |g: &Game, w: tt_proto::WeaponId| {
            matches!(
                g.content.weapons.get(w).map(|d| &d.launch),
                Some(tt_content::weapon::LaunchKind::VehicleEntry(_))
            )
        };
        let mut g = ready("pro");
        assert!(g.grid_entries().iter().all(|e| !is_call(&g, e.weapon)));
        let tank = g.content.weapons.id_of("call_tank").unwrap();
        g.input.push_command(Command::SelectWeapon { weapon: tank });
        through_delay(&mut g);
        g.update(STEP_S);
        assert_eq!(g.toast(), Some("Vehicles are off in this scheme"));

        let g = ready("intermediate");
        let calls: Vec<_> = g
            .grid_entries()
            .into_iter()
            .filter(|e| is_call(&g, e.weapon))
            .collect();
        assert_eq!(calls.len(), 6, "every kind is allowed");
        let t = calls.iter().find(|e| e.weapon == tank).expect("tank");
        assert_eq!(t.ammo, Some(1));
    }

    #[test]
    fn the_net_readout_shows_online_and_turns_amber_when_slow() {
        // #366.
        assert_eq!(
            net_stats_text(Some(84), 3, 0),
            ("PING 84 ms  DELAY 3  BEHIND 0".to_owned(), false)
        );
        assert!(
            net_stats_text(Some(NET_SLOW_RTT_MS + 1), 8, 0).1,
            "slow link"
        );
        assert!(
            net_stats_text(Some(20), 2, NET_BEHIND_TICKS + 1).1,
            "lagging"
        );
        assert_eq!(
            net_stats_text(None, 3, 0).0,
            "PING -- ms  DELAY 3  BEHIND 0"
        );
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        assert_eq!(g.net_stats(), None, "not in a local match");
        g.local_only = false;
        assert!(g.net_stats().is_some_and(|(t, _)| t.starts_with("PING")));
        g.input.settings.net_stats = false;
        assert_eq!(g.net_stats(), None, "turned off in settings");
    }

    #[test]
    fn every_theme_has_an_ambience_bed_and_a_particle_tint() {
        // #364: theme presentation reaches audio and particles.
        let content = crate::files::load_content().unwrap();
        assert_eq!(content.themes.len(), 8);
        for (id, t) in &content.themes {
            assert!(
                tt_audio::ambience_bed(&t.ambience).is_some(),
                "{id}: no bed for {}",
                t.ambience
            );
            assert!(t.particle_tint.rgb().is_some(), "{id}");
        }
        let beds: std::collections::BTreeSet<_> = content
            .themes
            .values()
            .filter_map(|t| tt_audio::ambience_bed(&t.ambience))
            .collect();
        assert_eq!(beds.len(), 8, "every theme sounds different");
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        assert_eq!(g.ambience(), "ambience/meadow");
        g.map.theme.0 = "arctic".into();
        assert_eq!(g.ambience(), "ambience/blizzard");
        assert!(g.particle_tint()[2] > 0.8, "snowy debris");
        g.map.theme.0 = "nowhere".into();
        assert_eq!(g.ambience(), "ambience/wind");
        assert_eq!(g.particle_tint(), tt_render::scene::DEFAULT_PARTICLE_TINT);
    }

    #[test]
    fn every_theme_has_its_own_music() {
        // #408: each theme names a track the synth has, and no two share one.
        let content = crate::files::load_content().unwrap();
        let tracks: std::collections::BTreeSet<_> = content
            .themes
            .iter()
            .map(|(id, t)| {
                tt_audio::music_track(&t.music)
                    .unwrap_or_else(|| panic!("{id}: no track for {:?}", t.music))
            })
            .collect();
        assert_eq!(
            tracks.len(),
            content.themes.len(),
            "every theme sounds different"
        );
        assert!(!tracks.contains("menu"), "the menu keeps its own");
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        assert_eq!(g.music(), "music/grassland");
        g.map.theme.0 = "nowhere".into();
        assert_eq!(g.music(), "music/menu");
    }

    #[test]
    fn a_saved_replay_plays_back_pauses_steps_and_seeks() {
        // #362.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/replays/hotseat-full-match.ttrp");
        let mut g = Game::from_replay(&path, Vec2::new(1280.0, 720.0)).unwrap();
        assert!(g.tutorial.done(), "no tips while watching");
        for _ in 0..120 {
            g.update(STEP_S);
        }
        assert!(g.world.tick >= 115, "plays at 1x: {}", g.world.tick);
        let (line, warn) = g.playback_status().unwrap();
        assert!(line.starts_with("REPLAY"), "{line}");
        assert_eq!(warn, None);
        assert!(g.playback_key("Space"));
        let t = g.world.tick;
        for _ in 0..30 {
            g.update(STEP_S);
        }
        assert_eq!(g.world.tick, t, "paused");
        g.playback_key("ArrowRight");
        assert_eq!(g.world.tick, t + 1, "one step");
        g.playback_key("ArrowLeft");
        g.playback_key("ArrowLeft");
        assert_eq!(g.world.tick, t - 1, "step back by seeking");
        assert!(g.terrain_reset, "a seek re-uploads the terrain");
        assert!(
            g.scar_rebuild.iter().all(tt_render::scars::marks),
            "and hands back only scar events"
        );
        g.playback_key("Home");
        assert_eq!(g.world.tick, 0);
        g.playback_key("PageDown");
        assert_eq!(
            g.world.tick,
            crate::playback::SNAPSHOT_TICKS.min(g.playback.as_ref().unwrap().final_tick)
        );
        g.playback_key("ArrowUp");
        assert_eq!(g.playback.as_ref().unwrap().rate(), 2.0);
        assert!(!g.playback_key("KeyZ"), "camera keys pass through");
        g.playback_key("Escape");
        assert_eq!(g.request, Some(Request::Quit));
        assert!(
            g.save_replay().unwrap().is_some_and(|p| p == path),
            "nothing new is saved"
        );
    }

    #[test]
    fn the_craft_tab_crafts_from_the_keyboard_and_says_why_not() {
        // #609: K opens the pane on its Craft tab; Enter crafts the highlighted recipe, or
        // says why it can't.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        while g.world.active.is_none() || g.world.turn.phase != TurnPhase::Aim {
            g.update(STEP_S);
        }
        assert!(g.world.rules.craft.enabled, "intermediate has crafting");
        let team = g.world.turn.team.unwrap();
        let recipe = g.content.craft.recipe_id("grapple_rope").unwrap();
        let dynamite = g.content.weapons.id_of("grapple_rope").unwrap();
        let at = |g: &Game| {
            g.craft_view()
                .entries
                .iter()
                .position(|e| e.recipe == recipe)
                .unwrap()
        };
        for t in &mut g.world.teams {
            t.salvage.clear();
            t.leader = None; // an alchemist leader (#715) would pay less
        }
        key(&mut g, "KeyK", 1);
        assert!(g.grid.open && g.grid.tab == tt_ui::weapon_grid::Tab::Craft);
        g.grid.craft_cursor = at(&g);
        g.ui_sounds.clear();
        key(&mut g, "Enter", 1);
        let toast = g.toast().unwrap_or_default().to_owned();
        assert!(toast.contains("needs"), "{toast}");
        assert!(g.ui_sounds.contains(&"ui/deny"));
        assert!(g.grid.open, "a refusal leaves the pane open");
        // With the materials it crafts: two more ropes.
        let k = g.world.rules.craft.kinds;
        let t = &mut g.world.teams[team.0 as usize];
        t.salvage.resize(g.content.craft.salvage.len(), 0);
        t.salvage[k.scrap.unwrap().0 as usize] = 1;
        t.salvage[k.wire.unwrap().0 as usize] = 2;
        let before = g.world.ammo(&g.content, team, dynamite);
        assert!(g.craft_view().entries[at(&g)].refusal.is_none());
        key(&mut g, "Enter", 1);
        assert!(!g.grid.open, "crafting closes the pane");
        let mut crafted = false;
        for _ in 0..30 {
            g.update(STEP_S);
            crafted |= g
                .frame_events
                .iter()
                .any(|e| matches!(e, tt_proto::SimEvent::Crafted { .. }));
        }
        assert!(crafted);
        assert_eq!(
            g.world.ammo(&g.content, team, dynamite),
            before.map(|n| n + 2)
        );
        assert_eq!(g.world.salvage_of(team, k.wire.unwrap()), 0);
        assert_eq!(g.world.turn.phase, TurnPhase::Aim, "crafting isn't a shot");
        // Q / E switch tabs while the pane is open.
        key(&mut g, "KeyK", 1);
        key(&mut g, "KeyQ", 1);
        assert_eq!(g.grid.tab, tt_ui::weapon_grid::Tab::Weapons);
    }

    #[test]
    fn refused_inputs_say_why() {
        // #253: no silent refusals.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        while g.world.active.is_none()
            || g.world.turn.phase != TurnPhase::Aim
            || g.world.turn.weapon.is_none()
        {
            g.update(STEP_S);
        }
        let mut toasts = Vec::new();
        let mut take = |g: &mut Game| {
            let t = g.toast().map(str::to_owned);
            assert_eq!(
                t.is_some(),
                g.ui_sounds.contains(&"ui/deny"),
                "a buzz with every toast"
            );
            g.toast = None;
            g.ui_sounds.clear();
            toasts.push(t);
        };
        // A locked or empty weapon, selected directly (as a quick slot does).
        let entries = g.grid_entries();
        let locked = entries
            .iter()
            .find(|e| !e.usable())
            .expect("the scheme locks something");
        g.input.push_command(Command::SelectWeapon {
            weapon: locked.weapon,
        });
        through_delay(&mut g);
        g.update(STEP_S);
        take(&mut g);
        // A parachute on the ground can't engage.
        let chute = g.content.weapons.id_of("parachute").unwrap();
        g.input
            .push_command(Command::SelectWeapon { weapon: chute });
        for _ in 0..10 {
            g.update(STEP_S);
        }
        assert_eq!(g.world.turn.weapon, Some(chute));
        key(&mut g, "Enter", 2);
        for _ in 0..12 {
            g.update(STEP_S);
        }
        take(&mut g);
        // After firing, weapon keys do nothing.
        let bazooka = g.content.weapons.id_of("bazooka").unwrap();
        g.input
            .push_command(Command::SelectWeapon { weapon: bazooka });
        for _ in 0..10 {
            g.update(STEP_S);
        }
        key(&mut g, "Enter", 20);
        for _ in 0..10 {
            g.update(STEP_S);
        }
        assert!(g.world.turn.shots > 0);
        key(&mut g, "Tab", 1);
        take(&mut g);
        let toasts: Vec<String> = toasts.into_iter().map(|t| t.unwrap_or_default()).collect();
        assert!(
            toasts[0].ends_with("none left") || toasts[0].contains("locked for"),
            "{toasts:?}"
        );
        assert_eq!(toasts[1], "Only while falling");
        assert_eq!(toasts[2], "Can't change weapon after firing");
    }

    #[test]
    fn a_turn_banner_names_the_team_and_worm_and_marks_ai_turns() {
        // #250.
        let mut c = cfg(false);
        c.ai_teams = 1;
        let mut g = Game::new(&c, Vec2::new(1280.0, 720.0)).unwrap();
        let mut seen = Vec::new();
        for _ in 0..4000 {
            g.update(STEP_S);
            g.build_hud();
            if let Some(b) = g.hud.0.turn_banner(g.time()) {
                if seen.last() != Some(&b.to_owned()) {
                    seen.push(b.to_owned());
                }
            }
            if seen.iter().any(|b| b.ends_with("(AI)")) && seen.iter().any(|b| !b.contains('(')) {
                break;
            }
            // Pass our turns quickly.
            if g.world.turn.phase == TurnPhase::Aim {
                g.input.push_command(Command::SkipTurn);
            }
        }
        assert!(
            seen.iter()
                .any(|b| b.starts_with("CLASSIC - ") || b.starts_with("PIRATES - ")),
            "{seen:?}"
        );
        assert!(
            seen.iter().any(|b| b.ends_with("(AI)")),
            "the AI's turn is marked: {seen:?}"
        );
        assert!(
            seen.iter().any(|b| !b.contains('(')),
            "ours isn't: {seen:?}"
        );
    }

    #[test]
    fn each_team_starts_its_turn_with_its_last_weapon() {
        // #251: hot-seat, two local teams.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        let bazooka = g.content.weapons.id_of("bazooka").unwrap();
        let grenade = g.content.weapons.id_of("grenade").unwrap();
        // Run until a team is aiming with a weapon in hand; return (team, weapon).
        let aiming = |g: &mut Game| {
            for _ in 0..3000 {
                g.update(STEP_S);
                if g.world.turn.phase == TurnPhase::Aim {
                    if let (Some(w), Some(a)) = (g.world.turn.weapon, g.world.active) {
                        return (g.world.worms.get(a.worm).unwrap().team, w);
                    }
                }
            }
            panic!("no weapon was restored");
        };
        let skip = |g: &mut Game| {
            g.input.push_command(Command::SkipTurn);
            let t = g.world.turn.turn_number;
            for _ in 0..3000 {
                g.update(STEP_S);
                if g.world.turn.turn_number != t {
                    return;
                }
            }
        };
        let (first, w) = aiming(&mut g);
        assert_eq!(w, bazooka, "first turn: the bazooka");
        g.input
            .push_command(Command::SelectWeapon { weapon: grenade });
        for _ in 0..10 {
            g.update(STEP_S);
        }
        assert_eq!(g.world.turn.weapon, Some(grenade));
        skip(&mut g);
        let (second, w) = aiming(&mut g);
        assert_ne!(second, first);
        assert_eq!(w, bazooka, "the other team never picked one");
        skip(&mut g);
        let (again, w) = aiming(&mut g);
        assert_eq!(again, first);
        assert_eq!(w, grenade, "the first team gets its grenade back");
    }

    #[test]
    fn chat_goes_round_through_the_host() {
        // #288: a line said here is relayed by the host to every client, this one included.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        g.say("  good luck  ");
        for _ in 0..20 {
            g.update(STEP_S);
        }
        assert_eq!(g.chat.len(), 1, "{:?}", g.chat);
        let (who, text, _) = &g.chat[0];
        assert_eq!(text, "good luck", "trimmed by the host");
        assert!(who.starts_with("Player"), "labelled by team: {who}");
    }

    #[test]
    fn emotes_go_round_the_chat_relay_and_play_on_the_senders_team() {
        // #516: G sends an emote over chat; it comes back as an emote, not a chat line.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        for _ in 0..30 {
            g.update(STEP_S);
        }
        g.emote();
        g.emote(); // too soon: ignored
        for _ in 0..20 {
            g.update(STEP_S);
        }
        assert!(g.chat.is_empty(), "{:?}", g.chat);
        assert_eq!(g.emotes.len(), 1, "{:?}", g.emotes);
        let (team, what) = g.emotes[0];
        assert_eq!(what, Reaction::Wave);
        let playing = g
            .world
            .turn
            .team
            .and_then(|t| g.world.teams.get(t.0 as usize));
        assert_eq!(Some(team), playing.map(|t| t.palette_index));
        // A forged line naming a team the sender doesn't play is dropped.
        let other = g.world.teams.len() as u8 + 3;
        g.say(&format!("{EMOTE_PREFIX}dance {other}"));
        for _ in 0..20 {
            g.update(STEP_S);
        }
        assert_eq!(g.emotes.len(), 1);
    }

    #[test]
    fn e_gets_out_of_and_back_into_a_vehicle() {
        // #153: E reaches the sim as ToggleVehicle, through the mapper and the lockstep.
        let mut c = cfg(false);
        c.scheme = "vehicles_only".into();
        let mut g = Game::new(&c, Vec2::new(1280.0, 720.0)).unwrap();
        let tank = g.content.weapons.id_of("call_tank").expect("call_tank");
        // Skip turns until the call-in's delay is over.
        let ready = |g: &Game| {
            g.world.turn.phase == TurnPhase::Aim
                && g.world.turn.team.is_some_and(|t| {
                    g.world
                        .weapon_status(&g.content, t, tank)
                        .is_some_and(|s| s.usable())
                })
        };
        for _ in 0..20_000 {
            if ready(&g) {
                break;
            }
            if g.world.turn.phase == TurnPhase::Aim {
                g.input.push_command(Command::SkipTurn);
                through_delay(&mut g);
            }
            g.update(STEP_S);
        }
        assert!(ready(&g), "call_tank never unlocked");
        g.input.push_command(Command::SelectWeapon { weapon: tank });
        through_delay(&mut g);
        key(&mut g, "Enter", 1);
        for _ in 0..40 {
            g.update(STEP_S);
        }
        let me = g.world.active.expect("active").worm;
        let (id, _) = g
            .world
            .vehicle_of(me)
            .expect("the call-in boarded the tank");
        key(&mut g, "KeyE", 1);
        through_delay(&mut g);
        assert!(g.world.vehicle_of(me).is_none(), "E got out");
        for _ in 0..30 {
            g.update(STEP_S);
        }
        key(&mut g, "KeyE", 1);
        through_delay(&mut g);
        assert_eq!(
            g.world.vehicle_of(me).map(|(v, _)| v),
            Some(id),
            "E got back in"
        );
    }

    #[test]
    fn a_free_pan_holds_until_z_a_new_turn_or_a_shot() {
        // #154: follow() used to re-set the target every frame and drag the camera back.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        for _ in 0..30 {
            g.update(STEP_S);
        }
        let first = g.world.turn.team;
        assert!(first.is_some(), "a turn started");
        let settle = |g: &mut Game| {
            for _ in 0..90 {
                g.update(STEP_S);
            }
        };
        settle(&mut g);
        // Pan toward the middle of the map, so the bounds clamp can't move it back.
        let inward = if g.camera.camera.center.x > g.world.terrain.width() as f32 / 2.0 {
            150.0
        } else {
            -150.0
        };
        g.camera.pan_screen(Vec2::new(inward, 0.0));
        let panned = g.camera.camera.center;
        settle(&mut g);
        assert_eq!(g.camera.camera.center, panned, "the pan held");
        // Z hands the camera back.
        key(&mut g, "KeyZ", 1);
        assert!(!g.camera.manual);
        // So does walking the mole (#585).
        g.camera.pan_screen(Vec2::new(inward, 0.0));
        key(&mut g, "KeyD", 2);
        assert!(!g.camera.manual, "moving the mole brings the camera back");
        // So does a new turn.
        g.camera.pan_screen(Vec2::new(-150.0, 0.0));
        g.input.push_command(Command::SkipTurn);
        for _ in 0..600 {
            g.update(STEP_S);
            if g.world.turn.team != first && g.world.turn.team.is_some() {
                break;
            }
        }
        assert_ne!(g.world.turn.team, first, "the turn passed");
        g.update(STEP_S);
        assert!(!g.camera.manual, "a new turn releases the camera");
        // And a shot, within the same turn.
        settle(&mut g);
        let second = g.world.turn.team;
        g.camera.pan_screen(Vec2::new(-150.0, 0.0));
        settle(&mut g);
        assert!(g.camera.manual, "nothing released it yet");
        key(&mut g, "F1", 1);
        key(&mut g, "Enter", 20);
        let mut fired = false;
        for _ in 0..10 {
            g.update(STEP_S);
            fired |= g
                .frame_events
                .iter()
                .any(|e| matches!(e, tt_proto::SimEvent::Fired { .. }));
        }
        fired |= !matches!(g.world.turn.phase, tt_sim::turn::TurnPhase::Aim);
        assert!(fired, "the bazooka fired ({:?})", g.world.turn.phase);
        assert_eq!(g.world.turn.team, second, "same turn");
        assert!(!g.camera.manual, "firing releases the camera");
    }

    #[test]
    fn retreat_follows_the_worm_not_the_charge_it_left() {
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        while g.world.active.is_none() || g.world.turn.phase != TurnPhase::Aim {
            g.update(STEP_S);
        }
        // No warp pipes: a charge dropped into one comes out flying, and is followed.
        g.world.pipes.pipes.clear();
        let dynamite = g.content.weapons.id_of("dynamite").expect("dynamite");
        g.input
            .push_command(Command::SelectWeapon { weapon: dynamite });
        for _ in 0..10 {
            g.update(STEP_S);
        }
        key(&mut g, "Enter", 1);
        for _ in 0..120 {
            if matches!(g.world.turn.phase, TurnPhase::Retreat { .. }) {
                break;
            }
            g.update(STEP_S);
        }
        assert!(
            matches!(g.world.turn.phase, TurnPhase::Retreat { .. }),
            "{:?}",
            g.world.turn.phase
        );
        assert!(
            g.world.projectiles.iter().next().is_some(),
            "the fuse burns"
        );
        // Walk away for a second: the camera chases the worm, not the dynamite (#155).
        key(&mut g, "ArrowLeft", 60);
        let f = tt_render::scene::to_f32;
        let worm = g
            .world
            .active
            .and_then(|a| g.world.worms.get(a.worm))
            .map(|w| Vec2::new(f(w.pos.x), f(w.pos.y)))
            .unwrap();
        // (Where it's drawn, between the last two ticks, #578: within a step of it.)
        let target = g.camera.target.expect("following");
        assert!((target - worm).length() < 3.0, "{target} vs {worm}");
        // The resting charge doesn't hide nameplates, and nobody is aiming any more.
        let snap = SceneSnapshot::capture(&g.world, &g.content);
        assert!(snap.projectiles.iter().all(|p| p.waiting));
        assert!(snap.active.is_some_and(|a| !a.aiming));
    }

    #[test]
    fn x_switches_worms_under_manual_select() {
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        g.world.rules.worm_select = tt_sim::WormSelect::Manual;
        while g.world.active.is_none()
            || g.world.turn.phase != TurnPhase::Aim
            || g.world.turn.weapon.is_none()
        {
            g.update(STEP_S);
        }
        let first = g.world.turn.worm;
        key(&mut g, "KeyX", 1);
        through_delay(&mut g);
        assert_ne!(g.world.turn.worm, first, "switched");
        assert_eq!(g.world.active.map(|a| a.worm), g.world.turn.worm);
    }

    #[test]
    fn the_input_echo_never_moves_an_ai_worm() {
        // #157: holding an arrow during an AI turn flipped the AI worm's sprite.
        let mut c = cfg(false);
        c.ai_teams = 1;
        let mut g = Game::new(&c, Vec2::new(1280.0, 720.0)).unwrap();
        let ai = g.ai[0].0;
        let mut saw_ai_turn = false;
        for _ in 0..20_000 {
            g.input.key_down("ArrowLeft".into());
            g.update(STEP_S);
            let e = g.echo();
            match g.world.active {
                Some(a) if a.player == ai => {
                    saw_ai_turn = true;
                    assert_eq!(e.facing, None, "no echo on the AI's worm");
                    assert_eq!(e.aim_deg, None);
                    break;
                }
                Some(_) => assert!(e.facing.is_some(), "the human's own worm is echoed"),
                None => {}
            }
        }
        assert!(saw_ai_turn);
    }

    #[test]
    fn a_remote_player_joins_over_quic_and_both_sides_agree() {
        // #231: host-and-play with the second team joining over QUIC on loopback.
        remote_match(None, false);
    }

    #[test]
    fn a_remote_player_joins_through_a_relay_and_both_sides_agree() {
        // #50: the same, with the host registered at a relay.
        let relay = tt_net::Relay::spawn("127.0.0.1:0".parse().unwrap()).expect("relay");
        remote_match(Some(relay.local_addr()), false);
    }

    #[test]
    fn a_player_joins_over_webtransport_and_both_sides_agree() {
        // #378: the browser's way in, driven by the native WebTransport client.
        remote_match(None, true);
    }

    /// Host one team and have a second `Game` join for the other; both teams are AI, so
    /// turns pass by themselves.
    fn remote_match(relay: Option<std::net::SocketAddr>, web: bool) {
        let mut host_cfg = cfg(false);
        host_cfg.ai_teams = 1;
        host_cfg.net = NetMode::Host {
            bind: relay.unwrap_or_else(|| "127.0.0.1:0".parse().unwrap()),
            remote: 1,
            via_relay: relay.is_some(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let host = std::thread::spawn(move || {
            Game::new_with(&host_cfg, Vec2::new(1280.0, 720.0), |code| {
                tx.send(code).unwrap();
            })
        });
        let codes = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("lobby code");
        assert_eq!(
            codes.browser.is_some(),
            relay.is_none(),
            "browsers can't use the relay"
        );
        let mut join_cfg = cfg(false);
        join_cfg.ai_teams = 1;
        join_cfg.net = match (web, codes.browser) {
            (true, Some(b)) => NetMode::JoinWeb(b),
            _ => NetMode::Join(codes.native),
        };
        let mut guest = Game::new(&join_cfg, Vec2::new(1280.0, 720.0)).expect("join");
        let mut host = host.join().unwrap().expect("host");
        assert_eq!(host.client.slots(), [PlayerId(0)]);
        assert_eq!(guest.client.slots(), [PlayerId(1)]);
        assert_eq!(host.world.checksum(), guest.world.checksum(), "same match");
        let mut sums: [std::collections::BTreeMap<u64, u128>; 2] = Default::default();
        let t0 = web_time::Instant::now();
        // At least 900 ticks and a second turn: how long the first turn takes depends on
        // the map, which the content hash seeds.
        while (host.world.tick < 900 || guest.world.tick < 900 || host.world.turn.turn_number < 2)
            && host.world.tick < 6000
            && t0.elapsed() < std::time::Duration::from_secs(60)
        {
            for (k, g) in [&mut host, &mut guest].into_iter().enumerate() {
                g.update(STEP_S);
                sums[k].insert(g.world.tick, g.world.checksum());
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(
            host.world.tick >= 900 && guest.world.tick >= 900,
            "{} / {}",
            host.world.tick,
            guest.world.tick
        );
        let common: Vec<u64> = sums[0]
            .keys()
            .filter(|t| sums[1].contains_key(t))
            .copied()
            .collect();
        assert!(common.len() > 100);
        assert!(common.iter().all(|t| sums[0][t] == sums[1][t]), "desync");
        assert!(
            host.world.turn.turn_number >= 2,
            "turns pass between host and guest"
        );
    }

    #[test]
    fn an_online_rematch_brings_the_remote_player_along() {
        // #668: after a match against a remote player, the host's rematch used to build a
        // new endpoint nobody knew (its button did nothing) while the joiner reconnected as
        // a spectator and fast-forwarded through the old match. Now the next match starts
        // on the same connection and both sides play it from tick 0.
        let mut host_cfg = cfg(false);
        host_cfg.host = HostMode::Background;
        host_cfg.net = NetMode::Host {
            bind: "127.0.0.1:0".parse().unwrap(),
            remote: 1,
            via_relay: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let first = host_cfg.clone();
        let host = std::thread::spawn(move || {
            Game::new_with(&first, Vec2::new(1280.0, 720.0), |code| {
                tx.send(code).unwrap();
            })
        });
        let codes = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("lobby code");
        let mut join_cfg = cfg(false);
        join_cfg.net = NetMode::Join(codes.native);
        let mut guest = Game::new(&join_cfg, Vec2::new(1280.0, 720.0)).expect("join");
        let mut host = host.join().unwrap().expect("host");
        assert!(host.hosts() && !guest.hosts());
        // Both teams are human: whoever's turn it is surrenders, so the match ends.
        let t0 = web_time::Instant::now();
        while !(host.is_over() && guest.is_over())
            && t0.elapsed() < std::time::Duration::from_secs(60)
        {
            for g in [&mut host, &mut guest] {
                if g.local_active_team().is_some() && g.world.tick % 20 == 0 {
                    g.input.push_command(Command::Surrender);
                }
                g.update(STEP_S);
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(host.is_over() && guest.is_over(), "the match ended");
        let ended = host.world.checksum();

        // The joiner can't start one itself: it waits for the host.
        guest.over_at = Some(-10.0);
        for k in ["KeyR", "Enter"] {
            assert!(guest.overlay_key(k));
            assert_eq!(guest.request, None);
            assert_eq!(guest.toast(), Some(WAIT_FOR_HOST));
        }

        // The host's rematch (R): the same match again, on the same connection.
        let host_p = Box::new(host).rematch(&host_cfg).expect("host rematch");
        assert!(host_p.waits(), "it waits for the remote player");
        let host = std::thread::spawn(move || host_p.finish());
        // The joiner sees it and follows.
        let t0 = web_time::Instant::now();
        while guest.request != Some(Request::Follow)
            && t0.elapsed() < std::time::Duration::from_secs(10)
        {
            guest.update(STEP_S);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(guest.request, Some(Request::Follow));
        let mut guest = Box::new(guest)
            .rematch(&join_cfg)
            .expect("follow")
            .finish()
            .expect("guest's new match");
        let mut host = host.join().unwrap().expect("host's new match");
        assert_eq!((host.world.tick, guest.world.tick), (0, 0));
        assert!(!host.is_over() && !guest.is_over());
        assert_eq!(host.world.checksum(), guest.world.checksum(), "same match");
        assert_ne!(host.world.checksum(), ended);
        assert_eq!(host.header.seed, host_cfg.seed, "a rematch keeps the seed");
        assert_eq!(host.client.slots(), [PlayerId(0)]);
        assert_eq!(guest.client.slots(), [PlayerId(1)]);
        assert!(guest.request.is_none());

        // And they play it together, in step.
        let mut sums: [std::collections::BTreeMap<u64, u128>; 2] = Default::default();
        let t0 = web_time::Instant::now();
        while (host.world.tick < 120 || guest.world.tick < 120)
            && t0.elapsed() < std::time::Duration::from_secs(30)
        {
            for (k, g) in [&mut host, &mut guest].into_iter().enumerate() {
                g.update(STEP_S);
                sums[k].insert(g.world.tick, g.world.checksum());
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(host.world.tick >= 120 && guest.world.tick >= 120);
        let common: Vec<u64> = sums[0]
            .keys()
            .filter(|t| sums[1].contains_key(t))
            .copied()
            .collect();
        assert!(common.len() > 60);
        assert!(common.iter().all(|t| sums[0][t] == sums[1][t]), "desync");

        // A local match restarts the same way, without waiting on anyone.
        let local = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        let p = Box::new(local).rematch(&cfg(false)).expect("local rematch");
        assert!(!p.waits());
        let g = p.finish().expect("local restart");
        assert_eq!(g.world.tick, 0);
    }

    #[test]
    fn heavy_weapon_hits_earn_a_hit_stop_and_small_ones_do_not() {
        use tt_proto::{DamageSource, SimEvent, WeaponId, WormId};
        let hit = |amount, source| SimEvent::Damaged {
            worm: WormId(tt_proto::EntityId {
                index: 0,
                generation: 0,
            }),
            amount,
            source,
        };
        let weapon = DamageSource::Weapon {
            weapon: WeaponId(0),
            by: None,
        };
        assert_eq!(hit_stop_for(&[hit(10, weapon)]), 0.0);
        assert_eq!(hit_stop_for(&[hit(40, DamageSource::Fall)]), 0.0);
        assert!((hit_stop_for(&[hit(25, weapon)]) - 0.06).abs() < 1e-9);
        assert!((hit_stop_for(&[hit(60, weapon)]) - 0.10).abs() < 1e-9);
        assert!((hit_stop_for(&[hit(99, weapon)]) - 0.10).abs() < 1e-9);
        // The heaviest hit of the tick decides.
        let both = [hit(10, weapon), hit(45, weapon)];
        assert!(hit_stop_for(&both) > 0.06);
    }

    #[test]
    fn a_client_that_stalls_catches_up_with_the_host() {
        // A frame hitch on the host's game (its authority runs on, in the background) used
        // to leave it behind for the rest of the match: it stepped at most real time, so
        // its input reached the authority after those ticks had closed, landing late and
        // letting held buttons carry on (#484).
        let mut host_cfg = cfg(false);
        host_cfg.ai_teams = 1;
        host_cfg.host = HostMode::Background;
        host_cfg.net = NetMode::Host {
            bind: "127.0.0.1:0".parse().unwrap(),
            remote: 1,
            via_relay: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let host = std::thread::spawn(move || {
            Game::new_with(&host_cfg, Vec2::new(1280.0, 720.0), |code| {
                tx.send(code).unwrap();
            })
        });
        let codes = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("lobby code");
        let mut join_cfg = cfg(false);
        join_cfg.ai_teams = 1;
        join_cfg.net = NetMode::Join(codes.native);
        let mut guest = Game::new(&join_cfg, Vec2::new(1280.0, 720.0)).expect("join");
        let mut host = host.join().unwrap().expect("host");
        // Real-time frames for both, with the host's game frozen for 0.7 s in the middle.
        let frame = std::time::Duration::from_micros(16_667);
        let mut last = web_time::Instant::now();
        let start = last;
        let mut worst_after = 0usize;
        while start.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(frame.saturating_sub(last.elapsed()));
            let dt = last.elapsed().as_secs_f64();
            last = web_time::Instant::now();
            let t = start.elapsed().as_secs_f64();
            let stalled = (1.0..1.7).contains(&t);
            if !stalled {
                host.update(dt);
            }
            guest.update(dt);
            if t > 3.5 {
                worst_after = worst_after.max(host.client.buffered());
            }
        }
        assert!(host.world.tick > 120 && guest.world.tick > 120);
        let slack = host.client.delay() as usize + 3;
        assert!(
            worst_after <= slack,
            "the host stayed {worst_after} ticks behind (allowed {slack})"
        );
    }

    #[test]
    fn hot_seat_match_ends_saves_and_verifies() {
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        g.replay_dir = std::env::temp_dir().join(format!("tt-app-test-{}", std::process::id()));
        for _ in 0..10 {
            g.update(STEP_S);
        }
        let first = g.world.turn.team;
        assert!(first.is_some(), "a turn started");
        // Team A: select the bazooka (F1), charge and fire.
        key(&mut g, "F1", 1);
        key(&mut g, "Enter", 30);
        // Let the shot land, retreat run out, and the turn pass.
        for _ in 0..1200 {
            if g.world.turn.team != first {
                break;
            }
            g.update(STEP_S);
        }
        assert_ne!(g.world.turn.team, first, "turn passed to the other team");
        // Team B surrenders: send the command directly (the UI asks for confirmation first).
        g.input.push_command(Command::Surrender);
        for _ in 0..10 {
            g.update(STEP_S);
        }
        assert!(g.is_over(), "{:?}", g.world.turn.phase);
        let path = g.saved_replay.clone().expect("auto-saved");
        let replay = tt_replay::read(std::fs::read(&path).unwrap().as_slice()).unwrap();
        let report = tt_replay::verify(&replay, &g.content).expect("verifies");
        assert!(report.mismatches.is_empty() && report.compared > 0);
        let _ = std::fs::remove_dir_all(&g.replay_dir);
        // The client reported the end, so the host's session is in PostMatch (§12.5).
        g.update(STEP_S);
        assert_eq!(g.session_phase(), Some(tt_net::Phase::PostMatch));
    }

    #[test]
    fn a_local_match_starts_through_the_session_handshake() {
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        assert_eq!(g.session_phase(), Some(tt_net::Phase::InMatch));
        // The world came from the setup the host sent, and is what a replay rebuilds.
        let rebuilt = tt_replay::initial_world(&g.header, &g.content);
        assert_eq!(g.world.checksum(), rebuilt.checksum());
        for _ in 0..10 {
            g.update(STEP_S);
        }
        assert!(g.world.tick > 0);
    }

    #[test]
    fn a_desync_dump_holds_the_replay_and_this_world() {
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        g.desync_dir = std::env::temp_dir().join(format!("tt-app-desync-{}", std::process::id()));
        for _ in 0..40 {
            g.update(STEP_S);
        }
        let d = tt_net::Desync {
            tick: 30,
            values: vec![Some(1), Some(2)],
        };
        let dir = g.dump_desync(&d).unwrap().expect("dumped");
        assert!(dir.starts_with(&g.desync_dir));
        let report = std::fs::read_to_string(dir.join("report.txt")).unwrap();
        assert!(report.contains("Desync at tick 30."), "{report}");
        let state = std::fs::read_to_string(dir.join("state-local.txt")).unwrap();
        assert!(state.contains(&format!("checksum {:032x}", g.world.checksum())));
        let replay = tt_replay::read(&std::fs::read(dir.join("replay.ttrp")).unwrap()[..]).unwrap();
        assert_eq!(replay.final_tick, g.world.tick);
        tt_replay::verify(&replay, &g.content).expect("the dump re-simulates");
        // Only one dump per match: the recording ended with it.
        assert_eq!(g.dump_desync(&d).unwrap(), None);
        let _ = std::fs::remove_dir_all(&g.desync_dir);
    }

    #[test]
    fn fixed_step_is_frame_rate_independent() {
        let run = |fps: f64, seconds: f64| {
            let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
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
        let mut g = Game::new(&cfg(true), Vec2::new(1280.0, 720.0)).unwrap();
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
        through_delay(&mut g);
        assert!(!g.world.terrain.is_solid(x, y), "carved at the click");
        assert_ne!(g.world.checksum(), before);
    }

    #[test]
    fn every_listed_weapon_sounds_like_itself_when_picked_up() {
        // #586: each weapon family has its own equip sound in the bank.
        let g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        let mut kinds = std::collections::BTreeSet::new();
        for (_, w) in g.content.weapons.iter() {
            let cue = equip_cue(tt_render::scene::hold_of(w));
            assert!(tt_audio::engine::has_cue(cue), "{}: {cue}", w.id);
            kinds.insert(cue);
        }
        assert!(kinds.len() >= 7, "families: {kinds:?}");
    }

    #[test]
    fn walking_moles_make_footsteps_on_what_they_walk_on() {
        // #586: a step every half stride, by the ground under the feet.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        while g.world.active.is_none() || g.world.turn.phase != TurnPhase::Aim {
            g.update(STEP_S);
        }
        let mut heard = Vec::new();
        let me = g.world.active.expect("active").worm;
        let x = |g: &Game| tt_render::scene::to_f32(g.world.worms.get(me).expect("me").pos.x);
        let mut walked = 0.0;
        // Both ways, so a wall or a mole on one side (whatever the map) can't stop it.
        for key in ["KeyD", "KeyA"] {
            g.input.key_down(KeyName::from(key));
            for _ in 0..90 {
                let x0 = x(&g);
                let on = |g: &Game| {
                    g.world
                        .worms
                        .get(me)
                        .is_some_and(|w| w.motion.mode == tt_sim::worm::MovementMode::Walk)
                };
                let was = on(&g);
                g.update(STEP_S);
                // Only walking counts: a hop off a ledge carries it without steps.
                if was && on(&g) {
                    walked += (x(&g) - x0).abs();
                }
                heard.extend(g.foley.iter().map(|(c, ..)| *c));
            }
            g.input.key_up(&KeyName::from(key));
        }
        let steps = heard
            .iter()
            .filter(|c| c.starts_with("foley/step/"))
            .count();
        assert!(walked > 3.0 * STEP_PX, "it walked: {walked} px");
        // A step every half stride, give or take the one in progress at each turn.
        let want = (walked / STEP_PX) as usize;
        assert!(
            steps + 2 >= want && steps >= 2,
            "{steps} steps over {walked} px: {heard:?}"
        );
        for c in &heard {
            assert!(tt_audio::engine::has_cue(c), "{c}");
        }
    }

    #[test]
    fn shake_never_moves_the_hud() {
        // #590: screen-space HUD ignores the shake; world-anchored items (nameplates,
        // markers) move exactly with the world.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        while g.world.active.is_none() || g.world.turn.phase != TurnPhase::Aim {
            g.update(STEP_S);
        }
        for _ in 0..90 {
            g.update(STEP_S);
        }
        // Off-screen crate pings (loot caches, #694) point from the screen's edge toward
        // the crate, so they turn with the view by design; they have their own tests.
        g.snapshots.0.crates.clear();
        g.snapshots.1.crates.clear();
        let build = |g: &Game, cam: &tt_render::camera::Camera| {
            let mut state = tt_ui::hud::HudState::default();
            let mut b = tt_render::hud::HudBatch::default();
            state.build(
                &mut b,
                &g.snapshots.0,
                &g.snapshots.1,
                1.0,
                cam,
                None,
                1.0,
                0.0,
                tt_ui::hud::HudStyle::default(),
            );
            b.items
        };
        let calm = g.camera.camera;
        let shift = Vec2::new(9.0, -6.0); // world px
        let shaken = tt_render::camera::Camera {
            center: calm.center + shift,
            ..calm
        };
        let pos = |i: &tt_render::hud::HudItem| match i {
            tt_render::hud::HudItem::Rect { min, .. }
            | tt_render::hud::HudItem::Panel { min, .. } => *min,
            tt_render::hud::HudItem::Icon { center, .. } => *center,
            tt_render::hud::HudItem::Text { pos, .. } => *pos,
            #[allow(unreachable_patterns)]
            _ => Vec2::ZERO,
        };
        let a = build(&g, &calm);
        let b = build(&g, &shaken);
        assert_eq!(a.len(), b.len());
        let world = -shift * calm.zoom;
        let mut still = 0;
        for (x, y) in a.iter().zip(&b) {
            let d = pos(y) - pos(x);
            // Each axis stays still or follows the world: a plate pinned inside the
            // screen's edge (#636) follows the world on one axis only, and one held by
            // the edge in one frame and free in the other moves part of the way.
            let axis = |d: f32, w: f32| {
                d.abs() < 0.01 || (d - w).abs() < 0.01 || (d * w > 0.0 && d.abs() < w.abs())
            };
            // A plate by the turn dial's corner (#685) stacks below it in one frame and
            // not the other: it may jump down that column.
            let by_dial = pos(x).x.max(pos(y).x) > calm.viewport.x - 280.0;
            let ok = axis(d.x, world.x) && (axis(d.y, world.y) || by_dial);
            assert!(
                ok,
                "an item moved by {d}, neither 0 nor the world's {world}: {x:?} -> {y:?}"
            );
            still += usize::from(d.length() < 0.01);
        }
        assert!(
            still > 10,
            "the screen-space HUD is there and stayed put: {still}"
        );
    }

    #[test]
    fn the_craft_tab_fits_on_a_laptop_screen() {
        // #609, with #571's laptop sizes: every card and the tabs stay on screen.
        let g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        let entries = g.grid_entries();
        let mut view = g.craft_view();
        if view.entries.is_empty() {
            // Before the first turn: list every recipe as if it were the team's.
            view = tt_ui::weapon_grid::CraftView {
                entries: g
                    .content
                    .craft
                    .recipes
                    .iter()
                    .enumerate()
                    .map(|(i, r)| tt_ui::weapon_grid::CraftEntry {
                        recipe: tt_proto::RecipeId(i as u16),
                        name: r.name.clone(),
                        output: "x1".into(),
                        icon: "crate/weapon".into(),
                        inputs: Vec::new(),
                        refusal: None,
                    })
                    .collect(),
                pouch: Vec::new(),
            };
        }
        assert!(view.entries.len() >= 10);
        let mut grid = tt_ui::weapon_grid::WeaponGrid {
            craft_on: true,
            ..Default::default()
        };
        grid.handle(tt_ui::input::UiAction::CraftPane, &entries, None);
        grid.animate(1.0);
        for vp in [
            Vec2::new(1280.0, 720.0),
            Vec2::new(1366.0, 768.0),
            Vec2::new(1920.0, 1080.0),
        ] {
            let mut b = tt_render::hud::HudBatch::default();
            grid.draw(&mut b, &entries, Some(&view), None, vp, 1.0);
            for i in &b.items {
                if let tt_render::hud::HudItem::Rect { min, size, .. }
                | tt_render::hud::HudItem::Panel { min, size, .. } = i
                {
                    let max = *min + *size;
                    assert!(
                        min.x >= 0.0 && min.y >= 0.0 && max.x <= vp.x && max.y <= vp.y,
                        "{vp}: {min} {max}"
                    );
                }
            }
            // Every card can be found under the mouse where it's drawn.
            let c = grid.craft_at(&entries, &view, vp, 1.0, vp / 2.0 - Vec2::new(40.0, 0.0));
            assert!(c.is_some(), "{vp}: a card at the centre");
        }
    }

    #[test]
    fn weapon_grid_fits_on_screen_with_every_weapon() {
        let g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        let entries = g.grid_entries();
        let mut grid = tt_ui::weapon_grid::WeaponGrid::default();
        grid.handle(tt_ui::input::UiAction::WeaponGrid, &entries, None);
        grid.animate(1.0); // slid all the way in (#588)
        for vp in [Vec2::new(1600.0, 900.0), Vec2::new(1920.0, 1080.0)] {
            let mut b = tt_render::hud::HudBatch::default();
            grid.draw(&mut b, &entries, None, None, vp, 1.0);
            for i in &b.items {
                if let tt_render::hud::HudItem::Rect { min, size, .. }
                | tt_render::hud::HudItem::Panel { min, size, .. } = i
                {
                    let max = *min + *size;
                    assert!(
                        min.x >= 0.0 && min.y >= 0.0 && max.x <= vp.x && max.y <= vp.y,
                        "{vp}: {min} {max}"
                    );
                }
            }
        }
    }

    #[test]
    fn weapon_grid_and_hotbar_select_through_the_sim() {
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        while g.world.active.is_none() || g.world.turn.phase != TurnPhase::Aim {
            g.update(STEP_S);
        }
        // Let the turn's restored weapon (#251) land first.
        for _ in 0..30 {
            if g.world.turn.weapon.is_some() {
                break;
            }
            g.update(STEP_S);
        }
        assert!(g.world.turn.weapon.is_some());
        let press = |g: &mut Game, k: &str| {
            g.input.key_down(k.into());
            g.ui_actions();
            g.input.key_up(&k.into());
            g.update(STEP_S * 1.01);
            through_delay(g);
        };
        // Hotbar 2 = guns: the first usable one.
        press(&mut g, "Digit2");
        let sel = |g: &Game| {
            g.world
                .turn
                .weapon
                .and_then(|w| g.content.weapons.get(w))
                .map(|w| w.id.clone())
        };
        let first_gun = sel(&g).expect("a gun");
        assert_eq!(
            g.content
                .weapons
                .get(g.world.turn.weapon.unwrap())
                .unwrap()
                .category,
            tt_content::weapon::Category::Hitscan
        );
        // E cycles within guns.
        press(&mut g, "KeyE");
        assert_ne!(sel(&g).as_deref(), Some(first_gun.as_str()));
        // Tab opens the grid on the current weapon; Up moves to Projectile; Enter selects.
        let pos = g
            .world
            .active
            .and_then(|a| g.world.worms.get(a.worm))
            .unwrap()
            .pos;
        press(&mut g, "Tab");
        assert!(g.grid.open);
        press(&mut g, "ArrowUp");
        press(&mut g, "Enter");
        assert!(!g.grid.open);
        let w = g.content.weapons.get(g.world.turn.weapon.unwrap()).unwrap();
        assert_eq!(w.category, tt_content::weapon::Category::Projectile);
        let after = g
            .world
            .active
            .and_then(|a| g.world.worms.get(a.worm))
            .unwrap()
            .pos;
        assert_eq!(pos, after, "grid keys never moved or jumped the worm");
        // Holding the confirm key across later ticks (#152): Tab, then Enter or Space held
        // for 10 frames, neither jumps nor fires.
        for key in ["Enter", "Space"] {
            press(&mut g, "Tab");
            assert!(g.grid.open);
            g.input.key_down(key.into());
            g.ui_actions();
            for _ in 0..10 {
                g.update(STEP_S * 1.01);
            }
            g.input.key_up(&key.into());
            through_delay(&mut g);
            assert!(!g.grid.open);
            assert_eq!(g.world.turn.phase, TurnPhase::Aim, "{key} fired");
            let now = g
                .world
                .active
                .and_then(|a| g.world.worms.get(a.worm))
                .unwrap()
                .pos;
            assert_eq!(pos, now, "{key} jumped");
        }
        // Fragments are never listed.
        assert!(g.grid_entries().iter().all(|e| !g
            .content
            .weapons
            .get(e.weapon)
            .unwrap()
            .tags
            .contains(&tt_content::weapon::Tag::Fragment)));
    }

    #[test]
    fn an_ai_team_plans_off_thread_and_fires() {
        let mut c = cfg(false);
        c.ai_teams = 1;
        c.ai_level = 3;
        let mut g = Game::new(&c, Vec2::new(1280.0, 720.0)).unwrap();
        let ai_player = g.ai[0].0;
        let mut fired = false;
        for _ in 0..4000 {
            // The human (the other team) skips each of its turns at once.
            if g.world.active.is_some_and(|a| a.player != ai_player)
                && matches!(g.world.turn.phase, tt_sim::turn::TurnPhase::Aim)
                && g.pending.is_empty()
            {
                g.pending.push(Command::SkipTurn);
            }
            g.update(STEP_S);
            fired |= g.frame_events.iter().any(|e| {
                matches!(e, tt_proto::SimEvent::Fired { worm, .. }
                    if g.world.worms.get(*worm).is_some_and(|w| w.team.0 == ai_player.0))
            });
            if fired {
                break;
            }
            // Give the worker thread a moment when it is planning.
            if g.thinking.is_some() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        assert!(fired, "the AI never fired");
    }

    #[test]
    fn background_host_keeps_pace_with_wall_time_and_records_a_verifiable_replay() {
        // The windowed game's setup: the authority on tokio, frames arriving asynchronously.
        let mut c = cfg(false);
        c.host = HostMode::Background;
        let mut g = Game::new(&c, Vec2::new(1280.0, 720.0)).unwrap();
        let start = web_time::Instant::now();
        let mut last = start;
        while start.elapsed() < std::time::Duration::from_millis(1500) {
            std::thread::sleep(std::time::Duration::from_millis(4));
            let now = web_time::Instant::now();
            g.update(now.duration_since(last).as_secs_f64());
            last = now;
        }
        // ~90 ticks in 1.5 s; allow for a slow CI machine but not for a stalled pipeline.
        assert!(g.world.tick >= 60, "only {} ticks in 1.5 s", g.world.tick);
        assert!(g.world.turn.team.is_some(), "a turn started");
        // Everything stepped came from the authority and was recorded.
        let rec = g.recorder.take().unwrap();
        let bytes = rec.finish(g.world.tick, g.world.checksum()).unwrap();
        let replay = tt_replay::read(&bytes[..]).unwrap();
        tt_replay::verify(&replay, &g.content).expect("verifies");
    }

    #[test]
    fn weapon_fire_cues_get_a_fitting_sound() {
        // Only guns may fall back to the generic gunshot (#164).
        let g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        for (_, w) in g.content.weapons.iter() {
            let cue = &w.sounds.fire;
            if cue.is_empty() {
                continue;
            }
            let gun = matches!(w.category, tt_content::weapon::Category::Hitscan);
            assert!(
                gun || tt_audio::resolve_cue(cue) != "fire/generic",
                "{}: {cue} plays a gunshot",
                w.id
            );
        }
    }

    #[test]
    fn lava_glow_only_scans_maps_with_lava() {
        // #166: the lava light scan is skipped on maps without lava.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        assert!(!g.has_lava(), "classic hills");
        let mut c = cfg(false);
        c.map_type = Some("volcano".into());
        let mut g = Game::new(&c, Vec2::new(1280.0, 720.0)).unwrap();
        assert!(g.has_lava(), "a volcano");
        // Lava that appears later (an eruption, a lava bomb) is noticed within a second.
        let mut g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        assert!(!g.has_lava());
        for y in 100..110 {
            for x in 100..110 {
                g.world.terrain.set(x, y, tt_terrain::materials::LAVA);
            }
        }
        g.time += 1.1;
        assert!(g.has_lava());
    }

    #[test]
    fn audio_context_maps_weapons_and_worms() {
        let g = Game::new(&cfg(false), Vec2::new(1280.0, 720.0)).unwrap();
        let ctx = g.audio_context();
        assert_eq!(ctx.fire_cues.len(), g.content.weapons.len());
        let bz = g.content.weapons.id_of("bazooka").unwrap();
        assert_eq!(ctx.fire_cues[bz.0 as usize], "fire/rocket");
        assert_eq!(ctx.impact_cues.len(), g.content.weapons.len());
        assert_eq!(ctx.team_of.len(), g.world.worms.iter().count());
        let l = g.listener();
        assert!(l.half_extent[0] > 0.0 && l.half_extent[1] > 0.0);
    }
}
