//! Map endpoints (§13.2, #60), sharing the game's map pipeline (`tt_mapgen::generate_map_with`,
//! §6.3), so `POST /maps/validate` gives exactly the game's verdict.
//!
//! - `POST /maps/generate` generates on a blocking thread and caches the result under a
//!   `mapId`: 16 hex digits of a hash of the parameters and the content hash, so the same
//!   request names the same map. The cache keeps the newest [`CACHE`] maps (a Huge map is
//!   about 12 MB).
//! - `GET /maps/{id}/preview.png` is a CPU render with the theme's material colours, the
//!   sea and the spawn points. `GET /maps/{id}/mask.png` is the solidity mask (white =
//!   solid).
//! - `POST /maps/import` takes a multipart form, with a `def` part (the `MapDef` JSON) and a
//!   `mask` part (the PNG). It registers an imported map for the session, as
//!   `content/maps/` would (§6.1). Play it with map type `imported` and `custom.map`.
//!
//! `MapParams` travels as JSON with `Fx` fields as raw `i64` (§3.1): a water level of 0.1 is
//! `429496729`.

use super::content::Store;
use super::Problem;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use tt_mapgen::{generate_map_with, GeneratedMap, Registry, Requirements};
use tt_proto::MapParams;
use tt_terrain::{materials as m, MaterialTable};
use utoipa::{IntoParams, ToSchema};

/// Generated maps kept for preview and metadata.
pub const CACHE: usize = 8;
/// Largest preview edge, px.
pub const MAX_PREVIEW: u32 = 4096;

/// The generated-map cache, as handlers see it.
pub type Maps = Arc<Mutex<MapCache>>;

/// Recently generated maps by id, oldest first out.
#[derive(Default)]
pub struct MapCache {
    maps: BTreeMap<String, Arc<(MapParams, GeneratedMap)>>,
    order: VecDeque<String>,
}

impl MapCache {
    fn insert(&mut self, id: String, v: Arc<(MapParams, GeneratedMap)>) {
        if self.maps.insert(id.clone(), v).is_none() {
            self.order.push_back(id);
            while self.order.len() > CACHE {
                if let Some(old) = self.order.pop_front() {
                    self.maps.remove(&old);
                }
            }
        }
    }
}

impl std::fmt::Debug for MapCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.order.iter()).finish()
    }
}

/// A map type (`GET /maps/types`).
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MapType {
    /// `MapParams::map_type`.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Its `custom` parameters: key, description, kind with range and default (`Fx` values
    /// as raw `i64`).
    #[schema(value_type = Object)]
    pub params_schema: serde_json::Value,
}

/// A theme (`GET /maps/themes`).
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MapTheme {
    /// `MapParams::theme`.
    pub id: String,
    /// Display name.
    pub name: String,
}

/// What generation produced.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MapInfo {
    /// Cache id.
    pub map_id: String,
    /// The seed used.
    pub seed: u64,
    /// The generator that made it (`classic_hills` after a fallback).
    pub map_type: String,
    /// The requested generator failed and `classic_hills` was used (§6.3).
    pub fell_back: bool,
    /// Attempts made.
    pub attempts: u32,
    /// Non-air share, per mille.
    pub solid_per_mille: u32,
    /// Width, px.
    pub width: u32,
    /// Height, px.
    pub height: u32,
    /// Valid spawn points.
    pub spawn_points: usize,
    /// Where to fetch the preview.
    pub preview_png_url: String,
    /// The request.
    #[schema(value_type = Object)]
    pub params: serde_json::Value,
}

/// `POST /maps/validate`'s verdict.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MapVerdict {
    /// Playable.
    pub ok: bool,
    /// Why not (the pipeline's error), if not.
    pub error: Option<String>,
    /// What was made, if playable.
    pub map: Option<MapInfo>,
}

/// `POST /maps/validate` and `generate` options.
#[derive(Clone, Copy, Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MatchSize {
    /// Teams the map must seat (default 4).
    pub teams: Option<u32>,
    /// Moles per team (default 4). `worms_per_team` is still read.
    #[serde(alias = "worms_per_team")]
    pub moles_per_team: Option<u32>,
}

