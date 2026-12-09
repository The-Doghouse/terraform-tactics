//! Crafting in the sim (ADR 0005, #608): salvage drops, the team pouch and
//! `Command::Craft`.
//!
//! - **Drops** come from craters (by the terrain they blow out), barrels, mines, vehicle
//!   wrecks, fallen moles (a share of their team's pouch) and crates. Every roll draws from
//!   [`CraftState::rng`], seeded once from the `SALVAGE` stream, so crafting never shifts
//!   another system's draws, and with crafting off nothing is drawn at all.
//! - A drop is a small body ([`SalvageDrop`]): it flies, lands and rests like a crate, sinks
//!   in the sea, and any living mole touching it collects it for its team
//!   (`SimEvent::SalvageCollected`). Drops never hold the turn. At most [`MAX_DROPS`] lie
//!   about; past that the oldest goes.
//! - **The pouch** is `Team::salvage`, a count per `SalvageId`, capped at [`POUCH_MAX`].
//! - **Crafting** spends a recipe's inputs and applies its output at once: ammo, a heal, the
//!   team shield or a boon. It's not a shot. [`World::recipe_status`] says whether a team
//!   can craft a recipe now, and why not, for the UI.

use crate::arena::Arena;
use crate::body;
use crate::turn::TurnPhase;
use crate::World;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_content::craft::{Rarity, RecipeBoon, RecipeOutput, WeaponMod};
use tt_content::Content;
use tt_proto::{DropId, Fx, RecipeId, SalvageId, SimEvent, TeamId, Vec2Fx, WeaponId, WormId};
use tt_rng::Pcg64;
use tt_terrain::materials as m;

/// Most drops lying in the world at once.
pub const MAX_DROPS: usize = 64;
/// Most of one salvage kind a team can hold.
pub const POUCH_MAX: u16 = 99;
/// A drop's radius, px.
pub const RADIUS: Fx = Fx::from_int(3);

/// The salvage kinds drop tables name, by role, if the content has them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Kinds {
    /// From girders, concrete and wrecks.
    pub scrap: Option<SalvageId>,
    /// From barrels and mines.
    pub powder: Option<SalvageId>,
    /// From soil and rock.
    pub stone: Option<SalvageId>,
    /// From girders, mines and wrecks.
    pub wire: Option<SalvageId>,
    /// Seldom from rock and wrecks.
    pub crystal: Option<SalvageId>,
    /// From ice and snow.
    pub ice_shard: Option<SalvageId>,
    /// From craters by lava.
    pub lava_rock: Option<SalvageId>,
    /// Seldom from wrecks.
    pub alien_alloy: Option<SalvageId>,
}

/// The crafting rules a match runs under (the scheme's `crafting` section, resolved).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CraftRules {
    /// Drops and crafting are on.
    pub enabled: bool,
    /// Scales every drop chance.
    pub drop_rate: Fx,
    /// Salvage a fallen mole drops from its team's pouch.
    pub death_drop: u8,
    /// Crafts per turn.
    pub per_turn: u8,
    /// Chance a crate holds salvage.
    pub crate_chance: Fx,
    /// Which recipes the scheme allows, by `RecipeId` (empty = none loaded).
    pub allowed: Vec<bool>,
    /// What every team starts with.
    pub starting: Vec<(SalvageId, u8)>,
    /// Salvage kinds loaded.
    pub kinds_len: u16,
    /// Kinds by drop role.
    pub kinds: Kinds,
    /// Each kind's rarity, by `SalvageId` (crate contents are weighted by it).
    pub rarity: Vec<u8>,
    /// Weapon mods (#693): each moddable weapon's copy under each mod.
    pub mods: alloc::collections::BTreeMap<(WeaponId, WeaponMod), WeaponId>,
}

