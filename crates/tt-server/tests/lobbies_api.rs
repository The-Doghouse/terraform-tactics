//! #281: lobbies and matches through the router.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tower::ServiceExt;
use tt_server::api::content::ContentStore;
use tt_server::api::{router, ApiConfig};

fn app() -> axum::Router {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    router(ApiConfig {
        token: "t".into(),
        insecure_local: false,
        store: Arc::new(RwLock::new(ContentStore::load(&root).expect("content"))),
        replays: None,
        lobby_bind: std::net::Ipv4Addr::LOCALHOST.into(),
    })
}

async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", "Bearer t");
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let r = app
        .clone()
        .oneshot(b.body(body).expect("req"))
        .await
        .expect("ok");
    let (p, body) = r.into_parts();
    let bytes = body.collect().await.expect("body").to_bytes();
    (
        p.status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn lobby_lifecycle_and_a_live_match() {
    let app = app();
    let (s, _) = send(
        &app,
        "POST",
        "/lobbies",
        Some(json!({ "name": "x", "slots": [{ "kind": "ai", "level": 2 }] })),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "one slot");
    let (s, v) = send(
        &app,
        "POST",
        "/lobbies",
        Some(json!({
            "name": "Test", "seed": 5, "fast": true,
            "slots": [{ "kind": "human" }, { "kind": "ai", "level": 2 }],
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let id = v["lobbyId"].as_str().expect("id").to_owned();
    assert!(v["joinCode"].as_str().expect("code").contains('#'));
    let (_, list) = send(&app, "GET", "/lobbies?has_space=true", None).await;
    assert!(list
        .as_array()
        .expect("list")
        .iter()
        .any(|l| l["lobbyId"] == id.as_str()));
    let (s, v) = send(
        &app,
        "PATCH",
        &format!("/lobbies/{id}"),
        Some(json!({ "seed": 9, "scheme": "pro" })),
    )
    .await;
    assert_eq!((s, v["config"]["seed"].clone()), (StatusCode::OK, json!(9)));
    let (s, _) = send(
        &app,
        "PATCH",
        &format!("/lobbies/{id}"),
        Some(json!({ "scheme": "nope" })),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let (s, t) = send(
        &app,
        "POST",
        &format!("/lobbies/{id}/join"),
        Some(json!({ "playerName": "Ada" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(t["joinCode"].as_str().expect("code").contains('#'));
    let (s, _) = send(
        &app,
        "POST",
        &format!("/lobbies/{id}/join"),
        Some(json!({ "playerName": "Bo" })),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "full");
    // Nobody connected over QUIC: the start waits for the human.
    let (s, v) = send(&app, "POST", &format!("/lobbies/{id}/start"), None).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let (s, _) = send(&app, "GET", &format!("/matches/{id}"), None).await;
    assert_eq!(s, StatusCode::CONFLICT, "not started");
    // All AI: it starts and plays.
    let (s, _) = send(
        &app,
        "POST",
        &format!("/lobbies/{id}/slots"),
        Some(json!({ "slots": [
        { "kind": "ai", "level": 2 }, { "kind": "ai", "level": 2 }
    ] })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, v) = send(&app, "POST", &format!("/lobbies/{id}/start"), None).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    assert_eq!(v["matchId"], id.as_str());
    // The event stream delivers SimEvents.
    let r = app
        .clone()
        .oneshot(
            Request::get(format!("/matches/{id}/events"))
                .header("authorization", "Bearer t")
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("ok");
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    let mut body = r.into_body();
    let mut seen = String::new();
    let t0 = Instant::now();
    while !seen.contains("data:") && t0.elapsed() < Duration::from_secs(20) {
        if let Ok(Some(Ok(f))) = tokio::time::timeout(Duration::from_secs(5), body.frame()).await {
            if let Ok(d) = f.into_data() {
                seen.push_str(&String::from_utf8_lossy(&d));
            }
        }
    }
    assert!(
        seen.contains("data:") && seen.contains("\"tick\""),
        "{seen}"
    );
    // Content is frozen while it runs (§13.3).
    let (_, bz) = send(&app, "GET", "/weapons/bazooka", None).await;
    let mut def = bz["def"].clone();
    def["id"] = json!("late_gun");
    let (s, v) = send(&app, "POST", "/weapons", Some(def)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let t0 = Instant::now();
    let mut status = Value::Null;
    while t0.elapsed() < Duration::from_secs(30) {
        let (_, v) = send(&app, "GET", &format!("/matches/{id}"), None).await;
        status = v;
        if status["tick"].as_u64().unwrap_or(0) > 600 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(status["tick"].as_u64().unwrap_or(0) > 600, "{status}");
    assert_eq!(status["teams"].as_array().expect("teams").len(), 2);
    let (s, _) = send(&app, "DELETE", &format!("/lobbies/{id}"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = send(&app, "GET", &format!("/lobbies/{id}"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}
