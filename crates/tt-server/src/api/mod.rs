//! The HTTP content and lobby service (CLAUDE.md §13), embedded in the host or run alone
//! (`tt-server --api ADDR`): the conventions every endpoint shares (#58), `GET /health`,
//! `GET /version`, and the content endpoints in [`content`] (#59). Maps, schemes, lobbies
//! and replays come in #60–#62.
//!
//! - **Spec:** utoipa generates OpenAPI 3.1, served at `/openapi.json` with Swagger UI at
//!   `/docs`. `cargo xtask gen-openapi` writes `docs/openapi.json`, and `--check` (run by
//!   CI) fails if the committed copy differs ([`openapi_json`]).
//! - **Errors:** every failure is an RFC 9457 `application/problem+json` [`Problem`] whose
//!   `type` is a stable URI per error class ([`problem_type`]). That includes unknown routes
//!   and bad auth.
//! - **Auth:** `Authorization: Bearer <token>`. The host generates a token at startup
//!   ([`generate_token`]) and prints it. With `--insecure-local` (off by default), requests
//!   from a loopback address need no token. `/health`, `/openapi.json` and `/docs` are
//!   public.
//! - **Idempotency:** a mutating request (POST, PUT, PATCH, DELETE) with an `Idempotency-Key`
//!   header is answered once and then replayed from a cache. Reusing a key with a different
//!   body is a 422.
//! - **Pagination:** `?page=&per_page=` ([`Pagination`]), with the total in `X-Total-Count`
//!   ([`paginate`]).
//! - **Wire format:** JSON with `camelCase` fields (§13.3).

use axum::body::{to_bytes, Body, Bytes};
use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, FromRef, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{IntoParams, OpenApi, ToSchema};
use utoipa_swagger_ui::SwaggerUi;

/// Base of every problem `type` URI.
pub const PROBLEM_BASE: &str = "https://terraform-tactics.dev/problems/";
/// Most cached idempotent responses (oldest are evicted first).
pub const IDEMPOTENCY_CAPACITY: usize = 1024;
/// Largest request body read, bytes.
pub const MAX_BODY: usize = 4 << 20;
/// Default and largest page size.
pub const PER_PAGE: (u32, u32) = (50, 200);

/// The stable `type` URI of a problem class, e.g. `unauthorized`.
pub fn problem_type(class: &str) -> String {
    format!("{PROBLEM_BASE}{class}")
}

/// An RFC 9457 problem detail.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    /// Stable URI naming the error class.
    #[serde(rename = "type")]
    pub kind: String,
    /// Short summary of the class.
    pub title: String,
    /// HTTP status code.
    pub status: u16,
    /// What went wrong in this case.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Extension: the validator's report, for invalid content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub report: Option<serde_json::Value>,
}

impl Problem {
    /// A problem of class `class` with `status`, `title` and optional `detail`.
    pub fn new(status: StatusCode, class: &str, title: &str, detail: Option<String>) -> Problem {
        Problem {
            kind: problem_type(class),
            title: title.into(),
            status: status.as_u16(),
            detail,
            report: None,
        }
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = serde_json::to_vec(&self).unwrap_or_default();
        (
            status,
            [(header::CONTENT_TYPE, "application/problem+json")],
            body,
        )
            .into_response()
    }
}

/// `GET /health`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    /// Always `"ok"`.
    pub status: String,
}

/// `GET /version`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    /// Game build version.
    pub game: String,
    /// Wire protocol version (`tt_net`).
    pub protocol: u8,
    /// Simulation version (`tt_proto::SIM_VERSION`).
    pub sim_version: u32,
    /// Hash of the loaded content, 32 hex digits (a `u128` doesn't fit a JSON number).
    pub content_hash: String,
}

/// `?page=&per_page=` (1-based pages).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Pagination {
    /// Page number, from 1. Default 1.
    pub page: Option<u32>,
    /// Items per page, 1 to 200. Default 50.
    pub per_page: Option<u32>,
}

/// One page of `items`, and headers carrying the total (`X-Total-Count`).
pub fn paginate<T>(items: Vec<T>, p: Pagination) -> (HeaderMap, Vec<T>) {
    let total = items.len();
    let per = p.per_page.unwrap_or(PER_PAGE.0).clamp(1, PER_PAGE.1) as usize;
    let page = p.page.unwrap_or(1).max(1) as usize;
    let mut headers = HeaderMap::new();
    headers.insert("x-total-count", HeaderValue::from(total as u64));
    let start = (page - 1).saturating_mul(per).min(total);
    let out = items.into_iter().skip(start).take(per).collect();
    (headers, out)
}

pub mod content;
pub mod lobbies;
pub mod maps;
pub mod replays;
pub mod schemas;

/// Service configuration.
#[derive(Clone, Debug)]
pub struct ApiConfig {
    /// Bearer token every protected request must carry.
    pub token: String,
    /// Let loopback clients in without a token (`--insecure-local`).
    pub insecure_local: bool,
    /// The content it serves and edits (shared with the host, which flags live matches).
    pub store: content::Store,
    /// Where `GET /replays` lists from (`None`: an empty list).
    pub replays: Option<std::path::PathBuf>,
    /// The address lobbies' QUIC hosts bind on (any port).
    pub lobby_bind: std::net::IpAddr,
}

/// A fresh 128-bit random token, as 32 hex digits.
pub fn generate_token() -> std::io::Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// A response cached under an idempotency key, with a digest of the request body.
#[derive(Clone)]
struct Cached {
    body_digest: u64,
    status: StatusCode,
    content_type: Option<HeaderValue>,
    body: Bytes,
}

#[derive(Default)]
struct IdempotencyCache {
    map: BTreeMap<(String, String, String), Cached>,
    order: VecDeque<(String, String, String)>,
}

#[derive(Clone)]
struct AppState {
    cfg: Arc<ApiConfig>,
    idem: Arc<Mutex<IdempotencyCache>>,
    maps: maps::Maps,
    lobbies: lobbies::Lobbies,
}