impl CraftRules {
    /// The rules for `content` under its scheme (off without one, or when it says so).
    pub fn from_content(content: &Content) -> CraftRules {
        let craft = &content.craft;
        let Some(s) = &content.scheme else {
            return CraftRules::default();
        };
        if !s.rules.craft_enabled || craft.salvage.is_empty() {
            return CraftRules::default();
        }
        let listed = &s.def.crafting.recipes;
        CraftRules {
            enabled: true,
            drop_rate: s.rules.craft_drop_rate,
            death_drop: s.rules.craft_death_drop,
            per_turn: s.rules.craft_per_turn,
            crate_chance: s.rules.craft_crate_chance,
            allowed: craft
                .recipes
                .iter()
                .map(|r| listed.is_empty() || listed.contains(&r.id))
                .collect(),
            starting: s
                .def
                .crafting
                .starting_salvage
                .iter()
                .filter_map(|(k, n)| Some((craft.salvage_id(k)?, *n)))
                .collect(),
            kinds_len: craft.salvage.len() as u16,
            kinds: Kinds {
                scrap: craft.salvage_id("scrap"),
                powder: craft.salvage_id("powder"),
                stone: craft.salvage_id("stone"),
                wire: craft.salvage_id("wire"),
                crystal: craft.salvage_id("crystal"),
                ice_shard: craft.salvage_id("ice_shard"),
                lava_rock: craft.salvage_id("lava_rock"),
                alien_alloy: craft.salvage_id("alien_alloy"),
            },
            rarity: craft
                .salvage
                .iter()
                .map(|k| match k.rarity {
                    Rarity::Common => 6,
                    Rarity::Uncommon => 3,
                    Rarity::Rare => 1,
                })
                .collect(),
            mods: content
                .weapons
                .iter()
                .filter(|(_, w)| !w.id.starts_with('~'))
                .flat_map(|(id, w)| {
                    WeaponMod::ALL.into_iter().filter_map(move |m| {
                        let copy = content
                            .weapons
                            .id_of(&tt_content::craft::mod_id(&w.id, m))?;
                        Some(((id, m), copy))
                    })
                })
                .collect(),
        }
    }
}

/// A salvage drop lying in (or flying through) the world.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SalvageDrop {
    /// Centre, px.
    pub pos: Vec2Fx,
    /// Velocity, px/tick.
    pub vel: Vec2Fx,
    /// On the ground.
    pub resting: bool,
    /// What kind.
    pub salvage: SalvageId,
    /// How many.
    pub count: u8,
    /// The tick it dropped (the oldest goes first past [`MAX_DROPS`]).
    pub born: u64,
}

/// Crafting's state in the world: its RNG, the drops lying about, and the fallen moles
/// already looted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CraftState {
    /// Every drop roll draws from this (never the root RNG).
    pub rng: Pcg64,
    /// Drops in the world, in index order.
    pub drops: Arena<DropId, SalvageDrop>,
    /// Fallen moles whose share has dropped.
    pub looted: Vec<WormId>,
}

impl CraftState {
    /// Fresh state, its RNG a sub-stream of the world's (not a fork: drawing it moves
    /// nothing else).
    pub fn new(root: &Pcg64) -> CraftState {
        CraftState {
            rng: root.stream(crate::rng_domains::SALVAGE),
            drops: Arena::new(),
            looted: Vec::new(),
        }
    }
}

/// Why a team can or can't craft a recipe now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecipeStatus {
    /// It can, now.
    Ready,
    /// Crafting is off in this match.
    Off,
    /// The scheme leaves this recipe out (or it doesn't exist).
    Barred,
    /// Not this team's turn, or its mole can't act now.
    NotNow,
    /// The team has crafted as often as the scheme allows this turn.
    Spent,
    /// The pouch lacks some input.
    Short,
    /// A weapon mod is already loaded for the next shot (#693).
    Loaded,
}

impl World {
    /// Team `team`'s count of salvage `kind`.
    pub fn salvage_of(&self, team: TeamId, kind: SalvageId) -> u16 {
        self.teams
            .get(team.0 as usize)
            .and_then(|t| t.salvage.get(kind.0 as usize))
            .copied()
            .unwrap_or(0)
    }

    /// Whether `team` can craft `recipe` now, and if not, why (read-only, for the UI).
    pub fn recipe_status(&self, content: &Content, team: TeamId, recipe: RecipeId) -> RecipeStatus {
        let r = &self.rules.craft;
        if !r.enabled {
            return RecipeStatus::Off;
        }
        let Some(rc) = content.craft.recipe(recipe) else {
            return RecipeStatus::Barred;
        };
        if !r.allowed.get(recipe.0 as usize).copied().unwrap_or(false) {
            return RecipeStatus::Barred;
        }
        // A call-in the match can't use would be wasted (#693).
        if let RecipeOutput::Ammo { weapon, .. } = rc.output {
            let call = matches!(
                content.weapons.get(weapon).map(|w| &w.launch),
                Some(tt_content::weapon::LaunchKind::VehicleEntry(_))
            );
            if call && !self.rules.crates.vehicle_calls.contains(&weapon) {
                return RecipeStatus::Barred;
            }
        }
        let now = self.turn.team == Some(team)
            && self.active.is_some()
            && matches!(
                self.turn.phase,
                TurnPhase::Ready { .. } | TurnPhase::Aim | TurnPhase::Retreat { .. }
            );
        if !now {
            return RecipeStatus::NotNow;
        }
        if self.turn.crafts >= r.per_turn {
            return RecipeStatus::Spent;
        }
        if matches!(rc.output, RecipeOutput::Mod { .. })
            && self
                .teams
                .get(team.0 as usize)
                .is_some_and(|t| t.weapon_mod.is_some())
        {
            return RecipeStatus::Loaded;
        }
        if self
            .recipe_cost(team, rc)
            .iter()
            .any(|(k, n)| self.salvage_of(team, *k) < u16::from(*n))
        {
            return RecipeStatus::Short;
        }
        RecipeStatus::Ready
    }
}

