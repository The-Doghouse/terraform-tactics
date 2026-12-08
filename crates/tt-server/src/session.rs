//! The session state machine, host side (§12.5).
//!
//! ```text
//! Lobby → ContentHandshake → MapGenSync → Countdown → InMatch → PostMatch
//!               ↓ mismatch → that peer is rejected with a diff
//! ```
//!
//! A [`Session`] owns the host's transport until the match starts, then hands it to an
//! [`Authority`]. It knows which peers to expect (`AuthorityConfig::peers`):
//!
//! - **Lobby → ContentHandshake:** each peer's [`ClientMsg::Hello`] manifest is diffed
//!   against the host's. A mismatch gets [`Reject::Content`] naming every differing item, and
//!   the peer may say hello again (with fixed content) while the match hasn't started.
//! - **MapGenSync:** once every peer has passed, each gets [`HostMsg::Setup`]: the match
//!   setup, its player slots and the checksum interval. Every peer builds its world and
//!   reports the tick-0 checksum. The reference is `expected_checksum` when the host knows it,
//!   else the lowest peer's; a peer that differs gets [`Reject::Map`].
//! - **Countdown → InMatch:** when every world agrees, the host announces the countdown,
//!   then sends [`HostMsg::Start`] and runs the [`Authority`].
//! - **PostMatch:** every peer reported the end ([`Authority::over_at`]).
//! - **Rematch** (#668): [`Session::rematch`] opens the next match's session on the same
//!   transport and tells every peer ([`HostMsg::Rematch`]); each says hello again, and the
//!   handshake above runs once more with the new setup. Connections, lobby codes and peer
//!   ids carry over, so nobody reconnects.
//!
//! Peer timeouts, drops and AI takeover are #51.

use crate::authority::{Authority, AuthorityConfig, HostLoop};
use std::collections::BTreeMap;
use tt_net::wire::{decode, encode, ClientMsg, DecodeError, HostMsg, PROTOCOL_VERSION};
use tt_net::{Channel, Manifest, PeerId, Phase, Reject, Transport};

/// Session settings.
#[derive(Clone, Debug)]
pub struct SessionConfig {
    /// The match's players and which peer sends input for which.
    pub authority: AuthorityConfig,
    /// The host's content ([`Manifest::of`] its base content).
    pub manifest: Manifest,
    /// The match setup every peer builds its world from, postcard-encoded
    /// (`tt_net::session::encode_setup`).
    pub setup: Vec<u8>,
    /// Peers report a checksum every this many ticks.
    pub checksum_interval: u64,
    /// The tick-0 checksum, if the host built the world itself; otherwise the lowest peer's
    /// is the reference.
    pub expected_checksum: Option<u128>,
    /// Countdown between every world agreeing and the start, ms (0 for local play).
    pub countdown_ms: u64,
}

/// What the host knows about one expected peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerState {
    /// Hasn't said hello.
    Waiting,
    /// Content matches; building its world.
    Joined {
        /// Display name.
        name: String,
    },
    /// Its world is ready.
    Ready {
        /// Display name.
        name: String,
        /// Tick-0 checksum.
        checksum: u128,
    },
    /// Turned away (it may say hello again before the start).
    Rejected(Reject),
}

enum Stage<T> {
    Pre {
        transport: T,
        countdown_until: Option<u64>,
    },
    Match(Box<Authority<T>>),
    Moving,
}

/// The host's session. See the [module docs](self).
pub struct Session<T> {
    cfg: SessionConfig,
    peers: BTreeMap<PeerId, PeerState>,
    stage: Stage<T>,
    setup_sent: bool,
    bad_messages: u64,
}

impl<T: Transport> Session<T> {
    /// A session in the lobby, expecting every peer in `cfg.authority.peers`.
    pub fn new(transport: T, cfg: SessionConfig) -> Self {
        Session {
            peers: cfg
                .authority
                .peers
                .keys()
                .map(|&p| (p, PeerState::Waiting))
                .collect(),
            cfg,
            stage: Stage::Pre {
                transport,
                countdown_until: None,
            },
            setup_sent: false,
            bad_messages: 0,
        }
    }

