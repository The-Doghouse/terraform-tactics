//! Leaders (#715): the deckbuilding hook. `content/leaders/<id>.ron` holds a leader card:
//! a name, a line, a passive the team keeps while its leader mole lives, and a special (a
//! weapon tagged [`Tag::Leader`]) the leader can play. At match start the sim deals one
//! card to each team from the scheme's pool (`tt_sim::leaders`).
//!
//! Cards are in the content hash and the handshake manifest; which team got which is dealt
//! from the match seed, so peers agree without exchanging anything.

use crate::validate::{Issue, Report};
use crate::weapon::{Tag, WeaponDef};
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;
use tt_proto::WeaponId;

/// What a leader gives its team while it lives (#715). A closed set: each is read where
/// it acts in the sim.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum Passive {
    /// The team's living moles heal `hp` at the start of each of its turns.
    #[serde(rename_all = "camelCase")]
    Regen {
        /// HP a turn.
        hp: u16,
    },
    /// The team's weapon blasts dig craters `percent` wider.
    #[serde(rename_all = "camelCase")]
    CraterScale {
        /// Percent wider.
        percent: u16,
    },
    /// One more shot a turn with hitscan weapons (guns).
    ExtraGunShot,
    /// The team's weapons deal `percent` more damage.
    #[serde(rename_all = "camelCase")]
    DamageBoost {
        /// Percent more.
        percent: u16,
    },
    /// The team's moles walk half again as fast and take no fall damage.
    Fleet,
    /// The leader takes `percent` less damage.
    #[serde(rename_all = "camelCase")]
    Armour {
        /// Percent less.
        percent: u16,
    },
    /// Every recipe costs one less of its largest input (never below one).
    Thrifty,
    /// Girders and other bar-placing tools cost no ammo.
    FreeGirders,
}

/// A leader card as written (`content/leaders/<id>.ron`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LeaderDef {
    /// Unique snake_case id.
    pub id: String,
    /// Display name ("Medic").
    pub name: String,
    /// What the passive does, one short line for the HUD.
    pub line: String,
    /// What the special does, one short line.
    #[serde(default, alias = "special_line")]
    pub special_line: String,
    /// The card's icon (an atlas region, e.g. `leader/medic`).
    pub icon: String,
    /// The leader mole's health as a multiple of the team's (`0.5..=3`).
    #[serde(default = "one")]
    pub health: f64,
    /// The passive.
    pub passive: Passive,
    /// The special: a weapon id tagged `Leader`.
    pub special: String,
    /// Rounds of the special the team gets (`1..=5`).
    #[serde(default = "one_u8")]
    pub rounds: u8,
}

fn one() -> f64 {
    1.0
}

fn one_u8() -> u8 {
    1
}

/// A leader card resolved for the sim.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ResolvedLeader {
    /// Id.
    pub id: String,
    /// Health multiple.
    pub health: Fx,
    /// The passive.
    pub passive: Passive,
    /// The special's weapon.
    pub special: WeaponId,
    /// Rounds of it.
    pub rounds: u8,
}

/// Check one card against the weapon definitions (sorted by id).
pub fn validate(l: &LeaderDef, defs: &[WeaponDef]) -> Report {
    let mut r = Report::default();
    let mut err = |field: &str, message: String| {
        r.errors.push(Issue {
            path: alloc::format!("{}.{field}", l.id),
            message,
        })
    };
    let snake = l.id.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && l.id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !snake {
        err("id", String::from("must be snake_case"));
    }
    if l.name.trim().is_empty() {
        err("name", String::from("is empty"));
    }
    if !(0.5..=3.0).contains(&l.health) {
        err("health", alloc::format!("{} is outside 0.5..=3", l.health));
    }
    if !(1..=5).contains(&l.rounds) {
        err("rounds", alloc::format!("{} is outside 1..=5", l.rounds));
    }
    let pct = |p: u16| (1..=100).contains(&p);
    let ok = match l.passive {
        Passive::Regen { hp } => (1..=50).contains(&hp),
        Passive::CraterScale { percent }
        | Passive::DamageBoost { percent }
        | Passive::Armour { percent } => pct(percent),
        Passive::ExtraGunShot | Passive::Fleet | Passive::Thrifty | Passive::FreeGirders => true,
    };
    if !ok {
        err("passive", String::from("its amount is out of range"));
    }
    match defs.iter().find(|w| w.id == l.special) {
        None => err("special", alloc::format!("unknown weapon {:?}", l.special)),
        Some(w) if !w.tags.contains(&Tag::Leader) => err(
            "special",
            alloc::format!("{:?} isn't tagged Leader", l.special),
        ),
        Some(_) => {}
    }
    r.ok = r.errors.is_empty();
    r
}

/// Resolve a valid card (`defs` sorted by id, as the weapon table).
pub fn resolve(l: &LeaderDef, defs: &[WeaponDef]) -> ResolvedLeader {
    let special = defs
        .iter()
        .position(|w| w.id == l.special)
        .map_or(WeaponId(u16::MAX), |i| WeaponId(i as u16));
    ResolvedLeader {
        id: l.id.clone(),
        health: crate::fixed::decimal_to_fx(l.health).unwrap_or(Fx::ONE),
        passive: l.passive,
        special,
        rounds: l.rounds,
    }
}

/// Leader cards, sorted by id ([`crate::Content::add_leaders`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LeaderTables {
    /// As written.
    pub defs: Vec<LeaderDef>,
    /// Resolved, same order.
    pub cards: Vec<ResolvedLeader>,
}

impl LeaderTables {
    /// The index of the card with `id`.
    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.defs.iter().position(|d| d.id == id)
    }
}
