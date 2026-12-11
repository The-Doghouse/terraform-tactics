//! Main menu, match setup, lobby and settings (§11.1, #63), in egui with the game's own
//! style ([`apply_style`]).
//!
//! The main screen is a hub of large tiles (#534): Quick Match starts a match against the AI
//! in one press, from the last match's choices; the rest open Custom match, Multiplayer
//! (same screen, host, join), Replays, the Workshop (the editors) and Settings.
//!
//! The menu is pure UI: [`Menu::show`] draws the current [`Screen`] and returns a
//! [`MenuAction`] when the player commits to something. The app performs it: it starts a
//! match from a [`MatchSetup`], saves settings, or quits. While a match is being set up,
//! hosting or joining can wait on other players, so the app shows the [`Screen::Lobby`]
//! screen (with the lobby code to share) until the match begins.
//!
//! Everything is keyboard-reachable (§11.4): Tab and Shift+Tab move between widgets, and
//! Enter or Space activate them. Esc goes back a screen. Text is at least 18 px.

use crate::input::{Action, AudioSettings, Bindings, KeyName, LastMatch, Settings};
use egui::{Color32, FontId, RichText, TextStyle};

/// The browser build, which hosts and joins other browsers over WebRTC (#401): hosting needs no address, and codes are pasted into the page's
/// panel rather than egui (which can't paste there).
pub const BROWSER: bool = cfg!(target_arch = "wasm32");

/// Map sizes offered.
pub const SIZES: [&str; 4] = ["small", "medium", "large", "huge"];

/// What the menu can offer: loaded schemes, map types and themes (ids and names).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    /// `(id, name)` of each scheme preset.
    pub schemes: Vec<(String, String)>,
    /// Map types, generators and imported maps alike (`--map` values).
    pub maps: Vec<String>,
    /// Theme ids.
    pub themes: Vec<String>,
}

/// How the match is played.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Net {
    /// Everyone on this machine.
    Local,
    /// Host for players joining over the network: listen on `bind`, or register at the
    /// relay at `bind` when `via_relay`.
    Host {
        /// `ADDR:PORT`.
        bind: String,
        /// Teams played remotely.
        remote: u8,
        /// `bind` is a relay (§12.3).
        via_relay: bool,
    },
    /// Join the match behind this lobby code.
    Join {
        /// The code the host shared.
        code: String,
    },
}

/// A match to start, as chosen in the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchSetup {
    /// Teams, 2–8.
    pub teams: u8,
    /// The last this-many teams are AI.
    pub ai_teams: u8,
    /// AI tier, 1–5.
    pub ai_level: u8,
    /// Scheme preset id.
    pub scheme: String,
    /// Map type (`None`: the scheme's).
    pub map: Option<String>,
    /// Theme (`None`: the scheme's).
    pub theme: Option<String>,
    /// One of [`SIZES`].
    pub size: String,
    /// Match seed.
    pub seed: u64,
    /// Local, host or join.
    pub net: Net,
    /// Match modifiers rolled from the seed (#532), 0–3.
    pub modifiers: u8,
}

impl Default for MatchSetup {
    fn default() -> Self {
        MatchSetup {
            teams: 2,
            ai_teams: 1,
            ai_level: 3,
            scheme: "intermediate".into(),
            map: None,
            theme: None,
            size: "small".into(),
            seed: 1,
            net: Net::Local,
            modifiers: 1,
        }
    }
}

/// Which screen is up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    /// The hub: Quick Match and a tile per mode (#534).
    Main,
    /// Quick Match's three battles to pick from (#690).
    Deal,
    /// Custom match setup for local play.
    Play,
    /// Same screen, host or join (#534).
    Multiplayer,
    /// The scheme and map editors (#534).
    Workshop,
    /// Match setup for hosting.
    Host,
    /// Enter a lobby code.
    Join,
    /// Volumes and controls.
    Settings,
    /// The scheme editor (§11.5).
    SchemeEditor,
    /// The map editor.
    MapEditor,
    /// Saved replays to watch (#362).
    Replays,
    /// Waiting for the match to begin: hosting (with the code to share) or joining.
    Lobby {
        /// What is happening ("Waiting for players", "Joining").
        status: String,
        /// The lobby code, once known.
        code: Option<String>,
        /// Why it failed, if it did (the player can go back).
        error: Option<String>,
    },
}

/// What the player committed to.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuAction {
    /// Start (or host, or join) this match.
    Start(MatchSetup),
    /// Save these settings.
    SaveSettings(Settings),
    /// Save this scheme as a preset.
    SaveScheme(Box<tt_content::scheme::Scheme>),
    /// Save this imported map (`content/maps/<id>.ron` and its PNG mask).
    SaveMap {
        /// The definition.
        def: tt_content::map::MapDef,
        /// The mask.
        mask: tt_content::map::Rgba,
    },
    /// Watch this saved replay (#362).
    WatchReplay(std::path::PathBuf),
    /// Leave the lobby screen (the app cancels what it was doing).
    CancelLobby,
    /// Exit the game.
    Quit,
}

/// The menu's state between frames.
#[derive(Clone, Debug)]
pub struct Menu {
    /// Current screen.
    pub screen: Screen,
    /// The match being set up.
    pub setup: MatchSetup,
    catalog: Catalog,
    host_bind: String,
    host_remote: u8,
    host_relay: bool,
    join_code: String,
    seed_text: String,
    /// The setup's map as a picture (#674), and the params it was drawn for.
    preview: Option<(tt_proto::MapParams, Option<Preview>)>,
    /// Quick Match's hand (#690) and its cards' map pictures (made one a frame).
    hand: Option<[crate::deal::Battle; 3]>,
    hand_previews: [Option<(tt_proto::MapParams, Option<Preview>)>; 3],
    /// Focus the first card on the next frame.
    hand_focus: bool,
    /// The battle code field on Custom match (#690).
    code_text: String,
    settings: Settings,
    /// Interface strings in the settings' language (#69).
    strings: crate::i18n::Strings,
    /// Rebinding (#67): the action waiting for a key, and which of its keys it replaces
    /// (`None` adds one).
    capture: Option<(Action, Option<usize>)>,
    /// The Settings screen's tab (#556), kept while the menu is open.
    settings_tab: SettingsTab,
    content: Option<std::sync::Arc<tt_content::Content>>,
    editor: Option<crate::scheme_editor::SchemeEditor>,
    map_editor: Option<crate::map_editor::MapEditor>,
    /// A one-line note on the main screen (e.g. "Saved scheme …").
    pub note: Option<String>,
    /// Saved replays, newest first: `(label, path)` (#362). The app fills it.
    replays: Vec<(String, std::path::PathBuf)>,
    /// A live scene is drawn behind the menus (#412): the panel is see-through and the
    /// screens sit on translucent cards. The app sets it each frame.
    pub backdrop: bool,
    /// Which loading tip the lobby screen shows (#424); the app seeds it from the clock.
    pub tip: usize,
    /// Where Quick Match's seed and theme come from (#534); the app seeds it from the clock,
    /// and each Quick Match moves it on.
    pub entropy: u64,
    /// The logotype's art (#747); without it the title is set in the UI font.
    pub logo: Option<Logo>,
}

/// The logotype's texture (#747); the handle keeps it alive.
#[derive(Clone)]
pub struct Logo(pub egui::TextureHandle);

impl std::fmt::Debug for Logo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Logo")
    }
}

/// The menus' card over the backdrop (#412): the window colour, mostly opaque so text keeps
/// its contrast.
const CARD: Color32 = Color32::from_rgba_premultiplied(0x1f, 0x19, 0x14, 0xe0);

/// The version line under the title.
pub fn version_line() -> String {
    format!(
        "v{}  -  sim {}",
        env!("CARGO_PKG_VERSION"),
        tt_proto::SIM_VERSION
    )
}

impl Menu {
    /// A menu over `catalog`, with `settings` for the settings screen.
    pub fn new(catalog: Catalog, settings: Settings) -> Menu {
        Menu {
            screen: Screen::Main,
            host_bind: "0.0.0.0:7777".into(),
            host_remote: 1,
            host_relay: false,
            join_code: String::new(),
            seed_text: setup_from(&settings.last_match, &catalog).seed.to_string(),
            preview: None,
            hand: None,
            hand_previews: [None, None, None],
            hand_focus: false,
            code_text: String::new(),
            setup: setup_from(&settings.last_match, &catalog),
            strings: crate::i18n::Strings::new(&settings.language),
            capture: None,
            settings_tab: SettingsTab::Sound,
            settings,
            catalog,
            content: None,
            editor: None,
            map_editor: None,
            note: None,
            replays: Vec::new(),
            backdrop: false,
            tip: 0,
            entropy: 0,
            logo: None,
        }
    }

    /// The match Quick Match starts (#534): you against one AI at the remembered level,
    /// with the remembered scheme and size, on `wildlands` with a random theme and seed.
    pub fn quick_setup(&self) -> MatchSetup {
        let mix = splitmix(self.entropy);
        let themes = &self.catalog.themes;
        let theme =
            (!themes.is_empty()).then(|| themes[(mix % themes.len() as u64) as usize].clone());
        let map = self.catalog.maps.iter().find(|m| *m == QUICK_MAP).cloned();
        MatchSetup {
            teams: 2,
            ai_teams: 1,
            ai_level: self.setup.ai_level,
            scheme: self.setup.scheme.clone(),
            map,
            theme,
            size: self.setup.size.clone(),
            seed: (mix >> 40) + 1,
            net: Net::Local,
            modifiers: self.setup.modifiers,
        }
    }

    /// The settings with the current choices remembered (#534), as the app saves them when
    /// a local match starts.
    fn remember(&mut self) {
        let s = &self.setup;
        self.settings.last_match = LastMatch {
            scheme: s.scheme.clone(),
            ai_level: s.ai_level,
            teams: s.teams,
            ai_teams: s.ai_teams,
            map: s.map.clone(),
            theme: s.theme.clone(),
            size: s.size.clone(),
            modifiers: s.modifiers,
        };
    }

    /// The game wrote `settings.ron` during a match (the controls card, quick slots, the
    /// tutorial): take its copy so saving from the Settings screen doesn't undo it.
    pub fn refresh_settings(&mut self, settings: Settings) {
        if self.capture.is_none() {
            self.settings = settings;
        }
    }

    /// The saved replays the Replays screen lists, newest first (#362).
    pub fn set_replays(&mut self, replays: Vec<(String, std::path::PathBuf)>) {
        self.replays = replays;
    }

    /// Give the menu the base content, which the scheme editor validates against.
    pub fn with_content(mut self, content: std::sync::Arc<tt_content::Content>) -> Menu {
        self.content = Some(content);
        self
    }

    /// Open the scheme editor on a copy of the selected preset (needs [`Menu::with_content`]).
    pub fn open_editor(&mut self) {
        if let Some(c) = &self.content {
            let mut copy = c
                .schemes
                .get(&self.setup.scheme)
                .or_else(|| c.schemes.values().next())
                .cloned()
                .unwrap_or_default();
            copy.id = format!("{}_custom", copy.id);
            copy.name = format!("{} (custom)", copy.name);
            self.editor = Some(crate::scheme_editor::SchemeEditor::new(c.clone(), &copy));
            self.screen = Screen::SchemeEditor;
        }
    }

    /// Open the map editor (needs [`Menu::with_content`]).
    pub fn open_map_editor(&mut self) {
        if let Some(c) = &self.content {
            if self.map_editor.is_none() {
                self.map_editor = Some(crate::map_editor::MapEditor::new(c.clone()));
            }
            self.screen = Screen::MapEditor;
        }
    }

    /// The map editor, once opened.
    pub fn map_editor_mut(&mut self) -> Option<&mut crate::map_editor::MapEditor> {
        self.map_editor.as_mut()
    }

    /// A newly saved imported map: offer it as a map type.
    pub fn add_map(&mut self, id: &str) {
        if !self.catalog.maps.iter().any(|m| m == id) {
            self.catalog.maps.push(id.to_owned());
        }
    }

    /// A newly saved scheme preset: offer it, and pick it for the next match.
    pub fn add_scheme(&mut self, id: &str, name: &str) {
        if !self.catalog.schemes.iter().any(|(i, _)| i == id) {
            self.catalog.schemes.push((id.to_owned(), name.to_owned()));
        }
        self.setup.scheme = id.to_owned();
    }

    /// Fullscreen was toggled outside the Settings screen (#425): keep its checkbox in step.
    pub fn set_fullscreen(&mut self, on: bool) {
        self.settings.fullscreen = on;
    }

    /// Show the lobby screen with `status` (the app calls this when it starts a match that
    /// waits on the network).
    pub fn lobby(&mut self, status: &str) {
        // A different tip each time, in a scrambled order (7 is prime to the count).
        self.tip = (self.tip + 7) % TIPS;
        self.screen = Screen::Lobby {
            status: status.into(),
            code: None,
            error: None,
        };
    }

    /// Change the lobby screen's status line.
    pub fn set_lobby_status(&mut self, s: String) {
        if let Screen::Lobby { status, .. } = &mut self.screen {
            *status = s;
        }
    }

    /// The lobby code to show, once the host has one.
    pub fn set_lobby_code(&mut self, c: String) {
        if let Screen::Lobby { code, .. } = &mut self.screen {
            *code = Some(c);
        }
    }

    /// Setting the match up failed: say why on the lobby screen.
    pub fn set_error(&mut self, e: String) {
        match &mut self.screen {
            Screen::Lobby { error, .. } => *error = Some(e),
            _ => {
                self.screen = Screen::Lobby {
                    status: "Couldn't start the match".into(),
                    code: None,
                    error: Some(e),
                }
            }
        }
    }

