//! Sudden death (§4.3 `SuddenDeathCheck`, §14 `sudden_death`): after a set number of turns,
//! or once the round time limit runs out, the match is forced towards an end.
//!
//! When it starts, `HealthTo1` drops every living worm to 1 HP, and `Armageddon` starts
//! the meteor event on every following turn. In every mode the sea then rises
//! `rise` px at each turn end, so a stalemate can't last forever. The HUD telegraphs it
//! ([`turns_until`]) before it lands, as with environmental events.

use crate::worm::{self, MovementMode};
use crate::World;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;
use tt_proto::{DamageSource, SimEvent, WormId};

/// What sudden death does when it starts (the sea rises in every mode).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SuddenDeathKind {
    /// Only the rising sea.
    WaterRise,
    /// Every worm drops to 1 HP.
    HealthTo1,
    /// Meteors fall every turn.
    Armageddon,
}

/// Sudden-death settings (state; from the scheme, off without one).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SuddenDeathRules {
    /// `None`: never.
    pub mode: Option<SuddenDeathKind>,
    /// Starts once this many turns have been played (0 = no turn trigger).
    pub trigger_turn: u32,
    /// Starts once the match has run this many ticks (0 = no time limit).
    pub round_ticks: u64,
    /// Sea rise per turn once started, px.
    pub rise: Fx,
    /// The meteor event `Armageddon` starts (`content/effects/armageddon.ron`).
    pub armageddon: Option<u16>,
}

/// Turns until sudden death starts: `Some(0)` once it has, `None` if it never will or the
/// time limit, not a turn count, will start it.
pub fn turns_until(world: &World) -> Option<u32> {
    let r = &world.rules.sudden_death;
    r.mode?;
    if world.turn.sudden_death {
        return Some(0);
    }
    (r.trigger_turn > 0).then(|| r.trigger_turn.saturating_sub(world.turn.turn_number).max(1))
}