impl FromRef<AppState> for lobbies::Lobbies {
    fn from_ref(s: &AppState) -> lobbies::Lobbies {
        s.lobbies.clone()
    }
}

impl FromRef<AppState> for replays::ReplayDir {
    fn from_ref(s: &AppState) -> replays::ReplayDir {
        replays::ReplayDir(s.cfg.replays.clone())
    }
}

impl FromRef<AppState> for maps::Maps {
    fn from_ref(s: &AppState) -> maps::Maps {
        s.maps.clone()
    }
}

impl FromRef<AppState> for content::Store {
    fn from_ref(s: &AppState) -> content::Store {
        s.cfg.store.clone()
    }
}

/// Health check (public).
#[utoipa::path(get, path = "/health", operation_id = "health", tag = "meta",
    responses((status = 200, description = "Up", body = Health)))]
async fn health() -> Json<Health> {
    Json(Health {
        status: "ok".into(),
    })
}

/// Build, protocol, sim and content versions.
#[utoipa::path(get, path = "/version", operation_id = "version", tag = "meta",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Versions", body = Version),
        (status = 401, description = "Missing or wrong token", body = Problem,
            content_type = "application/problem+json"),
    ))]
async fn version(State(s): State<AppState>) -> Json<Version> {
    Json(Version {
        game: env!("CARGO_PKG_VERSION").into(),
        protocol: tt_net::wire::PROTOCOL_VERSION,
        sim_version: tt_proto::SIM_VERSION,
        content_hash: format!(
            "{:032x}",
            s.cfg.store.read().map_or(0, |c| c.content().hash)
        ),
    })
}

/// A JSON body, or a problem+json 400 for one that isn't JSON.
fn json_body(
    b: Result<Json<serde_json::Value>, JsonRejection>,
) -> Result<serde_json::Value, Problem> {
    b.map(|Json(v)| v).map_err(|e| {
        Problem::new(
            StatusCode::BAD_REQUEST,
            "bad-body",
            "Malformed body",
            Some(e.body_text()),
        )
    })
}

/// Documented handlers for one content kind (the generic work is in [`content`]).
macro_rules! kind_api {
    ($m:ident, $T:ty, $list:literal, $one:literal, $val:literal, $sch:literal, $tag:literal) => {
        mod $m {
            use super::content::{self, Item, ListQuery, PersistQuery, Store, ValidationReport};
            use super::*;

            #[utoipa::path(get, path = $list, tag = $tag, operation_id = concat!("list_", $tag), security(("bearer" = [])),
                params(ListQuery),
                responses((status = 200, description = "Items (X-Total-Count has the total)", body = Vec<Item>)))]
            pub async fn list(s: State<Store>, q: Query<ListQuery>) -> Response {
                content::list::<$T>(s, q).await
            }

            #[utoipa::path(get, path = $one, tag = $tag, operation_id = concat!("get_", $tag), security(("bearer" = [])),
                params(("id" = String, Path, description = "Item id")),
                responses((status = 200, body = Item),
                    (status = 404, body = Problem, content_type = "application/problem+json")))]
            pub async fn get_one(s: State<Store>, id: Path<String>) -> Response {
                content::get_one::<$T>(s, id).await
            }

            #[utoipa::path(post, path = $list, tag = $tag, operation_id = concat!("create_", $tag), security(("bearer" = [])),
                params(PersistQuery),
                request_body(content = Object, description = "The definition (camelCase JSON)"),
                responses((status = 201, body = Item),
                    (status = 409, description = "Exists, or a match is live", body = Problem, content_type = "application/problem+json"),
                    (status = 422, description = "Invalid; `report` has the errors", body = Problem, content_type = "application/problem+json")))]
            pub async fn create(
                State(s): State<Store>,
                Query(p): Query<PersistQuery>,
                b: Result<Json<serde_json::Value>, JsonRejection>,
            ) -> Response {
                match json_body(b) {
                    Ok(v) => content::write::<$T>(s, None, p.persist, v).await,
                    Err(p) => p.into_response(),
                }
            }

            #[utoipa::path(put, path = $one, tag = $tag, operation_id = concat!("replace_", $tag), security(("bearer" = [])),
                params(("id" = String, Path, description = "Item id"), PersistQuery),
                request_body(content = Object, description = "The definition (camelCase JSON)"),
                responses((status = 200, description = "Replaced", body = Item), (status = 201, description = "Created", body = Item),
                    (status = 409, description = "A match is live", body = Problem, content_type = "application/problem+json"),
                    (status = 422, description = "Invalid", body = Problem, content_type = "application/problem+json")))]
            pub async fn replace(
                State(s): State<Store>,
                Path(id): Path<String>,
                Query(p): Query<PersistQuery>,
                b: Result<Json<serde_json::Value>, JsonRejection>,
            ) -> Response {
                match json_body(b) {
                    Ok(v) => content::write::<$T>(s, Some(id), p.persist, v).await,
                    Err(p) => p.into_response(),
                }
            }

            #[utoipa::path(delete, path = $one, tag = $tag, operation_id = concat!("delete_", $tag), security(("bearer" = [])),
                params(("id" = String, Path, description = "Item id")),
                responses((status = 204, description = "Deleted"),
                    (status = 409, description = "Shipped content, or a match is live", body = Problem, content_type = "application/problem+json")))]
            pub async fn delete(s: State<Store>, id: Path<String>) -> Response {
                content::delete::<$T>(s, id).await
            }

            #[utoipa::path(get, path = $sch, tag = $tag, operation_id = concat!("schema_", $tag),
                security(("bearer" = [])),
                responses((status = 200, description = "JSON Schema 2020-12 of the definition", body = Object)))]
            pub async fn schema() -> Response {
                content::schema::<$T>().await
            }

            #[utoipa::path(post, path = $val, tag = $tag, operation_id = concat!("validate_", $tag), security(("bearer" = [])),
                request_body(content = Object, description = "The definition to check"),
                responses((status = 200, body = ValidationReport)))]
            pub async fn validate(
                s: State<Store>,
                b: Result<Json<serde_json::Value>, JsonRejection>,
            ) -> Response {
                match json_body(b) {
                    Ok(v) => content::validate::<$T>(s, Json(v)).await,
                    Err(p) => p.into_response(),
                }
            }
        }
    };
}

