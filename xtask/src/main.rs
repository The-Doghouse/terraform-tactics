//! `cargo xtask <command>` — project tooling. See CLAUDE.md §0 and §2.

use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

mod assets;
mod clients;
mod duel;
mod fixtures;
mod sweep;
mod web;

/// Allowed internal dependency edges, mirroring the CLAUDE.md §2 diagram.
/// Any `tt-*` dependency not listed here is a violation.
const ALLOWED: &[(&str, &[&str])] = &[
    ("tt-fixed", &[]),
    ("tt-rng", &["tt-fixed"]),
    ("tt-proto", &["tt-fixed"]),
    ("tt-terrain", &["tt-fixed", "tt-rng", "tt-proto"]),
    (
        "tt-mapgen",
        &["tt-fixed", "tt-rng", "tt-proto", "tt-terrain"],
    ),
    ("tt-content", &["tt-fixed", "tt-proto", "tt-terrain"]),
    (
        "tt-sim",
        &[
            "tt-fixed",
            "tt-rng",
            "tt-proto",
            "tt-terrain",
            "tt-mapgen",
            "tt-content",
        ],
    ),
    (
        "tt-ai",
        &[
            "tt-fixed",
            "tt-rng",
            "tt-proto",
            "tt-terrain",
            "tt-mapgen",
            "tt-content",
            "tt-sim",
        ],
    ),
    ("tt-net", &["tt-fixed", "tt-proto", "tt-content", "tt-sim"]),
    (
        "tt-replay",
        &["tt-fixed", "tt-proto", "tt-content", "tt-sim"],
    ),
    (
        "tt-server",
        &[
            "tt-fixed",
            "tt-rng",
            "tt-proto",
            "tt-terrain",
            "tt-mapgen",
            "tt-content",
            "tt-sim",
            "tt-ai",
            "tt-net",
            "tt-replay",
        ],
    ),
    (
        "tt-render",
        &["tt-fixed", "tt-proto", "tt-terrain", "tt-content", "tt-sim"],
    ),
    (
        "tt-ui",
        &[
            "tt-fixed",
            "tt-proto",
            "tt-content",
            "tt-terrain",
            "tt-mapgen",
            "tt-sim",
            "tt-render",
        ],
    ),
    ("tt-audio", &["tt-proto"]),
    (
        "tt-app",
        &[
            "tt-fixed",
            "tt-proto",
            "tt-terrain",
            "tt-content",
            "tt-mapgen",
            "tt-sim",
            "tt-ai",
            "tt-net",
            "tt-server",
            "tt-replay",
            "tt-render",
            "tt-ui",
            "tt-audio",
        ],
    ),
];

/// Crates on the deterministic path: they may not depend (directly) on anything that does
/// I/O, threads, GPU, clocks, or float-heavy math.
const PURE: &[&str] = &[
    "tt-fixed",
    "tt-rng",
    "tt-proto",
    "tt-terrain",
    "tt-mapgen",
    "tt-content",
    "tt-sim",
    "tt-ai",
];
/// Crates the full (feature-unified) graph shows under a pure crate but the sim build never
/// compiles, with the reason. Their subtrees are skipped. `cargo metadata` unifies features
/// across the workspace, so optional, feature-gated edges appear here; the `no_std` wasm build
/// in CI is the backstop.
/// Entries are `(parent, crate, why)`: the edge is skipped only directly under that parent,
/// so e.g. a `tt-sim -> ron` edge still fails.
const NOT_IN_SIM: &[(&str, &str, &str)] = &[
    (
        "tt-content",
        "ron",
        "tt-content reads RON on the std side only (load.rs); the sim gets resolved tables",
    ),
    (
        "tt-proto",
        "utoipa",
        "the `openapi` feature, enabled only by the API server",
    ),
    (
        "tt-content",
        "utoipa",
        "the `openapi` feature, enabled only by the API server",
    ),
];

