# Terraform Tactics

A turn-based artillery game. Teams of moles take turns
on destructible 2D terrain with a large arsenal, wind, crates, water, weather and vehicles.
Every match is deterministic: it can be replayed exactly, and it plays the same way online.

Contributors start at [`CLAUDE.md`](CLAUDE.md) (the project contract, also called
AGENTS.md). This README is for players.

---

## Build and run

You need Rust (the version is pinned in `rust-toolchain.toml`, and `rustup` installs it) and a
GPU with Vulkan, Metal, DX12 or GL.

```sh
cargo xtask assets           # generate sprites and the font (the game also does it when they're stale)
cargo run --release -p tt-app
```

This opens the main menu. **Quick Match** (focused at the start, so just press Enter)
deals three battles, each a map type, theme, rule set and match modifier with a picture of
the map; press Enter again to play the first against the AI, or pick another (arrows and
Enter, or click). **R** or **Reroll** deals a card again, and **Copy code** copies its
battle code (like `pro.cavern.arctic.s1.k3f9`) to paste into Custom match's **Battle code**
field and play that battle again. The deal steers away from what you played lately. Pick
the opponent's level (Beginner to Expert) on the row under Quick Match; it uses the AI level
and map size of your last match. **Custom match** sets up a match on this machine: choose teams, AI players and their
level, the scheme, map, theme, size and seed. **Multiplayer** has **Same screen** (take
turns on one computer), **Host online** and **Join online**. The **Workshop** has the
editors: the **Map editor** generates a map of any type, lets you paint terrain (mouse, or
Tab to the map then arrows and Space), checks that the game would accept it, and saves it as
a hand-drawn map you can then pick under Map; the **Scheme editor** edits a copy of a preset,
checks it as you go, compares it with any preset, and saves it as a new preset. **Settings**
has the volumes and lists the controls. The menus work from the keyboard: Tab or the arrows
move between controls, Enter or Space picks one, and
Esc goes back. Any match option on the command line (see below) skips the menu and starts
that match straight away. When the sprites are missing or older than the build, the game
rebuilds them in the background at start-up (the menu says so) and switches to them when
they're ready; without the source tree it draws moles as coloured boxes until you run
`cargo xtask assets`.

### Play in the browser

