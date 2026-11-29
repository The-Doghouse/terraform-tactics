//! All-AI matches through the full netcode stack, as fast as the sim runs (§17 soak tests,
//! `tt-server --headless`).
//!
//! An [`Authority`] and one or more [`LockstepClient`]s talk over the in-memory transport
//! (optionally lossy). Every client simulates its own `World` and drives its slots with
//! `tt_ai::AiPlayer`s, exactly as host-and-play does. The loop pumps everything with a
//! virtual 16 ms clock instead of sleeping. The report says whether every client agreed on
//! every checksum, and carries the authority's input log and client 0's checksums, so the
//! run can be saved as a replay and re-verified.

use crate::authority::{Authority, AuthorityConfig, AuthorityStats};
use std::collections::BTreeMap;
use tt_net::{
    memory_network, ClientConfig, LockstepClient, Lossy, MemoryEndpoint, NetError, PeerId, WorldSim,
};
use tt_proto::{PlayerId, TickInput};
use tt_replay::ReplayHeader;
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
    /// Report a checksum every this many ticks (`tt_sim::CHECKSUM_INTERVAL` by default).
    pub checksum_interval: u64,
}

/// What happened.
#[derive(Clone, Debug)]
pub struct SoakReport {
    /// Ticks client 0 simulated.
    pub ticks: u64,
    /// Turns started.
    pub turns: u32,
    /// The match ended (rather than hitting `max_ticks`).
    pub over: bool,
    /// Client 0's final checksum.
    pub checksum: u128,
    /// Every client agreed on every checksum both had, and the host saw no desync.
    pub agree: bool,
    /// Authority counters.
    pub stats: AuthorityStats,
    /// The authority's input log, ticks `0..ticks`.
    pub log: Vec<TickInput>,
    /// Client 0's `(tick, checksum)` at every checksum interval, from tick 0.
    pub checksums: Vec<(u64, u128)>,
}

struct Peer {
    client: LockstepClient<Lossy<MemoryEndpoint>>,
    world: World,
    ai: Vec<(PlayerId, tt_ai::AiPlayer)>,
    checksums: BTreeMap<u64, u128>,
}

/// Iterations without any client stepping before the run is declared hung.
const HANG_ITERATIONS: u32 = 10_000;

/// Run a soak match.
pub fn run(cfg: &SoakConfig, content: &Content) -> Result<SoakReport, NetError> {
    let players = cfg.header.players.len();
    let groups: Vec<Vec<PlayerId>> = match cfg.clients {
        Clients::One => vec![(0..players).map(|p| PlayerId(p as u8)).collect()],
        Clients::PerPlayer => (0..players).map(|p| vec![PlayerId(p as u8)]).collect(),
    };
    let mut eps = memory_network(groups.len() as u16 + 1).into_iter();
    let host_ep = eps
        .next()
        .ok_or(NetError::Transport(tt_net::TransportError::UnknownPeer(
            PeerId(0),
        )))?;
    let peers_map: BTreeMap<PeerId, Vec<PlayerId>> = groups
        .iter()
        .enumerate()
        .map(|(i, g)| (PeerId(i as u16 + 1), g.clone()))
        .collect();
    let mut authority = Authority::new(
        Lossy::new(host_ep, cfg.loss_per_mille, cfg.header.seed),
        AuthorityConfig::new(players, peers_map),
    );
    let mut peers: Vec<Peer> = groups
        .iter()
        .zip(eps)
        .enumerate()
        .map(|(i, (slots, ep))| {
            let mut ccfg = ClientConfig::for_slots(slots.clone(), players);
            ccfg.checksum_interval = cfg.checksum_interval;
            let world = tt_replay::initial_world(&cfg.header, content);
            let mut checksums = BTreeMap::new();
            checksums.insert(0, world.checksum());
            Peer {
                client: LockstepClient::new(
                    Lossy::new(ep, cfg.loss_per_mille, cfg.header.seed ^ (i as u64 + 1)),
                    ccfg,
                ),
                world,
                ai: slots
                    .iter()
                    .map(|&p| {
                        let profile = tt_ai::Profile::for_difficulty(cfg.ai_level);
                        (
                            p,
                            tt_ai::AiPlayer::new(profile, cfg.header.seed ^ (0xA1 + p.0 as u64)),
                        )
                    })
                    .collect(),
                checksums,
            }
        })
        .collect();

    let done = |p: &Peer| {
        p.world.tick >= cfg.max_ticks || matches!(p.world.turn.phase, TurnPhase::MatchOver { .. })
    };
    let (mut now, mut idle) = (0u64, 0u32);
    while !peers.iter().all(done) && idle < HANG_ITERATIONS {
        now += 16;
        authority.poll(now);
        let mut stepped = false;
        for p in &mut peers {
            p.client.poll(now)?;
            for _ in 0..8 {
                if done(p) || !p.client.ready() {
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
                if cfg.checksum_interval > 0 && p.world.tick.is_multiple_of(cfg.checksum_interval) {
                    p.checksums.insert(p.world.tick, p.world.checksum());
                }
                stepped = true;
            }
        }
        idle = if stepped { 0 } else { idle + 1 };
    }

    let first = &peers[0];
    let agree = authority.halted_at().is_none()
        && peers.iter().all(|p| p.client.desync().is_none())
        && peers.iter().skip(1).all(|p| {
            p.checksums
                .iter()
                .all(|(t, v)| first.checksums.get(t).is_none_or(|w| w == v))
        });
    let ticks = first.world.tick;
    Ok(SoakReport {
        ticks,
        turns: first.world.turn.turn_number,
        over: matches!(first.world.turn.phase, TurnPhase::MatchOver { .. }),
        checksum: first.world.checksum(),
        agree,
        stats: authority.stats(),
        log: authority.host().log()[..(ticks as usize).min(authority.host().log().len())].to_vec(),
        checksums: first.checksums.iter().map(|(&t, &v)| (t, v)).collect(),
    })
}
