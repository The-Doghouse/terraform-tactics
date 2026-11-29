//! All-AI matches through the authority: every client agrees, the log replays exactly, and
//! it holds up under loss.

use std::path::Path;
use tt_proto::{MapParams, MapSize, MapTypeId, TeamId, ThemeId};
use tt_replay::{PlayerInfo, ReplayHeader};
use tt_server::soak::{run, Clients, SoakConfig};
use tt_sim::Content;

fn content() -> Content {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    tt_content::load::load_dir(&root)
        .expect("content")
        .0
        .for_preset("intermediate")
        .expect("preset")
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
        header,
        ai_level: 2,
        clients,
        max_ticks: ticks,
        loss_per_mille: loss,
        checksum_interval: 30,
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