const PURE_FORBIDDEN: &[&str] = &[
    "wgpu",
    "winit",
    "egui",
    "kira",
    "tokio",
    "quinn",
    "axum",
    "rand",
    "getrandom",
    "libm",
    "glam",
    "nalgebra",
    "rayon",
    "ron",
    "zstd",
    "chrono",
    "hashbrown",
];

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("check-deps") => check_deps(),
        Some("ci") => ci(),
        Some("verify-replays") => verify_replays(),
        Some("verify-replay") => verify_replay(&args[1..]),
        Some("bless-replays") => bless_replays(&args[1..]),
        Some("regen-fixtures") => fixtures::run(&args[1..]),
        Some("bench-check") => bench_check(&args[1..]),
        Some("new-replay") => new_replay(&args[1..]),
        Some("replay-digest") => replay_digest(&args[1..]),
        Some("determinism-i686") => determinism_i686(&args[1..]),
        Some("determinism-wasm") => determinism_wasm(&args[1..]),
        Some("assets") => assets::run(&workspace_root(), &args[1..]),
        Some("mapgen-sweep") => sweep::run(&args[1..]),
        Some("ai-duel") => duel::run(&args[1..]),
        Some("balance-report") => balance_report(&args[1..]),
        Some("gen-openapi") => gen_openapi(&args[1..]),
        Some("gen-clients") => clients::run(&workspace_root(), &args[1..]),
        Some("web") => web::run(&workspace_root(), &args[1..]),
        _ => {
            eprintln!("usage: cargo xtask <command>");
            eprintln!(
                "  check-deps                 enforce the CLAUDE.md §2 crate dependency graph"
            );
            eprintln!(
                "  ci                         fmt + clippy + test + check-deps + wasm + replays"
            );
            eprintln!(
                "  verify-replays             re-simulate tests/replays/*.ttrp, compare checksums"
            );
            eprintln!(
                "  verify-replay <file>...       verify specific replays (e.g. a saved match)"
            );
            eprintln!("  bless-replays <names|--all> --reason <why>");
            eprintln!("  determinism-i686 | determinism-wasm [--out FILE]");
            eprintln!(
                "                             replay digests on i686 (docker) / wasm32 (node) vs this host"
            );
            eprintln!("  bench-check                compare target/criterion results with benches/budgets.ron");
            eprintln!("  regen-fixtures [--reason <why>] [--init]");
            eprintln!(
                "                             regenerate every fixture from tests/replays/fixtures.ron"
            );
            eprintln!(
                "                             re-record checksums after an INTENTIONAL sim change"
            );
            eprintln!("  ai-duel [--a TIER] [--b TIER] [--games N] [--map TYPE]");
            eprintln!("  balance-report [--games N] [--scheme ID] [--map TYPE] [--ai-level L] [--out DIR]");
            eprintln!("                             AI win-rate harness: tier A vs tier B (§9.4)");
            eprintln!(
                "  gen-openapi [--check]      write docs/openapi.json (or fail if it is stale)"
            );
            eprintln!(
                "  gen-clients [--check]      write the TS + Python API clients from docs/openapi.json"
            );
            eprintln!("  mapgen-sweep [--seeds N] [--sizes small,…] [--types a,b]");
            eprintln!(
                "                             every map type × size × seed must validate (§6.3)"
            );
            eprintln!("  web [--serve [ADDR]] [--smoke] [--skip-build] [--out DIR]");
            eprintln!(
                "                             the browser build as a static site in target/web (#374)"
            );
            eprintln!("  assets [--out DIR] [--check]");
            eprintln!(
                "                             generate placeholder art + pack atlases (assets/generated/)"
            );
            eprintln!(
                "  new-replay <name> [--ticks N] [--seed S] [--players P] [--scheme ID] [--objects PCT] [--demo | --match [--weapon ID] | --bot]"
            );
            eprintln!(
                "                             record an idle-input fixture into tests/replays/"
            );
            bail!("unknown or missing command")
        }
    }
}

/// `bench-check` (#70): after `cargo bench`, compare every criterion result's mean with its
/// budget in `benches/budgets.ron`. Over budget fails; a budgeted bench with no result fails
/// (it was renamed or not run); a result with no budget is listed so one gets added.
fn bench_check(args: &[String]) -> Result<()> {
    strict_args("bench-check", args, &[], &[])?;
    let root = workspace_root();
    let path = root.join("benches/budgets.ron");
    let budgets: BTreeMap<String, f64> =
        ron::from_str(&std::fs::read_to_string(&path).with_context(|| path.display().to_string())?)
            .with_context(|| path.display().to_string())?;
    let results = criterion_results(&root.join("target/criterion"))?;
    let verdicts = judge(&budgets, &results);
    for line in &verdicts.report {
        println!("{line}");
    }
    if !verdicts.failures.is_empty() {
        for f in &verdicts.failures {
            eprintln!("bench-check: {f}");
        }
        bail!("{} bench budget failure(s)", verdicts.failures.len());
    }
    println!("bench-check: {} benches within budget", results.len());
    Ok(())
}

/// Every criterion result under `dir`: full id → mean, ns.
fn criterion_results(dir: &std::path::Path) -> Result<BTreeMap<String, f64>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.ends_with("new/benchmark.json") {
                let b: Value = serde_json::from_str(&std::fs::read_to_string(&p)?)?;
                let est = p.with_file_name("estimates.json");
                let e: Value = serde_json::from_str(&std::fs::read_to_string(&est)?)?;
                if let (Some(id), Some(mean)) =
                    (b["full_id"].as_str(), e["mean"]["point_estimate"].as_f64())
                {
                    out.insert(id.to_owned(), mean);
                }
            }
        }
    }
    Ok(out)
}

struct Verdicts {
    report: Vec<String>,
    failures: Vec<String>,
}

fn judge(budgets: &BTreeMap<String, f64>, results: &BTreeMap<String, f64>) -> Verdicts {
    let (mut report, mut failures) = (Vec::new(), Vec::new());
    for (id, mean) in results {
        match budgets.get(id) {
            Some(b) => {
                let pct = mean / b * 100.0;
                report.push(format!("{id:<50} {mean:>14.0} ns  {pct:>5.1}% of {b:.0}"));
                if mean > b {
                    failures.push(format!("{id}: {mean:.0} ns is over its {b:.0} ns budget"));
                }
            }
            None => failures.push(format!("{id}: no budget in benches/budgets.ron; add one")),
        }
    }
    for id in budgets.keys().filter(|id| !results.contains_key(*id)) {
        failures.push(format!(
            "{id}: budgeted but no result (renamed, or not run?)"
        ));
    }
    Verdicts { report, failures }
}

/// `gen-openapi [--check]`: write the API spec to `docs/openapi.json`, or with `--check`
/// fail if the committed copy differs (§13.1).
fn gen_openapi(args: &[String]) -> Result<()> {
    strict_args("gen-openapi", args, &[], &["--check"])?;
    let path = workspace_root().join("docs/openapi.json");
    let spec = tt_server::api::openapi_json();
    if args.iter().any(|a| a == "--check") {
        let committed = std::fs::read_to_string(&path).unwrap_or_default();
        if committed != spec {
            bail!(
                "{} is out of date: run `cargo xtask gen-openapi` and commit it",
                path.display()
            );
        }
        println!("gen-openapi: {} is up to date", path.display());
    } else {
        std::fs::write(&path, spec).with_context(|| path.display().to_string())?;
        println!("gen-openapi: wrote {}", path.display());
    }
    Ok(())
}

