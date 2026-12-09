//! Map editor (§11.1, #65): generate a map from any type's parameters, paint terrain,
//! import a hand-drawn map, check that the game would accept it, and save it as an
//! imported map (§6.1) so it can be played.
//!
//! - **Generate** runs the game's pipeline (`tt_mapgen::generate_map_with`), driven by the
//!   type's own parameter schema, so new parameters get widgets with no changes here.
//! - **Paint** sets materials with a round brush, using the mouse or the keyboard: Tab to
//!   the map, the arrows to move the brush, Space to paint.
//! - **Validate** treats the painted grid as an imported map and runs the same pipeline, so
//!   the verdict (spawn points, solid share) is exactly the game's (§6.3).
//! - **Save** hands the app a `MapDef` and its mask in the editor's [`PALETTE`]; the app
//!   writes `content/maps/<id>.ron` and `<id>.png`.

use crate::menu::ACCENT;
use egui::{Color32, RichText};
use std::collections::BTreeMap;
use std::sync::Arc;
use tt_content::map::{MapDef, Rgba};
use tt_content::theme::Color;
use tt_content::Content;
use tt_fixed::Fx;
use tt_mapgen::{generate_map_with, ParamKind, Registry, Requirements};
use tt_proto::{IVec2, MapParams, MapSize, MapTypeId, ParamValue, ThemeId};
use tt_terrain::{materials as m, MapAsset, MapAssets, MaterialId, MaterialMask, MaterialTable};

const ERROR: Color32 = Color32::from_rgb(0xff, 0x7a, 0x6a);
/// Widest preview texture, px (bigger maps are shown scaled down).
const MAX_TEXTURE: u32 = 2048;

/// Mask colours, one per material: what a saved map's PNG uses, and how imports are read.
pub const PALETTE: [(MaterialId, &str, [u8; 3]); 16] = [
    (m::AIR, "air", [0x87, 0xce, 0xeb]),
    (m::SOIL, "soil", [0x5a, 0x8f, 0x3c]),
    (m::ROCK, "rock", [0x6b, 0x6b, 0x6b]),
    (m::BEDROCK, "bedrock", [0x2b, 0x2b, 0x2b]),
    (m::ICE, "ice", [0xbf, 0xe6, 0xf5]),
    (m::SNOW, "snow", [0xf2, 0xf6, 0xfa]),
    (m::LAVA, "lava", [0xff, 0x6a, 0x10]),
    (m::WATER, "water", [0x2f, 0x7f, 0xc0]),
    (m::GIRDER, "girder", [0xc0, 0x60, 0x3a]),
    (m::CONCRETE, "concrete", [0xa0, 0xa0, 0x9b]),
    (m::SAND, "sand", [0xe2, 0xc0, 0x84]),
    (m::STRATA, "strata", [0x8d, 0x85, 0x79]),
    (m::ORE, "ore", [0xd4, 0xa0, 0x2a]),
    (m::WOOD, "wood", [0x9a, 0x6a, 0x3e]),
    (m::BRICK, "brick", [0xa4, 0x54, 0x3a]),
    (m::LEAVES, "leaves", [0x5f, 0x7a, 0x34]),
];

pub(crate) fn colour(id: MaterialId) -> [u8; 3] {
    PALETTE
        .iter()
        .find(|(m, _, _)| *m == id)
        .map_or([255, 0, 255], |(_, _, c)| *c)
}

fn fx_f(v: Fx) -> f64 {
    v.raw() as f64 / 4_294_967_296.0
}

fn f_fx(v: f64) -> Fx {
    tt_content::fixed::decimal_to_fx(v).unwrap_or(Fx::ZERO)
}

/// What the editor asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum MapEditorAction {
    /// Write `content/maps/<def.id>.ron` and `<def.id>.png` (the mask).
    Save {
        /// The map definition.
        def: MapDef,
        /// Its mask, in [`PALETTE`] colours.
        mask: Rgba,
    },
    /// Leave the editor.
    Back,
}

/// The map being edited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grid {
    /// Width, px.
    pub width: u32,
    /// Height, px.
    pub height: u32,
    /// Row-major materials.
    pub px: Vec<MaterialId>,
    /// Spawn points from the last generate or validate.
    pub spawns: Vec<IVec2>,
}

