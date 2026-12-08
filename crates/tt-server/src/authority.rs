//! The lockstep authority (§12.2): owns the host's transport and a [`LockstepHost`], and
//! decides **when** ticks close.
//!
//! [`Authority::poll`] is the whole loop body, synchronous and clock-injected. [`spawn`] runs
//! it on a tokio runtime in a background thread: that is host-and-play, and (once the QUIC
//! transport lands, #48) the dedicated server. Tests and the headless soak pump `poll`
//! directly. The code path is the same either way; only the caller differs.
//!
//! # Closing ticks
//! A tick closes as soon as every player's input is in ([`LockstepHost::is_ready`]). If some
//! players are in and others aren't, the tick closes anyway `grace_ms` after the first input
//! arrived: one slow peer can't stall everyone, and its late input is merged into a later
//! tick (see `tt_net::host`). From then on that player is *late*: later ticks close as soon
//! as everyone else is in, without another grace period, until its input catches up. If nobody has sent anything (the whole match is paused, e.g. a
//! single local client whose window stopped rendering), nothing closes, so a pause never
//! turns into a burst of empty ticks.
//!
//! On a desync the authority stops closing ticks and tells every peer, with every player's
//! checksum at that tick (§3.4).
//!
//! # The end
//! Each client reports [`ClientMsg::Over`] when its match ends. The final checksum is
//! compared like any other, and once every peer has reported, [`Authority::over_at`] says so
//! (§12.5 `PostMatch`). A known peer saying hello mid-match is told [`Reject::InProgress`];
//! joining a running match is #51.

use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "net")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "net")]
use std::sync::Arc;
#[cfg(feature = "net")]
use std::thread::JoinHandle;
#[cfg(feature = "net")]
use std::time::{Duration, Instant};
use tt_net::wire::{decode, encode, ClientMsg, HostMsg};
use tt_net::{Channel, LockstepHost, PeerId, Reject, Transport};
use tt_proto::PlayerId;

/// Authority settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorityConfig {
    /// Players in the match.
    pub players: usize,
    /// Which player slots each peer sends input for (each player belongs to one peer).
    pub peers: BTreeMap<PeerId, Vec<PlayerId>>,
    /// Close a tick this long after the first player's input for it arrived, even if
    /// others are missing, ms.
    pub grace_ms: u64,
    /// Resend frames this often when nothing new closed (loss recovery), ms.
    pub resend_ms: u64,
    /// Most ticks closed in one poll (bounds a catch-up burst).
    pub max_closes_per_poll: u32,
    /// A peer silent this long pauses the match, ms (§12.5).
    pub peer_timeout_ms: u64,
    /// How long a paused match waits for the silent peer before dropping it and handing
    /// its players to another peer's AI, ms (§12.5: 30 s).
    pub pause_grace_ms: u64,
}

impl AuthorityConfig {
    /// Defaults: 250 ms grace, 16 ms resend.
    pub fn new(players: usize, peers: BTreeMap<PeerId, Vec<PlayerId>>) -> Self {
        AuthorityConfig {
            players,
            peers,
            grace_ms: 250,
            resend_ms: 16,
            max_closes_per_poll: 16,
            peer_timeout_ms: 3_000,
            pause_grace_ms: 30_000,
        }
    }
}

/// Counters for the net status overlay and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AuthorityStats {
    /// Ticks closed.
    pub closes: u64,
    /// Ticks closed at the grace deadline with a player missing.
    pub forced_closes: u64,
    /// Messages from unknown peers or that didn't decode.
    pub bad_messages: u64,
    /// Sends the transport refused (a peer went away).
    pub send_errors: u64,
    /// Times the match paused for a silent peer.
    pub pauses: u64,
    /// Peers dropped after the pause grace (their players taken over).
    pub drops: u64,
}