/// Preview size.
#[derive(Clone, Copy, Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PreviewSize {
    /// Width, px (default: the map's, at most 4096).
    pub width: Option<u32>,
    /// Height, px (default: keeps the aspect ratio).
    pub height: Option<u32>,
}

fn map_id(params: &MapParams, content_hash: u128) -> String {
    let mut bytes = serde_json::to_vec(params).unwrap_or_default();
    bytes.extend(content_hash.to_le_bytes());
    let h = bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &x| {
        (h ^ x as u64).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!("{h:016x}")
}

fn info(id: &str, p: &MapParams, g: &GeneratedMap) -> MapInfo {
    MapInfo {
        map_id: id.into(),
        seed: p.seed,
        map_type: g.stats.map_type.0.clone(),
        fell_back: g.stats.fell_back,
        attempts: g.stats.attempts,
        solid_per_mille: (g.stats.solid_fraction * tt_fixed::Fx::from_int(1000))
            .round_int()
            .clamp(0, 1000) as u32,
        width: g.terrain.width(),
        height: g.terrain.height(),
        spawn_points: g.spawn_points.len(),
        preview_png_url: format!("/maps/{id}/preview.png"),
        params: serde_json::to_value(p).unwrap_or_default(),
    }
}

fn bad(class: &str, title: &str, detail: String) -> Response {
    Problem::new(StatusCode::BAD_REQUEST, class, title, Some(detail)).into_response()
}

/// Run the game's pipeline off the async runtime.
async fn run(
    store: &Store,
    params: MapParams,
    size: MatchSize,
) -> Result<(String, GeneratedMap), Problem> {
    let internal = || {
        Problem::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "Internal error",
            None,
        )
    };
    let (maps, hash) = match store.read() {
        Ok(s) => (s.content().maps.clone(), s.content().hash),
        Err(_) => return Err(internal()),
    };
    let req = Requirements::for_match(
        size.teams.unwrap_or(4).clamp(1, 8),
        size.moles_per_team.unwrap_or(4).clamp(1, 8),
    );
    let id = map_id(&params, hash);
    let out = tokio::task::spawn_blocking(move || {
        generate_map_with(
            &Registry::standard(),
            &params,
            &MaterialTable::standard(),
            &maps,
            &req,
        )
    })
    .await
    .map_err(|_| internal())?;
    match out {
        Ok(g) => Ok((id, g)),
        Err(e) => Err(Problem::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unplayable-map",
            "Unplayable map",
            Some(e.to_string()),
        )),
    }
}

/// `GET /maps/types`.
pub async fn types() -> Json<Vec<MapType>> {
    Json(
        Registry::standard()
            .iter()
            .map(|g| MapType {
                id: g.id().into(),
                name: g.name().into(),
                params_schema: serde_json::to_value(g.params_schema()).unwrap_or_default(),
            })
            .collect(),
    )
}

/// `GET /maps/themes`.
pub async fn themes(State(store): State<Store>) -> Response {
    let Ok(s) = store.read() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    Json(
        s.content()
            .themes
            .values()
            .map(|t| MapTheme {
                id: t.id.clone(),
                name: t.name.clone(),
            })
            .collect::<Vec<_>>(),
    )
    .into_response()
}

/// `POST /maps/generate`.
pub async fn generate(
    State(store): State<Store>,
    State(cache): State<Maps>,
    Query(size): Query<MatchSize>,
    Json(params): Json<MapParams>,
) -> Response {
    match run(&store, params.clone(), size).await {
        Ok((id, g)) => {
            let out = info(&id, &params, &g);
            if let Ok(mut c) = cache.lock() {
                c.insert(id, Arc::new((params, g)));
            }
            (StatusCode::CREATED, Json(out)).into_response()
        }
        Err(p) => p.into_response(),
    }
}

