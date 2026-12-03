//! Transport, lockstep driver, session state machine (CLAUDE.md §12).
//!
//! Deterministic lockstep with input delay (§12.1):
//!
//! - [`transport`]: the [`Transport`] trait (reliable + unreliable channels), implemented by
//!   [`memory`] for host-and-play and by the QUIC transport (#48).
//! - [`wire`]: the messages clients and the host exchange, with resend-until-consumed
//!   redundancy.
//! - [`client`]: [`LockstepClient`], which sends local input `delay` ticks ahead, steps a
//!   [`LockstepSim`] only on authoritative frames, reports checksums and measures RTT.
//! - [`host`]: [`LockstepHost`], which stamps every player's inputs into frames. It is a pure
//!   state machine; the tokio authority loop around it is `tt-server` (#47).
//! - [`delay`]: input-delay auto-tuning from RTT (2–8 ticks).
//! - [`checksum`]: per-tick checksum comparison and desync detection (§3.4).
//! - `quic`: the network [`Transport`], and `relay`: a UDP relay for hosts behind NAT. Both
//!   are behind the default `quic` feature, which the browser build turns off (#368).
//! - [`rtccode`]: copy-paste signalling codes for browser-to-browser play, and `webrtc`:
//!   the browser's WebRTC data-channel [`Transport`] (wasm32, the `webrtc` feature, #401).
//! - `wtweb`: the browser's WebTransport client, joining a native host (wasm32, the
//!   `webtransport-web` feature, #399).
//! - [`session`]: the session state machine before lockstep (§12.5), client side, and
//!   [`manifest`]: per-item content hashes, so a content mismatch comes with a diff.
//!
//! Neither side reads a clock: callers pass `now_ms`, and the host's caller decides when a
//! late player's tick is closed anyway. That keeps both halves unit-testable without a
//! network or a runtime.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod checksum;
pub mod client;
pub mod delay;
pub mod host;
pub mod manifest;
pub mod memory;
#[cfg(feature = "quic")]
pub mod quic;
#[cfg(feature = "quic")]
pub mod relay;
pub mod rtccode;
pub mod session;
#[cfg(any(feature = "quic", feature = "webtransport"))]
pub mod threaded;
pub mod transport;
#[cfg(all(feature = "webrtc", target_arch = "wasm32"))]
pub mod webrtc;
#[cfg(feature = "webtransport")]
pub mod webtransport;
pub mod wire;
pub mod wtcode;
#[cfg(all(feature = "webtransport-web", target_arch = "wasm32"))]
pub mod wtweb;

pub use checksum::{ChecksumBook, Desync};
pub use client::{ClientConfig, LockstepClient, LockstepSim, NetError, WorldSim};
pub use delay::DelayTuner;
pub use host::LockstepHost;
pub use manifest::{Manifest, ManifestDiff};
pub use memory::{memory_network, Delayed, Lossy, MemoryEndpoint, VirtualClock};
#[cfg(feature = "quic")]
pub use quic::{LobbyCode, QuicEndpoint, QuicError};
#[cfg(feature = "quic")]
pub use relay::Relay;
pub use rtccode::RtcCode;
pub use session::{Assigned, Phase, Reject, SessionClient, SessionEvent};
pub use transport::{
    Channel, Mux, Packet, PeerId, PeerIds, Transport, TransportError, MAX_DATAGRAM,
};
#[cfg(all(feature = "webrtc", target_arch = "wasm32"))]
pub use webrtc::RtcEndpoint;
#[cfg(feature = "webtransport")]
pub use webtransport::{WtEndpoint, WtError};
pub use wtcode::WtLobbyCode;
#[cfg(all(feature = "webtransport-web", target_arch = "wasm32"))]
pub use wtweb::WtWebClient;
