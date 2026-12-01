//! `cargo xtask web`: the browser build as a static site (#374).
//!
//! 1. `cargo xtask assets` for every style, since the build embeds them (`tt-app/build.rs`).
//! 2. `tt-app` for `wasm32-unknown-unknown` in the `web` profile.
//! 3. `wasm-bindgen --target web`, at the version `Cargo.lock` pins, then `wasm-opt -Oz` if
//!    it is installed.
//! 4. `web/index.html` and `web/ai-worker.js` (#377) beside the output, in `target/web/` (every URL relative, so a
//!    sub-path such as GitHub Pages' `/<repo>/` works).
//! 5. The gzip and brotli sizes of the `.wasm`, failing over `web/budget.ron`.
//!
//! `--serve [ADDR]` then serves the site (default `127.0.0.1:8000`). `--smoke` loads it in
//! headless Chromium (if installed, on SwiftShader) three times: the menu, then 5 s of an
//! AI match on WebGPU and on WebGL2. Then two browsers play each other over WebRTC (#401),
//! swapping their codes through the server's mailbox (`/__smoke/put/<key>?<value>`,
//! `/__smoke/get/<key>`). The page reports `/__smoke/ok`, or
//! `/__smoke/error?<message>`, and a run fails on an error or after 90 s without a report. `--skip-build` reuses
//! the last build (for `--serve` and `--smoke`).

use anyhow::{bail, Context, Result};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const STYLES: [&str; 3] = ["pixel8", "vector", "flat"];

pub fn run(root: &Path, args: &[String]) -> Result<()> {
    crate::strict_args(
        "web",
        args,
        &["--out"],
        &["--serve", "--smoke", "--skip-build"],
    )?;
    let out = crate::flag(args, "--out").map_or_else(|| root.join("target/web"), PathBuf::from);
    let has = |f: &str| args.iter().any(|a| a == f);
    // `--serve` may take an address (it's a switch to strict_args, so check by hand).
    let serve_addr = args
        .iter()
        .position(|a| a == "--serve")
        .map(|i| match args.get(i + 1) {
            Some(v) if !v.starts_with("--") => v.clone(),
            _ => "127.0.0.1:8000".to_string(),
        });
    if !has("--skip-build") {
        build(root, &out)?;
    } else if !out.join("tt_bg.wasm").is_file() {
        bail!("web: --skip-build, but {} has no build", out.display());
    }
    // The page is copied every time, so `--skip-build` picks up edits to it.
    std::fs::copy(root.join("web/index.html"), out.join("index.html"))?;
    std::fs::copy(root.join("web/ai-worker.js"), out.join("ai-worker.js"))?;
    sizes(root, &out)?;
    if has("--smoke") {
        smoke(root, &out)?;
    }
    if let Some(addr) = serve_addr {
        println!(
            "web: serving {} on http://{addr}/ (Ctrl-C stops)",
            out.display()
        );
        let listener =
            std::net::TcpListener::bind(&addr).with_context(|| format!("binding {addr}"))?;
        serve_on(&out, listener, None)?;
    }
    Ok(())
}

