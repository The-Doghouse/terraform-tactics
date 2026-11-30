//! All-AI matches through the full netcode stack, as fast as the sim runs (§17 soak tests,
//! `tt-server --headless`).
//!
//! An [`Authority`] and one or more [`LockstepClient`]s talk over the in-memory transport
//! (optionally lossy). Every client simulates its own `World` and drives its slots with
//! `tt_ai::AiPlayer`s, exactly as host-and-play does. The loop pumps everything with a
//! virtual 16 ms clock instead of sleeping. The report says whether every client agreed on
//! every checksum, and carries the authority's input log and client 0's checksums, so the
//! run can be saved as a replay and re-verified.

use crate::authority::{AuthorityConfig, AuthorityStats};
use crate::session::{Session, SessionConfig};
use std::collections::BTreeMap;
use std::path::PathBuf;
use tt_net::session::{decode_setup, encode_setup};
use tt_net::{
    memory_network, Delayed, Desync, LockstepClient, Lossy, Manifest, MemoryEndpoint, NetError,
    PeerId, Phase, SessionClient, SessionEvent, VirtualClock, WorldSim,
};
use tt_proto::{PlayerId, TickInput};
use tt_replay::{ReplayError, ReplayHeader, ReplayWriter};
use tt_sim::turn::TurnPhase;
use tt_sim::{Content, World};

/// How player slots are split over clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clients {
    /// One client owns every slot (like host-and-play hot-seat).
    One,
    /// One client per player, each with its own world (like an online match).
    PerPlayer,
}

/// A soak run.
#[derive(Clone, Debug)]
pub struct SoakConfig {
    /// The match (also the replay header).
    pub header: ReplayHeader,
    /// AI difficulty for every player, 1–5.
    pub ai_level: u8,
    /// Client layout.
    pub clients: Clients,
    /// Stop after this many ticks if the match hasn't ended.
    pub max_ticks: u64,
    /// Drop this share (per mille) of every unreliable datagram, both ways.
    pub loss_per_mille: u32,
    /// One-way latency on every link, ms (RTT is twice this). When non-zero, clients step
    /// at most one tick per 16 ms, real-time pace, so the delay is felt in ticks (#52).
    pub latency_ms: u64,
    /// Extra random delay on unreliable datagrams, up to this many ms (reorders them).
    pub jitter_ms: u64,
    /// Test a drop (§12.5): client `.0` goes silent once it reaches tick `.1`.
    pub drop_client: Option<(usize, u64)>,
    /// Test late join (§12.5): a spectator connects once client 0 reaches this tick, and
    /// fast-forwards from tick 0. It is the last entry of the report's peers.
    pub spectate_at: Option<u64>,
    /// A silent peer pauses the match after this long, ms.
    pub peer_timeout_ms: u64,
    /// A paused match drops the silent peer after this long, ms.
    pub pause_grace_ms: u64,
    /// Report a checksum every this many ticks (`tt_sim::CHECKSUM_INTERVAL` by default).
    pub checksum_interval: u64,
    /// Test the desync path: after client `.0` steps to tick `.1`, nudge its RNG.
    pub inject_desync: Option<(usize, u64)>,
    /// Write a desync dump (every client's state) under this directory (§3.4).
    pub desync_dir: Option<PathBuf>,
}

impl SoakConfig {
    /// A run of `header` with defaults: AI tier 3, one client per player, 10 minutes, no
    /// loss, the build's checksum interval.
    pub fn new(header: ReplayHeader) -> Self {
        SoakConfig {
            header,
            ai_level: 3,
            clients: Clients::PerPlayer,
            max_ticks: 60 * 60 * 10,
            loss_per_mille: 0,
            latency_ms: 0,
            jitter_ms: 0,
            drop_client: None,
            spectate_at: None,
            peer_timeout_ms: 3_000,
            pause_grace_ms: 30_000,
            checksum_interval: tt_sim::CHECKSUM_INTERVAL,
            inject_desync: None,
            desync_dir: None,
        }
    }
}

