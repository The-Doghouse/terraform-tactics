# Behaviour nodes: how weapons are built, and how to add a node

A weapon (`content/weapons/*.ron`) is a composition of four node kinds (AGENTS.md §7.2).
The schema lives in `tt_content::weapon`, and the sim walks it in two places:

| Node | Where the sim handles it |
| --- | --- |
| `LaunchKind` — how it leaves the worm | `tt_sim::firing::fire`, one arm per kind |
| `ImpactBehaviour` — what a launched body does on contact | `tt_sim::projectile::step_one` |
| `EffectSpec` — what happens where it lands, in list order | `tt_sim::effects::apply`, one arm per effect |
| `AimMode` — how the player aims | `tt_sim::firing::step` (`Target` command for cursors) |

Every launch and impact ends in `effects::run(world, content, &EffectCtx, at)`. `EffectCtx`
carries the weapon, the credited worm (`owner`), the unit shot direction (`dir`), and a worm
the effects skip (`immune`, which melee uses for the attacker).

## What exists

- **Launch:** `Projectile`, `Hitscan` (with `pierce`), `Melee`, `Placed`, `AirStrike`, `Utility`,
  `Dash` (self-sacrificing worm body).
  `Summon` and `VehicleEntry` are stubs: the shot is spent and nothing happens.
- **Impact:** `Detonate`, `Bounce`, `Stick`, `Dig`, `Cluster`, `Pierce`, `Smash`, `Walk`,
  `Ricochet` (reflects at full speed off terrain `count` times).
- **Effect:** `Explosion`, `Cluster`, `Push`, `Teleport`, `Heal` (also cures poison),
  `TerrainPaint`, `Drill`, `SpawnEntity` (mines and barrels, with a blast weapon), `Burn`
  (flames, `tt_sim::fires`), `Poison`, `Freeze`, `Beam` (instant line damage),
  `SpawnWeather` (starts a `content/effects` event at once), `CrateSpy`, `Shield` (team
  damage multiplier for some turns) and `Homing` (which steers in flight and does nothing
  on landing), `Revive`, `Rally`, `Cloud` (a drifting gas cloud), `Attract` (a gravity
  well) and `Buff` (a laser sight or quick feet for the turn; the hazards live in
  `tt_sim::hazards`). A `Utility` with `endsTurn: false` is an instant action rather than a shot
  (AGENTS.md §7.1). They load
  with a validator **warning** and do nothing in the sim.
- **Aim:** `Angular`, `DirectionOnly`, `None`. `FreeCursor` fires on the `Target` command.
  `Trajectory` records the target for homing, then fires as usual.

## Adding a node (example: a new effect `Shrink`)

1. **Schema** (`crates/tt-content/src/weapon.rs`):
   - Add the variant with a spec struct generic over `N`
     (`Shrink(ShrinkSpec<N>)`). Use `#[serde(rename_all = "camelCase")]` and give
     snake_case aliases for multi-word fields.
   - Add an arm in `EffectSpec::map` that maps **every** decimal field with its path. This
     one function drives both `resolve` (f64 → Fx) and the validator's finiteness sweep,
     so a field left out here is never range-checked or converted.
   - Add the name to `EffectSpec::kind`. If the sim doesn't run it yet, also add it to
     `EffectSpec::is_stub`.
2. **Validation** (`crates/tt-content/src/validate.rs`, `validate_weapon`): range-check
   each field with its JSON path. The HTTP API and the editors use this same validator.
3. **Sim** (`crates/tt-sim/src/effects.rs`, `apply`): add one arm that calls a handler.
   Iterate worms in index order. Use `world.rng.fork(rng_domains::…)` for randomness, with
   a new domain constant if needed. Emit `SimEvent`s for anything presentation needs. No
   floats.
4. **Tests:** an `effects.rs` test using an inline-RON weapon (see the `content(&[...])`
   helper), plus a case in the content `every_node` test.
5. **Sim change:** bump `SIM_VERSION`, and re-bless replays if the state layout or shipped
   behaviour changed (AGENTS.md §19).

A new **launch kind** goes in `LaunchKind` + `LaunchKind::map` + `validate_weapon` +
`firing::fire`. If it spawns bodies, return them from `LaunchKind::projectile_spec` so
flight, sprites and impacts work automatically.

A new **impact** goes in `ImpactBehaviour` + `ProjectileSpec::map` + the `projectile`
helper in `validate.rs` + the contact `match` in `projectile::step_one`. Per-body state
it needs (like `Projectile::dug`) is a new field on `Projectile` and therefore a
`SIM_VERSION` bump.

Never special-case a weapon id in the sim (AGENTS.md §19). If two weapons need different
behaviour, that difference is a node or a field.