/// The `SuddenDeathCheck` phase, between a turn's end and the crate drop.
pub(crate) fn check_phase(world: &mut World) {
    let r = world.rules.sudden_death.clone();
    let Some(mode) = r.mode else {
        return;
    };
    if !world.turn.sudden_death {
        let by_turn = r.trigger_turn > 0 && world.turn.turn_number >= r.trigger_turn;
        let by_time = r.round_ticks > 0 && world.tick >= r.round_ticks;
        if !(by_turn || by_time) {
            return;
        }
        world.turn.sudden_death = true;
        world.events.push(SimEvent::SuddenDeath);
        if mode == SuddenDeathKind::HealthTo1 {
            let ids: alloc::vec::Vec<WormId> = world.worms.iter().map(|(id, _)| id).collect();
            for id in ids {
                if let Some(w) = world.worms.get_mut(id) {
                    if w.motion.mode != MovementMode::Dead && w.health > Fx::ONE {
                        let cut = w.health - Fx::ONE;
                        // Riders are shielded from damage; sudden death reaches them too.
                        let riding = w.motion.mode == MovementMode::Riding;
                        if riding {
                            w.health = Fx::ONE;
                        } else {
                            worm::damage(w, id, cut, DamageSource::SuddenDeath, &mut world.events);
                        }
                    }
                }
            }
        }
    }
    if mode == SuddenDeathKind::Armageddon {
        if let Some(event) = r.armageddon {
            crate::environment::start_now(world, event);
        }
    }
    let t = &mut world.terrain;
    t.water_level = (t.water_level - r.rise).max(Fx::ZERO);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::TurnPhase;
    use alloc::vec::Vec;
    use std::path::Path;
    use tt_content::Content;
    use tt_proto::TickInput;

    fn content(preset: &str) -> Content {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        let base = tt_content::load::load_dir(&root).expect("content").0;
        base.for_preset(preset).expect("scheme")
    }

    fn world(c: &Content) -> World {
        let mut t = tt_terrain::Terrain::new(512, 256, &tt_terrain::MaterialTable::standard());
        for x in 0..512 {
            for y in 200..256 {
                t.set(x, y, tt_terrain::materials::SOIL);
            }
        }
        t.water_level = Fx::from_int(250);
        t.finish_tick();
        let mut w = World::with_terrain(3, c, t);
        let teams = [
            crate::turn::TeamSetup {
                player: tt_proto::PlayerId(0),
                worms: 1,
            },
            crate::turn::TeamSetup {
                player: tt_proto::PlayerId(1),
                worms: 1,
            },
        ];
        let spawns = [
            tt_proto::IVec2::new(100, 190),
            tt_proto::IVec2::new(400, 190),
        ];
        let hp = Fx::from_int(150);
        w.setup_match(&teams, &spawns, hp).expect("setup");
        w
    }

    /// Pass turns with `SkipTurn` until `n` turns have been played.
    fn play(w: &mut World, c: &Content, turns: u32) -> Vec<SimEvent> {
        let mut ev = Vec::new();
        for _ in 0..200_000 {
            if w.turn.turn_number > turns || matches!(w.turn.phase, TurnPhase::MatchOver { .. }) {
                break;
            }
            let mut input = TickInput::empty(w.tick, 2);
            if matches!(w.turn.phase, TurnPhase::Aim | TurnPhase::Ready { .. }) {
                for p in &mut input.players {
                    p.command = Some(tt_proto::Command::SkipTurn);
                }
            }
            w.step(&input, c);
            ev.extend(w.events.drain());
        }
        ev
    }

    #[test]
    fn survivor_drops_everyone_to_1_hp_at_turn_20_and_the_sea_rises() {
        let c = content("survivor");
        let mut w = world(&c);
        assert_eq!(w.rules.sudden_death.mode, Some(SuddenDeathKind::HealthTo1));
        play(&mut w, &c, 18);
        assert_eq!(turns_until(&w), Some(1), "telegraphed");
        assert!(w.worms.iter().all(|(_, x)| x.health > Fx::ONE));
        let sea = w.terrain.water_level;
        let ev = play(&mut w, &c, 21);
        assert!(ev.contains(&SimEvent::SuddenDeath));
        assert_eq!(turns_until(&w), Some(0));
        assert!(w.worms.iter().all(|(_, x)| x.health == Fx::ONE));
        assert!(w.terrain.water_level < sea, "the sea rises once it starts");
    }

    #[test]
    fn the_rising_sea_ends_a_match_nobody_plays() {
        let c = content("intermediate");
        let mut w = world(&c);
        w.rules.sudden_death.trigger_turn = 4;
        w.rules.sudden_death.rise = Fx::from_int(30);
        play(&mut w, &c, 1000);
        assert!(
            matches!(w.turn.phase, TurnPhase::MatchOver { .. }),
            "{:?} after {} turns",
            w.turn.phase,
            w.turn.turn_number
        );
    }

    #[test]
    fn the_round_time_limit_starts_it_too() {
        let c = content("intermediate");
        let mut w = world(&c);
        w.rules.sudden_death.trigger_turn = 0;
        w.rules.sudden_death.round_ticks = 600;
        assert_eq!(turns_until(&w), None, "time-based: no turn count to show");
        // Turns skipped at once take a few ticks each: still before the limit.
        play(&mut w, &c, 2);
        assert!(w.tick < 600 && !w.turn.sudden_death);
        let mut turns = w.turn.turn_number;
        while w.tick < 600 {
            turns += 1;
            play(&mut w, &c, turns);
        }
        play(&mut w, &c, turns + 1);
        assert!(
            w.turn.sudden_death,
            "started at the first turn end past the limit"
        );
    }

    #[test]
    fn without_a_scheme_there_is_none() {
        let c = Content::default();
        let w = World::new(1, &c);
        assert_eq!(w.rules.sudden_death.mode, None);
        assert_eq!(turns_until(&w), None);
    }
}
