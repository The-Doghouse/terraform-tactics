//! `cargo xtask ai-duel`: win-rate harness for AI tiers (#54, §9.4). Two AIs play full
//! matches on generated maps, switching sides every game. A match that runs past the tick
//! cap goes to the team with more health left.

use anyhow::{bail, Result};
use tt_ai::{AiPlayer, Profile};
use tt_proto::{MapParams, MapSize, MapTypeId, PlayerId, TeamId, ThemeId, TickInput};
use tt_replay::{PlayerInfo, ReplayHeader};
use tt_sim::turn::TurnPhase;

pub fn run(args: &[String]) -> Result<()> {
    let mut a = 5u8;
    let mut b = 1u8;
    let mut games = 10u64;
    let mut map = String::from("classic_hills");
    let mut it = args.iter();
    while let Some(x) = it.next() {
        let flag = x.clone();
        let mut val = || -> Result<String> {
            it.next()
                .filter(|v| !v.starts_with("--"))
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("ai-duel: {flag} needs a value"))
        };
        match x.as_str() {
            "--a" => a = val()?.parse()?,
            "--b" => b = val()?.parse()?,
            "--games" => games = val()?.parse()?,
            "--map" => map = val()?,
            _ => bail!("usage: ai-duel [--a TIER] [--b TIER] [--games N] [--map TYPE]"),
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../content");
    let content = tt_content::load::load_dir(&root)
        .map_err(|e| anyhow::anyhow!("content: {e}"))?
        .0
        .for_preset("intermediate")
        .map_err(|e| anyhow::anyhow!("scheme: {e}"))?;
    let (mut wins_a, mut wins_b, mut draws) = (0, 0, 0);
    let started = std::time::Instant::now();
    for g in 0..games {
        let mut h = ReplayHeader::new(
            &content,
            g,
            (0..2)
                .map(|t| PlayerInfo {
                    name: format!("P{t}"),
                    team: TeamId(t),
                })
                .collect(),
        );
        h.map_params = Some(MapParams {
            map_type: MapTypeId(map.clone()),
            theme: ThemeId("grassland".into()),
            size: MapSize::Small,
            seed: g,
            water_level: tt_proto::Fx::from_ratio(1, 10),
            cavern: false,
            object_density: tt_proto::Fx::ZERO,
            bridges: 0,
            custom: Default::default(),
        });
        let mut w = tt_replay::initial_world(&h, &content);
        // A plays team 0 on even games and team 1 on odd ones.
        let a_team = (g % 2) as u8;
        let mut ais = [
            AiPlayer::new(
                Profile::for_difficulty(if a_team == 0 { a } else { b }),
                g * 2 + 1,
            ),
            AiPlayer::new(
                Profile::for_difficulty(if a_team == 1 { a } else { b }),
                g * 2 + 2,
            ),
        ];
        let winner = loop {
            if let TurnPhase::MatchOver { winner } = w.turn.phase {
                break winner;
            }
            if w.tick > 90_000 {
                let hp = |t: u8| {
                    w.worms
                        .iter()
                        .filter(|(_, x)| x.team == TeamId(t) && x.is_alive())
                        .map(|(_, x)| x.health.raw())
                        .sum::<i64>()
                };
                break match hp(0).cmp(&hp(1)) {
                    std::cmp::Ordering::Greater => Some(TeamId(0)),
                    std::cmp::Ordering::Less => Some(TeamId(1)),
                    std::cmp::Ordering::Equal => None,
                };
            }
            let mut input = TickInput::empty(w.tick, 2);
            for (p, ai) in ais.iter_mut().enumerate() {
                input.players[p] = ai.input(&w, &content, PlayerId(p as u8), 2);
            }
            w.step(&input, &content);
            w.events.drain().for_each(drop);
        };
        let result = match winner {
            Some(TeamId(t)) if t == a_team => {
                wins_a += 1;
                "A"
            }
            Some(_) => {
                wins_b += 1;
                "B"
            }
            None => {
                draws += 1;
                "draw"
            }
        };
        println!("game {g}: {result} (tick {})", w.tick);
    }
    println!(
        "ai-duel: tier {a} vs tier {b} on {map}: A {wins_a}, B {wins_b}, draws {draws} ({games} games, {:.1}s)",
        started.elapsed().as_secs_f64()
    );
    Ok(())
}