kind_api!(
    weapons,
    tt_content::weapon::WeaponDef,
    "/weapons",
    "/weapons/{id}",
    "/weapons/validate",
    "/weapons/schema",
    "weapons"
);
kind_api!(
    vehicles,
    tt_content::vehicle::VehicleDef,
    "/vehicles",
    "/vehicles/{id}",
    "/vehicles/validate",
    "/vehicles/schema",
    "vehicles"
);
kind_api!(
    modifiers,
    tt_content::modifier::Modifier,
    "/modifiers",
    "/modifiers/{id}",
    "/modifiers/validate",
    "/modifiers/schema",
    "modifiers"
);
kind_api!(
    leaders,
    tt_content::leader::LeaderDef,
    "/leaders",
    "/leaders/{id}",
    "/leaders/validate",
    "/leaders/schema",
    "leaders"
);
kind_api!(
    salvage,
    tt_content::craft::Salvage,
    "/salvage",
    "/salvage/{id}",
    "/salvage/validate",
    "/salvage/schema",
    "salvage"
);
kind_api!(
    recipes,
    tt_content::craft::RecipeDef,
    "/recipes",
    "/recipes/{id}",
    "/recipes/validate",
    "/recipes/schema",
    "recipes"
);
kind_api!(
    effects,
    tt_content::env::EnvEventDef,
    "/effects",
    "/effects/{id}",
    "/effects/validate",
    "/effects/schema",
    "effects"
);
kind_api!(
    schemes,
    tt_content::scheme::Scheme,
    "/schemes",
    "/schemes/{id}",
    "/schemes/validate",
    "/schemes/schema",
    "schemes"
);
kind_api!(
    teams,
    tt_content::team::TeamDef,
    "/teams",
    "/teams/{id}",
    "/teams/validate",
    "/teams/schema",
    "teams"
);
kind_api!(
    themes,
    tt_content::theme::Theme,
    "/themes",
    "/themes/{id}",
    "/themes/validate",
    "/themes/schema",
    "themes"
);

/// Everything loaded, with per-item hashes.
#[utoipa::path(get, path = "/catalog", operation_id = "catalog", tag = "content", security(("bearer" = [])),
    responses((status = 200, body = content::Catalog)))]
async fn catalog(s: State<content::Store>) -> Response {
    content::catalog(s).await
}

/// Map endpoints, documented (the work is in [`maps`]).
mod map_api {
    use super::content::Store;
    use super::maps::{self, MapInfo, MapTheme, MapType, MapVerdict, Maps, MatchSize, PreviewSize};
    use super::*;

    fn bad_body(e: JsonRejection) -> Response {
        Problem::new(
            StatusCode::BAD_REQUEST,
            "bad-body",
            "Malformed body",
            Some(e.body_text()),
        )
        .into_response()
    }

    #[utoipa::path(get, path = "/maps/types", operation_id = "map_types", tag = "maps", security(("bearer" = [])),
        responses((status = 200, body = Vec<MapType>)))]
    pub async fn types() -> Json<Vec<MapType>> {
        maps::types().await
    }

    #[utoipa::path(get, path = "/maps/themes", operation_id = "map_themes", tag = "maps", security(("bearer" = [])),
        responses((status = 200, body = Vec<MapTheme>)))]
    pub async fn themes(s: State<Store>) -> Response {
        maps::themes(s).await
    }

    #[utoipa::path(post, path = "/maps/generate", operation_id = "generate_map", tag = "maps", security(("bearer" = [])),
        params(MatchSize),
        request_body(content = Object, description = "MapParams (camelCase; Fx fields as raw i64)"),
        responses((status = 201, body = MapInfo),
            (status = 422, description = "Unplayable or invalid", body = Problem, content_type = "application/problem+json")))]
    pub async fn generate(
        s: State<Store>,
        c: State<Maps>,
        q: Query<MatchSize>,
        b: Result<Json<tt_proto::MapParams>, JsonRejection>,
    ) -> Response {
        match b {
            Ok(p) => maps::generate(s, c, q, p).await,
            Err(e) => bad_body(e),
        }
    }

    #[utoipa::path(post, path = "/maps/validate", operation_id = "validate_map", tag = "maps", security(("bearer" = [])),
        params(MatchSize),
        request_body(content = Object, description = "MapParams"),
        responses((status = 200, description = "The game's verdict", body = MapVerdict)))]
    pub async fn validate(
        s: State<Store>,
        q: Query<MatchSize>,
        b: Result<Json<tt_proto::MapParams>, JsonRejection>,
    ) -> Response {
        match b {
            Ok(p) => maps::validate(s, q, p).await,
            Err(e) => bad_body(e),
        }
    }

    #[utoipa::path(get, path = "/maps/{id}", operation_id = "get_map", tag = "maps", security(("bearer" = [])),
        params(("id" = String, Path, description = "Map id from /maps/generate")),
        responses((status = 200, body = MapInfo),
            (status = 404, body = Problem, content_type = "application/problem+json")))]
    pub async fn get_map(c: State<Maps>, id: Path<String>) -> Response {
        maps::get_map(c, id).await
    }

    #[utoipa::path(get, path = "/maps/{id}/preview.png", operation_id = "map_preview", tag = "maps", security(("bearer" = [])),
        params(("id" = String, Path, description = "Map id"), PreviewSize),
        responses((status = 200, description = "PNG", content_type = "image/png")))]
    pub async fn preview(
        s: State<Store>,
        c: State<Maps>,
        id: Path<String>,
        q: Query<PreviewSize>,
    ) -> Response {
        maps::preview(s, c, id, q).await
    }

    #[utoipa::path(get, path = "/maps/{id}/mask.png", operation_id = "map_mask", tag = "maps", security(("bearer" = [])),
        params(("id" = String, Path, description = "Map id")),
        responses((status = 200, description = "Greyscale PNG, 255 = solid", content_type = "image/png")))]
    pub async fn mask(c: State<Maps>, id: Path<String>) -> Response {
        maps::mask(c, id).await
    }

    #[utoipa::path(post, path = "/maps/import", operation_id = "import_map", tag = "maps", security(("bearer" = [])),
        request_body(content = Object, content_type = "multipart/form-data",
            description = "Parts: `def` (MapDef JSON) and `mask` (PNG)"),
        responses((status = 201, description = "Registered for the session"),
            (status = 409, description = "A match is live", body = Problem, content_type = "application/problem+json"),
            (status = 422, description = "Invalid mask or mapping", body = Problem, content_type = "application/problem+json")))]
    pub async fn import(s: State<Store>, form: axum::extract::Multipart) -> Response {
        maps::import(s, form).await
    }
}