    /// Where the session is.
    pub fn phase(&self) -> Phase {
        match &self.stage {
            Stage::Match(a) if a.over_at().is_some() => Phase::PostMatch,
            Stage::Match(_) => Phase::InMatch,
            Stage::Pre {
                countdown_until: Some(_),
                ..
            } => Phase::Countdown,
            _ if self.setup_sent => Phase::MapGenSync,
            _ if self.peers.values().any(|s| *s != PeerState::Waiting) => Phase::ContentHandshake,
            _ => Phase::Lobby,
        }
    }

    /// Every expected peer's state (frozen at the start).
    pub fn peers(&self) -> &BTreeMap<PeerId, PeerState> {
        &self.peers
    }

    /// Peers currently turned away, and why.
    pub fn rejected(&self) -> Vec<(PeerId, Reject)> {
        self.peers
            .iter()
            .filter_map(|(&p, s)| match s {
                PeerState::Rejected(r) => Some((p, r.clone())),
                _ => None,
            })
            .collect()
    }

    /// The lockstep authority, once the match started.
    pub fn authority(&self) -> Option<&Authority<T>> {
        match &self.stage {
            Stage::Match(a) => Some(a),
            _ => None,
        }
    }

    /// Whether [`Session::rematch`] can bring every player back: none was dropped (#668).
    /// A dropped peer is gone from its connection, so a rematch would wait for it forever.
    pub fn can_rematch(&self) -> bool {
        match &self.stage {
            Stage::Match(a) => a.dropped().is_empty(),
            Stage::Pre { .. } => true,
            Stage::Moving => false,
        }
    }

    /// Start the next match on the same transport (a rematch, #668): tell every peer of
    /// this one ([`HostMsg::Rematch`]) and return a session in the lobby for `cfg`, which
    /// they join again with a fresh hello. Spectators of this match aren't brought along.
    /// `None` only if the transport is gone (mid-start, which a caller can't observe).
    pub fn rematch(self, cfg: SessionConfig) -> Option<Session<T>> {
        let peers: Vec<PeerId> = self.peers.keys().copied().collect();
        let mut transport = match self.stage {
            Stage::Pre { transport, .. } => transport,
            Stage::Match(a) => a.into_transport(),
            Stage::Moving => return None,
        };
        let msg = encode(&HostMsg::Rematch);
        for p in peers {
            // A peer that went away times out in the new session like in any other.
            let _ = transport.send(p, Channel::Reliable, &msg);
        }
        Some(Session::new(transport, cfg))
    }

    /// Messages before the start from unknown peers or that didn't decode.
    pub fn bad_messages(&self) -> u64 {
        self.bad_messages
    }

    /// One loop iteration at wall time `now_ms`. Before the start: handle the handshake and
    /// advance the phase. After: the authority's poll. Returns how many ticks closed.
    pub fn poll(&mut self, now_ms: u64) -> u32 {
        if let Stage::Match(a) = &mut self.stage {
            return a.poll(now_ms);
        }
        self.receive();
        if !self.setup_sent && self.all(|s| matches!(s, PeerState::Joined { .. })) {
            self.setup_sent = true;
            let peers: Vec<PeerId> = self.peers.keys().copied().collect();
            for p in peers {
                self.send_setup(p);
            }
        }
        if self.countdown_until().is_none()
            && self.setup_sent
            && self.all(|s| matches!(s, PeerState::Ready { .. }))
        {
            self.check_worlds(now_ms);
        }
        match self.countdown_until() {
            Some(until) if now_ms >= until => self.start(now_ms),
            _ => 0,
        }
    }

    fn all(&self, f: impl Fn(&PeerState) -> bool) -> bool {
        self.peers.values().all(f)
    }

