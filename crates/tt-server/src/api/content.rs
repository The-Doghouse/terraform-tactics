//! Content endpoints (§13.2, #59, #61, #278): weapons, vehicles, effects, themes, schemes and
//! teams, each with its JSON Schema, plus `/catalog`. Teams are presentation: validated, but
//! not part of the rebuilt `Content` or its hash.
//!
//! The service holds a [`ContentStore`]: the authoring definitions it was started with
//! (`source: "content"`), plus anything registered over HTTP (`source: "api"`), which lasts
//! for the session. Every change rebuilds the whole [`Content`] the way the game's loader
//! does (`Content::build_all`, then vehicles, themes and maps), so the API accepts exactly
//! what loads in-game, cross-references included (§13.4). A rejected change leaves the store
//! untouched and answers 422 with the validator's report.
//!
//! - `?persist=true` on POST and PUT also writes `content/<kind>/<id>.ron`, which
//!   `tt_content::load` reads back identically. The item then counts as `content`.
//! - Mid-match, every change (and so every persist) is a 409 `match-in-progress` (§13.3):
//!   it would desync every peer. Hosts bracket each match with [`ContentStore::begin_match`] and `end_match`.
//! - Only `api` items can be deleted. Shipped content is read-only here.

use super::{paginate, Pagination, Problem};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use tt_content::craft::{RecipeDef, Salvage};
use tt_content::env::EnvEventDef;
use tt_content::leader::LeaderDef;
use tt_content::map::{MapDef, Rgba};
use tt_content::modifier::Modifier;
use tt_content::scheme::Scheme;
use tt_content::team::TeamDef;
use tt_content::theme::Theme;
use tt_content::validate::{Issue, Report};
use tt_content::vehicle::VehicleDef;
use tt_content::weapon::WeaponDef;
use tt_content::{BuildError, Content};
use utoipa::{IntoParams, ToSchema};

/// Where an item came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    /// Loaded from (or persisted to) the content directory.
    Content,
    /// Registered over HTTP for this session.
    Api,
}

/// One item and its source.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry<T> {
    /// Where it came from.
    pub source: Source,
    /// The authoring definition.
    pub def: T,
}

/// The content the service serves and edits. See the [module docs](self).
pub struct ContentStore {
    root: Option<PathBuf>,
    weapons: BTreeMap<String, Entry<WeaponDef>>,
    vehicles: BTreeMap<String, Entry<VehicleDef>>,
    effects: BTreeMap<String, Entry<EnvEventDef>>,
    themes: BTreeMap<String, Entry<Theme>>,
    teams: BTreeMap<String, Entry<TeamDef>>,
    schemes: BTreeMap<String, Entry<Scheme>>,
    salvage: BTreeMap<String, Entry<Salvage>>,
    modifiers: BTreeMap<String, Entry<Modifier>>,
    leaders: BTreeMap<String, Entry<LeaderDef>>,
    recipes: BTreeMap<String, Entry<RecipeDef>>,
    maps: Vec<(MapDef, Rgba)>,
    content: Content,
    /// Matches running on this content.
    live: AtomicUsize,
}

impl std::fmt::Debug for ContentStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContentStore")
            .field("root", &self.root)
            .field("hash", &self.content.hash)
            .finish_non_exhaustive()
    }
}

fn entries<T: Kind>(defs: Vec<T>) -> BTreeMap<String, Entry<T>> {
    defs.into_iter()
        .map(|d| {
            (
                d.id().to_owned(),
                Entry {
                    source: Source::Content,
                    def: d,
                },
            )
        })
        .collect()
}

fn report_of(e: BuildError) -> Report {
    match e {
        BuildError::Invalid(r) => r,
        BuildError::Resolve(es) => Report {
            errors: es
                .into_iter()
                .map(|e| Issue {
                    path: e.path,
                    message: e.error.to_string(),
                })
                .collect(),
            ..Report::default()
        },
    }
}