/// Add `count` of `kind` to `team`'s pouch, capped.
pub(crate) fn give(world: &mut World, team: TeamId, kind: SalvageId, count: u8) {
    let len = world.rules.craft.kinds_len as usize;
    let Some(t) = world.teams.get_mut(team.0 as usize) else {
        return;
    };
    if t.salvage.len() < len.max(kind.0 as usize + 1) {
        t.salvage.resize(len.max(kind.0 as usize + 1), 0);
    }
    let n = &mut t.salvage[kind.0 as usize];
    *n = (*n + u16::from(count)).min(POUCH_MAX);
}

/// Every team's starting salvage (at match setup).
pub(crate) fn stock(world: &mut World) {
    let start = world.rules.craft.starting.clone();
    for i in 0..world.teams.len() {
        if world.rules.craft.enabled {
            for (k, n) in &start {
                give(world, TeamId(i as u8), *k, *n);
            }
        }
    }
}

/// `team` crafts `recipe` if it may: spends the inputs, applies the output, counts the
/// craft. Ignored when [`World::recipe_status`] isn't `Ready`.
pub(crate) fn craft(world: &mut World, content: &Content, team: TeamId, recipe: RecipeId) {
    if world.recipe_status(content, team, recipe) != RecipeStatus::Ready {
        return;
    }
    let Some(rc) = content.craft.recipe(recipe) else {
        return;
    };
    let cost = world.recipe_cost(team, rc);
    if let Some(t) = world.teams.get_mut(team.0 as usize) {
        for (k, n) in &cost {
            if let Some(have) = t.salvage.get_mut(k.0 as usize) {
                *have = have.saturating_sub(u16::from(*n));
            }
        }
    }
    world.turn.crafts += 1;
    world.events.push(SimEvent::Crafted { team, recipe });
    match &rc.output {
        RecipeOutput::Ammo { weapon, count } => {
            let _ = world.ammo(content, team, *weapon); // sizes the team's table
            if let Some(Some(n)) = world
                .teams
                .get_mut(team.0 as usize)
                .and_then(|t| t.ammo.get_mut(weapon.0 as usize))
            {
                *n = n.saturating_add(u32::from(*count));
            }
        }
        RecipeOutput::Heal { hp } => {
            if let Some(id) = world.active.map(|a| a.worm) {
                if let Some(w) = world.worms.get_mut(id) {
                    w.health += Fx::from_int(i32::from(*hp));
                    w.poison = Fx::ZERO;
                    world.events.push(SimEvent::Healed {
                        worm: id,
                        amount: *hp,
                    });
                }
            }
        }
        RecipeOutput::Shield { percent, turns } => {
            let factor = Fx::from_ratio(i64::from(*percent), 100);
            let ids: Vec<WormId> = world
                .worms
                .iter()
                .filter(|(_, w)| w.team == team && w.is_alive())
                .map(|(id, _)| id)
                .collect();
            for id in ids {
                if let Some(w) = world.worms.get_mut(id) {
                    w.shield_turns = w.shield_turns.max(u32::from(*turns));
                    w.shield_factor = w.shield_factor.min(factor);
                    world.events.push(SimEvent::Shielded {
                        worm: id,
                        turns: w.shield_turns,
                    });
                }
            }
        }
        RecipeOutput::Boon { boon } => crate::crates::grant(
            world,
            match boon {
                RecipeBoon::CrateSpy => tt_proto::Boon::CrateSpy,
                RecipeBoon::ExtraTime => tt_proto::Boon::ExtraTime,
            },
        ),
        RecipeOutput::Mod { kind } => {
            if let Some(t) = world.teams.get_mut(team.0 as usize) {
                t.weapon_mod = Some(*kind);
            }
        }
        RecipeOutput::Salvage { kind, count } => give(world, team, *kind, *count),
    }
}

impl World {
    /// The weapon `team`'s next shot with `weapon` flies as (#693): its mod copy when the
    /// team has a mod loaded and the weapon takes it, else the weapon itself.
    pub fn modded(&self, team: TeamId, weapon: WeaponId) -> WeaponId {
        self.teams
            .get(team.0 as usize)
            .and_then(|t| t.weapon_mod)
            .and_then(|m| self.rules.craft.mods.get(&(weapon, m)).copied())
            .unwrap_or(weapon)
    }
}

