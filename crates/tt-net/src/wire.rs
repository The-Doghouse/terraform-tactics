//! Lockstep wire protocol (§12.1, §12.3): what clients and the host send each other.
//!
//! Messages are `postcard`-encoded behind a one-byte [`PROTOCOL_VERSION`].
//!
//! # Inputs (client → host, unreliable)
//! A client owns one or more player *slots* (hot-seat: every local team, plus local AI). It
//! tags each tick's inputs with the tick they are meant for (the *sequence number*) and keeps
//! them until the host reports them consumed. Every [`ClientMsg::Inputs`] carries a contiguous run
//! starting at the **oldest unconsumed** input, so a lost datagram costs nothing: the next one
//! repeats it. That covers §12.3's "last 4 ticks" redundancy and goes further, since nothing is
//! dropped until the host has it. The run is trimmed from the newest end to fit
//! [`MAX_DATAGRAM`], so receiving input *n* always implies having received every input before
//! it.
//!
//! # Frames (host → client, unreliable)
//! The host's closed ticks ([`TickInput`]s). The client reports how many contiguous frames it
//! has (`have_frames`), and the host resends from there. Same reasoning, same trimming.
//!
//! # Control (reliable)
//! Checksums go client → host every `checksum_interval` ticks. The host answers a mismatch
//! with [`HostMsg::Desync`]. Pings and pongs are unreliable, for RTT.
//!
//! # Session (reliable)
//! Before the match (§12.5): the client says [`ClientMsg::Hello`] with its content
//! [`Manifest`]; the host answers [`HostMsg::Setup`] (or [`HostMsg::Reject`] with a diff). The
//! client builds its world from the setup and reports [`ClientMsg::MapReady`] with the tick-0
//! checksum; when every peer agrees the host sends [`HostMsg::Countdown`], then
//! [`HostMsg::Start`]. When a client's match ends it sends [`ClientMsg::Over`].
//!
//! # Rematch (reliable)
//! The host may start the next match on the same connections (#668): it sends
//! [`HostMsg::Rematch`], and each client leaves lockstep and says [`ClientMsg::Hello`] again,
//! so the whole handshake above runs once more with the new setup.

use crate::manifest::Manifest;
use crate::session::Reject;
use crate::transport::{PeerId, MAX_DATAGRAM};
use serde::{Deserialize, Serialize};
use tt_proto::{PlayerId, PlayerInput, TickInput};

/// Bumped on any change to these types. 2: multi-slot clients. 3: session handshake, desync
/// values. 5: chat. 6: crafting commands. 7: rematch.
pub const PROTOCOL_VERSION: u8 = 7;

/// Longest chat line, characters (longer ones are cut).
pub const MAX_CHAT: usize = 200;

/// Client → host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMsg {
    /// Unreliable. Inputs for ticks `first..first + inputs.len()`; `inputs[k][s]` is slot
    /// `slots[s]`'s input for tick `first + k`.
    Inputs {
        /// Tick (sequence number) of `inputs[0]`.
        first: u64,
        /// The players these inputs are for (each must belong to the sender).
        slots: Vec<PlayerId>,
        /// Consecutive ticks, one input per slot each.
        inputs: Vec<Vec<PlayerInput>>,
        /// Frames `0..have_frames` have all been received.
        have_frames: u64,
    },
    /// Reliable. `World::checksum` after stepping to `tick`.
    Checksum {
        /// World tick the checksum was taken at.
        tick: u64,
        /// Checksum.
        value: u128,
    },
    /// Unreliable. Answered by [`HostMsg::Pong`] with the same nonce.
    Ping {
        /// Echoed back.
        nonce: u32,
    },
    /// Reliable. Join the session: what this peer has loaded (`ContentHandshake`).
    Hello {
        /// Display name.
        name: String,
        /// The peer's content.
        manifest: Manifest,
    },
    /// Reliable. The world built from [`HostMsg::Setup`] is ready (`MapGenSync`).
    MapReady {
        /// `World::checksum` at tick 0.
        checksum: u128,
    },
    /// Reliable. This peer's match ended at `tick` (`PostMatch`).
    Over {
        /// The tick the match ended at.
        tick: u64,
        /// `World::checksum` there.
        checksum: u128,
    },
    /// Reliable. A chat line for every peer (§11.2). Never part of the sim.
    Chat {
        /// The text (cut to [`MAX_CHAT`] characters by the host).
        text: String,
    },
}