The game also runs in a web page, on WebGPU (current Chrome, Edge or Safari, or Firefox
141+), or on WebGL2 in browsers without it (with no particle effects). It plays local
matches, hot-seat and against the AI, and online against other browsers with no server at
all (see [Two browsers, no server](#two-browsers-no-server)).

```sh
cargo install wasm-bindgen-cli --version 0.2.130 --locked   # once; must match Cargo.lock
cargo xtask web --serve       # builds target/web/ and serves it on http://127.0.0.1:8000/
```

`target/web/` is a static site (`index.html`, `tt.js`, `tt_bg.wasm`) that any web server
can host, under a sub-path too. Click the page once to start (browsers only allow sound after
a click). Command-line match options become URL parameters: `?scheme=pro&ai=1&seed=3` is
`--scheme pro --ai 1 --seed 3`. Settings, saved replays and the editors' saved schemes and
maps are kept in the browser's storage for that site. With `binaryen` installed,
`wasm-opt` makes the download smaller. `cargo xtask web --smoke` checks the build in
headless Chromium, if you have it.

## How to play

Each team takes turns. On your turn you control one mole:

1. **Move.** Walk with A and D (or ← →), climbing small steps; tap to turn or nudge a
   pixel, hold Shift to step carefully without walking off ledges. Or jump: Space crouches for a
   moment, then leaps forward; press it again while crouching to leap straight up instead,
   steering a little with A and D. Backspace jumps backwards. Falling
   too far hurts, and **water drowns**: the sea along the bottom of the map kills any mole
   that falls or walks into it.
2. **Pick a weapon.** Use Tab for the weapon grid, 1–9 for a category, or F1–F3 for quick
   slots (bazooka, grenade, shotgun). Q and E cycle within a category.
3. **Aim and fire.**
   - Aim with W and S, or ↑ ↓ (hold Shift for fine steps). Or just **point with the
     mouse**: the mole turns and aims at the pointer, and the **left mouse button** fires
     (hold it to charge). A pad's **right stick** aims the same way. The keys always work;
     whichever you touched last has the aim, and walking hands the facing back to the keys.
   - Charged weapons fill a power bar while you hold Enter. Release to fire. Press Space
     while charging to take the shot back. A white notch on the bar marks where you let go
     last time with that weapon.
   - Timed weapons take a fuse of 1–5 s from the digit keys before you fire. Your team keeps
     the setting from turn to turn.
   - Bouncing weapons (grenades, cluster bombs) take a bounce setting: R switches between
     high and low. Low bounce lands with a thud and stays near where it lands.
   - **Wind** (the bar at the bottom of the screen) pushes rockets, grenades and other
     wind-affected shots.
4. **Retreat.** After most shots you get a few seconds to run before the turn ends.

Air strikes, teleports, girders and other **targeted weapons** use a cursor. Move it with
**Ctrl + arrows** (Shift for fine steps) or the mouse, then confirm with Enter or a left
click. Homing weapons take their target when you release Ctrl. The homing missile flies
like a rocket for half a second, then locks on with a roar and steers in for 2.5 s; a target
that hides in time makes it miss. The cursor follows the mouse,
and **Ctrl + Tab** jumps it to the next enemy mole. A girder or bridge shows its footprint
(green fits, red is blocked), and a strike shows where each bomb will drop. **R** turns a
girder or bridge in steps of 22.5°, up to upright; your team keeps the angle.

**Crates** parachute in between turns, and the next turn waits until they land. Walk into one to collect it: a weapon, health, or
sometimes a trap. **Mines** and **oil barrels** go off when disturbed. **Environmental
events** are announced on the banner at the top a turn or more before they arrive: rain,
earthquakes, acid rain, snow, fog, sandstorms, tides and eruptions.

**Winning:** the last team with living moles wins. A match plays in three acts, shown on the
round clock under the turn timer (I, II, III) and announced on a banner: in the standard
rules the big weapons only turn up in crates from the second act, weather strikes more often
as the match goes on, and a third of crates land near the team that's behind. Long matches
go into **sudden death**, announced on the banner. The sea then rises every turn until
someone wins; in the standard rules a storm also closes in from both sides of the map, hurting
every mole caught in it more each turn (in other schemes every mole drops to 1 HP, meteors
fall, or, in Forts and with the Crumbling Earth modifier, the ground crumbles to sand from
the shore up a band each turn and pours into the sea).

When a match ends you see each team's damage, kills, turns and best shot. Enter starts a new match (a fresh press, a second after the result shows), R replays the same seed, and Esc goes to the main menu. The replay is saved either way.

## Controls

Every binding can be changed in the Settings screen (click a key, then press the new one;
clashes are shown and must be fixed before saving) or in `settings.ron` (see
[Settings](#settings)). Key names are
[winit `KeyCode`](https://docs.rs/winit/latest/winit/keyboard/enum.KeyCode.html) names.

A gamepad works too and mirrors the keyboard. Its right stick aims by pointing, and it
rumbles with shots, nearby blasts and hits on your moles. In the menus, the d-pad or left
stick moves between buttons, South presses one and East goes back. Its buttons are bound like keys,
as `Pad…` names:

| Action | Default pad button |
| --- | --- |
| Walk / aim | `PadDPadLeft`, `PadDPadRight`, `PadDPadUp`, `PadDPadDown`, or the left stick (`PadStickLeft`, `PadStickRight`, `PadStickUp`, `PadStickDown`) |
| Jump / back-jump | `PadSouth` / `PadEast` |
| Fine aim (hold) | `PadLeftTrigger2` |
| Fire (hold to charge) | `PadRightTrigger2` |
| Weapon grid | `PadNorth` |
| Weapon wheel (the right stick points, `PadSouth` picks) | `PadRightThumb` |
| Previous / next weapon (next also enters a vehicle) | `PadLeftTrigger` / `PadRightTrigger` |
| Target cursor (hold, with the stick) | `PadWest` |
| Centre on your mole | `PadSelect` |
| Pause (Start is Esc and South is Enter on the overlays) | `PadStart` |

| Action | Default keys |
| --- | --- |
| Walk left / right | `KeyA` / `KeyD`, `ArrowLeft` / `ArrowRight` |
| Aim up / down (in a vehicle, W and S drive it and the arrows aim) | `KeyW` / `KeyS`, `ArrowUp` / `ArrowDown` |
| Careful step, fine aim, fine cursor | `ShiftLeft`, `ShiftRight` |
| Jump (again while crouching: high jump) | `Space` |
| Back-jump | `Backspace` |
| Weapon grid (arrows or the mouse move, Enter, Space or a click selects, Esc closes) | `Tab` |
| Weapon wheel: your recent weapons and quick slots (point and click, or arrows and Enter; Esc closes) | right-click |
| Weapon category 1–9 (in the grid: jump to that row) | `Digit1` … `Digit9` |
| Quick weapon slots (in the grid: pin the highlighted weapon to that key) | `F1` … `F10` (F1 bazooka, F2 grenade, F3 shotgun) |
| Previous / next weapon in the category | `KeyQ` / `KeyE` |
| Swap back to the weapon you held before | `Backquote` |
| Cycle weapon variant (vehicle weapons when riding; bounce high / low for grenades) | `KeyR` |
| Fire (hold to charge, release to fire) | `Enter`, `KeyF`, `NumpadEnter` |
| Fuse 1–5 s (with a timed weapon selected) | `Digit1` … `Digit5` |
| Targeting cursor (with the arrows) | `ControlLeft`, `ControlRight` |
| Confirm a target | left click, or `Enter` |
| Enter / exit a vehicle | `KeyE` |
| Vehicle controls when riding | `KeyW`, `KeyA`, `KeyS`, `KeyD` |
| Centre the camera on your mole | `KeyZ` |
| Pick another mole (schemes with manual mole select) | `KeyX` |
| Toggle the trajectory hint (schemes with `misc.trajectoryHint`, e.g. beginner) | `KeyC` |
| Pause: then Esc resumes, Q twice quits to the menu (the replay is saved), R twice restarts, S twice surrenders on your turn, O turns the first-turn tips off | `Escape` |
| Replay bookmark (ticks saved beside the replay as `.bookmarks`) | `F5` |
| Fullscreen on or off (anywhere, menus too; not rebindable) | `F11`, or `Alt` + `Enter` |
| Performance overlay: frame rate, frame and GPU time, quality, a frame-time graph (in a match; not rebindable) | `F12` |
| Chat (type, Enter sends, Esc cancels) | `KeyT` |
| Emote: each press plays the next of wave, laugh, point and dance on your mole (everyone sees it) | `KeyG` |
| Craft: opens the weapon pane on its Craft tab (schemes with crafting; with the pane open, Q / E switch tabs) | `KeyK` |
| Zoom in / out (the mouse wheel zooms too) | `Equal`, `NumpadAdd` / `Minus`, `NumpadSubtract` |
| Whole-map view (press again to go back) | `KeyV` |
| Controls card (shown on your first turn; any key closes it; in a small window PgDn/PgUp turn its pages) | `KeyH` |

**Vehicles** are called in from the Super row of the weapon grid. Under the default
`intermediate` scheme every team gets one tank from round 4, and crates sometimes hold
another vehicle; `vehicles_only` gives one of each. Schemes with vehicles off don't list them.
Each one has its own weapons, cycled with R:

| Vehicle | How it moves |
| --- | --- |
| Tank | Drives over ground and climbs small steps. |
| Helicopter | Flies on fuel: W or Space to climb, arrows or A/D to strafe. |
| Hovercraft | Drives over land and rides the sea, and glides on ice and water. |
| Mech | Walks over rough ground and jumps high (W or Space). |
| Submarine | Launched into the nearest open sea. It moves freely under water (W up, S down) and fires torpedoes. You can't get out while submerged. |
| Drill rig | Tunnels through any wall in its way, or straight down while S is held. Drilling uses fuel. |

**Walking bombs.** The mole bomb (Placed row) marches off along the ground, climbing steps
and hopping over bumps, and goes off when it touches a mole, when its fuse runs out, or when
you press Fire again. The super mole (Super row) walks too; press Fire to launch it into the
air, steer it with Left/Right, and press Fire again to blow it up.

**Movement tools** are in the Movement row. Using one doesn't end your turn, so you can still
fire afterwards. The weapon panel shows each tool's controls with your own keys:

| Tool | How to use it |
| --- | --- |
| Jetpack | Enter lights it, then Up thrusts and Left/Right steer. It stays lit when you land, so Up takes off again; Space (jump), or picking another weapon, switches it off. A fuel gauge shows under your mole. |
| Grappling rope | Aim, then Enter fires the rope. Left/Right swing, Up/Down climb, Space lets go. Press with the swing (strongest at the bottom) to build it up, and climb through the bottom to whip it faster; let go at the top of the swing to fly far. It wraps round corners; swing into a mole to knock it flying. Any weapon fires from the rope (Shift + Up/Down aims there). |
| Bungee | Enter arms it; it catches you when you jump or walk off a ledge. |
| Parachute | Enter opens it while you're falling. Left/Right drift, Space closes it. |

**Loot caches** (the `intermediate`, `pro` and `crazy_crates` schemes). Iron-bound chests wait
at the start: one in every room of a house, keep or bunker, and a rich one on the open ground
between the teams. Each holds a weapon you'd normally see only late in a match (or rare
materials). Walk into one to take it.

**Crafting** (the `intermediate`, `shopper` and `crazy_crates` schemes). Craters, barrels,
mines and wrecks drop materials; walk over them to collect them for your team, and the team bar
shows how many each team carries. K opens the Craft tab. Recipes make what crates don't:

- **Weapon mods** load your team's next shot with a projectile weapon (bazooka, grenade,
  mortar and the like): a cluster tip scatters bomblets, incendiary sets fires, a heavy round
  ignores the wind and hits harder, and a bouncing round bounces on a 3 s fuse. One mod at a
  time; the weapon panel says when one is loaded.
- **Refining** turns common materials into rare ones: stone into crystal, scrap and crystal
  into alloy.
- **Rare recipes**: a railgun, a thunder grenade or a tank call-in, plus first aid, a team
  shield and boons.

The mouse wheel zooms, and dragging with the middle or right button pans; Z re-centres. With
`--debug-carve`, a left click blows a crater.

## Command line

```sh
cargo run --release -p tt-app -- [options]      # the binary is called terraform-tactics
```

| Option | Meaning |
| --- | --- |
| `--seed S` | Match seed (map and everything random). Default 1. |
| `--size small\|medium\|large\|huge` | Map size. Default medium. |
| `--teams N` | Number of teams, 2–8. Default 2. |
| `--scheme ID` | Rules preset (see [Schemes](#schemes)). Default `intermediate`. |
| `--map TYPE` | Map type (see [Maps](#maps-and-themes)). Default: the scheme's, else `wildlands`. |
| `--theme ID` | Visual theme. Default: the scheme's, else `grassland`. |
| `--ai N` | The AI plays the last N teams on this machine. |
| `--ai-level 1-5` | AI difficulty. Default 3. |
| `--modifiers off\|1-3\|ID,ID` | Match modifiers (see [Match modifiers](#match-modifiers)): none, 1–3 rolled from the seed, or these by id. Default off on the command line. |
| `--host ADDR:PORT` | Host an online match (see [Online play](#online-play)). |
| `--host-via-relay ADDR:PORT` | Host an online match through a relay, for when you can't open a port (see [Online play](#online-play)). |
| `--remote N` | With `--host` or `--host-via-relay`: the last N teams join over the network. Default 1. |
| `--join CODE` | Join an online match with the host's lobby code (a `wt:` code joins over WebTransport). In the browser (`?join=…`), join another browser's match with its invite. |
| `--host-browser` | Browser build only (`?host-browser&remote=1`): host other browsers over WebRTC (see [Two browsers, no server](#two-browsers-no-server)). |
| `--replay FILE` | Watch a saved match (see Replays). |
| `--no-vsync` | Uncapped frame rate. |
| `--webgl` | Browser build only (`?webgl`): use WebGL2 even where WebGPU works. |
| `--debug-carve` | Left click carves a crater (testing). |
| `--headless` | Run offscreen and write a screenshot (with `--frames N`, `--out FILE`). |

Examples:

```sh
# Four teams, the last two played by a tough AI, on an arctic cavern map
cargo run --release -p tt-app -- --teams 4 --ai 2 --ai-level 5 --map cavern --theme arctic

# A quick match on a small volcano map with the blast_zone rules
cargo run --release -p tt-app -- --size small --map volcano --scheme blast_zone
```

## Maps and themes

The map type and the theme are independent, so any type works with any theme.

| Map type | What it is |
| --- | --- |
| `wildlands` | The default: a landscape of different landforms (mesas, pinnacles, terraces, dunes, basins with lakes, canyons, arches) over caverns and tunnels, with overhangs, floating islands, hoodoos, ruins and sea stacks. Shaped by the theme. |
| `classic_hills` | Rolling hills over the sea. The only type that honours `cavern`. |
| `multi_island` | Flat-topped islands separated by open water. |
| `cavern` | A closed cave system. |
| `tunnels` | Solid rock bored through by winding tunnels. |
| `floating_platforms` | Slabs hanging in the air over a long drop. |
| `sky_arena` | A few thin, wide platforms high above the void. |
| `canyon` | Two cliffs either side of a chasm, linked by girder bridges. |
| `forts` | Two fortresses facing each other across the sea: keeps of rooms with hatches between floors, towers, battlements, arrow slits and a braced balcony, in the theme's stone (brick, ice or concrete). Each team starts in its own fort. |
| `maze` | A braided maze with thick walls. |
| `ice_shelf` | A slippery ice shelf with crevasses and icebergs. |
| `volcano` | A cone with a lava-filled crater and lava lowlands. |
| `imported` | A hand-drawn map from `content/maps/` (below). |

**Hand-drawn maps.** `--map twin_peaks` plays the shipped hand-drawn map. Pass any id from
`content/maps/` the same way. The map plays at its
own size, pixel for pixel. To add one, draw a PNG and put a RON file with the same name
beside it:

```ron
// content/maps/my_map.ron, with the mask in content/maps/my_map.png
MapDef(
    id: "my_map",
    name: "My Map",
    material_mapping: { "#87ceeb": "air", "#5a8f3c": "soil", "#6b6b6b": "rock", "#2b2b2b": "bedrock" },
    water_level: 0.08,   // sea level, as a fraction of the height (leave out for the default)
    border: [],          // indestructible edges: Left, Right, Top, Bottom
)
```

Every colour in the PNG must be in `material_mapping`. Fully transparent pixels are air.
The materials are `air`, `soil`, `rock`, `bedrock`, `ice`, `snow`, `lava`, `water`, `girder`
and `concrete`. Bedrock can't be destroyed, so use it to hold up anything that should stay put.
The PNG must be between 256 × 128 and 8192 × 2400 pixels. Everyone in an online match needs
the same map files, or the game refuses to start and names the map that differs.

Themes: `grassland`, `desert`, `arctic`, `volcanic`, `urban`, `jungle`, `alien`,
`underwater`. The theme sets the colours and the sky, and biases which weather turns up.

Preview a map without playing:

```sh
cargo run -p tt-mapgen --example preview -- map.png cavern 7 medium
#                                            out    type  seed size  [key=value …]
```

## Match modifiers

Before a match, 1–3 random **modifiers** can change its rules: Moon Base (half gravity),
Glass Jaw (half health), Supply Drop (a crate every turn), Rope Masters (the rope is the
only way to travel), Tinderbox (fire burns the ground itself), Blitz (15-second turns) and
over twenty more, never two that clash. They spin in on slot-machine reels as the match
opens, stay listed in the bottom right, and the pause card says what each one does.

Quick Match rolls one; Custom match has a **Modifiers** picker (Off, or 1–3 random). The
roll comes from the seed, so the same seed gives the same modifiers, and a rematch on the
next seed rolls new ones. Modifiers are files in `content/modifiers/` (a name, a line and a
patch onto the scheme), and the API serves them at `/modifiers`.

## Leaders

In `intermediate`, `pro` and `crazy_crates` each team is dealt a **leader** at the start: its
first mole wears a crown on its name tag, and the team gets the leader's passive for as long
as it lives, plus a special only the leader can use. The cards are shown as the match opens,
and each team's card sits on the team bar (grey once its leader falls).

| Leader | Passive | Special |
| --- | --- | --- |
| Medic | your hurt moles heal 5 HP each turn | Field Surgery: your last fallen mole comes back at 50 HP |
| Sapper | your craters are 25% wider | Satchel Charge: a huge charge |
| Gunner | one more shot a turn with guns | Volley: a long, steady burst |
| Warlord | +10% damage | War Cry: +50% damage for the rest of the turn |
| Scout | your moles run faster and take no fall damage | Blink: teleport anywhere (twice) |
| Juggernaut | the leader has 1.5× health and takes 20% less | Bulwark: half damage for two turns |
| Alchemist | recipes cost one material less | Elixir: heal the team 35 HP (twice) |
| Engineer | girders and bridges are free | Steel Wall: three concrete walls |

Kill the enemy leader and its passive is gone. A scheme's `leaders: (enabled: true, pool:
["medic", "scout"])` picks the deck; the cards are files in `content/leaders/` and the API
serves them at `/leaders`.

## Devices

Some weapons set down gear that stays on the map across turns. Each belongs to your team,
shows a light in your colour, and can be worn down and wrecked by blasts:

- **Sentry Gun:** faces the way you face. At the end of every turn it fires a round at the
  nearest enemy in its cone (about 220 px, 60 degrees either side) with a clear line of fire.
- **Shield Dome:** moles inside its bubble take half of any blast from outside it.
- **Launch Pad:** anyone who walks onto it is flung high the way they face; the landing is
  free.
- **Supply Beacon:** the next crate is certain to drop, and lands on it.
- **Decoy:** enemy homing shots aimed near it lock on to it instead.

While you hold one, or point at one on the map, dotted rings show what each device covers.

## Signature weapons

A few weapons do something other than blow up:

- **Stink Bomb:** a green cloud that drifts with the wind. It poisons every mole it
  touches and stings those inside at the end of each turn, thinning out over three turns.
- **Black Hole:** where it stops, a gravity well drags moles, mines, barrels and shots
  toward it for a few seconds, then collapses with a bang.
- **Pinball:** a steel ball that bounces off the ground at full speed up to six times,
  then goes off on whatever it touches next.
- **Mole Squadron:** a plane drops three mole bombs onto the cursor, and they march off.
- **Laser Sight**, **Quick Walk** and **Double Damage:** boosts for the rest of your turn
  (guns fire dead straight, your mole walks twice as fast, your weapons hit twice as
  hard). Using one doesn't end your turn.

## Living trees

In `intermediate` (4) and `crazy_crates` (6), saplings stand on the map at the start and
grow every second turn, up to full-sized trees about four moles tall. What grows depends on
the theme: leafy trees in grassland and jungle, snowy pines in the arctic, cacti in the
desert, dead trees on volcanic maps, crystal spires on alien worlds and coral underwater.
They're part of the ground: hide behind them, stand on them, blow out the trunk to drop the
crown, or set them alight. Set the number with a scheme's `map: (trees: 0..12)`.

## Set pieces

Generated maps carry a few landmarks to make plays with (any scheme with objects on):

- **Hanging boulders**: a rock slung on a chain under an overhang, an arch or a cave roof.
  Shoot the chain and it drops on whoever is underneath.
- **Dams**: a wall at the edge of a ledge holding back a reservoir: wood in grassland and
  jungle (it burns), ice in the arctic (it melts), brick or concrete elsewhere. Breach it
  and the water floods the ground below.
- **Ammo dumps**: a row of oil barrels. One blast sets off the lot.
- **Geysers and lava vents**: a pit in a low rock rim (geysers in grassland, jungle and
  the arctic; lava vents on volcanic and alien worlds). Every few turns, at a turn's end,
  one erupts and throws whatever stands over it high into the air; a lava vent also burns
  and spills lava down the slope. A vent about to go shows its column and a warning the
  turn before; point at any vent to see how many turns it has left.
- In the arctic, chasms are spanned by **ice bridges**, which fire melts.

## Warp pipes

In `intermediate` (one pair) and `crazy_crates` (two), coloured pipes stand on the map in
pairs. Walk into a pipe's mouth and you pop out of its twin, across the map; a shot fired
into a mouth flies out of the other one at the same speed. Point at a mouth (or stand by
one) to see where it leads. Pipes survive blasts, hanging in the air if the ground goes.
Set the number of pairs with a scheme's `map: (pipes: 0..3)`.

## Weapon draft

In `pro`, or with the Draft Day modifier, the match opens on a **draft**: a board of a dozen
weapons, dealt face up. Teams take turns picking (A B B A …) until each has four; every
card is an extra round of that weapon, and one you take the other team can't have. Move
with the arrows or the mouse and take a card with Enter or a click. Each pick has 12 s;
when it runs out you get the best card left. The match clock waits for the draft. A
scheme's `draft: (enabled: true, picks: 3, poolSize: 10, pickSeconds: 12.0)` sets it up.

## Schemes

A scheme is a full rule set: turn timers, health, wind, gravity, crates, mines, weather,
sudden death, mole selection, vehicles, and per-weapon ammo and damage. The presets are in
`content/schemes/`:

| Scheme | In short |
| --- | --- |
| `beginner` | Long turns, gentle wind, tough moles and plenty of health crates. |
| `intermediate` | Standard rules: 45 s turns, full wind, 100 HP moles, one tank call-in from round 4; three acts and a storm at the end. (Default.) |
| `pro` | 30 s turns, drifting wind, scarce power weapons, few crates; you pick your mole (X). |
| `shopper` | Start with the basics; every other weapon comes from a crate every turn. |
| `crazy_crates` | A crate every turn, lots of traps, and the big weapons are common. |
| `artillery` | Moles cannot move: aim, fire, hope. No movement weapons, no fall damage. |
| `darkside` | Low gravity, no wind, floating arenas over a long drop. |
| `vehicles_only` | Fight from tanks and helicopters; crates bring more vehicles. |
| `survivor` | One tough mole per team, four teams, no health crates, early sudden death. |
| `blast_zone` | Bigger explosions, harder falls and the weather turns hostile. |
| `forts` | Two castles across the sea, one team in each. No rope, jetpack or teleport: bring them down with artillery. |

### Writing your own

Copy a preset to `content/schemes/<id>.ron`, change it, and run with `--scheme <id>`. Fields
you leave out keep their defaults. For example:

```ron
Scheme(
    id: "my_rules",
    name: "My rules",
    description: "Short turns, two-shot turnips, early sudden death.",
    match: (turn_time_s: 25.0, retreat_time_s: 2.0, mole_health: 150.0),
    physics: (wind_range: 0.5, gravity: 1.0),
    crates: (rate: 0.5, trap_chance: 0.05, vehicle_crate_chance: 0.2),
    vehicles: (enabled: true, overrides: { "tank": (health: 200.0, speed: 1.0) }),
    sudden_death: (trigger_turn: 20, mode: HealthTo1, water_rise_px_per_turn: 30.0),
    misc: (mole_select: Manual, friendly_fire: false),
    weapons: {
        "turnip_bomb": (ammo: Limited(2), damage: 50.0),
        "thunder_grenade": (ammo: Limited(1), delay_turns: 3),
        "air_strike": (ammo: Limited(0), crate_probability: 0.1),
    },
)
```

A few useful knobs:
- `match`: `teams`, `moles_per_team`, `mole_health`, `team_health_pool`, `turn_time_s`,
  `retreat_time_s`, `ready_time_s` (hand-over before a turn), `turn_gap_s` (pause between
  turns, default 2 s), `round_time_limit_min`.
- `sudden_death`: `trigger_turn` (0 means only the time limit triggers it), `mode`
  (`WaterRise`, `HealthTo1`, `Doomsday` or `None`), `water_rise_px_per_turn`.
- `misc`: `artillery_mode`, `mole_select` (`Sequential`, `Random` or `Manual`),
  `friendly_fire`.
- `vehicles`: `enabled`, `allowed_kinds`, `fuel_scale`, `persist_between_turns`, and
  `overrides` per vehicle (`health`, `damage_scale`, `fuel_ticks`, `speed`, and `jump` for
  the mech). `crates.vehicle_crate_chance` is the chance a crate holds a vehicle.
- `weapons` overrides per weapon: `ammo` (`Infinite` or `Limited(n)`), `damage`,
  `damage_scale`, `radius_scale`, `delay_turns`, `crate_probability`, `uses_per_turn`,
  `ends_turn`, `power`, `fuse_seconds`, `wind_factor`, `cluster_count`, `homing_strength`.

Weapon ids are the file names in `content/weapons/`. An invalid scheme is rejected at
start-up with a message naming the field. Every player in an online match must have the same
content: the game checks this and refuses a mismatch.

## Settings

`~/.terraform-tactics/settings.ron` holds key bindings, the quick slots (F1–F10) and audio
volumes. Any part you leave out keeps its default, so a file can be as small as:

```ron
(
    bindings: {
        Jump: ["Space", "KeyJ"],
        Fire: ["Enter"],
        WalkLeft: ["ArrowLeft", "KeyA"],
    },
    quick_slots: [Some("bazooka"), Some("grenade"), Some("grapple_rope")],
    audio: (master: 0.8, sfx: 1.0, voice: 0.6, music: 0.5, ambience: 0.4),
    // HUD text size, 1.0 to 2.0 (text never goes below 14 px anyway).
    hud_scale: 1.25,
    // Interface language: "en-US" or "fr" (untranslated text falls back to English).
    language: "en-US",
    // The first-turn tips were finished or turned off.
    tutorial_done: false,
    // How the game looks: "classic", "pixel8" (8-bit), "vector", "flat" or "mono"
    // (one hue), mono's tint, and the quality: Auto (steps down if frames run long and
    // remembers what this machine kept up with), High, Medium (baked terrain relief) or
    // Low (as Medium, the scene drawn at 75% and scaled up; the HUD stays sharp).
    graphics: (style: "classic", mono_tint: "#d9b38c", quality: Auto),
    // Online: ping, input delay and how far behind the host you are, bottom right.
    net_stats: true,
    // Start at the menu, without the title card.
    skip_intro: false,
    // Borderless fullscreen; F11 or Alt+Enter toggles it in the game.
    fullscreen: false,
    // Aim by pointing with the mouse or a pad's right stick; the left button fires.
    pointer_aim: true,
    // Pad rumble, 0.0 (off) to 1.0.
    rumble: 1.0,
    // Screen shake from blasts and heavy landings, 0.0 (off) to 1.0.
    shake: 1.0,
    // Health over each mole: BarAndNumber, Bar or Number.
    health_display: BarAndNumber,
)
```

Action names are `WalkLeft`, `WalkRight`, `AimUp`, `AimDown`, `Fine`, `Jump`, `BackJump`,
`WeaponGrid`, `Category(1)`–`Category(9)`, `QuickSlot(0)`–`QuickSlot(11)`, `PrevWeapon`,
`NextWeapon`, `CycleVariant`, `LastWeapon`, `WeaponWheel`, `Fire`, `Fuse(1)`–`Fuse(5)`, `Cursor`, `ConfirmTarget`,
`ToggleVehicle`, `VehicleUp`, `VehicleDown`, `VehicleLeft`, `VehicleRight`, `CenterCamera`,
`CycleOwnWorms`, `ToggleTrajectory`, `Pause`, `Console`, `Bookmark`, `Chat`, `Emote`, `Craft`, `ZoomIn`,
`ZoomOut`, `MapView`, `Help`. A file that doesn't
parse is reported, and the defaults are used.

## Replays

Every match is saved when it ends (or when you quit) to `~/.terraform-tactics/replays/`. A
replay holds only the inputs, so a whole match is a few KB.

Watch one from **Replays** on the main menu, or with `terraform-tactics --replay FILE`:

| Key | While watching |
| --- | --- |
| `Space` | Pause or resume |
| `ArrowUp` / `ArrowDown` (or `]` / `[`) | Faster or slower (¼× to 8×) |
| `ArrowRight` / `ArrowLeft` | One tick forward or back, while paused |
| `PageDown` / `PageUp` | Jump 30 s forward or back |
| `Home` / `End` | The start or the end |
| `B` | The next F5 bookmark |
| `Esc` | Back to the replay list |

The camera follows the action as in a match; drag or scroll to look around and `Z` to
follow again. A replay saved by another version of the game, or with different content,
won't open, and says why. If playback ever stops matching the recording, a red line says
so. Check a replay without watching it:

```sh
cargo xtask verify-replay ~/.terraform-tactics/replays/match-<time>-seed<seed>.ttrp
```

If two players' games ever disagree (a desync), both states are dumped to
`~/.terraform-tactics/desync/`.

## Online play

Matches go over QUIC. The host prints a **lobby code** (`address:port#fingerprint`), and
clients join with it. The fingerprint pins the host's certificate, so a client only talks to
that host.

```sh
# Host and play: you take team 1, a friend joins as team 2
cargo run --release -p tt-app -- --host 0.0.0.0:7777 --remote 1
#   hosting: join with  terraform-tactics --join 203.0.113.7:7777#9f86d0…

# The friend
cargo run --release -p tt-app -- --join '203.0.113.7:7777#9f86d0…'

# A dedicated host for four remote players (no local player)
cargo run --release -p tt-server -- --listen 0.0.0.0:7777 --teams 4 --scheme pro
```

Hosts also open a **browser endpoint** (WebTransport) on the next port up, and print a
second code for it, `wt:address:port#hash`. Browser players paste it under **Join online**
(or open the page with `?join=wt:…`, writing the `#` as `%23`). Browsers only allow
WebTransport on a page served over `https://` or from `localhost`, so serve the page from
an HTTPS host, or open it on the host machine itself. Native players can join with the
code too: `--join 'wt:…'`. Open both UDP ports (7777 and 7778 above). Hosts behind a relay
don't get a browser endpoint. A host listening on `0.0.0.0` puts this machine's LAN
address in its codes.

### Two browsers, no server

Two players with nothing but a browser can play each other directly over WebRTC: nothing
runs but the web page, which can come from any static host (`cargo xtask web --serve
0.0.0.0:8000` on your LAN works, and plain `http://` is fine).

1. **The host** picks **Multiplayer**, then **Host online**, sets up the match and presses Host. The
   page shows an **invite link**. Press Copy and send it to your friend (chat, email,
   anything).
2. **The friend** opens the link (or pastes it under **Join online**). Their page shows a
   **reply code**. They copy it and send it back.
3. **The host** pastes the reply into the box and presses Connect. The match starts.

If you opened the page as `localhost`, the link points at your friend's own machine: they
open the game at your computer's network address (`http://192.168.x.y:8000/`) and paste
the link under **Join online** instead. With more than one remote team, the host invites
players one at a time. On one network the
browsers find each other directly. Across the internet they use a public STUN server to
get through routers, which works for most home connections but not every one. The host's
tab runs the match, so keep it open and in front. (Details: `docs/adr/0004`.)

Anyone who `--join`s after the match has started watches as a spectator: the game catches
up from the start and then follows live. The host chooses the map, the scheme and the seed. A joining player can let the AI play
their team with `--ai 1`. There's no lobby screen yet; the match starts once everyone has
joined.

When the match ends, the host picks what's next: **R** for a rematch on the same map, or
**Enter** for a new map. Everyone who played comes along on the same connection; joined
players don't press anything, their end screen just waits for the host.

The host's UDP port must be reachable. If you're behind a router, either forward the port
or host through a **relay**: a small server with a public address that passes packets
between the host and the players. The relay can't read or change the match, because
the connection is still encrypted end to end and pinned to the host's certificate.
Relayed lobby codes start with `relay:`, and joining works the same way.

```sh
# On a machine with a public address (UDP port 7700 open)
cargo run --release -p tt-server -- --relay 0.0.0.0:7700

# The host, from behind any router
cargo run --release -p tt-app -- --host-via-relay 198.51.100.4:7700 --remote 1
#   hosting: join with  terraform-tactics --join relay:198.51.100.4:7700#9f86d0…

# A dedicated host can use a relay too
cargo run --release -p tt-server -- --via-relay 198.51.100.4:7700 --teams 4
```

## AI-only matches

`tt-server --headless` plays all-AI matches through the full netcode, much faster than real
time. Use it to watch for problems or to benchmark:

```sh
cargo run --release -p tt-server -- --headless --teams 4 --ai-level 5 --map cavern
cargo run --release -p tt-server -- --headless --teams 8 --latency 100 --jitter 20 --loss 10 \
    --replay match.ttrp     # simulated 200 ms RTT and 1% loss, saved as a replay
```

`--turns N` turns it into a soak test: it plays match after match on the following seeds
until N turns have gone by. It fails on any hang, desync or fixed-point saturation.
`--replay` then saves each match as `FILE.seedS.ttrp`.

```sh
cargo run --release -p tt-server -- --headless --teams 4 --ai-level 5 --turns 1000
```

Its other options are `--seed`, `--size`, `--scheme`, `--ticks N` (a cap per match), `--clients
one|each`, `--content DIR`, `--desync-dir DIR` and `--inject-desync CLIENT@TICK` (for
testing).

For balance work, `--balance N` plays N AI matches in parallel on the scheme's map and writes
a report of which weapons get picked, their damage and kills, and how moles die, to
`target/balance/report.md` (or `--out DIR`); `--modifiers N` rolls N match modifiers per
seed. `cargo xtask balance-report --games N` runs it:

```sh
cargo xtask balance-report --games 64 --scheme intermediate --ai-level 4
```

## HTTP API

`tt-server --api ADDR:PORT` runs the content and lobby API. On its own it serves just the API. Next to
`--listen` or `--via-relay`, it runs beside the match. It prints a token: send it as
`Authorization: Bearer <token>`. `--insecure-local` lets clients on the same machine skip
the token (off by default). The interactive docs are at `/docs` and the spec at
`/openapi.json`. Errors come back as `application/problem+json`.

So far there are `/health`, `/version` and `/catalog`, plus weapons, vehicles, effects,
themes, schemes, teams, modifiers, salvage and recipes (each with a JSON Schema at `/weapons/schema` and so on):
- List and fetch items, and check one with `POST /weapons/validate`.
- Add one with `POST /weapons`, replace it with `PUT /weapons/{id}`, and delete it with
  `DELETE /weapons/{id}`.
- Additions last until the server stops. Add `?persist=true` to write them into
  `content/` too.
- Nothing can change while a match is running.

Maps work too. `POST /maps/generate` takes map parameters and returns an id. Fetch
`/maps/{id}/preview.png` to see the map. `POST /maps/validate` says whether the game
would accept it. `POST /maps/import` takes a hand-drawn map as a multipart form (a `def`
JSON part and a `mask` PNG). Schemes have the same endpoints as weapons. `/replays` lists saved matches (from
`~/.terraform-tactics/replays/`) and serves their files. `POST /replays/verify` takes a
`.ttrp` file and checks that it plays back exactly.

**Lobbies** let the server run matches:
- `POST /lobbies` creates one with team slots, each human or AI. It returns a join code at
  once.
- Players call `POST /lobbies/{id}/join`, then connect with `terraform-tactics --join
  <code>`.
- `POST /lobbies/{id}/start` begins the match once every human has connected. AI slots
  are played on the server.
- `GET /matches/{id}` shows the score. `GET /matches/{id}/events` streams every game event
  as server-sent events.

Ready-made clients are in `clients/`: TypeScript (`clients/ts`, plain `fetch`) and Python
(`clients/python`, standard library only).

```python
import sys; sys.path.insert(0, "clients/python")
from terraform_tactics import Client
api = Client("http://127.0.0.1:7820", "<token>")
print(api.version(), [w["id"] for w in api.list_weapons(category="Air")])
```

```sh
cargo run --release -p tt-server -- --api 127.0.0.1:7820
curl -H "Authorization: Bearer <token>" http://127.0.0.1:7820/version
```

## For contributors

The design, the determinism rules, the crate layout and the agent workflow are all in
[`CLAUDE.md`](CLAUDE.md). `cargo xtask ci` runs the same checks as CI.
