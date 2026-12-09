//! In-match HUD layout (CLAUDE.md §11.2), drawn through `tt_render::hud`.
//!
//! Phase 2 overlays:
//! - **Team bar** (top centre): a plate per team with its glyph on a badge ringed in its
//!   colour, name, a lit health bar and the number. A hit drops the fill at once and leaves
//!   a pale ghost that holds, then drains (#579); the playing team's plate is outlined in
//!   gold, breathing, with a chevron.
//! - **Worm nameplates**: name and health in team colour with the team glyph, above each
//!   living worm. They fade when zoomed far out and hide while projectiles fly.
//! - **Wind** (bottom centre): eight segments either side of the centre, lit by strength
//!   from blue through orange to red, with chevrons streaming the way it blows.
//! - **Turn timer** (top right): a dial whose ring of pips empties as the clock runs, gold
//!   for retreat, pulsing red under 5 s; a pip circling while a shot plays out.
//! - **Weapon/aim panel** (bottom left): the weapon's icon in a well, its name, settings
//!   as chips (aim, fuse, bounce, angle, shots), the hint and the power bar. It slides in
//!   like a pane as a weapon comes to hand and out when the turn moves on.
//! - **Match over** banner.
//!
//! Team identity is always colour **and** glyph (§11.4). Text never drops below 14 px at 1080p
//! (`HudStyle::scale` multiplies everything for the accessibility text-size option).

use glam::Vec2;
use tt_render::camera::Camera;
use tt_render::hud::{HudBatch, Rgba};
use tt_render::scene::{RoundClock, SceneSnapshot};

/// Global HUD sizing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HudStyle {
    /// Text-size multiplier (accessibility option, ≥ 1).
    pub scale: f32,
    /// The graphics style (§10.5): team colours follow it (mono: brightness steps, #125).
    pub graphics: tt_render::style::GraphicsStyle,
    /// How moles' health shows on their plates (#572).
    pub health: crate::input::HealthDisplay,
}

impl Default for HudStyle {
    fn default() -> Self {
        HudStyle {
            scale: 1.0,
            graphics: tt_render::style::GraphicsStyle::Classic,
            health: crate::input::HealthDisplay::default(),
        }
    }
}

/// The smallest HUD text, px (§11.4).
pub const MIN_TEXT: f32 = 14.0;

/// Placeholder worm names until team content (`content/teams`) supplies them.
/// Floating text for salvage and crafting (ADR 0005): a warm brass.
const SALVAGE: [f32; 4] = [1.0, 0.8, 0.45, 1.0];
const NAMES: [&str; 16] = [
    "Ada", "Boris", "Cleo", "Dax", "Edda", "Finn", "Gus", "Hana", "Ivo", "Juno", "Kai", "Lux",
    "Mo", "Nell", "Otis", "Pip",
];

/// Display name of team `palette` (placeholder until lobby config names teams).
pub fn team_name(palette: u8) -> String {
    format!("Team {}", palette + 1)
}

/// The targeting crosshair at `world` (§11.4): four ticks around a gap and a centre dot,
/// white over a dark outline so it reads on sky and terrain alike, with a gentle pulse.
pub fn target_cursor(
    batch: &mut HudBatch,
    camera: &Camera,
    world: Vec2,
    time: f32,
    style: HudStyle,
) {
    let u = (camera.viewport.y / 1080.0).max(0.5) * style.scale;
    let c = camera.world_to_screen(world);
    let gap = (7.0 + (time * 5.0).sin() * 1.5) * u;
    let len = 10.0 * u;
    let w = 2.0 * u;
    let o = 1.0 * u; // outline
    let arms = [
        (Vec2::new(-gap - len, -w / 2.0), Vec2::new(len, w)),
        (Vec2::new(gap, -w / 2.0), Vec2::new(len, w)),
        (Vec2::new(-w / 2.0, -gap - len), Vec2::new(w, len)),
        (Vec2::new(-w / 2.0, gap), Vec2::new(w, len)),
        (Vec2::new(-w / 2.0, -w / 2.0), Vec2::new(w, w)),
    ];
    for (off, size) in arms {
        batch.rect(
            c + off - Vec2::splat(o),
            size + Vec2::splat(2.0 * o),
            [0.0, 0.0, 0.0, 0.7],
        );
    }
    for (off, size) in arms {
        batch.rect(c + off, size, WHITE);
    }
}

/// Animation state that survives between frames.
#[derive(Clone, Debug, Default)]
pub struct HudState {
    /// Each mole's health bar (#572), by id.
    bars: Vec<(tt_proto::WormId, HealthBar)>,
    /// Damage waiting for the tally (#567): what each mole took while the shot played out,
    /// shown as one number when the count starts.
    pending_damage: Vec<(tt_proto::WormId, u32)>,
    /// Tally notches crossed since the app last asked (#567): one tick sound per notch.
    tally_ticks: u32,
    /// The weapon in hand last frame and when it was picked up: the panel lights up (#586).
    equipped: (Option<String>, f32),
    /// When the current turn was announced: the action prompt is loud for a while (#575).
    turn_started_at: f32,
    shown_health: Vec<f32>,
    max_health: Vec<f32>,
    /// The turn banner: `(palette, text, shown until)` (#250).
    turn_banner: Option<(u8, String, f32)>,
    /// The round clock last frame (#647), to notice it crossing a warning.
    round_seen: Option<RoundClock>,
    /// A warning about the round: `(text, shown until, sudden death itself)` (#647).
    round_banner: Option<(String, f32, bool)>,
    /// The sting to play for it, until the app takes it.
    round_cue: Option<&'static str>,
    /// The act last seen (#695); `None` before the first frame of a match.
    act_seen: Option<u8>,
    /// World-anchored floating text (damage numbers, #249; event text, #252).
    floaters: Vec<Floater>,
    /// When each worm was last hurt: its plate stays up during flight for a while.
    hurt_at: Vec<(tt_proto::WormId, f32)>,
    /// Kill feed lines: `(text, palette, when)` (#252).
    kills: Vec<(String, u8, f32)>,
    /// When the leaders were dealt (#715): the cards show for [`LEADER_REVEAL_S`].
    leaders_at: Option<f32>,
    /// The draft board's highlighted card (#716), when this machine's human is picking.
    pub draft_cursor: Option<usize>,
    /// The mouse pointer, screen px, while it's over the window (a hovered warp pipe shows
    /// where it leads, #717).
    pub pointer: Option<Vec2>,
    /// When each draft card was taken, by index: it flips to its team's colour.
    draft_taken_at: Vec<(usize, f32)>,
    /// Key names for the weapon panel's hints, from the player's bindings (#255).
    keys: KeyHints,
    /// Fine aim is held: the angle readout shows a decimal (#256).
    pub fine_aim: bool,
    /// The active worm isn't this machine's human's (an AI's or a remote player's turn):
    /// the weapon panel names the weapon but gives no control hints (#411).
    pub others_turn: bool,
    /// The graphics style of the last [`HudState::build`] (team colours follow it, #125).
    graphics: tt_render::style::GraphicsStyle,
    /// How far nameplates have faded out for a shot in flight, 0 (shown) to 1 (#409): they
    /// fade over [`PLATE_FADE_S`] instead of popping.
    plates_hidden: f32,
    /// The charge on the power bar at the last frame, to catch the one a shot left on.
    charge_seen: Option<f32>,
    /// Where each team last let go of each charged weapon, `(team, weapon, charge)`: the
    /// power bar marks it, so a good shot can be repeated (#491).
    last_charge: Vec<(Option<u8>, String, f32)>,
    /// Each team's ghost on the team bar (#579): it holds where the health was, then
    /// drains down to it, so a hit reads as a chunk taken.
    team_ghost: Vec<f32>,
    /// When each team was last hurt (the ghost holds, the plate flashes).
    team_hit_at: Vec<f32>,
    /// How lit each team's plate is as the playing team, eased 0..1.
    team_lit: Vec<f32>,
    /// The timer dial's full turn: `(what it counts, its longest value)`, so the ring of
    /// pips empties as the clock runs (#579).
    dial: (Option<(u8, bool)>, f32),
    /// How far the weapon panel has slid in, 0..1 (None before the first frame: it starts
    /// where it should be).
    panel_in: Option<f32>,
    /// The wind gauge's shown value, eased toward the real one, and its chevrons' phase.
    wind_shown: Option<f32>,
    wind_phase: f32,
    /// The weapon panel's setting chips last frame, `(label, text, changed at)`: a chip
    /// whose value steps flashes (#586).
    chips_seen: Vec<(String, String, f32)>,
}

/// A mole's health bar between frames (#572): the most it has had, and the lagging
/// "ghost" that shows what a hit just took.
#[derive(Clone, Copy, Debug)]
struct HealthBar {
    /// The bar's full width, HP: the most this mole has had.
    max: f32,
    /// Where the ghost segment ends, HP (≥ health): it waits, then drains to the health.
    ghost: f32,
    /// When it last lost health (the ghost waits [`GHOST_HOLD_S`] after it).
    hurt_at: f32,
    /// When it last gained health (a green flash).
    healed_at: f32,
    /// Health last frame.
    last: f32,
    /// What the plate shows, HP (#567): held while the shot plays out, then counted down
    /// to the health (heals show at once).
    shown: f32,
}

/// The tally's speed (#567): HP/s, plus this many times what's left per second, so a small
/// hit ticks down and a big one rolls fast.
const TALLY_HP_S: f32 = 40.0;
const TALLY_GAP_S: f32 = 2.5;
/// HP between tally ticks.
const TALLY_NOTCH: f32 = 5.0;

/// How long a bar's ghost waits before draining, s (#572).
const GHOST_HOLD_S: f32 = 0.5;
/// How fast it drains, as a fraction of the full bar per second.
const GHOST_DRAIN: f32 = 0.6;
/// How long the action prompt by the mole stays at full strength after the turn starts or
/// a weapon comes to hand, s (#575), before it fades to [`PROMPT_QUIET`].
const PROMPT_LOUD_S: f32 = 4.0;
/// The action prompt's strength once it has said its piece (#575).
const PROMPT_QUIET: f32 = 0.45;
/// How long the weapon panel glows after a weapon comes to hand, s (#586).
const EQUIP_FLASH_S: f32 = 0.45;
/// How long a heal's green flash lasts, s.
const HEAL_FLASH_S: f32 = 0.7;
/// The weapon panel slides in over this long, and out faster (#579).
const PANEL_IN_S: f32 = 0.28;
const PANEL_OUT_S: f32 = 0.16;
/// Pips round the timer dial.
const DIAL_PIPS: usize = 24;
/// Lit segments either side of the wind gauge's centre.
const WIND_SEGS: usize = 8;
/// The playing team's plate outline (#579).
const ACTIVE: Rgba = [1.0, 0.78, 0.3, 1.0];
/// A setting chip flashes this long when its value steps (#586).
pub const CHIP_FLASH_S: f32 = 0.35;

/// The tally waits while a shot plays out or the Reckoning is on (#567): plates keep the
/// health they had until the dust settles, then count down.
fn tally_held(cur: &SceneSnapshot) -> bool {
    cur.turn.waiting || cur.turn.reckoning
}

/// A doomed mole's skull (#567), centred at `at`, pulsing red.
fn skull_icon(batch: &mut HudBatch, at: Vec2, small: f32, fade: f32, time: f32) {
    let pulse = 0.5 + 0.5 * (time * 7.0).sin();
    let c = [1.0, 0.55 + 0.3 * pulse, 0.5 + 0.3 * pulse, fade];
    let s = small * (1.0 + 0.08 * pulse);
    batch.icon(
        "hud/skull",
        at - Vec2::splat(s / 2.0),
        Vec2::splat(s),
        false,
        c,
    );
}

/// Overshooting ease-out (a pane landing), 0..1 → 0..~1.08..1.
/// The draft board's cards (#716): `(top-left, size)` for each of `n`, in rows of up to
/// six centred on the screen. Shared by the drawing and the mouse.
pub fn draft_layout(vp: Vec2, u: f32, n: usize) -> Vec<(Vec2, Vec2)> {
    if n == 0 {
        return Vec::new();
    }
    let cols = DRAFT_COLS.min(n);
    let rows = n.div_ceil(cols);
    let gap = 12.0 * u;
    let w = (150.0 * u).min((vp.x * 0.9 - gap * (cols as f32 - 1.0)) / cols as f32);
    let h = w * 0.95;
    let total_h = rows as f32 * h + (rows as f32 - 1.0) * gap;
    let top = (vp.y * 0.55 - total_h / 2.0).max(vp.y * 0.28);
    (0..n)
        .map(|i| {
            let (r, c) = (i / cols, i % cols);
            let in_row = if r == rows - 1 { n - r * cols } else { cols };
            let row_w = in_row as f32 * w + (in_row as f32 - 1.0) * gap;
            let x = vp.x / 2.0 - row_w / 2.0 + c as f32 * (w + gap);
            (Vec2::new(x, top + r as f32 * (h + gap)), Vec2::new(w, h))
        })
        .collect()
}

/// Cards per row on the draft board (#716).
pub const DRAFT_COLS: usize = 6;

/// The draft card under `pos`, if any (#716).
pub fn draft_card_at(vp: Vec2, u: f32, n: usize, pos: Vec2) -> Option<usize> {
    draft_layout(vp, u, n)
        .iter()
        .position(|(p, s)| pos.x >= p.x && pos.y >= p.y && pos.x < p.x + s.x && pos.y < p.y + s.y)
}

fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0) - 1.0;
    let c = 1.6;
    1.0 + (c + 1.0) * t * t * t + c * t * t
}

/// Lerp two colours.
fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

impl HealthBar {
    fn new(health: f32) -> Self {
        HealthBar {
            max: health.max(1.0),
            ghost: health,
            hurt_at: f32::NEG_INFINITY,
            healed_at: f32::NEG_INFINITY,
            last: health,
            shown: health,
        }
    }

    /// Follow this frame's health; `hold` keeps the tally waiting (a shot playing out).
    /// Returns the tally notches crossed.
    fn update(&mut self, health: f32, hold: bool, time: f32, dt: f32) -> u32 {
        let before = self.shown;
        if health > self.shown {
            self.shown = health;
        } else if !hold && health < self.shown {
            let gap = self.shown - health;
            self.shown = (self.shown - (TALLY_HP_S + TALLY_GAP_S * gap) * dt.max(0.0)).max(health);
        }
        let shown = self.shown;
        if shown < self.last {
            self.hurt_at = time;
        } else if shown > self.last + 0.01 {
            self.healed_at = time;
        }
        self.last = shown;
        self.max = self.max.max(shown);
        if shown >= self.ghost {
            self.ghost = shown;
        } else if time - self.hurt_at > GHOST_HOLD_S {
            self.ghost = (self.ghost - self.max * GHOST_DRAIN * dt.max(0.0)).max(shown);
        }
        let notch = |h: f32| (h / TALLY_NOTCH).ceil() as i32;
        (notch(before) - notch(shown)).max(0) as u32
    }

    /// Still counting down.
    fn tallying(&self, health: f32) -> bool {
        self.shown > health + 0.01
    }
}

/// Draw a mole's health bar (#572): a dark track, the ghost of a recent hit in white, the
/// health in the team's colour with a light top edge, pulsing when low, flashing green on
/// a heal.
#[allow(clippy::too_many_arguments)]
fn health_bar(
    batch: &mut HudBatch,
    min: Vec2,
    size: Vec2,
    health: f32,
    bar: &HealthBar,
    team: Rgba,
    fade: f32,
    time: f32,
) {
    let frac = |hp: f32| (hp / bar.max).clamp(0.0, 1.0);
    batch.rect(
        min - Vec2::splat(1.0),
        size + Vec2::splat(2.0),
        [0.0, 0.0, 0.0, 0.7 * fade],
    );
    batch.rect(min, size, [0.16, 0.13, 0.11, 0.9 * fade]);
    let ghost = frac(bar.ghost);
    if ghost > 0.0 {
        batch.rect(
            min,
            Vec2::new(size.x * ghost, size.y),
            [1.0, 0.96, 0.88, 0.85 * fade],
        );
    }
    let f = frac(health);
    if f <= 0.0 {
        return;
    }
    let mut c = team;
    if f < 0.3 {
        // Low health pulses toward white, gently.
        let k = 0.3 * (0.5 + 0.5 * (time * 6.0).sin());
        for ch in c.iter_mut().take(3) {
            *ch += (1.0 - *ch) * k;
        }
    }
    let fill = Vec2::new((size.x * f).max(1.0), size.y);
    batch.rect(min, fill, c);
    batch.rect(
        min,
        Vec2::new(fill.x, (size.y * 0.35).max(1.0)),
        [1.0, 1.0, 1.0, 0.28 * fade],
    );
    let heal = 1.0 - (time - bar.healed_at) / HEAL_FLASH_S;
    if heal > 0.0 {
        batch.rect(min, fill, [0.45, 1.0, 0.55, 0.7 * heal * fade]);
    }
}

/// How long nameplates take to fade out when a shot flies, and back in, s (#409).
pub const PLATE_FADE_S: f32 = 0.2;

/// Key names the HUD's control hints quote.
#[derive(Clone, Debug)]
pub struct KeyHints {
    /// Fire ("Enter").
    pub fire: String,
    /// The cursor modifier ("Ctrl").
    pub cursor: String,
    /// The fuse keys ("1-5").
    pub fuse: String,
    /// Aim up / thrust / climb ("Up").
    pub up: String,
    /// Aim down / climb down ("Down").
    pub down: String,
    /// Walk left / steer ("Left").
    pub left: String,
    /// Walk right / steer ("Right").
    pub right: String,
    /// Jump / let go ("Space").
    pub jump: String,
    /// Fine aim, which aims on a rope or jetpack ("Shift").
    pub fine: String,
    /// Cycle variant, which sets a bouncing weapon's bounce ("R").
    pub variant: String,
    /// The mouse aims and its left button fires (`settings.ron` `pointer_aim`, #522): prompts
    /// mention the click.
    pub mouse: bool,
}

impl Default for KeyHints {
    fn default() -> Self {
        KeyHints {
            fire: "Enter".into(),
            cursor: "Ctrl".into(),
            fuse: "1-5".into(),
            up: "Up".into(),
            down: "Down".into(),
            left: "Left".into(),
            right: "Right".into(),
            jump: "Space".into(),
            fine: "Shift".into(),
            variant: "R".into(),
            mouse: false,
        }
    }
}

/// A key's short display name: `KeyT` → `T`, `Digit1` → `1`, `ControlLeft` → `Ctrl`.
pub fn key_label(key: &str) -> String {
    // Gamepad names (#67): "PadSouth" → "Pad South".
    if let Some(p) = key.strip_prefix("Pad") {
        return format!("Pad {p}");
    }
    let k = key
        .strip_prefix("Key")
        .or_else(|| key.strip_prefix("Digit"))
        .unwrap_or(key);
    let k = k
        .strip_suffix("Left")
        .or_else(|| k.strip_suffix("Right"))
        .unwrap_or(k);
    match k {
        "Control" => "Ctrl".into(),
        "Equal" => "=".into(),
        "Minus" => "-".into(),
        "Backquote" => "`".into(),
        "Escape" => "Esc".into(),
        "ArrowUp" => "Up".into(),
        "ArrowDown" => "Down".into(),
        "NumpadAdd" => "Num+".into(),
        "NumpadSubtract" => "Num-".into(),
        "Arrow" => key.trim_start_matches("Arrow").into(),
        other => other.into(),
    }
}

impl KeyHints {
    /// The hints for these bindings (the first key of each action).
    pub fn from_bindings(b: &crate::input::Bindings) -> KeyHints {
        use crate::input::Action;
        let first = |a: Action, d: &str| {
            b.0.get(&a)
                .and_then(|k| k.first())
                .map_or_else(|| d.to_owned(), |k| key_label(&k.0))
        };
        KeyHints {
            fire: first(Action::Fire, "Enter"),
            cursor: first(Action::Cursor, "Ctrl"),
            fuse: format!(
                "{}-{}",
                first(Action::Fuse(1), "1"),
                first(Action::Fuse(5), "5")
            ),
            up: first(Action::AimUp, "Up"),
            down: first(Action::AimDown, "Down"),
            left: first(Action::WalkLeft, "Left"),
            right: first(Action::WalkRight, "Right"),
            jump: first(Action::Jump, "Space"),
            fine: first(Action::Fine, "Shift"),
            variant: first(Action::CycleVariant, "R"),
            mouse: false,
        }
    }
}

/// How long a kill feed line shows, seconds.
pub const KILL_FEED_SECONDS: f32 = 4.0;
/// How long the dealt leader cards show at the start of a match, s (#715).
pub const LEADER_REVEAL_S: f32 = 7.0;

/// "Boris (Team 2) drowned", "... was killed by Ada".
fn kill_line(
    cur: &SceneSnapshot,
    worm: tt_proto::WormId,
    source: &tt_proto::DamageSource,
) -> String {
    use tt_proto::DamageSource as D;
    let name = |id: tt_proto::WormId| {
        let i = cur.worms.iter().position(|w| w.id == id)?;
        Some((worm_label(cur, i), team_label(cur, cur.worms[i].palette)))
    };
    let (who, team) = name(worm).unwrap_or((String::from("A mole"), String::from("?")));
    let how = match source {
        D::Weapon { by: Some(k), .. } if *k == worm => {
            String::from("was caught in their own blast")
        }
        D::Weapon { by: Some(k), .. } => match name(*k) {
            Some((killer, _)) => format!("was killed by {killer}"),
            None => String::from("was killed"),
        },
        D::Weapon { by: None, .. } => String::from("was blown up"),
        D::Fall => String::from("fell to their death"),
        D::Drown => String::from("drowned"),
        D::OffMap => String::from("flew off the map"),
        D::Environment => String::from("was claimed by the elements"),
        D::SuddenDeath => String::from("fell to sudden death"),
        D::Poison => String::from("succumbed to poison"),
        D::Crush => String::from("was crushed by falling rock"),
    };
    format!("{who} ({team}) {how}")
}

/// One piece of floating text, rising from a worm (or a fixed world point).
#[derive(Clone, Debug)]
struct Floater {
    /// Follows this worm while it lives; else stays at `at`.
    worm: Option<tt_proto::WormId>,
    /// World position (the worm's last known one).
    at: Vec2,
    text: String,
    color: Rgba,
    born: f32,
    /// Damage so far, while hits are still merging into it.
    damage: Option<u32>,
    /// Stack position among text born together on one worm (0 = top line).
    slot: u8,
    /// A small tag on a plate just above `at`, rising a little (a dud, #600), not a big
    /// floating word above a mole.
    tag: bool,
}