impl ContentStore {
    /// Load a content directory (`content/`), which `?persist=true` writes back into.
    pub fn load(root: &std::path::Path) -> Result<ContentStore, tt_content::load::LoadError> {
        use tt_content::load as l;
        let mut s = ContentStore {
            root: Some(root.to_path_buf()),
            weapons: entries(l::read_weapons(root)?),
            vehicles: entries(l::read_vehicles(root)?),
            effects: entries(l::read_effects(root)?),
            themes: entries(l::read_themes(root)?),
            teams: entries(l::read_teams(root)?),
            schemes: entries(l::read_schemes(root)?),
            salvage: entries(l::read_salvage(root)?),
            modifiers: entries(l::read_modifiers(root)?),
            leaders: entries(l::read_leaders(root)?),
            recipes: entries(l::read_recipes(root)?),
            maps: l::read_maps(root)?,
            content: Content::default(),
            live: AtomicUsize::new(0),
        };
        s.content = s
            .build()
            .map_err(|r| l::LoadError::Build(BuildError::Invalid(r)))?;
        Ok(s)
    }

    /// The resolved content (its `hash` is what `/version` reports).
    pub fn content(&self) -> &Content {
        &self.content
    }

    /// A match on this content began. Until every begun match has ended, every change is
    /// refused (409, §13.3). Several matches (lobbies) can run at once.
    pub fn begin_match(&self) {
        self.live.fetch_add(1, Ordering::SeqCst);
    }

    /// A match begun with [`ContentStore::begin_match`] ended.
    pub fn end_match(&self) {
        let _ = self
            .live
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
    }

    /// Whether any match is live.
    pub fn is_live(&self) -> bool {
        self.live.load(Ordering::SeqCst) > 0
    }

    /// Register (or replace) an imported map for this session (`POST /maps/import`):
    /// rebuilt like any change, so the mask is validated by the content loader's rules.
    /// Refused while a match is live (`Err(None)`), or with the report when invalid.
    pub fn import_map(&mut self, def: MapDef, mask: Rgba) -> Result<Report, Option<Report>> {
        if self.is_live() {
            return Err(None);
        }
        let before = self.maps.clone();
        self.maps.retain(|(d, _)| d.id != def.id);
        self.maps.push((def, mask));
        match self.build() {
            Ok(c) => {
                self.content = c;
                Ok(Report {
                    ok: true,
                    ..Report::default()
                })
            }
            Err(r) => {
                self.maps = before;
                Err(Some(r))
            }
        }
    }

    /// Everything, built as `tt_content::load::load_dir` builds it.
    fn build(&self) -> Result<Content, Report> {
        let w: Vec<WeaponDef> = self.weapons.values().map(|e| e.def.clone()).collect();
        let fx: Vec<EnvEventDef> = self.effects.values().map(|e| e.def.clone()).collect();
        let v: Vec<VehicleDef> = self.vehicles.values().map(|e| e.def.clone()).collect();
        let t: Vec<Theme> = self.themes.values().map(|e| e.def.clone()).collect();
        let sc: Vec<Scheme> = self.schemes.values().map(|e| e.def.clone()).collect();
        let (mut c, mut report) = Content::build_all(&w, &sc, &fx).map_err(report_of)?;
        report.merge(c.add_vehicles(&v).map_err(report_of)?);
        report.merge(c.add_themes(&t).map_err(report_of)?);
        report.merge(c.add_maps(&self.maps).map_err(report_of)?);
        let sv: Vec<Salvage> = self.salvage.values().map(|e| e.def.clone()).collect();
        let rc: Vec<RecipeDef> = self.recipes.values().map(|e| e.def.clone()).collect();
        report.merge(c.add_crafting(&sv, &rc).map_err(report_of)?);
        let md: Vec<Modifier> = self.modifiers.values().map(|e| e.def.clone()).collect();
        report.merge(c.add_modifiers(&md).map_err(report_of)?);
        let ld: Vec<LeaderDef> = self.leaders.values().map(|e| e.def.clone()).collect();
        report.merge(c.add_leaders(&ld).map_err(report_of)?);
        Ok(c)
    }

