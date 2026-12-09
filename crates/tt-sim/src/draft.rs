//! The weapon draft (#716): before the first turn, a pool of limited weapons is dealt face
//! up and the teams take turns picking from it in snake order (A B B A …). Each pick is one
//! more round of that weapon for the team; a card taken is denied to everyone else.
//!
//! A pick is an ordinary `Command::SelectWeapon` from the picking team's player during
//! [`TurnPhase::Draft`], so the draft rides the lockstep and replays like any input. When a
//! pick's clock runs out, the top card left is taken for the team.

use crate::turn::TurnPhase;
use crate::world::World;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;
use tt_proto::{Command, SimEvent, TeamId, TickInput, WeaponId};

/// The draft's settings (`Rules::draft`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DraftRules {
    /// Draft at all.
    pub enabled: bool,
    /// Picks per team.
    pub picks: u8,
    /// Cards dealt.
    pub pool_size: u8,
    /// Ticks for each pick.
    pub pick_ticks: u32,
}

/// A draft in progress (state, in [`crate::turn::TurnState::draft`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Draft {
    /// The cards, best first (rarest in crates, then by id).
    pub pool: Vec<WeaponId>,
    /// Who took each card, by index into `pool`.
    pub taken: Vec<Option<TeamId>>,
    /// The picking order (snake), one entry per pick.
    pub order: Vec<TeamId>,
    /// Picks made so far (index into `order`).
    pub next: u8,
    /// Ticks left on the current pick.
    pub ticks_left: u32,
    /// The team that plays the first turn once the draft is done.
    pub first: TeamId,
}

impl Draft {
    /// The team picking now, if the draft isn't over.
    pub fn picking(&self) -> Option<TeamId> {
        self.order.get(self.next as usize).copied()
    }

    /// The best card still in the pool.
    pub fn top(&self) -> Option<WeaponId> {
        self.pool
            .iter()
            .zip(&self.taken)
            .find(|(_, t)| t.is_none())
            .map(|(w, _)| *w)
    }

    /// Whether `weapon` is in the pool and still free.
    pub fn free(&self, weapon: WeaponId) -> bool {
        self.pool
            .iter()
            .zip(&self.taken)
            .any(|(w, t)| *w == weapon && t.is_none())
    }
}

/// Deal the draft at setup, if the rules want one: the pool from the crate table on the
/// `DRAFT` stream, weighted by crate chance and without repeats, and the snake order
/// starting with the team that plays last (the first to play picks last in the first
/// round). `None` without a draft or with too few weapons to deal.
pub fn deal(world: &mut World, first: TeamId) -> Option<Draft> {
    let r = world.rules.draft.clone();
    let n = world.teams.len();
    if !r.enabled || n < 2 || r.picks == 0 {
        return None;
    }
    let mut cands: Vec<(WeaponId, Fx)> = world
        .rules
        .crates
        .weights
        .iter()
        .copied()
        .filter(|(_, w)| *w > Fx::ZERO)
        .collect();
    let want = (r.pool_size as usize)
        .max(r.picks as usize * n)
        .min(cands.len());
    if want < n {
        return None;
    }
    let mut rng = world.rng.fork(crate::rng_domains::DRAFT);
    let mut pool: Vec<(WeaponId, Fx)> = Vec::with_capacity(want);
    while pool.len() < want {
        let total = cands.iter().fold(Fx::ZERO, |a, (_, w)| a + *w);
        let mut roll = Fx::from_raw(rng.below(total.raw().max(1) as u64) as i64);
        let mut pick = cands.len() - 1;
        for (i, (_, w)) in cands.iter().enumerate() {
            if roll < *w {
                pick = i;
                break;
            }
            roll -= *w;
        }
        pool.push(cands.remove(pick));
    }
    // Best first: the rarest in crates, ties by id.
    pool.sort_by(|a, b| a.1.cmp(&b.1).then(a.0 .0.cmp(&b.0 .0)));
    let picks = (r.picks as usize * n).min(pool.len());
    let base: Vec<TeamId> = (1..=n)
        .map(|k| TeamId(((first.0 as usize + k) % n) as u8))
        .collect();
    let order: Vec<TeamId> = (0..picks)
        .map(|i| {
            let (round, k) = (i / n, i % n);
            if round % 2 == 0 {
                base[k]
            } else {
                base[n - 1 - k]
            }
        })
        .collect();
    let len = pool.len();
    Some(Draft {
        pool: pool.into_iter().map(|(w, _)| w).collect(),
        taken: alloc::vec![None; len],
        order,
        next: 0,
        ticks_left: r.pick_ticks.max(1),
        first,
    })
}

