//! Sanity checks that fixture replays exercise what their names promise (a fixture that
//! silently idles still verifies, but protects nothing).

use std::path::Path;
use tt_proto::SimEvent;
use tt_sim::turn::TurnPhase;

fn fixture(name: &str) -> tt_replay::Replay {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/replays")
        .join(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    tt_replay::read(bytes.as_slice()).expect("parse")
}

fn content() -> tt_sim::Content {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    tt_content::load::load_dir(&root).expect("content").0
}

#[test]
fn hotseat_match_plays_turns_with_movement() {
    let replay = fixture("hotseat-match-3p.ttrp");
    let content = content();
    let mut world = tt_replay::initial_world(&replay.header, &content);
    let start: Vec<_> = world.worms.iter().map(|(_, w)| w.pos).collect();
    assert_eq!(start.len(), 12, "3 teams × 4 worms");
    let mut turns = Vec::new();
    for input in &replay.inputs {
        world.step(input, &content);
        for e in world.events.drain() {
            if let SimEvent::TurnStarted { team, .. } = e {
                turns.push(team);
            }
        }
    }
    assert!(turns.len() >= 8, "{} turns", turns.len());
    for team in 0..3 {
        assert!(turns.iter().any(|t| t.0 == team), "team {team} played");
    }
    let moved = world
        .worms
        .iter()
        .zip(&start)
        .filter(|((_, w), s)| w.pos != **s)
        .count();
    assert!(moved >= 6, "only {moved} worms moved");
    assert!(!matches!(world.turn.phase, TurnPhase::Idle));
    assert_eq!(world.diagnostics.saturations, 0);
}
