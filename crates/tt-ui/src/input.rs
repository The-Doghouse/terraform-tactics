//! Keyboard → [`PlayerInput`] mapping with rebindable actions (CLAUDE.md §11.3, §12.4).
//!
//! - [`Action`]: everything a key can do, grouped by context.
//! - [`Bindings`]: action → keys, defaults per §11.3, saved in `settings.ron` ([`Settings`]).
//!   Keys are named like winit's `KeyCode` variants (`"ArrowLeft"`, `"Space"`, `"KeyE"`,
//!   `"Digit1"`), so this crate never depends on winit.
//! - [`InputMapper`]: tracks held keys. Each sim tick it produces one [`PlayerInput`] (held
//!   actions → [`Buttons`], pressed actions → at most one queued [`Command`]) plus the
//!   [`UiAction`]s for presentation (camera, menus).
//! - **Targeting** (§11.4, keyboard-complete): when the selected weapon aims with a cursor
//!   ([`CursorMode`]), holding `Cursor` (Ctrl) turns the arrow keys into cursor movement
//!   (Shift: ¼ speed). The arrows then stop reaching the worm. A `FreeCursor` weapon fires
//!   on `Fire` (Enter) or `ConfirmTarget`, which sends `Command::Target`. A `Trajectory`
//!   weapon (homing) commits the target when Ctrl is released, then charges and fires as
//!   usual. A mouse click ([`InputMapper::click_target`]) places and confirms in one step.
//!   The cursor is presentation state; only the `Target` command reaches the sim.
//! - [`LocalEcho`]: presentation-only prediction of the local player's aim/facing between
//!   sim ticks (§12.4). **It never touches `World`.**
//!
//! Keys can be shared across groups when the contexts never overlap (digits are fuse
//! seconds while a timed weapon is selected and category hotkeys otherwise; `E` cycles
//! weapons on foot and toggles a vehicle beside one). [`Bindings::conflicts`] only reports
//! clashes inside one group.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use tt_proto::{AimAngle, Buttons, Command, PlayerInput};

/// A key name in winit `KeyCode` spelling, e.g. `"ArrowLeft"`, `"Space"`, `"KeyE"`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct KeyName(pub String);

impl From<&str> for KeyName {
    fn from(s: &str) -> Self {
        KeyName(s.to_string())
    }
}

/// Context group: bindings clash only within a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[allow(missing_docs)]
pub enum Group {
    Movement,
    Weapons,
    Firing,
    Targeting,
    Vehicles,
    Utility,
}

impl Group {
    /// Every group, in the order the Settings screen lists them.
    pub const ALL: [Group; 6] = [
        Group::Movement,
        Group::Weapons,
        Group::Firing,
        Group::Targeting,
        Group::Vehicles,
        Group::Utility,
    ];

    /// Its heading's string key (#556).
    pub fn label_key(self) -> &'static str {
        match self {
            Group::Movement => "group-movement",
            Group::Weapons => "group-weapons",
            Group::Firing => "group-firing",
            Group::Targeting => "group-targeting",
            Group::Vehicles => "group-vehicles",
            Group::Utility => "group-utility",
        }
    }
}

/// Everything a key can do (§11.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[allow(missing_docs)]
pub enum Action {
    // Movement
    WalkLeft,
    WalkRight,
    AimUp,
    AimDown,
    Fine,
    Jump,
    BackJump,
    // Weapons
    WeaponGrid,
    Category(u8),  // 1–9
    QuickSlot(u8), // F1–F10 → 0–9 by default; 10 and 11 can be bound
    PrevWeapon,
    NextWeapon,
    CycleVariant,
    /// Swap back to the weapon held before this one (#501).
    LastWeapon,
    /// Open or close the weapon wheel (#522).
    WeaponWheel,
    // Firing
    Fire,
    Fuse(u8), // 1–5
    // Targeting
    Cursor,
    ConfirmTarget,
    // Vehicles
    ToggleVehicle,
    VehicleUp,
    VehicleDown,
    VehicleLeft,
    VehicleRight,
    // Utility
    CenterCamera,
    CycleOwnWorms,
    ToggleTrajectory,
    Pause,
    Console,
    Bookmark,
    /// Open the chat line (§11.2).
    Chat,
    /// Zoom the camera in (#260).
    ZoomIn,
    /// Zoom the camera out.
    ZoomOut,
    /// Toggle the whole-map view.
    MapView,
    /// Show or hide the controls card (#266).
    Help,
    /// Play the next emote (#516): a wave, a laugh, a point, a dance.
    Emote,
    /// Open the weapon pane on its Craft tab (ADR 0005, #609).
    Craft,
}

impl Action {
    /// Its name's string key (`action-…` in the i18n tables) and the number it carries,
    /// if any, as the `n` argument (#556): "Weapon row 3", "Quick slot F2", "Fuse 4 s".
    pub fn label_key(self) -> (&'static str, Option<u8>) {
        use Action::*;
        let k = match self {
            WalkLeft => "action-walk-left",
            WalkRight => "action-walk-right",
            AimUp => "action-aim-up",
            AimDown => "action-aim-down",
            Fine => "action-fine",
            Jump => "action-jump",
            BackJump => "action-back-jump",
            WeaponGrid => "action-weapon-grid",
            Category(n) => return ("action-category", Some(n)),
            QuickSlot(n) => return ("action-quick-slot", Some(n + 1)),
            PrevWeapon => "action-prev-weapon",
            NextWeapon => "action-next-weapon",
            CycleVariant => "action-cycle-variant",
            LastWeapon => "action-last-weapon",
            WeaponWheel => "action-weapon-wheel",
            Fire => "action-fire",
            Fuse(n) => return ("action-fuse", Some(n)),
            Cursor => "action-cursor",
            ConfirmTarget => "action-confirm-target",
            ToggleVehicle => "action-toggle-vehicle",
            VehicleUp => "action-vehicle-up",
            VehicleDown => "action-vehicle-down",
            VehicleLeft => "action-vehicle-left",
            VehicleRight => "action-vehicle-right",
            CenterCamera => "action-center-camera",
            CycleOwnWorms => "action-cycle-moles",
            ToggleTrajectory => "action-trajectory",
            Pause => "action-pause",
            Console => "action-console",
            Bookmark => "action-bookmark",
            Chat => "action-chat",
            ZoomIn => "action-zoom-in",
            ZoomOut => "action-zoom-out",
            MapView => "action-map-view",
            Help => "action-help",
            Emote => "action-emote",
            Craft => "action-craft",
        };
        (k, None)
    }

    /// The action's context group.
    pub fn group(self) -> Group {
        use Action::*;
        match self {
            WalkLeft | WalkRight | AimUp | AimDown | Fine | Jump | BackJump => Group::Movement,
            WeaponGrid | Category(_) | QuickSlot(_) | PrevWeapon | NextWeapon | CycleVariant
            | LastWeapon | WeaponWheel | Craft => Group::Weapons,
            Fire | Fuse(_) => Group::Firing,
            Cursor | ConfirmTarget => Group::Targeting,
            ToggleVehicle | VehicleUp | VehicleDown | VehicleLeft | VehicleRight => Group::Vehicles,
            CenterCamera | CycleOwnWorms | ToggleTrajectory | Pause | Console | Bookmark | Chat
            | ZoomIn | ZoomOut | MapView | Help | Emote => Group::Utility,
        }
    }

    /// Held-button contribution while the key is down.
    fn button(self) -> Buttons {
        use Action::*;
        match self {
            WalkLeft => Buttons::LEFT,
            WalkRight => Buttons::RIGHT,
            AimUp => Buttons::UP,
            AimDown => Buttons::DOWN,
            Fine => Buttons::FINE,
            Jump => Buttons::JUMP,
            BackJump => Buttons::BACK_JUMP,
            Fire => Buttons::FIRE,
            Cursor => Buttons::CURSOR,
            VehicleUp => Buttons::V_UP,
            VehicleDown => Buttons::V_DOWN,
            VehicleLeft => Buttons::V_LEFT,
            VehicleRight => Buttons::V_RIGHT,
            _ => Buttons::empty(),
        }
    }
}

