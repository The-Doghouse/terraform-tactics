//! `cargo xtask <command>` — project tooling. See CLAUDE.md §0 and §2.

use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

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
        &["tt-fixed", "tt-proto", "tt-terrain", "tt-sim"],
    ),
    (
        "tt-ui",
        &[
            "tt-fixed",
            "tt-proto",
            "tt-content",
            "tt-terrain",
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
    "tt-sim",
    "tt-ai",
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
    "std-time",
    "chrono",
    "hashbrown",
];

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("check-deps") => check_deps(),
        Some("ci") => ci(),
        Some("verify-replays") => verify_replays(),
        Some("bless-replays") => bless_replays(&args[1..]),
        Some("new-replay") => new_replay(&args[1..]),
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
            eprintln!("  bless-replays <names|--all> --reason <why>");
            eprintln!(
                "                             re-record checksums after an INTENTIONAL sim change"
            );
            eprintln!("  new-replay <name> [--ticks N] [--seed S] [--players P]");
            eprintln!(
                "                             record an idle-input fixture into tests/replays/"
            );
            bail!("unknown or missing command")
        }
    }
}

fn check_deps() -> Result<()> {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--no-deps"])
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
            if PURE.contains(&name) && kind.is_none() && PURE_FORBIDDEN.contains(&dep_name) {
                errors.push(format!(
                    "{name} -> {dep_name}: impure dependency in a deterministic crate (§3)"
                ));
            }
        }
    }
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
    verify_replays()?;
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

/// Content used to verify fixtures. Becomes the real loaded `content/` once #16 lands.
fn fixture_content() -> tt_sim::Content {
    tt_sim::Content::default()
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
    let content = fixture_content();
    let files = replay_files()?;
    let mut failed = 0;
    for path in &files {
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

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn bless_replays(args: &[String]) -> Result<()> {
    let Some(reason) = flag(args, "--reason") else {
        bail!("bless-replays requires --reason \"<why the sim changed>\" (it goes in the PR body)");
    };
    let all = args.iter().any(|a| a == "--all");
    let names: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| !a.starts_with("--") && *a != reason)
        .collect();
    let content = fixture_content();
    for path in replay_files()? {
        let stem = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if !all && !names.contains(&stem.as_str()) {
            continue;
        }
        let replay = tt_replay::read(std::fs::File::open(&path)?)?;
        let bytes = tt_replay::rebless(&replay, &content, FIXTURE_INTERVAL)?;
        std::fs::write(&path, bytes)?;
        println!("bless-replays: re-blessed {stem} (reason: {reason})");
    }
    Ok(())
}

fn new_replay(args: &[String]) -> Result<()> {
    let Some(name) = args.first().filter(|a| !a.starts_with("--")) else {
        bail!("usage: cargo xtask new-replay <name> [--ticks N] [--seed S] [--players P]");
    };
    let ticks: u64 = flag(args, "--ticks").unwrap_or("600").parse()?;
    let seed: u64 = flag(args, "--seed").unwrap_or("1").parse()?;
    let players: u8 = flag(args, "--players").unwrap_or("2").parse()?;
    let content = fixture_content();
    let header = tt_replay::ReplayHeader::new(
        &content,
        seed,
        (0..players)
            .map(|p| tt_replay::PlayerInfo {
                name: format!("player{p}"),
                team: tt_proto::TeamId(p),
            })
            .collect(),
    );
    let inputs: Vec<_> = (0..ticks)
        .map(|t| tt_proto::TickInput::empty(t, players as usize))
        .collect();
    let path = workspace_root()
        .join(REPLAY_DIR)
        .join(format!("{name}.ttrp"));
    if path.exists() {
        bail!("{} already exists", path.display());
    }
    let bytes = tt_replay::record(Vec::new(), &header, &inputs, &content, FIXTURE_INTERVAL)?;
    std::fs::write(&path, &bytes)?;
    println!(
        "new-replay: wrote {} ({} bytes, {ticks} ticks)",
        path.display(),
        bytes.len()
    );
    Ok(())
}
