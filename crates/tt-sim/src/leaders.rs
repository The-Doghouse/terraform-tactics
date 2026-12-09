//! Leaders (#715): one mole of each team is its leader, dealt a card at match start.
//!
//! The card (`tt_content::leader`) gives the team a passive while the leader lives and a
//! special weapon only the leader can use. Cards are dealt on the [`LEADERS`] stream from
//! the scheme's pool, all different while the pool lasts. The team's first mole leads.
//!
//! [`LEADERS`]: crate::rng_domains::LEADERS

use crate::world::World;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_content::leader::{Passive, ResolvedLeader};
use tt_content::weapon::{EffectSpec, LaunchKind, PaintShape, Tag, Weapon};
use tt_content::Content;
use tt_fixed::Fx;
use tt_proto::{DamageSource, SimEvent, TeamId, WeaponId, WormId};

/// A team's leader (state).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Leader {
    /// The leading mole.
    pub worm: WormId,
    /// Index into [`crate::Rules::leaders`].
    pub card: u16,
    /// The health each of the team's other moles started with (the leader's is scaled by
    /// the card): regeneration heals up to it.
    #[serde(default)]
    pub start_hp: Fx,
}

/// The cards a match deals from: the scheme's pool (every loaded card when it's empty), or
/// none with leaders off.
pub fn pool(content: &Content, scheme: &tt_content::scheme::Leaders) -> Vec<ResolvedLeader> {
    if !scheme.enabled {
        return Vec::new();
    }
    let t = &content.leaders;
    if scheme.pool.is_empty() {
        return t.cards.clone();
    }
    // In id order whatever order the pool lists, so the deal doesn't hang on how it's
    // written.
    t.defs
        .iter()
        .zip(&t.cards)
        .filter(|(d, _)| scheme.pool.contains(&d.id))
        .map(|(_, c)| c.clone())
        .collect()
}

/// Deal a card to every team (at setup, after the moles are placed): the first mole leads,
/// with its health scaled by the card.
pub fn deal(world: &mut World) {
    let n = world.rules.leaders.len();
    if n == 0 {
        return;
    }
    let mut rng = world.rng.fork(crate::rng_domains::LEADERS);
    let mut deck: Vec<u16> = (0..n as u16).collect();
    rng.shuffle(&mut deck);
    for i in 0..world.teams.len() {
        let Some(&worm) = world.teams[i].worms.first() else {
            continue;
        };
        // All different while the deck lasts, then round again.
        let card = deck[i % n];
        let start_hp = world.worms.get(worm).map_or(Fx::ZERO, |w| w.health);
        world.teams[i].leader = Some(Leader {
            worm,
            card,
            start_hp,
        });
        let c = &world.rules.leaders[card as usize];
        let (scale, fleet) = (c.health, c.passive == Passive::Fleet);
        if let Some(w) = world.worms.get_mut(worm) {
            w.health = (w.health * scale).round().max(Fx::ONE);
        }
        // A scout's team is fleet-footed, every mole of it.
        for id in world.teams[i].worms.clone() {
            if let Some(w) = world.worms.get_mut(id) {
                w.fleet = fleet;
            }
        }
        world.events.push(SimEvent::LeaderDealt {
            team: TeamId(i as u8),
            worm,
            card,
        });
    }
}

impl World {
    /// `team`'s card, whether or not its leader still lives.
    pub fn leader_card(&self, team: TeamId) -> Option<&ResolvedLeader> {
        let l = self.teams.get(team.0 as usize)?.leader?;
        self.rules.leaders.get(l.card as usize)
    }

    /// `team`'s leading mole, while it is in the game.
    pub fn living_leader(&self, team: TeamId) -> Option<WormId> {
        let l = self.teams.get(team.0 as usize)?.leader?;
        self.worms
            .get(l.worm)
            .is_some_and(|w| w.is_alive())
            .then_some(l.worm)
    }

    /// `team`'s passive, while its leader lives.
    pub fn passive(&self, team: TeamId) -> Option<Passive> {
        self.living_leader(team)?;
        self.leader_card(team).map(|c| c.passive)
    }

    /// Whether `worm` leads its team.
    pub fn is_leader(&self, worm: WormId) -> bool {
        self.teams
            .iter()
            .any(|t| t.leader.is_some_and(|l| l.worm == worm))
    }