/// Host-side lockstep loop. See the [module docs](self).
pub struct Authority<T> {
    transport: T,
    cfg: AuthorityConfig,
    host: LockstepHost,
    waiting_since: Option<u64>,
    /// Players a tick has already been closed without: they don't hold later ticks (each
    /// would cost another `grace_ms`) until their input catches up (#182).
    late: BTreeSet<PlayerId>,
    last_frames_ms: Option<u64>,
    halted_at: Option<u64>,
    over: BTreeMap<PeerId, u64>,
    stats: AuthorityStats,
    /// When each peer was last heard from, ms.
    heard: BTreeMap<PeerId, u64>,
    /// When each peer last chatted (rate limit).
    last_chat: BTreeMap<PeerId, u64>,
    /// The match is paused for this silent peer since this time (ms).
    paused: Option<(PeerId, u64)>,
    /// Dropped peers (their players belong to someone else now).
    dropped: BTreeSet<PeerId>,
    /// What a peer joining mid-match needs; `None` turns them away.
    late_join: Option<LateJoin>,
    /// Spectators, and the frames each has (`0..have`).
    spectators: BTreeMap<PeerId, u64>,
}

/// What the authority tells a peer that joins mid-match to watch (§12.5): the session's
/// setup, so it can build the world and fast-forward from the input log.
#[derive(Clone, Debug)]
pub struct LateJoin {
    /// The host's content: a spectator's must match.
    pub manifest: tt_net::Manifest,
    /// The match setup ([`HostMsg::Setup::setup`]).
    pub setup: Vec<u8>,
    /// Report a checksum every this many ticks.
    pub checksum_interval: u64,
}

impl<T: Transport> Authority<T> {
    /// An authority for a match starting at tick 0.
    pub fn new(transport: T, cfg: AuthorityConfig) -> Self {
        Authority {
            transport,
            host: LockstepHost::new(cfg.players),
            cfg,
            waiting_since: None,
            late: BTreeSet::new(),
            last_frames_ms: None,
            halted_at: None,
            over: BTreeMap::new(),
            stats: AuthorityStats::default(),
            heard: BTreeMap::new(),
            last_chat: BTreeMap::new(),
            paused: None,
            dropped: BTreeSet::new(),
            late_join: None,
            spectators: BTreeMap::new(),
        }
    }

    /// Let peers join mid-match as spectators: they get `late`'s setup and the whole input
    /// log, and simulate locally (§12.5).
    pub fn allow_spectators(&mut self, late: LateJoin) {
        self.late_join = Some(late);
    }

    /// Spectators watching.
    pub fn spectators(&self) -> Vec<PeerId> {
        self.spectators.keys().copied().collect()
    }

    /// A message from a peer that isn't a player: a hello becomes a spectator; a
    /// spectator's inputs say which frames it has.
    fn handle_outsider(&mut self, from: PeerId, msg: ClientMsg) -> bool {
        match msg {
            ClientMsg::Hello { manifest, .. } => {
                let Some(late) = &self.late_join else {
                    let r = encode(&HostMsg::Reject(Reject::InProgress));
                    self.send(from, Channel::Reliable, &r);
                    return true;
                };
                let diff = late.manifest.diff(&manifest);
                if !diff.is_empty() {
                    let r = encode(&HostMsg::Reject(Reject::Content(diff)));
                    self.send(from, Channel::Reliable, &r);
                    return true;
                }
                let setup = encode(&HostMsg::Setup {
                    setup: late.setup.clone(),
                    slots: Vec::new(),
                    players: self.cfg.players as u32,
                    checksum_interval: late.checksum_interval,
                });
                self.send(from, Channel::Reliable, &setup);
                self.send(from, Channel::Reliable, &encode(&HostMsg::Start));
                self.spectators.insert(from, 0);
                true
            }
            ClientMsg::Inputs { have_frames, .. } if self.spectators.contains_key(&from) => {
                let next = self.host.next_tick();
                if let Some(h) = self.spectators.get_mut(&from) {
                    *h = (*h).max(have_frames.min(next));
                }
                true
            }
            ClientMsg::Chat { text } if self.spectators.contains_key(&from) => {
                let now = self.heard.values().copied().max().unwrap_or(0);
                self.relay_chat(from, Vec::new(), &text, now);
                true
            }
            ClientMsg::Ping { nonce } if self.spectators.contains_key(&from) => {
                self.send(from, Channel::Unreliable, &encode(&HostMsg::Pong { nonce }));
                true
            }
            // A spectator's checksums and end reports don't count; MapReady is moot.
            _ => self.spectators.contains_key(&from),
        }
    }