/// Before physics in a draft: the picking team's `SelectWeapon` of a free card picks it.
pub fn pre_step(world: &mut World, input: &TickInput) {
    if world.turn.phase != TurnPhase::Draft {
        return;
    }
    let Some(d) = &world.turn.draft else {
        return;
    };
    let Some(team) = d.picking() else {
        return;
    };
    let player = world.teams[team.0 as usize].player;
    if let Some(Command::SelectWeapon { weapon }) = input.get(player).command {
        if d.free(weapon) {
            take(world, team, weapon);
        }
    }
}

/// After physics in a draft: the pick's clock; at zero the top card goes to the team.
pub fn post_step(world: &mut World) {
    if world.turn.phase != TurnPhase::Draft {
        return;
    }
    // The round's clock stands still while the teams draft.
    let sd = &mut world.rules.sudden_death;
    if sd.round_ticks > 0 {
        sd.round_ticks += 1;
    }
    let Some(d) = &mut world.turn.draft else {
        world.turn.phase = TurnPhase::Idle;
        return;
    };
    d.ticks_left = d.ticks_left.saturating_sub(1);
    if d.ticks_left > 0 {
        return;
    }
    if let (Some(team), Some(top)) = (d.picking(), d.top()) {
        take(world, team, top);
    }
}

