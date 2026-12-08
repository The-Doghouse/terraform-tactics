//! All-AI matches through the authority: every client agrees, the log replays exactly, and
//! it holds up under loss.

use tt_proto::{MapParams, MapSize, MapTypeId, TeamId, ThemeId};
use tt_replay::{PlayerInfo, ReplayHeader};
use tt_server::soak::{run, Clients, SoakConfig};
use tt_sim::Content;

fn base() -> Content {
    tt_content::load::workspace_content()
}

fn content() -> Content {
    base().for_preset("intermediate").expect("preset")
}

fn cfg(c: &Content, teams: u8, clients: Clients, loss: u32, ticks: u64) -> SoakConfig {
    let mut header = ReplayHeader::new(
        c,
        5,
        (0..teams)
            .map(|t| PlayerInfo {
                name: format!("AI {t}"),
                team: TeamId(t),
            })
            .collect(),
    );
    header.map_params = Some(MapParams {
        map_type: MapTypeId("classic_hills".into()),
        theme: ThemeId("grassland".into()),
        size: MapSize::Small,
        seed: 5,
        water_level: tt_proto::Fx::from_ratio(1, 10),
        cavern: false,
        object_density: tt_proto::Fx::ZERO,
        bridges: 0,
        custom: Default::default(),
    });
    SoakConfig {
        ai_level: 2,
        clients,
        max_ticks: ticks,
        loss_per_mille: loss,
        checksum_interval: 30,
        ..SoakConfig::new(header)
    }
}

/// Re-simulate the authority's log on a fresh world: it must land on the same checksum.
fn replay_matches(cfg: &SoakConfig, c: &Content, r: &tt_server::soak::SoakReport) {
    let mut w = tt_replay::initial_world(&cfg.header, c);
    for f in &r.log {
        w.step(f, c);
    }
    assert_eq!(w.tick, r.ticks);
    assert_eq!(w.checksum(), r.checksum);
}

#[test]
fn per_player_clients_agree_and_the_log_replays() {
    let c = content();
    let cfg = cfg(&c, 3, Clients::PerPlayer, 0, 3000);
    let r = run(&cfg, &c).expect("run");
    assert!(r.agree);
    assert!(r.turns >= 3, "turns {}", r.turns);
    assert!(r.ticks >= 1500, "ticks {}", r.ticks);
    assert_eq!(r.stats.forced_closes, 0);
    assert!(r.desync.is_none() && r.dump.is_none());
    replay_matches(&cfg, &c, &r);
}

#[test]
fn one_hot_seat_client_matches_per_player_clients() {
    // Same match, different client layout: the input timing is identical (same delay), so
    // the matches are identical too.
    let c = content();
    let a = run(&cfg(&c, 2, Clients::One, 0, 1500), &c).expect("one");
    let b = run(&cfg(&c, 2, Clients::PerPlayer, 0, 1500), &c).expect("each");
    assert!(a.agree && b.agree);
    assert_eq!((a.ticks, a.checksum), (b.ticks, b.checksum));
}

#[test]
fn lossy_network_still_agrees() {
    let c = content();
    let cfg = cfg(&c, 2, Clients::PerPlayer, 200, 2000);
    let r = run(&cfg, &c).expect("run");
    assert!(r.agree);
    assert!(r.ticks >= 1000, "ticks {}", r.ticks);
    replay_matches(&cfg, &c, &r);
}

#[test]
fn latency_and_loss_still_agree() {
    // #52: 200 ms RTT (100 ms each way, plus up to 20 ms jitter on datagrams) and 1% loss,
    // at real-time pace. Every peer still agrees, and the log replays.
    let c = content();
    let mut cfg = cfg(&c, 4, Clients::PerPlayer, 10, 2400);
    cfg.latency_ms = 100;
    cfg.jitter_ms = 20;
    let r = run(&cfg, &c).expect("run");
    assert!(r.agree, "{:?}", r.desync);
    assert!(r.ticks >= 2000, "the delay keeps up: {} ticks", r.ticks);
    assert!(r.turns >= 2, "turns {}", r.turns);
    replay_matches(&cfg, &c, &r);
}

/// The Phase 5 exit criterion (§18), as a soak: 8 players, 200 ms RTT, 1% loss, 50 turns,
/// zero desyncs. Slow (minutes in release): `cargo test -p tt-server --release --test soak
/// -- --ignored`, or `tt-server --headless --teams 8 --latency 100 --loss 10`.
#[test]
#[ignore]
fn phase_5_exit_eight_players_200ms_1pct_loss_50_turns() {
    let c = content();
    let mut cfg = cfg(&c, 8, Clients::PerPlayer, 10, 60 * 60 * 60);
    cfg.latency_ms = 100;
    cfg.jitter_ms = 20;
    let mut turns = 0;
    let r = run(&cfg, &c).expect("run");
    turns += r.turns;
    assert!(r.agree, "{:?}", r.desync);
    assert!(turns >= 50 || r.over, "{turns} turns in {} ticks", r.ticks);
    if r.over {
        assert_eq!(r.phase, tt_net::Phase::PostMatch);
    }
}

