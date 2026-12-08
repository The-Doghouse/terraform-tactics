//! The session state machine, client side (§12.5).
//!
//! ```text
//! Lobby → ContentHandshake → MapGenSync → Countdown → InMatch → PostMatch
//!               ↓ mismatch → Rejected (with a diff)
//! ```
//!
//! - **Lobby:** the client exists but hasn't said hello.
//! - **ContentHandshake:** it sent [`ClientMsg::Hello`] with its [`Manifest`], and waits for
//!   the host to accept ([`HostMsg::Setup`]) or reject it ([`Reject::Content`] names every
//!   item that differs).
//! - **MapGenSync:** it has the setup and must build its world from it (mapgen runs on every
//!   peer), then call [`SessionClient::map_ready`] with the tick-0 checksum. The host compares
//!   every peer's checksum, so a peer whose mapgen or scheme resolution disagrees is rejected
//!   ([`Reject::Map`]) before a single input is played.
//! - **Countdown, InMatch:** the host counts down, then starts; [`SessionClient::into_lockstep`]
//!   turns the session into a [`LockstepClient`] on the same transport.
//! - **PostMatch:** the app reports the end with [`LockstepClient::report_over`].
//! - **Rematch** (#668): the host may open the next match on the same connection. The
//!   lockstep client sees [`HostMsg::Rematch`] ([`LockstepClient::rematch`]), and
//!   [`LockstepClient::into_session`] turns it back into a session client in `Lobby`, which
//!   says hello to the new match.
//!
//! The host side lives in `tt-server` (`tt_server::session`). Like the rest of `tt-net`,
//! nothing here reads a clock.

use crate::client::{ClientConfig, LockstepClient, NetError};
use crate::manifest::{Manifest, ManifestDiff};
use crate::transport::{Channel, PeerId, Transport};
use crate::wire::{decode, encode, ClientMsg, DecodeError, HostMsg, PROTOCOL_VERSION};
use serde::{Deserialize, Serialize};
use tt_proto::PlayerId;

/// Where a session is (§12.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Phase {
    /// Configured, nobody has joined (host) / not yet said hello (client).
    Lobby,
    /// Comparing content: some peers have joined (host) / waiting for the verdict (client).
    ContentHandshake,
    /// Every peer is building its world from the setup.
    MapGenSync,
    /// Every world agreed; the match is about to start.
    Countdown,
    /// Lockstep.
    InMatch,
    /// The match ended.
    PostMatch,
    /// This peer can't play (client only; the host rejects peers, not itself).
    Rejected,
}

/// Why a peer was turned away.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reject {
    /// The peer speaks another wire protocol.
    Protocol {
        /// The host's `PROTOCOL_VERSION`.
        host: u8,
        /// The peer's.
        peer: u8,
    },
    /// Different content (or sim version): what differs.
    Content(ManifestDiff),
    /// The peer's world differs from the reference at tick 0 (mapgen or scheme resolution).
    Map {
        /// The reference checksum (the host's expectation, or the first peer's).
        expected: u128,
        /// The peer's.
        got: u128,
    },
    /// The match has already started.
    InProgress,
}

impl core::fmt::Display for Reject {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Reject::Protocol { host, peer } => {
                write!(f, "protocol version {peer}, host speaks {host}")
            }
            Reject::Content(d) => write!(f, "content differs from the host's: {d}"),
            Reject::Map { expected, got } => write!(
                f,
                "world differs at tick 0 (checksum {got:032x}, expected {expected:032x})"
            ),
            Reject::InProgress => write!(f, "the match has already started"),
        }
    }
}

/// What the host assigned this peer in [`HostMsg::Setup`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assigned {
    /// The match setup, postcard-encoded ([`decode_setup`]).
    pub setup: Vec<u8>,
    /// The player slots this peer sends input for.
    pub slots: Vec<PlayerId>,
    /// Players in the match.
    pub players: usize,
    /// Report a checksum every this many ticks.
    pub checksum_interval: u64,
}

/// Something the caller has to act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionEvent {
    /// Build the world from [`Assigned::setup`], then call [`SessionClient::map_ready`].
    Setup(Assigned),
    /// The match starts in `ms` (show a countdown).
    Countdown {
        /// Milliseconds until the start.
        ms: u64,
    },
    /// Lockstep begins: call [`SessionClient::into_lockstep`].
    Start,
    /// The host turned this peer away.
    Rejected(Reject),
}

/// Encode a match setup for [`HostMsg::Setup`].
pub fn encode_setup<S: Serialize>(setup: &S) -> Vec<u8> {
    // The setup types (replay headers) are postcard-friendly; see `wire::encode`.
    postcard::to_allocvec(setup).unwrap_or_default()
}

/// Decode [`Assigned::setup`].
pub fn decode_setup<S: for<'a> Deserialize<'a>>(bytes: &[u8]) -> Result<S, DecodeError> {
    postcard::from_bytes(bytes).map_err(|_| DecodeError::Malformed)
}

