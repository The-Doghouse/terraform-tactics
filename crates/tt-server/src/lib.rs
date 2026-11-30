//! Headless host: lockstep authority and the OpenAPI service.
//!
//! - [`api`]: the HTTP content and lobby service (§13): conventions, `/health`, `/version`.
//! - [`authority`]: [`Authority`], the host's lockstep loop around `tt_net::LockstepHost`,
//!   and [`spawn`], which runs it on tokio for host-and-play (§12.2).
//! - [`session`]: [`Session`], the host side of the session state machine (§12.5): content
//!   handshake with diffs, map-gen agreement, countdown, then the authority.
//! - [`soak`]: an all-AI match through the full netcode stack, pumped as fast as the sim runs
//!   (`tt-server --headless`, §17).
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod api;
pub mod authority;
pub mod session;
pub mod soak;

pub use authority::{
    spawn, Authority, AuthorityConfig, AuthorityStats, HostHandle, HostLoop, LateJoin,
};
pub use session::{PeerState, Session, SessionConfig};

// Pre-wired dependency edges (CLAUDE.md §2). Remove a line once the crate is used for real.
use tt_mapgen as _;
