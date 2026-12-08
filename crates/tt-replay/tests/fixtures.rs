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
    tt_content::load::workspace_content()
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
    let content = tt_replay::match_content(&replay.header, &content()).expect("match content");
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
        ("weapon-turnip-bomb.ttrp", "turnip_bomb", 1),
        ("weapon-thunder-grenade.ttrp", "thunder_grenade", 1),
        ("weapon-sticky-bomb.ttrp", "sticky_bomb", 3),
        ("weapon-shotgun.ttrp", "shotgun", 4),
        ("weapon-handgun.ttrp", "handgun", 4),
        ("weapon-smg.ttrp", "smg", 3),
        ("weapon-minigun.ttrp", "minigun", 2),
        ("weapon-longbow.ttrp", "longbow", 3),
        ("weapon-railgun.ttrp", "railgun", 1),
        ("weapon-uppercut.ttrp", "uppercut", 3),
        ("weapon-flame-fist.ttrp", "flame_fist", 2),
        ("weapon-baseball-bat.ttrp", "baseball_bat", 1),
        ("weapon-nudge.ttrp", "nudge", 3),
        ("weapon-dynamite.ttrp", "dynamite", 1),
        ("weapon-air-strike.ttrp", "air_strike", 1),
        ("weapon-carpet-bomb.ttrp", "carpet_bomb", 1),
        ("weapon-brick-strike.ttrp", "brick_strike", 1),
        ("weapon-mine.ttrp", "mine", 1),
        ("weapon-proximity-charge.ttrp", "proximity_charge", 1),
        ("weapon-landmine-cluster.ttrp", "landmine_cluster", 1),
        ("weapon-mine-strike.ttrp", "mine_strike", 1),
        ("weapon-health-boost.ttrp", "health_boost", 1),
        ("weapon-flamethrower.ttrp", "flamethrower", 2),
        ("weapon-freeze-ray.ttrp", "freeze_ray", 1),
        ("weapon-acid-flask.ttrp", "acid_flask", 2),
        ("weapon-lightning-rod.ttrp", "lightning_rod", 1),
        ("weapon-lava-bomb.ttrp", "lava_bomb", 1),
        ("weapon-napalm-strike.ttrp", "napalm_strike", 1),
        ("weapon-girder.ttrp", "girder", 1),
        ("weapon-bridge-kit.ttrp", "bridge_kit", 1),
        ("weapon-drill.ttrp", "drill", 1),
        ("weapon-blowtorch.ttrp", "blowtorch", 1),
        ("weapon-pneumatic-drill.ttrp", "pneumatic_drill", 1),
        ("weapon-teleport.ttrp", "teleport", 1),
        ("weapon-self-destruct.ttrp", "self_destruct", 1),
        ("weapon-grapple-rope.ttrp", "grapple_rope", 1),
        ("weapon-bungee.ttrp", "bungee", 1),
        ("weapon-jetpack.ttrp", "jetpack", 1),
        ("weapon-parachute.ttrp", "parachute", 1),
        ("weapon-low-gravity.ttrp", "low_gravity", 1),
        ("weapon-tsunami.ttrp", "tsunami", 1),
        ("weapon-doomsday.ttrp", "doomsday", 1),
        ("weapon-meteor-shower.ttrp", "meteor_shower", 1),
        ("weapon-nuclear-test.ttrp", "nuclear_test", 1),
        ("weapon-earthquake-in-a-can.ttrp", "earthquake_in_a_can", 1),
        ("weapon-anvil-drop.ttrp", "anvil_drop", 1),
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
        // Mine weapons place mines (which go off only if someone comes near).
        let mines = [
            "mine",
            "proximity_charge",
            "landmine_cluster",
            "mine_strike",
        ];
        if mines.contains(&weapon) {
            let triggered = ev
                .iter()
                .filter(|e| matches!(e, SimEvent::MineTriggered { .. }))
                .count();
            let placed = world.objects.iter().count() + triggered;
            assert!(placed >= fired, "{name}: {placed} mines for {fired} uses");
        }
        // Weapons whose effects are not explosions (push, mines, heal, fire, ice).
        let no_blast = [
            "nudge",
            "health_boost",
            "flamethrower",
            "freeze_ray",
            "napalm_strike",
            "girder",
            "bridge_kit",
            "pneumatic_drill",
            "blowtorch",
            "teleport",
            "grapple_rope",
            "bungee",
            "jetpack",
            "parachute",
            "low_gravity",
            "tsunami",
            "nuclear_test",
            "earthquake_in_a_can",
        ];
        if !no_blast.contains(&weapon) && !mines.contains(&weapon) {
            assert!(
                booms >= fired / 2,
                "{name}: {booms} explosions for {fired} shots"
            );
        }
        // Air strikes drop five bodies per call.
        if (weapon.ends_with("_strike") || weapon == "carpet_bomb")
            && !mines.contains(&weapon)
            && !no_blast.contains(&weapon)
        {
            assert!(
                booms >= fired * 3,
                "{name}: {booms} explosions for {fired} strikes"
            );
        }
        // Fragments come in whole bursts (a shell that leaves the map never bursts).
        let fragment = match weapon {
            "mortar" => Some(("cluster_fragment", 6)),
            "cluster_bomb" => Some(("cluster_fragment", 5)),
            "turnip_bomb" => Some(("turnip_fragment", 5)),
            _ => None,
        };
        if let Some((f, per_burst)) = fragment {
            let fid = content.weapons.id_of(f).expect(f);
            let spawned = ev
                .iter()
                .filter(
                    |e| matches!(e, SimEvent::ProjectileSpawned { weapon, .. } if *weapon == fid),
                )
                .count();
            assert!(
                spawned >= per_burst && spawned % per_burst == 0 && spawned <= fired * per_burst,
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

#[test]
fn scheme_fixtures_run_under_their_scheme() {
    let base = content();
    // Pro: 30 s turns, drifting wind, turnip bomb overridden to 50 damage and 5 fragments.
    let replay = fixture("scheme-pro-turnip.ttrp");
    assert_eq!(
        replay.header.scheme.as_ref().map(|s| s.id.as_str()),
        Some("pro")
    );
    let mc = tt_replay::match_content(&replay.header, &base).expect("scheme builds");
    let world = tt_replay::initial_world(&replay.header, &mc);
    assert_eq!(world.rules.turn.turn_ticks, 30 * 60);
    assert!(world.rules.wind.drift > tt_proto::Fx::ZERO);
    let banana = mc.weapons.id_of("turnip_bomb").expect("banana");
    assert_eq!(
        banana,
        base.weapons.id_of("turnip_bomb").expect("b"),
        "ids stable"
    );
    let damage = mc
        .weapons
        .get(banana)
        .expect("b")
        .effects
        .iter()
        .find_map(|e| match e {
            tt_content::weapon::EffectSpec::Explosion(x) => Some(x.damage),
            _ => None,
        });
    assert_eq!(damage, Some(tt_proto::Fx::from_int(50)));
    let (_, ev) = events_of("scheme-pro-turnip.ttrp");
    let fired = ev
        .iter()
        .filter(|e| matches!(e, SimEvent::Fired { weapon, .. } if *weapon == banana))
        .count();
    // pro sets turnip_bomb's damage, so it runs its own scaled copy of the fragment (#174):
    // 60 × 50/75 = 40.
    let frag = mc.weapons.id_of("~turnip_bomb/turnip_fragment").expect("f");
    let frag_damage = mc
        .weapons
        .get(frag)
        .expect("f")
        .effects
        .iter()
        .find_map(|e| match e {
            tt_content::weapon::EffectSpec::Explosion(x) => Some(x.damage),
            _ => None,
        });
    assert_eq!(frag_damage, Some(tt_proto::Fx::from_int(40)));
    let spawned = ev
        .iter()
        .filter(|e| matches!(e, SimEvent::ProjectileSpawned { weapon, .. } if *weapon == frag))
        .count();
    assert!(fired >= 1);
    assert_eq!(spawned, fired * 5, "cluster_count override");

    // Survivor: four teams of one 200-HP worm.
    let replay = fixture("scheme-survivor-4p.ttrp");
    let mc = tt_replay::match_content(&replay.header, &base).expect("scheme builds");
    let world = tt_replay::initial_world(&replay.header, &mc);
    assert_eq!(world.teams.len(), 4);
    assert_eq!(world.worms.iter().count(), 4);
    assert!(world
        .worms
        .iter()
        .all(|(_, w)| w.health == tt_proto::Fx::from_int(200)));
}

#[test]
fn a_tampered_scheme_is_refused() {
    let base = content();
    let mut replay = fixture("scheme-pro-turnip.ttrp");
    if let Some(s) = &mut replay.header.scheme {
        s.rules.turn_time_s = 90.0; // a peer with different rules
    }
    assert!(matches!(
        tt_replay::match_content(&replay.header, &base),
        Err(tt_replay::VerifyError::SchemeHash { .. })
    ));
}

#[test]
fn objects_match_has_mines_and_barrels() {
    let base = content();
    let replay = fixture("objects-match.ttrp");
    let mc = tt_replay::match_content(&replay.header, &base).expect("content");
    let world = tt_replay::initial_world(&replay.header, &mc);
    let kinds: std::collections::BTreeSet<_> = world.objects.iter().map(|(_, o)| o.kind).collect();
    assert!(world.objects.iter().count() >= 5);
    assert_eq!(kinds.len(), 2, "mines and barrels");
    let (end, _) = events_of("objects-match.ttrp");
    assert_eq!(end.diagnostics.saturations, 0);
}

#[test]
fn crazy_crates_drop_crates() {
    let (world, ev) = events_of("scheme-crazy-crates.ttrp");
    let dropped = ev
        .iter()
        .filter(|e| matches!(e, SimEvent::CrateDropped { .. }))
        .count();
    let turns = ev
        .iter()
        .filter(|e| matches!(e, SimEvent::TurnStarted { .. }))
        .count();
    assert!(turns >= 5, "{turns} turns");
    // The recording may stop in the pause after a crate drops, before the turn starts.
    assert!(
        dropped + 1 == turns || dropped == turns,
        "rate 1.0: a crate before every turn but the first ({dropped} crates, {turns} turns)"
    );
    assert_eq!(world.diagnostics.saturations, 0);
}

#[test]
fn a_fallen_team_drops_a_donor_card() {
    // #567: under intermediate (donor cards on), the first team out leaves its weapons.
    let (world, ev) = events_of("scheme-donor-3p.ttrp");
    let donors: Vec<_> = world
        .crates
        .iter()
        .filter(|(_, c)| matches!(c.contents, tt_proto::CrateContents::Donor(_)))
        .collect();
    let collected = ev.iter().any(|e| {
        matches!(
            e,
            SimEvent::CrateCollected {
                contents: tt_proto::CrateContents::Donor(_),
                ..
            }
        )
    });
    assert!(
        !donors.is_empty() || collected,
        "a donor card dropped (and maybe was taken)"
    );
    assert_eq!(world.diagnostics.saturations, 0);
}

#[test]
fn blast_zone_has_telegraphed_environmental_events() {
    let (world, ev) = events_of("scheme-blast-zone.ttrp");
    let announced = ev
        .iter()
        .filter(|e| matches!(e, SimEvent::EnvAnnounced { .. }))
        .count();
    let started = ev
        .iter()
        .filter(|e| matches!(e, SimEvent::EnvStarted { .. }))
        .count();
    assert!(started >= 1, "{announced} announced, {started} started");
    assert!(announced >= started, "never a surprise");
    assert_eq!(world.diagnostics.saturations, 0);
}

#[test]
fn a_match_that_cant_be_built_is_reported_not_idled() {
    // A fixture whose map type doesn't exist used to verify as checksum mismatches against an
    // idle 128×128 world; now the cause is the error (#178).
    let content = content();
    let mut replay = fixture("hotseat-match-3p.ttrp");
    let map = replay.header.map_params.as_mut().expect("a generated map");
    map.map_type = tt_proto::MapTypeId("no_such_map".into());
    let err = tt_replay::try_initial_world(&replay.header, &content).expect_err("no such map");
    assert!(matches!(err, tt_replay::InitError::Map(_)), "{err}");
    let v = tt_replay::verify(&replay, &content).expect_err("not verifiable");
    assert!(v.to_string().contains("map generation failed"), "{v}");
}
