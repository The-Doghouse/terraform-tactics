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
        _ => {
            eprintln!("usage: cargo xtask <check-deps | ci>");
            eprintln!("  check-deps   enforce the CLAUDE.md §2 crate dependency graph");
            eprintln!("  ci           fmt + clippy + test + check-deps + wasm purity build");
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
    println!("ci: all green");
    Ok(())
}
