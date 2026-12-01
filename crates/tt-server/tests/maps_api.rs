//! #60: map endpoints, through the router.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, RwLock};
use tower::ServiceExt;
use tt_fixed::Fx;
use tt_proto::{MapParams, MapSize, MapTypeId, ParamValue, ThemeId};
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

async fn send(app: &axum::Router, req: Request<Body>) -> (StatusCode, String, Vec<u8>) {
    let r = app.clone().oneshot(req).await.expect("infallible");
    let (p, b) = r.into_parts();
    let ct = p
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    (
        p.status,
        ct,
        b.collect().await.expect("body").to_bytes().to_vec(),
    )
}

fn get(uri: &str) -> Request<Body> {
    Request::get(uri)
        .header("authorization", "Bearer t")
        .body(Body::empty())
        .expect("req")
}

fn post_json(uri: &str, v: &impl serde::Serialize) -> Request<Body> {
    Request::post(uri)
        .header("authorization", "Bearer t")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(v).expect("json")))
        .expect("req")
}

fn params(map_type: &str, seed: u64) -> MapParams {
    MapParams {
        map_type: MapTypeId(map_type.into()),
        theme: ThemeId("arctic".into()),
        size: MapSize::Small,
        seed,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: Fx::ZERO,
        bridges: 0,
        custom: Default::default(),
    }
}

fn png_dims(bytes: &[u8]) -> (u32, u32) {
    let r = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .expect("a PNG");
    (r.info().width, r.info().height)
}

#[tokio::test]
async fn types_and_themes() {
    let app = app();
    let (s, _, b) = send(&app, get("/maps/types")).await;
    assert_eq!(s, StatusCode::OK);
    let v: Value = serde_json::from_slice(&b).expect("json");
    let types = v.as_array().expect("array");
    assert!(types.iter().any(|t| t["id"] == "classic_hills"));
    let imported = types
        .iter()
        .find(|t| t["id"] == "imported")
        .expect("imported");
    assert_eq!(imported["paramsSchema"]["params"][0]["key"], "map");
    let (_, _, b) = send(&app, get("/maps/themes")).await;
    let v: Value = serde_json::from_slice(&b).expect("json");
    assert_eq!(v.as_array().expect("array").len(), 8);
}

#[tokio::test]
async fn generate_then_fetch_metadata_preview_and_mask() {
    let app = app();
    let p = params("classic_hills", 7);
    let (s, _, b) = send(&app, post_json("/maps/generate?teams=2", &p)).await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    let info: Value = serde_json::from_slice(&b).expect("json");
    let id = info["mapId"].as_str().expect("id").to_owned();
    assert_eq!(
        (info["width"].clone(), info["height"].clone()),
        (json!(2048), json!(768))
    );
    assert!(info["spawnPoints"].as_u64().expect("n") >= 8);
    // The same request names the same map.
    let (_, _, b2) = send(&app, post_json("/maps/generate?teams=2", &p)).await;
    let again: Value = serde_json::from_slice(&b2).expect("json");
    assert_eq!(again["mapId"], info["mapId"]);
    let (s, _, b) = send(&app, get(&format!("/maps/{id}"))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&b).expect("json")["mapId"],
        json!(id)
    );
    let (s, ct, b) = send(&app, get(&format!("/maps/{id}/preview.png?width=256"))).await;
    assert_eq!((s, ct.as_str()), (StatusCode::OK, "image/png"));
    assert_eq!(png_dims(&b), (256, 96), "aspect kept");
    let (s, _, b) = send(&app, get(&format!("/maps/{id}/mask.png"))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(png_dims(&b), (2048, 768));
    let (s, ct, _) = send(&app, get("/maps/0000000000000000/preview.png")).await;
    assert_eq!(
        (s, ct.as_str()),
        (StatusCode::NOT_FOUND, "application/problem+json")
    );
}

#[tokio::test]
async fn validate_gives_the_games_verdict() {
    let app = app();
    let (s, _, b) = send(
        &app,
        post_json("/maps/validate?teams=2", &params("cavern", 3)),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: Value = serde_json::from_slice(&b).expect("json");
    assert_eq!(v["ok"], true, "{v}");
    // An imported map that doesn't exist fails; it isn't swapped for classic_hills (§6.3).
    let mut p = params("imported", 1);
    p.custom
        .insert("map".into(), ParamValue::Text("nope".into()));
    let (_, _, b) = send(&app, post_json("/maps/validate?teams=2", &p)).await;
    let v: Value = serde_json::from_slice(&b).expect("json");
    assert_eq!(v["ok"], false);
    assert!(
        v["error"]
            .as_str()
            .expect("why")
            .contains("no imported map"),
        "{v}"
    );
    let (_, _, b) = send(
        &app,
        post_json("/maps/validate", &params("no_such_type", 1)),
    )
    .await;
    let v: Value = serde_json::from_slice(&b).expect("json");
    assert_eq!(v["ok"], false);
    // Not MapParams at all.
    let (s, ct, _) = send(&app, post_json("/maps/generate", &json!({"nope": 1}))).await;
    assert_eq!(
        (s, ct.as_str()),
        (StatusCode::BAD_REQUEST, "application/problem+json")
    );
}

fn multipart(def: &Value, png: &[u8]) -> Request<Body> {
    let boundary = "XyZ";
    let mut body = Vec::new();
    body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"def\"\r\nContent-Type: application/json\r\n\r\n{def}\r\n").bytes());
    body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"mask\"; filename=\"m.png\"\r\nContent-Type: image/png\r\n\r\n").bytes());
    body.extend(png);
    body.extend(format!("\r\n--{boundary}--\r\n").bytes());
    Request::post("/maps/import")
        .header("authorization", "Bearer t")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .expect("req")
}

/// A 512 × 256 mask: sky above y = 160, soil below, with one stray pixel of `stray`.
fn mask_png(stray: [u8; 3]) -> Vec<u8> {
    let (w, h) = (512u32, 256u32);
    let mut px = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let c = if (x, y) == (3, 3) {
                stray
            } else if y >= 160 {
                [0x5a, 0x8f, 0x3c]
            } else {
                [0x87, 0xce, 0xeb]
            };
            px.extend(c);
        }
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .expect("header")
        .write_image_data(&px)
        .expect("data");
    out
}

#[tokio::test]
async fn import_a_mask_then_play_it() {
    let app = app();
    let def = json!({
        "id": "flatland", "name": "Flatland",
        "materialMapping": { "#87ceeb": "air", "#5a8f3c": "soil" },
        "waterLevel": 0.05,
    });
    let (s, _, b) = send(&app, multipart(&def, &mask_png([0x87, 0xce, 0xeb]))).await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    let mut p = params("imported", 1);
    p.custom
        .insert("map".into(), ParamValue::Text("flatland".into()));
    p.size = MapSize::Custom {
        width: 512,
        height: 256,
    };
    let (s, _, b) = send(
        &app,
        post_json("/maps/generate?teams=2&moles_per_team=2", &p),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&b));
    // An unmapped colour names the colour and the pixel.
    let (s, _, b) = send(
        &app,
        multipart(
            &json!({
                "id": "smudged", "name": "Smudged",
                "materialMapping": { "#87ceeb": "air", "#5a8f3c": "soil" },
            }),
            &mask_png([1, 2, 3]),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v: Value = serde_json::from_slice(&b).expect("json");
    assert!(v.to_string().contains("#010203 at pixel (3, 3)"), "{v}");
}