    /// The silent peer the match is paused for, if any.
    pub fn paused_for(&self) -> Option<PeerId> {
        self.paused.map(|(p, _)| p)
    }

    /// Peer timeouts (§12.5): a silent peer pauses the match; it resumes when the peer is
    /// heard again, or after `pause_grace_ms` the peer is dropped and the lowest connected
    /// peer takes its players over (with its AI).
    fn watch_peers(&mut self, now_ms: u64) {
        let peers: Vec<PeerId> = self.cfg.peers.keys().copied().collect();
        if peers.len() < 2 {
            return; // a lone (local) peer: nobody to wait for or take over
        }
        for &p in &peers {
            self.heard.entry(p).or_insert(now_ms);
        }
        let silent = |a: &Self, p: PeerId| {
            a.heard
                .get(&p)
                .is_some_and(|&t| now_ms >= t + a.cfg.peer_timeout_ms)
        };
        match self.paused {
            Some((peer, since)) => {
                if !silent(self, peer) {
                    self.paused = None;
                    self.waiting_since = None;
                    let msg = encode(&HostMsg::Resumed);
                    self.broadcast(Channel::Reliable, |_| Some(msg.clone()));
                } else if now_ms >= since + self.cfg.pause_grace_ms {
                    self.drop_peer(peer);
                }
            }
            None => {
                let over = self.over.len() == self.cfg.peers.len();
                if let Some(&peer) = peers.iter().find(|&&p| {
                    !self.dropped.contains(&p) && !self.over.contains_key(&p) && silent(self, p)
                }) {
                    if !over {
                        self.paused = Some((peer, now_ms));
                        self.stats.pauses += 1;
                        let msg = encode(&HostMsg::Paused {
                            peer,
                            grace_ms: self.cfg.pause_grace_ms,
                        });
                        self.broadcast(Channel::Reliable, |_| Some(msg.clone()));
                    }
                }
            }
        }
    }

    /// Hand `peer`'s players to the lowest connected peer and resume.
    fn drop_peer(&mut self, peer: PeerId) {
        self.paused = None;
        self.waiting_since = None;
        self.dropped.insert(peer);
        self.stats.drops += 1;
        let players = self.cfg.peers.get(&peer).cloned().unwrap_or_default();
        let taker = self
            .cfg
            .peers
            .keys()
            .copied()
            .find(|p| !self.dropped.contains(p));
        if let (Some(to), false) = (taker, players.is_empty()) {
            if let Some(v) = self.cfg.peers.get_mut(&peer) {
                v.clear();
            }
            if let Some(v) = self.cfg.peers.get_mut(&to) {
                v.extend(players.iter().copied());
            }
            let msg = encode(&HostMsg::Takeover { players, to });
            self.broadcast(Channel::Reliable, |_| Some(msg.clone()));
        }
        // A dropped peer can't report the end; count it as done.
        self.over.insert(peer, self.host.next_tick());
        let msg = encode(&HostMsg::Resumed);
        self.broadcast(Channel::Reliable, |_| Some(msg.clone()));
    }

    /// Peers dropped after going silent (their players were taken over).
    pub fn dropped(&self) -> &BTreeSet<PeerId> {
        &self.dropped
    }

    /// The transport back, for the next match's session (a rematch, #668).
    pub fn into_transport(self) -> T {
        self.transport
    }

    /// The input assembler (its `log()` is the match's input log).
    pub fn host(&self) -> &LockstepHost {
        &self.host
    }

    /// The tick a desync was found at; no tick closes after it.
    pub fn halted_at(&self) -> Option<u64> {
        self.halted_at
    }