/// Presentation-side actions (never sent to the sim).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum UiAction {
    WeaponGrid,
    Category(u8),
    PrevWeapon,
    NextWeapon,
    /// Swap back to the weapon held before (#501).
    LastWeapon,
    /// Open or close the weapon wheel (#522).
    WeaponWheel,
    /// Weapon grid open: put the highlighted weapon on quick slot `n` (#501).
    AssignSlot(u8),
    CenterCamera,
    CycleOwnWorms,
    ToggleTrajectory,
    Pause,
    Console,
    Bookmark,
    /// Open the chat line.
    Chat,
    /// Ctrl+Tab with a cursor weapon: jump the cursor to the next enemy (#262).
    NextTarget,
    /// Zoom in.
    ZoomIn,
    /// Zoom out.
    ZoomOut,
    /// Toggle the whole-map view.
    MapView,
    /// Show or hide the controls card (#266).
    Help,
    /// Play the next emote (#516).
    Emote,
    ConfirmTarget,
    /// Weapon grid open: move its cursor `(dx, dy)`.
    GridMove(i8, i8),
    /// Weapon grid open: select the highlighted weapon (Enter/Space).
    GridConfirm,
    /// Weapon grid open: close it (Esc).
    GridClose,
    /// Weapon pane open: switch between its Weapons and Craft tabs (Q/E, #609).
    GridTab(i8),
    /// Open the weapon pane on its Craft tab (#609).
    CraftPane,
}

/// Action → keys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Bindings(pub BTreeMap<Action, Vec<KeyName>>);

impl Default for Bindings {
    /// §11.3 defaults.
    fn default() -> Self {
        use Action::*;
        let mut m: BTreeMap<Action, Vec<KeyName>> = BTreeMap::new();
        let mut bind = |a: Action, keys: &[&str]| {
            m.insert(a, keys.iter().map(|k| KeyName::from(*k)).collect());
        };
        // A gamepad mirrors the keyboard (#67): `Pad*` names from tt-app's gilrs bridge go
        // through the same mapper, so pads rebind like keys.
        // WASD first (#478), the arrows as well.
        bind(
            WalkLeft,
            &["KeyA", "ArrowLeft", "PadDPadLeft", "PadStickLeft"],
        );
        bind(
            WalkRight,
            &["KeyD", "ArrowRight", "PadDPadRight", "PadStickRight"],
        );
        bind(AimUp, &["KeyW", "ArrowUp", "PadDPadUp", "PadStickUp"]);
        bind(
            AimDown,
            &["KeyS", "ArrowDown", "PadDPadDown", "PadStickDown"],
        );
        bind(Fine, &["ShiftLeft", "ShiftRight", "PadLeftTrigger2"]);
        bind(Jump, &["Space", "PadSouth"]);
        bind(BackJump, &["Backspace", "PadEast"]);
        bind(WeaponGrid, &["Tab", "PadNorth"]);
        bind(WeaponWheel, &["PadRightThumb"]);
        for d in 1..=9u8 {
            bind(Category(d), &[&format!("Digit{d}")]);
        }
        // F1–F10: F11 is fullscreen (#425), and F12 is left free.
        for f in 0..10u8 {
            bind(QuickSlot(f), &[&format!("F{}", f + 1)]);
        }
        bind(PrevWeapon, &["KeyQ", "PadLeftTrigger"]);
        bind(LastWeapon, &["Backquote"]);
        bind(NextWeapon, &["KeyE", "PadRightTrigger"]);
        bind(CycleVariant, &["KeyR"]);
        // Space jumps and Enter fires (#407): jumping is the reflex, so it gets the big key.
        // F as well (#478): with WASD, Space, Q/E and Tab the left hand plays it all.
        bind(Fire, &["Enter", "KeyF", "NumpadEnter", "PadRightTrigger2"]);
        for s in 1..=5u8 {
            bind(Fuse(s), &[&format!("Digit{s}")]);
        }
        bind(Cursor, &["ControlLeft", "ControlRight", "PadWest"]);
        bind(ConfirmTarget, &[]); // left click (mouse), or Fire (Enter) while targeting
        bind(ToggleVehicle, &["KeyE", "PadRightTrigger"]);
        bind(VehicleUp, &["KeyW"]);
        bind(VehicleDown, &["KeyS"]);
        bind(VehicleLeft, &["KeyA"]);
        bind(VehicleRight, &["KeyD"]);
        bind(CenterCamera, &["KeyZ", "PadSelect"]);
        bind(CycleOwnWorms, &["KeyX"]);
        bind(ToggleTrajectory, &["KeyC"]);
        bind(Pause, &["Escape", "PadStart"]);
        // Reserved for a dev console; unbound until one exists (#257).
        bind(Console, &[]);
        bind(Bookmark, &["F5"]);
        bind(Chat, &["KeyT"]);
        bind(Emote, &["KeyG"]);
        bind(Craft, &["KeyK"]);
        bind(ZoomIn, &["Equal", "NumpadAdd"]);
        bind(ZoomOut, &["Minus", "NumpadSubtract"]);
        bind(MapView, &["KeyV"]);
        bind(Help, &["KeyH"]);
        Bindings(m)
    }
}

impl Bindings {
    /// Actions bound to `key`.
    pub fn actions_for<'a>(&'a self, key: &'a KeyName) -> impl Iterator<Item = Action> + 'a {
        self.0
            .iter()
            .filter(move |(_, keys)| keys.contains(key))
            .map(|(a, _)| *a)
    }

    /// Keys bound to more than one action **within the same group**. The F5 bookmark and the
    /// F5 quick slot are a known default overlap across groups and are not reported.
    pub fn conflicts(&self) -> Vec<(KeyName, Vec<Action>)> {
        let mut by_key: BTreeMap<(&KeyName, Group), Vec<Action>> = BTreeMap::new();
        for (a, keys) in &self.0 {
            for k in keys {
                by_key.entry((k, a.group())).or_default().push(*a);
            }
        }
        by_key
            .into_iter()
            .filter(|(_, v)| v.len() > 1)
            .map(|((k, _), v)| (k.clone(), v))
            .collect()
    }
}

/// User settings file (`settings.ron`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Key bindings.
    pub bindings: Bindings,
    /// Weapon ids on the F1–F12 quick slots.
    pub quick_slots: Vec<Option<String>>,
    /// Per-bus volumes, linear `0..=1` (§16).
    pub audio: AudioSettings,
    /// The controls card was dismissed once; it no longer opens by itself (#266).
    pub seen_controls: bool,
    /// HUD text scale (§11.4 text scaling), `1.0..=2.0` (#160).
    pub hud_scale: f32,
    /// Interface language (`tt_ui::i18n::LANGUAGES`; unknown codes are English, #69).
    pub language: String,
    /// The first-turn tutorial was finished or turned off (#68).
    pub tutorial_done: bool,
    /// How the game looks (§10.5, #121).
    pub graphics: GraphicsSettings,
    /// Show ping, input delay and lag in online matches (#366).
    pub net_stats: bool,
    /// Go straight to the menu, without the title card (#422).
    pub skip_intro: bool,
    /// Borderless fullscreen (#425); F11 or Alt+Enter toggles it.
    pub fullscreen: bool,
    /// Aim by pointing (#522): the mouse pointer, or a pad's right stick, sets the aim of an
    /// angle-aimed weapon, and the left mouse button fires. The keys always work too.
    pub pointer_aim: bool,
    /// Pad rumble strength (#522), `0` (off) to `1`.
    pub rumble: f32,
    /// Screen shake strength (#590), `0` (off) to `1`: blasts' shake and kick, landings.
    pub shake: f32,
    /// The last local match's choices (#534): Quick Match and the custom match screen start
    /// from them.
    pub last_match: LastMatch,
    /// How each mole's health shows over it (#572).
    pub health_display: HealthDisplay,
    /// The battles Quick Match's deals were played lately, `scheme/map`, newest last
    /// (#690): the next deal steers away from them.
    pub recent_battles: Vec<String>,
}