#[test]
fn a_dropped_player_pauses_the_match_then_another_peers_ai_takes_over() {
    // §12.5: client 2 goes silent at tick 600. The match pauses after the peer timeout,
    // then the authority drops it and client 0 (the lowest connected peer) adopts its
    // player; play continues and the survivors agree.
    let c = content();
    let mut cfg = cfg(&c, 3, Clients::PerPlayer, 0, 3000);
    cfg.drop_client = Some((2, 600));
    cfg.peer_timeout_ms = 500;
    cfg.pause_grace_ms = 2000;
    let r = run(&cfg, &c).expect("run");
    assert!(r.agree, "{:?}", r.desync);
    assert_eq!((r.stats.pauses, r.stats.drops), (1, 1), "{:?}", r.stats);
    assert!(
        r.ticks >= 2500,
        "play went on after the drop: {} ticks",
        r.ticks
    );
    // After the takeover (about tick 750: the drop at 600, the 0.5 s timeout, the 2 s grace),
    // player 2 is played again (by client 0's AI): its input changes. Checked from 900, just after
    // the takeover, so the window holds player 2's next turn whatever the map.
    let after: Vec<_> = r.log[900..].iter().map(|f| f.players[2].clone()).collect();
    assert!(
        after.windows(2).any(|w| w[0] != w[1]) || after.iter().any(|i| i.command.is_some()),
        "nobody plays the dropped player"
    );
    replay_matches(&cfg, &c, &r);
}

#[test]
fn a_late_spectator_fast_forwards_and_agrees() {
    // §12.5 late join (#236): a spectator says hello at tick 1500, gets the setup and the
    // whole input log, fast-forwards from tick 0, and matches the players' checksums.
    let c = content();
    let mut cfg = cfg(&c, 2, Clients::PerPlayer, 50, 3000);
    cfg.spectate_at = Some(1500);
    let r = run(&cfg, &c).expect("run");
    assert!(r.agree, "{:?}", r.desync);
    assert_eq!(r.peers, 3, "two players and the spectator");
    assert!(
        r.spectator_ticks >= 2900,
        "it caught up: {}",
        r.spectator_ticks
    );
}

#[test]
fn a_run_that_never_steps_reports_a_hang() {
    // #190: with every datagram lost nothing steps; the run used to end "agree=true".
    let c = content();
    let cfg = cfg(&c, 2, Clients::PerPlayer, 1000, 2000);
    let r = run(&cfg, &c).expect("run");
    assert!(r.hung, "ticks {}", r.ticks);
    assert!(!r.over);
}

#[test]
fn a_match_that_cant_be_built_is_an_error() {
    // #190: a bad map type used to give an idle world and a "successful" run.
    let c = content();
    let mut cfg = cfg(&c, 2, Clients::PerPlayer, 0, 600);
    if let Some(m) = cfg.header.map_params.as_mut() {
        m.map_type = MapTypeId("nonsense".into());
    }
    let e = run(&cfg, &c).expect_err("no such map");
    assert!(e.to_string().contains("match setup"), "{e}");
}

#[test]
fn a_match_played_to_the_end_reaches_post_match() {
    let c = content();
    let mut cfg = cfg(&c, 2, Clients::PerPlayer, 0, 60 * 60 * 20);
    cfg.ai_level = 4;
    // A decisive seed: this tests the session reaching PostMatch, not balance. Without
    // sudden death (#179) a stalemate can run for hundreds of turns (seed 5: 382).
    cfg.header.seed = 7;
    if let Some(m) = cfg.header.map_params.as_mut() {
        m.seed = 7;
    }
    let r = run(&cfg, &c).expect("run");
    assert!(r.over, "no winner in {} ticks", r.ticks);
    assert!(r.agree);
    assert_eq!(r.phase, tt_net::Phase::PostMatch);
}

#[test]
fn an_injected_desync_halts_the_match_and_dumps_every_state() {
    let c = content();
    let mut cfg = cfg(&c, 2, Clients::PerPlayer, 0, 3000);
    cfg.inject_desync = Some((1, 100));
    let root = std::env::temp_dir().join(format!("tt-soak-desync-{}", std::process::id()));
    cfg.desync_dir = Some(root.clone());
    let r = run(&cfg, &c).expect("run");
    assert!(!r.agree);
    let d = r.desync.as_ref().expect("the host reported it");
    // Checksums every 30 ticks: the first after the nudge at 100 is 120.
    assert_eq!(d.tick, 120);
    assert_eq!(d.values.len(), 2);
    assert_ne!(d.values[0], d.values[1]);
    assert!(r.ticks < 3000, "the match halted ({} ticks)", r.ticks);
    let dir = r.dump.as_ref().expect("dumped");
    let report = std::fs::read_to_string(dir.join("report.txt")).unwrap();
    assert!(report.contains("Desync at tick 120."), "{report}");
    let state = |i: usize| std::fs::read_to_string(dir.join(format!("state-peer{i}.txt"))).unwrap();
    let rng = |s: &str| {
        s.lines()
            .find(|l| l.starts_with("rng "))
            .unwrap()
            .to_string()
    };
    assert_ne!(
        rng(&state(0)),
        rng(&state(1)),
        "the dumps show the RNG diverged"
    );
    // The replay is client 0's view, which still verifies.
    let replay = tt_replay::read(&std::fs::read(dir.join("replay.ttrp")).unwrap()[..]).unwrap();
    tt_replay::verify(&replay, &base()).expect("client 0's replay verifies");
    std::fs::remove_dir_all(&root).ok();
}
