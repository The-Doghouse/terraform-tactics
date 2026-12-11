# AGENTS.md — Project **Terraform Tactics** (working title)

A turn-based artillery game in the classic tradition of the genre:
deformable 2D terrain, a huge weapon roster, teams of walking critters, wind, crates,
vehicles, and a scheme editor deep enough to be a second game.

This file is the contract for any agent (human or model) working in this repo.
**Read it fully before writing code**, and follow §20 to claim work before you start —
several agents work this repo at once. If a change contradicts this document, update this
document in the same change.

---

## 0. TL;DR for an agent starting cold

| Question | Answer |
| --- | --- |
| Language | Rust 2021, stable toolchain pinned in `rust-toolchain.toml` |
| Renderer | `wgpu` (Vulkan / Metal / DX12 / GL / WebGPU) |
| Windowing | `winit` |
| UI | Custom immediate-mode HUD on top of `egui` for tool/debug/menus |
| Simulation | Hand-rolled deterministic fixed-point sim. **No ECS framework in the sim.** |
| Netcode | Deterministic lockstep, input-delayed, turn-gated; host-and-play |
| Content API | `axum` + `utoipa` → OpenAPI 3.1, codegen'd clients |
| Content format | RON on disk, JSON over the wire, same `serde` types |
| Determinism | Non-negotiable. See §3. Any `f32` in `sim-core` is a bug. |
| Build | `cargo xtask` for anything beyond `cargo build` |
| Coordination | GitHub issues via `gh`. **Start every session at §20** — claim an issue before writing code. |
| Direction | `docs/direction.md`: where the owner wants the look, sound and feel to go |

Golden rule: **the simulation is a pure function.**
`fn step(state: &State, inputs: &Inputs) -> State` — no clock, no RNG source outside the
state, no filesystem, no GPU, no allocations whose count depends on pointer values.

### Cold start (every session, new or resumed)

1. Read `docs/direction.md` for the owner's standing direction (a "remastered" look, one
   coherent vibe across art, music and animation, quiet atmosphere) and what not to do.
2. See where things stand: `git log --oneline -15` and the open issues (§20.2). Issues
   labelled `status:in-progress` are someone else's.
3. Look at the game before changing anything a player sees or hears: render the review
   screenshots (`docs/direction.md`, "Reviewing"), and again after.
4. When the owner gives new direction, record it in `docs/direction.md` in the same session,
   and open issues for the work it implies.

---

## 1. Design pillars

1. **Deterministic first.** Replays, netcode, AI search, and test fixtures all fall out of
   determinism for free. Everything else is negotiable; this is not.
2. **Data-driven everything.** Weapons, maps, schemes, vehicles, and environmental events
   are data, not code. A new weapon should be a file + (occasionally) one new behaviour
   node, never a new `match` arm in ten places.
3. **The terrain is the main character.** Destruction must feel chunky, readable, and
   physically honest at 60 Hz even with tens of thousands of pixels changing per frame.
4. **Local and online are the same code path.** Host-and-play runs a real server in-process.
   There is no "singleplayer mode" that bypasses the netcode.
5. **Configurability is a feature, not an escape hatch.** The scheme editor is a first-class
   screen with the same validation rules as the HTTP API.
6. **Readable at a glance.** Health bars, wind, timers, and weapon state must be legible in
   a screenshot. Keyboard-only play must be fully viable.
7. **One game, many looks.** The player picks a graphics style (classic, 8-bit, vector,
   flat, monochrome; §10.5) and can switch at any time. A style is purely presentation:
   it never changes what happens, and every style keeps pillar 6.

### Non-goals (v1)

- 3D, or 2.5D terrain.
- Mod scripting in a VM (Lua/WASM). Hook points are reserved (§9.5) but not shipped.
- Mobile touch controls. Keyboard + mouse + gamepad only.
- Dedicated-server matchmaking at scale. One relay, one lobby list, no skill rating.

---

## 2. Repository layout

A single Cargo workspace. Crates are small and acyclic; the dependency arrows below are
enforced in CI by `cargo xtask check-deps`.

```
terraform-tactics/
├── Cargo.toml                  # workspace
├── rust-toolchain.toml
├── AGENTS.md                   # this file
├── crates/
│   ├── tt-fixed/               # Q32.32 fixed-point scalar, vector, trig tables
│   ├── tt-rng/                 # PCG64 + deterministic distributions
│   ├── tt-proto/               # serde types shared by sim, API, and net. No logic.
│   ├── tt-terrain/             # material grid, destruction, collision queries, meshing
│   ├── tt-mapgen/              # map generators, one module per map type
│   ├── tt-sim/                 # THE simulation. Pure. No I/O, no wgpu, no tokio.
│   ├── tt-content/             # load/validate/index RON content into sim-ready tables
│   ├── tt-ai/                  # AI players; consumes tt-sim as a pure forward model
│   ├── tt-net/                 # transport, lockstep driver, session state machine
│   ├── tt-server/              # headless host: lockstep authority + OpenAPI service
│   ├── tt-render/              # wgpu renderer, passes, pipelines, sprite/particle batching
│   ├── tt-ui/                  # HUD overlays, menus, scheme editor, egui integration
│   ├── tt-audio/               # kira-backed mixer, event-driven from sim events
│   ├── tt-app/                 # the binary: winit loop, wiring, host-and-play
│   └── tt-replay/              # replay container read/write, verification harness
├── content/                    # shipped game data (RON)
│   ├── weapons/ · vehicles/ · schemes/ · maps/ · effects/ · teams/ · themes/
│   ├── salvage/ · recipes/     # crafting (ADR 0005)
├── assets/                     # textures, atlases, audio, fonts (git-lfs); placeholders: `cargo xtask assets`
├── xtask/                      # build tooling, codegen, asset pipeline, fuzz drivers
├── web/                        # the browser build's page and download budget (#374)
└── docs/                       # ADRs, openapi.json (generated), protocol spec
```

Dependency direction (nothing may point left):

```
tt-fixed ─┬─ tt-rng ─┐
          ├─ tt-proto ┼─ tt-terrain ─ tt-mapgen ─┐
          └───────────┘                           ├─ tt-sim ─┬─ tt-ai
                                   tt-content ────┘           ├─ tt-net ── tt-server
                                                              ├─ tt-replay
                                                              └─ tt-render ─ tt-ui ─ tt-app
```

`tt-sim` must compile with `--no-default-features` on a target with no OS. CI builds it for
`wasm32-unknown-unknown` purely as a purity test.