    /// The damage multiplier for a hit on `victim` from `source`: the attacker's damage
    /// boost and rallying cry, and the victim's armour (#715). 1 without leaders.
    pub fn damage_scale(&self, source: DamageSource, victim: WormId) -> Fx {
        let mut m = Fx::ONE;
        if let DamageSource::Weapon { by: Some(by), .. } = source {
            if let Some(team) = self.worms.get(by).map(|w| w.team) {
                if let Some(Passive::DamageBoost { percent }) = self.passive(team) {
                    m *= Fx::ONE + Fx::from_ratio(percent as i64, 100);
                }
                if self.turn.team == Some(team) {
                    if let Some(r) = self.turn.rally {
                        m *= r;
                    }
                }
            }
        }
        let armoured = matches!(
            source,
            DamageSource::Weapon { .. } | DamageSource::Fall | DamageSource::Crush
        );
        if armoured {
            if let Some(team) = self.worms.get(victim).map(|w| w.team) {
                if self.living_leader(team) == Some(victim) {
                    if let Some(Passive::Armour { percent }) = self.passive(team) {
                        m *= Fx::ONE - Fx::from_ratio(percent.min(100) as i64, 100);
                    }
                }
            }
        }
        m
    }

    /// The crater multiplier for blasts by `owner`'s team (the Sapper's wider craters).
    pub fn crater_scale(&self, owner: Option<WormId>) -> Fx {
        let team = owner.and_then(|o| self.worms.get(o)).map(|w| w.team);
        match team.and_then(|t| self.passive(t)) {
            Some(Passive::CraterScale { percent }) => Fx::ONE + Fx::from_ratio(percent as i64, 100),
            _ => Fx::ONE,
        }
    }

    /// Shots a turn `team` gets with `weapon`: its `usesPerTurn`, one more for a gunner's
    /// guns.
    pub fn uses_per_turn(&self, team: TeamId, weapon: &Weapon<Fx>) -> u32 {
        let gun =
            matches!(weapon.launch, LaunchKind::Hitscan(_)) && !weapon.tags.contains(&Tag::Leader);
        let extra = gun && self.passive(team) == Some(Passive::ExtraGunShot);
        weapon.uses_per_turn + extra as u32
    }

    /// Whether `team` uses `weapon` without spending ammo (the Engineer's girders).
    pub fn free_use(&self, team: TeamId, weapon: &Weapon<Fx>) -> bool {
        let bar = weapon.effects.iter().any(|e| {
            matches!(
                e,
                EffectSpec::TerrainPaint(p) if matches!(p.shape, PaintShape::Bar { .. })
            )
        });
        bar && !weapon.tags.contains(&Tag::Leader)
            && self.passive(team) == Some(Passive::FreeGirders)
    }

    /// Whether `team`'s recipes cost one less (an alchemist).
    pub fn thrifty(&self, team: TeamId) -> bool {
        self.passive(team) == Some(Passive::Thrifty)
    }

    /// What `recipe` costs `team`: its inputs, less one of the largest (the first of equals,
    /// never below one) for an alchemist leader's team.
    pub fn recipe_cost(
        &self,
        team: TeamId,
        recipe: &tt_content::craft::ResolvedRecipe,
    ) -> Vec<(tt_proto::SalvageId, u8)> {
        let mut cost: Vec<(tt_proto::SalvageId, u8)> =
            recipe.inputs.iter().map(|(k, n)| (*k, *n)).collect();
        if self.thrifty(team) {
            let mut big: Option<usize> = None;
            for (i, (_, n)) in cost.iter().enumerate() {
                if *n > 1 && big.is_none_or(|b| *n > cost[b].1) {
                    big = Some(i);
                }
            }
            if let Some(b) = big {
                cost[b].1 -= 1;
            }
        }
        cost
    }

    /// Rounds of a leader special `team` starts with (0 for every other weapon).
    pub fn special_rounds(&self, team: TeamId, weapon: WeaponId) -> u32 {
        self.leader_card(team)
            .filter(|c| c.special == weapon)
            .map_or(0, |c| c.rounds as u32)
    }

    /// Whether the turn's mole may use leader special `weapon`: it must be its team's
    /// living leader, holding that card.
    pub fn may_use_special(&self, team: TeamId, worm: WormId, weapon: WeaponId) -> bool {
        self.living_leader(team) == Some(worm) && self.special_rounds(team, weapon) > 0
    }

