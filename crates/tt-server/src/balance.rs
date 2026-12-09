//! Balance from self-play (#525): AI-vs-AI matches through the soak, each replayed from
//! its input log to read every `SimEvent`, tallied per weapon and per match.
//!
//! What it measures, per weapon: the turns it was usable, the turns it was picked (the
//! first non-movement weapon fired that turn), enemy and own damage, kills and drownings
//! it caused (a mole that drowns or leaves the map is credited to the last weapon that hit
//! it that turn). Per match: turns, length, how it ended. Over all: strategy diversity
//! (the effective number of weapons picked, the share of picks on infinite weapons, the
//! busiest weapon's share, kills by cause), checked against `balance/targets.ron`.
//!
//! The AI's preferences bias every number here: it is a measuring stick for change, not a
//! verdict. Pair it with notes from human play.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use tt_content::weapon::{Ammo, Category, Tag};
use tt_proto::{DamageSource, SimEvent, TeamId, WeaponId, WormId};
use tt_replay::ReplayHeader;
use tt_sim::{Content, World};

/// Per-weapon counters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WeaponStats {
    /// Team turns in which it was usable (ammo, not delayed).
    pub available: u32,
    /// Team turns it was the weapon picked (the first non-movement weapon fired).
    pub picks: u32,
    /// Team turns it was fired at all.
    pub used: u32,
    /// Damage to enemy moles.
    pub enemy_damage: u64,
    /// Damage to the shooter's own team (itself included).
    pub own_damage: u64,
    /// Enemy moles killed (by damage, drowning or leaving the map).
    pub kills: u32,
    /// Own moles killed.
    pub team_kills: u32,
    /// Of `kills`, moles that drowned or left the map.
    pub drownings: u32,
    /// Infinite ammo in this scheme.
    pub infinite: bool,
    /// A movement tool (not counted as a pick).
    pub movement: bool,
}

/// How a mole died.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Cause {
    /// A weapon's damage.
    Weapon,
    /// Drowned or left the map.
    Water,
    /// A fall.
    Fall,
    /// Falling terrain.
    Crush,
    /// Weather, lava, acid.
    Environment,
    /// Sudden death.
    SuddenDeath,
    /// Poison.
    Poison,
}

impl Cause {
    fn of(s: &DamageSource) -> Cause {
        match s {
            DamageSource::Weapon { .. } => Cause::Weapon,
            DamageSource::Drown | DamageSource::OffMap => Cause::Water,
            DamageSource::Fall => Cause::Fall,
            DamageSource::Crush => Cause::Crush,
            DamageSource::Environment => Cause::Environment,
            DamageSource::SuddenDeath => Cause::SuddenDeath,
            DamageSource::Poison => Cause::Poison,
        }
    }

    /// Kills that weren't a weapon's direct damage: the battlefield did it.
    pub fn is_hazard(self) -> bool {
        !matches!(self, Cause::Weapon)
    }
}

/// One match's numbers.
#[derive(Clone, Debug, Default)]
pub struct MatchStats {
    /// Seed.
    pub seed: u64,
    /// Turns started.
    pub turns: u32,
    /// Ticks played.
    pub ticks: u64,
    /// The winner, if the match ended with one.
    pub winner: Option<TeamId>,
    /// The team that played first.
    pub first: Option<TeamId>,
    /// Ended (rather than running out of ticks).
    pub over: bool,
    /// Sudden death started.
    pub sudden_death: bool,
    /// Environment events started.
    pub events: u32,
    /// Vehicles boarded.
    pub vehicles: u32,
    /// Crafts.
    pub crafts: u32,
    /// Crafts by recipe id (#693).
    pub recipes: BTreeMap<String, u32>,
    /// Materials collected (#693).
    pub collected: u32,
    /// Loot caches placed at setup and collected (#694).
    pub caches: (u32, u32),
    /// Each team's dealt leader card id (#715), by team index.
    pub cards: Vec<String>,
    /// Leader specials played (#715), by card id.
    pub specials: BTreeMap<String, u32>,
    /// Kills by cause.
    pub deaths: BTreeMap<Cause, u32>,
    /// Per weapon, by base id (a `~parent/child` copy counts for its parent).
    pub weapons: BTreeMap<String, WeaponStats>,
    /// The team ahead in total health at each turn's start (`None` on a tie), for "does
    /// the leader at mid-match win" (#695).
    pub leaders: Vec<Option<TeamId>>,
    /// Turns started after sudden death began (#695: no match should run long past it).
    pub turns_after_sudden_death: u32,
}