/// Replay endpoints, documented (the work is in [`replays`]).
mod replay_api {
    use super::content::Store;
    use super::replays::{self, ReplayDir, ReplayInfo, ReplayQuery, VerifyResult};
    use super::*;

    #[utoipa::path(get, path = "/replays", operation_id = "list_replays", tag = "replays", security(("bearer" = [])),
        params(ReplayQuery),
        responses((status = 200, description = "Newest first (X-Total-Count has the total)", body = Vec<ReplayInfo>)))]
    pub async fn list(d: State<ReplayDir>, q: Query<ReplayQuery>) -> Response {
        replays::list(d, q).await
    }

    #[utoipa::path(get, path = "/replays/{id}", operation_id = "get_replay", tag = "replays", security(("bearer" = [])),
        params(("id" = String, Path, description = "Replay id (file stem)")),
        responses((status = 200, body = ReplayInfo),
            (status = 404, body = Problem, content_type = "application/problem+json")))]
    pub async fn get_one(d: State<ReplayDir>, id: Path<String>) -> Response {
        replays::get_one(d, id).await
    }

    #[utoipa::path(get, path = "/replays/{id}/download", operation_id = "download_replay", tag = "replays", security(("bearer" = [])),
        params(("id" = String, Path, description = "Replay id")),
        responses((status = 200, description = "The .ttrp file", content_type = "application/octet-stream")))]
    pub async fn download(d: State<ReplayDir>, id: Path<String>) -> Response {
        replays::download(d, id).await
    }

    #[utoipa::path(post, path = "/replays/verify", operation_id = "verify_replay", tag = "replays", security(("bearer" = [])),
        request_body(content = String, content_type = "application/octet-stream",
            description = "A .ttrp file"),
        responses((status = 200, description = "The determinism check (§3.4)", body = VerifyResult)))]
    pub async fn verify(s: State<Store>, body: axum::body::Bytes) -> Response {
        replays::verify(s, body).await
    }
}

/// Lobby and match endpoints, documented (the work is in [`lobbies`]).
mod lobby_api {
    use super::content::Store;
    use super::lobbies::{
        self, JoinBody, Lobbies, LobbyInfo, LobbyPatch, LobbyQuery, SlotsBody, Ticket,
    };
    use super::*;
    use crate::lobby::{LobbyConfig, MatchStatus};

    fn bad_body(e: JsonRejection) -> Response {
        Problem::new(
            StatusCode::BAD_REQUEST,
            "bad-body",
            "Malformed body",
            Some(e.body_text()),
        )
        .into_response()
    }