    /// The settings screen is waiting for a key to bind (the window loop then sends raw key
    /// names here instead of to egui, so modifiers and pads bind too).
    pub fn capturing(&self) -> bool {
        self.capture.is_some()
    }

    /// Wait for a key for `action`: replacing its `slot`th key, or adding one (`None`).
    pub fn start_capture(&mut self, action: Action, slot: Option<usize>) {
        self.capture = Some((action, slot));
    }

    /// Show the Settings screen's `tab` (#556).
    pub fn set_settings_tab(&mut self, tab: SettingsTab) {
        self.settings_tab = tab;
    }

    /// The Settings screen's tab.
    pub fn settings_tab(&self) -> SettingsTab {
        self.settings_tab
    }

    /// Bind `key` to the action being rebound. Escape cancels instead.
    pub fn capture_key(&mut self, key: KeyName) {
        let Some((action, slot)) = self.capture.take() else {
            return;
        };
        if key.0 == "Escape" {
            return;
        }
        let keys = self.settings.bindings.0.entry(action).or_default();
        match slot {
            Some(i) if i < keys.len() => {
                // Replacing with a key the action already has: drop the other copy.
                keys[i] = key.clone();
                let mut seen = false;
                keys.retain(|k| {
                    let dup = *k == key && seen;
                    seen |= *k == key;
                    !dup
                });
            }
            _ if !keys.contains(&key) => keys.push(key),
            _ => {}
        }
    }

    /// The settings being edited.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Draw the current screen into the root `ui` (from `egui::Context::run_ui`); `Some`
    /// when the player commits to an action.
    pub fn show(&mut self, root: &mut egui::Ui) -> Option<MenuAction> {
        let mut action = None;
        let back = root.input(|i| i.key_pressed(egui::Key::Escape));
        // Over the backdrop the panel is see-through, except behind the map editor, which
        // needs a plain field (#412).
        let mut panel = egui::CentralPanel::default();
        if self.backdrop && self.screen != Screen::MapEditor {
            panel = panel.frame(egui::Frame::NONE.inner_margin(egui::Margin::same(16)));
        }
        let backdrop = self.backdrop;
        if backdrop {
            scrim(root);
        }
        panel.show(root, |ui| {
            title(ui, self.screen == Screen::Main, self.logo.as_ref());
            if self.screen == Screen::Main {
                card(ui, backdrop, HUB_WIDTH, |ui| self.main(ui, &mut action));
                return;
            }
            if self.screen == Screen::Deal {
                card(ui, backdrop, DEAL_WIDTH, |ui| {
                    self.deal_screen(ui, &mut action)
                });
                return;
            }
            if self.screen == Screen::MapEditor {
                // Full width: the map preview needs the room.
                match self.map_editor.as_mut().and_then(|e| e.show(ui)) {
                    Some(crate::map_editor::MapEditorAction::Save { def, mask }) => {
                        action = Some(MenuAction::SaveMap { def, mask });
                    }
                    Some(crate::map_editor::MapEditorAction::Back) => {
                        self.screen = Screen::Workshop
                    }
                    None => {}
                }
                return;
            }
            // Settings keeps Back and Save under its scrolling body (#571).
            if self.screen == Screen::Settings {
                let can_save = self.settings.bindings.conflicts().is_empty();
                let (back, save) = (
                    self.strings.get("settings-back"),
                    self.strings.get("settings-save"),
                );
                let (mut go_back, mut do_save) = (false, false);
                let tab = std::cell::Cell::new(self.settings_tab);
                let names = SettingsTab::ALL.map(|t| self.strings.get(t.key()));
                card_with_footer(
                    ui,
                    backdrop,
                    760.0,
                    |ui| {
                        let mut t = tab.get();
                        settings_tabs(ui, &mut t, &names);
                        tab.set(t);
                    },
                    |ui| {
                        self.settings_tab = tab.get();
                        self.settings_screen(ui)
                    },
                    |ui| {
                        ui.horizontal(|ui| {
                            go_back = ui.button(back).clicked();
                            do_save = ui
                                .add_enabled(
                                    can_save,
                                    egui::Button::new(RichText::new(save).strong()),
                                )
                                .clicked();
                        });
                    },
                );
                if do_save {
                    action = Some(MenuAction::SaveSettings(self.settings.clone()));
                }
                if go_back || do_save {
                    self.screen = Screen::Main;
                }
                return;
            }
            // Custom match and Host keep Back and Start under the body and its map (#674).
            if matches!(self.screen, Screen::Play | Screen::Host) {
                let mut act = None;
                let me = std::cell::RefCell::new(&mut *self);
                card_with_footer(
                    ui,
                    backdrop,
                    760.0,
                    |_| {},
                    |ui| me.borrow_mut().setup_screen(ui),
                    |ui| me.borrow_mut().setup_footer(ui, &mut act),
                );
                if act.is_some() {
                    action = act;
                }
                return;
            }
            // Forms sit in a centred column, not against the window's edge.
            card(ui, backdrop, 760.0, |ui| match self.screen.clone() {
                Screen::Main | Screen::MapEditor | Screen::Deal => {}
                Screen::Multiplayer => self.multiplayer(ui),
                Screen::Workshop => self.workshop(ui),
                Screen::SchemeEditor => match self.editor.as_mut().and_then(|e| e.show(ui)) {
                    Some(crate::scheme_editor::EditorAction::Save(s)) => {
                        action = Some(MenuAction::SaveScheme(s));
                        self.screen = Screen::Main;
                    }
                    Some(crate::scheme_editor::EditorAction::Back) => {
                        self.screen = Screen::Workshop
                    }
                    None => {}
                },
                Screen::Play | Screen::Host => {}
                Screen::Join => self.join(ui, &mut action),
                Screen::Settings => {}
                Screen::Replays => self.replays_screen(ui, &mut action),
                Screen::Lobby {
                    status,
                    code,
                    error,
                } => {
                    let tip = self.strings.get(&format!("tip-{}", self.tip % TIPS + 1));
                    Self::lobby_screen(
                        ui,
                        &status,
                        code.as_deref(),
                        error.as_deref(),
                        &tip,
                        &mut action,
                    )
                }
            });
        });
        if back && action.is_none() {
            match self.screen {
                Screen::Main => {}
                Screen::Lobby { .. } => action = Some(MenuAction::CancelLobby),
                _ => self.screen = self.screen.parent(),
            }
        }
        if matches!(&action, Some(MenuAction::Start(s)) if s.net == Net::Local) {
            self.remember();
        }
        if matches!(action, Some(MenuAction::CancelLobby)) {
            self.screen = Screen::Main;
        }
        action
    }

    /// The hub (#534): Quick Match across the top, the opponent's level under it, then a
    /// tile per mode. Arrows, Tab and the pad move between tiles; Enter or Space opens one.
    fn main(&mut self, ui: &mut egui::Ui, action: &mut Option<MenuAction>) {
        let st = self.strings.clone();
        let t = |k: &str| st.get(k);
        let w = ui.available_width();
        let quick = self.quick_setup();
        let level = t(&format!("menu-ai-{}", quick.ai_level));
        let scheme = self.scheme_name(&quick.scheme);
        let map = quick
            .map
            .as_deref()
            .map_or_else(|| t("menu-random-land"), pretty);
        let vs = st.fmt(
            "menu-quick-vs",
            &[("level", &level), ("scheme", &scheme), ("map", &map)],
        );
        let hero = tile(
            ui,
            egui::vec2(w, 128.0),
            Icon::Play,
            &t("menu-quick-match"),
            &t("menu-quick-sub"),
            Some(&vs),
            Tone::Hero,
        );
        if ui.memory(|m| m.focused().is_none()) {
            hero.request_focus();
        }
        if hero.clicked() {
            self.open_deal();
        }
        // The opponent's level, remembered for next time.
        let row = egui::vec2(w, 36.0);
        let mid = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(row, mid, |ui| {
            ui.label(RichText::new(t("menu-opponent")).color(Color32::from_gray(0xd0)));
            for lvl in 1..=5u8 {
                let on = self.setup.ai_level == lvl;
                let mut text = RichText::new(t(&format!("menu-ai-{lvl}")));
                if on {
                    text = text.color(Color32::WHITE).strong();
                }
                if ui.selectable_label(on, text).clicked() {
                    self.setup.ai_level = lvl;
                }
            }
        });
        ui.add_space(4.0);
        let mut tiles = vec![
            (
                Icon::Sliders,
                "menu-custom",
                "menu-custom-sub",
                Go::Screen(Screen::Play),
            ),
            (
                Icon::People,
                "menu-multiplayer",
                "menu-multiplayer-sub",
                Go::Screen(Screen::Multiplayer),
            ),
            (
                Icon::Replay,
                "menu-replays",
                "menu-replays-sub",
                Go::Screen(Screen::Replays),
            ),
            (
                Icon::Hammer,
                "menu-workshop",
                "menu-workshop-sub",
                Go::Screen(Screen::Workshop),
            ),
            (
                Icon::Gear,
                "menu-settings",
                "menu-settings-sub",
                Go::Screen(Screen::Settings),
            ),
        ];
        // A browser tab is closed, not quit.
        if !BROWSER {
            tiles.push((Icon::Door, "menu-quit", "menu-quit-sub", Go::Quit));
        }
        if let Some(go) = tile_rows(ui, &tiles, 3, 96.0, &st) {
            match go {
                Go::Screen(Screen::Play) => {
                    self.setup.net = Net::Local;
                    self.screen = Screen::Play;
                }
                Go::Screen(Screen::Workshop) if self.content.is_none() => {}
                Go::Screen(s) => self.screen = s,
                Go::Quit => *action = Some(MenuAction::Quit),
            }
        }
        if let Some(n) = &self.note {
            ui.add_space(4.0);
            ui.vertical_centered(|ui| ui.weak(n));
        }
    }

    /// Same screen, host or join (#534).
    fn multiplayer(&mut self, ui: &mut egui::Ui) {
        let st = self.strings.clone();
        heading(ui, &st.get("menu-multiplayer"));
        let tiles = [
            (
                Icon::Monitor,
                "menu-local",
                "menu-local-sub",
                Go::Screen(Screen::Play),
            ),
            (
                Icon::Globe,
                "menu-host",
                "menu-host-sub",
                Go::Screen(Screen::Host),
            ),
            (
                Icon::Link,
                "menu-join",
                "menu-join-sub",
                Go::Screen(Screen::Join),
            ),
        ];
        let go = tile_rows(ui, &tiles, 3, 104.0, &st);
        if let Some(Go::Screen(s)) = go {
            if s == Screen::Play {
                // Everyone on this machine: no AI unless asked for.
                self.setup.net = Net::Local;
                self.setup.ai_teams = 0;
            }
            self.screen = s;
        }
        self.back_button(ui);
    }

    /// The scheme and map editors (#534).
    fn workshop(&mut self, ui: &mut egui::Ui) {
        let st = self.strings.clone();
        heading(ui, &st.get("menu-workshop"));
        let tiles = [
            (
                Icon::Scroll,
                "menu-scheme-editor",
                "menu-scheme-editor-sub",
                Go::Screen(Screen::SchemeEditor),
            ),
            (
                Icon::Map,
                "menu-map-editor",
                "menu-map-editor-sub",
                Go::Screen(Screen::MapEditor),
            ),
        ];
        match tile_rows(ui, &tiles, 2, 104.0, &st) {
            Some(Go::Screen(Screen::SchemeEditor)) => self.open_editor(),
            Some(Go::Screen(Screen::MapEditor)) => self.open_map_editor(),
            _ => {}
        }
        self.back_button(ui);
    }

    /// A Back button to the parent screen; it takes the focus when nothing has it.
    fn back_button(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        if ui.button(self.strings.get("menu-back")).clicked() {
            self.screen = self.screen.parent();
        }
    }

    /// A scheme's display name.
    fn scheme_name(&self, id: &str) -> String {
        self.catalog
            .schemes
            .iter()
            .find(|(i, _)| i == id)
            .map_or_else(|| pretty(id), |(_, n)| n.clone())
    }