/// `POST /maps/validate`: the game's verdict (§6.3), as data (200 either way).
pub async fn validate(
    State(store): State<Store>,
    Query(size): Query<MatchSize>,
    Json(params): Json<MapParams>,
) -> Response {
    let verdict = match run(&store, params.clone(), size).await {
        Ok((id, g)) => MapVerdict {
            ok: true,
            error: None,
            map: Some(info(&id, &params, &g)),
        },
        Err(p) if p.status == StatusCode::UNPROCESSABLE_ENTITY.as_u16() => MapVerdict {
            ok: false,
            error: p.detail,
            map: None,
        },
        Err(p) => return p.into_response(),
    };
    Json(verdict).into_response()
}

fn cached(cache: &Maps, id: &str) -> Result<Arc<(MapParams, GeneratedMap)>, Problem> {
    cache
        .lock()
        .ok()
        .and_then(|c| c.maps.get(id).cloned())
        .ok_or_else(|| {
            Problem::new(
                StatusCode::NOT_FOUND,
                "not-found",
                "Not found",
                Some(format!(
                    "no generated map {id:?} (generate it first; the cache holds {CACHE})"
                )),
            )
        })
}

/// `GET /maps/{id}`.
pub async fn get_map(State(cache): State<Maps>, Path(id): Path<String>) -> Response {
    match cached(&cache, &id) {
        Ok(e) => Json(info(&id, &e.0, &e.1)).into_response(),
        Err(p) => p.into_response(),
    }
}

fn png(w: u32, h: u32, color: png::ColorType, data: &[u8]) -> Response {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(color);
    enc.set_depth(png::BitDepth::Eight);
    let ok = enc
        .write_header()
        .and_then(|mut wr| wr.write_image_data(data))
        .is_ok();
    if !ok {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    ([(header::CONTENT_TYPE, "image/png")], out).into_response()
}

/// Output size for a preview of a `mw × mh` map.
fn preview_dims(mw: u32, mh: u32, q: PreviewSize) -> (u32, u32) {
    let aspect = |w: u32| ((w as u64 * mh as u64) / mw.max(1) as u64).max(1) as u32;
    let (w, h) = match (q.width, q.height) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, aspect(w)),
        (None, Some(h)) => (((h as u64 * mw as u64) / mh.max(1) as u64).max(1) as u32, h),
        (None, None) => (mw, mh),
    };
    (w.clamp(1, MAX_PREVIEW), h.clamp(1, MAX_PREVIEW))
}

/// `GET /maps/{id}/preview.png`.
pub async fn preview(
    State(store): State<Store>,
    State(cache): State<Maps>,
    Path(id): Path<String>,
    Query(q): Query<PreviewSize>,
) -> Response {
    let e = match cached(&cache, &id) {
        Ok(e) => e,
        Err(p) => return p.into_response(),
    };
    let (params, g) = (&e.0, &e.1);
    // Material colours from the theme (its `base`), else a plain palette.
    let table = MaterialTable::standard();
    let mut palette = [[255u8, 0, 255]; 256];
    for (i, c) in palette.iter_mut().enumerate().take(table.len()) {
        *c = match tt_terrain::MaterialId(i as u8) {
            m::SOIL => [120, 85, 50],
            m::ROCK => [90, 90, 95],
            m::BEDROCK => [50, 50, 55],
            m::ICE => [190, 225, 245],
            m::SNOW => [240, 245, 250],
            m::LAVA => [255, 110, 20],
            m::WATER => [50, 110, 200],
            m::GIRDER => [190, 95, 60],
            m::CONCRETE => [160, 160, 155],
            m::SAND => [226, 192, 132],
            _ => [255, 0, 255],
        };
    }
    if let Ok(s) = store.read() {
        if let Some(t) = s.content().themes.get(&params.theme.0) {
            for (i, c) in palette.iter_mut().enumerate().take(table.len()) {
                let name = table
                    .get(tt_terrain::MaterialId(i as u8))
                    .map(|m| m.name.clone());
                if let Some(rgb) = name
                    .and_then(|n| t.materials.get(&n))
                    .and_then(|l| l.base.rgb())
                {
                    *c = [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8];
                }
            }
        }
    }
    let t = &g.terrain;
    let (mw, mh) = (t.width(), t.height());
    let (w, h) = preview_dims(mw, mh, q);
    let sea = t.water_level.floor_int();
    let mut px = vec![0u8; (w as usize) * (h as usize) * 3];
    for y in 0..h {
        let my = (y as u64 * mh as u64 / h as u64) as i32;
        for x in 0..w {
            let mx = (x as u64 * mw as u64 / w as u64) as i32;
            let c = match t.material_at(mx, my) {
                m::AIR if my as i64 >= sea => [40, 70, 150],
                m::AIR => [150, 190, 230],
                id => palette[id.0 as usize],
            };
            let i = ((y * w + x) * 3) as usize;
            px[i..i + 3].copy_from_slice(&c);
        }
    }
    // Spawn points: short red ticks, scaled.
    for p in &g.spawn_points {
        let x = (p.x as u64 * w as u64 / mw as u64) as u32;
        for dy in 0..((10 * h / mh).max(2)) {
            let y = ((p.y.max(0) as u64 * h as u64 / mh as u64) as u32).saturating_sub(dy);
            if x < w && y < h {
                let i = ((y * w + x) * 3) as usize;
                px[i..i + 3].copy_from_slice(&[230, 20, 20]);
            }
        }
    }
    png(w, h, png::ColorType::Rgb, &px)
}

