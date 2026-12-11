//! Entities and particles (CLAUDE.md §10.2 steps 5–6, §10.3).
//!
//! - [`SceneSnapshot`]: plain data captured from `World` once per sim tick. The renderer
//!   interpolates between the previous and current snapshot by `alpha` (§4.1), so it never
//!   reads sim state mid-frame and owns zero game logic.
//! - [`Scene`]: per-entity animation clocks, a **presentation RNG** (never part of the hash,
//!   §3.3), particle spawning from `SimEvent`s, and the GPU side: one instance buffer and one
//!   draw per sprite layer, plus a compute-integrated particle pool.
//!
//! Worm animation: idle (blinking), walk (driven by distance walked), jump/fall (by vertical
//! velocity), aim (crosshair at the predicted aim), hurt (flash after `Damaged`) and death
//! (gravestone).

use crate::atlas::{GpuAtlas, SpriteRegion};
use crate::gpu::Gpu;
use crate::rig::{Hold, PoseKind, Reaction};
use crate::style::GraphicsStyle;
use bytemuck::{Pod, Zeroable};
use glam::Vec2;
use std::collections::BTreeMap;
use tt_content::Content;
use tt_proto::{ProjectileId, SimEvent, WormId};
use tt_sim::worm::MovementMode;
use tt_sim::World;

/// A fixed-point sim value as an `f32`, for presentation only (never back into the sim).
pub fn to_f32(v: tt_fixed::Fx) -> f32 {
    v.raw() as f32 / 4_294_967_296.0
}

fn v2(v: tt_fixed::Vec2Fx) -> Vec2 {
    Vec2::new(to_f32(v.x), to_f32(v.y))
}

/// Colour-blind-safe team colours (Okabe–Ito, §11.4), as **sRGB** values: right for the HUD,
/// which works in sRGB. World sprites tint in linear light; use [`team_color_linear`].
pub const TEAM_COLORS: [[f32; 3]; 8] = [
    [0.90, 0.62, 0.00], // orange
    [0.34, 0.71, 0.91], // sky blue
    [0.00, 0.62, 0.45], // bluish green
    [0.94, 0.89, 0.26], // yellow
    [0.00, 0.45, 0.70], // blue
    [0.84, 0.37, 0.00], // vermillion
    [0.80, 0.47, 0.65], // reddish purple
    [0.85, 0.85, 0.85], // light grey
];

/// Team brightness steps for the mono style (#125, §10.5): sRGB greys evenly spaced in
/// perceived lightness, L* 100 down to 40.5 (8.5 apart), so teams differ by brightness, never
/// hue. The darkest still has 3:1 contrast on the nameplate plate. The glyph stays the primary
/// identity (§11.4).
pub const MONO_TEAM_LEVELS: [f32; 8] = [1.000, 0.904, 0.810, 0.719, 0.629, 0.541, 0.456, 0.374];

/// Team colour `palette` in sRGB for `style`: the Okabe–Ito colour, or a mono brightness step.
pub fn team_color(palette: u8, style: GraphicsStyle) -> [f32; 3] {
    let i = palette as usize % TEAM_COLORS.len();
    match style {
        GraphicsStyle::Mono { .. } => [MONO_TEAM_LEVELS[i]; 3],
        _ => TEAM_COLORS[i],
    }
}

/// Team colour `palette` in linear light for `style`, for tinting world sprites so they
/// match the HUD.
pub fn team_color_linear(palette: u8, style: GraphicsStyle) -> [f32; 3] {
    let lin = |c: f32| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let c = team_color(palette, style);
    [lin(c[0]), lin(c[1]), lin(c[2])]
}

/// Sprites drawn along their flight path (long, pointed things); the rest spin as they
/// tumble. Their art faces +x.
pub fn faces_velocity(sprite: &str) -> bool {
    const POINTED: &[&str] = &[
        "rocket", "homing", "drill", "arrow", "shell", "airbomb", "napalm", "meteor",
    ];
    POINTED.iter().any(|k| sprite.contains(k))
}

/// One vehicle as the renderer sees it (§9.2).
#[derive(Clone, Debug, PartialEq)]
pub struct VehSnap {
    /// Identity (for interpolation).
    pub id: tt_proto::VehicleId,
    /// Centre, world px.
    pub pos: Vec2,
    /// Collision radius, px.
    pub radius: f32,
    /// −1 or +1.
    pub facing: f32,
    /// Atlas region of its kind.
    pub sprite: String,
    /// Fuel left and its kind's full tank, ticks (`fuel_max` 0 = needs no fuel; #271).
    pub fuel: f32,
    /// Full tank, ticks.
    pub fuel_max: f32,
    /// Who rides it.
    pub rider: Option<WormId>,
    /// Velocity, px/tick (#589).
    pub vel: Vec2,
    /// On the ground.
    pub grounded: bool,
    /// The slope under it when on the ground, radians (+ clockwise), as `ground_tilt`.
    pub tilt: Option<f32>,
    /// Health over its kind's full health, 0–1 (damage smoke and sparks).
    pub health: f32,
}

/// How tall a vehicle sprite's frame draws over its hull's diameter (#537). Like a mole,
/// which draws well past its 5 px collision disk, a vehicle draws bigger than its hull so
/// a tank reads about 1.6 moles tall; the frame's padding and turret take the rest.
pub const VEHICLE_ART: f32 = 1.7;

/// The size a vehicle sprite is drawn at (#271, #537): scaled uniformly so its frame is
/// [`VEHICLE_ART`] times the hull's diameter tall. Sprites pivot at their base, so it stands
/// on the hull's bottom.
pub fn vehicle_draw_size(sprite: Vec2, radius: f32) -> Vec2 {
    if sprite.y <= 0.0 {
        return sprite;
    }
    sprite * (VEHICLE_ART * 2.0 * radius / sprite.y)
}

/// A mole's team outline (#510): each part's silhouette (`parts`, already tinted the team's
/// colour) shifted [`OUTLINE_PX`] in eight directions, drawn as a solid silhouette (negative
/// alpha in `sprite.wgsl`) behind the mole's own parts.
fn team_outline(parts: &[SpriteInstance], alpha: f32) -> Vec<SpriteInstance> {
    OUTLINE_DIRS
        .iter()
        .flat_map(|d| {
            parts.iter().map(move |p| {
                let mut s = *p;
                s.pos[0] += d[0] * OUTLINE_PX;
                s.pos[1] += d[1] * OUTLINE_PX;
                s.tint[3] = -alpha.abs();
                s
            })
        })
        .collect()
}

/// A donor card crate's label (#567).
pub const DONOR_LABEL: &str = "Donor card";

/// One worm as the renderer sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct WormSnap {
    /// Identity (for interpolation and animation state).
    pub id: WormId,
    /// Collision-disk centre, world px.
    pub pos: Vec2,
    /// Velocity, px/tick.
    pub vel: Vec2,
    /// −1 or +1.
    pub facing: f32,
    /// Movement mode.
    pub mode: MovementMode,
    /// Aim, degrees (+up).
    pub aim_deg: f32,
    /// Team palette index.
    pub palette: u8,
    /// Hit points.
    pub health: f32,
    /// Frozen (skipping turns).
    pub frozen: bool,
    /// Poisoned.
    pub poisoned: bool,
    /// Under a team shield (#363).
    pub shielded: bool,
    /// Rope or bungee pivots, world px, oldest first, while hanging on one (empty when not).
    pub rope: Vec<Vec2>,
    /// Display name (from team content, #259); empty = the HUD's fallback.
    pub name: String,
    /// For a dead worm, the ground its gravestone rests on (#344): the top of the first solid
    /// pixel below its feet in its column, world y. `None` when the column is open down to
    /// the sea or the map bottom, so the grave falls away.
    pub grave_floor: Option<f32>,
    /// Crouching before a jump (#477): 0 when not, rising towards 1 as the leap nears.
    pub crouch: f32,
    /// Thrown by a blast and not yet at rest (#487): it tumbles.
    pub flung: bool,
    /// Wearing a lit jetpack (#600), flying or parked: drawn on its back, with flames.
    pub jetpack: bool,
    /// Its health ran out and it waits for the Reckoning (#519, #567): x-eyed, fizzing.
    pub doomed: bool,
    /// It leads its team (#715): it wears a crown over its marker.
    pub leader: bool,
}

/// One flame as the renderer sees it (#551).
#[derive(Clone, Debug, PartialEq)]
pub struct FireSnap {
    /// Centre, world px.
    pub pos: Vec2,
    /// How much burn it has left, 1 when lit, 0 when it goes out.
    pub burn: f32,
    /// Stuck where it landed (else still falling).
    pub stuck: bool,
    /// Its arena slot, to pick and stagger its animation.
    pub seed: u32,
}

/// A lit flame's size over its art's (#551).
pub const FLAME_SCALE: f32 = 0.43;

/// How a flame draws at `time` (#551): its flipbook, HDR tint and size scale. Flickering
/// in size and brightness, and guttering (smaller, redder, dimmer) over its last third.
/// Without the flame art it falls back to a hot pellet.
pub fn flame_look(f: &FireSnap, time: f32, art: bool) -> (&'static str, [f32; 4], Vec2) {
    let phase = time * 19.0 + f.seed as f32 * 1.7;
    let flick = 1.0 + 0.12 * phase.sin() + 0.08 * (phase * 2.3 + 1.0).sin();
    let alive = {
        let u = (f.burn / 0.35).clamp(0.0, 1.0);
        u * u * (3.0 - 2.0 * u)
    };
    let falling = if f.stuck { 1.0 } else { 0.7 };
    if !art {
        let k = 1.8 * flick * (0.5 + 0.5 * alive);
        return (
            "proj/pellet",
            [3.5 * flick, 1.5 * flick, 0.35, 1.0],
            Vec2::new(k, k * 1.3),
        );
    }
    let book = ["fx/flame", "fx/flame1", "fx/flame2"][f.seed as usize % 3];
    // The art is 28 px tall; a lit flame stands about 12, a little under a mole.
    let k = FLAME_SCALE * (0.45 + 0.55 * alive) * falling;
    // Just past 1 at the hot root, so only that blooms; the body keeps its orange.
    let tint = [
        1.2 * flick,
        (0.7 + 0.3 * alive) * flick,
        (0.45 + 0.25 * alive) * flick,
        0.6 + 0.4 * alive,
    ];
    (book, tint, Vec2::new(k * (0.95 + 0.1 * flick), k * flick))
}

/// One projectile as the renderer sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjSnap {
    /// Identity.
    pub id: ProjectileId,
    /// Position, world px.
    pub pos: Vec2,
    /// Velocity, px/tick.
    pub vel: Vec2,
    /// Sprite region name.
    pub sprite: String,
    /// Leaves a trail.
    pub trail: bool,
    /// The trail burns (sparks rather than smoke): content `trail: Some("fire" | "spark")`.
    pub fiery: bool,
    /// Not in flight: a placed charge, or one resting or stuck with its fuse burning.
    pub waiting: bool,
    /// Seconds left on its fuse, if it has one (#261: shown above it).
    pub fuse_left: Option<f32>,
    /// A walking bomb (#490): its direction (−1 or 1) and whether it is in steered flight.
    /// It faces its way and waddles instead of spinning.
    pub walker: Option<(f32, bool)>,
    /// At rest on the ground: the slope it lies along, radians (+ clockwise), so it's drawn
    /// lying on the terrain rather than floating level (#600).
    pub tilt: Option<f32>,
}

/// A mine or barrel as the renderer sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjSnap {
    /// Identity.
    pub id: tt_proto::ObjectId,
    /// A mine (else a barrel).
    pub mine: bool,
    /// Centre, world px.
    pub pos: Vec2,
    /// Fuse burning (blink).
    pub triggered: bool,
    /// Dud mine (drawn dim).
    pub dud: bool,
    /// Velocity, world px per tick: it tumbles while flying (#600).
    pub vel: Vec2,
    /// At rest: the slope of the ground under it, radians (+ clockwise) (#600).
    pub tilt: Option<f32>,
    /// What it is (mines, barrels and the devices of #692).
    pub kind: tt_content::weapon::EntityKind,
    /// A device's owning team's palette.
    pub palette: Option<u8>,
    /// The way a device faces, -1 or +1.
    pub facing: i8,
    /// A device's health left, 0 to 1.
    pub health: f32,
}

/// A map object's sprite.
pub fn object_region(kind: tt_content::weapon::EntityKind) -> &'static str {
    use tt_content::weapon::EntityKind as K;
    match kind {
        K::Mine => "obj/mine",
        K::Barrel => "obj/barrel",
        K::Sentry => "obj/sentry",
        K::Dome => "obj/dome",
        K::LaunchPad => "obj/pad",
        K::Beacon => "obj/beacon",
        K::Decoy => "obj/decoy",
    }
}

/// A crate as the renderer sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct CrateSnap {
    /// Identity.
    pub id: tt_proto::CrateId,
    /// Centre, world px.
    pub pos: Vec2,
    /// Sprite region (`crate/weapon`, `crate/health`, `crate/utility`, `crate/cache` for a
    /// loot cache; traps look like weapon crates).
    pub sprite: &'static str,
    /// Still under its parachute.
    pub parachute: bool,
    /// What's inside, while a crate spy is on this turn (#363): "Bazooka", "+25 HP",
    /// "Trap!". `None` otherwise.
    pub spied: Option<String>,
}

/// A salvage drop (ADR 0005) as the renderer sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct DropSnap {
    /// Identity.
    pub id: tt_proto::DropId,
    /// Centre, world px.
    pub pos: Vec2,
    /// Velocity, px/tick (it tumbles while flying).
    pub vel: Vec2,
    /// Lying on the ground.
    pub resting: bool,
    /// Its kind's sprite (`salvage/<id>`).
    pub sprite: String,
    /// How many (a stack of more than one shows a second piece).
    pub count: u8,
}

/// The controlled worm and its aim limits (for the crosshair).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveSnap {
    /// The worm.
    pub worm: WormId,
    /// An angle-aimed weapon is selected and the worm may still aim (show the crosshair
    /// and the aim readout).
    pub aiming: bool,
    /// It's this worm's turn to act (Aim or Charge): the "it's you" marker shows (#250).
    pub can_act: bool,
    /// Aim range, degrees.
    pub aim_range: (f32, f32),
}

/// How far out the crosshair sits from the worm, world px (#256: far enough that a fine
/// step of aim visibly moves it).
pub const AIM_LINE_PX: f32 = 90.0;

/// The aim line's dots from `pos` along `dir`: `(centre, size px, tint)` (#256). Plain
/// white dots out to the crosshair; while charging (`charge` in `0..=1`), denser dots that
/// grow and run yellow to red fill the line up to the charge, a tapered power wedge.
pub fn aim_dots(pos: Vec2, dir: Vec2, charge: Option<f32>) -> Vec<(Vec2, f32, [f32; 4])> {
    let charge = charge.map(|c| c.clamp(0.0, 1.0));
    let step = if charge.is_some() { 3.0 } else { 7.0 };
    let mut out = Vec::new();
    let mut d = 12.0;
    while d < AIM_LINE_PX - 8.0 {
        let t = d / AIM_LINE_PX;
        let dot = match charge {
            // HDR: the wedge glows a little under bloom.
            Some(c) if t <= c => (2.0 + 5.0 * t, [3.0, 1.6 - 1.3 * t, 0.2, 1.0]),
            _ => (2.0, [1.0, 1.0, 1.0, 0.85]),
        };
        out.push((pos + dir * d, dot.0, dot.1));
        d += step;
    }
    out
}

/// Everything drawn for one sim tick.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneSnapshot {
    /// Sim tick.
    pub tick: u64,
    /// Worms in arena order.
    pub worms: Vec<WormSnap>,
    /// Projectiles in arena order.
    pub projectiles: Vec<ProjSnap>,
    /// Mines and barrels in arena order.
    pub objects: Vec<ObjSnap>,
    /// Warp pipes (#717): each pair's mouths (ground under the mouth, facing).
    pub pipes: Vec<[(Vec2, i8); 2]>,
    /// Geysers and lava vents (#730): mouth, lava, and turn ends until it erupts (1: at
    /// the end of this turn).
    pub vents: Vec<(Vec2, bool, u8)>,
    /// Gas clouds (#524): centre, reach (px) and how much of its life is left (0–1).
    pub clouds: Vec<(Vec2, f32, f32)>,
    /// Gravity wells (#524): centre, reach (px) and how much of its pull is left (0–1).
    pub wells: Vec<(Vec2, f32, f32)>,
    /// A laser sight is on this turn (#524).
    pub laser: bool,
    /// The device (#692) the turn's weapon would set down, if it is one.
    pub held_device: Option<tt_content::weapon::EntityKind>,
    /// Moles inside a warp pipe (#717): not drawn until they come out.
    pub piped: Vec<WormId>,
    /// Vehicles in arena order.
    pub vehicles: Vec<VehSnap>,
    /// Object collision radius, px.
    pub object_radius: f32,
    /// Crates in arena order.
    pub crates: Vec<CrateSnap>,
    /// Salvage drops in arena order (ADR 0005).
    pub drops: Vec<DropSnap>,
    /// Burning flames (arena order).
    pub fires: Vec<FireSnap>,
    /// Crate collision radius, px.
    pub crate_radius: f32,
    /// The controlled worm, if any.
    pub active: Option<ActiveSnap>,
    /// Collision radius of worms, px.
    pub worm_radius: f32,
    /// Wind strength, −1..1 (for smoke drift and the HUD).
    pub wind: f32,
    /// Largest wind the scheme allows (HUD "extreme" colour).
    pub wind_range: f32,
    /// Teams in id order.
    pub teams: Vec<TeamSnap>,
    /// Turn state for the HUD.
    pub turn: TurnSnap,
    /// Telegraphed environmental event: banner name and turns until it starts (§8.3).
    pub env_incoming: Option<(String, u32)>,
    /// Names of running environmental events.
    pub env_active: Vec<String>,
    /// Weather haze over the scene (fog, sandstorm): linear colour and opacity `0..=1`.
    pub env_haze: Option<([f32; 3], f32)>,
    /// Sea level, world y, if the map has one (graves sink into it, #344).
    pub sea_y: Option<f32>,
    /// Where something went into lava this tick (#515): the surface point and how heavy a
    /// splash, 0–1.
    pub lava_dips: Vec<(Vec2, f32)>,
    /// Running weather the motes show instead of the theme's (#440): rain, snow or sand.
    pub weather: Option<crate::motes::MoteKind>,
}

/// One team for the HUD.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TeamSnap {
    /// Palette index (colour + glyph).
    pub palette: u8,
    /// Sum of living worms' health.
    pub health: f32,
    /// Still in the game.
    pub alive: bool,
    /// Display name (from team content, #259); empty = "Team N".
    pub name: String,
    /// What its moles wear (#518): a `hat/<id>` region ([`hat_region`]), or none.
    pub hat: Option<&'static str>,
    /// Crafting materials in its pouch (#693), shown on the team bar; 0 without crafting.
    pub salvage: u32,
    /// The team's leader card (#715), if leaders are on.
    pub leader: Option<LeaderSnap>,
}

/// A team's leader card as the HUD shows it (#715).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LeaderSnap {
    /// The card's name ("Medic").
    pub name: String,
    /// Its icon region.
    pub icon: String,
    /// The passive, one line.
    pub line: String,
    /// The special, one line.
    pub special: String,
    /// The leader still lives (its passive holds).
    pub alive: bool,
}

/// Put `hat` on a posed mole (#518): on the head (where the eyes pivot), turned with it,
/// over the eyes, bandage and mouth and under the near foot and paw.
fn head_wear(parts: &mut Vec<crate::rig::Part>, hat: &'static str) {
    let on_head = |n: &str| {
        n.starts_with("mole/eyes") || matches!(n, "mole/pupils" | "mole/bandage" | "mole/mouth")
    };
    let Some(eyes) = parts.iter().find(|p| p.name.starts_with("mole/eyes")) else {
        return;
    };
    let wear = crate::rig::Part {
        name: hat,
        shade: 1.0,
        ..*eyes
    };
    let after = parts
        .iter()
        .rposition(|p| on_head(p.name))
        .map_or(0, |i| i + 1);
    parts.insert(after, wear);
}

/// How far a hat rises above the head, world px (#518): the team marker and the nameplate
/// sit that much higher so they never cover it.
pub fn hat_lift(region: &str) -> f32 {
    match region {
        "hat/toque" | "hat/antenna" => 9.0,
        "hat/top_hat" | "hat/horns" => 8.0,
        "hat/crown" => 6.0,
        "hat/tricorn" | "hat/beanie" | "hat/cowboy" => 4.0,
        "hat/helmet" | "hat/space_helmet" | "hat/army" => 3.0,
        _ => 0.0,
    }
}

impl SceneSnapshot {
    /// How far the hat of the team with `palette` rises above its moles' heads ([`hat_lift`]).
    pub fn hat_lift_of(&self, palette: u8) -> f32 {
        self.teams
            .iter()
            .find(|t| t.palette == palette)
            .and_then(|t| t.hat)
            .map_or(0.0, hat_lift)
    }
}

/// The atlas region for team content's hat id (#518), if it's one the atlas draws.
pub fn hat_region(id: &str) -> Option<&'static str> {
    const HATS: [(&str, &str); 12] = [
        ("antenna", "hat/antenna"),
        ("army", "hat/army"),
        ("beanie", "hat/beanie"),
        ("cowboy", "hat/cowboy"),
        ("crown", "hat/crown"),
        ("headband", "hat/headband"),
        ("helmet", "hat/helmet"),
        ("horns", "hat/horns"),
        ("space_helmet", "hat/space_helmet"),
        ("toque", "hat/toque"),
        ("top_hat", "hat/top_hat"),
        ("tricorn", "hat/tricorn"),
    ];
    HATS.iter().find(|(k, _)| *k == id).map(|(_, r)| *r)
}

/// How the selected weapon is used: picks the weapon panel's control hint (#255).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AimHint {
    /// No weapon.
    #[default]
    None,
    /// Aim, then hold Fire to charge and release.
    Charge,
    /// Aim, then press Fire.
    Tap,
    /// Move the target cursor; confirming fires.
    Cursor,
    /// Pick a homing target with the cursor, then fire.
    Homing,
    /// A movement tool: its own controls (#341).
    Tool(ToolHint),
}

/// A movement tool, for the weapon panel's hints and status line (#341).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolHint {
    /// Jetpack.
    Jetpack,
    /// Grappling rope.
    Rope,
    /// Bungee.
    Bungee,
    /// Parachute.
    Parachute,
}

/// Turn state for the HUD.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TurnSnap {
    /// Palette index of the team whose turn it is.
    pub team: Option<u8>,
    /// Aiming seconds left (Aim/Charge).
    pub seconds_left: Option<f32>,
    /// Retreat seconds left.
    pub retreat_left: Option<f32>,
    /// Selected weapon's display name.
    pub weapon: Option<String>,
    /// Fuse seconds chosen (0 = default) and whether the weapon is timed.
    pub fuse: Option<u8>,
    /// Charge fraction while charging.
    pub charge: Option<f32>,
    /// The selected weapon is charged (show the power bar).
    pub charges: bool,
    /// `Some(winner palette)` once the match is over (`Some(None)` = draw).
    pub match_over: Option<Option<u8>>,
    /// The selected weapon's uses left for this team (`None` = infinite).
    pub ammo: Option<u32>,
    /// Shots left this turn, for weapons with more than one use per turn.
    pub shots_left: Option<u32>,
    /// How the selected weapon is aimed and fired, for the control hint (#255).
    pub hint: AimHint,
    /// Seconds left of the Ready hand-over, while it waits for a key (#263).
    pub ready: Option<f32>,
    /// Between turns (the Interlude): the palette index of the team that plays next (#347).
    pub next_up: Option<u8>,
    /// The movement tool the active worm has lit or is hanging from (#341).
    pub tool_on: Option<ToolHint>,
    /// The active worm's jetpack fuel, `0..=1` of a full tank, while it has one lit (#341).
    pub jet_fuel: Option<f32>,
    /// A shot is playing out (Fire, Flight, Settle): the HUD shows it's waiting (#267).
    pub waiting: bool,
    /// The Reckoning is on (#519): doomed moles are going off one by one (#567).
    pub reckoning: bool,
    /// The sprite of the selected weapon's projectile, drawn in the worm's hands (#267).
    pub held: Option<String>,
    /// The selected weapon's id, for its in-hand sprite (`held/<id>`) or icon (#516).
    pub weapon_id: Option<String>,
    /// How the turn's mole holds and uses the selected weapon (#516).
    pub hold: Option<Hold>,
    /// The selected weapon places a girder: the team's angle step (22.5° each, #498).
    pub girder: Option<u8>,
    /// The weapon mod loaded for the team's next shot (#693), by name, and whether the
    /// selected weapon takes it.
    pub weapon_mod: Option<(String, bool)>,
    /// The selected weapon bounces: `Some(true)` on the team's low bounce setting (#491).
    pub bounce: Option<bool>,
    /// The turn's worm has a walking bomb out (#490): `Some(true)` while it can still be
    /// launched into flight, `Some(false)` once Fire only sets it off.
    pub walker: Option<bool>,
    /// The turn's worm is digging with a blowtorch or drill (#669): Fire or Jump stops it.
    pub digging: bool,
    /// How far the match is from sudden death (#647); `None` when it never comes.
    pub round: Option<RoundClock>,
    /// The match's act (#695): 1 the opening, 2 the midgame, 3 the endgame (the last third
    /// before sudden death), 4 sudden death; 0 when the match has no sudden death.
    pub act: u8,
    /// How far the sudden-death storm has closed in from each side, px (#695).
    pub storm_px: f32,
    /// The weapon draft while it runs (#716).
    pub draft: Option<DraftSnap>,
}

/// The weapon draft for the HUD's board (#716).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DraftSnap {
    /// The cards in board order: weapon id, icon, name, and the palette of the team that
    /// took it.
    pub cards: Vec<DraftCard>,
    /// Palette of the team picking now.
    pub picking: Option<u8>,
    /// The picking team's index (for "is it mine?").
    pub picking_team: Option<tt_proto::TeamId>,
    /// Picks made, and picks in all.
    pub made: u8,
    /// Picks in all.
    pub total: u8,
    /// Seconds left on this pick, and seconds a pick gets.
    pub seconds_left: f32,
    /// Seconds a pick gets.
    pub pick_seconds: f32,
    /// Picks left for each team, by palette, in team order.
    pub left: Vec<(u8, u8)>,
}

/// One card on the draft board (#716).
#[derive(Clone, Debug, PartialEq)]
pub struct DraftCard {
    /// The weapon.
    pub weapon: tt_proto::WeaponId,
    /// Its icon (`weapons/<id>`).
    pub icon: String,
    /// Its name.
    pub name: String,
    /// Palette of the team that took it.
    pub taken: Option<u8>,
}

/// The match's clock to sudden death (#647).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RoundClock {
    /// Seconds of match time left.
    Seconds(f32),
    /// Turns left (a scheme with no time limit).
    Turns(u32),
    /// The time is up: it starts when this turn ends.
    Next,
    /// Sudden death is on.
    On,
}

impl RoundClock {
    /// The clock from the world's sudden-death rules: by time if the scheme has a limit,
    /// else by turns.
    pub fn of(world: &World) -> Option<RoundClock> {
        let r = &world.rules.sudden_death;
        r.mode?;
        if world.turn.sudden_death {
            return Some(RoundClock::On);
        }
        if r.round_ticks > 0 {
            let left = r.round_ticks.saturating_sub(world.tick);
            return Some(if left == 0 {
                RoundClock::Next
            } else {
                RoundClock::Seconds(left as f32 / tt_sim::TICKS_PER_SECOND as f32)
            });
        }
        tt_sim::sudden_death::turns_until(world).map(RoundClock::Turns)
    }

    /// The match's act (#695): thirds of the way to sudden death, by the round's time if
    /// it has a limit, else by turns; 4 once sudden death is on; 0 without one.
    pub fn act(world: &World) -> u8 {
        let r = &world.rules.sudden_death;
        if r.mode.is_none() {
            return 0;
        }
        if world.turn.sudden_death {
            return 4;
        }
        let third = match (
            world.tick.saturating_mul(3).checked_div(r.round_ticks),
            (world.turn.turn_number.saturating_sub(1) as u64 * 3)
                .checked_div(r.trigger_turn as u64),
        ) {
            (Some(t), _) | (None, Some(t)) => t,
            (None, None) => return 0,
        };
        third.min(2) as u8 + 1
    }
}

/// What moles cower from (#516), with how near counts: a charge whose fuse is nearly out,
/// a walking bomb, a mine or barrel about to go, and a shot coming down close (where it is
/// and where it will be a quarter second on).
fn threats(cur: &SceneSnapshot) -> Vec<(Vec2, f32)> {
    let mut out = Vec::new();
    for p in &cur.projectiles {
        if p.walker.is_some() {
            out.push((p.pos, 70.0));
        } else if p.waiting {
            if p.fuse_left.is_some_and(|f| f < 3.0) {
                out.push((p.pos, 75.0));
            }
        } else if p.vel.y > 0.0 {
            out.push((p.pos, 40.0));
            out.push((p.pos + p.vel * 15.0, 50.0));
        }
    }
    for o in cur.objects.iter().filter(|o| o.triggered && !o.dud) {
        out.push((o.pos, 70.0));
    }
    out
}

/// How a mole holds and uses weapon `w` (#516), judged from its content: how it is
/// launched, what it does on impact, and its category.
pub fn hold_of(w: &tt_content::weapon::ResolvedWeapon) -> Hold {
    use tt_content::weapon::{Category, EffectSpec, ImpactBehaviour, LaunchKind, PaintShape};
    match &w.launch {
        LaunchKind::Dash(_) => Hold::Brace,
        _ if w.category == Category::Melee => Hold::Swing,
        LaunchKind::Hitscan(_) | LaunchKind::Melee(_) => Hold::Gun,
        LaunchKind::AirStrike(_) | LaunchKind::VehicleEntry(_) | LaunchKind::Summon(_) => {
            Hold::Radio
        }
        LaunchKind::Placed(_) => Hold::Plant,
        LaunchKind::Projectile(p) => match p.impact {
            ImpactBehaviour::Walk { .. } => Hold::Plant,
            ImpactBehaviour::Bounce { .. } | ImpactBehaviour::Stick => Hold::Throw,
            ImpactBehaviour::Pierce { .. } => Hold::Gun,
            _ if matches!(w.category, Category::Elemental | Category::Placed) => Hold::Throw,
            _ => Hold::Shoulder,
        },
        LaunchKind::Movement(_) => Hold::Point,
        LaunchKind::Utility => match w.category {
            Category::Placed => Hold::Plant,
            Category::Super => Hold::Radio,
            Category::TerrainTool
                if w.effects.iter().any(|e| {
                    matches!(e, EffectSpec::TerrainPaint(p)
                        if matches!(p.shape, PaintShape::Bar { .. }))
                }) =>
            {
                Hold::Carry
            }
            Category::TerrainTool => Hold::Gun,
            _ => Hold::Point,
        },
    }
}