impl MatchStats {
    /// The team ahead at the match's middle turn, if one was.
    pub fn mid_leader(&self) -> Option<TeamId> {
        self.leaders.get(self.leaders.len() / 2).copied().flatten()
    }
}

/// The team with the most total health among living moles; `None` on a tie.
fn leader(world: &World) -> Option<TeamId> {
    let mut totals: BTreeMap<u8, i64> = BTreeMap::new();
    for (_, w) in world.worms.iter().filter(|(_, w)| w.is_alive()) {
        *totals.entry(w.team.0).or_default() += w.health.raw();
    }
    let mut v: Vec<(u8, i64)> = totals.into_iter().collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1));
    match v.as_slice() {
        [a, b, ..] if a.1 == b.1 => None,
        [a, ..] => Some(TeamId(a.0)),
        [] => None,
    }
}

/// The id a weapon is reported under: a private copy `~parent/child` counts for `parent`.
pub fn base_id(id: &str) -> &str {
    id.strip_prefix('~')
        .and_then(|s| s.split('/').next())
        .unwrap_or(id)
}

/// Replay `log` from `header` and tally it.
pub fn observe(
    header: &ReplayHeader,
    log: &[tt_proto::TickInput],
    content: &Content,
) -> MatchStats {
    let mut world: World = tt_replay::initial_world(header, content);
    let mut m = MatchStats {
        seed: header.seed,
        ..MatchStats::default()
    };
    let cache_ids: Vec<tt_proto::CrateId> = world
        .crates
        .iter()
        .filter(|(_, c)| c.cache)
        .map(|(id, _)| id)
        .collect();
    m.caches.0 = cache_ids.len() as u32;
    // The deal happened at setup (#715).
    m.cards = world
        .teams
        .iter()
        .map(|t| {
            t.leader
                .and_then(|l| world.rules.leaders.get(l.card as usize))
                .map_or_else(String::new, |c| c.id.clone())
        })
        .collect();
    let specials: BTreeMap<WeaponId, String> = world
        .rules
        .leaders
        .iter()
        .map(|c| (c.special, c.id.clone()))
        .collect();
    let mut special_turn: Option<u32> = None;
    let name = |w: WeaponId| {
        content
            .weapons
            .get(w)
            .map_or_else(|| format!("#{}", w.0), |d| base_id(&d.id).to_string())
    };
    for (_, w) in content.weapons.iter() {
        if w.tags.contains(&Tag::Fragment)
            || w.tags.contains(&Tag::VehicleOnly)
            || w.id.starts_with('~')
        {
            continue;
        }
        m.weapons.insert(
            w.id.clone(),
            WeaponStats {
                infinite: matches!(w.ammo, Ammo::Infinite),
                movement: w.category == Category::Movement,
                ..WeaponStats::default()
            },
        );
    }
    // This turn: the team, whether it picked yet, which weapons it fired, the last weapon
    // to hit each mole (for drownings).
    let mut team: Option<TeamId> = None;
    let mut picked = false;
    let mut fired: Vec<String> = Vec::new();
    let mut last_hit: BTreeMap<WormId, (String, Option<TeamId>)> = BTreeMap::new();
    let team_of = |world: &World, w: WormId| world.worms.get(w).map(|w| w.team);
    for input in log {
        world.step(input, content);
        let events: Vec<SimEvent> = world.events.drain().collect();
        for ev in events {
            match ev {
                SimEvent::TurnStarted { team: t, .. } => {
                    m.turns += 1;
                    m.leaders.push(leader(&world));
                    if m.sudden_death {
                        m.turns_after_sudden_death += 1;
                    }
                    m.first.get_or_insert(t);
                    team = Some(t);
                    picked = false;
                    fired.clear();
                    last_hit.clear();
                    for (id, w) in content.weapons.iter() {
                        let Some(s) = m.weapons.get_mut(&w.id) else {
                            continue;
                        };
                        if world
                            .weapon_status(content, t, id)
                            .is_some_and(|st| st.usable())
                        {
                            s.available += 1;
                        }
                    }
                }
                SimEvent::Fired { weapon, .. } => {
                    // Once a turn: a burst fires a round at a time.
                    if let Some(c) = specials.get(&weapon) {
                        if special_turn != Some(m.turns) {
                            special_turn = Some(m.turns);
                            *m.specials.entry(c.clone()).or_default() += 1;
                        }
                    }
                    let n = name(weapon);
                    if let Some(s) = m.weapons.get_mut(&n) {
                        if !fired.contains(&n) {
                            fired.push(n.clone());
                            s.used += 1;
                        }
                        if !picked && !s.movement {
                            picked = true;
                            s.picks += 1;
                        }
                    }
                }
                SimEvent::Damaged {
                    worm,
                    amount,
                    source: DamageSource::Weapon { weapon, by },
                } => {
                    let n = name(weapon);
                    let shooter = by.and_then(|b| team_of(&world, b)).or(team);
                    let victim = team_of(&world, worm);
                    if let Some(s) = m.weapons.get_mut(&n) {
                        if victim.is_some() && victim == shooter {
                            s.own_damage += amount as u64;
                        } else {
                            s.enemy_damage += amount as u64;
                        }
                    }
                    last_hit.insert(worm, (n, shooter));
                }
                SimEvent::Died { worm, source } => {
                    let cause = Cause::of(&source);
                    *m.deaths.entry(cause).or_default() += 1;
                    let victim = team_of(&world, worm);
                    let credit = match source {
                        DamageSource::Weapon { weapon, by } => {
                            Some((name(weapon), by.and_then(|b| team_of(&world, b)).or(team)))
                        }
                        DamageSource::Drown | DamageSource::OffMap => last_hit.get(&worm).cloned(),
                        _ => None,
                    };
                    if let Some((n, shooter)) = credit {
                        if let Some(s) = m.weapons.get_mut(&n) {
                            if victim.is_some() && victim == shooter {
                                s.team_kills += 1;
                            } else {
                                s.kills += 1;
                                if cause == Cause::Water {
                                    s.drownings += 1;
                                }
                            }
                        }
                    }
                }
                SimEvent::EnvStarted { .. } => m.events += 1,
                SimEvent::SuddenDeath => m.sudden_death = true,
                SimEvent::VehicleToggled { .. } => m.vehicles += 1,
                SimEvent::SalvageCollected { count, .. } => m.collected += u32::from(count),
                SimEvent::CrateCollected { id, .. } if cache_ids.contains(&id) => {
                    m.caches.1 += 1;
                }
                SimEvent::Crafted { recipe, .. } => {
                    m.crafts += 1;
                    if let Some(r) = content.craft.recipes.get(recipe.0 as usize) {
                        *m.recipes.entry(r.id.clone()).or_default() += 1;
                    }
                }
                SimEvent::MatchEnded { winner } => {
                    m.over = true;
                    m.winner = winner;
                }
                _ => {}
            }
        }
        if m.over {
            break;
        }
    }
    m.ticks = world.tick;
    m
}