fn build(root: &Path, out: &Path) -> Result<()> {
    // The embedded atlases: classic plus every style with its own art.
    crate::assets::run(root, &[])?;
    for s in STYLES {
        crate::assets::run(root, &["--style".into(), s.into()])?;
    }
    let cargo = env!("CARGO");
    crate::run(
        cargo,
        &[
            "build",
            "-p",
            "tt-app",
            "--target",
            "wasm32-unknown-unknown",
            "--profile",
            "web",
        ],
    )?;
    let wasm = root.join("target/wasm32-unknown-unknown/web/terraform-tactics.wasm");

    let want = locked_version(root, "wasm-bindgen")?;
    let have = Command::new("wasm-bindgen")
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.split_whitespace().nth(1).map(str::to_owned));
    match have {
        Some(v) if v == want => {}
        Some(v) => bail!(
            "web: wasm-bindgen {v} is installed, but Cargo.lock pins {want}: \
             cargo install wasm-bindgen-cli --version {want} --locked"
        ),
        None => bail!(
            "web: wasm-bindgen isn't installed: cargo install wasm-bindgen-cli --version {want} --locked"
        ),
    }
    if out.exists() {
        std::fs::remove_dir_all(out).with_context(|| format!("clearing {}", out.display()))?;
    }
    std::fs::create_dir_all(out)?;
    crate::run(
        "wasm-bindgen",
        &[
            "--target",
            "web",
            "--no-typescript",
            "--out-name",
            "tt",
            "--out-dir",
            &out.to_string_lossy(),
            &wasm.to_string_lossy(),
        ],
    )?;
    let bg = out.join("tt_bg.wasm");
    if Command::new("wasm-opt").arg("--version").output().is_ok() {
        let tmp = out.join("tt_bg.opt.wasm");
        crate::run(
            "wasm-opt",
            &[
                "-Oz",
                "--enable-bulk-memory",
                "--enable-nontrapping-float-to-int",
                "--enable-sign-ext",
                "--enable-mutable-globals",
                "--enable-reference-types",
                "--enable-multivalue",
                &bg.to_string_lossy(),
                "-o",
                &tmp.to_string_lossy(),
            ],
        )?;
        std::fs::rename(&tmp, &bg)?;
    } else {
        println!("web: wasm-opt not found; skipping it (install binaryen for a smaller .wasm)");
    }
    println!("web: built {}", out.display());
    Ok(())
}

/// The version of `name` in `Cargo.lock`.
fn locked_version(root: &Path, name: &str) -> Result<String> {
    let path = root.join("Cargo.lock");
    let lock = std::fs::read_to_string(&path).with_context(|| format!("{}", path.display()))?;
    lock_entry_version(&lock, name).with_context(|| format!("{name} isn't in {}", path.display()))
}

/// The `version` of package `name` in lockfile text. Line by line, so CRLF checkouts and
/// extra whitespace don't matter.
fn lock_entry_version(lock: &str, name: &str) -> Option<String> {
    let want = format!("name = \"{name}\"");
    let mut lines = lock.lines().map(str::trim);
    while let Some(l) = lines.next() {
        if l == want {
            return lines
                .next()?
                .strip_prefix("version = \"")?
                .strip_suffix('"')
                .map(str::to_owned);
        }
    }
    None
}

/// Print the download sizes and enforce `web/budget.ron`.
fn sizes(root: &Path, out: &Path) -> Result<()> {
    let wasm = std::fs::read(out.join("tt_bg.wasm"))?;
    let gz = {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        e.write_all(&wasm)?;
        e.finish()?.len()
    };
    let br = Command::new("brotli")
        .args(["-c", "-q", "11"])
        .arg(out.join("tt_bg.wasm"))
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| o.stdout.len());
    let mb = |b: usize| b as f64 / 1_048_576.0;
    println!(
        "web: tt_bg.wasm {:.2} MiB, gzip {:.2} MiB{}",
        mb(wasm.len()),
        mb(gz),
        br.map(|b| format!(", brotli {:.2} MiB", mb(b)))
            .unwrap_or_default()
    );
    let budget: std::collections::BTreeMap<String, u64> =
        ron::from_str(&std::fs::read_to_string(root.join("web/budget.ron"))?)
            .context("web/budget.ron")?;
    let limit = *budget
        .get("wasm_gzip_bytes")
        .context("web/budget.ron: no wasm_gzip_bytes")?;
    if gz as u64 > limit {
        bail!(
            "web: tt_bg.wasm is {gz} bytes gzipped, over the {limit}-byte budget in web/budget.ron"
        );
    }
    Ok(())
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript",
        Some("wasm") => "application/wasm",
        Some("png") => "image/png",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    }
}