impl SceneSnapshot {
    /// Capture what the renderer needs from `world` (call after each sim tick).
    pub fn capture(world: &World, content: &Content) -> SceneSnapshot {
        let palette = |team: tt_proto::TeamId| {
            world
                .teams
                .get(team.0 as usize)
                .map_or(team.0, |t| t.palette_index)
        };
        let worms = world
            .worms
            .iter()
            .map(|(id, w)| WormSnap {
                id,
                pos: v2(w.pos),
                vel: v2(w.vel),
                facing: w.motion.facing.sign() as f32,
                mode: w.motion.mode,
                aim_deg: to_f32(w.aim),
                palette: palette(w.team),
                health: to_f32(w.health),
                frozen: w.frozen_turns > 0,
                poisoned: w.poison > tt_fixed::Fx::ZERO,
                shielded: w.shield_turns > 0 && w.is_alive(),
                rope: match &w.motion.tool {
                    tt_sim::worm::Tool::Rope { anchor, bends, .. } => bends
                        .iter()
                        .map(|b| v2(b.at))
                        .chain(std::iter::once(v2(*anchor)))
                        .collect(),
                    _ => Vec::new(),
                },
                name: String::new(),
                grave_floor: (w.motion.mode == MovementMode::Dead)
                    .then(|| {
                        grave_floor(
                            &world.terrain,
                            to_f32(w.pos.x),
                            to_f32(w.pos.y) + to_f32(world.rules.movement.radius),
                            to_f32(world.terrain.water_level),
                        )
                    })
                    .flatten(),
                flung: w.motion.flung != tt_sim::worm::Fling::No,
                jetpack: matches!(w.motion.tool, tt_sim::worm::Tool::Jetpack { .. }),
                doomed: w.doom.is_some() && w.motion.mode != MovementMode::Dead,
                leader: world.is_leader(id),
                crouch: match w.motion.windup {
                    0 => 0.0,
                    left => {
                        let all = world.rules.movement.jump_windup_ticks.max(1) as f32;
                        (1.0 - (left as f32 - 1.0) / all).clamp(0.05, 1.0)
                    }
                },
            })
            .collect();
        let projectiles = world
            .projectiles
            .iter()
            .map(|(id, p)| {
                let (sprite, trail, fiery) = match content
                    .weapons
                    .get(p.weapon)
                    .and_then(|w| w.launch.projectile_spec())
                {
                    Some(s) => (
                        s.sprite.clone(),
                        s.trail.is_some(),
                        matches!(s.trail.as_deref(), Some("fire" | "spark")),
                    ),
                    None => (String::new(), false, false),
                };
                ProjSnap {
                    id,
                    pos: v2(p.pos),
                    vel: v2(p.vel),
                    sprite,
                    trail,
                    fiery,
                    waiting: p.placed || p.resting || p.stuck,
                    fuse_left: p
                        .fuse_ticks
                        .map(|t| t as f32 / tt_sim::TICKS_PER_SECOND as f32),
                    walker: p.walker.map(|w| (w.dir as f32, w.flight.is_some())),
                    // Below the sim's bounce speed (½ px/tick) it's lying on something, even
                    // with a little leftover velocity pressing it into the ground.
                    tilt: if p.resting || p.placed || p.vel.length() < tt_proto::Fx::HALF {
                        Some(ground_tilt(&world.terrain, v2(p.pos), 2.0, 4.0))
                    } else {
                        None
                    },
                }
            })
            .collect();
        let active = world.active.map(|a| {
            let weapon = world.turn.weapon.and_then(|w| content.weapons.get(w));
            let aim_range = match weapon.map(|w| &w.aim) {
                Some(tt_content::weapon::AimMode::Angular { min_deg, max_deg }) => {
                    (to_f32(*min_deg), to_f32(*max_deg))
                }
                _ => (-90.0, 90.0),
            };
            ActiveSnap {
                worm: a.worm,
                // Only while it can still aim: not during Retreat with the weapon still set.
                aiming: weapon
                    .is_some_and(|w| matches!(w.aim, tt_content::weapon::AimMode::Angular { .. }))
                    && matches!(
                        world.turn.phase,
                        tt_sim::turn::TurnPhase::Aim | tt_sim::turn::TurnPhase::Charge
                    ),
                can_act: matches!(
                    world.turn.phase,
                    tt_sim::turn::TurnPhase::Aim | tt_sim::turn::TurnPhase::Charge
                ),

                aim_range,
            }
        });
        let teams = world
            .teams
            .iter()
            .map(|t| {
                let living: Vec<_> = t
                    .worms
                    .iter()
                    .filter_map(|&id| world.worms.get(id))
                    .filter(|w| w.is_alive())
                    .collect();
                TeamSnap {
                    palette: t.palette_index,
                    health: living.iter().map(|w| to_f32(w.health)).sum(),
                    alive: !t.surrendered && !living.is_empty(),
                    name: String::new(),
                    hat: None,
                    salvage: t.salvage.iter().map(|&n| u32::from(n)).sum(),
                    leader: t.leader.and_then(|l| {
                        let d = content.leaders.defs.get(
                            content
                                .leaders
                                .index_of(&world.rules.leaders.get(l.card as usize)?.id)?,
                        )?;
                        Some(LeaderSnap {
                            name: d.name.clone(),
                            icon: d.icon.clone(),
                            line: d.line.clone(),
                            special: d.special_line.clone(),
                            alive: world.worms.get(l.worm).is_some_and(|w| w.is_alive()),
                        })
                    }),
                }
            })
            .collect();
        use tt_sim::turn::TurnPhase;
        let tps = tt_sim::TICKS_PER_SECOND as f32;
        let weapon = world.turn.weapon.and_then(|w| content.weapons.get(w));
        // The active worm's movement tool (#341).
        let active_tool = world
            .active
            .and_then(|a| world.worms.get(a.worm))
            .map(|w| w.motion.tool.clone());
        let turn = TurnSnap {
            team: world.turn.team.map(palette),
            seconds_left: matches!(world.turn.phase, TurnPhase::Aim | TurnPhase::Charge)
                .then(|| world.turn.turn_ticks_left as f32 / tps),
            retreat_left: match world.turn.phase {
                TurnPhase::Retreat { ticks_left } => Some(ticks_left as f32 / tps),
                _ => None,
            },
            weapon: weapon.map(|w| w.name.clone()),
            charges: weapon.is_some_and(|w| w.charge.is_some()),
            fuse: weapon
                .and_then(|w| w.fuse.as_ref())
                .map(|f| match world.turn.fuse_seconds {
                    s if s > 0 && f.adjustable => s,
                    _ => to_f32(f.seconds).round() as u8,
                }),
            draft: (world.turn.phase == tt_sim::turn::TurnPhase::Draft)
                .then_some(world.turn.draft.as_ref())
                .flatten()
                .map(|d| {
                    let tps = tt_sim::TICKS_PER_SECOND as f32;
                    DraftSnap {
                        cards: d
                            .pool
                            .iter()
                            .zip(&d.taken)
                            .map(|(w, t)| {
                                let def = content.weapons.get(*w);
                                DraftCard {
                                    weapon: *w,
                                    icon: def.map_or_else(String::new, |x| x.icon.clone()),
                                    name: def.map_or_else(String::new, |x| x.name.clone()),
                                    taken: t.map(palette),
                                }
                            })
                            .collect(),
                        picking: d.picking().map(palette),
                        picking_team: d.picking(),
                        made: d.next,
                        total: d.order.len() as u8,
                        seconds_left: d.ticks_left as f32 / tps,
                        pick_seconds: world.rules.draft.pick_ticks as f32 / tps,
                        left: (0..world.teams.len())
                            .map(|i| {
                                let team = tt_proto::TeamId(i as u8);
                                let left = d.order[d.next as usize..]
                                    .iter()
                                    .filter(|t| **t == team)
                                    .count() as u8;
                                (palette(team), left)
                            })
                            .collect(),
                    }
                }),
            weapon_mod: world
                .turn
                .team
                .and_then(|t| Some((t, world.teams.get(t.0 as usize)?.weapon_mod?)))
                .map(|(t, m)| {
                    let takes = world.turn.weapon.is_some_and(|w| world.modded(t, w) != w);
                    (m.name().to_string(), takes)
                }),
            girder: world
                .turn
                .weapon
                .filter(|&w| tt_sim::firing::places_bar(content, w))
                .zip(world.turn.team)
                .and_then(|(_, t)| world.teams.get(t.0 as usize))
                .map(|t| t.girder_step),
            bounce: world
                .turn
                .weapon
                .filter(|&w| tt_sim::firing::bounces(content, w))
                .zip(world.turn.team)
                .and_then(|(_, t)| world.teams.get(t.0 as usize))
                .map(|t| t.low_bounce),
            charge: match (world.turn.phase, weapon.and_then(|w| w.charge.as_ref())) {
                (TurnPhase::Charge, Some(c)) => {
                    Some(world.turn.charge_held as f32 / c.charge_ticks.max(1) as f32)
                }
                _ => None,
            },
            match_over: match world.turn.phase {
                TurnPhase::MatchOver { winner } => Some(winner.map(palette)),
                _ => None,
            },
            ammo: world
                .turn
                .team
                .zip(world.turn.weapon)
                .and_then(|(t, w)| world.weapon_status(content, t, w))
                .and_then(|s| s.ammo),
            shots_left: weapon
                .filter(|w| w.uses_per_turn > 1)
                .map(|w| w.uses_per_turn.saturating_sub(world.turn.shots)),
            held: weapon.and_then(|w| match &w.launch {
                tt_content::weapon::LaunchKind::Projectile(p)
                | tt_content::weapon::LaunchKind::Placed(p) => Some(p.sprite.clone()),
                _ => None,
            }),
            weapon_id: weapon.map(|w| w.id.clone()),
            hold: weapon.map(hold_of),
            waiting: matches!(
                world.turn.phase,
                TurnPhase::Fire | TurnPhase::Flight | TurnPhase::Settle { .. }
            ),
            reckoning: matches!(world.turn.phase, TurnPhase::Reckoning { .. }),
            ready: match world.turn.phase {
                TurnPhase::Ready { ticks_left } => Some(ticks_left as f32 / tps),
                _ => None,
            },
            next_up: match world.turn.phase {
                TurnPhase::Interlude { .. } => world.next_living_team(world.turn.team).map(palette),
                _ => None,
            },
            tool_on: active_tool.as_ref().and_then(|t| match t {
                tt_sim::worm::Tool::Jetpack { .. } => Some(ToolHint::Jetpack),
                tt_sim::worm::Tool::Rope { elastic: false, .. } => Some(ToolHint::Rope),
                tt_sim::worm::Tool::Rope { elastic: true, .. } => Some(ToolHint::Bungee),
                tt_sim::worm::Tool::Parachute { .. } => Some(ToolHint::Parachute),
                _ => None,
            }),
            round: RoundClock::of(world),
            act: RoundClock::act(world),
            storm_px: tt_sim::sudden_death::storm_px(world) as f32,
            digging: world
                .turn
                .dig
                .is_some_and(|d| Some(d.worm) == world.turn.worm),
            walker: world
                .projectiles
                .iter()
                .find(|(_, p)| {
                    p.owner.is_some() && p.owner == world.turn.worm && {
                        content
                            .weapons
                            .get(p.weapon)
                            .and_then(|w| w.launch.projectile_spec())
                            .is_some_and(|s| {
                                matches!(s.impact, tt_content::weapon::ImpactBehaviour::Walk { .. })
                            })
                    }
                })
                .map(|(_, p)| {
                    let fly = content
                        .weapons
                        .get(p.weapon)
                        .and_then(|w| w.launch.projectile_spec())
                        .is_some_and(|s| {
                            matches!(
                                s.impact,
                                tt_content::weapon::ImpactBehaviour::Walk { fly: Some(_), .. }
                            )
                        });
                    fly && !p.walker.is_some_and(|w| w.flew)
                }),
            jet_fuel: match active_tool {
                Some(tt_sim::worm::Tool::Jetpack { fuel, .. }) => {
                    // A full tank: the jetpack weapon's fuel (the first one, if several).
                    let full = content.weapons.iter().find_map(|(_, w)| match &w.launch {
                        tt_content::weapon::LaunchKind::Movement(
                            tt_content::weapon::MovementSpec::Jetpack { fuel_ticks, .. },
                        ) => Some(*fuel_ticks),
                        _ => None,
                    });
                    full.filter(|f| *f > 0)
                        .map(|f| (fuel as f32 / f as f32).clamp(0.0, 1.0))
                }
                _ => None,
            },
            hint: match weapon {
                None => AimHint::None,
                Some(w) => match w.aim {
                    tt_content::weapon::AimMode::FreeCursor => AimHint::Cursor,
                    tt_content::weapon::AimMode::Trajectory => AimHint::Homing,
                    _ if w.charge.is_some() => AimHint::Charge,
                    _ => match &w.launch {
                        tt_content::weapon::LaunchKind::Movement(m) => {
                            use tt_content::weapon::MovementSpec as M;
                            match m {
                                M::Jetpack { .. } => AimHint::Tool(ToolHint::Jetpack),
                                M::Rope { .. } => AimHint::Tool(ToolHint::Rope),
                                M::Bungee { .. } => AimHint::Tool(ToolHint::Bungee),
                                M::Parachute { .. } => AimHint::Tool(ToolHint::Parachute),
                                _ => AimHint::Tap,
                            }
                        }
                        _ => AimHint::Tap,
                    },
                },
            },
        };
        let lava_dips = lava_dips(world);
        SceneSnapshot {
            held_device: world
                .turn
                .weapon
                .and_then(|w| content.weapons.get(w))
                .and_then(|w| {
                    w.effects.iter().find_map(|e| match e {
                        tt_content::weapon::EffectSpec::SpawnEntity(s)
                            if tt_sim::devices::is_device(s.entity) =>
                        {
                            Some(s.entity)
                        }
                        _ => None,
                    })
                }),
            pipes: world
                .pipes
                .pipes
                .iter()
                .map(|p| {
                    p.ends
                        .map(|m| (Vec2::new(m.at.x as f32 + 0.5, m.at.y as f32), m.facing))
                })
                .collect(),
            piped: world.pipes.trips.iter().map(|t| t.worm).collect(),
            vents: world
                .vents
                .vents
                .iter()
                .map(|v| {
                    (
                        Vec2::new(v.at.x as f32 + 0.5, v.at.y as f32),
                        v.lava,
                        v.countdown,
                    )
                })
                .collect(),
            clouds: world
                .hazards
                .clouds
                .iter()
                .map(|c| {
                    (
                        Vec2::new(to_f32(c.pos.x), to_f32(c.pos.y)),
                        to_f32(c.radius()),
                        c.left as f32 / c.turns.max(1) as f32,
                    )
                })
                .collect(),
            wells: world
                .hazards
                .wells
                .iter()
                .map(|w| {
                    (
                        Vec2::new(to_f32(w.pos.x), to_f32(w.pos.y)),
                        to_f32(w.radius),
                        w.left as f32 / w.ticks.max(1) as f32,
                    )
                })
                .collect(),
            laser: world.turn.laser,
            lava_dips,
            tick: world.tick,
            worms,
            projectiles,
            objects: world
                .objects
                .iter()
                .map(|(id, o)| ObjSnap {
                    id,
                    kind: o.kind,
                    palette: tt_sim::devices::owner_team(world, o).map(palette),
                    facing: o.facing,
                    health: if tt_sim::devices::is_device(o.kind) {
                        (to_f32(o.health) / to_f32(tt_sim::devices::health_of(o.kind)))
                            .clamp(0.0, 1.0)
                    } else {
                        1.0
                    },
                    mine: o.kind == tt_content::weapon::EntityKind::Mine,
                    pos: v2(o.pos),
                    triggered: o.fuse.is_some(),
                    dud: o.dud,
                    vel: v2(o.vel),
                    tilt: if o.resting {
                        Some(ground_tilt(
                            &world.terrain,
                            v2(o.pos),
                            to_f32(tt_sim::objects::RADIUS),
                            to_f32(tt_sim::objects::RADIUS),
                        ))
                    } else {
                        None
                    },
                })
                .collect(),
            object_radius: to_f32(tt_sim::objects::RADIUS),
            vehicles: world
                .vehicles
                .iter()
                .map(|(id, v)| VehSnap {
                    id,
                    pos: v2(v.pos),
                    radius: to_f32(v.radius),
                    facing: f32::from(v.facing.signum()),
                    sprite: content
                        .vehicles
                        .get(v.kind.0 as usize)
                        .map_or_else(|| "veh/tank".into(), |k| k.sprite.clone()),
                    fuel: to_f32(v.fuel),
                    fuel_max: content
                        .vehicles
                        .get(v.kind.0 as usize)
                        .map_or(0.0, |k| k.fuel_ticks as f32),
                    rider: v.rider,
                    vel: v2(v.vel),
                    grounded: v.grounded,
                    tilt: v.grounded.then(|| {
                        let r = to_f32(v.radius);
                        ground_tilt(&world.terrain, v2(v.pos), r, r * 0.75)
                    }),
                    health: content.vehicles.get(v.kind.0 as usize).map_or(1.0, |k| {
                        (to_f32(v.health) / to_f32(k.health)).clamp(0.0, 1.0)
                    }),
                })
                .collect(),
            crates: world
                .crates
                .iter()
                .map(|(id, c)| {
                    use tt_content::weapon::Category;
                    let sprite = match c.contents {
                        // A loot cache (#694) is an iron-bound chest, whatever is inside.
                        _ if c.cache => "crate/cache",
                        tt_proto::CrateContents::Health(_) => "crate/health",
                        tt_proto::CrateContents::Donor(_) => "crate/donor",
                        tt_proto::CrateContents::Utility(_) | tt_proto::CrateContents::Fuel => {
                            "crate/utility"
                        }
                        tt_proto::CrateContents::Weapon(w)
                            if content.weapons.get(w).is_some_and(|w| {
                                matches!(w.category, Category::Utility | Category::Movement)
                            }) =>
                        {
                            "crate/utility"
                        }
                        _ => "crate/weapon",
                    };
                    // A donor card is no secret (#567): it always says whose it was.
                    let donor = match c.contents {
                        tt_proto::CrateContents::Donor(_) => Some(DONOR_LABEL.to_string()),
                        _ => None,
                    };
                    let spied = donor.or_else(|| {
                        world.turn.crate_spy.then(|| match c.contents {
                            tt_proto::CrateContents::Weapon(w) => content
                                .weapons
                                .get(w)
                                .map_or_else(|| "Weapon".to_string(), |w| w.name.clone()),
                            tt_proto::CrateContents::Health(hp) => format!("+{hp} HP"),
                            tt_proto::CrateContents::Trap => "Trap!".to_string(),
                            tt_proto::CrateContents::Utility(b) => boon_label(b),
                            tt_proto::CrateContents::Fuel => "Fuel".to_string(),
                            tt_proto::CrateContents::Salvage(k, n) => {
                                content.craft.salvage.get(k.0 as usize).map_or_else(
                                    || format!("{n} materials"),
                                    |s| format!("{n} {}", s.name),
                                )
                            }
                            tt_proto::CrateContents::Donor(_) => DONOR_LABEL.to_string(),
                        })
                    });
                    CrateSnap {
                        id,
                        pos: v2(c.pos),
                        sprite,
                        parachute: c.parachute,
                        spied,
                    }
                })
                .collect(),
            crate_radius: to_f32(tt_sim::crates::RADIUS),
            drops: world
                .craft
                .drops
                .iter()
                .map(|(id, d)| DropSnap {
                    id,
                    pos: v2(d.pos),
                    vel: v2(d.vel),
                    resting: d.resting,
                    sprite: content
                        .craft
                        .salvage
                        .get(d.salvage.0 as usize)
                        .map_or_else(|| "salvage/scrap".to_string(), |s| s.icon.clone()),
                    count: d.count,
                })
                .collect(),
            fires: world
                .fires
                .iter()
                .map(|(id, f)| FireSnap {
                    pos: v2(f.pos),
                    burn: (f.ticks_left as f32 / tt_sim::fires::FLAME_TICKS as f32).min(1.0),
                    stuck: f.stuck,
                    seed: id.0.index,
                })
                .collect(),
            env_incoming: world
                .env
                .pending
                .and_then(|p| {
                    let name = world.rules.env.events.get(p.event as usize)?.name.clone();
                    Some((name, p.at_turn.saturating_sub(world.turn.turn_number + 1)))
                })
                .or_else(|| {
                    // Sudden death is telegraphed like an event, three turns ahead.
                    let n = tt_sim::sudden_death::turns_until(world)?;
                    (1..=3)
                        .contains(&n)
                        .then(|| ("Sudden death".to_string(), n - 1))
                }),
            env_haze: {
                let vis = to_f32(world.env_visibility());
                (vis < 0.999).then(|| {
                    let sandy = world.env_wind_bias() != tt_fixed::Fx::ZERO;
                    let c = if sandy {
                        [0.62, 0.5, 0.3]
                    } else {
                        [0.7, 0.72, 0.75]
                    };
                    (c, ((1.0 - vis) * 0.85).clamp(0.0, 0.9))
                })
            },
            env_active: world
                .env
                .active
                .iter()
                .filter_map(|a| Some(world.rules.env.events.get(a.event as usize)?.name.clone()))
                .chain(world.turn.sudden_death.then(|| "SUDDEN DEATH".to_string()))
                .collect(),
            active,
            sea_y: Some(to_f32(world.terrain.water_level))
                .filter(|y| *y < world.terrain.height() as f32),
            weather: world.env.active.iter().find_map(|a| {
                use crate::motes::MoteKind;
                use tt_content::env::EnvKind;
                match &world.rules.env.events.get(a.event as usize)?.kind {
                    EnvKind::Rain { .. } | EnvKind::AcidRain { .. } => Some(MoteKind::Rain),
                    EnvKind::Snow { .. } => Some(MoteKind::Snow),
                    EnvKind::Sandstorm { .. } => Some(MoteKind::Sand),
                    _ => None,
                }
            }),
            worm_radius: to_f32(world.rules.movement.radius),
            wind: to_f32(world.wind.current),
            wind_range: to_f32(world.rules.wind.range),
            teams,
            turn,
        }
    }
}

/// Presentation-only prediction for the local active worm (§12.4), computed by the UI.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Echo {
    /// Predicted aim, degrees.
    pub aim_deg: Option<f32>,
    /// Predicted facing, ±1.
    pub facing: Option<f32>,
}

/// Small xorshift for cosmetic randomness. **Not** the sim RNG and never hashed (§3.3).
#[derive(Clone, Debug)]
pub struct PresentationRng(u64);

impl PresentationRng {
    /// Seeded generator.
    pub fn new(seed: u64) -> Self {
        PresentationRng(seed | 1)
    }
    /// Uniform in `[0, 1)`.
    pub fn unit(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x >> 40) as f32 / (1u64 << 24) as f32
    }
    /// Uniform in `[lo, hi)`.
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }
}

/// Particle kinds understood by `particles.wgsl`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum ParticleKind {
    /// Rising, billowing smoke.
    Smoke = 0,
    /// Bright sparks (HDR).
    Spark = 1,
    /// Terrain chunks.
    Debris = 2,
    /// Water droplets.
    Droplet = 3,
}

/// What went into lava this tick (#515): moles, rounds, crates, objects and vehicles whose
/// centre is in a lava pixel now and wasn't a tick ago (by its velocity), with the lava's
/// surface above it and a weight for the splash.
fn lava_dips(world: &World) -> Vec<(Vec2, f32)> {
    let t = &world.terrain;
    let lava = |p: tt_fixed::Vec2Fx| {
        let (x, y) = (p.x.floor_int() as i32, p.y.floor_int() as i32);
        t.material_flags(t.material_at(x, y))
            .contains(tt_terrain::MaterialFlags::LIQUID | tt_terrain::MaterialFlags::HAZARD)
    };
    let mut out = Vec::new();
    let mut dip = |pos: tt_fixed::Vec2Fx, vel: tt_fixed::Vec2Fx, k: f32| {
        if vel == tt_fixed::Vec2Fx::ZERO || !lava(pos) || lava(pos - vel) {
            return;
        }
        let (x, mut y) = (pos.x.floor_int() as i32, pos.y.floor_int() as i32);
        let mut up = 0;
        while up < 64 && lava(tt_fixed::Vec2Fx::from_ints(x, y - 1)) {
            y -= 1;
            up += 1;
        }
        let speed = to_f32(vel.length());
        out.push((
            Vec2::new(x as f32, y as f32),
            (k * (0.5 + speed / 8.0)).clamp(0.2, 1.0),
        ));
    };
    for (_, w) in world.worms.iter() {
        dip(w.pos, w.vel, 0.7);
    }
    for (_, p) in world.projectiles.iter() {
        dip(p.pos, p.vel, 0.4);
    }
    for (_, c) in world.crates.iter() {
        dip(c.pos, c.vel, 0.7);
    }
    for (_, o) in world.objects.iter() {
        dip(o.pos, o.vel, 0.5);
    }
    for (_, v) in world.vehicles.iter() {
        dip(v.pos, v.vel, 1.0);
    }
    out
}

/// A dark skin of cooling rock where something went into lava (#515), glowing back into
/// the lava as it goes.
#[derive(Clone, Copy, Debug)]
struct Crust {
    at: Vec2,
    width: f32,
    born: f32,
}

/// Seconds a crust takes to melt back.
const CRUST_S: f32 = 4.0;

/// A strike's plane (#662), flying level from where the sim said at its speed.
#[derive(Clone, Copy, Debug)]
struct Plane {
    from: Vec2,
    /// World px per second.
    vel: Vec2,
    born: f32,
}

/// Seconds a strike's plane is drawn: long enough to cross any map.
pub const PLANE_S: f32 = 24.0;
/// The plane drawn this wide, world px.
pub const PLANE_W: f32 = 64.0;

/// Something the sea took (#515): the sim removed it at the surface, so its sprite sinks
/// as a presentation ghost, rocking and slowing, fading with depth, trailing bubbles.
#[derive(Clone, Debug)]
struct Sinker {
    region: String,
    /// Where its base went in.
    base: Vec2,
    /// Draw size, world px (`None`: the region's own).
    size: Option<[f32; 2]>,
    rot: f32,
    born: f32,
    /// Which way it rocks.
    side: f32,
}

/// Seconds a sinker takes to fade out.
pub const SINK_S: f32 = 3.0;
/// How deep it gets, px.
const SINK_PX: f32 = 70.0;

/// GPU particle record (std430: 48 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Particle {
    pos: [f32; 2],
    vel: [f32; 2],
    life: f32,
    max_life: f32,
    size: f32,
    kind: u32,
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ParticleParams {
    dt: f32,
    gravity: f32,
    wind: f32,
    count: u32,
    uv: [[f32; 4]; 4],
}

/// Sprite instance (vertex buffer, instance step).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct SpriteInstance {
    pos: [f32; 2],
    size: [f32; 2],
    uv: [f32; 4],
    pivot: [f32; 2],
    rot_flip: [f32; 2],
    tint: [f32; 4],
}

impl SpriteInstance {
    /// Where it's drawn (its pivot), world px.
    pub fn position(&self) -> Vec2 {
        Vec2::from(self.pos)
    }

    fn new(r: SpriteRegion, at: Vec2, rot: f32, flip: f32, tint: [f32; 4]) -> Self {
        SpriteInstance {
            pos: at.to_array(),
            size: r.size,
            uv: r.uv,
            pivot: r.pivot,
            rot_flip: [rot, flip],
            tint,
        }
    }

    /// The same sprite drawn at `size` world px. The pivot is a fraction of the size, so it
    /// stays on the same point of the art.
    fn sized(mut self, size: Vec2) -> Self {
        self.size = size.to_array();
        self
    }
}

/// Warp pipe pairs' colours (#717), linear: verdigris green, signal orange, violet.
pub const PIPE_TINTS: [[f32; 4]; 3] = [
    [0.35, 0.85, 0.45, 1.0],
    [1.0, 0.55, 0.2, 1.0],
    [0.7, 0.45, 1.0, 1.0],
];

/// Sprite layers, drawn back to front, one draw call each (§10.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    /// Gravestones, things behind worms.
    Back = 0,
    /// Worms and projectiles.
    Main = 1,
    /// Crosshair and other in-world overlays.
    Overlay = 2,
}

const LAYERS: usize = 3;

/// Particle pool size.
pub const MAX_PARTICLES: u32 = 16_384;

/// The ground a gravestone at `(x, feet_y)` rests on (#344): the top of the first solid pixel
/// in its column at or below its feet, scanning down to the sea (`sea_y`) or the map bottom.
/// How large a round is drawn against its art (#600): ordinary rounds (grenades,
/// rockets, flasks, bombs) at 72%, so a grenade is about a third of a mole tall and a rocket
/// half a mole long, as in the classic; set pieces that are meant to be big (the anvil,
/// meteors), the walking bombs (characters in their own right) and pieces already drawn at
/// their size (dynamite, pellets, arrows) as drawn.
pub fn round_scale(sprite: &str) -> f32 {
    const AS_DRAWN: [&str; 7] = [
        "proj/anvil",
        "proj/meteor",
        "proj/mole_bomb",
        "proj/super_mole",
        "proj/dynamite",
        "proj/pellet",
        "proj/arrow",
    ];
    if AS_DRAWN.contains(&sprite) || !sprite.starts_with("proj/") {
        1.0
    } else {
        0.72
    }
}

/// Identifies a projectile or object across frames for its presentation state (#600):
/// `(kind, index, generation)`, kind 0 for projectiles and 1 for objects.
type GadgetKey = (u8, u32, u32);

fn gadget_key(kind: u8, e: tt_proto::EntityId) -> GadgetKey {
    (kind, e.index, e.generation)
}

/// The slope of the ground under something resting at `pos` with its bottom `below` px
/// under it, measured `half` px either side, radians (+ clockwise, as sprites turn) (#600).
/// Balanced on an edge (ground on one side only) it stands level. Read-only and
/// presentation only.
pub fn ground_tilt(t: &tt_terrain::Terrain, pos: Vec2, below: f32, half: f32) -> f32 {
    let surface = |x: f32| {
        let x = x.round() as i32;
        let y0 = (pos.y + below).round() as i32;
        // The first solid pixel from a little above the bottom down to a little below.
        (y0 - 12..=y0 + 12)
            .find(|&y| t.is_solid(x, y))
            .map(|y| y as f32)
    };
    match (surface(pos.x - half), surface(pos.x + half)) {
        (Some(l), Some(r)) => ((r - l) / (2.0 * half)).atan().clamp(-0.9, 0.9),
        _ => 0.0,
    }
}

/// Feet buried in terrain look up (up to 24 px) for the surface instead. Read-only, so it
/// changes nothing in the sim.
pub fn grave_floor(t: &tt_terrain::Terrain, x: f32, feet_y: f32, sea_y: f32) -> Option<f32> {
    let xi = x.floor() as i32;
    let mut y = (feet_y - 1.0).floor() as i32;
    if t.solid_at(xi, y) {
        for _ in 0..24 {
            if !t.solid_at(xi, y - 1) {
                return Some(y as f32);
            }
            y -= 1;
        }
        return Some(y as f32);
    }
    let bottom = (t.height() as f32).min(sea_y).ceil() as i32;
    while y < bottom {
        if t.solid_at(xi, y) {
            return Some(y as f32);
        }
        y += 1;
    }
    None
}

/// A gravestone's fall (#344): where it is drawn and how fast it is falling, world px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grave {
    /// Base of the stone, world y.
    pub y: f32,
    /// Fall speed, px/s.
    pub vy: f32,
    /// It sank into the sea or fell off the map: no longer drawn.
    pub gone: bool,
}

/// Gravity on a falling gravestone, px/s², and its top speed, px/s.
const GRAVE_G: f32 = 900.0;
const GRAVE_MAX_VY: f32 = 600.0;
/// With no sea, a grave falling into the open is dropped once this far below where it started.
const GRAVE_DROP_PX: f32 = 600.0;

/// Advance a grave by `dt` toward `floor` (see [`grave_floor`]); `sea_y` is where it vanishes
/// when nothing holds it. `start_y` is where it first stood. Returns whether it just went in.
pub fn step_grave(
    g: &mut Grave,
    floor: Option<f32>,
    sea_y: Option<f32>,
    start_y: f32,
    dt: f32,
) -> bool {
    if g.gone {
        return false;
    }
    match floor {
        // Ground rose under it (e.g. a girder painted there): it sits on top.
        Some(f) if g.y >= f => {
            g.y = f;
            g.vy = 0.0;
        }
        _ => {
            g.vy = (g.vy + GRAVE_G * dt).min(GRAVE_MAX_VY);
            g.y += g.vy * dt;
            if let Some(f) = floor {
                if g.y >= f {
                    g.y = f;
                    g.vy = 0.0;
                }
            } else if g.y >= sea_y.unwrap_or(start_y + GRAVE_DROP_PX) {
                g.gone = true;
                return true;
            }
        }
    }
    false
}

/// Ticks per second of the sim (for converting px/tick to px/s).
const TPS: f32 = 60.0;

/// A mole hopping into or out of a vehicle (#589).
#[derive(Clone, Copy, Debug)]
struct Hop {
    /// Scene clock when it started.
    born: f32,
    /// Getting in (from `from` to the seat) or out (from the seat to where it stands).
    entering: bool,
    /// Where its head was when it set off to get in.
    from: Vec2,
}

/// Seconds a hop into or out of a vehicle takes.
pub const HOP_S: f32 = 0.38;
/// A running helicopter's rotor raises dust from ground (or spray from the sea) this far
/// below its skids, world px (#589).
const DOWNWASH_PX: f32 = 110.0;
/// How long an erupting vent's jet lasts, seconds (#730).
pub const JET_S: f32 = 1.1;

/// A standing mole's head relative to its centre (the rig's body and head offsets).
fn head_of(centre: Vec2, radius: f32, facing: f32) -> Vec2 {
    centre + Vec2::new(-facing, radius + 0.5 - 17.5)
}

#[derive(Clone, Debug)]
struct WormAnim {
    walked: f32,
    /// Ground walked since its last footstep puff (#590).
    step_dust: f32,
    last_pos: Option<Vec2>,
    hurt_until: f32,
    /// Scene clock when it last fired, landed and died (#331).
    fired_at: f32,
    landed_at: f32,
    died_at: f32,
    /// It drowned (#335): it sinks flailing, then leaves no gravestone.
    drowned: bool,
    /// It left the world without reaching water (#584): nothing is drawn for it.
    lost: bool,
    /// Its gravestone, once shown, with where it first stood (#344).
    grave: Option<(Grave, f32)>,
    /// Movement mode last frame (landing and backflip starts are transitions).
    last_mode: Option<MovementMode>,
    /// Its fall speed while airborne (px/tick), for the landing's dust (#590).
    air_vy: f32,
    /// When the current backflip started, while it lasts.
    flip_from: Option<f32>,
    /// Spin while tumbling from a blast (#487), radians; eased back upright after.
    tumble: f32,
    /// Feet height when it last stood (#438): its shadow stays there while it's in the air.
    ground: Option<Vec2>,
    /// The rig's springs and gait (#442).
    rig: crate::rig::RigState,
    /// How it last held a weapon while aiming, and at what angle (#516): its action when
    /// it fires.
    hold: Option<(Hold, f32)>,
    /// The sprite in its paw then, and the length to draw it at (`None`: as drawn).
    held: Option<(String, Option<f32>)>,
    /// What it's reacting with, idling or emoting (#516), and when it starts (it may be a
    /// moment off, so a team's moles don't move as one).
    react: Option<(Reaction, f32)>,
    /// Since when it has stood about doing nothing else: idles come after a while.
    calm_since: f32,
    /// How many idles it has played, to vary the next.
    idles: u32,
    /// Since when its aim and place haven't changed (the watch, #516), and its last aim.
    still_since: f32,
    last_aim: f32,
}

impl Default for WormAnim {
    fn default() -> Self {
        WormAnim {
            walked: 0.0,
            step_dust: 0.0,
            last_pos: None,
            hurt_until: 0.0,
            fired_at: f32::NEG_INFINITY,
            landed_at: f32::NEG_INFINITY,
            died_at: f32::NEG_INFINITY,
            drowned: false,
            lost: false,
            grave: None,
            last_mode: None,
            air_vy: 0.0,
            flip_from: None,
            tumble: 0.0,
            ground: None,
            rig: Default::default(),
            hold: None,
            held: None,
            react: None,
            calm_since: 0.0,
            idles: 0,
            still_since: 0.0,
            last_aim: 0.0,
        }
    }
}

/// Seconds the recoil, landing squash and death animations last (#331).
const RECOIL_S: f32 = 0.18;
const LAND_S: f32 = 0.12;
const DIE_S: f32 = 0.44;
/// How long a drowning worm takes to sink out of sight, s, and how far it sinks, px.
const DROWN_S: f32 = 1.2;
const DROWN_PX: f32 = 26.0;
/// One backflip turn, s.
const FLIP_S: f32 = 0.55;
/// A mole's team outline (#510): how far out it reaches, world px (about 1.5 screen px at
/// play zoom on 1080p), its opacity, and the eight directions it is drawn in.
const OUTLINE_PX: f32 = 0.55;
/// The team glyph over each living mole's head, world px: small beside the mole now that
/// play zoom is closer (#510), but always there, so team never rests on colour (§11.4).
pub const MARKER_PX: f32 = 6.0;
const OUTLINE_ALPHA: f32 = 0.9;
const OUTLINE_DIRS: [[f32; 2]; 8] = [
    [1.0, 0.0],
    [-1.0, 0.0],
    [0.0, 1.0],
    [0.0, -1.0],
    [0.71, 0.71],
    [-0.71, 0.71],
    [0.71, -0.71],
    [-0.71, -0.71],
];

/// The aim frame (`worm/aim/0..=4`, at -90..=90 degrees in 45-degree steps) for an angle.
fn aim_frame(aim_deg: f32) -> usize {
    ((aim_deg.clamp(-90.0, 90.0) + 90.0) / 45.0).round() as usize
}