/// Diversity targets (`balance/targets.ron`): warnings, never failures.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Targets {
    /// Most of the picks that may go to infinite-ammo weapons.
    pub max_infinite_share: f64,
    /// Most of the picks any one weapon may take.
    pub max_pick_share: f64,
    /// Least share of kills the battlefield makes (water, falls, crushes, hazards).
    pub min_hazard_kill_share: f64,
    /// Least effective number of weapons picked (the exponential of the pick entropy).
    pub min_effective_weapons: f64,
    /// A weapon usable this many turns or more but picked on fewer than
    /// `min_pick_rate` of them is "never worth it".
    pub min_available: u32,
    /// See `min_available`.
    pub min_pick_rate: f64,
    /// Least share of matches with an environment event.
    pub min_event_share: f64,
    /// Least share of matches in which a vehicle was boarded.
    pub min_vehicle_share: f64,
    /// Largest first-player win rate off 50%.
    pub max_first_player_edge: f64,
    /// Most of the decided matches the team ahead at mid-match may win (#695).
    #[serde(default = "default_leader_wins")]
    pub max_leader_wins: f64,
}

fn default_leader_wins() -> f64 {
    0.75
}

impl Default for Targets {
    fn default() -> Self {
        Targets {
            max_infinite_share: 0.55,
            max_pick_share: 0.2,
            min_hazard_kill_share: 0.25,
            min_effective_weapons: 8.0,
            min_available: 40,
            min_pick_rate: 0.01,
            min_event_share: 0.9,
            min_vehicle_share: 0.4,
            max_first_player_edge: 0.1,
            max_leader_wins: default_leader_wins(),
        }
    }
}