/// The choices of the last local match started from the menu (`settings.ron`
/// `last_match`, #534). Quick Match uses the scheme, AI level and size; the custom match
/// screen restores all of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastMatch {
    /// Scheme preset id.
    pub scheme: String,
    /// AI tier, 1–5.
    pub ai_level: u8,
    /// Teams, 2–8.
    pub teams: u8,
    /// AI teams (the last ones).
    pub ai_teams: u8,
    /// Map type (`None`: the scheme's).
    pub map: Option<String>,
    /// Theme (`None`: the scheme's).
    pub theme: Option<String>,
    /// Map size (`small`, `medium`, `large`, `huge`).
    pub size: String,
    /// Match modifiers rolled per match (#532), 0–3.
    pub modifiers: u8,
}

impl Default for LastMatch {
    fn default() -> Self {
        LastMatch {
            scheme: "intermediate".into(),
            ai_level: 3,
            teams: 2,
            ai_teams: 1,
            map: None,
            theme: None,
            size: "small".into(),
            modifiers: 1,
        }
    }
}

/// How a mole's health shows on its nameplate (`settings.ron` `health_display`, #572).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum HealthDisplay {
    /// A bar in the team's colour with the number beside it.
    #[default]
    BarAndNumber,
    /// The bar alone.
    Bar,
    /// The number alone (the old plates).
    Number,
}

impl HealthDisplay {
    /// Every choice, in the Settings screen's order.
    pub const ALL: [HealthDisplay; 3] = [
        HealthDisplay::BarAndNumber,
        HealthDisplay::Bar,
        HealthDisplay::Number,
    ];

    /// The i18n key naming it.
    pub fn key(self) -> &'static str {
        match self {
            HealthDisplay::BarAndNumber => "settings-health-bar-number",
            HealthDisplay::Bar => "settings-health-bar",
            HealthDisplay::Number => "settings-health-number",
        }
    }
}

/// Graphics settings (`settings.ron` `graphics`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GraphicsSettings {
    /// The style: `classic`, `pixel8`, `vector`, `flat` or `mono` (unknown = classic).
    pub style: String,
    /// The `mono` style's tint, `#rrggbb`.
    pub mono_tint: String,
    /// How much the renderer spends a frame (#587): `Auto` picks by measured frame time.
    pub quality: QualitySetting,
}

impl Default for GraphicsSettings {
    fn default() -> Self {
        GraphicsSettings {
            style: "classic".into(),
            mono_tint: "#d9b38c".into(),
            quality: QualitySetting::Auto,
        }
    }
}

/// The graphics quality setting (#587).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum QualitySetting {
    /// Start at the best the machine kept up with before, and step down if frames run long.
    #[default]
    Auto,
    /// Always [`tt_render::Quality::High`].
    High,
    /// Always [`tt_render::Quality::Medium`].
    Medium,
    /// Always [`tt_render::Quality::Low`].
    Low,
}

impl QualitySetting {
    /// Every setting, in the order the Settings screen lists them.
    pub const ALL: [QualitySetting; 4] = [
        QualitySetting::Auto,
        QualitySetting::High,
        QualitySetting::Medium,
        QualitySetting::Low,
    ];

    /// The fixed tier, or `None` for `Auto`.
    pub fn fixed(self) -> Option<tt_render::Quality> {
        match self {
            QualitySetting::Auto => None,
            QualitySetting::High => Some(tt_render::Quality::High),
            QualitySetting::Medium => Some(tt_render::Quality::Medium),
            QualitySetting::Low => Some(tt_render::Quality::Low),
        }
    }

    /// The string key of its name on the Settings screen.
    pub fn label_key(self) -> &'static str {
        match self {
            QualitySetting::Auto => "quality-auto",
            QualitySetting::High => "quality-high",
            QualitySetting::Medium => "quality-medium",
            QualitySetting::Low => "quality-low",
        }
    }
}

impl GraphicsSettings {
    /// The style these settings name (classic if unknown; sepia if the tint is bad).
    pub fn style(&self) -> tt_render::style::GraphicsStyle {
        let tint = tt_render::style::parse_hex(&self.mono_tint).unwrap_or(tt_render::style::SEPIA);
        tt_render::style::GraphicsStyle::from_id(&self.style, tint).unwrap_or_default()
    }
}

/// Volume settings (`settings.ron`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    /// Everything.
    pub master: f32,
    /// Weapons, explosions, pickups.
    pub sfx: f32,
    /// Speech.
    pub voice: f32,
    /// Music.
    pub music: f32,
    /// Ambient beds.
    pub ambience: f32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        AudioSettings {
            master: 0.8,
            sfx: 1.0,
            voice: 0.8,
            music: 0.6,
            ambience: 0.5,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        let mut quick_slots = vec![None; 12];
        quick_slots[0] = Some("bazooka".into());
        quick_slots[1] = Some("grenade".into());
        quick_slots[2] = Some("shotgun".into());
        Settings {
            bindings: Bindings::default(),
            quick_slots,
            audio: AudioSettings::default(),
            seen_controls: false,
            hud_scale: 1.0,
            language: crate::i18n::FALLBACK.to_owned(),
            tutorial_done: false,
            graphics: GraphicsSettings::default(),
            net_stats: true,
            skip_intro: false,
            fullscreen: false,
            pointer_aim: true,
            rumble: 1.0,
            shake: 1.0,
            last_match: LastMatch::default(),
            health_display: HealthDisplay::default(),
            recent_battles: Vec::new(),
        }
    }
}