/// CPU-side scene state: animation clocks, presentation RNG, staged instances/particles.
pub struct SceneState {
    anims: BTreeMap<WormId, WormAnim>,
    /// When each launch pad (#692) last flung someone, scene time.
    pad_flings: BTreeMap<tt_proto::ObjectId, f32>,
    /// Erupting vents (#730): mouth, lava, and when it erupted (scene time); each jets
    /// spray or fire for [`JET_S`].
    jets: Vec<(Vec2, bool, f32)>,
    rng: PresentationRng,
    spawns: Vec<Particle>,
    instances: [Vec<SpriteInstance>; LAYERS],
    trail_accum: f32,
    time: f32,
    /// Turn of each projectile and object (#600), by [`gadget_key`]: integrated from its
    /// velocity while it flies, eased onto the ground's slope at rest.
    spins: BTreeMap<GadgetKey, f32>,
    /// Vehicle rigs' springs, wheels and rotors (#589).
    vehs: BTreeMap<tt_proto::VehicleId, crate::vehicle_rig::VehAnim>,
    /// Where each rider's head showed last frame, and at what scale (#589): boarding and
    /// leaving hop to and from it.
    seats: BTreeMap<tt_proto::WormId, (Vec2, f32)>,
    /// Moles hopping into or out of a vehicle (#589).
    hops: BTreeMap<tt_proto::WormId, Hop>,
    /// Helicopters last frame (#589), and the ground found under each by
    /// [`SceneState::read_terrain`]: its rotor's downwash raises dust there.
    rotors: Vec<(tt_proto::VehicleId, Vec2)>,
    /// The sea's surface (#515): splashes and wakes make waves the water pass draws.
    pub waves: crate::waves::Waves,
    below: BTreeMap<tt_proto::VehicleId, f32>,
    /// The longest fuse each lit charge has shown, s (#600): how far down its fuse burns.
    fuses: BTreeMap<GadgetKey, f32>,
    /// Blasts playing out (#72, #512).
    blasts: Vec<crate::blasts::Blast>,
    /// Each weapon's blast style, by `WeaponId` (#512);
    /// [`crate::Renderer::set_weapons`] sets it.
    pub blast_styles: Vec<crate::blasts::Style>,
    /// Counts blasts, to seed each one's arcs.
    blast_count: u32,
    /// Lingering smoke and bubbles (#512).
    puffs: Vec<crate::blasts::Puff>,
    /// Each material's debris colours (#513), from the terrain palette;
    /// [`crate::Renderer::set_terrain`] and `set_palette` set them.
    pub material_colors: [crate::debris::MatColors; 16],
    /// The ground round this frame's craters, in event order ([`SceneState::read_terrain`]).
    pending_ground: std::collections::VecDeque<std::sync::Arc<crate::debris::Ground>>,
    /// The ground under each `DebrisLanded` this frame (#520), in order.
    pending_landing: std::collections::VecDeque<std::sync::Arc<crate::debris::Ground>>,
    /// What the sea took (#515): crates, mines, barrels and vehicles the sim removed at
    /// the surface, drawn sinking.
    sinkers: Vec<Sinker>,
    /// Strike planes overhead (#662).
    planes: Vec<Plane>,
    /// Cooling crusts on lava (#515).
    crusts: Vec<Crust>,
    /// The last snapshot whose lava dips were splashed.
    dipped_tick: u64,
    /// The ground round each bullet's muzzle this frame, for its casing (#590).
    casing_ground: Vec<(Vec2, std::sync::Arc<crate::debris::Ground>)>,
    /// Clods thrown out of craters (#513).
    clods: Vec<crate::debris::Clod>,
    /// The graphics style (team colours follow it); [`crate::Renderer::set_style`] sets it.
    pub style: GraphicsStyle,
    /// The theme's dust and debris colour, linear RGB (§6.4);
    /// [`crate::Renderer::set_particle_tint`] sets it.
    pub particle_tint: [f32; 3],
    /// Red flecks when a mole is hurt (`misc.blood`, #523); [`SceneState::set_weapons`] reads
    /// it from the match's scheme.
    pub blood: bool,
    /// Weather motes (#440), drifting with the snapshot's wind.
    pub motes: crate::motes::Motes,
    /// Surface decoration (#577), rebuilt when the terrain or theme changes.
    pub decor: crate::decor::Decor,
    /// The world rectangle in view (with a margin), for culling decoration; `None` draws
    /// it all.
    pub view: Option<(Vec2, Vec2)>,
    /// The map's size, px (from [`SceneState::read_terrain`]).
    map: Vec2,
    /// The storm's edge as drawn (#695), eased toward the snapshot's.
    storm: f32,
    /// Tracers on screen (#511).
    tracers: Vec<crate::tracers::Tracer>,
    /// Each ray weapon's tracer look (#511); [`SceneState::set_weapons`] fills it.
    pub(crate) tracer_styles: BTreeMap<tt_proto::WeaponId, crate::tracers::TracerStyle>,
    /// Hits to react to (#516): who fired, who was hit, whether it died.
    hits: Vec<(WormId, WormId, bool)>,
    /// Emotes to play (#516): the sending team's palette index, and which.
    emotes: Vec<(u8, Reaction)>,
    /// The rooms of the map's structures and how much of each facade shows (#649).
    pub veils: crate::rooms::Veils,
}

/// How a utility crate's boon reads on the HUD (#365).
pub fn boon_label(b: tt_proto::Boon) -> String {
    match b {
        tt_proto::Boon::CrateSpy => "Crate Spy".to_string(),
        tt_proto::Boon::ExtraTime => format!("+{} s", tt_proto::EXTRA_TIME_S),
    }
}

/// Dust and debris colour without a theme: a mid soil brown (linear RGB).
pub const DEFAULT_PARTICLE_TINT: [f32; 3] = [0.42, 0.28, 0.16];

/// A theme's `particleTint` (§6.4) as linear RGB, or [`DEFAULT_PARTICLE_TINT`] if the
/// colour doesn't parse.
pub fn particle_tint(t: &tt_content::theme::Theme) -> [f32; 3] {
    t.particle_tint.rgb().map_or(DEFAULT_PARTICLE_TINT, |c| {
        let [r, g, b, _] = crate::terrain::srgb(c);
        [r, g, b]
    })
}

/// `a` moved fraction `k` of the way to `b`, with alpha `alpha`.
fn mix_rgb(a: [f32; 3], b: [f32; 3], k: f32, alpha: f32) -> [f32; 4] {
    [
        a[0] + (b[0] - a[0]) * k,
        a[1] + (b[1] - a[1]) * k,
        a[2] + (b[2] - a[2]) * k,
        alpha,
    ]
}

/// World px walked per full walk cycle (#409).
const WALK_STRIDE: f32 = 20.0;
/// Breath frames in the atlas (`worm/breathe/0..`), rest to full.
const BREATH_FRAMES: usize = 6;

/// The idle frame for mole `index` at `time` (#409): a slow breath (about 4 s, each mole on
/// its own phase), and a 0.13 s blink every few seconds.
/// How high a cheering winner is off the ground, px (#423): a 12 px hop every 0.7 s, each
/// mole on its own beat.
fn hop_height(time: f32, index: u32) -> f32 {
    let s = (time / 0.7 + index as f32 * 0.37).fract() / 0.6;
    if s < 1.0 {
        48.0 * s * (1.0 - s)
    } else {
        0.0
    }
}

fn idle_frame(time: f32, index: u32) -> String {
    let phase = index as f32 * 1.7;
    let period = 3.1 + (index % 5) as f32 * 0.45;
    if (time + phase).rem_euclid(period) < 0.13 {
        return "worm/blink".into();
    }
    let k = 0.5 - 0.5 * (time * 1.55 + phase).cos();
    format!(
        "worm/breathe/{}",
        (k * (BREATH_FRAMES - 1) as f32).round() as usize
    )
}

/// How long a fireball flipbook plays when the atlas doesn't say, s (#409, #512).
const BLAST_S: f32 = 0.60;
/// The fireball art's widest extent, as a fraction of its frame (58 of 64 px, #512).
const FIREBALL_SPAN: f32 = 58.0 / 64.0;
/// The fireball's widest extent over the crater's diameter (#512).
const FIREBALL_OVER: f32 = 1.15;
/// At most this many flipbooks play at once; a cluster's later blasts replace the oldest.
const MAX_BLASTS: usize = 24;
/// At most this many tracers show at once (a minigun's burst is 20).
const MAX_TRACERS: usize = 96;

impl Default for SceneState {
    fn default() -> Self {
        SceneState {
            anims: BTreeMap::new(),
            pad_flings: BTreeMap::new(),
            jets: Vec::new(),
            rng: PresentationRng::new(0x9E37_79B9_7F4A_7C15),
            spawns: Vec::new(),
            instances: Default::default(),
            trail_accum: 0.0,
            time: 0.0,
            spins: BTreeMap::new(),
            vehs: BTreeMap::new(),
            seats: BTreeMap::new(),
            hops: BTreeMap::new(),
            rotors: Vec::new(),
            waves: Default::default(),
            below: BTreeMap::new(),
            fuses: BTreeMap::new(),
            blasts: Vec::new(),
            blast_styles: Vec::new(),
            blast_count: 0,
            puffs: Vec::new(),
            material_colors: crate::debris::MatColors::table(
                &crate::terrain::TerrainPalette::grassland(),
            ),
            pending_ground: Default::default(),
            pending_landing: Default::default(),
            sinkers: Vec::new(),
            planes: Vec::new(),
            crusts: Vec::new(),
            dipped_tick: u64::MAX,
            casing_ground: Vec::new(),
            clods: Vec::new(),
            particle_tint: DEFAULT_PARTICLE_TINT,
            blood: false,
            style: GraphicsStyle::Classic,
            motes: Default::default(),
            decor: Default::default(),
            view: None,
            map: Vec2::ZERO,
            storm: 0.0,
            tracers: Vec::new(),
            tracer_styles: BTreeMap::new(),
            hits: Vec::new(),
            emotes: Vec::new(),
            veils: Default::default(),
        }
    }
}

impl SceneState {
    /// Take the map's structures (#649): every room starts hidden behind its facade.
    pub fn set_structures(&mut self, structures: &[tt_proto::Structure]) {
        self.veils.set(structures);
    }

    /// Open the rooms living moles are in and close the empty ones (#649); craters among
    /// `events` breach the rooms they reach. Call once a frame with the newest snapshot.
    pub fn update_rooms(&mut self, events: &[SimEvent], cur: &SceneSnapshot, now: f32) {
        let moles: Vec<Vec2> = cur
            .worms
            .iter()
            .filter(|w| w.mode != tt_sim::worm::MovementMode::Dead)
            .map(|w| w.pos)
            .collect();
        self.veils.update(events, &moles, now);
    }

    /// Play an emote (#516) for the team with palette index `palette`: the mole whose turn
    /// it is if the team is playing, else every one of its living moles.
    pub fn emote(&mut self, palette: u8, what: Reaction) {
        self.emotes.push((palette, what));
    }

    /// Learn each weapon's tracer look (#511) from the match's content. Without it every ray
    /// draws as a plain bullet.
    pub fn set_weapons(&mut self, content: &Content) {
        self.blood = content.scheme.as_ref().is_some_and(|s| s.def.misc.blood);
        self.tracer_styles = content
            .weapons
            .iter()
            .filter(|(_, w)| {
                matches!(w.launch, tt_content::weapon::LaunchKind::Hitscan(_))
                    || w.effects
                        .iter()
                        .any(|e| matches!(e, tt_content::weapon::EffectSpec::Beam(_)))
            })
            .map(|(id, w)| (id, crate::tracers::TracerStyle::for_weapon(w)))
            .collect();
    }

    /// An element reacted with the world (#689): burning wood throws embers and smoke,
    /// melting ice steams, a quenched flame hisses up steam, a freeze throws frost, and
    /// lightning crackles along the water and metal it ran through.
    fn on_reacted(&mut self, kind: tt_proto::Reaction, points: &[tt_proto::IVec2], hit: u8) {
        use tt_proto::Reaction as R;
        let at = |p: &tt_proto::IVec2| Vec2::new(p.x as f32 + 0.5, p.y as f32 + 0.5);
        match kind {
            R::Burn => {
                for p in points.iter().step_by(3) {
                    self.burst(
                        ParticleKind::Spark,
                        at(p),
                        2,
                        (20.0, 60.0),
                        (0.3, 0.7),
                        (1.0, 2.0),
                        [3.0, 1.4, 0.4, 1.0],
                        Vec2::new(0.0, -50.0),
                    );
                    self.burst(
                        ParticleKind::Smoke,
                        at(p),
                        1,
                        (5.0, 15.0),
                        (1.0, 2.0),
                        (6.0, 11.0),
                        [0.25, 0.22, 0.2, 0.45],
                        Vec2::new(0.0, -30.0),
                    );
                }
            }
            R::Melt | R::Quench => {
                for p in points.iter().step_by(4) {
                    self.burst(
                        ParticleKind::Smoke,
                        at(p),
                        1,
                        (5.0, 20.0),
                        (0.6, 1.2),
                        (5.0, 9.0),
                        [0.92, 0.94, 0.97, 0.4],
                        Vec2::new(0.0, -40.0),
                    );
                }
            }
            R::Freeze => {
                for p in points.iter().step_by(2) {
                    self.burst(
                        ParticleKind::Spark,
                        at(p),
                        1,
                        (10.0, 40.0),
                        (0.3, 0.6),
                        (1.0, 2.0),
                        [1.6, 2.2, 2.8, 1.0],
                        Vec2::new(0.0, -20.0),
                    );
                }
            }
            R::Conduct => {
                let strength = 1.0 + hit as f32 * 0.5;
                for p in points {
                    self.burst(
                        ParticleKind::Spark,
                        at(p),
                        2,
                        (40.0, 120.0),
                        (0.08, 0.2),
                        (1.0, 2.0),
                        [2.0 * strength, 2.6 * strength, 3.4 * strength, 1.0],
                        Vec2::ZERO,
                    );
                }
            }
        }
    }

    /// A ray's tracer and the puff where it stopped (#511).
    fn on_ray(&mut self, weapon: tt_proto::WeaponId, from: Vec2, to: Vec2, end: tt_proto::RayEnd) {
        use crate::tracers::{Impact, Tracer, TracerStyle};
        use ParticleKind::*;
        let style = self
            .tracer_styles
            .get(&weapon)
            .copied()
            .unwrap_or(TracerStyle::Bullet);
        if self.tracers.len() >= MAX_TRACERS {
            self.tracers.remove(0);
        }
        let seed = (self.rng.unit() * u32::MAX as f32) as u32;
        self.tracers.push(Tracer::new(from, to, style, seed));
        // A brass casing kicks out of the gun, up and backwards, and rattles to rest (#590).
        if matches!(style, TracerStyle::Bullet | TracerStyle::Burst) {
            let ground = self
                .casing_ground
                .iter()
                .find(|(p, _)| p.distance(from) < 24.0)
                .map(|(_, g)| g.clone());
            if let Some(ground) = ground {
                if self.clods.len() >= crate::debris::MAX_CLODS {
                    self.clods.remove(0);
                }
                let back = -(to - from).x.signum();
                let a = -std::f32::consts::FRAC_PI_2 + back * self.rng.range(0.25, 0.7);
                let speed = self.rng.range(70.0, 120.0);
                let brass = [0.95, 0.68, 0.24];
                self.clods.push(crate::debris::Clod::new(
                    from + Vec2::new(back * 2.0, -2.0),
                    Vec2::new(a.cos(), a.sin()) * speed,
                    1.5,
                    brass,
                    1,
                    self.rng.range(18.0, 30.0) * back,
                    ground,
                ));
            }
        }
        let d = to - from;
        let len = d.length();
        let dir = d.normalize_or_zero();
        // Particles along the line for the beams that are made of stuff.
        let along = |s: &mut Self, every: f32, cap: usize, f: &mut dyn FnMut(&mut Self, Vec2)| {
            let n = ((len / every) as usize).clamp(1, cap);
            for i in 0..n {
                let t = (i as f32 + s.rng.unit()) / n as f32;
                f(s, from + d * t);
            }
        };
        match style {
            TracerStyle::Rail => along(self, 14.0, 60, &mut |s, p| {
                s.burst(
                    Spark,
                    p,
                    1,
                    (5.0, 30.0),
                    (0.3, 0.7),
                    (1.5, 3.0),
                    [1.2, 2.2, 3.2, 1.0],
                    Vec2::ZERO,
                )
            }),
            TracerStyle::Frost => along(self, 10.0, 60, &mut |s, p| {
                s.burst(
                    Smoke,
                    p,
                    1,
                    (5.0, 25.0),
                    (0.5, 1.0),
                    (4.0, 8.0),
                    [0.75, 0.9, 1.0, 0.45],
                    Vec2::new(0.0, -10.0),
                )
            }),
            TracerStyle::Flame => along(self, 4.0, 60, &mut |s, p| {
                s.burst(
                    Spark,
                    p,
                    1,
                    (10.0, 50.0),
                    (0.15, 0.4),
                    (3.0, 6.0),
                    [4.0, 1.8, 0.4, 1.0],
                    dir * 90.0,
                );
                if s.rng.unit() < 0.25 {
                    s.burst(
                        Smoke,
                        p,
                        1,
                        (5.0, 20.0),
                        (0.4, 0.8),
                        (6.0, 10.0),
                        [0.3, 0.27, 0.25, 0.5],
                        Vec2::new(0.0, -30.0),
                    );
                }
            }),
            _ => {}
        }
        // The puff, kicked back toward the shooter.
        let back = -dir * 60.0;
        let tint = self.particle_tint;
        match Impact::of(end) {
            Impact::None => {}
            Impact::Dirt => {
                self.burst(
                    Debris,
                    to,
                    6,
                    (40.0, 140.0),
                    (0.4, 0.8),
                    (2.0, 3.5),
                    [tint[0], tint[1], tint[2], 1.0],
                    back + Vec2::new(0.0, -80.0),
                );
                self.burst(
                    Smoke,
                    to,
                    3,
                    (10.0, 40.0),
                    (0.3, 0.6),
                    (5.0, 8.0),
                    mix_rgb(tint, [0.7, 0.65, 0.55], 0.5, 0.5),
                    back * 0.3,
                );
            }
            Impact::Snow => {
                self.burst(
                    Smoke,
                    to,
                    5,
                    (15.0, 60.0),
                    (0.4, 0.8),
                    (5.0, 9.0),
                    [0.95, 0.97, 1.0, 0.7],
                    back * 0.5,
                );
            }
            Impact::Stone => {
                self.burst(
                    Debris,
                    to,
                    5,
                    (60.0, 180.0),
                    (0.3, 0.6),
                    (1.5, 3.0),
                    [0.45, 0.44, 0.42, 1.0],
                    back + Vec2::new(0.0, -60.0),
                );
                self.burst(
                    Spark,
                    to,
                    4,
                    (60.0, 200.0),
                    (0.08, 0.2),
                    (1.5, 2.5),
                    [4.0, 3.0, 1.6, 1.0],
                    back,
                );
                self.burst(
                    Smoke,
                    to,
                    2,
                    (10.0, 30.0),
                    (0.3, 0.6),
                    (5.0, 8.0),
                    [0.6, 0.6, 0.6, 0.5],
                    back * 0.3,
                );
            }
            Impact::Ice => {
                self.burst(
                    Debris,
                    to,
                    8,
                    (60.0, 200.0),
                    (0.3, 0.7),
                    (1.5, 3.0),
                    [0.75, 0.9, 1.1, 1.0],
                    back + Vec2::new(0.0, -60.0),
                );
            }
            Impact::Metal => {
                self.burst(
                    Spark,
                    to,
                    10,
                    (80.0, 260.0),
                    (0.1, 0.3),
                    (1.5, 2.5),
                    [5.0, 3.6, 1.6, 1.0],
                    back,
                );
            }
            Impact::Embers => {
                self.burst(
                    Spark,
                    to,
                    8,
                    (20.0, 90.0),
                    (0.3, 0.8),
                    (2.0, 3.5),
                    [4.0, 1.4, 0.3, 1.0],
                    Vec2::new(0.0, -60.0),
                );
            }
            Impact::Mole => {
                self.burst(
                    Smoke,
                    to,
                    4,
                    (15.0, 50.0),
                    (0.25, 0.5),
                    (4.0, 7.0),
                    [0.9, 0.88, 0.85, 0.6],
                    back * 0.4,
                );
            }
        }
    }

    /// Advance a thrown thing's turn by `dt` seconds (#600): flying, at `rate` rad/s per
    /// px/tick of horizontal speed, so it tumbles smoothly, reverses on a bounce and stops at
    /// rest (integrated rather than `time × speed`, which jumped whenever the speed changed);
    /// at rest on the ground (`tilt`), eased onto the slope so it lies on the terrain.
    fn spin(&mut self, key: GadgetKey, vel: Vec2, tilt: Option<f32>, rate: f32, dt: f32) -> f32 {
        use core::f32::consts::{PI, TAU};
        let a = self.spins.entry(key).or_insert(tilt.unwrap_or(0.0));
        match tilt {
            Some(t) => {
                let d = (t - *a + PI).rem_euclid(TAU) - PI;
                *a += d * (1.0 - (-14.0 * dt).exp());
            }
            _ => *a += vel.x * rate * dt,
        }
        *a = (*a + PI).rem_euclid(TAU) - PI;
        *a
    }

    /// A mine's light (#600) at `at`: armed, a short red blip every 1.2 s (staggered by
    /// the mine); its fuse burning, a fast hard blink with a glow; a dud, dark.
    /// A device (#692) at `centre`: its sprite on the ground (facing its way, tilted with
    /// the slope at rest, tumbling when thrown), a light in its team's colour, its moving
    /// parts, and smoke and sparks as it wears out.
    fn device(&mut self, atlas: &GpuAtlas, o: &ObjSnap, centre: Vec2, r: f32, dt: f32, time: f32) {
        use tt_content::weapon::EntityKind as K;
        let region = object_region(o.kind);
        if !atlas.has(region) {
            return;
        }
        let rot = self.spin(gadget_key(1, o.id.0), o.vel, o.tilt, 2.0, dt);
        let (s, c) = rot.sin_cos();
        let turn = |v: Vec2| Vec2::new(v.x * c - v.y * s, v.x * s + v.y * c);
        let base = centre + turn(Vec2::new(0.0, r));
        let flip = if o.facing < 0 { -1.0 } else { 1.0 };
        let team = o
            .palette
            .map(|p| team_color_linear(p, self.style))
            .unwrap_or([0.9, 0.9, 0.9]);
        let phase = time + o.id.0.index as f32 * 0.41;
        if o.tilt.is_some() {
            self.contact_shadow(atlas, base + Vec2::new(0.0, 0.5), 13.0, 0.5);
        }
        // A launch pad squashes and springs back after a fling.
        let since = self.pad_flings.get(&o.id).map_or(9.0, |t| time - t);
        let mut inst = SpriteInstance::new(atlas.region(region), base, rot, flip, [1.0; 4]);
        if o.kind == K::LaunchPad && since < 0.4 {
            let k = 1.0 + 0.35 * (since * 25.0).sin() * (1.0 - since / 0.4);
            inst.size[1] *= k;
        }
        self.instances[Layer::Main as usize].push(inst);
        // The team light: on the sentry's body, the dome's emitter, the beacon's lamp.
        let light_at = base
            + turn(match o.kind {
                K::Sentry => Vec2::new(-1.5 * flip, -9.6),
                K::Dome => Vec2::new(0.0, -4.7),
                K::LaunchPad => Vec2::new(0.0, -2.0),
                K::Beacon => Vec2::new(0.0, -13.1),
                _ => Vec2::new(-3.0 * flip, -5.6),
            });
        let blink = match o.kind {
            K::Beacon => 0.5 + 0.5 * (phase * 6.0).sin(),
            _ => 0.6 + 0.4 * (phase * 2.2).sin(),
        };
        if atlas.has("obj/mine/led") {
            self.instances[Layer::Main as usize].push(SpriteInstance::new(
                atlas.region("obj/mine/led"),
                light_at,
                0.0,
                1.0,
                [team[0] * 3.0, team[1] * 3.0, team[2] * 3.0, 1.0],
            ));
        }
        if atlas.has("fx/glow") {
            self.instances[Layer::Overlay as usize].push(
                SpriteInstance::new(
                    atlas.region("fx/glow"),
                    light_at,
                    0.0,
                    1.0,
                    [team[0] * 2.0, team[1] * 2.0, team[2] * 2.0, 0.45 * blink],
                )
                .sized(Vec2::splat(9.0)),
            );
        }
        match o.kind {
            // The dome's shield: a faint bubble that shimmers, brighter at its rim.
            K::Dome if atlas.has("fx/ring") && atlas.has("fx/glow") => {
                let d = to_f32(tt_sim::devices::DOME_RADIUS) * 2.0;
                let shimmer = 0.8 + 0.2 * (phase * 3.0).sin();
                let c = [0.55, 0.8, 1.2];
                self.instances[Layer::Overlay as usize].push(
                    SpriteInstance::new(
                        atlas.region("fx/glow"),
                        base,
                        0.0,
                        1.0,
                        [c[0], c[1], c[2], 0.12 * shimmer * o.health.max(0.3)],
                    )
                    .sized(Vec2::splat(d)),
                );
                self.instances[Layer::Overlay as usize].push(
                    SpriteInstance::new(
                        atlas.region("fx/ring"),
                        base,
                        phase * 0.3,
                        1.0,
                        [c[0], c[1], c[2], 0.35 * shimmer * o.health.max(0.3)],
                    )
                    .sized(Vec2::splat(d)),
                );
            }
            // The beacon's beam: a thin column of light up into the sky for the crate.
            K::Beacon if atlas.has("hud/white") && o.tilt.is_some() => {
                let h = 220.0;
                let mut beam = SpriteInstance::new(
                    atlas.region("hud/white"),
                    light_at,
                    0.0,
                    1.0,
                    [1.6, 1.1, 0.5, 0.18 * (0.6 + 0.4 * blink)],
                );
                beam.pivot = [0.5, 1.0];
                beam.size = [2.0, h];
                self.instances[Layer::Overlay as usize].push(beam);
            }
            _ => {}
        }
        // Wear: smoke under half health, sparks under a quarter.
        if o.health < 0.5 && (phase * 3.0).fract() < dt * 3.0 {
            self.burst(
                ParticleKind::Smoke,
                base + turn(Vec2::new(0.0, -6.0)),
                1,
                (4.0, 10.0),
                (0.8, 1.4),
                (2.0, 4.0),
                [0.25, 0.25, 0.25, 0.5],
                Vec2::new(0.0, -20.0),
            );
        }
        if o.health < 0.25 && (phase * 1.3).fract() < dt * 1.3 {
            self.burst(
                ParticleKind::Spark,
                base + turn(Vec2::new(0.0, -5.0)),
                4,
                (30.0, 80.0),
                (0.2, 0.4),
                (0.8, 1.4),
                [3.0, 2.0, 0.8, 1.0],
                Vec2::new(0.0, 120.0),
            );
        }
    }

    fn mine_light(&mut self, atlas: &GpuAtlas, o: &ObjSnap, at: Vec2, time: f32) {
        if !atlas.has("obj/mine/led") {
            return;
        }
        let phase = time + o.id.0.index as f32 * 0.37;
        let (on, glow) = if o.dud {
            (false, 0.0)
        } else if o.triggered {
            let on = (phase * 9.0).fract() < 0.55;
            (on, if on { 1.0 } else { 0.0 })
        } else {
            let on = phase.rem_euclid(1.2) < 0.14;
            (on, if on { 0.45 } else { 0.0 })
        };
        let tint = match (o.dud, on) {
            (true, _) => [0.18, 0.06, 0.05, 1.0],
            (false, true) => [4.0, 0.55, 0.35, 1.0],
            (false, false) => [0.55, 0.08, 0.06, 1.0],
        };
        self.instances[Layer::Main as usize].push(SpriteInstance::new(
            atlas.region("obj/mine/led"),
            at,
            0.0,
            1.0,
            tint,
        ));
        if glow > 0.0 && atlas.has("fx/glow") {
            let size = 7.0 + 5.0 * glow;
            self.instances[Layer::Overlay as usize].push(
                SpriteInstance::new(
                    atlas.region("fx/glow"),
                    at,
                    0.0,
                    1.0,
                    [2.5, 0.35, 0.2, 0.55 * glow],
                )
                .sized(Vec2::splat(size)),
            );
        }
    }

    /// A jetpack (#600) on the back of the mole `w` centred at `pos`, turned `rot`,
    /// facing `facing`. `dv` is its change of velocity over the last tick: against
    /// gravity it's thrusting up, sideways it's steering. Full flames while thrusting, a
    /// small flame coasting, a pilot light parked on the ground.
    #[allow(clippy::too_many_arguments)]
    fn jetpack(
        &mut self,
        atlas: &GpuAtlas,
        w: &WormSnap,
        pos: Vec2,
        rot: f32,
        facing: f32,
        dv: Vec2,
        time: f32,
    ) {
        let turn = |v: Vec2| Vec2::from_angle(rot).rotate(v);
        // Strapped to its back, sticking out past the body so it reads.
        const PACK: f32 = 1.35;
        let centre = pos + turn(Vec2::new(-facing * 7.0, -1.0));
        let lean = rot - facing * 0.22;
        let pack =
            SpriteInstance::new(atlas.region("mole/jetpack"), centre, lean, facing, [1.0; 4]);
        let size = Vec2::new(pack.size[0], pack.size[1]) * PACK;
        self.instances[Layer::Main as usize].push(pack.sized(size));
        let flying = w.mode == MovementMode::Jetpack;
        let power = if !flying {
            0.22
        } else if dv.y < 0.06 || dv.x.abs() > 0.01 {
            1.0
        } else {
            0.4
        };
        let down = Vec2::from_angle(lean).rotate(Vec2::new(0.0, 1.0));
        for nx in [-1.6, 1.6] {
            let nozzle = centre + Vec2::from_angle(lean).rotate(Vec2::new(nx * facing, 4.4) * PACK);
            let flick = 0.8 + 0.2 * (time * 41.0 + nx).sin() * (time * 29.0).cos();
            let len = (4.0 + 16.0 * power) * flick;
            if atlas.has("fx/glow") {
                // A hot core and a longer orange plume, both pointing down the nozzle.
                for (l, wid, tint) in [
                    (len, 5.0, [3.0, 1.3, 0.35, 0.9]),
                    (len * 0.55, 2.6, [4.0, 3.2, 1.6, 1.0]),
                ] {
                    self.instances[Layer::Main as usize].push(
                        SpriteInstance::new(
                            atlas.region("fx/glow"),
                            nozzle + down * (l * 0.45),
                            lean,
                            1.0,
                            tint,
                        )
                        .sized(Vec2::new(wid * (0.6 + 0.4 * power), l)),
                    );
                }
            }
            if self.rng.unit() < 0.25 + 0.6 * power {
                let tip = nozzle + down * len * 0.8;
                self.burst(
                    ParticleKind::Spark,
                    tip,
                    1,
                    (20.0, 60.0 * power + 10.0),
                    (0.1, 0.25),
                    (1.0, 2.2),
                    [3.0, 1.4, 0.35, 1.0],
                    down * 90.0 * power,
                );
                if power > 0.5 && self.rng.unit() < 0.35 {
                    self.burst(
                        ParticleKind::Smoke,
                        tip,
                        1,
                        (4.0, 10.0),
                        (0.5, 0.9),
                        (3.0, 5.0),
                        [0.6, 0.58, 0.55, 0.35],
                        down * 30.0,
                    );
                }
            }
        }
    }

    /// A vehicle's rider (#589): through a hatch, its body and eyes at `head` (the turret
    /// drawn after hides all but its head); at a window, just its eyes. Scaled `s`.
    #[allow(clippy::too_many_arguments)]
    fn rider(
        &mut self,
        atlas: &GpuAtlas,
        w: &WormSnap,
        head: Vec2,
        facing: f32,
        rot: f32,
        s: f32,
        body: bool,
    ) {
        let turn = |v: Vec2| Vec2::from_angle(rot).rotate(Vec2::new(v.x * facing, v.y) * s);
        let mut push = |name: &str, at: Vec2| {
            if atlas.has(name) {
                let r = atlas.region(name);
                self.instances[Layer::Main as usize].push(
                    SpriteInstance::new(r, at, rot, facing, [1.0; 4]).sized(Vec2::from(r.size) * s),
                );
            }
        };
        if body {
            // The body's pivot sits 17.5 px under the head (`rig::HEAD`).
            push("mole/body", head + turn(Vec2::new(0.0, 17.5)));
        }
        push("mole/eyes/white", head);
        let look = Vec2::new(w.aim_deg.to_radians().cos(), -w.aim_deg.to_radians().sin());
        push("mole/pupils", head + turn(look * 0.9));
    }