/// How long floating text lives, seconds.
pub const FLOAT_SECONDS: f32 = 1.2;
/// How far it rises, px at 1080p.
const FLOAT_RISE: f32 = 40.0;
/// Hits on one worm this close together show as one number.
const MERGE_SECONDS: f32 = 0.3;
/// A hurt worm's plate stays visible during flight this long.
const HURT_PLATE_SECONDS: f32 = 2.0;

/// How long the turn banner shows, seconds.
pub const TURN_BANNER_SECONDS: f32 = 2.5;

/// The wind bar's label: "WIND", then the strength (±1 = full) with an arrow for its
/// direction, e.g. `WIND < 0.6` (#267; the HUD font has no ◀).
pub fn wind_label(wind: f32) -> String {
    if wind.abs() < 0.05 {
        return String::from("WIND 0.0");
    }
    let arrow = if wind < 0.0 { "<" } else { ">" };
    format!("WIND {arrow} {:.1}", wind.abs())
}

/// A worm's display name, by its index in the snapshot (as the nameplates name it).
pub fn worm_name(index: usize) -> &'static str {
    NAMES[index % NAMES.len()]
}

/// The snapshot worm `index`'s name: from team content (#259), else [`worm_name`].
pub fn worm_label(cur: &SceneSnapshot, index: usize) -> String {
    cur.worms
        .get(index)
        .filter(|w| !w.name.is_empty())
        .map_or_else(|| worm_name(index).to_owned(), |w| w.name.clone())
}

/// The team with `palette`'s name: from team content (#259), else [`team_name`].
pub fn team_label(cur: &SceneSnapshot, palette: u8) -> String {
    cur.teams
        .iter()
        .find(|t| t.palette == palette && !t.name.is_empty())
        .map_or_else(|| team_name(palette), |t| t.name.clone())
}

fn team_color(palette: u8, alpha: f32, style: tt_render::style::GraphicsStyle) -> Rgba {
    let c = tt_render::scene::team_color(palette, style);
    [c[0], c[1], c[2], alpha]
}

const WHITE: Rgba = [1.0, 1.0, 1.0, 1.0];
/// HUD text: a warm cream rather than pure white (#463).
pub const CREAM: Rgba = [0.965, 0.925, 0.85, 1.0];
const PANEL: Rgba = [0.0, 0.0, 0.0, 0.45];
const HEAL: Rgba = [0.45, 1.0, 0.45, 1.0];
/// World-anchored text plates (#259): near-opaque, so contrast never rests on the theme.
pub const PLATE: Rgba = [0.07, 0.055, 0.045, 0.9];

/// A team colour for text on [`PLATE`]: lightened (the darker Okabe–Ito hues read poorly on
/// it at full saturation), except in mono, whose brightness steps already have 3:1 on the
/// plate and would lose their spacing.
pub fn plate_text(palette: u8, alpha: f32, style: tt_render::style::GraphicsStyle) -> Rgba {
    let c = team_color(palette, alpha, style);
    if matches!(style, tt_render::style::GraphicsStyle::Mono { .. }) {
        return c;
    }
    [0.5 + 0.5 * c[0], 0.5 + 0.5 * c[1], 0.5 + 0.5 * c[2], alpha]
}

/// Where an off-screen marker for screen point `p` sits: on the viewport's edge, inset by
/// `inset` (and `top` from the top, below the team bar), along the line from the centre,
/// with the unit direction towards `p`. `None` when `p` is the centre.
pub fn edge_marker(p: Vec2, vp: Vec2, inset: f32, top: f32) -> Option<(Vec2, Vec2)> {
    let centre = vp / 2.0;
    let d = p - centre;
    let len = d.length();
    if len < 1e-3 {
        return None;
    }
    let dir = d / len;
    let (lo, hi) = (
        Vec2::new(inset, top.max(inset)),
        Vec2::new(vp.x - inset, vp.y - inset),
    );
    // Scale the ray from the centre until it meets the inset rectangle.
    let tx = if dir.x > 0.0 {
        (hi.x - centre.x) / dir.x
    } else if dir.x < 0.0 {
        (lo.x - centre.x) / dir.x
    } else {
        f32::INFINITY
    };
    let ty = if dir.y > 0.0 {
        (hi.y - centre.y) / dir.y
    } else if dir.y < 0.0 {
        (lo.y - centre.y) / dir.y
    } else {
        f32::INFINITY
    };
    let at = centre + dir * tx.min(ty).max(0.0);
    Some((at.clamp(lo, hi), dir))
}

impl HudState {
    /// A turn began: show "TEAM 2 — Boris" for [`TURN_BANNER_SECONDS`], with `who` (e.g.
    /// "AI", "remote") after it when the turn isn't this player's to play.
    pub fn announce_turn(
        &mut self,
        cur: &SceneSnapshot,
        team: u8,
        worm: tt_proto::WormId,
        who: Option<&str>,
        time: f32,
    ) {
        let palette = cur.teams.get(team as usize).map_or(team, |t| t.palette);
        let name = cur
            .worms
            .iter()
            .position(|w| w.id == worm)
            .map_or_else(|| String::from("?"), |i| worm_label(cur, i));
        // A plain hyphen: the HUD font has no em dash.
        let mut text = format!("{} - {name}", team_label(cur, palette).to_uppercase());
        if let Some(w) = who {
            text.push_str(&format!(" ({w})"));
        }
        self.turn_banner = Some((palette, text, time + TURN_BANNER_SECONDS));
        self.turn_started_at = time;
    }

    /// Device range rings (#692). While the turn's mole holds a device, every device's
    /// reach shows, and the held one's from the mole; otherwise only the one under the
    /// pointer. Dots in the owner's colour over a dark under-dot, so they read on any
    /// ground in every style: a sentry's cone (an arc and its two edges), a dome's shield, a
    /// decoy's pull.
    fn device_rings(
        &self,
        batch: &mut HudBatch,
        cur: &SceneSnapshot,
        camera: &Camera,
        u: f32,
        time: f32,
        vp: Vec2,
    ) {
        use tt_content::weapon::EntityKind as K;
        use tt_render::scene::to_f32;
        let holding = cur.held_device.is_some();
        let reach = |k: K| -> Option<f32> {
            match k {
                K::Sentry => Some(to_f32(tt_sim::devices::SENTRY_RANGE)),
                K::Dome => Some(to_f32(tt_sim::devices::DOME_RADIUS)),
                K::Decoy => Some(to_f32(tt_sim::devices::DECOY_PULL)),
                _ => None,
            }
        };
        let dot = |batch: &mut HudBatch, p: Vec2, c: Rgba| {
            if p.x < -8.0 || p.y < -8.0 || p.x > vp.x + 8.0 || p.y > vp.y + 8.0 {
                return;
            }
            let d = 3.0 * u;
            batch.rect(
                p - Vec2::splat(d * 0.75),
                Vec2::splat(d * 1.5),
                [0.0, 0.0, 0.0, 0.45],
            );
            batch.rect(p - Vec2::splat(d / 2.0), Vec2::splat(d), c);
        };
        // One ring: centre (world), radius (world), facing (0 = all round), colour.
        let ring = |batch: &mut HudBatch, at: Vec2, r: f32, facing: i8, c: Rgba| {
            let centre = camera.world_to_screen(at);
            let rs = r * camera.zoom;
            let (from, to) = if facing == 0 {
                (0.0, core::f32::consts::TAU)
            } else {
                let mid = if facing < 0 {
                    core::f32::consts::PI
                } else {
                    0.0
                };
                (
                    mid - core::f32::consts::FRAC_PI_3,
                    mid + core::f32::consts::FRAC_PI_3,
                )
            };
            let step = 12.0 * u;
            let n = ((to - from) * rs / step).ceil().max(8.0) as i32;
            let drift = (time * 0.4).fract() / n as f32;
            for i in 0..n {
                let a = from + (to - from) * (i as f32 / n as f32 + drift);
                dot(batch, centre + Vec2::new(a.cos(), a.sin()) * rs, c);
            }
            if facing != 0 {
                for a in [from, to] {
                    let m = (rs / step) as i32;
                    for j in 1..m {
                        let t = j as f32 / m as f32;
                        dot(batch, centre + Vec2::new(a.cos(), a.sin()) * rs * t, c);
                    }
                }
            }
        };
        let colour = |palette: Option<u8>, a: f32| match palette {
            Some(p) => team_color(p, a, self.graphics),
            None => [0.9, 0.9, 0.9, a],
        };
        for o in &cur.objects {
            let Some(r) = reach(o.kind) else {
                continue;
            };
            let hovered = self
                .pointer
                .is_some_and(|p| (p - camera.world_to_screen(o.pos)).length() < 20.0 * u);
            if !(holding || hovered) {
                continue;
            }
            let facing = if o.kind == K::Sentry {
                o.facing.signum().max(-1)
            } else {
                0
            };
            let facing = if o.kind == K::Sentry && facing == 0 {
                1
            } else {
                facing
            };
            ring(batch, o.pos, r, facing, colour(o.palette, 0.8));
        }
        // The held device, from the turn's mole.
        let Some(k) = cur.held_device else {
            return;
        };
        let Some(r) = reach(k) else {
            return;
        };
        let Some(a) = cur.active else {
            return;
        };
        let Some(w) = cur.worms.iter().find(|w| w.id == a.worm) else {
            return;
        };
        let facing = if k == K::Sentry {
            if w.facing < 0.0 {
                -1
            } else {
                1
            }
        } else {
            0
        };
        let pulse = 0.65 + 0.3 * (time * 4.0).sin();
        ring(batch, w.pos, r, facing, colour(Some(w.palette), pulse));
    }

    /// The draft board (#716): the pool as cards, the picking team and its clock, picks
    /// left per team; the highlighted card when this machine is picking.
    #[allow(clippy::too_many_arguments)]
    fn draw_draft(
        &mut self,
        batch: &mut HudBatch,
        cur: &SceneSnapshot,
        d: &tt_render::scene::DraftSnap,
        vp: Vec2,
        u: f32,
        small: f32,
        time: f32,
        style: &HudStyle,
    ) {
        let g = style.graphics;
        // The world dims behind the board.
        batch.rect(Vec2::ZERO, vp, [0.0, 0.0, 0.0, 0.6]);
        let head = (26.0 * u).max(MIN_TEXT * 1.4);
        let title = "WEAPON DRAFT";
        let tw = HudBatch::text_width(title, head);
        let rects = draft_layout(vp, u, d.cards.len());
        let top = rects.first().map_or(vp.y * 0.3, |r| r.0.y);
        batch.text(
            title,
            Vec2::new(vp.x / 2.0 - tw / 2.0, top - head * 3.2),
            head,
            ACTIVE,
        );
        // Who's picking, and the clock.
        if let Some(p) = d.picking {
            let name = team_label(cur, p);
            let line = format!("{name} picks  ({} of {})", d.made + 1, d.total);
            let lw = HudBatch::text_width(&line, small * 1.2);
            let y = top - head * 1.7;
            let x = vp.x / 2.0 - lw / 2.0;
            batch.icon(
                &format!("glyph/{}", p % 8),
                Vec2::new(x - small, y + small * 0.6),
                Vec2::splat(small * 1.1),
                false,
                team_color(p, 1.0, g),
            );
            batch.text(&line, Vec2::new(x, y), small * 1.2, team_color(p, 1.0, g));
            // A bar that empties with the pick's clock, red in its last 3 s.
            let frac = (d.seconds_left / d.pick_seconds.max(0.1)).clamp(0.0, 1.0);
            let bw = 260.0 * u;
            let by = y + small * 1.6;
            batch.rect(
                Vec2::new(vp.x / 2.0 - bw / 2.0, by),
                Vec2::new(bw, 4.0 * u),
                [1.0, 1.0, 1.0, 0.15],
            );
            let urgent = d.seconds_left < 3.0;
            let pulse = if urgent {
                0.6 + 0.4 * (time * 10.0).sin().abs()
            } else {
                1.0
            };
            let col = if urgent {
                [1.0, 0.3, 0.25, pulse]
            } else {
                team_color(p, 1.0, g)
            };
            batch.rect(
                Vec2::new(vp.x / 2.0 - bw / 2.0, by),
                Vec2::new(bw * frac, 4.0 * u),
                col,
            );
        }
        for (i, (c, r)) in d.cards.iter().zip(&rects).enumerate() {
            // Cards deal in one by one as the board opens.
            if c.taken.is_some() && !self.draft_taken_at.iter().any(|(k, _)| *k == i) {
                self.draft_taken_at.push((i, time));
            }
            let flip = self
                .draft_taken_at
                .iter()
                .find(|(k, _)| *k == i)
                .map_or(0.0, |(_, at)| ((time - at) / 0.25).clamp(0.0, 1.0));
            let hot = self.draft_cursor == Some(i) && c.taken.is_none();
            let lift = if hot { 6.0 * u } else { 0.0 };
            let (pos, size) = (r.0 - Vec2::new(0.0, lift), r.1);
            let fill = match c.taken {
                Some(p) => {
                    let tc = team_color(p, 1.0, g);
                    [tc[0] * 0.35, tc[1] * 0.35, tc[2] * 0.35, 0.92]
                }
                None if hot => [0.22, 0.16, 0.08, 1.0],
                None => [PLATE[0], PLATE[1], PLATE[2], 1.0],
            };
            batch.panel(pos, size, fill);
            if hot {
                let glow = 0.7 + 0.3 * (time * 5.0).sin();
                batch.rect(
                    pos - Vec2::splat(2.0 * u),
                    Vec2::new(size.x + 4.0 * u, 2.0 * u),
                    [ACTIVE[0], ACTIVE[1], ACTIVE[2], glow],
                );
                batch.rect(
                    pos + Vec2::new(-2.0 * u, size.y),
                    Vec2::new(size.x + 4.0 * u, 2.0 * u),
                    [ACTIVE[0], ACTIVE[1], ACTIVE[2], glow],
                );
            }
            let dim = if c.taken.is_some() { 0.45 } else { 1.0 };
            let icon = size.x * 0.5 * (1.0 - 0.15 * flip);
            batch.icon(
                &c.icon,
                pos + Vec2::new(size.x / 2.0, size.y * 0.38),
                Vec2::splat(icon),
                false,
                [dim, dim, dim, 1.0],
            );
            // The name, shrunk to fit the card, else on two lines split nearest the middle.
            let room = size.x - 8.0 * u;
            let mut fs = small;
            while fs > MIN_TEXT && HudBatch::text_width(&c.name, fs) > room {
                fs -= 1.0;
            }
            let lines: Vec<String> = if HudBatch::text_width(&c.name, fs) <= room {
                vec![c.name.clone()]
            } else {
                let mid = c.name.len() / 2;
                let cut = c
                    .name
                    .char_indices()
                    .filter(|(_, ch)| *ch == ' ' || *ch == '-')
                    .min_by_key(|(i, _)| i.abs_diff(mid))
                    .map(|(i, _)| i);
                match cut {
                    Some(i) => vec![
                        c.name[..=i].trim_end().to_string(),
                        c.name[i + 1..].to_string(),
                    ],
                    None => vec![c.name.clone()],
                }
            };
            let n = lines.len() as f32;
            for (k, line) in lines.iter().enumerate() {
                let nw = HudBatch::text_width(line, fs);
                batch.text(
                    line,
                    Vec2::new(
                        pos.x + size.x / 2.0 - nw / 2.0,
                        pos.y + size.y - fs * (0.4 + 1.15 * (n - k as f32)),
                    ),
                    fs,
                    [1.0, 0.95, 0.85, dim],
                );
            }
            if let Some(p) = c.taken {
                batch.icon(
                    &format!("glyph/{}", p % 8),
                    pos + Vec2::new(size.x - small * 0.9, small * 0.9),
                    Vec2::splat(small * (1.0 + 0.6 * (1.0 - flip))),
                    false,
                    team_color(p, 1.0, g),
                );
            }
        }
        // Picks left per team, under the board.
        let bottom = rects.iter().map(|r| r.0.y + r.1.y).fold(0.0f32, f32::max);
        let parts: Vec<String> = d
            .left
            .iter()
            .map(|(p, n)| format!("{} {n}", team_label(cur, *p)))
            .collect();
        let line = format!("Picks left: {}", parts.join("   "));
        let lw = HudBatch::text_width(&line, small);
        batch.text(
            &line,
            Vec2::new(vp.x / 2.0 - lw / 2.0, bottom + small * 1.2),
            small,
            [1.0, 1.0, 1.0, 0.8],
        );
        if self.draft_cursor.is_some() {
            let hint = "Arrows / mouse choose  -  Enter / click take it";
            let hw = HudBatch::text_width(hint, small);
            batch.text(
                hint,
                Vec2::new(vp.x / 2.0 - hw / 2.0, bottom + small * 3.0),
                small,
                [ACTIVE[0], ACTIVE[1], ACTIVE[2], 0.9],
            );
        }
    }

    /// The dealt leader cards (#715), `t` seconds after the deal: a column of cards in
    /// the lower middle, each sliding in a beat after the last, fading out at the end.
    #[allow(clippy::too_many_arguments)]
    fn draw_leaders(
        &self,
        batch: &mut HudBatch,
        cur: &SceneSnapshot,
        vp: Vec2,
        u: f32,
        small: f32,
        t: f32,
        style: &HudStyle,
    ) {
        let cards: Vec<(u8, &tt_render::scene::LeaderSnap)> = cur
            .teams
            .iter()
            .filter_map(|tm| tm.leader.as_ref().map(|l| (tm.palette, l)))
            .collect();
        if cards.is_empty() {
            return;
        }
        let head = (18.0 * u).max(MIN_TEXT);
        let row_h = head + small * 2.0 + 20.0 * u;
        let w = cards
            .iter()
            .map(|(_, l)| {
                HudBatch::text_width(&l.line, small)
                    .max(HudBatch::text_width(&l.special, small))
                    .max(HudBatch::text_width(&l.name, head) + 120.0 * u)
            })
            .fold(0.0f32, f32::max)
            + row_h
            + 30.0 * u;
        let total = cards.len() as f32 * (row_h + 6.0 * u) + head + 10.0 * u;
        let top = (vp.y * 0.58 - total / 2.0).max(90.0 * u);
        let out = ((LEADER_REVEAL_S - t) / 0.5).clamp(0.0, 1.0);
        let title_a = (t / 0.3).clamp(0.0, 1.0) * out;
        let title = "LEADERS";
        let tw = HudBatch::text_width(title, head);
        batch.text(
            title,
            Vec2::new(vp.x / 2.0 - tw / 2.0, top),
            head,
            [ACTIVE[0], ACTIVE[1], ACTIVE[2], title_a],
        );
        for (i, (palette, l)) in cards.iter().enumerate() {
            let k = ((t - 0.25 - i as f32 * 0.18) / 0.35).clamp(0.0, 1.0);
            if k <= 0.0 {
                continue;
            }
            let a = k * out;
            let slide = (1.0 - ease_out_back(k)) * 40.0 * u;
            let y = top + head + 10.0 * u + i as f32 * (row_h + 6.0 * u);
            let x = vp.x / 2.0 - w / 2.0 + slide;
            batch.panel(
                Vec2::new(x, y),
                Vec2::new(w, row_h),
                [PLATE[0], PLATE[1], PLATE[2], 0.85 * a],
            );
            let tc = team_color(*palette, a, style.graphics);
            batch.rect(Vec2::new(x, y), Vec2::new(4.0 * u, row_h), tc);
            let icon = Vec2::new(x + 10.0 * u + row_h * 0.4, y + row_h / 2.0);
            batch.icon(
                &l.icon,
                icon,
                Vec2::splat(row_h * 0.8),
                false,
                [1.0, 1.0, 1.0, a],
            );
            let tx = x + row_h + 10.0 * u;
            let team = team_label(cur, *palette);
            batch.text(
                &l.name,
                Vec2::new(tx, y + 6.0 * u),
                head,
                [1.0, 0.95, 0.8, a],
            );
            let nw = HudBatch::text_width(&l.name, head);
            batch.text(
                &team,
                Vec2::new(tx + nw + 10.0 * u, y + 6.0 * u + (head - small) * 0.6),
                small,
                tc,
            );
            batch.text(
                &l.line,
                Vec2::new(tx, y + 10.0 * u + head),
                small,
                [0.85, 0.83, 0.78, a],
            );
            batch.text(
                &l.special,
                Vec2::new(tx, y + 12.0 * u + head + small),
                small,
                [ACTIVE[0], ACTIVE[1], ACTIVE[2], a],
            );
        }
    }

    /// Float `text` up from `worm` (or the world point `at`), in `color`. Reusable by any
    /// event text (#252).
    pub fn float_text(
        &mut self,
        worm: Option<tt_proto::WormId>,
        at: Vec2,
        text: String,
        color: Rgba,
        time: f32,
    ) {
        let slot = self.slot_for(worm, time);
        self.floaters.push(Floater {
            worm,
            at,
            text,
            color,
            born: time,
            damage: None,
            slot,
            tag: false,
        });
    }

    /// A small tag on a plate just above the world point `at` (#600): for things smaller
    /// than a mole, such as a dud mine.
    pub fn tag_text(&mut self, at: Vec2, text: String, color: Rgba, time: f32) {
        self.floaters.push(Floater {
            worm: None,
            at,
            text,
            color,
            born: time,
            damage: None,
            slot: 0,
            tag: true,
        });
    }

    /// The next free line for text on `worm`, so lines born together don't overdraw.
    fn slot_for(&self, worm: Option<tt_proto::WormId>, time: f32) -> u8 {
        let n = self
            .floaters
            .iter()
            .filter(|f| worm.is_some() && f.worm == worm && time - f.born < 0.4)
            .count();
        n.min(4) as u8
    }

    /// Quote these keys in the control hints.
    pub fn set_keys(&mut self, keys: KeyHints) {
        self.keys = keys;
    }

    /// Where this team last let go of the charge on the weapon it holds (#491).
    pub fn last_charge(&self, turn: &tt_render::scene::TurnSnap) -> Option<f32> {
        let name = turn.weapon.as_ref()?;
        self.last_charge
            .iter()
            .find(|(t, n, _)| *t == turn.team && n == name)
            .map(|(_, _, c)| c.clamp(0.0, 1.0))
    }

