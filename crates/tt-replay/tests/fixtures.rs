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

/// Run a fixture and collect every event.
fn events_of(name: &str) -> (tt_sim::World, Vec<SimEvent>) {
    let replay = fixture(name);
    let content = content();
    let mut world = tt_replay::initial_world(&replay.header, &content);
    let mut out = Vec::new();
    for input in &replay.inputs {
        world.step(input, &content);
        out.extend(world.events.drain());
    }
    (world, out)
}

#[test]
fn weapon_fixtures_fire_their_weapon() {
    let content = content();
    for (name, weapon, min_shots) in [
        ("weapon-bazooka.ttrp", "bazooka", 3),
        ("weapon-homing-missile.ttrp", "homing_missile", 2),
        ("weapon-mortar.ttrp", "mortar", 3),
        ("weapon-grenade.ttrp", "grenade", 3),
        ("weapon-cluster-bomb.ttrp", "cluster_bomb", 3),
        ("weapon-banana-bomb.ttrp", "banana_bomb", 1),
        ("weapon-holy-hand-grenade.ttrp", "holy_hand_grenade", 1),
        ("weapon-sticky-bomb.ttrp", "sticky_bomb", 3),
        ("weapon-shotgun.ttrp", "shotgun", 4),
        ("weapon-handgun.ttrp", "handgun", 4),
        ("weapon-uzi.ttrp", "uzi", 3),
        ("weapon-minigun.ttrp", "minigun", 2),
        ("weapon-longbow.ttrp", "longbow", 3),
        ("weapon-railgun.ttrp", "railgun", 1),
        ("weapon-fire-punch.ttrp", "fire_punch", 3),
        ("weapon-dragon-ball.ttrp", "dragon_ball", 2),
        ("weapon-baseball-bat.ttrp", "baseball_bat", 1),
        ("weapon-prod.ttrp", "prod", 3),
        ("weapon-dynamite.ttrp", "dynamite", 1),
        ("weapon-air-strike.ttrp", "air_strike", 1),
        ("weapon-carpet-bomb.ttrp", "carpet_bomb", 1),
        ("weapon-mail-strike.ttrp", "mail_strike", 1),
    ] {
        let wid = content.weapons.id_of(weapon).expect(weapon);
        let (world, ev) = events_of(name);
        let fired = ev
            .iter()
            .filter(|e| matches!(e, SimEvent::Fired { weapon, .. } if *weapon == wid))
            .count();
        let booms = ev
            .iter()
            .filter(|e| matches!(e, SimEvent::Explosion { .. }))
            .count();
        assert!(fired >= min_shots, "{name}: fired {fired}");
        // The prod only pushes; everything else makes explosions.
        if weapon != "prod" {
            assert!(
                booms >= fired / 2,
                "{name}: {booms} explosions for {fired} shots"
            );
        }
        // Air strikes drop five bodies per call.
        if weapon.ends_with("_strike") || weapon == "carpet_bomb" {
            assert!(
                booms >= fired * 3,
                "{name}: {booms} explosions for {fired} strikes"
            );
        }
        // Cluster weapons scatter fragments (which may still splash into the sea).
        let fragment = match weapon {
            "mortar" | "cluster_bomb" => Some("cluster_fragment"),
            "banana_bomb" => Some("banana_fragment"),
            _ => None,
        };
        if let Some(f) = fragment {
            let fid = content.weapons.id_of(f).expect(f);
            let spawned = ev
                .iter()
                .filter(
                    |e| matches!(e, SimEvent::ProjectileSpawned { weapon, .. } if *weapon == fid),
                )
                .count();
            assert!(
                spawned >= fired * 5,
                "{name}: {spawned} fragments for {fired} shots"
            );
        }
        if weapon == "grenade" {
            assert!(
                ev.iter().any(|e| matches!(e, SimEvent::Bounced { .. })),
                "{name}: bounced"
            );
        }
        assert_eq!(world.diagnostics.saturations, 0, "{name}");
    }
}

#[test]
fn full_match_is_won_by_eliminating_a_team() {
    let (world, ev) = events_of("hotseat-full-match.ttrp");
    let winner = match world.turn.phase {
        TurnPhase::MatchOver { winner } => winner,
        p => panic!("match not over: {p:?}"),
    };
    let winner = winner.expect("a winner, not a draw");
    assert!(ev.contains(&SimEvent::MatchEnded {
        winner: Some(winner)
    }));
    let deaths = ev
        .iter()
        .filter(|e| matches!(e, SimEvent::Died { .. }))
        .count();
    assert!(deaths >= 4, "a whole team died: {deaths} deaths");
    let loser = &world.teams[1 - winner.0 as usize];
    assert!(!loser.surrendered, "won by kills, not surrender");
    assert!(loser
        .worms
        .iter()
        .all(|&w| !world.worms.get(w).expect("w").is_alive()));
    assert_eq!(world.diagnostics.saturations, 0);
}