    /// Saved replays (#362): one button each, newest first.
    fn replays_screen(&mut self, ui: &mut egui::Ui, action: &mut Option<MenuAction>) {
        let t = |k: &str| self.strings.get(k);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(t("menu-replays")).strong());
        });
        ui.add_space(8.0);
        if self.replays.is_empty() {
            ui.label(t("replays-empty"));
        }
        // The card scrolls a long list (#571).
        for (i, (label, path)) in self.replays.iter().enumerate() {
            let b = ui.add_sized(
                egui::vec2(ui.available_width(), 32.0),
                egui::Button::new(label),
            );
            if i == 0 && ui.memory(|m| m.focused().is_none()) {
                b.request_focus();
            }
            if b.clicked() {
                *action = Some(MenuAction::WatchReplay(path.clone()));
            }
        }
        ui.add_space(8.0);
        ui.weak(t("replays-hint"));
        ui.add_space(8.0);
        if ui.button(t("settings-back")).clicked() {
            self.screen = Screen::Main;
        }
    }

    fn combo(
        ui: &mut egui::Ui,
        label: &str,
        value: &mut Option<String>,
        options: &[String],
        none: &str,
    ) {
        ui.label(label);
        egui::ComboBox::from_id_salt(label)
            .width(260.0)
            .selected_text(value.clone().unwrap_or_else(|| none.into()))
            .show_ui(ui, |ui| {
                ui.selectable_value(value, None, none);
                for o in options {
                    ui.selectable_value(value, Some(o.clone()), o);
                }
            });
        ui.end_row();
    }

    fn setup_screen(&mut self, ui: &mut egui::Ui) {
        let hosting = self.screen == Screen::Host;
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(if hosting {
                    "Host a match"
                } else {
                    "Custom match"
                })
                .strong(),
            );
        });
        ui.add_space(8.0);
        egui::Grid::new("setup")
            .num_columns(2)
            .spacing([24.0, 10.0])
            .show(ui, |ui| {
                let s = &mut self.setup;
                ui.label("Teams");
                ui.add(egui::Slider::new(&mut s.teams, 2..=8));
                ui.end_row();
                ui.label("AI teams (the last ones)");
                let max_ai = s.teams.saturating_sub(1);
                s.ai_teams = s.ai_teams.min(max_ai);
                ui.add(egui::Slider::new(&mut s.ai_teams, 0..=max_ai));
                ui.end_row();
                ui.label("AI level");
                ui.add(egui::Slider::new(&mut s.ai_level, 1..=5));
                ui.end_row();
                ui.label("Scheme");
                let current = self
                    .catalog
                    .schemes
                    .iter()
                    .find(|(id, _)| *id == s.scheme)
                    .map_or(s.scheme.clone(), |(_, n)| n.clone());
                egui::ComboBox::from_id_salt("scheme")
                    .width(260.0)
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        for (id, name) in &self.catalog.schemes {
                            ui.selectable_value(&mut s.scheme, id.clone(), name);
                        }
                    });
                ui.end_row();
                // What the scheme does (#339), e.g. whether it has vehicles.
                if let Some(d) = self
                    .content
                    .as_ref()
                    .and_then(|c| c.schemes.get(&s.scheme))
                    .map(|x| x.description.clone())
                    .filter(|d| !d.is_empty())
                {
                    ui.label("");
                    ui.add(egui::Label::new(egui::RichText::new(d).italics()).wrap());
                    ui.end_row();
                }
                Self::combo(ui, "Map", &mut s.map, &self.catalog.maps, "the scheme's");
                Self::combo(
                    ui,
                    "Theme",
                    &mut s.theme,
                    &self.catalog.themes,
                    "the scheme's",
                );
                // Match modifiers (#532): rule changes rolled from the seed.
                ui.label("Modifiers").on_hover_text(
                    "Random rule changes rolled from the seed: low gravity, fragile moles, a crate every turn…",
                );
                egui::ComboBox::from_id_salt("modifiers")
                    .width(260.0)
                    .selected_text(MODIFIER_CHOICES[s.modifiers.min(3) as usize])
                    .show_ui(ui, |ui| {
                        for (n, label) in MODIFIER_CHOICES.iter().enumerate() {
                            ui.selectable_value(&mut s.modifiers, n as u8, *label);
                        }
                    });
                ui.end_row();
                ui.label("Size");
                egui::ComboBox::from_id_salt("size")
                    .width(260.0)
                    .selected_text(s.size.clone())
                    .show_ui(ui, |ui| {
                        for z in SIZES {
                            ui.selectable_value(&mut s.size, z.to_owned(), z);
                        }
                    });
                ui.end_row();
                ui.label("Seed");
                ui.horizontal(|ui| {
                    let edit = egui::TextEdit::singleline(&mut self.seed_text).desired_width(150.0);
                    if ui.add(edit).changed() {
                        if let Ok(v) = self.seed_text.trim().parse() {
                            s.seed = v;
                        }
                    }
                    // Reroll (#674): a new seed is a new map, shown below.
                    if ui
                        .button("New map")
                        .on_hover_text("Roll a new seed for another map")
                        .clicked()
                    {
                        self.entropy = splitmix(self.entropy ^ s.seed);
                        s.seed = (self.entropy >> 33) + 1;
                        self.seed_text = s.seed.to_string();
                    }
                });
                ui.end_row();
                // Battle codes (#690): paste one to play that setup; copy this one.
                ui.label("Battle code").on_hover_text(
                    "Paste a code from Quick Match to play the same battle, or copy this one",
                );
                ui.horizontal(|ui| {
                    let current = crate::deal::Battle {
                        scheme: s.scheme.clone(),
                        map: s.map.clone().unwrap_or_else(|| QUICK_MAP.into()),
                        theme: s.theme.clone().unwrap_or_else(|| "grassland".into()),
                        size: s.size.clone(),
                        modifiers: s.modifiers,
                        seed: s.seed,
                    }
                    .code();
                    let edit = egui::TextEdit::singleline(&mut self.code_text)
                        .hint_text(current.as_str())
                        .desired_width(230.0);
                    if ui.add(edit).changed() {
                        if let Some(b) = crate::deal::Battle::parse(&self.code_text) {
                            Self::apply_battle(&self.catalog, s, &mut self.seed_text, b);
                        }
                    }
                    if ui.button("Copy").on_hover_text("Copy this battle's code").clicked() {
                        ui.ctx().copy_text(current);
                    }
                });
                ui.end_row();
                // A browser host invites players with codes: no address to set (#401).
                if hosting && !BROWSER {
                    ui.label(if self.host_relay {
                        "Relay address"
                    } else {
                        "Listen on"
                    });
                    ui.text_edit_singleline(&mut self.host_bind);
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut self.host_relay, "Through a relay (behind a router)");
                    ui.end_row();
                }
                if hosting {
                    ui.label("Remote teams (the last ones)");
                    let max = s.teams.saturating_sub(1).max(1);
                    self.host_remote = self.host_remote.clamp(1, max);
                    ui.add(egui::Slider::new(&mut self.host_remote, 1..=max));
                    ui.end_row();
                }
            });
        self.map_preview(ui);
    }

    /// The setup screen's Back and Start (or Host), kept under its scrolling body (#674).
    fn setup_footer(&mut self, ui: &mut egui::Ui, action: &mut Option<MenuAction>) {
        let hosting = self.screen == Screen::Host;
        ui.horizontal(|ui| {
            if ui.button("Back").clicked() {
                self.screen = self.screen.parent();
            }
            let go = if hosting { "Host" } else { "Start" };
            if ui.button(RichText::new(go).strong()).clicked() {
                let mut setup = self.setup.clone();
                setup.net = if hosting {
                    Net::Host {
                        bind: self.host_bind.trim().to_owned(),
                        remote: self.host_remote,
                        via_relay: self.host_relay,
                    }
                } else {
                    Net::Local
                };
                *action = Some(MenuAction::Start(setup));
            }
        });
    }

    /// Deal Quick Match's three battles and show them (#690); Enter there plays the first.
    pub fn open_deal(&mut self) {
        let quick = self.quick_setup();
        self.hand = Some(crate::deal::deal(
            self.entropy,
            &self.catalog,
            &self.settings.recent_battles,
            &quick.size,
            quick.modifiers,
        ));
        self.hand_previews = [None, None, None];
        self.hand_focus = true;
        self.screen = Screen::Deal;
        self.entropy = splitmix(self.entropy);
    }

    /// Set up the battle `code` names (#690), as pasting it into Custom match does.
    /// Returns whether it was a code.
    pub fn apply_code(&mut self, code: &str) -> bool {
        match crate::deal::Battle::parse(code) {
            Some(b) => {
                Self::apply_battle(&self.catalog, &mut self.setup, &mut self.seed_text, b);
                true
            }
            None => false,
        }
    }

    /// `setup` takes `b`'s choices, those the catalog knows.
    fn apply_battle(
        catalog: &Catalog,
        s: &mut MatchSetup,
        seed_text: &mut String,
        b: crate::deal::Battle,
    ) {
        if catalog.schemes.iter().any(|(id, _)| *id == b.scheme) {
            s.scheme = b.scheme;
        }
        if catalog.maps.contains(&b.map) {
            s.map = Some(b.map);
        }
        if catalog.themes.contains(&b.theme) {
            s.theme = Some(b.theme);
        }
        s.size = b.size;
        s.modifiers = b.modifiers;
        s.seed = b.seed;
        *seed_text = s.seed.to_string();
    }

    /// The setup a dealt battle plays (#690): you against one AI at the remembered level.
    pub fn battle_setup(&self, b: &crate::deal::Battle) -> MatchSetup {
        MatchSetup {
            teams: 2,
            ai_teams: 1,
            ai_level: self.setup.ai_level,
            scheme: b.scheme.clone(),
            map: Some(b.map.clone()),
            theme: Some(b.theme.clone()),
            size: b.size.clone(),
            seed: b.seed,
            net: Net::Local,
            modifiers: b.modifiers,
        }
    }

    /// The modifiers a battle rolls, by name (#532).
    fn modifier_names(&self, b: &crate::deal::Battle) -> Vec<String> {
        self.content.as_ref().map_or_else(Vec::new, |c| {
            c.roll_modifiers(b.seed, b.modifiers as usize)
                .iter()
                .filter_map(|id| c.modifiers.get(id).map(|m| m.name.clone()))
                .collect()
        })
    }

    /// Quick Match's hand (#690): three battle cards. A card (click, or Enter on the
    /// focused one: the first at the start) plays it; Reroll deals that card again; Copy
    /// puts its battle code on the clipboard. Arrows move between cards.
    fn deal_screen(&mut self, ui: &mut egui::Ui, action: &mut Option<MenuAction>) {
        let Some(hand) = self.hand.clone() else {
            self.screen = Screen::Main;
            return;
        };
        heading(ui, "Choose your battle");
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("Enter plays the first · arrows move · R rerolls · Esc goes back")
                    .color(Color32::from_gray(0xb8)),
            );
        });
        ui.add_space(8.0);
        // One picture a frame, so dealing never stalls the menu.
        if let Some(content) = self.content.clone() {
            for (i, b) in hand.iter().enumerate() {
                let params = crate::map_preview::params(
                    &content,
                    &b.scheme,
                    Some(&b.map),
                    Some(&b.theme),
                    &b.size,
                    b.seed,
                );
                if self.hand_previews[i].as_ref().map(|(p, _)| p) != Some(&params) {
                    let tex = crate::map_preview::image(&content, &params).map(|img| {
                        Preview(ui.ctx().load_texture(
                            format!("deal-{i}"),
                            img,
                            egui::TextureOptions::LINEAR,
                        ))
                    });
                    self.hand_previews[i] = Some((params, tex));
                    ui.ctx().request_repaint();
                    break;
                }
            }
        }
        let gap = 14.0;
        let w = ((ui.available_width() - 2.0 * gap) / 3.0).max(180.0);
        let mut picked = None;
        let mut rerolled = None;
        let mut focus_to = None;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (i, b) in hand.iter().enumerate() {
                let tex = self.hand_previews[i]
                    .as_ref()
                    .and_then(|(_, t)| t.as_ref())
                    .map(|Preview(t)| t.clone());
                let mods = self.modifier_names(b);
                let scheme = self.scheme_name(&b.scheme);
                ui.vertical(|ui| {
                    ui.set_width(w);
                    let r = battle_card(ui, card_id(i), w, b, &scheme, &mods, tex.as_ref());
                    if self.hand_focus && i == 0 {
                        r.request_focus();
                        self.hand_focus = false;
                    }
                    if r.has_focus() {
                        let step = ui.input(|inp| {
                            inp.key_pressed(egui::Key::ArrowRight) as i32
                                - inp.key_pressed(egui::Key::ArrowLeft) as i32
                        });
                        if step != 0 {
                            focus_to = Some((i as i32 + step).rem_euclid(3) as usize);
                        }
                        if ui.input(|inp| inp.key_pressed(egui::Key::R)) {
                            rerolled = Some(i);
                        }
                    }
                    if r.clicked() {
                        picked = Some(i);
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .button("Reroll")
                            .on_hover_text("Deal this card again")
                            .clicked()
                        {
                            rerolled = Some(i);
                        }
                        if ui.button("Copy code").on_hover_text(b.code()).clicked() {
                            ui.ctx().copy_text(b.code());
                        }
                    });
                });
            }
        });
        if let Some(i) = focus_to {
            ui.memory_mut(|m| m.request_focus(card_id(i)));
        }
        if let Some(i) = rerolled {
            if let Some(h) = self.hand.as_mut() {
                crate::deal::reroll(
                    h,
                    i,
                    self.entropy,
                    &self.catalog,
                    &self.settings.recent_battles,
                );
            }
            self.entropy = splitmix(self.entropy);
            ui.memory_mut(|m| m.request_focus(card_id(i)));
        }
        if let Some(i) = picked {
            let b = &hand[i];
            crate::deal::remember(&mut self.settings.recent_battles, b);
            *action = Some(MenuAction::Start(self.battle_setup(b)));
        }
        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            if ui.button("Back").clicked() {
                self.screen = Screen::Main;
            }
        });
    }

    /// The map this setup plays on (#674), regenerated when the map type, theme, size,
    /// scheme or seed changes.
    fn map_preview(&mut self, ui: &mut egui::Ui) {
        let Some(content) = self.content.as_ref() else {
            return;
        };
        let s = &self.setup;
        let params = crate::map_preview::params(
            content,
            &s.scheme,
            s.map.as_deref(),
            s.theme.as_deref(),
            &s.size,
            s.seed,
        );
        if self.preview.as_ref().map(|(p, _)| p) != Some(&params) {
            let tex = crate::map_preview::image(content, &params).map(|img| {
                Preview(
                    ui.ctx()
                        .load_texture("map-preview", img, egui::TextureOptions::LINEAR),
                )
            });
            self.preview = Some((params, tex));
        }
        if let Some((_, Some(Preview(tex)))) = &self.preview {
            ui.add_space(10.0);
            ui.vertical_centered(|ui| {
                let size = tex.size_vec2();
                let w = size.x.min(ui.available_width());
                ui.add(egui::Image::new(tex).fit_to_exact_size(egui::vec2(w, size.y * w / size.x)));
            });
        }
    }

    fn join(&mut self, ui: &mut egui::Ui, action: &mut Option<MenuAction>) {
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("Join a match").strong());
            ui.add_space(8.0);
            ui.label(if BROWSER {
                "Paste the invite in the box below the menu, or open the invite link."
            } else {
                "Paste the lobby code the host shared:"
            });
            let edit = ui.add(egui::TextEdit::singleline(&mut self.join_code).desired_width(560.0));
            if ui.memory(|m| m.focused().is_none()) {
                edit.request_focus();
            }
            ui.add(
                egui::Slider::new(&mut self.setup.ai_teams, 0..=1).text("Let the AI play my team"),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button("Back").clicked() {
                    self.screen = self.screen.parent();
                }
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.button(RichText::new("Join").strong()).clicked() || enter)
                    && !self.join_code.trim().is_empty()
                {
                    let mut setup = self.setup.clone();
                    setup.net = Net::Join {
                        code: self.join_code.trim().to_owned(),
                    };
                    *action = Some(MenuAction::Start(setup));
                }
            });
        });
    }

    fn settings_screen(&mut self, ui: &mut egui::Ui) {
        match self.settings_tab {
            SettingsTab::Sound => self.settings_sound(ui),
            SettingsTab::Display => self.settings_display(ui),
            SettingsTab::Graphics => self.settings_graphics(ui),
            SettingsTab::Controls => self.settings_controls(ui),
        }
    }

    /// Volumes in one aligned column, each with its percentage (#556).
    fn settings_sound(&mut self, ui: &mut egui::Ui) {
        let st = &self.strings;
        let a: &mut AudioSettings = &mut self.settings.audio;
        settings_grid(ui, "audio", |ui| {
            for (key, v) in [
                ("settings-volume-master", &mut a.master),
                ("settings-volume-sfx", &mut a.sfx),
                ("settings-volume-voice", &mut a.voice),
                ("settings-volume-music", &mut a.music),
                ("settings-volume-ambience", &mut a.ambience),
            ] {
                ui.label(st.get(key));
                percent_slider(ui, v, 0.0..=1.0);
                ui.end_row();
            }
        });
    }

    fn settings_display(&mut self, ui: &mut egui::Ui) {
        let st = &self.strings;
        let t = |k: &str| st.get(k);
        let mut language = self.settings.language.clone();
        let s = &mut self.settings;
        settings_grid(ui, "display", |ui| {
            ui.label(t("settings-hud-scale"));
            ui.horizontal(|ui| {
                ui.spacing_mut().slider_width = SLIDER_W;
                ui.add(
                    egui::Slider::new(&mut s.hud_scale, 1.0..=2.0)
                        .step_by(0.25)
                        .show_value(false),
                );
                ui.label(format!("{:.0}%", s.hud_scale * 100.0));
            });
            ui.end_row();
            ui.label(t("settings-shake"));
            percent_slider(ui, &mut s.shake, 0.0..=1.0);
            ui.end_row();
            ui.label(t("settings-language"));
            let shown = crate::i18n::LANGUAGES
                .iter()
                .find(|(c, _)| *c == language)
                .map_or(language.clone(), |(_, n)| (*n).to_owned());
            egui::ComboBox::from_id_salt("language")
                .width(SLIDER_W)
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    for (code, name) in crate::i18n::LANGUAGES {
                        ui.selectable_value(&mut language, (*code).to_owned(), *name);
                    }
                });
            ui.end_row();
            // Health over the moles (#572).
            ui.label(t("settings-health"));
            let shown = &mut s.health_display;
            egui::ComboBox::from_id_salt("health")
                .width(SLIDER_W)
                .selected_text(t(shown.key()))
                .show_ui(ui, |ui| {
                    for h in crate::input::HealthDisplay::ALL {
                        ui.selectable_value(shown, h, t(h.key()));
                    }
                });
            ui.end_row();
        });
        ui.add_space(10.0);
        ui.checkbox(&mut s.fullscreen, t("settings-fullscreen"));
        let mut intro = !s.skip_intro;
        ui.checkbox(&mut intro, t("settings-show-intro"));
        s.skip_intro = !intro;
        let mut again = !s.seen_controls;
        ui.checkbox(&mut again, t("settings-show-card"));
        s.seen_controls = !again;
        ui.checkbox(&mut s.net_stats, t("settings-net-stats"));
        // A new language shows at once.
        if language != self.settings.language {
            self.settings.language = language;
            self.strings = crate::i18n::Strings::new(&self.settings.language);
        }
    }

    /// The style picker (§10.5, #556): a card per style with a line saying what it is; the
    /// mono tint's swatches under it. Saved, it applies at once.
    fn settings_graphics(&mut self, ui: &mut egui::Ui) {
        let st = &self.strings;
        let g = &mut self.settings.graphics;
        ui.label(RichText::new(st.get("settings-style")).strong());
        ui.add_space(4.0);
        for id in tt_render::style::IDS {
            let on = g.style == id
                || (id == "classic" && !tt_render::style::IDS.contains(&g.style.as_str()));
            let frame = egui::Frame::new()
                .fill(if on {
                    Color32::from_rgb(0x4a, 0x3a, 0x22)
                } else {
                    Color32::from_rgba_unmultiplied(0x30, 0x28, 0x22, 0xc0)
                })
                .stroke(egui::Stroke::new(
                    if on { 2.0 } else { 1.0 },
                    if on {
                        ACCENT
                    } else {
                        Color32::from_rgb(0x4a, 0x3e, 0x32)
                    },
                ))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(12, 8));
            let r = frame
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        if ui.radio(on, "").clicked() {
                            g.style = id.to_owned();
                        }
                        ui.label(RichText::new(st.get(&format!("style-{id}"))).strong());
                        ui.label(
                            RichText::new(st.get(&format!("style-{id}-desc")))
                                .color(Color32::from_gray(0xc8)),
                        );
                    });
                })
                .response;
            let r = ui.interact(
                r.rect,
                egui::Id::unique(("style", id)),
                egui::Sense::click(),
            );
            if r.clicked() {
                g.style = id.to_owned();
            }
            if r.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            ui.add_space(4.0);
        }
        ui.label(
            RichText::new(st.get("settings-style-note"))
                .small()
                .color(Color32::from_gray(0xb0)),
        );
        if g.style == "mono" {
            ui.add_space(8.0);
            ui.label(RichText::new(st.get("settings-mono-tint")).strong());
            ui.horizontal(|ui| {
                for (key, hex) in MONO_TINTS {
                    let c = tt_render::style::parse_hex(hex).unwrap_or(tt_render::style::SEPIA);
                    let col = Color32::from_rgb(
                        (c[0] * 255.0) as u8,
                        (c[1] * 255.0) as u8,
                        (c[2] * 255.0) as u8,
                    );
                    let on = g.mono_tint.eq_ignore_ascii_case(hex);
                    let b = egui::Button::new(RichText::new(st.get(key)).color(Color32::BLACK))
                        .fill(col)
                        .stroke(egui::Stroke::new(
                            if on { 3.0 } else { 0.0 },
                            Color32::WHITE,
                        ));
                    if ui.add(b).clicked() {
                        g.mono_tint = (*hex).to_owned();
                    }
                }
            });
        }
        // How much each frame costs (#587).
        ui.add_space(12.0);
        ui.label(RichText::new(st.get("settings-quality")).strong());
        ui.horizontal_wrapped(|ui| {
            for q in crate::input::QualitySetting::ALL {
                if ui.radio(g.quality == q, st.get(q.label_key())).clicked() {
                    g.quality = q;
                }
                ui.add_space(8.0);
            }
        });
        ui.label(
            RichText::new(st.get(&format!("{}-desc", g.quality.label_key())))
                .small()
                .color(Color32::from_gray(0xb0)),
        );
    }

    fn settings_controls(&mut self, ui: &mut egui::Ui) {
        let st = &self.strings;
        let t = |k: &str| st.get(k);
        // Aim by pointing and pad rumble (#522).
        ui.checkbox(&mut self.settings.pointer_aim, t("settings-pointer-aim"));
        settings_grid(ui, "pad", |ui| {
            ui.label(t("settings-rumble"));
            percent_slider(ui, &mut self.settings.rumble, 0.0..=1.0);
            ui.end_row();
        });
        ui.add_space(6.0);
        ui.label(RichText::new(t("settings-rebind-hint")).color(Color32::from_gray(0xc0)));
        let mut remove: Option<(Action, usize)> = None;
        let mut start: Option<(Action, Option<usize>)> = None;
        let capture = self.capture;
        for group in crate::input::Group::ALL {
            let acts: Vec<_> = self
                .settings
                .bindings
                .0
                .iter()
                .filter(|(a, _)| a.group() == group)
                .collect();
            if acts.is_empty() {
                continue;
            }
            ui.add_space(10.0);
            ui.label(RichText::new(t(group.label_key())).strong().color(ACCENT));
            egui::Grid::new(("keys", group))
                .num_columns(2)
                .striped(true)
                .min_col_width(300.0)
                .spacing([16.0, 6.0])
                .show(ui, |ui| {
                    for (act, keys) in acts {
                        ui.label(action_name(st, *act));
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for (i, k) in keys.iter().enumerate() {
                                let waiting = capture == Some((*act, Some(i)));
                                let text = if waiting {
                                    t("settings-press-key")
                                } else {
                                    chip_label(&k.0)
                                };
                                let (change, gone) = key_chip(ui, &text, waiting, (*act, i));
                                if change {
                                    start = Some((*act, Some(i)));
                                }
                                if gone {
                                    remove = Some((*act, i));
                                }
                            }
                            let adding = capture == Some((*act, None));
                            let plus = if adding {
                                t("settings-press-key")
                            } else {
                                "+".into()
                            };
                            if chip_frame(adding)
                                .show(ui, |ui| ui.add(egui::Button::new(plus).frame(false)))
                                .inner
                                .clicked()
                            {
                                start = Some((*act, None));
                            }
                        });
                        ui.end_row();
                    }
                });
        }
        if let Some(s) = start {
            self.capture = Some(s);
        }
        if let Some((a, i)) = remove {
            if let Some(keys) = self.settings.bindings.0.get_mut(&a) {
                if i < keys.len() {
                    keys.remove(i);
                }
            }
        }
        ui.add_space(10.0);
        if ui.button(t("settings-reset-keys")).clicked() {
            self.settings.bindings = Bindings::default();
        }
        // Conflicts (§11.3): the same key for two actions in one context. Save waits for them.
        let conflicts = self.settings.bindings.conflicts();
        for (key, acts) in &conflicts {
            let names: Vec<String> = acts.iter().map(|a| action_name(st, *a)).collect();
            ui.colored_label(
                Color32::from_rgb(0xff, 0x7a, 0x6a),
                st.fmt(
                    "settings-conflict",
                    &[
                        ("key", &crate::hud::key_label(&key.0)),
                        ("actions", &names.join(", ")),
                    ],
                ),
            );
        }
    }

    fn lobby_screen(
        ui: &mut egui::Ui,
        status: &str,
        code: Option<&str>,
        error: Option<&str>,
        tip: &str,
        action: &mut Option<MenuAction>,
    ) {
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(status).strong());
            ui.add_space(12.0);
            if let Some(c) = code {
                ui.label("Players join with this code:");
                // One row per code (the game's, then `Browsers: wt:…`), each wrapped,
                // selectable and with its own copy button, which copies just the code.
                for (i, (label, code)) in join_codes(c).into_iter().enumerate() {
                    if let Some(label) = label {
                        ui.add_space(6.0);
                        ui.label(label);
                    }
                    ui.add(
                        egui::Label::new(RichText::new(code).monospace())
                            .wrap()
                            .selectable(true),
                    );
                    let copy = if i == 0 {
                        "Copy code"
                    } else {
                        "Copy browser code"
                    };
                    if ui.button(copy).clicked() {
                        ui.ctx().copy_text(code.to_owned());
                    }
                }
            }
            if let Some(e) = error {
                ui.add_space(8.0);
                ui.colored_label(Color32::from_rgb(0xff, 0x7a, 0x6a), e);
            } else {
                ui.add_space(8.0);
                ui.add(egui::Spinner::new().size(32.0).color(ACCENT));
            }
            // Something to read while the map is built or players join (#424).
            if error.is_none() {
                ui.add_space(14.0);
                ui.label(RichText::new("TIP").small().color(ACCENT).strong());
                ui.add(
                    egui::Label::new(RichText::new(tip).italics().color(Color32::from_gray(0xd8)))
                        .wrap(),
                );
            }
            ui.add_space(12.0);
            if ui.button("Back").clicked() {
                *action = Some(MenuAction::CancelLobby);
            }
        });
    }
}