fn check_deps() -> Result<()> {
    let out = Command::new(env!("CARGO"))
        // The full resolved graph: purity is checked transitively (#191).
        .args(["metadata", "--format-version", "1"])
        .output()
        .context("running cargo metadata")?;
    if !out.status.success() {
        bail!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let meta: Value = serde_json::from_slice(&out.stdout)?;
    let allowed: BTreeMap<&str, BTreeSet<&str>> = ALLOWED
        .iter()
        .map(|(k, v)| (*k, v.iter().copied().collect()))
        .collect();

    let mut errors = Vec::new();
    let packages = meta["packages"].as_array().context("packages")?;
    for pkg in packages {
        let name = pkg["name"].as_str().unwrap_or_default();
        if !name.starts_with("tt-") {
            continue;
        }
        let Some(ok) = allowed.get(name) else {
            errors.push(format!(
                "{name}: not in the xtask ALLOWED table — add it (and to CLAUDE.md §2)"
            ));
            continue;
        };
        for dep in pkg["dependencies"].as_array().into_iter().flatten() {
            let dep_name = dep["name"].as_str().unwrap_or_default();
            let kind = dep["kind"].as_str(); // null = normal, "dev", "build"
            if dep_name.starts_with("tt-") && kind != Some("dev") && !ok.contains(dep_name) {
                errors.push(format!(
                    "{name} -> {dep_name}: edge not allowed by CLAUDE.md §2"
                ));
            }
        }
    }
    errors.extend(impure_paths(&meta)?);
    if errors.is_empty() {
        println!("check-deps: OK ({} crates)", allowed.len());
        Ok(())
    } else {
        for e in &errors {
            eprintln!("check-deps: {e}");
        }
        bail!("{} dependency violation(s)", errors.len())
    }
}

/// Every forbidden crate a `PURE` crate reaches through normal (non-dev, non-build)
/// dependencies, at any depth, with the path to it (#191: only direct ones were checked).
fn impure_paths(meta: &Value) -> Result<Vec<String>> {
    let packages = meta["packages"].as_array().context("packages")?;
    let name_of: BTreeMap<&str, &str> = packages
        .iter()
        .filter_map(|p| Some((p["id"].as_str()?, p["name"].as_str()?)))
        .collect();
    let nodes = meta["resolve"]["nodes"]
        .as_array()
        .context("resolve.nodes")?;
    // id -> its normal dependencies' ids.
    let deps: BTreeMap<&str, Vec<&str>> = nodes
        .iter()
        .filter_map(|n| {
            let id = n["id"].as_str()?;
            let ds = n["deps"]
                .as_array()?
                .iter()
                .filter(|d| {
                    d["dep_kinds"]
                        .as_array()
                        .is_some_and(|k| k.iter().any(|k| k["kind"].is_null()))
                })
                .filter_map(|d| d["pkg"].as_str())
                .collect();
            Some((id, ds))
        })
        .collect();
    let mut errors = Vec::new();
    for root in deps.keys().filter(|id| PURE.contains(&name_of[*id])) {
        let crate_name = name_of[root];
        let mut seen = BTreeSet::new();
        let mut stack: Vec<Vec<&str>> = vec![vec![root]];
        while let Some(path) = stack.pop() {
            let Some(&id) = path.last() else { continue };
            if !seen.insert(id) {
                continue;
            }
            let name = name_of[id];
            let parent = path.len().checked_sub(2).map(|i| name_of[path[i]]);
            if NOT_IN_SIM
                .iter()
                .any(|(p, n, _)| *n == name && parent == Some(*p))
            {
                continue; // not compiled into the sim (see the table)
            }
            if path.len() > 1 && PURE_FORBIDDEN.contains(&name) {
                let names: Vec<&str> = path.iter().map(|i| name_of[i]).collect();
                errors.push(format!(
                    "{crate_name}: impure dependency {name} in a deterministic crate (§3): {}",
                    names.join(" -> ")
                ));
                continue;
            }
            for d in deps.get(id).into_iter().flatten() {
                let mut p = path.clone();
                p.push(d);
                stack.push(p);
            }
        }
    }
    Ok(errors)
}

fn run(cmd: &str, args: &[&str]) -> Result<()> {
    println!("$ {cmd} {}", args.join(" "));
    let status = Command::new(cmd)
        .args(args)
        .status()
        .with_context(|| format!("spawning {cmd}"))?;
    if !status.success() {
        bail!("`{cmd} {}` failed", args.join(" "));
    }
    Ok(())
}

fn ci() -> Result<()> {
    let cargo = env!("CARGO");
    run(cargo, &["fmt", "--all", "--check"])?;
    run(
        cargo,
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
    )?;
    run(cargo, &["test", "--workspace"])?;
    check_deps()?;
    run(
        cargo,
        &[
            "build",
            "-p",
            "tt-sim",
            "--no-default-features",
            "--target",
            "wasm32-unknown-unknown",
        ],
    )?;
    // The browser build's crates (#368, #369): the in-process host without QUIC, tokio or
    // HTTP, and the client-side renderer, audio and UI.
    run(
        cargo,
        &[
            "check",
            "-p",
            "tt-net",
            "-p",
            "tt-server",
            "-p",
            "tt-render",
            "-p",
            "tt-audio",
            "-p",
            "tt-ui",
            "--no-default-features",
            "--target",
            "wasm32-unknown-unknown",
        ],
    )?;
    // The game itself, for the browser (#373).
    run(
        cargo,
        &[
            "clippy",
            "-p",
            "tt-app",
            "--target",
            "wasm32-unknown-unknown",
            "--",
            "-D",
            "warnings",
        ],
    )?;
    verify_replays()?;
    gen_openapi(&["--check".into()])?;
    clients::run(&workspace_root(), &["--check".into()])?;
    println!("ci: all green");
    Ok(())
}

// ------------------------------------------------------------------------------- replays

const REPLAY_DIR: &str = "tests/replays";
/// Checksum interval for recorded fixtures. Dense on purpose: fixtures are small and a dense
/// log pinpoints the first divergent tick.
const FIXTURE_INTERVAL: u64 = 10;

fn workspace_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask in workspace")
        .to_path_buf()
}