    /// The store with `def` in place (replacing its id), built, and its report.
    fn with<K: Kind>(&self, def: K) -> (Result<Content, Report>, Report) {
        let mut per = def.check();
        let id = def.id().to_owned();
        // A scratch copy of the tables: build is a pure function of them.
        let mut scratch = ContentStore {
            root: None,
            weapons: self.weapons.clone(),
            vehicles: self.vehicles.clone(),
            effects: self.effects.clone(),
            themes: self.themes.clone(),
            teams: self.teams.clone(),
            schemes: self.schemes.clone(),
            salvage: self.salvage.clone(),
            modifiers: self.modifiers.clone(),
            leaders: self.leaders.clone(),
            recipes: self.recipes.clone(),
            maps: self.maps.clone(),
            content: Content::default(),
            live: AtomicUsize::new(0),
        };
        K::table_mut(&mut scratch).insert(
            id,
            Entry {
                source: Source::Api,
                def,
            },
        );
        if !per.errors.is_empty() {
            per.ok = false;
            return (Err(per.clone()), per);
        }
        match scratch.build() {
            Ok(c) => (Ok(c), per),
            Err(mut r) => {
                r.merge(per.clone());
                r.ok = false;
                (Err(r.clone()), r)
            }
        }
    }
}

/// A kind of content the API serves (one directory under `content/`).
pub trait Kind: Serialize + DeserializeOwned + Clone + Send + Sync + 'static {
    /// Directory under `content/`, and the URL segment (`weapons`).
    const DIR: &'static str;
    /// The item's id.
    fn id(&self) -> &str;
    /// Its table in the store.
    fn table(s: &ContentStore) -> &BTreeMap<String, Entry<Self>>;
    /// Its table in the store, mutably.
    fn table_mut(s: &mut ContentStore) -> &mut BTreeMap<String, Entry<Self>>;
    /// Item-level validation (cross-references are checked by the rebuild).
    fn check(&self) -> Report {
        Report {
            ok: true,
            ..Report::default()
        }
    }
    /// Whether it passes the list filters (`category`, `tag`).
    fn matches(&self, _q: &ListQuery) -> bool {
        true
    }
    /// Its JSON Schema (`GET /{kind}/schema`).
    fn json_schema() -> serde_json::Value;
    /// Where `?persist=true` writes it, under the content directory.
    fn file(root: &std::path::Path, id: &str) -> PathBuf {
        root.join(Self::DIR).join(format!("{id}.ron"))
    }
    /// RON text that `tt_content::load` reads back as the same item.
    fn to_ron(&self) -> Result<String, String> {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())
            .map_err(|e| e.to_string())
    }
}

/// The serde name of a unit enum value (`Projectile`, `WindAffected`).
fn name_of<T: Serialize>(v: &T) -> Option<String> {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
}

impl Kind for WeaponDef {
    fn json_schema() -> serde_json::Value {
        super::schemas::schema_of::<WeaponDef>()
    }
    const DIR: &'static str = "weapons";
    fn id(&self) -> &str {
        &self.id
    }
    fn table(s: &ContentStore) -> &BTreeMap<String, Entry<Self>> {
        &s.weapons
    }
    fn table_mut(s: &mut ContentStore) -> &mut BTreeMap<String, Entry<Self>> {
        &mut s.weapons
    }
    fn check(&self) -> Report {
        tt_content::validate::validate_weapon(self)
    }
    fn matches(&self, q: &ListQuery) -> bool {
        q.category
            .as_ref()
            .is_none_or(|c| name_of(&self.category).as_deref() == Some(c.as_str()))
            && q.tag.as_ref().is_none_or(|t| {
                self.tags
                    .iter()
                    .any(|x| name_of(x).as_deref() == Some(t.as_str()))
            })
    }
}

impl Kind for VehicleDef {
    fn json_schema() -> serde_json::Value {
        super::schemas::schema_of::<VehicleDef>()
    }
    const DIR: &'static str = "vehicles";
    fn id(&self) -> &str {
        &self.id
    }
    fn table(s: &ContentStore) -> &BTreeMap<String, Entry<Self>> {
        &s.vehicles
    }
    fn table_mut(s: &mut ContentStore) -> &mut BTreeMap<String, Entry<Self>> {
        &mut s.vehicles
    }
}

impl Kind for Modifier {
    fn json_schema() -> serde_json::Value {
        super::schemas::schema_of::<Modifier>()
    }
    const DIR: &'static str = "modifiers";
    fn id(&self) -> &str {
        &self.id
    }
    fn table(s: &ContentStore) -> &BTreeMap<String, Entry<Self>> {
        &s.modifiers
    }
    fn table_mut(s: &mut ContentStore) -> &mut BTreeMap<String, Entry<Self>> {
        &mut s.modifiers
    }
}

