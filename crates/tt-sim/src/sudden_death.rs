//! Sudden death (§4.3 `SuddenDeathCheck`, §14 `sudden_death`): after a set number of turns,
//! or once the round time limit runs out, the match is forced towards an end.
//!
//! When it starts, `HealthTo1` drops every living worm to 1 HP, and `Doomsday` starts
//! the meteor event on every following turn. In every mode the sea then rises
//! `rise` px at each turn end, so a stalemate can't last forever. The HUD telegraphs it
//! ([`turns_until`]) before it lands, as with environmental events.

use crate::worm::{self, MovementMode};
use crate::World;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;
use tt_proto::{DamageSource, IVec2, SimEvent, WormId};

/// What sudden death does when it starts (the sea rises in every mode).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SuddenDeathKind {
    /// Only the rising sea.
    WaterRise,
    /// Every worm drops to 1 HP.
    HealthTo1,
    /// Meteors fall every turn.
    Doomsday,
    /// A storm closes in from both sides (#695): [`SuddenDeathRules::storm`] px a turn
    /// (at least an eighth of the map's width), hurting every mole in it at each turn's
    /// end, [`STORM_DAMAGE`] HP more each turn.
    Storm,
    /// The ground crumbles (#711): each turn the land within [`SuddenDeathRules::collapse`]
    /// px more of the sea (at least [`COLLAPSE_MIN_PX`]) turns to sand and pours into it.
    Collapse,
}

/// The least the `Collapse` climbs a turn, px.
pub const COLLAPSE_MIN_PX: i32 = 8;

/// HP the storm takes from each mole caught in it at its first turn's end; the n-th turn
/// takes n times this.
pub const STORM_DAMAGE: i32 = 15;

/// The storm stops closing with this much of the map's middle still clear, px.
pub const STORM_EYE_PX: i32 = 160;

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
    /// The meteor event `Doomsday` starts (`content/effects/doomsday.ron`).
    pub doomsday: Option<u16>,
    /// How far the `Storm` closes in from each side per turn, px.
    pub storm: Fx,
    /// How much higher the `Collapse` reaches each turn, px (#711).
    #[serde(default)]
    pub collapse: Fx,
}

/// How far the storm has closed in from each side of the map, px (0 before it starts or
/// outside `Storm`).
pub fn storm_px(world: &World) -> i32 {
    world.turn.storm
}

/// Whether a point at `x` is inside the storm.
pub fn in_storm(world: &World, x: Fx) -> bool {
    let s = world.turn.storm;
    if s <= 0 {
        return false;
    }
    let x = x.floor_int();
    x < s as i64 || x >= world.terrain.width() as i64 - s as i64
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
    if mode == SuddenDeathKind::Doomsday {
        if let Some(event) = r.doomsday {
            crate::environment::start_now(world, event);
        }
    }
    if mode == SuddenDeathKind::Storm {
        let most = (world.terrain.width() as i32 - STORM_EYE_PX).max(0) / 2;
        let step = (r.storm.floor_int().clamp(0, i32::MAX as i64) as i32)
            .max(world.terrain.width() as i32 / 8);
        world.turn.storm = (world.turn.storm + step).min(most);
        world.turn.storm_turns = world.turn.storm_turns.saturating_add(1);
        let hurt = Fx::from_int(STORM_DAMAGE * world.turn.storm_turns as i32);
        let caught: alloc::vec::Vec<WormId> = world
            .worms
            .iter()
            .filter(|(_, w)| w.is_alive() && in_storm(world, w.pos.x))
            .map(|(id, _)| id)
            .collect();
        for id in caught {
            if let Some(w) = world.worms.get_mut(id) {
                // Riders aren't sheltered: the storm reaches into the hull.
                worm::damage(w, id, hurt, DamageSource::SuddenDeath, &mut world.events);
            }
        }
    }
    if mode == SuddenDeathKind::Collapse {
        let step = (r.collapse.floor_int().clamp(0, 4096) as i32).max(COLLAPSE_MIN_PX);
        world.turn.collapse = world.turn.collapse.saturating_add(step);
        crumble(world);
    }
    let t = &mut world.terrain;
    t.water_level = (t.water_level - r.rise).max(Fx::ZERO);
}