/// Settings I/O failure.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// File system.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// RON syntax.
    #[error("{0}")]
    Parse(#[from] ron::error::SpannedError),
    /// Serialization.
    #[error("{0}")]
    Write(#[from] ron::Error),
}

impl Settings {
    /// Parse `settings.ron` text. Missing fields take defaults.
    pub fn from_ron(src: &str) -> Result<Settings, SettingsError> {
        let mut s: Settings = ron::from_str(src)?;
        s.migrate();
        Ok(s)
    }

    /// Bring settings saved by older versions up to date. The file stores every binding, so
    /// a player who saved before #407 still had Space firing and Enter jumping. If those two
    /// are exactly the old defaults, they become the new ones (#416); anything the player
    /// chose is kept.
    fn migrate(&mut self) {
        let keys = |k: &[&str]| k.iter().map(|k| KeyName::from(*k)).collect::<Vec<_>>();
        let m = &mut self.bindings.0;
        let old_jump = keys(&["Enter", "NumpadEnter", "PadSouth"]);
        let old_fire = keys(&["Space", "PadRightTrigger2"]);
        if m.get(&Action::Jump) == Some(&old_jump) && m.get(&Action::Fire) == Some(&old_fire) {
            let new = Bindings::default().0;
            for a in [Action::Jump, Action::Fire] {
                if let Some(k) = new.get(&a) {
                    m.insert(a, k.clone());
                }
            }
        }
        // Movement was on the arrows alone before WASD (#478).
        let new = Bindings::default().0;
        for (a, old) in [
            (
                Action::WalkLeft,
                ["ArrowLeft", "PadDPadLeft", "PadStickLeft"],
            ),
            (
                Action::WalkRight,
                ["ArrowRight", "PadDPadRight", "PadStickRight"],
            ),
            (Action::AimUp, ["ArrowUp", "PadDPadUp", "PadStickUp"]),
            (
                Action::AimDown,
                ["ArrowDown", "PadDPadDown", "PadStickDown"],
            ),
        ] {
            if m.get(&a) == Some(&keys(&old)) {
                if let Some(k) = new.get(&a) {
                    m.insert(a, k.clone());
                }
            }
        }
        // Saves from before #501 lack the last-weapon key: give it its default if free.
        if !m.contains_key(&Action::LastWeapon) {
            let taken = m
                .values()
                .flatten()
                .any(|k| *k == KeyName::from("Backquote"));
            if !taken {
                m.insert(Action::LastWeapon, keys(&["Backquote"]));
            }
        }
        // Saves from before #516 lack the emote key: give it its default if free.
        if !m.contains_key(&Action::Emote) {
            let taken = m.values().flatten().any(|k| *k == KeyName::from("KeyG"));
            if !taken {
                m.insert(Action::Emote, keys(&["KeyG"]));
            }
        }
        // Saves from before #609 lack the craft key: give it its default if free.
        if !m.contains_key(&Action::Craft) {
            let taken = m.values().flatten().any(|k| *k == KeyName::from("KeyK"));
            if !taken {
                m.insert(Action::Craft, keys(&["KeyK"]));
            }
        }
        // F11 and F12 were quick slots before F11 became fullscreen (#425).
        for (slot, key) in [(10u8, "F11"), (11, "F12")] {
            if m.get(&Action::QuickSlot(slot)) == Some(&keys(&[key])) {
                m.remove(&Action::QuickSlot(slot));
            }
        }
    }

    /// Serialize as pretty RON.
    pub fn to_ron(&self) -> Result<String, SettingsError> {
        Ok(ron::ser::to_string_pretty(
            self,
            ron::ser::PrettyConfig::default(),
        )?)
    }

    /// Load from `path` (through [`crate::storage`], so `localStorage` in the browser), or
    /// defaults if the file does not exist.
    pub fn load_or_default(path: &std::path::Path) -> Result<Settings, SettingsError> {
        match crate::storage::read_to_string(path) {
            Ok(s) => Settings::from_ron(&s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e.into()),
        }
    }
}

/// What the local input produced for one sim tick.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickOutput {
    /// For the sim (via the host).
    pub input: PlayerInput,
}

/// How the selected weapon uses the targeting cursor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorMode {
    /// No cursor.
    #[default]
    None,
    /// The cursor is the shot: confirming it fires (air strikes, teleport, girders).
    Free,
    /// The cursor picks a homing target; firing is separate.
    Trajectory,
}

impl CursorMode {
    /// Cursor mode for a weapon's aim mode.
    pub fn of<N>(aim: &tt_content::weapon::AimMode<N>) -> CursorMode {
        match aim {
            tt_content::weapon::AimMode::FreeCursor => CursorMode::Free,
            tt_content::weapon::AimMode::Trajectory => CursorMode::Trajectory,
            _ => CursorMode::None,
        }
    }
}

/// Cursor speed with Ctrl + arrows, world px per second (Shift: a quarter).
pub const CURSOR_SPEED: f32 = 480.0;

/// Context the mapper needs to turn presses into commands.
#[derive(Clone, Copy, Debug, Default)]
pub struct MapContext<'a> {
    /// The selected weapon has an adjustable fuse (digits mean fuse seconds).
    pub timed_weapon: bool,
    /// How the selected weapon uses the cursor.
    pub cursor: CursorMode,
    /// Resolves weapon ids for quick slots.
    pub weapons: Option<&'a tt_content::WeaponTable>,
    /// Map size, world px: the cursor stays on the map.
    pub bounds: Option<[f32; 2]>,
    /// The active worm rides a vehicle or stands by an empty one, so E (shared by
    /// `ToggleVehicle` and `NextWeapon`) gets in or out instead of cycling weapons (#153).
    pub vehicle_toggle: bool,
}

/// Tracks held keys and turns them into per-tick inputs and UI actions.
#[derive(Clone, Debug, Default)]
pub struct InputMapper {
    /// Active settings.
    pub settings: Settings,
    held: BTreeSet<KeyName>,
    pressed: Vec<Action>,
    commands: VecDeque<Command>,
    /// Targeting cursor (world px) while the selected weapon uses one.
    cursor: Option<[f32; 2]>,
    /// The cursor moved since the target was last committed (Trajectory).
    cursor_dirty: bool,
    /// The player has moved the cursor since it appeared (the camera follows it then).
    cursor_moved: bool,
    /// The weapon grid is open: arrows, Enter, Space and Esc drive it, not the worm.
    grid_open: bool,
    /// Keys that were held while the grid closed. They stay invisible to the sim until
    /// released, so the Enter/Space that confirmed the grid can't also jump or fire.
    swallowed: BTreeSet<KeyName>,
    /// The local active worm rides a vehicle: a key bound to both aiming and a vehicle
    /// control (W, S) drives the vehicle rather than also aiming (#478).
    riding: bool,
    /// The left mouse button holds FIRE (#522).
    mouse_fire: bool,
    /// Buttons pressed for the next tick only (#522): a tap of ←/→ that turns the worm
    /// toward the pointer.
    tap: Buttons,
}

impl InputMapper {
    /// A mapper with `settings`.
    pub fn new(settings: Settings) -> InputMapper {
        InputMapper {
            settings,
            ..InputMapper::default()
        }
    }

    /// A key went down (auto-repeat is ignored).
    pub fn key_down(&mut self, key: KeyName) {
        if self.held.insert(key.clone()) {
            let actions: Vec<Action> = self.settings.bindings.actions_for(&key).collect();
            self.pressed.extend(actions);
        }
    }

    /// A key went up.
    pub fn key_up(&mut self, key: &KeyName) {
        self.held.remove(key);
        self.swallowed.remove(key);
    }

    /// Release everything (window lost focus).
    pub fn clear(&mut self) {
        self.held.clear();
        self.swallowed.clear();
    }

    /// Queue a command directly (mouse targeting, weapon grid clicks).
    pub fn push_command(&mut self, c: Command) {
        self.commands.push_back(c);
    }

    /// Aim at `angle` (#522): replaces any aim still waiting in the queue, so pointing sends
    /// only the latest aim and never holds up another command for long.
    pub fn set_aim(&mut self, angle: AimAngle) {
        self.commands
            .retain(|c| !matches!(c, Command::SetAim { .. }));
        self.commands.push_back(Command::SetAim { angle });
    }

    /// Press `b` for the next tick only (#522).
    pub fn tap(&mut self, b: Buttons) {
        self.tap |= b;
    }

    /// The left mouse button is down or up (#522): it holds FIRE.
    pub fn set_mouse_fire(&mut self, down: bool) {
        self.mouse_fire = down;
    }

    /// The aim keys (↑/↓, or the pad's) are held: the keys have the aim, not the pointer.
    pub fn aiming_by_keys(&self) -> bool {
        self.held_buttons().intersects(Buttons::UP | Buttons::DOWN)
    }

    fn raw_buttons(&self) -> Buttons {
        let b = &self.settings.bindings;
        self.held
            .difference(&self.swallowed)
            .flat_map(|k| {
                let vehicle = self.riding && b.actions_for(k).any(|a| a.group() == Group::Vehicles);
                b.actions_for(k)
                    .filter(move |a| !(vehicle && matches!(a, Action::AimUp | Action::AimDown)))
            })
            .fold(Buttons::empty(), |b, a| b | a.button())
    }

    /// Tell the mapper whether the local active worm rides a vehicle (call each frame).
    pub fn set_riding(&mut self, riding: bool) {
        self.riding = riding;
    }