    /// Counters.
    pub fn stats(&self) -> AuthorityStats {
        AuthorityStats {
            // Inputs with out-of-range sequence numbers count as bad messages too (#184).
            bad_messages: self.stats.bad_messages + self.host.rejected(),
            ..self.stats
        }
    }

    /// The match is over for every peer: the last tick any of them reported (§12.5
    /// `PostMatch`).
    pub fn over_at(&self) -> Option<u64> {
        let all = self.cfg.peers.keys().all(|p| self.over.contains_key(p));
        all.then(|| self.over.values().copied().max().unwrap_or(0))
    }

    /// The settings.
    pub fn config(&self) -> &AuthorityConfig {
        &self.cfg
    }

    /// One loop iteration at wall time `now_ms`: receive, close ticks, send frames. Returns
    /// how many ticks closed.
    pub fn poll(&mut self, now_ms: u64) -> u32 {
        self.receive_at(now_ms);
        self.watch_peers(now_ms);
        let closed = if self.paused.is_some() {
            0 // waiting for the silent peer
        } else {
            self.close_ticks(now_ms)
        };
        for d in self.host.take_desyncs() {
            if self.halted_at.is_none() {
                self.halted_at = Some(d.tick);
                let msg = encode(&HostMsg::Desync {
                    tick: d.tick,
                    values: d.values,
                });
                self.broadcast(Channel::Reliable, |_| Some(msg.clone()));
            }
        }
        let resend_due = self
            .last_frames_ms
            .is_none_or(|t| now_ms >= t + self.cfg.resend_ms);
        if closed > 0 || resend_due {
            self.last_frames_ms = Some(now_ms);
            let host = &self.host;
            let frames: Vec<(PeerId, Option<Vec<u8>>)> = self
                .cfg
                .peers
                .iter()
                .map(|(&peer, owned)| (peer, host.frames_for(owned)))
                .chain(
                    self.spectators
                        .iter()
                        .map(|(&peer, &have)| (peer, Some(host.frames_since(have)))),
                )
                .collect();
            for (peer, bytes) in frames {
                if let Some(bytes) = bytes {
                    self.send(peer, Channel::Unreliable, &bytes);
                }
            }
        }
        closed
    }

    fn receive_at(&mut self, now_ms: u64) {
        while let Some(pkt) = self.transport.recv() {
            if self.cfg.peers.contains_key(&pkt.from) && !self.dropped.contains(&pkt.from) {
                self.heard.insert(pkt.from, now_ms);
            }
            let Ok(msg) = decode::<ClientMsg>(&pkt.bytes) else {
                self.stats.bad_messages += 1;
                continue;
            };
            let Some(owned) = self.cfg.peers.get(&pkt.from) else {
                if !self.handle_outsider(pkt.from, msg) {
                    self.stats.bad_messages += 1;
                }
                continue;
            };
            match msg {
                ClientMsg::Hello { .. } => {
                    let r = encode(&HostMsg::Reject(Reject::InProgress));
                    self.send(pkt.from, Channel::Reliable, &r);
                    continue;
                }
                ClientMsg::Over { tick, .. } => {
                    self.over.insert(pkt.from, tick);
                }
                ClientMsg::Chat { text } => {
                    let players = owned.clone();
                    self.relay_chat(pkt.from, players, &text, now_ms);
                    continue;
                }
                _ => {}
            }
            if let Some(reply) = self.host.handle(owned, msg) {
                self.send(pkt.from, Channel::Unreliable, &encode(&reply));
            }
        }
    }