    /// A vehicle's running effects (#589): exhaust, a hovercraft's spray, a drill's sparks
    /// and spoil, a submarine's bubbles, and smoke and sparks once it's badly hurt. `place`
    /// turns its art units into world px.
    fn vehicle_fx(
        &mut self,
        kind: crate::vehicle_rig::Kind,
        v: &VehSnap,
        anim: &crate::vehicle_rig::VehAnim,
        place: &dyn Fn(Vec2) -> Vec2,
        dt: f32,
    ) {
        use crate::vehicle_rig::Kind;
        let running = v.rider.is_some() && (v.fuel_max <= 0.0 || v.fuel > 0.0);
        let back = Vec2::new(-v.facing, 0.0);
        let speed = v.vel.x.abs();
        if running {
            if let Some(pipe) = match kind {
                Kind::Tank => Some(Vec2::new(-14.0, -9.0)),
                Kind::DrillRig => Some(Vec2::new(-10.5, -9.5)),
                _ => None,
            } {
                if self.rng.unit() < dt * (5.0 + speed * 12.0) {
                    self.burst(
                        ParticleKind::Smoke,
                        place(pipe),
                        1,
                        (6.0, 16.0),
                        (0.6, 1.2),
                        (2.5, 4.0),
                        [0.45, 0.43, 0.4, 0.4],
                        back * 20.0 + Vec2::new(0.0, -25.0),
                    );
                }
            }
            match kind {
                Kind::Hovercraft if speed > 0.2 && self.rng.unit() < dt * 40.0 => {
                    let side = if self.rng.unit() < 0.5 { -1.0 } else { 1.0 };
                    self.burst(
                        ParticleKind::Droplet,
                        place(Vec2::new(13.0 * side, -1.0)),
                        2,
                        (30.0, 70.0),
                        (0.3, 0.6),
                        (1.2, 2.2),
                        [0.85, 0.92, 1.0, 0.7],
                        back * 40.0 + Vec2::new(0.0, -50.0),
                    );
                }
                Kind::DrillRig if v.grounded && anim.spin_rate > 8.0 => {
                    let tip = place(Vec2::new(19.0, -10.0));
                    if self.rng.unit() < dt * (6.0 + speed * 60.0) {
                        self.burst(
                            ParticleKind::Spark,
                            tip,
                            2,
                            (40.0, 110.0),
                            (0.1, 0.3),
                            (1.0, 1.8),
                            [3.0, 1.8, 0.6, 1.0],
                            Vec2::new(0.0, -40.0),
                        );
                    }
                    if speed > 0.1 && self.rng.unit() < dt * 25.0 {
                        let tint = self.particle_tint;
                        self.burst(
                            ParticleKind::Debris,
                            tip,
                            1,
                            (30.0, 80.0),
                            (0.3, 0.6),
                            (1.5, 2.5),
                            [tint[0], tint[1], tint[2], 1.0],
                            back * 50.0 + Vec2::new(0.0, -60.0),
                        );
                    }
                }
                Kind::Submarine if self.rng.unit() < dt * (4.0 + speed * 30.0) => {
                    self.burst(
                        ParticleKind::Droplet,
                        place(Vec2::new(-17.5, -5.0)),
                        1,
                        (5.0, 15.0),
                        (0.4, 0.8),
                        (1.5, 2.5),
                        [0.75, 0.9, 1.0, 0.75],
                        back * 20.0 + Vec2::new(0.0, -35.0),
                    );
                }
                _ => {}
            }
        }
        // Badly hurt: dark smoke from the hull, sparks when nearly wrecked.
        if v.health < 0.5 && self.rng.unit() < dt * (1.0 - v.health) * 10.0 {
            self.burst(
                ParticleKind::Smoke,
                place(Vec2::new(0.0, -12.0)),
                1,
                (5.0, 15.0),
                (0.9, 1.6),
                (3.0, 5.0),
                [0.2, 0.19, 0.18, 0.55],
                Vec2::new(0.0, -30.0),
            );
        }
        if v.health < 0.25 && self.rng.unit() < dt * 3.0 {
            self.burst(
                ParticleKind::Spark,
                place(Vec2::new(4.0, -10.0)),
                3,
                (30.0, 90.0),
                (0.1, 0.3),
                (1.0, 1.8),
                [3.0, 2.0, 0.8, 1.0],
                Vec2::new(0.0, -30.0),
            );
        }
    }

    /// The sudden-death storm (#695): a dark wall of churning cloud over each side of the
    /// map up to where it has closed in, billowing at its inner edge, lit from inside by
    /// lightning, rain driving through it. It eases in over a second as it advances.
    fn draw_storm(&mut self, atlas: &GpuAtlas, target: f32, dt: f32, time: f32) {
        if target <= 0.0 {
            self.storm = 0.0;
            return;
        }
        self.storm += (target - self.storm) * (1.0 - (-dt * 2.5).exp());
        if !atlas.has("hud/white") || self.map.x <= 0.0 {
            return;
        }
        let edge = self.storm;
        let top = -1024.0;
        let h = self.map.y + 2048.0;
        let white = atlas.region("hud/white");
        let smoke = atlas.has("fx/smoke").then(|| atlas.region("fx/smoke"));
        let glow = atlas.has("fx/glow").then(|| atlas.region("fx/glow"));
        let streak = atlas.has("fx/streak").then(|| atlas.region("fx/streak"));
        let hash = |a: f32| ((a * 12.9898).sin() * 43_758.547).fract().abs();
        let cloud = [0.045, 0.04, 0.06];
        let layer = &mut self.instances[Layer::Overlay as usize];
        for side in [-1.0f32, 1.0] {
            // From far past the map's side to the storm's edge; `inward` points at the eye.
            let (outer, inner) = if side < 0.0 {
                (-1024.0, edge)
            } else {
                (self.map.x + 1024.0, self.map.x - edge)
            };
            let inward = -side;
            let width = (inner - outer).abs();
            // The body: nearly opaque well inside (the sky is HDR-bright, so anything less
            // reads as grey fog), thinning toward the edge over `FADE` px.
            const FADE: f32 = 120.0;
            const BANDS: usize = 24;
            let body_w = (width - FADE).max(0.0);
            layer.push(
                SpriteInstance::new(
                    white,
                    Vec2::new(outer - inward * -body_w / 2.0, top + h / 2.0),
                    0.0,
                    1.0,
                    [cloud[0], cloud[1], cloud[2], 0.95],
                )
                .sized(Vec2::new(body_w, h)),
            );
            // A smooth ramp: thin bands whose alphas compose to a smoothstep.
            let bw = FADE / BANDS as f32;
            let mut covered = 0.0f32;
            for k in 0..BANDS {
                let f = (k as f32 + 1.0) / BANDS as f32;
                let want = 0.95 * f * f * (3.0 - 2.0 * f);
                // This band and every band further in overlap it: draw only what's missing.
                let a = ((want - covered) / (1.0 - covered)).clamp(0.0, 1.0);
                covered = want;
                let from = inner - inward * (bw * k as f32);
                let span = FADE - bw * k as f32;
                layer.push(
                    SpriteInstance::new(
                        white,
                        Vec2::new(from - inward * span / 2.0, top + h / 2.0),
                        0.0,
                        1.0,
                        [cloud[0], cloud[1], cloud[2], a],
                    )
                    .sized(Vec2::new(span, h)),
                );
            }
            // Billows rolling along the edge and churning inside: big smoke puffs turning
            // slowly, bobbing, swelling and shrinking.
            if let Some(smoke) = smoke {
                let n = ((h / 70.0) as usize).min(160);
                for i in 0..n {
                    let s = i as f32 + side * 0.37;
                    let depth = hash(s) * 260.0;
                    let r = 70.0 + hash(s + 0.5) * 90.0;
                    let drift = (time * (0.15 + 0.2 * hash(s + 1.1))
                        + hash(s + 2.0) * std::f32::consts::TAU)
                        .sin();
                    let x = inner - inward * (depth - 30.0 + 22.0 * drift);
                    let y = top
                        + (i as f32 + 0.5) * h / n as f32
                        + 30.0 * (time * 0.23 + hash(s + 3.0) * std::f32::consts::TAU).cos();
                    let swell =
                        1.0 + 0.12 * (time * 0.6 + hash(s + 4.0) * std::f32::consts::TAU).sin();
                    let shade = 0.6 + 0.6 * hash(s + 5.0);
                    layer.push(
                        SpriteInstance::new(
                            smoke,
                            Vec2::new(x, y),
                            time * 0.08 * (hash(s + 6.0) - 0.5)
                                + hash(s + 7.0) * std::f32::consts::TAU,
                            1.0,
                            [
                                cloud[0] * shade * 2.2,
                                cloud[1] * shade * 2.2,
                                cloud[2] * shade * 2.6,
                                0.9,
                            ],
                        )
                        .sized(Vec2::splat(2.0 * r * swell)),
                    );
                }
            }
            // Lightning: now and then a flash inside the cloud and a bolt down its edge.
            let beat = time * 0.45 + if side < 0.0 { 0.0 } else { 0.5 };
            let phase = beat.fract();
            if phase < 0.09 {
                let n = beat.floor();
                let fade = 1.0 - phase / 0.09;
                let flicker = if (phase * 60.0) as i32 % 3 == 1 {
                    0.35
                } else {
                    1.0
                };
                let y = top + 1024.0 + hash(n * 3.3 + side) * (self.map.y * 0.6);
                let x = inner - inward * (40.0 + hash(n * 5.1 + side) * 180.0);
                if let Some(glow) = glow {
                    layer.push(
                        SpriteInstance::new(
                            glow,
                            Vec2::new(x, y),
                            0.0,
                            1.0,
                            [1.4, 1.3, 2.4, 0.55 * fade * flicker],
                        )
                        .sized(Vec2::splat(520.0)),
                    );
                }
                if let Some(streak) = streak {
                    let mut at = Vec2::new(x, y - 140.0);
                    for seg in 0..5 {
                        let to = at + Vec2::new((hash(n + seg as f32 * 1.7) - 0.5) * 70.0, 70.0);
                        let d = to - at;
                        layer.push(
                            SpriteInstance::new(
                                streak,
                                (at + to) / 2.0,
                                d.y.atan2(d.x),
                                1.0,
                                [3.0 * flicker, 2.9 * flicker, 4.5 * flicker, fade],
                            )
                            .sized(Vec2::new(d.length() + 4.0, 5.0)),
                        );
                        at = to;
                    }
                }
            }
            // The edge: a thin band of cold light where the cloud meets clear air.
            let flick = 0.5 + 0.3 * ((time * 1.7 + side).sin() * (time * 5.3).cos()).abs();
            layer.push(
                SpriteInstance::new(
                    white,
                    Vec2::new(inner, top + h / 2.0),
                    0.0,
                    1.0,
                    [0.5 * flick, 0.5 * flick, 0.9 * flick, 0.35],
                )
                .sized(Vec2::new(2.0, h)),
            );
            // Driving rain, slanting in toward the eye.
            let n = (width * h / 9000.0).clamp(0.0, 700.0) as usize;
            for i in 0..n {
                let s = i as f32 + side * 0.61;
                let x = outer.min(inner) + hash(s + 8.0) * width;
                let y = top + ((hash(s + 9.0) * h + time * 1100.0) % h);
                let a = 0.25 + 0.3 * hash(s + 10.0);
                layer.push(
                    SpriteInstance::new(
                        white,
                        Vec2::new(x, y),
                        std::f32::consts::FRAC_PI_2 + inward * 0.3,
                        1.0,
                        [0.6, 0.64, 0.78, a],
                    )
                    .sized(Vec2::new(26.0, 1.3)),
                );
            }
        }
    }

    /// A burning fuse (#600) on something drawn at `pos` turned `rot`: from `top` (its
    /// root, relative to the sprite's pivot) it curls up and out, `left` of its full
    /// length still to burn, with a flickering spark and a spray of sparks at the end.
    fn fuse(&mut self, atlas: &GpuAtlas, pos: Vec2, rot: f32, top: Vec2, left: f32, time: f32) {
        if !atlas.has("hud/white") {
            return;
        }
        let (s, c) = rot.sin_cos();
        let turn = |v: Vec2| Vec2::new(v.x * c - v.y * s, v.x * s + v.y * c);
        let root = pos + turn(top);
        // A short curl: two segments, the second bending over.
        let full = [Vec2::new(0.6, -3.0), Vec2::new(2.4, -1.6)];
        let total: f32 = full.iter().map(|v| v.length()).sum();
        let mut remaining = total * left;
        let mut at = root;
        for seg in full {
            if remaining <= 0.0 {
                break;
            }
            let len = seg.length().min(remaining);
            remaining -= len;
            let d = turn(seg.normalize_or_zero());
            let end = at + d * len;
            self.instances[Layer::Main as usize].push(
                SpriteInstance::new(
                    atlas.region("hud/white"),
                    (at + end) / 2.0,
                    d.y.atan2(d.x),
                    1.0,
                    [0.16, 0.13, 0.1, 1.0],
                )
                .sized(Vec2::new(len + 0.4, 0.85)),
            );
            at = end;
        }
        // The spark, flickering.
        let flick = 0.75 + 0.25 * (time * 37.0).sin() * (time * 23.0).cos();
        if atlas.has("fx/glow") {
            self.instances[Layer::Overlay as usize].push(
                SpriteInstance::new(
                    atlas.region("fx/glow"),
                    at,
                    0.0,
                    1.0,
                    [3.2, 1.7, 0.5, 0.8 * flick],
                )
                .sized(Vec2::splat(5.0 + 3.0 * flick)),
            );
        }
        if self.rng.unit() < 0.6 {
            self.burst(
                ParticleKind::Spark,
                at,
                1,
                (12.0, 45.0),
                (0.12, 0.3),
                (0.8, 1.6),
                [3.0, 1.6, 0.4, 1.0],
                Vec2::new(0.0, -20.0),
            );
        }
    }

    /// A soft contact shadow (#438) centred on `at`, `width` world px wide, under whatever is
    /// drawn next. Only in the lit styles: flat and vector keep their clean shapes.
    fn contact_shadow(&mut self, atlas: &GpuAtlas, at: Vec2, width: f32, alpha: f32) {
        if alpha <= 0.01
            || !atlas.has("fx/shadow")
            || matches!(self.style, GraphicsStyle::Flat | GraphicsStyle::Vector)
        {
            return;
        }
        let shadow = SpriteInstance::new(
            atlas.region("fx/shadow"),
            at,
            0.0,
            1.0,
            [1.0, 1.0, 1.0, alpha],
        )
        .sized(Vec2::new(width, width * 0.32));
        self.instances[Layer::Back as usize].push(shadow);
    }

    /// Red flecks from a hurt mole (`misc.blood`, #523), more for a bigger hit. Not for
    /// drowning, poison or sudden death, which aren't wounds.
    fn bleed(&mut self, worm: WormId, amount: u32, source: &tt_proto::DamageSource) {
        use tt_proto::DamageSource::{Drown, Poison, SuddenDeath};
        if !self.blood || amount == 0 || matches!(source, Drown | Poison | SuddenDeath) {
            return;
        }
        let Some(at) = self.anims.get(&worm).and_then(|a| a.last_pos) else {
            return;
        };
        let n = (amount / 3).clamp(3, 16);
        self.burst(
            ParticleKind::Debris,
            at,
            n,
            (40.0, 110.0),
            (0.5, 0.9),
            (1.5, 3.0),
            [0.45, 0.02, 0.03, 1.0],
            Vec2::new(0.0, -60.0),
        );
    }