impl Kind for LeaderDef {
    fn json_schema() -> serde_json::Value {
        super::schemas::schema_of::<LeaderDef>()
    }
    const DIR: &'static str = "leaders";
    fn id(&self) -> &str {
        &self.id
    }
    fn table(s: &ContentStore) -> &BTreeMap<String, Entry<Self>> {
        &s.leaders
    }
    fn table_mut(s: &mut ContentStore) -> &mut BTreeMap<String, Entry<Self>> {
        &mut s.leaders
    }
}

impl Kind for Salvage {
    fn json_schema() -> serde_json::Value {
        super::schemas::schema_of::<Salvage>()
    }
    const DIR: &'static str = "salvage";
    fn id(&self) -> &str {
        &self.id
    }
    fn table(s: &ContentStore) -> &BTreeMap<String, Entry<Self>> {
        &s.salvage
    }
    fn table_mut(s: &mut ContentStore) -> &mut BTreeMap<String, Entry<Self>> {
        &mut s.salvage
    }
    fn check(&self) -> Report {
        tt_content::craft::validate_salvage(self)
    }
}

impl Kind for RecipeDef {
    fn json_schema() -> serde_json::Value {
        super::schemas::schema_of::<RecipeDef>()
    }
    const DIR: &'static str = "recipes";
    fn id(&self) -> &str {
        &self.id
    }
    fn table(s: &ContentStore) -> &BTreeMap<String, Entry<Self>> {
        &s.recipes
    }
    fn table_mut(s: &mut ContentStore) -> &mut BTreeMap<String, Entry<Self>> {
        &mut s.recipes
    }
}

impl Kind for EnvEventDef {
    fn json_schema() -> serde_json::Value {
        super::schemas::schema_of::<EnvEventDef>()
    }
    const DIR: &'static str = "effects";
    fn id(&self) -> &str {
        &self.id
    }
    fn table(s: &ContentStore) -> &BTreeMap<String, Entry<Self>> {
        &s.effects
    }
    fn table_mut(s: &mut ContentStore) -> &mut BTreeMap<String, Entry<Self>> {
        &mut s.effects
    }
    fn check(&self) -> Report {
        tt_content::env::validate_event(self)
    }
}

impl Kind for Scheme {
    fn json_schema() -> serde_json::Value {
        super::schemas::schema_of::<Scheme>()
    }
    const DIR: &'static str = "schemes";
    fn id(&self) -> &str {
        &self.id
    }
    fn table(s: &ContentStore) -> &BTreeMap<String, Entry<Self>> {
        &s.schemes
    }
    fn table_mut(s: &mut ContentStore) -> &mut BTreeMap<String, Entry<Self>> {
        &mut s.schemes
    }
}

impl Kind for TeamDef {
    const DIR: &'static str = "teams";
    fn id(&self) -> &str {
        &self.id
    }
    fn table(s: &ContentStore) -> &BTreeMap<String, Entry<Self>> {
        &s.teams
    }
    fn table_mut(s: &mut ContentStore) -> &mut BTreeMap<String, Entry<Self>> {
        &mut s.teams
    }
    fn check(&self) -> Report {
        tt_content::team::validate_team(self)
    }
    fn json_schema() -> serde_json::Value {
        super::schemas::schema_of::<TeamDef>()
    }
    /// Beside the team's speech bank: `teams/<id>/team.ron`.
    fn file(root: &std::path::Path, id: &str) -> PathBuf {
        root.join("teams").join(id).join("team.ron")
    }
}

impl Kind for Theme {
    fn json_schema() -> serde_json::Value {
        super::schemas::schema_of::<Theme>()
    }
    const DIR: &'static str = "themes";
    fn id(&self) -> &str {
        &self.id
    }
    fn table(s: &ContentStore) -> &BTreeMap<String, Entry<Self>> {
        &s.themes
    }
    fn table_mut(s: &mut ContentStore) -> &mut BTreeMap<String, Entry<Self>> {
        &mut s.themes
    }
}

/// The shared store, as handlers see it.
pub type Store = Arc<RwLock<ContentStore>>;

/// `GET /{kind}` filters and paging.
#[derive(Clone, Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    /// Weapons only: a category (`Projectile`, `Air`, …).
    pub category: Option<String>,
    /// Weapons only: a tag (`Standard`, `WindAffected`, …).
    pub tag: Option<String>,
    /// Page number, from 1.
    pub page: Option<u32>,
    /// Items per page, 1 to 200.
    pub per_page: Option<u32>,
}