/// Throw `count` of `kind` out from `pos`, up and to a random side.
fn spawn(world: &mut World, pos: Vec2Fx, kind: SalvageId, count: u8) {
    let rng = &mut world.craft.rng;
    // Up to 55° either side of straight up, 1.5–3.5 px/tick.
    let angle = (rng.unit() - Fx::HALF) * Fx::from_ratio(192, 100);
    let speed = Fx::from_ratio(3, 2) + rng.unit() * Fx::from_int(2);
    let vel = Vec2Fx::new(angle.sin(), -angle.cos()) * speed;
    if world.craft.drops.len() >= MAX_DROPS {
        if let Some(old) = world
            .craft
            .drops
            .iter()
            .min_by_key(|(_, d)| d.born)
            .map(|(id, _)| id)
        {
            world.craft.drops.remove(old);
        }
    }
    world.craft.drops.insert(SalvageDrop {
        pos,
        vel,
        resting: false,
        salvage: kind,
        count,
        born: world.tick,
    });
}

/// Roll `chance` (× the scheme's drop rate) and drop one `kind` at `pos` if it comes up.
fn roll(world: &mut World, pos: Vec2Fx, kind: Option<SalvageId>, chance: Fx) {
    roll_mined(world, pos, kind, chance, None);
}

/// [`roll`], but a drop goes straight to `miner`'s team half the time (#693): whoever
/// blows the crater mines it, and the rest flies out for anyone to grab.
fn roll_mined(
    world: &mut World,
    pos: Vec2Fx,
    kind: Option<SalvageId>,
    chance: Fx,
    miner: Option<WormId>,
) {
    let Some(kind) = kind else {
        return;
    };
    // The expected count: whole units always, then the fraction as a chance (#693).
    let mut p = (chance * world.rules.craft.drop_rate).min(Fx::from_int(4));
    while p > Fx::ZERO {
        if p < Fx::ONE && world.craft.rng.unit() >= p {
            break;
        }
        p -= Fx::ONE;
        let mined = miner
            .and_then(|m| Some((m, world.worms.get(m)?.team)))
            .filter(|_| world.craft.rng.unit() < Fx::HALF);
        match mined {
            Some((worm, team)) => {
                give(world, team, kind, 1);
                world.events.push(SimEvent::SalvageCollected {
                    worm,
                    salvage: kind,
                    count: 1,
                    pos,
                });
            }
            None => spawn(world, pos, kind, 1),
        }
    }
}

/// An explosion at `at` is about to blow out a crater of `radius` px: sample what it will
/// remove (nine points, before the carve) and roll a drop for each kind of ground found.
pub(crate) fn crater(world: &mut World, at: Vec2Fx, radius: u32, miner: Option<WormId>) {
    if !world.rules.craft.enabled || radius == 0 {
        return;
    }
    let r = radius as i32;
    let (cx, cy) = (at.x.floor_int() as i32, at.y.floor_int() as i32);
    let (a, d) = (r * 6 / 10, r * 42 / 100);
    let offsets = [
        (0, 0),
        (a, 0),
        (-a, 0),
        (0, a),
        (0, -a),
        (d, d),
        (-d, d),
        (d, -d),
        (-d, -d),
    ];
    // Samples by ground class: soil, rock, metal (girder, concrete), ice, snow, lava, ore.
    let mut n = [0i64; 7];
    for (dx, dy) in offsets {
        let mat = world.terrain.material_at(cx + dx, cy + dy);
        let class = match mat {
            // Sand gives stone like soil (#521).
            x if x == m::SOIL || x == m::SAND => 0,
            x if x == m::ROCK || x == m::STRATA => 1,
            x if x == m::GIRDER || x == m::CONCRETE => 2,
            x if x == m::ICE => 3,
            x if x == m::SNOW => 4,
            x if x == m::LAVA => 5,
            // An ore pocket is the place to dig for crystal (#648).
            x if x == m::ORE => 6,
            _ => continue,
        };
        n[class] += 1;
    }
    // Bigger craters turn up more: ×0.25 for a 10 px one up to ×1.5 at 60 px and over.
    let size = Fx::from_ratio(i64::from(r.clamp(10, 60)), 40);
    let k = world.rules.craft.kinds;
    let share = |c: i64, base: (i64, i64)| Fx::from_ratio(base.0 * c, base.1 * 9) * size;
    roll_mined(
        world,
        at,
        k.stone, // #693: common enough that a team crafts every few turns.
        share(n[0], (160, 100)) + share(n[1], (240, 100)),
        miner,
    );
    roll_mined(
        world,
        at,
        k.crystal,
        // An ore pocket is rich (#694): one and a half crystals for a crater of it.
        share(n[1], (10, 100)) + share(n[6], (150, 100)),
        miner,
    );
    roll_mined(world, at, k.scrap, share(n[2], (45, 100)), miner);
    roll_mined(world, at, k.wire, share(n[2], (15, 100)), miner);
    roll_mined(
        world,
        at,
        k.ice_shard,
        share(n[3], (35, 100)) + share(n[4], (10, 100)),
        miner,
    );
    roll_mined(world, at, k.lava_rock, share(n[5], (60, 100)), miner);
}