    /// Tell the mapper whether the weapon grid is open (call each frame).
    pub fn set_grid_open(&mut self, open: bool) {
        if self.grid_open && !open {
            // Whatever closed the grid (Enter, Space, a click, Esc) may still be held.
            self.swallowed.extend(self.held.iter().cloned());
        }
        self.grid_open = open;
    }

    /// Buttons currently held, as the sim sees them: while `Cursor` is held the arrows
    /// steer the cursor, not the worm; while the weapon grid is open, movement, jumps and
    /// fire drive the grid.
    pub fn held_buttons(&self) -> Buttons {
        let mut b = self.raw_buttons();
        if self.mouse_fire {
            b |= Buttons::FIRE;
        }
        if self.grid_open {
            return b
                - (Buttons::LEFT
                    | Buttons::RIGHT
                    | Buttons::UP
                    | Buttons::DOWN
                    | Buttons::JUMP
                    | Buttons::BACK_JUMP
                    | Buttons::FIRE);
        }
        if b.contains(Buttons::CURSOR) {
            b - (Buttons::LEFT | Buttons::RIGHT | Buttons::UP | Buttons::DOWN)
        } else {
            b
        }
    }

    /// The targeting cursor (world px), if the selected weapon uses one.
    pub fn cursor(&self) -> Option<[f32; 2]> {
        self.cursor
    }

    /// The cursor, once the player has moved it with the keyboard: the camera follows it
    /// so keyboard-only targeting can reach anywhere on the map (§11.4).
    pub fn steered_cursor(&self) -> Option<[f32; 2]> {
        self.cursor.filter(|_| self.cursor_moved)
    }

    /// Per-frame cursor update: shows it at `anchor` (the active worm) when a cursor weapon
    /// is selected, moves it with Ctrl + arrows, and commits a Trajectory target on Ctrl
    /// release. `dt` is wall-clock seconds.
    pub fn update_cursor(&mut self, dt: f32, ctx: &MapContext<'_>, anchor: [f32; 2]) {
        if ctx.cursor == CursorMode::None {
            self.cursor = None;
            self.cursor_dirty = false;
            self.cursor_moved = false;
            return;
        }
        let b = self.raw_buttons();
        let c = self.cursor.get_or_insert(anchor);
        if b.contains(Buttons::CURSOR) {
            let speed = CURSOR_SPEED * if b.contains(Buttons::FINE) { 0.25 } else { 1.0 };
            let dx = b.contains(Buttons::RIGHT) as i32 - b.contains(Buttons::LEFT) as i32;
            let dy = b.contains(Buttons::DOWN) as i32 - b.contains(Buttons::UP) as i32;
            if dx != 0 || dy != 0 {
                c[0] += dx as f32 * speed * dt;
                c[1] += dy as f32 * speed * dt;
                if let Some([w, h]) = ctx.bounds {
                    c[0] = c[0].clamp(0.0, w);
                    c[1] = c[1].clamp(0.0, h);
                }
                self.cursor_dirty = true;
                self.cursor_moved = true;
            }
        } else if self.cursor_dirty && ctx.cursor == CursorMode::Trajectory {
            let at = target_at(*c);
            self.commands.push_back(at);
            self.cursor_dirty = false;
        }
    }

    /// Put the cursor at `world` (px) without confirming: the mouse moved, or a jump to a
    /// target (#262). `steer` lets the camera follow it, as keyboard steering does; a
    /// Trajectory target commits on Ctrl release as usual. Ignored without a cursor weapon.
    pub fn place_cursor(&mut self, world: [f32; 2], ctx: &MapContext<'_>, steer: bool) {
        if ctx.cursor == CursorMode::None {
            return;
        }
        self.cursor = Some(world);
        if steer {
            self.cursor_moved = true;
            self.cursor_dirty = true;
        }
    }

    /// Mouse click at `world` (px): place the cursor there and confirm it (fires a
    /// `FreeCursor` weapon, sets a `Trajectory` target). Ignored without a cursor weapon.
    pub fn click_target(&mut self, world: [f32; 2], ctx: &MapContext<'_>) {
        if ctx.cursor == CursorMode::None {
            return;
        }
        self.cursor = Some(world);
        self.cursor_dirty = false;
        self.commands.push_back(target_at(world));
    }

    /// Drain presses since the last call into UI actions, queuing sim commands. Call once
    /// per rendered frame.
    pub fn take_ui_actions(&mut self, ctx: &MapContext<'_>) -> Vec<UiAction> {
        let mut ui = Vec::new();
        let pressed = std::mem::take(&mut self.pressed);
        // One key may carry both: the vehicle wins when there is one to use.
        let toggling = ctx.vehicle_toggle && pressed.contains(&Action::ToggleVehicle);
        for a in pressed {
            if self.grid_open {
                let grid = match a {
                    Action::WalkLeft => Some(UiAction::GridMove(-1, 0)),
                    Action::WalkRight => Some(UiAction::GridMove(1, 0)),
                    Action::AimUp => Some(UiAction::GridMove(0, -1)),
                    Action::AimDown => Some(UiAction::GridMove(0, 1)),
                    Action::Jump | Action::Fire | Action::ConfirmTarget => {
                        Some(UiAction::GridConfirm)
                    }
                    Action::Pause => Some(UiAction::GridClose),
                    Action::PrevWeapon => Some(UiAction::GridTab(-1)),
                    Action::NextWeapon => Some(UiAction::GridTab(1)),
                    Action::Craft => Some(UiAction::GridTab(1)),
                    _ => None,
                };
                if let Some(g) = grid {
                    ui.push(g);
                    continue;
                }
            }
            match a {
                // Confirming the cursor: Fire (Enter) fires a FreeCursor weapon at it.
                Action::Fire | Action::ConfirmTarget
                    if ctx.cursor == CursorMode::Free && self.cursor.is_some() =>
                {
                    if let Some(c) = self.cursor {
                        self.commands.push_back(target_at(c));
                    }
                    ui.push(UiAction::ConfirmTarget);
                }
                // With the grid open, digits jump to its rows, never set the fuse (#159).
                Action::Fuse(s) if ctx.timed_weapon && !self.grid_open => {
                    self.commands.push_back(Command::SetFuse { seconds: s })
                }
                Action::Category(d) if self.grid_open || !ctx.timed_weapon || d > 5 => {
                    ui.push(UiAction::Category(d))
                }
                // With the grid open, F-keys pin the highlighted weapon to that slot (#501).
                Action::QuickSlot(i) if self.grid_open => ui.push(UiAction::AssignSlot(i)),
                Action::QuickSlot(i) => {
                    let weapon = self
                        .settings
                        .quick_slots
                        .get(i as usize)
                        .cloned()
                        .flatten()
                        .and_then(|id| ctx.weapons.and_then(|t| t.id_of(&id)));
                    if let Some(weapon) = weapon {
                        self.commands.push_back(Command::SelectWeapon { weapon });
                    }
                }
                Action::CycleVariant => self.commands.push_back(Command::CycleVariant),
                // Ctrl+Tab while targeting jumps the cursor to the next enemy (#262).
                Action::WeaponGrid
                    if ctx.cursor != CursorMode::None
                        && self.raw_buttons().contains(Buttons::CURSOR) =>
                {
                    ui.push(UiAction::NextTarget)
                }
                Action::WeaponGrid => ui.push(UiAction::WeaponGrid),
                Action::PrevWeapon => ui.push(UiAction::PrevWeapon),
                Action::LastWeapon => ui.push(UiAction::LastWeapon),
                Action::WeaponWheel => ui.push(UiAction::WeaponWheel),
                Action::ToggleVehicle if toggling => {
                    self.commands.push_back(Command::ToggleVehicle)
                }
                Action::NextWeapon if !toggling => ui.push(UiAction::NextWeapon),
                Action::CenterCamera => ui.push(UiAction::CenterCamera),
                Action::CycleOwnWorms => ui.push(UiAction::CycleOwnWorms),
                Action::ToggleTrajectory => ui.push(UiAction::ToggleTrajectory),
                Action::Pause => ui.push(UiAction::Pause),
                Action::Console => ui.push(UiAction::Console),
                Action::Bookmark => ui.push(UiAction::Bookmark),
                Action::Chat => ui.push(UiAction::Chat),
                Action::ZoomIn => ui.push(UiAction::ZoomIn),
                Action::ZoomOut => ui.push(UiAction::ZoomOut),
                Action::MapView => ui.push(UiAction::MapView),
                Action::Help => ui.push(UiAction::Help),
                Action::Emote => ui.push(UiAction::Emote),
                Action::Craft => ui.push(UiAction::CraftPane),
                Action::ConfirmTarget => ui.push(UiAction::ConfirmTarget),
                _ => {}
            }
        }
        ui
    }