/// `GET /maps/{id}/mask.png`: 255 = solid, 0 = air (liquids count as solid).
pub async fn mask(State(cache): State<Maps>, Path(id): Path<String>) -> Response {
    let e = match cached(&cache, &id) {
        Ok(e) => e,
        Err(p) => return p.into_response(),
    };
    let t = &e.1.terrain;
    let (w, h) = (t.width(), t.height());
    let mut px = vec![0u8; (w * h) as usize];
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            if t.material_at(x, y) != m::AIR {
                px[(y as u32 * w + x as u32) as usize] = 255;
            }
        }
    }
    png(w, h, png::ColorType::Grayscale, &px)
}

/// `POST /maps/import`.
pub async fn import(State(store): State<Store>, mut form: Multipart) -> Response {
    let (mut def, mut mask) = (None, None);
    loop {
        let field = match form.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => return bad("bad-body", "Malformed form", e.to_string()),
        };
        let name = field.name().unwrap_or_default().to_owned();
        let bytes = match field.bytes().await {
            Ok(b) => b,
            Err(e) => return bad("bad-body", "Malformed form", e.to_string()),
        };
        match name.as_str() {
            "def" => match serde_json::from_slice::<tt_content::map::MapDef>(&bytes) {
                Ok(d) => def = Some(d),
                Err(e) => return bad("bad-body", "Malformed map definition", e.to_string()),
            },
            "mask" => match tt_content::load::decode_png(&bytes) {
                Ok(m) => mask = Some(m),
                Err(e) => return bad("bad-png", "Unreadable PNG", e),
            },
            _ => {}
        }
    }
    let (Some(def), Some(mask)) = (def, mask) else {
        return bad(
            "bad-body",
            "Missing part",
            "send a multipart form with a `def` part (MapDef JSON) and a `mask` part (PNG)".into(),
        );
    };
    let id = def.id.clone();
    let Ok(mut s) = store.write() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    match s.import_map(def, mask) {
        Ok(_) => {
            let a = &s.content().maps[&id];
            (
                StatusCode::CREATED,
                Json(serde_json::json!({
                    "id": id,
                    "width": a.mask.width(),
                    "height": a.mask.height(),
                    "mapType": "imported",
                    "custom": { "map": id },
                })),
            )
                .into_response()
        }
        Err(None) => Problem::new(
            StatusCode::CONFLICT,
            "match-in-progress",
            "Match in progress",
            Some("content can't change while a match is live".into()),
        )
        .into_response(),
        Err(Some(r)) => {
            let mut p = Problem::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid-content",
                "Invalid content",
                Some(format!("{} error(s); see `report`", r.errors.len())),
            );
            p.report = serde_json::to_value(super::content::ValidationReport::from(r)).ok();
            p.into_response()
        }
    }
}