/// A barrel (`barrel`) or mine went off at `pos`.
pub(crate) fn object(world: &mut World, pos: Vec2Fx, barrel: bool) {
    if !world.rules.craft.enabled {
        return;
    }
    let k = world.rules.craft.kinds;
    if barrel {
        roll(world, pos, k.powder, Fx::from_ratio(80, 100));
        roll(world, pos, k.powder, Fx::from_ratio(40, 100));
        roll(world, pos, k.scrap, Fx::from_ratio(40, 100));
    } else {
        roll(world, pos, k.wire, Fx::from_ratio(60, 100));
        roll(world, pos, k.powder, Fx::from_ratio(50, 100));
    }
}

/// A vehicle was wrecked at `pos`.
pub(crate) fn wreck(world: &mut World, pos: Vec2Fx) {
    if !world.rules.craft.enabled {
        return;
    }
    let k = world.rules.craft.kinds;
    roll(world, pos, k.scrap, Fx::ONE);
    roll(world, pos, k.scrap, Fx::ONE);
    roll(world, pos, k.scrap, Fx::HALF);
    roll(world, pos, k.wire, Fx::HALF);
    roll(world, pos, k.crystal, Fx::from_ratio(15, 100));
    roll(world, pos, k.alien_alloy, Fx::from_ratio(15, 100));
}

/// A crate's salvage contents, if the scheme wants one this time (drawn from the crate
/// stream, and only when crafting is on, so other schemes keep their crate draws).
pub(crate) fn crate_contents(world: &World, rng: &mut Pcg64) -> Option<tt_proto::CrateContents> {
    let r = &world.rules.craft;
    if !r.enabled || r.crate_chance <= Fx::ZERO || rng.unit() >= r.crate_chance {
        return None;
    }
    let total: u64 = r.rarity.iter().map(|w| u64::from(*w)).sum();
    if total == 0 {
        return None;
    }
    let mut pick = rng.below(total);
    for (i, w) in r.rarity.iter().enumerate() {
        if pick < u64::from(*w) {
            let count = if *w >= 6 {
                2 + rng.below(3)
            } else {
                1 + rng.below(2)
            } as u8;
            return Some(tt_proto::CrateContents::Salvage(SalvageId(i as u16), count));
        }
        pick -= u64::from(*w);
    }
    None
}

/// Every tick: fallen moles drop their share, drops fly and land, and moles collect them.
pub(crate) fn step_all(world: &mut World) {
    if !world.rules.craft.enabled {
        return;
    }
    loot_the_fallen(world);
    let ids: Vec<DropId> = world.craft.drops.iter().map(|(id, _)| id).collect();
    let reach = RADIUS + world.rules.movement.radius;
    for id in ids {
        let Some(mut d) = world.craft.drops.get(id).cloned() else {
            continue;
        };
        if d.resting && !body::supported(world, d.pos, RADIUS) {
            d.resting = false;
        }
        if !d.resting {
            body::fall(world, &mut d.vel);
            if body::sweep(world, &mut d.pos, &mut d.vel, RADIUS) {
                d.resting = true;
            }
        }
        if body::lost(world, d.pos) {
            world.craft.drops.remove(id);
            continue;
        }
        let taker = world
            .worms
            .iter()
            .find(|(_, w)| w.is_alive() && (w.pos - d.pos).length() <= reach)
            .map(|(wid, w)| (wid, w.team));
        match taker {
            Some((worm, team)) => {
                world.craft.drops.remove(id);
                give(world, team, d.salvage, d.count);
                world.events.push(SimEvent::SalvageCollected {
                    worm,
                    salvage: d.salvage,
                    count: d.count,
                    pos: d.pos,
                });
            }
            None => {
                if let Some(slot) = world.craft.drops.get_mut(id) {
                    *slot = d;
                }
            }
        }
    }
}