    #[utoipa::path(get, path = "/lobbies", tag = "lobbies", operation_id = "list_lobbies",
        security(("bearer" = [])), params(LobbyQuery),
        responses((status = 200, body = Vec<LobbyInfo>)))]
    pub async fn list(l: State<Lobbies>, q: Query<LobbyQuery>) -> Response {
        lobbies::list(l, q).await
    }

    #[utoipa::path(post, path = "/lobbies", tag = "lobbies", operation_id = "create_lobby",
        security(("bearer" = [])), request_body = LobbyConfig,
        responses((status = 201, body = LobbyInfo),
            (status = 422, body = Problem, content_type = "application/problem+json")))]
    pub async fn create(
        l: State<Lobbies>,
        s: State<Store>,
        b: Result<Json<LobbyConfig>, JsonRejection>,
    ) -> Response {
        match b {
            Ok(c) => lobbies::create(l, s, c).await,
            Err(e) => bad_body(e),
        }
    }

    #[utoipa::path(get, path = "/lobbies/{id}", tag = "lobbies", operation_id = "get_lobby",
        security(("bearer" = [])), params(("id" = String, Path, description = "Lobby id")),
        responses((status = 200, body = LobbyInfo),
            (status = 404, body = Problem, content_type = "application/problem+json")))]
    pub async fn get_one(l: State<Lobbies>, id: Path<String>) -> Response {
        lobbies::get_one(l, id).await
    }

    #[utoipa::path(patch, path = "/lobbies/{id}", tag = "lobbies", operation_id = "patch_lobby",
        security(("bearer" = [])), params(("id" = String, Path, description = "Lobby id")),
        request_body = LobbyPatch,
        responses((status = 200, body = LobbyInfo),
            (status = 409, description = "Started", body = Problem, content_type = "application/problem+json")))]
    pub async fn patch(
        l: State<Lobbies>,
        s: State<Store>,
        id: Path<String>,
        b: Result<Json<LobbyPatch>, JsonRejection>,
    ) -> Response {
        match b {
            Ok(p) => lobbies::patch(l, s, id, p).await,
            Err(e) => bad_body(e),
        }
    }

    #[utoipa::path(delete, path = "/lobbies/{id}", tag = "lobbies", operation_id = "delete_lobby",
        security(("bearer" = [])), params(("id" = String, Path, description = "Lobby id")),
        responses((status = 204, description = "Closed (its match stopped)")))]
    pub async fn delete(l: State<Lobbies>, id: Path<String>) -> Response {
        lobbies::delete(l, id).await
    }

    #[utoipa::path(post, path = "/lobbies/{id}/slots", tag = "lobbies", operation_id = "set_lobby_slots",
        security(("bearer" = [])), params(("id" = String, Path, description = "Lobby id")),
        request_body = SlotsBody,
        responses((status = 200, body = LobbyInfo)))]
    pub async fn slots(
        l: State<Lobbies>,
        s: State<Store>,
        id: Path<String>,
        b: Result<Json<SlotsBody>, JsonRejection>,
    ) -> Response {
        match b {
            Ok(x) => lobbies::slots(l, s, id, x).await,
            Err(e) => bad_body(e),
        }
    }

    #[utoipa::path(post, path = "/lobbies/{id}/join", tag = "lobbies", operation_id = "join_lobby",
        security(("bearer" = [])), params(("id" = String, Path, description = "Lobby id")),
        request_body = JoinBody,
        responses((status = 200, body = Ticket),
            (status = 409, description = "Full", body = Problem, content_type = "application/problem+json")))]
    pub async fn join(
        l: State<Lobbies>,
        id: Path<String>,
        b: Result<Json<JoinBody>, JsonRejection>,
    ) -> Response {
        match b {
            Ok(x) => lobbies::join(l, id, x).await,
            Err(e) => bad_body(e),
        }
    }

    #[utoipa::path(post, path = "/lobbies/{id}/start", tag = "lobbies", operation_id = "start_lobby",
        security(("bearer" = [])), params(("id" = String, Path, description = "Lobby id")),
        responses((status = 202, description = "Started; `matchId` is the lobby id"),
            (status = 409, description = "Players missing, or started", body = Problem, content_type = "application/problem+json")))]
    pub async fn start(l: State<Lobbies>, s: State<Store>, id: Path<String>) -> Response {
        lobbies::start(l, s, id).await
    }

    #[utoipa::path(get, path = "/matches/{id}", tag = "matches", operation_id = "get_match",
        security(("bearer" = [])), params(("id" = String, Path, description = "Match (lobby) id")),
        responses((status = 200, body = MatchStatus)))]
    pub async fn status(l: State<Lobbies>, id: Path<String>) -> Response {
        lobbies::match_status(l, id).await
    }

    #[utoipa::path(get, path = "/matches/{id}/events", tag = "matches", operation_id = "match_events",
        security(("bearer" = [])), params(("id" = String, Path, description = "Match (lobby) id")),
        responses((status = 200, description = "Server-sent events: one `{tick, event}` JSON per SimEvent", content_type = "text/event-stream")))]
    pub async fn events(l: State<Lobbies>, id: Path<String>) -> Response {
        lobbies::events(l, id).await
    }

    #[utoipa::path(post, path = "/matches/{id}/chat", tag = "matches", operation_id = "match_chat",
        security(("bearer" = [])), params(("id" = String, Path, description = "Match (lobby) id")),
        request_body = lobbies::ChatBody,
        responses((status = 202, description = "Sent; it shows in every player's chat and the event stream")))]
    pub async fn chat(
        l: State<Lobbies>,
        id: Path<String>,
        b: Result<Json<lobbies::ChatBody>, JsonRejection>,
    ) -> Response {
        match b {
            Ok(x) => lobbies::chat(l, id, x).await,
            Err(e) => bad_body(e),
        }
    }
}

struct BearerAuth;

impl utoipa::Modify for BearerAuth {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "bearer",
            SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
        );
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Terraform Tactics",
        description = "Content, maps, schemes, lobbies and replays (CLAUDE.md §13). Errors are \
                       RFC 9457 problem+json. Mutating requests accept an Idempotency-Key."
    ),
    paths(
        health, version, catalog,
        weapons::list, weapons::get_one, weapons::create, weapons::replace, weapons::delete, weapons::validate, weapons::schema,
        vehicles::list, vehicles::get_one, vehicles::create, vehicles::replace, vehicles::delete, vehicles::validate, vehicles::schema,
        effects::list, effects::get_one, effects::create, effects::replace, effects::delete, effects::validate, effects::schema,
        modifiers::list, modifiers::get_one, modifiers::create, modifiers::replace, modifiers::delete, modifiers::validate, modifiers::schema,
        leaders::list, leaders::get_one, leaders::create, leaders::replace, leaders::delete, leaders::validate, leaders::schema,
        salvage::list, salvage::get_one, salvage::create, salvage::replace, salvage::delete, salvage::validate, salvage::schema,
        recipes::list, recipes::get_one, recipes::create, recipes::replace, recipes::delete, recipes::validate, recipes::schema,
        themes::list, themes::get_one, themes::create, themes::replace, themes::delete, themes::validate, themes::schema,
        schemes::list,
        schemes::get_one,
        schemes::create,
        schemes::replace,
        schemes::delete,
        schemes::validate, schemes::schema,
        teams::list, teams::get_one, teams::create, teams::replace, teams::delete, teams::validate, teams::schema,
        map_api::types,
        map_api::themes,
        map_api::generate,
        map_api::validate,
        map_api::get_map,
        map_api::preview,
        map_api::mask,
        map_api::import,
        replay_api::list,
        replay_api::get_one,
        replay_api::download,
        replay_api::verify,
        lobby_api::list,
        lobby_api::create,
        lobby_api::get_one,
        lobby_api::patch,
        lobby_api::delete,
        lobby_api::slots,
        lobby_api::join,
        lobby_api::start,
        lobby_api::status,
        lobby_api::events,
        lobby_api::chat,
    ),
    components(schemas(Health, Version, Problem, content::Item, content::Source,
        content::ValidationReport, content::Catalog,
        maps::MapType,
        maps::MapTheme,
        maps::MapInfo,
        maps::MapVerdict,
        replays::ReplayInfo,
        replays::ReplayMismatch,
        replays::VerifyResult,
        crate::lobby::LobbyConfig,
        crate::lobby::Slot,
        crate::lobby::MatchStatus,
        crate::lobby::TeamStatus,
        lobbies::LobbyInfo,
        lobbies::LobbyPatch,
        lobbies::SlotsBody,
        lobbies::JoinBody,
        lobbies::Ticket,
        lobbies::ChatBody
    )),
    modifiers(&BearerAuth),
    tags(
        (name = "meta", description = "Service health and versions"),
        (name = "content", description = "Everything loaded"),
        (name = "weapons", description = "Weapons (§7): session-scoped unless ?persist=true"),
        (name = "vehicles", description = "Vehicle kinds (§9.2)"),
        (name = "effects", description = "Environmental events (§8.2)"),
        (name = "modifiers", description = "Match modifiers (#532)"),
        (name = "leaders", description = "Leader cards (#715)"),
        (name = "salvage", description = "Crafting materials (ADR 0005)"),
        (name = "recipes", description = "Crafting recipes (ADR 0005)"),
        (name = "themes", description = "Themes (§6.4)"),
        (name = "schemes", description = "Schemes (§14): presets and session-scoped ones"),
        (name = "teams", description = "Teams and their worm names (presentation)"),
        (name = "maps", description = "Map generation, previews and imports (§6)"),
        (name = "replays", description = "Saved replays and determinism checks (§15)"),
        (name = "lobbies", description = "Lobbies: set up, join and start matches the server runs (§12.5)"),
        (name = "matches", description = "Running matches: live summary and event stream"),
    )
)]
struct ApiDoc;

