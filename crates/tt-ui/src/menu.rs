//! Main menu, match setup, lobby and settings (§11.1, #63), in egui with the game's own
//! style ([`apply_style`]).
//!
//! The menu is pure UI: [`Menu::show`] draws the current [`Screen`] and returns a
//! [`MenuAction`] when the player commits to something. The app performs it: it starts a
//! match from a [`MatchSetup`], saves settings, or quits. While a match is being set up,
//! hosting or joining can wait on other players, so the app shows the [`Screen::Lobby`]
//! screen (with the lobby code to share) until the match begins.
//!
//! Everything is keyboard-reachable (§11.4): Tab and Shift+Tab move between widgets, and
//! Enter or Space activate them. Esc goes back a screen. Text is at least 18 px.

use crate::input::{Action, AudioSettings, Bindings, KeyName, Settings};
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
        }
    }
}

/// Which screen is up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    /// Title and the main choices.
    Main,
    /// Match setup for local play.
    Play,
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
    settings: Settings,
    /// Interface strings in the settings' language (#69).
    strings: crate::i18n::Strings,
    /// Rebinding (#67): the action waiting for a key, and which of its keys it replaces
    /// (`None` adds one).
    capture: Option<(Action, Option<usize>)>,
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
            setup: MatchSetup::default(),
            catalog,
            host_bind: "0.0.0.0:7777".into(),
            host_remote: 1,
            host_relay: false,
            join_code: String::new(),
            seed_text: "1".into(),
            strings: crate::i18n::Strings::new(&settings.language),
            capture: None,
            settings,
            content: None,
            editor: None,
            map_editor: None,
            note: None,
            replays: Vec::new(),
            backdrop: false,
            tip: 0,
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
            title(ui, self.screen == Screen::Main);
            if self.screen == Screen::Main {
                card(ui, backdrop, 300.0, |ui| self.main(ui, &mut action));
                return;
            }
            if self.screen == Screen::MapEditor {
                // Full width: the map preview needs the room.
                match self.map_editor.as_mut().and_then(|e| e.show(ui)) {
                    Some(crate::map_editor::MapEditorAction::Save { def, mask }) => {
                        action = Some(MenuAction::SaveMap { def, mask });
                    }
                    Some(crate::map_editor::MapEditorAction::Back) => self.screen = Screen::Main,
                    None => {}
                }
                return;
            }
            // Forms sit in a centred column, not against the window's edge.
            card(ui, backdrop, 760.0, |ui| match self.screen.clone() {
                Screen::Main | Screen::MapEditor => {}
                Screen::SchemeEditor => match self.editor.as_mut().and_then(|e| e.show(ui)) {
                    Some(crate::scheme_editor::EditorAction::Save(s)) => {
                        action = Some(MenuAction::SaveScheme(s));
                        self.screen = Screen::Main;
                    }
                    Some(crate::scheme_editor::EditorAction::Back) => self.screen = Screen::Main,
                    None => {}
                },
                Screen::Play | Screen::Host => self.setup_screen(ui, &mut action),
                Screen::Join => self.join(ui, &mut action),
                Screen::Settings => self.settings_screen(ui, &mut action),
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
                _ => self.screen = Screen::Main,
            }
        }
        if matches!(action, Some(MenuAction::CancelLobby)) {
            self.screen = Screen::Main;
        }
        action
    }

    fn main(&mut self, ui: &mut egui::Ui, action: &mut Option<MenuAction>) {
        ui.vertical_centered(|ui| {
            let w = egui::vec2(280.0, 44.0);
            let t = |k: &str| self.strings.get(k);
            let play = ui.add_sized(w, egui::Button::new(t("menu-play")));
            if ui.memory(|m| m.focused().is_none()) {
                play.request_focus();
            }
            if play.clicked() {
                self.setup.net = Net::Local;
                self.screen = Screen::Play;
            }
            let (host, join, schemes, maps, replays, settings, quit) = (
                t("menu-host"),
                t("menu-join"),
                t("menu-scheme-editor"),
                t("menu-map-editor"),
                t("menu-replays"),
                t("menu-settings"),
                t("menu-quit"),
            );
            if ui.add_sized(w, egui::Button::new(host)).clicked() {
                self.screen = Screen::Host;
            }
            if ui.add_sized(w, egui::Button::new(join)).clicked() {
                self.screen = Screen::Join;
            }
            let editable = self.content.is_some();
            if ui
                .add_enabled(editable, egui::Button::new(schemes).min_size(w))
                .clicked()
            {
                self.open_editor();
            }
            if ui
                .add_enabled(editable, egui::Button::new(maps).min_size(w))
                .clicked()
            {
                self.open_map_editor();
            }
            if ui.add_sized(w, egui::Button::new(replays)).clicked() {
                self.screen = Screen::Replays;
            }
            if ui.add_sized(w, egui::Button::new(settings)).clicked() {
                self.screen = Screen::Settings;
            }
            // A browser tab is closed, not quit.
            if !cfg!(target_arch = "wasm32") && ui.add_sized(w, egui::Button::new(quit)).clicked() {
                *action = Some(MenuAction::Quit);
            }
            if let Some(n) = &self.note {
                ui.add_space(8.0);
                ui.weak(n);
            }
        });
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
        egui::ScrollArea::vertical()
            .max_height(420.0)
            .show(ui, |ui| {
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
            });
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

    fn setup_screen(&mut self, ui: &mut egui::Ui, action: &mut Option<MenuAction>) {
        let hosting = self.screen == Screen::Host;
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(if hosting { "Host a match" } else { "Play" }).strong());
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
                if ui.text_edit_singleline(&mut self.seed_text).changed() {
                    if let Ok(v) = self.seed_text.trim().parse() {
                        s.seed = v;
                    }
                }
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
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            if ui.button("Back").clicked() {
                self.screen = Screen::Main;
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
                    self.screen = Screen::Main;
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

    fn settings_screen(&mut self, ui: &mut egui::Ui, action: &mut Option<MenuAction>) {
        let st = &self.strings;
        let t = |k: &str| st.get(k);
        ui.label(RichText::new(t("settings-sound")).strong());
        let a: &mut AudioSettings = &mut self.settings.audio;
        egui::Grid::new("audio")
            .num_columns(2)
            .spacing([24.0, 10.0])
            .show(ui, |ui| {
                for (key, v) in [
                    ("settings-volume-master", &mut a.master),
                    ("settings-volume-sfx", &mut a.sfx),
                    ("settings-volume-voice", &mut a.voice),
                    ("settings-volume-music", &mut a.music),
                    ("settings-volume-ambience", &mut a.ambience),
                ] {
                    ui.label(t(key));
                    ui.add(egui::Slider::new(v, 0.0..=1.0).show_value(false));
                    ui.end_row();
                }
            });
        ui.add_space(12.0);
        ui.label(RichText::new(t("settings-display")).strong());
        let mut language = self.settings.language.clone();
        egui::Grid::new("display")
            .num_columns(2)
            .spacing([24.0, 10.0])
            .show(ui, |ui| {
                ui.label(t("settings-hud-scale"));
                ui.add(
                    egui::Slider::new(&mut self.settings.hud_scale, 1.0..=2.0)
                        .step_by(0.25)
                        .fixed_decimals(2),
                );
                ui.end_row();
                ui.label(t("settings-language"));
                let shown = crate::i18n::LANGUAGES
                    .iter()
                    .find(|(c, _)| *c == language)
                    .map_or(language.clone(), |(_, n)| (*n).to_owned());
                egui::ComboBox::from_id_salt("language")
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        for (code, name) in crate::i18n::LANGUAGES {
                            ui.selectable_value(&mut language, (*code).to_owned(), *name);
                        }
                    });
                ui.end_row();
            });
        let mut again = !self.settings.seen_controls;
        ui.checkbox(&mut again, t("settings-show-card"));
        self.settings.seen_controls = !again;
        ui.checkbox(&mut self.settings.fullscreen, t("settings-fullscreen"));
        let mut intro = !self.settings.skip_intro;
        ui.checkbox(&mut intro, t("settings-show-intro"));
        self.settings.skip_intro = !intro;
        ui.add_space(12.0);
        ui.label(RichText::new(t("settings-controls")).strong());
        // Aim by pointing and pad rumble (#522).
        ui.checkbox(&mut self.settings.pointer_aim, t("settings-pointer-aim"));
        ui.horizontal(|ui| {
            ui.label(t("settings-rumble"));
            ui.add(
                egui::Slider::new(&mut self.settings.rumble, 0.0..=1.0)
                    .step_by(0.1)
                    .fixed_decimals(1),
            );
        });
        ui.label(t("settings-rebind-hint"));
        let mut remove: Option<(Action, usize)> = None;
        let mut start: Option<(Action, Option<usize>)> = None;
        let capture = self.capture;
        egui::ScrollArea::vertical()
            .max_height(300.0)
            .show(ui, |ui| {
                egui::Grid::new("keys")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        for (act, keys) in self.settings.bindings.0.iter() {
                            ui.label(format!("{act:?}"));
                            ui.horizontal_wrapped(|ui| {
                                for (i, k) in keys.iter().enumerate() {
                                    let waiting = capture == Some((*act, Some(i)));
                                    let text = if waiting {
                                        t("settings-press-key")
                                    } else {
                                        crate::hud::key_label(&k.0)
                                    };
                                    if ui.button(text).clicked() {
                                        start = Some((*act, Some(i)));
                                    }
                                    if ui.small_button("x").clicked() {
                                        remove = Some((*act, i));
                                    }
                                }
                                let adding = capture == Some((*act, None));
                                let plus = if adding {
                                    t("settings-press-key")
                                } else {
                                    "+".into()
                                };
                                if ui.small_button(plus).clicked() {
                                    start = Some((*act, None));
                                }
                            });
                            ui.end_row();
                        }
                    });
            });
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
        if ui.button(t("settings-reset-keys")).clicked() {
            self.settings.bindings = Bindings::default();
        }
        // Conflicts (§11.3): the same key for two actions in one context. Save waits for them.
        let conflicts = self.settings.bindings.conflicts();
        for (key, acts) in &conflicts {
            let names: Vec<String> = acts.iter().map(|a| format!("{a:?}")).collect();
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
        let can_save = conflicts.is_empty();
        ui.add_space(12.0);
        let (back, save) = (t("settings-back"), t("settings-save"));
        ui.horizontal(|ui| {
            if ui.button(back).clicked() {
                self.screen = Screen::Main;
            }
            if ui
                .add_enabled(can_save, egui::Button::new(RichText::new(save).strong()))
                .clicked()
            {
                *action = Some(MenuAction::SaveSettings(self.settings.clone()));
                self.screen = Screen::Main;
            }
        });
        // A new language shows at once.
        if language != self.settings.language {
            self.settings.language = language;
            self.strings = crate::i18n::Strings::new(&self.settings.language);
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

/// The logotype (#412): large, in the accent colour, over a soft dark shadow, with the
/// version underneath on the main screen.
fn title(ui: &mut egui::Ui, version: bool) {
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
/// backdrop (#412), else as is.
fn card<R>(
    ui: &mut egui::Ui,
    backdrop: bool,
    width: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let pad = if backdrop { 20.0 } else { 0.0 };
    let width = width.min(ui.available_width() - 2.0 * pad).max(100.0);
    let margin = ((ui.available_width() - width - 2.0 * pad) / 2.0).max(0.0);
    ui.horizontal_top(|ui| {
        ui.add_space(margin);
        let column = |ui: &mut egui::Ui| {
            ui.vertical(|ui| {
                ui.set_min_width(width);
                ui.set_max_width(width);
                add(ui)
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
    })
    .inner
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
    fn keyboard_only_reaches_a_local_match() {
        // §11.4: Enter on the focused first button opens Play; Esc goes back.
        let ctx = egui::Context::default();
        let mut m = Menu::new(catalog(), Settings::default());
        frame(&ctx, &mut m, vec![]); // focus lands on Play
        frame(&ctx, &mut m, key(egui::Key::Enter));
        frame(&ctx, &mut m, vec![]);
        assert_eq!(m.screen, Screen::Play);
        frame(&ctx, &mut m, key(egui::Key::Escape));
        assert_eq!(m.screen, Screen::Main);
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
