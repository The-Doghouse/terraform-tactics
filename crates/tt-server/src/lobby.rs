//! Lobbies and live matches for the HTTP service (§12.2, §12.5, §13.2, #281).
//!
//! A [`Lobby`] is a match being set up: a scheme, a map, and team slots, each played by a
//! **human** (someone who joins over QUIC with the lobby's code) or the **AI**. The lobby's
//! QUIC host endpoint exists from creation, so its join code can be shared at once; players
//! who connect early wait until the start.
//!
//! [`Lobby::start`] runs the match on its own thread:
//! - a [`Session`] over a [`Mux`] of an in-memory link (to the house client) and the QUIC
//!   host (to the humans, assigned to human slots in connection order);
//! - the **house client**, an in-process `LockstepClient` that plays every AI slot and
//!   watches the match: it publishes [`MatchStatus`] (`GET /matches/{id}`) and every tick's
//!   `SimEvent`s as JSON lines ([`MatchFeed::events`], `GET /matches/{id}/events`, SSE).
//!
//! Matches with humans run at the humans' pace (the authority closes ticks as their input
//! arrives). An all-AI match runs in real time, or as fast as it steps when created
//! `fast` (for tests and AI showcases).

use crate::authority::AuthorityConfig;
use crate::session::{Session, SessionConfig};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tt_net::session::{decode_setup, encode_setup, SessionClient, SessionEvent};
use tt_net::{Manifest, Mux, PeerId, Phase, QuicEndpoint, WorldSim};
use tt_proto::{MapParams, MapSize, MapTypeId, PlayerId, TeamId, ThemeId};
use tt_replay::{PlayerInfo, ReplayHeader};
use tt_sim::turn::TurnPhase;
use tt_sim::{Content, World};

/// Who plays a slot (one team each).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Slot {
    /// A person, joining over the network with the lobby code.
    Human,
    /// The AI, at a tier 1–5.
    Ai {
        /// Difficulty tier.
        level: u8,
    },
}

/// How a lobby's match is set up.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LobbyConfig {
    /// Display name.
    pub name: String,
    /// Scheme preset id.
    #[serde(default = "default_scheme")]
    pub scheme: String,
    /// Map type (generators, or an imported map's id).
    #[serde(default = "default_map")]
    pub map_type: String,
    /// Theme id.
    #[serde(default = "default_theme")]
    pub theme: String,
    /// `small`, `medium`, `large` or `huge`.
    #[serde(default = "default_size")]
    pub size: String,
    /// Match seed.
    #[serde(default = "one")]
    pub seed: u64,
    /// One per team, 2–8.
    pub slots: Vec<Slot>,
    /// All-AI matches: step as fast as possible rather than in real time.
    #[serde(default)]
    pub fast: bool,
}

fn default_scheme() -> String {
    "intermediate".into()
}
fn default_map() -> String {
    "classic_hills".into()
}
fn default_theme() -> String {
    "grassland".into()
}
fn default_size() -> String {
    "small".into()
}
fn one() -> u64 {
    1
}

impl LobbyConfig {
    /// Problems that would stop the match from starting.
    pub fn check(&self, base: &Content) -> Result<(), String> {
        if !(2..=8).contains(&self.slots.len()) {
            return Err(format!(
                "{} slots; a match has 2 to 8 teams",
                self.slots.len()
            ));
        }
        if let Some(Slot::Ai { level }) = self
            .slots
            .iter()
            .find(|s| matches!(s, Slot::Ai { level } if !(1..=5).contains(level)))
        {
            return Err(format!("AI level {level} is outside 1–5"));
        }
        if !base.schemes.contains_key(&self.scheme) {
            return Err(format!("no scheme preset {:?}", self.scheme));
        }
        if !["small", "medium", "large", "huge"].contains(&self.size.as_str()) {
            return Err(format!(
                "size {:?} isn't small, medium, large or huge",
                self.size
            ));
        }
        Ok(())
    }

    /// Human slots.
    pub fn humans(&self) -> usize {
        self.slots
            .iter()
            .filter(|s| matches!(s, Slot::Human))
            .count()
    }
}

/// One team's state in a running match.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct TeamStatus {
    /// Team index.
    pub team: u8,
    /// Total health of living worms, HP.
    pub health: i64,
    /// Living worms.
    pub alive: u32,
}