/// What happened.
#[derive(Clone, Debug)]
pub struct SoakReport {
    /// Ticks client 0 simulated.
    pub ticks: u64,
    /// Clients at the end, a late spectator included.
    pub peers: usize,
    /// Ticks the late spectator simulated (0 without one).
    pub spectator_ticks: u64,
    /// Turns started.
    pub turns: u32,
    /// The match ended (rather than hitting `max_ticks`).
    pub over: bool,
    /// Nothing stepped for a long while before the end or `max_ticks`: the run hung (a
    /// lockstep stall, e.g. every frame lost). A failure (#190).
    pub hung: bool,
    /// The host's session phase at the end (`PostMatch` once every client reported the end).
    pub phase: Phase,
    /// Client 0's final checksum.
    pub checksum: u128,
    /// Every client agreed on every checksum both had, and the host saw no desync.
    pub agree: bool,
    /// The most `Fx` saturations any player client's world counted (§3.1: must be 0).
    pub saturations: u64,
    /// The desync the host reported, if any.
    pub desync: Option<Desync>,
    /// Where the desync dump went.
    pub dump: Option<PathBuf>,
    /// Authority counters.
    pub stats: AuthorityStats,
    /// The authority's input log, ticks `0..ticks`.
    pub log: Vec<TickInput>,
    /// Client 0's `(tick, checksum)` at every checksum interval, from tick 0.
    pub checksums: Vec<(u64, u128)>,
}

impl SoakReport {
    /// The run as a replay of `header` (client 0's view): `cargo xtask verify-replay` re-checks
    /// it.
    pub fn replay(&self, header: &ReplayHeader) -> Result<Vec<u8>, ReplayError> {
        let mut w = ReplayWriter::new(Vec::new(), header)?;
        let mut sums = self.checksums.iter().peekable();
        if let Some(&&(0, v)) = sums.peek() {
            w.checksum(0, v)?;
            sums.next();
        }
        for f in &self.log {
            w.input(f)?;
            while let Some(&&(t, v)) = sums.peek() {
                if t > f.tick + 1 {
                    break;
                }
                w.checksum(t, v)?;
                sums.next();
            }
        }
        w.finish(self.ticks, self.checksum)
    }
}

struct Peer {
    client: LockstepClient<Lossy<Delayed<MemoryEndpoint>>>,
    world: World,
    ai: Vec<(PlayerId, tt_ai::AiPlayer)>,
    checksums: BTreeMap<u64, u128>,
    /// Went silent (a dropped client): no longer polled or stepped.
    gone: bool,
    /// Watching only: steps much faster, to catch up from tick 0.
    spectator: bool,
}

/// Iterations without any client stepping before the run is declared hung.
const HANG_ITERATIONS: u32 = 10_000;

/// Why a soak run couldn't run (a desync is a result, not an error: see
/// [`SoakReport::agree`]).
#[derive(Debug)]
pub enum SoakError {
    /// The netcode failed.
    Net(NetError),
    /// The host turned a client away.
    Rejected(tt_net::Reject),
    /// The handshake didn't finish.
    Stalled(Phase),
    /// Writing the replay or the dump failed.
    Output(String),
    /// The match in the setup couldn't be built (bad map type, too few spawns, …).
    Setup(String),
}

impl core::fmt::Display for SoakError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            SoakError::Net(e) => write!(f, "net: {e}"),
            SoakError::Rejected(r) => write!(f, "rejected: {r}"),
            SoakError::Stalled(p) => write!(f, "session handshake stalled in {p:?}"),
            SoakError::Output(e) => write!(f, "output: {e}"),
            SoakError::Setup(e) => write!(f, "match setup: {e}"),
        }
    }
}

impl std::error::Error for SoakError {}

impl From<NetError> for SoakError {
    fn from(e: NetError) -> Self {
        SoakError::Net(e)
    }
}