    fn countdown_until(&self) -> Option<u64> {
        match self.stage {
            Stage::Pre {
                countdown_until, ..
            } => countdown_until,
            _ => None,
        }
    }

    fn receive(&mut self) {
        loop {
            let Stage::Pre { transport, .. } = &mut self.stage else {
                return;
            };
            let Some(pkt) = transport.recv() else {
                return;
            };
            let Some(state) = self.peers.get(&pkt.from).cloned() else {
                self.bad_messages += 1;
                continue;
            };
            let msg = match decode::<ClientMsg>(&pkt.bytes) {
                Ok(m) => m,
                Err(DecodeError::Version(v)) => {
                    self.reject(
                        pkt.from,
                        Reject::Protocol {
                            host: PROTOCOL_VERSION,
                            peer: v,
                        },
                    );
                    continue;
                }
                Err(_) => {
                    self.bad_messages += 1;
                    continue;
                }
            };
            match msg {
                ClientMsg::Hello { name, manifest } => {
                    let diff = self.cfg.manifest.diff(&manifest);
                    if diff.is_empty() {
                        self.peers.insert(pkt.from, PeerState::Joined { name });
                        if self.setup_sent {
                            // A late or re-joining peer: catch it up.
                            self.send_setup(pkt.from);
                        }
                    } else {
                        self.reject(pkt.from, Reject::Content(diff));
                    }
                }
                ClientMsg::MapReady { checksum } => {
                    if let PeerState::Joined { name } = state {
                        self.peers
                            .insert(pkt.from, PeerState::Ready { name, checksum });
                    }
                }
                // Lockstep traffic before the start (a client that started early): ignore.
                ClientMsg::Inputs { .. }
                | ClientMsg::Checksum { .. }
                | ClientMsg::Ping { .. }
                | ClientMsg::Over { .. }
                // Chat before the match starts is dropped (the lobby screen has no chat).
                | ClientMsg::Chat { .. } => {}
            }
        }
    }

    fn check_worlds(&mut self, now_ms: u64) {
        let ready: Vec<(PeerId, u128)> = self
            .peers
            .iter()
            .filter_map(|(&p, s)| match s {
                PeerState::Ready { checksum, .. } => Some((p, *checksum)),
                _ => None,
            })
            .collect();
        let Some(expected) = self
            .cfg
            .expected_checksum
            .or(ready.first().map(|&(_, c)| c))
        else {
            return;
        };
        let mut agree = true;
        for (p, got) in ready {
            if got != expected {
                agree = false;
                self.reject(p, Reject::Map { expected, got });
            }
        }
        if agree {
            if let Stage::Pre {
                countdown_until, ..
            } = &mut self.stage
            {
                *countdown_until = Some(now_ms + self.cfg.countdown_ms);
            }
            let msg = encode(&HostMsg::Countdown {
                ms: self.cfg.countdown_ms,
            });
            self.broadcast(&msg);
        }
    }

    fn start(&mut self, now_ms: u64) -> u32 {
        self.broadcast(&encode(&HostMsg::Start));
        let Stage::Pre { transport, .. } = std::mem::replace(&mut self.stage, Stage::Moving) else {
            return 0;
        };
        let mut a = Box::new(Authority::new(transport, self.cfg.authority.clone()));
        a.allow_spectators(crate::authority::LateJoin {
            manifest: self.cfg.manifest.clone(),
            setup: self.cfg.setup.clone(),
            checksum_interval: self.cfg.checksum_interval,
        });
        let closed = a.poll(now_ms);
        self.stage = Stage::Match(a);
        closed
    }

    fn send_setup(&mut self, peer: PeerId) {
        let msg = HostMsg::Setup {
            setup: self.cfg.setup.clone(),
            slots: self
                .cfg
                .authority
                .peers
                .get(&peer)
                .cloned()
                .unwrap_or_default(),
            players: self.cfg.authority.players as u32,
            checksum_interval: self.cfg.checksum_interval,
        };
        self.send(peer, &encode(&msg));
    }

