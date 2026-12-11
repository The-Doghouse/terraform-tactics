# Direction

The owner's standing direction for how the game should look, sound and feel. CLAUDE.md says
how the game works; this file says where it's going. Read it before changing anything a
player sees or hears, and add to it, in the same session, whenever the owner gives new
direction (§0, #444).

## The target

**A "remastered" artillery game.** The classic in the genre was flat 2D; its modern remakes
keep the 2D play but read as sculpted, lit and alive. Move every part of the game in that
direction: higher fidelity, more polish, a 2.5D illusion. It is not real 3D (a non-goal,
§1).

**One coherent vibe.** Art, music, sound, animation and effects must agree. Pick a feel and
carry it everywhere:

- Realistic-leaning graphics get organic, orchestral or acoustic music. Never pair them with
  chiptune.
- The 8-bit graphics style gets chiptune, and that is the only place chiptune belongs.
- Animation matches the art. Smooth art moves smoothly, never in stepped pixel-art frames.

**Atmosphere.** The world should feel like a place with weather and air, but stay calm
behind the play. It's background aesthetics: never distracting, never covering the action
or the HUD.

## The look: Painted Diorama (owner's ask, Dec 2026)

The owner asked for a researched, coherent moodboard and for the whole art to follow it. It
is at https://claude.ai/artifact/FQiHnDFcYGq67163Y2guhM. In short: **luminist light on a
hand-painted stage.**

- **One hour per theme, always a low sun.** Long shadows, air you can see, a glowing horizon
  (Bierstadt, Church, Moran). Never noon light.
- **Three planes.** Far: light, cool, grey, hazed into the sky. Middle: the theme's colour as
  silhouettes. Playfield: the darkest darks and the strongest colour.
- **Paint, don't speckle.** Broad strokes and a few big stones (Ghibli backgrounds), never a
  sprinkle of dots or uniform noise.
- **One sun.** The terrain is lit from the sun's side: a warm rim on edges facing it, a cool
  sky-coloured fill on those turned away.
- **A five-colour chord per theme** (sky, far, middle, ground, accent); warm ground against
  cool sky. Palettes are on the moodboard.
- **The sea is a mirror** of the sky and the land above it, rippled, glinting toward the sun
  (Kingdom Two Crowns' water).
- **Simple critters.** Moles stay clean and bold over the busy world (Worms W.M.D's
  contrast), with tinted outlines and a light rim.
- **Real-world light references:** an alpine valley in late afternoon, Sossusvlei dunes at
  sunrise, Jökulsárlón at blue hour, Etna's lava at dusk, Huangshan's layered ridges, a
  mountain lake mirroring a sunset.
- **Music sounds real** in the classic look (#457): a string section, piano, harp, celesta,
  woodwinds and horn in a hall, played with human timing. The melodies have motifs, answers
  and a B section (#454).

## Specifics

- **Terrain:**
  - Reads as a lit slab with rounded edges and sculpted relief, not a flat cut-out (#437).
  - Material detail stands proud: stones, rock blocks, ice facets.
  - Shadows give depth: cast onto the backdrop, darkening caves, under things on the ground.
- **Sprites:**
  - High resolution and drawn at world size (`SPRITE_SCALE`).
  - Shaded as rounded solids with a soft light from above and in front.
  - Contact shadows under them (#438).
- **Moles:**
  - Rigged and animated continuously: gait, breathing, squash and stretch, springs (#442).
  - Never popping between poses, never stepping up a ledge in one frame.
  - Characters with personality (#516): each weapon is held and used its own way, eyes follow
    the action, moles cower from danger, and hurt moles wear a bandage and tremble.
- **Atmosphere:**
  - Depth haze on the parallax layers, a glowing sun and gentle light shafts.
  - Explosions light the terrain by its relief.
  - A light colour grade (#439).
- **Weather motes:**
  - Themed motes drift with the wind: leaves, snow, rain, sand, embers, spores, bubbles.
  - Most sit behind the terrain and are faint (#440).
  - Strong wind turns snow into a blizzard and sand into streaks.
- **Music and sound:**
  - Voiced by the graphics style: orchestral or acoustic for classic and mono, chiptune for
    pixel8, clean synth for vector and flat (#441).
  - Changing the style changes the sound.
  - **Ambience never loops audibly** (owner, Dec 2026: the grassland birdsong was "very
    repetitive, hard to listen to"). Beds are calm, even textures; birds, calls and horns
    come now and then, each different, quiet and from either side (#562).
- **Controls feel like Worms** (owner, Dec 2026):
  - One press of Jump crouches for about half a second, then makes a high parabolic jump
    forward. A second press during the crouch makes a vertical jump instead, steerable a
    little left and right in the air (#477).
  - WASD is the main movement and aim cluster; the arrows still work (#478).
- **Play feels like Worms** (owner, Dec 2026): blasts throw moles in proportion to the hit
  and they bounce and slide (#487); walking, turning and ledges are forgiving (#488); the
  rope wraps corners, fires weapons and knocks moles (#489); walking bombs (#490); charges
  can be taken back, fuse and bounce are team settings (#491). Next: hit-stop on heavy hits
  (#497), rotating girders (#498), rope momentum (#499), two-stage homing, predictable
  clusters and aimed melee (#500), weapon recall and a retreat cue (#501), and an AI that
  uses all of it (#502).
- **Falls are forgiving** (owner, Dec 2026): a jump or a hop down a step never hurts; only
  a real fall (about a third of the screen) does (#561).
- **Maps are elaborate** (owner, Dec 2026): varied silhouettes (#475), caves with back
  walls (#472), arches, islands and ruins. Every map should look different at a glance.
- **Maps are worth exploring** (owner, Dec 2026): "overhangs, caves, high and low
  surfaces, spires, lakes, etc. ... not just two peaks or a rolling hill" (#728). The land
  folds over itself in shelves and lips, caves are systems of chambers with floors that
  open onto the surface (never sealed bubbles), tall spires and sea stacks stand as
  landmarks, and lakes sit in the land's bowls.
- **Make players say "wow"** (owner, Dec 2026): smooth, intuitive controls, weapons that are
  satisfying to use, amazing gameplay; overhaul where it's needed. The plan is the epic
  #536: first feel (moles big enough to read, #510; visible shots, #511; a signature blast
  per weapon, #512; layered sound, #514; mouse and stick aim, #522; moles that act, #516),
  then gameplay depth (turn-end reckoning with chain reactions, #519; terrain that tumbles
  and pours, #520, #521), then modes and reasons to come back (#526 onward).
- **Production quality** (owner, Dec 2026): the game must read as if a premier studio made
  it, with an extremely smooth interaction surface. The owner listed: knockback in line
  with the classic's look and feel, and falls that hurt only when they look like they
  should (#574); using items intuitive at a glance (#575); moles solid to each other
  (#573); a health bar over every mole, not just a number (#572); better graphics, deeper
  parallax (#576) and more decoration (#577); a studio-grade HUD (#579); no judder anywhere
  (#578); menus that fit a laptop screen (#571, #556). The owner saw placeholder moles
  because the atlas was stale, so the game now rebuilds stale art itself (#570). Epic #580.
- **Responsive, no shortcuts** (owner, Dec 2026): every interaction answers at once with a
  realistic sound and a visual highlight (selecting a gun sounds like one, #586); high FPS
  (#587); a proper follow camera (#585); and nothing faked: a mole thrown into the side of
  the map flies on and drowns where it lands in the sea, it doesn't "drown" at the edge
  (#584). "This is from a premier game studio, and needs to be a smash hit."
- **Rig and animate everything; craft** (owner, Dec 2026): the inventory slides open like a
  pane; moles and vehicles fully rigged; screen shake and effects with weight; and a full
  crafting system with material drops (#588 onward).
- **Gadgets look made** (owner, Dec 2026): "some graphics are currently really bad (the
  proximity mine, the dud notification): far too big, don't sit on terrain well." In a
  premier game things rotate and respond to physics: everything lying in the world is drawn
  at its physical size, lies along the ground and tumbles when thrown; a mine has a
  flashing light, dynamite an animated fuse, the jetpack flames (#600). Notifications are
  small and placed, never a big floating word.
- **Studio level, everywhere** (owner, Dec 2026): soundtracks (#650), sound effects (#651)
  and image quality (#652) all at a studio level. Every match has a length that counts down
  to sudden death, and the player sees it (#647). Maps are studio quality: no rough,
  jagged generation (stair-steps, rectangular caves, sheer walls at the edges), but varied
  land (hills, overhangs, good caves, spires, islands), theme-based and decorated (#648).
  Structures on the land (castles, mine shafts, igloos, by theme) with interiors hidden
  until a mole goes in, as in Worms W.M.D (#649).
- **Moles read at a glance** (#510): play zoom puts a mole at about 6% of the screen's
  height, with a thin outline in its team's colour.
- **Readability is never traded away** (pillar 6, §11.4). Team colour plus glyph, 14 px
  text and a legible HUD hold in every style. Nameplates and markers stay on top.

## Don't

- Build instant replays or kill cams of shots. The owner: nobody cares, never (Dec 2026).
- Mix eras or vibes: chiptune with painted art, pixel frames with high-resolution art, a
  flat HUD skin on a lit world.
- Make atmosphere compete with the play: no bright, fast or dense foreground effects, and
  nothing in front of the moles that hides them.
- Bake a recognisable sound (a chirp, a call, a horn) into a loop: anything a listener can
  pick out must vary each time (#562).
- Let a presentation change touch the simulation (§3). Weather motes, rigs, springs and
  music are presentation, so they use the presentation RNG and never enter the hash.

## Reviewing the look and sound

Look at the game before and after every visual change; descriptions aren't enough.

- `cargo test -p tt-app --bin terraform-tactics pause_card_and_end_screen_render_offscreen`
  writes `target/screenshots/play.png` (a match at play zoom with no overlay), `pause.png`
  and `end.png`.
- `cargo run -p tt-render --example style_matrix` writes every style × theme.
  `--example terrain_showcase` writes close-ups of the terrain.
- `cargo run -p tt-render --example mole_motion` writes a contact sheet of a mole walking,
  jumping, landing and aiming: check that its motion is smooth.
- `cargo run -p tt-render --example vehicle_motion` and `--example gadget_gallery` write
  every vehicle in motion and the gadgets (mines, charges, the jetpack, thrown rounds).
- `cargo run -p tt-render --example map_gallery -- wildlands 2` renders whole generated maps
  for every theme in the engine (`map-<type>-<theme>-<seed>.png`, #471).
- `cargo run -p tt-render --example weather_gallery` writes every theme's weather motes,
  rain, a blizzard and a sandstorm.
- `every_menu_screen_renders_offscreen` writes the menus.
- `cargo run --release -p tt-audio --example music_wav -- DIR` renders the music to WAV in
  every voicing (`<track>-orchestral.wav`, `-chip`, `-synth`).
- The browser build (`cargo xtask web --serve`) runs the real game; drive it with headless
  Chrome for screenshots of motion.

## Open work against this direction

The first pass is done: terrain relief (#437), high-resolution sprites (#438), atmosphere
(#439), weather motes (#440), sound by style (#441) and the rig (#442). Before starting,
check the tracker for anything newer labelled `phase:8`. When the owner asks for more in
this direction, open issues for it and list them here.

The Painted Diorama overhaul: painterly terrain (#459), luminist sky and backdrop (#460),
the sea as a mirror (#461), theme palettes (#462), the HUD in warm ink (#463).

December 2026, the owner's playtest report:
- Nothing may stall a turn: a shot that never goes off (the carpet bomb's resting bombs)
  was game-breaking (#660).
- Moles must always animate properly; they started some matches flashing red (#661).
- Air strikes come from a plane that flies over and drops its load, as in the genre's
  classics; their payloads drift with the wind only as much as their weight allows, and a
  carpet bomb looks like a carpet (#662).
- Generated terrain must be cohesive and varied like the classics: one readable landmass or
  a few islands with hills, cliffs, overhangs and caves, not a spaghetti of tunnels (#663).

8 December 2026, the owner's second report:
- An online rematch must work for both players: the host starts it, the joiner follows (#668).
- Digging tools dig over time, as in the classics, not in one carve (#669).
- Grass must never shimmer or flicker as the view moves (#670).
- The music should be dramatic and martial, not childish or cute: minor keys, low strings,
  horns, war drums (#671).
- Driving a vehicle into the side of the map must not kill it (#672).
- The style should lean warlike, not toylike (#673): grittier, weathered, military.
  Every theme now has a muted, weathered palette; meadows are scrub and wire rather than
  flowerbeds; smoke is soot.
- Terrain is still too boring, and maps must be rerollable with a new seed (#674).
- Air and napalm strikes were too fast (#675).

8 December 2026, the owner's third note: **depth**. "Overall the game is lacking depth.
Needs more variety, chaos, replayability. Give players a reason to pursue multiple
strategies." The assessment (`docs/depth-roadmap.md`) found about 60 weapons, 12 map types,
8 themes, 6 vehicles and 14 events adding up to roughly one strategy: free blasts at least
as good as limited ones, free mobility, events off by default, identical teams, crafting
that only mints ammo, and nothing that persists. The pillars:
- **Every weapon is a verb**, with a job the bazooka can't do and an answer (#688, #524).
- **Ground worth fighting for**: mobility costs, places pay (#694, #696, #526, #530).
- **A battlefield that reacts**: elements and materials combine by visible rules (#689).
- **An economy of tradeoffs**: scarce, contested salvage and power turns (#693, #692).
- **No two matches alike**: doctrines, modifiers, escalation, a deal of battles, a run
  mode and a record (#687, #691, #532, #695, #690, #697, #533, #535).
Measure first (#525); every new system keeps a visible tell (pillar 6) and never stalls a turn.

9 December 2026, the owner's fourth note: **deckbuilding and living ground**. "I want some
deckbuilding mechanics … a leader worm has its own special (attack, weapon, health, revive,
etc) and at the start of the game, each player randomly gets one leader. Or players take
turns drafting their starting weapons … maybe also more dynamic terrain, things like pipes
that let you teleport between them, maybe tree growth over time."
- **Leaders** (#715): each team is dealt a leader mole at random: a passive while it lives
  and a special played once. It's the mole to protect and the one to hunt. It takes the
  place of #691's picked doctrines.
- **The draft** (#716): before the first turn, teams pick their starting weapons in turns
  from a dealt pool, in snake order; denying a card is a decision.
- **Warp pipes** (#717): linked pipes carry moles (and shells) across the map.
- **Living trees** (#718): saplings grow through the match into cover that burns and falls.
Every one of these is dealt or grown in the sim from the match seed, so it goes through
lockstep and replays with no special path, and each gets a visible tell.

10 December 2026, the owner's fifth note: **one feeling, and maps that feel epic**. "The
project is feeling a bit directionless as far as aesthetics are concerned, and it's
impacting art and map generation. I just played Worms W.M.D and the map generation there is
very nice: lots of vertical variation, epic feeling. The art style of the current moles is
also a bit too childish; maybe they should be wearing bulletproof vests or something to look
a bit more on theme. The whole feeling of the game should be united around chaotic, kind of
goofy, but also kind of epic. Map generation is especially important and really needs to be
addressed so it feels chunky and substantial and large compared to the moles."

**The north star: chaotic, goofy, epic.** Every choice is checked against all three:
- **Epic** is scale and weight. The land towers over the moles: cliffs many moles high,
  overhangs you can shelter a squad under, landmasses that fill the frame from the sea to
  near the top of the sky. Blasts, music and camera moves have mass.
- **Goofy** is the characters, not the world. Moles are earnest little soldiers in kit too
  big for them, with big expressions and slapstick reactions; the world around them is
  played straight.
- **Chaotic** is what the battlefield does: chain reactions, falling rock, fire, pouring
  sand, things that break and keep moving.

What that means for each part:
- **Maps (first priority, #738):** chunky, substantial land that dwarfs the moles. Big
  silhouettes with real vertical drama (tall towers and mesas, deep valleys, sheer cliffs,
  huge overhangs and arches), land filling most of the map's height, and few thin or tiny
  pieces (no flimsy floating crumbs, no hairline bridges unless built). Every map reads
  as a place at a glance, the way W.M.D's do. The current maps are two low lumps in a lot of
  sky; that's the thing to fix.
- **Moles (#739):** less childish, more soldier: tactical vests or flak jackets, webbing,
  pouches, goggles or a scuffed helmet, in the team's colour, still round and readable, still
  expressive. Kit that looks issued, not cute.
- **Everything else** follows the same chord: weathered military kit over a dramatic,
  painted world (#673), martial music (#671), blasts with weight (#512).

Don't: make the world cute (pastel props, toy flowers), make maps flat or fiddly, or make
moles small to make the land look big (they stay readable, #510; the land gets bigger).

**The kit** (December 2026 coherence pass: #746 ordnance and icons, #749 vehicles, #752
crates, #747 the logotype and menu plates). Anything made by people in the world is issued
kit, painted from one palette (`xtask/src/assets/art.rs`):
- **Olive drab** (`OD`, `0x6e7444`) for weapons, ammo crates and armour; **field grey**
  (`FIELD`) for aircraft and walkers; **navy grey** (`NAVY`) for anything that floats;
  **worn engineering yellow** (`ENG`) with hazard stripes for engineering kit; gunmetal
  and brass for guns and rounds.
- **Stencil paint** (`STENCIL`, a cream) for markings: chevrons, hull numbers, bands,
  crate glyphs. **Muted reds** only where the real thing is red (oil drums, medical
  crosses, anti-fouling, dynamite).
- Matte, lit from above, **mud low down**, panel lines and rivets; glass is dark and
  tinted with one cool glint, never toy blue.
- Silhouettes stay simple and readable; the goofy is in the moles and the joke weapons
  (a turnip, a mole with a bomb), painted straight.
- The brand is the **stencilled logotype** in warm orange (`splash/logo`), and the menus
  are stamped plates with rivets and a hazard band on the main call to action.

Don't: candy colours (lime, pink, purple, sky blue) on kit; glossy white highlights on
rounds; a new weapon icon that falls back to the plain disc
(`no_listed_weapon_shows_the_fallback_badge` fails).

10 December 2026, the owner's sixth note: **not walkable end to end** (#743). "The map
doesn't need to be fully walkable (it actually shouldn't be). Movement items, helicopters,
etc. should be needed to navigate the full map." Islands, high ground and the far side of a
chasm are rope, jetpack, teleport and helicopter territory; bridges are the exception.
Moles start spread over every area, never herded into one walkable pocket, but never
sealed in where no tool reaches them.