    /// The most recently fallen of `team`'s moles, if any (a Revive brings it back).
    pub fn last_fallen(&self, team: TeamId) -> Option<WormId> {
        let t = self.teams.get(team.0 as usize)?;
        t.fallen.iter().rev().copied().find(|&id| {
            self.worms
                .get(id)
                .is_some_and(|w| w.motion.mode == crate::worm::MovementMode::Dead)
        })
    }
}

/// Note the moles that died this tick in their team's `fallen` list, in worm index order.
pub fn note_fallen(world: &mut World) {
    for i in 0..world.teams.len() {
        let ids = world.teams[i].worms.clone();
        for id in ids {
            let dead = world
                .worms
                .get(id)
                .is_some_and(|w| w.motion.mode == crate::worm::MovementMode::Dead);
            let listed = world.teams[i].fallen.contains(&id);
            if dead && !listed {
                world.teams[i].fallen.push(id);
            } else if !dead && listed {
                world.teams[i].fallen.retain(|&f| f != id);
            }
        }
    }
}

/// The Medic's regeneration at the start of `team`'s turn.
pub fn regen(world: &mut World, team: TeamId) {
    let Some(Passive::Regen { hp }) = world.passive(team) else {
        return;
    };
    let Some(l) = world.teams[team.0 as usize].leader else {
        return;
    };
    let lead_cap = world
        .leader_card(team)
        .map_or(l.start_hp, |c| (l.start_hp * c.health).round());
    let ids = world.teams[team.0 as usize].worms.clone();
    for id in ids {
        let cap = if id == l.worm { lead_cap } else { l.start_hp };
        if let Some(w) = world.worms.get_mut(id) {
            // Only the hurt, and never past where they started.
            let amount = Fx::from_int(hp as i32).min(cap - w.health);
            if w.is_alive() && amount > Fx::ZERO {
                w.health += amount;
                world.events.push(SimEvent::Healed {
                    worm: id,
                    amount: amount.ceil_int().clamp(0, u16::MAX as i64) as u16,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::{TeamSetup, TurnPhase};
    use tt_proto::{Buttons, Command, IVec2, PlayerId, PlayerInput, TickInput};
    use tt_terrain::{materials as m, MaterialTable, Terrain};

    struct Match {
        c: Content,
        w: World,
        events: Vec<SimEvent>,
    }

    impl Match {
        fn new(seed: u64) -> Match {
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
            w.rules.crates.rate = Fx::ZERO;
            let teams = [
                TeamSetup {
                    player: PlayerId(0),
                    worms: 2,
                },
                TeamSetup {
                    player: PlayerId(1),
                    worms: 2,
                },
            ];
            let spawns = [
                IVec2::new(200, 299),
                IVec2::new(400, 299),
                IVec2::new(600, 299),
                IVec2::new(800, 299),
            ];
            w.setup_match(&teams, &spawns, Fx::from_int(100))
                .expect("setup");
            let mut m = Match {
                c,
                w,
                events: Vec::new(),
            };
            m.idle(20);
            // Out of Ready: the first command hands the turn over.
            let bazooka = m.c.weapons.id_of("bazooka").expect("bazooka");
            m.tick(
                Buttons::empty(),
                Some(Command::SelectWeapon { weapon: bazooka }),
            );
            m.idle(2);
            m
        }
        fn tick(&mut self, buttons: Buttons, command: Option<Command>) {
            let mut i = TickInput::empty(self.w.tick, 2);
            let me = self.w.active.map_or(0, |a| a.player.0 as usize);
            i.players[me] = PlayerInput { buttons, command };
            self.w.step(&i, &self.c);
            self.events.extend(self.w.events.drain());
        }
        fn idle(&mut self, n: u32) {
            for _ in 0..n {
                self.tick(Buttons::empty(), None);
            }
        }
        /// Give `team` the card `id` (as if dealt).
        fn give(&mut self, team: usize, id: &str) {
            let card = self.c.leaders.index_of(id).expect(id) as u16;
            let worm = self.w.teams[team].worms[0];
            self.w.teams[team].leader = Some(Leader {
                worm,
                card,
                start_hp: Fx::from_int(100),
            });
            self.w.teams[team].ammo.clear(); // re-stocked with the special on next use
        }
        fn team(&self) -> TeamId {
            self.w.turn.team.expect("team")
        }
        fn use_weapon(&mut self, id: &str) {
            let weapon = self.c.weapons.id_of(id).expect(id);
            self.tick(Buttons::empty(), Some(Command::SelectWeapon { weapon }));
            self.tick(Buttons::FIRE, None);
            self.tick(Buttons::empty(), None);
            self.idle(5);
        }
        fn fired(&self, id: &str) -> usize {
            let wid = self.c.weapons.id_of(id);
            self.events
                .iter()
                .filter(|e| matches!(e, SimEvent::Fired { weapon, .. } if Some(*weapon) == wid))
                .count()
        }
    }

    #[test]
    fn every_team_is_dealt_a_different_leader_and_its_first_mole_leads() {
        let mut seen = alloc::collections::BTreeSet::new();
        for seed in 0..12 {
            let m = Match::new(seed);
            let a = m.w.teams[0].leader.expect("dealt");
            let b = m.w.teams[1].leader.expect("dealt");
            assert_ne!(a.card, b.card, "different while the deck lasts");
            assert_eq!(a.worm, m.w.teams[0].worms[0]);
            assert!(m
                .events
                .iter()
                .any(|e| matches!(e, SimEvent::LeaderDealt { .. })));
            seen.insert(a.card);
            // The same seed deals the same.
            assert_eq!(Match::new(seed).w.teams[0].leader, Some(a));
        }
        assert!(seen.len() >= 4, "the deal varies: {seen:?}");
    }

    #[test]
    fn a_juggernaut_leads_with_more_health() {
        for seed in 0..40 {
            let m = Match::new(seed);
            for t in 0..2 {
                let l = m.w.teams[t].leader.expect("dealt");
                let hp = m.w.worms.get(l.worm).expect("leader").health;
                let id = &m.c.leaders.defs[l.card as usize].id;
                if id == "juggernaut" {
                    assert_eq!(hp, Fx::from_int(150));
                    return;
                }
                assert_eq!(hp, Fx::from_int(100), "{id}");
            }
        }
        panic!("no juggernaut dealt in 40 seeds");
    }

    #[test]
    fn only_the_leader_plays_the_special() {
        let mut m = Match::new(1);
        let t = m.team();
        m.give(t.0 as usize, "alchemist");
        // The other team's card is anything but the Alchemist.
        m.give(1 - t.0 as usize, "medic");
        let leader = m.w.teams[t.0 as usize].worms[0];
        if m.w.active.expect("active").worm == leader {
            // Make the other mole play this turn.
            let other = m.w.teams[t.0 as usize].worms[1];
            m.w.active.as_mut().expect("active").worm = other;
            m.w.turn.worm = Some(other);
        }
        let elixir = m.c.weapons.id_of("elixir").expect("elixir");
        m.tick(
            Buttons::empty(),
            Some(Command::SelectWeapon { weapon: elixir }),
        );
        assert_ne!(m.w.turn.weapon, Some(elixir), "not the leader: refused");
        m.w.active.as_mut().expect("active").worm = leader;
        m.w.turn.worm = Some(leader);
        m.use_weapon("elixir");
        assert_eq!(m.fired("elixir"), 1);
        for &id in &m.w.teams[t.0 as usize].worms {
            assert_eq!(m.w.worms.get(id).expect("worm").health, Fx::from_int(135));
        }
        assert_eq!(m.w.ammo(&m.c, t, elixir), Some(1), "two rounds, one spent");
        assert_eq!(m.w.turn.phase, TurnPhase::Aim, "instant: still aiming");
        // The other team holds none.
        let other = TeamId(1 - t.0);
        assert_eq!(m.w.ammo(&m.c, other, elixir), Some(0));
    }

    #[test]
    fn a_medic_revives_the_last_fallen_mole_beside_itself() {
        let mut m = Match::new(2);
        let t = m.team();
        m.give(t.0 as usize, "medic");
        let [leader, fallen] = [
            m.w.teams[t.0 as usize].worms[0],
            m.w.teams[t.0 as usize].worms[1],
        ];
        m.w.active.as_mut().expect("active").worm = leader;
        m.w.turn.worm = Some(leader);
        let w = m.w.worms.get_mut(fallen).expect("worm");
        crate::worm::die(w, fallen, DamageSource::Drown, &mut m.w.events);
        m.idle(2);
        assert_eq!(m.w.last_fallen(t), Some(fallen));
        m.use_weapon("field_surgery");
        assert_eq!(m.fired("field_surgery"), 1);
        let back = m.w.worms.get(fallen).expect("worm");
        assert!(back.is_alive());
        assert_eq!(back.health, Fx::from_int(50));
        let lp = m.w.worms.get(leader).expect("leader").pos;
        assert!(
            (back.pos - lp).length() < Fx::from_int(40),
            "beside the leader"
        );
        assert!(m
            .events
            .iter()
            .any(|e| matches!(e, SimEvent::Revived { worm, .. } if *worm == fallen)));
        assert_eq!(m.w.last_fallen(t), None);
    }

    #[test]
    fn a_medic_heals_only_the_hurt_and_never_past_full() {
        let mut m = Match::new(6);
        m.give(0, "medic");
        let [a, b] = [m.w.teams[0].worms[0], m.w.teams[0].worms[1]];
        m.w.worms.get_mut(a).expect("a").health = Fx::from_int(100);
        m.w.worms.get_mut(b).expect("b").health = Fx::from_int(98);
        regen(&mut m.w, TeamId(0));
        assert_eq!(m.w.worms.get(a).expect("a").health, Fx::from_int(100));
        assert_eq!(m.w.worms.get(b).expect("b").health, Fx::from_int(100));
        m.w.worms.get_mut(b).expect("b").health = Fx::from_int(50);
        regen(&mut m.w, TeamId(0));
        assert_eq!(m.w.worms.get(b).expect("b").health, Fx::from_int(55));
    }

    #[test]
    fn passives_scale_damage_while_the_leader_lives() {
        let mut m = Match::new(3);
        m.give(0, "warlord");
        m.give(1, "juggernaut");
        let a = m.w.teams[0].worms[1];
        let [b_lead, b_other] = [m.w.teams[1].worms[0], m.w.teams[1].worms[1]];
        let hit = DamageSource::Weapon {
            weapon: WeaponId(0),
            by: Some(a),
        };
        // Warlord +10% × juggernaut's armour −20% on its leader.
        let near = |a: Fx, b: Fx| (a - b).abs() < Fx::from_ratio(1, 1_000_000);
        assert!(near(m.w.damage_scale(hit, b_lead), Fx::from_ratio(88, 100)));
        assert!(near(m.w.damage_scale(hit, b_other), Fx::from_ratio(11, 10)));
        // A rallying cry on the warlord's turn doubles it.
        m.w.turn.team = Some(TeamId(0));
        m.w.turn.rally = Some(Fx::from_int(2));
        assert!(near(m.w.damage_scale(hit, b_other), Fx::from_ratio(22, 10)));
        m.w.turn.rally = None;
        // The warlord falls: no more boost.
        let lead = m.w.teams[0].worms[0];
        let w = m.w.worms.get_mut(lead).expect("worm");
        crate::worm::die(w, lead, DamageSource::Drown, &mut m.w.events);
        assert_eq!(m.w.damage_scale(hit, b_other), Fx::ONE);
        assert_eq!(m.w.damage_scale(DamageSource::Fall, b_other), Fx::ONE);
    }

    #[test]
    fn a_sapper_digs_wider_and_a_gunner_shoots_twice() {
        let mut m = Match::new(4);
        m.give(0, "sapper");
        m.give(1, "gunner");
        let a = m.w.teams[0].worms[0];
        let b = m.w.teams[1].worms[0];
        assert_eq!(m.w.crater_scale(Some(a)), Fx::from_ratio(5, 4));
        assert_eq!(m.w.crater_scale(Some(b)), Fx::ONE);
        let shotgun =
            m.c.weapons
                .get(m.c.weapons.id_of("shotgun").expect("shotgun"));
        let shotgun = shotgun.expect("def");
        assert_eq!(
            m.w.uses_per_turn(TeamId(1), shotgun),
            shotgun.uses_per_turn + 1
        );
        assert_eq!(m.w.uses_per_turn(TeamId(0), shotgun), shotgun.uses_per_turn);
    }

    #[test]
    fn an_alchemist_pays_one_less_of_the_largest_input() {
        let mut m = Match::new(5);
        m.give(0, "alchemist");
        // Not dealt the same card by chance.
        m.give(1, "medic");
        let rc =
            m.c.craft
                .recipes
                .iter()
                .find(|r| r.inputs.values().any(|&n| n > 1))
                .expect("a recipe with a multiple input");
        let full: u32 = rc.inputs.values().map(|&n| n as u32).sum();
        let cheap: u32 =
            m.w.recipe_cost(TeamId(0), rc)
                .iter()
                .map(|(_, n)| *n as u32)
                .sum();
        let other: u32 =
            m.w.recipe_cost(TeamId(1), rc)
                .iter()
                .map(|(_, n)| *n as u32)
                .sum();
        assert_eq!(cheap + 1, full);
        assert_eq!(other, full);
    }
}