/// Everything over many matches.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// Per match.
    pub matches: Vec<MatchStats>,
    /// Summed per weapon.
    pub weapons: BTreeMap<String, WeaponStats>,
}

/// The headline numbers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    /// Matches.
    pub matches: usize,
    /// Picks over all.
    pub picks: u32,
    /// Share of picks on infinite weapons.
    pub infinite_share: f64,
    /// The busiest weapon and its share of picks.
    pub top: (String, f64),
    /// Effective number of weapons picked, `exp(H)`.
    pub effective_weapons: f64,
    /// Share of kills the battlefield made.
    pub hazard_kill_share: f64,
    /// Share of matches with an environment event.
    pub event_share: f64,
    /// Share of matches with a vehicle boarded.
    pub vehicle_share: f64,
    /// Share of decided matches the first team won.
    pub first_player_wins: f64,
    /// Median turns.
    pub median_turns: u32,
    /// Share of matches reaching sudden death.
    pub sudden_death_share: f64,
    /// Share of decided matches with a leader at mid-match that the leader won (#695).
    pub leader_wins: f64,
    /// Most turns any match ran after sudden death began (#695).
    pub max_turns_after_sudden_death: u32,
}

impl Report {
    /// Add a match.
    pub fn push(&mut self, m: MatchStats) {
        for (k, s) in &m.weapons {
            let t = self.weapons.entry(k.clone()).or_default();
            t.available += s.available;
            t.picks += s.picks;
            t.used += s.used;
            t.enemy_damage += s.enemy_damage;
            t.own_damage += s.own_damage;
            t.kills += s.kills;
            t.team_kills += s.team_kills;
            t.drownings += s.drownings;
            t.infinite = s.infinite;
            t.movement = s.movement;
        }
        self.matches.push(m);
    }

    /// The headline numbers.
    pub fn summary(&self) -> Summary {
        let picks: u32 = self.weapons.values().map(|s| s.picks).sum();
        let p = picks.max(1) as f64;
        let infinite: u32 = self
            .weapons
            .values()
            .filter(|s| s.infinite)
            .map(|s| s.picks)
            .sum();
        let top = self
            .weapons
            .iter()
            .max_by_key(|(_, s)| s.picks)
            .map(|(k, s)| (k.clone(), s.picks as f64 / p))
            .unwrap_or_default();
        let h: f64 = self
            .weapons
            .values()
            .filter(|s| s.picks > 0)
            .map(|s| {
                let q = s.picks as f64 / p;
                -q * q.ln()
            })
            .sum();
        let mut deaths: BTreeMap<Cause, u32> = BTreeMap::new();
        for m in &self.matches {
            for (c, n) in &m.deaths {
                *deaths.entry(*c).or_default() += n;
            }
        }
        let all: u32 = deaths.values().sum();
        let hazard: u32 = deaths
            .iter()
            .filter(|(c, _)| c.is_hazard())
            .map(|(_, n)| n)
            .sum();
        let n = self.matches.len().max(1) as f64;
        let share = |f: &dyn Fn(&MatchStats) -> bool| {
            self.matches.iter().filter(|m| f(m)).count() as f64 / n
        };
        let decided: Vec<_> = self.matches.iter().filter(|m| m.winner.is_some()).collect();
        let first = decided.iter().filter(|m| m.winner == m.first).count() as f64
            / decided.len().max(1) as f64;
        let led: Vec<_> = decided
            .iter()
            .filter(|m| m.mid_leader().is_some())
            .collect();
        let leader_wins = led.iter().filter(|m| m.winner == m.mid_leader()).count() as f64
            / led.len().max(1) as f64;
        let mut turns: Vec<u32> = self.matches.iter().map(|m| m.turns).collect();
        turns.sort_unstable();
        Summary {
            matches: self.matches.len(),
            picks,
            infinite_share: infinite as f64 / p,
            top,
            effective_weapons: h.exp(),
            hazard_kill_share: hazard as f64 / all.max(1) as f64,
            event_share: share(&|m| m.events > 0),
            vehicle_share: share(&|m| m.vehicles > 0),
            first_player_wins: first,
            median_turns: turns.get(turns.len() / 2).copied().unwrap_or(0),
            sudden_death_share: share(&|m| m.sudden_death),
            leader_wins,
            max_turns_after_sudden_death: self
                .matches
                .iter()
                .map(|m| m.turns_after_sudden_death)
                .max()
                .unwrap_or(0),
        }
    }

