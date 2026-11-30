//! Lobby and match endpoints (§13.2, #281) over [`crate::lobby`].
//!
//! A lobby's id is also its match's id. Lobbies are edited (`PATCH`, `/slots`) until
//! `POST /lobbies/{id}/start`; `/join` hands a player the lobby code to connect with. A
//! running match is summarised at `GET /matches/{id}` and streamed (every `SimEvent`, as
//! server-sent events) at `GET /matches/{id}/events`.

use super::content::Store;
use super::Problem;
use crate::lobby::{Lobby, LobbyConfig, MatchStatus, Slot};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
use utoipa::{IntoParams, ToSchema};

/// Lobbies by id, and where their QUIC hosts bind.
#[derive(Clone)]
pub struct Lobbies {
    map: Arc<Mutex<BTreeMap<String, Lobby>>>,
    bind: std::net::IpAddr,
}

impl Lobbies {
    /// No lobbies; QUIC hosts bind on `bind` (any port).
    pub fn new(bind: std::net::IpAddr) -> Lobbies {
        Lobbies {
            map: Arc::new(Mutex::new(BTreeMap::new())),
            bind,
        }
    }
}

/// A lobby as the API shows it.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LobbyInfo {
    /// Id (also the match id).
    pub lobby_id: String,
    /// The setup.
    pub config: LobbyConfig,
    /// Players connect with `terraform-tactics --join <joinCode>`.
    pub join_code: String,
    /// The QUIC host's address.
    pub quic_endpoint: String,
    /// Names of players who asked to join.
    pub players: Vec<String>,
    /// Human players connected so far.
    pub connected: usize,
    /// Human slots.
    pub human_slots: usize,
    /// Started.
    pub started: bool,
}

fn info(l: &Lobby) -> LobbyInfo {
    LobbyInfo {
        lobby_id: l.id.clone(),
        config: l.config.clone(),
        join_code: l.code.clone(),
        quic_endpoint: l.addr.to_string(),
        players: l.players.clone(),
        connected: l.connected(),
        human_slots: l.config.humans(),
        started: l.started(),
    }
}

/// `GET /lobbies` filters.
#[derive(Clone, Copy, Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LobbyQuery {
    /// Only lobbies not started and with a free human slot.
    pub has_space: Option<bool>,
}

/// `PATCH /lobbies/{id}`: any of these.
#[derive(Clone, Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LobbyPatch {
    /// Display name.
    pub name: Option<String>,
    /// Scheme preset id.
    pub scheme: Option<String>,
    /// Map type.
    pub map_type: Option<String>,
    /// Theme.
    pub theme: Option<String>,
    /// Size.
    pub size: Option<String>,
    /// Seed.
    pub seed: Option<u64>,
}

/// `POST /lobbies/{id}/slots`.
#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SlotsBody {
    /// One per team, replacing the current ones.
    pub slots: Vec<Slot>,
}

/// `POST /lobbies/{id}/join`.
#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct JoinBody {
    /// Display name.
    pub player_name: String,
}

/// What a joining player needs.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Ticket {
    /// Connect with `terraform-tactics --join <joinCode>`.
    pub join_code: String,
    /// Players who asked to join so far, this one included.
    pub position: usize,
}

fn problem(status: StatusCode, class: &str, title: &str, detail: String) -> Response {
    Problem::new(status, class, title, Some(detail)).into_response()
}

fn not_found(id: &str) -> Response {
    problem(
        StatusCode::NOT_FOUND,
        "not-found",
        "Not found",
        format!("no lobby {id:?}"),
    )
}

fn base(store: &Store) -> Result<Arc<tt_sim::Content>, Box<Response>> {
    store
        .read()
        .map(|s| Arc::new(s.content().clone()))
        .map_err(|_| {
            Box::new(problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "Internal error",
                "lock".into(),
            ))
        })
}

/// `GET /lobbies`.
pub async fn list(State(l): State<Lobbies>, Query(q): Query<LobbyQuery>) -> Response {
    let Ok(map) = l.map.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let out: Vec<LobbyInfo> = map
        .values()
        .map(info)
        .filter(|i| q.has_space != Some(true) || (!i.started && i.players.len() < i.human_slots))
        .collect();
    Json(out).into_response()
}

/// `POST /lobbies`.
pub async fn create(
    State(l): State<Lobbies>,
    State(store): State<Store>,
    Json(cfg): Json<LobbyConfig>,
) -> Response {
    let b = match base(&store) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    if let Err(e) = cfg.check(&b) {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid-lobby",
            "Invalid lobby",
            e,
        );
    }
    let id = match super::generate_token() {
        Ok(t) => t[..12].to_owned(),
        Err(e) => {
            return problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "Internal error",
                e.to_string(),
            )
        }
    };
    let lobby = match Lobby::open(id.clone(), cfg, std::net::SocketAddr::new(l.bind, 0)) {
        Ok(x) => x,
        Err(e) => {
            return problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "quic",
                "Couldn't open the lobby",
                e,
            )
        }
    };
    let out = info(&lobby);
    if let Ok(mut map) = l.map.lock() {
        map.insert(id, lobby);
    }
    (StatusCode::CREATED, Json(out)).into_response()
}

/// `GET /lobbies/{id}`.
pub async fn get_one(State(l): State<Lobbies>, Path(id): Path<String>) -> Response {
    match l.map.lock().ok().and_then(|m| m.get(&id).map(info)) {
        Some(i) => Json(i).into_response(),
        None => not_found(&id),
    }
}

