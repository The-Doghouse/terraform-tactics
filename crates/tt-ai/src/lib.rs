//! AI players (CLAUDE.md §9.4).
//!
//! The AI is a **client**: it reads the [`World`](tt_sim::World) and produces
//! [`PlayerInput`](tt_proto::PlayerInput)s like a human, so the sim stays pure and the same
//! code drives AI slots on a host, AI takeover and headless soak tests.
//!
//! Each time its worm may aim, an [`AiPlayer`] plans one shot:
//! 1. **Candidates** ([`search::candidates`]): every usable weapon it understands, over a grid
//!    of facings × aim angles × charge powers, plus cursor strikes on each enemy.
//! 2. **Reduced-fidelity filter** ([`search::estimate`]): each projectile is integrated in
//!    fixed point against the terrain only (gravity, wind, drag), and scored by how close it
//!    lands to enemies and to friends. Hitscan rays are cast. The best `keep` survive.
//! 3. **Forward model** ([`search::simulate`]): the survivors are played on a **cloned
//!    world** with the real sim until the shot settles, and scored by the health it actually
//!    takes off enemies minus what it costs its own team. Bounces, knockback, drowning and
//!    terrain collapse all count, and the AI improves whenever the sim does.
//! 4. **Pick** ([`search::choose`]): softmax over scores at the difficulty's temperature.
//! 5. **Error** ([`Profile`]): aim and power are nudged by the difficulty's error, and the
//!    plan is executed over the following ticks with human-ish reaction delays.
//!
//! **Moving first.** Before shooting, once a turn, tiers 3+ may walk to a better spot
//! ([`AiPlayer::better_spot`]). Tiers 4–5 also fly there with a jetpack when walking can't
//! reach it, or teleport when nothing can be hit from here ([`moves`]).
//!
//! **Budget.** Thinking is bounded by *forward-simulated ticks* ([`Profile::sim_budget`]),
//! not wall time, so an AI's choices are a pure function of the world and its seed:
//! reproducible in tests and soak runs. Hosts that must respect `scheme.ai_think_ms` pass a
//! deadline check to [`AiPlayer::with_deadline`], which can only cut the search short.
//!
//! Everything is fixed point; no floats (`clippy::float_arithmetic` is denied).
#![forbid(unsafe_code)]
#![deny(clippy::float_arithmetic)]
#![warn(missing_docs)]

pub mod moves;
pub mod player;
pub mod profile;
pub mod search;
pub mod shot;

pub use player::{craft_choice, AiPlayer};
pub use profile::{Pacing, Profile};
pub use shot::{Shot, Step};