/// `?persist=true`.
#[derive(Clone, Copy, Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PersistQuery {
    /// Also write the item to the content directory.
    #[serde(default)]
    pub persist: bool,
}

/// An item as the API returns it.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    /// Its id.
    pub id: String,
    /// Where it came from.
    pub source: Source,
    /// The authoring definition (the same JSON the game's RON maps to; camelCase).
    #[schema(value_type = Object)]
    pub def: serde_json::Value,
    /// Validator warnings and balance hints (on writes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub report: Option<Report>,
}

/// A validation report (`POST /{kind}/validate`).
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ValidationReport {
    /// No errors.
    pub ok: bool,
    /// Errors (`path`, `message`).
    #[schema(value_type = Vec<Object>)]
    pub errors: Vec<Issue>,
    /// Warnings.
    #[schema(value_type = Vec<Object>)]
    pub warnings: Vec<Issue>,
    /// Balance hints (never errors, §13.4).
    #[schema(value_type = Vec<Object>)]
    pub balance_hints: Vec<Issue>,
}

impl From<Report> for ValidationReport {
    fn from(r: Report) -> Self {
        ValidationReport {
            ok: r.errors.is_empty(),
            errors: r.errors,
            warnings: r.warnings,
            balance_hints: r.balance_hints,
        }
    }
}

/// `GET /catalog`: every loaded item with its hash (the session manifest).
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    /// `Content::hash`, 32 hex digits.
    pub content_hash: String,
    /// Item key (`weapon/bazooka`, `vehicle/tank`, …) → hash, 32 hex digits.
    pub items: BTreeMap<String, String>,
}

fn item<K: Kind>(e: &Entry<K>, report: Option<Report>) -> Item {
    Item {
        id: e.def.id().to_owned(),
        source: e.source,
        def: serde_json::to_value(&e.def).unwrap_or_default(),
        report,
    }
}

fn not_found(kind: &str, id: &str) -> Response {
    Problem::new(
        StatusCode::NOT_FOUND,
        "not-found",
        "Not found",
        Some(format!("no {kind} item {id:?}")),
    )
    .into_response()
}

fn invalid(report: Report) -> Response {
    let mut p = Problem::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid-content",
        "Invalid content",
        Some(format!("{} error(s); see `report`", report.errors.len())),
    );
    p.report = serde_json::to_value(ValidationReport::from(report)).ok();
    p.into_response()
}

fn conflict(class: &str, title: &str, detail: String) -> Response {
    Problem::new(StatusCode::CONFLICT, class, title, Some(detail)).into_response()
}

fn poisoned() -> Response {
    Problem::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "Internal error",
        Some("content store lock poisoned".into()),
    )
    .into_response()
}

fn parse<K: Kind>(body: serde_json::Value) -> Result<K, Problem> {
    serde_json::from_value(body).map_err(|e| {
        Problem::new(
            StatusCode::BAD_REQUEST,
            "bad-body",
            "Malformed body",
            Some(e.to_string()),
        )
    })
}

/// `GET /{kind}`.
pub async fn list<K: Kind>(State(store): State<Store>, Query(q): Query<ListQuery>) -> Response {
    let Ok(s) = store.read() else {
        return poisoned();
    };
    let items: Vec<Item> = K::table(&s)
        .values()
        .filter(|e| e.def.matches(&q))
        .map(|e| item(e, None))
        .collect();
    let (headers, page) = paginate(
        items,
        Pagination {
            page: q.page,
            per_page: q.per_page,
        },
    );
    (headers, Json(page)).into_response()
}

/// `GET /{kind}/{id}`.
pub async fn get_one<K: Kind>(State(store): State<Store>, Path(id): Path<String>) -> Response {
    let Ok(s) = store.read() else {
        return poisoned();
    };
    match K::table(&s).get(&id) {
        Some(e) => Json(item(e, None)).into_response(),
        None => not_found(K::DIR, &id),
    }
}

/// `POST /{kind}/validate`: the report for registering `body`, without registering it.
pub async fn validate<K: Kind>(
    State(store): State<Store>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let def = match parse::<K>(body) {
        Ok(d) => d,
        Err(p) => return p.into_response(),
    };
    let Ok(s) = store.read() else {
        return poisoned();
    };
    let (_, report) = s.with(def);
    Json(ValidationReport::from(report)).into_response()
}

