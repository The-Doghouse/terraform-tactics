//! RNG sub-stream domains (CLAUDE.md §3.3).
//!
//! Each system draws from its own stream, `world.rng.stream(DOMAIN)` or `fork(DOMAIN)`, so
//! adding draws in one system never shifts another. Domain values are the FNV-1a-64 hash of
//! the constant's name, so they are stable, collision-checked (see test), and self-describing.
//!
//! **Never change or reuse a value**: that changes the simulation. Add new domains at the end.

/// FNV-1a 64 of a string, usable in `const` context.
pub const fn domain(name: &str) -> u64 {
    let b = name.as_bytes();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < b.len() {
        h = (h ^ b[i] as u64).wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    h
}

/// Turn order / worm selection.
pub const TURN_ORDER: u64 = domain("turn_order");
/// Wind re-rolls and drift.
pub const WIND: u64 = domain("wind");
/// Weapon spread / aim jitter.
pub const WEAPON_SPREAD: u64 = domain("weapon_spread");
/// Cluster/fragment scatter.
pub const CLUSTER: u64 = domain("cluster");
/// Mine fuses and duds.
pub const MINES: u64 = domain("mines");
/// Crate drops: timing, position, contents.
pub const CRATES: u64 = domain("crates");
/// Environmental event scheduling and parameters.
pub const ENVIRONMENT: u64 = domain("environment");
/// Gameplay-relevant debris (falling terrain, not cosmetic particles).
pub const DEBRIS: u64 = domain("debris");
/// Speech cue selection (gameplay-visible, therefore deterministic).
pub const SPEECH: u64 = domain("speech");
/// Sudden death.
pub const SUDDEN_DEATH: u64 = domain("sudden_death");
/// Flame scatter (`Burn`).
pub const FIRE: u64 = domain("fire");
/// Which worm plays (`worm_select: Random`).
pub const WORM_SELECT: u64 = domain("worm_select");
/// Crafting: salvage drops (ADR 0005). Seeded once into `CraftState::rng`.
pub const SALVAGE: u64 = domain("salvage");

/// Loot caches placed at setup (#694).
pub const CACHES: u64 = domain("caches");
/// Dealing leader cards (#715).
pub const LEADERS: u64 = domain("leaders");
/// Dealing the weapon draft's pool (#716).
pub const DRAFT: u64 = domain("draft");
/// Placing warp pipes (#717).
pub const PIPES: u64 = domain("pipes");
/// Planting trees (#718).
pub const TREES: u64 = domain("trees");

/// Every domain, for the uniqueness test. Keep in sync.
pub const ALL: &[(&str, u64)] = &[
    ("turn_order", TURN_ORDER),
    ("wind", WIND),
    ("weapon_spread", WEAPON_SPREAD),
    ("cluster", CLUSTER),
    ("mines", MINES),
    ("crates", CRATES),
    ("environment", ENVIRONMENT),
    ("debris", DEBRIS),
    ("speech", SPEECH),
    ("sudden_death", SUDDEN_DEATH),
    ("fire", FIRE),
    ("worm_select", WORM_SELECT),
    ("salvage", SALVAGE),
    ("caches", CACHES),
    ("leaders", LEADERS),
    ("draft", DRAFT),
    ("pipes", PIPES),
    ("trees", TREES),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_and_named() {
        for (i, (name, v)) in ALL.iter().enumerate() {
            assert_eq!(domain(name), *v, "{name}");
            for (other, w) in &ALL[i + 1..] {
                assert_ne!(v, w, "{name} collides with {other}");
            }
        }
    }
}