/// Content used to record and verify fixtures: the repo's `content/`, so replays also pin
/// the shipped content hash.
fn fixture_content() -> Result<tt_sim::Content> {
    let root = workspace_root().join("content");
    let (content, _report) =
        tt_content::load::load_dir(&root).map_err(|e| anyhow::anyhow!("loading content/: {e}"))?;
    Ok(content)
}

fn replay_files() -> Result<Vec<std::path::PathBuf>> {
    let dir = workspace_root().join(REPLAY_DIR);
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "ttrp"))
        .collect();
    files.sort();
    Ok(files)
}

fn verify_replays() -> Result<()> {
    verify_files(&replay_files()?)
}

/// `cargo xtask verify-replay <file>...`: verify specific replays (e.g. an auto-saved match).
fn verify_replay(args: &[String]) -> Result<()> {
    if args.is_empty() {
        bail!("usage: cargo xtask verify-replay <file.ttrp>...");
    }
    let files: Vec<std::path::PathBuf> = args.iter().map(std::path::PathBuf::from).collect();
    verify_files(&files)
}

fn verify_files(files: &[std::path::PathBuf]) -> Result<()> {
    let content = fixture_content()?;
    let mut failed = 0;
    for path in files {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let replay = tt_replay::read(std::fs::File::open(path)?)
            .with_context(|| format!("reading {name}"))?;
        match tt_replay::verify(&replay, &content) {
            Ok(r) if r.ok && r.saturations == 0 => {
                println!(
                    "verify-replays: ok   {name} ({} ticks, {} checksums)",
                    r.ticks, r.compared
                )
            }
            Ok(r) => {
                failed += 1;
                eprintln!(
                    "verify-replays: FAIL {name}: {} mismatches, {} saturations",
                    r.mismatches.len(),
                    r.saturations
                );
                for m in &r.mismatches {
                    eprintln!(
                        "    tick {:>6}: expected {:#034x} got {:#034x}",
                        m.tick, m.expected, m.actual
                    );
                }
            }
            Err(e) => {
                failed += 1;
                eprintln!("verify-replays: FAIL {name}: {e}");
            }
        }
    }
    if failed > 0 {
        bail!("{failed} of {} replay(s) failed. If the sim change is intentional: bump SIM_VERSION, \
               then `cargo xtask bless-replays --all --reason \"...\"` and explain it in the PR (CLAUDE.md §19)", files.len());
    }
    println!("verify-replays: {} replay(s) OK", files.len());
    Ok(())
}

/// Refuse flags a command doesn't know, and value flags with no value, so a typo fails
/// instead of quietly doing nothing (#191). `values` take an argument; `switches` don't.
pub(crate) fn strict_args(
    cmd: &str,
    args: &[String],
    values: &[&str],
    switches: &[&str],
) -> Result<()> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if !a.starts_with("--") {
            continue;
        }
        if values.contains(&a.as_str()) {
            match it.next() {
                Some(v) if !v.starts_with("--") => {}
                _ => bail!("{cmd}: {a} needs a value"),
            }
        } else if !switches.contains(&a.as_str()) {
            let mut known: Vec<&str> = values.iter().chain(switches).copied().collect();
            known.sort_unstable();
            bail!("{cmd}: unknown flag {a} (known: {})", known.join(" "));
        }
    }
    Ok(())
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn bless_replays(args: &[String]) -> Result<()> {
    strict_args("bless-replays", args, &["--reason"], &["--all"])?;
    let Some(reason) = flag(args, "--reason") else {
        bail!("bless-replays requires --reason \"<why the sim changed>\" (it goes in the PR body)");
    };
    let all = args.iter().any(|a| a == "--all");
    let names: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| !a.starts_with("--") && *a != reason)
        .collect();
    if !all && names.is_empty() {
        bail!("bless-replays: name the replays to bless, or pass --all");
    }
    let files = replay_files()?;
    let stems: Vec<String> = files
        .iter()
        .map(|p| {
            p.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        })
        .collect();
    // A name that matches no fixture is a typo, not a no-op (#191).
    let unknown: Vec<&&str> = names
        .iter()
        .filter(|n| !stems.iter().any(|s| s == **n))
        .collect();
    if !unknown.is_empty() {
        bail!("bless-replays: no fixture named {unknown:?} in tests/replays/");
    }
    let content = fixture_content()?;
    for path in files {
        let stem = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if !all && !names.contains(&stem.as_str()) {
            continue;
        }
        let replay = tt_replay::read(std::fs::File::open(&path)?)?;
        // New content shifts WeaponIds: re-blessing would make it select another weapon.
        if replay.header.content_hash != content.hash && fixtures::selects_weapons(&replay) {
            bail!(
                "bless-replays: {stem} selects weapons by id and the content changed; \
                 regenerate it with `cargo xtask regen-fixtures` instead"
            );
        }
        let bytes = tt_replay::rebless(&replay, &content, FIXTURE_INTERVAL)?;
        std::fs::write(&path, bytes)?;
        println!("bless-replays: re-blessed {stem} (reason: {reason})");
    }
    Ok(())
}

fn new_replay(args: &[String]) -> Result<()> {
    new_replay_in(&workspace_root().join(REPLAY_DIR), args)
}

