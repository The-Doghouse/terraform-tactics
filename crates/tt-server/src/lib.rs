//! Headless host: lockstep authority and the OpenAPI service.
//!
//! - [`lobby`]: lobbies and live matches the HTTP service runs (§13.2).
//! - [`api`]: the HTTP content and lobby service (§13): conventions, `/health`, `/version`.
//! - [`authority`]: [`Authority`], the host's lockstep loop around `tt_net::LockstepHost`,
//!   and [`spawn`], which runs it on tokio for host-and-play (§12.2).
//! - [`session`]: [`Session`], the host side of the session state machine (§12.5): content
//!   handshake with diffs, map-gen agreement, countdown, then the authority.
//! - [`soak`]: an all-AI match through the full netcode stack, pumped as fast as the sim runs
//!   (`tt-server --headless`, §17).
//!
//! Features: `net` (default) adds [`spawn`]'s tokio thread and QUIC; `api` (default) adds
//! [`api`] and [`lobby`]. Without them the authority, session and soak build for
//! `wasm32-unknown-unknown`, which the browser build pumps inline (#368).
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

#[cfg(feature = "api")]
pub mod api;
pub mod authority;
#[cfg(feature = "api")]
pub mod balance;
#[cfg(feature = "api")]
pub mod lobby;
pub mod session;
pub mod soak;

#[cfg(feature = "net")]
pub use authority::{spawn, HostHandle};
pub use authority::{Authority, AuthorityConfig, AuthorityStats, HostLoop, LateJoin};
pub use session::{PeerState, Session, SessionConfig};