impl Screen {
    /// The screen Esc and Back go to.
    pub fn parent(&self) -> Screen {
        match self {
            Screen::Host | Screen::Join => Screen::Multiplayer,
            Screen::SchemeEditor | Screen::MapEditor => Screen::Workshop,
            _ => Screen::Main,
        }
    }
}

/// The Settings screen's tabs (#556).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    /// Volumes.
    Sound,
    /// HUD, language, window, intro, net readout.
    Display,
    /// The graphics style.
    Graphics,
    /// Pointer aim, rumble and key bindings.
    Controls,
}

impl SettingsTab {
    /// Every tab, left to right.
    pub const ALL: [SettingsTab; 4] = [
        SettingsTab::Sound,
        SettingsTab::Display,
        SettingsTab::Graphics,
        SettingsTab::Controls,
    ];

    fn key(self) -> &'static str {
        match self {
            SettingsTab::Sound => "settings-tab-sound",
            SettingsTab::Display => "settings-tab-display",
            SettingsTab::Graphics => "settings-tab-graphics",
            SettingsTab::Controls => "settings-tab-controls",
        }
    }
}

/// The mono style's tints offered on the Settings screen: name key, `#rrggbb`.
const MONO_TINTS: [(&str, &str); 5] = [
    ("tint-sepia", "#d9b38c"),
    ("tint-phosphor", "#7dff9a"),
    ("tint-amber", "#ffb547"),
    ("tint-ice", "#9fd2ff"),
    ("tint-silver", "#e0e0e0"),
];

