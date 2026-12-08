//! The turn's reckoning (#519, §4.3), as in Worms Armageddon: under `misc.deferredDeath` a
//! mole whose health runs out is *doomed* rather than killed ([`crate::entities::Worm::doom`]).
//! It stays in the world, so the blow that finished it can still throw it, a later blast can
//! push it into the sea, and it plays no more turns. When the turn is over and the world has
//! settled, each doomed mole in turn (worm index order) gets a beat, dies, and goes off with
//! the `death_blast` weapon. A blast that dooms a neighbour adds it to the queue, so chain
//! reactions play out; each mole dies once, so the queue ends. A doomed mole that drowns dies
//! at once, with no blast.

use crate::effects::{self, EffectCtx};
use crate::turn::TurnPhase;
use crate::world::World;
use crate::Content;
use tt_fixed::Vec2Fx;
use tt_proto::{DamageSource, WormId};

/// The beat on each doomed mole before it goes off, ticks (0.6 s): long enough for the
/// camera to get there and the player to see who it is.
pub const BEAT_TICKS: u32 = 36;

/// Some doomed mole is still waiting to go off.
pub fn pending(world: &World) -> bool {
    next(world).is_some()
}

/// The next doomed mole to go off, in worm index order.
fn next(world: &World) -> Option<WormId> {
    world
        .worms
        .iter()
        .find(|(_, w)| w.is_present() && w.doom.is_some())
        .map(|(id, _)| id)
}