    /// The input for the next sim tick: held buttons plus at most one queued command (the
    /// rest wait for later ticks, in order).
    pub fn next_tick(&mut self) -> TickOutput {
        let tap = std::mem::take(&mut self.tap);
        TickOutput {
            input: PlayerInput {
                buttons: self.held_buttons() | tap,
                command: self.commands.pop_front(),
            },
        }
    }
}

/// Aim by pointing (#522): the aim and facing that point a worm at `mole` toward `at`
/// (world px, y down), with the angle clamped to the weapon's `[lo, hi]` degrees. Within
/// 2 px of straight above or below the worm, it keeps `facing`.
pub fn point_aim(mole: [f32; 2], at: [f32; 2], facing: i32, lo: f32, hi: f32) -> (AimAngle, i32) {
    let dx = at[0] - mole[0];
    let up = mole[1] - at[1];
    let facing = if dx.abs() < 2.0 {
        facing
    } else if dx < 0.0 {
        -1
    } else {
        1
    };
    let deg = up.atan2(dx.abs()).to_degrees().clamp(lo, hi);
    (AimAngle((deg * 100.0).round() as i16), facing)
}

fn target_at(c: [f32; 2]) -> Command {
    let clamp = |v: f32| v.floor().clamp(i32::MIN as f32, i32::MAX as f32) as i32;
    Command::Target {
        at: tt_proto::IVec2::new(clamp(c[0]), clamp(c[1])),
    }
}

/// Presentation-only prediction of the local active worm (§12.4): the renderer shows the
/// predicted aim between sim ticks so key → visible response stays under 2 frames.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LocalEcho {
    /// Buttons held right now (not yet simulated).
    pub held: Buttons,
}

impl LocalEcho {
    /// Aim (degrees) to draw: the last simulated aim advanced by the held aim keys over
    /// `alpha` of a tick, at `deg_per_tick` (FINE: ¼), clamped to `[lo, hi]`.
    pub fn predicted_aim(
        &self,
        sim_aim: f32,
        alpha: f32,
        deg_per_tick: f32,
        lo: f32,
        hi: f32,
    ) -> f32 {
        let rate = if self.held.contains(Buttons::FINE) {
            deg_per_tick / 4.0
        } else {
            deg_per_tick
        };
        let dir = self.held.contains(Buttons::UP) as i32 - self.held.contains(Buttons::DOWN) as i32;
        (sim_aim + dir as f32 * rate * alpha.clamp(0.0, 1.0)).clamp(lo, hi)
    }

    /// Facing to draw: an arrow key turns the worm immediately, before the sim agrees.
    pub fn predicted_facing(&self, sim_facing: i32) -> i32 {
        match (
            self.held.contains(Buttons::LEFT),
            self.held.contains(Buttons::RIGHT),
        ) {
            (true, false) => -1,
            (false, true) => 1,
            _ => sim_facing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(s: &str) -> KeyName {
        KeyName::from(s)
    }

    #[test]
    fn defaults_cover_section_11_3_without_conflicts() {
        let b = Bindings::default();
        assert!(b.conflicts().is_empty(), "{:?}", b.conflicts());
        let find = |key: &str| b.actions_for(&k(key)).collect::<Vec<_>>();
        assert_eq!(find("Space"), [Action::Jump]);
        assert_eq!(find("Enter"), [Action::Fire]);
        assert_eq!(find("Backspace"), [Action::BackJump]);
        assert!(find("Digit3").contains(&Action::Fuse(3)));
        assert!(find("Digit3").contains(&Action::Category(3)));
        assert!(find("KeyE").contains(&Action::ToggleVehicle));
        assert_eq!(find("Tab"), [Action::WeaponGrid]);
    }

    #[test]
    fn pointing_aims_and_faces_and_the_mouse_fires() {
        // #522.
        let mole = [100.0, 100.0];
        // Up and to the right at 45°; to the left, facing left; clamped to the weapon.
        assert_eq!(
            point_aim(mole, [150.0, 50.0], -1, -90.0, 90.0),
            (AimAngle(4500), 1)
        );
        assert_eq!(
            point_aim(mole, [40.0, 100.0], 1, -90.0, 90.0),
            (AimAngle(0), -1)
        );
        assert_eq!(
            point_aim(mole, [120.0, 0.0], 1, -30.0, 60.0),
            (AimAngle(6000), 1)
        );
        // Straight overhead keeps the facing.
        assert_eq!(point_aim(mole, [100.5, 0.0], -1, -90.0, 90.0).1, -1);
        let mut m = InputMapper::new(Settings::default());
        // Only the latest aim waits; a weapon pick queued before it still goes first.
        m.push_command(Command::SkipTurn);
        m.set_aim(AimAngle(100));
        m.set_aim(AimAngle(200));
        assert_eq!(m.next_tick().input.command, Some(Command::SkipTurn));
        assert_eq!(
            m.next_tick().input.command,
            Some(Command::SetAim {
                angle: AimAngle(200)
            })
        );
        assert_eq!(m.next_tick().input.command, None);
        // A tap lasts one tick; the mouse button holds FIRE.
        m.tap(Buttons::LEFT);
        assert_eq!(m.next_tick().input.buttons, Buttons::LEFT);
        assert_eq!(m.next_tick().input.buttons, Buttons::empty());
        m.set_mouse_fire(true);
        assert!(m.next_tick().input.buttons.contains(Buttons::FIRE));
        m.set_mouse_fire(false);
        assert!(!m.next_tick().input.buttons.contains(Buttons::FIRE));
        // Holding an aim key takes the aim back from the pointer.
        assert!(!m.aiming_by_keys());
        m.key_down(k("KeyW"));
        assert!(m.aiming_by_keys());
    }

    #[test]
    fn wasd_walks_and_aims_and_drives_a_vehicle_when_riding() {
        let mut m = InputMapper::default();
        for (key, b) in [
            ("KeyA", Buttons::LEFT),
            ("KeyD", Buttons::RIGHT),
            ("KeyW", Buttons::UP),
            ("KeyS", Buttons::DOWN),
            ("ArrowLeft", Buttons::LEFT),
            ("ArrowUp", Buttons::UP),
        ] {
            m.key_down(k(key));
            assert!(m.held_buttons().contains(b), "{key}");
            m.key_up(&k(key));
        }
        // Riding: W climbs, it doesn't also aim; the arrows still aim.
        m.set_riding(true);
        m.key_down(k("KeyW"));
        assert!(m.held_buttons().contains(Buttons::V_UP));
        assert!(!m.held_buttons().contains(Buttons::UP));
        m.key_up(&k("KeyW"));
        m.key_down(k("ArrowUp"));
        assert!(m.held_buttons().contains(Buttons::UP));
    }

    #[test]
    fn arrows_only_movement_migrates_to_wasd() {
        let old = r#"(bindings: {
            WalkLeft: ["ArrowLeft", "PadDPadLeft", "PadStickLeft"],
            AimUp: ["ArrowUp", "PadDPadUp", "PadStickUp"],
            AimDown: ["ArrowDown"],
        })"#;
        let s = Settings::from_ron(old).expect("parse");
        let d = Bindings::default();
        assert_eq!(s.bindings.0[&Action::WalkLeft], d.0[&Action::WalkLeft]);
        assert_eq!(s.bindings.0[&Action::AimUp], d.0[&Action::AimUp]);
        // A player's own choice stays.
        assert_eq!(s.bindings.0[&Action::AimDown], vec![k("ArrowDown")]);
    }