/// A live summary (`GET /matches/{id}`).
#[derive(
    Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct MatchStatus {
    /// `waiting`, `starting`, `playing`, `over` or `failed`.
    pub state: String,
    /// Sim tick.
    pub tick: u64,
    /// Turn number.
    pub turn: u32,
    /// Whose turn it is.
    pub active_team: Option<u8>,
    /// Every team.
    pub teams: Vec<TeamStatus>,
    /// The winner, once over (`None` on a draw).
    pub winner: Option<u8>,
    /// Why it failed, if it did.
    pub error: Option<String>,
}

/// What a running match shares with the API.
pub struct MatchFeed {
    /// The latest summary.
    pub status: Mutex<MatchStatus>,
    /// Each tick's `SimEvent`s, one JSON object per event.
    pub events: tokio::sync::broadcast::Sender<String>,
    stop: AtomicBool,
    /// Chat lines to send into the match (`POST /matches/{id}/chat`).
    outbox: Mutex<Vec<String>>,
}

impl MatchFeed {
    fn new() -> Arc<MatchFeed> {
        let (events, _) = tokio::sync::broadcast::channel(4096);
        Arc::new(MatchFeed {
            status: Mutex::new(MatchStatus {
                state: "waiting".into(),
                ..MatchStatus::default()
            }),
            events,
            stop: AtomicBool::new(false),
            outbox: Mutex::new(Vec::new()),
        })
    }