/// Turn the destructible ground within [`TurnState::collapse`](crate::turn::TurnState) px
/// above the sea's line to sand and wake it, so open faces pour into the sea (#711).
/// Buried sand stays put until what's over it goes too.
fn crumble(world: &mut World) {
    use tt_terrain::{materials, MaterialFlags};
    let t = &mut world.terrain;
    let (w, h) = (t.width() as i32, t.height() as i32);
    let sea = t.water_level.floor_int().clamp(0, h as i64) as i32;
    let top = (sea - world.turn.collapse).max(0);
    if top >= sea {
        return;
    }
    let mut region = tt_terrain::AffectedRegion {
        min: IVec2::new(w, h),
        max: IVec2::new(0, 0),
        changed: 0,
    };
    let mut exposed = alloc::vec::Vec::new();
    for x in 0..w {
        for y in top..sea {
            let m = t.material_at(x, y);
            if m == materials::SAND {
                continue;
            }
            let f = t.material_flags(m);
            if !f.contains(MaterialFlags::SOLID) || !f.contains(MaterialFlags::DESTRUCTIBLE) {
                continue;
            }
            // Open to the air above: where the crust visibly gives way.
            if x % 24 == 0 && !t.is_solid(x, y - 1) {
                exposed.push(IVec2::new(x, y));
            }
            t.set(x, y, materials::SAND);
            region.changed += 1;
            region.min = IVec2::new(region.min.x.min(x), region.min.y.min(y));
            region.max = IVec2::new(region.max.x.max(x + 1), region.max.y.max(y + 1));
        }
    }
    if region.is_empty() {
        return;
    }
    crate::liquid::wake_region(world, region);
    // An even sample along the coast, for the dust and the rumble.
    let n = exposed.len();
    let keep = tt_proto::MAX_POUR_POINTS;
    let points = if n <= keep {
        exposed
    } else {
        (0..keep).map(|i| exposed[i * n / keep]).collect()
    };
    world.events.push(SimEvent::Crumbled { line: top, points });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::TurnPhase;
    use alloc::vec::Vec;
    use tt_content::Content;
    use tt_proto::TickInput;

    fn content(preset: &str) -> Content {
        let base = tt_content::load::workspace_content();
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
    fn the_storm_closes_in_from_both_sides_and_hurts_who_it_catches() {
        // #695: a mole at x 100 of 512 is caught once the storm has come 101 px in.
        let c = content("intermediate");
        let mut w = world(&c);
        w.rules.sudden_death.mode = Some(SuddenDeathKind::Storm);
        w.rules.sudden_death.trigger_turn = 2;
        w.rules.sudden_death.storm = Fx::from_int(64);
        w.rules.sudden_death.rise = Fx::ZERO;
        // No weather or leaders' passives (a Medic's regen) to muddy the health checks.
        w.rules.env.enabled = false;
        for t in &mut w.teams {
            t.leader = None;
        }
        let hp = |w: &World| -> Vec<Fx> { w.worms.iter().map(|(_, x)| x.health).collect() };
        play(&mut w, &c, 1);
        assert_eq!(storm_px(&w), 0);
        let before = hp(&w);
        play(&mut w, &c, 2);
        assert_eq!(storm_px(&w), 64, "one turn in");
        assert_eq!(hp(&w), before, "nobody inside yet");
        play(&mut w, &c, 3);
        assert_eq!(storm_px(&w), 128);
        assert!(in_storm(&w, Fx::from_int(100)) && in_storm(&w, Fx::from_int(400)));
        assert!(!in_storm(&w, Fx::from_int(256)));
        let after = hp(&w);
        for (b, a) in before.iter().zip(&after) {
            // The storm's second turn: twice the damage.
            assert_eq!(
                *b - *a,
                Fx::from_int(2 * STORM_DAMAGE),
                "{before:?} → {after:?}"
            );
        }
        // It stops with the middle still clear.
        play(&mut w, &c, 12);
        assert_eq!(storm_px(&w), (512 - STORM_EYE_PX) / 2);
    }

    #[test]
    fn the_ground_crumbles_into_the_sea() {
        // #711: a cliff of soil standing in the sea slumps into it as the band climbs.
        let c = content("intermediate");
        let mut w = world(&c);
        w.rules.sudden_death.mode = Some(SuddenDeathKind::Collapse);
        w.rules.sudden_death.trigger_turn = 2;
        w.rules.sudden_death.collapse = Fx::from_int(24);
        w.rules.sudden_death.rise = Fx::ZERO;
        w.rules.env.enabled = false;
        // No trees (the scheme plants some): only the ground here.
        w.flora.trees.clear();
        for x in 0..512 {
            for y in 0..200 {
                w.terrain.set(x, y, tt_terrain::materials::AIR);
            }
        }
        // A pillar of soil at x 240..272 from the sea bed up to y 160, 90 px above the sea.
        w.terrain.water_level = Fx::from_int(250);
        for x in 240..272 {
            for y in 160..256 {
                w.terrain.set(x, y, tt_terrain::materials::SOIL);
            }
        }
        w.terrain.finish_tick();
        let soil = |w: &World| {
            (240..272)
                .flat_map(|x| (150..250).map(move |y| (x, y)))
                .filter(|&(x, y)| w.terrain.material_at(x, y) == tt_terrain::materials::SOIL)
                .count()
        };
        let before = soil(&w);
        play(&mut w, &c, 1);
        assert_eq!(w.turn.collapse, 0, "not before sudden death");
        let ev = play(&mut w, &c, 2);
        assert_eq!(w.turn.collapse, 24);
        assert!(ev
            .iter()
            .any(|e| matches!(e, SimEvent::Crumbled { line: 226, .. })));
        assert!(soil(&w) < before, "the band above the sea turned");
        // Turned and poured: a few turns on, the pillar's foot has gone to sand and slumped.
        play(&mut w, &c, 6);
        assert!(w.turn.collapse >= 24 * 4);
        let top = (240..272)
            .filter_map(|x| {
                (100..256).find(|&y| {
                    let m = w.terrain.material_at(x, y);
                    // Ground, not the scheme's growing trees.
                    m == tt_terrain::materials::SOIL || m == tt_terrain::materials::SAND
                })
            })
            .min()
            .unwrap();
        assert!(top > 160, "the pillar slumped: its top is at {top}");
        assert_eq!(w.diagnostics.saturations, 0);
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