/// The editor's state.
#[derive(Clone)]
pub struct MapEditor {
    content: Arc<Content>,
    params: MapParams,
    seed_text: String,
    grid: Option<Grid>,
    /// Sea level, fraction of the height from the bottom.
    sea: f64,
    brush: MaterialId,
    radius: u32,
    cursor: [i32; 2],
    texture: Option<egui::TextureHandle>,
    dirty: bool,
    verdict: Option<Result<String, String>>,
    /// Save as.
    pub id: String,
    name: String,
    import_id: String,
    import_path: String,
}

impl std::fmt::Debug for MapEditor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MapEditor")
            .field("params", &self.params)
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl MapEditor {
    /// A new editor over the base `content` (imported maps and themes).
    pub fn new(content: Arc<Content>) -> MapEditor {
        MapEditor {
            content,
            params: MapParams {
                map_type: MapTypeId("classic_hills".into()),
                theme: ThemeId("grassland".into()),
                size: MapSize::Small,
                seed: 1,
                water_level: Fx::from_ratio(1, 10),
                cavern: false,
                object_density: Fx::ZERO,
                bridges: 0,
                custom: BTreeMap::new(),
            },
            seed_text: "1".into(),
            grid: None,
            sea: 0.1,
            brush: m::SOIL,
            radius: 12,
            cursor: [0, 0],
            texture: None,
            dirty: true,
            verdict: None,
            id: "my_map".into(),
            name: "My Map".into(),
            import_id: String::new(),
            import_path: String::new(),
        }
    }

    /// The map being edited, if any.
    pub fn grid(&self) -> Option<&Grid> {
        self.grid.as_ref()
    }

    /// The last verdict: `Ok(summary)` if the game would accept the map.
    pub fn verdict(&self) -> Option<&Result<String, String>> {
        self.verdict.as_ref()
    }

    /// Generate from the current parameters (the game's pipeline).
    pub fn generate(&mut self) {
        // One sea level: the slider's, for generating and for saving alike.
        self.params.water_level = f_fx(self.sea);
        let req = Requirements::for_match(2, 4);
        match generate_map_with(
            &Registry::standard(),
            &self.params,
            &MaterialTable::standard(),
            &self.content.maps,
            &req,
        ) {
            Ok(g) => {
                let t = &g.terrain;
                let (w, h) = (t.width(), t.height());
                let mut px = Vec::with_capacity((w * h) as usize);
                for y in 0..h as i32 {
                    for x in 0..w as i32 {
                        px.push(t.material_at(x, y));
                    }
                }
                self.sea = 1.0 - fx_f(t.water_level) / h as f64;
                self.verdict = Some(Ok(format!(
                    "{} map, {} spawn points{}",
                    g.stats.map_type.0,
                    g.spawn_points.len(),
                    if g.stats.fell_back {
                        " (fell back to classic_hills)"
                    } else {
                        ""
                    }
                )));
                self.grid = Some(Grid {
                    width: w,
                    height: h,
                    px,
                    spawns: g.spawn_points,
                });
                self.cursor = [w as i32 / 2, h as i32 / 2];
                self.dirty = true;
            }
            Err(e) => self.verdict = Some(Err(e.to_string())),
        }
    }

    /// Paint a disk of the brush material at map pixel `at`.
    pub fn paint(&mut self, at: [i32; 2]) {
        let Some(g) = self.grid.as_mut() else { return };
        let r = self.radius as i32;
        for dy in -r..=r {
            for dx in -r..=r {
                if dx * dx + dy * dy > r * r {
                    continue;
                }
                let (x, y) = (at[0] + dx, at[1] + dy);
                if x >= 0 && y >= 0 && (x as u32) < g.width && (y as u32) < g.height {
                    g.px[(y as u32 * g.width + x as u32) as usize] = self.brush;
                }
            }
        }
        self.dirty = true;
        self.verdict = None;
    }

    /// Set the brush.
    pub fn set_brush(&mut self, material: MaterialId, radius: u32) {
        self.brush = material;
        self.radius = radius.clamp(1, 128);
    }

    /// The painted map as an asset (border open, the editor's sea level).
    fn asset(&self, g: &Grid) -> Option<MapAsset> {
        Some(MapAsset {
            id: self.id.clone(),
            name: self.name.clone(),
            mask: MaterialMask::from_pixels(g.width, g.height, &g.px)?,
            border: tt_terrain::BorderFlags::empty(),
            water_level: Some(f_fx(self.sea)),
        })
    }

    /// Would the game accept the painted map? Runs the pipeline on it as an imported map
    /// (`teams` × `worms` worms).
    pub fn validate(&mut self, teams: u32, worms: u32) {
        let Some(g) = &self.grid else {
            self.verdict = Some(Err("generate or import a map first".into()));
            return;
        };
        let Some(asset) = self.asset(g) else {
            self.verdict = Some(Err("the grid doesn't match its size".into()));
            return;
        };
        let (w, h) = (g.width, g.height);
        let mut maps: MapAssets = self.content.maps.clone();
        maps.insert(asset.id.clone(), asset);
        let mut params = self.params.clone();
        params.map_type = MapTypeId(tt_mapgen::imported::ID.into());
        params.size = MapSize::Custom {
            width: w,
            height: h,
        };
        params.custom = [("map".to_owned(), ParamValue::Text(self.id.clone()))].into();
        match generate_map_with(
            &Registry::standard(),
            &params,
            &MaterialTable::standard(),
            &maps,
            &Requirements::for_match(teams, worms),
        ) {
            Ok(m) => {
                let solid = (fx_f(m.stats.solid_fraction) * 100.0).round();
                self.verdict = Some(Ok(format!(
                    "Playable: {} spawn points for {} moles, {solid}% solid",
                    m.spawn_points.len(),
                    teams * worms
                )));
                if let Some(g) = self.grid.as_mut() {
                    g.spawns = m.spawn_points;
                }
                self.dirty = true;
            }
            Err(e) => self.verdict = Some(Err(e.to_string())),
        }
    }

    /// Load an imported map from content to edit.
    pub fn import_content(&mut self, id: &str) {
        let Some(a) = self.content.maps.get(id) else {
            self.verdict = Some(Err(format!("no imported map {id:?}")));
            return;
        };
        self.grid = Some(Grid {
            width: a.mask.width(),
            height: a.mask.height(),
            px: a.mask.decode(),
            spawns: Vec::new(),
        });
        self.sea = a.water_level.map_or(self.sea, fx_f);
        self.id = format!("{id}_edit");
        self.name = format!("{} (edited)", a.name);
        self.cursor = [a.mask.width() as i32 / 2, a.mask.height() as i32 / 2];
        self.dirty = true;
        self.verdict = None;
    }

    /// Load a PNG drawn in the editor's [`PALETTE`] (transparent pixels are air).
    pub fn import_png(&mut self, bytes: &[u8]) {
        let rgba = match tt_content::load::decode_png(bytes) {
            Ok(r) => r,
            Err(e) => {
                self.verdict = Some(Err(format!("unreadable PNG: {e}")));
                return;
            }
        };
        let def = self.def();
        match def.build(&rgba) {
            Ok(a) => {
                self.grid = Some(Grid {
                    width: a.mask.width(),
                    height: a.mask.height(),
                    px: a.mask.decode(),
                    spawns: Vec::new(),
                });
                self.cursor = [a.mask.width() as i32 / 2, a.mask.height() as i32 / 2];
                self.dirty = true;
                self.verdict = None;
            }
            Err(r) => {
                let first: Vec<String> =
                    r.errors.iter().take(3).map(|e| e.message.clone()).collect();
                self.verdict = Some(Err(first.join("; ")));
            }
        }
    }

    /// The `MapDef` a save writes (the palette as its colour mapping).
    pub fn def(&self) -> MapDef {
        MapDef {
            id: self.id.clone(),
            name: self.name.clone(),
            material_mapping: PALETTE
                .iter()
                .map(|(_, n, c)| {
                    (
                        Color(format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])),
                        (*n).to_owned(),
                    )
                })
                .collect(),
            water_level: Some((self.sea * 1000.0).round() / 1000.0),
            border: Vec::new(),
        }
    }

    /// The mask a save writes.
    pub fn mask(&self) -> Option<Rgba> {
        let g = self.grid.as_ref()?;
        Some(Rgba {
            width: g.width,
            height: g.height,
            pixels: g
                .px
                .iter()
                .map(|&id| {
                    let [r, gg, b] = colour(id);
                    [r, gg, b, 255]
                })
                .collect(),
        })
    }

    fn texture(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        let g = self.grid.as_ref()?;
        if self.dirty || self.texture.is_none() {
            let scale = g.width.div_ceil(MAX_TEXTURE).max(1);
            let (tw, th) = (g.width / scale, g.height / scale);
            let sea_row = ((1.0 - self.sea) * g.height as f64) as u32;
            let mut img = egui::ColorImage::filled([tw as usize, th as usize], Color32::BLACK);
            for y in 0..th {
                for x in 0..tw {
                    let (mx, my) = (x * scale, y * scale);
                    let id = g.px[(my * g.width + mx) as usize];
                    let c = if id == m::AIR {
                        if my >= sea_row {
                            [40, 70, 150]
                        } else {
                            [150, 190, 230]
                        }
                    } else {
                        colour(id)
                    };
                    img.pixels[(y * tw + x) as usize] = Color32::from_rgb(c[0], c[1], c[2]);
                }
            }
            for p in &g.spawns {
                let (x, y) = (p.x.max(0) as u32 / scale, p.y.max(0) as u32 / scale);
                for dy in 0..(8 / scale).max(2) {
                    if x < tw && y >= dy && y - dy < th {
                        img.pixels[((y - dy) * tw + x) as usize] = Color32::from_rgb(230, 20, 20);
                    }
                }
            }
            match &mut self.texture {
                Some(t) => t.set(img, egui::TextureOptions::NEAREST),
                None => {
                    self.texture =
                        Some(ctx.load_texture("map-editor", img, egui::TextureOptions::NEAREST))
                }
            }
            self.dirty = false;
        }
        self.texture.clone()
    }

    fn params_ui(&mut self, ui: &mut egui::Ui) {
        let reg = Registry::standard();
        egui::Grid::new("map-params")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Type");
                let before = self.params.map_type.0.clone();
                egui::ComboBox::from_id_salt("map-type")
                    .selected_text(before.clone())
                    .show_ui(ui, |ui| {
                        for g in reg.iter() {
                            ui.selectable_value(
                                &mut self.params.map_type.0,
                                g.id().to_owned(),
                                g.name(),
                            );
                        }
                    });
                if self.params.map_type.0 != before {
                    self.params.custom.clear();
                }
                ui.end_row();
                ui.label("Size");
                let mut size = match self.params.size {
                    MapSize::Medium => "medium",
                    MapSize::Large => "large",
                    MapSize::Huge => "huge",
                    _ => "small",
                };
                egui::ComboBox::from_id_salt("map-size")
                    .selected_text(size)
                    .show_ui(ui, |ui| {
                        for s in ["small", "medium", "large", "huge"] {
                            ui.selectable_value(&mut size, s, s);
                        }
                    });
                self.params.size = match size {
                    "medium" => MapSize::Medium,
                    "large" => MapSize::Large,
                    "huge" => MapSize::Huge,
                    _ => MapSize::Small,
                };
                ui.end_row();
                ui.label("Seed");
                if ui.text_edit_singleline(&mut self.seed_text).changed() {
                    if let Ok(v) = self.seed_text.trim().parse() {
                        self.params.seed = v;
                    }
                }
                ui.end_row();
                if let Some(gen) = reg.get(&self.params.map_type.0) {
                    for d in gen.params_schema().params {
                        ui.label(d.key).on_hover_text(d.description);
                        let cur = self.params.custom.get(d.key).cloned();
                        let new = match d.kind {
                            ParamKind::Int { min, max, default } => {
                                let mut v = match cur {
                                    Some(ParamValue::Int(v)) => v,
                                    _ => default,
                                };
                                ui.add(egui::Slider::new(&mut v, min..=max));
                                ParamValue::Int(v)
                            }
                            ParamKind::Fx { min, max, default } => {
                                let mut v = match cur {
                                    Some(ParamValue::Fx(v)) => fx_f(v),
                                    _ => fx_f(default),
                                };
                                ui.add(egui::Slider::new(&mut v, fx_f(min)..=fx_f(max)));
                                ParamValue::Fx(f_fx(v))
                            }
                            ParamKind::Bool { default } => {
                                let mut v = match cur {
                                    Some(ParamValue::Bool(v)) => v,
                                    _ => default,
                                };
                                ui.checkbox(&mut v, "");
                                ParamValue::Bool(v)
                            }
                            ParamKind::Text { default } => {
                                let mut v = match cur {
                                    Some(ParamValue::Text(v)) => v,
                                    _ => default.to_owned(),
                                };
                                egui::ComboBox::from_id_salt(d.key)
                                    .selected_text(v.clone())
                                    .show_ui(ui, |ui| {
                                        for id in self.content.maps.keys() {
                                            ui.selectable_value(&mut v, id.clone(), id);
                                        }
                                    });
                                ParamValue::Text(v)
                            }
                        };
                        self.params.custom.insert(d.key.to_owned(), new);
                        ui.end_row();
                    }
                }
            });
    }

    /// Draw the editor; `Some` when the player saves or leaves.
    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<MapEditorAction> {
        let mut action = None;
        ui.horizontal(|ui| {
            if ui.button("Back").clicked() {
                action = Some(MapEditorAction::Back);
            }
            match &self.verdict {
                Some(Ok(s)) => {
                    ui.label(RichText::new(s).color(ACCENT));
                }
                Some(Err(e)) => {
                    ui.colored_label(ERROR, e);
                }
                None => {
                    ui.weak("Not checked since the last change.");
                }
            }
        });
        ui.columns(2, |cols| {
            egui::ScrollArea::vertical().id_salt("map-controls").show(&mut cols[0], |ui| {
            ui.label(RichText::new("Generate").strong());
            self.params_ui(ui);
            if ui.button("Generate").clicked() {
                self.generate();
            }
            ui.separator();
            ui.label(RichText::new("Paint").strong());
            ui.horizontal(|ui| {
                ui.label("Material");
                let name = PALETTE.iter().find(|(m, _, _)| *m == self.brush).map_or("?", |(_, n, _)| n);
                egui::ComboBox::from_id_salt("brush").selected_text(name).show_ui(ui, |ui| {
                    for (mid, n, _) in PALETTE {
                        ui.selectable_value(&mut self.brush, mid, n);
                    }
                });
            });
            ui.add(egui::Slider::new(&mut self.radius, 1..=96).text("Brush radius"));
            ui.horizontal(|ui| {
                ui.label("Sea level");
                if ui.add(egui::Slider::new(&mut self.sea, 0.0..=0.6)).changed() {
                    self.dirty = true;
                    self.verdict = None;
                }
            });
            ui.weak("Mouse: drag on the map. Keyboard: Tab to the map, arrows move, Space paints.");
            ui.separator();
            ui.label(RichText::new("Check and save").strong());
            if ui.button("Validate (2 teams × 4)").clicked() {
                self.validate(2, 4);
            }
            egui::Grid::new("save").num_columns(2).show(ui, |ui| {
                ui.label("Id");
                ui.text_edit_singleline(&mut self.id);
                ui.end_row();
                ui.label("Name");
                ui.text_edit_singleline(&mut self.name);
                ui.end_row();
            });
            let ok = matches!(self.verdict, Some(Ok(_))) && self.grid.is_some();
            if ui
                .add_enabled(ok, egui::Button::new("Save as imported map"))
                .on_disabled_hover_text("Validate it first")
                .clicked()
            {
                if let Some(mask) = self.mask() {
                    action = Some(MapEditorAction::Save { def: self.def(), mask });
                }
            }
            ui.separator();
            ui.label(RichText::new("Import").strong());
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("import-content")
                    .selected_text(if self.import_id.is_empty() { "a content map…".to_owned() } else { self.import_id.clone() })
                    .show_ui(ui, |ui| {
                        for id in self.content.maps.keys() {
                            ui.selectable_value(&mut self.import_id, id.clone(), id);
                        }
                    });
                if ui.add_enabled(!self.import_id.is_empty(), egui::Button::new("Open")).clicked() {
                    let id = self.import_id.clone();
                    self.import_content(&id);
                }
            });
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.import_path).hint_text("PNG path (editor colours)"));
                if ui.button("Load PNG").clicked() {
                    match std::fs::read(self.import_path.trim()) {
                        Ok(b) => self.import_png(&b),
                        Err(e) => self.verdict = Some(Err(format!("{}: {e}", self.import_path.trim()))),
                    }
                }
            });
            });

            let ui = &mut cols[1];
            let tex = self.texture(ui.ctx());
            let Some((tex, (w, h))) = tex.zip(self.grid.as_ref().map(|g| (g.width, g.height))) else {
                ui.weak("Generate or import a map to start.");
                return;
            };
            let avail = ui.available_width();
            let size = egui::vec2(avail, avail * h as f32 / w as f32);
            let resp = ui.add(egui::Image::new(&tex).fit_to_exact_size(size).sense(egui::Sense::click_and_drag()));
            let to_map = |p: egui::Pos2| {
                let r = resp.rect;
                [
                    (((p.x - r.min.x) / r.width()) * w as f32) as i32,
                    (((p.y - r.min.y) / r.height()) * h as f32) as i32,
                ]
            };
            if resp.clicked() || resp.dragged() {
                resp.request_focus();
                if let Some(p) = resp.interact_pointer_pos() {
                    let at = to_map(p);
                    self.cursor = at;
                    self.paint(at);
                }
            }
            if resp.has_focus() {
                let step = (self.radius as i32).max(4);
                let (l, r, u, d, space) = ui.input(|i| {
                    (
                        i.key_down(egui::Key::ArrowLeft),
                        i.key_down(egui::Key::ArrowRight),
                        i.key_down(egui::Key::ArrowUp),
                        i.key_down(egui::Key::ArrowDown),
                        i.key_down(egui::Key::Space),
                    )
                });
                self.cursor[0] = (self.cursor[0] + step * (i32::from(r) - i32::from(l))).clamp(0, w as i32 - 1);
                self.cursor[1] = (self.cursor[1] + step * (i32::from(d) - i32::from(u))).clamp(0, h as i32 - 1);
                if space {
                    let c = self.cursor;
                    self.paint(c);
                }
                // The keyboard brush cursor.
                let r = resp.rect;
                let c = egui::pos2(
                    r.min.x + self.cursor[0] as f32 / w as f32 * r.width(),
                    r.min.y + self.cursor[1] as f32 / h as f32 * r.height(),
                );
                let rad = self.radius as f32 / w as f32 * r.width();
                ui.painter().circle_stroke(c, rad.max(3.0), egui::Stroke::new(2.0, ACCENT));
            }
        });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> MapEditor {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        MapEditor::new(Arc::new(
            tt_content::load::load_dir(&root).expect("content").0,
        ))
    }

    #[test]
    fn generate_paint_validate_and_save_round_trip() {
        let mut e = editor();
        e.generate();
        assert!(matches!(e.verdict(), Some(Ok(_))), "{:?}", e.verdict());
        let g = e.grid().expect("grid").clone();
        assert_eq!((g.width, g.height), MapSize::Small.dims());
        // Paint a bedrock disk; it shows in the grid.
        e.set_brush(m::BEDROCK, 10);
        e.paint([300, 300]);
        let g2 = e.grid().expect("grid");
        assert_eq!(g2.px[(300 * g2.width + 300) as usize], m::BEDROCK);
        assert!(e.verdict().is_none(), "a change clears the verdict");
        e.validate(2, 4);
        assert!(
            matches!(e.verdict(), Some(Ok(s)) if s.starts_with("Playable")),
            "{:?}",
            e.verdict()
        );
        // The saved files load back as the same grid, through the content loader's rules.
        let (def, mask) = (e.def(), e.mask().expect("mask"));
        let asset = def.build(&mask).expect("the loader accepts it");
        assert_eq!(asset.mask.decode(), e.grid().expect("grid").px);
    }

    #[test]
    fn an_empty_map_is_refused() {
        let mut e = editor();
        e.generate();
        e.set_brush(m::AIR, 128);
        let (w, h) = {
            let g = e.grid().expect("g");
            (g.width as i32, g.height as i32)
        };
        // Disks of radius 128 every 120 px leave no gaps.
        for y in (0..h + 120).step_by(120) {
            for x in (0..w + 120).step_by(120) {
                e.paint([x, y]);
            }
        }
        e.validate(2, 4);
        assert!(matches!(e.verdict(), Some(Err(_))), "{:?}", e.verdict());
    }

    #[test]
    fn import_a_content_map_and_draw() {
        let mut e = editor();
        e.import_content("twin_peaks");
        assert_eq!(e.grid().map(|g| (g.width, g.height)), Some((2048, 768)));
        let ctx = egui::Context::default();
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = e.show(ui);
        });
        full.textures_delta.clear();
    }
}