/// Run the Reckoning phase for one tick (after physics; [`crate::turn`] enters it from
/// `EndTurn` while [`pending`], and hands back to `EndTurn` once nothing is left).
pub fn step(world: &mut World, content: &Content) {
    let TurnPhase::Reckoning { ticks, settling } = world.turn.phase else {
        return;
    };
    let ticks = ticks + 1;
    if settling {
        let done = world.is_quiet() || ticks >= world.rules.turn.settle_timeout_ticks;
        world.turn.phase = match (done, pending(world)) {
            (false, _) => TurnPhase::Reckoning {
                ticks,
                settling: true,
            },
            (true, true) => TurnPhase::Reckoning {
                ticks: 0,
                settling: false,
            },
            (true, false) => TurnPhase::EndTurn,
        };
        return;
    }
    let Some(id) = next(world) else {
        world.turn.phase = TurnPhase::EndTurn;
        return;
    };
    if ticks < BEAT_TICKS {
        world.turn.phase = TurnPhase::Reckoning {
            ticks,
            settling: false,
        };
        return;
    }
    // Its time is up: it dies (credited to whatever doomed it) and goes off.
    let Some(w) = world.worms.get_mut(id) else {
        return;
    };
    let source = w.doom.unwrap_or(DamageSource::Environment);
    let at = w.pos;
    crate::worm::die(w, id, source, &mut world.events);
    if let Some(blast) = world.rules.death_blast {
        let ctx = EffectCtx {
            weapon: blast,
            owner: None,
            dir: Vec2Fx::ZERO,
            immune: Some(id),
        };
        effects::run(world, content, &ctx, at);
    }
    world.turn.phase = TurnPhase::Reckoning {
        ticks: 0,
        settling: true,
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::{TeamSetup, TurnRules};
    use crate::worm::MovementMode;
    use tt_fixed::Fx;
    use tt_proto::{Command, IVec2, PlayerId, PlayerInput, SimEvent, TeamId, TickInput};
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    fn content() -> Content {
        tt_content::load::workspace_content()
    }

    /// Two teams of `n` on flat ground, deaths deferred.
    fn world(n: u8) -> World {
        let mut t = Terrain::new(1024, 256, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 200..256 {
                t.set(x, y, m::SOIL);
            }
        }
        t.finish_tick();
        let c = content();
        let mut w = World::with_terrain(9, &c, t);
        w.rules.turn = TurnRules {
            turn_ticks: 600,
            retreat_ticks: 30,
            settle_timeout_ticks: 300,
            ready_ticks: 0,
            interlude_ticks: 0,
        };
        w.rules.deferred_death = true;
        w.rules.death_blast = c.weapons.id_of("death_blast");
        let spawns: Vec<IVec2> = (0..8).map(|i| IVec2::new(60 + i * 110, 199)).collect();
        let teams: Vec<TeamSetup> = (0..2)
            .map(|i| TeamSetup {
                player: PlayerId(i),
                worms: n,
            })
            .collect();
        w.setup_match(&teams, &spawns, Fx::from_int(100))
            .expect("setup");
        while w.turn.phase != TurnPhase::Aim {
            idle(&mut w, 1);
        }
        w
    }

    fn step(w: &mut World, cmd: Option<(usize, Command)>) -> Vec<SimEvent> {
        let mut i = TickInput::empty(w.tick, 2);
        if let Some((p, c)) = cmd {
            i.players[p] = PlayerInput {
                buttons: tt_proto::Buttons::empty(),
                command: Some(c),
            };
        }
        w.step(&i, &content());
        w.events.drain().collect()
    }

    fn idle(w: &mut World, n: u32) -> Vec<SimEvent> {
        (0..n).flat_map(|_| step(w, None)).collect()
    }

    /// End the turn and play until the next team can act; every event on the way.
    fn end_turn(w: &mut World) -> Vec<SimEvent> {
        let p = w.active.expect("someone's turn").player.0 as usize;
        let mut ev = step(w, Some((p, Command::SkipTurn)));
        let mut n = 0;
        while !matches!(w.turn.phase, TurnPhase::Aim | TurnPhase::MatchOver { .. }) && n < 3000 {
            ev.extend(idle(w, 1));
            n += 1;
        }
        ev
    }

    fn blast(w: &mut World, weapon: &str, at: Vec2Fx) {
        let c = content();
        let ctx = EffectCtx {
            weapon: c.weapons.id_of(weapon).expect("weapon"),
            owner: None,
            dir: Vec2Fx::ZERO,
            immune: None,
        };
        effects::run(w, &c, &ctx, at);
    }

    fn enemy(w: &World) -> WormId {
        let team = w.turn.team.expect("team");
        w.worms
            .iter()
            .find(|(_, x)| x.team != team)
            .map(|(id, _)| id)
            .expect("an enemy")
    }

    fn death_blasts(ev: &[SimEvent]) -> usize {
        let id = content().weapons.id_of("death_blast");
        ev.iter()
            .filter(|e| matches!(e, SimEvent::Explosion { weapon, .. } if *weapon == id))
            .count()
    }

    #[test]
    fn a_killing_blow_throws_the_mole_and_it_goes_off_after_the_turn() {
        let mut w = world(2);
        let v = enemy(&w);
        w.worms.get_mut(v).expect("v").health = Fx::from_int(10);
        let before = w.worms.get(v).expect("v").pos;
        blast(
            &mut w,
            "bazooka",
            before + Vec2Fx::new(Fx::from_int(-10), Fx::from_int(3)),
        );
        let ev: Vec<SimEvent> = w.events.drain().collect();
        let doomed = w.worms.get(v).expect("v");
        assert!(doomed.doom.is_some() && doomed.health == Fx::ZERO);
        assert!(!doomed.is_alive() && doomed.is_present());
        assert!(
            doomed.vel.x > Fx::ZERO,
            "thrown, not frozen: {:?}",
            doomed.vel
        );
        assert!(
            !ev.iter().any(|e| matches!(e, SimEvent::Died { .. })),
            "not dead yet"
        );
        // It flies and lands somewhere else.
        idle(&mut w, 120);
        let landed = w.worms.get(v).expect("v").pos;
        assert!(
            landed.x - before.x > Fx::from_int(20),
            "{before:?} -> {landed:?}"
        );
        // When the turn ends it dies, credited to the bazooka, and goes off.
        let ev = end_turn(&mut w);
        let died = ev.iter().position(|e| {
            matches!(e, SimEvent::Died { worm, source: DamageSource::Weapon { .. } } if *worm == v)
        });
        assert!(died.is_some(), "it died at the reckoning");
        assert_eq!(death_blasts(&ev), 1);
        assert_eq!(w.worms.get(v).expect("v").motion.mode, MovementMode::Dead);
    }

    #[test]
    fn death_blasts_set_off_chain_reactions() {
        let mut w = world(2);
        let team = w.turn.team.expect("team");
        let foes: Vec<WormId> = w
            .worms
            .iter()
            .filter(|(_, x)| x.team != team)
            .map(|(id, _)| id)
            .collect();
        let (a, b) = (foes[0], foes[1]);
        // B stands next to A with little health left; A is doomed.
        let pa = w.worms.get(a).expect("a").pos;
        let wb = w.worms.get_mut(b).expect("b");
        wb.pos = pa + Vec2Fx::new(Fx::from_int(10), Fx::ZERO);
        wb.health = Fx::from_int(12);
        let wa = w.worms.get_mut(a).expect("a");
        wa.health = Fx::ZERO;
        wa.doom = Some(DamageSource::Fall);
        let ev = end_turn(&mut w);
        let died: Vec<WormId> = ev
            .iter()
            .filter_map(|e| match e {
                SimEvent::Died { worm, .. } => Some(*worm),
                _ => None,
            })
            .collect();
        assert_eq!(died, [a, b], "A goes off, and its blast takes B with it");
        assert_eq!(death_blasts(&ev), 2);
        // That was the whole team: the other one wins.
        assert_eq!(w.turn.phase, TurnPhase::MatchOver { winner: Some(team) });
    }

    #[test]
    fn a_doomed_mole_that_drowns_dies_without_a_blast() {
        let mut w = world(2);
        let v = enemy(&w);
        let x = w.worms.get_mut(v).expect("v");
        x.health = Fx::ZERO;
        x.doom = Some(DamageSource::Fall);
        // Push it out to sea past the map's side (#584): it drowns where it meets the water.
        x.pos.x = Fx::from_int(-200);
        x.pos.y = w.terrain.water_level + Fx::ONE;
        let ev = idle(&mut w, 30);
        assert!(ev.iter().any(
            |e| matches!(e, SimEvent::Died { worm, source: DamageSource::Drown } if *worm == v)
        ));
        assert_eq!(death_blasts(&ev), 0);
        assert!(!pending(&w));
    }

    #[test]
    fn doomed_moles_take_no_damage_and_no_turns() {
        let mut w = world(2);
        let team = w.turn.team.expect("team");
        let v = enemy(&w);
        let x = w.worms.get_mut(v).expect("v");
        x.health = Fx::ZERO;
        x.doom = Some(DamageSource::Fall);
        // Hit again: no damage event, still doomed, not dead.
        let at = w.worms.get(v).expect("v").pos;
        blast(&mut w, "grenade", at);
        let ev: Vec<SimEvent> = w.events.drain().collect();
        assert!(!ev
            .iter()
            .any(|e| matches!(e, SimEvent::Damaged { worm, .. } if *worm == v)));
        assert!(w.worms.get(v).expect("v").is_present());
        // The other team's next turn goes to its living mole.
        end_turn(&mut w);
        assert_ne!(w.turn.team, Some(team));
        assert_ne!(w.turn.worm, Some(v));
        assert!(w
            .worms
            .get(w.turn.worm.expect("worm"))
            .expect("w")
            .is_alive());
    }

    #[test]
    fn without_deferred_death_moles_die_at_once() {
        let mut w = world(2);
        w.rules.deferred_death = false;
        let v = enemy(&w);
        let x = w.worms.get_mut(v).expect("v");
        x.defer_death = false;
        x.health = Fx::from_int(5);
        let at = x.pos;
        blast(&mut w, "bazooka", at);
        let ev: Vec<SimEvent> = w.events.drain().collect();
        assert!(ev
            .iter()
            .any(|e| matches!(e, SimEvent::Died { worm, .. } if *worm == v)));
        assert_eq!(w.worms.get(v).expect("v").motion.mode, MovementMode::Dead);
        let ev = end_turn(&mut w);
        assert_eq!(death_blasts(&ev), 0);
    }

    #[test]
    fn presets_turn_it_on_except_beginner_and_artillery() {
        // The owner's call on #519.
        let base = content();
        for (preset, on) in [
            ("intermediate", true),
            ("pro", true),
            ("blast_zone", true),
            ("beginner", false),
            ("artillery", false),
        ] {
            let c = base.for_preset(preset).expect(preset);
            let r = crate::world::Rules::for_content(&c);
            assert_eq!(r.deferred_death, on, "{preset}");
            assert!(r.death_blast.is_some());
        }
        let _ = TeamId(0);
    }
}
