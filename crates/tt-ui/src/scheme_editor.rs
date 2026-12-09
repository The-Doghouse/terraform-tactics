//! Scheme editor (§11.5, #64): every section of a [`Scheme`], with inline validation from
//! the shared validator (`Content::for_match`, the same as `POST /schemes/validate`), a diff
//! against a preset, and RON/JSON import and export.
//!
//! The editor works on the scheme's JSON, so it covers every field, including ones added
//! later, without a widget per field:
//! - each section is a collapsible group, and each value gets a widget by its type;
//! - a few known enums get combo boxes ([`choices`]);
//! - optional values (`null`) can be set from a template and unset again;
//! - the open maps (weapon overrides, vehicle overrides, environment weights) add and
//!   remove entries by id.
//!
//! Every edit is read back into a `Scheme` and validated. Errors show under their field, and
//! anything not tied to a field is listed at the top.

use crate::menu::ACCENT;
use egui::{Color32, RichText};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use tt_content::scheme::{Scheme, VehicleOverride, WeaponOverride};
use tt_content::validate::Report;
use tt_content::weapon::Ammo;
use tt_content::Content;

const ERROR: Color32 = Color32::from_rgb(0xff, 0x7a, 0x6a);

/// What the editor asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum EditorAction {
    /// Save this (valid) scheme as a preset.
    Save(Box<Scheme>),
    /// Leave the editor.
    Back,
}

/// The editor's state.
#[derive(Clone, Debug)]
pub struct SchemeEditor {
    content: Arc<Content>,
    value: Value,
    template: Value,
    weapon_template: Value,
    vehicle_template: Value,
    /// Optional fields (their template value is `null` in a default scheme), by path.
    optional: Vec<String>,
    /// The preset to diff against.
    base: String,
    /// Field path → error messages.
    errors: BTreeMap<String, Vec<String>>,
    /// Errors not tied to a field (or the scheme failing to read back).
    general: Vec<String>,
    /// The import/export box.
    io_text: String,
    io_note: Option<String>,
    /// Pickers for adding map entries, by map path.
    adding: BTreeMap<String, String>,
}

/// Combo-box choices for a field path (`None`: not an enum).
pub fn choices(path: &str, content: &Content) -> Option<Vec<String>> {
    let leaf = path.rsplit('.').next().unwrap_or(path);
    let s = |v: &[&str]| Some(v.iter().map(|x| (*x).to_owned()).collect());
    match (path, leaf) {
        ("suddenDeath.mode", _) => s(&[
            "WaterRise",
            "HealthTo1",
            "Doomsday",
            "Storm",
            "Collapse",
            "None",
        ]),
        ("misc.moleSelect", _) => s(&["Sequential", "Random", "Manual"]),
        ("map.size", _) => s(&["small", "medium", "large", "huge"]),
        ("map.theme", _) => Some(content.themes.keys().cloned().collect()),
        ("map.mapType", _) => {
            let mut v: Vec<String> = [
                "wildlands",
                "classic_hills",
                "multi_island",
                "cavern",
                "tunnels",
                "floating_platforms",
                "sky_arena",
                "canyon",
                "maze",
                "ice_shelf",
                "volcano",
            ]
            .iter()
            .map(|x| (*x).to_owned())
            .collect();
            v.extend(content.maps.keys().cloned());
            Some(v)
        }
        _ => None,
    }
}

fn template() -> Value {
    let mut t = serde_json::to_value(Scheme::default()).unwrap_or_default();
    // Optional scheme fields get a sensible value to start from when set.
    if let Some(m) = t.pointer_mut("/match/teamHealthPool") {
        *m = json!(400.0);
    }
    t
}

fn weapon_template() -> Value {
    serde_json::to_value(WeaponOverride {
        ammo: Some(Ammo::Limited(1)),
        damage: Some(50.0),
        damage_scale: Some(1.0),
        radius_scale: Some(1.0),
        power: Some(1.0),
        delay_turns: Some(0),
        crate_probability: Some(0.1),
        uses_per_turn: Some(1),
        ends_turn: Some(true),
        fuse_seconds: Some(3.0),
        wind_factor: Some(1.0),
        cluster_count: Some(5),
        homing_strength: Some(1.0),
    })
    .unwrap_or_default()
}

fn vehicle_template() -> Value {
    serde_json::to_value(VehicleOverride {
        health: Some(150.0),
        damage_scale: Some(1.0),
        fuel_ticks: Some(600),
        speed: Some(1.0),
        jump: Some(4.0),
    })
    .unwrap_or_default()
}