/// `new-replay`, writing `<dir>/<name>.ttrp`.
fn new_replay_in(dir: &std::path::Path, args: &[String]) -> Result<()> {
    strict_args(
        "new-replay",
        args,
        &[
            "--ticks",
            "--seed",
            "--players",
            "--scheme",
            "--objects",
            "--weapon",
        ],
        &["--demo", "--match", "--bot"],
    )?;
    if flag(args, "--weapon").is_some() && !args.iter().any(|a| a == "--match") {
        bail!("new-replay: --weapon only applies with --match");
    }
    let Some(name) = args.first().filter(|a| !a.starts_with("--")) else {
        bail!(
            "usage: cargo xtask new-replay <name> [--ticks N] [--seed S] [--players P] [--scheme ID] [--objects PCT] [--demo | --match [--weapon ID] | --bot]"
        );
    };
    let ticks: u64 = flag(args, "--ticks").unwrap_or("600").parse()?;
    let seed: u64 = flag(args, "--seed").unwrap_or("1").parse()?;
    let players: u8 = flag(args, "--players").unwrap_or("2").parse()?;
    let content = fixture_content()?;
    // `--scheme ID`: record under a preset (the header carries the scheme, §15).
    let match_content = match flag(args, "--scheme") {
        Some(id) => content
            .for_preset(id)
            .map_err(|e| anyhow::anyhow!("scheme {id:?}: {e}"))?,
        None => content.clone(),
    };
    let header = tt_replay::ReplayHeader::new(
        &match_content,
        seed,
        (0..players)
            .map(|p| tt_replay::PlayerInfo {
                name: format!("player{p}"),
                team: tt_proto::TeamId(p),
            })
            .collect(),
    );
    let mut header = header;
    // `--objects P`: mines and barrels at P% object density (§9.3).
    let object_density = tt_proto::Fx::from_ratio(
        flag(args, "--objects")
            .unwrap_or("0")
            .parse::<i64>()?
            .clamp(0, 100),
        100,
    );
    let demo = args.iter().any(|a| a == "--demo");
    let full_match = args.iter().any(|a| a == "--match");
    let weapon = match flag(args, "--weapon") {
        Some(id) => Some(
            content
                .weapons
                .id_of(id)
                .ok_or_else(|| anyhow::anyhow!("unknown weapon {id:?}"))?,
        ),
        None => None,
    };
    if demo || full_match {
        // Generated map + periodic debug carves: exercises mapgen, carving, island
        // detachment and debris under the replay gate.
        header.map_params = Some(tt_proto::MapParams {
            map_type: tt_proto::MapTypeId("classic_hills".into()),
            theme: tt_proto::ThemeId("grassland".into()),
            size: tt_proto::MapSize::Small,
            seed,
            water_level: tt_proto::Fx::from_ratio(1, 10),
            cavern: false,
            object_density,
            bridges: 0,
            custom: Default::default(),
        });
        header.debug_input = demo;
    }
    if args.iter().any(|a| a == "--bot") {
        // A full match played by a simple bot (shotgun at the nearest enemy), recorded tick by
        // tick from the live world. Ends with a winner; after `ticks` the weakest team
        // surrenders so the match always terminates.
        header.map_params = Some(tt_proto::MapParams {
            map_type: tt_proto::MapTypeId("classic_hills".into()),
            theme: tt_proto::ThemeId("grassland".into()),
            size: tt_proto::MapSize::Small,
            seed,
            water_level: tt_proto::Fx::from_ratio(1, 10),
            cavern: false,
            object_density,
            bridges: 0,
            custom: Default::default(),
        });
        let inputs = bot_match(&header, &match_content, players as usize, ticks)?;
        return write_fixture(dir, name, &header, &inputs, &content);
    }
    let mut lcg = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
    // The script is a 400-tick turn, then idle through the scheme's pause between turns
    // (#342), so each turn starts where the script expects it.
    let gap = match_content
        .scheme
        .as_ref()
        .map_or(0, |s| u64::from(s.rules.interlude_ticks));
    let period = 400 + gap;
    // A scheme with a weapon draft (#716) opens on it: the picking player takes the best
    // card left, one pick a tick, then the turn script starts.
    let draft: Vec<(usize, tt_proto::WeaponId)> = if full_match {
        let w = tt_replay::initial_world(&header, &match_content);
        w.turn.draft.as_ref().map_or_else(Vec::new, |d| {
            d.order
                .iter()
                .zip(&d.pool)
                .map(|(team, card)| (w.teams[team.0 as usize].player.0 as usize, *card))
                .collect()
        })
    } else {
        Vec::new()
    };
    let lead = draft.len() as u64;
    let inputs: Vec<_> = (0..ticks + lead)
        .map(|t| {
            let mut input = tt_proto::TickInput::empty(t, players as usize);
            if let Some((p, card)) = draft.get(t as usize) {
                input.players[*p].command = Some(tt_proto::Command::SelectWeapon { weapon: *card });
                return input;
            }
            let t = t - lead;
            if full_match && t % period < 400 {
                // Every player sends the same script; only the active team's player is heard.
                // Walk, careful-step, jump, high jump, back-jump, then skip the turn.
                use tt_proto::Buttons as B;
                let b = match t % period {
                    20..=110 => B::RIGHT,
                    111..=150 => B::LEFT | B::FINE,
                    160 | 230 | 235 => B::JUMP,
                    300 => B::BACK_JUMP,
                    320..=360 => B::LEFT,
                    _ => B::empty(),
                };
                let mut b = b;
                let mut command = (t % period == 399).then_some(tt_proto::Command::SkipTurn);
                if let Some(wid) = weapon {
                    // Select, set a fuse, aim (30° up when charged, else 15° down), then fire: a
                    // 40-tick charge (released
                    // at 91) for charge weapons, taps at 50 and 250 for fixed-power ones.
                    let charged = content.weapons.get(wid).is_some_and(|w| w.charge.is_some());
                    // Cursor/homing weapons get a target near the middle of the map.
                    let targeted = content.weapons.get(wid).is_some_and(|w| {
                        matches!(
                            w.aim,
                            tt_content::weapon::AimMode::FreeCursor
                                | tt_content::weapon::AimMode::Trajectory
                        )
                    });
                    // A parachute only opens in the air: jump so it is airborne at the second tap.
                    let chute = content.weapons.get(wid).is_some_and(|w| {
                        matches!(
                            w.launch,
                            tt_content::weapon::LaunchKind::Movement(
                                tt_content::weapon::MovementSpec::Parachute { .. }
                            )
                        )
                    });
                    b = match t % period {
                        215 if chute => B::JUMP, // crouches 0.45 s, then leaps (#477)
                        10..=39 if charged => B::UP,
                        10..=24 => B::DOWN,
                        50..=90 => B::FIRE,
                        250 => B::FIRE,
                        _ => B::empty(),
                    };
                    command = match t % period {
                        5 => Some(tt_proto::Command::SelectWeapon { weapon: wid }),
                        6 => Some(tt_proto::Command::SetFuse { seconds: 2 }),
                        7 if targeted => Some(tt_proto::Command::Target {
                            at: tt_proto::IVec2::new(1024, 400),
                        }),
                        399 => Some(tt_proto::Command::SkipTurn),
                        _ => None,
                    };
                }
                for p in &mut input.players {
                    p.buttons = b;
                    p.command = command.clone();
                }
            }
            if demo && t.is_multiple_of(20) {
                lcg = lcg
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let x = (lcg >> 33) % 2048;
                let y = 200 + (lcg >> 13) % 500;
                let r = 15 + (lcg >> 5) % 60;
                input.players[0].command = Some(tt_proto::Command::DebugCarve {
                    at: tt_proto::IVec2::new(x as i32, y as i32),
                    radius: r as u16,
                });
            }
            input
        })
        .collect();
    write_fixture(dir, name, &header, &inputs, &content)
}