/// `team` takes `weapon`: one more round of it, the next pick, and at the end the first
/// turn.
fn take(world: &mut World, team: TeamId, weapon: WeaponId) {
    let pick_ticks = world.rules.draft.pick_ticks.max(1);
    let Some(d) = &mut world.turn.draft else {
        return;
    };
    let Some(i) = d
        .pool
        .iter()
        .zip(&d.taken)
        .position(|(w, t)| *w == weapon && t.is_none())
    else {
        return;
    };
    d.taken[i] = Some(team);
    d.next += 1;
    d.ticks_left = pick_ticks;
    let done = d.picking().is_none() || d.top().is_none();
    let first = d.first;
    let t = &mut world.teams[team.0 as usize];
    t.drafted.push(weapon);
    // A table already sized from content takes the round now; otherwise it's added when
    // the table is first sized (`World::ammo`).
    if let Some(Some(n)) = t.ammo.get_mut(weapon.0 as usize) {
        *n += 1;
    }
    world.events.push(SimEvent::Drafted { team, weapon });
    if done {
        world.turn.phase = TurnPhase::Deploy { team: first };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::TeamSetup;
    use tt_content::Content;
    use tt_proto::{IVec2, PlayerId, PlayerInput};
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    fn setup(seed: u64, teams: usize) -> (Content, World) {
        let c = tt_content::load::workspace_content()
            .for_preset("intermediate")
            .expect("scheme");
        let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 300..512 {
                t.set(x, y, m::SOIL);
            }
        }
        t.water_level = Fx::from_int(500);
        t.finish_tick();
        let mut w = World::with_terrain(seed, &c, t);
        w.rules.env.enabled = false;
        w.rules.draft = DraftRules {
            enabled: true,
            picks: 2,
            pool_size: 6,
            pick_ticks: 30,
        };
        let setups: Vec<TeamSetup> = (0..teams)
            .map(|p| TeamSetup {
                player: PlayerId(p as u8),
                worms: 1,
            })
            .collect();
        let spawns: Vec<IVec2> = (0..teams)
            .map(|i| IVec2::new(150 + 200 * i as i32, 299))
            .collect();
        w.setup_match(&setups, &spawns, Fx::from_int(100))
            .expect("setup");
        (c, w)
    }

    fn step(c: &Content, w: &mut World, who: Option<(PlayerId, WeaponId)>) {
        let n = w.teams.len();
        let mut input = TickInput::empty(w.tick, n);
        if let Some((p, weapon)) = who {
            input.players[p.0 as usize] = PlayerInput {
                command: Some(Command::SelectWeapon { weapon }),
                ..PlayerInput::EMPTY
            };
        }
        w.step(&input, c);
    }

    #[test]
    fn the_pool_is_dealt_and_picked_in_snake_order() {
        let (c, mut w) = setup(3, 3);
        assert_eq!(w.turn.phase, TurnPhase::Draft);
        let d = w.turn.draft.clone().expect("draft");
        assert_eq!(d.pool.len(), 6);
        assert_eq!(d.order.len(), 6);
        // Snake: the second round reverses the first.
        let o = &d.order;
        assert_eq!((o[0], o[1], o[2]), (o[5], o[4], o[3]));
        assert_ne!(o[0], o[1]);
        // The team that plays first picks last in the first round.
        assert_eq!(o[2], d.first);
        // Every pool card is distinct.
        let mut p = d.pool.clone();
        p.sort();
        p.dedup();
        assert_eq!(p.len(), 6);
        // Each team picks the last free card it sees, in order.
        for _ in 0..6 {
            let d = w.turn.draft.clone().expect("draft");
            let team = d.picking().expect("picking");
            let card = *d
                .pool
                .iter()
                .zip(&d.taken)
                .filter(|(_, t)| t.is_none())
                .map(|(w, _)| w)
                .next_back()
                .expect("card");
            let player = w.teams[team.0 as usize].player;
            step(&c, &mut w, Some((player, card)));
            assert!(w.teams[team.0 as usize].drafted.contains(&card));
        }
        // Then the first turn, for the team that won the toss.
        assert_ne!(w.turn.phase, TurnPhase::Draft);
        assert_eq!(w.turn.team, Some(d.first));
    }

    #[test]
    fn a_pick_out_of_turn_or_off_the_pool_does_nothing() {
        let (c, mut w) = setup(5, 2);
        let d = w.turn.draft.clone().expect("draft");
        let team = d.picking().expect("picking");
        let other = TeamId(1 - team.0);
        let card = d.pool[0];
        let (pt, po) = (
            w.teams[team.0 as usize].player,
            w.teams[other.0 as usize].player,
        );
        step(&c, &mut w, Some((po, card)));
        assert_eq!(w.turn.draft.as_ref().expect("draft").next, 0);
        let off = c.weapons.id_of("bazooka").expect("bazooka");
        step(&c, &mut w, Some((pt, off)));
        assert_eq!(w.turn.draft.as_ref().expect("draft").next, 0);
    }

    #[test]
    fn the_clock_takes_the_top_card_and_adds_the_rounds() {
        let (c, mut w) = setup(7, 2);
        let d = w.turn.draft.clone().expect("draft");
        let team = d.picking().expect("picking");
        let top = d.top().expect("top");
        let before = w.weapon_status(&c, team, top).and_then(|s| s.ammo);
        for _ in 0..30 {
            step(&c, &mut w, None);
        }
        let d = w.turn.draft.clone().expect("draft");
        assert_eq!(d.next, 1);
        assert_eq!(d.taken[0], Some(team));
        let after = w.weapon_status(&c, team, top).and_then(|s| s.ammo);
        assert_eq!(after, before.map(|n| n + 1));
        // The whole draft runs out on its own, and the match goes on.
        for _ in 0..30 * 4 {
            step(&c, &mut w, None);
        }
        assert_ne!(w.turn.phase, TurnPhase::Draft);
        assert_eq!(w.teams.iter().map(|t| t.drafted.len()).sum::<usize>(), 4);
    }
}