    #[test]
    fn conflicts_are_reported_within_a_group() {
        let mut b = Bindings::default();
        b.0.insert(Action::Jump, vec![k("Space")]);
        b.0.insert(Action::AimUp, vec![k("Space")]);
        let c = b.conflicts();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].0, k("Space"));
    }

    #[test]
    fn held_keys_become_buttons() {
        let mut m = InputMapper::default();
        m.key_down(k("ArrowLeft"));
        m.key_down(k("ShiftLeft"));
        m.key_down(k("Enter"));
        assert_eq!(
            m.next_tick().input.buttons,
            Buttons::LEFT | Buttons::FINE | Buttons::FIRE
        );
        m.key_up(&k("Enter"));
        assert_eq!(m.next_tick().input.buttons, Buttons::LEFT | Buttons::FINE);
        m.clear();
        assert!(m.next_tick().input.buttons.is_empty());
    }

    #[test]
    fn digits_are_fuse_for_timed_weapons_and_categories_otherwise() {
        let mut m = InputMapper::default();
        m.key_down(k("Digit2"));
        let ui = m.take_ui_actions(&MapContext {
            timed_weapon: true,
            weapons: None,
            bounds: None,
            cursor: CursorMode::None,
            vehicle_toggle: false,
        });
        assert!(ui.is_empty());
        assert_eq!(
            m.next_tick().input.command,
            Some(Command::SetFuse { seconds: 2 })
        );
        m.key_up(&k("Digit2"));
        m.key_down(k("Digit2"));
        let ui = m.take_ui_actions(&MapContext::default());
        assert_eq!(ui, [UiAction::Category(2)]);
        assert_eq!(m.next_tick().input.command, None);
    }

    #[test]
    fn e_gets_in_or_out_of_a_vehicle_when_there_is_one_and_cycles_weapons_otherwise() {
        // #153: E is bound to both ToggleVehicle and NextWeapon.
        let mut m = InputMapper::default();
        m.key_down(k("KeyE"));
        let ui = m.take_ui_actions(&MapContext::default());
        assert_eq!(ui, [UiAction::NextWeapon]);
        assert_eq!(m.next_tick().input.command, None);
        m.key_up(&k("KeyE"));
        m.key_down(k("KeyE"));
        let ui = m.take_ui_actions(&MapContext {
            vehicle_toggle: true,
            ..MapContext::default()
        });
        assert!(ui.is_empty(), "no weapon cycling: {ui:?}");
        assert_eq!(m.next_tick().input.command, Some(Command::ToggleVehicle));
    }

    #[test]
    fn commands_queue_one_per_tick_and_repeat_is_ignored() {
        let mut m = InputMapper::default();
        m.key_down(k("KeyR"));
        m.key_down(k("KeyR")); // OS auto-repeat
        m.key_up(&k("KeyR"));
        m.key_down(k("KeyR"));
        m.take_ui_actions(&MapContext::default());
        assert_eq!(m.next_tick().input.command, Some(Command::CycleVariant));
        assert_eq!(m.next_tick().input.command, Some(Command::CycleVariant));
        assert_eq!(m.next_tick().input.command, None);
    }

    #[test]
    fn quick_slots_select_weapons_by_id() {
        let content = tt_content::load::workspace_content();
        let mut m = InputMapper::default();
        m.key_down(k("F2"));
        m.take_ui_actions(&MapContext {
            timed_weapon: false,
            weapons: Some(&content.weapons),
            bounds: None,
            cursor: CursorMode::None,
            vehicle_toggle: false,
        });
        let grenade = content.weapons.id_of("grenade").expect("grenade");
        assert_eq!(
            m.next_tick().input.command,
            Some(Command::SelectWeapon { weapon: grenade })
        );
    }

    #[test]
    fn settings_roundtrip_and_partial_files_take_defaults() {
        let s = Settings::default();
        let text = s.to_ron().expect("ser");
        assert_eq!(Settings::from_ron(&text).expect("de"), s);
        let partial = Settings::from_ron("(quick_slots: [Some(\"shotgun\")])").expect("partial");
        assert_eq!(partial.bindings, Bindings::default());
        assert_eq!(partial.quick_slots, [Some("shotgun".to_string())]);
    }

    #[test]
    fn echo_predicts_aim_and_facing() {
        let e = LocalEcho {
            held: Buttons::UP | Buttons::LEFT,
        };
        assert_eq!(e.predicted_aim(10.0, 0.5, 1.0, -90.0, 90.0), 10.5);
        assert_eq!(e.predicted_aim(90.0, 1.0, 1.0, -90.0, 90.0), 90.0);
        assert_eq!(e.predicted_facing(1), -1);
        let fine = LocalEcho {
            held: Buttons::DOWN | Buttons::FINE,
        };
        assert_eq!(fine.predicted_aim(0.0, 1.0, 1.0, -90.0, 90.0), -0.25);
        assert_eq!(fine.predicted_facing(1), 1);
    }

    fn ctx(cursor: CursorMode) -> MapContext<'static> {
        MapContext {
            cursor,
            ..MapContext::default()
        }
    }

    fn target(m: &mut InputMapper) -> Option<(i32, i32)> {
        match m.next_tick().input.command {
            Some(Command::Target { at }) => Some((at.x, at.y)),
            _ => None,
        }
    }

    #[test]
    fn keyboard_cursor_moves_without_walking_and_space_confirms() {
        let mut m = InputMapper::default();
        let c = ctx(CursorMode::Free);
        m.update_cursor(0.016, &c, [100.0, 200.0]);
        assert_eq!(m.cursor(), Some([100.0, 200.0]), "appears on the worm");
        m.key_down("ControlLeft".into());
        m.key_down("ArrowRight".into());
        m.key_down("ArrowUp".into());
        assert!(
            !m.held_buttons().intersects(Buttons::RIGHT | Buttons::UP),
            "arrows steer the cursor, not the worm"
        );
        m.update_cursor(0.5, &c, [0.0, 0.0]);
        assert_eq!(
            m.cursor(),
            Some([100.0 + CURSOR_SPEED * 0.5, 200.0 - CURSOR_SPEED * 0.5])
        );
        m.key_down("ShiftLeft".into());
        let before = m.cursor().expect("c");
        m.update_cursor(0.5, &c, [0.0, 0.0]);
        assert_eq!(
            m.cursor().expect("c")[0] - before[0],
            CURSOR_SPEED * 0.125,
            "fine"
        );
        for k in ["ControlLeft", "ArrowRight", "ArrowUp", "ShiftLeft"] {
            m.key_up(&k.into());
        }
        assert!(target(&mut m).is_none(), "moving alone does not fire");
        m.key_down("Enter".into());
        assert_eq!(m.take_ui_actions(&c), [UiAction::ConfirmTarget]);
        let x = (100.0 + CURSOR_SPEED * 0.5 + CURSOR_SPEED * 0.125).floor() as i32;
        assert_eq!(
            target(&mut m),
            Some((
                x,
                (200.0 - CURSOR_SPEED * 0.5 - CURSOR_SPEED * 0.125) as i32
            ))
        );
    }

    #[test]
    fn trajectory_commits_on_ctrl_release_and_fire_still_fires() {
        let mut m = InputMapper::default();
        let c = ctx(CursorMode::Trajectory);
        m.update_cursor(0.016, &c, [10.0, 10.0]);
        m.key_down("ControlLeft".into());
        m.key_down("ArrowDown".into());
        m.update_cursor(0.1, &c, [0.0, 0.0]);
        assert!(target(&mut m).is_none());
        m.key_up(&"ArrowDown".into());
        m.key_up(&"ControlLeft".into());
        m.update_cursor(0.016, &c, [0.0, 0.0]);
        assert_eq!(
            target(&mut m),
            Some((10, (10.0 + CURSOR_SPEED * 0.1) as i32))
        );
        m.update_cursor(0.016, &c, [0.0, 0.0]);
        assert!(target(&mut m).is_none(), "committed once");
        m.key_down("Enter".into());
        assert!(m.take_ui_actions(&c).is_empty());
        assert!(
            m.held_buttons().contains(Buttons::FIRE),
            "charging works as usual"
        );
    }

    #[test]
    fn click_places_and_confirms_only_for_cursor_weapons() {
        let mut m = InputMapper::default();
        m.click_target([5.5, 7.9], &ctx(CursorMode::None));
        assert!(target(&mut m).is_none());
        m.update_cursor(0.016, &ctx(CursorMode::None), [0.0, 0.0]);
        assert_eq!(m.cursor(), None);
        m.click_target([5.5, 7.9], &ctx(CursorMode::Free));
        assert_eq!(target(&mut m), Some((5, 7)));
        assert_eq!(m.cursor(), Some([5.5, 7.9]));
    }

    #[test]
    fn open_grid_takes_arrows_enter_and_esc_from_the_worm() {
        let mut m = InputMapper::default();
        m.set_grid_open(true);
        for k in ["ArrowDown", "ArrowRight", "Enter", "Escape"] {
            m.key_down(k.into());
        }
        assert!(
            !m.held_buttons()
                .intersects(Buttons::DOWN | Buttons::RIGHT | Buttons::JUMP),
            "the worm does not move"
        );
        let ui = m.take_ui_actions(&MapContext::default());
        assert_eq!(
            ui,
            [
                UiAction::GridMove(0, 1),
                UiAction::GridMove(1, 0),
                UiAction::GridConfirm,
                UiAction::GridClose
            ]
        );
        m.set_grid_open(false);
        // Keys still held as the grid closes stay with the grid until released (#152).
        assert!(m.held_buttons().is_empty());
        m.key_up(&"ArrowRight".into());
        m.key_down("ArrowRight".into());
        assert_eq!(m.held_buttons(), Buttons::RIGHT);
    }

    #[test]
    fn held_grid_confirm_neither_jumps_nor_fires_after_the_grid_closes() {
        for key in ["Enter", "Space"] {
            let mut m = InputMapper::default();
            m.set_grid_open(true);
            m.key_down(key.into());
            assert_eq!(
                m.take_ui_actions(&MapContext::default()),
                [UiAction::GridConfirm]
            );
            m.set_grid_open(false);
            // Held for several more ticks: the sim never sees it.
            for _ in 0..10 {
                assert!(m.next_tick().input.buttons.is_empty(), "{key}");
            }
            // Released and pressed again: a real jump/fire.
            m.key_up(&key.into());
            assert!(m.next_tick().input.buttons.is_empty());
            m.key_down(key.into());
            assert!(m
                .next_tick()
                .input
                .buttons
                .intersects(Buttons::JUMP | Buttons::FIRE));
        }
    }

    #[test]
    fn keyboard_cursor_stays_on_the_map_and_reports_being_steered() {
        let mut m = InputMapper::default();
        let c = MapContext {
            cursor: CursorMode::Free,
            bounds: Some([200.0, 100.0]),
            ..MapContext::default()
        };
        m.update_cursor(0.016, &c, [50.0, 50.0]);
        assert_eq!(
            m.steered_cursor(),
            None,
            "not moved yet: the camera stays on the worm"
        );
        m.key_down("ControlLeft".into());
        m.key_down("ArrowRight".into());
        m.key_down("ArrowUp".into());
        for _ in 0..120 {
            m.update_cursor(0.016, &c, [50.0, 50.0]);
        }
        assert_eq!(m.cursor(), Some([200.0, 0.0]), "clamped to the map (#156)");
        assert_eq!(m.steered_cursor(), Some([200.0, 0.0]));
        m.update_cursor(0.016, &MapContext::default(), [50.0, 50.0]);
        assert_eq!(m.steered_cursor(), None, "gone with the cursor weapon");
    }

    #[test]
    fn digits_jump_grid_rows_even_with_a_timed_weapon() {
        let mut m = InputMapper::default();
        m.set_grid_open(true);
        m.key_down("Digit3".into());
        let ui = m.take_ui_actions(&MapContext {
            timed_weapon: true,
            ..MapContext::default()
        });
        assert_eq!(ui, [UiAction::Category(3)]);
        assert_eq!(m.next_tick().input.command, None, "no SetFuse (#159)");
    }

    #[test]
    fn the_grid_turns_f_keys_into_pinning_and_backquote_swaps_back() {
        // #501.
        let mut m = InputMapper::new(Settings::default());
        m.set_grid_open(true);
        m.key_down(KeyName::from("F3"));
        let ctx = MapContext::default();
        assert_eq!(m.take_ui_actions(&ctx), [UiAction::AssignSlot(2)]);
        m.key_up(&KeyName::from("F3"));
        m.set_grid_open(false);
        m.key_down(KeyName::from("Backquote"));
        assert_eq!(m.take_ui_actions(&ctx), [UiAction::LastWeapon]);
        // An old save without the action gets it.
        let mut old = Settings::default();
        old.bindings.0.remove(&Action::LastWeapon);
        old.migrate();
        assert!(old.bindings.0.contains_key(&Action::LastWeapon));
    }

    #[test]
    fn settings_saved_before_407_get_the_new_jump_and_fire_keys() {
        let mut old = Settings::default();
        let keys = |k: &[&str]| k.iter().map(|k| KeyName::from(*k)).collect::<Vec<_>>();
        old.bindings
            .0
            .insert(Action::Jump, keys(&["Enter", "NumpadEnter", "PadSouth"]));
        old.bindings
            .0
            .insert(Action::Fire, keys(&["Space", "PadRightTrigger2"]));
        let back = Settings::from_ron(&old.to_ron().unwrap()).unwrap();
        assert_eq!(back.bindings, Bindings::default());
        // A player's own choice stays.
        let mut mine = old.clone();
        mine.bindings.0.insert(Action::Fire, keys(&["KeyF"]));
        let back = Settings::from_ron(&mine.to_ron().unwrap()).unwrap();
        assert_eq!(back.bindings.0[&Action::Fire], keys(&["KeyF"]));
        assert_eq!(
            back.bindings.0[&Action::Jump],
            keys(&["Enter", "NumpadEnter", "PadSouth"])
        );
    }

    #[test]
    fn f11_is_no_longer_a_quick_slot() {
        // #425: settings saved when F11 and F12 were quick slots lose them; F11 is fullscreen.
        let keys = |k: &[&str]| k.iter().map(|k| KeyName::from(*k)).collect::<Vec<_>>();
        let mut old = Settings::default();
        old.bindings.0.insert(Action::QuickSlot(10), keys(&["F11"]));
        old.bindings.0.insert(Action::QuickSlot(11), keys(&["F12"]));
        let back = Settings::from_ron(&old.to_ron().unwrap()).unwrap();
        assert_eq!(back.bindings, Bindings::default());
        assert!(!back
            .bindings
            .0
            .values()
            .any(|k| k.contains(&KeyName::from("F11"))));
    }
}