/// Host → client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostMsg {
    /// Unreliable. Closed ticks `first..first + frames.len()`; `frames[k][p]` is player
    /// `p`'s input for tick `first + k`.
    Frames {
        /// Tick of `frames[0]`.
        first: u64,
        /// Every player's input, per tick.
        frames: Vec<Vec<PlayerInput>>,
        /// Every one of the recipient's slots has its inputs with sequence `< consumed` in
        /// frames; stop resending them.
        consumed: u64,
    },
    /// Unreliable. Reply to [`ClientMsg::Ping`].
    Pong {
        /// The ping's nonce.
        nonce: u32,
    },
    /// Reliable. Peers disagreed on the checksum at `tick`: the match must halt (§3.4).
    Desync {
        /// First tick found to disagree.
        tick: u64,
        /// Every player's checksum at that tick (`None` = not reported).
        values: Vec<Option<u128>>,
    },
    /// Reliable. The handshake passed: build the world from `setup` and report
    /// [`ClientMsg::MapReady`].
    Setup {
        /// The match setup, postcard-encoded (the host's and clients' shared type, e.g. a
        /// replay header).
        setup: Vec<u8>,
        /// The player slots this peer sends input for.
        slots: Vec<PlayerId>,
        /// Players in the match.
        players: u32,
        /// Report a checksum every this many ticks.
        checksum_interval: u64,
    },
    /// Reliable. The peer can't join; the reason says why.
    Reject(Reject),
    /// Reliable. Every peer is ready; the match starts in `ms`.
    Countdown {
        /// Milliseconds until [`HostMsg::Start`].
        ms: u64,
    },
    /// Reliable. The match starts at tick 0: lockstep from here.
    Start,
    /// Reliable. `peer` went silent: the match is paused for up to `grace_ms` while it may
    /// come back (§12.5).
    Paused {
        /// The silent peer.
        peer: PeerId,
        /// How long the host waits before dropping it, ms.
        grace_ms: u64,
    },
    /// Reliable. Play resumes (the peer came back, or was dropped).
    Resumed,
    /// Reliable. A dropped peer's `players` now belong to peer `to`, which plays them (with
    /// its AI) from now on (§12.5 AI takeover).
    Takeover {
        /// The dropped peer's slots.
        players: Vec<PlayerId>,
        /// The peer that takes them over.
        to: PeerId,
    },
    /// Reliable. A chat line, relayed to every peer (the sender too).
    Chat {
        /// Who said it.
        from: PeerId,
        /// The sender's players (empty for a spectator), so it can be labelled by team.
        players: Vec<PlayerId>,
        /// The text.
        text: String,
    },
    /// Reliable. This match is finished with: the host has opened a new session on the same
    /// connection (a rematch, #668). Leave lockstep and say [`ClientMsg::Hello`] again; the
    /// new match's [`HostMsg::Setup`] follows.
    Rematch,
}

/// A message that could not be decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// Empty message.
    Empty,
    /// Sent by a different protocol version.
    Version(u8),
    /// Malformed payload.
    Malformed,
}

