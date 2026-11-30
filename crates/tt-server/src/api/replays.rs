//! Replay endpoints (§13.2, #61): a directory of `.ttrp` files (the game auto-saves to
//! `~/.terraform-tactics/replays/`, §15), and verification of any replay against the
//! served content (`tt_replay::verify`, the determinism harness).
//!
//! A replay's id is its file stem; ids are `[A-Za-z0-9_.-]`, so a request can't leave the
//! directory. `POST /replays/verify` takes the raw file as the body.

use super::content::Store;
use super::{paginate, Pagination, Problem};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::UNIX_EPOCH;
use utoipa::{IntoParams, ToSchema};

/// Where replays are listed from (`None`: the service has no replay directory).
#[derive(Clone, Debug, Default)]
pub struct ReplayDir(pub Option<PathBuf>);

/// A replay's metadata.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplayInfo {
    /// File stem.
    pub id: String,
    /// File size, bytes.
    pub bytes: u64,
    /// Last modified, Unix seconds.
    pub modified: u64,
    /// Players' display names.
    pub players: Vec<String>,
    /// Match seed.
    pub seed: u64,
    /// `SIM_VERSION` it was recorded with (verifiable only on the same).
    pub sim_version: u32,
    /// Scheme id, if the match had one.
    pub scheme: Option<String>,
    /// Map type, if the match had a generated map.
    pub map_type: Option<String>,
    /// Ticks recorded.
    pub ticks: u64,
}

/// `GET /replays` filters and paging.
#[derive(Clone, Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ReplayQuery {
    /// Only replays with a player of this name.
    pub player: Option<String>,
    /// Only replays modified at or after this Unix time, seconds.
    pub since: Option<u64>,
    /// Page number, from 1.
    pub page: Option<u32>,
    /// Items per page, 1 to 200.
    pub per_page: Option<u32>,
}

/// One checksum that disagreed.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplayMismatch {
    /// World tick.
    pub tick: u64,
    /// Recorded checksum, 32 hex digits.
    pub expected: String,
    /// Re-simulated checksum, 32 hex digits.
    pub actual: String,
}

/// `POST /replays/verify`'s report.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VerifyResult {
    /// Every checksum matched (deterministic under this build and content).
    pub ok: bool,
    /// Why it couldn't be verified at all (another sim version or content, a bad file).
    pub error: Option<String>,
    /// Ticks re-simulated.
    pub ticks: u64,
    /// Checksums compared.
    pub compared: usize,
    /// Disagreements, earliest first (at most 16).
    pub mismatches: Vec<ReplayMismatch>,
}

fn problem(status: StatusCode, class: &str, title: &str, detail: String) -> Response {
    Problem::new(status, class, title, Some(detail)).into_response()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn info_of(path: &std::path::Path) -> Option<ReplayInfo> {
    let meta = std::fs::metadata(path).ok()?;
    let r = tt_replay::read(std::fs::File::open(path).ok()?).ok()?;
    let h = &r.header;
    Some(ReplayInfo {
        id: path.file_stem()?.to_string_lossy().into_owned(),
        bytes: meta.len(),
        modified: meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs()),
        players: h.players.iter().map(|p| p.name.clone()).collect(),
        seed: h.seed,
        sim_version: h.sim_version,
        scheme: h.scheme.as_ref().map(|s| s.id.clone()),
        map_type: h.map_params.as_ref().map(|m| m.map_type.0.clone()),
        ticks: r.final_tick,
    })
}

fn path_of(dir: &ReplayDir, id: &str) -> Result<PathBuf, Problem> {
    let Some(d) = &dir.0 else {
        return Err(Problem::new(
            StatusCode::NOT_FOUND,
            "no-replay-dir",
            "No replay directory",
            Some("this service has no replay directory".into()),
        ));
    };
    let p = d.join(format!("{id}.ttrp"));
    if !valid_id(id) || !p.is_file() {
        return Err(Problem::new(
            StatusCode::NOT_FOUND,
            "not-found",
            "Not found",
            Some(format!("no replay {id:?}")),
        ));
    }
    Ok(p)
}

/// `GET /replays`.
pub async fn list(State(dir): State<ReplayDir>, Query(q): Query<ReplayQuery>) -> Response {
    let Some(d) = dir.0.clone() else {
        return Json(Vec::<ReplayInfo>::new()).into_response();
    };
    let found = tokio::task::spawn_blocking(move || {
        let mut out: Vec<ReplayInfo> = std::fs::read_dir(&d)
            .map(|rd| {
                rd.filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "ttrp"))
                    .filter_map(|p| info_of(&p))
                    .collect()
            })
            .unwrap_or_default();
        // Newest first, then by id.
        out.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.id.cmp(&b.id)));
        out
    })
    .await
    .unwrap_or_default();
    let filtered: Vec<ReplayInfo> = found
        .into_iter()
        .filter(|r| q.player.as_ref().is_none_or(|p| r.players.contains(p)))
        .filter(|r| q.since.is_none_or(|s| r.modified >= s))
        .collect();
    let (headers, page) = paginate(
        filtered,
        Pagination {
            page: q.page,
            per_page: q.per_page,
        },
    );
    (headers, Json(page)).into_response()
}

/// `GET /replays/{id}`.
pub async fn get_one(State(dir): State<ReplayDir>, Path(id): Path<String>) -> Response {
    match path_of(&dir, &id).map(|p| info_of(&p)) {
        Ok(Some(i)) => Json(i).into_response(),
        Ok(None) => problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad-replay",
            "Unreadable replay",
            format!("{id:?} isn't a replay this build can read"),
        ),
        Err(p) => p.into_response(),
    }
}

/// `GET /replays/{id}/download`.
pub async fn download(State(dir): State<ReplayDir>, Path(id): Path<String>) -> Response {
    let p = match path_of(&dir, &id) {
        Ok(p) => p,
        Err(p) => return p.into_response(),
    };
    match std::fs::read(&p) {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{id}.ttrp\""),
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "Internal error",
            e.to_string(),
        ),
    }
}

/// `POST /replays/verify`: re-simulate the uploaded replay against the served content.
pub async fn verify(State(store): State<Store>, body: Bytes) -> Response {
    let content = match store.read() {
        Ok(s) => s.content().clone(),
        Err(_) => {
            return problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "Internal error",
                "content store lock poisoned".into(),
            )
        }
    };
    let out = tokio::task::spawn_blocking(move || {
        let replay = tt_replay::read(std::io::Cursor::new(&body[..]))
            .map_err(|e| format!("not a readable replay: {e}"))?;
        tt_replay::verify(&replay, &content).map_err(|e| e.to_string())
    })
    .await;
    let result = match out {
        Ok(Ok(r)) => VerifyResult {
            ok: r.ok && r.saturations == 0,
            error: (r.saturations > 0)
                .then(|| format!("{} fixed-point saturations", r.saturations)),
            ticks: r.ticks,
            compared: r.compared,
            mismatches: r
                .mismatches
                .iter()
                .map(|m| ReplayMismatch {
                    tick: m.tick,
                    expected: format!("{:032x}", m.expected),
                    actual: format!("{:032x}", m.actual),
                })
                .collect(),
        },
        Ok(Err(e)) => VerifyResult {
            ok: false,
            error: Some(e),
            ticks: 0,
            compared: 0,
            mismatches: Vec::new(),
        },
        Err(e) => {
            return problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "Internal error",
                e.to_string(),
            )
        }
    };
    Json(result).into_response()
}