    /// What to press right now, shown by the turn's mole (#575): a keycap and a verb, such
    /// as `("F", "hold to charge")`. `None` when there's nothing to do with the weapon (none
    /// held, someone else's turn, retreating, or a weapon that does nothing on Fire).
    pub fn action_prompt(
        &self,
        turn: &tt_render::scene::TurnSnap,
        can_act: bool,
    ) -> Option<(String, &'static str)> {
        use tt_render::scene::{AimHint, ToolHint};
        if !can_act || self.others_turn || turn.weapon.is_none() || turn.retreat_left.is_some() {
            return None;
        }
        let k = &self.keys;
        let fire = if k.mouse {
            format!("{} / Click", k.fire)
        } else {
            k.fire.clone()
        };
        if let Some(can_fly) = turn.walker {
            return Some((fire, if can_fly { "take off" } else { "detonate" }));
        }
        if turn.digging {
            return Some((fire, "stop digging"));
        }
        if let Some(t) = turn.tool_on {
            return Some(match t {
                ToolHint::Jetpack => (k.up.clone(), "thrust"),
                ToolHint::Rope | ToolHint::Bungee => (k.jump.clone(), "let go"),
                ToolHint::Parachute => (k.jump.clone(), "close"),
            });
        }
        Some(match turn.hint {
            AimHint::None => return None,
            AimHint::Charge if turn.charge.is_some() => (fire, "release to fire"),
            AimHint::Charge => (fire, "hold to charge"),
            AimHint::Tap => (fire, "fire"),
            AimHint::Cursor | AimHint::Homing => {
                // With the mouse, a right-click cancels (#575).
                let pick = match (turn.hint == AimHint::Homing, k.mouse) {
                    (true, false) => "pick a target",
                    (true, true) => "pick a target  -  right-click cancels",
                    (false, false) => "choose where",
                    (false, true) => "choose where  -  right-click cancels",
                };
                let key = if k.mouse {
                    "Click".to_string()
                } else {
                    format!("{}+Arrows, {}", k.cursor, k.fire)
                };
                (key, pick)
            }
            AimHint::Tool(ToolHint::Jetpack) => (fire, "light the jetpack"),
            AimHint::Tool(ToolHint::Rope) => (fire, "fire the rope"),
            AimHint::Tool(ToolHint::Bungee) => (fire, "arm the bungee"),
            AimHint::Tool(ToolHint::Parachute) => (fire, "open it, falling"),
        })
    }

    /// The weapon panel's lines for `turn`: name and ammo, then fuse, shots and a control
    /// hint (#255).
    pub fn weapon_lines(
        &self,
        turn: &tt_render::scene::TurnSnap,
        aim: Option<f32>,
        can_act: bool,
    ) -> Vec<String> {
        use tt_render::scene::AimHint;
        let Some(name) = &turn.weapon else {
            return Vec::new();
        };
        let mut lines = vec![match turn.ammo {
            Some(n) => format!("{name} x{n}"),
            None => name.clone(),
        }];
        // Retreat (#501): the one thing that matters now is getting clear.
        if let (Some(r), true) = (turn.retreat_left, can_act) {
            lines.push(format!("RETREAT! {r:.1}s - get clear"));
            return lines;
        }
        if let Some(a) = aim {
            lines.push(if self.fine_aim {
                format!("AIM {a:+.1}")
            } else {
                format!("AIM {a:+.0}")
            });
        }
        if let Some(f) = turn.fuse {
            lines.push(format!("FUSE {f}s [{}]", self.keys.fuse));
        }
        // The team's girder angle (#498).
        if let Some(step) = turn.girder {
            let deg = f32::from(step) * 22.5;
            lines.push(format!("ANGLE {deg} [{}]", self.keys.variant));
        }
        // The team's bounce setting (#491).
        if let Some(low) = turn.bounce {
            let b = if low { "LOW" } else { "HIGH" };
            lines.push(format!("BOUNCE {b} [{}]", self.keys.variant));
        }
        if let Some(n) = turn.shots_left {
            lines.push(format!("SHOTS LEFT {n}"));
        }
        // A crafted mod waiting for the next shot (#693).
        if let Some((m, takes)) = &turn.weapon_mod {
            lines.push(if *takes {
                format!("MOD {}", m.to_uppercase())
            } else {
                format!("MOD {} - not this weapon", m.to_uppercase())
            });
        }
        let k = &self.keys;
        // A walking bomb out (#490): how to set it off, or launch and steer it.
        if let Some(can_fly) = turn.walker {
            lines.push("BOMB AWAY".into());
            lines.push(if can_fly {
                format!("{} takes off, then {}/{} steer", k.fire, k.left, k.right)
            } else {
                format!("{} blows it up", k.fire)
            });
            return lines;
        }
        // Digging (#669): it goes on by itself; say how to stop.
        if turn.digging {
            lines.push("DIGGING".into());
            lines.push(format!("{} or {} stops", k.fire, k.jump));
            return lines;
        }
        // A tool in use (#341): say so, and give its controls rather than the weapon's.
        use tt_render::scene::ToolHint;
        if let Some(t) = turn.tool_on {
            let (on, how) = match t {
                ToolHint::Jetpack => (
                    "JETPACK ON",
                    format!(
                        "{} thrust, {}/{} steer, {} switch off",
                        k.up, k.left, k.right, k.jump
                    ),
                ),
                ToolHint::Rope => (
                    "ON THE ROPE",
                    format!(
                        "{}/{} swing, {}/{} climb, {} let go",
                        k.left, k.right, k.up, k.down, k.jump
                    ),
                ),
                ToolHint::Bungee => (
                    "BUNGEE",
                    format!("{}/{} swing, {} let go", k.left, k.right, k.jump),
                ),
                ToolHint::Parachute => (
                    "PARACHUTE OPEN",
                    format!("{}/{} drift, {} close", k.left, k.right, k.jump),
                ),
            };
            lines.push(on.into());
            if can_act {
                lines.push(how);
                // Weapons fire from tools (#489).
                if t != ToolHint::Bungee {
                    lines.push(format!(
                        "{}+{}/{} aim, {} fires the weapon",
                        k.fine, k.up, k.down, k.fire
                    ));
                }
            }
            return lines;
        }
        let hint = match turn.hint {
            _ if !can_act => None,
            AimHint::Tool(ToolHint::Jetpack) => Some(format!(
                "{} lights it, then {} thrust, {}/{} steer",
                k.fire, k.up, k.left, k.right
            )),
            AimHint::Tool(ToolHint::Rope) => Some(format!("Aim, then {} fires the rope", k.fire)),
            AimHint::Tool(ToolHint::Bungee) => {
                Some(format!("{} arms it; it catches you off a ledge", k.fire))
            }
            AimHint::Tool(ToolHint::Parachute) => {
                Some(format!("{} opens it while falling", k.fire))
            }
            AimHint::None => None,
            // While charging, how to take it back (#491).
            AimHint::Charge if turn.charge.is_some() => Some(format!("{} cancels", k.jump)),
            AimHint::Charge => Some(format!("Hold {} to charge, release to fire", k.fire)),
            AimHint::Tap => Some(format!("{} to fire", k.fire)),
            AimHint::Cursor => Some(format!(
                "{}+Arrows move target, {} confirms",
                k.cursor, k.fire
            )),
            AimHint::Homing => Some(format!(
                "{}+Arrows pick a target, then {} fires",
                k.cursor, k.fire
            )),
        };
        lines.extend(hint);
        lines
    }

    /// Tally notches crossed since the last call (#567): the app ticks once per notch.
    pub fn take_tally_ticks(&mut self) -> u32 {
        std::mem::take(&mut self.tally_ticks)
    }