/// A mole that has fallen (dead, out of the sea) drops up to `death_drop` salvage from its
/// team's pouch, once: the kinds picked at random among those the team holds.
fn loot_the_fallen(world: &mut World) {
    let share = world.rules.craft.death_drop;
    let fallen: Vec<(WormId, TeamId, Vec2Fx)> = world
        .worms
        .iter()
        .filter(|(id, w)| {
            w.motion.mode == crate::worm::MovementMode::Dead && !world.craft.looted.contains(id)
        })
        .map(|(id, w)| (id, w.team, w.pos))
        .collect();
    for (id, team, pos) in fallen {
        world.craft.looted.push(id);
        if share == 0 || pos.y >= world.terrain.water_level {
            continue; // drowned: its share stays with the team
        }
        for _ in 0..share {
            let held: Vec<SalvageId> = world
                .teams
                .get(team.0 as usize)
                .map(|t| {
                    t.salvage
                        .iter()
                        .enumerate()
                        .filter(|(_, n)| **n > 0)
                        .map(|(i, _)| SalvageId(i as u16))
                        .collect()
                })
                .unwrap_or_default();
            if held.is_empty() {
                break;
            }
            let kind = held[world.craft.rng.below(held.len() as u64) as usize];
            if let Some(n) = world
                .teams
                .get_mut(team.0 as usize)
                .and_then(|t| t.salvage.get_mut(kind.0 as usize))
            {
                *n -= 1;
            }
            spawn(world, pos, kind, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::TeamSetup;
    use tt_proto::{Command, IVec2, PlayerId, TickInput};
    use tt_terrain::{MaterialTable, Terrain};

    fn content(preset: &str) -> Content {
        tt_content::load::workspace_content()
            .for_preset(preset)
            .expect("scheme")
    }

    /// Two moles on a flat soil field with a rock band, crafting per `preset`.
    fn world(c: &Content) -> World {
        let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
        for x in 0..1024 {
            for y in 300..512 {
                t.set(x, y, if y > 330 { m::ROCK } else { m::SOIL });
            }
        }
        t.water_level = Fx::from_int(500);
        t.finish_tick();
        let mut w = World::with_terrain(5, c, t);
        // No leaders (#715): an Alchemist would make recipes cheaper.
        w.rules.leaders.clear();
        let teams = [
            TeamSetup {
                player: PlayerId(0),
                worms: 1,
            },
            TeamSetup {
                player: PlayerId(1),
                worms: 1,
            },
        ];
        w.setup_match(
            &teams,
            &[IVec2::new(300, 299), IVec2::new(700, 299)],
            Fx::from_int(100),
        )
        .expect("setup");
        w
    }

    fn run(w: &mut World, c: &Content, n: u32) -> Vec<SimEvent> {
        let mut out = Vec::new();
        for _ in 0..n {
            w.step(&TickInput::empty(w.tick, 2), c);
            out.extend(w.events.drain());
        }
        out
    }

    /// Step until the turn's mole may act (Ready or Aim).
    fn to_turn(w: &mut World, c: &Content) -> TeamId {
        for _ in 0..600 {
            if w.active.is_some()
                && matches!(w.turn.phase, TurnPhase::Ready { .. } | TurnPhase::Aim)
            {
                break;
            }
            run(w, c, 1);
        }
        w.turn.team.expect("a turn")
    }

    fn craft_cmd(w: &mut World, c: &Content, recipe: RecipeId) -> Vec<SimEvent> {
        let mut i = TickInput::empty(w.tick, 2);
        let me = w.active.map_or(0, |a| a.player.0 as usize);
        i.players[me].command = Some(Command::Craft { recipe });
        w.step(&i, c);
        w.events.drain().collect()
    }

    #[test]
    fn rules_follow_the_scheme() {
        let on = world(&content("intermediate"));
        assert!(on.rules.craft.enabled && on.rules.craft.kinds.stone.is_some());
        let off = world(&content("pro"));
        assert!(!off.rules.craft.enabled);
        // Off means no drops at all, however much is blown up.
        let c = content("pro");
        let mut w = off;
        for x in [200, 400, 600] {
            crater(&mut w, Vec2Fx::from_ints(x, 320), 50, None);
            object(&mut w, Vec2Fx::from_ints(x, 280), true);
            wreck(&mut w, Vec2Fx::from_ints(x, 280));
        }
        assert_eq!(w.craft.drops.len(), 0);
        run(&mut w, &c, 2);
    }

    #[test]
    fn craters_wrecks_and_barrels_drop_salvage_that_lands() {
        let c = content("crazy_crates"); // drop rate 2
        let mut w = world(&c);
        // Ten big craters: what each drops is the dice's, so enough of them that the
        // count doesn't hang on one roll.
        for x in [100, 180, 260, 340, 420, 500, 580, 660, 740, 850] {
            crater(&mut w, Vec2Fx::from_ints(x, 330), 60, None);
        }
        let from_ground = w.craft.drops.len();
        assert!(
            from_ground >= 1,
            "big craters in soil and rock drop: {from_ground}"
        );
        let k = w.rules.craft.kinds;
        assert!(w
            .craft
            .drops
            .iter()
            .all(|(_, d)| Some(d.salvage) == k.stone || Some(d.salvage) == k.crystal));
        wreck(&mut w, Vec2Fx::from_ints(500, 280));
        assert!(w
            .craft
            .drops
            .iter()
            .any(|(_, d)| Some(d.salvage) == k.scrap));
        // They fly, then rest on the ground.
        run(&mut w, &c, 240);
        assert!(w.craft.drops.iter().all(|(_, d)| d.resting), "all landed");
    }

    #[test]
    fn a_mole_touching_a_drop_collects_it_for_its_team() {
        let c = content("intermediate");
        let mut w = world(&c);
        run(&mut w, &c, 60); // moles settle
        let (id, mole) = w
            .worms
            .iter()
            .next()
            .map(|(i, m)| (i, m.clone()))
            .expect("mole");
        let stone = w.rules.craft.kinds.stone.expect("stone");
        let before = w.salvage_of(mole.team, stone);
        w.craft.drops.insert(SalvageDrop {
            pos: mole.pos - Vec2Fx::from_ints(0, 20),
            vel: Vec2Fx::ZERO,
            resting: false,
            salvage: stone,
            count: 2,
            born: w.tick,
        });
        let ev = run(&mut w, &c, 30);
        assert!(ev.iter().any(|e| matches!(
            e,
            SimEvent::SalvageCollected { worm, count: 2, .. } if *worm == id
        )));
        assert_eq!(w.salvage_of(mole.team, stone), before + 2);
        assert_eq!(w.craft.drops.len(), 0);
    }

    #[test]
    fn crafting_spends_the_inputs_and_gives_the_output_once_a_turn() {
        let c = content("intermediate");
        let mut w = world(&c);
        let team = to_turn(&mut w, &c);
        let dyn_recipe = c.craft.recipe_id("grapple_rope").expect("recipe");
        let dynamite = c.weapons.id_of("grapple_rope").expect("weapon");
        let (powder, wire) = (
            w.rules.craft.kinds.scrap.expect("scrap"),
            w.rules.craft.kinds.wire.expect("wire"),
        );
        // Short: nothing happens, and the status says why.
        let (p0, wi0) = (w.salvage_of(team, powder), w.salvage_of(team, wire));
        if p0 < 1 || wi0 < 2 {
            assert_eq!(w.recipe_status(&c, team, dyn_recipe), RecipeStatus::Short);
            let ev = craft_cmd(&mut w, &c, dyn_recipe);
            assert!(!ev.iter().any(|e| matches!(e, SimEvent::Crafted { .. })));
        }
        give(&mut w, team, powder, 5);
        give(&mut w, team, wire, 2);
        let (p0, wi0) = (w.salvage_of(team, powder), w.salvage_of(team, wire));
        let ammo0 = w.ammo(&c, team, dynamite).expect("limited");
        assert_eq!(w.recipe_status(&c, team, dyn_recipe), RecipeStatus::Ready);
        let ev = craft_cmd(&mut w, &c, dyn_recipe);
        assert!(ev
            .iter()
            .any(|e| matches!(e, SimEvent::Crafted { recipe, .. } if *recipe == dyn_recipe)));
        assert_eq!(w.salvage_of(team, powder), p0 - 1);
        assert_eq!(w.salvage_of(team, wire), wi0 - 2);
        assert_eq!(w.ammo(&c, team, dynamite), Some(ammo0 + 2));
        assert!(
            matches!(w.turn.phase, TurnPhase::Aim | TurnPhase::Ready { .. }),
            "not a shot"
        );
        // perTurn 1: a second craft this turn is refused at no cost.
        assert_eq!(w.recipe_status(&c, team, dyn_recipe), RecipeStatus::Spent);
        let ev = craft_cmd(&mut w, &c, dyn_recipe);
        assert!(!ev.iter().any(|e| matches!(e, SimEvent::Crafted { .. })));
        assert_eq!(w.salvage_of(team, powder), p0 - 1);
        // The other team can't craft on this turn.
        let other = TeamId(1 - team.0);
        assert_eq!(w.recipe_status(&c, other, dyn_recipe), RecipeStatus::NotNow);
    }

    #[test]
    fn the_shooter_mines_part_of_what_its_crater_digs_up() {
        // #693: about half of a crater's yield goes straight to the shooter's team.
        let c = content("intermediate");
        let mut w = world(&c);
        let team = to_turn(&mut w, &c);
        let miner = w.active.expect("active").worm;
        let stone = w.rules.craft.kinds.stone.expect("stone");
        let before = w.salvage_of(team, stone);
        for i in 0..10 {
            crater(
                &mut w,
                Vec2Fx::from_ints(100 + i * 70, 330),
                60,
                Some(miner),
            );
        }
        let mined = w.salvage_of(team, stone) - before;
        let flew = w.craft.drops.len() as u16;
        assert!(mined >= 4 && flew >= 4, "mined {mined}, flew {flew}");
    }

    #[test]
    fn mods_load_once_and_refining_turns_common_into_rare() {
        // #693.
        let c = content("intermediate");
        let mut w = world(&c);
        w.rules.craft.per_turn = 5;
        let team = to_turn(&mut w, &c);
        let heavy = c.craft.recipe_id("mod_heavy").expect("recipe");
        let refine = c.craft.recipe_id("refine_crystal").expect("recipe");
        let k = w.rules.craft.kinds;
        let (stone, scrap, crystal) = (
            k.stone.expect("stone"),
            k.scrap.expect("scrap"),
            k.crystal.expect("crystal"),
        );
        give(&mut w, team, stone, 20);
        give(&mut w, team, scrap, 5);
        assert_eq!(w.recipe_status(&c, team, heavy), RecipeStatus::Ready);
        craft_cmd(&mut w, &c, heavy);
        assert_eq!(w.teams[team.0 as usize].weapon_mod, Some(WeaponMod::Heavy));
        // One loaded at a time.
        assert_eq!(w.recipe_status(&c, team, heavy), RecipeStatus::Loaded);
        let (s0, c0) = (w.salvage_of(team, stone), w.salvage_of(team, crystal));
        assert_eq!(w.recipe_status(&c, team, refine), RecipeStatus::Ready);
        craft_cmd(&mut w, &c, refine);
        assert_eq!(w.salvage_of(team, stone), s0 - 3);
        assert_eq!(w.salvage_of(team, crystal), c0 + 1);
        // A call-in the match can't use is barred.
        let tank = c.craft.recipe_id("call_tank").expect("recipe");
        assert_ne!(w.recipe_status(&c, team, tank), RecipeStatus::Barred);
        w.rules.crates.vehicle_calls.clear();
        assert_eq!(w.recipe_status(&c, team, tank), RecipeStatus::Barred);
    }

    #[test]
    fn first_aid_heals_the_turns_mole_and_cures_poison() {
        let c = content("intermediate");
        let mut w = world(&c);
        let team = to_turn(&mut w, &c);
        let r = c.craft.recipe_id("first_aid").expect("recipe");
        let k = w.rules.craft.kinds;
        give(&mut w, team, k.crystal.expect("c"), 1);
        give(&mut w, team, k.stone.expect("s"), 1);
        let id = w.active.expect("active").worm;
        if let Some(m) = w.worms.get_mut(id) {
            m.health = Fx::from_int(40);
            m.poison = Fx::from_int(5);
        }
        craft_cmd(&mut w, &c, r);
        let m = w.worms.get(id).expect("mole");
        assert_eq!(m.health, Fx::from_int(65));
        assert_eq!(m.poison, Fx::ZERO);
    }

    #[test]
    fn a_fallen_mole_drops_part_of_its_teams_pouch() {
        let c = content("intermediate");
        let mut w = world(&c);
        run(&mut w, &c, 60);
        let (id, team) = w
            .worms
            .iter()
            .next()
            .map(|(i, m)| (i, m.team))
            .expect("mole");
        let scrap = w.rules.craft.kinds.scrap.expect("scrap");
        // Only scrap in the pouch (not the scheme's starting materials).
        w.teams[team.0 as usize].salvage.clear();
        give(&mut w, team, scrap, 5);
        let before = w.salvage_of(team, scrap);
        if let Some(m) = w.worms.get_mut(id) {
            crate::worm::die(m, id, tt_proto::DamageSource::OffMap, &mut w.events);
        }
        run(&mut w, &c, 2);
        let share = u16::from(w.rules.craft.death_drop);
        assert_eq!(w.salvage_of(team, scrap), before - share);
        assert_eq!(w.craft.drops.len(), share as usize);
        // Once only.
        run(&mut w, &c, 5);
        assert_eq!(w.salvage_of(team, scrap), before - share);
    }

    #[test]
    fn drops_are_capped_and_the_oldest_goes() {
        let c = content("crazy_crates");
        let mut w = world(&c);
        let stone = w.rules.craft.kinds.stone.expect("stone");
        for i in 0..(MAX_DROPS + 5) {
            w.tick = i as u64;
            spawn(&mut w, Vec2Fx::from_ints(100 + i as i32, 100), stone, 1);
        }
        assert_eq!(w.craft.drops.len(), MAX_DROPS);
        assert!(w.craft.drops.iter().all(|(_, d)| d.born >= 5));
    }

    #[test]
    fn the_pouch_is_capped() {
        let c = content("intermediate");
        let mut w = world(&c);
        let stone = w.rules.craft.kinds.stone.expect("stone");
        for _ in 0..10 {
            give(&mut w, TeamId(0), stone, 50);
        }
        assert_eq!(w.salvage_of(TeamId(0), stone), POUCH_MAX);
    }
}