/// The client half of the session, before lockstep. See the [module docs](self).
pub struct SessionClient<T> {
    transport: T,
    host: PeerId,
    name: String,
    manifest: Manifest,
    phase: Phase,
    assigned: Option<Assigned>,
}

impl<T: Transport> SessionClient<T> {
    /// A client that will join the host at `host` as `name`, with `manifest` (the
    /// [`Manifest::of`] its base content).
    pub fn new(transport: T, host: PeerId, name: impl Into<String>, manifest: Manifest) -> Self {
        SessionClient {
            transport,
            host,
            name: name.into(),
            manifest,
            phase: Phase::Lobby,
            assigned: None,
        }
    }

    /// Current phase.
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The host's assignment, once [`SessionEvent::Setup`] arrived.
    pub fn assigned(&self) -> Option<&Assigned> {
        self.assigned.as_ref()
    }

    /// Say hello if not done yet, then handle messages until one needs the caller. Returns
    /// at most one event, so the caller sees them in order; anything after
    /// [`SessionEvent::Start`] is left for the lockstep client.
    pub fn poll(&mut self) -> Result<Option<SessionEvent>, NetError> {
        if self.phase == Phase::Lobby {
            let hello = ClientMsg::Hello {
                name: self.name.clone(),
                manifest: self.manifest.clone(),
            };
            self.send(&hello)?;
            self.phase = Phase::ContentHandshake;
        }
        if matches!(self.phase, Phase::InMatch | Phase::Rejected) {
            return Ok(None);
        }
        while let Some(pkt) = self.transport.recv() {
            if pkt.from != self.host {
                continue;
            }
            let msg = match decode::<HostMsg>(&pkt.bytes) {
                Ok(m) => m,
                Err(DecodeError::Version(v)) => {
                    // A host on another protocol can't tell us; its version byte does.
                    return Ok(Some(self.reject(Reject::Protocol {
                        host: v,
                        peer: PROTOCOL_VERSION,
                    })));
                }
                Err(e) => return Err(NetError::Decode(e)),
            };
            match msg {
                HostMsg::Setup {
                    setup,
                    slots,
                    players,
                    checksum_interval,
                } => {
                    let a = Assigned {
                        setup,
                        slots,
                        players: players as usize,
                        checksum_interval,
                    };
                    self.assigned = Some(a.clone());
                    self.phase = Phase::MapGenSync;
                    return Ok(Some(SessionEvent::Setup(a)));
                }
                HostMsg::Reject(r) => return Ok(Some(self.reject(r))),
                HostMsg::Countdown { ms } => {
                    self.phase = Phase::Countdown;
                    return Ok(Some(SessionEvent::Countdown { ms }));
                }
                HostMsg::Start => {
                    self.phase = Phase::InMatch;
                    return Ok(Some(SessionEvent::Start));
                }
                // Lockstep traffic can't arrive before Start on an ordered transport; on
                // others it is resent, so dropping it is safe.
                HostMsg::Frames { .. }
                | HostMsg::Pong { .. }
                | HostMsg::Desync { .. }
                | HostMsg::Paused { .. }
                | HostMsg::Resumed
                | HostMsg::Takeover { .. }
                | HostMsg::Chat { .. }
                // This client is already saying hello to the new match.
                | HostMsg::Rematch => {}
            }
        }
        Ok(None)
    }

    /// After a rejection: say hello again (e.g. with fixed content) on the next poll.
    pub fn rejoin(&mut self, manifest: Manifest) {
        self.manifest = manifest;
        self.assigned = None;
        self.phase = Phase::Lobby;
    }

    /// The world built from the setup has tick-0 checksum `checksum`.
    pub fn map_ready(&mut self, checksum: u128) -> Result<(), NetError> {
        self.send(&ClientMsg::MapReady { checksum })
    }

    /// After [`SessionEvent::Start`]: the lockstep client for the assigned slots, on the same
    /// transport. `tweak` adjusts the config (input delay, ping interval) before it starts.
    /// Before the start, gives the session back.
    pub fn into_lockstep(
        self,
        tweak: impl FnOnce(&mut ClientConfig),
    ) -> Result<LockstepClient<T>, Box<Self>> {
        let (Phase::InMatch, Some(a)) = (self.phase, &self.assigned) else {
            return Err(Box::new(self));
        };
        let mut cfg = ClientConfig::for_slots(a.slots.clone(), a.players);
        cfg.host = self.host;
        cfg.checksum_interval = a.checksum_interval;
        tweak(&mut cfg);
        Ok(LockstepClient::new(self.transport, cfg))
    }

    fn reject(&mut self, r: Reject) -> SessionEvent {
        self.phase = Phase::Rejected;
        SessionEvent::Rejected(r)
    }

    fn send(&mut self, msg: &ClientMsg) -> Result<(), NetError> {
        self.transport
            .send(self.host, Channel::Reliable, &encode(msg))
            .map_err(NetError::Transport)
    }
}