/// Sliders' width on the Settings screen, so every row lines up.
const SLIDER_W: f32 = 260.0;

/// The tab bar (#556): one button per tab, the chosen one lit. Tab moves focus along it
/// and Enter picks, like any button; the arrow keys step through the tabs.
fn settings_tabs(ui: &mut egui::Ui, tab: &mut SettingsTab, names: &[String; 4]) {
    ui.horizontal(|ui| {
        for (t, name) in SettingsTab::ALL.iter().zip(names) {
            let on = *tab == *t;
            let b = egui::Button::new(RichText::new(name).size(18.0).color(if on {
                Color32::BLACK
            } else {
                Color32::from_gray(0xe0)
            }))
            .fill(if on {
                ACCENT
            } else {
                Color32::from_rgba_unmultiplied(0x30, 0x28, 0x22, 0xc0)
            })
            .min_size(egui::vec2(120.0, 34.0));
            let r = ui.add(b);
            if r.clicked() {
                *tab = *t;
            }
            if r.has_focus() {
                let step = ui.input(|i| {
                    i.key_pressed(egui::Key::ArrowRight) as i32
                        - i.key_pressed(egui::Key::ArrowLeft) as i32
                });
                if step != 0 {
                    let at = SettingsTab::ALL.iter().position(|x| x == tab).unwrap_or(0) as i32;
                    *tab = SettingsTab::ALL[(at + step).rem_euclid(4) as usize];
                }
            }
        }
    });
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(6.0);
}

/// A two-column grid with the Settings screen's spacing.
fn settings_grid(ui: &mut egui::Ui, id: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Grid::new(id)
        .num_columns(2)
        .min_col_width(200.0)
        .spacing([24.0, 12.0])
        .show(ui, add);
}

/// A slider over `range` shown as a percentage beside it.
fn percent_slider(ui: &mut egui::Ui, v: &mut f32, range: std::ops::RangeInclusive<f32>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().slider_width = SLIDER_W;
        ui.add(egui::Slider::new(v, range).step_by(0.05).show_value(false));
        ui.label(format!("{:.0}%", *v * 100.0));
    });
}

/// An action's readable, translated name (#556).
fn action_name(st: &crate::i18n::Strings, a: Action) -> String {
    match a.label_key() {
        (k, Some(n)) => st.fmt(k, &[("n", &n.to_string())]),
        (k, None) => st.get(k),
    }
}

/// The frame round a key chip, lit while it waits for a key.
fn chip_frame(waiting: bool) -> egui::Frame {
    egui::Frame::new()
        .fill(if waiting {
            ACCENT.gamma_multiply(0.4)
        } else {
            Color32::from_rgb(0x3a, 0x30, 0x28)
        })
        .stroke(egui::Stroke::new(1.0, Color32::from_rgb(0x5a, 0x4c, 0x3e)))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(5, 1))
}

/// A key's name on a chip: as the HUD says it, with the side for keys that come in pairs
/// (both Shifts are bound to fine aim, and "Shift Shift" says nothing).
fn chip_label(key: &str) -> String {
    let base = crate::hud::key_label(key);
    for (mod_, name) in [
        ("Shift", "Shift"),
        ("Control", "Ctrl"),
        ("Alt", "Alt"),
        ("Super", "Super"),
    ] {
        if key == format!("{mod_}Left") {
            return format!("L {name}");
        }
        if key == format!("{mod_}Right") {
            return format!("R {name}");
        }
    }
    base
}

/// A key as a chip (#556): the key (click to change it) and a × to remove it, which shows
/// when the chip is hovered or focused. Returns (change, remove).
fn key_chip(ui: &mut egui::Ui, text: &str, waiting: bool, id: (Action, usize)) -> (bool, bool) {
    let shown = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(egui::Id::unique(("chip", id))))
        .unwrap_or(false);
    let mut change = false;
    let mut gone = false;
    let r = chip_frame(waiting).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.horizontal(|ui| {
            let k = ui.add(egui::Button::new(text).frame(false));
            change = k.clicked();
            let x = ui.add(
                egui::Button::new(RichText::new("×").color(if shown || k.has_focus() {
                    Color32::from_rgb(0xff, 0x9a, 0x8a)
                } else {
                    Color32::TRANSPARENT
                }))
                .frame(false),
            );
            gone = x.clicked();
            k.hovered() || x.hovered() || k.has_focus() || x.has_focus()
        })
        .inner
    });
    let hot = r.inner || r.response.hovered();
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::unique(("chip", id)), hot));
    (change, gone)
}

/// Quick Match's map type (#534).
pub const QUICK_MAP: &str = "wildlands";

/// The Deal screen's card width (#690): three battle cards side by side.
pub const DEAL_WIDTH: f32 = 960.0;

/// The Modifiers picker's choices, by count (#532).
pub const MODIFIER_CHOICES: [&str; 4] = ["Off", "1 random", "2 random", "3 random"];

/// The hub's width (#534).
const HUB_WIDTH: f32 = 760.0;

/// The setup a menu starts with: the last local match's choices, where they still exist.
fn setup_from(last: &LastMatch, catalog: &Catalog) -> MatchSetup {
    let known = |list: &[String], v: &Option<String>| {
        v.clone()
            .filter(|v| list.is_empty() || list.iter().any(|x| x == v))
    };
    let scheme =
        if catalog.schemes.is_empty() || catalog.schemes.iter().any(|(i, _)| *i == last.scheme) {
            last.scheme.clone()
        } else {
            MatchSetup::default().scheme
        };
    let teams = last.teams.clamp(2, 8);
    MatchSetup {
        teams,
        ai_teams: last.ai_teams.min(teams - 1),
        ai_level: last.ai_level.clamp(1, 5),
        modifiers: last.modifiers.min(3),
        scheme,
        map: known(&catalog.maps, &last.map),
        theme: known(&catalog.themes, &last.theme),
        size: if SIZES.contains(&last.size.as_str()) {
            last.size.clone()
        } else {
            MatchSetup::default().size
        },
        ..MatchSetup::default()
    }
}

/// SplitMix64: one step of a well-mixed sequence (presentation only, never the sim's RNG).
/// A map preview's texture (#674); egui's handle has no `Debug`.
#[derive(Clone)]
struct Preview(egui::TextureHandle);

impl std::fmt::Debug for Preview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Preview")
    }
}

fn splitmix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// An id as a name: `classic_hills` reads "Classic hills".
fn pretty(id: &str) -> String {
    let mut s = id.replace('_', " ");
    if let Some(c) = s.get(0..1) {
        let up = c.to_uppercase();
        s.replace_range(0..1, &up);
    }
    s
}

/// A screen's heading.
/// The id of Deal card `i` (#690), for moving the focus.
fn card_id(i: usize) -> egui::Id {
    egui::Id::unique(("deal-card", i))
}

/// One battle card (#690): the map's picture, its type and theme, the scheme and the
/// modifiers. Lifts and lights under the pointer or the focus, like the hub's tiles.
fn battle_card(
    ui: &mut egui::Ui,
    id: egui::Id,
    w: f32,
    b: &crate::deal::Battle,
    scheme: &str,
    mods: &[String],
    tex: Option<&egui::TextureHandle>,
) -> egui::Response {
    let pic_h = w * 0.42;
    let h = pic_h + 112.0;
    let (_, rect) = ui.allocate_space(egui::vec2(w, h));
    let r = ui.interact(rect, id, egui::Sense::click());
    let hot = r.hovered() || r.has_focus();
    let lift = if hot { 3.0 } else { 0.0 };
    let rect = rect.translate(egui::vec2(0.0, -lift));
    let p = ui.painter();
    p.rect_filled(
        rect,
        10.0,
        if hot {
            Color32::from_rgb(0x3a, 0x2e, 0x22)
        } else {
            Color32::from_rgb(0x26, 0x1f, 0x18)
        },
    );
    p.rect_stroke(
        rect,
        10.0,
        egui::Stroke::new(
            if hot { 2.5 } else { 1.0 },
            if hot {
                ACCENT
            } else {
                Color32::from_gray(0x55)
            },
        ),
        egui::StrokeKind::Inside,
    );
    let pic = egui::Rect::from_min_size(
        rect.min + egui::vec2(8.0, 8.0),
        egui::vec2(w - 16.0, pic_h - 8.0),
    );
    match tex {
        Some(t) => {
            egui::Image::new(t).corner_radius(6.0).paint_at(ui, pic);
        }
        None => {
            p.rect_filled(pic, 6.0, Color32::from_rgb(0x1a, 0x16, 0x12));
            p.text(
                pic.center(),
                egui::Align2::CENTER_CENTER,
                "Surveying...",
                egui::FontId::proportional(15.0),
                Color32::from_gray(0x90),
            );
        }
    }
    let mut y = pic.max.y + 8.0;
    let x = rect.min.x + 12.0;
    let line = |y: &mut f32, text: &str, size: f32, c: Color32| {
        p.text(
            egui::pos2(x, *y),
            egui::Align2::LEFT_TOP,
            text,
            egui::FontId::proportional(size),
            c,
        );
        *y += size + 6.0;
    };
    line(
        &mut y,
        &format!("{} · {}", pretty(&b.map), pretty(&b.theme)),
        19.0,
        Color32::WHITE,
    );
    line(&mut y, scheme, 15.0, Color32::from_gray(0xd0));
    let m = if mods.is_empty() {
        "No modifiers".to_owned()
    } else {
        mods.join(" · ")
    };
    line(&mut y, &m, 15.0, Color32::from_rgb(0xff, 0xcc, 0x5c));
    r
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(text).size(26.0).strong().color(ACCENT));
    });
    ui.add_space(6.0);
}

/// Where a tile leads.
#[derive(Clone, Debug, PartialEq)]
enum Go {
    Screen(Screen),
    Quit,
}

/// The pictures on the tiles, drawn as simple shapes so they follow the palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Icon {
    Play,
    Sliders,
    People,
    Replay,
    Hammer,
    Gear,
    Door,
    Monitor,
    Globe,
    Link,
    Scroll,
    Map,
}

/// A tile's colouring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    /// The one big call to action, in the accent.
    Hero,
    /// Everything else.
    Normal,
}

/// Rows of `cols` tiles `h` high filling the width, the last row centred; the tile picked
/// this frame, if any. The first takes the focus when nothing has it.
fn tile_rows(
    ui: &mut egui::Ui,
    tiles: &[(Icon, &str, &str, Go)],
    cols: usize,
    h: f32,
    st: &crate::i18n::Strings,
) -> Option<Go> {
    let gap = 14.0;
    let w = ui.available_width();
    let tw = ((w - gap * (cols as f32 - 1.0)) / cols as f32).floor();
    let mut picked = None;
    for (r, row) in tiles.chunks(cols).enumerate() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let used = row.len() as f32 * tw + gap * (row.len() as f32 - 1.0);
            if used < w {
                ui.add_space((w - used) / 2.0 - gap.min((w - used) / 2.0));
            }
            for (i, (icon, title, sub, go)) in row.iter().enumerate() {
                let resp = tile(
                    ui,
                    egui::vec2(tw, h),
                    *icon,
                    &st.get(title),
                    &st.get(sub),
                    None,
                    Tone::Normal,
                );
                if r == 0 && i == 0 && ui.memory(|m| m.focused().is_none()) {
                    resp.request_focus();
                }
                if resp.clicked() {
                    picked = Some(go.clone());
                }
            }
        });
        ui.add_space(gap - ui.spacing().item_spacing.y);
    }
    picked
}