    fn close_ticks(&mut self, now_ms: u64) -> u32 {
        if self.halted_at.is_some() {
            return 0;
        }
        let mut closed = 0;
        while closed < self.cfg.max_closes_per_poll {
            if self.host.is_ready() {
                self.host.close_tick();
                closed += 1;
                continue;
            }
            let waiting = self.host.waiting_on();
            // A late player is back once its input for the next tick is in.
            self.late.retain(|p| waiting.contains(p));
            // Only players already late are missing (and someone else is here): close at
            // the others' pace instead of waiting out another grace period.
            if waiting.len() < self.cfg.players && waiting.iter().all(|p| self.late.contains(p)) {
                self.host.close_tick();
                self.stats.forced_closes += 1;
                closed += 1;
                continue;
            }
            break;
        }
        if closed > 0 {
            self.waiting_since = None;
        } else {
            let waiting = self.host.waiting_on();
            if waiting.len() < self.cfg.players {
                // Someone is waiting on someone else.
                let since = *self.waiting_since.get_or_insert(now_ms);
                if now_ms >= since + self.cfg.grace_ms {
                    self.host.close_tick();
                    self.stats.forced_closes += 1;
                    self.waiting_since = None;
                    self.late.extend(waiting);
                    closed = 1;
                }
            } else {
                self.waiting_since = None;
            }
        }
        self.stats.closes += closed as u64;
        closed
    }

    fn send(&mut self, peer: PeerId, channel: Channel, bytes: &[u8]) {
        if self.transport.send(peer, channel, bytes).is_err() {
            self.stats.send_errors += 1;
        }
    }

    /// Relay a chat line to every peer and spectator: trimmed, without control characters,
    /// cut to `MAX_CHAT`, and at most one line per peer per 500 ms (§11.2).
    fn relay_chat(&mut self, from: PeerId, players: Vec<PlayerId>, text: &str, now_ms: u64) {
        let clean: String = text
            .chars()
            .filter(|c| !c.is_control())
            .take(tt_net::wire::MAX_CHAT)
            .collect();
        let clean = clean.trim();
        if clean.is_empty() {
            return;
        }
        if self
            .last_chat
            .get(&from)
            .is_some_and(|&t| now_ms < t + 500 && now_ms >= t)
        {
            self.stats.bad_messages += 1;
            return;
        }
        self.last_chat.insert(from, now_ms);
        let bytes = encode(&HostMsg::Chat {
            from,
            players,
            text: clean.to_owned(),
        });
        let to: Vec<PeerId> = self
            .cfg
            .peers
            .keys()
            .chain(self.spectators.keys())
            .copied()
            .collect();
        for p in to {
            self.send(p, Channel::Reliable, &bytes);
        }
    }

    fn broadcast(&mut self, channel: Channel, msg: impl Fn(PeerId) -> Option<Vec<u8>>) {
        let peers: Vec<PeerId> = self.cfg.peers.keys().copied().collect();
        for p in peers {
            if let Some(bytes) = msg(p) {
                self.send(p, channel, &bytes);
            }
        }
    }
}

/// A host loop body that [`spawn`] can run: an [`Authority`], or a
/// [`Session`](crate::session::Session) that becomes one.
pub trait HostLoop: Send + 'static {
    /// One iteration at wall time `now_ms`; returns how many ticks closed.
    fn poll(&mut self, now_ms: u64) -> u32;
}

impl<T: Transport + Send + 'static> HostLoop for Authority<T> {
    fn poll(&mut self, now_ms: u64) -> u32 {
        Authority::poll(self, now_ms)
    }
}

#[cfg(feature = "net")]
/// A host loop running on a tokio runtime in a background thread. Dropping the handle stops
/// it; [`HostHandle::stop`] also returns the loop (for the authority's input log).
pub struct HostHandle<H> {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<H>>,
}

#[cfg(feature = "net")]
/// How often the background authority polls.
pub const POLL_INTERVAL: Duration = Duration::from_millis(1);

#[cfg(feature = "net")]
/// Run `host` on a single-threaded tokio runtime in a new thread (§12.2 host-and-play). Its
/// clock is wall time since this call, plus `start_ms` (so a session pumped inline during
/// its handshake keeps a monotonic clock).
pub fn spawn<H: HostLoop>(mut host: H, start_ms: u64) -> std::io::Result<HostHandle<H>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::Builder::new()
        .name("tt-host".into())
        .spawn(move || {
            runtime.block_on(async move {
                let start = Instant::now();
                let mut tick = tokio::time::interval(POLL_INTERVAL);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                while !flag.load(Ordering::Relaxed) {
                    tick.tick().await;
                    host.poll(start_ms + start.elapsed().as_millis() as u64);
                }
                host
            })
        })?;
    Ok(HostHandle {
        stop,
        thread: Some(thread),
    })
}

