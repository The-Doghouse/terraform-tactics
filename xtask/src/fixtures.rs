//! `cargo xtask regen-fixtures` (#108): every replay fixture's `new-replay` arguments live in
//! `tests/replays/fixtures.ron`, so a content change that shifts `WeaponId`s regenerates them
//! all with one command instead of the manual recipe. Re-blessing such a fixture would make it
//! select a different weapon, which `bless-replays` now refuses.

use crate::{
    fixture_content, new_replay_in, replay_files, strict_args, workspace_root, FIXTURE_INTERVAL,
    REPLAY_DIR,
};
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::path::PathBuf;

const MANIFEST: &str = "tests/replays/fixtures.ron";

/// How many seeds the bot match tries before giving up (it must end with a winner).
const BOT_SEED_TRIES: u64 = 20;

pub fn run(args: &[String]) -> Result<()> {
    strict_args("regen-fixtures", args, &["--reason"], &["--init"])?;
    if args.iter().any(|a| a == "--init") {
        return init();
    }
    regen(crate::flag(args, "--reason"))
}

fn manifest_path() -> PathBuf {
    workspace_root().join(MANIFEST)
}

/// The manifest: fixture name → its `new-replay` arguments.
pub fn load_manifest() -> Result<BTreeMap<String, String>> {
    let path = manifest_path();
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    ron::from_str(&text).with_context(|| path.display().to_string())
}

fn save_manifest(m: &BTreeMap<String, String>) -> Result<()> {
    let mut out = String::from(
        "// `cargo xtask regen-fixtures` regenerates every fixture from these `new-replay`\n\
         // arguments (#108). Add a line when you add a fixture.\n{\n",
    );
    for (k, v) in m {
        out += &format!("    {k:?}: {v:?},\n");
    }
    out += "}\n";
    std::fs::write(manifest_path(), out)?;
    Ok(())
}

fn split(args: &str) -> Vec<String> {
    args.split_whitespace().map(String::from).collect()
}