/// A large clickable tile (#534): an icon, a title, a line or two under it, and an optional
/// highlighted line. It lifts and lights up under the pointer or the keyboard focus, and
/// Enter or Space activates it like a button.
fn tile(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    icon: Icon,
    title: &str,
    sub: &str,
    extra: Option<&str>,
    tone: Tone,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let lit = resp.hovered() || resp.has_focus();
    let k = ui.ctx().animate_bool_with_time(resp.id, lit, 0.12);
    let down = if resp.is_pointer_button_down_on() {
        1.0
    } else {
        0.0
    };
    let r = rect.translate(egui::vec2(0.0, down - 3.0 * k));
    // Stamped plates (#747): tight corners, rivets, titles in capitals like stencilling.
    let radius = 4.0;
    let title = &title.to_uppercase();
    let p = ui.painter();
    // A soft drop shadow that deepens as the tile lifts.
    for (grow, a) in [(6.0, 18.0), (3.0, 34.0), (0.0, 60.0)] {
        p.rect_filled(
            rect.translate(egui::vec2(0.0, 5.0)).expand(grow),
            radius + grow,
            Color32::from_black_alpha((a * (1.0 + 0.6 * k)) as u8),
        );
    }
    let mix = |a: Color32, b: Color32| a.lerp_to_gamma(b, k);
    let (fill, ink, weak, glyph) = match tone {
        Tone::Hero => (
            mix(
                Color32::from_rgb(0x9c, 0x4c, 0x16),
                Color32::from_rgb(0xb8, 0x5c, 0x1a),
            ),
            Color32::from_rgb(0xff, 0xf6, 0xea),
            Color32::from_rgb(0xff, 0xe4, 0xc8),
            Color32::from_rgb(0xff, 0xf6, 0xea),
        ),
        Tone::Normal => (
            mix(
                Color32::from_rgba_unmultiplied(0x2c, 0x25, 0x1f, 0xf0),
                Color32::from_rgba_unmultiplied(0x3c, 0x32, 0x29, 0xf8),
            ),
            Color32::from_rgb(0xf4, 0xea, 0xdc),
            Color32::from_rgb(0xbd, 0xae, 0x9c),
            mix(ACCENT.gamma_multiply(0.85), ACCENT),
        ),
    };
    p.rect_filled(r, radius, fill);
    // A sheen across the upper half, as on the HUD panels' bevel (#333).
    let top = egui::Rect::from_min_max(r.min, egui::pos2(r.max.x, r.center().y));
    let cr = radius as u8;
    p.rect_filled(
        top,
        egui::CornerRadius {
            nw: cr,
            ne: cr,
            sw: 0,
            se: 0,
        },
        Color32::from_white_alpha(8 + (6.0 * k) as u8),
    );
    let stroke = if lit {
        egui::Stroke::new(2.0, mix(ACCENT.gamma_multiply(0.6), ACCENT))
    } else {
        egui::Stroke::new(1.0, Color32::from_rgb(0x55, 0x47, 0x3a))
    };
    p.rect_stroke(r, radius, stroke, egui::StrokeKind::Inside);
    if tone == Tone::Hero {
        // A band of hazard stripes along the hero plate's foot.
        let band = egui::Rect::from_min_max(
            egui::pos2(r.left() + 2.0, r.bottom() - 9.0),
            egui::pos2(r.right() - 2.0, r.bottom() - 2.0),
        );
        let painter = p.with_clip_rect(band);
        painter.rect_filled(band, 0.0, Color32::from_rgb(0x2a, 0x1c, 0x10));
        let mut x = band.left() - band.height();
        while x < band.right() {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(x, band.bottom()),
                    egui::pos2(x + band.height(), band.top()),
                    egui::pos2(x + band.height() + 7.0, band.top()),
                    egui::pos2(x + 7.0, band.bottom()),
                ],
                Color32::from_rgb(0xe0, 0xa0, 0x30),
                egui::Stroke::NONE,
            ));
            x += 14.0;
        }
    }
    // Rivets in the corners.
    for (dx, dy) in [(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
        let c = egui::pos2(
            if dx > 0.0 {
                r.left() + 7.0
            } else {
                r.right() - 7.0
            },
            if dy > 0.0 {
                r.top() + 7.0
            } else {
                r.bottom() - if tone == Tone::Hero { 15.0 } else { 7.0 }
            },
        );
        p.circle_filled(c, 2.2, Color32::from_black_alpha(120));
        p.circle_filled(c - egui::vec2(0.5, 0.5), 1.6, Color32::from_white_alpha(40));
    }
    let title_font = FontId::proportional(if tone == Tone::Hero { 34.0 } else { 20.0 });
    let sub_font = FontId::proportional(15.0);
    if tone == Tone::Hero {
        // Icon in a disc on the left, the text beside it.
        let d = r.height() - 40.0;
        let c = egui::pos2(r.left() + 20.0 + d / 2.0, r.center().y);
        p.circle_filled(c, d / 2.0, Color32::from_black_alpha(46));
        p.circle_stroke(
            c,
            d / 2.0,
            egui::Stroke::new(1.5, glyph.gamma_multiply(0.5)),
        );
        draw_icon(
            p,
            icon,
            egui::Rect::from_center_size(c, egui::vec2(d * 0.5, d * 0.5)),
            glyph,
            fill,
        );
        let x = c.x + d / 2.0 + 22.0;
        let wrap = r.right() - x - 20.0;
        let g1 = p.layout(title.to_owned(), title_font, ink, wrap);
        let g2 = p.layout(sub.to_owned(), sub_font.clone(), weak, wrap);
        let g3 = extra.map(|e| p.layout(e.to_owned(), FontId::proportional(17.0), ink, wrap));
        let total = g1.size().y + 4.0 + g2.size().y + g3.as_ref().map_or(0.0, |g| 8.0 + g.size().y);
        let mut y = r.center().y - total / 2.0;
        p.galley(egui::pos2(x, y), g1.clone(), ink);
        y += g1.size().y + 4.0;
        p.galley(egui::pos2(x, y), g2.clone(), weak);
        y += g2.size().y + 8.0;
        if let Some(g3) = g3 {
            p.galley(egui::pos2(x, y), g3, ink);
        }
        // "Press Enter" when it has the focus, so the one press is obvious.
        if resp.has_focus() {
            let g = p.layout_no_wrap("Enter".into(), FontId::proportional(15.0), ink);
            let pill = egui::Rect::from_min_size(
                egui::pos2(r.right() - g.size().x - 40.0, r.top() + 14.0),
                g.size() + egui::vec2(20.0, 6.0),
            );
            p.rect_stroke(
                pill,
                6.0,
                egui::Stroke::new(1.0, ink.gamma_multiply(0.7)),
                egui::StrokeKind::Inside,
            );
            p.galley(pill.min + egui::vec2(10.0, 3.0), g, ink);
        }
    } else {
        let s = 30.0;
        let ir = egui::Rect::from_min_size(r.min + egui::vec2(18.0, 16.0), egui::vec2(s, s));
        draw_icon(p, icon, ir, glyph, fill);
        let x = ir.right() + 14.0;
        let wrap = r.right() - x - 14.0;
        let g1 = p.layout(title.to_owned(), title_font, ink, wrap);
        p.galley(egui::pos2(x, ir.center().y - g1.size().y / 2.0), g1, ink);
        let g2 = p.layout(sub.to_owned(), sub_font, weak, r.width() - 36.0);
        p.galley(egui::pos2(r.left() + 18.0, ir.bottom() + 12.0), g2, weak);
    }
    resp
}

/// Draw `icon` in `r` in `c`; `bg` is the tile's colour, for cut-outs.
fn draw_icon(p: &egui::Painter, icon: Icon, r: egui::Rect, c: Color32, bg: Color32) {
    use egui::{pos2, vec2, Shape, Stroke};
    let w = r.width();
    let at = |x: f32, y: f32| pos2(r.left() + x * w, r.top() + y * r.height());
    let line = Stroke::new((w / 12.0).max(2.0), c);
    match icon {
        Icon::Play => {
            p.add(Shape::convex_polygon(
                vec![at(0.22, 0.1), at(0.92, 0.5), at(0.22, 0.9)],
                c,
                Stroke::NONE,
            ));
        }
        Icon::Sliders => {
            for (y, k) in [(0.18, 0.3), (0.5, 0.72), (0.82, 0.45)] {
                p.line_segment([at(0.0, y), at(1.0, y)], line);
                p.circle_filled(at(k, y), w * 0.13, c);
            }
        }
        Icon::People => {
            let person = |cx: f32, s: f32, col: Color32| {
                p.circle_filled(at(cx, 0.3), w * 0.16 * s, col);
                let body =
                    egui::Rect::from_center_size(at(cx, 0.82), vec2(w * 0.5 * s, w * 0.42 * s));
                p.rect_filled(
                    body,
                    egui::CornerRadius {
                        nw: 40,
                        ne: 40,
                        sw: 3,
                        se: 3,
                    },
                    col,
                );
            };
            person(0.66, 0.85, c.gamma_multiply(0.6));
            person(0.36, 1.0, c);
        }
        Icon::Replay => {
            let ctr = r.center();
            let rad = w * 0.42;
            let pts: Vec<egui::Pos2> = (0..=24)
                .map(|i| {
                    let a = (40.0 + 290.0 * i as f32 / 24.0).to_radians();
                    ctr + vec2(a.cos(), -a.sin()) * rad
                })
                .collect();
            let tip = pts[0];
            p.add(Shape::line(pts, line));
            p.add(Shape::convex_polygon(
                vec![
                    tip + vec2(-w * 0.2, -w * 0.02),
                    tip + vec2(w * 0.08, -w * 0.2),
                    tip + vec2(w * 0.08, w * 0.12),
                ],
                c,
                Stroke::NONE,
            ));
            p.line_segment([ctr, ctr + vec2(0.0, -rad * 0.55)], line);
            p.line_segment([ctr, ctr + vec2(rad * 0.4, rad * 0.2)], line);
        }
        Icon::Hammer => {
            let rot = |pts: [(f32, f32); 4]| -> Vec<egui::Pos2> {
                let (s, co) = (-0.7f32).sin_cos();
                pts.iter()
                    .map(|&(x, y)| {
                        let (dx, dy) = (x - 0.5, y - 0.5);
                        at(0.5 + dx * co - dy * s, 0.5 + dx * s + dy * co)
                    })
                    .collect()
            };
            p.add(Shape::convex_polygon(
                rot([(0.44, 0.3), (0.56, 0.3), (0.56, 1.05), (0.44, 1.05)]),
                c,
                Stroke::NONE,
            ));
            p.add(Shape::convex_polygon(
                rot([(0.18, 0.0), (0.82, 0.0), (0.82, 0.3), (0.18, 0.3)]),
                c,
                Stroke::NONE,
            ));
        }
        Icon::Gear => {
            let ctr = r.center();
            for i in 0..8 {
                let a = std::f32::consts::TAU * i as f32 / 8.0;
                let (s, co) = a.sin_cos();
                let tooth = [(-0.09, 0.3), (0.09, 0.3), (0.09, 0.5), (-0.09, 0.5)]
                    .map(|(x, y)| ctr + vec2(x * co - y * s, x * s + y * co) * w);
                p.add(Shape::convex_polygon(tooth.to_vec(), c, Stroke::NONE));
            }
            p.circle_filled(ctr, w * 0.34, c);
            p.circle_filled(ctr, w * 0.14, bg);
        }
        Icon::Door => {
            p.rect_stroke(
                egui::Rect::from_min_max(at(0.08, 0.05), at(0.58, 0.95)),
                2.0,
                line,
                egui::StrokeKind::Middle,
            );
            p.line_segment([at(0.38, 0.5), at(0.95, 0.5)], line);
            p.add(Shape::convex_polygon(
                vec![at(1.0, 0.5), at(0.76, 0.32), at(0.76, 0.68)],
                c,
                Stroke::NONE,
            ));
        }
        Icon::Monitor => {
            p.rect_stroke(
                egui::Rect::from_min_max(at(0.0, 0.08), at(1.0, 0.72)),
                3.0,
                line,
                egui::StrokeKind::Middle,
            );
            p.line_segment([at(0.5, 0.72), at(0.5, 0.92)], line);
            p.line_segment([at(0.25, 0.94), at(0.75, 0.94)], line);
        }
        Icon::Globe => {
            let ctr = r.center();
            let rad = w * 0.46;
            p.circle_stroke(ctr, rad, line);
            let ell: Vec<egui::Pos2> = (0..=32)
                .map(|i| {
                    let a = std::f32::consts::TAU * i as f32 / 32.0;
                    ctr + vec2(a.cos() * rad * 0.42, a.sin() * rad)
                })
                .collect();
            p.add(Shape::line(ell, line));
            p.line_segment([ctr - vec2(rad, 0.0), ctr + vec2(rad, 0.0)], line);
        }
        Icon::Link => {
            p.add(Shape::line(
                vec![
                    at(0.55, 0.05),
                    at(0.95, 0.05),
                    at(0.95, 0.95),
                    at(0.55, 0.95),
                ],
                line,
            ));
            p.line_segment([at(0.02, 0.5), at(0.62, 0.5)], line);
            p.add(Shape::convex_polygon(
                vec![at(0.74, 0.5), at(0.5, 0.3), at(0.5, 0.7)],
                c,
                Stroke::NONE,
            ));
        }
        Icon::Scroll => {
            p.rect_stroke(
                egui::Rect::from_min_max(at(0.12, 0.0), at(0.88, 1.0)),
                3.0,
                line,
                egui::StrokeKind::Middle,
            );
            for y in [0.28, 0.5, 0.72] {
                p.line_segment([at(0.3, y), at(0.7, y)], line);
            }
        }
        Icon::Map => {
            let pts = vec![
                at(0.0, 0.12),
                at(0.33, 0.0),
                at(0.66, 0.12),
                at(1.0, 0.0),
                at(1.0, 0.88),
                at(0.66, 1.0),
                at(0.33, 0.88),
                at(0.0, 1.0),
            ];
            p.add(Shape::closed_line(pts, line));
            p.line_segment([at(0.33, 0.0), at(0.33, 0.88)], line);
            p.line_segment([at(0.66, 0.12), at(0.66, 1.0)], line);
        }
    }
}

/// How many loading tips there are (`tip-1` … in the i18n tables).
pub const TIPS: usize = 12;

/// The menus' sounds (#424): a soft tick when the pointer moves onto something clickable
/// or the keyboard focus moves, and a click when something is activated. Call
/// [`MenuSounds::frame`] after each `run_ui` with its output; it returns the cues to play.
#[derive(Default)]
pub struct MenuSounds {
    hovered: Option<egui::Id>,
}

impl MenuSounds {
    /// The cues (`ui/hover`, `ui/click`) for this frame, at most one of each.
    pub fn frame(
        &mut self,
        ctx: &egui::Context,
        output: &egui::PlatformOutput,
    ) -> Vec<&'static str> {
        use egui::output::OutputEvent;
        let clicked = output
            .events
            .iter()
            .any(|e| matches!(e, OutputEvent::Clicked(_)));
        let focused = output
            .events
            .iter()
            .any(|e| matches!(e, OutputEvent::FocusGained(_)));
        // (Collected first: reading a response inside the snapshot would deadlock.)
        let ids: Vec<egui::Id> = ctx.interaction_snapshot(|i| i.hovered.iter().copied().collect());
        let hovered = ids.into_iter().find(|id| {
            ctx.read_response(*id)
                .is_some_and(|r| r.enabled() && r.sense.senses_click())
        });
        let entered = hovered.is_some() && hovered != self.hovered;
        self.hovered = hovered;
        if clicked {
            vec!["ui/click"]
        } else if entered || focused {
            vec!["ui/hover"]
        } else {
            Vec::new()
        }
    }
}

