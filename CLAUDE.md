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

Golden rule: **the simulation is a pure function.**
`fn step(state: &State, inputs: &Inputs) -> State` — no clock, no RNG source outside the
state, no filesystem, no GPU, no allocations whose count depends on pointer values.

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

The diagram is a summary; the **authoritative** edge list is `ALLOWED` in `xtask/src/main.rs`
(e.g. it also permits `tt-server → tt-ai` for AI takeover, `tt-audio → tt-proto` for
`SimEvent`, and `tt-render → tt-content` for weapon presentation data like sprite, trail and
aim range, `tt-ai → tt-mapgen` for `ReachField` when choosing where to stand, and `tt-ui → tt-mapgen`
for the map editor's parameter schemas and validation). Change both together. `check-deps` also rejects impure external crates (wgpu,
tokio, rand, libm, …) in the deterministic crates (`PURE`, `tt-content` included). That check
follows the whole resolved graph, not just direct dependencies (#191). The only exceptions are
`NOT_IN_SIM` edges the sim build never compiles: `tt-content → ron` (std loader) and
`tt-proto`/`tt-content → utoipa` (the `openapi` feature). xtask commands reject unknown flags,
missing values, unmatched replay names and empty sweeps.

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
- Tooling: `cargo xtask new-replay <name> [--ticks N --seed S --players P] [--demo | --match [--weapon ID] | --bot]` records a
  fixture; `cargo xtask bless-replays <names|--all> --reason "..."` re-records checksums after
  an **intentional** sim change (with a `SIM_VERSION` bump, reason copied into the PR body).
  `cargo xtask ci` runs `verify-replays` too.
  `cargo xtask regen-fixtures [--reason ...]` (#108) regenerates every fixture from its
  `new-replay` arguments in `tests/replays/fixtures.ron`, re-searching the bot match's seed
  until it ends with a winner. Unchanged content regenerates byte-identically. Add a manifest
  line with each new fixture: a test fails otherwise, and `regen-fixtures --init` infers and
  verifies lines for new files. `bless-replays` refuses a fixture that records `SelectWeapon`
  once the content hash has changed. `cargo xtask verify-replay <file>` checks any single
  replay, such as a match the game auto-saved. Format and API: `tt-replay` crate docs.

---

## 4. Simulation core (`tt-sim`)

### 4.1 Tick model

- Fixed `TICK = 1/60 s` as `Fx`. The sim never sees wall-clock time.
- `World::step(&mut self, input: &TickInput)` advances exactly one tick.
- Render interpolates between the last two states by an alpha computed in `tt-app`.
- A turn is a wrapper state machine over ticks, not a separate clock.

### 4.2 Top-level state

```rust
pub struct World {
    pub tick: u64,
    pub rng: Pcg64,
    pub terrain: Terrain,
    pub wind: Wind,
    pub weather: WeatherState,
    pub teams: Arena<Team>,
    pub worms: Arena<Worm>,
    pub projectiles: Arena<Projectile>,
    pub crates: Arena<CratePickup>,
    pub vehicles: Arena<Vehicle>,
    pub mines: Arena<Mine>,
    pub ropes: Arena<RopeConstraint>,
    pub turn: TurnState,
    pub scheme: SchemeId,          // index into immutable content tables
    pub events: EventQueue,        // drained by render/audio, not part of checksum
    pub diagnostics: Diagnostics,
}
```

Immutable content (weapon stats, vehicle stats, scheme values) lives in `&Content`, passed
to `step` by reference. It is hashed **once** at match start into the match seed so that two
peers with different content files desync immediately and loudly rather than subtly.

### 4.3 Turn state machine

```
Idle → Deploy(team) → Ready → Aim → Charge → Fire → Flight → Settle → Retreat → EndTurn
                                   ↑_________________|   (multi-shot weapons)
                      ↓ any state can fall through to Settle on timeout
EndTurn → SuddenDeathCheck → CrateDrop → EnvironmentalTick → Interlude → Deploy(next team)
```

- `Settle` waits for all bodies below a velocity threshold **or** a hard cap
  (`scheme.settle_timeout_ticks`) — never an unbounded wait, or an oscillating body hangs
  the match.
- `Retreat` (configurable seconds) lets the active worm move after firing.
- `Interlude { ticks_left }` (#342) is the pause between turns, after
  `EnvironmentalTick` and before the next `Deploy`. Nobody has control while the last
  turn's outcome shows. It lasts `match.turnGapS` (default 2 s, `pro` 1 s, `beginner` 3 s;
  scheme-less matches skip it), a decided match skips it, and its ticks count toward
  sudden death's match minutes. `World::next_living_team` names who plays next.
- `Ready { ticks_left }` (#263) is the hand-over: the turn clock waits until the active
  player's first pressed button or command, which then applies as ordinary input, or until
  the scheme's `match.readyTimeS` runs out (default 5 s; scheme-less matches skip it).
  The worm can't move meanwhile. The AI taps FINE to skip it, and the HUD shows "GET READY
  - PRESS A KEY". It's ordinary input, so lockstep is unchanged.
- Hot-seat, AI, and remote players all feed the same `TickInput`. The turn machine does not
  know who is controlling.
- Implemented in `tt_sim::turn`: `World::turn` (state) and `Rules::turn` (timers).
  `World::setup_match` places teams on spawn points shuffled with the `TURN_ORDER` stream,
  then spread out by `turn::spread_points` (#172). That is a min-distance pick from 150 px,
  relaxing by ⅛ until every worm fits, with worms dealt to teams round-robin. Each
  distance starts afresh, so wide early picks can't crowd the rest (#56). Most map types
  start worms 80–150 px apart.
  Weapons enter Flight via `turn::fired(world, more_shots)`. "Quiet" means every living worm
  is grounded, no projectiles are in flight, and no debris is falling. The turn ends early
  when the active worm is hurt or at most one team is left. Replay worlds with a map set up
  one team of 4 per header player.
- Sudden death is `tt_sim::sudden_death`. It starts at the `SuddenDeathCheck` after
  `trigger_turn` turns, or after `round_time_limit_min` minutes of match ticks.
  - `HealthTo1` drops every worm to 1 HP. `Doomsday` starts the `doomsday` event each turn.
  - In every mode the sea then rises `water_rise_px_per_turn` px per turn, so matches end.
  - It is telegraphed on the event banner three turns ahead. Matches without a scheme
    have none.

### 4.4 Worm physics

Worms are not rigid bodies; they are a bespoke character controller, because artillery-game
movement is a specific, tuned feel:

- Walking: step-up to `scheme.max_step_px` (default 7), slide down slopes up to a max angle,
  else fall.
- Jump (`Space`) and backflip (`Space` twice): fixed impulse vectors from the scheme.
- Falling damage: `(fall_distance_px - threshold) * scheme.fall_damage_scale`, capped.
- Airborne worms collide with terrain via swept-circle vs material grid (§5.3).
- Rope/jetpack/parachute are *movement tools* implemented as `MovementMode` variants on the
  worm, not as weapons with special cases.
- Implemented in `tt_sim::worm`. A worm is a disk (`MovementParams::radius`, default 5 px)
  centred on `Worm::pos`. Walking moves whole pixels, and airborne motion uses
  `Terrain::swept_circle`. Contacts within 60° of straight up land the worm, and steeper
  contacts make it slide. Backflip is `JUMP` pressed again within `double_tap_ticks` of a
  jump. Constants live in `Rules::movement` (state). `World::active` names the one worm
  that receives input; the turn state machine sets it. Leaving the map or entering water drowns.
  A buried worm is pushed out upwards, else sideways or down. One that can't be freed stands
  where it is. A worm pinned against a wall it can't slide down steps ½ px off it and falls.
- Movement tools (#112) are `LaunchKind::Movement` weapons that call `worm::enter_tool`.
  Using one is not a shot: the turn stays in Aim, and a weapon can follow. The tool's
  state is `Motion::tool`, one per worm. That replaces §4.2's `ropes` arena, since a worm
  holds at most one rope.
  - **Rope:** a hard constraint, with ←/→ to swing, ↑/↓ to climb, and Jump to let go
    with momentum. It does not wrap around corners.
  - **Bungee:** armed with `Motion::bungee`. It attaches as an elastic rope when the
    worm next leaves the ground, including by jumping.
  - **Jetpack:** fuel ticks, ↑ and ←/→ to thrust. Lit on the ground, or touching down
    mid-flight, it stays lit and **parked** (#340): the worm walks, ↑ takes off, and Jump,
    back-jump, losing control or picking another weapon puts it out. A second FIRE while
    it's lit costs nothing. Each axis has its own speed cap (2.5 sideways, 3 up, 4 down),
    so climbing never starves steering.
  - **Parachute:** a capped fall speed, drift with ←/→.
  - **Low gravity:** `TurnState::low_gravity`, applied to the active worm until the turn
    ends.

  The HUD (#341) gives each tool its own control hint (`AimHint::Tool`), a status line
  while one is in use (`TurnSnap::tool_on`, e.g. "JETPACK ON"), and a fuel gauge under a
  worm with a jetpack lit (`TurnSnap::jet_fuel`).
  None of them take fall damage while active. Losing control drops the rope or jetpack.
  On a rope or jetpack, ↑/↓ don't change the aim.

### 4.5 Projectiles

- Integrated with semi-implicit Euler at sim rate; fast projectiles (bullets, railgun) use
  a swept segment raycast instead of discrete steps.
- Forces: gravity (scheme), wind (per-weapon `wind_factor`), drag (per-weapon), and
  environmental modifiers (§8).
- Collision response is a per-weapon `ImpactBehaviour`: `Detonate`, `Bounce { restitution,
  max_bounces }`, `Stick`, `Dig { depth }`, `Cluster { spawn }`, `Pierce { count }`.
- Implemented in `tt_sim::projectile`. Every projectile is a 2-px disk swept against the
  terrain (½-px sampling, so nothing tunnels) and tested segment-vs-disk against worms. The
  shooter is immune for 6 ticks. Fuses count down in ticks, and bouncers come to rest on the
  ground. Only impacts faster than 0.5 px/tick count as bounces (`Bounced`, `max_bounces`), so
  rolling doesn't. `explode()` carves the crater and detaches islands, then applies falloff damage
  (measured from the worm's edge) and upward-biased knockback, in worm index order.
  Projectiles in water or out of bounds are removed, and all expire after 60 s.
  `World::spawn_projectile` is the weapon entry point.

### 4.6 Events

`EventQueue` carries `SimEvent` values (explosion, damage, pickup, death, splash, dig,
chat-bubble). Render and audio consume these; the sim never reads them back. This keeps
presentation entirely downstream and lets the headless server drop them for free.

---

## 5. Terrain (`tt-terrain`)

### 5.1 Representation

```rust
pub struct Terrain {
    pub width: u32, pub height: u32,          // px, power-of-two-ish, up to 8192 × 2400
    materials: Box<[MaterialId]>,             // 1 byte per px, 0 = air
    chunks: Box<[ChunkMeta]>,                 // 128×128 px chunks
    pub water_level: Fx,
    pub indestructible_border: BorderFlags,
}
```

- `MaterialId` indexes a material table: `{ name, destructible, density, friction,
  restitution, is_ice, is_water, damage_on_contact, tint_index }`. Ice maps get a slippery
  material; volcano maps get `lava` with `damage_on_contact`.
- Chunks carry `dirty: bool`, `empty: bool`, `solid_count: u32` — most queries early-out on
  `empty`/full chunks.

### 5.2 Destruction

- `carve_circle(center, radius, falloff)` and `carve_poly(...)` clear materials, mark chunks
  dirty, and return an `AffectedRegion`.
- **Island detachment:** after a carve, run a connected-components pass restricted to the
  affected chunks plus a one-chunk halo. Components not touching an anchored border become
  `FallingDebris` bodies (a small blob with its own material bitmap) that fall and re-merge
  on landing. Cap the number of simultaneous debris bodies (`scheme.max_debris`) and merge
  the rest instantly to bound worst-case cost.
  Implemented as `Terrain::detach_islands(region, &DebrisConfig)` + `Terrain::step_debris`
  (once per tick, before `finish_tick`). Components are 8-connected solid pixels (liquids are
  not mass). Anchors: a flagged border, the map's bottom row (sea bed), any indestructible
  pixel, or the halo edge (support beyond the window is assumed). Debris falls straight down,
  lands exactly (concave shapes included), merges into air only, sinks below an open bottom,
  and does not collide with other debris. Over the cap, the largest pieces fall and the rest
  drop instantly, lowest first. In-flight debris is part of `Terrain::state_hash`.
  Generators for intentionally floating terrain (`floating_platforms`, `sky_arena`) must
  anchor it (e.g. an indestructible core), or carving near it will drop it.
- Deposition (girders, anvil-drop rubble, bridge weapons) uses `paint_mask`.
- All destruction is integer-exact; the GPU never writes back to terrain state.

### 5.3 Collision queries

- `solid_at(px, py)`, `first_solid_along(segment)` (DDA), `swept_circle(from, to, r)`.
- A per-chunk coarse bitmask (one bit per 8×8 px) accelerates raycasts.
- Surface normals are estimated from a 5×5 Sobel over the solidity field, quantized to 64
  directions so they are stable under tiny edits.

### 5.4 GPU upload

- Dirty chunks upload as `R8Uint` texture tiles once per frame (`tt-render::terrain`).
- Falling debris isn't in the material grid while it falls, so `sync` stamps each body into
  the chunks it overlaps (material and SDF tiles, presentation only). It re-uploads those
  chunks clean once the body moves on.
- The renderer textures the terrain by material + theme: a triplanar-ish lookup using the
  material id, a depth-from-edge field (computed as an 8-bit distance transform on dirty
  chunks only), and a theme atlas. This gives the classic "crust + fill" look with carved
  edges that re-crust correctly.
- The patterns are procedural in `terrain.wgsl` (`pattern_color`), with no atlas. The
  hand-painted pass (#332) added these to the classic family of styles (classic, pixel8,
  mono):
  - **Brush strokes** (`brush`): soil, rock, bedrock, ice and snow vary in broad streaks
    whose direction drifts across the map.
  - **Embedded stones:** sparse, irregular stones in soil, lit on top and shaded below,
    with a dark rim.
  - **Roots:** thin dark roots thread through the 30 px of soil under the grass crust.
  - **Grass tufts:** clumps of tapering, leaning blades stand up to about 7 px proud of
    grassy surfaces that face up. They're drawn in the air just outside the terrain, so
    they re-grow on every crater rim that faces up. Flat and vector keep their clean
    silhouettes.

---

## 6. Map generation (`tt-mapgen`)

One module per type, all behind:

```rust
pub trait MapGenerator: Send + Sync {
    fn id(&self) -> &'static str;                     // == MapParams::map_type
    fn name(&self) -> &'static str;
    fn params_schema(&self) -> &'static ParamSchema; // drives validation + UI + OpenAPI
    fn generate(&self, ctx: &GenContext<'_>, rng: &mut Pcg64) -> Terrain;
}
// GenContext { params: &MapParams, custom: &ResolvedParams, materials: &MaterialTable }
```

`MapParams` carries `{ map_type, theme, size: MapSize, seed, water_level, cavern: bool,
object_density, bridges, custom: BTreeMap<String, ParamValue> }`. `custom` keys are
`camelCase` (`"peakCount"`) and are validated against the generator's `ParamSchema`
(unknown keys, wrong types and out-of-range values are errors; absent keys take defaults).
Only `classic_hills` reads `cavern`, and only `canyon` reads `bridges`; other types ignore them.

Entry point: `tt_mapgen::generate_map(&Registry, &MapParams, &MaterialTable, &Requirements)
-> Result<GeneratedMap { terrain, spawn_points, stats }, MapGenError>`. Generators only
produce terrain; the pipeline owns the RNG (one fork of `Pcg64::from_seed(seed)` per attempt),
spawn solving, validation, retries and fallback. `cargo run -p tt-mapgen --example preview`
renders a map to PNG.

### 6.1 Shipped map types (v1)

| Type | Technique | Notable params |
| --- | --- | --- |
| `classic_hills` | fBm ridge noise → heightfield → solid below | `roughness`, `peak_count` |
| `multi_island` | Poisson-disk island seeds → metaball blobs → erosion | `island_count`, `separation`, `size_variance` |
| `cavern` | Closed border + cellular-automata cave carve (4-5 rule) | `fill_pct`, `smoothing_passes`, `connectivity` |
| `tunnels` | Agent/worm-walk digging through solid rock | `agent_count`, `walk_len`, `brush_radius` |
| `floating_platforms` | Grid-jittered slabs + optional rope anchors | `rows`, `cols`, `slab_size` |
| `ice_shelf` | Hills with `ice` crust, crevasses, floating bergs on water | `crevasse_count`, `berg_count` |
| `volcano` | Central cone, lava lake at base, lava tubes, periodic eruption anchor | `cone_height`, `lava_level`, `tube_count` |
| `maze` | Recursive-division or Kruskal maze, thick walls | `cell_size`, `braid_pct` |
| `sky_arena` | Thin top platforms, no bottom → heavy fall risk | `platform_count` |
| `canyon` | Two tall masses + a crossing bridge network | `gap_width`, `bridge_count` |
| `imported` | PNG mask or `.lev`-style bitmap import | `path`, `material_mapping` |

Shipped so far: `classic_hills`, plus three from #37:
- **`multi_island`:** asymmetric flat-topped bumps `(1 − d⁸)²` from the sea bed, with
  ridged and fBm erosion. The mesa tops give about 3× the spawn points a 4 × 4 match needs
  (#193).
- **`cavern`:** a 4-5 CA on 16 px cells, keeping only the largest cave. Wall regions not
  connected to the border are dissolved, so nothing floats (§5.2). Its `fillPct` range is
  0.42–0.50 because percolation is sharp.
- **`tunnels`:** random-walk diggers, biased horizontal so floors are walkable.

#38 added four more:
- **`floating_platforms`:** a jittered grid of slabs.
- **`sky_arena`:** a few thin, wide platforms.
- **`canyon`:** two masses either side of a chasm, with girder bridges set into both faces.
- **`maze`:** a recursive backtracker, braided by `braidPct`. Lone pillars are dropped, and
  water stays below the maze floor.

Each slab or platform has a small bedrock core as its anchor. Slab sizes scale with map
height.

#39 added two more:
- **`ice_shelf`:** a shelf with an ice crust over snow and rock, sloping into the sea at
  both ends. V-shaped crevasses stop short of the sea. Bergs are ice columns standing on
  the sea bed.
- **`volcano`:** a concave cone with a crater bowl holding a lava pool, and lowland basins
  filled with lava up to the `lavaLevel` line. Edge rims keep the lava on the map, and
  closed lava tubes inside the cone are half full.

`imported` shipped with #129. The mask is content: `content/maps/<id>.ron` (`MapDef`) plus
`<id>.png`.
- **Loading:** `tt_content::load` decodes the PNG on the std side, and `MapDef::build` maps
  each `#rrggbb` to a material. An unknown colour is an error naming the colour and pixel,
  and fully transparent pixels are air. The result is a `tt_terrain::MapAsset`, a
  run-length-encoded `MaterialMask`.
- **Hashing:** assets are in `Content::maps`, the content hash, and the manifest
  (`map/<id>`).
- **Generator:** the `map` param (`ParamKind::Text`) names the asset, and
  `GenContext::maps` (`generate_map_with`) supplies it. The mask is copied 1:1 at its own
  size, and scaled by nearest neighbour otherwise.
- **Validation:** an imported map makes one attempt and never falls back to
  `classic_hills` (`MapGenerator::max_attempts`, `fallback`). Bad requests fail with the
  validation error, or `UnknownMap` (`MapGenerator::check`). The solid floor is 0.005 and
  there is no reachability floor, since the author decides.
- **Picking one:** `Content::resolve_map` turns `--map <asset id>` (app and `tt-server`)
  into `imported` at the mask's size. `mapgen-sweep` skips the type. `twin_peaks` ships as
  the example.

### 6.2 Generation pipeline

```
seed → base field → type-specific carve → erosion pass → material assignment (theme)
     → water/lava fill → validation → spawn-point solve → object placement (mines, barrels, bridges)
```

### 6.3 Validation (every generator must pass)

- `spawn_points >= teams * worms_per_team`, each on walkable surface with headroom.
- Reachability: a flood-fill with worm movement rules must connect ≥ `scheme.min_reachable_pct`
  (default 70%) of spawn points, or the generator retries with a derived seed (max 8 tries,
  then falls back to `classic_hills`).
- No worm spawns inside lava/water or under an unavoidable instant-death condition.
- Solid fraction within `[0.12, 0.75]`. A sparse-by-design type may lower the floor with
  `MapGenerator::min_solid_fraction`: `floating_platforms` uses 0.03 and `sky_arena` 0.005.
- Reachability is `tt_mapgen::ReachField` (#40), a union-find over standable ground:
  - Edges join ground a worm can walk to (step ≤ 7), drop to, or jump or backflip to
    (about 26 px up over 64, or 60 px up over 18).
  - It is undirected, so a one-way drop still connects two areas.
  - Lava surfaces are wadeable and count as ground; water is never ground.
  - When the floor applies, only the spawn points in the main area are kept.
  - Types separated by design opt out with `MapGenerator::min_reachable_fraction`:
    `multi_island`, `floating_platforms` and `sky_arena` use 0, and `cavern` uses 0.5.
  - Crates will reuse it (#131).
- `cargo xtask mapgen-sweep [--seeds N]` runs every type × size × seed on all cores.
  `.github/workflows/nightly.yml` runs it with 200 seeds, and any fallback fails it.

Validation lives in `tt-mapgen::validate` and is shared by the HTTP API, so `POST /maps/validate`
gives the exact same verdict as the game.

### 6.4 Themes

A theme is content, not code: `content/themes/<name>.ron` defines the material→texture atlas
mapping, palette, sky gradient/parallax layers, ambient audio bed, particle tint, and default
weather weights. Themes: `grassland`, `desert`, `arctic`, `volcanic`, `urban`, `jungle`,
`alien`, `underwater`. **Theme and map type are independent axes** — arctic caverns and
volcanic islands must both work.

Implemented in `tt_content::theme` (#41), with the 8 themes in `content/themes/`. Colours
are `#rrggbb`. Only `weather` is in the content hash; the rest is presentation, as with
graphics styles.
- **Rendering:** `BackgroundTheme::from_theme` and `TerrainPalette::from_theme` convert a
  theme. `Renderer::set_palette` keeps the palette across terrain re-creation.
- **Weather bias:** with `themeBias`, `Rules::apply_theme_bias` multiplies the scheme's
  event weights in `World::generate`.
- **App:** `tt-app --map <type> --theme <id>` overrides the scheme's map section.
- **Ambience (#364):** `ambience: "ambience/<bed>"` names one of `tt_audio::synth::
  AMBIENCE_BEDS` (wind, blizzard, meadow, jungle, rumble, hum, deep, city), synthesized on
  first use as seamless 6 s loops. `AudioEngine::set_ambience` cross-fades over 1.5 s, and
  an unknown bed plays wind. A tt-app test requires every shipped theme to name its own bed.
- **Music (#408):** `music: "music/<track>"` names one of `tt_audio::music::TRACKS`, one
  per theme plus `menu`. A track is a small song description (tempo, scale, a chord per bar,
  step patterns for bass, chords and drums, instruments) plus a lead melody composed from its
  seed in an A A' B A form. `music::render` synthesizes it into a 30–45 s stereo loop with a
  little reverb, and notes and reverb tail wrap round the end, so it loops seamlessly (a test
  checks). That takes 70–200 ms, so natively a worker thread renders it, and nothing renders
  without an output device. `AudioEngine::set_music` cross-fades over 2 s, and
  `AudioEngine::update` (called each frame) starts a track once it's ready. The menu plays
  `music/menu`, and `dress` plays the theme's. `cargo run --release -p tt-audio --example
  music_wav -- DIR` writes them as WAV files. Like `ambience`, it's presentation, outside
  the content hash.
- **Particle tint (#364):** `scene::particle_tint` turns `particleTint` into linear RGB, and
  `Renderer::set_particle_tint` applies it. Crater debris takes the tint, bounce dust is
  half tint, and blast smoke 30%.
- **In a match:** `tt-app`'s `dress` applies the background, tint, ambience and music at
  match start, restart and replay.

---

## 7. Weapons (`tt-content` + `tt-sim::weapons`)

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
        sprite: "proj/rocket",
        mass: 1.0,
        drag: 0.002,
        wind_factor: 1.0,
        gravity_scale: 1.0,
        impact: Detonate,
        trail: Some("smoke"),
    )),
    effects: [
        Explosion(ExplosionSpec(
            damage: 45,
            radius_px: 44,
            falloff: Linear,
            knockback: 1.0,
            terrain_radius_px: 44,
            shake: 0.6,
        )),
    ],
    sounds: (fire: "fire/rocket", impact: "explode/medium"),
    tags: [Standard, WindAffected],
)
```

Numeric fields in content are decimals for authoring ergonomics and are converted to `Fx`
**once** at load with a documented rounding rule: decimal text → nearest `f64` (IEEE,
correctly rounded), then `f64` → Q32.32 exactly with round-half-to-even on the 32nd fractional
bit, using integer ops on the bit pattern (`tt_content::fixed::decimal_to_fx`). `tt-content` is
the only place a float→fixed conversion is allowed. The schema is `tt_content::weapon::Weapon<N>`:
`Weapon<f64>` is the authoring form (RON/JSON) and `Weapon<Fx>` is the resolved sim form. JSON
fields are camelCase. RON accepts the snake_case spellings shown above as aliases.

Firing is `tt_sim::firing`: `Worm::aim` (degrees, +up) moves with UP/DOWN (FINE = ¼ speed)
or `SetAim`. Charge weapons go Aim → Charge on the FIRE press and fire on release or full
charge (power = min + (max − min) × held/charge_ticks, exact). Fixed-power weapons fire on
the press. Hitscan rays use the `WEAPON_SPREAD` stream. Ammo is per team, and
`uses_per_turn`/`ends_turn` decide between Aim and Retreat after Settle. A Utility weapon with no
effects (pass turn) ends the turn at once, with no Flight or Retreat.
- **Every use is checked (#170):** shots, tools and call-ins need ammo, and shots also need
  `turn.shots < uses_per_turn`, so `endsTurn: false` keeps the worm in control without
  giving unlimited shots.
- **Ammo at 0** deselects the weapon.
- **Hitscan rays start at the worm's centre (#177),** lengthened by the muzzle offset, so a
  worm overlapping the shooter is hit. Melee already reached it.
- **Bullet bursts (#176):** every ray resolves in one tick, so per-ray damage is low.
  - Minigun: 20 rays × 2 HP, 6°, knockback 0.1, so about 40 HP point blank.
  - SMG: 10 rays × 3 HP, 6°, knockback 0.12, so about 30 HP.
  - The test `bullet_bursts_hurt_but_do_not_one_shot` pins the bounds and the knockback
    staying under the speed cap.
- **A beam doesn't hit the worm it comes out of (#171):** the owner is skipped when the beam
  starts inside its disk, as Utility beams (lightning rod, blowtorch) do.
- **A tool that can't engage** (a rope that hits nothing, a parachute on the ground, low
  gravity already on) emits no `Fired` and costs nothing.
- **Instant utilities (#363):** a `Utility` weapon with `endsTurn: false` is used on the
  press, like a tool (`firing::instant`, `use_instant`). It isn't a shot, so a weapon can
  still be picked and fired after it, but it gets only `usesPerTurn` uses a turn
  (`TurnState::instant_uses`). The validator allows only `CrateSpy`, `Shield` and `Heal`
  effects there. When none of its effects would act (`effects::would_act`), it is refused
  at no cost, and the app names the reason.
  - **Crate spy:** `CrateSpy` sets `TurnState::crate_spy` for the turn.
    `CrateSnap::spied` carries each crate's contents ("Bazooka", "+25 HP", "Trap!"), and
    the HUD shows them on plates above the crates.
  - **Team shield:** `Shield { factor, turns }` sets `Worm::shield_factor`/`shield_turns`
    on every living worm of the user's team (`SimEvent::Shielded`). `worm::damage` scales
    weapon, fall and environment damage by it, but not drowning, sudden death or poison.
    A self-destruct uses `worm::sacrifice`, so a shield can't save it. It counts down at the
    team's own Deploy and drops as the `turns`-th starts. Shielded worms show a pale
    `fx/shield` bubble, and the HUD floats "Shielded" and "Shield down". Fixtures:
`new-replay --match --weapon <id>` (`tests/replays/weapon-*.ttrp`).

### 7.2 Behaviour node taxonomy

- `LaunchKind`: `Projectile`, `Hitscan`, `Melee`, `Placed`, `AirStrike`, `Summon`,
  `Utility`, `VehicleEntry`.
- `ImpactBehaviour`: as §4.5.
- `EffectSpec`: `Explosion`, `Cluster`, `Burn`, `Poison`, `Freeze`, `Push`, `Teleport`,
  `Heal`, `TerrainPaint`, `SpawnEntity`, `Homing`, `Drill`, `Beam`, `SpawnWeather`,
  `CrateSpy`, `Shield`.
- `AimMode`: `Angular`, `FreeCursor`, `DirectionOnly`, `Trajectory` (homing target pick),
  `None`.

A weapon is a list of these; the sim walks the list. Adding `Freeze` adds one enum variant +
one handler, and *every* weapon can then use it.

Implemented in `tt_content::weapon` (schema) and the sim's `firing::fire` (launch kinds),
`projectile::step_one` (impacts) and `effects::apply` (effects, via `effects::run` with an
`EffectCtx`). `Weapon::map` lists every decimal field with its path once; resolve and the
validator both use it. `FreeCursor` weapons fire on the `Command::Target` confirm. Targets are clamped to the map plus
`TARGET_MARGIN` (256 px), since any peer can send any coordinates.
`Trajectory` weapons store the target for `Homing`. Stub nodes (`Summon`, `VehicleEntry`,
`Burn`, `Poison`, `Freeze`, `SpawnEntity`, `Beam`, `SpawnWeather`) load with a validator
warning and do nothing until their issues land. How to add a node:
`docs/behaviour-nodes.md`.

### 7.3 Roster targets (v1 ≈ 60 weapons)

Grouped by family — ship at least two per family in Phase 3:

- **Ballistic:** bazooka, homing missile, mortar, grenade, cluster bomb, turnip bomb,
  thunder grenade, sticky bomb.
- **Hitscan/precision:** shotgun, handgun, smg, minigun, longbow, railgun.
- **Melee/push:** uppercut, flame fist, baseball bat, nudge, self-destruct.
- **Placed:** dynamite, mine, landmine cluster, proximity charge.
- **Air:** air strike, napalm strike, mine strike, carpet bomb, brick strike.
- **Terrain tools:** girder, bridge kit, drill, blowtorch, pneumatic drill, anvil drop
  (super), earthquake-in-a-can.
- **Movement:** rope, bungee, parachute, jetpack, teleport, low-gravity.
- **Utility:** pass turn, surrender, crate spy, health boost, team shield.
- **Elemental (theme-linked):** flamethrower, freeze ray, acid flask, lightning rod,
  lava bomb.
- **Supers:** anvil drop, doomsday, nuclear test, meteor shower, tsunami.

Shipped so far: the ballistic and hitscan/precision families, plus melee (uppercut,
flame fist, baseball bat, nudge), dynamite, and air/carpet/brick strikes
(`content/weapons/`). Each has a `tests/replays/weapon-<id>.ttrp` fixture. Mine weapons
shipped with #33. Crate spy and team shield shipped with #363 (see "Instant utilities"
below). Utility and elemental weapons shipped with #31: pass turn, health
boost, flamethrower, freeze ray, acid flask, lightning rod, lava bomb and napalm strike.
Terrain tools and teleport shipped with #30: girder and bridge kit (`TerrainPaint` bars
at the cursor), drill missile (`Dig`), blowtorch (`Drill` plus `Beam`), pneumatic drill
(`Drill { down: true }`) and teleport. Movement tools (grappling rope, bungee, jetpack, parachute, low gravity) shipped with
#112. Placed charges, and any fused charge at rest, don't hold Flight (`Projectile::placed`,
#141): the shooter retreats while the fuse burns, and the final Settle waits for the
blast. Self-Destruct shipped with #102 (`LaunchKind::Dash`: the worm dies, and its body flies as
the projectile, fused to its range). The supers shipped with #110:
- **Tsunami** and **nuclear test** use `WaterRise`. The nuke also poisons everyone.
- **Doomsday** and **meteor shower** use `MeteorShower`, which drops `meteor` bodies.
  Meteors are `Projectile::weather`: they never hold Flight or Settle. Flight is also capped
  at 60 s (`FLIGHT_CAP_TICKS`), like Settle.
- **Anvil drop** is an air-dropped body with the `Smash { count }` impact, which goes
  off at each contact and keeps falling.
- **Earthquake-in-a-can** starts an earthquake.

They all use the `SpawnWeather` effect, which starts a content event at once without
telegraphing, since they are player actions. Status lives on the worm:
`poison` ticks at every Deploy and never takes a worm below 1 HP, and `Heal` cures it.
`frozen_turns` makes Deploy skip that worm's team. Burn flames are sim entities
(`tt_sim::fires`, `World::fires`). They fall, stick and burn touching worms every 10
ticks, last 3 s, hold the turn while alive, and drown in water. `DirectionOnly` and `None` aim
keep the shot level. Cluster bomblets are ordinary weapons
tagged `Fragment` (`Limited(0)` ammo, never in crates, hidden by UIs). `WeaponId`s are
indices into the id-sorted table, so adding a weapon shifts them. Regenerate any fixture
that records `SelectWeapon` (`cargo xtask regen-fixtures` does them all); don't re-bless it.

### 7.4 Weapon configuration (user-facing)

Every numeric field above is overridable per scheme:

```ron
// content/schemes/pro.ron (excerpt)
weapon_overrides: {
    "bazooka": (ammo: Infinite, damage_scale: 1.0, radius_scale: 1.0),
    "thunder_grenade": (ammo: Limited(1), delay_turns: 5, crate_probability: 0.02),
    "turnip_bomb": (ammo: Limited(2), damage: 50, cluster_count: 5),
},
```

Override resolution order: `base weapon → theme override → scheme override → lobby override`.
Resolution happens once at match start into a flat `WeaponTable`; the sim reads only the
flat table. Clients hash the table and compare — mismatched configs cannot start a match.

Implemented in `tt_content::scheme::apply_layers`.
- **Fragments and blasts follow their parent (#174).** A weapon's `damageScale`,
  `radiusScale` and absolute `damage` reach the weapons it runs (`Cluster` effects and
  impacts, `SpawnEntity` blasts), recursively. An absolute `damage` is passed on as the
  ratio it changed the parent's first explosion by, so `turnip_bomb: (damage: 50)` takes each
  fragment from 60 to 40.
- **Children can be shared** (`cluster_fragment`, and `mine_blast` for every mine), so the
  parent gets a private copy, `~<parent>/<child>`. `~` sorts last, so shipped `WeaponId`s
  don't move, and map mines keep the base blast.
- **A child named in the same layer** keeps only its own override.
- **`damageScale` covers beams but not heals.**

Per-weapon knobs exposed in the UI: `ammo`, `damage`, `radius`, `power`, `delay_turns`
(turns before available), `crate_probability`, `uses_per_turn`, `ends_turn`, `fuse_seconds`,
`wind_factor`, `cluster_count`, `homing_strength`.

---

## 8. Environment (`tt-sim::weather`)

### 8.1 Wind

- `Wind { current: Fx, target: Fx, change_rate: Fx }`, re-rolled at turn start within
  `scheme.wind_range`, optionally drifting mid-turn (`scheme.wind_drift`).
- Affects projectiles by `wind_factor`, particles, flame spread, rain angle, and the HUD
  wind bar.
- Implemented in `tt_sim::wind`. Strength is in `[-range, range]` (±1 = full; the HUD shows
  it directly). It is re-rolled at Deploy, eases at `change_rate` per tick, and drifts only
  during a turn. Projectiles get `current × max_accel × wind_factor`. `Wind` owns an RNG
  seeded once from the `WIND` stream, so other systems' draws can't shift it.

### 8.2 Environmental events

```rust
pub enum EnvEvent {
    Earthquake { magnitude: Fx, duration_ticks: u32 },
    AcidRain   { dps: Fx, duration_ticks: u32 },
    Rain       { intensity: Fx, raises_water: bool },
    Snow       { intensity: Fx, accumulates: bool },
    Sandstorm  { wind_bias: Fx, visibility: Fx },
    Eruption   { vents: Vec<IVec2>, lava_rate: Fx },
    Fog        { visibility: Fx },
    Thaw       { ice_melt_rate: Fx },
    MeteorShower { rate: Fx, damage: Fx },
    Tide       { amplitude: Fx, period_ticks: u32 },
    LowGravity { scale: Fx, duration_ticks: u32 },
}
```

Mechanics:

- **Earthquake** — screen shake plus a terrain settling pass: unsupported overhangs are
  re-evaluated by the island-detachment routine; loose worms take knock damage. Bounded cost
  by processing chunks in a fixed order over N ticks.
- **Acid rain** — periodic small damage to exposed worms (raycast upward for cover), and
  slowly dissolves `soft` materials. Vehicles take double.
- **Rain** — raises `water_level` by a fixed amount per tick when `raises_water`, drowning
  low worms. Also extinguishes fire.
- **Snow** — accumulates by painting a thin `snow` material on upward-facing surfaces, which
  then becomes slippery. Changes map topology over a long match.
- **Eruption** — lava emitters at vents; lava is a material with cellular-automaton flow at
  a reduced tick rate (every 6th tick) for determinism and cost.
- **Tide / water rise** — generalizes sudden death's rising water.

### 8.3 Scheduling

Scheme config:

```ron
environment: (
    enabled: true,
    events_per_match: Range(2, 5),
    earliest_turn: 3,
    weights: { "earthquake": 1.0, "acid_rain": 0.8, "rain": 1.2, "eruption": 0.4 },
    theme_bias: true,          // volcanic maps favour eruption, arctic favours snow
    announce_turns_ahead: 1,   // telegraphed in the HUD
),
```

Events fire in `EnvironmentalTick` between turns, chosen with the sim RNG. Always telegraph
before they land — surprise global damage is bad game feel and worse netcode UX.

Implemented in `tt_sim::environment` (`World::env`, `Rules::env`). Events are content:
`content/effects/<id>.ron` holds `EnvEvent { id, name, kind }` (`tt_content::env`), and
scheme `environment.weights` keys must name loaded events. The scheduler works like this:
- It rolls the match's event count once, on the `ENVIRONMENT` stream.
- At each `EnvironmentalTick` there is a 1-in-3 chance to pick a weighted event. It may
  not start before `earliestTurn`.
- The pick is telegraphed `announceTurnsAhead` turns early (`EnvAnnounced`, shown on the
  HUD banner), then `EnvStarted`, and later `EnvEnded`.

Shipped kinds:
- **Earthquake:** every 6 ticks it jolts grounded worms and emits `Quake` for camera and
  rumble. It re-checks unsupported terrain one chunk row per tick.
- **Rain:** puts out fires. With `raisesWater`, the sea rises `intensity` px/s.
- **Tide:** the sea follows a sine around its level, applied as an offset, so rises from
  other sources during a tide are kept. The offset is removed when the tide ends.
- **LowGravity:** worms and projectiles via `World::env_gravity`.

`WaterRise` and `MeteorShower` (#110) are also kinds. #43 added the rest:
- **AcidRain:** hurts worms open to the sky, and soil and snow dissolve.
- **Snow:** a crust settles on surfaces. **Thaw:** surface ice melts.
- **Sandstorm:** a wind bias that projectiles feel, plus haze. **Fog:** haze only.

Surface passes sample 16 random columns per interval. Haze is presentation only
(`SceneSnapshot::env_haze`, drawn under the HUD). **Eruption** (#44) picks vents on the
surface and stacks `rate` lava pixels over each on every CA step.

Liquid terrain is `tt_sim::liquid`. Lava and water pixels flow in a deterministic
cellular automaton:
- It steps every 6 ticks, bottom-up then left to right, up to `CA_BUDGET` = 4096 active
  cells per step; the rest wait for the next step.
- Each cell tries down, then diagonal down (alternating sides). Under pressure it moves
  sideways; otherwise it walks toward the nearest drop within 48 px, with ties going to
  −x so nothing oscillates. That makes it terminate.
- A moved cell wakes ±8 px around where it was, and craters wake their region.
- Lava burns worms at 10 HP/s.
- Bench: `cargo bench -p tt-sim --bench liquid`, about 2.5 ms per full-budget step., and eruption with
#44. `theme_bias` applies theme weather (#41).

---

## 9. Crates, vehicles, mines, AI

### 9.1 Crates

- Types: `Weapon`, `Health`, `Utility`, `Trap` (explodes), `Fuel`, `Vehicle`.
- Drop at `EndTurn` with `scheme.crate_rate`; position sampled on a reachable surface
  (reuses mapgen's reachability field), parachuted down. The field is built only when the
  drop roll passes (≤ ~17 ms on Huge maps); the landing column's top surface must be in the
  area holding most living, grounded worms, falling back to the plain top-surface rule
  after `REACH_TRIES` misses or when no worm stands on reachable ground.
- Weapon crate contents are weighted by each weapon's `crate_probability`, with the scheme's
  `crate_exclusions` removed.
- `CrateShower` is an EnvEvent-adjacent effect for chaotic schemes.
- Implemented in `tt_sim::crates` (`World::crates`), dropped in the turn machine's
  `CrateDrop` phase. The `CRATES` stream rolls `crates.rate`, then the contents: a trap
  (`trapChance`, which runs the `crate_trap` blast weapon), health (3 in 10), or a weapon
  weighted by `crate_probability`, or a vehicle call-in (`vehicleCrateChance`, §9.2).
  `Fragment` weapons, weapons with infinite ammo in the match (their crate would be empty),
  call-ins the match can't use,
  and `crates.exclusions` are skipped,
  and the weights are resolved into `Rules::crates` from the match content. A crate lands
  on a random column's top surface above water, parachuting down at 1.25 px/tick from at
  most 240 px above it (`DROP_HEIGHT`, about 3 s). Blasts knock it loose. Any living worm
  touching it collects it (`CrateCollected` with contents). A crate still parachuting
  holds the Interlude until it lands, up to `CRATE_WAIT_CAP_TICKS` (6 s) past the gap
  (#346), so the next turn never starts under a falling crate. Crates knocked loose
  mid-turn never hold Settle. The app plays `ui/crate`, shows "Crate incoming!" and
  follows the crate down. Matches without a scheme drop no crates. A falling
  crate hangs under a striped `crate/parachute` canopy, which sways with it (#72).
- **Utility and fuel crates (#365):** `crates.utilityChance` and `crates.fuelChance` are
  rolled after the trap, and only when non-zero, so schemes without them keep their crate
  draws. `intermediate` uses 0.1 and 0.05, and `crazy_crates` 0.2 and 0.1.
  - A **utility** crate holds a `Boon`: crate spy or extra time (`EXTRA_TIME_S`, 15 s). It
    applies now if the collector's team is playing and can still aim; otherwise
    `Team::boons` saves it for that team's next Deploy (`crates::grant`).
  - A **fuel** crate fills the fuel-burning vehicle the collector rides, else its lit
    jetpack, else gives the team one jetpack (`CrateRules::jetpack`).
  - Both use the `crate/utility` sprite. The HUD floats "+Crate Spy", "+15 s" or "+Fuel",
    and crate spy labels them.

### 9.2 Vehicles

Vehicles are a distinct entity, not a worm variant. A worm enters by walking into one and
pressing `E`; the worm becomes `Riding(vehicle)` and the vehicle gets the turn's input.

```rust
pub struct Vehicle {
    pub kind: VehicleKindId,
    pub pos: Vec2Fx, pub vel: Vec2Fx, pub angle: Fx,
    pub health: Fx, pub fuel: Fx,
    pub rider: Option<WormId>,
    pub weapons: SmallVec<[WeaponId; 4]>,   // vehicle-only weapons
    pub state: VehicleState,
}
```

Shipped kinds (v1):

| Kind | Movement | Weapons | Notes |
| --- | --- | --- | --- |
| `tank` | tracked, climbs ≤30° | cannon (angular), MG | tanky, slow, crushes small terrain |
| `helicopter` | thrust + tilt, fuel-limited | rockets, bombs | fuel burns per tick |
| `hovercraft` | floats on water, skims ice | mines | ice/water maps |
| `mech` | walks, jumps high | stomp, grenade launcher | stomp carves terrain |
| `submarine` | underwater only | torpedoes | underwater theme |
| `drill_rig` | burrows through terrain | drill, charge | makes tunnels |

Rules: vehicles take explosive damage with a multiplier, explode on destruction (damaging the
rider), have fuel, and are ejected from on turn end unless `scheme.vehicle_persist`. Vehicle
specs are content files with the same override pipeline as weapons.

Implemented in `tt_sim::vehicles` (#55), with `World::vehicles`.
- **Content:** kinds are `content/vehicles/*.ron` (`tt_content::vehicle`), sorted by id
  and part of the content hash. A kind lists its weapons (tagged `VehicleOnly`) and a
  `wreck` blast weapon.
- **Getting in:**
  - A worm boards an empty vehicle within reach with `E` (`Command::ToggleVehicle`).
    `E` is also next weapon. The mapper gives it to the vehicle when
    `World::vehicle_toggle_available` (`MapContext::vehicle_toggle`), which is when the
    worm rides a vehicle or stands by an empty one (#153).
  - Firing a call-in (`LaunchKind::VehicleEntry`, e.g. `call_tank`) drops a vehicle
    at its feet and boards it. Like a movement tool, that isn't a shot.
- **Riding:** the rider is `MovementMode::Riding`, moves with the vehicle and is
  shielded by it. It fires only the vehicle's weapons, from the hull, and `R` cycles
  them. The weapon grid hides `VehicleOnly` weapons.
- **Tank** (`Tracked`): drives ←/→ (or A/D), climbs steps up to `maxStepPx`, and falls
  off ledges.
- **Helicopter** (`Rotor`): climbs with Space or W while it has fuel and a rider at the
  controls, strafes ←/→ (or A/D), and hovers otherwise. Unpowered, it falls. Fuel burns
  while powered and airborne (`vehicles.fuelScale`).
- **Hovercraft** (`Hover`, #56): drives like the tank, but the sea surface is ground (a
  rising sea lifts it). On ice or water it glides on, slowing, after the controls are let go.
  It lays mines.
- **Mech** (`Walker`): walks like the tank, with a taller step, and jumps (Space or W) by
  `jump` up and twice its speed forward. Stomp is a melee blast that starts beyond the hull,
  so it spares the mech, and there's a grenade launcher.
- **Submarine** (`Submarine`):
  - `call_submarine` launches it into the nearest open sea (`sea_launch_point`), or fails
    at no cost when no sea is deep enough.
  - Under the sea it eases toward `speed` in any direction (←/→ or A/D, W/Space up, S
    down), never surfaces, and doesn't sink. On land it is stranded.
  - Its crew can't leave while it is submerged (E is refused and there's no turn-end
    ejection), since they would drown.
  - Torpedoes are `ProjectileSpec::underwater`: they swim instead of splashing.
- **Drill rig** (`Burrow`):
  - It drives like the tank.
  - Before it moves, a wall ahead or a held S makes it bore a disk of radius `r + 2` there.
    Each bore burns one fuel tick and carves like a crater: detached islands and liquid
    wake, but no blast.
  - The ordinary drive and gravity then carry it into the tunnel.
- **Damage:** only explosions hurt vehicles, scaled by `damageScale`, and blasts push
  them half as hard as worms. Hard landings hurt too.
- **Collisions:** projectiles stop on vehicles, except the shooter's own.
- **Destruction:** at 0 health the rider is thrown out and `wreck` goes off. In the sea
  or off the map, the vehicle sinks with no blast.
- **Turn end:** riders get out unless `persistBetweenTurns`. Call-ins respect
  `vehicles.enabled` and `allowedKinds`.
- **Scheme overrides** (#148): `vehicles.overrides` maps a kind to `health`,
  `damageScale`, `fuelTicks`, `speed` (top speed for a helicopter) and `jump` (walkers
  only). `tt_content::vehicle::apply_overrides` resolves them in `Content::for_match`.
  Unknown kinds and fields that don't apply are errors, and the scheme hash covers them.
  There's no lobby vehicle layer yet; it waits for a lobby UI (#63).
- **Defaults (#339):** `intermediate` enables vehicles, with one tank call-in from round 4,
  the other call-ins at `Limited(0)` (crate-only) and `vehicleCrateChance` 0.15. The weapon grid hides call-ins the match can't use
  (`Rules::crates.vehicle_calls`), and a refused call-in names its reason (vehicles off,
  kind not allowed, not on the ground, no sea). The Play screen shows the scheme's
  description.
- **Vehicle crates** (#148): with `crates.vehicleCrateChance`, a crate holds one call-in,
  picked evenly among the kinds the match allows. Call-ins for kinds the match can't use
  never come in crates.
- **AI** (#270): it calls in a kind when that kind's weapons beat its on-foot shots by
  10 HP, fires from the hull, and gets out when on-foot shots are that much better. It
  never calls in a submarine.
- **AI driving (#275):** tiers 4 and 5, once a turn, including right after a call-in.
  - `moves::drive_plans` holds left or right for 30–170 ticks, plus each kind's up
    control: a walker's jump, a helicopter's climb, a submarine's rise or dive. Every plan
    then waits for the vehicle to settle, so live play judges from where the model did.
  - `moves::drive_ends` plays them all on clones and keeps the safe ones: still riding,
    unhurt, hull at 90% or more.
  - The filter ranks them, and the forward model (`moves::forward_value`, its best two
    shots) checks the best three and staying put. The filter alone overrated airborne
    spots.
  - A drive is taken if it beats staying by 10 HP, within twice the tool budget.
- **Presentation (#271):**
  - Vehicle sprites are drawn scaled uniformly so their height is the hull's diameter
    (`scene::vehicle_draw_size`).
  - While the active worm rides a vehicle that burns fuel (helicopter, drill rig), a fuel
    gauge with a percentage shows under it (`VehSnap::fuel`/`fuel_max`/`rider`).

### 9.3 Mines & objects

Proximity mines with configurable fuse (`0..5s`, `scheme.dud_mine_chance`), oil barrels
(chain explosions), and destructible scenery placed by mapgen.

Implemented in `tt_sim::objects` (`World::objects`). Mines arm, sense worms within
`mines.triggerRadiusPx`, burn `mines.fuseSeconds`, and roll `mines.dudChance` on the
`MINES` stream. Barrels take blast damage and chain after a short delay. Objects fall
and rest, get flung by blasts, and stop projectiles and rays. Going off runs a **blast
weapon** (`mine_blast`, `barrel_blast`: `Fragment` content). The `SpawnEntity` effect
places objects, which is how the mine, proximity charge, landmine cluster and mine strike
weapons work. Mapgen's `object_points` (`object_density`) drops nearby spawn points, so
no worm starts beside a mine. `World::generate` places 7:3 mines to barrels.

Scenery (#367) is `tt_mapgen::scenery`, run by the pipeline after object placement
(`GeneratedMap::scenery`). Props are stamped into the terrain as ordinary destructible
material, so blasts carve them like any ground. They fill only air.
- **Props by theme** (`Prop::for_theme`):
  - grassland and jungle: girder signposts and rock boulders;
  - desert: cacti and boulders;
  - arctic: ice spires and snowmen;
  - volcanic and underwater: rock spires and boulders;
  - urban: concrete junk crates and ruined walls;
  - alien: ice crystals and rock spires.
- **Count:** `object_density × width / 80`, about one per 270 px at the default 0.3.
  Density 0 means none, and imported maps never get any.
- **Where:** only on surfaces open to the sky, so never in caves or tunnels, and at least
  32 px from object points. Like objects, each prop removes the spawn points within 24 px,
  but is skipped if that would leave too few.
- **Size:** at most 22 px tall and ±7 px wide, so a worm can always jump over one and
  reachability holds.
- **Preview:** `cargo run -p tt-mapgen --example preview -- out.png classic_hills 3 small
  objects=300 theme=urban`.

### 9.4 AI players (`tt-ai`)

- AI is a **client**, not a sim feature. It produces `TickInput` like a human. This keeps the
  sim pure and lets AI run on the host for all AI slots.
- Difficulty tiers 1–5 configure: aim error (°), power error, weapon-choice temperature,
  simulated "look-ahead" budget, use of advanced movement (rope/jetpack), and whether it
  accounts for wind.
- Decision loop:
  1. Enumerate candidate (weapon, target) pairs with cheap heuristics.
  2. For the top K, run a forward simulation using a **cloned sub-world** at reduced fidelity
     (projectile + terrain only) to score expected damage minus self-damage.
  3. Pick by softmax over score with temperature from difficulty.
  4. Translate to an input plan (walk to position → aim → charge → fire), executed over the
     following ticks with injected human-ish jitter.
- Budget: AI planning must fit in `scheme.ai_think_ms` (default 400 ms) on one thread. It
  runs on the *host* before the turn starts, so it never stalls the lockstep.
- Because the forward model is the real sim, AI improves for free when the sim improves.
- Implemented in `tt-ai` (#53), in four modules:
  - **`search::candidates`:** usable weapons over facings × 13 angles × 6 charges, plus
    cursor strikes on each enemy.
  - **`search::estimate`:** the reduced-fidelity filter. It integrates each projectile in
    `Fx` against the terrain (gravity, wind if `wind_aware`, drag) and values the blast,
    with friendly damage weighted ×2. Hitscan rays are cast.
  - **`search::simulate`:** the forward model. It plays the top `keep` shots on a cloned
    `World` until the shot settles. The score is enemy HP lost + 30 per kill, minus 1.5×
    own HP lost and 60 per own death.
  - **`search::choose`:** a softmax with a fixed-point `exp_neg`.
- `Profile::for_difficulty` sets aim and power error, temperature, `keep`, the
  forward-tick budget, wind awareness and reaction delays.
- The budget is counted in simulated ticks, so decisions are a pure function of the world
  and the AI's seed. `AiPlayer::with_deadline` adds a wall-clock cut-off.
- Tier 5 filters about 1,600 candidates, then simulates 10 shots in about 25 ms (release).
- `tt-app --ai N --ai-level D` makes the last N teams AI.
- **Walking (#54):** on tier 3 and up, `AiPlayer::better_spot` weighs `walk_spots`
  standing spots within ±160 px in the worm's `ReachField` area. If one's best filtered
  shot beats staying put by at least 10 HP, the AI walks there (`Step::WalkTo`) and then
  replans from where it ends up. A spot also needs a safe walking path (`search::safe_walk`): no
  climb taller than a step, no fall that hurts, and nothing in the sea. Retreat checks the
  same thing before walking off (#188).
- **Melee and Placed** shots are candidates too.
- **Win rates:** `cargo xtask ai-duel --a 5 --b 1 --games N` plays tier against tier,
  switching sides each game. 5 vs 1, 5 vs 3 and 4 vs 2 each win at least 8 in 10, and
  5 vs 5 is roughly even.
- **#142 additions:**
  - **Fuse choice:** adjustable fuses are tried at 1, 2, 3 and 5 s. The filter detonates
    at the fuse or first impact, whichever comes first.
  - **Healing** when hurt, and **Dash** (self-destruct, where the forward model counts the
    suicide).
  - **Retreat:** walk away from a live charge within 160 px. The forward model plays
    through Retreat until charges resolve.
  - **Off-thread planning:** `AiPlayer::needs_plan` and `prepare` let hosts plan on a
    worker thread. `tt-app` does, with the scheme's `ai.think_ms` (default 400 ms) as a wall-clock
    deadline (`with_deadline`). The filter pass and `better_spot` poll it too, and an AI
    whose turn comes while another is planning waits rather than plan on the game thread
    (#189).
- **Skipping:** if none of the simulated shots fires (the worm can't act), the AI sends
  `SkipTurn`.
- **No waste (#187):**
  - Ties go to infinite-ammo weapons.
  - When every shot scores 0 or less, it fires only a harmless infinite-ammo weapon, or
    passes.
  - A strike is valued where its bombs would first hit (a roof), not at the target.
  - On cavern, 5 vs 1 matches now end in 12–17k ticks (they used to hit the 60k cap).
- **Movement tools (#145, tiers 4–5, `Profile::tool_budget`):** these live in
  `tt_ai::moves` and `AiPlayer::tool_move`. They run once per turn, after the walking check.
  - **Jetpack:** spots within 280 px that walking can't reach (another `ReachField` area,
    or an unsafe path) and that beat staying put by 10 HP get an open-loop flight. It
    engages and climbs in one hold, then moves across, then coasts. It's chosen by playing
    candidates on a cloned world and accepted only if the worm lands on its feet, unhurt,
    within 24 px. Open-loop input is immune to the lockstep delay. The AI then waits until
    it is standing before it plans a shot.
  - **Teleport:** it ends the turn, so the AI uses it only when nothing can be hit from
    here (best filtered shot under 5 HP, cursor strikes included), and goes to the map spot
    with the best shot.
  - **Vehicles (#270):** `search::Arms` limits candidates to what the worm holds. That's a
    riding kind's listed weapons, or on-foot weapons only. `AiPlayer::vehicle_move` calls in
    a kind or gets out (§9.2).
  - **Rope (#273):** where there's no jetpack or it can't make the trip,
    `moves::rope_plan` tries open-loop swings on clones and takes the first that lands
    unhurt within 24 px. Each swing is select, face, aim up 60° or 75°, fire, climb 40–120
    ticks so the swing rises, swing 20–70 ticks toward the spot, then release with Jump. It
    gets twice the tool budget, and `ToolMove::Rope` lands, then plans a shot.
- **Pacing (#343):** `AiPlayer::with_pacing` sets how watchable a turn is, without changing
  any decision. `Pacing::FAST` (the default: soak, duels, fixtures, fast lobbies) adds
  nothing. `Pacing::WATCHABLE` (tt-app and real-time lobbies) sits 1.5 s in Ready, thinks
  1 s, waits 0.5 s after picking a weapon, sweeps the aim at 1°/tick (up to 60 ticks)
  before the exact `SetAim`, and waits 20–40 ticks before firing and 30 before a walk,
  drive or tool. A tier-5 shot now comes about 3–4 s after the hand-over.
- In a match, AI input goes through the lockstep client like a human's, so it reaches the
  sim `delay` ticks (2–8) after the AI computed it from the world. Open-loop steps (hold for
  N ticks, `SetAim`) are unaffected. Closed-loop steps, which press until the world shows a
  result, overshoot by up to `delay` ticks unless they account for it. `Step::WalkTo` still
  does. `Step::Face` taps once with FINE (it turns without moving), then waits up to 12
  ticks for the turn to show (#185). After a shot's last input goes out, the AI waits up to 30 ticks
  for the shot to show in the world before planning again (#186).

### 9.5 Reserved extension points

`tt-sim::hooks` defines no-op trait objects (`OnTurnStart`, `OnDamage`, `OnCrateSpawn`)
reserved for a future WASM mod host. **Do not implement a scripting VM in v1**; just keep the
seams.

---

## 10. Rendering (`tt-render`)

### 10.1 Stack

`wgpu` 0.20+ over `winit`. Backends: Vulkan (Linux/Windows), Metal (macOS), DX12 (Windows),
GL fallback, WebGPU for a future web build. Shaders in WGSL under `crates/tt-render/shaders/`.

Browser (#369): `Gpu::new_async` is the init; native `Gpu::new` blocks on it with
`pollster`. On wasm32 the backend is WebGPU when the browser gives an adapter, else WebGL2
(#376; `?webgl` forces it). Exactly one is enabled, since a canvas holds one kind of
context. Neither is `GpuError::NoWebGpu`, a message the page can show. WebGL2 has no compute
shaders or storage buffers, so `Gpu::compute` is false there and the GPU particle pool is
off. Particles are cosmetic, and blasts keep their flipbook sprite. Per-pass timestamps stay optional. Atlases load through a
`FileReader` (`Renderer::load_sprites_with`, `atlas::dir_reader` on native), so the web
build can hand it embedded bytes. Client crates use `web_time::Instant`, since
`std::time::Instant` panics on wasm32. `tests/webgpu_shaders.rs` validates every shader
module with naga at the WebGPU baseline (no optional capabilities, uniformity on).

### 10.2 Frame graph

```
1. Upload pass      — dirty terrain chunks, instance buffers, uniform ring buffer
2. Background       — sky gradient + N parallax layers (theme), one instanced draw (`tt-render::background`)
3. Terrain          — fullscreen-ish quad per visible chunk; material + edge-distance → atlas
4. Water/Lava       — scrolling distortion, depth-tinted, refraction sample of the scene
5. Entities         — sprite instances (worms, vehicles, crates, projectiles), sorted by layer
6. Particles        — GPU-simulated (compute) for cosmetics; CPU-driven spawns from SimEvents
7. Lighting         — additive point lights (explosions, lava, flares) into an HDR target
8. Post             — bloom, chromatic aberration on explosion, screen shake offset, tonemap
9. UI               — HUD overlays then egui, both in sRGB, unaffected by shake
```

Targets: HDR `Rgba16Float` scene target, resolved to swapchain. Resolution-independent:
the game renders at a virtual 1920×1080 world scale with a camera that zooms/pans.

### 10.3 Performance rules

- One instance buffer per sprite layer, one draw call per layer. No per-entity draws.
- Terrain chunk uploads use a staging belt; never `write_texture` the whole map.
- Target: 144 fps at 1440p on a mid-range 2020 GPU, 60 fps on integrated graphics at 1080p.
- `tt-render` owns zero game logic. If a renderer change needs sim data it doesn't have, add
  a field to `SimEvent` or the interpolated snapshot, not a back-channel.
- Entities are drawn from `tt_render::scene::SceneSnapshot`, captured once per sim tick and
  interpolated by alpha. There are three sprite layers (Back/Main/Overlay), each with one
  instance buffer and one draw. The sea is the water pass (`FrameParams::water_level`).
  It copies the HDR scene, then below a waving surface it refracts that copy with a
  scrolling wobble and adds depth tint, warped caustics and a foam line. Lava glow comes
  from emissive terrain (bloom) plus `lighting::lava_lights`, which turns lava cells on
  screen into steady point lights (`LightState::set_steady`). Particles are a 16k GPU pool: CPU spawns come from
  `SimEvent`s through the presentation RNG, and a compute pass integrates them. The sprite
  atlas is `assets/generated/sprites.*`, with a built-in fallback that draws tinted boxes.
  Each projectile family has its own procedural sprite (`xtask/src/assets/art.rs`):
  - turnip, thunder grenade, flask, sticky bomb, fireball, lava bomb, arrow, brick, shell,
    air and napalm bombs, drill, canister, a 40 × 32 meteor and a 44 × 36 anvil drop.
  - A sprite's pixel size is its size in the world.
  - Pointed ones (`faces_velocity`) fly nose first; the rest spin.
  - `trail: Some("fire" | "spark")` leaves burning sparks instead of smoke.
  - A test fails if a weapon names a sprite the atlas lacks.
  - Worm poses (#331), chosen in `SceneState::build`:
    - The active worm leans with its aim (`worm/aim/0..4`, every 45°) while aiming.
    - It kicks back for 0.18 s after firing, squashes for 0.12 s on landing, and flinches
      while hurt.
    - There are rope, jetpack and parachute poses.
    - A worm that leaves the ground upwards and backwards, unhurt, turns one backflip
      about its centre.
    - A dying worm plays `worm/die` (crossed eyes, sinking) for 0.44 s before its gravestone.
    - A drowned worm (#335) flails (`worm/drown`) as it sinks 26 px over 1.2 s, bluer and
      fading, trailing bubbles. It leaves no gravestone, and the splash replaces the death
      puff.
    - Gravestones (#344) are presentation. `SceneSnapshot::capture` finds the ground under
      each dead worm (`grave_floor`, a read-only scan down its column to the sea), and the
      grave falls onto it under gravity (`step_grave`). It drops again when that ground is
      carved away, sits on top of ground painted over it, and sinks with a splash into the
      sea (`SceneSnapshot::sea_y`).
    - Walking (#409) steps an 8-frame cycle by distance (`WALK_STRIDE`, 20 px a cycle), so
      the feet keep pace at any speed. Standing, a mole breathes (`worm/breathe/0..5`, a
      sine of about 4 s, each on its own phase) and blinks for 0.13 s every 3–5 s
      (`scene::idle_frame`).
    - Atlases without the poses fall back to the old frames.
  - Every explosion plays the `fx/blast` flipbook (#72, #409): ten 40 ms frames, a white
    flash and then a fireball that swells fast and slows (eased), cools and breaks into
    smoke inside a fading shock ring. It's scaled to the blast
    radius, drawn HDR-bright on the Overlay layer so bloom catches it, and at most 24 play
    at once.
- Lighting and post: `tt_render::lighting::LightState` turns `SimEvent`s into point lights
  (at most 64, faded on the frame clock) and draws them in one instanced draw that blends
  `scene × (1 + light × coverage)`. Coverage is the HDR alpha, read from a scene copy.
  The sky and parallax layers write alpha 0, and terrain, sprites and water write their
  coverage, so blasts light the foreground but never the sky behind it (#162). The wash is 3
  blast radii. `tt_render::post` is dual-filter bloom on a ½-to-1/32-resolution
  pyramid with a soft threshold at HDR 1.0, so authored colours stay crisp. Tonemap adds
  the bloom and applies the radial chromatic-aberration pulse. `FrameParams::post`
  (`PostParams`) holds the knobs, and `PostParams::OFF` turns everything off.

### 10.4 Camera

Smooth follow with lookahead on the active entity; auto-frames projectiles in flight (a
charge resting with its fuse burning doesn't count, so Retreat follows the worm); free
pan/zoom with middle-drag and wheel; cinematic auto-zoom on explosions (toggleable).
`CameraController::on_explosion` takes the explosion event's `shake` as trauma. When
`auto_zoom` is on and the blast is on screen, it also adds a short zoom punch about the
blast point. Both live only in `render_camera()`, and screen-space HUD never shakes.
Two rules apply as the camera work lands:
- The camera holds on a shot's outcome for a minimum time before returning to the shooter
  (#254). That's `Game::follow`:
  - After the projectiles are gone it follows the fastest hurt worm, else the last blast,
    for 1.5 s and through Settle.
  - Several projectiles are framed by their centroid, with the zoom eased out to fit, then
    restored.
  - Poison ticks aren't an outcome, and a manual pan still wins.
- The default zoom is set by on-screen worm size, not by fitting the map (#260):
  - A match opens on the whole map for 1 s (`ESTABLISH_S`), then eases to `play_zoom`
    (`viewport.y / 720`, `PLAY_ZOOM_HEIGHT`: 1.5 screen px per world px at 1080p, #411).
  - `=`/`-` (and the numpad) zoom without taking the camera, and V toggles the whole-map
    view.
  - Nameplates fade by the worm sprite's on-screen height (gone under 9 px, full at
    16 px).
- HUD fixes from playtesting (#411): the weapon grid shrinks to fit narrow windows
  (`weapon_grid::layout`), the aim panel stays above the window's bottom edge, the tips
  hide while the grid is open, and on an AI's or remote player's turn
  (`HudState::others_turn`) the panel names the weapon without control hints.

- Between turns (the Interlude, #347) the camera stays on the outcome, then on a falling
  crate, and never cuts back to the last shooter; the next turn's worm takes it at Deploy.
  A "NEXT: TEAM" plate shows who plays next (`TurnSnap::next_up`), and the turn banner then
  lasts 2.5 s.

Follow and zoom (log space) are critically damped springs, stepped in closed form (#409):
they ease in and out, never overshoot, and don't lurch when the target jumps.
Damage numbers pop in slightly large and rise eased, and nameplates fade over
`hud::PLATE_FADE_S` (0.2 s) when a shot flies instead of popping.

A pan or wheel zoom sets `CameraController::manual`, which stops the follow. The game hands
the camera back on `Z`, on a new turn, or when a shot is fired (#154).

---

### 10.5 Graphics styles (#121–#125)

The player chooses how the game looks. Styles are **presentation only**: the sim, replays,
netcode and content hash never see them. Two players in one online match may use different
styles, and switching mid-match is instant (no reload, no visible hitch).

| Style | Look |
| --- | --- |
| `classic` | Today's renderer: procedural crust and fill terrain, painted sprites, HDR lighting, bloom, filmic tonemap. The default. |
| `pixel8` | **8-bit.** The scene renders at a low virtual resolution (about 320 px tall), is upscaled with nearest-neighbour filtering, and is quantized to a fixed 16–32 colour palette with ordered (Bayer) dithering. Pixel-snapped camera and sprites, chunky square particles, bloom and aberration off, light approximated by palette steps. |
| `vector` | **Vector art.** Crisp anti-aliased strokes on every silhouette (terrain from its SDF edge, sprites from outline variants), smooth gradient fills, no noise textures. Lines stay one screen-pixel weight at any zoom. Particles become simple geometric shapes. |
| `flat` | **Flat.** Solid material colours with at most two tones (fill plus crust), no patterns, lighting or bloom, and a soft drop shadow at most. Icon-like sprites. |
| `mono` | **Monochromatic.** Everything maps to one hue: luminance-preserving, with a user-chosen tint (default warm sepia) and contrast kept high. Team identity relies on the shape glyphs (§11.4) plus brightness steps, never hue. |

Rules:
- **One renderer.** A `GraphicsStyle` value (`tt_render::style`) drives a style uniform and
  pipeline variants in the existing passes: terrain, background, sprites, particles,
  lighting/post and tonemap. Styles are never forked renderers. Each pass picks its
  variant at pipeline creation (cached per style) or branches on the uniform.
- **Art per style is generated.** `cargo xtask assets --style <s>` (`classic`,
  `pixel8`, `vector` and `flat`; `mono` has no art of its own) produces each atlas variant (`assets/generated/<style>/`), with the classic art as the fallback. Themes (§6.4)
  may override per-style palettes. A theme × style must never be unreadable, and the
  screenshot test enforces it.
- **The HUD follows the style** (fonts, palette, panel shapes), but the §11.4 rules hold
  in every style: 14 px minimum text, glyph-plus-colour team identity, and
  colour-blind-safe contrast.
- **Selection:** `settings.ron` `graphics.style` (plus `mono_tint`), a settings-screen
  picker (#69), and a keyboard cycle key in debug builds. The app applies it with
  `Renderer::set_style`.
- **Verification:** a headless screenshot matrix (style × theme × a scripted scene) runs in
  CI as a smoke test (renders, no validation errors, a luminance and contrast check). It
  also produces images for review. Per-style frame time must stay within the §10.3 budgets.

**Pixel8** (#122) is mostly tonemap, which branches on `is_pixel8()`.
- **Low resolution:** tonemap reads one HDR sample per 8-bit pixel, at its centre, and
  fills the block with it. That is a nearest-neighbour upscale of a render about 320 px tall.
  The block is a whole number of screen px (`pixel8::block_px`: 3 at 1080p, 2 at 540p).
  The camera centre is snapped to whole blocks (`Renderer::render`), so panning doesn't
  crawl.
- **Palette:** `pixel8::palette` gives 32 sRGB colours per theme in `g.pixel8`.
  - 16 are fixed: black, white, two greys, the 8 team colours (so teams never merge), fire
    orange and yellow, and two sea blues.
  - The rest are the sky and parallax colours, then material colours by farthest-point
    sampling.
  - Tonemap adds a 4×4 Bayer offset per block and takes the nearest entry (weights 2:4:3),
    so lights show as palette steps.
- **Bloom and aberration:** off.
- **Particles:** whole squares in their colour.
- **HUD:** samples once per 1/540 of the screen height (2 px at 1080p) with hard text
  edges, so it reads as a pixel font. 14 px text is 7 of those pixels tall.
- **Sprites:** `cargo xtask assets --style pixel8` writes `assets/generated/pixel8/sprites.*`,
  each sprite in 2×2 blocks with hard alpha (same layout).
- **Test:** at 960 × 540 the matrix requires 2 × 2 blocks and at most 32 colours (11–20 are
  used).

**Flat** (#124) branches on `is_flat()`.
- **Terrain:** the material's solid fill plus one crust tone (grass colour on surfaces facing
  up, dark elsewhere along the edge), keeping the soft drop shadow.
- **Sky and background:** four solid sky bands, solid parallax layers, hard-edged clouds and
  no sun glow.
- **Water:** two tones under a plain surface line.
- **Lighting, bloom and aberration:** off.
- **Sprites:** `cargo xtask assets --style flat` writes `assets/generated/flat/sprites.*`,
  the classic sprites with each pixel's brightness posterized to three tones (same layout).
- **HUD:** its panels were already flat rects.
- **Test:** the matrix requires 95% of a flat image to be solid colours (classic is about
  70%).

**Vector** (#123) branches on `is_vector()`. Strokes use `stroke(d_screen, half_px)` in
`common.wgsl`, with the distance in screen px (`d / px`), so they keep their width at any
zoom.
- **Terrain:** a smooth gradient per material (lighter at the surface, deeper inside), a
  smooth grass band on surfaces facing up, and a 1.5 px outline stroke straddling the SDF
  edge. No noise patterns.
- **Background:** parallax layers get a 1 px silhouette stroke over a smooth gradient.
- **Water:** a smooth depth gradient under a 1.5 px surface stroke, with no wobble or caustics.
- **Particles:** hard-edged shapes in their solid colour.
- **Sprites:** `cargo xtask assets --style vector` writes `assets/generated/vector/sprites.*`,
  the classic sprites with a near-black 1 px outline drawn round each shape inside its own
  cell (same layout). Ropes are sprite segments, so they get it too.
- **Test:** the matrix renders classic and vector at 960 × 540 and requires vector's fine
  texture below the sky (`texture`) to be under half of classic's. It measures about
  0.010–0.016 against 0.040–0.095.

**Mono** (#125) is `mono_map` in `common.wgsl`, run by tonemap on the scene and by the HUD.
- **Mapping:** a colour becomes the tint at exactly its luminance. Past the tint's brightest
  pure form, the rest is white, so highlights stay bright and the hue never shifts.
- **Contrast:** the scene gets a 1.15× contrast curve in perceptual space. The HUD gets
  none, so its team steps keep their spacing.
- **Teams:** `scene::team_color(palette, style)` gives `MONO_TEAM_LEVELS`, eight greys 8.5
  L* apart, each at least 3:1 on the nameplate plate. The world markers and HUD use them,
  with the glyph as the primary identity.
- **Tint:** `settings.ron` `graphics.mono_tint`, sepia by default.
- **Test:** the matrix checks that every coloured pixel of a mono render has the tint's
  hue.
- **Implemented (#121), the framework plus classic:**
  - `tt_render::style::GraphicsStyle` (`Classic`, `Pixel8`, `Vector`, `Flat`,
    `Mono { tint }`).
  - The `g.style` uniform in the frame globals: `x` is the index and `yzw` the mono tint in
    linear light. Passes branch on it, or a style's issue adds pipeline variants cached per
    style.
  - `Renderer::set_style` takes effect on the next frame.
  - `GraphicsStyle::atlas_dirs` looks in `assets/generated/<id>/`, falling back to classic.
  - `settings.ron` `graphics: (style, mono_tint)` applies at startup. F9 cycles styles live
    in debug builds.
  - The matrix is `tt-render/tests/style_matrix.rs`: 5 styles × 8 themes, no validation
    errors, luminance spread. The review images come from `cargo run -p tt-render --example
    style_matrix`.

## 11. UI/UX (`tt-ui`)

### 11.1 Split

- **HUD/overlays** — custom, drawn through `tt-render`'s sprite/text batcher. Must be pixel-
  crisp, themeable, and legible. Not egui.
- **Menus, lobby, scheme editor, map editor, debug** — `egui`, with a custom visual style.

Menus are implemented in `tt_ui::menu` (#63): egui 0.37 with `default_fonts`, styled by
`menu::apply_style`. It uses the HUD panels' skin (#333): rounded windows and widgets with a
thin light rim.
- **Backdrop (#412):** behind the menus, `tt-app`'s `backdrop` builds a small local match
  in a theme and map type picked from the clock (built off the window thread like a match),
  and `Game::idle` runs its clock without stepping: moles breathe and blink, the sea moves
  and the camera drifts across the map over 90 s. The game's renderer draws it, and egui
  draws over it. With `Menu::backdrop` set, the panel is see-through over a light scrim,
  each screen sits on a translucent card (`menu::card`), and the title is a large
  logotype with a shadow and the version line (`menu::version_line`). The menus play
  `music/menu` and the backdrop theme's ambience. A match replaces the renderer's terrain,
  so the backdrop re-uploads its own on the way back.
- **Intro (#422):** `tt-app`'s `splash` plays a 3 s title card over the menu: the
  logotype drops in and lands with a shake and dust, the mole pops up beside it and blinks,
  and a tag line fades in before the card fades into the menu. The `ui/intro` sting
  (`tt_audio::music::sting`, the music's instruments) is timed to it. The mole is the
  `splash` atlas (`cargo xtask assets`, drawn at 6× with `Canvas::scaled`). Any key or click
  skips to the fade. It never plays before a command-line match or replay, nor with
  `settings.ron` `skip_intro` (a Settings checkbox). The browser holds it until the page's
  "Click to play" (`<body data-tt-started>`), which also starts the sound.
- **Transitions and sounds (#424):** a match fades in from black over `FADE_S` (0.4 s), and
  quitting, restarting or a new match fade to black before they happen (`Game::veil`, drawn
  over the HUD). The menu then fades in. `tt_ui::menu::MenuSounds` plays `ui/hover` when the
  pointer enters something clickable or the keyboard focus moves, and `ui/click` on
  activation, and the cursor is a hand over clickables. While a match is set up, the Lobby
  card shows a spinner and one of `TIPS` loading tips (`tip-<n>` in the i18n tables), a
  different one each time.
- **Screens:** main, Play, Host online, Join online, Settings and Lobby. Settings has the
  volumes, HUD text size, language, "show the controls card again" and the controls list.
- **Strings (#69):** `tt_ui::i18n::Strings` holds Fluent tables embedded from
  `crates/tt-ui/i18n/<lang>.ftl`. en-US is complete and fr is partial.
  - `get`/`fmt` fall back to en-US, then to the key itself.
  - `settings.ron` `language` picks the table.
  - The main menu and Settings are converted. Other screens and the HUD still use literals,
    to move over as they're touched.
  - Tests check every table parses, has only en-US keys, and every key the code uses exists.
  - The graphics-style picker comes with #121. `Menu::show(root_ui)` returns a `MenuAction`, and the app performs it.
  A plain `MatchSetup` becomes `MatchConfig` in `tt-app`.
- **App modes:** Menu, then Starting, then Playing. `Game::new_with` runs on a worker
  thread (map generation, waiting for players). The Lobby screen shows the lobby code from
  `on_code` until the match arrives.
- **Shortcuts:** command-line match flags skip the menu (`Args::direct`). They still set
  up off the window thread through the Lobby screen, so `--host` shows the code with a Copy
  button instead of freezing (#265). Release builds keep a plain window title. Esc in a match
  pauses. Q then saves the replay and returns to the menu (#258).
- **Browser (#373):** `tt-app` builds for `wasm32-unknown-unknown` (`cargo xtask ci` runs
  clippy on it). `src/web.rs` is the glue:
  - `main` hands the app to winit's web loop (`spawn_app`), on the page's `#tt-canvas` (or
    an appended canvas) sized to the page.
  - The GPU starts asynchronously (`PendingGpu`, `Gpu::new_async`).
  - Errors and panics go to the console and to `#tt-error`. `#tt-loading` is hidden once
    the menu is up.
  - The query string stands in for flags: `?scheme=pro&ai=1&seed=3` reads as
    `--scheme pro --ai 1 --seed 3`.
  - With no threads, `background` jobs (match setup, loading a replay) run after the next
    frame, so the lobby screen shows first. The host is always inline (`HostMode::Background`
    falls back to it).
  - AI turns plan in a Web Worker (#377, `src/ai_worker.rs`, `web/ai-worker.js`), a second
    copy of the same wasm module (its `main` sees no window and returns). It uses messages
    only, so no `SharedArrayBuffer` and no COOP/COEP headers.
    - The worker builds the match from the header plus the player's saved content, checked
      by content hash.
    - Each request carries the inputs stepped since the last one, the world checksum, and
      the `AiPlayer` (serde, postcard; all but its deadline). The worker steps its own world
      to the same tick, checks the checksum and plans with the scheme's `ai.think_ms`
      (at most 2 s).
    - Any failure retires the worker, and the page plans inline under `WEB_THINK_MS`
      (60 ms).
    - Measured: the first tier-5 decision of a small match takes 360 ms on wasm and
      119 ms native.
  - `LobbyCode` is uninhabited on wasm: the browser can't use QUIC. It plays other
    browsers over WebRTC (#401, below), and joins native hosts over WebTransport (#399):
    - `tt_net::wtweb::WtWebClient` (the `webtransport-web` feature) speaks
      `tt_net::webtransport`'s wire through `js_sys::Reflect`, since web-sys keeps
      WebTransport behind `--cfg=web_sys_unstable_apis`.
    - It connects asynchronously. `game::BrowserNet::JoinHost` holds it until the host
      has assigned an id, then `Pending::poll` starts the session client on it.
    - `--join wt:…` (`?join=wt:…`, with `#` as `%23`) and the Join panel both take the
      code.
    - WebTransport needs a secure context: an `https://` or `localhost` page.
  - **Browser to browser (#401, ADR 0004):** a browser hosts others with no server at all.
    - **Codes:** players carry the signalling. The host's invite (`?join=tt1-…`, a link)
      goes to the joiner, and the joiner's reply comes back. `tt_net::rtccode::RtcCode`
      keeps only the ICE credentials, the SHA-256 fingerprint, the DTLS role, up to 8 UDP
      candidates and the joiner's peer id, and rebuilds the SDP from one data-channel
      template (`to_sdp`). It is about 150 characters, pure Rust, and tested natively.
    - **Transport:** `tt_net::webrtc::RtcEndpoint` (wasm32, the `webrtc` feature). Each
      connection has two negotiated data channels: id 0 reliable (16 KiB pieces, each led
      by a "more" byte) and id 1 unordered with no retransmits. Codes are made without
      trickle: once gathering completes, or 2.5 s after the first candidate. A public STUN
      server adds a reflexive candidate. On a LAN, mDNS host candidates connect.
    - **Setup without blocking:** `Game::prepare` returns a `game::Pending`, and
      `Pending::poll` runs one round of the session handshake. Native `Game::new_with`
      loops on it, and the browser polls it once a frame (`poll_pending`). The browser's
      signalling is `game::BrowserNet`: the host invites remote peers one at a time.
    - **The page's panel:** egui can't paste in a browser, so codes go through `#tt-net`
      in `web/index.html` (`web::code_panel`, `web::take_panel_input`, which reads
      `data-submit`). The browser's Host screen has no address fields (`menu::BROWSER`).
    - **Flags:** `?host-browser&remote=1` hosts, and `?join=tt1-…` joins.
    - **Rematch:** a rematch of an online match goes back to the menu, since the browser
      can't wait for players mid-frame.
  - Clocks are `web_time`.
- **Packaging (#374):** `cargo xtask web [--serve [ADDR]] [--smoke] [--skip-build]` builds
  every style's atlases and `tt-app` (the `web` profile: release at `opt-level = "s"`). It
  runs `wasm-bindgen --target web` at the version `Cargo.lock` pins, and `wasm-opt -Oz`
  if installed. `web/index.html` goes beside them in `target/web/`. It has a progress bar,
  a WebGPU check, a "Click to play" gesture for audio, and only relative URLs.
  - It fails if the gzipped `.wasm` is over `web/budget.ron`. The first build was 3.6 MB
    gzipped without wasm-opt.
  - `--smoke` runs headless Chromium on SwiftShader three times: the menu, then 5 s of an
    AI match on WebGPU and on WebGL2. The page reports success or its error back to xtask's
    server. The game marks a running match with `<body data-tt="playing">`, and its tick
    and any net trouble with `data-tick` and `data-net`.
  - `--smoke` then runs two Chromes, one hosting the other over WebRTC (#401). They swap
    codes through the server's mailbox (`/__smoke/put/<key>?<value>`, `get/<key>`), and
    both must step 600 ticks with no desync. Last, two browsers join a native
    `tt-server --listen` over WebTransport (#399) and must do the same.
  - `Game::set_viewport` handles a canvas that reports its size only after the match was
    built.
  - It isn't part of `cargo xtask ci`, since it needs `wasm-bindgen-cli`.
- **Rendering:** egui goes through `egui-winit` and `egui-wgpu` into the surface. Texture
  deltas must be applied and then cleared, because egui asserts on unhandled ones.
- **Map editor** (`tt_ui::map_editor`, #65):
  - **Generate:** runs `generate_map_with` from any type's `ParamSchema`, which supplies
    the widgets.
  - **Paint:** a round material brush, by mouse or keyboard (Tab to the map, arrows move,
    Space paints).
  - **Validate:** runs the painted grid through the same pipeline as an `imported` map, so
    it gets the game's verdict.
  - **Import:** a content map, or a PNG in the editor's `PALETTE`.
  - **Save:** only after a passing check. It writes `content/maps/<id>.ron` and `<id>.png`,
    which the loader reads back identically.
  - This is why `tt-ui` may depend on `tt-mapgen`.
- **Tests:** keyboard-only navigation is tested headlessly in `tt-ui`.
  `tt-app`'s `every_menu_screen_renders_offscreen` draws every screen through egui-wgpu
  into `target/screenshots/menu-*.png` for review.

### 11.2 In-match overlays

| Overlay | Content | Behaviour |
| --- | --- | --- |
| Team bar (top) | per-team total health bars, team colour, name | animates on damage |
| Worm nameplates | name + health on a near-opaque plate (`hud::PLATE`; health in a lightened team colour), team glyph, above worm | fade when camera far; hide during flight. Names come from team content (#259) |
| Wind indicator (bottom-centre) | direction arrow + magnitude bar, quarter ticks and a signed value (`WIND < 0.6`, #267) | colour-shifts at extremes |
| Turn timer (top-right) | seconds, plus retreat timer; an animated "..." while a shot plays out (Fire/Flight/Settle, `TurnSnap::waiting`, #267) | pulses red < 5s |
| Held weapon | the selected projectile weapon's round in the active worm's hands, along the aim (`TurnSnap::held`, #267) | Overlay layer |
| Weapon wheel / grid (`Tab`) | categorized grid, ammo counts, delay locks | keyboard navigable, radial option |
| Aim HUD | weapon name with ammo (`Grenade x3`), angle readout, `FUSE 3s [1-5]`, shots left, power charge bar, a control hint per aim mode quoting the player's bindings (#255), a dotted aim line to a crosshair 90 px out with a tapered power wedge filling it while charging, and the angle to 0.1° while fine aim is held (#256), trajectory hint (optional per scheme) | arc hint off in "pro" schemes |
| Crate ping | off-screen crates: the crate icon on a plate at the screen edge (below the team bar), with a pointer towards it (`hud::edge_marker`, #345) | |
| Event banner | incoming environmental event, telegraphed | |
| Chat / emotes | bottom-left, per-match | T opens a line, Enter sends, Esc cancels; lines fade after 12 s (#288) |
| Net status | "Waiting for peer 2... (dropping in 24 s)" (amber), "Desync at tick N - match halted. Dump saved to …" (red), under the team bar; online, "PING 84 ms  DELAY 3  BEHIND 0" bottom right (#366) | only when relevant (`Game::net_status`, #265). The readout (`Game::net_stats`) shows RTT, input delay and host frames waiting to be stepped, amber over 150 ms or 10 ticks behind; `settings.ron` `net_stats: false` hides it |
| Active-worm marker + turn banner | team-coloured arrow over the controlled worm while it can act; "TEAM 2 - Boris (AI)" for 1.5 s on turn start, with (AI)/(remote) when it isn't yours | `HudState::announce_turn`, `ActiveSnap::can_act` (#250) |
| Damage numbers + event text | floating "-23", "+Turnip Bomb", "Frozen 2 turns" | damage numbers rise 40 px over 1.2 s, hits within 0.3 s merge, hurt worms keep their plate in flight for 2 s (`HudState::on_events`/`float_text`, #249); crate contents, heals, "Poisoned", "Frozen N turns" and "Dud!" float the same way, stacked per worm (#252) |
| Kill feed | "Boris (Team 2) drowned", "... was killed by Ada" | bottom-left under the chat, 4 s, last 3 lines with the team glyph; a smoke puff covers the gravestone swap (#252) |
| End-of-match screen | winner banner in the team's colour with its glyph (or DRAW), then a card: a table of damage dealt, kills, turns and best single turn per team (`Game::stats`, tallied from `Damaged`/`Died`: shooter's team, enemies only) with the winner's row lit, and key caps for what's next. Confetti in the winner's colours (`confetti`), the `ui/fanfare` sting, the winning moles hopping (`scene::hop_height`), and the camera framing the survivors (#423) | Enter: next seed · R: rematch (same seed) · Esc: menu (#264) |
| Pause / quit overlay | a card of key caps (`keycap`, #423): Esc: resume · Q Q: quit · R R: restart · S S: surrender (own turn) · the second press within 3 s, with a "Press Q again" prompt in the card (#345) | a local match stops stepping while paused; online it plays on. At the end, Enter needs a fresh press 1 s after the result (`Game::overlay_key`, #258) |

Implemented in `tt_ui::hud` (layout) and `tt_render::hud` (one-draw batcher: rects, panels,
atlas icons, SDF text). Panels are the HUD skin (#333). `HudBatch::panel` draws every
background (plates, the team bar, the timer, the wind, banners, the kill feed, the weapon
grid, and the app's overlays) as a rounded rectangle (`panel_radius`, at most 6 px) with a
thin dark outline and a light bevel line along the top. Flat drops the outline and bevel,
pixel8 steps the corners on its HUD grid, and mono maps it like the rest. Bars and fills stay
plain rects. It is drawn in the UI pass after tonemap. Text comes from the generated SDF
font (`assets/generated/font.*`): Roboto Medium (Apache-2.0, `xtask/fonts/`, subset to ASCII),
proportional since #410. `cargo xtask assets` also writes its glyph metrics as
`crates/tt-render/src/font_metrics.rs`, so `HudBatch::text_width` stays pure, and a test
fails if that file is stale. The controls card wraps labels by measured width. Team identity is the Okabe–Ito colour plus the `glyph/<n>`
shape. The glyph is also drawn in the world over every living worm, so team never
rests on the nameplate. World sprites tint with `team_color_linear`, and the HUD uses the
sRGB `TEAM_COLORS`. The weapon grid is `tt_ui::weapon_grid`. Its rows are the §7.3 categories, so
digit *d* is row *d* and Super has no digit. While it's open, the arrows move it, Enter or
Space selects, and Esc closes. The input mapper keeps those keys from the worm, and any key still held when the grid
closes stays swallowed until released, so the confirming Enter/Space can't jump or fire. Cells
are icons (#421): `cargo xtask assets` draws `weapons/<id>` for every weapon
(`xtask/src/assets/icons.rs`; a weapon's flight sprite where it has one, else a drawn
icon, and a test requires one each). Ammo is an `xN` badge, a locked weapon is dimmed with
a padlock and its rounds left, rows have a strip in their category's colour
(`weapon_grid::category_color`), and the highlight is an accent frame. The header shows the
highlighted weapon's icon, full name, ammo or lock, and description, and the keys are in a
footer. `Fragment` weapons are hidden. The mouse works too
(#345): hovering highlights a cell and a click selects it (`WeaponGrid::cell_at`, the
same layout as drawing). Under the highlighted name the header gives a one-line
description (#359). Descriptions are presentation, so they live in the i18n tables
(`weapon-desc-<id>` in `crates/tt-ui/i18n/<lang>.ftl`, via `weapon_grid::description`),
not in weapon RON, and stay out of the content hash. A test requires one for every
pickable weapon. Digits jump to rows while it
is open, even with a timed weapon selected.
Availability comes from `World::weapon_status`. Sizes scale with `HudStyle::scale` and never go below 14 px at 1080p. With more than four teams the team
bar uses two columns. The event banner always sits below it. Overlapping nameplates stack
upwards, and a nameplate that would cover the team bar is hidden (the in-world team glyph
stays).

### 11.3 Keyboard controls (defaults — fully rebindable)

```
Movement        ← →           walk        (hold Shift: careful/slow step)
                ↑ ↓           aim up / down   (hold Shift: fine aim)
                Space         jump         (Space ×2 quickly: backflip)
                Backspace     back-jump
Weapons         Tab           open/close weapon grid
                1–9           weapon category hotbar
                F1–F10        quick weapon slots (user-assigned)
                Q / E         cycle weapon in category
                R             reload/cycle ammo variant (where applicable)
Firing          Enter (hold)  charge power, release to fire (#407: Space jumps)
                Enter (tap)   fire fixed-power weapons
                1–5           set fuse timer (after selecting timed weapon)
Targeting       Mouse / arrows + Ctrl   place cursor for air strikes & teleport
                Left click    confirm cursor target
Vehicles        E             enter / exit vehicle
                W A S D       vehicle-specific controls when riding
Utility         Z             centre camera on active worm
                X             cycle through own worms (view only)
                C             toggle trajectory hint (if scheme allows)
                Esc           pause / menu
                `             dev console (reserved; unbound until it exists)
                F5            quick-save replay bookmark
                F11, Alt+Enter  fullscreen on/off (window level, not rebindable, #425)
```

Fullscreen (#425) is handled by the window loop before the menu or the game sees the key:
F11 or Alt+Enter toggles borderless fullscreen, `settings.ron` `fullscreen` remembers it
(the Settings screen has a checkbox), and in the browser it asks for the canvas to go
fullscreen. Quick slots therefore default to F1–F10, and settings saved with the old F11 and
F12 slots lose them on load.

Rebinding lives in `settings.ron`, with a conflict-detecting UI (#67). Settings saved with the
pre-#407 Jump and Fire defaults load with the new ones (#416):
- In the Settings screen, click a key to replace it, + to add one, or x to remove it.
- While it waits, the window loop sends raw key names (`Menu::capture_key`), so modifiers
  and pad buttons bind too. Esc cancels.
- Conflicts within an action group are listed and block Save. Reset restores the defaults.
- **Gamepad:** `tt-app`'s `gamepad` module turns gilrs events into `Pad*` key names for the
  same mapper.
  - The left stick is a four-way pad, `PadStick*`, with hysteresis.
  - The defaults mirror the keyboard, and they're in the README.
  - Start and South act as Esc and Enter on the overlays.
  - Linux builds need libudev.

The utility keys (#257):
- **C:** toggles a dotted arc, about 1 s of the shot without wind. It uses
  `tt_ai::search::arc`, the AI's fixed-point flight model, and needs the scheme's
  `misc.trajectoryHint` (on in `beginner`).
- **F5:** writes the tick to a `.bookmarks` file beside the auto-saved replay.
- **Console:** unbound.
- **Test:** `readme.rs` fails if a default-bound `UiAction` has no handler. Gamepad mapping mirrors this.
Implemented in `tt_ui::input`. Keys use winit `KeyCode` names, and the file is
`~/.terraform-tactics/settings.ron` (missing fields take defaults). Bindings clash only
within an action group, so digits can mean fuse seconds while a timed weapon is selected and
categories otherwise. Quick slots F1–F3 default to bazooka/grenade/shotgun. Each local human team starts its turn holding the weapon it last picked, or the
bazooka (`Game::restore_weapon`, #251). It's sent as an ordinary `SelectWeapon`, so the sim
doesn't change. With nothing selected, the panel says how to pick one, and Q/E start from
the first usable weapon. Cursor weapons
(`FreeCursor`/`Trajectory`) show a crosshair that starts on the worm. Ctrl + arrows move
it (Shift for fine steps), and the arrows stop moving the worm while Ctrl is held. The cursor
stays on the map, and the camera follows it once it has moved. Cursor weapons also have (#262):
- the mouse moving the cursor (`Game::mouse_moved`);
- Ctrl+Tab jumping it to the next living enemy (`UiAction::NextTarget`);
- `Game::cursor_preview`, which draws a `TerrainPaint` footprint (green when at least half
  of it is air and it misses every worm, else red) or a strike's drop lines and landing
  marks. The angle readout and power
bar show only for angle-aimed and charged weapons. Space
or a left click confirms a `FreeCursor` shot. Releasing Ctrl (or clicking) sets a homing
target. Only `Command::Target` reaches the sim. The mapper emits
held `Buttons` plus at most one queued `Command` per tick, and `LocalEcho` is the §12.4
presentation-only prediction.

### 11.4 UX requirements

- **Keyboard-only must be complete.** Air-strike targeting via arrow keys + Ctrl is required,
  not a stub.
- Every destructive confirmation (surrender, leave match) needs an explicit second key
  (`Game::confirm`, #345).
- Colour-blind-safe team palettes (8 teams) verified against deuteranopia/protanopia sims;
  team identity is also encoded by a shape glyph on nameplates, never colour alone. The test
  `team_colours_stay_distinct_under_colour_vision_deficiencies` (#66) holds every pair of
  `TEAM_COLORS` at CIELAB ΔE ≥ 12 with normal vision and simulated protanopia, deuteranopia
  and tritanopia (Machado 2009). The closest pair is about 16. Each palette has its own glyph.
- Full-screen text scaling option; minimum 14 px effective font at 1080p. HUD text is clamped
  to an absolute 14 px (`hud::MIN_TEXT`) at any window size, and `settings.ron` `hud_scale`
  (1–2) drives `HudStyle::scale` (#160), and the slider is on the Settings screen (#69).
  The app's own overlays (chat, toasts, net status, pause, end screen, controls card, tips)
  and the weapon grid scale with it too (`ui_unit`, #66).
- A "first turn" contextual tutorial overlay, dismissible permanently. The stop-gap is
  `tt_ui::controls::controls_card` (#266):
  - It's built from the live `Bindings`, first key per action.
  - H toggles it, and it opens by itself on the first local human turn until any key is
    pressed.
  - The dismissal is saved as `settings.ron` `seen_controls`. Tests use default settings
    and never write the file.
  - **Layout (#389):** `controls::card_layout` measures the text. It tries two columns,
    then one, at sizes down to 14 px with tighter lines, wrapping long labels. If nothing
    fits (e.g. 800 × 360) the rows go on pages, flipped with PgDn/PgUp (`Game::help_page`),
    and other keys still close the card. A test checks for no overlap from 640 × 360 to 1440p.
  - **Tutorial (#68):** `tt_ui::tutorial` runs once the card is closed, as the first-turn
    tips:
    - walk, aim, the weapon grid, fire, retreat, then the wind (timed);
    - each tip waits for `Observed` play, and they show only on local human turns;
    - the keys quoted are the player's;
    - finishing, or O on the pause overlay, sets `settings.ron` `tutorial_done`.
- Input latency budget: key press → visible response ≤ 2 frames locally (input is applied
  predictively for the local active player; see §12.4).
- **No silent refusals.** Every player input the sim ignores (locked weapon, no ammo, a tool
  that can't engage, the wrong phase) shows a visible reason and plays a sound. These are
  derived presentation-side from read-only `World` queries (#253).
  - `Game::refuse` shows a 2 s toast above the wind bar and plays `ui/deny`
    (`AudioEngine::play_ui`).
  - Selections are checked with `weapon_status` (`weapon_grid::refusal`), and weapon keys
    after a shot are refused.
  - A tool or call-in fired with no `Fired` within `delay + 2` ticks names the reason
    ("Nothing to attach to", "Only while falling", …).
- **Every `SimEvent` variant has a presentation:** a visual, a sound, or an explicit,
  commented opt-out. A new variant without one is a review failure (#252).
  `every_sim_event_has_a_presentation` (tt-app, #348) enforces it: each variant must be
  named in the app, audio, HUD or render sources, or listed in its `OPT_OUT` with a reason.
- **Human-shaped input is tested (#348):** `every_listed_weapon_answers_a_human_tap`
  selects every weapon the grid lists under `intermediate` and `vehicles_only`, taps Space
  once, and requires that weapon's `Fired` or a specific refusal toast (never a catch-all).
  A lit jetpack must stay lit, and a call-in must board.
- **Documented keys must work.** A default binding whose `UiAction` has no handler is a
  bug, and `crates/tt-app/tests/readme.rs` should catch it (#257).
- **World-anchored text sits on a backing plate.** Contrast is never left to the theme (#259).

### 11.5 Scheme editor

A full screen that edits the same `Scheme` struct the API accepts. Sections: match rules,
turn/retreat timers, sudden death, physics, crates, environment, weapons grid (with per-
weapon ammo/damage/delay/probability), vehicles, AI. Must support import/export to RON/JSON,
diff-against-preset view, and validation errors inline. **The editor and
`POST /schemes/validate` share one validator in `tt-content::validate`.**

Implemented in `tt_ui::scheme_editor` (#64). It opens from the main menu's "Scheme editor"
on a copy of the selected preset.
- **JSON-driven:** it edits the scheme's JSON, so new `Scheme` fields appear without
  editor changes.
  - Sections are collapsible, and widgets are chosen by value type, with combo boxes from
    `choices` for known enums.
  - Optional fields set from a template and unset again. Ammo has its own widget.
  - The open maps (`weapons`, `vehicles.overrides`, `environment.weights`) add and remove
    entries from the loaded ids.
- **Validation:** every edit reads back into a `Scheme` and runs `Content::for_match`.
  Errors are mapped to field paths and shown under the field, or listed at the top.
- **Diff and transfer:** "Differences from a preset" diffs against any preset.
  Import/export copies RON or JSON, and import reads either.
- **Save:** only valid schemes save. "Save as preset" writes
  `content/schemes/<id>.ron`, which loads back as a preset, and selects it for Play.

---

## 12. Networking (`tt-net`, `tt-server`)

### 12.1 Model

**Deterministic lockstep with input delay**, not state replication.

- The match is defined by `(content_hash, scheme_hash, map_params, seed, input_log)`.
- Each tick, every peer needs every peer's `PlayerInput` for that tick. Inputs are tiny
  (bitflags + quantized aim), so bandwidth is a few hundred bytes/s per player.
- Input delay: 3 ticks (50 ms) default, auto-tuned from RTT between 2 and 8 ticks.
- Because the game is turn-based, only the active player produces meaningful input; the rest
  send empty frames, which the host can coalesce. Bandwidth stays trivial even at 8 players.

Rollback is explicitly **not** used: the terrain state is far too large to snapshot per tick,
and turn-based play does not need it.

Implemented in `tt-net` (#46). Neither half reads a clock or owns a socket: callers pass
`now_ms`, and the authority loop decides when a late tick closes.
- **`Transport`:** a reliable plus an unreliable channel, with datagrams capped at
  `MAX_DATAGRAM` = 1200 bytes. `memory_network` provides it for host-and-play, and `Lossy`
  drops datagrams in tests. `Delayed` holds incoming packets for a latency (plus jitter on datagrams)
  by a `VirtualClock`.
- **`LockstepClient`:** after stepping to tick `t`, it has assigned inputs to every tick
  below `t + delay`. It steps a `LockstepSim` (`WorldSim` for a `World`) only on host frames.
  It reports `World::checksum` every `checksum_interval` ticks and pings for RTT. A client
  owns one or more player **slots** (`ClientConfig::for_slots`): a hot-seat machine owns
  every local team plus its AI players, and every slot's input for a tick travels in one
  datagram. The host accepts input only for the slots the authority assigned to that peer
  (protocol version 2).
- **`LockstepHost`:** a pure state machine that stamps inputs into frames.
  - On-time inputs pass through.
  - Late ones (after a deadline close) are merged: the newest buttons are kept, and every
    command is kept, one per tick, in order.
  - A missing player's buttons are **held**, not released, so a late packet can't fire a
    charging weapon.
  - It keeps the whole input log (`log()`) for replays and late joiners.
  - Sequence numbers are checked: input more than `INPUT_WINDOW` (256) ticks past the last
    consumed tick is dropped and counted (`rejected()`, added to the authority's
    `bad_messages`). Clients drop frames more than `FRAME_WINDOW` past their next step.
- **Delay (`DelayTuner`):** `ceil((srtt + 2·rttvar) / tick) + 1`, clamped to 2–8. It rises
  When the delay drops, a step assigns no tick, so the next assigned tick carries every
  button held since the last one. A tap given in between isn't lost.
  at once and falls one tick after 16 agreeing samples.
- **Checksums (`ChecksumBook`):** the first disagreement per tick becomes a `Desync`.

The tokio loop, deadlines and the app wiring are `tt-server` (#47), described in §12.2.

Browser builds (#368): `tt-net`'s default `quic` feature gates `quic`, `relay` and their
deps (quinn, rustls, tokio). `tt-server`'s default `net` feature gates `spawn`/`HostHandle`
(tokio thread) and QUIC, and `api` gates `api` and `lobby`. With none of them, the
authority, session and soak check clean for `wasm32-unknown-unknown` (`cargo xtask ci`
checks it). The workspace entries turn defaults off, so a crate asks for what it uses.

### 12.2 Topology

- **Host authority (relay model).** The host (`tt-server`) collects inputs, orders them,
  stamps them to a tick, and broadcasts the complete input frame. Clients simulate.
- Host-and-play: `tt-app` spawns `tt-server` on a tokio runtime in-process; the local client
  connects over an in-memory channel transport implementing the same `Transport` trait as the
  network one. **There is no special-case code path.**
- Optional dedicated server: the same `tt-server` binary with `--headless`.
- Host migration (stretch): because every peer has the full input log, a surviving peer can
  become host by replaying the log. Implement the log sync, defer the election to v1.1.

Implemented in `tt_server::authority` (#47).
- **`Authority::poll(now_ms)`** is the whole loop body: receive, close ticks, send frames.
  - A tick closes as soon as every player's input is in.
  - If some inputs are in but others aren't, it closes `grace_ms` (250) after the first one
    arrived, and the late player's input is merged later. That player is then *late*: later ticks close
    as soon as everyone else is in, without another grace period, until its input catches up.
  - If nobody has sent anything, nothing closes, so a paused game never becomes a burst of
    empty ticks.
  - Frames go out after every close and every `resend_ms` (16).
  - On a desync it stops closing ticks and sends `Desync`, with every player's checksum, to
    every peer.
  - Clients report `Over` when their match ends. The final checksum is compared like any
    other, and `Authority::over_at` says when every peer has reported (`PostMatch`). A
    `Hello` mid-match gets `Reject::InProgress`.
- **`tt_server::spawn`** runs any `HostLoop` (an `Authority`, or a `Session` that becomes
  one) on a single-threaded tokio runtime in a background thread, on wall time.
  `HostHandle` stops it.
- **`tt-app`:** every match is host-and-play.
  - `Game` owns a `Session` host and one client owning all local slots, over
    `memory_network`. The handshake (§12.5) runs inline in `Game::new`, with no
    countdown, and the client builds its world from the host's setup. After that, the
    world steps only on authority frames, which are recorded as they are stepped.
  - On a desync it writes a dump (§3.4). When the match ends it reports `Over`.
  - The windowed game uses `HostMode::Background` (tokio). Tests and `tt-app --headless`
    use `HostMode::Inline`, which pumps the same `poll` on the game's own clock so they
    stay frame-exact.
  - Local input lands `delay` ticks after it is given: 3 by default, 2 once RTT is measured.
- **`tt-server --headless`** runs an all-AI match through the authority and real clients
  (§17). Listening for remote players uses `tt_net::QuicEndpoint` (#48): see §12.3 for the CLI.

### 12.3 Transport

- QUIC via `quinn` (reliable-ordered stream for control, unreliable datagrams for redundant
  input frames). TLS with a self-signed cert pinned via the lobby code.
- Each input datagram redundantly carries the last 4 ticks of that player's input, so a lost
  packet costs nothing. `tt-net` goes further: every datagram carries all inputs the host
  hasn't consumed yet, oldest first, trimmed from the newest end to fit. Frames go the
  same way, from the first one the client lacks. Nothing is dropped until the other side
  has it, and receiving input *n* implies having every input before it.
- Implemented in `tt_net::quic` (#48). `QuicEndpoint` is a sync `Transport`, with quinn
  on its own tokio thread.
  - `QuicEndpoint::host(addr)` listens as `PeerId(0)` with a fresh self-signed cert.
    `lobby_code()` gives `<addr>#<sha256 hex>`.
  - `QuicEndpoint::connect(&LobbyCode, timeout)` accepts only that cert (pinned, with no
    CAs) and is assigned the next `PeerId`.
  - The topology is a star (clients talk only to the host). Reliable messages go on one
    length-framed bidirectional stream per connection. Unreliable ones are QUIC datagrams.
  - The initial MTU is 1400, so a full `MAX_DATAGRAM` fits.
  - Online play (#231):
    - `tt-server --listen ADDR:PORT --teams N` is a dedicated host, one remote player per
      team. It prints the lobby code and runs the session to `PostMatch`.
    - `terraform-tactics --host ADDR:PORT --remote N` is host-and-play. The last N teams join
      over QUIC, and the host's `tt_net::Mux` combines the in-memory link to the local client
      (`PeerId(1)`) with QUIC (remote peers from `PeerId(2)`).
    - `terraform-tactics --join CODE` plays the slots the host assigns, with no local
      authority. `--ai N` lets the AI play the last N of this client's slots.
- NAT traversal: UDP hole punching through a small STUN-ish rendezvous service; fall back to
  a TURN-style relay operated alongside the lobby service. The lobby service and the content
  API are the same `axum` app (§13).
- The relay shipped first (#50), in `tt_net::relay`. Hole punching is a later
  optimisation, and where the relay is hosted is not decided yet.
  - `tt-server --relay ADDR` runs a `Relay`: one UDP port, with lobbies keyed by the first
    8 bytes of the host's certificate fingerprint.
  - Every packet carries a small header (lobby id or client tag), so the host's NAT only
    ever sees its one socket talking to the relay's one port.
  - `RelaySocket` is a quinn `AsyncUdpSocket` that adds and strips the headers. QUIC, TLS
    and pinning run end to end over it.
  - Hosts use `QuicEndpoint::host_via_relay`, which is `tt-server --via-relay ADDR` or
    `terraform-tactics --host-via-relay ADDR`. They re-register every 5 s, and the relay
    forgets anyone silent for 30 s.
  - Relayed lobby codes are `relay:<relay addr>#<fingerprint>`, and `connect` handles both
    kinds.
- **WebTransport for browsers (#378, ADR 0003):** `tt_net::webtransport::WtEndpoint`, on
  `wtransport`, behind the default `webtransport` feature.
  - **Codes:** a fresh 14-day ECDSA P-256 certificate per host, pinned by hash
    (`serverCertificateHashes`). `tt_net::wtcode::WtLobbyCode` is `wt:<addr>#<sha256 hex>`
    and has no network dependencies, so the web build can use it.
  - **Wire:** a star with an id handshake. One bidirectional stream carries `u32`-length
    frames, each with a channel tag (`TAG_RELIABLE`/`TAG_UNRELIABLE`). Datagrams carry
    unreliable messages that fit, and bigger ones go on the stream tagged unreliable.
  - **Hosting:** the app's `--host` and `tt-server --listen` open it on the QUIC port + 1
    and print both codes (`HostCodes`). Hosts behind a relay get none.
  - **Ids:** both endpoints draw from one `tt_net::PeerIds` sequence, so slots fill in
    arrival order.
  - **Joining:** `--join wt:…` (`NetMode::JoinWeb`) joins natively, and from the browser
    with `tt_net::wtweb::WtWebClient` (#399, §11.1).
  - **Addresses:** a host bound to `0.0.0.0` or `::` puts the machine's own address in its
    QUIC and WebTransport codes (`tt_net::transport::advertised`, a UDP route lookup that
    sends nothing).
- **Browsers to browsers:** over WebRTC with copy-paste signalling and no server (#401,
  ADR 0004, §11.1).

### 12.4 Local prediction (presentation only)

The active local player's aim/walk is reflected immediately in the **render** layer via an
input echo; the sim still waits for the authoritative frame. Because turn-based movement is
forgiving, the visual correction is imperceptible. **Never let prediction touch `World`.** It applies only when the active worm belongs to a local, human slot of
this client: never to an AI's or a remote player's worm.

### 12.5 Session state machine

```
Lobby(config) → ContentHandshake → MapGenSync → Countdown → InMatch → PostMatch
                      ↓ mismatch → reject with diff
InMatch: on peer timeout → Pause(grace 30s) → {resume | drop player → AI takeover}
```

- Dropped players are taken over by AI (`scheme.ai_takeover`) so the match continues.
- Implemented in `tt_server::authority` (#51):
  - A peer silent for `peer_timeout_ms` (3 s) pauses the match: no ticks close, and peers
    get `HostMsg::Paused`.
  - If it's heard again, play resumes (`Resumed`).
  - After `pause_grace_ms` (30 s) it is dropped. Its players go to the lowest connected peer
    (`HostMsg::Takeover`), whose `LockstepClient::take_adopted` hands them to its AI. The
    soak (`drop_client`) and the app do this.
  - A lone peer (local hot-seat) never pauses.
  - Late join (#236): once the match has started, a hello from a peer that isn't a player
    makes it a spectator (`Authority::allow_spectators`, set by `Session`). Its content
    must match. It gets `Setup` with no slots and `Start`, then frames from the first one
    it lacks (`LockstepHost::frames_since`), so it fast-forwards from tick 0. Over QUIC,
    `--join` after the start just watches. Its checksums and end reports don't count.
    The soak's `spectate_at` tests it.
- Spectators receive the input stream and simulate locally — free spectating, zero extra work.
- A late-joining spectator receives the input log from tick 0 and fast-forwards.

Implemented in `tt_net::session` (client) and `tt_server::session` (host), #49:
- **`ContentHandshake`:** the client's `Hello` carries a `tt_net::Manifest`, the per-item
  hashes of its base content (`weapon/<id>`, `scheme/<id>`, `effect/<id>`,
  `themeWeather/<id>`) plus `SIM_VERSION`.
  - A mismatch gets `Reject::Content(ManifestDiff)`, which names what is missing, extra and
    different. The peer may `rejoin` with fixed content before the start.
  - A peer on another protocol is told from the version byte.
- **`MapGenSync`:** `Setup` carries the match setup (postcard, a `ReplayHeader` in
  practice), the peer's slots and the checksum interval.
  - Every peer builds its world and reports the tick-0 checksum. The reference is
    `SessionConfig::expected_checksum`, or else the lowest peer's.
  - A peer that differs gets `Reject::Map` before any input is played.
- **`Countdown`:** `countdown_ms` (0 locally), then `Start`. `SessionClient::into_lockstep`
  returns the `LockstepClient` on the same transport, and the `Session` hands its own to an
  `Authority`.
- **`PostMatch`:** every peer reported `Over`.
- **Wire:** `PROTOCOL_VERSION` 5 (5 added chat). Peer timeouts, pause, drop, AI takeover
  and spectators came with #51; see above.

### 12.6 Anti-cheat posture

Lockstep means every client simulates everything, so hidden information (crate contents
before pickup) must be derived from the shared seed — accept that a modified client can see
it. Checksums catch divergence, not malice. Document this honestly; don't pretend otherwise.

---

## 13. OpenAPI service (`tt-server::api`)

### 13.1 Purpose

A single HTTP service, embedded in the host (and runnable standalone), that lets tools,
scripts, companion apps, and agents inspect and author content: *"create me a map like this",
"add this weapon", "what does this scheme do"*. It is also the lobby/matchmaking front end.

Stack: `axum` + `tower-http` + `utoipa` (derive `ToSchema`/`IntoParams` on `tt-proto` types)
+ `utoipa-swagger-ui`. Spec served at `/openapi.json` and `/docs`.

`xtask gen-openapi` writes `docs/openapi.json`; **CI fails if it differs from the committed
copy**, so the spec can never silently drift. Typed clients (TS, Python) are generated from it
in `xtask gen-clients`.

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

### 13.3 Conventions

- JSON, `camelCase` over the wire (`#[serde(rename_all = "camelCase")]`), RON on disk.
- Errors are RFC 9457 `application/problem+json` with a stable `type` URI per error class.
- Every mutating endpoint is idempotent given an `Idempotency-Key` header.
- Pagination: `?page=&per_page=` with `X-Total-Count`.
- Auth: bearer token; host generates one at startup and prints it. Localhost may be opened
  without auth behind an explicit `--insecure-local` flag (**off by default**).
- Content registered via `POST` is session-scoped and marked `source: "api"`; persisting to
  `content/` requires `?persist=true` and is refused if the server is mid-match.
- **Changing content mid-match is forbidden** and returns `409 Conflict` — it would desync
  every peer. The API must enforce this, not just document it.

Implemented in `tt_server::api` (#58), the skeleton: conventions plus `GET /health` and
`GET /version`. The other endpoints are #59–#62.
- `api::router_with(cfg, protected)` is how endpoint issues add routes: behind bearer auth
  and the idempotency layer. `/health`, `/openapi.json` and `/docs` (Swagger UI, vendored)
  are public.
- `Problem` is the RFC 9457 body. `problem_type(class)` gives the stable URI, and unknown
  routes and auth failures are problems too.
- **Idempotency:** a mutating request with `Idempotency-Key` is cached per (method, path,
  key) for 1024 entries and replayed with `Idempotent-Replayed: true`. A different body
  under the same key gets a 422, and server errors aren't cached.
- **Pagination:** `Pagination` plus `paginate`, giving `X-Total-Count` (default 50 per
  page, at most 200).
- **Auth:** `generate_token` makes a 128-bit hex token, compared in constant time.
  `--insecure-local` admits loopback peers (via `ConnectInfo`) only.
- **CLI:** `tt-server --api ADDR [--insecure-local]` runs alone, or in a background thread
  beside `--listen` or `--via-relay`.
- **Spec:** `cargo xtask gen-openapi` writes `docs/openapi.json`. `--check` runs in CI and
  `cargo xtask ci`. Every operation has a unique `operation_id`; the `kind_api!` ones are
  `<verb>_<kind>`.
- **Clients (#62):** `cargo xtask gen-clients` (`xtask/src/clients.rs`, a small Rust
  generator, since there's no Java toolchain) writes dependency-free clients from the
  spec. `--check` runs in CI too.
  - `clients/ts/terraform_tactics.ts` uses `fetch` and erasable TS only, so Node runs it
    with type stripping. Methods are the camelCase `operationId`.
  - `clients/python/terraform_tactics.py` uses `urllib` and functional `TypedDict`s.
    Methods are snake_case.
  - Both raise `ApiError(status, problem)` and take an idempotency key on writes.
  - `tt-server/tests/clients.rs` runs both against a live server (`api::serve_listener`
    on port 0), and skips without `python3` or `node`.
- **Content (#59, `api::content`):** CRUD and `POST /{kind}/validate` for `weapons`,
  `vehicles`, `effects` and `themes`, plus `GET /catalog` (the session `Manifest`, with
  hex hashes). The `ContentStore` holds the authoring defs, `source: content|api`.
  - **Rebuilds:** every change rebuilds the whole `Content` exactly as `load_dir` does, so
    cross-references are checked and the API's hash matches the game's. A rejected change
    is a 422 problem with a `report` extension and leaves the store unchanged.
  - **Writes:** `?persist=true` writes `content/<kind>/<id>.ron`, which loads back
    identically. Only `api` items can be deleted.
  - **Live match:** a dedicated host flags it with `ContentStore::set_live`, from the
    content handshake until `PostMatch`. Every change is then a 409 `match-in-progress`.
  - **Adding a kind:** implement `api::content::Kind` and add a `kind_api!` line and its
    routes.
- **Maps (#60, `api::maps`):** these share the game's pipeline (`generate_map_with` with
  the store's `Content::maps`), so `POST /maps/validate` is the game's verdict. It returns
  200 with `ok`/`error`.
  - **Generate:** `POST /maps/generate` runs on a blocking thread. It caches the newest 8
    maps under `mapId`, a hash of the params and the content hash, so the same request gives
    the same id.
  - **Images:** `GET /maps/{id}/preview.png` (`?width=&height=`) is a CPU render in theme
    colours with spawn ticks. `/mask.png` is greyscale, 255 = solid.
  - **Import:** `POST /maps/import` is multipart, with a `def` part (MapDef JSON) and a
    `mask` part (PNG). It goes through `ContentStore::import_map`, the same rebuild and
    validator, and is 409 while a match is live.
  - `MapParams` `Fx` fields are raw `i64` on the wire (§3.1).
- **Schemes (#61):** a `Kind` like the others, so they get CRUD and validate, and the
  rebuild checks weapon overrides, environment weights and vehicle overrides. Persisted
  scheme RON loads back as a playable preset.
- **Replays (#61, `api::replays`):** `ApiConfig::replays`. `tt-server --api` uses
  `~/.terraform-tactics/replays/`.
  - `GET /replays` (`?player=&since=`, newest first), `GET /replays/{id}` and `/download`.
    Ids are `[A-Za-z0-9_.-]`, so requests can't leave the directory.
  - `POST /replays/verify` takes a raw `.ttrp` body and runs `tt_replay::verify` against
    the served content on a blocking thread. It returns 200 with `ok`, `error` and
    `mismatches` (hex).
- **Schemas and teams (#278):**
  - **Schema endpoint:** `GET /{kind}/schema` returns a standalone JSON Schema 2020-12 for
    each authoring type (`api::schemas::schema_of`).
  - **Where it comes from:** `utoipa::ToSchema`, derived in `tt-content` and `tt-proto`
    behind their optional `openapi` feature. That feature is never on in the sim builds.
  - **Gotchas:** utoipa ignores serde's `rename_all_fields`, so struct variants also carry
    a per-variant `rename_all = "camelCase"`. A generic `Option<N>` needs
    `schema(value_type = Option<f64>)`.
  - **Test:** a checker validates every shipped item against its schema.
  - **Teams:** `tt_content::team::TeamDef` in `content/teams/<id>/team.ron`, beside the
    speech bank. It holds the name and at least 8 unique mole names (`moleNames`). Teams are
    presentation, so they're not in the content hash. `/teams` CRUD persists to that path.
  - **In a match (#259):** team `i` takes the `i`th team, voiced teams first (the order audio
    deals speech banks), and each worm the next name on its list. `Game::label` puts the names
    on `TeamSnap`/`WormSnap`. Eight teams ship, so an 8-team match has no duplicates, and a
    test checks plate contrast against every theme.
- **Lobbies and matches (#281):** the engine is `tt_server::lobby`, and the HTTP layer is
  `api::lobbies`.
  - **Lobby:** a `Lobby` is a `LobbyConfig` (scheme, map, size, seed, and `Slot`s of
    `human` or `ai {level}`) plus a QUIC host endpoint opened at creation. The join code
    exists at once, and early joiners wait.
  - **Start:** `Lobby::start` refuses until every human slot has a connected peer. It then
    runs a thread with a `Session` over `Mux{memory, QUIC}`. Humans get their slots in
    connection order, and an in-process **house client** (PeerId 1) plays the AI slots.
  - **Telemetry:** the house client publishes `MatchStatus` and broadcasts every tick's
    `SimEvent`s as JSON for SSE.
  - **Pacing:** all-AI matches run in real time unless `fast`.
  - **Content freeze:** `ContentStore::begin_match`/`end_match` bracket each match (it's a
    count, since several lobbies can run at once).
  - **Endpoints:** `/lobbies` CRUD, `/slots`, `/join` (a ticket with the code; full means
    409), `/start` (409 while players are missing), `/matches/{id}` and
    `/matches/{id}/events` (SSE). `tt-server --api` binds lobbies' QUIC hosts on the API's
    IP.
- **Chat (#288):** `ClientMsg::Chat` and `HostMsg::Chat { from, players, text }`.
  - **Host:** the authority relays chat to every peer and spectator. It strips control
    characters, cuts lines to `MAX_CHAT` (200), and allows one line per peer per 500 ms.
    Chat never enters the input log or the sim.
  - **Clients:** `LockstepClient::send_chat`/`take_chat`.
  - **In the game:** `Game::say` and `Game::chat`, with the T key (`Action::Chat`) and an
    overlay at the bottom left.
  - **API:** `POST /matches/{id}/chat` speaks as `[server]` through the house client, and
    every line appears in `/matches/{id}/events` as `{tick, chat}`.

### 13.4 Validation is shared

`tt-content::validate` is the single implementation used by the API, the in-game editors, and
the loader. A weapon that the API accepts must load in-game byte-identically. Balance hints
(e.g. "radius 400 px exceeds 3× the largest shipped weapon") are warnings, never errors.

---

## 14. Configuration & schemes

Three layers, merged at startup:

1. **Content** (`content/`) — shipped data, read-only.
2. **User content** (`~/.terraform-tactics/content/`) — overrides and additions.
3. **Lobby config** — the scheme + map params for one match.

Browser builds (#370) have no file system. `tt_content::load::Source` abstracts where
content files come from: `DirSource` (a directory) or `MemSource` (in memory), both through
`load_from`, so the content hash is identical. `tt-app`'s `build.rs` embeds `content/` and
the generated sprite and font atlases, which `tt-app::files` uses on wasm32 (a test pins
the embedded hash to `content/`). The player's files go through `tt_ui::storage`: files
under `~/.terraform-tactics/` natively, and `localStorage` keys in the browser (text as is,
binary as base64, the oldest file in a directory evicted when full). That covers
`settings.ron`, replays and bookmarks, and the editors' saved schemes and maps, which
the browser loads as content next to the embedded set. The browser menu hides Quit, and
its Host and Join screens use WebRTC codes (#401).

`Scheme` fields (non-exhaustive, all exposed in UI and API):

```
match:    teams(2..8), moles_per_team(1..8), mole_health, team_health_pool,
          turn_time_s, retreat_time_s, ready_time_s, turn_gap_s, round_time_limit_min, hot_seat
sudden_death: trigger_turn, mode(WaterRise|HealthTo1|Doomsday|None), water_rise_px_per_turn
physics:  gravity, wind_range, wind_drift, fall_damage_scale, max_step_px, friction_scale
crates:   rate, health_amount, weapon_weighting, trap_chance, vehicle_crate_chance,
          utility_chance, fuel_chance
map:      type, theme, size(Small|Medium|Large|Huge|Custom{w,h}), cavern, object_density, seed
env:      enabled, events_per_match, earliest_turn, weights, theme_bias
ai:       count, difficulty_per_slot, think_ms, takeover_on_drop
weapons:  per-weapon overrides (§7.4)
vehicles: enabled, allowed_kinds, fuel_scale, persist_between_turns, overrides{kind: health,
          damage_scale, fuel_ticks, speed, jump}
misc:     artillery_mode, mole_select(Random|Sequential|Manual), place_moles_manually,
          friendly_fire, donor_cards, anti_sink, blood, replay_auto_save
```

Presets to ship: `beginner`, `intermediate`, `pro`, `shopper`, `crazy_crates`, `artillery`,
`darkside`, `vehicles_only`, `survivor`, `blast_zone`.

Implemented in `tt_content::scheme`, with the presets in `content/schemes/*.ron`.
`Content::for_match(scheme, lobby)` (or `for_preset(id)`) builds the **match content**:
weapon overrides resolved base → theme → scheme → lobby into a flat table, the sim-facing
`SchemeRules`, and the scheme hash. `World` takes its `Rules` from that content
(`Rules::for_content`) and folds the scheme hash into the seed. Gravity and fall damage
are multipliers on the built-in values. The sim reads only match timers, worm health and
count, gravity, wind range and drift, fall damage, step height, sudden death, and `misc` artillery mode, worm
select and friendly fire; the other sections are
validated and hashed, waiting for their systems. Scheme RON uses `implicit_some`, so
override fields take bare values. `tt-app --scheme <id>` (default `intermediate`) and
`new-replay --scheme <id>` pick a preset. `misc` rules in the sim (`Rules`):
- **`artilleryMode`:** the active worm can't walk or jump, and Movement-category weapons
  report no ammo.
- **`friendlyFire: false`:** a weapon fired by one worm doesn't hurt its teammates. The
  shooter still takes its own blast, and knockback still applies.
- **`moleSelect`:** `Sequential`, `Random` (the `WORM_SELECT` stream), or `Manual`. Under
  `Manual`, `Command::SelectWorm` (X in the app) switches to a living teammate until the
  worm moves or fires.
- **`teamHealthPool`:** split evenly across the team's worms at setup, rounded down,
  replacing `moleHealth` (`Rules::team_health_pool`). See `docs/adr/0002-schemes-and-match-content.md`.

---

## 15. Replays & persistence

- A replay is `{ header(content_hash, scheme, map_params, seed, players), input_log, checksum_log }`.
- `tt-app` builds every local match from a `ReplayHeader` via `tt_replay::initial_world`, the
  same path replays use. It records inputs and checksums live and auto-saves to
  `~/.terraform-tactics/replays/` when the match ends or on quit.
  Tiny — minutes of play in a few KB.
- Container: length-prefixed `postcard` frames, zstd-compressed, magic `TTRP`, versioned. Format 3 headers carry the scheme and lobby
  override layer. `tt_replay::match_content` rebuilds the match content and refuses a
  scheme-hash mismatch, and format-2 files still read as scheme-less.
- Playback supports seek (replay from tick 0 at speed, with periodic snapshots every 30 s for
  coarse seeking), speed control, free camera, and per-tick stepping.
  Implemented in `tt-app` (#362):
  - **Core:** `playback::Playback` steps the world from the replay's input log, as
    `tt_replay::verify` does.
    - It snapshots the world every `SNAPSHOT_TICKS` (30 s) the first time it passes, so
      `seek` restores the nearest earlier snapshot and steps forward.
    - Speeds run ¼× to 8×, with single steps while paused.
    - It compares the recorded checksums as ticks go by and keeps the first mismatch.
  - **Game:** `Game::from_replay` refuses another `SIM_VERSION` or content hash, saying why.
    - It reuses a throwaway local match for the rest of the game's state, which never steps.
      `Game::update` hands off to `update_playback` with no client, AI or recorder.
    - `playback_key` takes Space, the arrows, `[`/`]`, PgUp/PgDn, Home/End, B (next
      bookmark) and Esc. Camera keys pass through.
    - A seek sets `Game::terrain_reset` so the window re-uploads the terrain.
  - **App:** `terraform-tactics --replay FILE` (also with `--headless`), and the main menu's
    Replays screen (`Screen::Replays`, `MenuAction::WatchReplay`), newest first.
    - Esc returns to the list.
    - A readout at the top left shows time, tick, speed and the keys, and turns red on a
      checksum mismatch.
- `tt-replay::verify` re-simulates (building the match with `try_initial_world`, so a header
  whose map or setup fails reports why) and compares `checksum_log` — this is the determinism test
  harness and the backbone of CI.

---

## 16. Audio (`tt-audio`)

- `kira` for mixing; events come from `SimEvent`, never from sim-internal polling.
- Buses: SFX, voice (team speech banks), music, ambience. Per-bus volume in settings.
- Positional panning/attenuation from camera-relative position.
- Team speech banks are content (`content/teams/*/speech.ron`) so users can add their own.
- Audio is *never* in the determinism path.
- Implemented in `tt-audio`. `plan` is a pure function: `SimEvent`s plus a camera
  `Listener` produce play requests (bus, cue, pan, distance gain), and speech is limited
  to one line per team per frame. `Throttle` then gives each team's voice a 1.5 s cooldown
  (death and victory cut through), skips "hurt" for environment damage such as lava, and
  plays one earthquake rumble at a time. `AudioEngine` runs kira with four sub-track buses, a
  looping ambience bed per theme (§6.4), and per-bus volumes from `settings.ron` (`audio`). It runs
  silent without an output device. Placeholder sounds are synthesized at startup
  (`synth`); cue names match `Weapon::sounds`, with family fallbacks
  (`tt_audio::resolve_cue`). A weapon's `hit/*` impact cue plays when it hurts a worm, once per
  frame; explosions sound by size. `tt-app` supplies
  `Context` (fire cue per `WeaponId`, worm → team) because `tt-audio` only sees
  `tt-proto`. Speech banks are `content/teams/{classic,pirate,robot}/speech.ron`,
  assigned to teams round-robin and spoken as babble until recorded clips exist.
  Audition with `cargo run -p tt-audio --example sound_check`.
  In the browser (#371), kira plays through cpal's Web Audio backend (kira turns on its
  `wasm-bindgen` feature). Browsers start an `AudioContext` only after a user gesture, so
  `AudioEngine::without_output` synthesizes the bank at startup (about 33 ms on wasm) and
  `start_output` opens the output on the first key or click the window gets.
  Interface cues are synthesized too (#261). `Game::ui_audio` queues them and
  `AudioEngine::play_ui` plays them:
  - `ui/turn` at each turn start, and `ui/tick` as each of the last 5 seconds begins.
  - `ui/select` when the local player's weapon changes, and the `ui/fanfare` sting (#423) when the match ends.
  - A rising `fire/charge` whine while charging. It starts and stops with
    `charge:start`/`charge:stop` and stops on pause.
  - Timed projectiles show their fuse seconds on a plate (`ProjSnap::fuse_left`), red in
    the last second.

---

## 17. Testing strategy

| Layer | Approach | Gate |
| --- | --- | --- |
| `tt-fixed` | property tests vs `i128` rationals; round-trip serialization | PR |
| `tt-terrain` | property tests (carve then query), snapshot PNGs of destruction cases | PR |
| `tt-mapgen` | every type × every size × 200 seeds must pass validation | PR (nightly for the full sweep) |
| `tt-sim` | unit tests per weapon effect; golden replays | PR |
| Determinism | `xtask verify-replays` on x86-64 + aarch64 (macOS + Linux) runners | PR, **blocking** |
| Cross-platform | the same replay must produce an identical checksum on all CI targets (linux x86-64/aarch64, macOS aarch64, linux i686, wasm32); locally: `cargo xtask determinism-i686` (docker) and `cargo xtask determinism-wasm` (the replay digest as a `wasm32-unknown-unknown` `wasm-bindgen` module, `tt-replay/examples/wasm_digest.rs`, run under Node; needs `wasm-bindgen-cli`, #372) | PR, blocking |
| `tt-net` | loopback matches with injected latency/loss (`turmoil`-style harness) | PR |
| API | schema diff check + contract tests against generated client | PR |
| Fuzz | `cargo-fuzz` targets in `fuzz/` (own workspace): `replay_read`, `content_ron` (every content kind, validated), `map_png`, `net_wire`. Seeded from shipped files, 8 min each (#71). Stable smoke versions run as `fuzz_smoke` tests in tt-replay (raw and recompressed frame mutations), tt-content (parse, build, scheme resolution) and tt-net | nightly; smoke on PR |
| Perf | criterion benches: terrain carve/detach/debris, the 10k-projectile and 64-worm steps, the liquid CA, fixed-point ops, RNG, and the CPU frame cost (`frame/snapshot_…`, `frame/hud_…`). GPU pass times need an adapter, so they come from `Renderer::timings` locally | nightly: `cargo bench` then `cargo xtask bench-check` against `benches/budgets.ron` (about 4× local; frame-sized ones by §10.3). Over budget, a missing result or an unbudgeted bench fails the job (#70) |
| Soak | 1000-turn AI-vs-AI headless matches, assert no hang/desync/NaN/saturation | nightly |

A headless `tt-server --sim-only --ai-all` mode exists specifically to run soak tests fast.
It is `tt-server --headless [--teams N] [--ai-level L] [--clients one|each] [--loss PER_MILLE]
[--ticks N] [--replay FILE] [--desync-dir DIR] [--inject-desync CLIENT@TICK]`
(`tt_server::soak`, #47):
- An all-AI match runs through the session handshake, the real authority and the
  lockstep clients, pumped with a virtual clock. That is about 140× real time for a Small
  4-team match.
- It exits non-zero if the clients disagree, after dumping every client's state (§3.4).
  It also exits non-zero if the run hangs (nothing steps for a long while,
  `SoakReport::hung`) or the match can't be built (`SoakError::Setup`).
  `--inject-desync` nudges one client's RNG to exercise that path.
- `--replay` saves the input log, and `cargo xtask verify-replay` re-checks it.
- `--turns N` (#57) is the soak. It plays back-to-back matches on seeds `S, S+1, …` until N
  turns have been played, and fails on a hang, a disagreement, or a nonzero
  `SoakReport::saturations`. The nightly runs 1000 turns (4 teams, tier 5) plus 300 turns
  at 1% loss.
- `--latency MS` (one way) and `--jitter MS` add delay, and with them clients step at
  real-time pace. The Phase 5 exit criterion runs as the ignored test
  `phase_5_exit_eight_players_200ms_1pct_loss_50_turns`, or as `tt-server --headless --teams 8
  --latency 100 --jitter 20 --loss 10`. That run passed 52 turns, agreeing, in about 7 s.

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