/// Every leaf of `v`, as `a.b.c` paths.
fn flatten(v: &Value, prefix: &str, out: &mut BTreeMap<String, Value>) {
    match v {
        Value::Object(m) if !m.is_empty() => {
            for (k, x) in m {
                let p = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten(x, &p, out);
            }
        }
        _ => {
            out.insert(prefix.to_owned(), v.clone());
        }
    }
}

fn short(v: &Value) -> String {
    match v {
        Value::Null => "unset".into(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

impl SchemeEditor {
    /// Edit a copy of `from`, validated against `content` (the base content, before any
    /// scheme is applied).
    pub fn new(content: Arc<Content>, from: &Scheme) -> SchemeEditor {
        let template = template();
        let mut optional = Vec::new();
        let mut flat = BTreeMap::new();
        flatten(
            &serde_json::to_value(Scheme::default()).unwrap_or_default(),
            "",
            &mut flat,
        );
        for (p, v) in flat {
            if v.is_null() {
                optional.push(p);
            }
        }
        let base = if content.schemes.contains_key(&from.id) {
            from.id.clone()
        } else {
            "intermediate".into()
        };
        let mut e = SchemeEditor {
            value: serde_json::to_value(from).unwrap_or_default(),
            content,
            template,
            weapon_template: weapon_template(),
            vehicle_template: vehicle_template(),
            optional,
            base,
            errors: BTreeMap::new(),
            general: Vec::new(),
            io_text: String::new(),
            io_note: None,
            adding: BTreeMap::new(),
        };
        e.revalidate();
        e
    }

    /// The scheme as edited, if it reads back.
    pub fn scheme(&self) -> Result<Scheme, String> {
        serde_json::from_value(self.value.clone()).map_err(|e| e.to_string())
    }

    /// Whether it is valid (no errors anywhere).
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty() && self.general.is_empty()
    }

    /// Errors by field path.
    pub fn errors(&self) -> &BTreeMap<String, Vec<String>> {
        &self.errors
    }

    /// Set a field by path (`crates.rate`), as the widgets do, and revalidate.
    pub fn set(&mut self, path: &str, v: Value) {
        let ptr = format!("/{}", path.replace('.', "/"));
        if let Some(slot) = self.value.pointer_mut(&ptr) {
            *slot = v;
        }
        self.revalidate();
    }

    /// The fields that differ from the base preset: `(path, preset, now)`.
    pub fn diff(&self) -> Vec<(String, Value, Value)> {
        let mut a = BTreeMap::new();
        let mut b = BTreeMap::new();
        if let Some(p) = self.content.schemes.get(&self.base) {
            flatten(&serde_json::to_value(p).unwrap_or_default(), "", &mut a);
        }
        flatten(&self.value, "", &mut b);
        let mut out = Vec::new();
        for k in a
            .keys()
            .chain(b.keys())
            .collect::<std::collections::BTreeSet<_>>()
        {
            if matches!(k.as_str(), "id" | "name" | "description") {
                continue;
            }
            let (x, y) = (
                a.get(k).cloned().unwrap_or(Value::Null),
                b.get(k).cloned().unwrap_or(Value::Null),
            );
            if x != y {
                out.push((k.clone(), x, y));
            }
        }
        out
    }

    /// Read the scheme back and run the shared validator over it.
    pub fn revalidate(&mut self) {
        self.errors.clear();
        self.general.clear();
        let scheme = match self.scheme() {
            Ok(s) => s,
            Err(e) => {
                self.general.push(format!("doesn't read as a scheme: {e}"));
                return;
            }
        };
        let report: Report = match self.content.for_match(&scheme, None) {
            Ok(_) => return,
            Err(tt_content::BuildError::Invalid(r)) => r,
            Err(tt_content::BuildError::Resolve(es)) => Report {
                errors: es
                    .into_iter()
                    .map(|e| tt_content::validate::Issue {
                        path: e.path,
                        message: e.error.to_string(),
                    })
                    .collect(),
                ..Report::default()
            },
        };
        let prefix = format!("{}.", scheme.id);
        let mut flat = BTreeMap::new();
        flatten(&self.value, "", &mut flat);
        for issue in report.errors {
            let path = issue
                .path
                .strip_prefix(&prefix)
                .unwrap_or(&issue.path)
                .to_owned();
            // Tie it to the nearest field that exists.
            let mut p = path.clone();
            loop {
                let exists =
                    flat.contains_key(&p) || flat.keys().any(|k| k.starts_with(&format!("{p}.")));
                if exists || !p.contains('.') {
                    break;
                }
                p = p
                    .rsplit_once('.')
                    .map(|(a, _)| a.to_owned())
                    .unwrap_or_default();
            }
            if flat.contains_key(&p) || flat.keys().any(|k| k.starts_with(&format!("{p}."))) {
                self.errors.entry(p).or_default().push(issue.message);
            } else {
                self.general.push(format!("{path}: {}", issue.message));
            }
        }
    }

    /// Draw the editor; `Some` when the player saves or leaves.
    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<EditorAction> {
        let mut action = None;
        ui.horizontal(|ui| {
            if ui.button("Back").clicked() {
                action = Some(EditorAction::Back);
            }
            let valid = self.is_valid();
            if ui
                .add_enabled(
                    valid,
                    egui::Button::new(RichText::new("Save as preset").strong()),
                )
                .on_disabled_hover_text("Fix the errors first")
                .clicked()
            {
                if let Ok(s) = self.scheme() {
                    action = Some(EditorAction::Save(Box::new(s)));
                }
            }
            ui.label(if valid {
                RichText::new("Valid").color(ACCENT)
            } else {
                RichText::new(format!(
                    "{} problem(s)",
                    self.errors.values().map(Vec::len).sum::<usize>() + self.general.len()
                ))
                .color(ERROR)
            });
        });
        for g in &self.general {
            ui.colored_label(ERROR, g);
        }
        let changed_paths: Vec<String> = self.diff().into_iter().map(|(p, _, _)| p).collect();
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                let mut dirty = false;
                egui::Grid::new("scheme-ident")
                    .num_columns(2)
                    .spacing([16.0, 8.0])
                    .show(ui, |ui| {
                        for k in ["id", "name", "description"] {
                            ui.label(k);
                            if let Some(Value::String(s)) = self.value.get_mut(k) {
                                dirty |= ui.text_edit_singleline(s).changed();
                            }
                            ui.end_row();
                            if let Some(es) = self.errors.get(k) {
                                ui.label("");
                                ui.colored_label(ERROR, es.join("; "));
                                ui.end_row();
                            }
                        }
                    });
                let sections: Vec<String> = self
                    .template
                    .as_object()
                    .map(|m| {
                        m.iter()
                            .filter(|(_, v)| v.is_object())
                            .map(|(k, _)| k.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                for sec in sections {
                    let has_errors = self
                        .errors
                        .keys()
                        .any(|p| p == &sec || p.starts_with(&format!("{sec}.")));
                    let changed = changed_paths
                        .iter()
                        .any(|p| p.starts_with(&format!("{sec}.")));
                    let mut title = RichText::new(sec.clone()).strong();
                    if has_errors {
                        title = title.color(ERROR);
                    } else if changed {
                        title = title.color(ACCENT);
                    }
                    egui::CollapsingHeader::new(title)
                        .id_salt(&sec)
                        .default_open(has_errors)
                        .show(ui, |ui| {
                            dirty |= self.section(ui, &sec, &changed_paths);
                        });
                }
                egui::CollapsingHeader::new(RichText::new("Differences from a preset").strong())
                    .id_salt("diff")
                    .show(ui, |ui| self.diff_view(ui));
                egui::CollapsingHeader::new(RichText::new("Import / export").strong())
                    .id_salt("io")
                    .show(ui, |ui| dirty |= self.io(ui));
                if dirty {
                    self.revalidate();
                }
            });
        action
    }

    fn section(&mut self, ui: &mut egui::Ui, sec: &str, changed: &[String]) -> bool {
        let mut dirty = false;
        let map_paths = ["weapons", "vehicles.overrides", "environment.weights"];
        let tmpl = self.template.get(sec).cloned().unwrap_or(Value::Null);
        if sec == "weapons" {
            return self.map_editor(ui, "weapons", changed);
        }
        let keys: Vec<String> = tmpl
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        egui::Grid::new(format!("sec-{sec}"))
            .num_columns(2)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                for k in keys {
                    let path = format!("{sec}.{k}");
                    if map_paths.contains(&path.as_str()) {
                        continue;
                    }
                    let t = tmpl.get(&k).cloned().unwrap_or(Value::Null);
                    dirty |= self.field(ui, &path, &t, changed);
                }
            });
        for mp in map_paths
            .iter()
            .filter(|p| p.starts_with(&format!("{sec}.")))
        {
            ui.add_space(6.0);
            dirty |= self.map_editor(ui, mp, changed);
        }
        dirty
    }

    /// One labelled leaf in a grid row (plus an error row under it).
    fn field(&mut self, ui: &mut egui::Ui, path: &str, tmpl: &Value, changed: &[String]) -> bool {
        let label = path.rsplit('.').next().unwrap_or(path);
        let is_changed = changed
            .iter()
            .any(|p| p == path || p.starts_with(&format!("{path}.")));
        ui.label(if is_changed {
            RichText::new(format!("{label} ●")).color(ACCENT)
        } else {
            RichText::new(label)
        });
        let ptr = format!("/{}", path.replace('.', "/"));
        let optional = self.optional.iter().any(|p| p == path) || path.split('.').count() > 2;
        let content = self.content.clone();
        let Some(v) = self.value.pointer_mut(&ptr) else {
            ui.end_row();
            return false;
        };
        let dirty = ui
            .horizontal(|ui| Self::widget(ui, path, v, tmpl, optional, &content))
            .inner;
        ui.end_row();
        if let Some(es) = self.errors.get(path) {
            ui.label("");
            ui.colored_label(ERROR, es.join("; "));
            ui.end_row();
        }
        dirty
    }

    fn widget(
        ui: &mut egui::Ui,
        path: &str,
        v: &mut Value,
        tmpl: &Value,
        optional: bool,
        content: &Content,
    ) -> bool {
        let mut dirty = false;
        if v.is_null() {
            ui.weak("unset");
            if ui.small_button("Set").clicked() {
                *v = tmpl.clone();
                dirty = true;
            }
            return dirty;
        }
        if path.ends_with(".ammo") {
            let mut limited = v.get("Limited").and_then(Value::as_u64);
            let mut kind = if limited.is_some() {
                "Limited"
            } else {
                "Infinite"
            };
            egui::ComboBox::from_id_salt(path)
                .selected_text(kind)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut kind, "Infinite", "Infinite");
                    ui.selectable_value(&mut kind, "Limited", "Limited");
                });
            if kind == "Limited" {
                let mut n = limited.unwrap_or(1);
                ui.add(egui::DragValue::new(&mut n).range(0..=99));
                limited = Some(n);
            } else {
                limited = None;
            }
            let new = match limited {
                Some(n) => json!({ "Limited": n }),
                None => json!("Infinite"),
            };
            if new != *v {
                *v = new;
                dirty = true;
            }
        } else if let Some(opts) = choices(path, content) {
            let mut cur = v.as_str().unwrap_or_default().to_owned();
            egui::ComboBox::from_id_salt(path)
                .width(220.0)
                .selected_text(cur.clone())
                .show_ui(ui, |ui| {
                    for o in &opts {
                        ui.selectable_value(&mut cur, o.clone(), o);
                    }
                });
            if v.as_str() != Some(cur.as_str()) {
                *v = Value::String(cur);
                dirty = true;
            }
        } else {
            match v {
                Value::Bool(b) => dirty |= ui.checkbox(b, "").changed(),
                Value::Number(n) => {
                    // Integers stay integers (the template says which).
                    let integer = tmpl.is_u64() || tmpl.is_i64() || (tmpl.is_null() && n.is_u64());
                    if integer {
                        let mut x = n.as_i64().unwrap_or(0);
                        if ui.add(egui::DragValue::new(&mut x).speed(0.2)).changed() {
                            *v = json!(x);
                            dirty = true;
                        }
                    } else {
                        let mut x = n.as_f64().unwrap_or(0.0);
                        if ui
                            .add(egui::DragValue::new(&mut x).speed(0.01).max_decimals(3))
                            .changed()
                        {
                            *v = json!(x);
                            dirty = true;
                        }
                    }
                }
                Value::String(s) => dirty |= ui.text_edit_singleline(s).changed(),
                Value::Array(items) => {
                    if items.iter().all(Value::is_number) {
                        for it in items.iter_mut() {
                            let mut x = it.as_i64().unwrap_or(0);
                            if ui.add(egui::DragValue::new(&mut x)).changed() {
                                *it = json!(x);
                                dirty = true;
                            }
                        }
                    } else {
                        // A list of ids, as comma-separated text.
                        let mut text = items
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ");
                        if ui.text_edit_singleline(&mut text).changed() {
                            *items = text
                                .split(',')
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(|s| json!(s))
                                .collect();
                            dirty = true;
                        }
                    }
                }
                _ => {
                    ui.weak("(edit as text below)");
                }
            }
        }
        if optional && ui.small_button("Unset").clicked() {
            *v = Value::Null;
            dirty = true;
        }
        dirty
    }

    /// An open map (`weapons`, `vehicles.overrides`, `environment.weights`): its entries,
    /// each removable, and an "add" picker of the ids it may take.
    fn map_editor(&mut self, ui: &mut egui::Ui, path: &str, changed: &[String]) -> bool {
        let mut dirty = false;
        let ptr = format!("/{}", path.replace('.', "/"));
        let (ids, entry_tmpl): (Vec<String>, Value) = match path {
            "weapons" => (
                self.content
                    .defs
                    .iter()
                    .filter(|w| !w.tags.contains(&tt_content::weapon::Tag::Fragment))
                    .map(|w| w.id.clone())
                    .collect(),
                self.weapon_template.clone(),
            ),
            "vehicles.overrides" => (
                self.content.vehicles.iter().map(|v| v.id.clone()).collect(),
                self.vehicle_template.clone(),
            ),
            _ => (
                self.content.effects.iter().map(|e| e.id.clone()).collect(),
                json!(1.0),
            ),
        };
        ui.label(RichText::new(path).italics());
        let keys: Vec<String> = self
            .value
            .pointer(&ptr)
            .and_then(Value::as_object)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        let mut remove = None;
        for k in &keys {
            let entry_path = format!("{path}.{k}");
            if entry_tmpl.is_object() {
                let has_err = self.errors.keys().any(|p| p.starts_with(&entry_path));
                let title = if has_err {
                    RichText::new(k).color(ERROR)
                } else {
                    RichText::new(k)
                };
                egui::CollapsingHeader::new(title)
                    .id_salt(&entry_path)
                    .default_open(has_err)
                    .show(ui, |ui| {
                        egui::Grid::new(format!("g-{entry_path}"))
                            .num_columns(2)
                            .spacing([16.0, 6.0])
                            .show(ui, |ui| {
                                for (f, t) in entry_tmpl.as_object().into_iter().flatten() {
                                    dirty |=
                                        self.field(ui, &format!("{entry_path}.{f}"), t, changed);
                                }
                            });
                        if ui.button(format!("Remove {k}")).clicked() {
                            remove = Some(k.clone());
                        }
                    });
            } else {
                egui::Grid::new(format!("g-{entry_path}"))
                    .num_columns(3)
                    .show(ui, |ui| {
                        dirty |= self.field(ui, &entry_path, &entry_tmpl, changed);
                    });
                if ui.small_button(format!("Remove {k}")).clicked() {
                    remove = Some(k.clone());
                }
            }
        }
        if let Some(k) = remove {
            if let Some(Value::Object(m)) = self.value.pointer_mut(&ptr) {
                m.remove(&k);
                dirty = true;
            }
        }
        let pick = self.adding.entry(path.to_owned()).or_default();
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt(format!("add-{path}"))
                .width(220.0)
                .selected_text(if pick.is_empty() {
                    "choose…".to_owned()
                } else {
                    pick.clone()
                })
                .show_ui(ui, |ui| {
                    for id in ids.iter().filter(|id| !keys.contains(id)) {
                        ui.selectable_value(pick, id.clone(), id);
                    }
                });
            if ui
                .add_enabled(!pick.is_empty(), egui::Button::new("Add"))
                .clicked()
            {
                if let Some(Value::Object(m)) = self.value.pointer_mut(&ptr) {
                    let mut entry = entry_tmpl.clone();
                    // A new override starts with nothing overridden: set what you need.
                    if let Value::Object(fields) = &mut entry {
                        for f in fields.values_mut() {
                            *f = Value::Null;
                        }
                    }
                    m.insert(std::mem::take(pick), entry);
                    dirty = true;
                }
            }
        });
        dirty
    }

    fn diff_view(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Compare with");
            egui::ComboBox::from_id_salt("diff-base")
                .selected_text(self.base.clone())
                .show_ui(ui, |ui| {
                    for id in self.content.schemes.keys() {
                        ui.selectable_value(&mut self.base, id.clone(), id);
                    }
                });
        });
        let d = self.diff();
        if d.is_empty() {
            ui.weak("No differences.");
        }
        egui::Grid::new("diff")
            .num_columns(3)
            .striped(true)
            .show(ui, |ui| {
                for (p, a, b) in d {
                    ui.label(p);
                    ui.weak(short(&a));
                    ui.label(RichText::new(short(&b)).color(ACCENT));
                    ui.end_row();
                }
            });
    }

    fn io(&mut self, ui: &mut egui::Ui) -> bool {
        let mut dirty = false;
        ui.horizontal(|ui| {
            if ui.button("Copy as RON").clicked() {
                match self.scheme().and_then(|s| {
                    ron::ser::to_string_pretty(&s, ron::ser::PrettyConfig::default())
                        .map_err(|e| e.to_string())
                }) {
                    Ok(t) => {
                        ui.ctx().copy_text(t.clone());
                        self.io_text = t;
                        self.io_note = Some("Copied as RON.".into());
                    }
                    Err(e) => self.io_note = Some(e),
                }
            }
            if ui.button("Copy as JSON").clicked() {
                let t = serde_json::to_string_pretty(&self.value).unwrap_or_default();
                ui.ctx().copy_text(t.clone());
                self.io_text = t;
                self.io_note = Some("Copied as JSON.".into());
            }
            if ui.button("Import").clicked() {
                match import(&self.io_text) {
                    Ok(s) => {
                        self.value = serde_json::to_value(s).unwrap_or_default();
                        self.io_note = Some("Imported.".into());
                        dirty = true;
                    }
                    Err(e) => self.io_note = Some(e),
                }
            }
        });
        if let Some(n) = &self.io_note {
            ui.weak(n);
        }
        ui.add(
            egui::TextEdit::multiline(&mut self.io_text)
                .code_editor()
                .desired_rows(8)
                .desired_width(f32::INFINITY)
                .hint_text("Paste a scheme here (RON or JSON), then Import."),
        );
        dirty
    }
}