/// A minimal static file server (GET only, files under `dir`). Requests under `/__smoke/`
/// go to `smoke` instead (the path and query).
fn serve_on(
    dir: &Path,
    listener: std::net::TcpListener,
    smoke: Option<std::sync::mpsc::Sender<String>>,
) -> Result<()> {
    let mailbox = std::sync::Mutex::new(std::collections::BTreeMap::<String, String>::new());
    for stream in listener.incoming() {
        let Ok(mut s) = stream else { continue };
        let mut buf = [0u8; 4096];
        let n = s.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let target = req
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("/");
        if let (Some(rest), Some(tx)) = (target.strip_prefix("/__smoke/"), &smoke) {
            // The two-browser test's mailbox (#401): `put/<key>?<value>`, `get/<key>`.
            if let Some(put) = rest.strip_prefix("put/") {
                let (key, value) = put.split_once('?').unwrap_or((put, ""));
                if let Ok(mut m) = mailbox.lock() {
                    m.insert(key.to_string(), percent_decode(value));
                }
            } else if let Some(key) = rest.strip_prefix("get/") {
                let value = mailbox.lock().ok().and_then(|m| m.get(key).cloned());
                let _ = match value {
                    Some(v) => write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n{v}",
                        v.len()
                    ),
                    None => write!(
                        s,
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    ),
                };
                continue;
            } else {
                let _ = tx.send(rest.to_string());
            }
            let _ = write!(
                s,
                "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            continue;
        }
        let path = target.split(['?', '#']).next().unwrap_or("/");
        let rel = path.trim_start_matches('/');
        let rel = if rel.is_empty() { "index.html" } else { rel };
        let file = dir.join(rel);
        let ok = !rel.split('/').any(|c| c == "..") && file.is_file();
        let _ = if ok {
            let body = std::fs::read(&file).unwrap_or_default();
            write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
                content_type(&file),
                body.len()
            )
            .and_then(|_| s.write_all(&body))
        } else {
            write!(
                s,
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
        };
    }
    Ok(())
}

/// Load the site in headless Chromium (SwiftShader) and require it to work: the menu on
/// the default backend, and a few seconds of an AI match on WebGPU and on WebGL2 (#376).
fn smoke(root: &Path, out: &Path) -> Result<()> {
    let Some(browser) = [
        "chromium",
        "chromium-browser",
        "google-chrome",
        "google-chrome-stable",
    ]
    .into_iter()
    .find(|b| Command::new(b).arg("--version").output().is_ok()) else {
        println!("web: smoke test skipped (no Chromium or Chrome found)");
        return Ok(());
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}/", listener.local_addr()?);
    let dir = out.to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || serve_on(&dir, listener, Some(tx)));
    for (what, page) in [
        ("menu", "#smoke"),
        ("WebGPU match", "?ai=2&size=small#smoke-match"),
        ("WebGL2 match", "?webgl&ai=2&size=small#smoke-match"),
    ] {
        let mut b = Browser::open(browser, &format!("{base}{page}"), "one")?;
        let got = rx.recv_timeout(std::time::Duration::from_secs(90));
        b.close();
        verdict(got.ok().as_deref()).with_context(|| format!("smoke: {what}"))?;
        println!("web: smoke: {what} ok");
    }
    // Two browsers, one hosting the other over WebRTC with no server between them (#401).
    // They swap codes through the server's mailbox, and both must report a match that
    // keeps stepping with no desync.
    let what = "two browsers over WebRTC";
    let mut host = Browser::open(
        browser,
        &format!("{base}?webgl&host-browser&remote=1&ai=1&size=small#smoke-rtc-host"),
        "host",
    )?;
    let mut join = Browser::open(browser, &format!("{base}?webgl#smoke-rtc-join"), "join")?;
    let result = two_oks(&rx);
    host.close();
    join.close();
    let oks = result.with_context(|| format!("smoke: {what}"))?;
    println!("web: smoke: {what} ok ({})", oks.join(", "));
    // Two browsers joining a native dedicated host over WebTransport (#399).
    let what = "two browsers joining a native host over WebTransport";
    crate::run(env!("CARGO"), &["build", "-q", "-p", "tt-server"])?;
    let server = root.join("target/debug/tt-server");
    let mut host = Command::new(&server)
        .args(["--listen", "127.0.0.1:0", "--teams", "2", "--size", "small"])
        .current_dir(root)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("running {}", server.display()))?;
    // Read its output on a thread that keeps draining it: a closed pipe would make the
    // server's next print fail.
    let (code_tx, code_rx) = std::sync::mpsc::channel();
    if let Some(out) = host.stdout.take() {
        std::thread::spawn(move || {
            for l in std::io::BufRead::lines(std::io::BufReader::new(out)).map_while(|l| l.ok()) {
                if let Some((_, c)) = l.split_once("browsers join with: ") {
                    let _ = code_tx.send(c.trim().to_string());
                }
            }
        });
    }
    let code = code_rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .ok();
    let Some(code) = code else {
        let _ = host.kill();
        bail!("smoke: {what}: tt-server printed no browser code");
    };
    let page = format!(
        "{base}?webgl&ai=1&join={}#smoke-wt",
        code.replace('#', "%23")
    );
    let mut a = Browser::open(browser, &page, "wt-a")?;
    let mut b = Browser::open(browser, &page, "wt-b")?;
    let result = two_oks(&rx);
    a.close();
    b.close();
    let _ = host.kill();
    let _ = host.wait();
    let oks = result.with_context(|| format!("smoke: {what}"))?;
    println!("web: smoke: {what} ok ({})", oks.join(", "));
    Ok(())
}