/// Generate `name` with `args` into a fresh temporary directory; returns the file's bytes.
fn generate(name: &str, args: &str) -> Result<Vec<u8>> {
    let dir = std::env::temp_dir().join(format!("tt-fixture-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let mut a = vec![name.to_owned()];
    a.extend(split(args));
    new_replay_in(&dir, &a)?;
    let bytes = std::fs::read(dir.join(format!("{name}.ttrp")))?;
    let _ = std::fs::remove_dir_all(&dir);
    Ok(bytes)
}

/// Arguments that might have produced `replay`, most likely first.
fn candidates(name: &str, r: &tt_replay::Replay) -> Vec<String> {
    let h = &r.header;
    let mut base = format!("--seed {} --players {}", h.seed, h.players.len());
    if let Some(s) = &h.scheme {
        base += &format!(" --scheme {}", s.id);
    }
    if let Some(m) = &h.map_params {
        let pct = (m.object_density.raw() as i128 * 100 + (1i128 << 31)) >> 32;
        if pct != 0 {
            base += &format!(" --objects {pct}");
        }
    }
    let ticks = r.final_tick;
    if h.debug_input {
        return vec![format!("{base} --ticks {ticks} --demo")];
    }
    if h.map_params.is_none() {
        return vec![format!("{base} --ticks {ticks}")];
    }
    let mut out = Vec::new();
    // The weapon it selects, named by the current content (ids match while the fixture is
    // current), then the one its name suggests.
    let selected = r.inputs.iter().find_map(|t| {
        t.players.iter().find_map(|p| match p.command {
            Some(tt_proto::Command::SelectWeapon { weapon }) => Some(weapon),
            _ => None,
        })
    });
    if let (Some(w), Ok(c)) = (selected, fixture_content()) {
        if let Some(def) = c.weapons.get(w) {
            out.push(format!(
                "{base} --ticks {ticks} --match --weapon {}",
                def.id
            ));
        }
    }
    if let Some(w) = name.strip_prefix("weapon-") {
        out.push(format!(
            "{base} --ticks {ticks} --match --weapon {}",
            w.replace('-', "_")
        ));
    }
    out.push(format!("{base} --ticks {ticks} --match"));
    out.push(format!("{base} --ticks 60000 --bot"));
    out.push(format!("{base} --ticks {ticks} --bot"));
    out
}

/// `--init`: work out each fixture's arguments and keep only those that regenerate it
/// byte for byte.
fn init() -> Result<()> {
    let mut m = load_manifest().unwrap_or_default();
    let mut missing = Vec::new();
    for path in replay_files()? {
        let name = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if m.contains_key(&name) {
            continue;
        }
        let bytes = std::fs::read(&path)?;
        let replay = tt_replay::read(bytes.as_slice())?;
        let found = candidates(&name, &replay)
            .into_iter()
            .find(|args| generate(&name, args).is_ok_and(|b| b == bytes));
        match found {
            Some(args) => {
                println!("regen-fixtures: {name}: {args}");
                m.insert(name, args);
            }
            None => missing.push(name),
        }
    }
    save_manifest(&m)?;
    if !missing.is_empty() {
        bail!(
            "regen-fixtures: couldn't reproduce {missing:?}; add their arguments to {MANIFEST} by hand"
        );
    }
    Ok(())
}

/// Whether the bot fixture's match ends with a winner by elimination (its acceptance test,
/// `full_match_is_won_by_eliminating_a_team`): at the tick cap the bot surrenders the
/// weakest team, and that doesn't count.
fn bot_match_won(bytes: &[u8]) -> Result<bool> {
    let replay = tt_replay::read(bytes)?;
    let base = fixture_content()?;
    let content =
        tt_replay::match_content(&replay.header, &base).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let mut w = tt_replay::initial_world(&replay.header, &content);
    for i in &replay.inputs {
        w.step(i, &content);
    }
    Ok(match w.turn.phase {
        tt_sim::turn::TurnPhase::MatchOver {
            winner: Some(winner),
        } => w
            .teams
            .iter()
            .filter(|t| t.id != winner)
            .all(|t| !t.surrendered),
        _ => false,
    })
}

/// Regenerate every fixture in the manifest; re-bless (with `reason`) the others that record
/// no weapon selection, and refuse the ones that do.
fn regen(reason: Option<&str>) -> Result<()> {
    let mut m = load_manifest()?;
    let dir = workspace_root().join(REPLAY_DIR);
    let names: Vec<String> = m.keys().cloned().collect();
    for name in &names {
        let mut args = m[name].clone();
        let bytes = if args.contains("--bot") {
            // The bot match must end with a winner: search seeds from the recorded one.
            let seed: u64 = crate::flag(&split(&args), "--seed")
                .unwrap_or("1")
                .parse()?;
            let mut found = None;
            for s in seed..seed + BOT_SEED_TRIES {
                let a = args.replace(&format!("--seed {seed}"), &format!("--seed {s}"));
                // A seed whose match runs past the tick limit is passed over like one that
                // ends without a winner.
                let b = match generate(name, &a) {
                    Ok(b) => b,
                    Err(e) if e.to_string().contains("did not end") => {
                        println!("regen-fixtures: {name}: seed {s} runs too long; trying the next");
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                if bot_match_won(&b)? {
                    found = Some((a, b));
                    break;
                }
                println!("regen-fixtures: {name}: seed {s} ends without a winner; trying the next");
            }
            let Some((a, b)) = found else {
                bail!(
                    "regen-fixtures: {name}: no winning seed in {seed}..{}",
                    seed + BOT_SEED_TRIES
                );
            };
            args = a;
            b
        } else {
            generate(name, &args)?
        };
        std::fs::write(dir.join(format!("{name}.ttrp")), &bytes)?;
        println!("regen-fixtures: regenerated {name} ({args})");
        m.insert(name.clone(), args);
    }
    save_manifest(&m)?;
    // Fixtures outside the manifest.
    let content = fixture_content()?;
    for path in replay_files()? {
        let name = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if m.contains_key(&name) {
            continue;
        }
        let replay = tt_replay::read(std::fs::File::open(&path)?)?;
        if selects_weapons(&replay) {
            bail!("regen-fixtures: {name} records SelectWeapon but isn't in {MANIFEST}: add it");
        }
        let Some(reason) = reason else {
            bail!("regen-fixtures: {name} isn't in {MANIFEST}; re-blessing it needs --reason");
        };
        std::fs::write(
            &path,
            tt_replay::rebless(&replay, &content, FIXTURE_INTERVAL)?,
        )?;
        println!("regen-fixtures: re-blessed {name} (reason: {reason})");
    }
    Ok(())
}

/// The replay selects weapons by id, so a content change that shifts ids changes what it
/// does: it must be regenerated, not re-blessed.
pub fn selects_weapons(r: &tt_replay::Replay) -> bool {
    r.inputs.iter().any(|t| {
        t.players
            .iter()
            .any(|p| matches!(p.command, Some(tt_proto::Command::SelectWeapon { .. })))
    })
}
