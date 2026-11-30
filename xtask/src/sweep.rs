//! `cargo xtask mapgen-sweep`: every map type × size × N seeds through the real pipeline
//! (§17: "every type × every size × 200 seeds must pass validation"). A map that falls back
//! to `classic_hills` counts as a failure. Runs on all cores.

use anyhow::{bail, Result};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tt_fixed::Fx;
use tt_mapgen::{generate_map, Registry, Requirements};
use tt_proto::{MapParams, MapSize, MapTypeId, ThemeId};
use tt_terrain::MaterialTable;

#[derive(Default, Clone)]
struct Tally {
    maps: u32,
    fallbacks: Vec<(MapSize, u64)>,
    retries: u32,
    worst: Duration,
    total: Duration,
}

pub fn run(args: &[String]) -> Result<()> {
    let mut seeds = 200u64;
    let mut sizes = vec![
        MapSize::Small,
        MapSize::Medium,
        MapSize::Large,
        MapSize::Huge,
    ];
    crate::strict_args(
        "mapgen-sweep",
        args,
        &["--seeds", "--sizes", "--types"],
        &[],
    )?;
    let mut only: Option<Vec<String>> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--seeds" => seeds = it.next().map(|s| s.parse()).transpose()?.unwrap_or(seeds),
            "--sizes" => {
                sizes = it
                    .next()
                    .map(String::as_str)
                    .unwrap_or("")
                    .split(',')
                    .map(|s| match s {
                        "small" => Ok(MapSize::Small),
                        "medium" => Ok(MapSize::Medium),
                        "large" => Ok(MapSize::Large),
                        "huge" => Ok(MapSize::Huge),
                        _ => bail!("unknown size `{s}`"),
                    })
                    .collect::<Result<_>>()?
            }
            "--types" => only = it.next().map(|s| s.split(',').map(String::from).collect()),
            _ => bail!("usage: mapgen-sweep [--seeds N] [--sizes small,medium,…] [--types a,b]"),
        }
    }
    let reg = Registry::standard();
    let mats = MaterialTable::standard();
    let req = Requirements::for_match(4, 4);
    let types: Vec<&str> = reg
        .iter()
        .map(|g| g.id())
        // Imported maps are content, not seeded: their own tests cover them.
        .filter(|&id| id != tt_mapgen::imported::ID)
        .filter(|id| only.as_ref().is_none_or(|o| o.iter().any(|t| t == id)))
        .collect();
    // A typo'd type would sweep nothing and pass forever (#191).
    if let Some(o) = &only {
        let unknown: Vec<&String> = o.iter().filter(|t| !types.contains(&t.as_str())).collect();
        if !unknown.is_empty() {
            let known: Vec<&str> = reg.iter().map(|g| g.id()).collect();
            bail!(
                "mapgen-sweep: unknown map type(s) {unknown:?} (known: {})",
                known.join(", ")
            );
        }
    }
    if types.is_empty() || sizes.is_empty() || seeds == 0 {
        bail!(
            "mapgen-sweep: nothing to sweep ({} types x {} sizes x {seeds} seeds)",
            types.len(),
            sizes.len()
        );
    }
    let jobs: Vec<(&str, MapSize, u64)> = types
        .iter()
        .flat_map(|&t| {
            sizes
                .iter()
                .flat_map(move |&s| (0..seeds).map(move |n| (t, s, n)))
        })
        .collect();
    let tallies: Mutex<Vec<Tally>> = Mutex::new(vec![Tally::default(); types.len()]);
    let next = AtomicUsize::new(0);
    let started = Instant::now();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(&(ty, size, seed)) = jobs.get(i) else {
                    break;
                };
                let params = MapParams {
                    map_type: MapTypeId(ty.into()),
                    theme: ThemeId("grassland".into()),
                    size,
                    // Spread seeds so neighbouring runs don't share low bits.
                    seed: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5eed,
                    water_level: Fx::from_ratio(1, 10),
                    cavern: false,
                    object_density: Fx::ZERO,
                    bridges: 0,
                    custom: Default::default(),
                };
                let t0 = Instant::now();
                let r = generate_map(&reg, &params, &mats, &req);
                let dt = t0.elapsed();
                let ti = types.iter().position(|&t| t == ty).unwrap_or(0);
                match r {
                    Ok(m) => {
                        let mut all = tallies.lock().unwrap_or_else(|e| e.into_inner());
                        let tl = &mut all[ti];
                        tl.maps += 1;
                        tl.retries += m.stats.attempts.saturating_sub(1);
                        tl.total += dt;
                        tl.worst = tl.worst.max(dt);
                        if m.stats.fell_back {
                            tl.fallbacks.push((size, seed));
                        }
                    }
                    Err(e) => errors
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(format!("{ty} {size:?} seed {seed}: {e}")),
                }
            });
        }
    });
    let tallies = tallies.into_inner().unwrap_or_else(|e| e.into_inner());
    let errors = errors.into_inner().unwrap_or_else(|e| e.into_inner());
    println!(
        "{:<20} {:>6} {:>9} {:>8} {:>9} {:>9}",
        "type", "maps", "fallback", "retries", "mean ms", "worst ms"
    );
    let mut failed = 0;
    for (ty, t) in types.iter().zip(&tallies) {
        println!(
            "{:<20} {:>6} {:>9} {:>8} {:>9.1} {:>9.1}",
            ty,
            t.maps,
            t.fallbacks.len(),
            t.retries,
            t.total.as_secs_f64() * 1000.0 / t.maps.max(1) as f64,
            t.worst.as_secs_f64() * 1000.0
        );
        for (size, seed) in t.fallbacks.iter().take(5) {
            println!("    fell back: {size:?} seed {seed}");
        }
        failed += t.fallbacks.len();
    }
    for e in &errors {
        println!("error: {e}");
    }
    println!(
        "mapgen-sweep: {} maps in {:.1}s on {threads} threads",
        jobs.len(),
        started.elapsed().as_secs_f64()
    );
    if failed > 0 || !errors.is_empty() {
        bail!("{failed} fallback(s), {} error(s)", errors.len());
    }
    Ok(())
}