/// Wait for two pages to report success (150 s at most); the first failure fails.
fn two_oks(rx: &std::sync::mpsc::Receiver<String>) -> Result<Vec<String>> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(150);
    let mut oks = Vec::new();
    while oks.len() < 2 {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let got = rx.recv_timeout(left).ok();
        verdict(got.as_deref())?;
        oks.push(percent_decode(
            got.as_deref()
                .and_then(|r| r.split_once('?'))
                .map_or("", |r| r.1),
        ));
    }
    Ok(oks)
}

/// A headless Chromium on SwiftShader, with its own profile.
struct Browser {
    child: std::process::Child,
    profile: PathBuf,
}

impl Browser {
    fn open(browser: &str, url: &str, name: &str) -> Result<Browser> {
        let profile =
            std::env::temp_dir().join(format!("tt-web-smoke-{}-{name}", std::process::id()));
        let child = Command::new(browser)
            .args([
                "--headless=new",
                "--no-first-run",
                "--no-default-browser-check",
                "--enable-unsafe-webgpu",
                "--enable-unsafe-swiftshader",
                "--enable-features=Vulkan,WebGPU",
                // Plain LAN addresses in WebRTC candidates: two headless browsers can't
                // resolve each other's mDNS names (#401).
                "--disable-features=WebRtcHideLocalIpsWithMdns",
                "--use-vulkan=swiftshader",
                "--use-webgpu-adapter=swiftshader",
                "--use-angle=swiftshader",
                "--window-size=800,600",
            ])
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg(url)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .with_context(|| format!("running {browser}"))?;
        Ok(Browser { child, profile })
    }

    fn close(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}

/// Judge the page's report (`None`: it never sent one).
fn verdict(report: Option<&str>) -> Result<()> {
    match report {
        Some(r) if r == "ok" || r.starts_with("ok?") => Ok(()),
        Some(r) => {
            let msg = r.split_once('?').map_or("", |(_, m)| m);
            bail!(
                "web smoke: the page reported an error: {}",
                percent_decode(msg)
            )
        }
        None => bail!("web smoke: no report from the page within 90 s"),
    }
}

/// Decode `%xx` escapes (from `encodeURIComponent`).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_smoke_verdict_reads_the_report() {
        assert!(verdict(Some("ok?")).is_ok());
        assert!(verdict(None).is_err());
        let e = verdict(Some("error?panic%3A%20boom%20%E2%9C%93")).unwrap_err();
        assert!(e.to_string().ends_with("panic: boom ✓"), "{e}");
    }

    #[test]
    fn lockfile_versions_read_with_any_line_endings() {
        let lf = "[[package]]\nname = \"wasm-bindgen-futures\"\nversion = \"0.4.1\"\n\n[[package]]\nname = \"wasm-bindgen\"\nversion = \"0.2.130\"\n";
        assert_eq!(
            lock_entry_version(lf, "wasm-bindgen").as_deref(),
            Some("0.2.130")
        );
        let crlf = lf.replace('\n', "\r\n");
        assert_eq!(
            lock_entry_version(&crlf, "wasm-bindgen").as_deref(),
            Some("0.2.130")
        );
        assert_eq!(lock_entry_version(lf, "nope"), None);
    }

    #[test]
    fn wasm_bindgen_is_in_the_lock_file() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let v = locked_version(&root, "wasm-bindgen").expect("locked");
        assert!(v.starts_with("0.2."), "{v}");
    }
}