    /// The latest summary.
    pub fn status(&self) -> MatchStatus {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Say `text` in the match's chat (as the server).
    pub fn say(&self, text: &str) {
        if let Ok(mut o) = self.outbox.lock() {
            o.push(text.to_owned());
        }
    }

    /// Ask the match to stop (the lobby was deleted).
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    fn set(&self, f: impl FnOnce(&mut MatchStatus)) {
        if let Ok(mut s) = self.status.lock() {
            f(&mut s);
        }
    }
}

/// A lobby (see the [module docs](self)).
pub struct Lobby {
    /// Id.
    pub id: String,
    /// The setup (editable until the start).
    pub config: LobbyConfig,
    /// Names of players who asked to join, in order.
    pub players: Vec<String>,
    /// The QUIC host's lobby code (players join with `terraform-tactics --join CODE`).
    pub code: String,
    /// The QUIC host's address.
    pub addr: std::net::SocketAddr,
    quic: Option<QuicEndpoint>,
    /// The match, once started.
    pub feed: Option<Arc<MatchFeed>>,
}

impl std::fmt::Debug for Lobby {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lobby")
            .field("id", &self.id)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Lobby {
    /// Open a lobby with its QUIC host bound to `bind` (`IP:0` for any port).
    pub fn open(
        id: String,
        config: LobbyConfig,
        bind: std::net::SocketAddr,
    ) -> Result<Lobby, String> {
        let quic = QuicEndpoint::host_from(bind, 2).map_err(|e| e.to_string())?;
        let code = quic.lobby_code().map(|c| c.to_string()).unwrap_or_default();
        let addr = quic.local_addr();
        Ok(Lobby {
            id,
            config,
            players: Vec::new(),
            code,
            addr,
            quic: Some(quic),
            feed: None,
        })
    }

    /// Humans connected so far.
    pub fn connected(&self) -> usize {
        self.quic.as_ref().map_or(0, |q| q.peers().len())
    }

    /// Whether it has started.
    pub fn started(&self) -> bool {
        self.feed.is_some()
    }

    /// Start the match on its own thread. Needs every human slot's player connected.
    /// `on_live(true/false)` is told when content must stay frozen (§13.3).
    pub fn start(
        &mut self,
        base: Arc<Content>,
        on_live: impl Fn(bool) + Send + 'static,
    ) -> Result<Arc<MatchFeed>, String> {
        if self.started() {
            return Err("already started".into());
        }
        self.config.check(&base)?;
        let humans = self.config.humans();
        let connected = self.connected();
        if connected < humans {
            return Err(format!(
                "{connected} of {humans} human players have connected"
            ));
        }
        let quic = self.quic.take().ok_or("no QUIC host")?;
        let feed = MatchFeed::new();
        let (cfg, f) = (self.config.clone(), feed.clone());
        std::thread::Builder::new()
            .name(format!("tt-match-{}", self.id))
            .spawn(move || {
                on_live(true);
                if let Err(e) = run(&cfg, &base, quic, &f) {
                    f.set(|s| {
                        s.state = "failed".into();
                        s.error = Some(e);
                    });
                }
                on_live(false);
            })
            .map_err(|e| e.to_string())?;
        self.feed = Some(feed.clone());
        Ok(feed)
    }
}

fn status_of(world: &World, state: &str) -> MatchStatus {
    let teams = (0..world.teams.len() as u8)
        .map(|t| {
            let (mut health, mut alive) = (0i64, 0u32);
            for (_, w) in world
                .worms
                .iter()
                .filter(|(_, w)| w.team == TeamId(t) && w.is_alive())
            {
                health += w.health.round_int();
                alive += 1;
            }
            TeamStatus {
                team: t,
                health,
                alive,
            }
        })
        .collect();
    let winner = match world.turn.phase {
        TurnPhase::MatchOver { winner } => winner.map(|t| t.0),
        _ => None,
    };
    MatchStatus {
        state: state.into(),
        tick: world.tick,
        turn: world.turn.turn_number,
        active_team: world.turn.team.map(|t| t.0),
        teams,
        winner,
        error: None,
    }
}

fn run(
    cfg: &LobbyConfig,
    base: &Content,
    quic: QuicEndpoint,
    feed: &MatchFeed,
) -> Result<(), String> {
    let content = base.for_preset(&cfg.scheme).map_err(|e| e.to_string())?;
    let size = match cfg.size.as_str() {
        "medium" => MapSize::Medium,
        "large" => MapSize::Large,
        "huge" => MapSize::Huge,
        _ => MapSize::Small,
    };
    let players = cfg.slots.len();
    let mut header = ReplayHeader::new(
        &content,
        cfg.seed,
        (0..players)
            .map(|t| PlayerInfo {
                name: match cfg.slots[t] {
                    Slot::Human => format!("Player {}", t + 1),
                    Slot::Ai { level } => format!("AI {} (tier {level})", t + 1),
                },
                team: TeamId(t as u8),
            })
            .collect(),
    );
    header.map_params = Some(content.resolve_map(MapParams {
        map_type: MapTypeId(cfg.map_type.clone()),
        theme: ThemeId(cfg.theme.clone()),
        size,
        seed: cfg.seed,
        water_level: tt_proto::Fx::from_ratio(1, 10),
        cavern: false,
        object_density: tt_proto::Fx::ZERO,
        bridges: 0,
        custom: Default::default(),
    }));
    // Humans in connection order to the human slots; the house client plays the rest.
    let mut remote = quic.peers();
    remote.sort();
    let mut remote = remote.into_iter();
    let mut peers: BTreeMap<PeerId, Vec<PlayerId>> = BTreeMap::new();
    peers.insert(PeerId(1), Vec::new());
    for (i, s) in cfg.slots.iter().enumerate() {
        let p = PlayerId(i as u8);
        match s {
            Slot::Human => {
                let peer = remote.next().ok_or("a human slot has no player")?;
                peers.entry(peer).or_default().push(p);
            }
            Slot::Ai { .. } => peers.entry(PeerId(1)).or_default().push(p),
        }
    }
    let mut eps = tt_net::memory_network(2).into_iter();
    let (Some(host_mem), Some(house_ep)) = (eps.next(), eps.next()) else {
        return Err("in-memory transport".into());
    };
    let manifest = Manifest::of(base);
    let mut session = Session::new(
        Mux {
            a: host_mem,
            b: quic,
        },
        SessionConfig {
            authority: AuthorityConfig::new(players, peers),
            manifest: manifest.clone(),
            setup: encode_setup(&header),
            checksum_interval: tt_sim::CHECKSUM_INTERVAL,
            expected_checksum: None,
            countdown_ms: if cfg.humans() > 0 { 3000 } else { 0 },
        },
    );
    let mut joining = Some(SessionClient::new(
        house_ep,
        PeerId(0),
        String::from("house"),
        manifest,
    ));
    let t0 = Instant::now();
    let ms = || t0.elapsed().as_millis() as u64;
    feed.set(|s| s.state = "starting".into());
    // The handshake (§12.5).
    let mut world: Option<World> = None;
    let (mut client, mut world) = loop {
        if feed.stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        if ms() > 120_000 {
            return Err(format!("the match didn't start ({:?})", session.phase()));
        }
        session.poll(ms());
        let c = joining.as_mut().ok_or("handshake")?;
        let mut started = false;
        while let Some(e) = c.poll().map_err(|e| format!("{e:?}"))? {
            match e {
                SessionEvent::Setup(a) => {
                    let h: ReplayHeader = decode_setup(&a.setup).map_err(|e| format!("{e:?}"))?;
                    let mc = tt_replay::match_content(&h, base).map_err(|e| e.to_string())?;
                    let w = tt_replay::try_initial_world(&h, &mc).map_err(|e| e.to_string())?;
                    c.map_ready(w.checksum()).map_err(|e| format!("{e:?}"))?;
                    world = Some(w);
                }
                SessionEvent::Start => {
                    started = true;
                    break;
                }
                SessionEvent::Countdown { .. } => {}
                SessionEvent::Rejected(r) => return Err(format!("rejected: {r:?}")),
            }
        }
        if started {
            let c = joining.take().ok_or("handshake")?;
            let client = c.into_lockstep(|_| {}).map_err(|_| "lockstep".to_owned())?;
            break (client, world.take().ok_or("no world")?);
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    // Real-time matches are watched (#343); fast ones aren't.
    let pacing = if cfg.fast {
        tt_ai::Pacing::FAST
    } else {
        tt_ai::Pacing::WATCHABLE
    };
    let mut ai: Vec<(PlayerId, tt_ai::AiPlayer)> = client
        .slots()
        .iter()
        .map(|&p| {
            let level = match cfg.slots.get(p.0 as usize) {
                Some(Slot::Ai { level }) => *level,
                _ => 3,
            };
            (
                p,
                tt_ai::AiPlayer::new(
                    tt_ai::Profile::for_difficulty(level),
                    cfg.seed ^ (0xA1 + p.0 as u64),
                )
                .with_pacing(pacing),
            )
        })
        .collect();
    // The match content (scheme applied), once.
    let mc = tt_replay::match_content(&header, base).map_err(|e| e.to_string())?;
    feed.set(|s| *s = status_of(&world, "playing"));
    let started = Instant::now();
    let mut reported = false;
    loop {
        if feed.stop.load(Ordering::SeqCst) {
            break;
        }
        let now = ms();
        session.poll(now);
        client.poll(now).map_err(|e| format!("{e:?}"))?;
        // Chat: the server's lines out; everyone's lines into the event stream (§11.2).
        let out: Vec<String> = feed
            .outbox
            .lock()
            .map(|mut o| std::mem::take(&mut *o))
            .unwrap_or_default();
        for line in out {
            client
                .send_chat(&format!("[server] {line}"))
                .map_err(|e| format!("{e:?}"))?;
        }
        for (from, players, text) in client.take_chat() {
            let j = serde_json::json!({
                "tick": world.tick,
                "chat": { "from": from.0, "players": players.iter().map(|p| p.0).collect::<Vec<_>>(), "text": text },
            });
            let _ = feed.events.send(j.to_string());
        }
        for slot in client.take_adopted() {
            ai.push((
                slot,
                tt_ai::AiPlayer::new(
                    tt_ai::Profile::for_difficulty(3),
                    cfg.seed ^ (0xA1 + slot.0 as u64),
                )
                .with_pacing(pacing),
            ));
        }
        // Real time unless fast: no further ahead than the wall clock allows.
        let budget = if cfg.fast || cfg.humans() > 0 {
            64
        } else {
            (started.elapsed().as_millis() as u64 * 60 / 1000)
                .saturating_sub(world.tick)
                .min(8)
        };
        let mut stepped = false;
        for _ in 0..budget {
            if !client.ready()
                || client.desync().is_some()
                || matches!(world.turn.phase, TurnPhase::MatchOver { .. })
            {
                break;
            }
            for (slot, a) in &mut ai {
                let input = a.input(&world, &mc, *slot, players);
                client.set_held(*slot, input.buttons);
                if let Some(c) = input.command {
                    client.queue_command(*slot, c);
                }
            }
            let mut sim = WorldSim {
                world: &mut world,
                content: &mc,
            };
            client.step(&mut sim).map_err(|e| format!("{e:?}"))?;
            for e in world.events.drain() {
                if let Ok(j) =
                    serde_json::to_string(&serde_json::json!({ "tick": world.tick, "event": e }))
                {
                    let _ = feed.events.send(j);
                }
            }
            stepped = true;
        }
        if stepped {
            feed.set(|s| *s = status_of(&world, "playing"));
        }
        if let Some(d) = client.desync() {
            return Err(format!("desync at tick {}", d.tick));
        }
        if matches!(world.turn.phase, TurnPhase::MatchOver { .. }) && !reported {
            client
                .report_over(world.tick, world.checksum())
                .map_err(|e| format!("{e:?}"))?;
            reported = true;
            feed.set(|s| *s = status_of(&world, "over"));
        }
        if session.phase() == Phase::PostMatch || (reported && cfg.humans() == 0) {
            break;
        }
        if !stepped {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    feed.set(|s| {
        if s.state != "over" {
            s.state = "over".into();
        }
    });
    Ok(())
}