/// The game's orange accent.
pub const ACCENT: Color32 = Color32::from_rgb(0xe9, 0xb8, 0x72);

/// Dim the backdrop a little, and more under the title, so the menus stay readable on any
/// theme (#412).
fn scrim(ui: &egui::Ui) {
    let r = ui.max_rect();
    let p = ui.painter();
    p.rect_filled(r, 0.0, Color32::from_black_alpha(50));
    let top = egui::Rect::from_min_max(r.min, egui::pos2(r.max.x, r.min.y + 190.0));
    let mut mesh = egui::Mesh::default();
    let (dark, clear) = (Color32::from_black_alpha(150), Color32::TRANSPARENT);
    mesh.colored_vertex(top.left_top(), dark);
    mesh.colored_vertex(top.right_top(), dark);
    mesh.colored_vertex(top.right_bottom(), clear);
    mesh.colored_vertex(top.left_bottom(), clear);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    p.add(mesh);
}

/// The logotype (#412, #747): the stencilled art when the app has it (large on the hub,
/// smaller on the other screens), else the name in the accent colour over a soft shadow;
/// the version underneath on the main screen.
fn title(ui: &mut egui::Ui, version: bool, logo: Option<&Logo>) {
    if let Some(Logo(logo)) = logo {
        let h: f32 = if version { 132.0 } else { 72.0 };
        let w = (h * 4.0).min(ui.available_width());
        ui.add_space(6.0);
        ui.vertical_centered(|ui| {
            ui.add(egui::Image::new((logo.id(), egui::vec2(w, w / 4.0))));
            if version {
                ui.label(
                    RichText::new(version_line())
                        .small()
                        .color(Color32::from_gray(170)),
                );
            }
        });
        ui.add_space(8.0);
        return;
    }
    let size = if version { 64.0 } else { 44.0 };
    let font = FontId::proportional(size);
    let h = size * 1.25;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), h + 16.0),
        egui::Sense::hover(),
    );
    let at = egui::pos2(rect.center().x, rect.top() + 16.0);
    let p = ui.painter();
    for (d, a) in [(4.0, 70u8), (2.5, 110), (1.5, 160)] {
        p.text(
            at + egui::vec2(d * 0.6, d),
            egui::Align2::CENTER_TOP,
            "TERRAFORM TACTICS",
            font.clone(),
            Color32::from_black_alpha(a),
        );
    }
    p.text(
        at,
        egui::Align2::CENTER_TOP,
        "TERRAFORM TACTICS",
        font,
        ACCENT,
    );
    if version {
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(version_line())
                    .small()
                    .color(Color32::from_gray(200)),
            );
        });
    }
    ui.add_space(12.0);
}

/// A screen's content in a centred column `width` wide: on a translucent card over the
/// backdrop (#412), else as is. The body scrolls when it's taller than the window (#571).
fn card<R>(
    ui: &mut egui::Ui,
    backdrop: bool,
    width: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    card_with_footer(ui, backdrop, width, |_| {}, add, |_| {})
}

/// The height kept for a card's footer row (Back, Save, …), px.
const FOOTER_H: f32 = 52.0;

/// Where the last card's bottom edge was drawn, in screen points: tests check every screen
/// fits the window (#571).
pub const CARD_BOTTOM: &str = "menu.card_bottom";

/// [`card`] with a footer row that stays on screen under the scrolling body (#571), so a
/// long screen's Back and Save never fall off a laptop's window.
fn card_with_footer<R>(
    ui: &mut egui::Ui,
    backdrop: bool,
    width: f32,
    header: impl FnOnce(&mut egui::Ui),
    add: impl FnOnce(&mut egui::Ui) -> R,
    footer: impl FnOnce(&mut egui::Ui),
) -> R {
    let pad = if backdrop { 20.0 } else { 0.0 };
    let width = width.min(ui.available_width() - 2.0 * pad).max(100.0);
    let margin = ((ui.available_width() - width - 2.0 * pad) / 2.0).max(0.0);
    // The card stops 8 px above the window's bottom edge (its shadow shows under it).
    let height = (ui.available_height() - 2.0 * pad - 8.0).max(120.0);
    let out = ui.horizontal_top(|ui| {
        ui.add_space(margin);
        let column = |ui: &mut egui::Ui| {
            ui.vertical(|ui| {
                ui.set_min_width(width);
                ui.set_max_width(width);
                // A header (tabs) stays put above the scrolling body.
                let top = ui.min_rect().height();
                header(ui);
                let header_h = ui.min_rect().height() - top;
                let body_h = height - FOOTER_H - header_h;
                let r = egui::ScrollArea::vertical()
                    .id_salt("card-body")
                    .scroll_bar_visibility(
                        egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                    )
                    .max_height(body_h.max(60.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.set_min_width(width - 12.0);
                        ui.set_max_width(width - 12.0);
                        add(ui)
                    })
                    .inner;
                ui.add_space(6.0);
                footer(ui);
                r
            })
            .inner
        };
        if !backdrop {
            return column(ui);
        }
        egui::Frame::new()
            .fill(CARD)
            .corner_radius(egui::CornerRadius::same(10))
            .stroke(egui::Stroke::new(1.0, Color32::from_rgb(0x4a, 0x3e, 0x32)))
            .shadow(egui::epaint::Shadow {
                offset: [0, 6],
                blur: 24,
                spread: 0,
                color: Color32::from_black_alpha(110),
            })
            .inner_margin(egui::Margin::same(pad as i8))
            .show(ui, column)
            .inner
    });
    let bottom = out.response.rect.bottom();
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::unique(CARD_BOTTOM), bottom));
    out.inner
}

/// The menus' look: dark slate panels, the orange accent, rounded widgets, and large
/// text (§11.4: never under 14 px; menus use 18).
pub fn apply_style(ctx: &egui::Context) {
    let mut style = (*ctx.global_style()).clone();
    style.text_styles = [
        (TextStyle::Heading, FontId::proportional(40.0)),
        (TextStyle::Body, FontId::proportional(18.0)),
        (TextStyle::Button, FontId::proportional(20.0)),
        (TextStyle::Monospace, FontId::monospace(16.0)),
        (TextStyle::Small, FontId::proportional(15.0)),
    ]
    .into();
    style.spacing.item_spacing = egui::vec2(10.0, 10.0);
    style.spacing.button_padding = egui::vec2(16.0, 8.0);
    let mut v = egui::Visuals::dark();
    // A hand over anything clickable (#424).
    v.interact_cursor = Some(egui::CursorIcon::PointingHand);
    v.panel_fill = Color32::from_rgb(0x1e, 0x19, 0x15);
    v.window_fill = Color32::from_rgb(0x26, 0x20, 0x1b);
    v.extreme_bg_color = Color32::from_rgb(0x15, 0x11, 0x0e);
    v.selection.bg_fill = Color32::from_rgb(0xc8, 0x6a, 0x1e);
    v.hyperlink_color = ACCENT;
    for w in [
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = egui::CornerRadius::same(6);
    }
    // The same skin as the HUD panels (#333): rounded frames with a thin light rim.
    let rim = Color32::from_rgb(0x4a, 0x3e, 0x32);
    v.window_corner_radius = egui::CornerRadius::same(8);
    v.menu_corner_radius = egui::CornerRadius::same(6);
    v.window_stroke = egui::Stroke::new(1.0, rim);
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, rim);
    v.widgets.noninteractive.corner_radius = egui::CornerRadius::same(6);
    v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, Color32::from_rgb(0x44, 0x39, 0x2e));
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(0x33, 0x2b, 0x23);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x4a, 0x3e, 0x32);
    v.widgets.active.weak_bg_fill = Color32::from_rgb(0xc8, 0x6a, 0x1e);
    // Keyboard focus must be obvious (§11.4).
    v.widgets.hovered.bg_stroke = egui::Stroke::new(2.0, ACCENT);
    v.selection.stroke = egui::Stroke::new(2.0, ACCENT);
    style.visuals = v;
    ctx.set_global_style(style);
}

/// The join codes in a lobby's code text: the game's own first, then any `Label: code`
/// lines (`Browsers: wt:…`), each as `(label, code)`.
fn join_codes(text: &str) -> Vec<(Option<&str>, &str)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| match l.split_once(": ") {
            Some((label, code)) if !label.contains('#') => (Some(label), code.trim()),
            _ => (None, l),
        })
        .collect()
}