/// The OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    ApiDoc::openapi()
}

/// The OpenAPI document as pretty JSON with a trailing newline (`docs/openapi.json`).
pub fn openapi_json() -> String {
    let mut s = openapi()
        .to_pretty_json()
        .unwrap_or_else(|e| format!("{{\"error\": \"{e}\"}}"));
    s.push('\n');
    s
}

fn unauthorized(detail: &str) -> Response {
    let mut r = Problem::new(
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        "Unauthorized",
        Some(detail.into()),
    )
    .into_response();
    r.headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    r
}

/// Constant-time byte comparison (the token must not leak through timing).
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn auth(State(s): State<AppState>, req: Request, next: Next) -> Response {
    let local = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_some_and(|c| c.0.ip().is_loopback());
    if s.cfg.insecure_local && local {
        return next.run(req).await;
    }
    let given = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    match given {
        Some(t) if same(t.as_bytes(), s.cfg.token.as_bytes()) => next.run(req).await,
        Some(_) => unauthorized("wrong bearer token"),
        None => unauthorized("send Authorization: Bearer <token> (printed by the host)"),
    }
}

/// FNV-1a 64 of a request body (to notice a key reused for a different request).
fn digest(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &x| {
        (h ^ x as u64).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

async fn idempotency(State(s): State<AppState>, req: Request, next: Next) -> Response {
    let mutating = matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    );
    let key = req
        .headers()
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let (true, Some(key)) = (mutating, key) else {
        return next.run(req).await;
    };
    let (parts, body) = req.into_parts();
    let Ok(bytes) = to_bytes(body, MAX_BODY).await else {
        return Problem::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload-too-large",
            "Payload too large",
            Some(format!("bodies are limited to {MAX_BODY} bytes")),
        )
        .into_response();
    };
    let id = (parts.method.to_string(), parts.uri.path().to_owned(), key);
    let d = digest(&bytes);
    let hit = s.idem.lock().ok().and_then(|c| c.map.get(&id).cloned());
    if let Some(c) = hit {
        if c.body_digest != d {
            return Problem::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "idempotency-key-reused",
                "Idempotency key reused",
                Some("this key was already used with a different request body".into()),
            )
            .into_response();
        }
        let mut r = (c.status, c.body).into_response();
        if let Some(ct) = c.content_type {
            r.headers_mut().insert(header::CONTENT_TYPE, ct);
        }
        r.headers_mut()
            .insert("idempotent-replayed", HeaderValue::from_static("true"));
        return r;
    }
    let resp = next
        .run(Request::from_parts(parts, Body::from(bytes)))
        .await;
    let (rparts, rbody) = resp.into_parts();
    let Ok(rbytes) = to_bytes(rbody, MAX_BODY).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    // Only settled outcomes are replayed; a server error may succeed on retry.
    if !rparts.status.is_server_error() {
        if let Ok(mut c) = s.idem.lock() {
            if c.order.len() >= IDEMPOTENCY_CAPACITY {
                if let Some(old) = c.order.pop_front() {
                    c.map.remove(&old);
                }
            }
            c.order.push_back(id.clone());
            c.map.insert(
                id,
                Cached {
                    body_digest: d,
                    status: rparts.status,
                    content_type: rparts.headers.get(header::CONTENT_TYPE).cloned(),
                    body: rbytes.clone(),
                },
            );
        }
    }
    Response::from_parts(rparts, Body::from(rbytes))
}

async fn not_found(req: Request) -> Problem {
    Problem::new(
        StatusCode::NOT_FOUND,
        "not-found",
        "Not found",
        Some(format!(
            "no route for {} {}",
            req.method(),
            req.uri().path()
        )),
    )
}