fn write_fixture(
    dir: &std::path::Path,
    name: &str,
    header: &tt_replay::ReplayHeader,
    inputs: &[tt_proto::TickInput],
    content: &tt_sim::Content,
) -> Result<()> {
    let path = dir.join(format!("{name}.ttrp"));
    if path.exists() {
        bail!("{} already exists", path.display());
    }
    let bytes = tt_replay::record(Vec::new(), header, inputs, content, FIXTURE_INTERVAL)?;
    std::fs::write(&path, &bytes)?;
    println!(
        "new-replay: wrote {} ({} bytes, {} ticks)",
        path.display(),
        bytes.len(),
        inputs.len()
    );
    Ok(())
}

/// Play a whole match with a trivial bot and return the inputs (tooling only: floats are fine
/// here because the recorded inputs, not this code, are what replays verify).
fn bot_match(
    header: &tt_replay::ReplayHeader,
    content: &tt_sim::Content,
    players: usize,
    max_ticks: u64,
) -> Result<Vec<tt_proto::TickInput>> {
    use tt_proto::{AimAngle, Buttons, Command, PlayerInput, TickInput};
    use tt_sim::turn::TurnPhase;
    let f = |v: tt_proto::Fx| v.raw() as f64 / 4_294_967_296.0;
    let shotgun = content
        .weapons
        .id_of("shotgun")
        .ok_or_else(|| anyhow::anyhow!("no shotgun in content"))?;
    let mut world = tt_replay::initial_world(header, content);
    let mut inputs = Vec::new();
    let mut fire_held = false;
    while !matches!(world.turn.phase, TurnPhase::MatchOver { .. }) {
        let t = world.tick;
        if t > max_ticks + 600 {
            bail!("bot match did not end");
        }
        let mut input = TickInput::empty(t, players);
        if let (Some(active), Some(team)) = (world.active, world.turn.team) {
            let mut pi = PlayerInput::default();
            if t >= max_ticks {
                // Out of time: the weakest team gives up.
                let weakest = (0..world.teams.len())
                    .min_by_key(|&i| {
                        world.teams[i]
                            .worms
                            .iter()
                            .filter_map(|&w| world.worms.get(w))
                            .map(|w| w.health.raw())
                            .sum::<i64>()
                    })
                    .unwrap_or(0);
                if weakest == team.0 as usize {
                    pi.command = Some(Command::Surrender);
                } else {
                    pi.command = Some(Command::SkipTurn);
                }
            } else if matches!(world.turn.phase, TurnPhase::Aim) {
                let me = world.worms.get(active.worm).cloned();
                let target = me.as_ref().and_then(|me| {
                    world
                        .worms
                        .iter()
                        .filter(|(_, w)| w.team != me.team && w.is_alive())
                        .min_by_key(|(_, w)| (w.pos - me.pos).length().raw())
                        .map(|(_, w)| w.pos)
                });
                if let (Some(me), Some(tp)) = (me, target) {
                    let (dx, dy) = (f(tp.x - me.pos.x), f(tp.y - me.pos.y));
                    let want_facing = if dx < 0.0 { -1 } else { 1 };
                    let aim = (-dy).atan2(dx.abs()).to_degrees().clamp(-90.0, 90.0);
                    let want = AimAngle((aim * 100.0).round() as i16);
                    let have = (f(me.aim) * 100.0).round() as i16;
                    if world.turn.weapon != Some(shotgun) {
                        pi.command = Some(Command::SelectWeapon { weapon: shotgun });
                    } else if me.motion.facing.sign() != want_facing {
                        pi.buttons = if want_facing < 0 {
                            Buttons::LEFT
                        } else {
                            Buttons::RIGHT
                        };
                    } else if have != want.0 {
                        pi.command = Some(Command::SetAim { angle: want });
                    } else if !fire_held {
                        pi.buttons = Buttons::FIRE;
                    }
                }
            }
            fire_held = pi.buttons.contains(Buttons::FIRE);
            input.players[active.player.0 as usize] = pi;
        }
        world.step(&input, content);
        world.events.drain().for_each(drop);
        inputs.push(input);
    }
    Ok(inputs)
}

