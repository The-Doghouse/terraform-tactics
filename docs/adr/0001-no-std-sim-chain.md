# ADR 0001 — The deterministic crate chain is `no_std + alloc`

**Status:** accepted · **Issue:** #1

## Context
CLAUDE.md §1/§3 require `tt-sim` to be a pure function: no clock, no filesystem, no OS RNG,
no `HashMap` iteration. §2 asks that `tt-sim` build with `--no-default-features` on a target
with no OS, as a purity test. `wasm32-unknown-unknown` alone is a weak test: it ships a
stubbed `std`, so `std::time::Instant` or `std::collections::HashMap` still compile.

## Decision
`tt-fixed`, `tt-rng`, `tt-proto`, `tt-terrain`, `tt-mapgen`, `tt-content` and `tt-sim` are
`#![cfg_attr(not(feature = "std"), no_std)]` with `extern crate alloc`. Each has a default
`std` feature that forwards to its internal deps' `std`. Workspace dependency entries for these
crates set `default-features = false`; std-side crates opt back in with `features = ["std"]`.

CI builds `tt-sim --no-default-features --target wasm32-unknown-unknown`, which makes
`std::fs`, `std::time`, `std::thread` and `HashMap` compile errors on the sim path.

`std`-only functionality (e.g. RON file loading in `tt-content`) lives behind the `std` feature.
External deps of these crates must be `no_std`-capable (`default-features = false`).
`cargo xtask check-deps` additionally denies a list of impure crates (wgpu, tokio, rand, libm, …).

## Consequences
- Use `alloc::vec::Vec`, `alloc::collections::BTreeMap`, `core::*` in sim crates.
- Some ecosystem crates are unusable on the sim path; that is the point.
- Tests may use `std` freely (`#[cfg(test)]` builds with the default feature).