/// The service with `protected` routes added behind auth and idempotency (endpoint issues
/// add theirs here). Public: `/health`, `/openapi.json`, `/docs`.
pub fn router_with(cfg: ApiConfig, protected: Router<()>) -> Router {
    let bind = cfg.lobby_bind;
    let state = AppState {
        cfg: Arc::new(cfg),
        idem: Arc::new(Mutex::new(IdempotencyCache::default())),
        maps: Arc::new(Mutex::new(maps::MapCache::default())),
        lobbies: lobbies::Lobbies::new(bind),
    };
    let api = Router::new()
        .route("/version", get(version))
        .route("/catalog", get(catalog))
        .route("/weapons", get(weapons::list).post(weapons::create))
        .route("/weapons/validate", post(weapons::validate))
        .route(
            "/weapons/{id}",
            get(weapons::get_one)
                .put(weapons::replace)
                .delete(weapons::delete),
        )
        .route("/vehicles", get(vehicles::list).post(vehicles::create))
        .route("/vehicles/validate", post(vehicles::validate))
        .route(
            "/vehicles/{id}",
            get(vehicles::get_one)
                .put(vehicles::replace)
                .delete(vehicles::delete),
        )
        .route("/modifiers", get(modifiers::list).post(modifiers::create))
        .route("/modifiers/validate", post(modifiers::validate))
        .route(
            "/modifiers/{id}",
            get(modifiers::get_one)
                .put(modifiers::replace)
                .delete(modifiers::delete),
        )
        .route("/modifiers/schema", get(modifiers::schema))
        .route("/leaders", get(leaders::list).post(leaders::create))
        .route("/leaders/validate", post(leaders::validate))
        .route(
            "/leaders/{id}",
            get(leaders::get_one)
                .put(leaders::replace)
                .delete(leaders::delete),
        )
        .route("/leaders/schema", get(leaders::schema))
        .route("/salvage", get(salvage::list).post(salvage::create))
        .route("/salvage/validate", post(salvage::validate))
        .route(
            "/salvage/{id}",
            get(salvage::get_one)
                .put(salvage::replace)
                .delete(salvage::delete),
        )
        .route("/salvage/schema", get(salvage::schema))
        .route("/recipes", get(recipes::list).post(recipes::create))
        .route("/recipes/validate", post(recipes::validate))
        .route(
            "/recipes/{id}",
            get(recipes::get_one)
                .put(recipes::replace)
                .delete(recipes::delete),
        )
        .route("/recipes/schema", get(recipes::schema))
        .route("/effects", get(effects::list).post(effects::create))
        .route("/effects/validate", post(effects::validate))
        .route(
            "/effects/{id}",
            get(effects::get_one)
                .put(effects::replace)
                .delete(effects::delete),
        )
        .route("/themes", get(themes::list).post(themes::create))
        .route("/themes/validate", post(themes::validate))
        .route(
            "/themes/{id}",
            get(themes::get_one)
                .put(themes::replace)
                .delete(themes::delete),
        )
        .route("/schemes", get(schemes::list).post(schemes::create))
        .route("/schemes/validate", post(schemes::validate))
        .route(
            "/schemes/{id}",
            get(schemes::get_one)
                .put(schemes::replace)
                .delete(schemes::delete),
        )
        .route("/weapons/schema", get(weapons::schema))
        .route("/vehicles/schema", get(vehicles::schema))
        .route("/effects/schema", get(effects::schema))
        .route("/schemes/schema", get(schemes::schema))
        .route("/themes/schema", get(themes::schema))
        .route("/teams/schema", get(teams::schema))
        .route("/teams", get(teams::list).post(teams::create))
        .route("/teams/validate", post(teams::validate))
        .route(
            "/teams/{id}",
            get(teams::get_one)
                .put(teams::replace)
                .delete(teams::delete),
        )
        .route("/lobbies", get(lobby_api::list).post(lobby_api::create))
        .route(
            "/lobbies/{id}",
            get(lobby_api::get_one)
                .patch(lobby_api::patch)
                .delete(lobby_api::delete),
        )
        .route("/lobbies/{id}/slots", post(lobby_api::slots))
        .route("/lobbies/{id}/join", post(lobby_api::join))
        .route("/lobbies/{id}/start", post(lobby_api::start))
        .route("/matches/{id}", get(lobby_api::status))
        .route("/matches/{id}/events", get(lobby_api::events))
        .route("/matches/{id}/chat", post(lobby_api::chat))
        .route("/replays", get(replay_api::list))
        .route("/replays/verify", post(replay_api::verify))
        .route("/replays/{id}", get(replay_api::get_one))
        .route("/replays/{id}/download", get(replay_api::download))
        .route("/maps/types", get(map_api::types))
        .route("/maps/themes", get(map_api::themes))
        .route("/maps/generate", post(map_api::generate))
        .route("/maps/validate", post(map_api::validate))
        .route("/maps/import", post(map_api::import))
        .route("/maps/{id}", get(map_api::get_map))
        .route("/maps/{id}/preview.png", get(map_api::preview))
        .route("/maps/{id}/mask.png", get(map_api::mask))
        .with_state(state.clone())
        .merge(protected)
        .layer(middleware::from_fn_with_state(state.clone(), idempotency))
        .layer(middleware::from_fn_with_state(state, auth));
    Router::new()
        .route("/health", get(health))
        .merge(SwaggerUi::new("/docs").url("/openapi.json", openapi()))
        .merge(api)
        .fallback(not_found)
}

/// The service (§13.2 so far: `/health`, `/version`).
pub fn router(cfg: ApiConfig) -> Router {
    router_with(cfg, Router::new())
}

/// Serve on `addr` until the process ends.
pub async fn serve(addr: SocketAddr, cfg: ApiConfig) -> std::io::Result<()> {
    serve_listener(tokio::net::TcpListener::bind(addr).await?, cfg).await
}

