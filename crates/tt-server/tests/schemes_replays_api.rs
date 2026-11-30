//! #61: scheme and replay endpoints, through the router.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tower::ServiceExt;
use tt_server::api::content::ContentStore;
use tt_server::api::{router, ApiConfig};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("tt-api-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("mkdir");
    d
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("mkdir");
    for e in std::fs::read_dir(from).expect("read_dir") {
        let e = e.expect("entry");
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            copy_dir(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).expect("copy");
        }
    }
}

fn app(content: &Path, replays: Option<PathBuf>) -> (axum::Router, tt_server::api::content::Store) {
    let store = Arc::new(RwLock::new(ContentStore::load(content).expect("content")));
    let app = router(ApiConfig {
        token: "t".into(),
        insecure_local: false,
        store: store.clone(),
        replays,
        lobby_bind: std::net::Ipv4Addr::LOCALHOST.into(),
    });
    (app, store)
}

async fn send(
    app: &axum::Router,
    req: Request<Body>,
) -> (StatusCode, Vec<u8>, axum::http::HeaderMap) {
    let r = app.clone().oneshot(req).await.expect("infallible");
    let (p, b) = r.into_parts();
    (
        p.status,
        b.collect().await.expect("body").to_bytes().to_vec(),
        p.headers,
    )
}

fn get(uri: &str) -> Request<Body> {
    Request::get(uri)
        .header("authorization", "Bearer t")
        .body(Body::empty())
        .expect("req")
}

fn post(uri: &str, ct: &str, body: Vec<u8>) -> Request<Body> {
    Request::post(uri)
        .header("authorization", "Bearer t")
        .header("content-type", ct)
        .body(Body::from(body))
        .expect("req")
}

fn json_of(b: &[u8]) -> Value {
    serde_json::from_slice(b).expect("json")
}

#[tokio::test]
async fn schemes_list_register_validate_and_persist() {
    let dir = scratch("schemes");
    copy_dir(&repo().join("content"), &dir);
    let (app, store) = app(&dir, None);
    let (s, b, _) = send(&app, get("/schemes?per_page=200")).await;
    assert_eq!(s, StatusCode::OK);
    let list = json_of(&b);
    assert!(list
        .as_array()
        .expect("array")
        .iter()
        .any(|x| x["id"] == "pro"));
    let (s, b, _) = send(&app, get("/schemes/intermediate")).await;
    assert_eq!(s, StatusCode::OK);
    let mut def = json_of(&b)["def"].clone();
    def["id"] = json!("quick_fire");
    def["name"] = json!("Quick Fire");
    def["match"]["turnTimeS"] = json!(15.0);
    def["weapons"] = json!({ "bazooka": { "damageScale": 1.5 } });
    def["vehicles"]["overrides"] = json!({ "tank": { "health": 220.0 } });
    let (s, b, _) = send(
        &app,
        post(
            "/schemes?persist=true",
            "application/json",
            def.to_string().into_bytes(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    // Persisted RON (with implicit_some) loads back to the same content.
    let (loaded, _) = tt_content::load::load_dir(&dir).expect("loads in-game");
    assert_eq!(loaded.hash, store.read().expect("lock").content().hash);
    assert!(
        loaded.for_preset("quick_fire").is_ok(),
        "playable as a preset"
    );
    // Invalid: a crate rate over 1, and an environment weight on an unknown event.
    let mut bad = def.clone();
    bad["id"] = json!("broken");
    bad["crates"]["rate"] = json!(2.0);
    bad["environment"]["weights"] = json!({ "no_such_event": 1.0 });
    let (s, b, _) = send(
        &app,
        post(
            "/schemes/validate",
            "application/json",
            bad.to_string().into_bytes(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let r = json_of(&b);
    assert_eq!(r["ok"], false);
    let paths: Vec<String> = r["errors"]
        .as_array()
        .expect("errors")
        .iter()
        .map(|e| e["path"].as_str().unwrap_or("").to_owned())
        .collect();
    assert!(paths.iter().any(|p| p.contains("crates.rate")), "{paths:?}");
    assert!(
        paths.iter().any(|p| p.contains("no_such_event")),
        "{paths:?}"
    );
    let (s, _, _) = send(
        &app,
        post("/schemes", "application/json", bad.to_string().into_bytes()),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn replays_list_filter_download_and_verify() {
    let dir = scratch("replays");
    for f in ["weapon-bazooka.ttrp", "hotseat-match-3p.ttrp"] {
        std::fs::copy(repo().join("tests/replays").join(f), dir.join(f)).expect("copy");
    }
    std::fs::write(dir.join("notes.txt"), "not a replay").expect("write");
    let (app, _) = app(&repo().join("content"), Some(dir.clone()));
    let (s, b, h) = send(&app, get("/replays")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h["x-total-count"], "2");
    let list = json_of(&b);
    let three = list
        .as_array()
        .expect("array")
        .iter()
        .find(|r| r["id"] == "hotseat-match-3p")
        .expect("listed")
        .clone();
    assert_eq!(three["players"].as_array().expect("players").len(), 3);
    let name = three["players"][2].as_str().expect("name").to_owned();
    let (_, b, _) = send(
        &app,
        get(&format!("/replays?player={}", name.replace(' ', "%20"))),
    )
    .await;
    assert!(json_of(&b)
        .as_array()
        .expect("array")
        .iter()
        .all(|r| r["id"] == "hotseat-match-3p"));
    let (s, b, _) = send(&app, get("/replays/weapon-bazooka")).await;
    assert_eq!(
        (s, json_of(&b)["ticks"].as_u64().is_some()),
        (StatusCode::OK, true)
    );
    let (s, bytes, h) = send(&app, get("/replays/weapon-bazooka/download")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h["content-type"], "application/octet-stream");
    assert_eq!(
        bytes,
        std::fs::read(dir.join("weapon-bazooka.ttrp")).expect("read")
    );
    for bad in ["../../etc/passwd", "..", "nope"] {
        let (s, _, _) = send(&app, get(&format!("/replays/{}", bad.replace('/', "%2F")))).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{bad}");
    }
    // Verify: the shipped fixture is deterministic under this build; junk is reported.
    let (s, b, _) = send(
        &app,
        post("/replays/verify", "application/octet-stream", bytes),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v = json_of(&b);
    assert_eq!(v["ok"], true, "{v}");
    assert!(v["compared"].as_u64().expect("n") > 10);
    let (_, b, _) = send(
        &app,
        post(
            "/replays/verify",
            "application/octet-stream",
            b"TTRPnope".to_vec(),
        ),
    )
    .await;
    let v = json_of(&b);
    assert_eq!(v["ok"], false);
    assert!(v["error"].is_string());
    let _ = std::fs::remove_dir_all(&dir);
}