/// A gamepad press as the key the menus understand (#522): the d-pad or left stick moves
/// focus (down and right forward, as Tab; up and left back, as Shift+Tab), South activates
/// (Enter), East and Start go back (Escape), and the shoulders nudge sliders and lists
/// (arrows). `None` for the rest.
pub fn pad_menu_key(name: &str) -> Option<(egui::Key, egui::Modifiers)> {
    use egui::{Key, Modifiers};
    Some(match name {
        "PadDPadDown" | "PadStickDown" => (Key::Tab, Modifiers::NONE),
        "PadDPadUp" | "PadStickUp" => (Key::Tab, Modifiers::SHIFT),
        "PadSouth" => (Key::Enter, Modifiers::NONE),
        "PadEast" | "PadStart" => (Key::Escape, Modifiers::NONE),
        "PadDPadLeft" | "PadStickLeft" | "PadLeftTrigger" => (Key::ArrowLeft, Modifiers::NONE),
        "PadDPadRight" | "PadStickRight" | "PadRightTrigger" => (Key::ArrowRight, Modifiers::NONE),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn pad_presses_drive_the_menus_like_keys() {
        use egui::{Key, Modifiers};
        assert_eq!(
            super::pad_menu_key("PadDPadDown"),
            Some((Key::Tab, Modifiers::NONE))
        );
        assert_eq!(
            super::pad_menu_key("PadStickUp"),
            Some((Key::Tab, Modifiers::SHIFT))
        );
        assert_eq!(
            super::pad_menu_key("PadSouth"),
            Some((Key::Enter, Modifiers::NONE))
        );
        assert_eq!(
            super::pad_menu_key("PadEast"),
            Some((Key::Escape, Modifiers::NONE))
        );
        assert_eq!(super::pad_menu_key("PadNorth"), None);
    }

    use super::*;

    #[test]
    fn join_codes_split_the_game_and_browser_codes() {
        let text = "192.168.0.1:7777#abc\nBrowsers: wt:192.168.0.1:7778#def";
        assert_eq!(
            join_codes(text),
            [
                (None, "192.168.0.1:7777#abc"),
                (Some("Browsers"), "wt:192.168.0.1:7778#def"),
            ]
        );
        // Relay codes contain a colon but no label.
        assert_eq!(
            join_codes("relay:1.2.3.4:7700#ff"),
            [(None, "relay:1.2.3.4:7700#ff")]
        );
    }

    fn catalog() -> Catalog {
        Catalog {
            schemes: vec![
                ("intermediate".into(), "Intermediate".into()),
                ("pro".into(), "Pro".into()),
            ],
            maps: vec!["classic_hills".into(), "cavern".into()],
            themes: vec!["grassland".into()],
        }
    }

    /// Run one frame with `events` (keys pressed this frame).
    fn frame(ctx: &egui::Context, menu: &mut Menu, events: Vec<egui::Event>) -> Option<MenuAction> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = None;
        let mut full = ctx.run_ui(input, |ui| out = menu.show(ui));
        full.textures_delta.clear(); // no renderer here
        out
    }

    fn key(k: egui::Key) -> Vec<egui::Event> {
        let m = egui::Modifiers::default();
        vec![
            egui::Event::Key {
                key: k,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: m,
            },
            egui::Event::Key {
                key: k,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: m,
            },
        ]
    }

    #[test]
    fn settings_tabs_draw_and_name_every_action() {
        // #556: readable names, never enum names; every tab draws.
        for lang in ["en-US", "fr"] {
            let st = crate::i18n::Strings::new(lang);
            for a in Bindings::default().0.keys() {
                let name = action_name(&st, *a);
                assert!(!name.starts_with("action-"), "{a:?} has no name in {lang}");
            }
            for g in crate::input::Group::ALL {
                assert!(!st.get(g.label_key()).starts_with("group-"));
            }
        }
        let ctx = egui::Context::default();
        let mut m = Menu::new(catalog(), Settings::default());
        m.screen = Screen::Settings;
        for tab in SettingsTab::ALL {
            m.set_settings_tab(tab);
            frame(&ctx, &mut m, Vec::new());
            assert_eq!(m.settings_tab(), tab);
        }
        // Graphics: clicking a style picks it (the save applies it).
        m.settings.graphics.style = "flat".into();
        assert_eq!(
            m.settings().graphics.style(),
            tt_render::style::GraphicsStyle::Flat
        );
    }

    #[test]
    fn every_screen_fits_a_laptop_window() {
        // #571: the Settings screen ran off the owner's laptop. Each card stops inside the
        // window at common laptop sizes, with or without the backdrop.
        for (w, h) in [(1280.0, 720.0), (1366.0, 768.0), (1600.0, 900.0)] {
            for backdrop in [false, true] {
                for screen in [
                    Screen::Main,
                    Screen::Play,
                    Screen::Multiplayer,
                    Screen::Workshop,
                    Screen::Host,
                    Screen::Join,
                    Screen::Settings,
                    Screen::Replays,
                    Screen::SchemeEditor,
                    Screen::Deal,
                ] {
                    let ctx = egui::Context::default();
                    apply_style(&ctx);
                    let mut m = Menu::new(catalog(), Settings::default());
                    m.backdrop = backdrop;
                    // The longest tab (#556).
                    m.set_settings_tab(SettingsTab::Controls);
                    if screen == Screen::SchemeEditor {
                        m.open_editor();
                    } else if screen == Screen::Deal {
                        m.open_deal();
                    } else {
                        m.screen = screen.clone();
                    }
                    for _ in 0..3 {
                        let input = egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(w, h),
                            )),
                            ..Default::default()
                        };
                        let mut full = ctx.run_ui(input, |ui| {
                            let _ = m.show(ui);
                        });
                        full.textures_delta.clear();
                    }
                    let bottom: f32 = ctx
                        .data(|d| d.get_temp(egui::Id::unique(CARD_BOTTOM)))
                        .expect("a card was drawn");
                    assert!(
                        bottom <= h,
                        "{screen:?} at {w}x{h} (backdrop {backdrop}) ends at {bottom}"
                    );
                }
            }
        }
    }

    #[test]
    fn menus_tick_on_hover_and_focus_and_click_on_press() {
        // #424.
        let ctx = egui::Context::default();
        apply_style(&ctx);
        let mut m = Menu::new(catalog(), Settings::default());
        let mut sounds = MenuSounds::default();
        let mut run = |m: &mut Menu, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                )),
                events,
                ..Default::default()
            };
            let mut full = ctx.run_ui(input, |ui| {
                let _ = m.show(ui);
            });
            full.textures_delta.clear();
            sounds.frame(&ctx, &full.platform_output)
        };
        run(&mut m, Vec::new());
        run(&mut m, Vec::new());
        // Keyboard: focus moves to the next button.
        assert_eq!(run(&mut m, key(egui::Key::Tab)), vec!["ui/hover"]);
        assert_eq!(run(&mut m, Vec::new()), Vec::<&str>::new(), "once");
        assert_eq!(run(&mut m, key(egui::Key::Enter)), vec!["ui/click"]);
        // The pointer down the main menu's column ticks on each button it enters.
        m.screen = Screen::Main;
        run(&mut m, Vec::new());
        let mut ticks = 0;
        for y in (200..700).step_by(10) {
            let at = egui::Event::PointerMoved(egui::pos2(800.0, y as f32));
            ticks += run(&mut m, vec![at]).len();
        }
        assert!(
            ticks >= 3,
            "moving down the buttons ticks on each ({ticks})"
        );
    }

    #[test]
    fn every_loading_tip_has_text_and_they_take_turns() {
        let en = crate::i18n::Strings::keys(crate::i18n::FALLBACK);
        for n in 1..=TIPS {
            assert!(en.contains(&format!("tip-{n}")), "tip-{n}");
        }
        assert!(
            !en.contains(&format!("tip-{}", TIPS + 1)),
            "TIPS counts them all"
        );
        let mut m = Menu::new(catalog(), Settings::default());
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..TIPS {
            m.lobby("Building the map");
            seen.insert(m.tip);
        }
        assert_eq!(seen.len(), TIPS, "every tip comes round");
    }

    #[test]
    fn every_screen_draws() {
        let ctx = egui::Context::default();
        apply_style(&ctx);
        let mut m = Menu::new(catalog(), Settings::default());
        for s in [
            Screen::Main,
            Screen::Play,
            Screen::Multiplayer,
            Screen::Workshop,
            Screen::Host,
            Screen::Join,
            Screen::Settings,
            Screen::Replays,
        ] {
            m.screen = s.clone();
            frame(&ctx, &mut m, vec![]);
            assert_eq!(m.screen, s, "drawing doesn't change the screen");
        }
        m.lobby("Waiting for players");
        m.set_lobby_code("127.0.0.1:7777#abcd".into());
        frame(&ctx, &mut m, vec![]);
        assert!(matches!(&m.screen, Screen::Lobby { code: Some(_), .. }));
    }

    #[test]
    fn quick_match_deals_three_battles_and_enter_plays_the_first() {
        // #534, #690: the hub opens on Quick Match; Enter deals three battles, and Enter
        // again plays the first against one AI. Keyboard only.
        let ctx = egui::Context::default();
        let mut cat = catalog();
        cat.maps.push(QUICK_MAP.into());
        cat.themes = vec!["grassland".into(), "arctic".into(), "desert".into()];
        let mut m = Menu::new(cat, Settings::default());
        m.entropy = 42;
        frame(&ctx, &mut m, vec![]); // focus lands on Quick Match
        let a = frame(&ctx, &mut m, key(egui::Key::Enter));
        assert_eq!(a, None, "the first press deals");
        assert_eq!(m.screen, Screen::Deal);
        let hand = m.hand.clone().expect("dealt");
        assert_ne!(hand[0].map, hand[1].map);
        frame(&ctx, &mut m, vec![]); // focus lands on the first card
                                     // R rerolls the focused card; the others stay.
        frame(&ctx, &mut m, key(egui::Key::R));
        frame(&ctx, &mut m, vec![]);
        let after = m.hand.clone().expect("hand");
        assert_ne!(after[0], hand[0], "rerolled");
        assert_eq!(after[1..], hand[1..]);
        let a = frame(&ctx, &mut m, key(egui::Key::Enter));
        let a = a.or_else(|| frame(&ctx, &mut m, vec![]));
        let Some(MenuAction::Start(s)) = a else {
            panic!("no match started: {a:?}");
        };
        assert_eq!(s, m.battle_setup(&after[0]));
        assert_eq!((s.teams, s.ai_teams, s.ai_level), (2, 1, 3));
        assert_eq!(s.map.as_ref(), Some(&after[0].map));
        assert_eq!(s.net, Net::Local);
        assert_eq!(m.settings().recent_battles, [after[0].recent_key()]);
        // Esc from the deal goes back to the hub.
        m.screen = Screen::Deal;
        frame(&ctx, &mut m, key(egui::Key::Escape));
        assert_eq!(m.screen, Screen::Main);
        // Themes and seeds vary across presses.
        let mut themes = std::collections::BTreeSet::new();
        for e in 0..32 {
            m.entropy = e;
            themes.insert(m.quick_setup().theme);
        }
        assert_eq!(themes.len(), 3, "every theme comes up");
    }

    #[test]
    fn a_pasted_battle_code_sets_up_that_battle() {
        // #690.
        let ctx = egui::Context::default();
        let mut m = Menu::new(catalog(), Settings::default());
        m.screen = Screen::Play;
        let b = crate::deal::Battle {
            scheme: m.catalog.schemes[1].0.clone(),
            map: m.catalog.maps[0].clone(),
            theme: m.catalog.themes[0].clone(),
            size: "large".into(),
            modifiers: 2,
            seed: 123_456,
        };
        frame(&ctx, &mut m, vec![]);
        let code = b.code();
        assert!(!m.apply_code("not a code"));
        assert!(m.apply_code(&code));
        frame(&ctx, &mut m, vec![]);
        assert_eq!(m.setup.scheme, b.scheme);
        assert_eq!(m.setup.map.as_ref(), Some(&b.map));
        assert_eq!(
            (m.setup.size.as_str(), m.setup.modifiers, m.setup.seed),
            ("large", 2, 123_456)
        );
        assert_eq!(m.seed_text, "123456");
    }

    #[test]
    fn the_last_choices_are_remembered() {
        // #534: starting a local match records its choices; a new menu starts from them.
        let ctx = egui::Context::default();
        let mut m = Menu::new(catalog(), Settings::default());
        m.setup.scheme = "pro".into();
        m.setup.ai_level = 5;
        m.setup.teams = 4;
        m.setup.ai_teams = 2;
        m.setup.map = Some("cavern".into());
        frame(&ctx, &mut m, vec![]);
        // Quick Match deals (#690), then the first battle plays.
        frame(&ctx, &mut m, key(egui::Key::Enter));
        frame(&ctx, &mut m, vec![]);
        let started =
            frame(&ctx, &mut m, key(egui::Key::Enter)).or_else(|| frame(&ctx, &mut m, vec![]));
        assert!(matches!(started, Some(MenuAction::Start(_))), "{started:?}");
        let last = m.settings().last_match.clone();
        assert_eq!(last.scheme, "pro");
        assert_eq!((last.ai_level, last.teams, last.ai_teams), (5, 4, 2));
        assert_eq!(last.map.as_deref(), Some("cavern"));
        let again = Menu::new(
            catalog(),
            Settings {
                last_match: last,
                ..Settings::default()
            },
        );
        assert_eq!(again.setup.scheme, "pro");
        assert_eq!(again.quick_setup().ai_level, 5);
        assert_eq!(again.quick_setup().teams, 2, "Quick Match stays one on one");
        // Choices that no longer exist fall back.
        let gone = Menu::new(
            catalog(),
            Settings {
                last_match: LastMatch {
                    scheme: "deleted".into(),
                    map: Some("deleted".into()),
                    teams: 99,
                    ai_teams: 99,
                    ..LastMatch::default()
                },
                ..Settings::default()
            },
        );
        assert_eq!(gone.setup.scheme, "intermediate");
        assert_eq!(gone.setup.map, None);
        assert_eq!((gone.setup.teams, gone.setup.ai_teams), (8, 7));
    }

    #[test]
    fn keyboard_only_reaches_every_mode() {
        // §11.4: Tab moves along the hub's tiles; Enter opens one; Esc goes back up.
        let ctx = egui::Context::default();
        let mut m = Menu::new(catalog(), Settings::default());
        frame(&ctx, &mut m, vec![]);
        let mut reached = std::collections::BTreeSet::new();
        for n in 1..20 {
            m.screen = Screen::Main;
            ctx.memory_mut(|mem| mem.surrender_focus(mem.focused().unwrap_or(egui::Id::NULL)));
            frame(&ctx, &mut m, vec![]);
            for _ in 0..n {
                frame(&ctx, &mut m, key(egui::Key::Tab));
            }
            let a = frame(&ctx, &mut m, key(egui::Key::Enter));
            frame(&ctx, &mut m, vec![]);
            if a == Some(MenuAction::Quit) {
                reached.insert("quit".to_owned());
            } else if m.screen != Screen::Main {
                reached.insert(format!("{:?}", m.screen));
            }
        }
        for s in ["Play", "Multiplayer", "Replays", "Settings", "quit"] {
            assert!(reached.contains(s), "{s} not reached: {reached:?}");
        }
        // Down into Multiplayer, Host, and back up with Esc.
        m.screen = Screen::Host;
        frame(&ctx, &mut m, key(egui::Key::Escape));
        assert_eq!(m.screen, Screen::Multiplayer);
        frame(&ctx, &mut m, key(egui::Key::Escape));
        assert_eq!(m.screen, Screen::Main);
        m.screen = Screen::Play;
        frame(&ctx, &mut m, key(egui::Key::Escape));
        assert_eq!(m.screen, Screen::Main);
        assert_eq!(Screen::MapEditor.parent(), Screen::Workshop);
    }

    #[test]
    fn every_ai_level_has_a_name() {
        let en = crate::i18n::Strings::keys(crate::i18n::FALLBACK);
        for n in 1..=5 {
            assert!(en.contains(&format!("menu-ai-{n}")), "menu-ai-{n}");
        }
    }

    #[test]
    fn keyboard_only_picks_a_replay() {
        // #362: the first replay has focus; Enter watches it, Esc goes back.
        let ctx = egui::Context::default();
        let mut m = Menu::new(catalog(), Settings::default());
        m.set_replays(vec![
            ("newest".into(), "/r/b.ttrp".into()),
            ("older".into(), "/r/a.ttrp".into()),
        ]);
        m.screen = Screen::Replays;
        frame(&ctx, &mut m, vec![]);
        let picked = frame(&ctx, &mut m, key(egui::Key::Enter));
        let picked = picked.or_else(|| frame(&ctx, &mut m, vec![]));
        assert_eq!(picked, Some(MenuAction::WatchReplay("/r/b.ttrp".into())));
        m.screen = Screen::Replays;
        frame(&ctx, &mut m, key(egui::Key::Escape));
        assert_eq!(m.screen, Screen::Main);
    }

    #[test]
    fn errors_and_cancel_from_the_lobby() {
        let ctx = egui::Context::default();
        let mut m = Menu::new(catalog(), Settings::default());
        m.set_error("bad lobby code".into());
        assert!(matches!(&m.screen, Screen::Lobby { error: Some(e), .. } if e == "bad lobby code"));
        assert_eq!(
            frame(&ctx, &mut m, key(egui::Key::Escape)),
            Some(MenuAction::CancelLobby)
        );
        assert_eq!(m.screen, Screen::Main);
    }

    #[test]
    fn rebinding_replaces_adds_cancels_and_shows_conflicts() {
        // #67.
        let mut m = Menu::new(Catalog::default(), Settings::default());
        let fire = |m: &Menu| m.settings().bindings.0[&Action::Fire].clone();
        m.start_capture(Action::Fire, Some(0));
        assert!(m.capturing());
        m.capture_key(KeyName::from("KeyF"));
        assert!(!m.capturing());
        assert_eq!(fire(&m)[0].0, "KeyF", "replaced");
        m.start_capture(Action::Fire, None);
        m.capture_key(KeyName::from("ControlLeft"));
        assert!(
            fire(&m).iter().any(|k| k.0 == "ControlLeft"),
            "added (modifiers bind)"
        );
        let before = fire(&m);
        m.start_capture(Action::Fire, None);
        m.capture_key(KeyName::from("Escape"));
        assert_eq!(fire(&m), before, "Esc cancels");
        // WalkLeft on ArrowRight clashes with WalkRight (both Movement).
        assert!(m.settings().bindings.conflicts().is_empty());
        m.start_capture(Action::WalkLeft, Some(0));
        m.capture_key(KeyName::from("ArrowRight"));
        assert!(!m.settings().bindings.conflicts().is_empty());
    }
}
