//! Desync dumps (§3.4): what a peer writes when the host reports checksums disagreeing.
//!
//! Each peer has only its own world, so each writes its own dump. The host's desync message
//! carries every player's checksum, so one dump still shows who disagreed. A dump directory
//! holds:
//!
//! - `report.txt`: the tick, every player's checksum, and how to reproduce.
//! - `replay.ttrp`: the match as this peer stepped it, so anyone can re-simulate it
//!   (`cargo xtask verify-replay`).
//! - `state-<label>.txt`: the world, hashed per part (so two peers' files show *which* part
//!   diverged) and then printed part by part. Terrain is hashed only. A process holding
//!   several worlds (the headless soak) writes one per peer: both states, side by side.

use crate::ReplayHeader;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use tt_sim::checksum::checksum_of;
use tt_sim::World;

/// The host's report of a desync.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesyncInfo {
    /// First tick found to disagree.
    pub tick: u64,
    /// Every player's checksum there (`None` = not reported).
    pub values: Vec<Option<u128>>,
}

/// A world, part by part: hashes first, then the parts themselves.
pub fn state_report(world: &World) -> String {
    let mut out = String::new();
    let parts: [(&str, u128); 17] = [
        ("sim_version", checksum_of(&world.sim_version)),
        ("tick", checksum_of(&world.tick)),
        ("rng", checksum_of(&world.rng)),
        ("wind", checksum_of(&world.wind)),
        ("teams", checksum_of(&world.teams)),
        ("worms", checksum_of(&world.worms)),
        ("projectiles", checksum_of(&world.projectiles)),
        ("objects", checksum_of(&world.objects)),
        ("crates", checksum_of(&world.crates)),
        ("fires", checksum_of(&world.fires)),
        ("env", checksum_of(&world.env)),
        ("liquid", checksum_of(&world.liquid)),
        ("prev_input", checksum_of(&world.prev_input)),
        ("active", checksum_of(&world.active)),
        ("turn", checksum_of(&world.turn)),
        ("terrain", world.terrain.state_hash()),
        ("rules", checksum_of(&world.rules)),
    ];
    let _ = writeln!(out, "tick {}", world.tick);
    let _ = writeln!(out, "checksum {:032x}", world.checksum());
    let _ = writeln!(out, "\n# part hashes");
    for (name, h) in parts {
        let _ = writeln!(out, "{name:<12} {h:032x}");
    }
    let sections: [(&str, String); 12] = [
        ("rng", format!("{:#?}", world.rng)),
        ("wind", format!("{:#?}", world.wind)),
        ("teams", format!("{:#?}", world.teams)),
        ("worms", format!("{:#?}", world.worms)),
        ("projectiles", format!("{:#?}", world.projectiles)),
        ("objects", format!("{:#?}", world.objects)),
        ("crates", format!("{:#?}", world.crates)),
        ("fires", format!("{:#?}", world.fires)),
        ("env", format!("{:#?}", world.env)),
        ("prev_input", format!("{:#?}", world.prev_input)),
        ("active", format!("{:#?}", world.active)),
        ("turn", format!("{:#?}", world.turn)),
    ];
    for (name, body) in sections {
        let _ = writeln!(out, "\n# {name}\n{body}");
    }
    out
}

/// The report text for `report.txt`.
pub fn report_text(header: &ReplayHeader, info: &DesyncInfo, labels: &[&str]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Desync at tick {}.", info.tick);
    let _ = writeln!(
        out,
        "seed {} · sim version {} · content {:032x} · scheme {:032x}",
        header.seed, header.sim_version, header.content_hash, header.scheme_hash
    );
    let _ = writeln!(out, "\nChecksums at tick {}:", info.tick);
    for (i, v) in info.values.iter().enumerate() {
        let name = header.players.get(i).map_or("?", |p| p.name.as_str());
        let v = v.map_or_else(|| "(not reported)".into(), |v| format!("{v:032x}"));
        let _ = writeln!(out, "  player {i} ({name}): {v}");
    }
    let _ = writeln!(out, "\nFiles:");
    let _ = writeln!(
        out,
        "  replay.ttrp: the match as this peer stepped it. Reproduce with\n    cargo xtask verify-replay replay.ttrp"
    );
    for l in labels {
        let _ = writeln!(out, "  state-{l}.txt: that peer's world, part hashes first");
    }
    let _ = writeln!(
        out,
        "\nCompare the part hashes in each peer's state file to see which part diverged."
    );
    out
}