/// `POST /{kind}` (`replace = false`, new ids only) and `PUT /{kind}/{id}` (`replace`).
pub async fn write<K: Kind>(
    store: Store,
    path_id: Option<String>,
    persist: bool,
    body: serde_json::Value,
) -> Response {
    let def = match parse::<K>(body) {
        Ok(d) => d,
        Err(p) => return p.into_response(),
    };
    let Ok(mut s) = store.write() else {
        return poisoned();
    };
    if s.is_live() {
        return conflict(
            "match-in-progress",
            "Match in progress",
            "content can't change while a match is live: every peer would desync".into(),
        );
    }
    let id = def.id().to_owned();
    match &path_id {
        Some(p) if *p != id => {
            return Problem::new(
                StatusCode::BAD_REQUEST,
                "id-mismatch",
                "Id mismatch",
                Some(format!("the body's id {id:?} isn't the path's {p:?}")),
            )
            .into_response()
        }
        None if K::table(&s).contains_key(&id) => {
            return conflict(
                "already-exists",
                "Already exists",
                format!("{} {id:?} exists; PUT /{}/{id} replaces it", K::DIR, K::DIR),
            )
        }
        _ => {}
    }
    let existed = K::table(&s).contains_key(&id);
    let (built, report) = s.with(def.clone());
    let content = match built {
        Ok(c) => c,
        Err(r) => return invalid(r),
    };
    let mut source = Source::Api;
    if persist {
        let Some(root) = s.root.clone() else {
            return conflict(
                "no-content-dir",
                "No content directory",
                "this service has no content directory to persist into".into(),
            );
        };
        let path = K::file(&root, &id);
        let text = match def.to_ron() {
            Ok(t) => t,
            Err(e) => {
                return Problem::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "persist-failed",
                    "Persist failed",
                    Some(e),
                )
                .into_response()
            }
        };
        let header = format!("// Written by the HTTP API (?persist=true).\n{text}\n");
        if let Err(e) = std::fs::create_dir_all(path.parent().unwrap_or(&root))
            .and_then(|_| std::fs::write(&path, header))
        {
            return Problem::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "persist-failed",
                "Persist failed",
                Some(format!("{}: {e}", path.display())),
            )
            .into_response();
        }
        source = Source::Content;
    }
    let entry = Entry { source, def };
    let out = item(&entry, Some(report));
    K::table_mut(&mut s).insert(id, entry);
    s.content = content;
    let status = if existed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    (status, Json(out)).into_response()
}

/// `DELETE /{kind}/{id}`: only items registered over HTTP.
pub async fn delete<K: Kind>(State(store): State<Store>, Path(id): Path<String>) -> Response {
    let Ok(mut s) = store.write() else {
        return poisoned();
    };
    if s.is_live() {
        return conflict(
            "match-in-progress",
            "Match in progress",
            "content can't change while a match is live".into(),
        );
    }
    match K::table(&s).get(&id).map(|e| e.source) {
        None => return not_found(K::DIR, &id),
        Some(Source::Content) => {
            return conflict(
                "read-only",
                "Shipped content is read-only",
                format!("{id:?} comes from the content directory; only API items can be deleted"),
            )
        }
        Some(Source::Api) => {}
    }
    let removed = K::table_mut(&mut s).remove(&id);
    match s.build() {
        Ok(c) => {
            s.content = c;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(r) => {
            // Something still refers to it: put it back.
            if let Some(e) = removed {
                K::table_mut(&mut s).insert(id, e);
            }
            invalid(r)
        }
    }
}

/// `GET /{kind}/schema`.
pub async fn schema<K: Kind>() -> Response {
    Json(K::json_schema()).into_response()
}

/// `GET /catalog`.
pub async fn catalog(State(store): State<Store>) -> Response {
    let Ok(s) = store.read() else {
        return poisoned();
    };
    let m = tt_net::Manifest::of(&s.content);
    Json(Catalog {
        content_hash: format!("{:032x}", m.content_hash),
        items: m
            .items
            .into_iter()
            .map(|(k, v)| (k, format!("{v:032x}")))
            .collect(),
    })
    .into_response()
}