fn edit(l: &Lobbies, store: &Store, id: &str, f: impl FnOnce(&mut LobbyConfig)) -> Response {
    let b = match base(store) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let Ok(mut map) = l.map.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Some(lobby) = map.get_mut(id) else {
        return not_found(id);
    };
    if lobby.started() {
        return problem(
            StatusCode::CONFLICT,
            "started",
            "Already started",
            "a started lobby can't change".into(),
        );
    }
    let mut cfg = lobby.config.clone();
    f(&mut cfg);
    if let Err(e) = cfg.check(&b) {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid-lobby",
            "Invalid lobby",
            e,
        );
    }
    lobby.config = cfg;
    Json(info(lobby)).into_response()
}

/// `PATCH /lobbies/{id}`.
pub async fn patch(
    State(l): State<Lobbies>,
    State(store): State<Store>,
    Path(id): Path<String>,
    Json(p): Json<LobbyPatch>,
) -> Response {
    edit(&l, &store, &id, |c| {
        if let Some(v) = p.name {
            c.name = v;
        }
        if let Some(v) = p.scheme {
            c.scheme = v;
        }
        if let Some(v) = p.map_type {
            c.map_type = v;
        }
        if let Some(v) = p.theme {
            c.theme = v;
        }
        if let Some(v) = p.size {
            c.size = v;
        }
        if let Some(v) = p.seed {
            c.seed = v;
        }
    })
}

/// `POST /lobbies/{id}/slots`.
pub async fn slots(
    State(l): State<Lobbies>,
    State(store): State<Store>,
    Path(id): Path<String>,
    Json(b): Json<SlotsBody>,
) -> Response {
    edit(&l, &store, &id, |c| c.slots = b.slots)
}

/// `POST /lobbies/{id}/join`.
pub async fn join(
    State(l): State<Lobbies>,
    Path(id): Path<String>,
    Json(b): Json<JoinBody>,
) -> Response {
    let Ok(mut map) = l.map.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Some(lobby) = map.get_mut(&id) else {
        return not_found(&id);
    };
    if lobby.started() {
        // Late joiners watch (§12.5): the code still works.
        return Json(Ticket {
            join_code: lobby.code.clone(),
            position: lobby.players.len(),
        })
        .into_response();
    }
    if lobby.players.len() >= lobby.config.humans() {
        return problem(
            StatusCode::CONFLICT,
            "full",
            "Lobby full",
            "every human slot is taken".into(),
        );
    }
    lobby.players.push(b.player_name);
    Json(Ticket {
        join_code: lobby.code.clone(),
        position: lobby.players.len(),
    })
    .into_response()
}

/// `POST /lobbies/{id}/start`.
pub async fn start(
    State(l): State<Lobbies>,
    State(store): State<Store>,
    Path(id): Path<String>,
) -> Response {
    let b = match base(&store) {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let Ok(mut map) = l.map.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Some(lobby) = map.get_mut(&id) else {
        return not_found(&id);
    };
    let s2 = store.clone();
    let on_live = move |live: bool| {
        if let Ok(s) = s2.read() {
            if live {
                s.begin_match()
            } else {
                s.end_match()
            }
        }
    };
    match lobby.start(b, on_live) {
        Ok(_) => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({ "matchId": id })),
        )
            .into_response(),
        Err(e) => problem(StatusCode::CONFLICT, "cannot-start", "Can't start", e),
    }
}

/// `DELETE /lobbies/{id}`: close it (stopping its match).
pub async fn delete(State(l): State<Lobbies>, Path(id): Path<String>) -> Response {
    let Ok(mut map) = l.map.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    match map.remove(&id) {
        Some(lobby) => {
            if let Some(f) = &lobby.feed {
                f.stop();
            }
            StatusCode::NO_CONTENT.into_response()
        }
        None => not_found(&id),
    }
}

fn feed(l: &Lobbies, id: &str) -> Result<Arc<crate::lobby::MatchFeed>, Box<Response>> {
    let map = l
        .map
        .lock()
        .map_err(|_| Box::new(StatusCode::INTERNAL_SERVER_ERROR.into_response()))?;
    let lobby = map.get(id).ok_or_else(|| Box::new(not_found(id)))?;
    lobby.feed.clone().ok_or_else(|| {
        Box::new(problem(
            StatusCode::CONFLICT,
            "not-started",
            "Not started",
            format!("lobby {id:?} hasn't started"),
        ))
    })
}

/// `POST /matches/{id}/chat`.
#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChatBody {
    /// The line (cut to 200 characters by the host).
    pub text: String,
}

/// `POST /matches/{id}/chat`: say something in the match, as the server.
pub async fn chat(
    State(l): State<Lobbies>,
    Path(id): Path<String>,
    Json(b): Json<ChatBody>,
) -> Response {
    match feed(&l, &id) {
        Ok(f) => {
            f.say(&b.text);
            StatusCode::ACCEPTED.into_response()
        }
        Err(r) => *r,
    }
}

/// `GET /matches/{id}`.
pub async fn match_status(State(l): State<Lobbies>, Path(id): Path<String>) -> Response {
    match feed(&l, &id) {
        Ok(f) => Json::<MatchStatus>(f.status()).into_response(),
        Err(r) => *r,
    }
}

/// `GET /matches/{id}/events`: server-sent events, one `SimEvent` per message (JSON
/// `{"tick":…,"event":…}`), from when you subscribe.
pub async fn events(State(l): State<Lobbies>, Path(id): Path<String>) -> Response {
    let f = match feed(&l, &id) {
        Ok(f) => f,
        Err(r) => return *r,
    };
    let stream = BroadcastStream::new(f.events.subscribe()).filter_map(|m| {
        // A lagging subscriber skips what it missed rather than failing.
        m.ok()
            .map(|j| Ok::<_, std::convert::Infallible>(Event::default().data(j)))
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}