/// Serve on a bound listener (e.g. port 0 in tests) until the process ends.
pub async fn serve_listener(
    listener: tokio::net::TcpListener,
    cfg: ApiConfig,
) -> std::io::Result<()> {
    axum::serve(
        listener,
        router(cfg).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn store() -> content::Store {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        Arc::new(std::sync::RwLock::new(
            content::ContentStore::load(&root).expect("content"),
        ))
    }

    fn cfg(insecure_local: bool) -> ApiConfig {
        ApiConfig {
            token: "secret".into(),
            insecure_local,
            store: store(),
            replays: None,
            lobby_bind: std::net::Ipv4Addr::LOCALHOST.into(),
        }
    }

    async fn call(
        app: &Router,
        req: axum::http::Request<Body>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let r = app.clone().oneshot(req).await.expect("infallible");
        let (p, b) = r.into_parts();
        (
            p.status,
            p.headers,
            b.collect().await.expect("body").to_bytes().to_vec(),
        )
    }

    fn get_req(path: &str, token: Option<&str>) -> axum::http::Request<Body> {
        let mut b = axum::http::Request::get(path);
        if let Some(t) = token {
            b = b.header("authorization", format!("Bearer {t}"));
        }
        b.body(Body::empty()).expect("req")
    }

    #[tokio::test]
    async fn health_is_public_and_version_needs_the_token() {
        let app = router(cfg(false));
        let (s, _, b) = call(&app, get_req("/health", None)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b, br#"{"status":"ok"}"#);
        for token in [None, Some("nope")] {
            let (s, h, b) = call(&app, get_req("/version", token)).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED);
            assert_eq!(h[header::CONTENT_TYPE], "application/problem+json");
            assert_eq!(h[header::WWW_AUTHENTICATE], "Bearer");
            let p: Problem = serde_json::from_slice(&b).expect("problem");
            assert_eq!(
                (p.kind.as_str(), p.status),
                (problem_type("unauthorized").as_str(), 401)
            );
        }
        let (s, _, b) = call(&app, get_req("/version", Some("secret"))).await;
        assert_eq!(s, StatusCode::OK);
        let v: Version = serde_json::from_slice(&b).expect("version");
        let loaded = tt_content::load::workspace_content();
        assert_eq!(
            v.content_hash,
            format!("{:032x}", loaded.hash),
            "the game's own hash"
        );
        assert_eq!(v.sim_version, tt_proto::SIM_VERSION);
        assert!(
            String::from_utf8_lossy(&b).contains("\"simVersion\""),
            "camelCase"
        );
    }

    #[tokio::test]
    async fn insecure_local_lets_loopback_in_only_when_enabled() {
        let local = |mut r: axum::http::Request<Body>, ip: &str| {
            r.extensions_mut()
                .insert(ConnectInfo::<SocketAddr>(ip.parse().expect("addr")));
            r
        };
        let open = router(cfg(true));
        let (s, _, _) = call(&open, local(get_req("/version", None), "127.0.0.1:5000")).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _, _) = call(&open, local(get_req("/version", None), "203.0.113.9:5000")).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "not loopback");
        let shut = router(cfg(false));
        let (s, _, _) = call(&shut, local(get_req("/version", None), "127.0.0.1:5000")).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "off by default");
    }

    #[tokio::test]
    async fn unknown_routes_are_problems() {
        let (s, h, b) = call(&router(cfg(false)), get_req("/nope", None)).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_eq!(h[header::CONTENT_TYPE], "application/problem+json");
        let p: Problem = serde_json::from_slice(&b).expect("problem");
        assert_eq!(p.kind, problem_type("not-found"));
    }

    #[tokio::test]
    async fn idempotency_keys_replay_and_reject_a_changed_body() {
        let hits = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let h2 = hits.clone();
        let echo = Router::new().route(
            "/things",
            post(move |body: Bytes| {
                let n = h2.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                async move {
                    (
                        StatusCode::CREATED,
                        format!("{n}:{}", String::from_utf8_lossy(&body)),
                    )
                }
            }),
        );
        let app = router_with(cfg(false), echo);
        let post_req = |key: Option<&str>, body: &'static str| {
            let mut b =
                axum::http::Request::post("/things").header("authorization", "Bearer secret");
            if let Some(k) = key {
                b = b.header("idempotency-key", k);
            }
            b.body(Body::from(body)).expect("req")
        };
        let (s, h, b) = call(&app, post_req(Some("k1"), "a")).await;
        assert_eq!((s, b.as_slice()), (StatusCode::CREATED, b"1:a".as_slice()));
        assert!(h.get("idempotent-replayed").is_none());
        let (s, h, b) = call(&app, post_req(Some("k1"), "a")).await;
        assert_eq!(
            (s, b.as_slice()),
            (StatusCode::CREATED, b"1:a".as_slice()),
            "replayed"
        );
        assert_eq!(h["idempotent-replayed"], "true");
        let (s, _, _) = call(&app, post_req(Some("k1"), "b")).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        let (_, _, b) = call(&app, post_req(None, "a")).await;
        assert_eq!(b, b"2:a", "no key: not cached");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn pagination_pages_and_counts() {
        let items: Vec<u32> = (0..120).collect();
        let (h, page) = paginate(
            items.clone(),
            Pagination {
                page: Some(2),
                per_page: Some(50),
            },
        );
        assert_eq!(h["x-total-count"], "120");
        assert_eq!(page, (50..100).collect::<Vec<_>>());
        let (_, last) = paginate(
            items.clone(),
            Pagination {
                page: Some(3),
                per_page: None,
            },
        );
        assert_eq!(last.len(), 20);
        let (_, none) = paginate(
            items.clone(),
            Pagination {
                page: Some(9),
                per_page: Some(500),
            },
        );
        assert!(
            none.is_empty(),
            "per_page is capped at 200, page 9 is past the end"
        );
        let (_, first) = paginate(
            items,
            Pagination {
                page: Some(0),
                per_page: Some(0),
            },
        );
        assert_eq!(first, [0], "page 0 means 1, per_page at least 1");
    }

    #[test]
    fn the_spec_documents_auth_and_problems() {
        let json = openapi_json();
        for want in [
            "\"/health\"",
            "\"/version\"",
            "\"Problem\"",
            "\"bearer\"",
            "\"openapi\": \"3.1",
        ] {
            assert!(json.contains(want), "{want} missing");
        }
    }

    #[test]
    fn tokens_are_random_hex() {
        let (a, b) = (generate_token().expect("a"), generate_token().expect("b"));
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }
}