fn replay_digest(args: &[String]) -> Result<()> {
    strict_args("replay-digest", args, &["--out"], &[])?;
    use std::fmt::Write as _;
    let content = fixture_content()?;
    let mut out = String::new();
    for path in replay_files()? {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let replay = tt_replay::read(std::fs::File::open(&path)?)?;
        let mut world = tt_replay::initial_world(&replay.header, &content);
        for input in &replay.inputs[..replay.final_tick as usize] {
            world.step(input, &content);
        }
        writeln!(
            out,
            "{name} tick={} checksum={:#034x}",
            world.tick,
            world.checksum()
        )?;
    }
    match flag(args, "--out") {
        Some(file) => std::fs::write(file, &out)?,
        None => print!("{out}"),
    }
    Ok(())
}

/// Cross-platform determinism check that works without CI: runs the deterministic crates'
/// tests and the replay gate natively on 32-bit x86 (docker `linux/386`, no emulation needed
/// on x86-64 hosts), then compares the replay digest with this host's.
fn determinism_i686(args: &[String]) -> Result<()> {
    strict_args("determinism-i686", args, &["--out"], &[])?;
    let root = workspace_root();
    let out_dir = root.join("target").join("determinism");
    std::fs::create_dir_all(&out_dir)?;
    let script = "set -e; uname -m; \
        cargo test -q -p tt-fixed -p tt-rng -p tt-proto -p tt-terrain -p tt-mapgen -p tt-content -p tt-sim -p tt-replay; \
        cargo run -q -p xtask -- verify-replays; \
        cargo run -q -p xtask -- replay-digest --out /out/digest-i686.txt";
    let status = Command::new("docker")
        .args(["run", "--rm", "--platform", "linux/386"])
        .arg("-v")
        .arg(format!("{}:/src:ro", root.display()))
        .arg("-v")
        .arg(format!("{}:/out", out_dir.display()))
        .args([
            "-w",
            "/src",
            "-e",
            "CARGO_TARGET_DIR=/tmp/target",
            "rust:1.100-slim",
            "sh",
            "-c",
            script,
        ])
        .status()
        .context("running docker (is it installed and running?)")?;
    if !status.success() {
        bail!("determinism checks failed inside the i686 container");
    }
    let theirs = std::fs::read_to_string(out_dir.join("digest-i686.txt"))?;
    replay_digest(&[
        "--out".into(),
        out_dir.join("digest-host.txt").display().to_string(),
    ])?;
    let ours = std::fs::read_to_string(out_dir.join("digest-host.txt"))?;
    if theirs != ours {
        bail!("DESYNC: i686 digest differs from host\n--- host\n{ours}--- i686\n{theirs}");
    }
    if let Some(file) = flag(args, "--out") {
        std::fs::write(file, &theirs)?;
    }
    println!(
        "determinism-i686: i686 and host agree on {} replay(s)",
        theirs.lines().count()
    );
    Ok(())
}

/// The Node driver for [`determinism_wasm`]: feeds `content/` and every replay to the
/// wasm-bindgen module and prints its digest lines.
const WASM_DIGEST_DRIVER: &str = r#"
const [pkg, contentDir, replayDir] = process.argv.slice(2);
const fs = require('node:fs');
const path = require('node:path');
const m = require(path.resolve(pkg, 'wasm_digest.js'));
const walk = (dir, rel = '') => {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const r = rel ? `${rel}/${e.name}` : e.name;
    if (e.isDirectory()) walk(path.join(dir, e.name), r);
    else m.add_content(r, fs.readFileSync(path.join(dir, e.name)));
  }
};
walk(contentDir);
const names = fs.readdirSync(replayDir).filter((n) => n.endsWith('.ttrp')).sort();
let out = '';
for (const n of names) out += m.digest(n, fs.readFileSync(path.join(replayDir, n))) + '\n';
process.stdout.write(out);
"#;