    /// Where the numbers fall outside `t`, one line each.
    pub fn warnings(&self, t: &Targets) -> Vec<String> {
        let s = self.summary();
        let mut out = Vec::new();
        if s.infinite_share > t.max_infinite_share {
            out.push(format!(
                "infinite weapons take {:.0}% of picks (target ≤ {:.0}%)",
                s.infinite_share * 100.0,
                t.max_infinite_share * 100.0
            ));
        }
        if s.top.1 > t.max_pick_share {
            out.push(format!(
                "{} takes {:.0}% of picks (target ≤ {:.0}%)",
                s.top.0,
                s.top.1 * 100.0,
                t.max_pick_share * 100.0
            ));
        }
        if s.effective_weapons < t.min_effective_weapons {
            out.push(format!(
                "{:.1} weapons in effective use (target ≥ {:.0})",
                s.effective_weapons, t.min_effective_weapons
            ));
        }
        if s.hazard_kill_share < t.min_hazard_kill_share {
            out.push(format!(
                "the battlefield makes {:.0}% of kills (target ≥ {:.0}%)",
                s.hazard_kill_share * 100.0,
                t.min_hazard_kill_share * 100.0
            ));
        }
        if s.event_share < t.min_event_share {
            out.push(format!(
                "{:.0}% of matches have an environment event (target ≥ {:.0}%)",
                s.event_share * 100.0,
                t.min_event_share * 100.0
            ));
        }
        if s.vehicle_share < t.min_vehicle_share {
            out.push(format!(
                "{:.0}% of matches see a vehicle (target ≥ {:.0}%)",
                s.vehicle_share * 100.0,
                t.min_vehicle_share * 100.0
            ));
        }
        if s.leader_wins > t.max_leader_wins {
            out.push(format!(
                "the team ahead at mid-match wins {:.0}% of decided matches (target ≤ {:.0}%)",
                s.leader_wins * 100.0,
                t.max_leader_wins * 100.0
            ));
        }
        if (s.first_player_wins - 0.5).abs() > t.max_first_player_edge {
            out.push(format!(
                "the first team wins {:.0}% of decided matches",
                s.first_player_wins * 100.0
            ));
        }
        for (k, w) in &self.weapons {
            if !w.movement
                && w.available >= t.min_available
                && (w.picks as f64) < t.min_pick_rate * w.available as f64
            {
                out.push(format!(
                    "{k}: never worth it ({} picks in {} turns available)",
                    w.picks, w.available
                ));
            }
        }
        out
    }

