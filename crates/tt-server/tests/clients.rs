//! #62: the generated clients (clients/ts, clients/python) against a live server.
//! Skipped when `python3` or `node` isn't installed.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, RwLock};
use tt_server::api::content::ContentStore;
use tt_server::api::{serve_listener, ApiConfig};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

async fn start() -> String {
    let store = Arc::new(RwLock::new(
        ContentStore::load(&repo().join("content")).expect("content"),
    ));
    let cfg = ApiConfig {
        token: "tok".into(),
        insecure_local: false,
        store,
        replays: None,
        lobby_bind: std::net::Ipv4Addr::LOCALHOST.into(),
    };
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = l.local_addr().expect("addr");
    tokio::spawn(serve_listener(l, cfg));
    format!("http://{addr}")
}

fn have(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn run(cmd: &mut Command) {
    let out = cmd.output().expect("spawn");
    assert!(
        out.status.success(),
        "client script failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn python_client_round_trip() {
    if !have("python3") {
        eprintln!("skipped: no python3");
        return;
    }
    let url = start().await;
    let replay = repo().join("tests/replays/weapon-bazooka.ttrp");
    let script = format!(
        r#"
import sys
sys.path.insert(0, {clients:?})
from terraform_tactics import Client, ApiError
c = Client({url:?}, "tok")
assert c.health()["status"] == "ok"
v = c.version()
assert len(v["contentHash"]) == 32, v
page = c.list_weapons(per_page=2, category="Projectile")
assert len(page) == 2 and all(w["def"]["category"] == "Projectile" for w in page), page
# Verify before registering anything: new content changes the hash a replay must match.
r = c.verify_replay(open({replay:?}, "rb").read())
assert r["ok"], r
b = c.get_weapons("bazooka")["def"]
try:
    c.get_weapons("nope")
    raise SystemExit("expected a 404")
except ApiError as e:
    assert e.status == 404 and e.problem["type"].endswith("/not-found"), e.problem
b["id"] = "py_launcher"
made = c.create_weapons(b, idempotency_key="k1")
again = c.create_weapons(b, idempotency_key="k1")  # replayed, not a 409
assert made == again and made["source"] == "api", (made, again)
r = c.verify_replay(open({replay:?}, "rb").read())
assert not r["ok"] and "content hash" in r["error"], r
assert any(t["id"] == "imported" for t in c.map_types())
try:
    Client({url:?}).version()
    raise SystemExit("expected a 401")
except ApiError as e:
    assert e.status == 401
print("ok")
"#,
        clients = repo().join("clients/python").display().to_string(),
        replay = replay.display().to_string(),
    );
    tokio::task::spawn_blocking(move || run(Command::new("python3").args(["-I", "-c", &script])))
        .await
        .expect("join");
}

#[tokio::test(flavor = "multi_thread")]
async fn typescript_client_round_trip() {
    if !have("node") {
        eprintln!("skipped: no node");
        return;
    }
    let url = start().await;
    let module = repo().join("clients/ts/terraform_tactics.ts");
    let script = format!(
        r#"
const {{ Client, ApiError }} = await import({module:?});
const assert = (c, m) => {{ if (!c) throw new Error(m); }};
const c = new Client({url:?}, "tok");
assert((await c.health()).status === "ok", "health");
const v = await c.version();
assert(v.contentHash.length === 32, "version");
const page = await c.listWeapons({{ per_page: 3 }});
assert(page.length === 3, "page");
const tank = await c.getVehicles("tank");
assert(tank.def.id === "tank", "tank");
try {{
  await c.getThemes("nope");
  throw new Error("expected 404");
}} catch (e) {{
  assert(e instanceof ApiError && e.status === 404, "404: " + e);
}}
const bz = (await c.getWeapons("bazooka")).def;
bz.id = "ts_launcher";
const made = await c.createWeapons(bz, {{}}, "k2");
assert(made.source === "api", "created");
const report = await c.validateWeapons({{ ...bz, id: "bad", usesPerTurn: 0 }});
assert(report.ok === false && report.errors.length > 0, "validate");
console.log("ok");
"#,
        module = module.display().to_string(),
    );
    tokio::task::spawn_blocking(move || {
        run(Command::new("node").args([
            "--experimental-strip-types",
            "--input-type=module",
            "-e",
            &script,
        ]))
    })
    .await
    .expect("join");
}