    fn reject(&mut self, peer: PeerId, r: Reject) {
        self.send(peer, &encode(&HostMsg::Reject(r.clone())));
        self.peers.insert(peer, PeerState::Rejected(r));
    }

    fn send(&mut self, peer: PeerId, bytes: &[u8]) {
        if let Stage::Pre { transport, .. } = &mut self.stage {
            // A peer that went away will time out (#51); nothing to do here.
            let _ = transport.send(peer, Channel::Reliable, bytes);
        }
    }

    fn broadcast(&mut self, bytes: &[u8]) {
        let peers: Vec<PeerId> = self.peers.keys().copied().collect();
        for p in peers {
            self.send(p, bytes);
        }
    }
}

impl<T: Transport + Send + 'static> HostLoop for Session<T> {
    fn poll(&mut self, now_ms: u64) -> u32 {
        Session::poll(self, now_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_net::session::{decode_setup, encode_setup};
    use tt_net::{memory_network, MemoryEndpoint, SessionClient, SessionEvent};
    use tt_proto::PlayerId;

    fn manifest(n: u128) -> Manifest {
        Manifest {
            sim_version: tt_proto::SIM_VERSION,
            content_hash: n,
            items: [("weapon/bazooka".to_string(), n)].into(),
        }
    }

    fn cfg(peers: u16, countdown_ms: u64) -> SessionConfig {
        let map: BTreeMap<PeerId, Vec<PlayerId>> = (1..=peers)
            .map(|p| (PeerId(p), vec![PlayerId(p as u8 - 1)]))
            .collect();
        SessionConfig {
            authority: AuthorityConfig::new(peers as usize, map),
            manifest: manifest(1),
            setup: encode_setup(&("match", 42u64)),
            checksum_interval: 30,
            expected_checksum: None,
            countdown_ms,
        }
    }

    fn net(n: u16) -> (MemoryEndpoint, Vec<MemoryEndpoint>) {
        let mut eps = memory_network(n + 1).into_iter();
        let host = eps.next().unwrap();
        (host, eps.collect())
    }

    /// Pump everyone until nothing happens; collect each client's events.
    fn pump(
        host: &mut Session<MemoryEndpoint>,
        clients: &mut [SessionClient<MemoryEndpoint>],
        now: u64,
        world: impl Fn(usize) -> u128,
    ) -> Vec<Vec<SessionEvent>> {
        let mut events = vec![Vec::new(); clients.len()];
        for _ in 0..8 {
            host.poll(now);
            for (i, c) in clients.iter_mut().enumerate() {
                while let Some(e) = c.poll().unwrap() {
                    if let SessionEvent::Setup(a) = &e {
                        let s: (String, u64) = decode_setup(&a.setup).unwrap();
                        assert_eq!(s, ("match".into(), 42));
                        c.map_ready(world(i)).unwrap();
                    }
                    events[i].push(e);
                }
            }
        }
        events
    }

    #[test]
    fn walks_every_phase_and_hands_over_to_lockstep() {
        let (host_ep, eps) = net(2);
        let mut host = Session::new(host_ep, cfg(2, 3000));
        assert_eq!(host.phase(), Phase::Lobby);
        let mut clients: Vec<_> = eps
            .into_iter()
            .enumerate()
            .map(|(i, ep)| SessionClient::new(ep, PeerId(0), format!("p{i}"), manifest(1)))
            .collect();
        // Only the first says hello: ContentHandshake, nothing sent yet.
        assert_eq!(clients[0].poll().unwrap(), None);
        host.poll(0);
        assert_eq!(host.phase(), Phase::ContentHandshake);
        let ev = pump(&mut host, &mut clients, 10, |_| 77);
        assert_eq!(host.phase(), Phase::Countdown);
        for (i, e) in ev.iter().enumerate() {
            let SessionEvent::Setup(a) = &e[0] else {
                panic!("{e:?}")
            };
            assert_eq!(a.slots, [PlayerId(i as u8)]);
            assert_eq!((a.players, a.checksum_interval), (2, 30));
            assert_eq!(e[1], SessionEvent::Countdown { ms: 3000 });
            assert_eq!(e.len(), 2, "no start before the countdown ends");
        }
        assert!(clients[0].phase() == Phase::Countdown);
        let ev = pump(&mut host, &mut clients, 3010, |_| 77);
        assert_eq!(host.phase(), Phase::InMatch);
        assert!(ev.iter().all(|e| e == &[SessionEvent::Start]));
        // Lockstep runs on the same transports, and the end is PostMatch.
        let mut lock: Vec<_> = clients
            .into_iter()
            .map(|c| c.into_lockstep(|_| {}).ok().unwrap())
            .collect();
        for (i, c) in lock.iter_mut().enumerate() {
            assert_eq!(c.slots(), [PlayerId(i as u8)]);
            c.poll(3020).unwrap();
        }
        host.poll(3020);
        assert!(host.authority().unwrap().stats().closes > 0);
        for c in &mut lock {
            c.report_over(120, 5).unwrap();
        }
        host.poll(3030);
        assert_eq!(host.phase(), Phase::PostMatch);
        assert_eq!(host.authority().unwrap().over_at(), Some(120));
    }

    #[test]
    fn a_rematch_runs_the_handshake_again_on_the_same_connections() {
        let (host_ep, eps) = net(2);
        let mut host = Session::new(host_ep, cfg(2, 0));
        let mut clients: Vec<_> = eps
            .into_iter()
            .map(|ep| SessionClient::new(ep, PeerId(0), "p", manifest(1)))
            .collect();
        pump(&mut host, &mut clients, 0, |_| 5);
        assert_eq!(host.phase(), Phase::InMatch);
        let mut lock: Vec<_> = clients
            .into_iter()
            .map(|c| c.into_lockstep(|_| {}).ok().unwrap())
            .collect();
        for c in &mut lock {
            c.poll(10).unwrap();
        }
        host.poll(10);
        for c in &mut lock {
            c.poll(20).unwrap();
            c.report_over(60, 5).unwrap();
        }
        host.poll(30);
        assert_eq!(host.phase(), Phase::PostMatch);
        assert!(host.can_rematch());

        // The next match: same peers, a new setup.
        let mut next = cfg(2, 0);
        next.setup = encode_setup(&("match", 42u64));
        next.checksum_interval = 60;
        let mut host = host.rematch(next).unwrap();
        assert_eq!(host.phase(), Phase::Lobby);
        let mut clients: Vec<_> = lock
            .into_iter()
            .map(|mut c| {
                c.poll(40).unwrap();
                assert!(c.rematch(), "the lockstep client sees the rematch");
                c.into_session("p", manifest(1))
            })
            .collect();
        let ev = pump(&mut host, &mut clients, 50, |_| 6);
        assert_eq!(host.phase(), Phase::InMatch);
        for e in &ev {
            let [SessionEvent::Setup(a), SessionEvent::Countdown { ms: 0 }, SessionEvent::Start] =
                &e[..]
            else {
                panic!("{e:?}")
            };
            assert_eq!(a.checksum_interval, 60);
        }
        // Lockstep from tick 0 again.
        let mut lock: Vec<_> = clients
            .into_iter()
            .map(|c| c.into_lockstep(|_| {}).ok().unwrap())
            .collect();
        for c in &mut lock {
            c.poll(60).unwrap();
            assert_eq!(c.next_tick(), 0);
        }
        host.poll(60);
        assert!(host.authority().unwrap().stats().closes > 0);
        assert_eq!(host.authority().unwrap().over_at(), None);
    }

    #[test]
    fn different_content_is_rejected_with_a_diff_and_may_retry() {
        let (host_ep, eps) = net(2);
        let mut host = Session::new(host_ep, cfg(2, 0));
        let mut clients: Vec<_> = eps
            .into_iter()
            .zip([1, 2])
            .map(|(ep, m)| SessionClient::new(ep, PeerId(0), "p", manifest(m)))
            .collect();
        let ev = pump(&mut host, &mut clients, 0, |_| 1);
        let [SessionEvent::Rejected(Reject::Content(d))] = &ev[1][..] else {
            panic!("{:?}", ev[1])
        };
        assert_eq!(d.differs, ["weapon/bazooka"]);
        assert!(
            ev[0].is_empty(),
            "nobody gets a setup while a peer is rejected"
        );
        assert_eq!(clients[1].phase(), Phase::Rejected);
        assert_eq!(host.phase(), Phase::ContentHandshake);
        assert_eq!(host.rejected().len(), 1);
        // The peer fixes its content and says hello again; zero countdown starts at once.
        clients[1].rejoin(manifest(1));
        let ev = pump(&mut host, &mut clients, 10, |_| 1);
        assert_eq!(host.phase(), Phase::InMatch);
        assert!(host.rejected().is_empty());
        for e in &ev {
            assert!(matches!(
                &e[..],
                [
                    SessionEvent::Setup(_),
                    SessionEvent::Countdown { ms: 0 },
                    SessionEvent::Start
                ]
            ));
        }
    }

    #[test]
    fn a_world_that_differs_at_tick_zero_is_rejected() {
        let (host_ep, eps) = net(3);
        let mut c = cfg(3, 0);
        c.expected_checksum = Some(9);
        let mut host = Session::new(host_ep, c);
        let mut clients: Vec<_> = eps
            .into_iter()
            .map(|ep| SessionClient::new(ep, PeerId(0), "p", manifest(1)))
            .collect();
        let ev = pump(&mut host, &mut clients, 0, |i| if i == 1 { 8 } else { 9 });
        assert_eq!(
            ev[1].last(),
            Some(&SessionEvent::Rejected(Reject::Map {
                expected: 9,
                got: 8
            }))
        );
        assert_eq!(host.phase(), Phase::MapGenSync, "no countdown");
        assert!(ev[0].iter().all(|e| matches!(e, SessionEvent::Setup(_))));
    }

    #[test]
    fn another_protocol_version_is_told_so() {
        let (host_ep, mut eps) = net(1);
        let mut host = Session::new(host_ep, cfg(1, 0));
        let mut ep = eps.remove(0);
        let mut hello = encode(&ClientMsg::Hello {
            name: "old".into(),
            manifest: manifest(1),
        });
        hello[0] = PROTOCOL_VERSION - 1;
        ep.send(PeerId(0), Channel::Reliable, &hello).unwrap();
        host.poll(0);
        let pkt = ep.recv().unwrap();
        assert_eq!(
            decode::<HostMsg>(&pkt.bytes).unwrap(),
            HostMsg::Reject(Reject::Protocol {
                host: PROTOCOL_VERSION,
                peer: PROTOCOL_VERSION - 1
            })
        );
    }

    #[test]
    fn a_client_on_another_protocol_reads_the_hosts_version_byte() {
        let (mut host_ep, mut eps) = net(1);
        let mut c = SessionClient::new(eps.remove(0), PeerId(0), "p", manifest(1));
        assert_eq!(c.poll().unwrap(), None);
        let mut msg = encode(&HostMsg::Start);
        msg[0] = PROTOCOL_VERSION + 1;
        host_ep.send(PeerId(1), Channel::Reliable, &msg).unwrap();
        assert_eq!(
            c.poll().unwrap(),
            Some(SessionEvent::Rejected(Reject::Protocol {
                host: PROTOCOL_VERSION + 1,
                peer: PROTOCOL_VERSION
            }))
        );
    }
}