    /// The report as Markdown.
    pub fn markdown(&self, title: &str, t: &Targets) -> String {
        let s = self.summary();
        let mut o = String::new();
        let _ = writeln!(o, "# Balance report: {title}\n");
        let _ = writeln!(
            o,
            "{} AI-vs-AI matches. The AI's preferences bias these numbers: read them as a \
             measuring stick for change, beside notes from human play.\n",
            s.matches
        );
        let _ = writeln!(o, "## Diversity\n");
        let _ = writeln!(o, "| Measure | Value | Target |\n| --- | --- | --- |");
        let _ = writeln!(
            o,
            "| Effective weapons picked | {:.1} | ≥ {:.0} |",
            s.effective_weapons, t.min_effective_weapons
        );
        let _ = writeln!(
            o,
            "| Infinite-ammo share of picks | {:.0}% | ≤ {:.0}% |",
            s.infinite_share * 100.0,
            t.max_infinite_share * 100.0
        );
        let _ = writeln!(
            o,
            "| Busiest weapon | {} {:.0}% | ≤ {:.0}% |",
            s.top.0,
            s.top.1 * 100.0,
            t.max_pick_share * 100.0
        );
        let _ = writeln!(
            o,
            "| Battlefield's share of kills | {:.0}% | ≥ {:.0}% |",
            s.hazard_kill_share * 100.0,
            t.min_hazard_kill_share * 100.0
        );
        let _ = writeln!(
            o,
            "| Matches with an event | {:.0}% | ≥ {:.0}% |",
            s.event_share * 100.0,
            t.min_event_share * 100.0
        );
        let _ = writeln!(
            o,
            "| Matches with a vehicle | {:.0}% | ≥ {:.0}% |",
            s.vehicle_share * 100.0,
            t.min_vehicle_share * 100.0
        );
        let _ = writeln!(
            o,
            "| First team's wins | {:.0}% | 50 ± {:.0}% |",
            s.first_player_wins * 100.0,
            t.max_first_player_edge * 100.0
        );
        let _ = writeln!(o, "| Median turns | {} | |", s.median_turns);
        let _ = writeln!(
            o,
            "| Reached sudden death | {:.0}% | |",
            s.sudden_death_share * 100.0
        );
        let _ = writeln!(
            o,
            "| Leader at mid-match wins | {:.0}% | ≤ {:.0}% |",
            s.leader_wins * 100.0,
            t.max_leader_wins * 100.0
        );
        let _ = writeln!(
            o,
            "| Most turns past sudden death | {} | |\n",
            s.max_turns_after_sudden_death
        );
        // Crafting (#693): how often, and what. No recipe should be most of them.
        let mut recipes: BTreeMap<&str, u32> = BTreeMap::new();
        for m in &self.matches {
            for (r, n) in &m.recipes {
                *recipes.entry(r.as_str()).or_default() += n;
            }
        }
        let crafts: u32 = recipes.values().sum();
        let collected: u32 = self.matches.iter().map(|m| m.collected).sum();
        let turns: u32 = self.matches.iter().map(|m| m.turns).sum();
        let (placed, taken) = self
            .matches
            .iter()
            .fold((0, 0), |(a, b), m| (a + m.caches.0, b + m.caches.1));
        // Leaders (#715): how often each card's team wins, and how often its special is
        // played.
        let mut cards: BTreeMap<&str, (u32, u32, u32)> = BTreeMap::new();
        for m in self.matches.iter().filter(|m| m.winner.is_some()) {
            for (i, c) in m.cards.iter().enumerate().filter(|(_, c)| !c.is_empty()) {
                let e = cards.entry(c.as_str()).or_default();
                e.0 += 1;
                e.1 += u32::from(m.winner == Some(TeamId(i as u8)));
            }
        }
        for m in &self.matches {
            for (c, n) in &m.specials {
                cards.entry(c.as_str()).or_default().2 += n;
            }
        }
        if !cards.is_empty() {
            let _ = writeln!(
                o,
                "Leaders (target: each wins 40-60% of decided matches it's dealt in a 2-team match)
"
            );
            let _ = writeln!(o, "| leader | dealt | won | win % | specials played |");
            let _ = writeln!(o, "|---|---|---|---|---|");
            for (c, (dealt, won, played)) in &cards {
                let _ = writeln!(
                    o,
                    "| {c} | {dealt} | {won} | {:.0}% | {played} |",
                    f64::from(*won) * 100.0 / f64::from((*dealt).max(1))
                );
            }
            let _ = writeln!(o);
        }
        if placed > 0 {
            let _ = writeln!(
                o,
                "Loot caches collected: {taken} of {placed} ({:.0}%, target ≥ 50%)\n",
                f64::from(taken) * 100.0 / f64::from(placed)
            );
        }
        if collected > 0 {
            let _ = writeln!(
                o,
                "Materials collected: {collected} ({:.2} a turn)\n",
                f64::from(collected) / f64::from(turns.max(1))
            );
        }
        if crafts > 0 {
            let _ = writeln!(
                o,
                "Crafts: {crafts} ({:.2} a turn)\n\n| Recipe | Crafts | Share |\n| --- | --- | --- |",
                f64::from(crafts) / f64::from(turns.max(1))
            );
            let mut by: Vec<_> = recipes.into_iter().collect();
            by.sort_by_key(|&(r, n)| (core::cmp::Reverse(n), r));
            for (r, n) in by {
                let _ = writeln!(
                    o,
                    "| {r} | {n} | {:.0}% |",
                    f64::from(n) * 100.0 / f64::from(crafts)
                );
            }
            let _ = writeln!(o);
        }
        let mut deaths: BTreeMap<Cause, u32> = BTreeMap::new();
        for m in &self.matches {
            for (c, n) in &m.deaths {
                *deaths.entry(*c).or_default() += n;
            }
        }
        let all: u32 = deaths.values().sum::<u32>().max(1);
        let _ = writeln!(o, "## Kills by cause\n");
        let _ = writeln!(o, "| Cause | Kills | Share |\n| --- | --- | --- |");
        for (c, n) in &deaths {
            let _ = writeln!(
                o,
                "| {c:?} | {n} | {:.0}% |",
                *n as f64 * 100.0 / all as f64
            );
        }
        let warnings = self.warnings(t);
        if !warnings.is_empty() {
            let _ = writeln!(o, "\n## Outside the targets\n");
            for w in &warnings {
                let _ = writeln!(o, "- {w}");
            }
        }
        let _ = writeln!(o, "\n## Weapons\n");
        let _ = writeln!(
            o,
            "| Weapon | Ammo | Available | Picks | Pick rate | Share | Dmg/use | Own dmg/use | Kills | Drowned |\n| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |"
        );
        let mut rows: Vec<_> = self
            .weapons
            .iter()
            .filter(|(_, w)| w.available > 0 || w.used > 0)
            .collect();
        rows.sort_by(|a, b| b.1.picks.cmp(&a.1.picks).then(a.0.cmp(b.0)));
        let p = s.picks.max(1) as f64;
        for (k, w) in rows {
            let u = w.used.max(1) as f64;
            let _ = writeln!(
                o,
                "| {k} | {} | {} | {} | {:.1}% | {:.1}% | {:.1} | {:.1} | {} | {} |",
                if w.movement {
                    "move"
                } else if w.infinite {
                    "∞"
                } else {
                    "lim"
                },
                w.available,
                w.picks,
                w.picks as f64 * 100.0 / w.available.max(1) as f64,
                w.picks as f64 * 100.0 / p,
                w.enemy_damage as f64 / u,
                w.own_damage as f64 / u,
                w.kills,
                w.drownings
            );
        }
        o
    }