/// A scheme from pasted text: JSON first, then RON.
pub fn import(text: &str) -> Result<Scheme, String> {
    let t = text.trim();
    if t.starts_with('{') {
        return serde_json::from_str(t).map_err(|e| format!("JSON: {e}"));
    }
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str(t)
        .map_err(|e| format!("RON: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content() -> Arc<Content> {
        Arc::new(tt_content::load::workspace_content())
    }

    fn editor() -> SchemeEditor {
        let c = content();
        let mut s = c.schemes["intermediate"].clone();
        s.id = "my_rules".into();
        SchemeEditor::new(c, &s)
    }

    #[test]
    fn a_copy_of_a_preset_is_valid_and_differs_only_in_name() {
        let e = editor();
        assert!(e.is_valid(), "{:?} {:?}", e.errors, e.general);
        assert!(e.diff().is_empty(), "{:?}", e.diff());
    }

    #[test]
    fn errors_land_on_their_fields_and_the_diff_tracks_changes() {
        let mut e = editor();
        e.set("crates.rate", json!(2.0));
        assert!(!e.is_valid());
        assert!(e.errors().contains_key("crates.rate"), "{:?}", e.errors());
        e.set("crates.rate", json!(0.5));
        assert!(e.is_valid(), "{:?}", e.errors());
        let d = e.diff();
        assert!(
            d.iter()
                .any(|(p, _, now)| p == "crates.rate" && *now == json!(0.5)),
            "{d:?}"
        );
        // A weapon override on a fragment can't be range-checked... but an unknown id is
        // an error tied to the weapons map.
        if let Some(Value::Object(m)) = e.value.pointer_mut("/weapons") {
            m.insert("no_such_gun".into(), json!({ "damageScale": 2.0 }));
        }
        e.revalidate();
        assert!(!e.is_valid());
        assert!(
            e.errors().keys().any(|k| k.starts_with("weapons")),
            "{:?} {:?}",
            e.errors(),
            e.general
        );
    }

    #[test]
    fn import_reads_ron_and_json() {
        let e = editor();
        let s = e.scheme().expect("scheme");
        let ron = ron::ser::to_string_pretty(&s, ron::ser::PrettyConfig::default()).expect("ron");
        assert_eq!(import(&ron).expect("ron"), s);
        let js = serde_json::to_string(&s).expect("json");
        assert_eq!(import(&js).expect("json"), s);
        assert!(import("Scheme(nope").is_err());
    }

    #[test]
    fn every_section_draws_and_combos_know_the_enums() {
        let mut e = editor();
        let ctx = egui::Context::default();
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = e.show(ui);
        });
        full.textures_delta.clear();
        let c = content();
        assert_eq!(choices("suddenDeath.mode", &c).expect("mode").len(), 6);
        assert!(choices("map.mapType", &c)
            .expect("maps")
            .contains(&"twin_peaks".to_owned()));
        assert!(choices("crates.rate", &c).is_none());
    }
}