/// Run a soak match: the session handshake, then lockstep until the match ends.
pub fn run(cfg: &SoakConfig, content: &Content) -> Result<SoakReport, SoakError> {
    let players = cfg.header.players.len();
    let groups: Vec<Vec<PlayerId>> = match cfg.clients {
        Clients::One => vec![(0..players).map(|p| PlayerId(p as u8)).collect()],
        Clients::PerPlayer => (0..players).map(|p| vec![PlayerId(p as u8)]).collect(),
    };
    // One endpoint per client, plus one for a late spectator (unused unless asked for).
    let mut eps = memory_network(groups.len() as u16 + 2).into_iter();
    let host_ep = eps.next().ok_or(SoakError::Stalled(Phase::Lobby))?;
    let spectator_ep = eps.next_back();
    let peers_map: BTreeMap<PeerId, Vec<PlayerId>> = groups
        .iter()
        .enumerate()
        .map(|(i, g)| (PeerId(i as u16 + 1), g.clone()))
        .collect();
    let manifest = Manifest::of(content);
    let clock = VirtualClock::default();
    let link = |ep: MemoryEndpoint, k: u64| {
        let ep = Delayed::new(
            ep,
            clock.clone(),
            cfg.latency_ms,
            cfg.jitter_ms,
            cfg.header.seed ^ k,
        );
        Lossy::new(ep, cfg.loss_per_mille, cfg.header.seed ^ k)
    };
    let mut session = Session::new(
        link(host_ep, 0),
        SessionConfig {
            authority: AuthorityConfig {
                peer_timeout_ms: cfg.peer_timeout_ms,
                pause_grace_ms: cfg.pause_grace_ms,
                ..AuthorityConfig::new(players, peers_map)
            },
            manifest: manifest.clone(),
            setup: encode_setup(&cfg.header),
            checksum_interval: cfg.checksum_interval,
            expected_checksum: None,
            countdown_ms: 0,
        },
    );
    let mut joining: Vec<Option<SessionClient<_>>> = eps
        .enumerate()
        .map(|(i, ep)| {
            let ep = link(ep, i as u64 + 1);
            Some(SessionClient::new(
                ep,
                PeerId(0),
                format!("soak {i}"),
                manifest.clone(),
            ))
        })
        .collect();

    // The session handshake (§12.5): every client builds its world from the host's setup.
    let mut worlds: Vec<Option<World>> = vec![None; joining.len()];
    let mut peers: Vec<Option<Peer>> = (0..joining.len()).map(|_| None).collect();
    let mut now = 0u64;
    let handshake_ms = 16 * 64 + 40 * cfg.latency_ms.max(cfg.jitter_ms);
    while peers.iter().any(Option::is_none) {
        now += 16;
        clock.set(now);
        if now > handshake_ms {
            return Err(SoakError::Stalled(session.phase()));
        }
        session.poll(now);
        for i in 0..joining.len() {
            let Some(c) = joining[i].as_mut() else {
                continue; // started
            };
            while let Some(e) = c.poll()? {
                match e {
                    SessionEvent::Setup(a) => {
                        let header: ReplayHeader =
                            decode_setup(&a.setup).map_err(NetError::Decode)?;
                        let w = tt_replay::try_initial_world(&header, content)
                            .map_err(|e| SoakError::Setup(e.to_string()))?;
                        c.map_ready(w.checksum())?;
                        worlds[i] = Some(w);
                    }
                    SessionEvent::Countdown { .. } => {}
                    SessionEvent::Start => {
                        let stalled = SoakError::Stalled(Phase::MapGenSync);
                        let (Some(c), Some(world)) = (joining[i].take(), worlds[i].take()) else {
                            return Err(stalled);
                        };
                        let Ok(client) = c.into_lockstep(|_| {}) else {
                            return Err(stalled);
                        };
                        let mut checksums = BTreeMap::new();
                        checksums.insert(0, world.checksum());
                        let ai = client
                            .slots()
                            .iter()
                            .map(|&p| {
                                let profile = tt_ai::Profile::for_difficulty(cfg.ai_level);
                                let seed = cfg.header.seed ^ (0xA1 + p.0 as u64);
                                (p, tt_ai::AiPlayer::new(profile, seed))
                            })
                            .collect();
                        peers[i] = Some(Peer {
                            client,
                            world,
                            ai,
                            checksums,
                            gone: false,
                            spectator: false,
                        });
                        break;
                    }
                    SessionEvent::Rejected(r) => return Err(SoakError::Rejected(r)),
                }
            }
        }
    }
    let mut peers: Vec<Peer> = peers.into_iter().flatten().collect();
    let mut spectator = spectator_ep.map(|ep| (link(ep, 0x5bec), None::<World>));
    let mut watching: Option<SessionClient<_>> = None;
    let mut watch_world: Option<World> = None;
    let mut watch_started = false;

    let done = |p: &Peer| {
        p.gone
            || p.world.tick >= cfg.max_ticks
            || matches!(p.world.turn.phase, TurnPhase::MatchOver { .. })
    };
    let mut idle = 0u32;
    // Fast-forward (8 ticks per 16 ms) unless latency is simulated: then real-time pace.
    let steps_per_poll = if cfg.latency_ms > 0 { 1 } else { 8 };
    while !peers.iter().all(done) && idle < HANG_ITERATIONS {
        now += 16;
        clock.set(now);
        session.poll(now);
        let mut stepped = false;
        // A late spectator: say hello once client 0 is far enough in, then join the peers.
        if cfg.spectate_at.is_some_and(|t| peers[0].world.tick >= t) {
            if let Some((ep, _)) = spectator.take() {
                watching = Some(SessionClient::new(
                    ep,
                    PeerId(0),
                    "spectator".to_string(),
                    manifest.clone(),
                ));
                spectator = None;
            }
        }
        if let Some(c) = watching.as_mut() {
            while let Some(e) = c.poll()? {
                match e {
                    SessionEvent::Setup(a) => {
                        let header: ReplayHeader =
                            decode_setup(&a.setup).map_err(NetError::Decode)?;
                        let w = tt_replay::try_initial_world(&header, content)
                            .map_err(|e| SoakError::Setup(e.to_string()))?;
                        c.map_ready(w.checksum())?;
                        watch_world = Some(w);
                    }
                    SessionEvent::Start => {
                        watch_started = true;
                        break;
                    }
                    SessionEvent::Countdown { .. } => {}
                    SessionEvent::Rejected(r) => return Err(SoakError::Rejected(r)),
                }
            }
        }
        if watch_started && watch_world.is_some() {
            if let (Some(c), Some(world)) = (watching.take(), watch_world.take()) {
                let client = c
                    .into_lockstep(|_| {})
                    .map_err(|_| SoakError::Stalled(Phase::InMatch))?;
                let mut checksums = BTreeMap::new();
                checksums.insert(0, world.checksum());
                peers.push(Peer {
                    client,
                    world,
                    ai: Vec::new(),
                    checksums,
                    gone: false,
                    spectator: true,
                });
            }
        }
        for (i, p) in peers.iter_mut().enumerate() {
            if cfg
                .drop_client
                .is_some_and(|(d, t)| d == i && p.world.tick >= t)
            {
                p.gone = true;
            }
            if p.gone {
                continue;
            }
            p.client.poll(now)?;
            // Players taken over from a dropped peer: this client's AI plays them.
            for slot in p.client.take_adopted() {
                let profile = tt_ai::Profile::for_difficulty(cfg.ai_level);
                let seed = cfg.header.seed ^ (0xA1 + slot.0 as u64);
                p.ai.push((slot, tt_ai::AiPlayer::new(profile, seed)));
            }
            let steps = if p.spectator { 64 } else { steps_per_poll };
            for _ in 0..steps {
                if done(p) || !p.client.ready() || p.client.desync().is_some() {
                    break;
                }
                for (slot, ai) in &mut p.ai {
                    let input = ai.input(&p.world, content, *slot, players);
                    p.client.set_held(*slot, input.buttons);
                    if let Some(c) = input.command {
                        p.client.queue_command(*slot, c);
                    }
                }
                let mut sim = WorldSim {
                    world: &mut p.world,
                    content,
                };
                p.client.step(&mut sim)?;
                if cfg.inject_desync == Some((i, p.world.tick)) {
                    p.world.rng.next_u64();
                }
                if cfg.checksum_interval > 0 && p.world.tick.is_multiple_of(cfg.checksum_interval) {
                    p.checksums.insert(p.world.tick, p.world.checksum());
                }
                stepped = true;
            }
            if matches!(p.world.turn.phase, TurnPhase::MatchOver { .. }) {
                p.client.report_over(p.world.tick, p.world.checksum())?;
            }
        }
        if peers.iter().all(|p| p.client.desync().is_some()) {
            break; // halted, and everyone knows
        }
        idle = if stepped { 0 } else { idle + 1 };
    }
    // Let the host see the last reports (they take the link latency to arrive).
    let drain = 4 + 4 * (cfg.latency_ms + cfg.jitter_ms).div_ceil(16);
    for _ in 0..drain {
        now += 16;
        clock.set(now);
        session.poll(now);
        for p in peers.iter_mut().filter(|p| !p.gone) {
            p.client.poll(now)?;
        }
    }

    let first = &peers[0];
    let authority = session
        .authority()
        .ok_or(SoakError::Stalled(session.phase()))?;
    let desync = peers.iter().find_map(|p| p.client.desync().cloned());
    let agree = authority.halted_at().is_none()
        && desync.is_none()
        && peers.iter().skip(1).all(|p| {
            p.checksums
                .iter()
                .all(|(t, v)| first.checksums.get(t).is_none_or(|w| w == v))
        });
    let ticks = first.world.tick;
    let log = authority.host().log();
    let hung = idle >= HANG_ITERATIONS;
    let mut report = SoakReport {
        ticks,
        hung,
        peers: peers.len(),
        spectator_ticks: peers
            .iter()
            .filter(|p| p.spectator)
            .map(|p| p.world.tick)
            .max()
            .unwrap_or(0),
        turns: first.world.turn.turn_number,
        over: matches!(first.world.turn.phase, TurnPhase::MatchOver { .. }),
        phase: session.phase(),
        checksum: first.world.checksum(),
        agree,
        saturations: peers
            .iter()
            .filter(|p| !p.spectator)
            .map(|p| p.world.diagnostics.saturations)
            .max()
            .unwrap_or(0),
        desync,
        dump: None,
        stats: authority.stats(),
        log: log[..(ticks as usize).min(log.len())].to_vec(),
        checksums: first.checksums.iter().map(|(&t, &v)| (t, v)).collect(),
    };
    if let (Some(d), Some(root)) = (&report.desync, &cfg.desync_dir) {
        use tt_replay::desync::{dump_name, write_dump, DesyncInfo};
        let info = DesyncInfo {
            tick: d.tick,
            values: d.values.clone(),
        };
        let labels: Vec<String> = (0..peers.len()).map(|i| format!("peer{i}")).collect();
        let states: Vec<(&str, &World)> = labels
            .iter()
            .map(String::as_str)
            .zip(peers.iter().map(|p| &p.world))
            .collect();
        let replay = report
            .replay(&cfg.header)
            .map_err(|e| SoakError::Output(e.to_string()))?;
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_secs());
        let dir = write_dump(
            root,
            &dump_name(&info, secs),
            &cfg.header,
            &info,
            &replay,
            &states,
        )
        .map_err(|e| SoakError::Output(e.to_string()))?;
        report.dump = Some(dir);
    }
    Ok(report)
}
