//! #59: content endpoints. Contract tests through the router: what a client sees.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tower::ServiceExt;
use tt_server::api::content::ContentStore;
use tt_server::api::{router, ApiConfig};

fn repo_content() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content")
}

/// A private copy of the content directory (persist tests write into it).
fn scratch_content(name: &str) -> PathBuf {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).expect("mkdir");
        for e in std::fs::read_dir(from).expect("read_dir") {
            let e = e.expect("entry");
            let (src, dst) = (e.path(), to.join(e.file_name()));
            if src.is_dir() {
                copy(&src, &dst);
            } else {
                std::fs::copy(&src, &dst).expect("copy");
            }
        }
    }
    let dir = std::env::temp_dir().join(format!("tt-content-api-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy(&repo_content(), &dir);
    dir
}

struct Api {
    app: axum::Router,
    store: tt_server::api::content::Store,
}

impl Api {
    fn new(root: &Path) -> Api {
        let store = Arc::new(RwLock::new(ContentStore::load(root).expect("content")));
        let app = router(ApiConfig {
            token: "t".into(),
            insecure_local: false,
            store: store.clone(),
            replays: None,
            lobby_bind: std::net::Ipv4Addr::LOCALHOST.into(),
        });
        Api { app, store }
    }

    async fn send(
        &self,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value, axum::http::HeaderMap) {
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
        let r = self
            .app
            .clone()
            .oneshot(b.body(body).expect("req"))
            .await
            .expect("infallible");
        let (p, body) = r.into_parts();
        let bytes = body.collect().await.expect("body").to_bytes();
        let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (p.status, v, p.headers)
    }

    fn hash(&self) -> u128 {
        self.store.read().expect("lock").content().hash
    }
}

/// A valid new weapon: the shipped bazooka under another id.
async fn new_weapon(api: &Api, id: &str) -> Value {
    let (s, v, _) = api.send("GET", "/weapons/bazooka", None).await;
    assert_eq!(s, StatusCode::OK);
    let mut def = v["def"].clone();
    def["id"] = json!(id);
    def["name"] = json!("Test Launcher");
    def
}

#[tokio::test]
async fn list_filter_page_and_get() {
    let api = Api::new(&repo_content());
    let (s, v, h) = api.send("GET", "/weapons?per_page=5", None).await;
    assert_eq!(s, StatusCode::OK);
    let total: usize = h["x-total-count"].to_str().expect("h").parse().expect("n");
    assert!(total > 60, "{total}");
    assert_eq!(v.as_array().expect("array").len(), 5);
    assert_eq!(v[0]["source"], "content");
    let (_, air, _) = api
        .send("GET", "/weapons?category=Air&per_page=200", None)
        .await;
    let air = air.as_array().expect("array");
    assert!(!air.is_empty() && air.iter().all(|w| w["def"]["category"] == "Air"));
    let (_, tagged, _) = api
        .send("GET", "/weapons?tag=VehicleOnly&per_page=200", None)
        .await;
    assert!(tagged
        .as_array()
        .expect("array")
        .iter()
        .any(|w| w["id"] == "tank_cannon"));
    let (s, v, _) = api.send("GET", "/vehicles/tank", None).await;
    assert_eq!((s, v["def"]["id"].clone()), (StatusCode::OK, json!("tank")));
    let (s, v, h) = api.send("GET", "/themes/nope", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(h["content-type"], "application/problem+json");
    assert!(v["type"].as_str().expect("type").ends_with("/not-found"));
    let (s, v, _) = api.send("GET", "/effects?per_page=200", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(v
        .as_array()
        .expect("array")
        .iter()
        .any(|e| e["id"] == "earthquake"));
}

#[tokio::test]
async fn register_replace_and_delete_a_weapon() {
    let api = Api::new(&repo_content());
    let h0 = api.hash();
    let def = new_weapon(&api, "test_launcher").await;
    let (s, v, _) = api.send("POST", "/weapons", Some(def.clone())).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(
        (v["id"].clone(), v["source"].clone()),
        (json!("test_launcher"), json!("api"))
    );
    assert_ne!(api.hash(), h0, "new content, new hash");
    let (_, cat, _) = api.send("GET", "/catalog", None).await;
    assert!(cat["items"]["weapon/test_launcher"].is_string());
    assert!(
        cat["items"]["vehicle/tank"].is_string(),
        "vehicles are in the manifest"
    );
    assert_eq!(cat["contentHash"], format!("{:032x}", api.hash()));
    // Again: it exists.
    let (s, v, _) = api.send("POST", "/weapons", Some(def.clone())).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["type"].as_str().expect("t").ends_with("/already-exists"));
    // PUT replaces; a path/body id mismatch is refused.
    let mut changed = def.clone();
    changed["name"] = json!("Renamed");
    let (s, v, _) = api
        .send("PUT", "/weapons/test_launcher", Some(changed.clone()))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["def"]["name"], "Renamed");
    let (s, _, _) = api.send("PUT", "/weapons/other", Some(changed)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // DELETE: API items only.
    let (s, _, _) = api.send("DELETE", "/weapons/test_launcher", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(api.hash(), h0, "back to the shipped content");
    let (s, v, _) = api.send("DELETE", "/weapons/bazooka", None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["type"].as_str().expect("t").ends_with("/read-only"));
}

#[tokio::test]
async fn invalid_content_is_422_with_the_report_and_changes_nothing() {
    let api = Api::new(&repo_content());
    let h0 = api.hash();
    let mut def = new_weapon(&api, "bad_launcher").await;
    def["usesPerTurn"] = json!(0);
    let (s, v, h) = api.send("POST", "/weapons", Some(def.clone())).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(h["content-type"], "application/problem+json");
    assert_eq!(v["report"]["ok"], false);
    assert!(!v["report"]["errors"].as_array().expect("errors").is_empty());
    assert_eq!(api.hash(), h0);
    // The same verdict from /validate, which never registers.
    let (s, r, _) = api.send("POST", "/weapons/validate", Some(def)).await;
    assert_eq!((s, r["ok"].clone()), (StatusCode::OK, json!(false)));
    let good = new_weapon(&api, "fine_launcher").await;
    let (_, r, _) = api.send("POST", "/weapons/validate", Some(good)).await;
    assert_eq!(r["ok"], true);
    let (s, _, _) = api.send("GET", "/weapons/fine_launcher", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "validate doesn't register");
    // Cross-references are checked by the full rebuild: a vehicle with an unknown weapon.
    let (_, tank, _) = api.send("GET", "/vehicles/tank", None).await;
    let mut v2 = tank["def"].clone();
    v2["id"] = json!("tank2");
    v2["weapons"] = json!(["no_such_gun"]);
    let (s, v, _) = api.send("POST", "/vehicles", Some(v2)).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    // Not JSON at all: a problem too.
    let r = api
        .app
        .clone()
        .oneshot(
            Request::post("/weapons")
                .header("authorization", "Bearer t")
                .header("content-type", "application/json")
                .body(Body::from("{nope"))
                .expect("req"),
        )
        .await
        .expect("ok");
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_eq!(r.headers()["content-type"], "application/problem+json");
}

#[tokio::test]
async fn changes_are_refused_while_a_match_is_live() {
    let api = Api::new(&repo_content());
    api.store.read().expect("lock").begin_match();
    let def = new_weapon(&api, "late_launcher").await;
    let (s, v, _) = api.send("POST", "/weapons", Some(def.clone())).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["type"]
        .as_str()
        .expect("t")
        .ends_with("/match-in-progress"));
    let (s, _, _) = api.send("GET", "/weapons/bazooka", None).await;
    assert_eq!(s, StatusCode::OK, "reads still work");
    api.store.read().expect("lock").end_match();
    let (s, _, _) = api.send("POST", "/weapons", Some(def)).await;
    assert_eq!(s, StatusCode::CREATED);
}

#[tokio::test]
async fn persisted_content_loads_back_identically() {
    let dir = scratch_content("persist");
    let api = Api::new(&dir);
    let def = new_weapon(&api, "saved_launcher").await;
    let (s, v, _) = api.send("POST", "/weapons?persist=true", Some(def)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(v["source"], "content");
    assert!(dir.join("weapons/saved_launcher.ron").is_file());
    // The game's loader reads the directory to the same content.
    let (loaded, _) = tt_content::load::load_dir(&dir).expect("loads in-game");
    assert_eq!(loaded.hash, api.hash());
    assert!(loaded.weapons.id_of("saved_launcher").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn schemas_and_teams() {
    let dir = scratch_content("teams");
    let api = Api::new(&dir);
    for kind in [
        "weapons", "vehicles", "effects", "themes", "schemes", "teams",
    ] {
        let (s, v, _) = api.send("GET", &format!("/{kind}/schema"), None).await;
        assert_eq!(s, StatusCode::OK, "{kind}");
        assert_eq!(
            v["$schema"], "https://json-schema.org/draft/2020-12/schema",
            "{kind}"
        );
        assert!(v["properties"]["id"].is_object(), "{kind}: {v}");
    }
    let (_, v, _) = api.send("GET", "/teams/pirate", None).await;
    assert_eq!(v["def"]["moleNames"].as_array().expect("names").len(), 8);
    // Too few names: refused with the validator's report.
    let short = json!({ "id": "samurai", "name": "Samurai", "moleNames": ["Kage", "Ryu"] });
    let (s, v, _) = api.send("POST", "/teams", Some(short)).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    // A full team persists beside its (future) speech bank and loads back.
    let names: Vec<String> = (1..=8).map(|i| format!("Samurai {i}")).collect();
    let team = json!({ "id": "samurai", "name": "Samurai", "moleNames": names });
    let h0 = api.hash();
    let (s, v, _) = api.send("POST", "/teams?persist=true", Some(team)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert!(dir.join("teams/samurai/team.ron").is_file());
    let loaded = tt_content::load::read_teams(&dir).expect("teams");
    assert!(loaded
        .iter()
        .any(|t| t.id == "samurai" && t.mole_names.len() == 8));
    assert_eq!(
        api.hash(),
        h0,
        "teams are presentation: the content hash doesn't move"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