The diagram is a summary. The **authoritative** edge list is `ALLOWED` in
`xtask/src/main.rs` (it also permits, e.g., `tt-server → tt-ai` for AI takeover,
`tt-audio → tt-proto` for `SimEvent`, `tt-render → tt-content` for weapon presentation,
`tt-ai → tt-mapgen` for `ReachField`, and `tt-ui → tt-mapgen` for the map editor); change both
together. `check-deps` also rejects impure crates (wgpu, tokio, rand, libm, …) anywhere in the
resolved graph of the deterministic crates (`PURE`, #191), except `NOT_IN_SIM` edges the sim
build never compiles (`tt-content → ron`, and `utoipa` behind the `openapi` feature).

The deterministic chain (`tt-fixed`, `tt-rng`, `tt-proto`, `tt-terrain`, `tt-mapgen`,
`tt-content`, `tt-sim`) is `no_std + alloc` without its default `std` feature — see
`docs/adr/0001-no-std-sim-chain.md`. Shared external versions are listed in the root
`Cargo.toml`; add a `[workspace.dependencies]` entry when a crate first needs one.

> This file is checked in as `CLAUDE.md`; references to "AGENTS.md" mean this file.
>
> `README.md` is the player guide: how to play, every flag, schemes, settings and online play.
> `crates/tt-app/tests/readme.rs` fails if a default key or a CLI flag is missing from it,
> or if its example scheme or settings stop loading. Update it with the code.

---

## 3. Determinism contract

This section is law.

### 3.1 Numerics

- **No floating point anywhere in `tt-sim`, `tt-terrain`, `tt-mapgen`, `tt-ai`.**
  `#![deny(clippy::float_arithmetic)]` is set at the crate root of each.
- Scalars are `Fx` = Q32.32 in an `i64` (`tt-fixed::Fx`). Rationale: 32 fractional bits give
  sub-micron precision on a 4096-px map; `i64` mul/div via `i128` intermediate is cheap and
  exact on every target.
- `Fx` ops saturate rather than wrap, and saturation increments a `sim.diagnostics.saturations`
  counter which must be `0` in tests.
- Trig is table-driven: 16384-step sine LUT (stored as a quarter wave, generated by an
  integer Taylor series in `const` context), linear interpolation in fixed point; `atan2` is
  fixed-iteration branchless CORDIC. `Fx::sqrt` is an **exact** integer square root (floor of
  the true value, via `core`'s `isqrt`), so it is platform-independent by construction.
  No `libm`, and never generate tables with host floats (`f64::sin` differs across platforms).
- `tt-fixed/tests/golden.rs` pins a hash of every op's output; changing it is a sim change.
- Serialization of `Fx` is the raw `i64`, never a decimal string.

### 3.2 Ordering and iteration

- Entities live in generational arenas (`tt-sim::arena::Arena<T>`), iterated by **index
  order**, never by hash order. `HashMap` is banned in sim state; use `BTreeMap` or
  `IndexMap` with a deterministic hasher if you truly need a map.
- Collision pairs are resolved in a stable sorted order by `(entity_a.index, entity_b.index)`.
- `rayon` is permitted in the sim only for passes proven order-independent, and only behind
  `--features parallel-sim`, with a CI job asserting parallel and serial produce identical
  hashes.

### 3.3 Randomness

- One RNG per `World`, `tt-rng::Pcg64` seeded from the match seed. It is part of the state
  and therefore part of the hash.
- **Sub-streams:** derive child RNGs by `rng.stream(DOMAIN_CONST)` so adding a particle
  effect cannot shift weapon spread. Domains are `const u64` in `tt-sim::rng_domains`.
- Cosmetic randomness (particles, chatter, idle animation) uses the *presentation* RNG in
  `tt-render`, which is never part of the hash.

### 3.4 Verification

- `World::checksum() -> u128` — an FNV-1a over a canonical byte encoding of the state,
  computed every tick in debug and every 30 ticks in release.
- Lockstep peers exchange checksums; a mismatch halts the match with a desync report
  (both states dumped to `~/.terraform-tactics/desync/`).
  - Implemented in `tt_replay::desync` (#49). The host's `Desync` carries every player's
    checksum at that tick.
  - Each peer has only its own world, so each writes its own dump directory: `report.txt`,
    `replay.ttrp` (what it stepped) and `state-<label>.txt`.
  - A state file lists per-part hashes first (rng, worms, terrain, …), so comparing two
    peers' files shows which part diverged. The parts follow, printed in full.
  - The headless soak holds every client's world, so it dumps them all.
- `cargo xtask verify-replays` replays every file in `tests/replays/` and asserts the final
  checksum matches the stored one. **This runs on every PR and must stay green.**
- `tests/replays/` grows by one case per shipped bug. A desync bug is not fixed until a
  replay reproducing it exists.
- Tooling (`tt-replay` crate docs have the format):
  - `cargo xtask new-replay <name> [--ticks N --seed S --players P] [--demo | --match
    [--weapon ID] | --bot]` records a fixture. Add its line to `tests/replays/fixtures.ron`
    (a test checks; `regen-fixtures --init` infers lines for new files).
  - `cargo xtask regen-fixtures [--reason ...]` (#108) regenerates every fixture from that
    manifest, byte-identically when content is unchanged. Use it whenever `WeaponId`s shift.
  - `cargo xtask bless-replays <names|--all> --reason "..."` re-records checksums after an
    **intentional** sim change (with a `SIM_VERSION` bump; reason in the PR body). It refuses
    fixtures that record `SelectWeapon` once the content hash changed.
  - `cargo xtask verify-replay <file>` checks one replay, such as an auto-saved match.

---

## 4. Simulation core (`tt-sim`)

### 4.1 Tick model

- Fixed `TICK = 1/60 s` as `Fx`. The sim never sees wall-clock time.
- `World::step(&mut self, input: &TickInput)` advances exactly one tick.
- Render interpolates between the last two states by an alpha computed in `tt-app`.
- A turn is a wrapper state machine over ticks, not a separate clock.

### 4.2 Top-level state

`World` (`tt_sim::world`) holds the tick, the `Pcg64`, terrain, wind, environment and liquid
state, the teams, generational arenas (worms, projectiles, objects, crates, vehicles, fires),
the active worm, the turn state, the sim-facing `Rules`, an `EventQueue` (drained by presentation, not hashed) and `Diagnostics`. Ropes are
not an arena: a worm holds at most one tool (`Motion::tool`, §4.4).

Immutable content (weapon, vehicle and scheme tables) lives in `&Content`, passed to `step`
by reference. Its hash is folded into the match seed once, so peers with different content
desync immediately and loudly rather than subtly.

### 4.3 Turn state machine

```
Idle → Deploy(team) → Ready → Aim → Charge → Fire → Flight → Settle → Retreat → EndTurn
                                   ↑_________________|   (multi-shot weapons)
                      ↓ any state can fall through to Settle on timeout
EndTurn → [Reckoning] → SuddenDeathCheck → CrateDrop → EnvironmentalTick → Interlude → Deploy(next team)
```

`tt_sim::turn` (`World::turn` state, `Rules::turn` timers):
- **Settle** waits for every body to come to rest **or** a hard cap; never an unbounded
  wait. "Quiet" means every living worm grounded, no projectile in flight, no debris falling.
  Flight is capped at 60 s too (`FLIGHT_CAP_TICKS`).
- **Retreat** (scheme seconds) lets the active worm move after firing. The turn also ends
  early when the active worm is hurt or at most one team is left.
- **Draft** (#716, §14.3) comes before the first Deploy when the scheme drafts weapons.
- **Ready** (#263) is the hand-over: the clock waits for the player's first button or command
  (applied as ordinary input) or `match.readyTimeS` (default 5 s). The worm can't move
  meanwhile; the AI taps FINE to skip it.
- **Interlude** (#342) is the pause between turns (`match.turnGapS`: 2 s, `pro` 1 s,
  `beginner` 3 s) while the outcome shows; a decided match skips it.
  `World::next_living_team` names who plays next. Scheme-less matches skip Ready and
  Interlude.
- Hot-seat, AI and remote players all feed the same `TickInput`.
- `World::setup_match` shuffles spawn points on the `TURN_ORDER` stream, then
  `turn::spread_points` (#172) picks them at least 150 px apart, relaxing by ⅛ until every
  worm fits, dealing worms to teams round-robin. Weapons enter Flight via
  `turn::fired(world, more_shots)`.
- **Reckoning** (#519, `tt_sim::reckoning`, `misc.deferredDeath`): a mole whose health runs
  out is *doomed* (`Worm::doom`, the source that did it), not killed. It stays physical: the
  killing blow throws it like any hit, later blasts, pushes and ropes move it, the sea or
  leaving the map kills it at once (no blast); it takes no more damage and plays no turns.
  `Worm::is_alive` means in the game (not dead, not doomed: turns, team survival, targets,
  heals, pickups); `is_present` means in the world (blasts, projectile and ray hits, mines,
  rope knocks). After the turn settles, `EndTurn` enters `Reckoning` while any doomed mole
  is left: the camera visits each in worm index order for `BEAT_TICKS` (0.6 s), it dies
  (`Died` with the original source, so kills are credited) and goes off with the
  `death_blast` weapon (25 HP, 30 px, a 20 px crater), then the world settles. Moles doomed
  by a death blast join the queue (chain reactions); each dies once. Off (`beginner`,
  `artillery`, scheme-less matches), moles die the moment their health runs out. A doomed
  mole is x-eyed and shaking, fizzing sparks and smoke off its head (`rig::Frame::doomed`;
  pixel8 shows `worm/die/0`), and its plate ends on a skull once the tally (§11.2) reaches 0.
- **Sudden death** (`tt_sim::sudden_death`) starts after `trigger_turn` turns or
  `round_time_limit_min` minutes of match ticks (the round: 20 min in `beginner`, 15 by
  default, 12 `artillery`, 10 `pro`, 8 `survivor`; the turn count is a backstop),
  telegraphed three turns ahead. The HUD counts the round down (#647,
  `scene::RoundClock`). `HealthTo1`
  drops every worm to 1 HP, `Doomsday` starts the `doomsday` event each turn, `Storm`
  (#695, `intermediate`) closes in from both sides `storm_px_per_turn` px a turn (at
  least ⅛ of the map's width, stopping with `STORM_EYE_PX` clear; `TurnState::storm`),
  hurting every living mole in it 15 HP × the storm's turn at each turn's end, `Collapse`
  (#711, `forts`, the `crumbling_earth` modifier) turns the destructible ground within
  `collapse_px_per_turn` px more of the sea each turn (at least 8; `TurnState::collapse`)
  to sand and wakes it, so open faces pour into the sea and buried sand follows once
  what's over it goes (`SimEvent::Crumbled`: a sandy haze along the coast, a rumble, a
  shake, "The ground crumbles"), and in every mode the sea then rises
  `water_rise_px_per_turn` px per turn. The storm is drawn as a
  dark wall of churning cloud, lit by lightning, with a cold edge and driving rain
  (`SceneState::draw_storm`; `cargo run -p tt-render --example storm_gallery`).
- **Acts** (#695): a match is three acts, thirds of the way to sudden death by round time
  (else turns; `RoundClock::act`, `TurnSnap::act`). The round clock leads with the act
  (I, II, III) and a new act gets a banner and the `ui/warning` sting
  (`HudState::watch_act`). Schemes escalate by act through `crates.tiers`,
  `environment.ramp` and `crates.underdog` (§8.3, §9.1). `tt-server --balance` reports how
  often the team ahead at mid-match wins (target ≤ 75%, `maxLeaderWins`) and the most turns
  played past sudden death.

### 4.4 Worm physics

Worms are a bespoke character controller, not rigid bodies (`tt_sim::worm`):
- A worm is a disk (radius 5 px) centred on `Worm::pos`. Walking moves whole pixels,
  stepping up to `max_step_px` (7); airborne motion uses `Terrain::swept_circle`. Contacts
  within 60° of up land it; steeper ones slide it.
- Walking (#488) eases in over `WALK_RAMP_TICKS` (8) to `walk_speed` (0.9 px/tick), so a
  tap nudges a pixel or two; the first tap the other way only turns the worm. A careful step
  (Shift) never walks off a ledge. For `COYOTE_TICKS` (6) after walking off one, Jump still
  leaps as if from the edge.
- Jumps work as in Worms (#477). Jump crouches for `jump_windup_ticks` (0.45 s; ←/→ only
  turn the worm), then leaps forward on a parabola (~40 px high, ~90 long). Jump again
  while crouching leaps straight up instead (~70 px), and ←/→ steer that leap a little
  (`air_steer`, capped at `air_steer_max`). A Jump pressed up to 8 ticks before landing
  crouches on touchdown (`JUMP_BUFFER_TICKS`, #481). Back-jump is immediate. All are fixed impulses;
  the rig squats through the crouch (`PoseKind::Crouch`). Fall damage goes by the speed
  into the ground at touchdown, not the height (#574, `MovementParams::fall_damage`):
  free up to `FALL_SAFE_SPEED` (6 px/tick, what a 150 px drop reaches, about six mole
  heights and twice the high jump, #561, so jumps and hops down a step never hurt), then
  12 HP per px/tick beyond (× `physics.fallDamageScale`), capped at 30: a 200 px drop costs
  about 11 HP, 300 px the cap. Under low gravity the same drop is gentler; a slam off a fast
  rope swing hurts. `safe_drop_px` turns the speed back into a height for the AI. Entering water drowns, wherever it is: the sea runs on past the map's
  sides, so a mole thrown past an edge keeps flying and drowns where it lands in it, the
  camera's bounds stretching to follow (#584). Out of the bottom with no sea under it, or
  `OFF_MAP_MARGIN_PX` (1024) past a side, it is lost (`DamageSource::OffMap`: "flew off the
  map", no splash, no gravestone).
- A buried worm is pushed out (up, else sideways or down); a worm pinned on a wall it can't
  slide down steps ½ px off and falls.
- **Moles bump into each other** (#573, `worm::collide`, `misc.moleCollision`, default on),
  after every mole has moved, pairs in index order, only when an overlap deepens this tick:
  two on the ground, whichever moved goes back (no walking through or shoving); airborne
  ones are pushed apart along the line between them, tilted at least 30° off vertical so one
  landing on another's head slides off (turns always settle), bouncing at 0.3; one coming in
  at 2.5 px/tick or more knocks a grounded one with half its velocity (`SimEvent::Bumped`).
  Ropes, riders and the dead take no part. `World::active` is the one worm receiving input.
- **Movement tools** (#112) are `LaunchKind::Movement` weapons calling `worm::enter_tool`.
  Using one is not a shot (the turn stays in Aim). None take fall damage while active, and
  losing control drops a rope or jetpack.
  - **Rope:** a hard constraint. ←/→ swing, ↑/↓ climb, Jump lets go with momentum.
    Swinging is pumped (#499, `worm::pump`): ←/→ push along the arc, 1.3× `ROPE_SWING` at
    the bottom down to 0.4× with the line level, so pressing with the swing builds it (over
    the pivot in ~2 s) while holding one way only leans the rope. Climbing keeps angular
    momentum (up to 1.1× a tick), so climbing through the bottom speeds the swing. It
    wraps round corners and unwraps on the way back (#489, `Tool::Rope::bends`, a pivot
    stack; unwrapping also needs a clear line to the earlier pivot). Swinging into a worm at
    1.5 px/tick or more knocks it flying (`worm::rope_knock`, `SimEvent::Bumped`, no damage).
  - **Firing from tools** (#489): weapons fire from a rope, jetpack or parachute as from the
    ground; there Shift + ↑/↓ aims (at the normal rate) and plain ↑/↓ climb or thrust. The
    shooter keeps hanging, idle, through the shot's Flight and a Settle that leads to Retreat
    (`World::step`'s `hold`); a hanging turn worm doesn't stop that Settle.
  - **Bungee:** attaches as an elastic rope when the worm next leaves the ground.
  - **Jetpack:** fuel ticks, ↑ and ←/→ thrust, with per-axis speed caps (2.5 sideways, 3 up,
    4 down). Lit on the ground it stays lit and **parked** (#340): the worm walks, ↑ takes
    off, and Jump, back-jump or another weapon put it out.
  - **Parachute:** a capped fall speed with ←/→ drift. **Low gravity:**
    `TurnState::low_gravity` until the turn ends.
  - The HUD gives each tool its own hint, a status line (`TurnSnap::tool_on`) and a jetpack
    fuel gauge (#341). On a rope or jetpack, ↑/↓ don't aim.

### 4.5 Projectiles

`tt_sim::projectile`: every projectile is a 2-px disk swept against the terrain at ½-px
steps (nothing tunnels) and tested segment-vs-disk against worms; the shooter is immune for
6 ticks. Forces are gravity, wind × `wind_factor`, drag and environment (§8). Impacts are the
weapon's `ImpactBehaviour` (`Detonate`, `Bounce`, `Stick`, `Dig`, `Cluster`, `Pierce`,
`Smash`, `Walk`). Only impacts faster than 0.5 px/tick count as bounces, so rolling doesn't. Fuses
count ticks. `explode()` carves the crater, detaches islands, then applies falloff damage
(from the worm's edge) and knockback in worm index order.

**Knockback** (#487, `effects::kick_speed`, `kick_dir`, `worm::knock`), after Worms
Armageddon: a hit throws a worm in proportion to the damage it deals there
(`KNOCKBACK_PER_HP` = 1/12 px/tick per HP up to `KNOCKBACK_KNEE` = 45 HP, then with the
square root, so range grows with damage, not its square), times the weapon's `knockback`
(1.0 for most; pure pushes like the bat use `force` × 5 px/tick), times the scheme's
`physics.knockbackScale` (#574, `MovementParams::knockback_scale`, 0–5). So bursts of small hits
nudge and big blasts throw, in proportion (point blank on flat ground: cluster bomblet
~30 px, shotgun ~100, bazooka ~165, grenade ~195, dynamite ~285, thunder grenade ~380;
`knockback_table` prints them). At play zoom a mole stands about 24 px, so that's 1.4,
4, 7, 8, 12 and 16 mole heights; dynamite throws about 40% of the screen's width (#574
measured these against the classic's proportions and kept them). The throw points away from the blast, tilted up, and at
least 35° up for a standing worm. A thrown worm is `Fling::Fresh` until it touches down:
that first touch costs no fall damage (as in WA), later ones do. It then bounces (hits
faster than 1 px/tick keep 0.3 of it) and slides with 10% friction a contact, pulled down
slopes by gravity, until it is slow on ground gentler than 20°, so it can slide off ledges
and into the sea. Earthquake jolts knock the same way. Projectiles in water
or out of bounds are removed; all expire after 60 s. `World::spawn_projectile` is the entry
point. Crates, objects and flames share small-body physics in `tt_sim::body`.

### 4.6 Events

`EventQueue` carries `SimEvent`s (explosion, damage, pickup, death, splash, …). Render and
audio consume them; the sim never reads them back, so presentation stays downstream and the
headless server drops them for free. Adding an event or a field to one changes no checksum:
fixtures must verify unchanged, with no `SIM_VERSION` bump.

---

## 5. Terrain (`tt-terrain`)

### 5.1 Representation

`Terrain` is a material grid (1 byte per px, 0 = air, up to 8192 × 2400) in 128 × 128 chunks
carrying `dirty`, `empty` and `solid_count`, plus `water_level`. `MaterialId` indexes a
material table (destructible, density, friction, restitution, ice, liquid, contact damage,
tint, granular). Most queries early-out on empty or full chunks. Ids 0–15 are air, soil,
rock, bedrock, ice, snow, lava, water, girder, concrete, sand, strata, ore, wood, brick and
leaves (the palette's 16 slots are full; `terrain.wgsl`'s pattern kinds match the ids).

### 5.2 Destruction

- `carve_circle`, `carve_poly` and `paint_mask` edit materials, mark chunks dirty and return
  an `AffectedRegion`. Everything is integer-exact; the GPU never writes back.
- **Islands:** `Terrain::detach_islands(region, &DebrisConfig)` runs connected components
  (8-connected solids; liquids aren't mass) over the affected chunks plus a one-chunk halo.
  Anchors are flagged borders, the bottom row, indestructible pixels and the halo edge.
  Unanchored components become falling debris (`Terrain::step_debris`, once per tick), rigid
  bodies (#520): a blast's cut (`detach_islands_blast`, from `projectile::explode`) throws
  them away from it, lighter ones faster, tumbling the way they go. Each keeps its mask and
  a pose (centre, velocity, angle, spin); turning re-samples the mask (inverse
  nearest-neighbour with the trig tables, so no error builds), lifting ≤ 2 px to pivot
  over a corner. Touching ground on one side of its centre of mass tips it over that
  corner; held up on both sides and slow (< 1.5 px/tick), it lands, merging into air only
  and never more pixels than it has. After 240 contacts it lands where it is. Bodies sink
  below an open bottom or 256 px past a side. A body of 160+ px hitting the ground at
  6 px/tick or more **shatters** (`DebrisConfig::shatter`): Voronoi cells round 2–5 points
  picked by a hash of its serial (no RNG), each thrown a little up and out, turning; pieces
  don't shatter again, and those under 6 px are dust. Hits of 2 px/tick or more report a
  `DebrisImpact`, which `World::step` sends as `SimEvent::DebrisLanded`: a dust skirt the
  body's width in the ground's colour, rubble on a shatter, a camera kick by mass and speed,
  and `debris/thud` or `debris/shatter`. `cargo run -p tt-render --example
  rockfall_gallery` films a shelf cut loose onto a mole.
  Over `max_debris`, the largest pieces fall and the rest drop instantly, lowest first.
  In-flight debris is part of `Terrain::state_hash`.
- **Falling terrain hurts** (#520, `tt_sim::crush`, each tick before `step_debris`): a body
  falling at 2 px/tick or more whose next `LOOKAHEAD_TICKS` (5) of fall pass over a mole
  crushes it (`DamageSource::Crush`, speed × √pixels ÷ 6, at most 50 HP; a 40 × 40 slab
  at 4 px/tick ≈ 26) and throws it out by the nearer side, fast enough to clear it, then
  can't crush it again for 90 ticks (`Worm::crush_cd`). It sets off mines and barrels in its
  way, and splashes by its mass as its bottom crosses the sea's line. Shields cover it.
- Generators for floating terrain (`floating_platforms`, `sky_arena`) must anchor it (an
  indestructible core), or carving near it drops it.
- **Granular ground** (#521, `tt_terrain::grains`): sand (`materials::SAND`, the desert's
  crust) and snow pour. Materials with `granular` > 0 get `MaterialFlags::GRANULAR`
  (snow: rests at 45°) and, at 2, `LOOSE` (sand: rests at 1 in 2, about 27°).
  - The automaton runs every tick (`liquid::pour_grains`), bottom-up then left to right over
    the awake grains (`Terrain::grains`, a `BTreeSet` in the terrain's hash while non-empty),
    at most `GRAIN_BUDGET` (3072) a tick.
  - A grain makes up to `MOVES` (3) moves a tick: falling up to 2 px into air or liquid
    (sinking, the liquid rising in its place and woken), else diagonally down a side steeper
    than its repose (sand also two across and one down). Every move goes down, so every pour
    ends. A grain that moved wakes those above and beside where it was.
  - Edits wake grains: `liquid::wake_region` (craters, paints, drills), landing debris,
    settling snow, thaw and acid. A new world wakes none (`wake_liquid`), so props such as a
    snowman stand until disturbed.
  - Mapgen settles every map before judging it (`Terrain::settle_grains`, each grain moved
    on to rest, a few passes: ~80 ms on a Huge desert).
  - `SimEvent::GrainsPoured` (a sample of points) pours streams of grains and dust
    (`scene`), carves decoration off the sand, and plays `loop/pour` while it runs.
  - `cargo bench -p tt-sim --bench liquid` ≈ 0.37 ms per full-budget avalanche tick;
    `cargo run -p tt-render --example sand_gallery` films a dune taking a bazooka.

### 5.3 Collision queries

`solid_at`, `first_solid_along` (DDA) and `swept_circle`, accelerated by a per-chunk bitmask
(one bit per 8 × 8 px). Surface normals come from a 5 × 5 Sobel quantized to 64 directions,
so they're stable under tiny edits.

### 5.4 GPU upload

Dirty chunks upload as `R8Uint` tiles once per frame (`tt_render::terrain`), with an 8-bit
distance-from-edge field computed on dirty chunks only. Falling debris is stamped into the
chunks it overlaps for drawing only. `terrain.wgsl` colours by material and theme
procedurally (`pattern_color`, no atlas): the classic-family styles add brush streaks,
embedded stones, roots under the grass and grass tufts that re-grow on every upward crater
rim (#332); flat and vector keep clean silhouettes. They also light the terrain as a slab
with rounded edges (#437): the normal turns from the viewer to the edge normal across a
16 px bevel, and `relief` gives each pattern a height field (raised pebbles, rock blocks,
ice facets) that tilts it. There is a specular term per pattern (`shine`), cavity occlusion
from the SDF, and a longer cast shadow, and the backdrop darkens inside caves.
The light comes from the theme's sun side (`TerrainPalette::from_theme`, #459): edges
facing it catch a warm rim in the sun's colour (`rim`), those turned away a cool fill in
the sky's (`shade`). Soil is painted in broad strokes with a few large stones, no speckle.
Near the edge the shader reads the field averaged over a 1.5 px ring (`sd_smooth`, #652),
so the pixel grid's steps round into ramps and edges and rims read as clean curves.
Grass (#670) is placed by world x and the surface point's x, and decided by the slope
measured over ±4 px, never by the per-pixel tangent, so it can't shimmer as the view moves.
Caves have back walls (#472): air with thick rock above it (counted over 320 px straight up,
three columns averaged so an island's drips don't count) and rock on both sides and most of
eight directions shows dim stratified rock instead of the sky. Not in flat or vector.

**Scars** (#513, `tt_render::scars`): the ground remembers the fight. A `ScarMap` per
terrain (a quarter-resolution RGBA8 layer: R char, G soot, B frost, A stain; uploaded by the
dirty rectangle) is stamped from events only (`Renderer::scar`, fed each frame's events):
- **Blasts** char their rim and soot the ground around them, by `blasts::Style`: fire and
  nuclear wider and darker, ice rimes instead, acid stains.
- **Ray ends** on terrain leave bullet holes, scorch or rime, by `TracerStyle`.
- **Landed flames** (`SimEvent::FireLanded`) burn their spot.

`terrain.wgsl` paints these into the surface band of solid ground before the lighting,
broken up by noise:
- Scorched faces lose the sun's rim light and sheen.
- Burnt grass tufts go short and dark; rimed ones go white.
- Fresh craters' rims glow and flicker, cooling over 1.5–5 s (`Hot`, up to `MAX_HOT` = 16
  in a uniform).

Classic, pixel8 and mono only; flat and vector keep clean silhouettes. A replay seek
rebuilds them cold from the playback's scar log (`Playback::scars_until`, §15).
`cargo run -p tt-render --example terrain_showcase` writes `terrain_fight*.png`.

**Decoration** (#577, `tt_render::decor`): the renderer dresses the terrain once when it's
attached (or the theme changes) by scanning for floors open above and cave ceilings open
below. Each spot's piece is picked from the theme's set by the surface material, using a
hash of the spot (never an RNG), so a map is always dressed the same way:
- bushes, flowers, ferns, reeds and pebbles on meadows; cacti, dry grass and bones in the
  desert; drifts on snow; crystals on alien worlds; coral and seaweed underwater;
- mushrooms on cave floors; roots, vines, cables and icicles hanging from cave ceilings.

Pieces lie along the slope, and plants sway with the wind. A crater removes what lost its
footing (`Decor::carve`, on `TerrainCarved`), and a blast blackens what it reaches
(`scorch`). Decoration is drawn on the Back layer, behind every mole, and only what's in
view (`SceneState::view`). The art is `decor/*` in `art.rs`.

**Small juice** (#590): bullets (`Bullet`/`Burst` tracers) eject a brass casing that
bounces on the real ground and rests like a clod (`SceneState::casing_ground`, sampled in
`read_terrain`); a mole landing faster than 2 px/tick throws a low ring of dust out
sideways; a crate touching down puffs dust; walking scuffs a little dust behind the feet
every half stride; a splash throws a crown of droplets, a low spray to both sides and,
when hard, a breath of mist, all scaled by its strength.

**Debris** (#513, `tt_render::debris`): right after a carve, the ground round a crater is
what was blown out of it, so `SceneState::read_terrain` (fed each frame's events and the
world's terrain, before `on_events`) samples two rings just outside each crater for its
materials (`Ground::sample`, colours from the palette via `MatColors`), and the surface
2 r + 160 px either side.
- **Clods** (`fx/clod/<n>`, tinted, up to `MAX_CLODS` = 400) are thrown out in those
  colours, now and then grass. They bounce off that ground and walls, rest `REST_S` (4 s),
  then fade; over the sea they fall away.
- **Fine dust** takes the main material's colour too.

Without a terrain the debris falls back to the theme's tint. `blast_gallery` shows it.

---

## 6. Map generation (`tt-mapgen`)

```rust
pub trait MapGenerator: Send + Sync {
    fn id(&self) -> &'static str;                     // == MapParams::map_type
    fn name(&self) -> &'static str;
    fn params_schema(&self) -> &'static ParamSchema; // drives validation + UI + OpenAPI
    fn generate(&self, ctx: &GenContext<'_>, rng: &mut Pcg64) -> Terrain;
}
```

`MapParams` is `{ map_type, theme, size, seed, water_level, cavern, object_density, bridges,
custom }`. `custom` keys are camelCase and validated against the type's `ParamSchema`
(unknown keys, wrong types and out-of-range values are errors; absent keys take defaults).
`tt_mapgen::generate_map(&Registry, &MapParams, &MaterialTable, &Requirements)` returns
`GeneratedMap { terrain, spawn_points, stats, … }`. Generators only produce terrain; the
pipeline owns the RNG (one fork per attempt), spawn solving, validation, retries and fallback.
`cargo run -p tt-mapgen --example preview` renders a map to PNG.

### 6.1 Map types

| Type | How it's built |
| --- | --- |
| `wildlands` | the default (#469): regions of different landforms, then caves, arches, islands, ruins (below) |
| `classic_hills` | fBm ridge noise heightfield; reads `cavern` |
| `multi_island` | asymmetric flat-topped bumps `(1 − d⁸)²` from the sea bed, ridged/fBm erosion |
| `cavern` | 4-5 CA on 16 px cells, largest cave kept, unattached walls dissolved, walls worn back while over 68% solid (`cavern::open_up`, #745) (`fillPct` 0.42–0.50) |
| `tunnels` | random-walk diggers biased horizontal |
| `floating_platforms` | jittered grid of slabs, each with a bedrock core |
| `sky_arena` | a few thin wide platforms, bedrock-cored, no floor |
| `canyon` | two masses either side of a chasm with girder bridges; reads `bridges` |
| `forts` | two fortresses across a strait (#530): keeps, towers, battlements, slits, hatches, a braced balcony; reads the theme; `sides` 2 |
| `maze` | recursive backtracker braided by `braidPct`; water below the floor |
| `ice_shelf` | ice crust over snow and rock, crevasses, bergs standing on the sea bed |
| `volcano` | concave cone with a lava crater, lava basins to `lavaLevel`, half-full lava tubes |
| `imported` | a PNG mask from content (below) |

**Wildlands** (#469, `tt_mapgen::wildlands`, on the `tt_mapgen::sculpt` toolkit): a
`layout` (#475; 0 = random) sets the silhouette: a continent, an archipelago of islands
joined by sea arches over the straits, highlands rising to a central massif, a valley
between high ends spanned by an arch, or a coast whose plateau ends in a sea cliff. The
land is cut into broad regions (about one per 680 px and at least three, #674, so small
maps get straits, canyons and arches too; blended over 160 px, #663), standing at clearly
different heights,
each a landform: hills, a mesa (cliff on one
side, ramp on the other), pinnacles, terraces of jumpable steps, dunes with slip faces, a
basin, a crater field, a canyon down to the sea, or a valley under a landmark arch. They
blend at the seams and taper into the sea; a coast's plateau ends in a rounded sea cliff a
little inside the map. Then, scaled by `features` (default 0.7):
a few big underground halls (2D fBm below a 70 px crust) with stalactites and
stalagmites, cave systems (#728: two to four chambers with level floors joined by passages
a mole can jump through, opening onto a hillside by a short mouth, the lowest sometimes
holding a pool; a system with no short way out isn't dug), now and then a single cave
mouth, sea grottos eating into
the land's foot at the coasts (no winding tunnels or shafts: #663 removed the spaghetti),
undercut overhangs below every big cliff, arch windows through narrow ridges, a stone or girder
bridge over every canyon, lakes (below), floating islands with
bedrock cores, hoodoos, boulders, sea stacks and ruins. It reads the theme
(`MapGenerator::reads_theme`): snow crusts, ice lakes, icicles and ice spires in the arctic,
lava lakes and thin soil in volcanic lands, a crust of pouring sand (§5.2) and mesas in the desert, a ruined
city with girder bridges in the urban theme, crystal spires and more islands on alien
worlds.
- **Relief** (#728, `sculpt::relief`): before the features, a domain-warped 2D field
  stretched sideways (about 230 × 70 px) adds and cuts ground within up to ~45 px of the
  surface (less on terraces, dunes and basins, fading over the shores, wilder in some
  stretches), so the land folds into shelves, lips and undercuts anywhere.
  `Canvas::drop_loose` then clears whatever was left without an anchor (the bottom row or
  bedrock), of any size.
- **Landmarks and water** (#728): tall stout spires (`sculpt::spire`, pointed
  or flat-topped) on open ground, sea stacks rising from the sea bed, and lakes in every
  bowl of the land (not only basins; at most ~34 px deep, sealed, stepping stones 38 px
  apart across the wider ones). Floating islands are bigger and thicker.
- **Clean shapes** (#648). Halls come from a noise field sampled every 4 px and
  interpolated, so their outlines are smooth curves, not stamped discs.
- Before the thin features (spikes, bridges, ruins), `Canvas::smooth(3)` rounds every edge:
  a triangle filter re-thresholded at half, built materials and liquids untouched. It
  removes stair steps and pixel noise.
- `Canvas::fill_pockets` fills sealed air pockets under about 70 × 70 px.
- Last, `Canvas::drop_crumbs` removes loose ground under about 40 × 40 px that has no
  bedrock.
- **Every seed its own map** (#674): each end's shore runs its own length, islands are
  the likeliest layout, hills and pinnacles stand taller.
- **The land is earth** (#663): a deep body of soil over a rock plinth by the sea (its top
  a rolling line; rock rises under the soil only where the land is low, and steep faces
  show it under a thin cap of earth), and open sea at both ends (a coast's cliff stands
  back from the edge).
- **Epic scale** (#738, the owner's W.M.D reference): the land band runs from the sea to a
  tenth of the map's height from the top, layouts stand at about half of it, regions stray
  ±24–30%, mesas and pinnacles rise higher, and the relief folds deeper (up to ~150 px over
  380 × 120 px), so a map is a few towering, chunky masses that dwarf the moles. Shores are
  longer (a ninth to a fifth of the width) so tall land slopes into the sea rather than
  ending in a wall; canyon walls lean by their depth; landmark arches stand on the ground
  under both legs. Floating islands are few and big, spires 160–340 px, boulders few and
  lumpy, and loose ground under about 80 × 80 px is dropped.
- **Not walkable end to end** (#743, the owner): cliffs, islands and chasms are rope,
  jetpack, teleport and helicopter territory. Only one chasm or strait in four gets a
  bridge, and wildlands has no walkable-share floor (`min_reachable_fraction` 0): moles
  start spread over every area (on average the largest walkable area holds about two
  thirds of the starts, `moles_start_across_areas_no_walk_joins`).
- **Strata** (#648) are laid down before the caves are carved, so cave walls show them:
  - `materials::STRATA` bands fold through the rock under the soil, half as steep as the
    surface: shale, sandstone, blue ice, obsidian, clay and so on, by theme;
  - rock veins wander through the soil;
  - `materials::ORE` pockets sit in the rock: gold, turquoise, sapphire, ember,
    emerald or glowing crystal, by theme.
  - Both rock materials have their own patterns in `terrain.wgsl` (`strata_bands`;
    crystals that glint).

**Forts** (#530, `tt_mapgen::forts`): two headlands from the sea bed, a strait a fifth to
a quarter of the width between them (cliffs over it, beaches at the outer ends), and on
each a mirrored fort of `wall_material(theme)` (brick; ice in the arctic; concrete in the
city and on alien worlds) on levelled ground: a keep of `floors(h)` storeys (`ROOM_H` 36 px
rooms, `SLAB` 8 px floors of wood, ice or girder, a `HATCH` in each, alternating ends, so
every room is reachable by a high jump), a `TOWER` at each end two storeys taller,
crenellated roofs, a door at each foot, arrow slits in the enemy-facing tower and a girder
balcony on braces off it. No structures are added. `MapGenerator::sides` is 2: the map's
`GeneratedMap::sides` reaches `World::sides` (not hashed, like `structures`), and
`setup_match` deals each team to its side (team i to side i mod sides, spread within it;
the whole map if a side is short, `World::sided_points`). Reachability is 0 by design.

**Imported maps** (#129): `content/maps/<id>.ron` (`MapDef`) plus `<id>.png`. The std loader
maps each `#rrggbb` to a material (unknown colours are errors; transparent is air) into a
run-length `MaterialMask`, part of `Content::maps` and the content hash. The `map` param
names it; it's copied 1:1, or nearest-neighbour scaled. It makes one attempt, never falls
back, and has no reachability floor. `Content::resolve_map` turns `--map <asset id>` into
`imported`. `twin_peaks` ships as the example.

### 6.2 Generation pipeline

```
seed → base field → type-specific carve → erosion → material assignment (theme)
     → water/lava fill → grains settle (§5.2) → validation → spawn solve → structures (§6.5)
     → set pieces (§6.5) → objects (§9.3) → scenery (§9.3)
```

### 6.3 Validation

`tt_mapgen::validate`, shared with the HTTP API (`POST /maps/validate` gives the game's
verdict):
- Enough spawn points for `teams × worms`, each standable with headroom, none in liquid or
  certain death.
- Solid fraction in `[0.12, 0.75]`; sparse types lower the floor
  (`MapGenerator::min_solid_fraction`: `floating_platforms` 0.03, `sky_arena` 0.005).
- Reachability: at least 70% of spawn points in one area, else retry with a derived seed (8
  tries, then `classic_hills`). Types separated by design opt out
  (`min_reachable_fraction`: 0 for islands, platforms, sky arena, wildlands and cavern,
  #745). Only spawn points in the main area are kept. Where the floor is 0, a spawn is
  kept only if it's open to the sky instead (`reach::OpenAir`, #743: a flood of the air
  a flying mole reaches from the top and sides, on 4 px cells, liquid blocking; on an
  enclosed map the largest body of air when it outgrows the sky's), checked
  again on the final list after structures, set pieces and props, so nobody starts in a
  sealed pocket, a room a reservoir seals, or under a lake's line.
- `tt_mapgen::ReachField` (#40) is a union-find over standable ground (the preview's
  `areas=1` colours spawn points by area). Edges join what a worm
  can walk to (step ≤ 7), drop to, or jump to (≈26 px up over 64, or 60 up over 18: a
  conservative envelope of the forward and high jumps). It's undirected. Lava surfaces count as ground; water never does. Crates and the AI
  reuse it.
- `cargo xtask mapgen-sweep [--seeds N]` runs every type × size × seed on all cores; the
  nightly runs 200 seeds and fails on any fallback.

### 6.4 Themes

`content/themes/<id>.ron` (`tt_content::theme`): palette, sky gradient and parallax layers,
ambience bed, music track, particle tint and weather weights (palettes: the Painted Diorama
moodboard, #462; `BackgroundTheme::builtin` mirrors them). Themes: `grassland`, `desert`,
`arctic`, `volcanic`, `urban`, `jungle`, `alien`, `underwater`. **Theme and map type are
independent axes:** every theme works with every type, and only types whose `reads_theme`
is true (`wildlands`) shape the land by it; the theme is part of `MapParams`, so peers
agree. Only `weather` is in the content hash; the rest is presentation.
- `BackgroundTheme::from_theme` / `TerrainPalette::from_theme` convert one for the renderer;
  `scene::particle_tint` tints crater debris (dust half, smoke 30%).
- With `themeBias`, `Rules::apply_theme_bias` scales the scheme's event weights.
- `ambience: "ambience/<bed>"` names one of `tt_audio::synth::AMBIENCE_BEDS`, a synthesized
  seamless 12 s loop (#364) holding no recognisable event; its birds, calls, thumps or horns
  are spots (§16, #562); `music: "music/<track>"` names one of `tt_audio::music::TRACKS`
  (§16). A tt-app test requires every theme to name its own bed.
- `tt-app --map <type> --theme <id>` overrides the scheme's map section. The app's `dress`
  applies background, tint, ambience and music at match start, restart and replay.

### 6.5 Structures (#649)

`tt_mapgen::structures::place_structures`, after the spawn solve, for every generated map
with `object_density` > 0 (none on imported maps): about one per 1400 px of width (1–4),
on the `STRUCTURE_DOMAIN` fork of the seed, ≥ 160 px apart. A site is level ground (≤ 28 px
of relief, no stilts, a body of ground under most of it, never a thin bridge) with clear sky
over it; a mine shaft needs solid ground for its whole shaft and gallery. Each theme has its
kinds (`kinds_for`): grassland houses and keeps, desert pyramids and adobes, arctic igloos,
volcanic bunkers, urban houses and mine shafts, jungle temples, alien pods, underwater
wrecks on the sea bed. They're ordinary destructible material (wood, brick, rock, ice,
concrete, girder) stamped by `Plot`, with rooms of air at least `ROOM_H` (30) tall, doorways
`DOOR_H` (24) tall, and stairs or hatches between floors. Spawn points inside a structure
are removed and one standable spawn is added per room.

`GeneratedMap::structures` reaches `World::structures`: **presentation only, not
checksummed**; the sim never reads it.

**Hidden interiors** (`tt_render::rooms`, `Veils`): every room sits behind its facade until
a living mole is inside. The facade then fades out (`OPEN_S`, 0.3 s) and closes behind the
last mole out (`CLOSE_S`, 0.6 s). A crater that reaches into a room opens it for good.
`terrain.wgsl`'s `room_color` draws air inside a room (up to `MAX_ROOMS`, 24, in
`TerrainInfo`, written only when changed) as a dim back wall in the wall's pattern, lit by a
lamp under the ceiling. Over it, by `hide`, it draws the facade, styled per kind
(`facade_style`):
- walls with shuttered windows and plank doors (houses, keeps, adobes, bunkers);
- seamless rock or ice (igloos, pyramids, temples, mine galleries);
- portholes (pods, wrecks).

Crates, objects and drops inside a hidden room aren't drawn, and decoration skips rooms.
The renderer reads each room's shell (2 px outside its walls, `rooms::shell_of`) when the
map is set and after carves near it (`Veils::read_shells`, #704), against its first read:
a dented shell opens the room, and one down to 60% (or its ceiling to 45%) is `gone`, so a
blown-apart house leaves open sky rather than a back wall hanging in the air.
`cargo run -p tt-render --example structure_gallery` writes each closed and open.

### 6.6 Set pieces (#696)

`tt_mapgen::setpieces::place_set_pieces`, after structures and before objects, on every
generated map with `object_density` > 0 (none on imported maps), on the
`SETPIECE_DOMAIN` fork of the seed, up to `width / 1400` (1–3) of each kind, ≥ 220 px
apart. Each is built of what the sim already acts on, so a match needs no code for them:
- **Hanging boulder** (`hang_boulder`): a lumpy rock (r 11–16) on a girder chain 14–30 px
  long under a ceiling (an overhang, arch, island or cave roof) with room round it and a
  floor 40–260 px below. Any blast on the chain leaves the rock unanchored: it falls as
  debris (§5.2) and crushes (`DamageSource::Crush`).
- **Dam** (`build_dam`): at a ledge's lip with a drop of 30+ px outside, a wall of
  `dam_material(theme)` (wood in grassland and jungle, ice in the arctic, concrete in the
  city, volcanic and alien lands, brick elsewhere; 10 px at the crest, battered out toward
  its foot) holding a reservoir 50–290 px long, ≥ 10 px deep on average, sealed with rock
  beneath and held at the far end by the land itself. A breach lets the liquid CA (§8.2)
  pour it into the valley.
- **Ammo dump**: six oil barrels 12 px apart on level, open ground
  (`GeneratedMap::barrel_points`, placed by `World::place_barrels`); they chain (§9.3).
- **Vent** (#730, `build_vent`): a geyser (grassland, jungle, arctic) or a lava vent
  (volcanic, alien; `vent_kind`) in a low rock rim with a pit, on level ground with a
  140 px clear column over it, up to half as many as the other kinds. Mapgen rolls its
  schedule (`VentPoint`: every 3–5 turns, first after 2 to period + 1) into
  `GeneratedMap::vents`; the sim keeps them as `World::vents` (`tt_sim::vents`, in the
  checksum). At each `EnvironmentalTick` a vent counts down: one turn ahead it rumbles
  (`SimEvent::VentRumbling`), at zero it erupts (`VentErupted`), throwing everything in
  its column (`COLUMN_HALF` 16 px either side, `COLUMN_PX` 180 up) straight up, moles on a
  fresh fling (a geyser ~150 px, unhurt; lava ~100 px and `LAVA_DAMAGE` 20 HP), and a
  lava vent leaves `LAVA_PIXELS` (140) of lava over its mouth for the liquid CA. The
  Interlude waits for what it threw to land (`VentState::erupted`). The HUD dots a due
  vent's column under a pulsing GEYSER NEXT / ERUPTS NEXT plate (pointing at any vent
  says how many turns), the scene jets spray or fire for `JET_S` (1.1 s) with steam or
  smoke rolling off (`SceneState::step_jets`), and the AI won't end its walk on a due
  vent (`player::vent_risk`).

Spawn points under a piece (or round a dump) are removed, keeping at least the match's
minimum. `GeneratedMap::set_pieces` lists them for tools. In the arctic, wildlands'
chasms get a sagging **ice bridge** with icicles instead of a stone arch.
`cargo run -p tt-render --example setpiece_gallery` films each set off.

---

## 7. Weapons (`tt-content` + `tt-sim`)

### 7.1 Data model

A weapon is a RON file. Code supplies *behaviour nodes*; data composes them.

```ron
// content/weapons/bazooka.ron
Weapon(
    id: "bazooka",
    name: "Bazooka",
    category: Projectile,
    icon: "weapons/bazooka",
    ammo: Infinite,
    uses_per_turn: 1,
    ends_turn: true,
    charge: Some(Charge(min_power: 0.0, max_power: 1.0, charge_ticks: 60)),
    aim: Angular(min_deg: -90.0, max_deg: 90.0),
    fuse: None,
    launch: Projectile(ProjectileSpec(
        sprite: "proj/rocket", mass: 1.0, drag: 0.002, wind_factor: 1.0,
        gravity_scale: 1.0, impact: Detonate, trail: Some("smoke"),
    )),
    effects: [
        Explosion(ExplosionSpec(
            damage: 45, radius_px: 44, falloff: Linear, knockback: 1.0,
            terrain_radius_px: 44, shake: 0.6,
        )),
    ],
    sounds: (fire: "fire/rocket", impact: "explode/medium"),
    tags: [Standard, WindAffected],
)
```

Decimals are converted to `Fx` **once** at load: decimal text → nearest `f64`, then exactly
to Q32.32 with round-half-to-even, on the bit pattern (`tt_content::fixed::decimal_to_fx`).
`tt-content` is the only place a float→fixed conversion is allowed. `Weapon<f64>` is the
authoring form (RON/JSON, camelCase; RON also takes snake_case) and `Weapon<Fx>` the sim form.
`Weapon::map` lists every decimal field once, for both resolving and validation.

Firing (`tt_sim::firing`):
- `Worm::aim` (degrees, +up) moves with ↑/↓ or `SetAim`. Held, it speeds up from ½ to 1½°
  per tick over `AIM_RAMP_TICKS` (30), so a tap nudges and a hold sweeps (#481); FINE is a
  steady ¼°. Charge weapons go
  Aim → Charge on the FIRE press and fire on release or full charge (power = min + (max −
  min) × held/charge_ticks, exact); fixed-power weapons fire on the press. Aim still moves
  while charging; Jump or back-jump held with FIRE for two ticks takes the charge back at no
  cost (one tick isn't enough: lockstep can merge "release, then jump" into one; #491,
  `SimEvent::ChargeCancelled`). The power bar marks where the team last let go with that
  weapon (`HudState::last_charge`, presentation only).
- **Settings kept per team** (#491, as in Worms): the fuse (`Team::fuse_seconds`, loaded at
  Deploy, applied only to weapons with an adjustable fuse, `firing::chosen_fuse`) and the
  bounce (`Team::low_bounce`). On foot with a `Bounce` weapon, `CycleVariant` (R) toggles
  it; a low-bounce shot (`Projectile::low_bounce`) keeps `LOW_BOUNCE` (⅓) of the
  restitution, which also brakes its roll. Girders turn the same way (#498): with a `Bar`
  paint weapon selected, R steps `Team::girder_step` by 22.5° (`firing::girder_dir`, 8
  steps, 4 upright) and a cursor girder lies at that angle; the footprint preview turns with
  it. Any change emits `SimEvent::SettingChanged`.
- Ammo is per team; 0 deselects. Every use needs ammo, and shots also need
  `turn.shots < uses_per_turn` (#170). `uses_per_turn`/`ends_turn` decide Aim or Retreat
  after Settle. An effect-less Utility (pass turn) ends the turn at once.
- Hitscan rays start at the worm's centre (#177) and use the `WEAPON_SPREAD` stream; a beam
  skips the worm it starts inside (#171). Every ray and beam emits `SimEvent::Ray` (#511):
  from the muzzle to where it ended, and on what (`RayEnd`: terrain material, mole, object or
  nothing). A `HitscanSpec` with `intervalTicks` fires its rays
  as a burst (#453): one now, then one per interval (`TurnState::burst`, a `Fired` each),
  along the aim it was fired with, holding Flight until the last (minigun 20 rounds every
  2 ticks, SMG 10 every 3). Without it the rays are one volley. Per-ray damage stays low
  (minigun 20 × 2 HP, SMG 10 × 3; `bullet_bursts_hurt_but_do_not_one_shot`).
- A tool that can't engage (rope hits nothing, parachute on the ground, …) emits no `Fired`
  and costs nothing.
- **Instant utilities** (#363): a `Utility` with `endsTurn: false` acts on the press
  (`firing::instant`), isn't a shot, and gets `usesPerTurn` uses a turn. Only `CrateSpy`,
  `Shield` and `Heal` are allowed there, and it's refused at no cost when none would act
  (`effects::would_act`). Crate spy labels crates' contents for the turn
  (`CrateSnap::spied`). Team shield scales weapon, fall and environment damage on the
  user's living worms by `factor` for `turns` of their own turns (not drowning, sudden
  death, poison or self-destruct).
- Every weapon has a fixture: `new-replay --match --weapon <id>`
  (`tests/replays/weapon-*.ttrp`).

### 7.2 Behaviour node taxonomy

- `LaunchKind`: `Projectile`, `Hitscan`, `Melee`, `Placed`, `AirStrike`, `Utility`,
  `Movement`, `Dash`, `VehicleEntry`, `Summon`.
- `ImpactBehaviour`: as §4.5, plus `Ricochet { count }` (#524: reflects off terrain at
  full speed `count` times, then the next contact, a mole or its fuse sets it off).
- `EffectSpec`: `Explosion`, `Cluster`, `Burn`, `Poison`, `Freeze`, `Push`, `Teleport`,
  `Heal`, `TerrainPaint`, `SpawnEntity`, `Homing`, `Drill`, `Beam`, `SpawnWeather`,
  `CrateSpy`, `Shield`, `Revive`, `Rally`, and the hazards and boosts of #524:
  - `Cloud` lays a gas cloud (`tt_sim::hazards`, `World::hazards`) that drifts with the
    wind at `drift`, poisons moles inside it up to its dose, hurts them `damage` at each
    turn's end (with the sentries, before the Reckoning) and shrinks by an equal share a
    turn for `turns` turns; at most `MAX_CLOUDS` (8). It never holds a turn.
  - `Attract` opens a gravity well pulling moles (lifted off the ground), rounds, loose
    objects and flames toward it, `strength` at the centre falling to nothing at
    `radiusPx`, capped at `WELL_MAX_SPEED` (6 px/tick), for `ticks`, then collapses
    running `blast`'s effects. A pulling well holds the turn (`is_quiet`).
  - `Buff` (instant) gives the turn a `LaserSight` (`TurnState::laser`: hitscan with no
    spread and a red beam along the aim) or `QuickWalk` (`TurnState::quick`: the turn's
    mole walks twice as fast). Double damage is `Rally(factor: 2.0)`.
- `AimMode`: `Angular`, `FreeCursor`, `DirectionOnly`, `Trajectory` (homing target pick),
  `None` (the last two keep the shot level).

A weapon is a list of these; the sim walks the list. Adding `Freeze` adds one enum variant
and one handler, and *every* weapon can then use it. Code: launch kinds in `firing::fire`,
impacts in `projectile::step_one`, effects in `effects::apply` (via `effects::run` and an
`EffectCtx`). `FreeCursor` weapons fire on `Command::Target`, clamped to the map plus
`TARGET_MARGIN` (256 px) since any peer can send any coordinates; `Trajectory` stores the
target for `Homing`. Unimplemented nodes load with a validator warning and do nothing. How
to add a node: `docs/behaviour-nodes.md`.

### 7.3 Roster

About 60 weapons in `content/weapons/`, each with one role (`docs/weapon-roles.md`, #688:
the grenade 42 / 44 px, the homing missile 38, the sticky bomb 58 at 36 px; the rope 5 a
match, 3 in `pro`, free in `beginner`, craftable; one teleport), by family: ballistic, hitscan, melee/push
(including self-destruct, `LaunchKind::Dash`), placed charges and mines, walking bombs (mole bomb, super mole), air strikes,
terrain tools (girder, bridge kit, drills, blowtorch), movement tools, utilities, elemental
(flamethrower, freeze ray, acid flask, lightning rod, lava bomb) and supers (anvil drop,
doomsday, nuclear test, meteor shower, tsunami, earthquake-in-a-can).
- **Walking bombs** (#490, `ImpactBehaviour::Walk`, `Projectile::walker`): the mole bomb
  lands, then marches at `speed`, climbing 5 px steps and following the ground down; blocked,
  it hops straight up (`hop`) still walking forward, and after three hops in one place it
  turns round. It moves one axis at a time in whole pixels (`projectile::walk`), so corners
  can't snag it. Touching any worm but its owner, its fuse, or its owner's FIRE sets it off.
  With `fly` (the super mole), that first FIRE launches it into flight at `fly.speed` with no
  gravity, ←/→ turning it `turnDeg` a tick (→ clockwise), for `fuelTicks`; FIRE again or any
  contact sets it off. It holds Flight, so `World::step` hands the turn's player's FIRE and
  ←/→ to `projectile::step_all` as a `Remote`, and the app keeps sending that player's held
  buttons during Flight. The weapon panel says BOMB AWAY and what Fire does now
  (`TurnSnap::walker`). The AI leaves walking bombs alone for now. Walkers face their way
  and waddle (`ProjSnap::walker`);
  `cargo run -p tt-render --example walking_bombs` writes a contact sheet.
- **Signature weapons** (#524): stink bomb (`Cloud`), black hole (`Attract`, collapsing
  with `black_hole_blast`), pinball (`Ricochet` 6, a 5 s fuse), laser sight, quick walk
  and double damage (instant boosts), and the mole squadron (a plane dropping three
  walking bombs: `AirStrike` with a `Walk` body). Clouds draw as turning, breathing green
  puffs; wells as a dark core under a violet glow with rings drawn in and sparks
  spiralling (`SceneState::hazards`). The AI scores clouds and wells through its forward
  model and plays the boosts (#726, §9.4).
- Placed charges and fused charges at rest don't hold Flight (`Projectile::placed`, #141):
  the shooter retreats while the fuse burns and the final Settle waits for the blast.
- **Strikes by plane** (#662, `AirStrikeSpec::plane_speed`): a plane flies over the way
  the shooter faces, `PLANE_LEAD_TICKS` (110) from off screen, level above the map
  (`TurnState::strike`, `firing::step_strike`, holding Flight like a burst), and lets each
  body go as it passes its mark, carrying `carry` (default all) of its speed. The marks are
  solved in fixed point (`call_plane`: a body's flight down to the ground under the target,
  without wind) so the stick lands `spacingPx` apart centred on the target. The carpet bomb
  keeps none of the speed (its carpets drop straight and bounce in place); the anvil has no
  plane. Wind factors go by weight: bombs 0.15–0.4 (20–30 px in a full wind), the mail
  strike's letters 0.6 (`strikes_drift_with_the_wind_by_their_weight`).
  `SimEvent::PlanePass` draws the plane (`veh/plane/*`, `SceneState::fly_planes`: bobbing,
  its propeller a blur, exhaust trailing), the camera frames it on its way in, and its
  engines (`loop/plane`) follow it, Doppler and all. `cargo run -p tt-render --example
  strike_gallery [-- WEAPON]` films one.
- **Digging over time** (#669, `DrillSpec::speed_px`, `TurnState::dig`, `firing::step_dig`):
  the blowtorch burns level ahead (0.8 px/tick, 130 px) and the pneumatic drill hammers
  straight down (0.66 px/tick, 100 px). Each tick the face (a disk of the tunnel's radius,
  lifted on a level tunnel so its floor is the mole's feet) eats on and the mole moves with
  it; it holds Flight. FIRE or Jump (after 8 ticks) stops it, as do ground it can't dig and
  the mole leaving the game. Moles in the face take `damage` × 10 HP every 10 ticks and are
  shoved along. Every 6 ticks it detaches islands and reports `TerrainCarved` and
  `SimEvent::Dug` (sparks and flame or chips and dust, the mole held working;
  `loop/torch`, `loop/hammer`); the weapon panel says DIGGING and how to stop. Without
  `speedPx` a drill carves its whole tunnel at once.
- Supers start content events at once via `SpawnWeather` (no telegraph, since they're player
  actions). Meteors are `Projectile::weather` and never hold Flight or Settle. The anvil's
  `Smash { count }` goes off at each contact and keeps falling.
- Status lives on the worm: `poison` ticks at every Deploy, never below 1 HP, and `Heal`
  cures it; `frozen_turns` makes Deploy skip that worm's team. Flames are sim entities
  (`tt_sim::fires`): they fall, stick (`SimEvent::FireLanded`, for the scorch, #513), burn
  touching worms every 10 ticks for 3 s, hold the turn and drown in water.
- **Elements react with the world** (#689, `tt_sim::elements`, `SimEvent::Reacted`), by
  material id (the terrain's flag byte is full):
  - a stuck flame burns the wood round it (10 px a burn) and catches on what's left: caught
    flames (`Flame::spread`, at most 4 new a tick and 160 alive) burn on between turns and
    never hold one; burned-through structures come down as debris;
  - fire melts ice and snow into water, and a water pixel within 3 px puts a flame out;
  - a freeze ices over the water within 28 px of where it struck (a lake becomes a floor);
  - lightning (`Beam`) ending beside water, girders or ore runs through every connected
    conducting pixel (breadth first, at most 12,000) and hurts every mole touching them.
  Each reaction has embers, steam, frost or a crackling arc and a sound.
- Cluster bomblets and blast weapons are ordinary weapons tagged `Fragment` (`Limited(0)`,
  never in crates, hidden by UIs). Bomblets fan out evenly at one speed, with no jitter, so
  players can learn where they land (#500).
- **Homing in two stages** (#500, `HomingSpec`): ballistic for `delayTicks`, then locked on
  (`SimEvent::HomingLocked`, the motor's roar) for `lockTicks`, powered at `cruise` with no
  gravity or wind, then ballistic again, so it can miss.
- **Aimed melee** (#500): melee lands in front of the worm whatever the aim; a directional
  push sends the target along the aim (lifted at least 10°, not the 35° of a blast,
  `effects::kick_dir`). The bat aims −90°–90°, the uppercut 40°–88°, the flame fist −30°–60°.
- `WeaponId`s index the id-sorted table, so adding a weapon shifts them: regenerate fixtures
  that record `SelectWeapon` (`cargo xtask regen-fixtures`); don't re-bless them.

### 7.4 Weapon configuration

Every numeric field is overridable per scheme:

```ron
// content/schemes/pro.ron (excerpt)
weapons: {
    "bazooka": (ammo: Infinite, damage_scale: 1.0, radius_scale: 1.0),
    "thunder_grenade": (ammo: Limited(1), delay_turns: 5, crate_probability: 0.02),
    "turnip_bomb": (ammo: Limited(2), damage: 50.0, cluster_count: 5),
},
```

Resolution order is base → theme → scheme → lobby, once at match start into a flat table
(`tt_content::scheme::apply_layers`); the sim reads only that, and mismatched tables can't
start a match.
- A weapon's `damageScale`, `radiusScale` and absolute `damage` reach the weapons it runs
  (cluster fragments, `SpawnEntity` blasts), recursively (#174); an absolute `damage` passes
  on as the ratio it changed the parent's first explosion by.
- Shared children get a private copy per parent, `~<parent>/<child>` (`~` sorts last, so
  shipped `WeaponId`s don't move). A child named in the same layer keeps its own override.
  `damageScale` covers beams but not heals.
- UI knobs: `ammo`, `damage`, `radius`, `power`, `delayTurns`, `crateProbability`,
  `usesPerTurn`, `endsTurn`, `fuseSeconds`, `windFactor`, `clusterCount`, `homingStrength`.

---

## 8. Environment

### 8.1 Wind

`tt_sim::wind`: strength in `[-range, range]` (±1 = full; the HUD shows it directly),
re-rolled at Deploy within `physics.windRange`, eased at `change_rate` per tick, drifting
mid-turn only with `windDrift`. Projectiles get `current × max_accel × wind_factor`. `Wind`
owns an RNG seeded once from the `WIND` stream, so other draws can't shift it.

### 8.2 Environmental events

Events are content: `content/effects/<id>.ron` holds `EnvEvent { id, name, kind }`
(`tt_content::env`). Kinds (`tt_sim::environment`):
- **Earthquake:** every 6 ticks jolts grounded worms and emits `Quake`; re-checks
  unsupported terrain one chunk row per tick.
- **Rain:** puts out fires; with `raisesWater`, the sea rises `intensity` px/s.
- **AcidRain:** hurts worms open to the sky; soil and snow dissolve.
- **Snow** settles a crust on surfaces; **Thaw** melts surface ice.
- **Sandstorm:** a wind bias projectiles feel, plus haze; **Fog:** haze only. Haze is
  presentation (`SceneSnapshot::env_haze`).
- **Tide:** the sea follows a sine as an offset, so other rises during it are kept.
- **LowGravity** (worms and projectiles via `World::env_gravity`), **WaterRise**,
  **MeteorShower** (drops `meteor` bodies) and **Eruption** (vents on the surface stack
  lava pixels each CA step, #44).

Surface passes sample 16 random columns per interval.

**Liquids** (`tt_sim::liquid`): lava and water flow in a deterministic CA every 6 ticks,
bottom-up then left to right, at most `CA_BUDGET` = 4096 active cells per step. A cell tries
down, then diagonal down (alternating), then sideways under pressure, else walks toward the
nearest drop within 48 px with ties to −x, so it terminates. Moves wake ±8 px; craters wake
their region. Lava burns worms at 10 HP/s. `cargo bench -p tt-sim --bench liquid` ≈ 2.5 ms
per full-budget step.

### 8.3 Scheduling

```ron
environment: (
    enabled: true,
    events_per_match: (2, 5),
    earliest_turn: 3,
    weights: { "earthquake": 1.0, "acid_rain": 0.8, "rain": 1.2, "eruption": 0.4 },
    theme_bias: true,          // volcanic maps favour eruption, arctic favours snow
    announce_turns_ahead: 1,   // telegraphed in the HUD
),
```

`intermediate`, `pro` and `crazy_crates` turn events on (#687: 2–4, 1–3 and 3–5 a match,
from turn 3, every non-lethal event weighted and biased by the theme; theme bias only scales
events the scheme lists), and `intermediate` sets `object_density` 0.25. The match's event count is rolled once on the `ENVIRONMENT` stream. Each `EnvironmentalTick`
has a 1-in-3 chance to pick a weighted event (not before `earliestTurn`; with `ramp`, #695,
the chance rises by that much per turn past it: `intermediate` 0.03, `pro` 0.02), telegraphed
`announceTurnsAhead` turns early (`EnvAnnounced`, the HUD banner), then `EnvStarted` and
`EnvEnded`. **Always telegraph**: surprise global damage is bad game feel and worse netcode UX.
Weight keys must name loaded events.

---

## 9. Crates, vehicles, objects, AI

### 9.1 Crates

`tt_sim::crates`, dropped in the `CrateDrop` phase on the `CRATES` stream:
- **Contents:** `crates.rate` decides a drop, then a trap (`trapChance`, the `crate_trap`
  blast weapon), utility (`utilityChance`) and fuel (`fuelChance`; both rolled only when
  non-zero, #365), health (3 in 10), a vehicle call-in (`vehicleCrateChance`, §9.2), or a
  weapon weighted by `crateProbability`. Fragments, weapons with infinite ammo, call-ins the
  match can't use and `crates.exclusions` never come in crates.
- **Placement:** a random column's top surface above water, preferring the `ReachField` area
  holding most grounded worms (built only when the roll passes, ≤ ~17 ms on Huge maps),
  falling back after `REACH_TRIES`. It parachutes down at 1.25 px/tick from at most 240 px
  (`DROP_HEIGHT`) under a swaying canopy. With `crates.underdog` (#695; `intermediate`
  0.35, `pro` 0.25) that share of crates lands within `UNDERDOG_REACH_PX` (160) of a mole of
  the team with the least total health (`crates::underdog_team`), on ground it can reach.
- **Tiers** (#695): `crates.tiers` lists `(fromTurn, scale)` bands; from each band's turn on
  the weapon weights are multiplied by its scale, by weapon id or category (`super`, `air`,
  …; `CrateRules::weights_at`). `intermediate` drops no supers in the opening, some from
  turn 8, and twice as many from turn 16.
- **Play:** blasts knock it loose; any living worm touching it collects it
  (`CrateCollected`). A falling crate holds the Interlude until it lands, up to 6 s past the
  gap (#346); crates knocked loose mid-turn never hold Settle.
- **Utility** crates hold a `Boon` (crate spy or +15 s), applied now if the collector's team
  is playing, else saved for its next Deploy (`Team::boons`). **Fuel** fills the vehicle
  being ridden, else a lit jetpack, else gives one jetpack.
- Scheme-less matches drop none. The app plays `ui/crate`, says "Crate incoming!" and follows
  it down.
- **Loot caches** (#694, `crates.caches`, on in `intermediate`, `pro` and
  `crazy_crates`): at the end of `setup_match`, `crates::place_caches` puts a resting
  crate (`CratePickup::cache`, drawn as an iron-bound chest, `crate/cache`) on the floor of
  each structure room, a rich one on the contested ground (the middle of the teams'
  centroids), and more either side of it until there are `MIN_CACHES` (3). Each is on
  ground in the moles' main `ReachField` area, `CACHE_CLEAR_PX` (48) from every mole and
  40 px from the others. Contents come from the `CACHES` stream (`cache_contents`): a
  weapon from the late-match table (a rich cache rolls twice and keeps the rarer), or with
  crafting on, a third of the time two rare materials. A cache in a hidden room stays
  hidden with it. Ore pockets yield 1.5 crystals a crater. The AI walks up to
  `CRATE_WALK_PX` (300) for a crate (a cache is worth 22 to it); the balance report counts
  caches collected (44% at tier 4 after #713; the rest mostly lie where a shot was worth more).
- **Donor cards** (#567, `misc.donorCards`, on in `intermediate` and `pro`): when a team's
  last mole leaves the world (`crates::present_teams` before and after each step), a
  `CrateContents::Donor(team)` parachutes onto the nearest dry column to where it was,
  unless the match is decided. Collecting it hands over every limited weapon the fallen
  team had left (not fragments; nothing where the collector's ammo is infinite). It is a
  dark footlocker with the fallen team's dog tags on a chain (`crate/donor`) and is always
  labelled "Donor card".
- **Look** (#752): crates are field kit (`art::crate_box`: a painted plank face, board
  frame, steel corner brackets, grime at the foot), each type distinct at a glance: an
  olive ammo crate stencilled with rounds (weapon), a worn white case with a red cross
  (health), a grey equipment case under hazard chevrons with a wrench (utility), the
  footlocker (donor) and the iron-bound chest (cache). The oil barrel is a rust-streaked
  red drum with hoops and a flammable diamond.

### 9.2 Vehicles

A distinct entity (`tt_sim::vehicles`, #55). Kinds are content (`content/vehicles/*.ron`,
`tt_content::vehicle`, in the content hash), each listing its `VehicleOnly` weapons and a
`wreck` blast weapon.

| Kind | Movement | Weapons |
| --- | --- | --- |
| `tank` (`Tracked`) | drives ←/→ or A/D, climbs `maxStepPx`, falls off ledges | cannon, MG |
| `helicopter` (`Rotor`) | climbs on Space/W while fuelled and ridden, strafes, hovers, falls unpowered | rockets, bombs |
| `hovercraft` (`Hover`) | drives like the tank; the sea is ground; glides on ice and water | mines |
| `mech` (`Walker`) | taller step, jumps `jump` up and twice its speed forward | stomp, grenades |
| `submarine` | launched into the nearest deep sea; eases toward `speed` in any direction underwater | torpedoes (swim) |
| `drill_rig` (`Burrow`) | drives like the tank; bores a disk ahead (or down on S) per fuel tick | drill, charge |

- **Dropping:** `World::spawn_vehicle` puts the hull's bottom at the given feet, lifted
  clear of any slope under it (up to its diameter, #604), so it never starts stuck in the
  ground.
- **Boarding:** `E` (`Command::ToggleVehicle`) boards an empty vehicle in reach or gets out;
  the mapper sends it only when `World::vehicle_toggle_available` (#153), since `E` is also
  next weapon. A call-in (`LaunchKind::VehicleEntry`, e.g. `call_tank`) drops one at the
  worm's feet and boards it; that isn't a shot. A submerged crew can't leave.
- **Riding:** the rider (`MovementMode::Riding`) is shielded, fires only the vehicle's
  weapons from the hull, and `R` cycles them. Riders get out at turn end unless
  `persistBetweenTurns`.
- **Map sides are walls** (#672): a vehicle driven, flown or knocked into a side stops
  against it; only the sea or falling out of the bottom loses one.
- **Damage:** only explosions (× `damageScale`, half the push) and hard landings. Projectiles
  stop on vehicles except the shooter's own. At 0 health the rider is thrown out and `wreck`
  goes off; in the sea or off the map it just sinks.
- **Scheme:** `vehicles.enabled`, `allowedKinds`, `fuelScale` and `overrides` (`health`,
  `damageScale`, `fuelTicks`, `speed`, `jump`; resolved by
  `tt_content::vehicle::apply_overrides`, #148). `intermediate` enables a tank call-in from
  round 4, a helicopter from round 7 and crate-only others (#339, #687). Refused call-ins name their reason; the weapon grid
  hides call-ins the match can't use.
- **Presentation:** sprites draw `VEHICLE_ART` (1.7) times the hull's diameter tall
  (`scene::vehicle_draw_size`, #537), standing on the hull's bottom, so a tank (`radiusPx`
  16) reads about 1.5 moles tall; a fuel gauge shows under a ridden fuel-burner (#271).
- **Rigs** (#589, `tt_render::vehicle_rig`): each kind is parts (`veh/<kind>/*`, `veh/wheel`,
  drawn in the whole sprite's frame) posed every frame from `VehAnim` springs:
  - road wheels and treads roll with the distance driven;
  - the tank's turret swings to the rider's aim and its barrel recoils on `Fired`;
  - rotors, the hovercraft's fan and the propeller spin up and run down; the drill bit
    turns, throwing sparks and spoil;
  - the mech walks on planted feet: each foot holds still on the ground while the body
    walks over it, then swings forward lifted, the body dipping as the stance leg leans;
    in the air both legs tuck;
  - a running helicopter's downwash blows dust along the ground under it, or spray off
    the sea, stronger the lower it hovers (`DOWNWASH_PX`, the ground found in
    `read_terrain`);
  - every hull rides a suspension spring kicked by landings and bumps, leans into its
    acceleration (a helicopter dips its nose into its speed), and lies along the ground
    (`VehSnap::tilt`);
  - the rider's head shows out of a tank's hatch, its eyes at the others' windows; a mole
    boarding hops in on an arc from where it stood, shrinking into its seat behind the
    hull, and one getting out hops from the seat to where it lands (`HOP_S`, 0.38 s);
  - exhaust, spray and bubbles while running; smoke under half health, sparks under a
    quarter.

  `cargo run -p tt-render --example vehicle_motion` writes a contact sheet.
- **Liveries** (#749): service kit, not toys: olive drab armour (the tank, the strike plane
  over a grey belly), a field-grey gunship and walker, navy-grey hovercraft and submarine
  (red-brown below the waterline), a worn engineering-yellow drill rig with hazard
  stripes; stencilled markings, panel lines, mud low down, dark tinted glass. Each whole
  sprite is drawn by the same painters as its rig's parts (`art::tank_hull`,
  `heli_body`, …), so they always agree.

### 9.3 Mines, objects and scenery

`tt_sim::objects`: mines arm, sense worms within `mines.triggerRadiusPx`, burn
`mines.fuseSeconds`, and roll `mines.dudChance` on the `MINES` stream. Barrels take blast
damage and chain after a short delay. Objects fall, rest, get flung, and stop projectiles and
rays. Going off runs a `Fragment` blast weapon (`mine_blast`, `barrel_blast`). The
`SpawnEntity` effect places objects (mine, proximity charge, landmine cluster, mine strike).
Mapgen's `object_points` (`object_density`, default 0.15 so objects are an accent, #537;
7:3 mines to barrels) remove nearby spawn points.

**Devices** (#692, `tt_sim::devices`): deployables, map objects placed by `Placed`
utility weapons through `SpawnEntity` (`EntityKind::Sentry`, `Dome`, `LaunchPad`, `Beacon`,
`Decoy`), owned by the placer's team (`MapObject::owner`) and facing its way. Each has
health (`devices::health_of`); blasts wear it down (devices are thrown half as far, a dome
not at all) and at 0 it goes off with `device_blast`, like a barrel.
- **Sentry** (`sentry`): at every turn's end, once (`TurnState::sentries_fired`, before the
  Reckoning), it fires one round of `SENTRY_DAMAGE` (12) at the nearest enemy within
  `SENTRY_RANGE` (220 px) in its cone (60° either side of its facing) with a clear line of
  fire, without knockback, so it never holds a turn (`SentryFired` and a `Ray`).
- **Shield dome** (`shield_dome`): a blast from outside `DOME_RADIUS` (30 px) does half
  damage and half knockback to moles inside it (`devices::dome_scale`, in `effects::blast`).
- **Launch pad** (`launch_pad`): a walking mole whose feet are on its plate is flung high
  the way it faces (`PAD_KICK`; the first touch is free, `Launched`), then it rests 30 ticks.
- **Supply beacon** (`supply_beacon`): the next `CrateDrop` is certain (with crates on) and
  lands on it; the beacon is used up (`BeaconCalled`).
- **Decoy** (`decoy`): a homing shot from an enemy of its team locks on to the nearest decoy
  within `DECOY_PULL` (200 px) of its target instead (`Decoyed`).

They're drawn in olive drab with a light in the owner's colour (`scene::object_region`,
`SceneState::device`): the dome's shimmering bubble, the beacon's beam into the sky, the
pad's plate springing; smoke under half health, sparks under a quarter. While the turn's
mole holds a device, or the pointer is on one, the HUD dots each device's reach (the
sentry's cone, the dome's shield, the decoy's pull) in its owner's colour over a dark
under-dot, and the held one's from the mole (`HudState::device_rings`). The AI values
devices (`search::device_worth`: placing its own, wrecking the enemy's) and sets them down
where they'd do most.

**Warp pipes** (#717, `tt_sim::pipes`, scheme `map.pipes` 0–3: `intermediate` 1,
`crazy_crates` 2): `setup_match` places that many pairs on the `PIPES` stream, each mouth on
level ground open to the sky with 28 px a mole can walk up from the side it faces, 60 px
from the spawns and 120 px from other mouths, twins at least a third of the map apart
(`World::pipes`, a `PipeState` in the checksum). Pipes aren't terrain: a blast leaves one
hanging, still working. A walking mole whose centre comes within `MOUTH_REACH` (6 px) of a
mouth, moving into it, goes in (`SimEvent::PipeEnter`), waits hidden at the far mouth for
`PIPE_TICKS` (0.5 s, not stepped; Settle waits for it) and hops out moving away
(`PipeExit`), then can't go in again for 45 ticks. A projectile whose path this tick passes
a mouth, moving into it, comes out of the twin at the same speed (`PipeShot`), turned back
if the mouths face the same way. Drawn as a flanged elbow (`obj/pipe`, flipped by facing)
in its pair's colour (`scene::PIPE_TINTS`), the mole hidden in transit
(`SceneSnapshot::piped`), dust and sparks and `move/whoosh` at the mouths; the HUD links a
pair with marching dots while the pointer is on a mouth or the turn's mole stands by one.
The AI doesn't plan routes through pipes yet.

**Living trees** (#718, `tt_sim::flora`, scheme `map.trees` 0–12: `intermediate` 4,
`crazy_crates` 6): terrain that changes on its own. `setup_match` plants saplings on the
`TREES` stream on level soil, sand or snow with room above, `TREE_SPACING` (120 px) apart,
clear of spawns and pipe mouths (`World::flora`, in the checksum). At every second turn's
end (`EnvironmentalTick`) each living tree grows a stage, up to `STAGES` (4) and
`MAX_HEIGHT` (90 px): its shape, a pure function of its seed and stage, is recomputed,
pixels of the last stage the new one doesn't keep (as the same material) are cleared, and
the new ones are stamped into air only, never within reach of a mole, object or crate.
What grows follows the theme (`Flora::for_theme`, `Rules::flora`): broadleaf trees of wood
and `materials::LEAVES`, snow-capped pines, cacti, dead trees, crystal spires (ore) and
coral. A tree is ordinary terrain, so it gives cover and footing, a blast through its trunk
drops the crown as debris (#520), and wood and leaves burn (#689). A tree whose trunk foot
is gone stops growing. `SimEvent::TreeGrew` puffs leaves and rustles. Leaves have their own
pattern (clumps, lit tips). `cargo run -p tt-render --example tree_gallery` writes a sheet.

**Scenery** (#367, `tt_mapgen::scenery`): theme props (`Prop::for_theme`: signposts,
boulders, cacti, snowmen, spires, junk crates, ruined walls, crystals) stamped as ordinary
destructible material into air, about `object_density × width / 80` of them, only on
surfaces open to the sky, ≥ 32 px from objects, at most 22 px tall and ±7 px wide (so
reachability holds). Each removes spawn points within 24 px unless too few would be left.
Imported maps get none.

### 9.4 AI players (`tt-ai`)

The AI is a **client**: it produces `TickInput` like a human, through the lockstep client,
and runs on the host. Its decisions are a pure function of the world and its seed (budgets
count simulated ticks; `AiPlayer::with_deadline` adds a wall-clock cut-off).
- **Search** (`search`): `candidates` (usable weapons × facings × 13 angles × 6 charges, plus
  cursor strikes, melee, placed and fuses of 1, 2, 3, 5 s); `estimate`, a fixed-point flight
  filter (friendly damage ×2; strikes valued where bombs first hit); `simulate`, the real sim
  on a cloned `World` for the top `keep` shots, scoring enemy HP lost + 30 per kill − 1.5 ×
  own HP lost − 60 per own death; `choose`, a fixed-point softmax. `Arms` limits candidates
  to what the worm holds (on foot or a vehicle's weapons). Tier 5 filters ~1,600 candidates
  and simulates 10 in ~25 ms.
- **Difficulty** (`Profile::for_difficulty`, tiers 1–5): aim and power error, temperature,
  `keep`, forward budget, wind awareness, reaction delays, and movement:
  - walking (tier 3+, `better_spot`, ±160 px in its `ReachField` area along a
    `safe_walk` path, if 10 HP better; a walk that collects a crate or cache needs only to
    come out ahead). Walks hop walls up to `HOP_RISE_PX` (22 px, #713): stuck for
    `HOP_AFTER` ticks, `Step::WalkTo` taps Jump. In retreat, with nothing to run from, it
    walks to a resting crate within `RETREAT_PICKUP_PX` (90);
  - jetpack, rope and teleport (tiers 4–5, `moves`, `tool_move`): open-loop plans tried on
    clones and taken only if they land unhurt within 24 px; spots include resting crates
    and caches, valued with what they hold, and a flight landing by one walks on to it
    (#713); teleport only when nothing can be hit from here;
  - vehicles (#270, #275): call in a kind when its weapons beat on-foot shots by 10 HP, get
    out when they don't, and drive (`moves::drive_plans`) when that beats staying by 10 HP.
- **New mechanics** (#502): walking bombs are candidates (the filter values the first
  mole along the facing within two thirds of the walk; the forward model plays the walk),
  and every simulated shot with a bouncing weapon is tried on the other bounce setting
  too, keeping the better (`Shot::bounce`, `Step::Bounce` toggles with `CycleVariant`).
  The AI doesn't fire from the rope, knock with it, or fly the super mole yet (#508).
- **Crafting** (#610, `craft_choice`, tier 2+): once a turn, before moving, it crafts the
  ready recipe worth most (a heal by the health it restores once under 60 HP or poisoned, a
  shield 8 a turn, ammo half its weapon's blast per round, boons nothing) if worth 12 or
  more, then waits out the input delay and plans with the new stock. Mods are worth 8–16 (the forward model plays the modded shot), a call-in 30, refining 12 but only from twice its inputs (#693).
- **The Reckoning** (#567): a simulated shot stops when it settles, before the doomed go
  off, so `reckoning_toll` adds each doomed mole's `death_blast` (linear falloff from each
  mole's edge, no chains) to the score, and a kill beside its own moles costs the AI.
- **Gas, wells and boosts** (#726): a simulated shot waits for every gravity well to
  collapse, and `search::cloud_toll` adds what new clouds will still do (each mole inside
  takes the sting twice, and three times the poison it caught), as the Reckoning's toll
  does; the filter doubles a cloud's and a well's value against its linear falloff so
  they make the shortlist. Boosts are played like specials (tier 2+): double damage before
  a shot worth 25 HP or more (`player::boost_for_shot`), the laser sight before a spread
  hitscan shot worth 10, quick walk before a walk over `QUICK_WALK_PX` (120).
- **Ammo has a price** (#688, `search::ammo_cost`): a limited weapon's shot scores 6 HP
  less plus 12 shared over the rounds left (18 for the last), in the filter and the forward
  model, so the AI saves scarce weapons for the shot that needs them. Hitscan candidates
  include a ray straight at each enemy, and homing weapons lock on to each enemy
  (`Shot::target` with a hold: targeted, then aimed and fired).
- **Habits:** heal when hurt, retreat from live charges, prefer infinite ammo on ties, never
  waste ammo when every shot scores ≤ 0 (#187), `SkipTurn` when it can't act.
- **Delay:** its input lands `delay` ticks later like anyone's, so closed-loop steps account
  for it (`Step::WalkTo`, `Step::Face` taps FINE then waits up to 12 ticks, #185) and it waits
  up to 30 ticks for a shot to show before replanning (#186).
- **Threads:** `needs_plan`/`prepare` let hosts plan off-thread under the scheme's
  `ai.thinkMs` (default 400 ms); an AI whose turn comes while another plans waits (#189).
- **Pacing** (#343, `with_pacing`): `FAST` (soak, duels, fixtures) adds nothing;
  `WATCHABLE` (the app, real-time lobbies) adds human-like pauses and an aim sweep, so a
  shot comes 3–4 s after the hand-over. It never changes a decision.
- `tt-app --ai N --ai-level D` makes the last N teams AI. `cargo xtask ai-duel --a 5 --b 1
  --games N` plays tiers against each other (5 v 1, 5 v 3 and 4 v 2 win ≥ 8 in 10).

### 9.5 Reserved extension points

`tt-sim::hooks` defines no-op trait objects (`OnTurnStart`, `OnDamage`, `OnCrateSpawn`)
reserved for a future WASM mod host. **Do not implement a scripting VM in v1**; keep the
seams.

---

## 10. Rendering (`tt-render`)

### 10.1 Stack

`wgpu` over `winit`: Vulkan, Metal, DX12, GL, and WebGPU or WebGL2 in the browser. Shaders are
WGSL in `crates/tt-render/shaders/`; `tests/webgpu_shaders.rs` validates each with naga at the
WebGPU baseline.

Browser (#369, #376): `Gpu::new_async` is the init (native `Gpu::new` blocks on it). On wasm32
the backend is WebGPU when the browser offers an adapter, else WebGL2 (`?webgl` forces it);
neither gives `GpuError::NoWebGpu`. WebGL2 has no compute, so `Gpu::compute` is false and the
GPU particle pool is off (blasts keep their flipbook). Atlases load through a `FileReader`
(`Renderer::load_sprites_with`), so the web build hands it embedded bytes. Client crates use
`web_time::Instant`; `std::time::Instant` panics on wasm32.

### 10.2 Frame graph

```
1. Upload pass      — dirty terrain chunks, instance buffers, uniform ring buffer
2. Background       — sky gradient + N parallax layers (theme), one instanced draw
3. Terrain          — material + edge-distance → procedural colour
4. Water/Lava       — a mirror of the scene above the line (#461), refraction, theme tint,
                      glints under the sun, caustics, foam; the surface follows the
                      waves' height field (#515)
5. Entities         — sprite instances (worms, vehicles, crates, projectiles), by layer
6. Particles        — GPU-simulated (compute) for cosmetics; CPU spawns from SimEvents
7. Lighting         — point lights (explosions, lava) into the HDR target
8. Post             — bloom, chromatic aberration, tonemap
9. UI               — HUD overlays then egui, in sRGB, unaffected by shake
```

**Waves** (#515, `tt_render::waves`): the sea's surface is a row of 4 px cells across the
map and 1024 px past each side, stepped on the CPU (a damped wave equation, 240 Hz
sub-steps). A `Splash` pushes it down with a raised rim (zero net push, so it makes rings
rather than a lasting hollow); a hovercraft or a submarine near the surface trails a wake.
Cells where the surface is inside solid ground are shore: held still, so waves come back
off them (found again in `read_terrain` when the sea level moves or a crater opens near
the line). `water.wgsl` adds the heights (an `R32Float` row, uploaded only while it moves)
to the surface, so the mirror and the foam follow them, and froths on steep waves. A
rising sea (a tide, a flood, sudden death, a tsunami) rolls in as swells from both ends.
Sprites under the surface (`SceneState::submerge`: a sinking mole, a submarine, a crate
going down) are tinted toward the sea's blue and fade with depth, as seen through it.
`cargo run -p tt-render --example wave_gallery` films a splash.
What the sea takes sinks (#515, `SceneState::sink_lost`): a crate, mine, barrel or vehicle
the sim removes at the surface (gone between snapshots at the sea's line, not blown up) is
drawn as a ghost that sinks `SINK_PX` (70 px) over `SINK_S` (3 s), slowing, rocking less,
fading, trailing bubbles. A vehicle going in splashes at full strength (`Splash` from
`vehicles`). Lava splashes are presentation (`SceneSnapshot::lava_dips`: anything whose centre
entered a lava pixel this tick, by its velocity, with the surface above it): heavy glowing
blobs on a low arc, embers, a little smoke, and a dark cooling crust on the surface that
glows back into the lava over 4 s. `cargo run -p tt-render --example sink_gallery` films both.

An HDR `Rgba16Float` scene target is resolved to the swapchain. Every colour-target pass goes
through `gpu::color_pass`.

### 10.3 Performance rules and the scene

- One instance buffer per sprite layer (Back, Main, Overlay), one draw per layer; no
  per-entity draws. Terrain uploads by dirty tile only.
- Targets: 144 fps at 1440p on a mid-range 2020 GPU, 60 fps on integrated graphics at 1080p.
  `cargo run --release -p tt-render --example frame_bench [-- 1920x1080 classic medium]`
  measures a heavy scene per pass (`WGPU_POWER_PREF=low` picks an integrated GPU; one
  without Vulkan drivers runs through `WGPU_BACKEND=gl`; Mesa's llvmpipe, with
  `LIBGL_ALWAYS_SOFTWARE=1`, stands in for a weak GPU). The ignored test `frame_profile`
  (tt-app) times a whole app frame's phases over an AI match. #587 measured an RTX-class GPU at
  ~450 fps at 1440p, and a 2-CU Radeon 610M at 1080p: 10 fps before, now 16 / 34 / 54 fps
  at High / Medium / Low. The second round (#645) halved Medium's GPU time again (RTX:
  0.34 → 0.17 ms; llvmpipe 39 → 46 fps, Low 60 → 69).
- **What keeps it cheap** (#587):
  - The terrain pass reads three bakes (`TerrainRenderer`, group 2), re-rendered only where
    the terrain changed:
    - at ¼ resolution (`fs_bake`, the changed chunks grown by `BAKE_REACH`; all of it when
      the palette changes): cave occlusion, back walls, the cavity ring's average and the
      far drop shadow;
    - the relief's gradient at world resolution (`fs_relief`, RG8 square-root encoded;
      changed chunks only);
    - the painted ground at world resolution (`fs_albedo`, sRGB: the blended patterns,
      brush strokes and roots; chunks whose distance field changed). Medium and Low read
      it; High paints per pixel. Alpha 0 marks lava and water, always painted live.
  - Deep in the ground (past the 16 px bevel and the crust) the pass takes no edge normal,
    and air 11 px out takes no near-shadow tap.
  - The background pass has a stencil (`frame::stencil`): `fs_mask` marks what the
    terrain will cover opaquely, and the sky, layers and far motes skip it (GPUs test it
    before shading; llvmpipe doesn't).
  - Bloom's levels are `Rg11b10Ufloat` where renderable (`Gpu::bloom_format`).
  - The background draws a column table first (`fs_columns`, Rgba32Float, one texel per
    screen column and layer): each layer's silhouette and slope once per column, and the
    line below which nearer opaque layers hide it. Layers and the sky discard hidden
    pixels.
- **Quality** (`tt_render::Quality`, `Renderer::set_quality`, `g.flags.y`), presentation
  only like the style:
  - High evaluates the relief per pixel;
  - Medium reads the baked relief (a touch softer up close);
  - Low also draws the scene at `Quality::LOW_SCALE` (75%) and tonemap scales it up (not
    in pixel8), sharpening as it does: contrast-adaptive, bounded by the four neighbours,
    so edges firm up without halos (#652). The HUD has its own globals at the window's size, so it stays sharp.

  `settings.ron` `graphics.quality` is `Auto` (default), High, Medium or Low, on the
  Settings screen's Graphics tab. Auto's `quality::Governor` (tt-app) takes the median
  frame cost of every 90 frames: the GPU's pass timings if it has timestamps, else the wall
  time. Two windows over budget (GPU 13 ms, wall 19 ms, since behind vsync a frame is the
  refresh period) step it down. Only GPU headroom steps it back up. The tier it settles on
  is kept in `~/.terraform-tactics/quality`.
- `tt-render` owns zero game logic. If it needs sim data, add it to `SimEvent` or the
  snapshot, never a back-channel. `scene::to_f32` is the only `Fx → f32` conversion, for
  presentation.
- Entities are drawn from `scene::SceneSnapshot`, captured once per tick and interpolated.
  The scene's animation state is keyed by entity ids and timed on the scene clock, so a
  new match forgets it (`SceneState::new_match`: from `dress`, and whenever the clock goes
  back). Kept, the next match's moles, reusing the ids, flashed red in a frozen pose (#661).
- Lava glow is emissive terrain plus `lighting::lava_lights`. Particles are a 16k GPU pool fed
  from `SimEvent`s through the presentation RNG.
- **Sprites** come from the generated atlas `assets/generated/sprites.*`
  (`xtask/src/assets/art.rs`; a built-in fallback draws tinted boxes):
  - The atlases are stamped (#570): `cargo xtask assets` writes `stamp`, a hash of the
    generator's sources (`xtask/src/assets/stamp.rs`), beside each atlas; `tt-app`'s build
    script compiles the same hash in, and a windowed start with stale or missing atlases
    rebuilds them in the background from the workspace (`files::stale_art`,
    `files::rebuild_art`), saying so in the menu, then reloads them.
  - Art is drawn at `art::SPRITE_SCALE` (3) texels per world px (#438; effects and the HUD's
    art at 2, pixel8 at 1), recorded as `AtlasRegion::scale`, so a sprite's world size is its
    pixel size over that. At load, clear texels take the colour of the art beside them
    (`atlas::bleed_edges`, 4 px), so filtering never darkens an edge, and `sprite.wgsl`
    samples with a −0.5 mip bias, crisp at play zoom (#652). Solid things are lit as rounded solids (`Canvas::relight`), the
    atlas is mipmapped (`atlas::MIP_LEVELS`), and anything on the ground casts a soft contact
    shadow (`fx/shadow`; not in flat or vector). Pointed projectiles (`faces_velocity`) fly nose
    first and the rest spin. `trail: Some("fire" | "spark")` leaves sparks instead of smoke.
    A test fails if a weapon names a sprite the atlas lacks.
  - Moles are rigged (#442, `tt_render::rig`): body, tail, two feet, paw, eyes and mouth
    are separate `mole/*` parts placed every frame by `rig::pose`. Its inputs are a
    `PoseKind` (judged in `SceneState::build`), a gait phase from distance walked
    (`rig::STRIDE`) and damped springs (lean; squash kicked by landings, jumps, hits and
    recoil). Feet step on arcs, the body bobs and breathes, blinks are staggered, and the paw
    reaches along the aim and grips the held weapon. `RigState::smooth_feet` eases the
    sim's whole-pixel steps and step-ups. A mole thrown by a blast (`WormSnap::flung`,
    #487) tumbles head over heels with its speed (`PoseKind::Tumble`, wincing) and rights
    itself once at rest. `cargo run -p tt-render --example mole_motion` writes a contact
    sheet of it moving, the last row a point-blank bazooka throw.
  - Moles are soldiers (#739, the owner's "bulletproof vests"): every mole wears a flak
    vest (`mole/vest`: olive plates, a collar, seams, two magazine pouches, a webbing belt;
    `art::vest`, also on pixel8's whole frames) that rides the body's pivot, lean and
    squash, with a chest patch in the team's colour (`mole/vest/patch`, white art tinted by
    `team_color_linear`). Faces are set, not wide-eyed: smaller eye whites under a heavy
    lid of fur slanting toward the snout and a thick brow (`art::brow`).
  - Teams wear hats (#518): team content names one of `tt_content::team::HATS` (`hat`), drawn
    as `hat/<id>` on the head's pivot over the face (`scene::head_wear`; on whole frames in
    pixel8), turning with the head; the team marker and nameplate rise over it
    (`scene::hat_lift`). Every shipped team wears its own (Classic olive steel helmets, #673; knights' helmets,
    ninjas' headbands, pirates' tricorns, chefs' toques, astronauts' helmets, vikings' horns,
    robots' antennae). `cargo run -p tt-render --example hat_gallery [-- <style>]` writes a
    sheet.
  - Every living mole has a thin outline in its team's colour (#510, `scene::team_outline`):
    its parts' silhouettes shifted `OUTLINE_PX` in eight directions behind it, drawn solid by
    `sprite.wgsl` when an instance's tint alpha is negative. A small team glyph
    (`MARKER_PX`) sits on its head, under the nameplate.
  - Moles act (#516). Each weapon has a `rig::Hold` (`scene::hold_of`, from its launch kind,
    impact and category): guns level with a kick per round, launchers on the chest rocking
    back, throws wound back over the head as the charge builds then released, melee raised
    and swung through with a smear, charges set down kneeling, a radio (`mole/radio`) for
    strikes and call-ins, girders carried overhead, the paw thrust for tools, self-destruct
    puffing up. `PoseKind::Aim` holds it while the turn's mole may use it; `PoseKind::Act`
    plays `Hold::act_s` after each `Fired`. The rig says where the weapon goes
    (`RigState::grip`); the scene draws `held/<id>` (hand-drawn, for weapons whose icon is
    tilted or a symbol), else the round it fires, else the icon at a paw's size. Pupils are
    their own part (`mole/eyes/white`, `mole/pupils`) and follow `Frame::look`: the shot in
    flight, else the turn's mole, else ahead; the aiming mole looks along its aim. Moles
    near a lit charge, a walking bomb, a burning mine or a shot coming down cower
    (`PoseKind::Cower`: ducking, paw over the head, leaning away, sweating). Under
    `rig::HURT_HP` (30) a mole wears `mole/bandage` and stoops when idle; under `WEAK_HP`
    (10) it trembles. Older atlases fall back to `mole/eyes/open` and skip the new parts.
    `cargo run -p tt-render --example mole_actions` writes a sheet of every hold.
  - Moles react, idle and emote (#516, `rig::Reaction`, `PoseKind::React`). A weapon hit
    on an enemy makes the shooter's team cheer, a kill gets the shooter a fist pump, and
    hurting their own team gets a facepalm (from `Damaged`/`Died` with a shooter; staggered,
    the stronger feeling winning). Moles left alone a few seconds idle (look around,
    scratch, yawn, dig), and the turn's mole, still for 3 s with under 10 s left, glances at
    its watch. G (`Action::Emote`) plays the next of wave, laugh, point and dance: it goes
    round the chat relay as `/emote <name> <team>` (accepted only for a team the sender
    plays; never in the input log or replays) and plays on the turn's mole, or on all the
    team's moles off turn (`SceneState::emote`). pixel8 has frames for the cower, cheer,
    facepalm and emotes (`worm/cower`, `worm/cheer`, …; `art::Pose::paw`).
    `cargo run -p tt-render --example mole_reactions` writes a sheet of them.
  - pixel8 keeps whole frames (#331, #409; `art::Mole::Frames`): an 8-frame walk stepped by
    distance (`WALK_STRIDE`), `idle_frame` breathing, aim, tool, `worm/die` and `worm/drown`
    frames. Drowning sinks and fades and leaves no gravestone.
  - Gravestones are presentation: they fall onto the ground found under the dead worm
    (`grave_floor`, `step_grave`), fall again when it's carved away, and sink in the sea.
  - Winners hop at the end (`hop_height`, #423).
  - **Gadgets** (#600): mines, barrels and charges are drawn at their physical size (a
    mine about a third of a mole wide, `obj/mine` 12 × 7 px; a barrel about a mole tall;
    dynamite a taped bundle half a mole tall). Ordinary rounds draw at 72% of their art
    (`scene::round_scale`: a grenade about a third of a mole, a rocket half a mole long);
    set pieces (anvil, meteor), walking bombs and pieces already at size as drawn. At rest they lie along the ground: the
    snapshot gives each resting one the slope under it (`ground_tilt`, `ObjSnap::tilt`,
    `ProjSnap::tilt`; level when balanced on an edge; a projectile under ½ px/tick counts as
    resting) and `SceneState::spin` eases onto it; flying, they tumble with their speed. A
    mine's light (`obj/mine/led`, `mine_light`) blips red every 1.2 s when armed, blinks
    hard with a glow while its fuse burns, and is dark on a dud. Dynamite's fuse
    (`SceneState::fuse`) is drawn live, burning down its curl with a flickering spark and
    a spray of sparks. A dud fizzles (sparks and a grey puff) and shows a small plated
    "dud" tag (`HudState::tag_text`). A lit jetpack (`WormSnap::jetpack`) is worn on the
    mole's back (`mole/jetpack`, `SceneState::jetpack`) with twin flame jets: long while
    thrusting (read from the change in velocity: less than gravity's pull down, or a
    sideways push), a flicker coasting, a pilot light parked. `cargo run -p tt-render
    --example gadget_gallery` writes a sheet (gadgets, a jetpack flight, then thrown
    rounds beside a mole).
  - **Ordnance is issued kit** (#746): rounds are matte olive drab, gunmetal and brass
    with stencil bands (`art::rocket_banded`, `art::drab`): a segmented frag grenade with
    its spoon and ring, the cluster a banded canister with bomblet ports, the flask a
    stoppered brown field bottle, the sticky bomb a charge in ochre glue; joke weapons stay
    funny but painted straight (a muddy turnip). Guns in the grid and in a mole's paw have
    a receiver, port, sights, trigger guard and furniture (`icons::gun`). A leader special
    shows its card's badge (`icons::SPECIALS`); `no_listed_weapon_shows_the_fallback_badge`
    fails if any listed weapon would show the plain disc.
  - **Flames** (#551): each `tt_sim::fires` flame draws a looping flipbook (`fx/flame`,
    `fx/flame1`, `fx/flame2`, picked and staggered by its slot; `scene::flame_look`), HDR
    just past 1 at its root, flickering in size and brightness, leaning with the wind, and
    guttering smaller, redder and dimmer over its last third of burn (`FireSnap::burn`).
    `lighting::fire_lights` gives each 40-px cluster a flickering warm light, set as steady
    lights with the lava's. `cargo run -p tt-render --example fire_gallery` writes a sheet.
  - **Tracers** (#511, `tt_render::tracers`): every `Ray` draws as strokes (stretched
    `hud/white` quads, HDR so they bloom), styled from the weapon's content by
    `TracerStyle::for_weapon`: `Bullet` and `Burst` (a hot head racing out at 7200 px/s over
    the line it leaves, a muzzle star), `Rail` (pierce ≥ 2: a lingering beam and glow),
    `Bolt` (`Beam`: a forked, flickering bolt), `Frost` (`Freeze` or `Ice`) and `Flame`
    (`Beam` + `Fire`: fire particles along the line). The puff where it stopped follows the
    material (`Impact`: dirt, snow, stone chips and sparks, ice shards, metal sparks, embers).
    The app calls `Renderer::set_weapons` with the match content. `cargo run -p tt-render
    --example weapon_gallery` writes every ray weapon's shot as a contact sheet.
  - Blasts have character (#512, `tt_render::blasts`). Each weapon's blast has a `Style`
    judged from its content (`Style::of`: tags, effects, impact cue; the same reading as the
    audio's element layers): `Frag`, `Puff` (bullets and punches: dust and sparks, no
    fireball), `Fire`, `Ice`, `Acid`, `Electric`, `Holy` (the thunder grenade) and
    `Nuclear`. `Renderer::set_weapons` learns the table at match start; an `Explosion`
    looks its weapon's style up. A blast layers a flash (`fx/glow`), a 20-frame fireball
    flipbook (`Style::flipbook`: one of three warm variants, `fx/blast`, `fx/blast1`,
    `fx/blast2`, by the blast's seed, or the neutral `fx/burst` tinted for ice, acid,
    electric and holy; timed by its animation, about 1.15× the crater wide), a shockwave ring
    (`fx/ring`), crawling arcs and a pillar of light (`fx/streak`), all HDR-bright on the
    Overlay layer (at most 24 at once); GPU particles for sparks, embers, shards and
    splatter; and CPU puffs (`blasts::Puff`, at most 600) for a smoke column that rises,
    spreads and drifts with the wind for 3–6 s, acid fumes and bubbles, and a nuclear
    mushroom. Lights take the style's colours. Each graphics style draws its own (#550):
    flat swaps the glow and flipbook for two solid discs in the style's colours
    (`Style::flat_discs`); pixel8 and flat draw particles as their shape with hard edges
    (not whole quads, which made smoke into squares); vector keeps its outlined art.
    `blast_gallery -- <style>` draws the sheet in any style. A frozen mole stands in a translucent ice
    block (`fx/iceblock`); a poisoned one bubbles. `cargo run -p tt-render --example
    blast_gallery` writes a sheet of every style over time.
- **Parallax** (#576): each theme is a stack of 5–7 layers (`content/themes/*.ron`, mirrored
  by `background::builtin_layers`), hazed by distance.
  - Besides hills, mountains, skyline, canopy and clouds, the shapes are `Forest` (a pine
    line with clearings), `Mesas`, `Dunes` (slip faces), `Icebergs` (faceted), `Spires`,
    `Volcano` (a cone with an animated ash plume lit from the crater), `Ruins` and `Kelp`
    (strands swaying with time).
  - Mountains are peaks joined by straight flanks, with ridged detail, so passes are
    V-shaped, never hanging curtains. Their faces are shaded down from a smoothed crest
    (`broad_surface`, the column table's `w`) and lit by the flank's broad slope, so the
    crest's small jags don't run down the face as vertical streaks (#652).
  - Two cloud bands drift at different speeds, and distant flocks of birds cross the sky
    in grassland, jungle, urban, desert and arctic (`sun.w` in the uniform).
  - `cargo run -p tt-render --example background_gallery [-- <theme>]` writes the sheet,
    or one theme at 1080p.
- **Atmosphere** (#439; classic, pixel8 and mono): parallax layers fade into the sky's
  colour by distance (1 − parallax), most of all low down, and glow on the sun's side; the
  sun has a wide halo and faint, slowly turning shafts. The band above the horizon glows in
  the sun's colour (#460). Clouds are domain-warped cumulus lit on the sun's side with
  shaded bellies; slopes are lit by the silhouette's slope (mountains add ridged gullies and,
  in grassland and arctic, snow on the peaks), with a broad brush texture. Classic's tonemap adds a light split
  tone (cool shadows, warm highlights) and a soft vignette, and a field-worn grade (#673):
  colour pulled back a fifth below the highlights, shadows toward a smoky olive, a firmer
  mid-tone contrast, a stronger vignette and faint moving film grain. Grassland's palette is
  field olive and khaki under a steel sky; the desert is dusty khaki under a hazy one, the
  arctic slate and steel, the city ash and soot, alien worlds dim slate with a cold glow,
  the seabed murky (#673). Blast smoke is soot, not grey fluff, and its column lingers.
  Meadows hold more scrub than flowers, and battlefields carry the fight's leavings:
  `decor/sandbags`, `decor/stakes` (wire on stakes), `decor/helmet`, `decor/casing`.
- **Weather motes** (#440, `tt_render::motes`): the theme's motes (leaves, snow, sand,
  embers, dust, spores, bubbles) drift with the snapshot's wind, drawn procedurally by
  `motes.wgsl` from a scroll offset per depth layer (no particles, no RNG). Two layers sit
  behind the terrain (small, faint, hazed toward the sky, with parallax) and a sparse, fainter
  one in front. Running rain, snow and sandstorms (`SceneSnapshot::weather`) replace them,
  fading across; a strong wind thickens snow and sand and draws snow into blizzard streaks.
  `cargo run -p tt-render --example weather_gallery` writes them all.
- **Lighting and post:** `LightState` turns events into up to 64 point lights in one
  instanced draw blending `scene × (1 + light × coverage)`. Coverage is the HDR alpha, which
  sky and parallax write as 0, so blasts never light the sky (#162). On the terrain, lights
  read its edge distance field and shade by the same rounded-slab normal as `terrain.wgsl`,
  so faces turned to a blast catch it (#439). `post` is dual-filter
  bloom (½ to 1/32 resolution, soft threshold at 1.0); tonemap adds it and the
  aberration pulse. `PostParams::OFF` turns it all off.

### 10.4 Camera

`CameraController` (log-space zoom and follow are critically damped springs, stepped in
closed form, #409):
- It follows the active entity with lookahead and frames projectiles in flight (centroid,
  zoomed out to fit). A charge resting on its fuse doesn't count, so Retreat follows the worm.
- After a shot it holds on the outcome (the fastest hurt worm, else the last blast) for 1.5 s
  and through Settle (`Game::follow`, #254). Between turns it stays on the outcome, then a
  falling crate, and never cuts back to the shooter (#347).
- Explosions add trauma (`on_explosion`) and, with `auto_zoom`, a zoom punch. Shake has
  weight (#590): a blast also kicks the view (a springy offset, `KICK_HZ` 4.2, damped 0.38)
  so the picture jumps away from it, far blasts are felt less, and big blasts shake slower
  (`SLOW_SHAKE_HZ`) than small ones rattle (`FAST_SHAKE_HZ`). The heaviest shakes (trauma
  past `ROLL_FROM`) also roll the picture, a slow sway up to `MAX_ROLL` (1.5°), which
  tonemap applies to the scene (zooming just enough to keep the corners covered;
  `FrameParams::roll`), never the HUD, and not in pixel8. Hot air shimmers (#550): for
  `HEAT_S` (2.2 s) after a hot blast (`Style::heat`: none for puffs and ice) and over lava
  and fires (warm steady lights), tonemap wavers the picture inside up to 8 discs
  (`LightState::heat`, `Globals::heat`); not in flat, vector or pixel8. A nuclear blast smears the
  picture outward from it for `lighting::BLUR_S` (0.7 s; `LightState::zoom_blur`, eight
  taps in tonemap, scaled by the aberration setting). A hard landing on screen
  (over 4.5 px/tick, `Game::feet`) thumps it down (`thump`). Blasts of `shake` ≥ 0.7 on
  screen flash it warm-white for 0.12 s under the HUD. `settings.ron` `shake` (0–1, a
  Settings slider) scales all of it, punch and flash included; `shake_never_moves_the_hud`
  checks the HUD. A weapon hit
  of 25 HP or more on a mole freezes local matches for 60–100 ms (hit-stop, #497,
  `game::hit_stop_for`): like a pause, nothing steps and no input goes out, so the authority
  waits; only the shake moves. Online matches skip it. Shake lives
  only in `render_camera()`; the HUD never shakes.
- Default zoom is by on-screen worm size (#260, #411, #510): a match opens on the whole map
  for 1 s (`ESTABLISH_S`), then eases to `play_zoom` (`viewport.y / 400`, so a standing mole
  is about 6% of the screen's height). `=`/`-` zoom, V toggles the whole map, Z recentres.
  While the turn's mole stands aiming an angle-aimed weapon, the camera leads along the aim
  by `AIM_LEAD` (22%) of the view's width (`Game::aim_lead`), except while the mouse aims
  (the view would slide under a still pointer and drag the aim after it).
- A pan or wheel zoom sets `manual`, which stops the follow until Z, a new turn, a shot
  (#154), or the local player moving or aiming the mole (#585).
- **Follow feel** (#585): the turn's mole sits in a soft zone (`dead_zone`,
  `MOLE_DEAD_ZONE` 22% × 28% of the half-view) so its steps don't make the world swim; a
  wide one (70%) while the mouse aims it, so the view never slides under a still pointer.
  Projectiles and outcomes are followed exactly. A long way to go eases at down to 0.45× the
  follow rate (a cinematic hand-over, not a whip pan). Once caught up, a target past
  `keep_in_view` (80%) of the half-view is drawn back at `KEEP_RATE` (30/s), never past
  `HARD_KEEP` (95%), so a shot reaching the edge of the view doesn't stop dead on screen;
  while the view chases something fast (`chasing`: locked on, over 120 px/s) the map's
  bounds give way and it eases back inside afterwards, so it neither brakes at the map's
  edge nor lunges once the shot has left. A flight of more than
  1.5 half-views (a turn's hand-over) swoops (`swoop`): it pulls back to as little as 55% of
  the zoom as it goes and settles in as it arrives. A shot in flight is framed with where
  it will be `SHOT_LOOK_S` (0.9 s) later (`Game::fit_projectiles`), so a fast shell pulls
  the view back. The zoom runs from 0.9× the whole map to 2.5× play zoom (`max_zoom`, by
  the window's height). Drag pans and the wheel zooms round the pointer. There is no edge
  panning: with pointer aim, aiming toward an edge would scroll the view.
  `a_shot_stays_on_screen_and_the_view_never_jumps` scripts a shot through the keys. The
  camera follows where things are drawn (#578, `Game::drawn_worm`, `drawn_projectile`: the
  last two ticks by the interpolation factor), never a tick's raw position, so above 60 Hz
  it glides; `a_shell_glides_at_144_hz` plays a shot at jittered 144 Hz frames and checks
  the shell's drawn speed never stalls or doubles. F12 shows `perf::PerfGraph`: fps, frame
  and GPU time, the quality, the costliest passes and a frame-time graph. The bounds stretch only
  on an axis the target has left the map by, and the camera eases back inside afterwards.

### 10.5 Graphics styles (#121–#125)

The player chooses how the game looks. Styles are **presentation only**: the sim, replays,
netcode and content hash never see them, players in one match may differ, and switching is
instant.

| Style | Look |
| --- | --- |
| `classic` | procedural crust-and-fill terrain, painted sprites, HDR lighting, bloom, filmic tonemap (default) |
| `pixel8` | 8-bit: about 320 px tall, nearest-neighbour upscale, 32-colour palette with Bayer dithering, no bloom |
| `vector` | crisp outline strokes on every silhouette, smooth gradients, no noise |
| `flat` | solid fills with at most two tones, no lighting or bloom |
| `mono` | one hue at each colour's luminance (user tint, sepia by default), high contrast |

Rules:
- **The sound follows the style** (§16, #441): orchestral for classic and mono, chiptune
  for pixel8, synth for vector and flat, so the look and the sound never mix eras.
- **One renderer.** `tt_render::style::GraphicsStyle` drives the `g.style` uniform (index plus
  the mono tint); passes branch on it or pick a pipeline variant cached per style.
  `Renderer::set_style` takes effect next frame.
- **Art per style is generated:** `cargo xtask assets --style <s>` writes
  `assets/generated/<s>/` (pixel8: 2 × 2 blocks; vector: a 1 px outline; flat: three-tone
  posterize; mono uses classic), falling back to classic (`GraphicsStyle::atlas_dirs`).
- **The HUD follows the style** but keeps §11.4 in every style: 14 px minimum text,
  glyph-plus-colour team identity, colour-blind-safe contrast.
- **Selection:** `settings.ron` `graphics: (style, mono_tint)`, picked on the Settings
  screen's Graphics tab (#556: a card per style with a line on its look, five mono tints),
  applied live on Save (`apply_style`: renderer, atlas, music voicing), and F9 in debug
  builds.
- **pixel8** is mostly tonemap: one HDR sample per block (`pixel8::block_px`, 3 px at 1080p)
  with the camera snapped to blocks; `pixel8::palette` gives 32 colours per theme (16 fixed,
  including the 8 team colours, then sky and material colours); the HUD samples on a
  1/540-of-height grid so text reads as a pixel font.
- **vector** strokes use `stroke(d_screen, half_px)` in `common.wgsl`, so lines keep their
  width at any zoom; **flat** draws solid sky bands and two-tone water; **mono** is
  `mono_map` (tonemap and HUD), with team greys `MONO_TEAM_LEVELS` 8.5 L* apart.
- **Verification:** `tests/style_matrix.rs` renders 5 styles × 8 themes with no validation
  errors and per-style checks (pixel8 ≤ 32 colours in 2 × 2 blocks, flat ≥ 95% solid, vector
  under half classic's fine texture, mono one hue). `cargo run -p tt-render --example
  style_matrix` writes the review images.

---

## 11. UI/UX (`tt-ui`)

### 11.1 Split, menus and the app shell

- **HUD/overlays:** custom, through `tt_render::hud`'s batcher. Pixel-crisp, themeable,
  legible. Not egui.
- **Menus, lobby, scheme editor, map editor:** egui 0.37 (`tt_ui::menu`, #63), styled by
  `menu::apply_style` with the HUD panels' skin (#333) and a hand cursor over clickables.
  `Menu::show` returns a `MenuAction`, which the app performs. egui goes through
  `egui-winit` and `egui-wgpu`; texture deltas must be applied, then cleared.

The menu experience (`tt-app`):
- **Intro** (#422, `splash`): a 3 s title card (the logotype drops and lands with dust, the
  mole pops up and blinks) with the `ui/intro` sting, fading into the menu. Any key skips.
  Not before command-line matches or replays, nor with `settings.ron` `skip_intro`. In the
  browser it waits for the page's "Click to play" (`<body data-tt-started>`), which also
  starts sound. The mole is the `splash` atlas, drawn at 6× (`Canvas::scaled`).
- **Logotype** (#747): `splash/logo` (`art::logotype`), TERRAFORM in chunky stencil letters
  (`art::stencil_letter`, with the bridges a stencil leaves) over TACTICS between bars,
  in the brand's warm orange worn to the primer at the edges, inked and extruded into a
  dark block. The intro drops it in with the mole peeking over its top right; the hub
  and every screen's header show it (`Menu::logo`, set by the app; without the art the
  name is set in the UI font). Hub tiles are stamped plates: tight corners, corner rivets, titles in
  capitals, and a hazard-stripe band along Quick Match's foot.
- **Backdrop** (#412, `backdrop`): behind the menus, a small local match in a theme and map
  type picked from the clock, with `Game::idle` running its clock without stepping (moles
  breathe, the sea moves, the camera drifts over 90 s). Each screen sits on a translucent
  card (`menu::card`) under a logotype. Menus play `music/menu` and the theme's ambience.
- **Transitions** (#424): matches fade in from black over `FADE_S` (0.4 s); quit, restart and
  new match fade to black first (`Game::veil`), and the menu fades back in. `MenuSounds` plays
  `ui/hover` on entering a clickable or moving focus and `ui/click` on activation. The Lobby
  card shows a spinner and one of `TIPS` loading tips (`tip-<n>`).
- **Screens:** the hub (`Screen::Main`), Custom match (`Screen::Play`, shows the scheme's
  description), Multiplayer, Workshop, Host, Join, Replays, Settings (#556: tabs Sound,
  Display, Graphics, Controls, fixed above the scrolling body; volumes as percentages in
  one column; the style picker; bindings grouped by `Group` with translated names
  (`Action::label_key`) and keys as chips with a × on hover), the scheme and map editors, and
  Lobby. Custom match and Host show the map they'll play (`tt_ui::map_preview`, the game's
  own pipeline on the setup's type, theme, size and seed, #674) and a **New map** button
  that rolls a new seed; Back and Start stay in a footer. Esc and Back go to `Screen::parent`: Host and Join to Multiplayer, the editors to
  Workshop, the rest to the hub.
- **Hub (#534):** large tiles (`menu::tile`, icons drawn as shapes) that lift and light
  under the pointer or the focus; arrows, Tab and the pad move between them. **Quick Match**
  has the focus at start; Enter deals three battles (#690, `Screen::Deal`, `tt_ui::deal`):
  each a map type, theme, preset and modifier roll on its own seed from `Menu::entropy`
  (seeded from the clock), never two sharing a map type or preset, weighted away from
  `settings.ron` `recent_battles` (the last 12 `scheme/map` played). Enter plays the first
  (1 vs AI at the level picked on the row under the tile), arrows move, R rerolls a card,
  and each card shows its map (one preview made a frame), rules and modifiers. A battle
  code (`scheme.map.theme.<size><modifiers>.<seed base 36>`, `Battle::code`) copies from a
  card and pastes into Custom match's Battle code field (`Menu::apply_code`). A local start records its choices in `settings.ron`
  `last_match` (`LastMatch`); Quick Match reuses the scheme, level and size, and Custom
  match restores them all. Tiles for Campaign, Training, Daily and Teams join the hub as
  those features land. After a match the menu takes back the game's `settings.ron`
  (`Menu::refresh_settings`), so saving Settings doesn't undo what the match wrote.
- **Modes:** Menu → Starting (`Game::new_with` on a worker thread; the Lobby screen shows the
  code from `on_code`) → Playing. Command-line match flags skip the menu (`Args::direct`)
  but still go through Starting, so `--host` shows its code (#265). Esc pauses; Q Q saves the
  replay and returns to the menu.
- **Rematch** (#668): on the end screen the host's R (same seed) or Enter (next seed), or
  R R on its pause card, saves the replay and calls `Game::rematch`, which starts the next
  match on the same session's connections (§12.5) and returns a `game::Pending`: finished in
  the frame for a local match, on the Lobby screen ("Starting the rematch") while remote
  players rebuild. A joined player's end screen says "Waiting for the host to start a
  rematch" (its R and Enter only say so); when the host's rematch arrives,
  `Game::host_rematched` raises `Request::Follow` and it follows the same way. A replay's R
  starts a fresh match.
- **Strings** (#69): Fluent tables in `crates/tt-ui/i18n/<lang>.ftl` (`i18n::Strings`; en-US
  complete, fr partial; `settings.ron` `language`). Lookups fall back to en-US, then the key.
  Tests check every table parses, has only en-US keys, and every key the code uses exists.
  The main menu, Settings, tips and weapon descriptions are converted; other literals move
  over as they're touched.
- **Map editor** (`tt_ui::map_editor`, #65): generates any type from its `ParamSchema`,
  paints with a round material brush (mouse or keyboard), validates the grid as an
  `imported` map, imports content maps or PNGs in `PALETTE`, and saves `content/maps/<id>.*`
  only after a passing check. This is why `tt-ui` may depend on `tt-mapgen`.
- **Fits any window** (#571): a screen's card stops inside the window and scrolls its body
  (`menu::card`); Settings keeps Back and Save in a footer under it (`card_with_footer`).
  `every_screen_fits_a_laptop_window` checks every screen at 1280 × 720 and 1366 × 768.
- **Tests:** keyboard-only navigation runs headlessly in `tt-ui`;
  `every_menu_screen_renders_offscreen` and `pause_card_and_end_screen_render_offscreen`
  (tt-app) write `target/screenshots/*.png` for review.

**Browser** (#373, `tt-app/src/web.rs`):
- winit's web loop on `#tt-canvas`; errors and panics go to the console and `#tt-error`. The
  query string stands in for flags (`?scheme=pro&ai=1&seed=3`). Clocks are `web_time`.
- No threads: background jobs run after the next frame and the host is inline. AI turns plan
  in a Web Worker (#377, `src/ai_worker.rs`, `web/ai-worker.js`), a second copy of the same
  wasm module, by message only (no `SharedArrayBuffer`). It rebuilds the match from the header,
  steps to the same tick, checks the checksum and plans; any failure falls back to inline
  planning under `WEB_THINK_MS` (60 ms).
- No QUIC (`LobbyCode` is uninhabited on wasm). Browsers join native hosts over WebTransport
  (#399, `tt_net::wtweb::WtWebClient`, `?join=wt:…`, secure contexts only) and play each other
  over WebRTC (#401, ADR 0004, §12.3): the host's invite link (`?join=tt1-…`) and the joiner's
  reply carry the signalling through the page's `#tt-net` panel, since egui can't paste.
  `Game::prepare` returns a `game::Pending` polled once a frame; a rematch (§12.5) is polled
  the same way.
- **Packaging** (#374): `cargo xtask web [--serve [ADDR]] [--smoke] [--skip-build]` builds every
  style's atlases and `tt-app` (the `web` profile), runs `wasm-bindgen` at the `Cargo.lock`
  version and `wasm-opt -Oz` if installed, and fails over `web/budget.ron` (gzipped). `--smoke`
  runs headless Chromium on SwiftShader: the menu, 5 s of an AI match on WebGPU and WebGL2,
  two browsers over WebRTC, and two joining a native `tt-server --listen` over WebTransport,
  each stepping 600 ticks without desync. The page reports `<body data-tt="playing">`,
  `data-tick` and `data-net`. It isn't in `cargo xtask ci` (needs `wasm-bindgen-cli`).

### 11.2 In-match overlays

| Overlay | Content | Behaviour |
| --- | --- | --- |
| Team bar (top) | a plate per team: glyph on a badge ringed in its colour, name, a lit health bar, the number (two columns past four teams) | a hit drops the fill and leaves a ghost that holds 0.5 s then drains; the playing team's plate is outlined in gold, breathing, with a chevron (#579) |
| Nameplates | name, a health bar in the team's colour and the number on a plate (`hud::PLATE`), team glyph above each living worm; damage tallies (#567): number and fill hold while a shot plays out or the Reckoning runs (`TurnSnap::waiting`, `reckoning`), then count down with `ui/tally` ticks every 5 HP; the white ghost waits 0.5 s after the count, then drains; a heal shows and flashes green at once; low health pulses; a doomed mole (`WormSnap::doomed`) ends on a pulsing skull (`hud/skull`) (#572; `settings.ron` `health_display`: `BarAndNumber`, `Bar`, `Number`) | fade by on-screen worm size and during flight; stack when they overlap; slide inside the screen at its edges (#636) |
| Wind (bottom centre) | eight segments each side lit by strength (blue, orange, red), the signed value | chevrons stream the way it blows, faster when strong; the gauge eases (#579) |
| Turn timer (top right) | a dial: the seconds inside a ring of pips that empties as the clock runs; gold with RETREAT under it in retreat; a circling pip and "..." while a shot plays out | pulses red under 5 s (#579) |
| Round clock (under the dial, #647) | a skull and the match time left to sudden death (M:SS; turns left when the scheme has no time limit; "Next turn" once it's up; "Sudden death") | amber under 2 min, pulsing red under 30 s; at 5 min, 1 min and time up a red banner and the `ui/warning` sting, and sudden death's start a big banner and `ui/sudden` (`HudState::take_round_cue`); the pause card shows the match time |
| Held weapon | the selected round in the worm's hands along the aim | Overlay layer |
| Weapon grid (`Tab`) | icon cells by category, ammo badges, padlocks, a header with icon, name, description and a how-to line quoting the player's keys (`weapon_grid::how_to`, #575; the pane widens to fit it); with crafting, a Craft tab (K, or Q / E in the pane): the team's materials and a card per recipe with its inputs as owned / needed, lit green when craftable (#609) | keyboard and mouse; slides in from the right like a pane (0.2 s, a small overshoot, rows a beat apart, the world dimming; out in 0.14 s) with `ui/open` / `ui/close` swishes (#588, `WeaponGrid::animate`); input works from the first frame |
| Aim panel | the weapon's icon in a well, name and ammo, settings as chips (angle, 0.1° with fine aim; fuse; bounce; girder angle; shots left), a hint quoting the player's own keys, the power bar; a dotted aim line with a power wedge; the optional arc (C) | slides in like a pane as a weapon comes to hand, out when the turn moves on (#579); no hints on others' turns |
| Action prompt (#575) | under the turn's mole, a keycap and a verb for what to press now (`HudState::action_prompt`: "Enter / Click hold to charge", "release to fire", "Space let go", "Click choose where", "detonate"), naming the click when `pointer_aim` is on | loud for `PROMPT_LOUD_S` (4 s) after the turn starts or a weapon comes to hand, then quiet (45%); only on this player's turn |
| Power ring (#575) | while charging, 32 dots round the mole fill clockwise from the top, yellow to orange, a white notch where the team last let go; the prompt moves below it | the eye stays on the mole |
| Crate ping | off-screen crates as edge markers (`hud::edge_marker`) | |
| Event banner | telegraphed environmental events and sudden death | |
| Chat | bottom left | T opens, Enter sends, Esc cancels; lines fade after 12 s |
| Net status | waiting/dropping peers (amber), desync (red), online `PING · DELAY · BEHIND` | `Game::net_status`/`net_stats`; `settings.ron` `net_stats` |
| Turn banner, marker | "TEAM 2 - Boris (AI)" for 1.5 s, an arrow over the worm while it can act, "NEXT: TEAM" in the Interlude | `HudState::announce_turn` |
| Floating text | damage numbers (one per mole for what it took while the shot played out, popping as the tally starts, #567; else merged within 0.3 s; rising eased), pickups, heals, status changes | `HudState::on_events` |
| Kill feed | last 3 deaths with glyphs, 4 s | bottom left, stacked above the aim panel as it slides (#705) |
| End screen | winner banner in its colour with glyph, a stats card (damage, kills, turns, best shot; winner's row lit), key caps; confetti, fanfare, hopping winners | Enter next seed · R rematch · Esc menu (a joined player waits for the host's choice) |
| Pause | a card of key caps: Esc resume, Q Q quit, R R restart, S S surrender, O tips off | local matches stop; online plays on |

Implementation:
- **Layout** is `tt_ui::hud`, drawn by `tt_render::hud::HudBatch` in one draw (rects, panels,
  atlas icons, SDF text) after tonemap. `HudBatch::panel` is the skin (#333): a rounded
  rectangle with a thin outline and a top bevel (flat drops them, pixel8 steps the corners),
  in warm ink with a gold bevel and cream text (#463); the egui menus share the palette.
- **Text** is the generated SDF font, Roboto Medium (`xtask/fonts/`, ASCII subset,
  proportional). `cargo xtask assets` writes its metrics to `tt-render/src/font_metrics.rs`
  so `HudBatch::text_width` stays pure; a test fails if it's stale.
- **Team identity** is the Okabe–Ito colour plus the `glyph/<n>` shape, also drawn in the
  world over every living worm. Sprites tint with `team_color_linear`; the HUD uses sRGB
  `TEAM_COLORS`.
- **Weapon grid** (`tt_ui::weapon_grid`): rows are the §7.3 categories, so digit *d* jumps
  to row *d*. Arrows or the mouse move it (`cell_at`, the same layout as drawing); Enter,
  Space or a click selects; Esc closes. Keys held when it closes stay swallowed until
  released. Cells are `weapons/<id>` icons drawn by `cargo xtask assets`
  (`xtask/src/assets/icons.rs`; the flight sprite where there is one, #421). Rows have a
  category colour strip. Descriptions are presentation, in the i18n tables
  (`weapon-desc-<id>`). Availability comes from `World::weapon_status`; fragments are hidden.
- **App overlays** (pause, end screen, chat, toasts, controls card, tips) are drawn in
  `tt-app` with shared `keycap`/`keycap_row` helpers and confetti from `confetti.rs`.
- **Sizes** scale with `HudStyle::scale` (`settings.ron` `hud_scale`, 1–2) and never go below
  14 px (`hud::MIN_TEXT`). Narrow windows shrink the grid and keep the aim panel on screen.

### 11.3 Controls (defaults, all rebindable)

```
Movement        A D  (← →)    walk        (hold Shift: careful step)
                W S  (↑ ↓)    aim         (hold Shift: fine aim; riding, W S drive)
                Space         jump        (again while crouching: high jump)
                Backspace     back-jump
Weapons         Tab           weapon grid
                1–9           category
                F1–F10        quick slots (F1 bazooka, F2 grenade, F3 shotgun; in the grid,
                              pin the highlighted weapon to that key, #501)
                Q / E         previous / next weapon in the category
                `             swap back to the weapon held before (#501)
                R             cycle variant (vehicle weapons when riding; bounce; girder angle)
                K             craft (the weapon pane's Craft tab; Q / E switch tabs there)
                right-click   weapon wheel (pad: right-stick click, #522)
Firing          Enter, F      hold to charge, release to fire; tap for fixed power (#407)
                Space         while charging: cancel (#491)
                1–5           fuse seconds (timed weapon selected)
Targeting       Ctrl + arrows, or the mouse   move the cursor; Enter/Space/click confirms
                Ctrl + Tab    jump the cursor to the next enemy
Vehicles        E             enter / exit;  W A S D  vehicle controls
Utility         Z             recentre camera;  V  whole map;  = / -  zoom
                X             switch worm (Manual worm select)
                C             trajectory arc (if the scheme allows)
                H             controls card;  T  chat;  G  emote;  F5  replay bookmark
                Esc           pause
                F11, Alt+Enter  fullscreen (window level, not rebindable, #425)
                F12           performance overlay (window level, #578)
```

- `tt_ui::input` maps winit `KeyCode` names (and `Pad*` names from `tt-app`'s gilrs
  `gamepad` module) to actions. It emits held `Buttons` plus at most one queued `Command` per
  tick; `LocalEcho` is the §12.4 prediction.
- **Aim by pointing** (#522, `settings.ron` `pointer_aim`, default on): while this machine's
  human aims an `Angular` weapon in Aim or Charge, the mouse pointer or a pad's right stick
  (`gamepad::stick_aim`) sets the aim (`Game::point_aim_tick`, `tt_ui::input::point_aim`).
  Aims go out as ordinary `Command::SetAim`s, only when they change, and
  `InputMapper::set_aim` keeps just the latest one waiting, so no other command waits long;
  pointing behind the worm sends a one-tick ←/→ tap (`InputMapper::tap`) that turns it,
  on foot, not mid-charge, at most once per input delay. The aim keys take the aim back,
  walking takes the facing back from the mouse until it moves again. The left mouse button
  holds FIRE (`Game::mouse_fire`) unless the grid or a targeting cursor takes the click. No
  replay or protocol change.
- **Weapon wheel** (#522, `tt_ui::weapon_wheel`): right-click (a click, not a drag, which
  still pans) or `WeaponWheel` (`PadRightThumb`) opens up to 8 slices round the pointer or
  the screen's centre: the team's recent weapons, then its quick slots, usable ones only.
  The mouse, the right stick or the arrows point; a click, Enter or `PadSouth` picks (an
  ordinary `SelectWeapon`); Esc closes. While open the mapper treats it like the grid
  (`set_grid_open`), so the mole doesn't move or fire. The controls card lists the mouse
  rows.
- **Pad in the menus** (#522, `menu::pad_menu_key`): the d-pad or left stick moves focus
  (as Tab / Shift+Tab), South is Enter, East and Start are Escape, the shoulders are arrows.
- **Rumble** (#522, `settings.ron` `rumble`, 0–1): `Game::queue_rumble` turns each tick's
  events into rumble (this machine's shots, blasts by size and nearness to the view, hits on
  its moles, hit-stop) and `gamepad::Pads::rumble` plays it on every pad that can (not in
  browsers). Both settings are on the Settings screen.
- Bindings live in `~/.terraform-tactics/settings.ron` (missing fields take defaults). They
  clash only within an action group, so digits can mean fuse or category. The Settings screen
  rebinds with conflict detection (#67): click a key to replace, + to add, x to remove; the
  window loop forwards raw key names while it waits (`Menu::capture_key`).
- WASD is the main cluster (#478); the arrows are bound too. A riding worm's W and S
  (also bound to the vehicle) drive it instead of aiming (`InputMapper::set_riding`).
- `Settings::migrate` updates old saves: the pre-#407 Jump/Fire defaults (#416), the old
  F11/F12 quick slots (#425), arrows-only movement (#478), and gives keys added since
  (` swap-back, G emote) their default when free.
- Each local human team starts its turn holding the weapon it last picked, or the bazooka
  (`Game::restore_weapon`, sent as an ordinary `SelectWeapon`). ` swaps back to the one
  before (`Game::prev_weapon`); with the grid open, an F-key pins the highlighted weapon
  to that quick slot and saves it (`UiAction::AssignSlot`), and cells show their slot key.
- Retreat (#501): on a local player's turn the camera drops the outcome and returns to the
  shooter at once, and the weapon panel says `RETREAT! 2.4s - get clear`.
- Cursor weapons (`FreeCursor`, `Trajectory`) show a crosshair starting on the worm (under
  the mouse pointer when the mouse is in play, #575), kept on the map and followed by the
  camera. A right-click while choosing cancels (`Game::cancel_targeting`: back to the
  weapon held before, or the bazooka) instead of opening the wheel. Teleport shows a ghost
  ring where the mole would appear, green with a drop line, or red when blocked. `Game::cursor_preview` draws a `TerrainPaint` footprint
  (green when placeable) or a strike's drop lines. Only `Command::Target` reaches the sim.
- C draws about 1 s of the shot without wind (`tt_ai::search::arc`) when the scheme's
  `misc.trajectoryHint` allows. F5 writes the tick to `.bookmarks` beside the replay.
- `readme.rs` fails if a default key, or a default-bound action without a handler, is missing
  from the README.

### 11.4 UX requirements

- **Keyboard-only must be complete,** cursor targeting included.
- **Destructive actions need a second press** within 3 s (`Game::confirm`, #345).
- **Colour-blind safety:** `team_colours_stay_distinct_under_colour_vision_deficiencies`
  (#66) holds every pair of `TEAM_COLORS` at CIELAB ΔE ≥ 12 under normal vision and simulated
  protan-, deuteran- and tritanopia; the glyph is always there too.
- **Text:** at least 14 px at 1080p, scaled by `hud_scale` everywhere, app overlays included
  (`ui_unit`). World-anchored text sits on a plate (#259).
- **First turn:** the controls card (`tt_ui::controls`, H) opens on the first local human turn
  until dismissed (`seen_controls`). It's built from the live bindings and laid out by
  measured text (`card_layout`), paging with PgUp/PgDn when nothing fits (#389). Then
  `tt_ui::tutorial` tips walk through walking, aiming, the grid, firing, retreat and wind,
  each waiting for the player to do it (#68; `tutorial_done`, O on the pause card).
- **Latency:** key to visible response within 2 frames locally (§12.4).
- **No silent refusals** (#253): every input the sim ignores shows a reason over the mole
  (`Game::refusal_at`, with a shake; other toasts sit at the bottom, #575) and plays
  `ui/deny` (`Game::refuse`), derived from read-only `World` queries (`weapon_status`,
  `weapon_grid::refusal`, a missing `Fired` within `delay + 2` ticks for tools and call-ins).
- **Every `SimEvent` has a presentation** (a visual, a sound, or a commented opt-out):
  `every_sim_event_has_a_presentation` (#348).
- **Human-shaped input is tested:** `every_listed_weapon_answers_a_human_tap` taps every
  listed weapon once under `intermediate` and `vehicles_only` and requires a `Fired` or a
  specific refusal (#348).

### 11.5 Scheme editor

A full screen editing the same `Scheme` the API accepts, with import/export (RON or JSON),
a diff against any preset, and inline validation; **the editor and `POST /schemes/validate`
share one validator** (`Content::for_match`). `tt_ui::scheme_editor` (#64) edits the scheme's
JSON, so new fields appear without editor changes: sections collapse, widgets follow value
types (enum combos from `choices`, an ammo widget), optional fields toggle, and open maps
(`weapons`, `vehicles.overrides`, `environment.weights`) add entries from loaded ids. Errors
map to field paths. Only valid schemes save; "Save as preset" writes
`content/schemes/<id>.ron` and selects it for Play.

---

## 12. Networking (`tt-net`, `tt-server`)

### 12.1 Model

**Deterministic lockstep with input delay**, not state replication. A match is
`(content_hash, scheme_hash, map_params, seed, input_log)`. Every peer needs every player's
input for each tick; inputs are tiny, and only the active player's mean anything, so bandwidth
stays a few hundred bytes/s per player. Delay is 3 ticks by default, auto-tuned 2–8 from RTT.
Rollback is explicitly **not** used: terrain is too big to snapshot per tick, and turn-based
play doesn't need it.

`tt-net` (#46) reads no clock and owns no socket; callers pass `now_ms`.
- **`Transport`:** a reliable and an unreliable channel, datagrams ≤ `MAX_DATAGRAM` (1200 B).
  `memory_network` serves host-and-play; `Lossy` and `Delayed` (on a `VirtualClock`) inject
  loss and latency in tests.
- **`LockstepClient`:** after stepping to tick `t` it has sent input for every tick below
  `t + delay`, and steps a `LockstepSim` (`WorldSim`) only on host frames. It reports
  `World::checksum` every `checksum_interval` ticks and pings for RTT. A client owns one or
  more player slots (`ClientConfig::for_slots`: a hot-seat machine owns every local team and
  its AI); all slots' input for a tick travels in one datagram.
- **`LockstepHost`:** stamps inputs into frames. Late inputs are merged (newest buttons,
  every command, one per tick, in order). A missing player's buttons are **held**, not
  released, so a late packet can't fire a charging weapon. It keeps the whole log (`log()`)
  and drops input more than `INPUT_WINDOW` (256) ticks ahead (`rejected()`).
- **`DelayTuner`:** `ceil((srtt + 2·rttvar) / tick) + 1`, clamped to 2–8; it rises at once and
  falls one tick after 16 agreeing samples. When it falls, held buttons carry into the next
  assigned tick, so no tap is lost.
- **`ChecksumBook`:** the first disagreement per tick becomes a `Desync`.
- **Redundancy:** every datagram carries all inputs the host hasn't consumed (or all frames
  the client lacks), oldest first, trimmed to fit. Nothing is dropped until the other side
  has it.

Features: `tt-net`'s default `quic` (quinn, rustls, tokio) and `webtransport`; `tt-server`'s
`net` (`spawn`, QUIC) and `api` (`api`, `lobby`). Without them the authority, session and
soak build for `wasm32-unknown-unknown` (`cargo xtask ci` checks, #368).

### 12.2 Topology

- **Host authority:** the host collects inputs, stamps them to ticks and broadcasts complete
  frames; clients simulate.
- **Host-and-play:** every `tt-app` match runs a real `Session` host plus one client owning
  all local slots over `memory_network`. **There is no special-case path.** The windowed game
  runs the host on a tokio thread (`HostMode::Background`); tests and `--headless` pump the
  same `poll` inline on the game's clock. The world steps only on authority frames, which
  are recorded as they're stepped. Real time sets the pace, but a client with more frames
  buffered than its input delay plus 2 (after a hitch or a slow start) steps up to 4 extra
  ticks a frame until it has caught up (#484). Left behind, its input would reach the
  authority after those ticks closed and land late all match, with its held buttons
  carrying on.
- **Host migration** (stretch): every peer has the full log, so a survivor could take over;
  the election is deferred to v1.1.

`tt_server::authority` (#47): `Authority::poll(now_ms)` is the whole loop: receive, close
ticks, send frames.
- A tick closes once every player's input is in; with some in, `grace_ms` (250) after the
  first. A player who missed it is *late*, and later ticks close without it, without another
  grace, until it catches up. With nothing in, nothing closes, so a pause never becomes a
  burst of empty ticks. Frames go out after each close and every `resend_ms` (16).
- On a desync it stops and sends `Desync` with every player's checksum; each peer writes its
  dump (§3.4). Clients report `Over` at the end, compared like any checksum (`over_at`).
- `tt_server::spawn` runs any `HostLoop` on a background tokio thread (`HostHandle` stops it).

### 12.3 Transport

- **QUIC** (`tt_net::quic`, #48): `QuicEndpoint` is a sync `Transport` with quinn on its own
  tokio thread (`tt_net::threaded::Threaded`, shared with WebTransport). A star: one
  length-framed bidirectional stream per connection for reliable messages, datagrams for the
  rest, initial MTU 1400.
  - `QuicEndpoint::host(addr)` listens as `PeerId(0)` with a fresh self-signed cert;
    `lobby_code()` is `<addr>#<sha256 hex>`, and `connect` pins exactly that cert.
  - A host bound to `0.0.0.0`/`::` advertises the machine's own address
    (`transport::advertised`).
- **Relay** (#50, `tt_net::relay`), instead of hole punching for now: `tt-server --relay ADDR`
  forwards one UDP port, with lobbies keyed by the cert fingerprint. `RelaySocket` adds and
  strips small headers under quinn, so TLS and pinning stay end to end. Hosts use
  `host_via_relay` and re-register every 5 s; codes are `relay:<addr>#<fingerprint>`.
- **WebTransport** (#378, ADR 0003, `tt_net::webtransport`): for browsers joining native
  hosts. A 14-day ECDSA P-256 cert pinned by hash; codes `wt:<addr>#<hash>`
  (`wtcode::WtLobbyCode`, usable on wasm). One stream of `u32`-length, channel-tagged frames
  plus datagrams. Hosts open it on the QUIC port + 1 and print both codes (`HostCodes`);
  both endpoints draw ids from one `PeerIds`.
- **WebRTC** (#401, ADR 0004): browser to browser with no server. `rtccode::RtcCode` packs ICE
  credentials, fingerprint, DTLS role, up to 8 candidates and the peer id into ~150 chars and
  rebuilds the SDP (`to_sdp`). `webrtc::RtcEndpoint` (wasm32) negotiates two data channels:
  reliable (16 KiB pieces) and unordered without retransmits.
- **CLI:** `tt-server --listen ADDR:PORT --teams N` is a dedicated host; `terraform-tactics
  --host ADDR:PORT --remote N` hosts and plays (the host's `Mux` joins memory and network
  peers); `--join CODE` plays the assigned slots, `--ai N` letting the AI take some.

### 12.4 Local prediction (presentation only)

The active local human player's walk and aim show at once through an input echo in the render
layer; the sim still waits for the authoritative frame. **Never let prediction touch
`World`**, and never apply it to an AI's or a remote player's worm.

### 12.5 Session state machine

```
Lobby(config) → ContentHandshake → MapGenSync → Countdown → InMatch → PostMatch
                      ↓ mismatch → reject with diff
InMatch: on peer timeout → Pause(grace 30s) → {resume | drop player → AI takeover}
```

`tt_net::session` (client) and `tt_server::session` (host), #49 and #51:
- **ContentHandshake:** `Hello` carries a `Manifest` of per-item content hashes plus
  `SIM_VERSION`; a mismatch gets `Reject::Content(ManifestDiff)` naming what differs, and the
  peer may `rejoin` before the start. Another protocol is told from the version byte.
- **MapGenSync:** `Setup` carries the match header, the peer's slots and the checksum
  interval. Every peer reports its tick-0 checksum; one that differs from the reference gets
  `Reject::Map`.
- **Countdown** (`countdown_ms`, 0 locally), then `Start`; `into_lockstep` hands over the
  same transport.
- **Drops:** a peer silent 3 s pauses the match (`HostMsg::Paused`/`Resumed`); after 30 s its
  players go to the lowest connected peer (`Takeover`), whose AI plays them. A lone peer
  never pauses.
- **Spectators** (#236): a `Hello` after the start from a non-player becomes a spectator. It
  gets `Setup` with no slots and frames from tick 0, so it fast-forwards; its checksums don't
  count.
- **Rematch** (#668, `Session::rematch`): after a match (or during one), the host hands the
  transport to a new `Session` for the next setup and sends every player `HostMsg::Rematch`.
  A `LockstepClient` stops reading at it (`rematch()`) and `into_session` turns it back into
  a `SessionClient` that says `Hello` again, so the whole handshake runs once more on the
  same connections: same lobby code, same peer ids, nobody reconnects or becomes a spectator.
  Leftover lockstep traffic from the old match is ignored before the start. Refused
  (`can_rematch`) once a player was dropped; spectators aren't brought along. Local matches
  restart this way too, over their in-memory link.
- **Wire:** `PROTOCOL_VERSION` 7 (6 crafting, 7 rematch).

### 12.6 Anti-cheat posture

Every client simulates everything, so hidden information (crate contents) is derivable by a
modified client. Checksums catch divergence, not malice. Say so honestly.

---

## 13. OpenAPI service (`tt-server::api`)

### 13.1 Purpose

One HTTP service, embedded in the host or standalone, for tools, scripts and agents to
inspect and author content, and the lobby front end. `axum` + `tower-http` + `utoipa`, with
the spec at `/openapi.json` and Swagger UI at `/docs`. `cargo xtask gen-openapi` writes
`docs/openapi.json` and `gen-clients` the TS and Python clients; **CI fails if either
differs from the committed copy.**

### 13.2 Endpoint surface (v1)

```
GET    /health
GET    /version                         → { game, protocol, content_hash }

# Content: weapons
GET    /weapons                         ?category=&tag=&page=
GET    /weapons/{id}
POST   /weapons                         body: Weapon  → validate + register (session-scoped)
PUT    /weapons/{id}
DELETE /weapons/{id}
POST   /weapons/validate                → { ok, errors[], warnings[], balance_hints[] }
GET    /weapons/schema                  → JSON Schema for Weapon

# Content: vehicles, effects, themes, teams — same CRUD shape
GET|POST|PUT|DELETE  /vehicles[/{id}]
GET|POST|PUT|DELETE  /effects[/{id}]        # environmental event definitions
GET|POST|PUT|DELETE  /themes[/{id}]
GET|POST|PUT|DELETE  /teams[/{id}]

# Maps
GET    /maps/types                      → [{ id, name, params_schema }]
GET    /maps/themes
POST   /maps/generate                   body: MapParams → { map_id, seed, preview_png_url, stats }
GET    /maps/{id}                       → metadata
GET    /maps/{id}/preview.png           ?width=&height=
GET    /maps/{id}/mask.png              → raw solidity mask
POST   /maps/import                     multipart PNG + material_mapping
POST   /maps/validate                   body: MapParams | mask → playability report

# Schemes
GET    /schemes                         → presets + user schemes
GET    /schemes/{id}
POST   /schemes                         body: Scheme
POST   /schemes/validate
GET    /schemes/schema

# Lobby & match
GET    /lobbies                         ?region=&has_space=
POST   /lobbies                         body: LobbyConfig → { lobby_id, join_code, quic_endpoint }
GET    /lobbies/{id}
PATCH  /lobbies/{id}                    # change scheme/map/slots while in lobby
POST   /lobbies/{id}/join               body: { player_name, team } → ticket
POST   /lobbies/{id}/slots              # add/remove AI players, set difficulty
DELETE /lobbies/{id}
POST   /lobbies/{id}/start

GET    /matches/{id}                    → live summary (tick, turn, teams, health)
GET    /matches/{id}/events             → SSE stream of SimEvents (spectator/telemetry)
POST   /matches/{id}/chat

# Replays
GET    /replays                         ?player=&since=
GET    /replays/{id}                    → metadata
GET    /replays/{id}/download
POST   /replays/verify                  → determinism check report

# Introspection (for agents/tools)
GET    /catalog                         → everything loaded, with hashes
GET    /rng/preview                     ?seed=&domain=   (debug builds only)
```

### 13.3 Conventions and implementation

- JSON, camelCase over the wire, RON on disk. Errors are RFC 9457 problems (`Problem`,
  `problem_type(class)`), unknown routes and auth failures included.
- **Idempotency:** a mutating request with `Idempotency-Key` is cached per (method, path,
  key), 1024 entries, and replayed with `Idempotent-Replayed: true`; a different body under
  the same key is a 422.
- **Pagination:** `?page=&per_page=` (50 default, 200 max) with `X-Total-Count`.
- **Auth:** a bearer token generated at startup, compared in constant time.
  `--insecure-local` (off by default) admits loopback peers only. `/health`,
  `/openapi.json` and `/docs` are public; `api::router_with` adds protected routes.
- **Content mutation mid-match is forbidden** (409): it would desync every peer. The API
  enforces it (`ContentStore::begin_match`/`end_match`, a count across lobbies).
- **Content** (#59, `api::content`): CRUD, `POST /{kind}/validate` and `GET /{kind}/schema`
  (JSON Schema from `utoipa::ToSchema`, behind the `openapi` feature) for weapons, vehicles,
  effects, themes, schemes and teams, plus `GET /catalog`. Every change rebuilds the whole
  `Content` as `load_dir` does, so the API's hash is the game's; a rejected change is a 422
  with a `report`. `?persist=true` writes `content/<kind>/<id>.ron`; only `api` items can be
  deleted. Adding a kind: implement `api::content::Kind` and add a `kind_api!` line.
  utoipa ignores serde's `rename_all_fields`, so struct variants carry their own
  `rename_all`.
- **Maps** (#60): the game's pipeline. `POST /maps/generate` caches the newest 8 under a
  hash of params and content; previews and masks are PNG; `POST /maps/import` is multipart
  (`def` + `mask`).
- **Replays** (#61): list, metadata and download from `~/.terraform-tactics/replays/` (ids
  are `[A-Za-z0-9_.-]`), and `POST /replays/verify` runs `tt_replay::verify`.
- **Lobbies and matches** (#281, `tt_server::lobby`): a `LobbyConfig` (scheme, map, `Slot`s
  of human or AI) plus a QUIC endpoint opened at creation. `start` waits for every human; a
  house client plays the AI slots and publishes `MatchStatus` and every tick's events as SSE.
- **Chat** (#288): `ClientMsg::Chat`/`HostMsg::Chat`, relayed to everyone with control
  characters stripped, `MAX_CHAT` (200), one line per peer per 500 ms; never in the input
  log. `POST /matches/{id}/chat` speaks as `[server]`.
- **Clients** (#62): `xtask/src/clients.rs` generates dependency-free
  `clients/ts/terraform_tactics.ts` and `clients/python/terraform_tactics.py` (methods from
  `operationId`); `tt-server/tests/clients.rs` runs both against a live server.

### 13.4 Validation is shared

`tt-content::validate` is the single implementation used by the API, the in-game editors, and
the loader. A weapon that the API accepts must load in-game byte-identically. Balance hints
(e.g. "radius 400 px exceeds 3× the largest shipped weapon") are warnings, never errors.

---

## 14. Configuration & schemes

Three layers: shipped **content** (`content/`, read-only), **user content**
(`~/.terraform-tactics/content/`), and the **lobby config** for one match.

Browser builds (#370) have no file system: `tt_content::load::Source` is a directory or an
in-memory set (same hash), `tt-app`'s `build.rs` embeds `content/` and the generated atlases,
and `tt_ui::storage` keeps the player's files (settings, replays, bookmarks, saved schemes and
maps) in `localStorage`. `load::workspace_content()` loads the repository's `content/` for
tests, benches and tools.

`Scheme` fields (all in the UI and API):

```
match:    teams(2..8), moles_per_team(1..8), mole_health, team_health_pool, turn_time_s,
          retreat_time_s, ready_time_s, turn_gap_s, round_time_limit_min, hot_seat
sudden_death: trigger_turn, mode(WaterRise|HealthTo1|Doomsday|Storm|Collapse|None),
          water_rise_px_per_turn, storm_px_per_turn, collapse_px_per_turn
physics:  gravity, wind_range, wind_drift, fall_damage_scale, knockback_scale, max_step_px,
          friction_scale
crates:   rate, health_amount, trap_chance, vehicle_crate_chance, utility_chance,
          fuel_chance, exclusions, underdog, tiers, caches
mines:    fuse_seconds, dud_chance, trigger_radius_px
map:      map_type, theme, size, cavern, object_density, pipes, trees
environment: enabled, events_per_match, earliest_turn, weights, theme_bias, announce_turns_ahead,
          ramp
ai:       difficulty, think_ms, takeover_on_drop
weapons:  per-weapon overrides (§7.4)
vehicles: enabled, allowed_kinds, fuel_scale, persist_between_turns, overrides
crafting: enabled, drop_rate, death_drop, per_turn, recipes, starting_salvage,
          crate_salvage_chance
leaders:  enabled, pool (#715)
draft:    enabled, picks, pool_size, pick_seconds (#716)
misc:     artillery_mode, mole_select(Random|Sequential|Manual), place_moles_manually,
          friendly_fire, donor_cards, anti_sink, mole_collision, blood, deferred_death, replay_auto_save,
          trajectory_hint, everything_burns
modifiers: the match modifiers applied (#532)
```

**Match modifiers** (#532, `tt_content::modifier`): `content/modifiers/<id>.ron` holds a
name, a line, `tags`/`excludes` and a typed `Patch` onto the scheme (scales for gravity,
wind, health, falls, knockback, damage and radius (never supers), set timers, crates,
sudden death, events, `misc.everythingBurns`, per-category ammo and crate weights, per-weapon
overrides). `Content::roll_modifiers(seed, n)` picks n (≤ 3) on a SplitMix stream of the
seed, never two that exclude each other; `Content::for_preset_with(preset, ids)` applies
them before `for_match` and lists them in `Scheme::modifiers`, so the replay header carries
the patched scheme and modifiers are setup, not in the content hash. Quick Match rolls one
(`MatchSetup::modifiers`, `settings.ron` `last_match.modifiers`); Custom match picks 0–3;
`--modifiers off|N|ID,ID` (tt-app) and `--modifiers N` (tt-server balance). On screen
(`tt_ui::modifiers::ModifierReel`): slot reels as the match opens (ticks and a clunk per
landing), then a badge in the bottom right; the pause card lists each with its line. API:
`/modifiers` CRUD and schema.

Presets: `beginner`, `intermediate` (the default), `pro`, `shopper`, `crazy_crates`,
`artillery`, `darkside`, `vehicles_only`, `survivor`, `blast_zone`, `forts` (#530: the forts
map, no rope, bungee, jetpack or teleport, heavier artillery, sudden death at turn 40;
Quick Match deals it only on its map).

`tt_content::scheme` (ADR 0002): `Content::for_match(scheme, lobby)` (or `for_preset(id)`)
builds the **match content**: the flat weapon table, the sim-facing `SchemeRules` and the
scheme hash, which `Rules::for_content` uses and folds into the seed. Gravity and fall damage
are multipliers. Scheme RON uses `implicit_some`. Some `misc` rules:
- `artilleryMode`: the active worm can't walk or jump, and movement weapons report no ammo.
- `friendlyFire: false`: a worm's weapon doesn't hurt its teammates (the shooter still takes
  its own blast; knockback still applies).
- `moleSelect: Manual`: `Command::SelectWorm` (X) switches to a living teammate until the worm
  moves or fires. `Random` uses the `WORM_SELECT` stream.
- `teamHealthPool`: split evenly over the team's worms, replacing `moleHealth`.
- `moleCollision` (#573, default on): moles bump into each other (§4.4).
- `antiSink` (#523): a mole that falls into the sea is put back, unhurt, on the nearest land
  above it within `worm::ANTI_SINK_REACH` (1024 px; a column scan, nearest first, ties to
  −x), else it drowns; leaving the map still kills.
- `deferredDeath` (#519, default on; off in `beginner` and `artillery`): the reckoning
  (§4.3).
- `blood` (#523): red flecks fly from a hurt mole (not drowning, poison or sudden death).
  Presentation only; the renderer reads it in `set_weapons`.
- `donorCards` (#567): a fallen team's weapons drop in a crate (§9.1).

---

### 14.1 Crafting (ADR 0005, #591)

Salvage (players say "materials"; the code avoids the word, which means terrain
materials) and recipes are content: `content/salvage/<id>.ron` (`tt_content::craft::Salvage`:
id, name, icon, rarity) and `content/recipes/<id>.ron` (`RecipeDef`: inputs by salvage id,
an output of `Ammo`, `Heal`, `Shield` or `Boon`). `Content::add_crafting` validates them
(recipes name loaded salvage and weapons, never fragments; counts 1–99; presets'
`crafting` sections name loaded ids), resolves them into `Content::craft` (`SalvageId`,
`RecipeId` index the id-sorted tables) and folds them into the content hash and the
handshake manifest. The API serves both kinds (`/salvage`, `/recipes`). The scheme's
`crafting` section (`enabled` in `intermediate`, `shopper` and `crazy_crates`) reaches the
sim as `SchemeRules::craft_*`, resolved into `Rules::craft` (`crafting::CraftRules`).

In the sim (#608, `tt_sim::crafting`, `World::craft`):
- **Drops** draw only from `CraftState::rng`, a `SALVAGE` sub-stream, and nothing is drawn
  with crafting off. Craters sample nine points of what they blow out before the carve
  (soil and rock give stone, rock now and then crystal, ore pockets mostly crystal, girders and concrete scrap and wire,
  ice and snow ice shards, lava lava rock), scaled by crater size and `dropRate`. Barrels
  drop powder and scrap, mines wire and powder, wrecks scrap, wire and a chance of crystal
  or alien alloy. A mole that dies out of the sea drops `deathDrop` units taken from its
  team's pouch, once (`CraftState::looted`). Crates may hold `CrateContents::Salvage` (rolled
  first on the crate stream, only with crafting on).
- **Bodies:** `SalvageDrop`s are thrown up and out, land and rest like crates, sink in the
  sea, and go to the first living mole touching one (`SimEvent::SalvageCollected`). They
  never hold the turn; past `MAX_DROPS` (64) the oldest goes.
- **Pouch:** `Team::salvage` by `SalvageId`, at most `POUCH_MAX` (99) each, stocked with
  `startingSalvage` at setup. `World::salvage_of` reads it.
- **Craft:** `Command::Craft { recipe }` from the turn's player, handled after the turn's
  pre-step. `World::recipe_status` (`Ready`, `Off`, `Barred`, `NotNow`, `Spent`, `Short`)
  decides it; a refused craft costs nothing. A craft spends the inputs, applies the output
  (ammo, a heal that cures poison, the team shield, a boon), counts `TurnState::crafts`
  against `perTurn` and emits `SimEvent::Crafted`. It isn't a shot.
- **Recipes are a choice, not a shop** (#693). Ammo recipes for weapons crates already
  give were removed; what's left is what only crafting does:
  - **Weapon mods** (`RecipeOutput::Mod`, `craft::WeaponMod`: Cluster, Incendiary, Heavy,
    Bouncy). With crafting on, `Content::for_match` adds a hidden copy of every moddable
    weapon (a projectile of the Projectile category that doesn't walk:
    `craft::moddable`) per mod a recipe makes, `~<weapon>/+<mod>` (`craft::mod_copy`:
    cluster adds four bomblets, incendiary a burn, heavy no wind and +20% damage, bouncy
    a bounce on a 3 s fuse). Crafting loads the mod on the team (`Team::weapon_mod`, one
    at a time, else `RecipeStatus::Loaded`); its next projectile shot with a moddable
    weapon flies as the copy (`World::modded`) and spends it. `Fired` still names the
    weapon chosen. The weapon panel shows `MOD <NAME>` (`TurnSnap::weapon_mod`).
  - **Refining** (`RecipeOutput::Salvage`): 3 stone into a crystal, 3 scrap and a crystal
    into alien alloy, so common drops feed the rare recipes.
  - **Tier 2**: railgun, thunder grenade and a tank call-in on rare materials. A call-in the
    match can't use is `Barred`.
  - The team bar shows each team's pouch total (`TeamSnap::salvage`), so a hoard is seen.
  - **Mining** (#693): a crater's rolls are expected counts (whole units, then the
    fraction as a chance; stone 1.6 for a crater of soil, 2.4 of rock), and each unit goes
    straight to the shooter's team half the time (`roll_mined`, a `SalvageCollected` at the
    crater); the rest flies out as drops. `intermediate` starts teams with 3 stone and a
    powder, scrap and wire. The AI walks over drops and crates close by
    (`pickups_on_the_way`: a crate 12, a material 3) and each AI team has a favourite mod.
    The balance report counts materials collected and crafts by recipe (≈0.27 crafts a
    turn at tier 4, no recipe over 40%).
- The HUD floats "+N materials" and "Crafted!", and both play `pickup`.

Presentation (#609): drops draw their kind's `salvage/<id>` art (`DropSnap`), tumbling in
flight, then bobbing with a glint every couple of seconds at rest. The weapon pane's Craft
tab (`weapon_grid::Tab::Craft`, `CraftView` built by `Game::craft_view`) lists the pouch and
every allowed recipe; arrows, Enter or a click craft (`WeaponGrid::handle_craft`,
`craft_selected`), refusals say what's missing. The pane may stay open on it through Ready
and Retreat. The AI crafts too (§9.4).

### 14.2 Leaders (#715)

Each team's first mole leads it, dealt a **leader card** at match start: a passive the team
keeps while the leader lives and a special only the leader can play.
- **Content:** `content/leaders/<id>.ron` (`tt_content::leader::LeaderDef`: name, `line`,
  `specialLine`, `icon`, `health` multiple, a `Passive`, `special` naming a weapon tagged
  `Leader`, `rounds`). `Content::add_leaders` validates them (a special must be tagged
  `Leader`, which needs `Limited(0)` ammo and no crate chance) and folds them into the hash.
  The API serves `/leaders`.
- **Scheme:** `leaders: (enabled, pool)` (pool empty = every card), on in `intermediate`,
  `pro` and `crazy_crates`. `Rules::leaders` holds the pool's resolved cards.
- **Deal** (`tt_sim::leaders::deal`, end of `setup_match`, before caches): the deck is
  shuffled on the `LEADERS` stream, all different while it lasts. `Team::leader` keeps the
  mole, the card and `start_hp`; the leader's health is scaled by the card;
  `SimEvent::LeaderDealt`.
- **Passives** (`Passive`, read where they act, only while the leader is alive):
  - `Regen` (Medic): +5 HP to the hurt at each team turn, up to the health they started with;
  - `CraterScale` (Sapper): blasts dig 25% wider (`World::crater_scale`);
  - `ExtraGunShot` (Gunner): +1 shot a turn with hitscan (`World::uses_per_turn`);
  - `DamageBoost` (Warlord): +10% weapon damage;
  - `Fleet` (Scout): the team walks 1.5× and takes no fall damage (`Worm::fleet`);
  - `Armour` (Juggernaut, 1.5× health): the leader takes 20% less;
  - `Thrifty` (Alchemist): recipes cost one less of their largest input (`World::recipe_cost`);
  - `FreeGirders` (Engineer): bar-painting tools cost no ammo (`World::free_use`).

  Weapon damage on a mole goes through `World::damage_scale` (attacker boost, the turn's
  rally, the victim's armour) at every weapon damage site.
- **Specials:** the card's `rounds` are the team's ammo for it; `weapon_usable` refuses it to
  anyone but the living leader. New effect nodes: `Revive` (the team's last fallen,
  `Team::fallen`, back beside the user, `SimEvent::Revived`), `Rally` (`TurnState::rally`,
  `SimEvent::Rallied`), and `HealSpec::team`. Specials: Field Surgery, Satchel Charge,
  Volley, War Cry (×1.5), Blink (2 rounds), Bulwark, Elixir (35 HP, 2 rounds), Steel Wall.
- **Presentation:** a LEADERS reveal at the start (`HudState::draw_leaders`, 7 s), the card's
  icon on the team bar (grey once the leader falls), a crown on the leader's nameplate
  (`WormSnap::leader`, `TeamSnap::leader`), "Revived!" in a burst of gold, "War cry!". The
  grid lists a special only for the team holding it and says "only your leader can use it".
- **AI:** a leader's death is worth 25 more, its own leader's HP counts double; at tier 2+ it
  plays instant specials when they help (`special_choice`), and a special costs it a flat 4
  HP of ammo value (it's meant to be played). #720: a hurt Scout with an enemy close blinks
  to the spot farthest from every enemy (`blink_escape`); the Engineer walls off its most
  hurt mole from the nearest enemy at its height instead of a shot worth under 35
  (`wall_plan`); a fused placed charge no longer counts its placer in the filter (it
  retreats), and a mole holding one considers walking up beside an enemy within
  `PLACE_WALK_PX` (320). The Sapper still rarely gets its satchel off.
- **Balance:** the report has a Leaders table (win % per card, specials played); target
  40–60% each. 96 tier-4 matches: every card 33–61%, within noise of ~25 deals each.

### 14.3 Weapon draft (#716)

Before the first turn, a pool of limited weapons is dealt face up and the teams take turns
picking, in snake order (A B B A …), until each has `picks`. Every pick is one more round of
that weapon for the team; a card taken is denied to the rest.
- **Scheme:** `draft: (enabled, picks 1–8, poolSize 2–24, pickSeconds 3–60)`, on in `pro`
  (4 picks from 12) and with the `draft_day` modifier (`Patch::draft_picks`).
- **Sim** (`tt_sim::draft`): `setup_match` deals it (`draft::deal`, weighted by crate chance
  without repeats on the `DRAFT` stream, rarest first) into `TurnState::draft` and enters
  `TurnPhase::Draft` instead of the first Deploy. The team that plays first picks last in
  the first round. A pick is an ordinary `Command::SelectWeapon` of a free card from the
  picking team's player (so lockstep and replays carry it, no protocol change); others are
  ignored. When a pick's clock runs out the top free card is taken. Picks go to
  `Team::drafted` (added in `World::ammo` and `weapon_status`), emit `SimEvent::Drafted`,
  and the round clock stands still meanwhile.
- **Board** (`HudState::draw_draft`, `tt_ui::hud::draft_layout`, `TurnSnap::draft`): the
  world dims under rows of cards (icon, name, the taker's glyph and colour), whose pick it
  is with a clock bar that pulses red under 3 s, and picks left per team. On a local human's
  pick the grid's keys move a highlight (`Game::ui_actions`), Enter or a click takes it, the
  mouse hovers; `ui/hover`, `ui/click`, `ui/select` and the team's voice answer. The leaders'
  reveal waits for it.
- **AI** (`AiPlayer::draft_input`): the free card worth most (`draft_value`: its biggest
  blast, call-ins 60) plus a little for rarity, after its pacing's hand-over pause.

## 15. Replays & persistence

- A replay is `{ header(content hash, scheme, map params, seed, players), input log,
  checksum log }`: minutes of play in a few KB. The container is length-prefixed `postcard`
  frames, zstd-compressed, magic `TTRP`, versioned (format 3 carries the scheme and lobby
  layer; `match_content` refuses a scheme-hash mismatch).
- `tt-app` builds every local match from a `ReplayHeader` via `tt_replay::initial_world`, the
  same path replays use, records live, and auto-saves to `~/.terraform-tactics/replays/` at
  the end or on quit.
- `tt_replay::verify` re-simulates (`try_initial_world` reports a bad header) and compares
  checksums: the determinism harness and the backbone of CI.
- **Playback** (#362, `tt-app`): `playback::Playback` steps the log, snapshots every
  `SNAPSHOT_TICKS` (30 s) for seeking, runs ¼× to 8× or single steps, and keeps the first
  checksum mismatch (the readout turns red). It logs every event that leaves a scar, so a seek
  hands the renderer the scars up to the new tick (`Game::scar_rebuild`, #513).
  `Game::from_replay` refuses another
  `SIM_VERSION` or content hash. Keys: Space, arrows, `[`/`]`, PgUp/PgDn, Home/End, B (next
  bookmark), Esc. Open with `--replay FILE` or the Replays screen.

---

## 16. Audio (`tt-audio`)

- `kira`, driven by `SimEvent`s, never by polling the sim; **never in the determinism path.**
- Buses: SFX, voice, music, ambience, each with a `settings.ron` volume. Positional pan and
  distance gain from a camera `Listener`.
- `plan` is pure: events plus the listener give play requests, at most one speech line per
  team per frame. `Throttle` adds a 1.5 s voice cooldown per team (death and victory cut
  through), skips "hurt" for environment damage, and plays one quake rumble at a time.
- Every sound is synthesized at startup (`synth` for the interface and beds, `sfx` for
  weapons, #514). Cue names match `Weapon::sounds`, with family fallbacks (`resolve_cue`);
  every shipped weapon's cues have a sound of their own (a tt-app test checks). A weapon's
  `hit/*` cue plays when it hurts a worm.
- **Weapon sounds in layers** (#514, `sfx`): an explosion is a crack, a sub-bass thump, a
  noise body whose low-pass closes, debris grains and (large, huge) a far rumble, through a
  small dark room; 4 sizes × 3 takes. Element layers (`blast/fire`, `ice`, `electric`,
  `acid`, `holy`, `nuke`) play over the size: `Explosion` carries its `weapon`, and the app
  picks the layer from the weapon's tags and effects (`game::blast_layer`). Guns, throws,
  swings, impacts, tools and placements each have their own recipe and 1–4 takes.
- **Loops** (#514): every frame the app lists what's alive and audible
  (`Game::loop_sources`: rockets and smoking shells in flight, falling bombs and meteors
  with a whistle that drops, lit fuses at rest, walking bombs walking or flying, lit jetpacks
  in the air, ridden vehicles' engines revving with speed) and `AudioEngine::set_loops`
  starts, moves and fades the `loop/*` sounds to match: the nearest `MAX_LOOPS` (8), panned,
  muffled with distance, and Doppler-shifted (`plan::loop_mix`, `SOUND_PX_S` = 1500 px/s).
  The menus pass an empty list; nothing plays while paused.
- **Mix** (#514): sounds more than `MUFFLE_AT` (1.6) half-screens away play through a
  900 Hz low-pass sub-track of the SFX bus; large blasts on screen duck the music 7 dB for
  0.9 s; a limiter sits on the master.
- **Mastered effects** (#651):
  - Every one-shot is finished in `takes()`: DC blocked, a 0.6 ms fade in and a 6 ms fade
    out, so nothing clicks.
  - Every cue is brought to its level on the mix sheet (`engine::level_of`, the loudness
    of its loudest 400 ms, `master::loudest_400ms`). Explosions step up with size, guns
    sit by weight, and impacts, foley and the interface sit under the action.
    `every_cue_is_clean_and_on_its_level` checks all three voicings.
  - The SFX bus cuts rumble under 30 Hz and runs a gentle 2.5:1 compressor.
  - World sounds never play the same take twice running and vary ±3% in pitch and
    ±1.5 dB (`AudioEngine::take`, `variation`).
  - Sounds from off screen arrive late by their distance past the edge at `SOUND_PX_S`,
    at most `MAX_DELAY_S` (0.12 s, `plan::delay_for`).
  - **Impacts by surface** (`plan::Surface`): a bullet stopping on the ground or an
    object (`SimEvent::Ray`, weapons that fire bullets) and a bounce (`SimEvent::Bounced`
    now carries `on`, what it hit) play `impact/<dirt|rock|sand|snow|ice|metal|wood|
    liquid|flesh>`. `Context::surfaces` maps each material (`game::surface_of`).
  - **Caves ring**: `Game::enclosure` casts 16 rays 300 px from the listener (upward ones
    count double), and `AudioEngine::set_enclosure` sends the SFX and voice buses into a
    reverb (`room_send_db`, up to −9 dB).
  - The chip and the synth voicings have their own explosions and guns
    (`sfx::chip_explosion`, `chip_gun` on an LFSR noise channel; `synth_explosion`,
    `synth_gun`), not crushed orchestral takes. `cargo run -p tt-audio --example sound_check -- wav
  DIR` writes every cue's takes, orchestral and chip, as WAVs for review.
  `tt-app` supplies the `Context` (fire cue per weapon, worm → team), since `tt-audio` sees
  only `tt-proto`.
- **Voices** (#517, `voice`, `speech`): every team folder has a `speech.ron` with its voice
  (`pitch`, `formant`, `speed`, `timbre`: natural, gruff, robot, breathy or radio) and lines
  per cue. `voice::speak` says each line from its own letters with a small formant
  synthesizer (a buzz through three vowel resonators, noise for s/f/h, stops, murmurs) in
  the cue's mood (`voice::mood_of`): a shouted fire, a rising cheer, a yelp when hurt, a
  scream when a weapon hit of `plan::FLUNG_HP` (25) or more throws the mole, a falling
  groan, a gurgle with bubbles when drowning; square-wave blips in pixel8. `plan` adds
  `Flung`, `Drowning`, `Kill` (the shooter's team, enemies only) and `CrateGet`; a cue a
  bank lacks speaks its fallback's lines (`speech::fallback`). Lines render on first use and
  are cached per voicing. Banks pair with teams by order (`files::speech_banks` follows
  `load_teams`: Classic, Pirates, Robots, then by id). `sound_check -- wav DIR` writes
  every team's lines to `DIR/voices/`.
- **Spots** (#562, `synth::spots`, `engine::SpotClock`): over the meadow, jungle, volcanic
  and city beds the engine plays one-shots (`spot/birds`: four kinds of bird, three voices
  each; `spot/calls`, `spot/thump`, `spot/horn`) at random gaps (birds 3–11 s, sometimes
  answered from the other side), with a random take (never twice running), pan, level and
  ±6% pitch, so the soundscape never repeats.
- **Music** (#408, `music`): one track per theme plus `menu`, each a small song: tempo,
  scale, chords, bass, drum and chord patterns, instruments, and a seeded melody.
  The score is martial and dramatic (#671): every track is minor or modal (whole-tone for
  alien), 60–110 bpm, led by horns, low strings or a reed over a low piano ostinato, with
  taiko, toms and a field snare; no bells, marimbas or bouncing leads. In the orchestra a
  held bass is the low strings and the snare a field drum.
  - **Form** (#454, #650, `form_for`): an intro, then two or three passes of A A' B A''
    with a bridge between passes (a breakdown, then a build), then an outro leading back
    into the intro. That's 2–3 minutes before it repeats (one pass in the browser, which
    renders on the main thread). The loop is seamless: every note and the reverb's tail
    wrap round its end.
  - **Melody** (`compose`): each four-bar section is a question and an answer. A is a
    motif and its answer ending on the dominant, A' ornamented and closing on the tonic,
    B a contrasting idea over its own progression with the climax, A'' home. The motif
    returns unchanged every pass; the answers are new each time, and the last pass
    climbs higher.
  - **Arrangement** (#650, `level`, `drum_level`, `drums`): each pass is fuller and every
    phrase swells. The counter-melody (`counter`, a flute or a horn an octave under the
    lead, chord tones in contrary motion, never above the lead) enters on the second pass
    and carries the breakdown. The breakdown drops the drums to the light ones. The build
    climbs back in over the B progression with a roll into a crash. Songs written without
    a bed get strings from the second pass (`AUTO_BED`). Chords are voice-led
    (`voice_lead`, the nearest inversion). There are fills into B, the bridges and the
    outro.
  - **Mix and master** (#650, `master`): everything but the bass is high-passed (by role,
    140–190 Hz); the hall reverb follows; then a 2:1 glue compressor, loudness to
    `TRACK_LUFS` (−16 LUFS, BS.1770) and a look-ahead limiter to −1 dBFS. `glue` and
    `limit` run circularly, so the loop stays seamless. The engine plays it 1.5 dB under
    (`MUSIC_TRIM_DB`), where the old tracks sat against the effects.
  - **Dynamic music** (#650, `music::score`, `AudioEngine::set_intensity`): two four-bar
    layers on the tonic loop in time with the track, started on the same `kira` clock
    tick. The tension layer (an ostinato, a pedal, taiko, toms and ticking hats) comes in
    over a turn's last ten seconds and the round's last minute. The dread layer (a drone
    with the minor second creeping in, a heartbeat, a toll) plays through sudden death
    over the track ducked 6 dB. `Game::music_intensity` reads them from the world each
    frame.
  - **Rendering:** a track and its layers take 0.2–1.1 s, so natively a worker thread
    does it; `set_music` cross-fades over 2 s and `update` starts a track once ready. The
    engine keeps the menu's track and the current one.
  - **Stings:** `music::sting` renders the `ui/intro`, `ui/fanfare`, `ui/defeat`,
    `ui/warning` and `ui/sudden` stings with the same instruments. At a match's end the
    fanfare (or, when the local players lost, the defeat) plays in the track's key
    (`sting_in`).
  - **Review:** `cargo run --release -p tt-audio --example music_wav -- DIR` writes every
    track, its layers and its stings as WAVs in every voicing; `--example sound_check`
    auditions the rest.
- **Voicing follows the graphics style** (#441, `music::Voicing::for_style`). The same song
  plays in each:
  - classic and mono: `Orchestral` (#457: modelled instruments, a string section of drifting
    players with bow noise and body resonances, piano with unison strings, additive clarinet
    and horn, harp, celesta, marimba, flute, upright bass; orchestral and hand percussion;
    two takes per note played a few ms off the grid; a hall with early reflections);
  - pixel8: `Chip` (pulse leads, a stepped triangle bass, noise drums, chords as fast
    arpeggios, dry); its sound effects are also crushed to 6 bits at a quarter rate;
  - vector and flat: `Synth`.
  `AudioEngine::set_voicing` re-synthesizes the bank (stings included) and cross-fades the
  re-rendered track; the app sets it at start and on a style change.
- **Interface cues** (#261, `Game::ui_audio` → `play_ui`): `ui/turn`, the last 5 s
  `ui/tick`s, the round's `ui/warning` and sudden death's `ui/sudden` (stings in the
  music's voicing, #647), `ui/select`, `ui/deny`, `ui/crate`, the end `ui/fanfare`, menu
  `ui/hover`/`ui/click`, a rising `fire/charge` whine while charging, and `ui/tally` ticks
  as health counts down (#567).
- **Responsive** (#586): picking a weapon up sounds like it, by how the mole holds it
  (`game::equip_cue` from `scene::hold_of`): `equip/gun` racks a slide, `shoulder` clunks
  and latches, `throw` pings a pin, `swing` swishes, `plant` sets down and ticks, `radio`
  squelches, `carry` clanks, `point` zips, `brace` breathes in (`synth::equip`). The weapon
  panel glows warm and its name flashes gold for 0.45 s (`EQUIP_FLASH_S`); the grid's
  highlight ticks `ui/hover` as it moves, and the pane swishes open and shut (#588).
  Moles' feet are heard where they are (`Game::feet` → `Game::foley` →
  `AudioEngine::play_at`): a step every half stride by the ground under them
  (`foley/step/soft|hard|snow|metal|ice`, four takes each), a push-off on a jump and a thump
  on landing scaled by the speed it came down at. The local player's aim ticks
  (`ui/aim`) at every 5° it crosses; a stepped fuse, bounce or girder angle knocks a
  detent (`ui/setting`) and flashes its chip on the panel (`CHIP_FLASH_S`); letting a
  charge go thunks (`fire/release`); a crate opens with an arpeggio (`pickup/crate`) and a
  gold burst of sparks; the weapon wheel swishes like the pane. `game::feedback_of` names
  every `Action`'s sound and visual (no wildcard), and `every_action_answers_with_a_cue`
  checks the sounds are in the bank.
- **Browser** (#371): cpal's Web Audio backend. An `AudioContext` needs a user gesture, so
  `without_output` synthesizes the bank up front and `start_output` opens the output on the
  first key or click (or the page's "Click to play").

---

## 17. Testing strategy

| Layer | Approach | Gate |
| --- | --- | --- |
| `tt-fixed` | property tests vs `i128` rationals; round-trip serialization | PR |
| `tt-terrain` | property tests (carve then query), snapshot PNGs of destruction cases | PR |
| `tt-mapgen` | every type × every size × 200 seeds must pass validation | PR (nightly for the full sweep) |
| `tt-sim` | unit tests per weapon effect; golden replays | PR |
| Determinism | `xtask verify-replays` on x86-64 + aarch64 (macOS + Linux) runners | PR, **blocking** |
| Cross-platform | the same replay checksums identically on linux x86-64/aarch64/i686, macOS aarch64 and wasm32; locally `cargo xtask determinism-i686` (docker) and `determinism-wasm` (Node, needs `wasm-bindgen-cli`, #372) | PR, blocking |
| `tt-net` | loopback matches with injected latency/loss (`turmoil`-style harness) | PR |
| API | schema diff check + contract tests against generated client | PR |
| Fuzz | `cargo-fuzz` targets in `fuzz/` (own workspace): `replay_read`, `content_ron`, `map_png`, `net_wire`, seeded from shipped files, 8 min each (#71); stable `fuzz_smoke` tests in tt-replay, tt-content and tt-net | nightly; smoke on PR |
| Perf | criterion benches: terrain carve/detach/debris, 10k-projectile and 64-worm steps, the liquid CA, fixed point, RNG, CPU frame cost; GPU pass times come from `Renderer::timings` locally | nightly: `cargo xtask bench-check` against `benches/budgets.ron`; over budget, missing or unbudgeted fails (#70) |
| Soak | 1000-turn AI-vs-AI headless matches, assert no hang/desync/NaN/saturation | nightly |

**Balance from self-play** (#525, `tt_server::balance`): `cargo xtask balance-report
[--games N] [--scheme ID] [--map TYPE] [--ai-level L]` (`tt-server --balance N`) plays AI
matches in parallel on the scheme's map in a theme per seed, replays each log for its
events, and writes `target/balance/report.md` and `weapons.csv`: per weapon the turns it
was usable, picks (the first non-movement weapon fired that turn), damage per use, own
damage, kills and drownings (a drowning counts for the last weapon that hit the mole that
turn); per match turns, events, vehicles and how moles died; and strategy diversity
(effective weapons picked, infinite-ammo share, busiest weapon, the battlefield's share of
kills, first-team wins) against `balance/targets.ron`, as warnings. The AI's preferences
bias it: a measuring stick for change, beside human play.

The headless soak is `tt-server --headless [--teams N] [--ai-level L] [--clients one|each]
[--loss PER_MILLE] [--latency MS --jitter MS] [--ticks N | --turns N] [--replay FILE]
[--desync-dir DIR] [--inject-desync CLIENT@TICK]` (`tt_server::soak`, #47, #57):
- An all-AI match runs through the real handshake, authority and lockstep clients on a
  virtual clock (about 140× real time for a small 4-team match), or at real-time pace with
  latency.
- It exits non-zero if clients disagree (after dumping every client's state, §3.4), if it
  hangs (`SoakReport::hung`), if setup fails, or with `--turns` on any saturation.
  `--inject-desync` exercises the desync path; `--replay` saves the log for `verify-replay`.
- `--turns N` plays back-to-back seeds until N turns. The nightly runs 1000 turns at tier 5
  plus 300 at 1% loss. The Phase 5 exit criterion (8 players, 200 ms RTT, 1% loss, 50 turns)
  is the ignored test `phase_5_exit_eight_players_200ms_1pct_loss_50_turns`.

---

## 18. Milestones

Each phase ends with a demo and a tagged build. Do not start a phase before its predecessor's
exit criteria are green.

**Phase 0 — Foundations (2 wks)**
Workspace, CI, `tt-fixed`, `tt-rng`, `tt-proto`, replay container, checksum plumbing.
*Exit:* `xtask verify-replays` runs on an empty sim across three OSes.

**Phase 1 — Terrain & window (3 wks)**
`tt-terrain`, `classic_hills` generator, `tt-render` with terrain + camera, chunk uploads.
*Exit:* carve a crater with a mouse click at 144 fps; destruction is deterministic.

**Phase 2 — Core loop (4 wks)**
Worm controller, turn state machine, three weapons (bazooka/grenade/shotgun), HUD basics,
hot-seat for 2 teams, wind.
*Exit:* a full local match that can be won, saved as a replay, and verified.

**Phase 3 — Content explosion (5 wks)**
Weapon behaviour node system, 60-weapon roster, crates, mines, scheme loading + overrides,
weapon grid UI, audio.
*Exit:* all presets playable; weapon table hash check works.

**Phase 4 — Maps & environment (4 wks)**
All map types, all themes, mapgen validation, environmental events, water/lava.
*Exit:* 200-seed sweep green for every type × size; eruption and earthquake demo.

**Phase 5 — Netcode (5 wks)**
`Transport` abstraction, in-memory host-and-play, QUIC transport, lobby state machine,
desync reporting, drop/AI-takeover, spectating.
*Exit:* 8-player online match across three machines, 200 ms RTT, 1% loss, zero desyncs over
50 turns.

**Phase 6 — AI & vehicles (4 wks)**
`tt-ai` with 5 difficulties, forward-model scoring, vehicles + vehicle weapons.
*Exit:* difficulty 4 AI beats a competent human ~40% of the time; soak test green.

**Phase 7 — API & tooling (3 wks)**
Full OpenAPI surface, generated clients, scheme editor, map editor, swagger UI.
*Exit:* a map, a weapon, and a scheme created entirely over HTTP and played in-game.

**Phase 8 — Polish (ongoing)**
Visual effects, accessibility pass, rebinding UI, tutorial, settings, performance budget,
localization scaffolding, graphics styles (§10.5: classic, 8-bit, vector, flat, mono).

---

## 19. Conventions for agents working here

### Code

- `rustfmt` default, `clippy -D warnings`. CI enforces both.
- `#![forbid(unsafe_code)]` everywhere except `tt-render` (wgpu/bytemuck interop) and
  `tt-fixed` (none expected, but reserved). Any `unsafe` needs a `// SAFETY:` comment and a
  reviewer sign-off noted in the PR.
- No `unwrap()`/`expect()` outside tests, `xtask`, and startup paths that genuinely cannot
  recover. Use `thiserror` in libraries, `anyhow` in binaries.
- Public items in `tt-sim`, `tt-proto`, and `tt-terrain` need doc comments. Others are
  encouraged.
- Prefer `SmallVec`/arena indices over `Box<dyn Trait>` in hot sim paths.
- Newtype your IDs (`WeaponId`, `WormId`, `TeamId`). Never pass bare `u32` across a boundary.

### Changes

- One concern per PR. A new weapon + a renderer refactor is two PRs.
- **If you touch `tt-sim`, `tt-terrain`, `tt-mapgen`, `tt-content`, or `tt-fixed`, you have
  changed the simulation.** You must:
  1. Bump `SIM_VERSION` in `tt-proto`.
  2. Regenerate or explicitly re-bless affected golden replays, explaining why in the PR body.
  3. Confirm `xtask verify-replays` is green on all CI targets.
  A refactor or removal that changes no behaviour is the exception: if every golden replay
  verifies unchanged without re-blessing, it needs no bump. Say so in the PR.
- Content-only changes (new RON files) do not bump `SIM_VERSION` but do change
  `content_hash`, which is checked at match start — note it in the PR.
- Architectural decisions go in `docs/adr/NNNN-title.md` (one page: context, decision,
  consequences). Link the ADR from the PR.

### Definition of done

A feature is done when: it has tests; it is reachable from the UI with keyboard only (if
user-facing); it is configurable via scheme if it affects balance; it is exposed in the API if
it is content; determinism CI is green; and this file reflects it.

### Things that will get a PR rejected

- A float in a sim crate.
- A `HashMap` iteration affecting sim state.
- Reading wall-clock time, env vars, or files from inside `tt-sim`.
- Game logic in `tt-render` or `tt-ui`.
- A netcode "special case" for singleplayer.
- Adding a weapon by adding a `match` arm in the sim rather than a behaviour node.
- Mutating content while a match is live.

---

## 20. Working alongside other agents (GitHub issue protocol)

Multiple agents and humans work this repo concurrently. Coordination happens **in GitHub, via
the `gh` CLI** — never through chat, memory, or assumption. The issue tracker is the shared
source of truth for who is doing what. If it isn't in an issue, it isn't claimed.

### 20.1 One-time bootstrap: seed the backlog

The **first** agent in a fresh repo creates the full workstream backlog before writing any
code. Check whether bootstrap already happened:

```bash
gh issue list --label workstream --state all --limit 1
```

If that returns nothing, bootstrap. Create the labels, then one issue per workstream for
every phase in §18 — the whole project, not just the current phase. Open issues are the plan;
an empty tracker means other agents have nothing to pick up and will collide with you.

```bash
# labels: phase, area, status, size
for l in "phase:0 Foundations" "phase:1 Terrain" "phase:2 CoreLoop" "phase:3 Content" \
         "phase:4 Maps" "phase:5 Netcode" "phase:6 AIVehicles" "phase:7 API" "phase:8 Polish"; do
  gh label create "${l%% *}" --description "${l#* }" --color 1D76DB --force
done
for l in area:sim area:terrain area:mapgen area:render area:ui area:net area:api \
         area:ai area:content area:audio area:tooling area:ci; do
  gh label create "$l" --color 0E8A16 --force
done
gh label create status:available  --description "Unclaimed, ready to pick up"   --color C2E0C6 --force
gh label create status:in-progress --description "Claimed by an agent or human" --color FBCA04 --force
gh label create status:blocked     --description "Waiting on another issue"     --color D93F0B --force
gh label create status:review      --description "PR open, awaiting review"     --color 5319E7 --force
gh label create workstream         --description "A unit of project work"       --color BFD4F2 --force
gh label create needs-decision     --description "Needs a human call"           --color E99695 --force
```

Create one issue per workstream. Every issue body uses this template:

```bash
gh issue create \
  --title "[phase:1][area:terrain] Material grid + chunked destruction" \
  --label "workstream,phase:1,area:terrain,status:available" \
  --body "$(cat <<'BODY'
## Goal
Implement `tt-terrain`: material grid, chunk metadata, carve/paint, collision queries.

## Scope
- [ ] `Terrain` struct and `MaterialId` table loading
- [ ] `carve_circle` / `carve_poly` / `paint_mask` with dirty-chunk tracking
- [ ] `solid_at`, `first_solid_along` (DDA), `swept_circle`
- [ ] Connected-component island detachment with halo limiting
- [ ] Property tests + destruction snapshot tests

## Out of scope
GPU upload (separate issue), mapgen (separate issue).

## Spec
AGENTS.md §5.

## Depends on
#<id of tt-fixed issue>

## Definition of done
AGENTS.md §19 "Definition of done". Determinism CI green.
BODY
)"
```

Rules for the backlog:

- **Slice issues so two agents rarely touch the same files.** Crate boundaries are the
  natural seam. If two issues must edit the same module, mark one `status:blocked` with a
  `Depends on #N` line rather than letting them race.
- Each issue names its spec section in this file, so an agent can start with no other context.
- Cross-cutting work (renames, dependency bumps, CI changes) gets its own issue and is done
  alone, never bundled.
- Record dependencies both ways: `Depends on #N` in the blocked issue, `Blocks #M` in the
  blocker. Keep `status:blocked` accurate — a stale block starves the queue.
- Re-run the bootstrap check at the start of each phase; add issues the phase revealed.

### 20.2 Every session starts here

Before doing anything else — before reading code, before planning:

```bash
gh issue list --label "status:available" --state open \
  --json number,title,labels,body --limit 50
```

Pick the highest-value unblocked issue: earliest phase first, then unblocked, then whatever
the human steering you asked for. Verify nobody beat you to it, then **claim it atomically
and visibly**:

```bash
gh issue edit <N> --add-label status:in-progress --remove-label status:available
gh issue comment <N> --body "Claimed by Claude Code session \`$(hostname)-$$\` at $(date -u +%FT%TZ). Starting work; branch \`agent/<N>-<slug>\`."
```

Then re-read the issue immediately after claiming. If someone else commented a claim first,
**yield**: revert your label edit, comment that you're releasing it, and pick another issue.
Last writer wins on labels, so the comment timestamps are the tiebreak, and the earlier one
wins.

If no issue is `status:available`:
- Look for `status:blocked` issues whose blockers have closed and unblock them.
- Look for `status:review` PRs that need a rebase or a CI fix.
- If genuinely nothing is open, open new issues for gaps you can see against §18 and say so;
  do not invent work outside the plan.

### 20.3 While working

- Branch name: `agent/<issue-number>-<short-slug>`. Never commit to `main`.
- Comment on the issue when something another agent needs to know changes: an interface you
  added to a shared crate, a dependency you discovered, a decision that affects their area.
  Assume other agents read the issue and nothing else.
- If the work turns out to be bigger than the issue, **split it**: open follow-up issues
  (`status:available`) and narrow the current one, rather than quietly expanding scope into
  files other agents own.
- If you hit a blocker: `gh issue edit <N> --add-label status:blocked --remove-label status:in-progress`,
  comment why and on what, then release it and pick up something else.
- If a decision needs a human: add `needs-decision`, state the options and your recommendation
  in a comment, and move on to other work. Don't idle.
- Rebase on `main` before opening the PR; if another agent landed in your area, resolve it in
  your branch, not theirs.

### 20.4 Opening the PR

```bash
gh pr create \
  --title "[area:terrain] Material grid + chunked destruction (#<N>)" \
  --body "$(cat <<'BODY'
Closes #<N>

## What
<one paragraph>

## Simulation impact
<none | SIM_VERSION bumped to X; golden replays re-blessed because Y>

## Verification
- [ ] `cargo clippy --workspace -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `cargo xtask verify-replays` green on all targets
- [ ] Keyboard-reachable (if user-facing)
- [ ] AGENTS.md updated (if behaviour or architecture changed)

## Notes for other agents
<interfaces added, files touched that others may be in, follow-ups opened>
BODY
)"
gh issue edit <N> --add-label status:review --remove-label status:in-progress
gh issue comment <N> --body "PR opened: <url>"
```

Then watch CI and fix failures on that branch. **Do not merge your own PR** unless the human
running the session explicitly tells you to. Merging is a human decision here, because
concurrent agents cannot see each other's un-merged work.

### 20.5 After merge

- Confirm the issue auto-closed (`Closes #N`); close it manually if not.
- Remove `status:review`.
- Unblock dependents: for each issue listing `Depends on #<N>`, if all its blockers are now
  closed, swap `status:blocked` → `status:available` and comment that it's ready.
- Pick the next issue (§20.2) rather than ending the session idle.

### 20.6 Invariants

- An issue is in exactly one `status:*` state at all times.
- An agent holds **one** `status:in-progress` issue at a time. Finish or release before claiming another.
- Never edit another agent's branch; never take over their `status:in-progress` issue without
  commenting first and waiting for a reply or a clear 24h+ silence.
- Never close an issue you did not complete; release it instead.
- If you change this protocol, change it in this file in the same PR, and comment on the
  affected open issues so other agents pick up the change.

---

## 21. Risks and mitigations

| Risk | Mitigation |
| --- | --- |
| Cross-platform determinism drift | Fixed point only; CI checksum comparison across x86-64/aarch64 from Phase 0, not Phase 5 |
| Terrain destruction cost spikes (big explosions + island detach) | Chunked work, halo-limited components, `max_debris` cap, benches with regression alerts |
| Lava/water CA is expensive or non-deterministic | Runs at 1/6 tick rate, fixed iteration order, bounded cell budget per tick |
| Weapon roster becomes 60 bespoke code paths | Behaviour node taxonomy enforced in review; a new `match` arm needs justification |
| AI too slow or too dumb | Forward model reuses the sim; strict ms budget; difficulty is error injection, not a worse algorithm |
| NAT traversal failures | Relay fallback from day one of Phase 5; measure hole-punch success rate |
| OpenAPI spec drift | Spec is generated and diff-checked in CI; clients regenerated from it |
| Scope creep (3D, modding VM, ranked play) | Listed as explicit non-goals; new scope requires an ADR |
| Asset production bottleneck | Placeholder art pipeline from Phase 1; themes are data so art can land late |

---

## 22. Glossary

- **Scheme** — the full rule configuration for a match (weapons, timers, physics, crates).
- **Tick** — one 1/60 s simulation step; the unit of netcode and replays.
- **Turn** — one team's playable period; many ticks.
- **Settle** — the post-fire period where the sim waits for everything to stop moving.
- **Behaviour node** — a composable data-described weapon/effect primitive.
- **Mole** — the player unit (#403). Players see moles; the code still says worm (`Worm`,
  `WormId`, `tt_sim::worm`, the `worm/…` sprite frames). Content and API fields use the
  new word (`molesPerTeam`, `moleHealth`, `moleSelect`, `moleNames`), and the old
  `worm…` spellings still load as aliases.
- **Checksum** — the per-tick state hash used for desync detection and replay verification.
- **Host-and-play** — one process running both the authoritative server and a local client.
- **Content hash** — hash of all loaded content; must match across peers to start a match.
- **Salvage** — a crafting material (ADR 0005); players see "materials". Not a terrain
  `MaterialId`.