#[cfg(feature = "net")]
impl<H> HostHandle<H> {
    /// Stop the loop and return it (`None` if its thread panicked).
    pub fn stop(mut self) -> Option<H> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take()?.join().ok()
    }
}

#[cfg(feature = "net")]
impl<H> Drop for HostHandle<H> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_net::{memory_network, ClientConfig, LockstepClient, LockstepSim};
    #[cfg(feature = "net")]
    use tt_proto::Buttons;
    use tt_proto::TickInput;

    /// A sim that folds inputs into a hash.
    #[derive(Default)]
    struct Fold {
        tick: u64,
        h: u128,
    }

    impl LockstepSim for Fold {
        fn tick(&self) -> u64 {
            self.tick
        }
        fn step(&mut self, input: &TickInput) {
            for p in &input.players {
                self.h = self
                    .h
                    .wrapping_mul(131)
                    .wrapping_add(p.buttons.bits() as u128 + 1);
            }
            self.tick += 1;
        }
        fn checksum(&self) -> u128 {
            self.h
        }
    }

    fn peers(map: &[(u16, &[u8])]) -> BTreeMap<PeerId, Vec<PlayerId>> {
        map.iter()
            .map(|&(p, ps)| (PeerId(p), ps.iter().map(|&x| PlayerId(x)).collect()))
            .collect()
    }

    #[test]
    fn closes_when_ready_and_forces_after_grace_but_never_when_idle() {
        let mut net = memory_network(3).into_iter();
        let host_ep = net.next().unwrap();
        let mut a_ep = net.next().unwrap();
        let mut b_ep = net.next().unwrap();
        let mut auth = Authority::new(
            host_ep,
            AuthorityConfig {
                // This test is about closing ticks, not peer timeouts (#51).
                peer_timeout_ms: u64::MAX / 4,
                ..AuthorityConfig::new(2, peers(&[(1, &[0]), (2, &[1])]))
            },
        );
        // Nobody has sent anything: no closes, however long we wait.
        for t in 0..20 {
            assert_eq!(auth.poll(t * 100), 0);
        }
        // Player 0 sends ticks 0..3; player 1 is silent.
        let msg = |slot: u8| {
            encode(&ClientMsg::Inputs {
                first: 0,
                slots: vec![PlayerId(slot)],
                inputs: vec![vec![tt_proto::PlayerInput::EMPTY]; 3],
                have_frames: 0,
            })
        };
        a_ep.send(PeerId(0), Channel::Unreliable, &msg(0)).unwrap();
        assert_eq!(auth.poll(10_000), 0, "waiting on player 1");
        assert_eq!(auth.poll(10_249), 0);
        assert_eq!(auth.poll(10_250), 1, "grace expired");
        assert_eq!(auth.stats().forced_closes, 1);
        // Player 1 catches up: ticks 1 and 2 close at once.
        b_ep.send(PeerId(0), Channel::Unreliable, &msg(1)).unwrap();
        assert_eq!(auth.poll(10_260), 2);
        assert_eq!(auth.host().next_tick(), 3);
        // Unknown peers and garbage are counted, not fatal.
        b_ep.send(PeerId(0), Channel::Reliable, b"junk").unwrap();
        auth.poll(10_270);
        assert_eq!(auth.stats().bad_messages, 1);
    }

    #[test]
    fn a_silent_peer_costs_one_grace_period_not_one_per_tick() {
        // #182: every tick used to wait a fresh `grace_ms` (250 ms), so the match crawled
        // at ~4 ticks/s.
        let mut net = memory_network(3).into_iter();
        let host_ep = net.next().unwrap();
        let mut auth = Authority::new(
            host_ep,
            AuthorityConfig::new(2, peers(&[(1, &[0]), (2, &[1])])),
        );
        let mut c = LockstepClient::new(net.next().unwrap(), ClientConfig::new(PlayerId(0), 2));
        let _silent = net.next().unwrap();
        let mut sim = Fold::default();
        let mut now = 0;
        while now < 10_000 {
            now += 1;
            auth.poll(now);
            c.poll(now).unwrap();
            while c.step(&mut sim).unwrap().is_some() {}
        }
        assert!(
            sim.tick >= 500,
            "{} ticks in 10 s with one silent peer: {:?}",
            sim.tick,
            auth.stats()
        );
    }

    #[cfg(feature = "net")]
    #[test]
    fn host_and_play_on_tokio_runs_a_hot_seat_client_in_real_time() {
        // One local client owning both slots (hot-seat), the authority on its own runtime.
        let mut net = memory_network(2).into_iter();
        let host_ep = net.next().unwrap();
        let client_ep = net.next().unwrap();
        let handle = spawn(
            Authority::new(host_ep, AuthorityConfig::new(2, peers(&[(1, &[0, 1])]))),
            0,
        )
        .unwrap();
        let mut client = LockstepClient::new(
            client_ep,
            ClientConfig::for_slots(vec![PlayerId(0), PlayerId(1)], 2),
        );
        let mut sim = Fold::default();
        let start = Instant::now();
        while sim.tick < 120 && start.elapsed() < Duration::from_secs(10) {
            let now = start.elapsed().as_millis() as u64;
            client.set_held(
                PlayerId(0),
                if sim.tick % 2 == 0 {
                    Buttons::LEFT
                } else {
                    Buttons::RIGHT
                },
            );
            client.poll(now).unwrap();
            // Frames can arrive in a burst; stop at the target instead of draining them all.
            while sim.tick < 120 && client.step(&mut sim).unwrap().is_some() {}
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(sim.tick, 120, "stepped in time");
        let auth = handle.stop().expect("authority");
        let log = &auth.host().log()[..120];
        // Replaying the authority's log reproduces the client exactly.
        let mut again = Fold::default();
        for f in log {
            again.step(f);
        }
        assert_eq!(again.checksum(), sim.checksum());
        assert!(log.iter().any(|f| f.players[0].buttons == Buttons::LEFT));
        assert_eq!(
            auth.stats().forced_closes,
            0,
            "a single local client never waits"
        );
        assert_eq!(auth.halted_at(), None);
    }

    #[test]
    fn a_desync_halts_closing_and_tells_everyone() {
        let mut net = memory_network(3).into_iter();
        let host_ep = net.next().unwrap();
        let mut a = net.next().unwrap();
        let mut b = net.next().unwrap();
        let mut auth = Authority::new(
            host_ep,
            AuthorityConfig::new(2, peers(&[(1, &[0]), (2, &[1])])),
        );
        a.send(
            PeerId(0),
            Channel::Reliable,
            &encode(&ClientMsg::Checksum { tick: 30, value: 1 }),
        )
        .unwrap();
        b.send(
            PeerId(0),
            Channel::Reliable,
            &encode(&ClientMsg::Checksum { tick: 30, value: 2 }),
        )
        .unwrap();
        auth.poll(0);
        assert_eq!(auth.halted_at(), Some(30));
        for ep in [&mut a, &mut b] {
            let got: Vec<HostMsg> = std::iter::from_fn(|| ep.recv())
                .filter_map(|p| decode(&p.bytes).ok())
                .collect();
            assert!(got.contains(&HostMsg::Desync {
                tick: 30,
                values: vec![Some(1), Some(2)],
            }));
        }
        // Inputs keep arriving but no tick closes now.
        for (ep, slot) in [(&mut a, 0u8), (&mut b, 1)] {
            let m = encode(&ClientMsg::Inputs {
                first: 0,
                slots: vec![PlayerId(slot)],
                inputs: vec![vec![tt_proto::PlayerInput::EMPTY]; 5],
                have_frames: 0,
            });
            ep.send(PeerId(0), Channel::Unreliable, &m).unwrap();
        }
        assert_eq!(auth.poll(1000), 0);
    }
}