    /// Per weapon, as CSV.
    pub fn csv(&self) -> String {
        let mut o = String::from(
            "weapon,infinite,movement,available,picks,used,enemy_damage,own_damage,kills,team_kills,drownings\n",
        );
        for (k, w) in &self.weapons {
            let _ = writeln!(
                o,
                "{k},{},{},{},{},{},{},{},{},{},{}",
                w.infinite,
                w.movement,
                w.available,
                w.picks,
                w.used,
                w.enemy_damage,
                w.own_damage,
                w.kills,
                w.team_kills,
                w.drownings
            );
        }
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::soak::{self, Clients, SoakConfig};
    use tt_replay::PlayerInfo;

    #[test]
    fn a_short_ai_match_is_tallied() {
        let content = tt_content::load::workspace_content()
            .for_preset("intermediate")
            .expect("preset");
        let mut header = ReplayHeader::new(
            &content,
            3,
            (0..2)
                .map(|t| PlayerInfo {
                    name: format!("AI {t}"),
                    team: TeamId(t),
                })
                .collect(),
        );
        header.map_params = Some(content.resolve_map(tt_proto::MapParams {
            map_type: tt_proto::MapTypeId("classic_hills".into()),
            theme: tt_proto::ThemeId("grassland".into()),
            size: tt_proto::MapSize::Small,
            seed: 3,
            water_level: tt_proto::Fx::from_ratio(1, 10),
            cavern: false,
            object_density: tt_proto::Fx::ZERO,
            bridges: 0,
            custom: Default::default(),
        }));
        let cfg = SoakConfig {
            ai_level: 3,
            clients: Clients::One,
            max_ticks: 60 * 60 * 3,
            ..SoakConfig::new(header.clone())
        };
        let r = soak::run(&cfg, &content).expect("soak");
        let m = observe(&header, &r.log, &content);
        assert!(m.turns >= 2, "turns {}", m.turns);
        assert!(m.weapons.contains_key("bazooka"));
        assert!(!m.weapons.keys().any(|k| k.starts_with('~')));
        let picks: u32 = m.weapons.values().map(|s| s.picks).sum();
        assert!(picks >= 1, "someone fired");
        let kills: u32 = m.weapons.values().map(|s| s.kills + s.team_kills).sum();
        assert!(kills <= m.deaths.values().sum::<u32>());
        let mut rep = Report::default();
        rep.push(m);
        let md = rep.markdown("test", &Targets::default());
        assert!(md.contains("| bazooka |"));
        assert!(rep.csv().lines().count() > 10);
    }

    #[test]
    fn private_copies_count_for_their_parent() {
        assert_eq!(base_id("~cluster_bomb/bomblet"), "cluster_bomb");
        assert_eq!(base_id("bazooka"), "bazooka");
    }
}