/// The replay digest on `wasm32-unknown-unknown` (the browser build's target), run under
/// Node and compared with this host's (#372). Like the i686 check: wasm32 is 32-bit with
/// emulated 64/128-bit arithmetic.
fn determinism_wasm(args: &[String]) -> Result<()> {
    strict_args("determinism-wasm", args, &["--out"], &[])?;
    let root = workspace_root();
    let out_dir = root.join("target").join("determinism");
    let pkg = out_dir.join("wasm");
    std::fs::create_dir_all(&pkg)?;
    run(
        env!("CARGO"),
        &[
            "build",
            "-p",
            "tt-replay",
            "--example",
            "wasm_digest",
            "--target",
            "wasm32-unknown-unknown",
            "--release",
        ],
    )?;
    let wasm = root.join("target/wasm32-unknown-unknown/release/examples/wasm_digest.wasm");
    run(
        "wasm-bindgen",
        &[
            "--target",
            "nodejs",
            "--no-typescript",
            "--out-dir",
            &pkg.to_string_lossy(),
            &wasm.to_string_lossy(),
        ],
    )
    .context("wasm-bindgen (cargo install wasm-bindgen-cli at the Cargo.lock version)")?;
    let driver = pkg.join("driver.cjs");
    std::fs::write(&driver, WASM_DIGEST_DRIVER)?;
    let output = Command::new("node")
        .arg(&driver)
        .arg(&pkg)
        .arg(root.join("content"))
        .arg(root.join(REPLAY_DIR))
        .output()
        .context("running node (is it installed?)")?;
    if !output.status.success() {
        bail!(
            "the wasm digest failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let theirs = String::from_utf8(output.stdout)?;
    std::fs::write(out_dir.join("digest-wasm32.txt"), &theirs)?;
    replay_digest(&[
        "--out".into(),
        out_dir.join("digest-host.txt").display().to_string(),
    ])?;
    let ours = std::fs::read_to_string(out_dir.join("digest-host.txt"))?;
    if theirs != ours {
        bail!("DESYNC: wasm32 digest differs from host\n--- host\n{ours}--- wasm32\n{theirs}");
    }
    if let Some(file) = flag(args, "--out") {
        std::fs::write(file, &theirs)?;
    }
    println!(
        "determinism-wasm: wasm32 and host agree on {} replay(s)",
        theirs.lines().count()
    );
    Ok(())
}

#[cfg(test)]
mod strict_tests {
    use super::*;

    fn a(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn typos_and_missing_values_fail() {
        // #191.
        let v = &["--seed", "--ticks"];
        let sw = &["--match"];
        assert!(strict_args("x", &a("name --seed 3 --match"), v, sw).is_ok());
        assert!(
            strict_args("x", &a("name --sede 3"), v, sw).is_err(),
            "unknown flag"
        );
        assert!(
            strict_args("x", &a("name --seed"), v, sw).is_err(),
            "no value"
        );
        assert!(
            strict_args("x", &a("name --seed --match"), v, sw).is_err(),
            "flag as value"
        );
    }

    #[test]
    fn purity_is_checked_through_the_whole_graph() {
        // #191: tt-sim -> foo -> libm is caught; ron under tt-content is not the sim's,
        // but ron straight under tt-sim is.
        let meta = serde_json::json!({
            "packages": [
                {"id": "sim", "name": "tt-sim"},
                {"id": "content", "name": "tt-content"},
                {"id": "foo", "name": "foo"},
                {"id": "libm", "name": "libm"},
                {"id": "ron", "name": "ron"},
            ],
            "resolve": {"nodes": [
                {"id": "sim", "deps": [
                    {"pkg": "foo", "dep_kinds": [{"kind": null}]},
                    {"pkg": "content", "dep_kinds": [{"kind": null}]},
                ]},
                {"id": "foo", "deps": [{"pkg": "libm", "dep_kinds": [{"kind": null}]}]},
                {"id": "content", "deps": [{"pkg": "ron", "dep_kinds": [{"kind": null}]}]},
                {"id": "libm", "deps": []},
                {"id": "ron", "deps": []},
            ]},
        });
        let errs = impure_paths(&meta).unwrap();
        assert!(
            errs.iter().any(|e| e.contains("tt-sim -> foo -> libm")),
            "{errs:?}"
        );
        assert!(!errs.iter().any(|e| e.contains("ron")), "{errs:?}");
        let mut direct = meta.clone();
        direct["resolve"]["nodes"][0]["deps"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"pkg": "ron", "dep_kinds": [{"kind": null}]}));
        let errs = impure_paths(&direct).unwrap();
        assert!(errs.iter().any(|e| e.contains("tt-sim -> ron")), "{errs:?}");
        // Dev dependencies don't count.
        let mut dev = meta;
        dev["resolve"]["nodes"][1]["deps"][0]["dep_kinds"][0]["kind"] = serde_json::json!("dev");
        let errs = impure_paths(&dev).unwrap();
        assert!(!errs.iter().any(|e| e.contains("libm")), "{errs:?}");
    }
}

#[cfg(test)]
mod manifest_tests {
    #[test]
    fn every_fixture_is_in_the_manifest() {
        // #108: regen-fixtures can only regenerate what the manifest lists.
        let m = super::fixtures::load_manifest().expect("tests/replays/fixtures.ron");
        let files: Vec<String> = super::replay_files()
            .expect("fixtures")
            .iter()
            .map(|p| {
                p.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string()
            })
            .collect();
        let missing: Vec<&String> = files.iter().filter(|f| !m.contains_key(*f)).collect();
        let stale: Vec<&String> = m.keys().filter(|k| !files.contains(k)).collect();
        assert!(
            missing.is_empty(),
            "fixtures not in the manifest: {missing:?}"
        );
        assert!(
            stale.is_empty(),
            "manifest entries without a fixture: {stale:?}"
        );
    }
}

#[cfg(test)]
mod bench_tests {
    use super::*;

    #[test]
    fn over_budget_missing_and_unbudgeted_benches_fail() {
        // #70.
        let b: BTreeMap<String, f64> = [
            ("a".into(), 100.0),
            ("b".into(), 100.0),
            ("gone".into(), 5.0),
        ]
        .into();
        let r: BTreeMap<String, f64> =
            [("a".into(), 90.0), ("b".into(), 150.0), ("new".into(), 1.0)].into();
        let v = judge(&b, &r);
        let f = v.failures.join("\n");
        assert!(f.contains("b: 150 ns is over"), "{f}");
        assert!(f.contains("new: no budget"), "{f}");
        assert!(f.contains("gone: budgeted but no result"), "{f}");
        assert!(!f.contains("a:"), "{f}");
        assert_eq!(v.failures.len(), 3);
    }
}

/// `cargo xtask balance-report [--games N] [...]` (#525): AI self-play telemetry through
/// `tt-server --balance`, release build; other flags pass through. Writes
/// `target/balance/report.md` and `weapons.csv`.
fn balance_report(args: &[String]) -> Result<()> {
    let mut games = "64".to_string();
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--games" {
            games = it.next().cloned().context("--games needs N")?;
        } else {
            rest.push(a.clone());
        }
    }
    let status =
        std::process::Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
            .current_dir(workspace_root())
            .args([
                "run",
                "--release",
                "-q",
                "-p",
                "tt-server",
                "--",
                "--balance",
                &games,
            ])
            .args(&rest)
            .status()?;
    if !status.success() {
        bail!("tt-server --balance failed: {status}");
    }
    Ok(())
}