impl core::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            DecodeError::Empty => write!(f, "empty message"),
            DecodeError::Version(v) => {
                write!(f, "protocol version {v}, expected {PROTOCOL_VERSION}")
            }
            DecodeError::Malformed => write!(f, "malformed message"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Version byte + postcard.
pub fn encode<M: Serialize>(msg: &M) -> Vec<u8> {
    let mut out = vec![PROTOCOL_VERSION];
    // Serializing these types into a Vec cannot fail (no maps with non-string keys, no
    // unsupported types); an error here is a bug, so fall back to an empty payload that the
    // receiver rejects as malformed.
    out.extend(postcard::to_allocvec(msg).unwrap_or_default());
    out
}

/// Inverse of [`encode`].
pub fn decode<'a, M: Deserialize<'a>>(bytes: &'a [u8]) -> Result<M, DecodeError> {
    let (&v, rest) = bytes.split_first().ok_or(DecodeError::Empty)?;
    if v != PROTOCOL_VERSION {
        return Err(DecodeError::Version(v));
    }
    postcard::from_bytes(rest).map_err(|_| DecodeError::Malformed)
}

/// Encode an `Inputs` message with as many ticks of `inputs` (oldest first) as fit a
/// datagram. Returns the bytes and how many ticks went in (always ≥ 1 if any).
pub fn encode_inputs(
    first: u64,
    slots: &[PlayerId],
    inputs: &[Vec<PlayerInput>],
    have_frames: u64,
) -> (Vec<u8>, usize) {
    fit(inputs.len(), |n| {
        encode(&ClientMsg::Inputs {
            first,
            slots: slots.to_vec(),
            inputs: inputs[..n].to_vec(),
            have_frames,
        })
    })
}

/// Encode a `Frames` message with as many of `frames` (oldest first) as fit a datagram.
pub fn encode_frames(first: u64, frames: &[TickInput], consumed: u64) -> (Vec<u8>, usize) {
    fit(frames.len(), |n| {
        encode(&HostMsg::Frames {
            first,
            frames: frames[..n].iter().map(|f| f.players.clone()).collect(),
            consumed,
        })
    })
}

/// Largest `n ≤ len` whose encoding fits [`MAX_DATAGRAM`] (at least 1 when `len > 0`, so an
/// oversize single item surfaces as a transport error instead of a silent stall). Binary
/// search: about log2(len) encodes when the whole run doesn't fit.
fn fit(len: usize, enc: impl Fn(usize) -> Vec<u8>) -> (Vec<u8>, usize) {
    let all = enc(len);
    if all.len() <= MAX_DATAGRAM || len <= 1 {
        return (all, len);
    }
    // Invariant: `lo` fits (or is 1), `hi` doesn't.
    let (mut lo, mut hi) = (1, len);
    let mut best = enc(1);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        let b = enc(mid);
        if b.len() <= MAX_DATAGRAM {
            lo = mid;
            best = b;
        } else {
            hi = mid;
        }
    }
    (best, lo)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_proto::{Buttons, Command, IVec2};

    #[test]
    fn round_trips_and_checks_version() {
        let msgs = [
            ClientMsg::Inputs {
                first: 5,
                slots: vec![PlayerId(0), PlayerId(2)],
                inputs: vec![vec![PlayerInput::EMPTY; 2]; 3],
                have_frames: 4,
            },
            ClientMsg::Checksum {
                tick: 30,
                value: u128::MAX - 7,
            },
            ClientMsg::Ping { nonce: 9 },
        ];
        for m in msgs {
            assert_eq!(decode::<ClientMsg>(&encode(&m)), Ok(m));
        }
        let mut bytes = encode(&HostMsg::Pong { nonce: 1 });
        bytes[0] = PROTOCOL_VERSION + 1;
        assert_eq!(
            decode::<HostMsg>(&bytes),
            Err(DecodeError::Version(PROTOCOL_VERSION + 1))
        );
        assert_eq!(decode::<HostMsg>(&[]), Err(DecodeError::Empty));
        assert_eq!(
            decode::<HostMsg>(&[PROTOCOL_VERSION, 200]),
            Err(DecodeError::Malformed)
        );
    }

    #[test]
    fn trimming_keeps_the_oldest_and_fits() {
        let fat = PlayerInput {
            buttons: Buttons::all(),
            command: Some(Command::Target {
                at: IVec2::new(-123_456, 987_654),
            }),
        };
        let slots = [PlayerId(1)];
        let inputs = vec![vec![fat]; 500];
        let (bytes, n) = encode_inputs(1_000_000, &slots, &inputs, 999_999);
        assert!(bytes.len() <= MAX_DATAGRAM, "{}", bytes.len());
        assert!(n > 20 && n < 500, "{n}");
        // One more would not fit (raw encode: `encode_inputs` itself would trim it).
        let more = encode(&ClientMsg::Inputs {
            first: 1_000_000,
            slots: slots.to_vec(),
            inputs: inputs[..n + 1].to_vec(),
            have_frames: 999_999,
        });
        assert!(more.len() > MAX_DATAGRAM);
        let ClientMsg::Inputs {
            first, inputs: got, ..
        } = decode(&bytes).unwrap()
        else {
            panic!()
        };
        assert_eq!((first, got.len()), (1_000_000, n));

        let frames: Vec<TickInput> = (0..300).map(|t| TickInput::empty(t, 8)).collect();
        let (bytes, n) = encode_frames(0, &frames, 0);
        assert!(
            bytes.len() <= MAX_DATAGRAM && n >= 32,
            "{} {n}",
            bytes.len()
        );
    }
}