    /// Gas clouds and gravity wells (#524).
    ///
    /// A cloud is a ring of soft, sickly green puffs that turn slowly round its centre and
    /// breathe, thinning as its turns run out, with now and then a bubble of gas rising. A
    /// well is a dark core under a violet glow, its rim turning, rings drawn in toward it
    /// over and over, sparks spiralling in, and a swelling flash as it ends.
    fn hazards(
        &mut self,
        atlas: &GpuAtlas,
        cur: &SceneSnapshot,
        prev: &SceneSnapshot,
        alpha: f32,
        dt: f32,
    ) {
        if !atlas.has("fx/glow") {
            return;
        }
        let t = self.time;
        for (i, (pos, r, life)) in cur.clouds.iter().enumerate() {
            let before = prev.clouds.get(i).map_or(*pos, |c| c.0);
            let at = before.lerp(*pos, alpha);
            let fade = 0.45 + 0.55 * life;
            let n = 9;
            for k in 0..n {
                let a = k as f32 / n as f32 * std::f32::consts::TAU + t * 0.12 + i as f32;
                let wob = 0.55 + 0.25 * (t * 0.7 + k as f32 * 1.7).sin();
                let p = at + Vec2::new(a.cos() * r * wob, a.sin() * r * wob * 0.55 - r * 0.1);
                let s = r * (0.75 + 0.2 * (t * 0.9 + k as f32).sin());
                self.instances[Layer::Overlay as usize].push(
                    SpriteInstance::new(
                        atlas.region("fx/glow"),
                        p,
                        0.0,
                        1.0,
                        [0.42, 0.58, 0.16, 0.42 * fade],
                    )
                    .sized(Vec2::splat(s * 1.3)),
                );
            }
            self.instances[Layer::Overlay as usize].push(
                SpriteInstance::new(
                    atlas.region("fx/glow"),
                    at,
                    0.0,
                    1.0,
                    [0.32, 0.46, 0.1, 0.5 * fade],
                )
                .sized(Vec2::new(r * 2.4, r * 1.7)),
            );
            if (t * 2.5 + i as f32 * 0.37).fract() < dt * 2.5 {
                let off = Vec2::new(((t * 13.7).sin()) * r * 0.6, ((t * 7.3).cos()) * r * 0.3);
                self.burst(
                    ParticleKind::Smoke,
                    at + off,
                    2,
                    (4.0, 12.0),
                    (1.2, 2.2),
                    (4.0, 8.0),
                    [0.5, 0.65, 0.2, 0.55 * fade],
                    Vec2::new(0.0, -8.0),
                );
            }
        }
        for (i, (pos, r, left)) in cur.wells.iter().enumerate() {
            let core = 10.0 + 6.0 * (1.0 - left);
            self.instances[Layer::Overlay as usize].push(
                SpriteInstance::new(
                    atlas.region("fx/glow"),
                    *pos,
                    0.0,
                    1.0,
                    [0.9, 0.35, 1.6, 0.35],
                )
                .sized(Vec2::splat(core * 4.0)),
            );
            self.instances[Layer::Overlay as usize].push(
                SpriteInstance::new(
                    atlas.region("fx/glow"),
                    *pos,
                    0.0,
                    1.0,
                    [0.02, 0.0, 0.05, 0.95],
                )
                .sized(Vec2::splat(core * 1.6)),
            );
            if atlas.has("fx/ring") {
                // The rim, turning; and rings pulled in from its reach, one after another.
                self.instances[Layer::Overlay as usize].push(
                    SpriteInstance::new(
                        atlas.region("fx/ring"),
                        *pos,
                        t * 2.0,
                        1.0,
                        [1.2, 0.5, 2.0, 0.6],
                    )
                    .sized(Vec2::splat(core * 2.4)),
                );
                for k in 0..3 {
                    let f = 1.0 - ((t * 0.9 + k as f32 / 3.0 + i as f32 * 0.13).fract());
                    self.instances[Layer::Overlay as usize].push(
                        SpriteInstance::new(
                            atlas.region("fx/ring"),
                            *pos,
                            -t,
                            1.0,
                            [0.8, 0.4, 1.4, 0.28 * (1.0 - f) * f * 4.0],
                        )
                        .sized(Vec2::splat(2.0 * r * f)),
                    );
                }
            }
            // Sparks drawn in along a spiral.
            if (t * 18.0).fract() < dt * 18.0 {
                let a = t * 5.3 + i as f32;
                let from = *pos + Vec2::new(a.cos(), a.sin()) * r * 0.8;
                let toward = (*pos - from).normalize_or_zero();
                let swirl = Vec2::new(-toward.y, toward.x);
                self.burst(
                    ParticleKind::Spark,
                    from,
                    1,
                    (2.0, 6.0),
                    (0.5, 0.8),
                    (0.8, 1.4),
                    [1.6, 0.8, 2.6, 1.0],
                    (toward * 1.6 + swirl * 0.6) * r,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn burst(
        &mut self,
        kind: ParticleKind,
        at: Vec2,
        n: u32,
        speed: (f32, f32),
        life: (f32, f32),
        size: (f32, f32),
        color: [f32; 4],
        bias: Vec2,
    ) {
        for _ in 0..n {
            let a = self.rng.range(0.0, std::f32::consts::TAU);
            let s = self.rng.range(speed.0, speed.1);
            let vel = Vec2::new(a.cos(), a.sin()) * s + bias;
            let l = self.rng.range(life.0, life.1);
            self.spawns.push(Particle {
                pos: at.to_array(),
                vel: vel.to_array(),
                life: l,
                max_life: l,
                size: self.rng.range(size.0, size.1),
                kind: kind as u32,
                color,
            });
        }
    }

    /// Erupting vents (#730): every frame for [`JET_S`], a jet of spray (a geyser) or of
    /// lava drops and sparks (a vent) shoots up the column, strongest at the start and
    /// falling away, with steam or smoke rolling off its top.
    fn step_jets(&mut self, dt: f32, time: f32) {
        let jets = std::mem::take(&mut self.jets);
        for &(p, lava, t0) in &jets {
            let age = time - t0;
            if !(0.0..JET_S).contains(&age) {
                continue;
            }
            let k = 1.0 - age / JET_S;
            let n = ((if lava { 160.0 } else { 260.0 }) * dt * (0.4 + k)) as u32 + 1;
            for _ in 0..n {
                let up = self.rng.range(300.0, 480.0) * (0.55 + 0.45 * k);
                let side = self.rng.range(-26.0, 26.0);
                let at = p + Vec2::new(self.rng.range(-3.0, 3.0), -2.0);
                let (kind, color, size) = if lava {
                    if self.rng.range(0.0, 1.0) < 0.6 {
                        (
                            ParticleKind::Droplet,
                            [4.0, 1.3, 0.25, 1.0],
                            self.rng.range(2.5, 4.5),
                        )
                    } else {
                        (
                            ParticleKind::Spark,
                            [4.5, 2.2, 0.6, 1.0],
                            self.rng.range(1.2, 2.2),
                        )
                    }
                } else {
                    (
                        ParticleKind::Droplet,
                        [0.82, 0.9, 1.0, 0.85],
                        self.rng.range(1.6, 3.4),
                    )
                };
                let life = self.rng.range(0.9, 1.5);
                self.spawns.push(Particle {
                    pos: at.to_array(),
                    vel: [side, -up],
                    life,
                    max_life: life,
                    size,
                    kind: kind as u32,
                    color,
                });
            }
            // Steam (or smoke) rolling off the top of the column.
            if self.rng.range(0.0, 1.0) < dt * 14.0 {
                let top = p - Vec2::new(0.0, self.rng.range(80.0, 170.0) * (0.5 + 0.5 * k));
                let c = if lava {
                    mix_rgb([0.2, 0.18, 0.17], self.particle_tint, 0.15, 0.7)
                } else {
                    [0.92, 0.94, 0.97, 0.45]
                };
                self.plume(
                    top,
                    1,
                    Vec2::new(10.0, 10.0),
                    (16.0, 28.0),
                    (1.6, 2.8),
                    c,
                    24.0,
                    0.0,
                );
            }
        }
        self.jets = jets.into_iter().filter(|j| time - j.2 < JET_S).collect();
    }

    /// `count` lingering puffs around `at` (#512), within `spread` px, `size` px across,
    /// lasting `life` s, rising at `rise` px/s, appearing over `stagger` s.
    #[allow(clippy::too_many_arguments)]
    fn plume(
        &mut self,
        at: Vec2,
        count: u32,
        spread: Vec2,
        size: (f32, f32),
        life: (f32, f32),
        color: [f32; 4],
        rise: f32,
        stagger: f32,
    ) {
        for _ in 0..count {
            if self.puffs.len() >= crate::blasts::MAX_PUFFS {
                self.puffs.remove(0);
            }
            let off = Vec2::new(
                self.rng.range(-spread.x, spread.x),
                self.rng.range(-spread.y, spread.y),
            );
            let puff = crate::blasts::Puff {
                pos: at + off,
                vel: Vec2::new(off.x * 0.6, -rise * self.rng.range(0.5, 1.5)),
                size: self.rng.range(size.0, size.1),
                grow: self.rng.range(0.8, 1.6),
                age: -self.rng.range(0.0, stagger),
                life: self.rng.range(life.0, life.1),
                color,
                rise: rise * self.rng.range(0.7, 1.3),
                drift: 30.0,
                bubble: size.1 <= 5.0,
            };
            self.puffs.push(puff);
        }
    }

    /// The particles of a blast at `p` of radius `r` in `style` (#512): sparks, embers, a
    /// smoke column that lingers and drifts with the wind, and each element's own (shards,
    /// splatter, fumes, sparkles, a mushroom of smoke).
    fn blast_particles(&mut self, p: Vec2, r: f32, style: crate::blasts::Style) {
        use crate::blasts::Style;
        use ParticleKind::*;
        let n = (r / 2.0) as u32;
        // Smoke picks up some of the ground's colour (the theme tint). Sooty, not grey
        // fluff (#673, warlike).
        let smoke = mix_rgb([0.40, 0.38, 0.36], self.particle_tint, 0.25, 0.85);
        let dark = mix_rgb([0.15, 0.14, 0.13], self.particle_tint, 0.15, 0.6);
        // A column of smoke that rises above the blast and lingers for a few seconds.
        let column = |s: &mut Self, color: [f32; 4], count: u32, life: (f32, f32)| {
            let size = ((r * 0.5).clamp(10.0, 70.0), (r * 0.9).clamp(16.0, 110.0));
            let spread = Vec2::new(r * 0.35, r * 0.25);
            s.plume(
                p - Vec2::new(0.0, r * 0.3),
                count,
                spread,
                size,
                life,
                color,
                22.0,
                0.5,
            );
        };
        let embers = |s: &mut Self, count: u32, color: [f32; 4]| {
            s.burst(
                Spark,
                p,
                count,
                (30.0, 120.0),
                (0.8, 1.6),
                (1.5, 2.5),
                color,
                Vec2::new(0.0, -90.0),
            );
        };
        let fireball_sparks = |s: &mut Self, color: [f32; 4]| {
            s.burst(
                Spark,
                p,
                (n * 2).min(96),
                (60.0, 260.0),
                (0.2, 0.6),
                (3.0, 6.0),
                color,
                Vec2::ZERO,
            );
            s.burst(
                Spark,
                p,
                6,
                (0.0, 20.0),
                (0.08, 0.16),
                (r * 1.2, r * 1.6),
                [color[0] * 0.75, color[1] * 0.67, color[2] * 0.75, 0.9],
                Vec2::ZERO,
            );
        };
        let puffs = (r / 8.0).clamp(3.0, 10.0) as u32;
        match style {
            Style::Puff => {
                let dust = mix_rgb(self.particle_tint, [0.7, 0.65, 0.55], 0.5, 0.6);
                self.burst(Smoke, p, 5, (10.0, 40.0), (0.3, 0.7), (5.0, 9.0), dust, {
                    Vec2::new(0.0, -15.0)
                });
                self.burst(
                    Spark,
                    p,
                    8,
                    (60.0, 180.0),
                    (0.08, 0.2),
                    (1.5, 3.0),
                    [4.0, 2.6, 1.0, 1.0],
                    Vec2::ZERO,
                );
            }
            Style::Frag | Style::Nuclear => {
                self.burst(
                    Smoke,
                    p,
                    n.min(48),
                    (20.0, 90.0),
                    (0.8, 1.8),
                    (14.0, 26.0),
                    smoke,
                    Vec2::new(0.0, -20.0),
                );
                fireball_sparks(self, [4.0, 2.4, 0.8, 1.0]);
                embers(self, (n / 2).min(30), [3.0, 1.5, 0.5, 1.0]);
                let soot = mix_rgb([0.21, 0.2, 0.19], self.particle_tint, 0.15, 0.75);
                column(
                    self,
                    [soot[0], soot[1], soot[2], 0.78],
                    puffs + 2,
                    (3.5, 6.0),
                );
                if style == Style::Nuclear {
                    // A mushroom: a stem of smoke, then a broad cap rolling out above it.
                    let lit = [smoke[0] * 1.3, smoke[1] * 1.15, smoke[2], 0.8];
                    for k in 0..12 {
                        let at = p - Vec2::new(0.0, r * 2.2 * k as f32 / 12.0);
                        let size = (r * 0.35, r * 0.55);
                        let color = [dark[0], dark[1], dark[2], 0.8];
                        self.plume(
                            at,
                            1,
                            Vec2::splat(r * 0.1),
                            size,
                            (5.0, 7.0),
                            color,
                            6.0,
                            0.4,
                        );
                    }
                    let cap = p - Vec2::new(0.0, r * 2.4);
                    let size = (r * 0.5, r * 0.8);
                    self.plume(
                        cap,
                        18,
                        Vec2::new(r, r * 0.3),
                        size,
                        (5.5, 7.5),
                        lit,
                        4.0,
                        0.6,
                    );
                }
            }
            Style::Fire => {
                self.burst(
                    Smoke,
                    p,
                    n.min(40),
                    (20.0, 80.0),
                    (1.0, 2.2),
                    (14.0, 28.0),
                    dark,
                    Vec2::new(0.0, -30.0),
                );
                fireball_sparks(self, [4.4, 2.0, 0.5, 1.0]);
                embers(self, n.min(60), [3.6, 1.4, 0.3, 1.0]);
                // Tongues of flame licking up.
                self.burst(
                    Spark,
                    p,
                    (n / 2).clamp(4, 20),
                    (20.0, 80.0),
                    (0.25, 0.5),
                    (r * 0.25, r * 0.45),
                    [3.5, 1.4, 0.4, 0.9],
                    Vec2::new(0.0, -60.0),
                );
                column(
                    self,
                    [dark[0], dark[1], dark[2], 0.7],
                    puffs + 3,
                    (3.5, 6.0),
                );
            }
            Style::Ice => {
                self.burst(
                    Debris,
                    p,
                    n.min(40),
                    (80.0, 260.0),
                    (0.6, 1.2),
                    (2.0, 4.0),
                    [0.85, 0.95, 1.2, 1.0],
                    Vec2::new(0.0, -80.0),
                );
                self.burst(
                    Smoke,
                    p,
                    (n / 2).min(24),
                    (20.0, 70.0),
                    (0.6, 1.4),
                    (10.0, 20.0),
                    [0.8, 0.9, 1.0, 0.5],
                    Vec2::new(0.0, -10.0),
                );
                self.burst(
                    Spark,
                    p,
                    n.min(40),
                    (20.0, 120.0),
                    (0.4, 0.9),
                    (1.0, 2.0),
                    [3.0, 3.6, 4.4, 1.0],
                    Vec2::new(0.0, -20.0),
                );
            }
            Style::Acid => {
                self.burst(
                    Droplet,
                    p,
                    n.min(40),
                    (60.0, 200.0),
                    (0.5, 1.0),
                    (2.5, 4.0),
                    [0.45, 1.3, 0.25, 0.95],
                    Vec2::new(0.0, -100.0),
                );
                self.burst(
                    Smoke,
                    p,
                    (n / 2).min(24),
                    (10.0, 50.0),
                    (1.0, 2.5),
                    (10.0, 22.0),
                    [0.4, 0.7, 0.25, 0.5],
                    Vec2::new(0.0, -15.0),
                );
                // Bubbles that sizzle where it landed, and fumes that hang.
                let spread = Vec2::new(r * 0.6, 3.0);
                let bubble = [0.6, 1.4, 0.4, 0.9];
                self.plume(p, 16, spread, (2.0, 4.0), (0.6, 1.2), bubble, 10.0, 1.5);
                let fume = [0.35, 0.6, 0.22, 0.45];
                column(self, fume, puffs, (2.5, 4.0));
            }
            Style::Electric | Style::Holy => {
                let (spark, haze) = if style == Style::Holy {
                    ([4.0, 3.4, 1.6, 1.0], [0.9, 0.85, 0.7, 0.35])
                } else {
                    ([2.4, 3.0, 5.0, 1.0], [0.7, 0.72, 0.8, 0.35])
                };
                self.burst(
                    Spark,
                    p,
                    (n * 2).min(96),
                    (40.0, 260.0),
                    (0.3, 1.2),
                    (1.5, 3.0),
                    spark,
                    Vec2::new(0.0, -30.0),
                );
                self.burst(
                    Smoke,
                    p,
                    (n / 2).min(24),
                    (20.0, 70.0),
                    (0.8, 1.8),
                    (12.0, 24.0),
                    haze,
                    Vec2::new(0.0, -20.0),
                );
                column(self, haze, puffs, (2.0, 3.5));
            }
        }
    }

    /// A lava splash (#515): slow, heavy glowing blobs on a low arc, embers rising, a
    /// little smoke, and a crust where it went in.
    fn lava_splash(&mut self, at: Vec2, k: f32, time: f32) {
        self.burst(
            ParticleKind::Droplet,
            at - Vec2::new(0.0, 1.0),
            (5.0 + 12.0 * k) as u32,
            (15.0, 45.0 + 50.0 * k),
            (0.7, 1.2 + 0.5 * k),
            (3.0, 5.0 + 2.0 * k),
            [3.2, 1.1, 0.25, 1.0],
            Vec2::new(0.0, -80.0 - 70.0 * k),
        );
        self.burst(
            ParticleKind::Spark,
            at - Vec2::new(0.0, 2.0),
            (6.0 + 14.0 * k) as u32,
            (10.0, 50.0),
            (0.8, 1.8),
            (1.5, 2.5),
            [3.0, 1.4, 0.4, 1.0],
            Vec2::new(0.0, -60.0),
        );
        self.burst(
            ParticleKind::Smoke,
            at - Vec2::new(0.0, 4.0),
            (2.0 + 4.0 * k) as u32,
            (6.0, 18.0),
            (0.8, 1.6),
            (6.0, 10.0 + 6.0 * k),
            [0.3, 0.27, 0.25, 0.5],
            Vec2::new(0.0, -26.0),
        );
        if self.crusts.len() >= 24 {
            self.crusts.remove(0);
        }
        self.crusts.push(Crust {
            at,
            width: 10.0 + 18.0 * k,
            born: time,
        });
    }

    /// Crusts on lava: dark cooling rock that glows back into the lava (#515).
    fn draw_crusts(&mut self, atlas: &GpuAtlas, time: f32) {
        self.crusts.retain(|c| time - c.born < CRUST_S);
        if !atlas.has("hud/disc") {
            return;
        }
        for c in &self.crusts {
            let t = ((time - c.born) / CRUST_S).clamp(0.0, 1.0);
            // Dark at first, its cracks glowing, then melting back into the lava's colour.
            let glow = 0.25 + 2.4 * t * t;
            let tint = [0.24 * glow, 0.08 * glow, 0.03 * glow, 1.0 - t * t];
            let mut inst = SpriteInstance::new(
                atlas.region("hud/disc"),
                c.at + Vec2::new(0.0, 1.0),
                0.0,
                1.0,
                tint,
            );
            inst.size = [c.width * (1.0 + 0.35 * t), 6.0 - 2.0 * t];
            self.instances[Layer::Main as usize].push(inst);
        }
    }

    /// Crates, mines, barrels and vehicles gone from `cur` at the sea become sinkers, and
    /// every sinker is drawn (#515).
    fn sink_lost(
        &mut self,
        atlas: &GpuAtlas,
        prev: &SceneSnapshot,
        cur: &SceneSnapshot,
        time: f32,
    ) {
        if let Some(sea) = cur.sea_y {
            // Only what went in at the surface, not what blew up or was picked up.
            let wet = |y: f32| y >= sea - 6.0;
            let side = |id: u32| if id.is_multiple_of(2) { 1.0 } else { -1.0 };
            for c in &prev.crates {
                if !cur.crates.iter().any(|q| q.id == c.id) && wet(c.pos.y + cur.crate_radius) {
                    self.sinkers.push(Sinker {
                        region: c.sprite.to_string(),
                        base: c.pos + Vec2::new(0.0, cur.crate_radius),
                        size: None,
                        rot: 0.0,
                        born: time,
                        side: side(c.id.0.index),
                    });
                }
            }
            for o in &prev.objects {
                if !cur.objects.iter().any(|q| q.id == o.id)
                    && wet(o.pos.y + cur.object_radius)
                    && !o.triggered
                {
                    self.sinkers.push(Sinker {
                        region: object_region(o.kind).into(),
                        base: o.pos + Vec2::new(0.0, cur.object_radius),
                        size: None,
                        rot: o.tilt.unwrap_or(0.0),
                        born: time,
                        side: side(o.id.0.index),
                    });
                }
            }
            for v in &prev.vehicles {
                if !cur.vehicles.iter().any(|q| q.id == v.id) && wet(v.pos.y + v.radius) {
                    let region = atlas.region(&v.sprite);
                    let size = vehicle_draw_size(Vec2::from(region.size), v.radius);
                    self.sinkers.push(Sinker {
                        region: v.sprite.clone(),
                        base: v.pos + Vec2::new(0.0, v.radius),
                        size: Some([size.x, size.y]),
                        rot: v.tilt.unwrap_or(0.0),
                        born: time,
                        side: side(v.id.0.index),
                    });
                }
            }
        }
        self.sinkers.retain(|s| time - s.born < SINK_S);
        let sinkers = std::mem::take(&mut self.sinkers);
        for s in &sinkers {
            let t = ((time - s.born) / SINK_S).clamp(0.0, 1.0);
            // Fast at first, slowing as the water takes it; rocking less as it goes.
            let depth = SINK_PX * (1.0 - (-2.2 * t).exp()) / (1.0 - (-2.2f32).exp());
            let rock = s.side * (t * 9.0).sin() * 0.3 * (1.0 - t);
            let at = s.base + Vec2::new(s.side * 6.0 * t, depth);
            let mut inst = SpriteInstance::new(
                atlas.region(&s.region),
                at,
                s.rot + rock,
                1.0,
                [1.0, 1.0, 1.0, 1.0 - t * t],
            );
            if let Some(size) = s.size {
                inst.size = size;
            }
            self.instances[Layer::Main as usize].push(inst);
            if self.rng.unit() < 0.35 * (1.0 - t) {
                let w = s.size.map_or(8.0, |z| z[0] * 0.4);
                let p = at + Vec2::new(self.rng.range(-w, w), -4.0);
                self.burst(
                    ParticleKind::Droplet,
                    p,
                    1,
                    (5.0, 15.0),
                    (0.3, 0.7),
                    (2.0, 3.2),
                    [0.75, 0.9, 1.0, 0.8],
                    Vec2::new(0.0, -45.0),
                );
            }
        }
        self.sinkers = sinkers;
    }

    /// Strike planes (#662): each flies level along its path, nose first, the propeller a
    /// blur, trailing a thin exhaust.
    fn fly_planes(&mut self, atlas: &GpuAtlas, time: f32) {
        self.planes.retain(|p| time - p.born < PLANE_S);
        if !atlas.has("veh/plane/body") {
            return;
        }
        let planes = std::mem::take(&mut self.planes);
        for p in &planes {
            let age = time - p.born;
            let at = p.from + p.vel * age;
            let flip = if p.vel.x < 0.0 { -1.0 } else { 1.0 };
            // A gentle bob and pitch, so it rides the air rather than a rail.
            let bob = (age * 2.3).sin() * 1.5;
            let pitch = -0.04 * flip * (age * 1.1).sin();
            let body = atlas.region("veh/plane/body");
            let mut inst =
                SpriteInstance::new(body, at + Vec2::new(0.0, bob), pitch, flip, [1.0; 4]);
            let scale = PLANE_W / inst.size[0].max(1.0);
            inst.size = [inst.size[0] * scale, inst.size[1] * scale];
            self.instances[Layer::Overlay as usize].push(inst);
            if atlas.has("veh/plane/prop") {
                // Side-on, the spinning blade sweeps its length: drawn squashed to a beat.
                let prop = atlas.region("veh/plane/prop");
                let spin = (age * 90.0).sin().abs().max(0.15);
                let nose = at + Vec2::new(flip * PLANE_W * 0.47, bob);
                let mut pi = SpriteInstance::new(prop, nose, pitch, flip, [1.0, 1.0, 1.0, 0.85]);
                pi.size = [pi.size[0] * scale, pi.size[1] * scale * spin];
                self.instances[Layer::Overlay as usize].push(pi);
            }
            // Exhaust from the engine, drifting back.
            if self.rng.unit() < 0.5 {
                let tail = at + Vec2::new(flip * PLANE_W * 0.05, bob + PLANE_W * 0.07);
                self.burst(
                    ParticleKind::Smoke,
                    tail,
                    1,
                    (2.0, 8.0),
                    (0.5, 1.0),
                    (2.0, 3.5),
                    [0.55, 0.55, 0.58, 0.35],
                    Vec2::new(-flip * 20.0, -4.0),
                );
            }
        }
        self.planes = planes;
    }

    /// Things under the sea (#515) are seen through it: tinted toward the water's blue and
    /// fading with depth below the (waving) surface, so a sinking mole, crate or barrel
    /// reads as underwater rather than pasted on top. The HUD isn't touched.
    pub fn submerge(&mut self, sea_y: Option<f32>) {
        let Some(sea) = sea_y else {
            return;
        };
        let waves = &self.waves;
        for layer in [Layer::Back, Layer::Main] {
            for i in &mut self.instances[layer as usize] {
                let depth = i.pos[1] - (sea + waves.height_at(i.pos[0]));
                if depth <= 2.0 {
                    continue;
                }
                let k = ((depth - 2.0) / 60.0).clamp(0.0, 1.0);
                let blue = [0.45, 0.68, 0.85];
                for (c, b) in i.tint.iter_mut().take(3).zip(blue) {
                    *c *= 1.0 + (b - 1.0) * (0.35 + 0.65 * k);
                }
                // (A negative alpha marks an outline instance: keep its sign.)
                i.tint[3] *= 1.0 - 0.6 * k;
            }
        }
    }

    /// Read the ground round this frame's craters (#513), just after they were carved, so
    /// their debris takes the colours of what was blown out and lands on the ground round
    /// them. Call with the same events just before [`SceneState::on_events`]; without it,
    /// debris takes the theme's tint and doesn't settle.
    pub fn read_terrain(&mut self, events: &[SimEvent], terrain: &tt_terrain::Terrain) {
        // Structures' rooms (#704): a dented shell opens, a shattered one stops drawing.
        self.veils.read_shells(events, terrain);
        self.pending_ground.clear();
        self.pending_landing.clear();
        self.casing_ground.clear();
        // The sea's waves (#515): sized to the map, the shore found again when the level
        // moves or a crater opens near the waterline.
        self.waves.resize(terrain.width() as f32);
        self.map = Vec2::new(terrain.width() as f32, terrain.height() as f32);
        let level = to_f32(terrain.water_level);
        let near_line = events.iter().any(|e| {
            matches!(e, SimEvent::TerrainCarved { center, radius }
                if (center.y as f32 - level).abs() < f32::from(*radius) + 4.0)
        });
        if level < terrain.height() as f32
            && (near_line || self.waves.level().is_none_or(|l| (l - level).abs() > 0.5))
        {
            // The sea rising (a tide, a flood, sudden death, a tsunami) rolls in as swells
            // from both ends rather than a flat line sliding up (#515).
            if let Some(rise) = self.waves.level().map(|l| l - level).filter(|r| *r > 0.0) {
                let w = terrain.width() as f32;
                let push = (rise * 60.0).min(240.0);
                self.waves.push(40.0, push, 90.0);
                self.waves.push(w - 40.0, push, 90.0);
            }
            self.waves.find_shore(terrain, level);
        }
        // The ground under each helicopter, for its downwash (#589).
        self.below.clear();
        for (id, at) in &self.rotors {
            let x = at.x as i32;
            let top =
                (at.y as i32..at.y as i32 + DOWNWASH_PX as i32).find(|&y| terrain.is_solid(x, y));
            if let Some(y) = top {
                self.below.insert(*id, y as f32);
            }
        }
        // Decoration (#577): dress a new terrain, drop what craters undercut, scorch what
        // blasts reach.
        self.decor.refresh(terrain);
        for e in events {
            match e {
                SimEvent::TerrainCarved { center, radius } => self.decor.carve(
                    terrain,
                    Vec2::new(center.x as f32, center.y as f32),
                    f32::from(*radius),
                ),
                SimEvent::Explosion { pos, radius, .. } => {
                    self.decor.scorch(v2(*pos), to_f32(*radius))
                }
                // Pouring sand takes what grew on it down with it (#521).
                SimEvent::GrainsPoured { points, .. } => {
                    for p in points {
                        self.decor
                            .carve(terrain, Vec2::new(p.x as f32, p.y as f32), 4.0);
                    }
                }
                _ => {}
            }
        }
        for e in events {
            // Bullets eject a casing onto the ground by the shooter (#590).
            if let SimEvent::Ray { weapon, from, .. } = e {
                use crate::tracers::TracerStyle;
                let style = self.tracer_styles.get(weapon).copied();
                if matches!(style, None | Some(TracerStyle::Bullet | TracerStyle::Burst)) {
                    let at = v2(*from);
                    if !self
                        .casing_ground
                        .iter()
                        .any(|(p, _)| p.distance(at) < 24.0)
                    {
                        let c = tt_proto::IVec2::new(at.x as i32, at.y as i32);
                        self.casing_ground.push((
                            at,
                            std::sync::Arc::new(crate::debris::Ground::sample(
                                terrain,
                                c,
                                4.0,
                                &self.material_colors,
                            )),
                        ));
                    }
                }
            }
            if let SimEvent::DebrisLanded { pos, pixels, .. } = e {
                let at = tt_proto::IVec2::new(pos.x.floor_int() as i32, pos.y.floor_int() as i32);
                self.pending_landing
                    .push_back(std::sync::Arc::new(crate::debris::Ground::sample(
                        terrain,
                        at,
                        (*pixels as f32).sqrt().clamp(6.0, 60.0),
                        &self.material_colors,
                    )));
            }
            if let SimEvent::TerrainCarved { center, radius } = e {
                self.pending_ground
                    .push_back(std::sync::Arc::new(crate::debris::Ground::sample(
                        terrain,
                        *center,
                        *radius as f32,
                        &self.material_colors,
                    )));
            }
        }
    }

    /// Clods thrown from a crater at `p` of radius `r` onto `ground` (#513), and a little
    /// dust in its colour.
    fn throw_clods(&mut self, p: Vec2, r: f32, ground: std::sync::Arc<crate::debris::Ground>) {
        let n = (r / 2.5).clamp(4.0, 30.0) as usize;
        let dust = ground.color(0.0, 0.3).unwrap_or(self.particle_tint);
        self.burst(
            ParticleKind::Debris,
            p,
            (n / 2) as u32,
            (60.0, 200.0),
            (0.6, 1.2),
            (2.0, 4.0),
            [dust[0], dust[1], dust[2], 1.0],
            Vec2::new(0.0, -120.0),
        );
        for _ in 0..n {
            let Some(color) = ground.color(self.rng.unit(), self.rng.unit()) else {
                return;
            };
            if self.clods.len() >= crate::debris::MAX_CLODS {
                self.clods.remove(0);
            }
            // Thrown up and out of the crater, mostly upward, harder from small craters.
            let a = self.rng.range(-2.6, -0.55);
            let speed = self.rng.range(80.0, 200.0) * (r / 40.0).clamp(0.7, 1.4);
            let at = p + Vec2::new(self.rng.range(-0.5, 0.5), self.rng.range(-0.6, 0.0)) * r;
            let size = self.rng.range(1.6, 3.6) * (r / 40.0).clamp(0.8, 1.4);
            let shape = (self.rng.unit() * 3.0) as u8 % 3;
            let spin = self.rng.range(-14.0, 14.0);
            self.clods.push(crate::debris::Clod::new(
                at,
                Vec2::new(a.cos(), a.sin()) * speed,
                size,
                color,
                shape,
                spin,
                ground.clone(),
            ));
        }
    }

    /// Turn sim events into particles and animation triggers.
    pub fn on_events<'a>(&mut self, events: impl IntoIterator<Item = &'a SimEvent>) {
        use ParticleKind::*;
        for e in events {
            match e {
                SimEvent::PlanePass { from, vel, .. } => self.planes.push(Plane {
                    from: v2(*from),
                    vel: v2(*vel) * 60.0,
                    born: self.time,
                }),
                SimEvent::Explosion {
                    pos,
                    radius,
                    weapon,
                    ..
                } => {
                    let (p, r) = (v2(*pos), to_f32(*radius).clamp(4.0, 400.0));
                    if self.blasts.len() >= MAX_BLASTS {
                        self.blasts.remove(0);
                    }
                    let style = weapon
                        .and_then(|w| self.blast_styles.get(w.0 as usize).copied())
                        .unwrap_or_default();
                    self.blast_count = self.blast_count.wrapping_add(1);
                    self.blasts.push(crate::blasts::Blast {
                        pos: p,
                        radius: r,
                        age: 0.0,
                        style,
                        seed: self.blast_count,
                    });
                    self.blast_particles(p, r, style);
                }
                SimEvent::TerrainCarved { center, radius } => {
                    let p = Vec2::new(center.x as f32, center.y as f32);
                    if let Some(g) = self.pending_ground.pop_front() {
                        self.throw_clods(p, *radius as f32, g);
                        continue;
                    }
                    let n = (*radius as u32 / 3).min(40);
                    let [r, g, b] = self.particle_tint;
                    self.burst(
                        Debris,
                        p,
                        n,
                        (80.0, 240.0),
                        (0.8, 1.6),
                        (3.0, 6.0),
                        [r, g, b, 1.0],
                        Vec2::new(0.0, -120.0),
                    );
                }
                // The ground crumbling (#711): the crust bursts into a sandy haze along the
                // coast and a fan of grit spills down.
                SimEvent::Crumbled { points, .. } => {
                    let c = self.material_colors[tt_terrain::materials::SAND.0 as usize % 16];
                    for p in points {
                        let at = Vec2::new(p.x as f32 + 0.5, p.y as f32);
                        self.burst(
                            Debris,
                            at,
                            6,
                            (20.0, 70.0),
                            (0.4, 0.9),
                            (1.0, 2.2),
                            [c.base[0], c.base[1], c.base[2], 1.0],
                            Vec2::new(0.0, 60.0),
                        );
                        self.burst(
                            Smoke,
                            at - Vec2::new(0.0, 4.0),
                            3,
                            (10.0, 30.0),
                            (1.2, 2.4),
                            (10.0, 22.0),
                            [c.base[0], c.base[1], c.base[2], 0.45],
                            Vec2::new(0.0, -8.0),
                        );
                    }
                }
                // Sand and snow pour (#521): grains trickle and bounce down where they moved,
                // with a faint dust (or powder) hanging over the stream.
                SimEvent::GrainsPoured {
                    points,
                    material,
                    moved,
                } => {
                    let c = self.material_colors[material.0 as usize % 16];
                    let heavy = (*moved as f32 / 400.0).clamp(0.0, 1.0);
                    for (i, p) in points.iter().enumerate() {
                        let at = Vec2::new(p.x as f32 + 0.5, p.y as f32);
                        let tone = if i % 2 == 0 { c.base } else { c.dark };
                        self.burst(
                            Debris,
                            at,
                            1 + u32::from(heavy > 0.5),
                            (8.0, 30.0),
                            (0.25, 0.55),
                            (0.9, 1.7),
                            [tone[0], tone[1], tone[2], 1.0],
                            Vec2::new(0.0, 35.0),
                        );
                        if i % 3 == 0 {
                            self.burst(
                                Smoke,
                                at - Vec2::new(0.0, 2.0),
                                1,
                                (4.0, 14.0),
                                (0.6, 1.3),
                                (4.0, 7.0 + 5.0 * heavy),
                                [c.base[0], c.base[1], c.base[2], 0.25 + 0.25 * heavy],
                                Vec2::new(0.0, -6.0),
                            );
                        }
                    }
                }
                // Falling terrain lands (#520): a skirt of dust rolling out along the ground,
                // as wide as the body, and on a shatter rubble thrown up in its colours.
                SimEvent::DebrisLanded {
                    pos,
                    pixels,
                    speed,
                    shattered,
                } => {
                    let p = v2(*pos);
                    let size = (*pixels as f32).sqrt();
                    let hard = (to_f32(*speed) / 8.0).clamp(0.3, 1.2);
                    let ground = self.pending_landing.pop_front();
                    let dust = ground
                        .as_ref()
                        .and_then(|g| g.color(0.0, 0.3))
                        .unwrap_or(self.particle_tint);
                    for side in [-1.0f32, 1.0] {
                        self.burst(
                            Smoke,
                            p + Vec2::new(side * size * 0.4, -2.0),
                            (size * 0.25 * hard) as u32 + 3,
                            (30.0, 90.0 * hard + 30.0),
                            (0.7, 1.6),
                            (5.0, 9.0 + size * 0.1),
                            [dust[0], dust[1], dust[2], 0.8],
                            Vec2::new(side * 140.0 * hard, -25.0),
                        );
                    }
                    if *shattered {
                        if let Some(g) = ground {
                            self.throw_clods(p - Vec2::new(0.0, 4.0), size.clamp(10.0, 50.0), g);
                        }
                    }
                }
                SimEvent::Bounced { pos, .. } => {
                    let dust = mix_rgb(self.particle_tint, [0.7, 0.65, 0.55], 0.5, 0.5);
                    self.burst(
                        Smoke,
                        v2(*pos),
                        3,
                        (5.0, 25.0),
                        (0.3, 0.6),
                        (5.0, 8.0),
                        dust,
                        Vec2::ZERO,
                    );
                }
                // A crate opened (#586): a gold burst of sparks and glints where the mole
                // took it, and a puff of wood dust.
                SimEvent::CrateCollected { worm, .. } => {
                    if let Some(p) = self.anims.get(worm).and_then(|a| a.last_pos) {
                        let at = p - Vec2::new(0.0, 4.0);
                        self.burst(
                            Spark,
                            at,
                            18,
                            (40.0, 150.0),
                            (0.3, 0.7),
                            (1.5, 3.0),
                            [3.0, 2.2, 0.8, 1.0],
                            Vec2::new(0.0, -90.0),
                        );
                        self.burst(
                            Spark,
                            at,
                            8,
                            (10.0, 60.0),
                            (0.5, 0.9),
                            (2.0, 3.5),
                            [2.6, 2.6, 2.4, 1.0],
                            Vec2::new(0.0, -50.0),
                        );
                        self.burst(
                            Smoke,
                            at,
                            4,
                            (8.0, 24.0),
                            (0.4, 0.8),
                            (5.0, 8.0),
                            [0.75, 0.62, 0.45, 0.5],
                            Vec2::new(0.0, -20.0),
                        );
                    }
                }
                // A dud (#600): the mine fizzles, a few weak sparks and a grey puff.
                SimEvent::MineDud { pos, .. } => {
                    let at = v2(*pos) - Vec2::new(0.0, 3.0);
                    self.burst(
                        Spark,
                        at,
                        6,
                        (10.0, 40.0),
                        (0.15, 0.4),
                        (1.0, 2.0),
                        [2.0, 1.2, 0.5, 1.0],
                        Vec2::new(0.0, -30.0),
                    );
                    self.burst(
                        Smoke,
                        at,
                        3,
                        (4.0, 12.0),
                        (0.8, 1.4),
                        (5.0, 8.0),
                        [0.55, 0.55, 0.55, 0.6],
                        Vec2::new(0.0, -14.0),
                    );
                }
                // A splash (#590): a crown of droplets thrown up, a low spray out to both
                // sides and a breath of mist, all scaled by how hard it went in.
                SimEvent::Splash { pos, strength } => {
                    let k = to_f32(*strength).clamp(0.0, 1.0);
                    let at = v2(*pos);
                    // It dents the surface, which rebounds into rings (#515).
                    self.waves.splash(at.x, 2.0 + 9.0 * k, 4.0 + 10.0 * k);
                    self.burst(
                        Droplet,
                        at,
                        (8.0 + 22.0 * k) as u32,
                        (30.0, 110.0 + 90.0 * k),
                        (0.5, 0.9 + 0.4 * k),
                        (2.5, 4.5 + 1.5 * k),
                        [0.62, 0.82, 1.0, 0.95],
                        Vec2::new(0.0, -170.0 - 160.0 * k),
                    );
                    for side in [-1.0f32, 1.0] {
                        self.burst(
                            Droplet,
                            at,
                            (3.0 + 8.0 * k) as u32,
                            (20.0, 60.0),
                            (0.35, 0.7),
                            (2.0, 3.5),
                            [0.75, 0.9, 1.0, 0.85],
                            Vec2::new(side * (70.0 + 80.0 * k), -60.0 - 40.0 * k),
                        );
                    }
                    if k > 0.2 {
                        self.burst(
                            Smoke,
                            at - Vec2::new(0.0, 2.0),
                            (2.0 + 4.0 * k) as u32,
                            (6.0, 20.0),
                            (0.5, 1.0),
                            (5.0, 8.0 + 6.0 * k),
                            [0.85, 0.92, 1.0, 0.28],
                            Vec2::new(0.0, -24.0),
                        );
                    }
                }
                SimEvent::Fired { worm, pos, dir, .. } => {
                    self.anims.entry(*worm).or_default().fired_at = self.time;
                    let d = v2(*dir).normalize_or_zero();
                    self.burst(
                        Spark,
                        v2(*pos),
                        8,
                        (20.0, 120.0),
                        (0.08, 0.2),
                        (2.0, 4.0),
                        [3.0, 2.0, 0.8, 1.0],
                        d * 160.0,
                    );
                    self.burst(
                        Smoke,
                        v2(*pos),
                        3,
                        (5.0, 30.0),
                        (0.3, 0.7),
                        (6.0, 10.0),
                        [0.8, 0.8, 0.8, 0.5],
                        d * 40.0,
                    );
                }
                // Elements reacting with the world (#689).
                SimEvent::Reacted { kind, points, hit } => self.on_reacted(*kind, points, *hit),
                SimEvent::Dug {
                    worm,
                    at,
                    dir,
                    done,
                    ..
                } => {
                    // Digging (#669): the mole keeps working the tool, and the face throws
                    // spoil back past it; a torch (level) roars with flame and molten
                    // sparks, a drill (down) hammers out chips and dust.
                    if !*done {
                        self.anims.entry(*worm).or_default().fired_at = self.time;
                    }
                    let (at, d) = (v2(*at), v2(*dir).normalize_or_zero());
                    let ground = self.particle_tint;
                    if d.y > 0.9 {
                        self.burst(
                            ParticleKind::Debris,
                            at - Vec2::new(0.0, 6.0),
                            6,
                            (40.0, 110.0),
                            (0.3, 0.6),
                            (1.5, 3.0),
                            [ground[0], ground[1], ground[2], 1.0],
                            Vec2::new(0.0, -120.0),
                        );
                        self.burst(
                            ParticleKind::Spark,
                            at,
                            4,
                            (30.0, 90.0),
                            (0.06, 0.15),
                            (1.0, 2.0),
                            [2.4, 2.0, 1.4, 1.0],
                            Vec2::new(0.0, -60.0),
                        );
                    } else {
                        self.burst(
                            ParticleKind::Spark,
                            at,
                            10,
                            (40.0, 140.0),
                            (0.12, 0.3),
                            (1.5, 3.0),
                            [3.2, 1.6, 0.5, 1.0],
                            -d * 90.0 + Vec2::new(0.0, -30.0),
                        );
                        self.burst(
                            ParticleKind::Debris,
                            at,
                            3,
                            (30.0, 80.0),
                            (0.3, 0.5),
                            (1.5, 2.5),
                            [ground[0] * 0.4, ground[1] * 0.35, ground[2] * 0.3, 1.0],
                            -d * 70.0 + Vec2::new(0.0, -50.0),
                        );
                    }
                    self.burst(
                        ParticleKind::Smoke,
                        at - Vec2::new(0.0, 4.0),
                        2,
                        (5.0, 20.0),
                        (0.5, 1.0),
                        (5.0, 9.0),
                        [0.55, 0.5, 0.45, 0.35],
                        Vec2::new(0.0, -26.0),
                    );
                }
                SimEvent::Ray {
                    weapon,
                    from,
                    to,
                    end,
                } => self.on_ray(*weapon, v2(*from), v2(*to), *end),
                SimEvent::Damaged {
                    worm,
                    amount,
                    source,
                } => {
                    self.anims.entry(*worm).or_default().hurt_until = self.time + 0.45;
                    if let (tt_proto::DamageSource::Weapon { by: Some(by), .. }, 1..) =
                        (source, amount)
                    {
                        self.hits.push((*by, *worm, false));
                    }
                    self.bleed(*worm, u32::from(*amount), source);
                }
                // Back from the dead (#715): its gravestone goes, and it rises in a column of
                // golden light.
                SimEvent::Revived { worm, at } => {
                    let a = self.anims.entry(*worm).or_default();
                    a.grave = None;
                    a.drowned = false;
                    a.lost = false;
                    a.died_at = f32::NEG_INFINITY;
                    a.landed_at = self.time;
                    let p = Vec2::new(to_f32(at.x), to_f32(at.y));
                    self.burst(
                        ParticleKind::Spark,
                        p,
                        28,
                        (40.0, 160.0),
                        (0.5, 1.1),
                        (1.5, 3.0),
                        [1.6, 1.3, 0.6, 1.0],
                        Vec2::new(0.0, -180.0),
                    );
                }
                // Warp pipes (#717): a puff of dust where a mole or a shot goes in, and a pop
                // of dust and sparks where it comes out (the mole squashing as it lands).
                SimEvent::PipeEnter { from, .. } => {
                    let p = Vec2::new(from.x as f32, from.y as f32);
                    self.burst(
                        ParticleKind::Smoke,
                        p,
                        6,
                        (10.0, 40.0),
                        (0.4, 0.8),
                        (3.0, 6.0),
                        [0.75, 0.7, 0.62, 0.5],
                        Vec2::new(0.0, -30.0),
                    );
                }
                // A launch pad (#692) flings a mole: a puff of dust, sparks, the plate
                // springing (keyed by the pad's id in the anims table).
                SimEvent::Launched { id, pos, .. } => {
                    let p = Vec2::new(to_f32(pos.x), to_f32(pos.y));
                    self.pad_flings.insert(*id, self.time);
                    let tint = self.particle_tint;
                    self.burst(
                        ParticleKind::Smoke,
                        p,
                        10,
                        (20.0, 60.0),
                        (0.4, 0.8),
                        (3.0, 6.0),
                        [tint[0], tint[1], tint[2], 0.55],
                        Vec2::new(0.0, -20.0),
                    );
                    self.burst(
                        ParticleKind::Spark,
                        p,
                        8,
                        (40.0, 110.0),
                        (0.2, 0.4),
                        (0.8, 1.5),
                        [3.0, 2.4, 1.0, 1.0],
                        Vec2::new(0.0, 160.0),
                    );
                }
                // A sentry fires (#692): a muzzle flash; the round is the `Ray`.
                SimEvent::SentryFired { from, .. } => {
                    let p = Vec2::new(to_f32(from.x), to_f32(from.y));
                    self.burst(
                        ParticleKind::Spark,
                        p,
                        6,
                        (40.0, 120.0),
                        (0.08, 0.18),
                        (0.8, 1.4),
                        [4.0, 2.6, 1.0, 1.0],
                        Vec2::ZERO,
                    );
                }
                // A beacon calls the crate (#692): a flare of light where it stood.
                SimEvent::BeaconCalled { pos } => {
                    let p = Vec2::new(to_f32(pos.x), to_f32(pos.y));
                    self.burst(
                        ParticleKind::Spark,
                        p - Vec2::new(0.0, 12.0),
                        16,
                        (30.0, 90.0),
                        (0.4, 0.9),
                        (1.0, 2.0),
                        [3.0, 2.0, 0.8, 1.0],
                        Vec2::new(0.0, -40.0),
                    );
                }
                // A gas cloud bursts out (#524): a gout of green smoke.
                SimEvent::CloudLaid { pos, radius } => {
                    let p = Vec2::new(to_f32(pos.x), to_f32(pos.y));
                    let r = to_f32(*radius);
                    self.burst(
                        ParticleKind::Smoke,
                        p,
                        26,
                        (r * 0.4, r * 1.1),
                        (1.0, 2.0),
                        (6.0, 12.0),
                        [0.45, 0.62, 0.18, 0.6],
                        Vec2::new(0.0, -10.0),
                    );
                }
                // A gravity well opens (#524): a violet flash and a ring of sparks sucked in.
                SimEvent::WellOpened { pos, radius, .. } => {
                    let p = Vec2::new(to_f32(pos.x), to_f32(pos.y));
                    self.burst(
                        ParticleKind::Spark,
                        p,
                        24,
                        (to_f32(*radius) * 0.6, to_f32(*radius) * 1.2),
                        (0.3, 0.6),
                        (1.0, 2.0),
                        [1.6, 0.7, 2.8, 1.0],
                        Vec2::ZERO,
                    );
                }
                // It collapses (#524): the blast is the weapon's; add a violet burst.
                SimEvent::WellCollapsed { pos } => {
                    let p = Vec2::new(to_f32(pos.x), to_f32(pos.y));
                    self.burst(
                        ParticleKind::Spark,
                        p,
                        30,
                        (60.0, 180.0),
                        (0.3, 0.7),
                        (1.0, 2.2),
                        [1.8, 0.8, 3.0, 1.0],
                        Vec2::ZERO,
                    );
                }
                // A decoy draws a homing shot (#692): a glint on the decoy.
                SimEvent::Decoyed { at, .. } => {
                    let p = Vec2::new(to_f32(at.x), to_f32(at.y));
                    self.burst(
                        ParticleKind::Spark,
                        p - Vec2::new(0.0, 10.0),
                        10,
                        (20.0, 60.0),
                        (0.3, 0.6),
                        (1.0, 2.0),
                        [3.0, 1.2, 1.2, 1.0],
                        Vec2::new(0.0, 0.0),
                    );
                }
                // A vent rumbles a turn ahead (#730): dust shaken off its rim and a wisp of
                // steam or smoke from the mouth.
                SimEvent::VentRumbling { at, lava } => {
                    let p = Vec2::new(at.x as f32, at.y as f32);
                    let (wisp, glow) = if *lava {
                        ([0.3, 0.27, 0.25, 0.6], [3.0, 1.2, 0.3, 1.0])
                    } else {
                        ([0.85, 0.88, 0.9, 0.45], [0.8, 0.9, 1.0, 0.0])
                    };
                    self.plume(
                        p,
                        4,
                        Vec2::new(3.0, 2.0),
                        (8.0, 14.0),
                        (1.6, 2.6),
                        wisp,
                        18.0,
                        0.8,
                    );
                    self.burst(
                        ParticleKind::Smoke,
                        p,
                        8,
                        (10.0, 40.0),
                        (0.4, 0.9),
                        (3.0, 6.0),
                        mix_rgb(self.particle_tint, [0.6, 0.55, 0.5], 0.5, 0.55),
                        Vec2::new(0.0, -10.0),
                    );
                    if *lava {
                        self.burst(
                            ParticleKind::Spark,
                            p,
                            6,
                            (20.0, 60.0),
                            (0.4, 0.8),
                            (1.0, 2.0),
                            glow,
                            Vec2::new(0.0, -60.0),
                        );
                    }
                }
                // A vent erupts (#730): a column of spray or fire as high as it throws.
                SimEvent::VentErupted { at, lava } => {
                    let p = Vec2::new(at.x as f32, at.y as f32);
                    self.jets.push((p, *lava, self.time));
                    if *lava {
                        self.burst(
                            ParticleKind::Droplet,
                            p,
                            60,
                            (60.0, 160.0),
                            (0.8, 1.4),
                            (2.5, 4.5),
                            [4.0, 1.4, 0.3, 1.0],
                            Vec2::new(0.0, -260.0),
                        );
                        self.burst(
                            ParticleKind::Spark,
                            p,
                            50,
                            (30.0, 120.0),
                            (0.8, 1.8),
                            (1.5, 2.5),
                            [4.0, 1.8, 0.5, 1.0],
                            Vec2::new(0.0, -220.0),
                        );
                        let soot = mix_rgb([0.2, 0.18, 0.17], self.particle_tint, 0.15, 0.75);
                        self.plume(
                            p - Vec2::new(0.0, 60.0),
                            10,
                            Vec2::new(14.0, 50.0),
                            (18.0, 34.0),
                            (3.0, 5.0),
                            soot,
                            26.0,
                            0.6,
                        );
                    } else {
                        self.burst(
                            ParticleKind::Droplet,
                            p,
                            90,
                            (40.0, 120.0),
                            (0.9, 1.5),
                            (2.0, 3.5),
                            [0.75, 0.88, 1.0, 0.9],
                            Vec2::new(0.0, -330.0),
                        );
                        self.burst(
                            ParticleKind::Droplet,
                            p,
                            30,
                            (80.0, 200.0),
                            (0.4, 0.8),
                            (1.5, 2.5),
                            [0.8, 0.9, 1.0, 0.8],
                            Vec2::new(0.0, -120.0),
                        );
                        self.plume(
                            p - Vec2::new(0.0, 80.0),
                            12,
                            Vec2::new(12.0, 70.0),
                            (16.0, 30.0),
                            (2.0, 3.5),
                            [0.9, 0.92, 0.95, 0.5],
                            30.0,
                            0.5,
                        );
                    }
                }
                // A tree grew (#718): a puff of leaves drifting down from its crown.
                SimEvent::TreeGrew { at, stage, .. } => {
                    let p = Vec2::new(at.x as f32, at.y as f32 + 6.0);
                    self.burst(
                        ParticleKind::Debris,
                        p,
                        6 + 3 * u32::from(*stage),
                        (15.0, 45.0),
                        (1.2, 2.2),
                        (1.5, 3.0),
                        [0.36, 0.5, 0.18, 1.0],
                        Vec2::new(0.0, 25.0),
                    );
                }
                SimEvent::PipeExit { worm, at } => {
                    let p = Vec2::new(at.x as f32, at.y as f32);
                    self.anims.entry(*worm).or_default().landed_at = self.time;
                    self.burst(
                        ParticleKind::Smoke,
                        p,
                        8,
                        (20.0, 60.0),
                        (0.4, 0.8),
                        (3.0, 6.0),
                        [0.75, 0.7, 0.62, 0.55],
                        Vec2::new(0.0, -30.0),
                    );
                    self.burst(
                        ParticleKind::Spark,
                        p,
                        10,
                        (40.0, 120.0),
                        (0.3, 0.6),
                        (1.0, 2.0),
                        [1.4, 1.2, 0.7, 1.0],
                        Vec2::new(0.0, -120.0),
                    );
                }
                SimEvent::PipeShot { from, to } => {
                    for at in [from, to] {
                        self.burst(
                            ParticleKind::Smoke,
                            Vec2::new(at.x as f32, at.y as f32),
                            5,
                            (10.0, 50.0),
                            (0.3, 0.6),
                            (3.0, 5.0),
                            [0.75, 0.7, 0.62, 0.5],
                            Vec2::new(0.0, -30.0),
                        );
                    }
                }
                // A puff where the worm was, covering the swap to its gravestone (#252).
                SimEvent::Died { worm, source } => {
                    if let tt_proto::DamageSource::Weapon { by: Some(by), .. } = source {
                        self.hits.push((*by, *worm, true));
                    }
                    let a = self.anims.entry(*worm).or_default();
                    a.died_at = self.time;
                    a.drowned = matches!(source, tt_proto::DamageSource::Drown);
                    // Off the map (#584) it's out of sight: no puff, no gravestone.
                    a.lost = matches!(source, tt_proto::DamageSource::OffMap);
                    let puff = !a.drowned && !a.lost;
                    if let Some(p) = self
                        .anims
                        .get(worm)
                        .and_then(|a| a.last_pos)
                        .filter(|_| puff)
                    {
                        self.burst(
                            Smoke,
                            p,
                            14,
                            (20.0, 70.0),
                            (0.5, 1.0),
                            (8.0, 14.0),
                            [0.85, 0.85, 0.85, 0.7],
                            Vec2::new(0.0, -30.0),
                        );
                    }
                }
                _ => {}
            }
        }
    }

    /// Surface decoration (#577) on the Back layer: over the ground, behind everything
    /// else. Plants sway with the wind (hanging ones swing), scorched pieces go dark.
    fn draw_decor(&mut self, atlas: &GpuAtlas, wind: f32, time: f32) {
        let (lo, hi) = self
            .view
            .unwrap_or((Vec2::splat(f32::MIN), Vec2::splat(f32::MAX)));
        for p in &self.decor.pieces {
            if p.root.x < lo.x || p.root.x > hi.x || p.root.y < lo.y || p.root.y > hi.y {
                continue;
            }
            // No mushrooms or roots indoors (#649).
            let at = tt_proto::IVec2::new(p.root.x as i32, p.root.y as i32);
            if self.veils.rooms.iter().any(|r| r.room.contains(at, 3)) {
                continue;
            }
            if !atlas.has(p.sprite) {
                continue;
            }
            let region = atlas.region(p.sprite);
            let sway = if p.sways && !p.burnt {
                let gust = (time * 0.9 + p.root.x * 0.013).sin() * 0.5 + 0.5;
                let lean = wind * (0.18 + 0.12 * gust);
                let flutter = (time * 2.1 + p.phase).sin() * (0.05 + 0.05 * wind.abs());
                if p.hangs {
                    -(lean + flutter) * 0.6
                } else {
                    lean + flutter
                }
            } else {
                0.0
            };
            let tint = if p.burnt {
                [0.22, 0.18, 0.15, 1.0]
            } else {
                [1.0; 4]
            };
            let flip = if p.flip { -1.0 } else { 1.0 };
            let inst = SpriteInstance::new(region, p.root, p.tilt + sway, flip, tint);
            let size = Vec2::from(inst.size) * if p.burnt { p.scale * 0.85 } else { p.scale };
            self.instances[Layer::Back as usize].push(inst.sized(size));
        }
    }

    /// Forget the last match (#661): every mole's, gadget's and vehicle's animation state,
    /// and whatever is still in the air, keeping the configuration (style, tint, weapons,
    /// decoration). Their timers are on the scene clock and their keys are entity ids,
    /// which the next match reuses from 0: kept, a mole would still be "hurt" or "landing"
    /// until the new clock caught up with the old one, flashing red in a frozen pose.
    pub fn new_match(&mut self) {
        self.anims.clear();
        self.pad_flings.clear();
        self.jets.clear();
        self.spawns.clear();
        self.trail_accum = 0.0;
        self.spins.clear();
        self.vehs.clear();
        self.seats.clear();
        self.hops.clear();
        self.rotors.clear();
        self.below.clear();
        self.fuses.clear();
        self.blasts.clear();
        self.puffs.clear();
        self.pending_ground.clear();
        self.pending_landing.clear();
        self.sinkers.clear();
        self.planes.clear();
        self.crusts.clear();
        self.dipped_tick = 0;
        self.casing_ground.clear();
        self.clods.clear();
        self.tracers.clear();
        self.hits.clear();
        self.emotes.clear();
    }

    /// Move the scene clock to `time`, returning the step. A clock that went back means a
    /// new match (or a restart, or a replay) on the same renderer: nothing timed on the old
    /// clock may carry over (#661).
    fn advance_clock(&mut self, time: f32) -> f32 {
        if time + 0.5 < self.time {
            self.new_match();
        }
        let dt = (time - self.time).clamp(0.0, 0.25);
        self.time = time;
        dt
    }

    /// Build this frame's sprite instances and trail particles.
    pub fn build(
        &mut self,
        atlas: &GpuAtlas,
        prev: &SceneSnapshot,
        cur: &SceneSnapshot,
        alpha: f32,
        echo: Echo,
        time: f32,
    ) {
        let dt = self.advance_clock(time);
        self.motes.step(dt, cur.wind, cur.weather);
        self.waves.step(dt);
        for l in &mut self.instances {
            l.clear();
        }
        let lerp = |a: Option<Vec2>, b: Vec2| a.map_or(b, |a| a.lerp(b, alpha));
        self.draw_decor(atlas, cur.wind, time);
        self.sink_lost(atlas, prev, cur, time);
        self.fly_planes(atlas, time);
        if cur.tick != self.dipped_tick {
            self.dipped_tick = cur.tick;
            for &(at, k) in &cur.lava_dips {
                self.lava_splash(at, k, time);
            }
        }
        self.draw_crusts(atlas, time);
        self.draw_storm(atlas, cur.turn.storm_px, dt, time);
        self.step_jets(dt, time);

        // Reactions (#516): a mole's team cheers when it hurts an enemy and facepalms when it
        // hurts itself; a kill gets a fist pump. Emotes play on the sending team's moles.
        let team_of = |id: WormId| cur.worms.iter().find(|w| w.id == id).map(|w| w.palette);
        let living = |w: &&WormSnap| w.mode != MovementMode::Dead;
        for (by, hit, killed) in std::mem::take(&mut self.hits) {
            let (Some(us), Some(them)) = (team_of(by), team_of(hit)) else {
                continue;
            };
            for w in cur.worms.iter().filter(living).filter(|w| w.palette == us) {
                if w.id == hit {
                    continue;
                }
                let what = match (us == them, killed && w.id == by) {
                    (false, true) => Reaction::Celebrate,
                    (false, false) => Reaction::Cheer,
                    (true, _) => Reaction::Facepalm,
                };
                let a = self.anims.entry(w.id).or_default();
                // The strongest feeling wins: a kill over a hit, a blunder over a cheer.
                let start = time + 0.3 + 0.12 * (w.id.0.index % 3) as f32;
                match a.react {
                    Some((r, t0)) if !r.idle() && r >= what && time < t0 + r.seconds() => {}
                    _ => a.react = Some((what, start)),
                }
            }
        }
        for (palette, what) in std::mem::take(&mut self.emotes) {
            let turn = cur.turn.team == Some(palette);
            for w in cur
                .worms
                .iter()
                .filter(living)
                .filter(|w| w.palette == palette)
            {
                let playing = cur.active.is_some_and(|a| a.worm == w.id);
                if turn && !playing {
                    continue;
                }
                let start = time
                    + if turn {
                        0.0
                    } else {
                        0.1 * (w.id.0.index % 4) as f32
                    };
                self.anims.entry(w.id).or_default().react = Some((what, start));
            }
        }

        // What moles watch (#516): the shot in flight, else the mole whose turn it is.
        let flying = |p: &&ProjSnap| !p.waiting;
        let focus = cur
            .projectiles
            .iter()
            .find(flying)
            .map(|p| {
                lerp(
                    prev.projectiles
                        .iter()
                        .find(|q| q.id == p.id)
                        .map(|q| q.pos),
                    p.pos,
                )
            })
            .or_else(|| {
                let a = cur.active?;
                let w = cur.worms.iter().find(|w| w.id == a.worm)?;
                let before = prev.worms.iter().find(|p| p.id == w.id).map(|p| p.pos);
                Some(lerp(before, w.pos))
            });
        // What they cower from (#516): a lit charge, a walking bomb or a burning mine
        // nearby, or a shot coming down close.
        let threats = threats(cur);

        // Worms. Landings kick up a ring of dust once the loop is done (#590).
        let mut land_dust: Vec<(Vec2, f32)> = Vec::new();
        // Footsteps scuff a little dust behind them (#590): `(feet, which way it walks)`.
        let mut step_dust: Vec<(Vec2, f32)> = Vec::new();
        // Lingering hazards (#524).
        self.hazards(atlas, cur, prev, alpha, dt);
        // Warp pipes (#717): an elbow out of the ground per mouth, each pair in its own
        // colour, standing where it was placed even when the ground goes.
        for (k, pair) in cur.pipes.iter().enumerate() {
            let tint = PIPE_TINTS[k % PIPE_TINTS.len()];
            for (at, facing) in pair {
                self.contact_shadow(
                    atlas,
                    *at + Vec2::new(-3.0 * f32::from(*facing), 0.5),
                    18.0,
                    0.5,
                );
                self.instances[Layer::Main as usize].push(SpriteInstance::new(
                    atlas.region("obj/pipe"),
                    *at,
                    0.0,
                    f32::from(*facing),
                    tint,
                ));
            }
        }

        for w in &cur.worms {
            // Inside a warp pipe (#717): nowhere to be seen until it pops out.
            if cur.piped.contains(&w.id) {
                if let Some(a) = self.anims.get_mut(&w.id) {
                    a.last_pos = None;
                }
                continue;
            }
            let before = prev.worms.iter().find(|p| p.id == w.id).map(|p| p.pos);
            let pos = lerp(before, w.pos);
            let feet = pos + Vec2::new(0.0, cur.worm_radius);
            let anim = self.anims.entry(w.id).or_default();
            let drawn_before = anim.last_pos;
            let moved = anim.last_pos.map_or(0.0, |l| (pos - l).length());
            anim.last_pos = Some(pos);
            // Where its contact shadow lies (#438): under its feet while it stands, left on
            // that ground while it's in the air.
            match w.mode {
                MovementMode::Walk => anim.ground = Some(feet),
                MovementMode::Dead | MovementMode::Riding => anim.ground = None,
                _ => {}
            }
            let ground = anim.ground;
            let hurt = anim.hurt_until > time;
            let is_active = cur.active.is_some_and(|a| a.worm == w.id);
            let facing = if is_active {
                echo.facing.unwrap_or(w.facing)
            } else {
                w.facing
            };
            // Transitions (#331): a landing squash, and a backflip when a standing worm
            // leaves the ground upwards and backwards without having been hit.
            let was = anim.last_mode.replace(w.mode);
            // Boarding or leaving a vehicle (#589): it hops in from where it stood, or out
            // from its seat to where the sim put it.
            if w.mode == MovementMode::Riding && was.is_some_and(|m| m != MovementMode::Riding) {
                let from = head_of(drawn_before.unwrap_or(pos), cur.worm_radius, w.facing);
                self.hops.insert(
                    w.id,
                    Hop {
                        born: time,
                        entering: true,
                        from,
                    },
                );
            } else if was == Some(MovementMode::Riding)
                && !matches!(w.mode, MovementMode::Riding | MovementMode::Dead)
                && self.seats.contains_key(&w.id)
            {
                self.hops.insert(
                    w.id,
                    Hop {
                        born: time,
                        entering: false,
                        from: Vec2::ZERO,
                    },
                );
            }
            let airborne = |m: Option<MovementMode>| {
                matches!(m, Some(MovementMode::Air | MovementMode::Parachute))
            };
            if w.mode == MovementMode::Walk && airborne(was) {
                anim.landed_at = time;
                if anim.air_vy > 2.0 {
                    land_dust.push((feet, anim.air_vy));
                }
            }
            anim.air_vy = if airborne(Some(w.mode)) { w.vel.y } else { 0.0 };
            // A puff every half stride on the ground (a whole-pixel step is at most a few
            // px a frame; a bigger jump is a teleport or a respawn, not a step).
            if w.mode == MovementMode::Walk && moved > 0.05 && moved < 8.0 {
                anim.step_dust += moved;
                if anim.step_dust >= WALK_STRIDE / 2.0 {
                    anim.step_dust = 0.0;
                    let dir = (pos.x - before.unwrap_or(pos).x).signum();
                    step_dust.push((feet, if dir == 0.0 { w.facing } else { dir }));
                }
            }
            if w.mode == MovementMode::Air
                && was == Some(MovementMode::Walk)
                && w.vel.y < 0.0
                && w.vel.x * w.facing < -0.1
                && !hurt
            {
                anim.flip_from = Some(time);
            }
            if w.mode != MovementMode::Air {
                anim.flip_from = None;
            }
            // Blasted (#487): it tumbles head over heels with its speed, then rights itself.
            let tumbling = w.flung && w.mode == MovementMode::Air;
            if tumbling {
                anim.tumble = (anim.tumble + w.vel.x * 2.6 * dt) % std::f32::consts::TAU;
            } else if anim.tumble != 0.0 {
                let a = anim.tumble.rem_euclid(std::f32::consts::TAU);
                let a = if a > std::f32::consts::PI {
                    a - std::f32::consts::TAU
                } else {
                    a
                };
                anim.tumble = if a.abs() < 0.01 {
                    0.0
                } else {
                    a * (1.0 - (dt * 14.0).min(1.0))
                };
            }
            // How it holds the weapon while it may use it (#516), kept for the action when it
            // fires, with what's in its paw: the weapon as held (`held/<id>`), the round it
            // fires, or the weapon's icon at a hand's size.
            let aiming = is_active && cur.active.is_some_and(|a| a.aiming);
            let holding = is_active
                && w.mode == MovementMode::Walk
                && cur.turn.seconds_left.is_some()
                && !cur.turn.waiting;
            let aim_deg = if aiming {
                echo.aim_deg.unwrap_or(w.aim_deg)
            } else {
                0.0
            };
            if let (true, Some(h)) = (holding, cur.turn.hold) {
                anim.hold = Some((h, aim_deg));
                let id = cur.turn.weapon_id.as_deref().unwrap_or_default();
                let own = format!("held/{id}");
                let icon = format!("weapons/{id}");
                let long = if h == Hold::Carry { 18.0 } else { 11.0 };
                anim.held = if atlas.has(&own) {
                    Some((own, None))
                } else if let Some(p) = cur.turn.held.as_ref().filter(|p| atlas.has(p)) {
                    // A round thrown or set down is held at a paw's size.
                    let cap = match h {
                        Hold::Throw => Some(8.0),
                        Hold::Plant => Some(9.0),
                        _ => None,
                    };
                    let big = Vec2::from(atlas.region(p).size).max_element();
                    Some((p.clone(), cap.filter(|&c| big > c)))
                } else {
                    atlas.has(&icon).then_some((icon, Some(long)))
                };
            }
            let act = anim
                .hold
                .map(|(h, deg)| (h, deg, (time - anim.fired_at) / h.act_s()))
                .filter(|&(_, _, t)| (0.0..1.0).contains(&t));
            // Danger close, and not busy aiming: it cowers (#516).
            let cower = (!aiming && w.mode == MovementMode::Walk)
                .then(|| {
                    threats
                        .iter()
                        .filter(|(at, r)| (*at - pos).length() < *r)
                        .min_by(|a, b| (a.0 - pos).length().total_cmp(&(b.0 - pos).length()))
                })
                .flatten()
                .map(|(at, _)| {
                    if (at.x - pos.x) * facing > 0.0 {
                        -1.0
                    } else {
                        1.0
                    }
                });
            // Art from before #331 lacks the new poses: keep to the old ones then.
            let pick = |name: &str, old: &str| {
                if atlas.has(name) {
                    atlas.region(name)
                } else {
                    atlas.region(old)
                }
            };
            let mut rot = 0.0;
            // Drowning (#335): it sinks, flailing and fading, trailing bubbles; drowned
            // worms leave no gravestone.
            let mut sink = 0.0;
            let mut fade = 1.0;
            let mut bubble = None;
            let mut sweat = None;
            let mut dig = None;
            // The winners hop for joy at the end (#423).
            let cheering = w.mode == MovementMode::Walk
                && moved <= 0.05
                && cur.turn.match_over == Some(Some(w.palette));
            let mut hop = 0.0;
            // What the rig should do (#442), judged alongside the frame. The 8-bit style keeps
            // the stepped frames, which suit it; so do atlases without the rig's parts.
            // pixel8 on the classic atlas (its own not generated) has no frames: rig it too.
            let rigged = atlas.has("mole/body")
                && (self.style != GraphicsStyle::Pixel8 || !atlas.has("worm/walk/0"));
            let mut kind = PoseKind::Idle;
            let mut region = match w.mode {
                MovementMode::Dead if anim.lost => continue,
                MovementMode::Dead if anim.drowned => {
                    let t = (time - anim.died_at) / DROWN_S;
                    if !(0.0..1.0).contains(&t) || !(rigged || atlas.has("worm/drown/0")) {
                        continue;
                    }
                    sink = DROWN_PX * t;
                    fade = 1.0 - t * t;
                    kind = PoseKind::Drown(t);
                    if self.rng.unit() < 0.25 {
                        bubble = Some(pos + Vec2::new(0.0, sink - cur.worm_radius));
                    }
                    atlas.frame("worm/drown", time - anim.died_at, "worm/drown/0")
                }
                MovementMode::Dead
                    if time - anim.died_at < DIE_S && (rigged || atlas.has("worm/die/0")) =>
                {
                    kind = PoseKind::Die((time - anim.died_at) / DIE_S);
                    atlas.frame("worm/die", time - anim.died_at, "worm/die/0")
                }
                MovementMode::Dead => {
                    // The grave rests on the ground below and falls when it's carved away,
                    // or sinks into the sea (#344).
                    let (g, start) = anim.grave.get_or_insert((
                        Grave {
                            y: feet.y,
                            vy: 0.0,
                            gone: false,
                        },
                        feet.y,
                    ));
                    let sank = step_grave(g, w.grave_floor, cur.sea_y, *start, dt);
                    let (gy, gone) = (g.y, g.gone);
                    if sank {
                        self.burst(
                            ParticleKind::Droplet,
                            Vec2::new(feet.x, gy),
                            10,
                            (30.0, 110.0),
                            (0.4, 0.8),
                            (3.0, 5.0),
                            [0.5, 0.75, 1.0, 0.9],
                            Vec2::new(0.0, -140.0),
                        );
                    }
                    if !gone {
                        self.instances[Layer::Back as usize].push(SpriteInstance::new(
                            atlas.region("obj/gravestone"),
                            Vec2::new(feet.x, gy),
                            0.0,
                            1.0,
                            [1.0; 4],
                        ));
                    }
                    continue;
                }
                _ if tumbling => {
                    kind = PoseKind::Tumble;
                    pick("worm/hurt", "worm/fall")
                }
                _ if hurt && w.mode != MovementMode::Riding => {
                    kind = PoseKind::Hurt;
                    pick("worm/hurt", "worm/fall")
                }
                MovementMode::Rope => {
                    kind = PoseKind::Rope;
                    pick("worm/rope", "worm/fall")
                }
                MovementMode::Jetpack => {
                    kind = PoseKind::Jetpack;
                    pick("worm/jetpack", "worm/jump")
                }
                MovementMode::Parachute => {
                    kind = PoseKind::Parachute;
                    pick("worm/parachute", "worm/fall")
                }
                MovementMode::Walk if w.crouch > 0.0 => {
                    kind = PoseKind::Crouch(w.crouch);
                    pick("worm/land", "worm/idle/0")
                }
                MovementMode::Walk if moved > 0.05 => {
                    kind = PoseKind::Walk;
                    anim.walked += moved;
                    // The cycle is stepped by distance, so the feet keep pace with the ground
                    // at any speed (#409): eight frames over 20 px, or four on older atlases.
                    let n = if atlas.has("worm/walk/7") { 8 } else { 4 };
                    let step = WALK_STRIDE / n as f32;
                    atlas.region(&format!("worm/walk/{}", (anim.walked / step) as usize % n))
                }
                MovementMode::Walk if act.is_some() && rigged => {
                    if let Some((hold, deg, t)) = act {
                        kind = PoseKind::Act { deg, hold, t };
                    }
                    pick("worm/recoil", "worm/idle/0")
                }
                MovementMode::Walk if cower.is_some() => {
                    kind = PoseKind::Cower {
                        away: cower.unwrap_or(1.0),
                    };
                    if self.rng.unit() < dt * 5.0 {
                        sweat = Some(pos + Vec2::new(-2.0 * facing, -cur.worm_radius * 2.4));
                    }
                    if atlas.has("worm/cower") {
                        atlas.region("worm/cower")
                    } else {
                        pick("worm/hurt", "worm/idle/0")
                    }
                }
                MovementMode::Walk if time - anim.landed_at < LAND_S => {
                    kind = PoseKind::Land;
                    pick("worm/land", "worm/idle/0")
                }
                MovementMode::Walk if time - anim.fired_at < RECOIL_S => {
                    kind = PoseKind::Recoil;
                    pick("worm/recoil", "worm/idle/0")
                }
                MovementMode::Walk
                    if (aiming || holding && rigged) && (rigged || atlas.has("worm/aim/0")) =>
                {
                    let aim = aim_deg;
                    kind = PoseKind::Aim {
                        deg: aim,
                        hold: cur.turn.hold.unwrap_or_default(),
                        charge: cur.turn.charge.unwrap_or(0.0),
                    };
                    atlas.region(&format!("worm/aim/{}", aim_frame(aim)))
                }
                MovementMode::Walk if cheering => {
                    hop = hop_height(time, w.id.0.index);
                    kind = PoseKind::Cheer(hop);
                    if hop > 0.5 {
                        pick("worm/jump", "worm/idle/0")
                    } else {
                        pick("worm/land", "worm/idle/0")
                    }
                }
                MovementMode::Walk if atlas.has("worm/breathe/0") => {
                    atlas.region(&idle_frame(time, w.id.0.index))
                }
                MovementMode::Walk => atlas.frame(
                    "worm/idle",
                    time + w.id.0.index as f32 * 0.37,
                    "worm/idle/0",
                ),
                _ => {
                    if let Some(t0) = anim.flip_from {
                        // Backwards: counter-clockwise on screen when facing right.
                        rot = -w.facing * (((time - t0) / FLIP_S).min(1.0) * std::f32::consts::TAU);
                    }
                    kind = PoseKind::Air {
                        rising: w.vel.y < 0.0,
                    };
                    if w.vel.y < 0.0 {
                        atlas.region("worm/jump")
                    } else {
                        atlas.region("worm/fall")
                    }
                }
            };
            // Reactions, idles and emotes (#516) take over a mole at rest: emotes even while
            // it aims; idles come after a while of nothing else and give way to anything.
            if moved > 0.05 || (aim_deg - anim.last_aim).abs() > 0.01 {
                anim.still_since = time;
            }
            anim.last_aim = aim_deg;
            let resting = matches!(kind, PoseKind::Idle | PoseKind::Land);
            let live = anim
                .react
                .map(|(r, t0)| (r, (time - t0) / r.seconds()))
                .filter(|&(_, t)| t < 1.0);
            if anim.react.is_some() && live.is_none() {
                anim.react = None;
                anim.calm_since = time;
            }
            let emoting = live.filter(|(r, t)| *t >= 0.0 && Reaction::EMOTES.contains(r));
            let mut react = match live {
                Some((r, t)) if t >= 0.0 && (resting || emoting.is_some() && holding) => {
                    if r.idle() && !resting {
                        None
                    } else {
                        Some((r, t))
                    }
                }
                _ => None,
            };
            // The turn's mole, idle with the clock low, glances at its watch (#516).
            let late = cur.turn.seconds_left.is_some_and(|s| s < 10.0);
            if react.is_none()
                && holding
                && rigged
                && late
                && time - anim.still_since > 3.0
                && matches!(kind, PoseKind::Aim { .. })
            {
                let t = ((time - anim.still_since - 3.0) / Reaction::Watch.seconds()).fract();
                react = Some((Reaction::Watch, t));
            }
            // An idle, now and then, after a few calm seconds (each mole on its own clock).
            let wait = 5.0 + (w.id.0.index % 4) as f32 * 1.3 + (anim.idles % 3) as f32;
            if react.is_none() && kind == PoseKind::Idle && !is_active && rigged {
                if live.is_none() && time - anim.calm_since > wait {
                    const IDLES: [Reaction; 4] = [
                        Reaction::LookAround,
                        Reaction::Scratch,
                        Reaction::Yawn,
                        Reaction::Dig,
                    ];
                    let pick = (w.id.0.index as usize * 7 + anim.idles as usize * 3) % 4;
                    anim.react = Some((IDLES[pick], time));
                    anim.idles += 1;
                }
            } else if kind != PoseKind::Idle {
                anim.calm_since = time;
                if anim.react.is_some_and(|(r, _)| r.idle()) && react.is_none() {
                    anim.react = None;
                }
            }
            if let Some((what, t)) = react {
                kind = PoseKind::React { what, t };
                hop = hop.max(what.hop(t));
                // 8-bit frames for those it has them for.
                let frame = match what {
                    Reaction::Cheer | Reaction::Celebrate => "worm/cheer",
                    Reaction::Facepalm => "worm/facepalm",
                    Reaction::Wave => "worm/wave",
                    Reaction::Laugh => "worm/laugh",
                    Reaction::Point => "worm/point",
                    Reaction::Dance => "worm/dance",
                    _ => "",
                };
                if atlas.has(frame) {
                    region = atlas.region(frame);
                }
                if what == Reaction::Dig && self.rng.unit() < dt * 14.0 {
                    dig = Some(feet + Vec2::new(6.0 * facing, -1.0));
                }
            }
            rot += anim.tumble;
            // Its gaze (#516): along the aim while it aims, else at what's happening.
            let head = pos - Vec2::new(0.0, cur.worm_radius * 1.6);
            let look = if aiming {
                let a = echo.aim_deg.unwrap_or(w.aim_deg).to_radians();
                Some(Vec2::new(a.cos(), -a.sin()))
            } else {
                focus
                    .map(|f| f - head)
                    .filter(|d| d.length() > 6.0)
                    .map(|d| Vec2::new(d.x * facing, d.y))
            };
            // pixel8's frames (#567): a doomed mole shows the stunned first frame of its
            // death, x-eyed, until the Reckoning comes for it.
            if w.doomed && !rigged && atlas.has("worm/die/0") {
                region = atlas.region("worm/die/0");
            }
            // The rig (#442): posed every frame, springs and all, and the team's hat (#518)
            // on its head, turning with it.
            let hat = cur
                .teams
                .iter()
                .find(|t| t.palette == w.palette)
                .and_then(|t| t.hat)
                .filter(|h| atlas.has(h) && w.mode != MovementMode::Dead);
            let rig_parts = rigged.then(|| {
                let mut parts = crate::rig::pose(
                    &mut anim.rig,
                    crate::rig::Frame {
                        kind,
                        walked: anim.walked,
                        dt,
                        time,
                        index: w.id.0.index,
                        look,
                        hp: w.health,
                        doomed: w.doomed,
                    },
                );
                if let Some(hat) = hat {
                    head_wear(&mut parts, hat);
                }
                parts
            });
            let grip = if rigged { anim.rig.grip } else { None };
            let held = anim.held.clone();
            // Whole-pixel steps and step-ups glide (#442).
            let feet = if rig_parts.is_some() {
                let y = anim
                    .rig
                    .smooth_feet(feet.y, w.mode == MovementMode::Walk, dt);
                Vec2::new(feet.x, y)
            } else {
                feet
            };
            // A flip turns about the body's centre, not the feet.
            let feet = if rot != 0.0 {
                pos + Vec2::from_angle(rot).rotate(Vec2::new(0.0, cur.worm_radius))
            } else {
                feet + Vec2::new(0.0, sink - hop)
            };
            // Poison bubbles up off a poisoned mole (#512).
            if w.poisoned && w.mode != MovementMode::Dead && self.rng.unit() < dt * 5.0 {
                let at = pos - Vec2::new(0.0, cur.worm_radius * 1.6);
                let color = [0.5, 1.4, 0.3, 0.95];
                self.plume(
                    at,
                    1,
                    Vec2::new(4.0, 2.0),
                    (2.0, 3.2),
                    (0.8, 1.3),
                    color,
                    14.0,
                    0.0,
                );
            }
            if let Some(at) = dig {
                let tint = self.particle_tint;
                self.burst(
                    ParticleKind::Debris,
                    at,
                    2,
                    (30.0, 70.0),
                    (0.3, 0.6),
                    (1.5, 2.5),
                    [tint[0], tint[1], tint[2], 1.0],
                    Vec2::new(-50.0 * facing, -60.0),
                );
            }
            if let Some(at) = sweat {
                self.burst(
                    ParticleKind::Droplet,
                    at,
                    1,
                    (10.0, 25.0),
                    (0.35, 0.55),
                    (1.5, 2.2),
                    [0.8, 0.92, 1.0, 0.85],
                    Vec2::new(-25.0 * facing, -30.0),
                );
            }
            // A doomed mole fizzes (#567): sparks crackle off its head and a wisp of smoke
            // rises, like a fuse burning down to the Reckoning.
            if w.doomed && w.mode != MovementMode::Dead {
                let top = pos - Vec2::new(0.0, cur.worm_radius * 3.2);
                if self.rng.unit() < 0.45 {
                    self.burst(
                        ParticleKind::Spark,
                        top,
                        2,
                        (40.0, 110.0),
                        (0.15, 0.35),
                        (1.0, 2.0),
                        [3.0, 1.9, 0.6, 1.0],
                        Vec2::new(0.0, -60.0),
                    );
                }
                if self.rng.unit() < 0.08 {
                    self.burst(
                        ParticleKind::Smoke,
                        top,
                        1,
                        (4.0, 12.0),
                        (0.8, 1.4),
                        (4.0, 7.0),
                        [0.35, 0.33, 0.32, 0.5],
                        Vec2::new(0.0, -25.0),
                    );
                }
            }
            if let Some(b) = bubble {
                self.burst(
                    ParticleKind::Droplet,
                    b,
                    1,
                    (5.0, 15.0),
                    (0.3, 0.6),
                    (2.0, 3.0),
                    [0.75, 0.9, 1.0, 0.8],
                    Vec2::new(0.0, -40.0),
                );
            }
            let tint = if hurt && (time * 20.0) as i32 % 2 == 0 {
                [1.6, 0.6, 0.6, 1.0]
            } else if sink > 0.0 {
                [0.7, 0.85, 1.1, fade] // under water: bluer, fading out
            } else {
                [1.0; 4]
            };
            // A lit jetpack on its back (#600), behind the body, with flames.
            if w.jetpack && atlas.has("mole/jetpack") {
                let pv = prev
                    .worms
                    .iter()
                    .find(|p| p.id == w.id)
                    .map_or(w.vel, |p| p.vel);
                self.jetpack(atlas, w, pos, rot, facing, w.vel - pv, time);
            }
            // Rope: small segments from the anchor to the worm's centre.
            // It runs from the first pivot through every corner it wraps round (#489).
            let line: Vec<Vec2> = w.rope.iter().copied().chain(std::iter::once(pos)).collect();
            for pair in line.windows(2).filter(|_| !w.rope.is_empty()) {
                let (a, d) = (pair[0], pair[1] - pair[0]);
                let n = (d.length() / 4.0).clamp(1.0, 256.0) as usize;
                for k in 0..=n {
                    let mut seg = SpriteInstance::new(
                        atlas.region("proj/pellet"),
                        a + d * (k as f32 / n as f32),
                        0.0,
                        1.0,
                        [0.45, 0.32, 0.2, 1.0],
                    );
                    seg.size = [seg.size[0] * 0.8, seg.size[1] * 0.8];
                    self.instances[Layer::Back as usize].push(seg);
                }
            }
            // Status: icy blue when frozen, sickly green when poisoned.
            let tint = if w.frozen {
                [tint[0] * 0.8, tint[1] * 0.92, tint[2] * 1.2, tint[3]]
            } else if w.poisoned {
                [tint[0] * 0.75, tint[1] * 1.25, tint[2] * 0.6, tint[3]]
            } else {
                tint
            };
            let tint = if atlas.has("worm/idle/0") {
                tint
            } else {
                // No art loaded: colour the placeholder box by team.
                let c = team_color_linear(w.palette, self.style);
                [c[0], c[1], c[2], 1.0]
            };
            // Its paw, for the weapon in its hands (#442): where it is, and the sprite, drawn
            // again over the weapon so the paw grips it.
            let mut hand: Option<(Vec2, SpriteInstance)> = None;
            // A rider is inside its vehicle: only its nameplate and crosshair show. One
            // hopping out is drawn by its hop until it lands (#589).
            let hopping_out = self
                .hops
                .get(&w.id)
                .is_some_and(|h| !h.entering && time - h.born < HOP_S);
            if w.mode != MovementMode::Riding && !hopping_out {
                if let (Some(g), true) = (ground, sink == 0.0) {
                    // Fainter and smaller the higher it is above the ground it left, and gone
                    // once it's well to the side of it (the ground there is unknown).
                    let h = g.y - (pos.y + cur.worm_radius);
                    let k = (1.0 - h / 60.0).clamp(0.0, 1.0)
                        * (1.0 - (pos.x - g.x).abs() / 40.0).clamp(0.0, 1.0)
                        * f32::from(h > -2.0);
                    self.contact_shadow(
                        atlas,
                        Vec2::new(pos.x, g.y + 0.5),
                        13.0 * (0.6 + 0.4 * k),
                        0.55 * k,
                    );
                }
                // A thin outline in the team's colour behind the whole mole (#510), so it
                // stands off any terrain and its team reads without the plate.
                let ring = team_color_linear(w.palette, self.style);
                let ring = [ring[0], ring[1], ring[2], 1.0];
                let silhouettes: Vec<SpriteInstance> = match &rig_parts {
                    Some(parts) => parts
                        .iter()
                        .filter(|p| atlas.has(p.name) || p.name == "mole/eyes/white")
                        .map(|p| {
                            let r = atlas.region(p.name);
                            let local = Vec2::new(p.at.x * facing, p.at.y);
                            let at = feet + Vec2::from_angle(rot).rotate(local);
                            SpriteInstance::new(r, at, rot + facing * p.rot, facing, ring)
                                .sized(Vec2::from(r.size) * p.scale)
                        })
                        .collect(),
                    None => vec![SpriteInstance::new(region, feet, rot, facing, ring)],
                };
                if w.mode != MovementMode::Dead {
                    self.instances[Layer::Main as usize]
                        .extend(team_outline(&silhouettes, OUTLINE_ALPHA * tint[3]));
                }
                match &rig_parts {
                    Some(parts) => {
                        for p in parts {
                            // Atlases from before #516 have open eyes with the pupils on.
                            let name = match p.name {
                                n if atlas.has(n) => n,
                                "mole/eyes/white" => "mole/eyes/open",
                                _ => continue,
                            };
                            let r = atlas.region(name);
                            let local = Vec2::new(p.at.x * facing, p.at.y);
                            let at = feet + Vec2::from_angle(rot).rotate(local);
                            // The vest's patch wears the team's colour (#739).
                            let k = if p.name == "mole/vest/patch" {
                                [ring[0], ring[1], ring[2]]
                            } else {
                                [1.0; 3]
                            };
                            let shade = [
                                tint[0] * p.shade * k[0],
                                tint[1] * p.shade * k[1],
                                tint[2] * p.shade * k[2],
                                tint[3],
                            ];
                            let inst =
                                SpriteInstance::new(r, at, rot + facing * p.rot, facing, shade)
                                    .sized(Vec2::from(r.size) * p.scale);
                            if p.name == "mole/paw" {
                                hand = Some((at, inst));
                            }
                            self.instances[Layer::Main as usize].push(inst);
                        }
                    }
                    None => {
                        self.instances[Layer::Main as usize]
                            .push(SpriteInstance::new(region, feet, rot, facing, tint));
                        // Whole frames (pixel8) wear the hat where the rig's head rests.
                        if let Some(hat) = hat {
                            let r = atlas.region(hat);
                            let at = feet + Vec2::from_angle(rot).rotate(Vec2::new(0.0, -17.0));
                            self.instances[Layer::Main as usize]
                                .push(SpriteInstance::new(r, at, rot, facing, tint));
                        }
                    }
                }
                // A frozen mole stands in a block of ice (#512).
                if w.frozen && atlas.has("fx/iceblock") {
                    let r = atlas.region("fx/iceblock");
                    let h = cur.worm_radius * 5.2;
                    let size = Vec2::new(h * 0.78, h);
                    let shimmer = 0.85 + 0.15 * (time * 2.3 + w.id.0.index as f32).sin();
                    self.instances[Layer::Overlay as usize].push(
                        SpriteInstance::new(r, feet - Vec2::new(0.0, h * 0.48), rot, 1.0, {
                            [1.0 * shimmer, 1.15 * shimmer, 1.4 * shimmer, 0.55]
                        })
                        .sized(size),
                    );
                }
                // The weapon in its paw (#516), held as its rig says: the round it fires or
                // the weapon's icon, a radio, a girder overhead; a swing leaves a smear.
                if let Some(g) = grip {
                    let sprite = match g.sprite {
                        Some(n) if atlas.has(n) => Some((n, None)),
                        Some(_) => None,
                        None => held.as_ref().map(|(n, l)| (n.as_str(), *l)),
                    };
                    if let Some((name, long)) = sprite {
                        let r = atlas.region(name);
                        let size = Vec2::from(r.size);
                        let size = long.map_or(size, |l| size * (l / size.max_element().max(1.0)));
                        let world = |local: Vec2| {
                            feet + Vec2::from_angle(rot)
                                .rotate(Vec2::new(local.x * facing, local.y))
                        };
                        let place = |a: f32| {
                            let d = Vec2::new(a.cos(), -a.sin());
                            world(g.at + d * size.x * g.reach)
                        };
                        if g.smear > 0.0 {
                            for (k, alpha) in [(1.0f32, 0.38f32), (2.0, 0.24), (3.0, 0.12)] {
                                let a = g.angle + g.smear * k / 3.0;
                                self.instances[Layer::Overlay as usize].push(
                                    SpriteInstance::new(
                                        r,
                                        place(a),
                                        rot - facing * a,
                                        facing,
                                        [1.0, 1.0, 1.0, alpha],
                                    )
                                    .sized(size * Vec2::new(1.0, 1.6)),
                                );
                            }
                        }
                        self.instances[Layer::Overlay as usize].push(
                            SpriteInstance::new(
                                r,
                                place(g.angle),
                                rot - facing * g.angle,
                                facing,
                                [1.0; 4],
                            )
                            .sized(size),
                        );
                        if let Some((_, paw)) = hand {
                            self.instances[Layer::Overlay as usize].push(paw);
                        }
                    }
                }
                // Team marker over the head, always on: the nameplate hides while things fly
                // and when zoomed out, and team must never rest on colour alone (§11.4).
                // A team shield (#363): a pale bubble round the worm, pulsing gently.
                if w.shielded && atlas.has("fx/shield") {
                    let pulse = 1.0 + 0.06 * (self.time * 4.0).sin();
                    let d = (cur.worm_radius * 2.0 + 10.0) * pulse;
                    let mut bubble = SpriteInstance::new(
                        atlas.region("fx/shield"),
                        pos,
                        0.0,
                        1.0,
                        [0.75, 0.95, 1.3, 0.8],
                    );
                    bubble.size = [d, d];
                    self.instances[Layer::Overlay as usize].push(bubble);
                }
                if w.mode != MovementMode::Dead {
                    let c = team_color_linear(w.palette, self.style);
                    let lift = if hat.is_some() {
                        cur.hat_lift_of(w.palette)
                    } else {
                        0.0
                    };
                    let head = pos - Vec2::new(0.0, cur.worm_radius * 3.8 + MARKER_PX * 0.8 + lift);
                    self.instances[Layer::Overlay as usize].push(
                        SpriteInstance::new(
                            atlas.region(&format!("glyph/{}", w.palette % 8)),
                            head,
                            0.0,
                            1.0,
                            [c[0], c[1], c[2], 1.0],
                        )
                        .sized(Vec2::splat(MARKER_PX)),
                    );
                }
            }

            // Crosshair for the aiming worm.
            if let Some(a) = cur.active.filter(|a| {
                a.worm == w.id
                    && a.aiming
                    && matches!(w.mode, MovementMode::Walk | MovementMode::Riding)
            }) {
                let aim = echo
                    .aim_deg
                    .unwrap_or(w.aim_deg)
                    .clamp(a.aim_range.0, a.aim_range.1);
                let r = aim.to_radians();
                let dir = Vec2::new(r.cos() * facing, -r.sin());
                let at = pos + dir * AIM_LINE_PX;
                let c = team_color_linear(w.palette, self.style);
                // A dotted aim line out to the crosshair, and the power wedge filling along
                // it while charging (#256). Dark under-dots keep it readable on any sky.
                // The weapon in its hands (#267): the round it fires, pointed along the aim.
                // A rigged mole holds it as its rig says (#516, above).
                if let Some(held) = cur
                    .turn
                    .held
                    .as_deref()
                    .filter(|h| atlas.has(h) && grip.is_none() && !rigged)
                {
                    let rot = dir.y.atan2(dir.x);
                    let region = atlas.region(held);
                    let grip = pos + dir * (cur.worm_radius + 3.0);
                    self.instances[Layer::Overlay as usize]
                        .push(SpriteInstance::new(region, grip, rot, 1.0, [1.0; 4]));
                }
                // A laser sight (#524): a long red beam along the aim, fading with distance.
                if cur.laser {
                    let flicker = 0.85 + 0.15 * (time * 31.0).sin();
                    for (len, width, a) in [(520.0, 1.2, 0.55), (520.0, 3.5, 0.12)] {
                        let mut beam = SpriteInstance::new(
                            atlas.region("hud/white"),
                            pos + dir * 8.0,
                            dir.y.atan2(dir.x),
                            1.0,
                            [3.0, 0.25, 0.2, a * flicker],
                        );
                        beam.pivot = [0.0, 0.5];
                        beam.size = [len, width];
                        self.instances[Layer::Overlay as usize].push(beam);
                    }
                }
                for (p, size, tint) in aim_dots(pos, dir, cur.turn.charge) {
                    let ov = &mut self.instances[Layer::Overlay as usize];
                    ov.push(
                        SpriteInstance::new(
                            atlas.region("hud/white"),
                            p,
                            0.0,
                            1.0,
                            [0.0, 0.0, 0.0, 0.5],
                        )
                        .sized(Vec2::splat(size + 1.5)),
                    );
                    ov.push(
                        SpriteInstance::new(atlas.region("hud/white"), p, 0.0, 1.0, tint)
                            .sized(Vec2::splat(size)),
                    );
                }
                self.instances[Layer::Overlay as usize].push(SpriteInstance::new(
                    atlas.region("hud/crosshair"),
                    at,
                    0.0,
                    1.0,
                    [c[0], c[1], c[2], 1.0],
                ));
            }
        }
        self.anims
            .retain(|id, _| cur.worms.iter().any(|w| w.id == *id));
        for (feet, dir) in step_dust {
            let tint = self.particle_tint;
            self.burst(
                ParticleKind::Smoke,
                feet + Vec2::new(-dir * 2.0, -1.0),
                2,
                (4.0, 12.0),
                (0.3, 0.55),
                (2.5, 4.0),
                [tint[0], tint[1], tint[2], 0.28],
                Vec2::new(-dir * 18.0, -8.0),
            );
        }
        // A hard landing throws a low ring of dust out sideways (#590), bigger the faster
        // it came down.
        for (feet, vy) in land_dust {
            let k = ((vy - 2.0) / 6.0).clamp(0.0, 1.0);
            let tint = self.particle_tint;
            let n = 4 + (10.0 * k) as u32;
            for side in [-1.0f32, 1.0] {
                self.burst(
                    ParticleKind::Smoke,
                    feet + Vec2::new(side * 3.0, -1.0),
                    n,
                    (5.0, 25.0),
                    (0.35, 0.8),
                    (4.0, 7.0 + 5.0 * k),
                    [tint[0], tint[1], tint[2], 0.45],
                    Vec2::new(side * (50.0 + 90.0 * k), -10.0),
                );
            }
            self.burst(
                ParticleKind::Debris,
                feet,
                2 + (5.0 * k) as u32,
                (30.0, 80.0),
                (0.3, 0.6),
                (1.5, 2.5),
                [tint[0], tint[1], tint[2], 1.0],
                Vec2::new(0.0, -70.0),
            );
        }

        // Hops into and out of vehicles (#589), drawn before the hulls so a mole climbing
        // in disappears behind its vehicle: an arc between where it stood and its seat,
        // shrinking to the seat's size.
        let hops: Vec<(tt_proto::WormId, Hop)> = self.hops.iter().map(|(k, h)| (*k, *h)).collect();
        for (id, h) in hops {
            let t = (time - h.born) / HOP_S;
            // (Getting in, the seat is known from the next frame: start where it stood.)
            let seat = self
                .seats
                .get(&id)
                .copied()
                .or(h.entering.then_some((h.from, 1.0)));
            let (Some(w), Some((seat, seat_s))) = (cur.worms.iter().find(|w| w.id == id), seat)
            else {
                self.hops.remove(&id);
                continue;
            };
            if !(0.0..1.0).contains(&t) {
                self.hops.remove(&id);
                continue;
            }
            let e = t * t * (3.0 - 2.0 * t);
            let before = prev.worms.iter().find(|p| p.id == id).map(|p| p.pos);
            let stand = head_of(lerp(before, w.pos), cur.worm_radius, w.facing);
            let (a, b, sa, sb) = if h.entering {
                (h.from, seat, 1.0, seat_s)
            } else {
                (seat, stand, seat_s, 1.0)
            };
            let arc = Vec2::new(0.0, -16.0 * (std::f32::consts::PI * t).sin());
            let spin =
                if h.entering { 0.4 } else { -0.4 } * w.facing * (std::f32::consts::PI * t).sin();
            self.rider(
                atlas,
                w,
                a.lerp(b, e) + arc,
                w.facing,
                spin,
                sa + (sb - sa) * e,
                true,
            );
        }

        self.rotors.clear();
        // Vehicles (#589): rigs of parts posed from springs, lying along the ground, the
        // rider in its hatch or at its window. An atlas without a kind's parts draws its
        // whole sprite.
        for v in &cur.vehicles {
            let before = prev.vehicles.iter().find(|q| q.id == v.id).map(|q| q.pos);
            let centre = lerp(before, v.pos);
            let tilt = self.spin(gadget_key(2, v.id.0), Vec2::ZERO, v.tilt, 0.0, dt);
            let region = atlas.region(&v.sprite);
            let size = vehicle_draw_size(Vec2::from(region.size), v.radius);
            // World px per art unit.
            let k = size.y / region.size[1].max(1.0);
            let base = centre + Vec2::from_angle(tilt).rotate(Vec2::new(0.0, v.radius));
            if v.grounded {
                self.contact_shadow(atlas, base + Vec2::new(0.0, 0.5), size.x * 0.9, 0.5);
            }
            let dmg = if v.health < 0.25 { 0.75 } else { 1.0 };
            let kind = crate::vehicle_rig::Kind::of(&v.sprite).filter(|k| atlas.has(k.needs()));
            let Some(kind) = kind else {
                let tint = if atlas.has(&v.sprite) {
                    [dmg, dmg, dmg, 1.0]
                } else {
                    [0.45, 0.5, 0.3, 1.0]
                };
                self.instances[Layer::Main as usize]
                    .push(SpriteInstance::new(region, base, tilt, v.facing, tint).sized(size));
                continue;
            };
            let rider = v.rider.and_then(|r| cur.worms.iter().find(|w| w.id == r));
            let since_fired = v
                .rider
                .and_then(|r| self.anims.get(&r))
                .map(|a| time - a.fired_at)
                .filter(|s| s.is_finite() && *s >= 0.0);
            let drive = crate::vehicle_rig::Drive {
                vel: v.vel,
                grounded: v.grounded,
                running: v.rider.is_some() && (v.fuel_max <= 0.0 || v.fuel > 0.0),
                aim: rider.map(|w| w.aim_deg.to_radians()),
                since_fired,
                k,
            };
            let anim = self.vehs.entry(v.id).or_default();
            anim.step(kind, &drive, dt);
            let anim = *anim;
            let facing = v.facing;
            let rot = tilt + facing * anim.lean;
            let place =
                |at: Vec2| base + Vec2::from_angle(rot).rotate(Vec2::new(at.x * facing, at.y) * k);
            let (seat, hatch) = kind.rider_seat();
            // Where its rider's head shows, for hops in and out (#589); while it's still
            // hopping in, the hop draws it.
            let boarding = rider.is_some_and(|w| {
                self.seats
                    .insert(w.id, (place(seat), if hatch { 0.85 } else { 0.7 }));
                self.hops
                    .get(&w.id)
                    .is_some_and(|h| h.entering && time - h.born < HOP_S)
            });
            let rider = rider.filter(|_| !boarding);
            if let (Some(w), true) = (rider, hatch) {
                // Head and shoulders out of the hatch; the turret hides the rest.
                self.rider(atlas, w, place(seat), facing, rot, 0.85, true);
            }
            for p in crate::vehicle_rig::pose(kind, &anim, &drive) {
                let r = atlas.region(p.name);
                let shade = p.shade * dmg;
                self.instances[Layer::Main as usize].push(
                    SpriteInstance::new(
                        r,
                        place(p.at),
                        rot + facing * p.rot,
                        facing,
                        [shade, shade, shade, p.alpha],
                    )
                    .sized(Vec2::from(r.size) * k * p.scale),
                );
            }
            if let (Some(w), false) = (rider, hatch) {
                // Eyes at the window, looking along its aim.
                self.rider(atlas, w, place(seat), facing, rot, 0.7, false);
            }
            self.vehicle_fx(kind, v, &anim, &place, dt);
            // Wakes (#515): a hovercraft on the sea or a submarine just under it trails
            // waves behind it.
            if let (Some(sea), true) = (
                cur.sea_y,
                matches!(
                    kind,
                    crate::vehicle_rig::Kind::Hovercraft | crate::vehicle_rig::Kind::Submarine
                ),
            ) {
                let depth = base.y - sea;
                let speed = v.vel.length();
                if (-6.0..30.0).contains(&depth) && speed > 0.2 {
                    let near = 1.0 - (depth.max(0.0) / 30.0);
                    self.waves
                        .push(base.x - v.facing * 14.0, speed * 60.0 * near * dt, 10.0);
                }
            }
            if kind == crate::vehicle_rig::Kind::Helicopter {
                self.rotors.push((v.id, base));
                // Downwash (#589): dust blown out along the ground under a running rotor,
                // or spray off the sea, stronger the lower it hovers.
                let ground = self.below.get(&v.id).copied();
                let sea = cur.sea_y.filter(|y| *y > base.y);
                let (gy, wet) = match (ground, sea) {
                    (Some(g), Some(w)) if w < g => (Some(w), true),
                    (Some(g), _) => (Some(g), false),
                    (None, Some(w)) => (Some(w), true),
                    (None, None) => (None, false),
                };
                let power = (anim.spin_rate / 46.0).clamp(0.0, 1.0);
                if let Some(gy) = gy.filter(|_| power > 0.3) {
                    let near = (1.0 - (gy - base.y) / DOWNWASH_PX).clamp(0.0, 1.0);
                    if self.rng.unit() < dt * 30.0 * near * power {
                        let tint = self.particle_tint;
                        for side in [-1.0f32, 1.0] {
                            let at = Vec2::new(base.x + side * self.rng.range(2.0, 10.0), gy - 1.5);
                            let push = Vec2::new(side * (70.0 + 120.0 * near), -12.0);
                            if wet {
                                self.burst(
                                    ParticleKind::Droplet,
                                    at,
                                    2,
                                    (10.0, 40.0),
                                    (0.3, 0.6),
                                    (1.5, 3.0),
                                    [0.8, 0.9, 1.0, 0.7],
                                    push + Vec2::new(0.0, -40.0),
                                );
                            } else {
                                self.burst(
                                    ParticleKind::Smoke,
                                    at,
                                    1,
                                    (6.0, 20.0),
                                    (0.5, 0.9),
                                    (4.0, 7.0),
                                    [tint[0], tint[1], tint[2], 0.4 * near],
                                    push,
                                );
                            }
                        }
                    }
                }
            }
        }
        self.vehs
            .retain(|id, _| cur.vehicles.iter().any(|v| v.id == *id));
        // Seats stay while their mole is hopping out, else only while it rides.
        let hops = &self.hops;
        self.seats.retain(|id, _| {
            hops.contains_key(id)
                || cur
                    .worms
                    .iter()
                    .any(|w| w.id == *id && w.mode == MovementMode::Riding)
        });

        // Mines and barrels (#600): at their physical size, pivoting at their base, lying
        // along the ground at rest and tumbling when thrown.
        for o in &cur.objects {
            // Behind a closed facade (#649), what's in a room stays a surprise.
            if self.veils.hides(o.pos) {
                continue;
            }
            let before = prev.objects.iter().find(|q| q.id == o.id).map(|q| q.pos);
            let centre = lerp(before, o.pos);
            let r = cur.object_radius;
            if tt_sim::devices::is_device(o.kind) {
                self.device(atlas, o, centre, r, dt, time);
                continue;
            }
            // Mines turn slowly as they roll (a squat dome); barrels roll faster.
            let rate = if o.mine { 3.0 } else { 6.0 };
            let rot = self.spin(gadget_key(1, o.id.0), o.vel, o.tilt, rate, dt);
            let (s, c) = rot.sin_cos();
            let turn = |v: Vec2| Vec2::new(v.x * c - v.y * s, v.x * s + v.y * c);
            let base = centre + turn(Vec2::new(0.0, r));
            let tint = if o.dud {
                [0.6, 0.6, 0.6, 1.0]
            } else {
                [1.0; 4]
            };
            let region = if o.mine { "obj/mine" } else { "obj/barrel" };
            let width = 11.0;
            if o.tilt.is_some() {
                self.contact_shadow(atlas, base + Vec2::new(0.0, 0.5), width, 0.5);
            }
            self.instances[Layer::Main as usize].push(SpriteInstance::new(
                atlas.region(region),
                base,
                rot,
                1.0,
                tint,
            ));
            if o.mine {
                self.mine_light(atlas, o, base + turn(Vec2::new(0.0, -4.8)), time);
            }
        }

        // Flames (#551): a looping flipbook per flame (one of three, staggered by its slot),
        // HDR so it blooms, flickering in size and brightness, leaning with the wind, and
        // guttering smaller and redder as its burn runs out.
        let lean = (cur.wind * 0.45).clamp(-0.6, 0.6);
        for f in &cur.fires {
            let (book, tint, size) = flame_look(f, time, atlas.has("fx/flame/0"));
            let region = if book == "proj/pellet" {
                atlas.region(book)
            } else {
                atlas.frame(book, time + f.seed as f32 * 0.37, "fx/flame/0")
            };
            // The base sits on the ground under it; a falling flame streams from its centre.
            let base = f.pos + Vec2::new(0.0, if f.stuck { 2.0 } else { 0.0 });
            let tilt = if f.stuck { lean } else { lean * 0.5 };
            let mut inst = SpriteInstance::new(region, base, tilt, 1.0, tint);
            inst.size = [inst.size[0] * size.x, inst.size[1] * size.y];
            self.instances[Layer::Main as usize].push(inst);
        }

        // Crates (pivot at the base). Under its parachute a crate sways, and the canopy (#72)
        // hangs from its top, swaying about the same point.
        for c in &cur.crates {
            if self.veils.hides(c.pos) {
                continue;
            }
            let before = prev.crates.iter().find(|q| q.id == c.id).map(|q| q.pos);
            let base = lerp(before, c.pos) + Vec2::new(0.0, cur.crate_radius);
            // Touchdown (#590): its parachute folds and it lands in a puff of dust.
            let was_chute = prev
                .crates
                .iter()
                .find(|q| q.id == c.id)
                .is_some_and(|q| q.parachute);
            if was_chute && !c.parachute {
                let tint = self.particle_tint;
                for side in [-1.0f32, 1.0] {
                    self.burst(
                        ParticleKind::Smoke,
                        base + Vec2::new(side * 6.0, -1.0),
                        6,
                        (5.0, 20.0),
                        (0.4, 0.9),
                        (5.0, 9.0),
                        [tint[0], tint[1], tint[2], 0.5],
                        Vec2::new(side * 70.0, -12.0),
                    );
                }
            }
            let rot = if c.parachute {
                (time * 2.0 + c.id.0.index as f32).sin() * 0.12
            } else {
                0.0
            };
            if c.parachute && atlas.has("crate/parachute") {
                let r = atlas.region(c.sprite);
                let up = Vec2::new(0.0, -r.size[1] * r.pivot[1]);
                let top = base + Vec2::from_angle(rot).rotate(up);
                self.instances[Layer::Back as usize].push(SpriteInstance::new(
                    atlas.region("crate/parachute"),
                    top,
                    rot,
                    1.0,
                    [1.0; 4],
                ));
            }
            if !c.parachute {
                self.contact_shadow(atlas, base + Vec2::new(0.0, 0.5), 30.0, 0.5);
            }
            self.instances[Layer::Main as usize].push(SpriteInstance::new(
                atlas.region(c.sprite),
                base,
                rot,
                1.0,
                [1.0; 4],
            ));
        }

        // Salvage drops (ADR 0005): tumbling through the air, then lying on the ground with
        // a gentle bob and a glint now and then, so they read as something to pick up.
        for d in &cur.drops {
            if !atlas.has(&d.sprite) || self.veils.hides(d.pos) {
                continue;
            }
            let before = prev.drops.iter().find(|q| q.id == d.id).map(|q| q.pos);
            let pos = lerp(before, d.pos);
            let seed = d.id.0.index as f32 * 1.37;
            let (at, rot) = if d.resting {
                let bob = ((time * 2.2 + seed).sin() * 0.5 + 0.5) * 1.6;
                (
                    pos - Vec2::new(0.0, 1.0 + bob),
                    (time * 1.3 + seed).sin() * 0.12,
                )
            } else {
                (pos, time * 9.0 * d.vel.x.signum().max(-1.0) + seed)
            };
            if d.resting {
                self.contact_shadow(atlas, pos + Vec2::new(0.0, 3.0), 9.0, 0.45);
            }
            let region = atlas.region(&d.sprite);
            if d.count > 1 {
                self.instances[Layer::Main as usize].push(SpriteInstance::new(
                    region,
                    at + Vec2::new(-2.2, 1.2),
                    rot - 0.5,
                    1.0,
                    [0.82, 0.82, 0.82, 1.0],
                ));
            }
            self.instances[Layer::Main as usize]
                .push(SpriteInstance::new(region, at, rot, 1.0, [1.0; 4]));
            // A glint sweeps over it every couple of seconds.
            let phase = (time * 0.45 + seed * 0.21).fract();
            if d.resting && phase < 0.14 && atlas.has("fx/glow") {
                let k = (phase / 0.14 * std::f32::consts::PI).sin();
                let glow = atlas.region("fx/glow");
                for (s, ang) in [
                    (Vec2::new(7.0 * k, 1.2), 0.0),
                    (Vec2::new(1.2, 7.0 * k), 0.0),
                ] {
                    self.instances[Layer::Overlay as usize].push(
                        SpriteInstance::new(
                            glow,
                            at + Vec2::new(1.5, -1.5),
                            ang,
                            1.0,
                            [1.6, 1.5, 1.2, 0.85 * k],
                        )
                        .sized(s),
                    );
                }
            }
        }

        // Lingering smoke and bubbles (#512): in front of the terrain, behind the moles.
        let wind = cur.wind;
        for p in &mut self.puffs {
            p.step(dt, wind);
        }
        self.puffs.retain(|p| !p.done());
        if atlas.has("fx/smoke") && atlas.has("fx/shield") {
            let (smoke, bubble) = (atlas.region("fx/smoke"), atlas.region("fx/shield"));
            for (i, p) in self.puffs.iter().enumerate() {
                let a = p.alpha();
                if a <= 0.004 {
                    continue;
                }
                let [r, g, b, _] = p.color;
                let spin = (i as f32 * 1.7) + p.age * 0.3;
                // Bubbles are small and crisp, in front; smoke soft, behind the moles.
                let (region, layer, spin) = if p.bubble {
                    (bubble, Layer::Overlay, 0.0)
                } else {
                    (smoke, Layer::Back, spin)
                };
                self.instances[layer as usize].push(
                    SpriteInstance::new(region, p.pos, spin, 1.0, [r, g, b, a])
                        .sized(Vec2::splat(p.diameter())),
                );
            }
        }

        // Clods (#513): lumps of the ground, thrown out, bouncing and settling, then fading.
        for c in &mut self.clods {
            c.step(dt);
        }
        self.clods.retain(|c| !c.done());
        if atlas.has("fx/clod/0") {
            for c in &self.clods {
                let region = atlas.region(match c.shape {
                    0 => "fx/clod/0",
                    1 => "fx/clod/1",
                    _ => "fx/clod/2",
                });
                let [r, g, b] = c.color;
                self.instances[Layer::Main as usize].push(
                    SpriteInstance::new(region, c.pos, c.angle, 1.0, [r, g, b, c.alpha()])
                        .sized(Vec2::splat(c.size * 1.6)),
                );
            }
        }

        // Blasts (#72, #512), over everything in the world, bright so bloom picks them up:
        // the flash, the fireball flipbook tinted by style (the art's fireball spans about
        // 52 px at its widest), the shockwave ring, arcs and the pillar of light.
        for b in &mut self.blasts {
            b.age += dt;
        }
        self.blasts.retain(|b| b.age < b.style.life_s());
        let overlay = Layer::Overlay as usize;
        // Flat (#550) draws its own: two solid discs in the style's colours, no soft glow
        // or painted flipbook.
        let flat = self.style == GraphicsStyle::Flat && atlas.has("hud/disc");
        for b in &self.blasts {
            let (p, r, age, style) = (b.pos, b.radius, b.age, b.style);
            if flat {
                if style.fireball() {
                    let t = age / BLAST_S;
                    for (k, (color, scale)) in style.flat_discs().into_iter().enumerate() {
                        // Each disc swells, then shrinks away, the inner one first.
                        let life = 1.0 - 0.35 * k as f32;
                        let u = (t / life).clamp(0.0, 1.0);
                        if u >= 1.0 {
                            continue;
                        }
                        let grow = 1.0 - (1.0 - (u * 5.0).min(1.0)).powi(2);
                        let size = 2.0 * r * FIREBALL_OVER * scale * grow * (1.0 - u * u);
                        let [cr, cg, cb] = color;
                        self.instances[overlay].push(
                            SpriteInstance::new(
                                atlas.region("hud/disc"),
                                p,
                                0.0,
                                1.0,
                                [cr, cg, cb, 1.0],
                            )
                            .sized(Vec2::splat(size)),
                        );
                    }
                }
            } else if atlas.has("fx/glow") && age < style.flash_s() {
                let t = age / style.flash_s();
                let size = Vec2::splat(r * 2.2 * (1.0 + 0.6 * t));
                let k = 6.0 * (1.0 - t);
                self.instances[overlay].push(
                    SpriteInstance::new(atlas.region("fx/glow"), p, 0.0, 1.0, [k, k, k, 1.0 - t])
                        .sized(size),
                );
            }
            let fire_age = age / style.slow();
            // Older atlases have only `fx/blast`: play that.
            let book = style.flipbook(b.seed);
            let (book, tint) = if atlas.duration(book).is_some() {
                (book, style.flipbook_tint())
            } else {
                ("fx/blast", style.tint())
            };
            let dur = atlas.duration(book).unwrap_or(BLAST_S);
            if !flat && style.fireball() && fire_age < dur && atlas.has("fx/blast/0") {
                let region = atlas.frame(book, fire_age, "fx/blast/0");
                let frame = Vec2::from(region.size);
                let size = frame * (2.0 * r * FIREBALL_OVER / (frame.x * FIREBALL_SPAN).max(1.0));
                self.instances[overlay]
                    .push(SpriteInstance::new(region, p, 0.0, 1.0, tint).sized(size));
            }
            if style.ring() > 0.0 && age < crate::blasts::RING_S && atlas.has("fx/ring") {
                let t = age / crate::blasts::RING_S;
                let grow = 1.0 - (1.0 - t).powi(3);
                let size = Vec2::splat(r * (0.6 + 2.2 * grow));
                let [cr, cg, cb, _] = style.tint();
                let a = style.ring() * (1.0 - t).powi(2) * 0.8;
                self.instances[overlay].push(
                    SpriteInstance::new(atlas.region("fx/ring"), p, 0.0, 1.0, {
                        [cr * 0.8, cg * 0.8, cb * 0.8, a]
                    })
                    .sized(size),
                );
            }
            if atlas.has("fx/streak") {
                let streak = atlas.region("fx/streak");
                let [cr, cg, cb, _] = style.tint();
                for bolt in crate::blasts::arcs(b) {
                    let fade = 1.0 - age / crate::blasts::ARCS_S;
                    for w in bolt.windows(2) {
                        let d = w[1] - w[0];
                        self.instances[overlay].push(
                            SpriteInstance::new(
                                streak,
                                (w[0] + w[1]) * 0.5,
                                d.y.atan2(d.x),
                                1.0,
                                [cr * 1.6, cg * 1.6, cb * 1.6, fade],
                            )
                            .sized(Vec2::new(d.length() + 2.0, 2.4)),
                        );
                    }
                }
                if style == crate::blasts::Style::Holy && age < crate::blasts::PILLAR_S {
                    let t = age / crate::blasts::PILLAR_S;
                    let h = 900.0;
                    self.instances[overlay].push(
                        SpriteInstance::new(
                            streak,
                            p - Vec2::new(0.0, h * 0.5),
                            std::f32::consts::FRAC_PI_2,
                            1.0,
                            [5.0, 4.4, 2.4, (1.0 - t) * 0.8],
                        )
                        .sized(Vec2::new(h, r * 0.8 * (1.0 - 0.5 * t))),
                    );
                }
            }
        }

        // Tracers (#511): each stroke a stretched white quad, bright enough to bloom.
        for t in &mut self.tracers {
            t.age += dt;
        }
        self.tracers.retain(|t| t.alive());
        let white = atlas.region("hud/white");
        for t in &self.tracers {
            for s in t.strokes() {
                let d = s.b - s.a;
                let len = d.length();
                if len < 0.01 || s.color[3] <= 0.0 {
                    continue;
                }
                self.instances[Layer::Overlay as usize].push(
                    SpriteInstance::new(white, (s.a + s.b) * 0.5, d.y.atan2(d.x), 1.0, s.color)
                        .sized(Vec2::new(len, s.width)),
                );
            }
        }

        // Projectiles + trails.
        self.trail_accum += dt;
        let emit_trail = self.trail_accum >= 1.0 / 90.0;
        if emit_trail {
            self.trail_accum = 0.0;
        }
        let live = |k: &GadgetKey| match k.0 {
            0 => cur.projectiles.iter().any(|p| gadget_key(0, p.id.0) == *k),
            _ => cur.objects.iter().any(|o| gadget_key(1, o.id.0) == *k),
        };
        self.spins.retain(|k, _| live(k));
        self.fuses.retain(|k, _| live(k));
        for p in &cur.projectiles {
            let before = prev
                .projectiles
                .iter()
                .find(|q| q.id == p.id)
                .map(|q| q.pos);
            let pos = lerp(before, p.pos);
            let rot = match p.walker {
                // Flying (#490): nose first, mirrored rather than upside down going left.
                Some((_, true)) if p.vel.x < 0.0 => (-p.vel.y).atan2(-p.vel.x),
                Some((_, true)) => p.vel.y.atan2(p.vel.x),
                // Walking: upright with a waddle; thrown before it lands, upright too.
                Some(_) => (time * 14.0 + p.id.0.index as f32).sin() * 0.18,
                None if p.sprite.contains("mole_bomb") || p.sprite.contains("super_mole") => 0.0,
                None if faces_velocity(&p.sprite) && p.tilt.is_none() => p.vel.y.atan2(p.vel.x),
                None => self.spin(gadget_key(0, p.id.0), p.vel, p.tilt, 2.0, dt),
            };
            // Mirrored going left: the art faces +x.
            let left = match p.walker {
                Some((_, true)) => p.vel.x < 0.0,
                Some((dir, false)) => dir < 0.0,
                None => p.vel.x < 0.0 && p.sprite.contains("mole"),
            };
            let flip = if left { -1.0 } else { 1.0 };
            // Charges drawn standing on their base (#600) stand on the point the body
            // touches, turned with the ground.
            let pos = if p.tilt.is_some() && p.sprite == "proj/dynamite" {
                pos + Vec2::new(-rot.sin(), rot.cos()) * 2.0
            } else {
                pos
            };
            let round = SpriteInstance::new(atlas.region(&p.sprite), pos, rot, flip, [1.0; 4]);
            let k = round_scale(&p.sprite);
            let size = Vec2::new(round.size[0], round.size[1]) * k;
            self.instances[Layer::Main as usize].push(round.sized(size));
            // A lit stick of dynamite (#600): its fuse burns down, sparking.
            if let Some(fuse) = p.fuse_left.filter(|_| p.sprite == "proj/dynamite") {
                let key = gadget_key(0, p.id.0);
                let full = self.fuses.entry(key).or_insert(fuse);
                *full = full.max(fuse);
                let left_frac = (fuse / full.max(0.01)).clamp(0.0, 1.0);
                self.fuse(atlas, pos, rot, Vec2::new(0.0, -12.1), left_frac, time);
            }
            // A walking bomb in flight trails smoke (#490).
            let trail = p.trail || p.walker.is_some_and(|w| w.1);
            if trail && emit_trail && p.fiery {
                // Burning trail: hot sparks plus a little dark smoke.
                let back = pos - p.vel.normalize_or_zero() * 8.0;
                self.burst(
                    ParticleKind::Spark,
                    back,
                    2,
                    (0.0, 30.0),
                    (0.25, 0.5),
                    (2.0, 4.0),
                    [2.4, 1.1, 0.25, 1.0],
                    Vec2::ZERO,
                );
                self.burst(
                    ParticleKind::Smoke,
                    back,
                    1,
                    (0.0, 8.0),
                    (0.6, 1.0),
                    (6.0, 10.0),
                    [0.35, 0.3, 0.28, 0.55],
                    Vec2::ZERO,
                );
            } else if trail && emit_trail {
                let back = pos - p.vel.normalize_or_zero() * 10.0;
                self.burst(
                    ParticleKind::Smoke,
                    back,
                    1,
                    (0.0, 8.0),
                    (0.5, 0.9),
                    (5.0, 8.0),
                    [0.85, 0.85, 0.85, 0.6],
                    Vec2::ZERO,
                );
            }
        }
    }

    /// Staged instances for `layer` (tests and debugging).
    pub fn instances(&self, layer: Layer) -> &[SpriteInstance] {
        &self.instances[layer as usize]
    }

    /// Particles spawned since the last upload.
    pub fn pending_particles(&self) -> usize {
        self.spawns.len()
    }
}

/// The GPU particle pool: a storage buffer integrated by a compute pass, drawn instanced.
struct ParticlesGpu {
    buffer: wgpu::Buffer,
    params: wgpu::Buffer,
    draw_bind: wgpu::BindGroup,
    cs_bind: wgpu::BindGroup,
    compute: wgpu::ComputePipeline,
    pipeline: wgpu::RenderPipeline,
}

/// GPU resources for sprites and particles.
pub struct SceneGpu {
    atlas: GpuAtlas,
    atlas_layout: wgpu::BindGroupLayout,
    atlas_bind: wgpu::BindGroup,
    sprite_pipeline: wgpu::RenderPipeline,
    layer_bufs: [Option<(wgpu::Buffer, u32)>; LAYERS],
    layer_counts: [u32; LAYERS],
    /// The particle pool; `None` without compute shaders (WebGL2, #376): particles are
    /// cosmetic, so they are simply off there.
    particles: Option<ParticlesGpu>,
    cursor: u32,
    sampler: wgpu::Sampler,
    particles_until: f32,
    /// CPU-side state.
    pub state: SceneState,
    dt: f32,
    wind: f32,
}

fn atlas_bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    atlas: &GpuAtlas,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("atlas"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&atlas.view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

impl SceneGpu {
    pub(crate) fn new(
        gpu: &Gpu,
        globals_layout: &wgpu::BindGroupLayout,
        common: &str,
        format: wgpu::TextureFormat,
    ) -> SceneGpu {
        let device = &gpu.device;
        let atlas = GpuAtlas::fallback(gpu);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("atlas"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let atlas_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("atlas"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let atlas_bind = atlas_bind(device, &atlas_layout, &atlas, &sampler);
        let blend = Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        let target = [Some(wgpu::ColorTargetState {
            format,
            blend,
            write_mask: wgpu::ColorWrites::ALL,
        })];

        // Sprites.
        let sprite_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sprite"),
            source: wgpu::ShaderSource::Wgsl(
                [common, include_str!("../shaders/sprite.wgsl")]
                    .concat()
                    .into(),
            ),
        });
        let sprite_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sprite"),
            bind_group_layouts: &[Some(globals_layout), Some(&atlas_layout)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![
            0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x2, 4 => Float32x2, 5 => Float32x4
        ];
        let sprite_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sprite"),
            layout: Some(&sprite_layout),
            vertex: wgpu::VertexState {
                module: &sprite_mod,
                entry_point: Some("vs_sprite"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<SpriteInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attrs,
                })],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &sprite_mod,
                entry_point: Some("fs_sprite"),
                compilation_options: Default::default(),
                targets: &target,
            }),
            multiview_mask: None,
            cache: None,
        });

        // Particles, when the GPU runs compute shaders.
        let particles = gpu.compute.then(|| {
            let particles = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("particles"),
                size: (MAX_PARTICLES as usize * size_of::<Particle>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            gpu.queue.write_buffer(
                &particles,
                0,
                &vec![0u8; MAX_PARTICLES as usize * size_of::<Particle>()],
            );
            let params = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("particle params"),
                size: size_of::<ParticleParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            // Storage is read-write for compute but read-only for the vertex stage (WebGPU), so
            // the same buffer gets two layouts/bind groups.
            let particle_layout = |label, stage: wgpu::ShaderStages, read_only| {
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some(label),
                    entries: &[
                        wgpu::BindGroupLayoutEntry {
                            binding: 0,
                            visibility: stage,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Storage { read_only },
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 1,
                            visibility: stage,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Uniform,
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                    ],
                })
            };
            let cs_layout = particle_layout("particles rw", wgpu::ShaderStages::COMPUTE, false);
            let draw_layout = particle_layout("particles ro", wgpu::ShaderStages::VERTEX, true);
            let bind = |label, layout: &wgpu::BindGroupLayout| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(label),
                    layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: particles.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: params.as_entire_binding(),
                        },
                    ],
                })
            };
            let cs_bind = bind("particles rw", &cs_layout);
            let particle_bind = bind("particles ro", &draw_layout);
            let pc = include_str!("../shaders/particles_common.wgsl");
            let cs_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("particles cs"),
                source: wgpu::ShaderSource::Wgsl(
                    [pc, include_str!("../shaders/particles_cs.wgsl")]
                        .concat()
                        .into(),
                ),
            });
            let part_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("particles draw"),
                source: wgpu::ShaderSource::Wgsl(
                    [common, pc, include_str!("../shaders/particles_draw.wgsl")]
                        .concat()
                        .into(),
                ),
            });
            let cs_pipeline_layout =
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("particles cs"),
                    bind_group_layouts: &[Some(&cs_layout)],
                    immediate_size: 0,
                });
            let part_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("particles draw"),
                bind_group_layouts: &[
                    Some(globals_layout),
                    Some(&atlas_layout),
                    Some(&draw_layout),
                ],
                immediate_size: 0,
            });
            let compute = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("particles integrate"),
                layout: Some(&cs_pipeline_layout),
                module: &cs_mod,
                entry_point: Some("cs_particles"),
                compilation_options: Default::default(),
                cache: None,
            });
            let particle_pipeline =
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("particles draw"),
                    layout: Some(&part_layout),
                    vertex: wgpu::VertexState {
                        module: &part_mod,
                        entry_point: Some("vs_particle"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &part_mod,
                        entry_point: Some("fs_particle"),
                        compilation_options: Default::default(),
                        targets: &target,
                    }),
                    multiview_mask: None,
                    cache: None,
                });
            ParticlesGpu {
                buffer: particles,
                params,
                draw_bind: particle_bind,
                cs_bind,
                compute,
                pipeline: particle_pipeline,
            }
        });
        SceneGpu {
            atlas,
            atlas_layout,
            atlas_bind,
            sprite_pipeline,
            layer_bufs: Default::default(),
            layer_counts: [0; LAYERS],
            particles,
            cursor: 0,
            sampler,
            particles_until: 0.0,
            state: SceneState::default(),
            dt: 0.0,
            wind: 0.0,
        }
    }

    /// Replace the sprite atlas.
    pub fn set_atlas(&mut self, gpu: &Gpu, atlas: GpuAtlas) {
        self.atlas_bind = atlas_bind(&gpu.device, &self.atlas_layout, &atlas, &self.sampler);
        self.atlas = atlas;
    }

    /// The current atlas.
    pub fn atlas(&self) -> &GpuAtlas {
        &self.atlas
    }

    /// Build instances for this frame (CPU only).
    pub fn prepare(
        &mut self,
        prev: &SceneSnapshot,
        cur: &SceneSnapshot,
        alpha: f32,
        echo: Echo,
        time: f32,
    ) {
        self.dt = (time - self.state.time).clamp(0.0, 0.25);
        self.wind = cur.wind;
        self.state.build(&self.atlas, prev, cur, alpha, echo, time);
        self.state.submerge(cur.sea_y);
    }

    /// Upload instances, new particles and parameters (§10.2 upload pass).
    pub(crate) fn upload(&mut self, gpu: &Gpu) {
        for (i, list) in self.state.instances.iter().enumerate() {
            self.layer_counts[i] = list.len() as u32;
            if list.is_empty() {
                continue;
            }
            let need = list.len() as u32;
            let fits = self.layer_bufs[i]
                .as_ref()
                .is_some_and(|(_, cap)| *cap >= need);
            if !fits {
                let cap = need.next_power_of_two().max(64);
                let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("sprite layer"),
                    size: (cap as usize * size_of::<SpriteInstance>()) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.layer_bufs[i] = Some((buf, cap));
            }
            if let Some((buf, _)) = &self.layer_bufs[i] {
                gpu.queue.write_buffer(buf, 0, bytemuck::cast_slice(list));
            }
        }
        // New particles go into the ring, overwriting the oldest.
        let spawns = std::mem::take(&mut self.state.spawns);
        let Some(pg) = &self.particles else {
            return;
        };
        if let Some(longest) = spawns.iter().map(|p| p.max_life).reduce(f32::max) {
            self.particles_until = self.particles_until.max(self.state.time + longest);
        }
        let stride = size_of::<Particle>() as u64;
        let mut rest: &[Particle] = &spawns[spawns.len().saturating_sub(MAX_PARTICLES as usize)..];
        while !rest.is_empty() {
            let room = (MAX_PARTICLES - self.cursor) as usize;
            let n = rest.len().min(room);
            gpu.queue.write_buffer(
                &pg.buffer,
                self.cursor as u64 * stride,
                bytemuck::cast_slice(&rest[..n]),
            );
            self.cursor = (self.cursor + n as u32) % MAX_PARTICLES;
            rest = &rest[n..];
        }
        let uv = |name: &str| self.atlas.region(name).uv;
        let params = ParticleParams {
            dt: self.dt,
            gravity: 0.12 * TPS * TPS,
            wind: self.wind * 60.0,
            count: MAX_PARTICLES,
            uv: [
                uv("fx/smoke"),
                uv("fx/spark"),
                uv("fx/debris"),
                uv("fx/spark"),
            ],
        };
        gpu.queue
            .write_buffer(&pg.params, 0, bytemuck::bytes_of(&params));
    }

    /// Integrate particles (compute).
    pub(crate) fn simulate(&self, encoder: &mut wgpu::CommandEncoder) {
        let Some(pg) = &self.particles else {
            return;
        };
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("particles integrate"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&pg.compute);
        pass.set_bind_group(0, &pg.cs_bind, &[]);
        pass.dispatch_workgroups(MAX_PARTICLES.div_ceil(64), 1, 1);
    }

    /// `true` while any particle may still be alive (skip the pass otherwise).
    pub(crate) fn has_particles(&self) -> bool {
        self.particles.is_some() && self.state.time <= self.particles_until
    }

    /// `true` if any sprite layer has instances.
    pub(crate) fn has_sprites(&self) -> bool {
        self.layer_counts.iter().any(|&n| n > 0)
    }

    /// Draw every sprite layer (one draw each).
    pub(crate) fn draw_sprites<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        globals: &'a wgpu::BindGroup,
    ) {
        pass.set_pipeline(&self.sprite_pipeline);
        pass.set_bind_group(0, globals, &[]);
        pass.set_bind_group(1, &self.atlas_bind, &[]);
        for (i, n) in self.layer_counts.iter().enumerate() {
            if let (Some((buf, _)), n) = (&self.layer_bufs[i], *n) {
                if n > 0 {
                    pass.set_vertex_buffer(0, buf.slice(..));
                    pass.draw(0..6, 0..n);
                }
            }
        }
    }

    /// Draw the particle pool (one instanced draw).
    pub(crate) fn draw_particles<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        globals: &'a wgpu::BindGroup,
    ) {
        let Some(pg) = &self.particles else {
            return;
        };
        pass.set_pipeline(&pg.pipeline);
        pass.set_bind_group(0, globals, &[]);
        pass.set_bind_group(1, &self.atlas_bind, &[]);
        pass.set_bind_group(2, &pg.draw_bind, &[]);
        pass.draw(0..6, 0..MAX_PARTICLES);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rising_sea_rolls_in_as_swells() {
        // #515: not a flat line sliding up.
        let mut t = tt_terrain::Terrain::new(512, 256, &tt_terrain::MaterialTable::standard());
        t.water_level = tt_fixed::Fx::from_int(200);
        let mut s = SceneState::default();
        s.read_terrain(&[], &t);
        s.waves.step(0.5);
        assert_eq!(s.waves.peak(), 0.0, "a still sea");
        t.water_level = tt_fixed::Fx::from_int(197);
        s.read_terrain(&[], &t);
        s.waves.step(0.2);
        assert!(s.waves.peak() > 0.5, "swells roll in: {}", s.waves.peak());
    }

    #[test]
    fn things_under_the_sea_are_tinted_and_fade_with_depth() {
        // #515.
        let mut s = SceneState::default();
        let r = SpriteRegion {
            uv: [0.0; 4],
            size: [4.0, 4.0],
            pivot: [0.5, 0.5],
        };
        for y in [90.0, 105.0, 190.0] {
            s.instances[Layer::Main as usize].push(SpriteInstance::new(
                r,
                Vec2::new(10.0, y),
                0.0,
                1.0,
                [1.0; 4],
            ));
        }
        s.submerge(Some(100.0));
        let t: Vec<[f32; 4]> = s.instances[Layer::Main as usize]
            .iter()
            .map(|i| i.tint)
            .collect();
        assert_eq!(t[0], [1.0; 4], "above the surface: untouched");
        assert!(t[1][0] < 1.0 && t[1][2] > t[1][0], "just under: bluer");
        assert!(
            t[2][3] < t[1][3] && t[2][0] < t[1][0],
            "deeper: fainter and bluer"
        );
    }

    #[test]
    fn presentation_rng_is_uniformish_and_deterministic() {
        let mut a = PresentationRng::new(7);
        let mut b = PresentationRng::new(7);
        let xs: Vec<f32> = (0..1000).map(|_| a.unit()).collect();
        assert!(xs.iter().all(|&x| (0.0..1.0).contains(&x)));
        let mean = xs.iter().sum::<f32>() / 1000.0;
        assert!((mean - 0.5).abs() < 0.05, "{mean}");
        assert_eq!(xs[0], b.unit());
    }

    #[test]
    fn ordinary_rounds_are_drawn_smaller_than_set_pieces() {
        // #600: a grenade is about a third of a mole, the anvil stays huge.
        assert!(round_scale("proj/grenade") < 0.8);
        assert!(round_scale("proj/rocket") < 0.8);
        for big in [
            "proj/anvil",
            "proj/meteor",
            "proj/mole_bomb",
            "proj/dynamite",
        ] {
            assert_eq!(round_scale(big), 1.0, "{big}");
        }
    }

    #[test]
    fn projectile_spin_is_smooth_and_follows_velocity() {
        let mut s = SceneState::default();
        let id = gadget_key(
            0,
            tt_proto::EntityId {
                index: 0,
                generation: 0,
            },
        );
        let dt = 1.0 / 60.0;
        // Long into a match, a slowly changing speed must not make the angle jump (#158).
        let mut last = s.spin(id, Vec2::new(3.0, 0.0), None, 2.0, dt);
        for i in 0..7200 {
            let vx = 3.0 - i as f32 * 0.0001;
            let a = s.spin(id, Vec2::new(vx, 0.0), None, 2.0, dt);
            let step = (a - last).rem_euclid(core::f32::consts::TAU);
            assert!((step - vx * 2.0 * dt).abs() < 1e-3, "tick {i}: {step}");
            last = a;
        }
        // A bounce reverses the spin instead of teleporting the angle.
        let a = s.spin(id, Vec2::new(-3.0, 0.0), None, 2.0, dt);
        let back = (last - a).rem_euclid(core::f32::consts::TAU);
        assert!((back - 0.1).abs() < 1e-3, "{back}");
        // Still in the air (no ground under it) it stays put.
        assert_eq!(s.spin(id, Vec2::ZERO, None, 2.0, dt), a);
        // On the ground it settles onto the slope (#600), the short way round, smoothly.
        let mut prev = a;
        for _ in 0..60 {
            let b = s.spin(id, Vec2::ZERO, Some(0.3), 2.0, dt);
            let d = (b - prev + core::f32::consts::PI).rem_euclid(core::f32::consts::TAU)
                - core::f32::consts::PI;
            assert!(d.abs() < 0.6, "no snap: {d}");
            prev = b;
        }
        assert!((prev - 0.3).abs() < 0.01, "lying on the slope: {prev}");
    }

    #[test]
    fn world_team_colours_are_the_hud_colours_in_linear_light() {
        for p in 0..8u8 {
            let s = TEAM_COLORS[p as usize];
            let l = team_color_linear(p, GraphicsStyle::Classic);
            for k in 0..3 {
                // Back to sRGB: the same colour the HUD draws.
                let back = if l[k] <= 0.0031308 {
                    l[k] * 12.92
                } else {
                    1.055 * l[k].powf(1.0 / 2.4) - 0.055
                };
                assert!((back - s[k]).abs() < 1e-4, "team {p}");
                assert!(l[k] <= s[k] + 1e-6, "linear is darker or equal");
            }
        }
    }

    #[test]
    fn pointed_projectiles_fly_nose_first_and_round_ones_spin() {
        for s in [
            "proj/rocket",
            "proj/arrow",
            "proj/meteor",
            "proj/airbomb",
            "proj/shell",
        ] {
            assert!(faces_velocity(s), "{s}");
        }
        for s in [
            "proj/grenade",
            "proj/turnip",
            "proj/thunder",
            "proj/anvil",
            "proj/brick",
        ] {
            assert!(!faces_velocity(s), "{s}");
        }
    }

    #[test]
    fn particle_layouts_match_wgsl() {
        assert_eq!(size_of::<Particle>(), 48);
        assert_eq!(size_of::<ParticleParams>(), 80);
        assert_eq!(size_of::<SpriteInstance>(), 64);
    }

    #[test]
    fn graves_rest_on_the_ground_fall_when_it_goes_and_sink_in_the_sea() {
        // #344.
        let table = tt_terrain::MaterialTable::standard();
        let mut t = tt_terrain::Terrain::new(64, 128, &table);
        let soil = tt_proto::MaterialId(1);
        for y in 100..128 {
            for x in 0..64 {
                t.set(x, y, soil);
            }
        }
        // A ledge at y 60 over columns 10..20.
        for y in 60..64 {
            for x in 10..20 {
                t.set(x, y, soil);
            }
        }
        let sea = 120.0;
        assert_eq!(
            grave_floor(&t, 15.5, 50.0, sea),
            Some(60.0),
            "lands on the ledge"
        );
        assert_eq!(
            grave_floor(&t, 30.5, 50.0, sea),
            Some(100.0),
            "the ground below"
        );
        assert_eq!(
            grave_floor(&t, 15.5, 63.0, sea),
            Some(60.0),
            "buried feet look up"
        );
        assert_eq!(grave_floor(&t, 30.5, 50.0, 90.0), None, "open to the sea");

        // Killed over a carved column: it falls to the next surface and stops there.
        let mut g = Grave {
            y: 50.0,
            vy: 0.0,
            gone: false,
        };
        for _ in 0..120 {
            step_grave(&mut g, Some(100.0), Some(sea), 50.0, 1.0 / 60.0);
        }
        assert_eq!((g.y, g.vy, g.gone), (100.0, 0.0, false));
        // Carving under a resting grave drops it again.
        let mut fell = false;
        for _ in 0..120 {
            fell |= step_grave(&mut g, None, Some(sea), 50.0, 1.0 / 60.0);
        }
        assert!(fell && g.gone, "into the sea");
        // Ground painted over it lifts it on top.
        let mut g = Grave {
            y: 50.0,
            vy: 0.0,
            gone: false,
        };
        step_grave(&mut g, Some(44.0), Some(sea), 50.0, 1.0 / 60.0);
        assert_eq!(g.y, 44.0);
        // No sea: it's dropped once well below where it stood.
        let mut g = Grave {
            y: 50.0,
            vy: 0.0,
            gone: false,
        };
        let mut n = 0;
        while !g.gone && n < 1000 {
            step_grave(&mut g, None, None, 50.0, 1.0 / 60.0);
            n += 1;
        }
        assert!(g.gone && g.y >= 50.0 + GRAVE_DROP_PX);
    }

    #[test]
    fn aim_frames_cover_the_aim_range_and_events_time_poses() {
        // #331.
        assert_eq!(aim_frame(-90.0), 0);
        assert_eq!(aim_frame(-30.0), 1);
        assert_eq!(aim_frame(0.0), 2);
        assert_eq!(aim_frame(60.0), 3);
        assert_eq!(aim_frame(120.0), 4, "clamped");
        let mut s = SceneState::default();
        let worm = WormId(tt_proto::EntityId {
            index: 3,
            generation: 0,
        });
        assert!(
            WormAnim::default().died_at < -1e9,
            "nobody starts out dying"
        );
        s.time = 2.0;
        s.on_events(&[
            SimEvent::Fired {
                worm,
                weapon: tt_proto::WeaponId(0),
                pos: tt_fixed::Vec2Fx::from_ints(0, 0),
                dir: tt_fixed::Vec2Fx::from_ints(1, 0),
            },
            SimEvent::Died {
                worm,
                source: tt_proto::DamageSource::Fall,
            },
        ]);
        assert_eq!(s.anims[&worm].fired_at, 2.0);
        assert_eq!(s.anims[&worm].died_at, 2.0);
        assert!(!s.anims[&worm].drowned);
        s.on_events(&[SimEvent::Died {
            worm,
            source: tt_proto::DamageSource::Drown,
        }]);
        assert!(
            s.anims[&worm].drowned,
            "drowned worms sink and leave no grave (#335)"
        );
    }

    #[test]
    fn a_new_match_starts_with_no_hurt_or_landing_left_over() {
        // #661: moles of the next match reuse the last one's ids, and its scene clock starts
        // again at 0; left over, a "hurt" or "landed" time far ahead of the new clock kept
        // them flashing red in a frozen pose.
        let mut s = SceneState::default();
        let worm = WormId(tt_proto::EntityId {
            index: 0,
            generation: 0,
        });
        s.time = 300.0;
        s.on_events(&[SimEvent::Damaged {
            worm,
            amount: 10,
            source: tt_proto::DamageSource::Fall,
        }]);
        s.anims.entry(worm).or_default().landed_at = 300.0;
        assert!(s.anims[&worm].hurt_until > 300.0);
        // A frame on (the clock moving on) keeps them.
        s.advance_clock(300.1);
        assert!(!s.anims.is_empty());
        // The next match's first frame, on a fresh clock.
        s.advance_clock(0.016);
        assert!(s.anims.is_empty(), "the old match's moles are forgotten");
        s.anims.entry(worm).or_default().hurt_until = 300.45;
        s.new_match();
        assert!(s.anims.is_empty());
    }

    #[test]
    fn events_spawn_particles_and_hurt_flash() {
        let mut s = SceneState::default();
        let worm = WormId(tt_proto::EntityId {
            index: 0,
            generation: 0,
        });
        s.on_events(&[
            SimEvent::Explosion {
                pos: tt_fixed::Vec2Fx::from_ints(10, 10),
                radius: tt_fixed::Fx::from_int(44),
                shake: tt_fixed::Fx::HALF,
                weapon: None,
            },
            SimEvent::Damaged {
                worm,
                amount: 10,
                source: tt_proto::DamageSource::Fall,
            },
        ]);
        assert!(s.pending_particles() > 40);
        assert!(s.anims[&worm].hurt_until > 0.0);
        assert_eq!(s.blasts.len(), 1, "the explosion flipbook starts (#72)");
        let blast = SimEvent::Explosion {
            pos: tt_fixed::Vec2Fx::from_ints(0, 0),
            radius: tt_fixed::Fx::from_int(10),
            shake: tt_fixed::Fx::ZERO,
            weapon: None,
        };
        s.on_events(&vec![blast; 40]);
        assert_eq!(s.blasts.len(), MAX_BLASTS, "capped");
    }

    #[test]
    fn debris_and_dust_take_the_theme_tint() {
        let content = tt_content::load::workspace_content();
        let arctic = particle_tint(&content.themes["arctic"]);
        let volcanic = particle_tint(&content.themes["volcanic"]);
        assert!(
            arctic[2] > 0.8 && volcanic[0] < 0.2,
            "{arctic:?} {volcanic:?}"
        );
        let carve = SimEvent::TerrainCarved {
            center: tt_proto::IVec2 { x: 50, y: 50 },
            radius: 30,
        };
        let colors = |tint| {
            let mut s = SceneState {
                particle_tint: tint,
                ..SceneState::default()
            };
            s.on_events(std::slice::from_ref(&carve));
            s.spawns.iter().map(|p| p.color).collect::<Vec<_>>()
        };
        let (snow, ash) = (colors(arctic), colors(volcanic));
        // misc.blood (#523): a hit mole sheds red flecks only when the scheme asks for it.
        let hurt = |blood| {
            let mut s = SceneState {
                blood,
                ..SceneState::default()
            };
            let w = WormId(tt_proto::EntityId {
                index: 0,
                generation: 0,
            });
            s.anims.entry(w).or_default().last_pos = Some(Vec2::new(10.0, 10.0));
            let hit = |source| SimEvent::Damaged {
                worm: w,
                amount: 30,
                source,
            };
            s.on_events(&[hit(tt_proto::DamageSource::Fall)]);
            let wounds = s.spawns.len();
            s.on_events(&[hit(tt_proto::DamageSource::Drown)]);
            (wounds, s.spawns.len())
        };
        assert_eq!(hurt(false), (0, 0));
        assert_eq!(hurt(true), (10, 10), "drowning is no wound");
        assert!(!snow.is_empty());
        assert!(
            snow.iter().all(|c| c[..3] == arctic[..]),
            "debris is the tint"
        );
        assert!(ash.iter().all(|c| c[..3] == volcanic[..]));
    }

    #[test]
    fn aim_line_reaches_out_and_the_wedge_fills_with_charge() {
        // #256.
        let dir = Vec2::new(1.0, 0.0);
        let idle = aim_dots(Vec2::ZERO, dir, None);
        assert!(idle.iter().all(|(_, s, _)| *s == 2.0));
        let far = idle.iter().map(|(p, _, _)| p.x).fold(0.0, f32::max);
        assert!(far > 70.0 && far < AIM_LINE_PX, "{far}");
        let wedge = |c| {
            aim_dots(Vec2::ZERO, dir, Some(c))
                .into_iter()
                .filter(|(_, s, _)| *s > 2.0)
                .collect::<Vec<_>>()
        };
        assert!(wedge(0.0).is_empty());
        let half = wedge(0.5);
        let full = wedge(1.0);
        assert!(!half.is_empty() && full.len() > half.len());
        // Tapered: dots grow along the line.
        assert!(full.windows(2).all(|w| w[1].1 > w[0].1));
        assert!(half.iter().all(|(p, _, _)| p.x <= 0.5 * AIM_LINE_PX));
    }

    #[test]
    fn team_colours_stay_distinct_under_colour_vision_deficiencies() {
        // #66 / §11.4: every pair of team colours stays clearly apart (CIELAB ΔE ≥ 12) with
        // normal vision and simulated protanopia, deuteranopia and tritanopia (Machado et al.
        // 2009, severity 1). Teams also carry a shape glyph, so colour never stands alone.
        let lin = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let lab = |r: [f32; 3]| {
            let (x, y, z) = (
                0.4124 * r[0] + 0.3576 * r[1] + 0.1805 * r[2],
                0.2126 * r[0] + 0.7152 * r[1] + 0.0722 * r[2],
                0.0193 * r[0] + 0.1192 * r[1] + 0.9505 * r[2],
            );
            let f = |t: f32| {
                if t > 0.008856 {
                    t.cbrt()
                } else {
                    7.787 * t + 16.0 / 116.0
                }
            };
            let (fx, fy, fz) = (f(x / 0.95047), f(y), f(z / 1.08883));
            [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
        };
        let sims: [(&str, [[f32; 3]; 3]); 4] = [
            (
                "normal",
                [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            ),
            (
                "protan",
                [
                    [0.152286, 1.052583, -0.204868],
                    [0.114503, 0.786281, 0.099216],
                    [-0.003882, -0.048116, 1.051998],
                ],
            ),
            (
                "deutan",
                [
                    [0.367322, 0.860646, -0.227968],
                    [0.280085, 0.672501, 0.047413],
                    [-0.011820, 0.042940, 0.968881],
                ],
            ),
            (
                "tritan",
                [
                    [1.255528, -0.076749, -0.178779],
                    [-0.078411, 0.930809, 0.147602],
                    [0.004733, 0.691367, 0.303900],
                ],
            ),
        ];
        for (name, m) in sims {
            let seen: Vec<[f32; 3]> = TEAM_COLORS
                .iter()
                .map(|c| {
                    let l = c.map(lin);
                    let s = [0, 1, 2].map(|i| {
                        (m[i][0] * l[0] + m[i][1] * l[1] + m[i][2] * l[2]).clamp(0.0, 1.0)
                    });
                    lab(s)
                })
                .collect();
            for i in 0..seen.len() {
                for j in i + 1..seen.len() {
                    let d = seen[i]
                        .iter()
                        .zip(&seen[j])
                        .map(|(a, b)| (a - b) * (a - b))
                        .sum::<f32>()
                        .sqrt();
                    assert!(
                        d >= 12.0,
                        "{name}: teams {i} and {j} are only ΔE {d:.1} apart"
                    );
                }
            }
        }
        // Each team's glyph region is its own.
        let glyphs: std::collections::BTreeSet<String> = (0..TEAM_COLORS.len())
            .map(|p| format!("glyph/{}", p % 8))
            .collect();
        assert_eq!(glyphs.len(), TEAM_COLORS.len());
    }

    #[test]
    fn a_hat_goes_on_the_head_over_the_face_and_under_the_paw() {
        // #518.
        let mut st = crate::rig::RigState::default();
        let mut parts = crate::rig::pose(
            &mut st,
            crate::rig::Frame {
                kind: crate::rig::PoseKind::Idle,
                walked: 0.0,
                dt: 1.0 / 60.0,
                time: 0.0,
                index: 0,
                look: None,
                hp: 20.0,
                doomed: false,
            },
        );
        head_wear(&mut parts, "hat/helmet");
        let at = |n: &str| parts.iter().position(|p| p.name == n).expect(n);
        let hat = at("hat/helmet");
        assert!(hat > at("mole/body") && hat > at("mole/bandage") && hat < at("mole/paw"));
        let eyes = parts
            .iter()
            .find(|p| p.name.starts_with("mole/eyes"))
            .expect("eyes");
        assert_eq!((parts[hat].at, parts[hat].rot), (eyes.at, eyes.rot));
        assert_eq!(hat_region("horns"), Some("hat/horns"));
        assert_eq!(hat_region("fez"), None);
        assert!(hat_lift("hat/toque") > hat_lift("hat/headband"));
    }

    #[test]
    fn team_outline_rings_every_part_as_a_silhouette() {
        let part = |x: f32| SpriteInstance {
            pos: [x, 10.0],
            size: [4.0, 6.0],
            uv: [0.0; 4],
            pivot: [0.5, 0.5],
            rot_flip: [0.0, 1.0],
            tint: [0.9, 0.6, 0.0, 1.0],
        };
        let parts = [part(0.0), part(3.0)];
        let ring = team_outline(&parts, 0.9);
        assert_eq!(ring.len(), parts.len() * OUTLINE_DIRS.len());
        for (i, s) in ring.iter().enumerate() {
            let p = &parts[i % parts.len()];
            // A silhouette (negative alpha) in the part's colour, nudged by the outline width.
            assert_eq!(s.tint[3], -0.9);
            assert_eq!(&s.tint[..3], &p.tint[..3]);
            let d = Vec2::from(s.pos) - Vec2::from(p.pos);
            assert!((d.length() - OUTLINE_PX).abs() < 0.01, "{d}");
        }
        // Every direction round the mole is covered.
        let dirs: Vec<Vec2> = ring
            .iter()
            .step_by(parts.len())
            .map(|s| (Vec2::from(s.pos) - Vec2::from(parts[0].pos)).normalize())
            .collect();
        for a in [0.0f32, 90.0, 180.0, 270.0] {
            let want = Vec2::from_angle(a.to_radians());
            assert!(
                dirs.iter().any(|d| d.dot(want) > 0.99),
                "no ring toward {a} deg"
            );
        }
    }

    #[test]
    fn idle_moles_breathe_and_blink_and_winners_hop() {
        // #409.
        let hops: Vec<f32> = (0..120).map(|i| hop_height(i as f32 / 60.0, 2)).collect();
        assert!(hops.iter().all(|h| (0.0..=12.0).contains(h)));
        assert!(hops.iter().any(|h| *h > 11.0) && hops.iter().filter(|h| **h == 0.0).count() > 20);
        let frames: Vec<String> = (0..600).map(|i| idle_frame(i as f32 / 60.0, 3)).collect();
        let blinks = frames
            .windows(2)
            .filter(|w| w[1] == "worm/blink" && w[0] != w[1])
            .count();
        assert!((2..=4).contains(&blinks), "{blinks} blinks in 10 s");
        // Neighbouring frames never jump more than one breath step.
        let step = |f: &str| {
            f.strip_prefix("worm/breathe/")
                .map(|n| n.parse::<i32>().unwrap())
        };
        for w in frames.windows(2) {
            if let (Some(a), Some(b)) = (step(&w[0]), step(&w[1])) {
                assert!((a - b).abs() <= 1, "{w:?}");
            }
        }
        assert_ne!(
            idle_frame(1.0, 0),
            idle_frame(1.0, 1),
            "moles breathe out of step"
        );
    }
}