    /// The round's sting to play (#647): `ui/warning` as it nears sudden death,
    /// `ui/sudden` when it starts. Taken once.
    pub fn take_round_cue(&mut self) -> Option<&'static str> {
        self.round_cue.take()
    }

    /// Announce a new act (#695) with a banner and the warning sting. Nothing on the first
    /// sight of a match, and sudden death has its own banner.
    fn watch_act(&mut self, act: u8, time: f32) {
        let was = self.act_seen.replace(act);
        if was.is_none_or(|w| w == act || w == 0) {
            return;
        }
        let text = match act {
            2 => "ACT II - THE FIGHT",
            3 => "ACT III - ENDGAME",
            _ => return,
        };
        self.round_banner = Some((text.to_string(), time + 3.5, false));
        self.round_cue = Some("ui/warning");
    }

    /// Notice the round clock crossing a warning (#647): 5 minutes and 1 minute left, the
    /// time running out, and sudden death starting. Nothing on the first sight of a
    /// match (a replay seek, a join), only on a change.
    fn watch_round(&mut self, now: Option<RoundClock>, time: f32) {
        let was = std::mem::replace(&mut self.round_seen, now);
        let (Some(was), Some(now)) = (was, now) else {
            return;
        };
        let crossed = |at: f32| matches!((was, now), (RoundClock::Seconds(a), RoundClock::Seconds(b)) if a > at && b <= at);
        let warn = if crossed(300.0) {
            Some("5 minutes to sudden death")
        } else if crossed(60.0) {
            Some("1 minute to sudden death")
        } else if matches!(was, RoundClock::Seconds(_)) && now == RoundClock::Next {
            Some("Time's up: sudden death after this turn")
        } else if matches!(was, RoundClock::Turns(t) if t > 1)
            && matches!(now, RoundClock::Turns(1))
        {
            Some("Sudden death after this turn")
        } else {
            None
        };
        if let Some(text) = warn {
            self.round_banner = Some((text.to_string(), time + 3.5, false));
            self.round_cue = Some("ui/warning");
        }
        if now == RoundClock::On && was != RoundClock::On {
            self.round_banner = Some(("SUDDEN DEATH".to_string(), time + 4.0, true));
            self.round_cue = Some("ui/sudden");
        }
    }

    /// React to this frame's sim events: damage numbers, hurt worms' plates (#249), event
    /// text and the kill feed (#252). `weapon_name` names a weapon for crate pickups.
    pub fn on_events(
        &mut self,
        events: &[tt_proto::SimEvent],
        cur: &SceneSnapshot,
        time: f32,
        weapon_name: &dyn Fn(tt_proto::WeaponId) -> String,
    ) {
        use tt_proto::{CrateContents, SimEvent};
        self.floaters.retain(|f| time - f.born < FLOAT_SECONDS);
        self.hurt_at.retain(|(_, t)| time - *t < HURT_PLATE_SECONDS);
        self.kills.retain(|(_, _, t)| time - *t < KILL_FEED_SECONDS);
        // A charged shot leaves its mark on the power bar (#491).
        let fired = events.iter().any(|e| matches!(e, SimEvent::Fired { .. }));
        if let (true, Some(c), Some(name)) = (fired, self.charge_seen, cur.turn.weapon.clone()) {
            let team = cur.turn.team;
            self.last_charge
                .retain(|(t, n, _)| !(*t == team && *n == name));
            self.last_charge.push((team, name, c));
        }
        self.charge_seen = cur.turn.charge;
        // A collapse sudden death (#711) says so each turn it climbs.
        if events
            .iter()
            .any(|e| matches!(e, SimEvent::Crumbled { .. }))
            && !self
                .round_banner
                .as_ref()
                .is_some_and(|b| b.2 && time < b.1)
        {
            self.round_banner = Some(("The ground crumbles".to_string(), time + 3.0, false));
        }
        // The tally (#567): damage taken while the shot played out shows when the count
        // starts, one number a mole.
        let hold = tally_held(cur);
        if !hold {
            for (worm, amount) in std::mem::take(&mut self.pending_damage) {
                self.on_damage(worm, amount, cur, time);
            }
        }
        for e in events {
            let (worm, text, color) = match e {
                SimEvent::Damaged { worm, amount, .. } if hold => {
                    match self.pending_damage.iter_mut().find(|(w, _)| w == worm) {
                        Some(p) => p.1 += u32::from(*amount),
                        None => self.pending_damage.push((*worm, u32::from(*amount))),
                    }
                    continue;
                }
                SimEvent::Damaged { worm, amount, .. } => {
                    self.on_damage(*worm, u32::from(*amount), cur, time);
                    continue;
                }
                SimEvent::CrateCollected { worm, contents, .. } => match contents {
                    CrateContents::Weapon(w) => (*worm, format!("+{}", weapon_name(*w)), WHITE),
                    CrateContents::Health(hp) => (*worm, format!("+{hp}"), HEAL),
                    CrateContents::Trap => (*worm, "Trap!".to_owned(), [1.0, 0.35, 0.3, 1.0]),
                    CrateContents::Utility(b) => (
                        *worm,
                        format!(
                            "+{}",
                            tt_render::scene::boon_label(*b).trim_start_matches('+')
                        ),
                        [0.75, 0.95, 1.0, 1.0],
                    ),
                    CrateContents::Fuel => (*worm, "+Fuel".to_owned(), [1.0, 0.85, 0.4, 1.0]),
                    CrateContents::Salvage(_, n) => (*worm, format!("+{n} materials"), SALVAGE),
                    CrateContents::Donor(_) => {
                        (*worm, "+Donor card".to_owned(), [0.82, 0.68, 1.0, 1.0])
                    }
                },
                // Salvage picked up (ADR 0005); the Craft tab names the kinds (#609).
                SimEvent::SalvageCollected { worm, count, .. } => (
                    *worm,
                    format!("+{count} material{}", if *count == 1 { "" } else { "s" }),
                    SALVAGE,
                ),
                // A craft shows over the turn's mole.
                SimEvent::Crafted { .. } => match &cur.active {
                    Some(a) => (a.worm, "Crafted!".to_owned(), SALVAGE),
                    None => continue,
                },
                SimEvent::Healed { worm, amount } if *amount > 0 => {
                    (*worm, format!("+{amount}"), HEAL)
                }
                // Leaders (#715).
                SimEvent::LeaderDealt { .. } => {
                    // One reveal per deal (a rematch deals again).
                    if self.leaders_at.is_none_or(|at| time - at > LEADER_REVEAL_S) {
                        self.leaders_at = Some(time);
                    }
                    continue;
                }
                SimEvent::Revived { worm, .. } => (*worm, "Revived!".to_owned(), HEAL),
                SimEvent::Rallied { percent, .. } => match &cur.active {
                    Some(a) => (
                        a.worm,
                        if *percent >= 200 {
                            "Double damage!".to_owned()
                        } else {
                            format!("War cry! x{}", f32::from(*percent) / 100.0)
                        },
                        [1.0, 0.78, 0.3, 1.0],
                    ),
                    None => continue,
                },
                SimEvent::Buffed { laser, .. } => match &cur.active {
                    Some(a) => (
                        a.worm,
                        if *laser {
                            "Laser sight!"
                        } else {
                            "Quick feet!"
                        }
                        .to_owned(),
                        [1.0, 0.78, 0.3, 1.0],
                    ),
                    None => continue,
                },
                SimEvent::Poisoned { worm, .. } => {
                    (*worm, "Poisoned".to_owned(), [0.75, 0.55, 1.0, 1.0])
                }
                SimEvent::Shielded { worm, turns } => (
                    *worm,
                    match turns {
                        0 => "Shield down".to_owned(),
                        _ => "Shielded".to_owned(),
                    },
                    [0.75, 0.95, 1.0, 1.0],
                ),
                SimEvent::Frozen { worm, turns } => (
                    *worm,
                    match turns {
                        1 => "Frozen 1 turn".to_owned(),
                        n => format!("Frozen {n} turns"),
                    },
                    [0.6, 0.9, 1.0, 1.0],
                ),
                SimEvent::MineDud { pos, .. } => {
                    // Presentation only: Q32.32 to f32 for drawing.
                    let f = tt_render::scene::to_f32;
                    let at = Vec2::new(f(pos.x), f(pos.y) - 6.0);
                    self.tag_text(at, "dud".to_owned(), [0.82, 0.8, 0.76, 1.0], time);
                    continue;
                }
                SimEvent::Died { worm, source } => {
                    let line = kill_line(cur, *worm, source);
                    let palette = cur
                        .worms
                        .iter()
                        .find(|w| w.id == *worm)
                        .map_or(0, |w| w.palette);
                    self.kills.push((line, palette, time));
                    if self.kills.len() > 4 {
                        self.kills.remove(0);
                    }
                    continue;
                }
                _ => continue,
            };
            if let Some(w) = cur.worms.iter().find(|w| w.id == worm) {
                self.float_text(Some(worm), w.pos, text, color, time);
            }
        }
    }

    /// A damage number, merged with one on the same worm from the last 0.3 s.
    fn on_damage(&mut self, worm: tt_proto::WormId, amount: u32, cur: &SceneSnapshot, time: f32) {
        if amount == 0 {
            return;
        }
        match self.hurt_at.iter_mut().find(|(w, _)| *w == worm) {
            Some(h) => h.1 = time,
            None => self.hurt_at.push((worm, time)),
        }
        let merging = self
            .floaters
            .iter_mut()
            .find(|f| f.worm == Some(worm) && f.damage.is_some() && time - f.born < MERGE_SECONDS);
        if let Some(f) = merging {
            let d = f.damage.unwrap_or(0) + amount;
            f.damage = Some(d);
            f.text = format!("-{d}");
            return;
        }
        let Some(w) = cur.worms.iter().find(|w| w.id == worm) else {
            return;
        };
        let slot = self.slot_for(Some(worm), time);
        self.floaters.push(Floater {
            worm: Some(worm),
            at: w.pos,
            text: format!("-{amount}"),
            color: team_color(w.palette, 1.0, self.graphics),
            born: time,
            damage: Some(amount),
            slot,
            tag: false,
        });
    }

    /// Kill feed lines showing now, oldest first.
    pub fn kill_feed(&self, time: f32) -> impl Iterator<Item = &str> {
        self.kills
            .iter()
            .filter(move |(_, _, t)| time - *t < KILL_FEED_SECONDS)
            .map(|(l, _, _)| l.as_str())
    }

    /// Floating text alive now: `(text, age seconds)`.
    pub fn floating(&self, time: f32) -> impl Iterator<Item = (&str, f32)> {
        self.floaters
            .iter()
            .filter(move |f| time - f.born < FLOAT_SECONDS)
            .map(move |f| (f.text.as_str(), time - f.born))
    }

    /// The turn banner's text, while it shows.
    pub fn turn_banner(&self, time: f32) -> Option<&str> {
        self.turn_banner
            .as_ref()
            .filter(|(_, _, until)| time < *until)
            .map(|(_, t, _)| t.as_str())
    }

    /// Lay out this frame's HUD.
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        &mut self,
        batch: &mut HudBatch,
        prev: &SceneSnapshot,
        cur: &SceneSnapshot,
        alpha: f32,
        camera: &Camera,
        aim_deg: Option<f32>,
        time: f32,
        dt: f32,
        style: HudStyle,
    ) {
        self.graphics = style.graphics;
        batch.clear();
        // Weather haze first, so every HUD element stays on top and legible.
        if let Some((c, a)) = cur.env_haze {
            batch.rect(Vec2::ZERO, camera.viewport, [c[0], c[1], c[2], a]);
        }
        let vp = camera.viewport;
        let u = (vp.y / 1080.0).max(0.5) * style.scale; // 1 unit = 1 px at 1080p
                                                        // §11.4: never under 14 px, whatever the window (#160).
        let text = (18.0 * u).max(MIN_TEXT);
        let small = (14.0 * u).max(MIN_TEXT);

        // --- Team bar ---
        if self.shown_health.len() != cur.teams.len() {
            self.shown_health = cur.teams.iter().map(|t| t.health).collect();
            self.max_health = self.shown_health.clone();
        }
        let bar_w = 220.0 * u;
        let row_h = 22.0 * u;
        let y0 = 12.0 * u;
        // More than four teams: two columns, so the bar stays short (#161).
        let n_teams = cur.teams.len();
        let per_col = if n_teams > 4 {
            n_teams.div_ceil(2)
        } else {
            n_teams.max(1)
        };
        let col_dx = bar_w + 200.0 * u;
        let bar_bottom = y0 + per_col as f32 * (row_h + 4.0 * u);
        let max_all = self.max_health.iter().cloned().fold(1.0, f32::max);
        if self.team_ghost.len() != cur.teams.len() {
            self.team_ghost = cur.teams.iter().map(|t| t.health).collect();
            self.team_hit_at = vec![f32::NEG_INFINITY; cur.teams.len()];
            self.team_lit = cur
                .teams
                .iter()
                .map(|t| f32::from(u8::from(cur.turn.team == Some(t.palette))))
                .collect();
        }
        for (i, t) in cur.teams.iter().enumerate() {
            self.max_health[i] = self.max_health[i].max(t.health);
            let shown = &mut self.shown_health[i];
            let k = (dt * 3.0).clamp(0.0, 1.0);
            if t.health < *shown - 0.5 && self.team_ghost[i] <= *shown + 0.5 {
                self.team_hit_at[i] = time;
            }
            // The fill counts down once the shot has played out (#567); the ghost holds,
            // then drains after it (#579).
            if t.health < *shown {
                if !tally_held(cur) {
                    let gap = *shown - t.health;
                    *shown =
                        (*shown - (TALLY_HP_S + TALLY_GAP_S * gap) * dt.max(0.0)).max(t.health);
                }
            } else {
                *shown += (t.health - *shown) * k;
                if (t.health - *shown).abs() < 0.5 {
                    *shown = t.health;
                }
            }
            let ghost = &mut self.team_ghost[i];
            if *ghost < *shown {
                *ghost = *shown;
            } else if time - self.team_hit_at[i] > GHOST_HOLD_S {
                *ghost = (*ghost - max_all * GHOST_DRAIN * dt.max(0.0)).max(*shown);
            }
            let playing = cur.turn.team == Some(t.palette);
            let lit = &mut self.team_lit[i];
            *lit = (*lit + if playing { dt } else { -dt } * 6.0).clamp(0.0, 1.0);
            let lit = *lit;
            let (col, row) = (i / per_col, i % per_col);
            let x0 = vp.x / 2.0 - bar_w / 2.0
                + if n_teams > 4 {
                    (col as f32 - 0.5) * col_dx
                } else {
                    0.0
                };
            let y = y0 + row as f32 * (row_h + 4.0 * u);
            let a = if t.alive { 1.0 } else { 0.35 };
            let tc = team_color(t.palette, a, style.graphics);
            let name = team_label(cur, t.palette);
            let name_w = HudBatch::text_width(&name, small);
            // A plate behind the badge, name, bar and health, so the bar reads over bright
            // cloud (#267); the playing team's is outlined in gold and slides out a touch.
            let nudge = 6.0 * u * ease_out_back(lit);
            // The leader's card (#715) sits left of the name.
            let lead_w = if t.leader.is_some() { 24.0 * u } else { 0.0 };
            let plate_min = Vec2::new(x0 - name_w - 58.0 * u - lead_w - nudge, y - 1.0 * u);
            let plate_size = Vec2::new(
                name_w
                    + 58.0 * u
                    + lead_w
                    + bar_w
                    + 64.0 * u
                    + nudge
                    + if t.salvage > 0 { 56.0 * u } else { 0.0 },
                row_h + 2.0 * u,
            );
            if lit > 0.0 {
                let breathe = 0.75 + 0.25 * (time * 3.0).sin();
                let g = 2.0 * u;
                batch.panel(
                    plate_min - Vec2::splat(g),
                    plate_size + Vec2::splat(2.0 * g),
                    [ACTIVE[0], ACTIVE[1], ACTIVE[2], 0.9 * lit * breathe],
                );
            }
            let hit = (1.0 - (time - self.team_hit_at[i]) / 0.35).clamp(0.0, 1.0);
            batch.panel(
                plate_min,
                plate_size,
                mix(
                    [PLATE[0], PLATE[1], PLATE[2], 0.62 + 0.2 * lit],
                    [0.55, 0.12, 0.08, 0.85],
                    hit * 0.6,
                ),
            );
            if lit > 0.0 {
                batch.icon(
                    "hud/chevron",
                    Vec2::new(plate_min.x + 9.0 * u, y + row_h / 2.0),
                    Vec2::new(9.0 * u, 13.0 * u),
                    false,
                    [ACTIVE[0], ACTIVE[1], ACTIVE[2], lit],
                );
            }
            batch.text(
                &name,
                Vec2::new(x0 - name_w - 36.0 * u, y + 4.0 * u),
                small,
                mix([0.85, 0.83, 0.78, a], [1.0, 0.95, 0.8, a], lit),
            );
            if let Some(l) = &t.leader {
                // Greyed once the leader falls: its passive is gone.
                let c = if l.alive && t.alive {
                    [1.0, 1.0, 1.0, a]
                } else {
                    [0.45, 0.45, 0.45, 0.6]
                };
                batch.icon(
                    &l.icon,
                    Vec2::new(x0 - name_w - 48.0 * u, y + row_h / 2.0),
                    Vec2::splat(row_h * 1.05),
                    false,
                    c,
                );
            }
            // The glyph on a dark badge, ringed in the team's colour.
            let badge = Vec2::new(x0 - 14.0 * u, y + row_h / 2.0);
            batch.icon(
                "hud/disc",
                badge,
                Vec2::splat(row_h * 1.05),
                false,
                [0.05, 0.04, 0.03, 0.9 * a],
            );
            batch.icon("hud/ring", badge, Vec2::splat(row_h * 1.05), false, tc);
            batch.icon(
                &format!("glyph/{}", t.palette % 8),
                badge,
                Vec2::splat(row_h * 0.7),
                false,
                tc,
            );
            batch.rect(Vec2::new(x0, y), Vec2::new(bar_w, row_h), PANEL);
            let inner = Vec2::new(x0 + 2.0 * u, y + 2.0 * u);
            let full = Vec2::new(bar_w - 4.0 * u, row_h - 4.0 * u);
            let frac = (*shown / max_all).clamp(0.0, 1.0);
            let gfrac = (*ghost / max_all).clamp(0.0, 1.0);
            if gfrac > frac {
                batch.rect(
                    Vec2::new(inner.x + full.x * frac, inner.y),
                    Vec2::new(full.x * (gfrac - frac), full.y),
                    [1.0, 0.96, 0.88, 0.85 * a],
                );
            }
            batch.rect(inner, Vec2::new(full.x * frac, full.y), tc);
            // A sheen along the top third, and a darker foot: a lit, rounded bar.
            batch.rect(
                inner,
                Vec2::new(full.x * frac, full.y * 0.32),
                [1.0, 1.0, 1.0, 0.22 * a],
            );
            batch.rect(
                Vec2::new(inner.x, inner.y + full.y * 0.75),
                Vec2::new(full.x * frac, full.y * 0.25),
                [0.0, 0.0, 0.0, 0.18 * a],
            );
            let hp = format!("{}", t.health.round() as i32);
            batch.text(
                &hp,
                Vec2::new(x0 + bar_w + 10.0 * u, y + 4.0 * u),
                small,
                mix([1.0, 1.0, 1.0, a], [1.0, 0.45, 0.35, a], hit),
            );
            // Its crafting materials (#693), so a hoard shows.
            if t.salvage > 0 {
                let hp_w = HudBatch::text_width("0000", small);
                let at = Vec2::new(x0 + bar_w + 14.0 * u + hp_w, y + row_h / 2.0);
                batch.icon(
                    "salvage/crystal",
                    at,
                    Vec2::splat(row_h * 0.95),
                    false,
                    [1.0, 1.0, 1.0, a],
                );
                batch.text(
                    &t.salvage.to_string(),
                    Vec2::new(at.x + row_h * 0.55, y + 4.0 * u),
                    small,
                    [0.95, 0.88, 0.62, a],
                );
            }
        }

        // --- Nameplates ---
        // Hidden while something flies; a charge sitting on the ground doesn't count.
        let flying = cur.projectiles.iter().any(|p| !p.waiting);
        // Fade by the worm's on-screen size, not a zoom constant (#260): plates show fully
        // once the sprite (about 4.8 radii tall) is 16 px, and are gone below 9 px.
        let worm_px = cur.worm_radius.max(1.0) * 4.8 * camera.zoom;
        let fade = ((worm_px - 9.0) / 7.0).clamp(0.0, 1.0);
        let step = dt.max(0.0) / PLATE_FADE_S;
        self.plates_hidden = if flying {
            (self.plates_hidden + step).min(1.0)
        } else {
            (self.plates_hidden - step).max(0.0)
        };
        let recently_hurt = |id: tt_proto::WormId| {
            self.hurt_at
                .iter()
                .any(|(w, t)| *w == id && time - *t < HURT_PLATE_SECONDS)
        };
        // Health bars follow every living mole each frame, shown or not (#572), and tally
        // down once the shot has played out (#567).
        self.bars
            .retain(|(id, _)| cur.worms.iter().any(|w| w.id == *id));
        let hold = tally_held(cur);
        for w in &cur.worms {
            if w.mode == tt_sim::worm::MovementMode::Dead {
                continue;
            }
            match self.bars.iter_mut().find(|(id, _)| *id == w.id) {
                Some((_, b)) => self.tally_ticks += b.update(w.health, hold, time, dt),
                None => self.bars.push((w.id, HealthBar::new(w.health))),
            }
        }
        let show_bar = style.health != crate::input::HealthDisplay::Number;
        let show_num = style.health != crate::input::HealthDisplay::Bar;
        if fade > 0.0 {
            // Placed plates (min, max), so clustered worms' plates stack instead of overdrawing.
            let mut placed: Vec<(Vec2, Vec2)> = Vec::new();
            // The turn dial and the round clock under it (#685) hold the top right corner:
            // a plate pinned to the screen's edge there stacks below them, never under.
            {
                let dial_r = 38.0 * u;
                let dcx = vp.x - 20.0 * u - dial_r;
                let w = small * 1.1 + 6.0 * u + HudBatch::text_width("Sudden death", small);
                let left = (vp.x - 20.0 * u - 2.0 * dial_r).min(dcx - w / 2.0 - 8.0 * u);
                let mut bottom = 12.0 * u + 2.0 * dial_r + 10.0 * u;
                if cur.turn.round.is_some() {
                    bottom += 2.0 * small + 16.0 * u;
                }
                placed.push((Vec2::new(left - 4.0 * u, 0.0), Vec2::new(vp.x, bottom)));
            }
            for (i, w) in cur.worms.iter().enumerate() {
                // While things fly only the plates of worms just hurt stay up (#249); the
                // rest fade out and back in (#409).
                let fade = if recently_hurt(w.id) {
                    fade
                } else {
                    fade * (1.0 - self.plates_hidden)
                };
                if w.mode == tt_sim::worm::MovementMode::Dead || fade <= 0.0 {
                    continue;
                }
                let before = prev
                    .worms
                    .iter()
                    .find(|p| p.id == w.id)
                    .map_or(w.pos, |p| p.pos);
                let pos = before.lerp(w.pos, alpha);
                // Above the sprite's head (sprite top ≈ 3.8 radii above the disk centre) and
                // the world team marker drawn there.
                let marker = tt_render::scene::MARKER_PX;
                let mut head = camera.world_to_screen(
                    pos - Vec2::new(
                        0.0,
                        cur.worm_radius * 3.8 + marker * 1.5 + cur.hat_lift_of(w.palette),
                    ),
                ) - Vec2::new(0.0, small * 1.2);
                let c = team_color(w.palette, fade, style.graphics);
                let bar = self
                    .bars
                    .iter()
                    .find(|(id, _)| *id == w.id)
                    .map_or(HealthBar::new(w.health), |(_, b)| *b);
                // A doomed mole that has counted down to nothing wears a skull (#567).
                let skull = w.doomed && !bar.tallying(w.health);
                let hp = if skull {
                    String::new()
                } else {
                    format!("{}", bar.shown.ceil() as i32)
                };
                let label = worm_label(cur, i);
                let name = label.as_str();
                // The plate's box: glyph + name on top, health below: a bar in the team's
                // colour, the number beside it, or both (#572).
                let nw = HudBatch::text_width(name, small);
                let gap = small * 0.35;
                let num_w = if skull {
                    small
                } else if show_num {
                    HudBatch::text_width(&hp, small)
                } else {
                    0.0
                };
                let bar_w = if show_bar {
                    (small * 4.0).max(nw + small - if show_num { gap + num_w } else { 0.0 })
                } else {
                    0.0
                };
                let row_w = bar_w + num_w + if show_bar && show_num { gap } else { 0.0 };
                let half_w = (nw / 2.0 + small)
                    .max(small * 1.5)
                    .max(row_w / 2.0 + small * 0.4);
                let plate = |h: Vec2| {
                    (
                        Vec2::new(h.x - half_w, h.y - small * 1.6),
                        Vec2::new(h.x + half_w, h.y + small * 1.0),
                    )
                };
                let hits = |r: (Vec2, Vec2), q: &(Vec2, Vec2)| {
                    r.0.x < q.1.x && q.0.x < r.1.x && r.0.y < q.1.y && q.0.y < r.1.y
                };
                // Kept inside the screen (#636): a mole at the edge has its whole plate,
                // sliding in from where it would be cut off.
                let edge = 4.0 * u;
                head.x = head
                    .x
                    .clamp(half_w + edge, (vp.x - half_w - edge).max(half_w + edge));
                head.y = head.y.max(small * 1.6 + edge);
                for _ in 0..12 {
                    let r = plate(head);
                    match placed.iter().find(|q| hits(r, q)) {
                        Some(q) => {
                            let up = r.1.y - q.0.y + 2.0 * u;
                            // No room above (the top of the screen): stack below instead,
                            // so a plate never slides back off the edge it was kept in.
                            // Nor up into another plate or the dial's corner (#685): there
                            // it would bounce between the two and end up under one.
                            let lifted = plate(Vec2::new(head.x, head.y - up));
                            if r.0.y - up < edge || placed.iter().any(|p| hits(lifted, p)) {
                                head.y += q.1.y - r.0.y + 2.0 * u;
                            } else {
                                head.y -= up;
                            }
                        }
                        None => break,
                    }
                }
                let r = plate(head);
                // Never over the team bar.
                if r.0.y < bar_bottom && r.1.x > vp.x / 2.0 - col_dx && r.0.x < vp.x / 2.0 + col_dx
                {
                    continue;
                }
                placed.push(r);
                // A backing plate, so names read on any theme (§11.4, #259).
                batch.panel(
                    r.0 - Vec2::splat(2.0 * u),
                    r.1 - r.0 + Vec2::splat(4.0 * u),
                    [PLATE[0], PLATE[1], PLATE[2], PLATE[3] * fade],
                );
                let hc = plate_text(w.palette, fade, style.graphics);
                if show_bar {
                    let bh = (small * 0.62).max(7.0).round();
                    let x0 = head.x - row_w / 2.0;
                    let top = head.y + small * 0.05 - bh / 2.0;
                    health_bar(
                        batch,
                        Vec2::new(x0, top),
                        Vec2::new(bar_w, bh),
                        bar.shown,
                        &bar,
                        c,
                        fade,
                        time,
                    );
                    if skull {
                        skull_icon(
                            batch,
                            Vec2::new(x0 + bar_w + gap + small * 0.5, head.y),
                            small,
                            fade,
                            time,
                        );
                    } else if show_num {
                        batch.text(
                            &hp,
                            Vec2::new(x0 + bar_w + gap, head.y - small * 0.45),
                            small,
                            hc,
                        );
                    }
                } else if skull {
                    skull_icon(batch, Vec2::new(head.x, head.y), small, fade, time);
                } else {
                    batch.text_centered(&hp, head.x, head.y - small * 0.2, small, hc);
                }
                batch.text(
                    name,
                    Vec2::new(head.x - nw / 2.0 + small * 0.5, head.y - small * 1.5),
                    small,
                    [1.0, 1.0, 1.0, fade],
                );
                batch.icon(
                    &format!("glyph/{}", w.palette % 8),
                    Vec2::new(head.x - nw / 2.0 - small * 0.3, head.y - small),
                    Vec2::splat(small * 0.95),
                    false,
                    c,
                );
                // A leader (#715) wears a crown on its plate, glinting now and then.
                if w.leader {
                    let glint =
                        1.0 + 4.0 * ((time * 1.3 + w.id.0.index as f32).sin() - 0.92).max(0.0);
                    batch.icon(
                        "leader/crown",
                        Vec2::new(head.x, r.0.y - small * 0.3),
                        Vec2::splat(small * 1.2),
                        false,
                        [glint, glint, glint, fade],
                    );
                }
            }
        }

        // --- Wind (#579): lit segments either side of the centre, coloured by strength,
        // with chevrons streaming the way it blows ---
        let ww = 300.0 * u;
        let wh = 16.0 * u;
        let wc = Vec2::new(vp.x / 2.0, vp.y - 34.0 * u);
        let range = cur.wind_range.max(1e-3);
        let shown = self.wind_shown.get_or_insert(cur.wind);
        *shown += (cur.wind - *shown) * (dt.max(0.0) * 5.0).min(1.0);
        let wind = *shown;
        let mag = (wind.abs() / range).clamp(0.0, 1.0);
        let right = wind >= 0.0;
        batch.panel(
            wc - Vec2::new(ww / 2.0 + 8.0 * u, wh / 2.0 + 6.0 * u),
            Vec2::new(ww + 16.0 * u, wh + 12.0 * u),
            [PLATE[0], PLATE[1], PLATE[2], 0.72],
        );
        let seg_w = ww / 2.0 / WIND_SEGS as f32;
        let calm: Rgba = [0.55, 0.8, 1.0, 1.0];
        let strong: Rgba = [0.95, 0.6, 0.15, 1.0];
        let gale: Rgba = [0.95, 0.25, 0.2, 1.0];
        for k in 0..WIND_SEGS {
            let f = (k as f32 + 1.0) / WIND_SEGS as f32;
            let tone = if f > 0.85 {
                gale
            } else if f > 0.6 {
                mix(strong, gale, (f - 0.6) / 0.25)
            } else {
                mix(calm, strong, (f - 0.3).max(0.0) / 0.3)
            };
            // How lit this segment is: the last one partly, so the gauge moves smoothly.
            let fill = ((mag * WIND_SEGS as f32) - k as f32).clamp(0.0, 1.0);
            for side in [-1.0f32, 1.0] {
                let x = if side > 0.0 {
                    wc.x + k as f32 * seg_w + 1.5 * u
                } else {
                    wc.x - (k as f32 + 1.0) * seg_w + 1.5 * u
                };
                let on = (side > 0.0) == right;
                let min = Vec2::new(x, wc.y - wh / 2.0);
                let size = Vec2::new(seg_w - 3.0 * u, wh);
                batch.rect(min, size, [1.0, 1.0, 1.0, 0.07]);
                if on && fill > 0.0 {
                    // The last lit segment fills by width, from the centre out.
                    let w = size.x * fill;
                    let min = if right {
                        min
                    } else {
                        Vec2::new(min.x + size.x - w, min.y)
                    };
                    batch.rect(min, Vec2::new(w, size.y), tone);
                    batch.rect(min, Vec2::new(w, size.y * 0.35), [1.0, 1.0, 1.0, 0.2]);
                }
            }
        }
        // Chevrons stream through the lit part, faster in a stronger wind.
        self.wind_phase = (self.wind_phase + dt.max(0.0) * (0.4 + 1.6 * mag)).fract();
        let lit_len = ww / 2.0 * mag;
        if lit_len > 12.0 * u {
            let n = 3;
            for c in 0..n {
                let t = (self.wind_phase + c as f32 / n as f32).fract();
                let d = t * lit_len;
                let x = if right { wc.x + d } else { wc.x - d };
                let fade = (t * 4.0).min(1.0) * ((1.0 - t) * 4.0).min(1.0);
                batch.icon(
                    "hud/chevron",
                    Vec2::new(x, wc.y),
                    Vec2::new(8.0 * u, 12.0 * u),
                    !right,
                    [0.08, 0.06, 0.05, 0.55 * fade],
                );
            }
        }
        batch.rect(
            Vec2::new(wc.x - u, wc.y - wh / 2.0 - 4.0 * u),
            Vec2::new(2.0 * u, wh + 8.0 * u),
            CREAM,
        );
        batch.text_centered(
            &wind_label(cur.wind),
            wc.x,
            wc.y - wh / 2.0 - small - 10.0 * u,
            small,
            CREAM,
        );

        // --- Turn timer (#579): a dial whose ring of pips empties as the clock runs ---
        let dial_r = 38.0 * u;
        let dc = Vec2::new(vp.x - 20.0 * u - dial_r, 12.0 * u + dial_r);
        let counting = cur
            .turn
            .seconds_left
            .map(|s| (s, false))
            .or(cur.turn.retreat_left.map(|r| (r, true)));
        let key = cur.turn.team.zip(counting.map(|c| c.1));
        if let Some((v, _)) = counting {
            if self.dial.0 != key || v > self.dial.1 {
                self.dial = (key, v.max(1.0));
            }
        } else {
            self.dial.0 = None;
        }
        if let Some((v, retreat)) = counting {
            let urgent = !retreat && v < 5.0;
            let pulse = if urgent {
                0.5 + 0.5 * (time * 8.0).sin().abs()
            } else {
                0.0
            };
            let r = dial_r * (1.0 + 0.06 * pulse);
            batch.icon(
                "hud/disc",
                dc,
                Vec2::splat(r * 2.0),
                false,
                [PLATE[0], PLATE[1], PLATE[2], 0.88],
            );
            let rim = if retreat {
                ACTIVE
            } else if urgent {
                mix([0.75, 0.2, 0.15, 1.0], [1.0, 0.35, 0.25, 1.0], pulse)
            } else {
                [0.85, 0.68, 0.38, 1.0]
            };
            batch.icon("hud/ring", dc, Vec2::splat(r * 2.0), false, rim);
            let frac = (v / self.dial.1).clamp(0.0, 1.0);
            let lit_col = if retreat {
                ACTIVE
            } else if urgent {
                [1.0, 0.3 + 0.2 * pulse, 0.25, 1.0]
            } else {
                mix(
                    [1.0, 0.62, 0.25, 1.0],
                    CREAM,
                    ((v - 5.0) / 10.0).clamp(0.0, 1.0),
                )
            };
            for k in 0..DIAL_PIPS {
                // Clockwise from the top; the pips run out anticlockwise, like a clock hand.
                let f = k as f32 / DIAL_PIPS as f32;
                let ang = f * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                let at = dc + Vec2::new(ang.cos(), ang.sin()) * (r - 9.0 * u);
                let lit = f < frac;
                batch.icon(
                    "hud/disc",
                    at,
                    Vec2::splat(if lit { 6.0 } else { 3.5 } * u),
                    false,
                    if lit { lit_col } else { [1.0, 1.0, 1.0, 0.14] },
                );
            }
            let n = v.ceil() as i32;
            let label = format!("{n}");
            let big = text * 1.3 * (1.0 + 0.1 * pulse);
            batch.text_centered(
                &label,
                dc.x,
                dc.y - big * 0.55,
                big,
                if urgent { lit_col } else { CREAM },
            );
            if retreat {
                let label = format!("RETREAT {n}");
                batch.text_centered(&label, dc.x, dc.y + r + 6.0 * u, small, ACTIVE);
            }
        }
        // Waiting on a shot (Flight, Settle): the dial, quiet, with a pip going round and
        // "..." where the clock was (#267).
        if counting.is_none() && cur.turn.waiting {
            batch.icon(
                "hud/disc",
                dc,
                Vec2::splat(dial_r * 2.0),
                false,
                [PLATE[0], PLATE[1], PLATE[2], 0.7],
            );
            batch.icon(
                "hud/ring",
                dc,
                Vec2::splat(dial_r * 2.0),
                false,
                [0.6, 0.55, 0.48, 0.8],
            );
            let ang = time * 4.0 - std::f32::consts::FRAC_PI_2;
            for tail in 0..5 {
                let a = ang - tail as f32 * 0.22;
                batch.icon(
                    "hud/disc",
                    dc + Vec2::new(a.cos(), a.sin()) * (dial_r - 8.0 * u),
                    Vec2::splat((4.5 - 0.6 * tail as f32) * u),
                    false,
                    [CREAM[0], CREAM[1], CREAM[2], 0.9 - 0.17 * tail as f32],
                );
            }
            let dots = ".".repeat(1 + (time * 3.0) as usize % 3);
            let label = format!("{dots:<3}");
            batch.text_centered(
                &label,
                dc.x,
                dc.y - text * 0.75,
                text * 1.2,
                [0.8, 0.8, 0.8, 1.0],
            );
        }

        // --- Round clock (#647): the match counting down to sudden death, under the dial ---
        self.watch_round(cur.turn.round, time);
        self.watch_act(cur.turn.act, time);
        if let Some(round) = cur.turn.round {
            let retreating = counting.is_some_and(|c| c.1);
            let y = dc.y + dial_r + 10.0 * u + if retreating { small + 6.0 * u } else { 0.0 };
            let (label, col, pulse) = match round {
                RoundClock::Seconds(s) => {
                    let n = s.ceil() as u32;
                    let label = format!("{}:{:02}", n / 60, n % 60);
                    let col = if s <= 30.0 {
                        [1.0, 0.38, 0.3, 1.0]
                    } else if s <= 120.0 {
                        [1.0, 0.72, 0.3, 1.0]
                    } else {
                        CREAM
                    };
                    (label, col, s <= 30.0)
                }
                RoundClock::Turns(1) => ("1 turn".to_string(), [1.0, 0.72, 0.3, 1.0], false),
                RoundClock::Turns(n) => (format!("{n} turns"), CREAM, false),
                RoundClock::Next => ("Next turn".to_string(), [1.0, 0.38, 0.3, 1.0], true),
                RoundClock::On => ("Sudden death".to_string(), [1.0, 0.38, 0.3, 1.0], false),
            };
            let glow = if pulse {
                0.5 + 0.5 * (time * 5.0).sin().abs()
            } else {
                0.0
            };
            // The act (#695) leads the label: "II  9:41".
            let label = match cur.turn.act {
                1 => format!("I   {label}"),
                2 => format!("II  {label}"),
                3 => format!("III  {label}"),
                _ => label,
            };
            let icon = small * 1.1;
            let w = icon + 6.0 * u + HudBatch::text_width(&label, small);
            let right = vp.x - 20.0 * u;
            let left = (right - w - 16.0 * u).min(dc.x - w / 2.0 - 8.0 * u);
            batch.panel(
                Vec2::new(left, y),
                Vec2::new(w + 16.0 * u, small + 10.0 * u),
                [PLATE[0], PLATE[1], PLATE[2], 0.82],
            );
            let col = mix(col, [1.0, 0.85, 0.8, 1.0], glow * 0.5);
            batch.icon(
                "hud/skull",
                Vec2::new(left + 8.0 * u + icon / 2.0, y + 5.0 * u + small / 2.0),
                Vec2::splat(icon),
                false,
                col,
            );
            batch.text(
                &label,
                Vec2::new(left + 8.0 * u + icon + 6.0 * u, y + 5.0 * u),
                small,
                col,
            );
        }

        // Where the aim panel's top is, eased with its slide: the kill feed stacks above it
        // (#705).
        let mut aim_top: Option<f32> = None;
        // --- Weapon / aim panel ---
        // Nothing picked yet: say how to pick, so Fire never silently does nothing (#251).
        if cur.turn.weapon.is_none() && cur.active.is_some_and(|a| a.can_act) && !self.others_turn {
            let x = 20.0 * u;
            let y = vp.y - 96.0 * u;
            // A plain hyphen: the HUD font has no em dash.
            let label = "No weapon - Tab: weapons, F1-F3: quick";
            let w = HudBatch::text_width(label, small);
            batch.panel(
                Vec2::new(x - 8.0 * u, y - 8.0 * u),
                Vec2::new(w + 16.0 * u, small + 16.0 * u),
                PANEL,
            );
            batch.text(label, Vec2::new(x, y), small, [1.0, 0.85, 0.3, 1.0]);
        }
        // A weapon picked up lights its panel for a moment (#586).
        if cur.turn.weapon != self.equipped.0 {
            self.equipped = (cur.turn.weapon.clone(), time);
        }
        let flash = (1.0 - (time - self.equipped.1) / EQUIP_FLASH_S).clamp(0.0, 1.0);
        // The panel slides in from the left as a weapon comes to hand and out when the
        // turn moves on (#579), easing like a pane.
        let has_weapon = cur.turn.weapon.is_some();
        let slide = self.panel_in.get_or_insert(f32::from(u8::from(has_weapon)));
        *slide = if has_weapon {
            (*slide + dt.max(0.0) / PANEL_IN_S).min(1.0)
        } else {
            (*slide - dt.max(0.0) / PANEL_OUT_S).max(0.0)
        };
        let slide = ease_out_back(*slide);
        if has_weapon {
            // Angle and power only mean something for angle-aimed and charged weapons; cursor
            // weapons aim with the target cursor instead.
            let aim = aim_deg
                .filter(|_| cur.active.is_some_and(|a| a.aiming))
                .or_else(|| {
                    let active = cur.active.filter(|a| a.aiming)?;
                    cur.worms
                        .iter()
                        .find(|w| w.id == active.worm)
                        .map(|w| w.aim_deg)
                });
            let can_act = cur.active.is_some_and(|a| a.can_act);
            let mut lines = self.weapon_lines(&cur.turn, aim, can_act);
            // Someone else's turn: what they hold, not how to use it (#411).
            if self.others_turn {
                lines.truncate(1);
            }
            // The settings read as chips in a row under the name; the rest as lines.
            let is_chip = |l: &str| {
                ["AIM ", "FUSE ", "ANGLE ", "BOUNCE ", "SHOTS LEFT "]
                    .iter()
                    .any(|p| l.starts_with(p))
            };
            let name = lines.first().cloned().unwrap_or_default();
            let chips: Vec<&String> = lines.iter().skip(1).filter(|l| is_chip(l)).collect();
            let rest: Vec<&String> = lines.iter().skip(1).filter(|l| !is_chip(l)).collect();
            let pad = 10.0 * u;
            let icon = 52.0 * u;
            let line_h = small + 6.0 * u;
            let chip_h = small + 8.0 * u;
            let chip_w = |l: &str| HudBatch::text_width(l, small) + 14.0 * u;
            let chips_w: f32 = chips.iter().map(|l| chip_w(l) + 6.0 * u).sum();
            let text_w = rest
                .iter()
                .map(|l| HudBatch::text_width(l, small))
                .fold(HudBatch::text_width(&name, text), f32::max)
                .max(chips_w)
                .max(150.0 * u);
            let bar_h = if cur.turn.charges { 16.0 * u } else { 0.0 };
            let body_h = text
                + 6.0 * u
                + if chips.is_empty() {
                    0.0
                } else {
                    chip_h + 6.0 * u
                }
                + rest.len() as f32 * line_h
                + bar_h;
            let size = Vec2::new(pad * 3.0 + icon + text_w, body_h.max(icon) + 2.0 * pad);
            // Bottom-anchored, and never past the window's bottom edge (#411); it hops a few
            // px as the weapon comes to hand (upward).
            let x = 12.0 * u - (1.0 - slide) * (size.x + 24.0 * u);
            let y = vp.y - 14.0 * u - size.y - 8.0 * u * flash * flash;
            let at = Vec2::new(x, y);
            aim_top = Some(vp.y - (14.0 * u + size.y) * slide);
            if flash > 0.0 {
                // A warm glow round it, fading.
                let g = (2.0 + 6.0 * flash) * u;
                batch.panel(
                    at - Vec2::splat(g),
                    size + Vec2::splat(2.0 * g),
                    [1.0, 0.78, 0.35, 0.55 * flash],
                );
            }
            // Near-opaque, like nameplates: it sits over snow and sky alike (#267).
            batch.panel(at, size, [PLATE[0], PLATE[1], PLATE[2], 0.84]);
            // The weapon's icon in a well.
            let well = at + Vec2::splat(pad);
            batch.panel(well, Vec2::splat(icon), [0.0, 0.0, 0.0, 0.35]);
            if let Some(id) = &cur.turn.weapon_id {
                let bob = 1.0 + 0.12 * flash;
                batch.icon(
                    &format!("weapons/{id}"),
                    well + Vec2::splat(icon / 2.0),
                    Vec2::splat(icon * 1.05 * bob),
                    false,
                    WHITE,
                );
            }
            let tx = well.x + icon + pad;
            let mut ty = well.y;
            // The name flashes gold, then settles to cream.
            batch.text(
                &name,
                Vec2::new(tx, ty),
                text,
                mix(CREAM, [1.0, 0.8, 0.35, 1.0], flash),
            );
            ty += text + 6.0 * u;
            // A chip whose value just stepped (fuse, bounce, girder angle; not the aim,
            // which moves all the time) flashes (#586). A new weapon starts them afresh.
            let fresh = self.equipped.1 == time;
            let mut seen = Vec::with_capacity(chips.len());
            for l in &chips {
                let label = l.split(' ').next().unwrap_or("").to_string();
                let before = self.chips_seen.iter().find(|c| c.0 == label);
                let at = match before {
                    Some((_, text, at)) if text == *l => *at,
                    Some(_) if !fresh && label != "AIM" => time,
                    _ => f32::NEG_INFINITY,
                };
                seen.push((label, (*l).clone(), at));
            }
            self.chips_seen = seen;
            if !chips.is_empty() {
                let mut cx = tx;
                for (l, (_, _, at)) in chips.iter().zip(&self.chips_seen) {
                    let w = chip_w(l);
                    let lit = (1.0 - (time - at) / CHIP_FLASH_S).clamp(0.0, 1.0);
                    let grow = Vec2::splat(3.0 * u * lit);
                    batch.panel(
                        Vec2::new(cx, ty) - grow,
                        Vec2::new(w, chip_h) + 2.0 * grow,
                        mix([0.95, 0.8, 0.5, 0.16], [1.0, 0.82, 0.4, 0.75], lit),
                    );
                    batch.text(
                        l,
                        Vec2::new(cx + 7.0 * u, ty + 4.0 * u),
                        small,
                        [0.98, 0.9, 0.72, 1.0],
                    );
                    cx += w + 6.0 * u;
                }
                ty += chip_h + 6.0 * u;
            }
            for l in &rest {
                let c = if l.starts_with("RETREAT") {
                    ACTIVE
                } else {
                    [0.85, 0.84, 0.8, 1.0]
                };
                batch.text(l, Vec2::new(tx, ty), small, c);
                ty += line_h;
            }
            if cur.turn.charges {
                let py = ty + 3.0 * u;
                let w = text_w;
                batch.rect(
                    Vec2::new(tx, py),
                    Vec2::new(w, 10.0 * u),
                    [1.0, 1.0, 1.0, 0.15],
                );
                if let Some(c) = cur.turn.charge {
                    let c = c.clamp(0.0, 1.0);
                    batch.rect(
                        Vec2::new(tx, py),
                        Vec2::new(w * c, 10.0 * u),
                        [1.0, 0.35 + 0.5 * (1.0 - c), 0.1, 1.0],
                    );
                }
                // The last shot's power with this weapon, a notch to aim the release at.
                if let Some(c) = self.last_charge(&cur.turn) {
                    batch.rect(
                        Vec2::new(tx + w * c - 1.5 * u, py - 3.0 * u),
                        Vec2::new(3.0 * u, 16.0 * u),
                        [1.0, 1.0, 1.0, 0.9],
                    );
                }
            }
        }

        // --- Fuel gauges: under the vehicle the active worm rides, if it burns fuel (#271),
        // and under a worm with a jetpack lit (#341) ---
        let rider = cur.active.map(|a| a.worm);
        let mut gauge: Option<(Vec2, f32)> = None;
        if let Some(v) = cur
            .vehicles
            .iter()
            .find(|v| v.rider.is_some() && v.rider == rider && v.fuel_max > 0.0)
        {
            let before = prev
                .vehicles
                .iter()
                .find(|q| q.id == v.id)
                .map_or(v.pos, |q| q.pos);
            let at = camera.world_to_screen(before.lerp(v.pos, alpha) + Vec2::new(0.0, v.radius))
                + Vec2::new(0.0, 8.0 * u);
            gauge = Some((at, (v.fuel / v.fuel_max).clamp(0.0, 1.0)));
        }
        if let (Some(frac), Some(w)) = (
            cur.turn.jet_fuel,
            rider.and_then(|r| cur.worms.iter().find(|w| w.id == r)),
        ) {
            let before = prev
                .worms
                .iter()
                .find(|p| p.id == w.id)
                .map_or(w.pos, |p| p.pos);
            let at = camera
                .world_to_screen(before.lerp(w.pos, alpha) + Vec2::new(0.0, cur.worm_radius))
                + Vec2::new(0.0, 10.0 * u);
            gauge = Some((at, frac));
        }
        if let Some((at, frac)) = gauge {
            let (w, h) = (64.0 * u, 7.0 * u);
            let label = format!("FUEL {}%", (frac * 100.0).round() as i32);
            let lw = HudBatch::text_width(&label, small);
            let total = w + 8.0 * u + lw;
            let x = at.x - total / 2.0;
            batch.panel(
                Vec2::new(x - 6.0 * u, at.y - 4.0 * u),
                Vec2::new(total + 12.0 * u, small + 8.0 * u),
                PLATE,
            );
            let by = at.y + (small - h) / 2.0;
            batch.rect(Vec2::new(x, by), Vec2::new(w, h), [1.0, 1.0, 1.0, 0.18]);
            let col = if frac < 0.2 {
                [1.0, 0.3, 0.25, 1.0]
            } else if frac < 0.5 {
                [1.0, 0.75, 0.25, 1.0]
            } else {
                [0.45, 0.9, 0.45, 1.0]
            };
            batch.rect(Vec2::new(x, by), Vec2::new(w * frac, h), col);
            batch.text(&label, Vec2::new(x + w + 8.0 * u, at.y), small, CREAM);
        }

        // --- Fuse countdowns (#261): whole seconds above timed projectiles ---
        for p in &cur.projectiles {
            let Some(left) = p.fuse_left else {
                continue;
            };
            let before = prev
                .projectiles
                .iter()
                .find(|q| q.id == p.id)
                .map_or(p.pos, |q| q.pos);
            let at =
                camera.world_to_screen(before.lerp(p.pos, alpha)) - Vec2::new(0.0, small * 2.2);
            let label = format!("{}", left.ceil().max(1.0) as i32);
            let w = HudBatch::text_width(&label, small);
            batch.panel(
                at - Vec2::new(w / 2.0 + 4.0 * u, 2.0 * u),
                Vec2::new(w + 8.0 * u, small + 4.0 * u),
                PLATE,
            );
            let col = if left <= 1.0 {
                [1.0, 0.4, 0.3, 1.0]
            } else {
                WHITE
            };
            batch.text_centered(&label, at.x, at.y, small, col);
        }

        // --- Floating text (#249): rises and fades, on a dark outline for contrast ---
        for f in &self.floaters {
            let age = time - f.born;
            if !(0.0..FLOAT_SECONDS).contains(&age) {
                continue;
            }
            let at = f
                .worm
                .and_then(|id| {
                    let w = cur.worms.iter().find(|w| w.id == id)?;
                    let before = prev
                        .worms
                        .iter()
                        .find(|p| p.id == id)
                        .map_or(w.pos, |p| p.pos);
                    Some(before.lerp(w.pos, alpha))
                })
                .unwrap_or(f.at);
            let t = age / FLOAT_SECONDS;
            if f.tag {
                // A small plated tag just above the thing, rising a little and fading.
                let size = MIN_TEXT.max(15.0 * u);
                let rise = 1.0 - (1.0 - t).powi(3);
                let a = ((1.0 - t) / 0.3).clamp(0.0, 1.0) * (age / 0.1).min(1.0);
                let w = HudBatch::text_width(&f.text, size);
                let top = camera.world_to_screen(at)
                    - Vec2::new(w / 2.0, size + 10.0 * u + 12.0 * u * rise);
                batch.panel(
                    top - Vec2::new(5.0 * u, 3.0 * u),
                    Vec2::new(w + 10.0 * u, size + 6.0 * u),
                    [PLATE[0], PLATE[1], PLATE[2], 0.8 * a],
                );
                batch.text(&f.text, top, size, [f.color[0], f.color[1], f.color[2], a]);
                continue;
            }
            // Eased (#409): it pops in a little large, rises fast then slows, and fades in
            // and out instead of blinking.
            let pop = 1.0 + 0.3 * (1.0 - (age / 0.15).min(1.0)).powi(2);
            let base = (22.0 * u).max(MIN_TEXT);
            let size = base * pop;
            let rise = 1.0 - (1.0 - t).powi(3);
            let top = camera.world_to_screen(at - Vec2::new(0.0, cur.worm_radius * 3.8))
                - Vec2::new(0.0, base * 3.6 + FLOAT_RISE * u * rise)
                + Vec2::new(0.0, f32::from(f.slot) * base * 1.15 - (size - base) * 0.5);
            let a = ((1.0 - t) / 0.25).clamp(0.0, 1.0) * (age / 0.08).min(1.0);
            let x = top.x - HudBatch::text_width(&f.text, size) / 2.0;
            let o = (1.5 * u).max(1.0);
            for d in [
                Vec2::new(-o, 0.0),
                Vec2::new(o, 0.0),
                Vec2::new(0.0, -o),
                Vec2::new(0.0, o),
            ] {
                batch.text(
                    &f.text,
                    Vec2::new(x, top.y) + d,
                    size,
                    [0.0, 0.0, 0.0, 0.85 * a],
                );
            }
            batch.text(
                &f.text,
                Vec2::new(x, top.y),
                size,
                [f.color[0], f.color[1], f.color[2], a],
            );
        }

        // --- Kill feed (#252): bottom left, under the chat, newest at the bottom ---
        let live: Vec<&(String, u8, f32)> = self
            .kills
            .iter()
            .filter(|(_, _, t)| time - *t < KILL_FEED_SECONDS)
            .collect();
        let mut ky = aim_top.map_or(vp.y - 34.0 * u, |t| (t - 14.0 * u).min(vp.y - 34.0 * u));
        for (line, palette, t) in live.iter().rev().take(3) {
            let a = ((KILL_FEED_SECONDS - (time - t)) / 0.5).clamp(0.0, 1.0);
            ky -= small * 1.5;
            let w = HudBatch::text_width(line, small);
            batch.panel(
                Vec2::new(18.0 * u, ky - 4.0 * u),
                Vec2::new(w + 12.0 * u + small, small + 8.0 * u),
                [0.0, 0.0, 0.0, 0.55 * a],
            );
            batch.icon(
                &format!("glyph/{}", palette % 8),
                Vec2::new(24.0 * u + small / 2.0, ky + small / 2.0),
                Vec2::splat(small * 0.9),
                false,
                team_color(*palette, a, style.graphics),
            );
            batch.text(
                line,
                Vec2::new(28.0 * u + small, ky),
                small,
                [1.0, 1.0, 1.0, a],
            );
        }

        // --- Warp pipes (#717): a dotted line to the twin when the pointer is on a mouth or
        // the turn's mole stands by one ---
        let near_mole = cur
            .active
            .and_then(|a| cur.worms.iter().find(|w| w.id == a.worm))
            .map(|w| w.pos);
        for (k, pair) in cur.pipes.iter().enumerate() {
            let mouth = |i: usize| pair[i].0 + Vec2::new(0.0, -6.0);
            let hovered = (0..2).any(|i| {
                let s = camera.world_to_screen(mouth(i));
                self.pointer.is_some_and(|p| (p - s).length() < 26.0 * u)
                    || near_mole.is_some_and(|m| (m - mouth(i)).length() < 40.0)
            });
            if !hovered {
                continue;
            }
            let lin = tt_render::scene::PIPE_TINTS[k % tt_render::scene::PIPE_TINTS.len()];
            let c = [
                lin[0].powf(1.0 / 2.2),
                lin[1].powf(1.0 / 2.2),
                lin[2].powf(1.0 / 2.2),
                0.9,
            ];
            let (a, b) = (
                camera.world_to_screen(mouth(0)),
                camera.world_to_screen(mouth(1)),
            );
            let len = (b - a).length();
            let step = 14.0 * u;
            let n = (len / step) as i32;
            // The dots march from each mouth toward the other.
            let phase = (time * 1.5).fract();
            for i in 0..n {
                let t = (i as f32 + phase) / n.max(1) as f32;
                let p = a + (b - a) * t;
                if p.x < -8.0 || p.y < -8.0 || p.x > vp.x + 8.0 || p.y > vp.y + 8.0 {
                    continue;
                }
                let d = 3.0 * u;
                batch.rect(p - Vec2::splat(d / 2.0), Vec2::splat(d), c);
            }
            for p in [a, b] {
                let r = 9.0 * u;
                batch.icon("hud/white", p, Vec2::splat(2.0 * u), false, c);
                for j in 0..12 {
                    let ang = j as f32 / 12.0 * core::f32::consts::TAU + time;
                    let q = p + Vec2::new(ang.cos(), ang.sin()) * r;
                    batch.rect(q - Vec2::splat(1.0 * u), Vec2::splat(2.0 * u), c);
                }
            }
        }

        // --- Vents (#730): one erupting at this turn's end shows its column, pulsing, under
        // a warning plate; the others say when they go off while the pointer is near ---
        for &(mouth, lava, countdown) in &cur.vents {
            let s = camera.world_to_screen(mouth);
            let near = self.pointer.is_some_and(|p| (p - s).length() < 40.0 * u);
            if countdown != 1 && !near {
                continue;
            }
            let due = countdown == 1;
            let pulse = 0.55 + 0.45 * (time * 6.0).sin().abs();
            let hue = if lava {
                [1.0, 0.45, 0.2]
            } else {
                [0.6, 0.85, 1.0]
            };
            let a = if due { pulse } else { 0.6 };
            let c = [hue[0], hue[1], hue[2], 0.9 * a];
            if due {
                let half = tt_sim::vents::COLUMN_HALF as f32;
                let tall = tt_sim::vents::COLUMN_PX as f32;
                let step = 10.0 / camera.zoom.max(0.1);
                let n = (tall / step) as i32;
                for side in [-half, half] {
                    for i in 0..n {
                        let w = mouth + Vec2::new(side, -(i as f32 + (time * 2.0).fract()) * step);
                        let q = camera.world_to_screen(w);
                        let d = 3.0 * u;
                        batch.rect(
                            q - Vec2::splat(d / 2.0 + u),
                            Vec2::splat(d + 2.0 * u),
                            [0.05, 0.04, 0.03, 0.6 * a],
                        );
                        batch.rect(q - Vec2::splat(d / 2.0), Vec2::splat(d), c);
                    }
                }
            }
            let label = match (due, lava) {
                (true, true) => "ERUPTS NEXT".to_owned(),
                (true, false) => "GEYSER NEXT".to_owned(),
                (false, _) => format!("{} turns", countdown),
            };
            let w = HudBatch::text_width(&label, small);
            let top = camera
                .world_to_screen(
                    mouth
                        - Vec2::new(
                            0.0,
                            if due {
                                tt_sim::vents::COLUMN_PX as f32
                            } else {
                                20.0
                            },
                        ),
                )
                .y
                - small
                - 6.0 * u;
            if s.x + w < 0.0 || s.x - w > vp.x || top > vp.y {
                continue;
            }
            batch.panel(
                Vec2::new(s.x - w / 2.0 - 6.0 * u, top - 4.0 * u),
                Vec2::new(w + 12.0 * u, small + 8.0 * u),
                PLATE,
            );
            batch.text_centered(
                &label,
                s.x,
                top,
                small,
                [hue[0], hue[1], hue[2], a.max(0.8)],
            );
        }

        // --- Devices (#692): what each covers, while the turn's mole holds a device or the
        // pointer is on one, and where the held one would reach from the mole ---
        self.device_rings(batch, cur, camera, u, time, vp);

        // The leaders' reveal waits for the weapon draft to finish (#716).
        if cur.turn.draft.is_some() && self.leaders_at.is_some() {
            self.leaders_at = Some(time);
        }

        // --- Leaders dealt (#715): every team's card, for the opening seconds ---
        if let Some(at) = self.leaders_at {
            let t = time - at;
            if (0.0..LEADER_REVEAL_S).contains(&t) {
                self.draw_leaders(batch, cur, vp, u, small, t, &style);
            }
        }

        // --- Crate spy (#363): what's in each crate on screen, on a plate above it ---
        for c in cur.crates.iter().filter(|c| c.spied.is_some()) {
            let label = c.spied.as_deref().unwrap_or_default();
            let p = camera.world_to_screen(c.pos);
            let w = HudBatch::text_width(label, small);
            let top = p.y - cur.crate_radius * camera.zoom - small - 14.0 * u;
            if p.x + w < 0.0 || p.x - w > vp.x || top > vp.y || top + small < 0.0 {
                continue;
            }
            batch.panel(
                Vec2::new(p.x - w / 2.0 - 6.0 * u, top - 4.0 * u),
                Vec2::new(w + 12.0 * u, small + 8.0 * u),
                PLATE,
            );
            let color = if label == "Trap!" {
                [1.0, 0.45, 0.4, 1.0]
            } else {
                [1.0, 0.9, 0.55, 1.0]
            };
            batch.text_centered(label, p.x, top, small, color);
        }

        // --- Crate pings (§11.2, #345): off-screen crates get a marker on the screen edge,
        // pointing their way ---
        for c in &cur.crates {
            let p = camera.world_to_screen(c.pos);
            let m = 28.0 * u;
            if p.x >= -m && p.x <= vp.x + m && p.y >= -m && p.y <= vp.y + m {
                continue;
            }
            if let Some((at, dir)) = edge_marker(p, vp, 44.0 * u, bar_bottom + 40.0 * u) {
                let size = 34.0 * u;
                batch.panel(at - Vec2::splat(size / 2.0), Vec2::splat(size), PLATE);
                batch.icon(c.sprite, at, Vec2::splat(22.0 * u), false, WHITE);
                // A pointer just outside the plate, towards the crate.
                let tip = at + dir * (size * 0.5 + 6.0 * u);
                batch.rect(
                    tip - Vec2::splat(4.0 * u),
                    Vec2::splat(8.0 * u),
                    [1.0, 0.85, 0.3, 1.0],
                );
            }
        }

        // --- The worm you control (#250): a bobbing arrow above its nameplate ---
        if let Some(a) = cur.active.filter(|a| a.can_act) {
            if let Some(w) = cur.worms.iter().find(|w| w.id == a.worm) {
                let before = prev
                    .worms
                    .iter()
                    .find(|p| p.id == w.id)
                    .map_or(w.pos, |p| p.pos);
                let pos = before.lerp(w.pos, alpha);
                let head = camera
                    .world_to_screen(pos - Vec2::new(0.0, cur.worm_radius * 3.8 + 10.0))
                    - Vec2::new(0.0, small * 1.2);
                let bob = (time * 5.0).sin() * 4.0 * u;
                let size = Vec2::new(22.0 * u, 25.0 * u);
                batch.icon(
                    "ui/arrow",
                    head - Vec2::new(0.0, small * 2.2 + size.y / 2.0 + bob),
                    size,
                    false,
                    team_color(w.palette, 1.0, style.graphics),
                );
                let feet = camera.world_to_screen(pos + Vec2::new(0.0, cur.worm_radius));
                let centre = camera.world_to_screen(pos);
                let ring = ((feet.y - centre.y) * 4.5).max(40.0 * u);
                let mut prompt_top = feet.y + 12.0 * u;
                // The power ring (#575): the charge fills a ring round the mole, so the eye
                // never leaves it; the notch marks where the team last let go.
                if let (Some(c), false) = (cur.turn.charge, self.others_turn) {
                    prompt_top = centre.y + ring + 10.0 * u;
                    let c = c.clamp(0.0, 1.0);
                    let last = self.last_charge(&cur.turn);
                    const DOTS: usize = 32;
                    let dot = (5.0 * u).max(4.0);
                    for i in 0..DOTS {
                        let k = i as f32 / DOTS as f32;
                        // From straight above, clockwise all the way round.
                        let a = std::f32::consts::TAU * k - std::f32::consts::FRAC_PI_2;
                        let p = centre + Vec2::new(a.cos(), a.sin()) * ring;
                        let lit = k < c;
                        let col = if lit {
                            [1.0, 0.35 + 0.5 * (1.0 - k), 0.1, 1.0]
                        } else {
                            // Faint cream: reads on dark rock and bright sky alike.
                            [1.0, 0.95, 0.85, 0.3]
                        };
                        let s = if lit { dot * 1.25 } else { dot };
                        batch.rect(p - Vec2::splat(s / 2.0), Vec2::splat(s), col);
                    }
                    if let Some(l) = last {
                        let a =
                            std::f32::consts::TAU * l.clamp(0.0, 1.0) - std::f32::consts::FRAC_PI_2;
                        let p = centre + Vec2::new(a.cos(), a.sin()) * ring;
                        batch.rect(
                            p - Vec2::splat(dot),
                            Vec2::splat(dot * 2.0),
                            [1.0, 1.0, 1.0, 0.9],
                        );
                    }
                }
                // What to press now (#575): a keycap and a verb on a plate under the mole.
                // Loud for a few seconds after the turn starts or a weapon comes to hand, then
                // quiet, so it teaches without nagging.
                if let Some((key, verb)) = self.action_prompt(&cur.turn, a.can_act) {
                    let since = time - self.equipped.1.max(self.turn_started_at);
                    let loud = (1.0 - (since - PROMPT_LOUD_S) / 0.6).clamp(PROMPT_QUIET, 1.0);
                    let key_w = HudBatch::text_width(&key, small) + 12.0 * u;
                    let verb_w = HudBatch::text_width(verb, small);
                    let gap = 8.0 * u;
                    let total = key_w + gap + verb_w;
                    let top = prompt_top;
                    let left = feet.x - total / 2.0;
                    let h = small + 10.0 * u;
                    batch.panel(
                        Vec2::new(left - 6.0 * u, top - 4.0 * u),
                        Vec2::new(total + 12.0 * u, h + 8.0 * u),
                        [PLATE[0], PLATE[1], PLATE[2], 0.75 * loud],
                    );
                    // The keycap: a raised light key with dark text.
                    batch.panel(
                        Vec2::new(left, top),
                        Vec2::new(key_w, h),
                        [0.95, 0.92, 0.84, loud],
                    );
                    batch.text(
                        &key,
                        Vec2::new(left + 6.0 * u, top + 5.0 * u),
                        small,
                        [0.12, 0.1, 0.08, loud],
                    );
                    batch.text(
                        verb,
                        Vec2::new(left + key_w + gap, top + 5.0 * u),
                        small,
                        [CREAM[0], CREAM[1], CREAM[2], loud],
                    );
                }
            }
        }

        // --- Environment banner (§8.3: always telegraphed), below the team bar ---
        let mut by = (70.0 * u).max(bar_bottom + 14.0 * u);
        // The round's warnings first (#647): sudden death is the biggest news there is.
        if let Some((label, until, dire)) = self.round_banner.clone().filter(|b| time < b.1) {
            let fade = ((until - time) / 0.4).clamp(0.0, 1.0);
            let size = if dire { (30.0 * u).max(MIN_TEXT) } else { text };
            let w = HudBatch::text_width(&label, size);
            batch.panel(
                Vec2::new(vp.x / 2.0 - w / 2.0 - 14.0 * u, by - 7.0 * u),
                Vec2::new(w + 28.0 * u, size + 14.0 * u),
                [0.42, 0.06, 0.04, 0.85 * fade],
            );
            batch.text(
                &label,
                Vec2::new(vp.x / 2.0 - w / 2.0, by),
                size,
                [1.0, 0.92, 0.85, fade],
            );
            by += size + 20.0 * u;
        }
        if let Some((name, turns)) = &cur.env_incoming {
            let when = match turns {
                0 => "next turn".to_string(),
                1 => "in 1 turn".to_string(),
                n => format!("in {n} turns"),
            };
            let label = format!("{name} {when}");
            let w = HudBatch::text_width(&label, text);
            batch.panel(
                Vec2::new(vp.x / 2.0 - w / 2.0 - 12.0 * u, by - 6.0 * u),
                Vec2::new(w + 24.0 * u, text + 12.0 * u),
                [0.45, 0.12, 0.05, 0.75],
            );
            batch.text(&label, Vec2::new(vp.x / 2.0 - w / 2.0, by), text, CREAM);
            by += text + 18.0 * u;
        }
        for name in &cur.env_active {
            batch.text_centered(name, vp.x / 2.0, by, small, [1.0, 0.85, 0.5, 1.0]);
            by += small + 6.0 * u;
        }

        // --- Next up (#347): between turns, who plays next ---
        if let Some(palette) = cur.turn.next_up {
            let label = format!("NEXT: {}", team_label(cur, palette).to_uppercase());
            let size = (24.0 * u).max(MIN_TEXT);
            let w = HudBatch::text_width(&label, size) + size * 1.6;
            let y = vp.y * 0.26;
            batch.panel(
                Vec2::new(vp.x / 2.0 - w / 2.0 - 12.0 * u, y - 8.0 * u),
                Vec2::new(w + 24.0 * u, size + 16.0 * u),
                PLATE,
            );
            batch.icon(
                &format!("glyph/{}", palette % 8),
                Vec2::new(vp.x / 2.0 - w / 2.0 + size * 0.5, y + size * 0.5),
                Vec2::splat(size),
                false,
                team_color(palette, 1.0, style.graphics),
            );
            batch.text(
                &label,
                Vec2::new(vp.x / 2.0 - w / 2.0 + size * 1.4, y),
                size,
                plate_text(palette, 1.0, style.graphics),
            );
        }

        // --- Turn banner (#250) ---
        if let Some((palette, label, until)) =
            self.turn_banner.clone().filter(|(_, _, u)| time < *u)
        {
            let fade = ((until - time) / 0.3).clamp(0.0, 1.0);
            let big = (28.0 * u).max(MIN_TEXT);
            let w = HudBatch::text_width(&label, big) + big * 1.6;
            let y = vp.y * 0.26;
            batch.panel(
                Vec2::new(vp.x / 2.0 - w / 2.0 - 14.0 * u, y - 10.0 * u),
                Vec2::new(w + 28.0 * u, big + 20.0 * u),
                [0.0, 0.0, 0.0, 0.6 * fade],
            );
            batch.icon(
                &format!("glyph/{}", palette % 8),
                Vec2::new(vp.x / 2.0 - w / 2.0 + big * 0.5, y + big * 0.5),
                Vec2::splat(big),
                false,
                team_color(palette, fade, style.graphics),
            );
            batch.text(
                &label,
                Vec2::new(vp.x / 2.0 - w / 2.0 + big * 1.4, y),
                big,
                team_color(palette, fade, style.graphics),
            );
        }

        // --- Ready (#263): the turn waits for the player's first key ---
        if let Some(left) = cur.turn.ready {
            let label = format!("GET READY - PRESS A KEY  {}", left.ceil() as i32);
            let size = (22.0 * u).max(MIN_TEXT);
            let y = vp.y * 0.26 + 60.0 * u;
            let w = HudBatch::text_width(&label, size);
            batch.panel(
                Vec2::new(vp.x / 2.0 - w / 2.0 - 12.0 * u, y - 8.0 * u),
                Vec2::new(w + 24.0 * u, size + 16.0 * u),
                PLATE,
            );
            let c = cur
                .turn
                .team
                .map_or(WHITE, |p| plate_text(p, 1.0, style.graphics));
            batch.text_centered(&label, vp.x / 2.0, y, size, c);
        }

        // --- Match over --- (#423: the winner's colour and glyph, or a plain draw)
        if let Some(winner) = cur.turn.match_over {
            let (label, col) = match winner {
                Some(p) => (
                    format!("{} WINS!", team_label(cur, p).to_uppercase()),
                    plate_text(p, 1.0, style.graphics),
                ),
                None => ("DRAW".to_string(), WHITE),
            };
            let big = text * 3.0;
            let w = HudBatch::text_width(&label, big);
            let glyph = if winner.is_some() { big * 1.2 } else { 0.0 };
            let full = w + glyph;
            let min = Vec2::new(vp.x / 2.0 - full / 2.0 - 28.0 * u, vp.y * 0.4 - 20.0 * u);
            let size = Vec2::new(full + 56.0 * u, big + 40.0 * u);
            batch.panel(min, size, PLATE);
            if let Some(p) = winner {
                // A band in the team's colour along the top, and its glyph.
                batch.rect(
                    min + Vec2::new(10.0 * u, 0.0),
                    Vec2::new(size.x - 20.0 * u, 5.0 * u),
                    team_color(p, 1.0, style.graphics),
                );
                batch.icon(
                    &format!("glyph/{}", p % 8),
                    Vec2::new(vp.x / 2.0 - full / 2.0 + big * 0.45, vp.y * 0.4 + big * 0.5),
                    Vec2::splat(big * 0.9),
                    false,
                    team_color(p, 1.0, style.graphics),
                );
            }
            batch.text(
                &label,
                Vec2::new(vp.x / 2.0 - full / 2.0 + glyph, vp.y * 0.4),
                big,
                col,
            );
        }

        // --- The weapon draft (#716): the board, last, over everything ---
        if let Some(d) = &cur.turn.draft {
            self.draw_draft(batch, cur, d, vp, u, small, time, &style);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_render::hud::HudItem;
    use tt_render::scene::{ActiveSnap, TeamSnap, TurnSnap};

    fn snap() -> SceneSnapshot {
        SceneSnapshot {
            teams: vec![
                TeamSnap {
                    palette: 0,
                    health: 400.0,
                    alive: true,
                    name: String::new(),
                    hat: None,
                    salvage: 0,
                    leader: None,
                },
                TeamSnap {
                    palette: 1,
                    health: 250.0,
                    alive: true,
                    name: String::new(),
                    hat: None,
                    salvage: 0,
                    leader: None,
                },
            ],
            turn: TurnSnap {
                team: Some(1),
                seconds_left: Some(3.2),
                weapon: Some("Bazooka".into()),
                charge: Some(0.5),
                charges: true,
                ..TurnSnap::default()
            },
            active: Some(ActiveSnap {
                worm: tt_proto::WormId(tt_proto::EntityId {
                    index: 0,
                    generation: 0,
                }),
                aiming: true,
                can_act: true,
                aim_range: (-90.0, 90.0),
            }),
            wind: 0.9,
            wind_range: 1.0,
            ..SceneSnapshot::default()
        }
    }

    /// One HUD frame of `s`: no interpolation, the default style.
    fn frame(
        st: &mut HudState,
        s: &SceneSnapshot,
        cam: &Camera,
        aim: Option<f32>,
        time: f32,
    ) -> HudBatch {
        let mut b = HudBatch::default();
        st.build(
            &mut b,
            s,
            s,
            1.0,
            cam,
            aim,
            time,
            0.016,
            HudStyle::default(),
        );
        b
    }

    fn texts(b: &HudBatch) -> Vec<String> {
        b.items
            .iter()
            .filter_map(|i| match i {
                HudItem::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_round_counts_down_to_sudden_death_and_says_so() {
        // #647: the clock shows under the dial; crossing 5 minutes warns once with a sting,
        // and sudden death starting gets its own banner and sting. A match first seen
        // already past a mark (a join, a seek) stays quiet.
        let mut st = HudState::default();
        let cam = Camera::new(Vec2::ZERO, 1.0, Vec2::new(1920.0, 1080.0));
        let at = |r: RoundClock| {
            let mut s = snap();
            s.turn.round = Some(r);
            s
        };
        let b = frame(&mut st, &at(RoundClock::Seconds(301.0)), &cam, None, 0.0);
        assert!(texts(&b).contains(&"5:01".to_string()), "{:?}", texts(&b));
        assert_eq!(st.take_round_cue(), None, "first sight is quiet");
        let b = frame(&mut st, &at(RoundClock::Seconds(299.5)), &cam, None, 0.1);
        assert!(texts(&b).contains(&"5 minutes to sudden death".to_string()));
        assert_eq!(st.take_round_cue(), Some("ui/warning"));
        frame(&mut st, &at(RoundClock::Seconds(299.0)), &cam, None, 0.2);
        assert_eq!(st.take_round_cue(), None, "once");
        frame(&mut st, &at(RoundClock::Next), &cam, None, 10.0);
        assert_eq!(st.take_round_cue(), Some("ui/warning"));
        let b = frame(&mut st, &at(RoundClock::On), &cam, None, 20.0);
        assert!(texts(&b).contains(&"SUDDEN DEATH".to_string()));
        assert_eq!(st.take_round_cue(), Some("ui/sudden"));
        let mut late = HudState::default();
        frame(&mut late, &at(RoundClock::On), &cam, None, 0.0);
        assert_eq!(late.take_round_cue(), None);
    }

    #[test]
    fn overlays_present_with_glyphs_and_timer() {
        let mut st = HudState::default();
        let cam = Camera::new(Vec2::ZERO, 1.0, Vec2::new(1920.0, 1080.0));
        let s = snap();
        let b = frame(&mut st, &s, &cam, Some(30.0), 0.0);
        let t = texts(&b);
        assert!(t.contains(&"Team 1".to_string()) && t.contains(&"Team 2".to_string()));
        assert!(t.contains(&"4".to_string()), "timer rounds up: {t:?}");
        assert!(t.contains(&"Bazooka".to_string()) && t.contains(&"AIM +30".to_string()));
        assert!(t.iter().any(|x| x.starts_with("WIND")), "{t:?}");
        // A cursor weapon (not angle-aimed, not charged) shows no aim readout (#156).
        let mut c = snap();
        c.turn.charges = false;
        c.turn.charge = None;
        if let Some(a) = c.active.as_mut() {
            a.aiming = false;
        }
        let b2 = frame(&mut HudState::default(), &c, &cam, Some(30.0), 0.0);
        let t2 = texts(&b2);
        assert!(t2.contains(&"Bazooka".to_string()));
        assert!(!t2.iter().any(|x| x.starts_with("AIM")), "{t2:?}");
        let glyphs = b
            .items
            .iter()
            .filter(|i| matches!(i, HudItem::Icon { region, .. } if region.starts_with("glyph/")))
            .count();
        assert_eq!(glyphs, 2, "every team shows its glyph, not just colour");
    }

    #[test]
    fn text_never_below_14px_at_1080p() {
        let mut st = HudState::default();
        let cam = Camera::new(Vec2::ZERO, 1.0, Vec2::new(1920.0, 1080.0));
        let s = snap();
        let b = frame(&mut st, &s, &cam, None, 0.0);
        for i in &b.items {
            if let HudItem::Text { size, .. } = i {
                assert!(*size >= 14.0, "{size}");
            }
        }
    }

    #[test]
    fn health_bars_ease_after_damage() {
        // #579, #567: the fill counts down (held while a shot plays out); a ghost holds
        // where it was, then drains down after it.
        let mut st = HudState::default();
        let cam = Camera::new(Vec2::ZERO, 1.0, Vec2::new(1920.0, 1080.0));
        let s = snap();
        frame(&mut st, &s, &cam, None, 0.0);
        let mut hurt = s.clone();
        hurt.teams[0].health = 100.0;
        let mut flying = hurt.clone();
        flying.turn.waiting = true;
        frame(&mut st, &flying, &cam, None, 0.05);
        assert_eq!(st.shown_health[0], 400.0, "held while the shot plays out");
        frame(&mut st, &hurt, &cam, None, 0.1);
        let f = st.shown_health[0];
        assert!(f < 400.0 && f > 100.0, "then counts down: {f}");
        assert_eq!(st.team_ghost[0], 400.0, "the ghost holds");
        let mut t = 0.1;
        while st.shown_health[0] > 100.0 && t < 3.0 {
            t += 0.016;
            frame(&mut st, &hurt, &cam, None, t);
        }
        assert_eq!(st.shown_health[0], 100.0, "counted down by {t}");
        frame(&mut st, &hurt, &cam, None, t + GHOST_HOLD_S + 0.2);
        let g = st.team_ghost[0];
        assert!(g < 400.0 && g > 100.0, "then the ghost drains: {g}");
        for k in 0..200 {
            frame(&mut st, &hurt, &cam, None, 1.0 + k as f32 * 0.016);
        }
        assert_eq!(st.team_ghost[0], 100.0);
        // Healing eases the fill back up.
        frame(&mut st, &s, &cam, None, 5.0);
        assert!(st.shown_health[0] > 100.0 && st.shown_health[0] < 400.0);
    }

    #[test]
    fn environment_banner_telegraphs_and_lists_running_events() {
        let mut st = HudState::default();
        let cam = Camera::new(Vec2::ZERO, 1.0, Vec2::new(1920.0, 1080.0));
        let s = SceneSnapshot {
            env_incoming: Some(("Earthquake!".into(), 0)),
            env_active: vec!["Rain".into()],
            ..snap()
        };
        let mut b = frame(&mut st, &s, &cam, None, 0.0);
        let t = texts(&b);
        assert!(t.contains(&"Earthquake! next turn".to_string()), "{t:?}");
        assert!(t.contains(&"Rain".to_string()));
        let s2 = SceneSnapshot {
            env_incoming: Some(("High Tide".into(), 2)),
            ..snap()
        };
        b = frame(&mut st, &s2, &cam, None, 0.0);
        assert!(texts(&b).contains(&"High Tide in 2 turns".to_string()));
    }

    #[test]
    fn weather_haze_is_drawn_first_under_the_hud() {
        let mut st = HudState::default();
        let cam = Camera::new(Vec2::ZERO, 1.0, Vec2::new(1920.0, 1080.0));
        let s = SceneSnapshot {
            env_haze: Some(([0.7, 0.72, 0.75], 0.5)),
            ..snap()
        };
        let b = frame(&mut st, &s, &cam, None, 0.0);
        assert!(matches!(
            b.items.first(),
            Some(HudItem::Rect { size, color, .. }) if *size == Vec2::new(1920.0, 1080.0) && color[3] == 0.5
        ));
    }

    #[test]
    fn a_dud_is_a_small_tag_by_the_mine() {
        // #600: not a big floating word, a small plated tag just above the mine.
        let cam = Camera::new(Vec2::ZERO, 1.0, Vec2::new(1280.0, 720.0));
        let s = snap();
        let mut st = HudState::default();
        st.on_events(
            &[tt_proto::SimEvent::MineDud {
                id: tt_proto::ObjectId(tt_proto::EntityId {
                    index: 0,
                    generation: 0,
                }),
                pos: tt_fixed::Vec2Fx::from_ints(100, 50),
            }],
            &s,
            0.0,
            &|_| String::new(),
        );
        let b = frame(&mut st, &s, &cam, Some(10.0), 0.3);
        let t = texts(&b);
        assert!(t.iter().any(|t| t == "dud"), "{t:?}");
        assert!(!t.iter().any(|t| t == "Dud!"));
    }

    #[test]
    fn the_mole_says_what_to_press_now() {
        // #575: a keycap and a verb by the mole, for whatever the weapon wants next.
        use tt_render::scene::{AimHint, ToolHint, TurnSnap};
        let st = HudState::default();
        let turn = |hint: AimHint| TurnSnap {
            weapon: Some("Bazooka".into()),
            hint,
            ..TurnSnap::default()
        };
        let say = |t: &TurnSnap| st.action_prompt(t, true).map(|(k, v)| format!("{k}: {v}"));
        assert_eq!(
            say(&turn(AimHint::Charge)).as_deref(),
            Some("Enter: hold to charge")
        );
        let mut charging = turn(AimHint::Charge);
        charging.charge = Some(0.4);
        assert_eq!(say(&charging).as_deref(), Some("Enter: release to fire"));
        assert_eq!(say(&turn(AimHint::Tap)).as_deref(), Some("Enter: fire"));
        assert_eq!(
            say(&turn(AimHint::Cursor)).as_deref(),
            Some("Ctrl+Arrows, Enter: choose where")
        );
        let mut rope = turn(AimHint::Tool(ToolHint::Rope));
        rope.tool_on = Some(ToolHint::Rope);
        assert_eq!(say(&rope).as_deref(), Some("Space: let go"));
        let mut walker = turn(AimHint::Charge);
        walker.walker = Some(false);
        assert_eq!(say(&walker).as_deref(), Some("Enter: detonate"));
        // Nothing to say: no weapon, retreating, or not this player's to play.
        assert_eq!(say(&TurnSnap::default()), None);
        let mut retreat = turn(AimHint::Charge);
        retreat.retreat_left = Some(2.0);
        assert_eq!(say(&retreat), None);
        assert_eq!(st.action_prompt(&turn(AimHint::Charge), false), None);
        // With the mouse aiming, the click is named too.
        let mut mouse = HudState::default();
        mouse.set_keys(KeyHints {
            mouse: true,
            ..KeyHints::default()
        });
        let p = mouse.action_prompt(&turn(AimHint::Cursor), true);
        assert_eq!(
            p,
            Some(("Click".to_string(), "choose where  -  right-click cancels"))
        );
    }

    #[test]
    fn the_prompt_and_power_ring_draw_by_the_mole() {
        // #575.
        let cam = Camera::new(Vec2::ZERO, 1.0, Vec2::new(1280.0, 720.0));
        let mut s = snap();
        s.turn.hint = tt_render::scene::AimHint::Charge;
        s.turn.charge = Some(0.5);
        s.worm_radius = 5.0;
        s.worms = vec![tt_render::scene::WormSnap {
            id: tt_proto::WormId(tt_proto::EntityId {
                index: 0,
                generation: 0,
            }),
            pos: Vec2::new(0.0, 0.0),
            vel: Vec2::ZERO,
            facing: 1.0,
            mode: tt_sim::worm::MovementMode::Walk,
            aim_deg: 10.0,
            palette: 1,
            health: 100.0,
            frozen: false,
            poisoned: false,
            shielded: false,
            rope: Vec::new(),
            grave_floor: None,
            crouch: 0.0,
            flung: false,
            jetpack: false,
            doomed: false,
            leader: false,
            name: String::new(),
        }];
        let mut st = HudState::default();
        let b = frame(&mut st, &s, &cam, Some(10.0), 0.0);
        let t = texts(&b);
        assert!(t.iter().any(|t| t == "release to fire"), "{t:?}");
        assert!(t.iter().any(|t| t == "Enter"), "the keycap: {t:?}");
    }

    #[test]
    fn someone_elses_turn_gets_no_control_hints_and_the_panel_stays_on_screen() {
        // #411: the local "Tab: weapons" and "Hold Fire" hints showed on the AI's turn, and
        // a short window pushed the panel off its bottom edge.
        let short = Vec2::new(1280.0, 577.0);
        let cam = Camera::new(Vec2::ZERO, 1.0, short);
        let run = |others: bool, s: &SceneSnapshot| {
            let mut st = HudState {
                others_turn: others,
                ..HudState::default()
            };
            frame(&mut st, s, &cam, Some(10.0), 0.0)
        };
        let s = snap();
        let mine = texts(&run(false, &s));
        assert!(mine.iter().any(|t| t.starts_with("AIM")), "{mine:?}");
        let theirs = texts(&run(true, &s));
        assert!(theirs.iter().any(|t| t == "Bazooka"), "{theirs:?}");
        assert!(!theirs
            .iter()
            .any(|t| t.contains("charge") || t.starts_with("AIM")));
        let mut none = snap();
        none.turn.weapon = None;
        assert!(!texts(&run(true, &none))
            .iter()
            .any(|t| t.starts_with("No weapon")));
        assert!(texts(&run(false, &none))
            .iter()
            .any(|t| t.starts_with("No weapon")));
        // Every panel and text stays inside the window.
        for i in &run(false, &s).items {
            if let HudItem::Panel { min, size, .. } = i {
                assert!(
                    min.y + size.y <= short.y + 0.5,
                    "panel past the bottom: {min} {size}"
                );
            }
        }
    }

    fn build(s: &SceneSnapshot, cam: &Camera) -> HudBatch {
        frame(&mut HudState::default(), s, cam, None, 0.0)
    }

    #[test]
    fn eight_teams_fit_above_the_event_banner() {
        // #161: the banner at a fixed 70 px covered team rows 3–4, and 8 teams ran to 216 px.
        let cam = Camera::new(Vec2::ZERO, 1.0, Vec2::new(1920.0, 1080.0));
        let s = SceneSnapshot {
            teams: (0..8)
                .map(|p| TeamSnap {
                    palette: p,
                    health: 400.0,
                    alive: true,
                    name: String::new(),
                    hat: None,
                    salvage: 0,
                    leader: None,
                })
                .collect(),
            env_incoming: Some(("Earthquake!".into(), 0)),
            ..snap()
        };
        let b = build(&s, &cam);
        let (mut bars_bottom, mut banner_top) = (0.0f32, f32::MAX);
        for i in &b.items {
            if let HudItem::Rect { min, size, color } | HudItem::Panel { min, size, color } = i {
                if *color == PANEL && size.x > 200.0 && min.y < 300.0 {
                    bars_bottom = bars_bottom.max(min.y + size.y);
                }
                if color[0] > 0.4 && color[1] < 0.2 && color[3] < 0.8 {
                    banner_top = banner_top.min(min.y); // the banner's red panel
                }
            }
        }
        assert!(bars_bottom > 0.0 && banner_top < f32::MAX);
        assert!(
            bars_bottom <= 4.0 * 26.0 + 12.0 + 1.0,
            "two columns of four: {bars_bottom}"
        );
        assert!(
            banner_top >= bars_bottom,
            "banner {banner_top} under the bars {bars_bottom}"
        );
    }

    #[test]
    fn moles_wear_health_bars_with_a_ghost_after_a_hit() {
        // #572: a bar in the team's colour under the name; a hit leaves a white ghost that
        // waits, then drains to the new health.
        let cam = Camera::new(Vec2::new(500.0, 500.0), 3.0, Vec2::new(1920.0, 1080.0));
        let worm = |hp: f32| tt_render::scene::WormSnap {
            id: tt_proto::WormId(tt_proto::EntityId {
                index: 0,
                generation: 0,
            }),
            pos: Vec2::new(500.0, 520.0),
            vel: Vec2::ZERO,
            facing: 1.0,
            mode: tt_sim::worm::MovementMode::Walk,
            aim_deg: 0.0,
            palette: 2,
            health: hp,
            frozen: false,
            poisoned: false,
            shielded: false,
            rope: Vec::new(),
            grave_floor: None,
            crouch: 0.0,
            flung: false,
            jetpack: false,
            doomed: false,
            leader: false,
            name: "Ada".into(),
        };
        let at = |hp: f32| SceneSnapshot {
            worms: vec![worm(hp)],
            worm_radius: 5.0,
            ..snap()
        };
        let ghost_w = |b: &HudBatch| {
            b.items
                .iter()
                .filter_map(|i| match i {
                    HudItem::Rect { size, color, .. }
                        if color[0] > 0.99
                            && color[1] > 0.95
                            && color[2] > 0.85
                            && color[2] < 0.9 =>
                    {
                        Some(size.x)
                    }
                    _ => None,
                })
                .fold(0.0, f32::max)
        };
        let mut st = HudState::default();
        let full = frame(&mut st, &at(100.0), &cam, None, 0.0);
        assert!(
            texts(&full).iter().any(|t| t == "100"),
            "the number shows too"
        );
        let w_full = ghost_w(&full);
        assert!(w_full > 0.0, "a bar is drawn");
        let hit = frame(&mut st, &at(40.0), &cam, None, 0.1);
        assert!(
            (ghost_w(&hit) - w_full).abs() < 0.5,
            "the ghost holds the old health"
        );
        let mut later = hit;
        // The tally counts down (#567), the ghost waits after it, then drains.
        for i in 0..200 {
            later = frame(&mut st, &at(40.0), &cam, None, 0.2 + i as f32 * 0.016);
        }
        let drained = ghost_w(&later);
        assert!(
            (drained - w_full * 0.4).abs() < 1.0,
            "drained to 40%: {drained} of {w_full}"
        );
        // Number only: the old plate, no bar.
        let mut st = HudState::default();
        let mut b = HudBatch::default();
        let s = at(100.0);
        st.build(
            &mut b,
            &s,
            &s,
            1.0,
            &cam,
            None,
            0.0,
            0.016,
            HudStyle {
                health: crate::input::HealthDisplay::Number,
                ..HudStyle::default()
            },
        );
        assert_eq!(ghost_w(&b), 0.0);
    }

    #[test]
    fn health_tallies_once_the_shot_has_played_out() {
        // #567: the plate keeps its health while the shot plays out, then counts down with
        // ticks; the damage number waits for the count; a doomed mole ends on a skull.
        let cam = Camera::new(Vec2::new(500.0, 500.0), 3.0, Vec2::new(1920.0, 1080.0));
        let id = tt_proto::WormId(tt_proto::EntityId {
            index: 0,
            generation: 0,
        });
        let at = |hp: f32, waiting: bool, doomed: bool| SceneSnapshot {
            worms: vec![tt_render::scene::WormSnap {
                id,
                pos: Vec2::new(500.0, 520.0),
                vel: Vec2::ZERO,
                facing: 1.0,
                mode: tt_sim::worm::MovementMode::Walk,
                aim_deg: 0.0,
                palette: 2,
                health: hp,
                frozen: false,
                poisoned: false,
                shielded: false,
                rope: Vec::new(),
                grave_floor: None,
                crouch: 0.0,
                flung: false,
                jetpack: false,
                doomed,
                name: "Ada".into(),
                leader: false,
            }],
            worm_radius: 5.0,
            turn: TurnSnap {
                waiting,
                ..TurnSnap::default()
            },
            ..snap()
        };
        let hit = |amount| tt_proto::SimEvent::Damaged {
            worm: id,
            amount,
            source: tt_proto::DamageSource::Fall,
        };
        let none = |_| String::new();
        let mut st = HudState::default();
        frame(&mut st, &at(100.0, false, false), &cam, None, 0.0);
        // Hit while the shot is still in the air: nothing moves yet.
        st.on_events(&[hit(60)], &at(40.0, true, false), 0.1, &none);
        let mut b = HudBatch::default();
        for i in 0..30 {
            b = frame(
                &mut st,
                &at(40.0, true, false),
                &cam,
                None,
                0.1 + i as f32 * 0.016,
            );
        }
        assert!(
            texts(&b).iter().any(|t| t == "100"),
            "held: {:?}",
            texts(&b)
        );
        assert_eq!(
            st.floating(0.5).count(),
            0,
            "the number waits for the tally"
        );
        assert_eq!(st.take_tally_ticks(), 0);
        // It settles: the number pops and the plate counts down, ticking.
        st.on_events(&[], &at(40.0, false, false), 0.6, &none);
        let shown: Vec<_> = st.floating(0.6).map(|(t, _)| t.to_owned()).collect();
        assert_eq!(shown, ["-60"]);
        let mut ticks = 0;
        let mut seen = Vec::new();
        for i in 0..90 {
            b = frame(
                &mut st,
                &at(40.0, false, false),
                &cam,
                None,
                0.6 + i as f32 * 0.016,
            );
            ticks += st.take_tally_ticks();
            seen.extend(texts(&b));
        }
        assert!(
            texts(&b).iter().any(|t| t == "40"),
            "counted down: {:?}",
            texts(&b)
        );
        assert!(
            seen.iter()
                .any(|t| t.parse::<i32>().is_ok_and(|n| n > 40 && n < 100)),
            "and passed through the numbers between"
        );
        assert_eq!(ticks, 12, "a tick every 5 HP");
        // Heals show at once, held or not.
        frame(&mut st, &at(65.0, true, false), &cam, None, 2.5);
        let b = frame(&mut st, &at(65.0, true, false), &cam, None, 2.52);
        assert!(texts(&b).iter().any(|t| t == "65"));
        // Doomed: it counts down to nothing, then wears a skull instead of a number.
        let mut b = HudBatch::default();
        for i in 0..120 {
            b = frame(
                &mut st,
                &at(0.0, false, true),
                &cam,
                None,
                3.0 + i as f32 * 0.016,
            );
        }
        let skull = b
            .items
            .iter()
            .any(|i| matches!(i, HudItem::Icon { region, .. } if region == "hud/skull"));
        assert!(skull, "a skull on the plate");
        assert!(!texts(&b).iter().any(|t| t == "0"), "not a zero");
    }

    #[test]
    fn a_plate_at_the_screen_edge_slides_inside_it() {
        // #636: a mole right at the edge keeps its whole plate on screen.
        let cam = Camera::new(Vec2::new(500.0, 500.0), 1.0, Vec2::new(1920.0, 1080.0));
        let worm = |x: f32| tt_render::scene::WormSnap {
            id: tt_proto::WormId(tt_proto::EntityId {
                index: 0,
                generation: 0,
            }),
            pos: Vec2::new(x, 700.0),
            vel: Vec2::ZERO,
            facing: 1.0,
            mode: tt_sim::worm::MovementMode::Walk,
            aim_deg: 0.0,
            palette: 1,
            health: 100.0,
            frozen: false,
            poisoned: false,
            shielded: false,
            rope: Vec::new(),
            grave_floor: None,
            crouch: 0.0,
            flung: false,
            jetpack: false,
            doomed: false,
            leader: false,
            name: "Bartholomew".into(),
        };
        for x in [500.0 - 958.0, 500.0 + 958.0] {
            let s = SceneSnapshot {
                worms: vec![worm(x)],
                worm_radius: 5.0,
                ..snap()
            };
            let mut st = HudState::default();
            let b = frame(&mut st, &s, &cam, None, 0.0);
            let mut seen = false;
            for i in &b.items {
                if let HudItem::Text {
                    text, pos, size, ..
                } = i
                {
                    if text == "100" || text.contains("Bartholomew") {
                        seen = true;
                        let w = HudBatch::text_width(text, *size);
                        assert!(
                            pos.x >= 0.0 && pos.x + w <= 1920.0,
                            "{text} at {pos:?} (x {x})"
                        );
                    }
                }
            }
            assert!(seen, "the plate is drawn");
        }
    }

    #[test]
    fn nameplates_of_clustered_worms_stack_instead_of_overlapping() {
        let cam = Camera::new(Vec2::new(500.0, 500.0), 1.0, Vec2::new(1920.0, 1080.0));
        let worm = |i: u32, x: f32| tt_render::scene::WormSnap {
            id: tt_proto::WormId(tt_proto::EntityId {
                index: i,
                generation: 0,
            }),
            pos: Vec2::new(x, 600.0),
            vel: Vec2::ZERO,
            facing: 1.0,
            mode: tt_sim::worm::MovementMode::Walk,
            aim_deg: 0.0,
            palette: (i % 2) as u8,
            health: 100.0,
            frozen: false,
            poisoned: false,
            shielded: false,
            rope: Vec::new(),
            grave_floor: None,
            crouch: 0.0,
            flung: false,
            jetpack: false,
            doomed: false,
            leader: false,
            name: String::new(),
        };
        let s = SceneSnapshot {
            worms: vec![worm(0, 500.0), worm(1, 504.0), worm(2, 508.0)],
            worm_radius: 5.0,
            ..snap()
        };
        let b = build(&s, &cam);
        let mut names: Vec<f32> = b
            .items
            .iter()
            .filter_map(|i| match i {
                HudItem::Text { text, pos, .. } if NAMES[..3].contains(&text.as_str()) => {
                    Some(pos.y)
                }
                _ => None,
            })
            .collect();
        names.sort_by(f32::total_cmp);
        assert_eq!(names.len(), 3);
        assert!(names.windows(2).all(|w| w[1] - w[0] >= 14.0), "{names:?}");
    }

    #[test]
    fn damage_numbers_merge_rise_and_keep_hurt_plates_up_in_flight() {
        // #249.
        let cam = Camera::new(Vec2::new(500.0, 500.0), 1.0, Vec2::new(1920.0, 1080.0));
        let id = |i: u32| {
            tt_proto::WormId(tt_proto::EntityId {
                index: i,
                generation: 0,
            })
        };
        let worm = |i: u32, x: f32| tt_render::scene::WormSnap {
            id: id(i),
            pos: Vec2::new(x, 600.0),
            vel: Vec2::ZERO,
            facing: 1.0,
            mode: tt_sim::worm::MovementMode::Walk,
            aim_deg: 0.0,
            palette: i as u8,
            health: 80.0,
            frozen: false,
            poisoned: false,
            shielded: false,
            rope: Vec::new(),
            grave_floor: None,
            crouch: 0.0,
            flung: false,
            jetpack: false,
            doomed: false,
            leader: false,
            name: String::new(),
        };
        let s = SceneSnapshot {
            worms: vec![worm(0, 400.0), worm(1, 600.0)],
            worm_radius: 5.0,
            projectiles: vec![tt_render::scene::ProjSnap {
                id: tt_proto::ProjectileId(tt_proto::EntityId {
                    index: 0,
                    generation: 0,
                }),
                pos: Vec2::new(500.0, 300.0),
                vel: Vec2::new(1.0, 0.0),
                sprite: String::new(),
                trail: false,
                fiery: false,
                waiting: false,
                fuse_left: None,
                walker: None,
                tilt: None,
            }],
            ..snap()
        };
        let hit = |amount| tt_proto::SimEvent::Damaged {
            worm: id(1),
            amount,
            source: tt_proto::DamageSource::Fall,
        };
        let mut h = HudState::default();
        h.on_events(&[hit(12)], &s, 1.0, &|_| String::new());
        h.on_events(&[hit(8)], &s, 1.2, &|_| String::new()); // within 0.3 s: one number
        h.on_events(&[], &s, 1.6, &|_| String::new());
        let shown: Vec<_> = h.floating(1.6).map(|(t, _)| t.to_owned()).collect();
        assert_eq!(shown, ["-20"]);
        h.on_events(&[hit(5)], &s, 1.7, &|_| String::new()); // later: a new number
        assert_eq!(h.floating(1.7).count(), 2);
        assert_eq!(h.floating(3.5).count(), 0, "gone after 1.2 s");

        let ys = |t: f32, h: &mut HudState| frame(h, &s, &cam, None, t);
        let b = ys(1.75, &mut h);
        let y_of = |b: &HudBatch, text: &str| {
            b.items.iter().rev().find_map(|i| match i {
                HudItem::Text { text: t, pos, .. } if t == text => Some(pos.y),
                _ => None,
            })
        };
        let early = y_of(&b, "-5").expect("drawn");
        let later = y_of(&ys(2.5, &mut h), "-5").expect("still drawn");
        assert!(later < early, "it rises: {early} -> {later}");
        // A projectile flies: only the hurt worm keeps its plate, once the others have faded
        // out (#409).
        for _ in 0..15 {
            ys(1.75, &mut h);
        }
        let names = texts(&ys(1.75, &mut h));
        assert!(
            names.iter().any(|t| t == NAMES[1]),
            "hurt worm's plate: {names:?}"
        );
        assert!(
            !names.iter().any(|t| t == NAMES[0]),
            "the other is hidden: {names:?}"
        );
    }

    #[test]
    fn the_kill_feed_stacks_above_the_aim_panel() {
        // #705: the feed's lines never cover the weapon panel's hint.
        use tt_proto::{DamageSource, SimEvent};
        for vp in [Vec2::new(1280.0, 720.0), Vec2::new(1920.0, 1080.0)] {
            let cam = Camera::new(Vec2::ZERO, 1.0, vp);
            let s = snap();
            let mut h = HudState::default();
            let died = |i| SimEvent::Died {
                worm: tt_proto::WormId(tt_proto::EntityId {
                    index: i,
                    generation: 0,
                }),
                source: DamageSource::Drown,
            };
            h.on_events(&[died(0), died(1), died(2)], &s, 0.0, &|w| {
                format!("W{}", w.0)
            });
            // Let the panel slide all the way in.
            let mut b = HudBatch::default();
            for i in 0..40 {
                b = frame(&mut h, &s, &cam, Some(10.0), 0.02 * i as f32);
            }
            let panel_top = b
                .items
                .iter()
                .filter_map(|i| match i {
                    HudItem::Panel { min, size, .. }
                        if min.x < vp.x / 3.0 && min.y + size.y > vp.y - 20.0 =>
                    {
                        Some(min.y)
                    }
                    _ => None,
                })
                .fold(f32::MAX, f32::min);
            assert!(panel_top < vp.y, "the aim panel is up");
            let feed: Vec<f32> = b
                .items
                .iter()
                .filter_map(|i| match i {
                    HudItem::Text {
                        text, pos, size, ..
                    } if text.contains("drowned") => Some(pos.y + size),
                    _ => None,
                })
                .collect();
            assert_eq!(feed.len(), 3, "{vp}");
            for bottom in feed {
                assert!(
                    bottom <= panel_top,
                    "{vp}: a feed line ends at {bottom}, the panel starts at {panel_top}"
                );
            }
        }
    }

    #[test]
    fn event_text_and_kill_feed() {
        // #252.
        use tt_proto::{CrateContents, DamageSource, SimEvent};
        let id = |i: u32| {
            tt_proto::WormId(tt_proto::EntityId {
                index: i,
                generation: 0,
            })
        };
        let worm = |i: u32| tt_render::scene::WormSnap {
            id: id(i),
            pos: Vec2::new(100.0 * i as f32, 600.0),
            vel: Vec2::ZERO,
            facing: 1.0,
            mode: tt_sim::worm::MovementMode::Walk,
            aim_deg: 0.0,
            palette: i as u8,
            health: 80.0,
            frozen: false,
            poisoned: false,
            shielded: false,
            rope: Vec::new(),
            grave_floor: None,
            crouch: 0.0,
            flung: false,
            jetpack: false,
            doomed: false,
            leader: false,
            name: String::new(),
        };
        let s = SceneSnapshot {
            worms: vec![worm(0), worm(1)],
            worm_radius: 5.0,
            ..snap()
        };
        let mut h = HudState::default();
        let events = [
            SimEvent::CrateCollected {
                id: tt_proto::CrateId(tt_proto::EntityId {
                    index: 0,
                    generation: 0,
                }),
                worm: id(0),
                contents: CrateContents::Weapon(tt_proto::WeaponId(3)),
            },
            SimEvent::Healed {
                worm: id(0),
                amount: 25,
            },
            SimEvent::Frozen {
                worm: id(1),
                turns: 2,
            },
            SimEvent::Poisoned {
                worm: id(1),
                per_turn: 5,
            },
            SimEvent::Died {
                worm: id(1),
                source: DamageSource::Weapon {
                    weapon: tt_proto::WeaponId(0),
                    by: Some(id(0)),
                },
            },
            SimEvent::Died {
                worm: id(0),
                source: DamageSource::Drown,
            },
        ];
        h.on_events(&events, &s, 1.0, &|w| format!("W{}", w.0));
        let texts: Vec<_> = h.floating(1.0).map(|(t, _)| t.to_owned()).collect();
        assert_eq!(texts, ["+W3", "+25", "Frozen 2 turns", "Poisoned"]);
        let slots: Vec<u8> = h.floaters.iter().map(|f| f.slot).collect();
        assert_eq!(slots, [0, 1, 0, 1], "lines on one worm stack");
        let feed: Vec<_> = h.kill_feed(1.0).collect();
        assert_eq!(
            feed,
            [
                format!("{} (Team 2) was killed by {}", NAMES[1], NAMES[0]),
                format!("{} (Team 1) drowned", NAMES[0]),
            ]
        );
        assert_eq!(h.kill_feed(5.5).count(), 0, "gone after 4 s");
        // Drawn: the feed sits in the bottom-left quarter.
        let cam = Camera::new(Vec2::new(500.0, 500.0), 1.0, Vec2::new(1920.0, 1080.0));
        let b = frame(&mut h, &s, &cam, None, 1.5);
        let at = b.items.iter().find_map(|i| match i {
            HudItem::Text { text, pos, .. } if text.ends_with("drowned") => Some(*pos),
            _ => None,
        });
        let at = at.expect("feed drawn");
        assert!(at.x < 480.0 && at.y > 810.0, "{at:?}");
    }

    #[test]
    fn the_panel_shows_bounce_and_how_to_cancel_a_charge() {
        // #491.
        let h = HudState::default();
        let t = TurnSnap {
            weapon: Some("Grenade".into()),
            bounce: Some(true),
            charges: true,
            hint: tt_render::scene::AimHint::Charge,
            ..TurnSnap::default()
        };
        assert_eq!(
            h.weapon_lines(&t, None, true),
            [
                "Grenade",
                "BOUNCE LOW [R]",
                "Hold Enter to charge, release to fire"
            ]
        );
        let charging = TurnSnap {
            charge: Some(0.4),
            bounce: Some(false),
            ..t
        };
        assert_eq!(
            h.weapon_lines(&charging, None, true),
            ["Grenade", "BOUNCE HIGH [R]", "Space cancels"]
        );
    }

    #[test]
    fn retreat_says_how_long_is_left_to_get_clear() {
        // #501.
        let h = HudState::default();
        let t = TurnSnap {
            weapon: Some("Bazooka".into()),
            retreat_left: Some(2.4),
            ..TurnSnap::default()
        };
        assert_eq!(
            h.weapon_lines(&t, Some(10.0), true),
            ["Bazooka", "RETREAT! 2.4s - get clear"]
        );
        assert_eq!(
            h.weapon_lines(&t, None, false),
            ["Bazooka"],
            "not on others' turns"
        );
    }

    #[test]
    fn a_girder_shows_its_angle_and_the_key_that_turns_it() {
        let h = HudState::default();
        let t = TurnSnap {
            weapon: Some("Girder".into()),
            girder: Some(3),
            ..TurnSnap::default()
        };
        assert_eq!(h.weapon_lines(&t, None, false)[1], "ANGLE 67.5 [R]");
    }

    #[test]
    fn a_stepped_setting_flashes_its_chip_but_the_aim_does_not() {
        // #586.
        let cam = Camera::new(Vec2::ZERO, 1.0, Vec2::new(1920.0, 1080.0));
        let mut st = HudState::default();
        let mut s = snap();
        s.turn.fuse = Some(3);
        let gold = |b: &HudBatch| {
            b.items.iter().any(|i| {
                matches!(i, HudItem::Panel { color, .. } if color[3] > 0.5 && color[0] > 0.9 && color[1] > 0.8 && color[2] < 0.5 && color[2] > 0.35)
            })
        };
        frame(&mut st, &s, &cam, Some(10.0), 0.0);
        let b = frame(&mut st, &s, &cam, Some(20.0), 1.0);
        assert!(!gold(&b), "the aim moving doesn't flash");
        s.turn.fuse = Some(4);
        let b = frame(&mut st, &s, &cam, Some(20.0), 1.1);
        assert!(gold(&b), "the fuse stepping does");
        let b = frame(&mut st, &s, &cam, Some(20.0), 1.1 + CHIP_FLASH_S + 0.05);
        assert!(!gold(&b), "and settles");
    }

    #[test]
    fn the_power_bar_remembers_where_the_last_shot_was_released() {
        // #491: per team and weapon, caught from the frame before the Fired event.
        let mut h = HudState::default();
        let mut cur = SceneSnapshot::default();
        cur.turn.weapon = Some("Grenade".into());
        cur.turn.team = Some(1);
        cur.turn.charge = Some(0.62);
        h.on_events(&[], &cur, 0.0, &|_| String::new());
        cur.turn.charge = None;
        let fired = tt_proto::SimEvent::Fired {
            worm: tt_proto::WormId(tt_proto::EntityId {
                index: 0,
                generation: 0,
            }),
            weapon: tt_proto::WeaponId(0),
            pos: tt_fixed::Vec2Fx::ZERO,
            dir: tt_fixed::Vec2Fx::ZERO,
        };
        h.on_events(&[fired], &cur, 0.1, &|_| String::new());
        assert_eq!(h.last_charge(&cur.turn), Some(0.62));
        cur.turn.team = Some(2);
        assert_eq!(h.last_charge(&cur.turn), None, "another team's");
    }

    #[test]
    fn a_walking_bomb_out_says_how_to_set_it_off_or_fly_it() {
        // #490: during the bomb's walk the panel gives Fire's new meaning.
        let h = HudState::default();
        let t = |can_fly| TurnSnap {
            weapon: Some("Super Mole".into()),
            walker: Some(can_fly),
            ..TurnSnap::default()
        };
        assert_eq!(
            h.weapon_lines(&t(true), None, false),
            [
                "Super Mole",
                "BOMB AWAY",
                "Enter takes off, then Left/Right steer"
            ]
        );
        assert_eq!(
            h.weapon_lines(&t(false), None, false),
            ["Super Mole", "BOMB AWAY", "Enter blows it up"]
        );
    }

    #[test]
    fn weapon_panel_shows_ammo_fuse_keys_shots_and_a_hint_from_bindings() {
        // #255.
        use tt_render::scene::AimHint;
        assert_eq!(key_label("KeyT"), "T");
        assert_eq!(key_label("Digit3"), "3");
        assert_eq!(key_label("ControlLeft"), "Ctrl");
        assert_eq!(key_label("Space"), "Space");
        let mut h = HudState::default();
        let mut b = crate::input::Bindings::default();
        b.0.insert(crate::input::Action::Fire, vec!["KeyF".into()]);
        h.set_keys(KeyHints::from_bindings(&b));
        let turn = TurnSnap {
            weapon: Some("Grenade".into()),
            ammo: Some(3),
            fuse: Some(3),
            hint: AimHint::Charge,
            ..TurnSnap::default()
        };
        assert_eq!(
            h.weapon_lines(&turn, Some(12.0), true),
            [
                "Grenade x3",
                "AIM +12",
                "FUSE 3s [1-5]",
                "Hold F to charge, release to fire"
            ]
        );
        // No hint once the worm can't act (Retreat).
        assert_eq!(h.weapon_lines(&turn, None, false).len(), 2);
        let strike = TurnSnap {
            weapon: Some("Air Strike".into()),
            hint: AimHint::Cursor,
            ..TurnSnap::default()
        };
        assert_eq!(
            h.weapon_lines(&strike, None, true),
            ["Air Strike", "Ctrl+Arrows move target, F confirms"]
        );
        let smg = TurnSnap {
            weapon: Some("Shotgun".into()),
            shots_left: Some(2),
            hint: AimHint::Tap,
            ..TurnSnap::default()
        };
        assert_eq!(
            h.weapon_lines(&smg, None, true),
            ["Shotgun", "SHOTS LEFT 2", "F to fire"]
        );

        // Movement tools (#341): their own controls, and a status line once lit.
        let jet = TurnSnap {
            weapon: Some("Jetpack".into()),
            ammo: Some(1),
            hint: AimHint::Tool(tt_render::scene::ToolHint::Jetpack),
            ..TurnSnap::default()
        };
        assert_eq!(
            h.weapon_lines(&jet, None, true),
            ["Jetpack x1", "F lights it, then W thrust, A/D steer"]
        );
        let lit = TurnSnap {
            tool_on: Some(tt_render::scene::ToolHint::Jetpack),
            jet_fuel: Some(0.5),
            ..jet
        };
        assert_eq!(
            h.weapon_lines(&lit, None, true),
            [
                "Jetpack x1",
                "JETPACK ON",
                "W thrust, A/D steer, Space switch off",
                "Shift+W/S aim, F fires the weapon"
            ]
        );
    }

    #[test]
    fn nameplate_text_contrasts_on_every_theme() {
        // #259 / §11.4: on the plate, white names and lightened team-colour health keep
        // WCAG contrast over the brightest colour of every theme (sky, layers, materials).
        let content = tt_content::load::workspace_content();
        assert_eq!(content.themes.len(), 8, "every theme is checked");
        let lin = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let lum = |c: [f32; 3]| 0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2]);
        let rgb = |c: &tt_content::theme::Color| {
            let v = c.rgb().expect("#rrggbb");
            [
                ((v >> 16) & 255) as f32 / 255.0,
                ((v >> 8) & 255) as f32 / 255.0,
                (v & 255) as f32 / 255.0,
            ]
        };
        for (id, t) in &content.themes {
            let mut colours = vec![rgb(&t.sky.top), rgb(&t.sky.bottom)];
            colours.extend(t.layers.iter().map(|l| rgb(&l.color)));
            colours.extend(
                t.materials
                    .values()
                    .flat_map(|m| [rgb(&m.base), rgb(&m.accent)]),
            );
            let bright = colours.iter().map(|c| lum(*c)).fold(0.0, f32::max);
            // The plate over that, in linear light.
            let a = PLATE[3];
            let bg = a * lum([PLATE[0], PLATE[1], PLATE[2]]) + (1.0 - a) * bright;
            let ratio = |fg: f32| (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05);
            assert!(ratio(1.0) >= 4.5, "{id}: names {:.2}", ratio(1.0));
            for p in 0..8u8 {
                let c = plate_text(p, 1.0, tt_render::style::GraphicsStyle::Classic);
                let r = ratio(lum([c[0], c[1], c[2]]));
                assert!(r >= 3.0, "{id}: team {p} health {r:.2}");
            }
        }
    }

    #[test]
    fn wind_shows_its_value_and_waiting_shows_dots() {
        // #267.
        assert_eq!(wind_label(-0.62), "WIND < 0.6");
        assert_eq!(wind_label(0.31), "WIND > 0.3");
        assert_eq!(wind_label(0.01), "WIND 0.0");
        let cam = Camera::new(Vec2::new(500.0, 500.0), 1.0, Vec2::new(1920.0, 1080.0));
        let mut s = snap();
        s.wind = -0.62;
        s.turn.seconds_left = None;
        s.turn.waiting = true;
        let b = build(&s, &cam);
        let t = texts(&b);
        assert!(t.iter().any(|x| x == "WIND < 0.6"), "{t:?}");
        assert!(
            t.iter()
                .any(|x| x.trim_end().chars().all(|c| c == '.') && !x.trim().is_empty()),
            "{t:?}"
        );
    }

    #[test]
    fn no_hud_text_under_14_px_in_small_windows() {
        // #160: at 1600x900 and 1280x720 every text item is at least 14 px, with the
        // banner, damage numbers, kill feed, weapon panel and nameplates all showing.
        use tt_proto::{DamageSource, SimEvent};
        for vp in [Vec2::new(1600.0, 900.0), Vec2::new(1280.0, 720.0)] {
            let cam = Camera::new(Vec2::new(500.0, 500.0), 1.0, vp);
            let id = |i: u32| {
                tt_proto::WormId(tt_proto::EntityId {
                    index: i,
                    generation: 0,
                })
            };
            let worm = |i: u32| tt_render::scene::WormSnap {
                id: id(i),
                pos: Vec2::new(400.0 + 150.0 * i as f32, 600.0),
                vel: Vec2::ZERO,
                facing: 1.0,
                mode: tt_sim::worm::MovementMode::Walk,
                aim_deg: 0.0,
                palette: i as u8,
                health: 80.0,
                frozen: false,
                poisoned: false,
                shielded: false,
                rope: Vec::new(),
                grave_floor: None,
                crouch: 0.0,
                flung: false,
                jetpack: false,
                doomed: false,
                leader: false,
                name: String::new(),
            };
            let mut s = SceneSnapshot {
                worms: vec![worm(0), worm(1)],
                worm_radius: 5.0,
                env_incoming: Some(("Earthquake".into(), 1)),
                ..snap()
            };
            s.turn.ready = Some(3.0);
            let mut h = HudState::default();
            h.announce_turn(&s, 0, id(0), Some("AI"), 1.0);
            h.on_events(
                &[
                    SimEvent::Damaged {
                        worm: id(1),
                        amount: 20,
                        source: DamageSource::Fall,
                    },
                    SimEvent::Died {
                        worm: id(1),
                        source: DamageSource::Drown,
                    },
                ],
                &s,
                1.0,
                &|_| String::new(),
            );
            let b = frame(&mut h, &s, &cam, Some(10.0), 1.1);
            let sizes: Vec<(String, f32)> = b
                .items
                .iter()
                .filter_map(|i| match i {
                    HudItem::Text { text, size, .. } => Some((text.clone(), *size)),
                    _ => None,
                })
                .collect();
            assert!(sizes.len() > 10, "{sizes:?}");
            for (t, sz) in &sizes {
                assert!(*sz >= MIN_TEXT - 1e-3, "{vp}: {t:?} at {sz} px");
            }
        }
    }

    #[test]
    fn fuel_gauge_shows_for_a_fuelled_ridden_vehicle_only() {
        // #271.
        let cam = Camera::new(Vec2::new(500.0, 500.0), 1.0, Vec2::new(1920.0, 1080.0));
        let me = tt_proto::WormId(tt_proto::EntityId {
            index: 0,
            generation: 0,
        });
        let heli = |fuel: f32, max: f32, rider| tt_render::scene::VehSnap {
            id: tt_proto::VehicleId(tt_proto::EntityId {
                index: 0,
                generation: 0,
            }),
            pos: Vec2::new(500.0, 500.0),
            radius: 11.0,
            facing: 1.0,
            sprite: "veh/helicopter".into(),
            fuel,
            fuel_max: max,
            rider,
            vel: Vec2::ZERO,
            grounded: true,
            tilt: None,
            health: 1.0,
        };
        let with = |v| SceneSnapshot {
            vehicles: vec![v],
            ..snap()
        };
        let label = |s: &SceneSnapshot| {
            texts(&build(s, &cam))
                .into_iter()
                .find(|t| t.starts_with("FUEL"))
        };
        assert_eq!(
            label(&with(heli(225.0, 900.0, Some(me)))).as_deref(),
            Some("FUEL 25%")
        );
        assert_eq!(
            label(&with(heli(900.0, 0.0, Some(me)))),
            None,
            "a tank needs no fuel"
        );
        assert_eq!(
            label(&with(heli(225.0, 900.0, None))),
            None,
            "nobody aboard"
        );
    }

    #[test]
    fn off_screen_crates_get_an_edge_marker() {
        // #345 / §11.2: crate pings.
        let cam = Camera::new(Vec2::new(500.0, 500.0), 1.0, Vec2::new(1920.0, 1080.0));
        let crate_at = |x: f32, y: f32| tt_render::scene::CrateSnap {
            id: tt_proto::CrateId(tt_proto::EntityId {
                index: 0,
                generation: 0,
            }),
            pos: Vec2::new(x, y),
            sprite: "crate/health",
            parachute: false,
            spied: None,
        };
        let icons = |s: &SceneSnapshot| -> Vec<Vec2> {
            build(s, &cam)
                .items
                .iter()
                .filter_map(|i| match i {
                    HudItem::Icon { region, center, .. } if region == "crate/health" => {
                        Some(*center)
                    }
                    _ => None,
                })
                .collect()
        };
        // On screen: no ping (the crate itself shows).
        let on = SceneSnapshot {
            crates: vec![crate_at(600.0, 500.0)],
            ..snap()
        };
        assert!(icons(&on).is_empty());
        // Far to the right: a marker on the right edge, at the crate's height.
        let off = SceneSnapshot {
            crates: vec![crate_at(5000.0, 500.0)],
            ..snap()
        };
        let m = icons(&off);
        assert_eq!(m.len(), 1);
        assert!(m[0].x > 1800.0 && m[0].x < 1920.0, "{:?}", m[0]);
        assert!((m[0].y - 540.0).abs() < 1.0, "{:?}", m[0]);
        // Edge maths: up-left stays inside the inset box, below the team bar.
        let (at, dir) = edge_marker(
            Vec2::new(-500.0, -900.0),
            Vec2::new(1920.0, 1080.0),
            40.0,
            120.0,
        )
        .expect("a marker");
        assert!(
            at.x >= 40.0 && at.y >= 120.0 && dir.x < 0.0 && dir.y < 0.0,
            "{at:?}"
        );
    }

    #[test]
    fn a_lit_jetpack_shows_its_fuel_under_the_worm() {
        // #341.
        let cam = Camera::new(Vec2::new(500.0, 500.0), 1.0, Vec2::new(1920.0, 1080.0));
        let me = tt_proto::WormId(tt_proto::EntityId {
            index: 0,
            generation: 0,
        });
        let worm = tt_render::scene::WormSnap {
            id: me,
            pos: Vec2::new(500.0, 500.0),
            vel: Vec2::ZERO,
            facing: 1.0,
            mode: tt_sim::worm::MovementMode::Jetpack,
            aim_deg: 0.0,
            palette: 0,
            health: 80.0,
            frozen: false,
            poisoned: false,
            shielded: false,
            rope: Vec::new(),
            grave_floor: None,
            crouch: 0.0,
            flung: false,
            jetpack: false,
            doomed: false,
            leader: false,
            name: String::new(),
        };
        let with = |fuel| {
            let base = snap();
            SceneSnapshot {
                worms: vec![worm.clone()],
                worm_radius: 5.0,
                turn: TurnSnap {
                    jet_fuel: fuel,
                    ..base.turn.clone()
                },
                ..base
            }
        };
        let label = |s: &SceneSnapshot| {
            texts(&build(s, &cam))
                .into_iter()
                .find(|t| t.starts_with("FUEL"))
        };
        assert_eq!(label(&with(Some(0.4))).as_deref(), Some("FUEL 40%"));
        assert_eq!(label(&with(None)), None);
    }

    #[test]
    fn vehicles_are_drawn_in_proportion_to_their_hull() {
        // #537: the frame is VEHICLE_ART × the hull's diameter tall, aspect kept.
        use tt_render::scene::{vehicle_draw_size, VEHICLE_ART};
        let s = vehicle_draw_size(Vec2::new(28.0, 32.0), 13.0);
        let h = 26.0 * VEHICLE_ART;
        assert!(
            (s.y - h).abs() < 1e-3 && (s.x - h * 28.0 / 32.0).abs() < 1e-3,
            "{s}"
        );
    }

    #[test]
    fn mono_teams_differ_by_brightness_and_read_on_the_plate() {
        // #125: in mono, team identity is the glyph plus a brightness step, never hue.
        use tt_render::style::{GraphicsStyle, SEPIA};
        let mono = GraphicsStyle::Mono { tint: SEPIA };
        let lin = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let lum = |c: Rgba| 0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2]);
        let lstar = |y: f32| {
            if y > 0.008856 {
                116.0 * y.cbrt() - 16.0
            } else {
                903.3 * y
            }
        };
        let plate = lum(PLATE);
        let mut levels = Vec::new();
        for p in 0..8u8 {
            let c = plate_text(p, 1.0, mono);
            assert!(c[0] == c[1] && c[1] == c[2], "team {p}: grey, no hue");
            let y = lum(c);
            let ratio = (y + 0.05) / (plate + 0.05);
            assert!(ratio >= 3.0, "team {p}: {ratio:.2}:1 on the plate");
            levels.push(lstar(y));
        }
        for i in 0..levels.len() {
            for j in i + 1..levels.len() {
                let d = (levels[i] - levels[j]).abs();
                assert!(d >= 8.0, "teams {i} and {j}: only ΔL* {d:.1} apart");
            }
        }
        // Classic keeps the Okabe–Ito hues, lightened for the plate.
        let c = plate_text(0, 1.0, GraphicsStyle::Classic);
        assert!(c[0] != c[2], "classic team 0 has a hue");
    }
}