/// Write a dump into a new directory `root/name` and return its path. `replay` is the
/// finished replay of what this process stepped; `states` labels each world it holds.
pub fn write_dump(
    root: &Path,
    name: &str,
    header: &ReplayHeader,
    info: &DesyncInfo,
    replay: &[u8],
    states: &[(&str, &World)],
) -> io::Result<PathBuf> {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir)?;
    let labels: Vec<&str> = states.iter().map(|(l, _)| *l).collect();
    std::fs::write(dir.join("report.txt"), report_text(header, info, &labels))?;
    std::fs::write(dir.join("replay.ttrp"), replay)?;
    for (label, world) in states {
        std::fs::write(dir.join(format!("state-{label}.txt")), state_report(world))?;
    }
    Ok(dir)
}

/// A directory name for a dump: the tick and a caller-supplied time stamp (seconds since
/// the Unix epoch), so dumps sort by time and never collide within a match.
pub fn dump_name(info: &DesyncInfo, unix_secs: u64) -> String {
    format!("{unix_secs}-tick{}", info.tick)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{initial_world, PlayerInfo, ReplayWriter};
    use tt_proto::TeamId;
    use tt_sim::Content;

    #[test]
    fn a_dump_has_a_report_a_replay_and_each_state() {
        let content = Content::default();
        let header = ReplayHeader::new(
            &content,
            7,
            vec![
                PlayerInfo {
                    name: "Ann".into(),
                    team: TeamId(0),
                },
                PlayerInfo {
                    name: "Bo".into(),
                    team: TeamId(1),
                },
            ],
        );
        let a = initial_world(&header, &content);
        let mut b = a.clone();
        b.tick += 1;
        let replay = ReplayWriter::new(Vec::new(), &header)
            .unwrap()
            .finish(0, a.checksum())
            .unwrap();
        let info = DesyncInfo {
            tick: 30,
            values: vec![Some(1), None],
        };
        let root = std::env::temp_dir().join(format!("tt-desync-{}", std::process::id()));
        let dir = write_dump(
            &root,
            &dump_name(&info, 1),
            &header,
            &info,
            &replay,
            &[("a", &a), ("b", &b)],
        )
        .unwrap();
        assert!(dir.ends_with("1-tick30"));
        let report = std::fs::read_to_string(dir.join("report.txt")).unwrap();
        assert!(report.contains("Desync at tick 30."), "{report}");
        assert!(report.contains("player 0 (Ann): 00000000000000000000000000000001"));
        assert!(report.contains("player 1 (Bo): (not reported)"));
        let read = crate::read(&std::fs::read(dir.join("replay.ttrp")).unwrap()[..]).unwrap();
        assert_eq!(read.header, header);
        let (sa, sb) = (
            std::fs::read_to_string(dir.join("state-a.txt")).unwrap(),
            std::fs::read_to_string(dir.join("state-b.txt")).unwrap(),
        );
        // The part hashes point at the part that differs, and only that one.
        let hashes = |s: &str| -> Vec<String> {
            s.lines()
                .skip_while(|l| !l.starts_with("# part hashes"))
                .skip(1)
                .take_while(|l| !l.is_empty())
                .map(String::from)
                .collect()
        };
        let differ: Vec<String> = hashes(&sa)
            .iter()
            .zip(hashes(&sb))
            .filter(|(x, y)| *x != y)
            .map(|(x, _)| x.split_whitespace().next().unwrap().to_string())
            .collect();
        assert_eq!(differ, ["tick"]);
        std::fs::remove_dir_all(&root).ok();
    }
}
