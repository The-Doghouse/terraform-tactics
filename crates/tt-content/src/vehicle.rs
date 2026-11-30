//! Vehicles (CLAUDE.md §9.2): content, one per `content/vehicles/<id>.ron`.
//!
//! ```ron
//! Vehicle(
//!     id: "tank", name: "Tank", sprite: "veh/tank",
//!     movement: Tracked(speed: 0.7, max_step_px: 4),
//!     radius_px: 12, health: 150, damage_scale: 0.6, fuel_ticks: 0,
//!     weapons: ["tank_cannon", "tank_mg"], wreck: "vehicle_blast",
//! )
//! ```
//! A vehicle is its own entity (`tt_sim::vehicles`). Its weapons are ordinary weapons
//! tagged `VehicleOnly`. `wreck` is the blast weapon it runs when destroyed. Like weapons,
//! `Vehicle<f64>` is the authoring form and `Vehicle<Fx>` the resolved one, and the
//! resolved table is part of the content hash.

use crate::fixed::decimal_to_fx;
use crate::validate::{Issue, Report};
use crate::weapon::{ResolveError, Tag, WeaponDef};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;

/// A vehicle kind.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Vehicle<N> {
    /// Stable id, `snake_case`.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Sprite atlas region (presentation).
    pub sprite: String,
    /// How it moves.
    pub movement: Movement<N>,
    /// Collision radius, px.
    #[serde(alias = "radius_px")]
    pub radius_px: N,
    /// Hit points.
    pub health: N,
    /// Multiplier on explosive damage it takes.
    #[serde(alias = "damage_scale")]
    pub damage_scale: N,
    /// Fuel, in ticks of powered flight (0 = needs none).
    #[serde(default, alias = "fuel_ticks")]
    pub fuel_ticks: u32,
    /// Its weapons (ids of `VehicleOnly` weapons), the first selected on boarding.
    pub weapons: Vec<String>,
    /// Blast weapon run when it is destroyed.
    pub wreck: String,
}

/// Authoring form.
pub type VehicleDef = Vehicle<f64>;
/// Sim form.
pub type ResolvedVehicle = Vehicle<Fx>;

/// Locomotion.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all_fields = "camelCase")]
pub enum Movement<N> {
    /// Drives along the ground (tank): `speed` px/tick, climbing steps up to `maxStepPx`.
    #[serde(rename_all = "camelCase")]
    Tracked {
        /// Driving speed, px per tick.
        speed: N,
        /// Highest step it climbs, px.
        #[serde(alias = "max_step_px")]
        max_step_px: u32,
    },
    /// Flies (helicopter): `thrust` px/tick² up while powered, `strafe` px/tick² sideways,
    /// at most `maxSpeed` px/tick. Unpowered (no rider, no fuel), it falls.
    #[serde(rename_all = "camelCase")]
    Rotor {
        /// Upward acceleration while thrusting, px/tick².
        thrust: N,
        /// Sideways acceleration, px/tick².
        strafe: N,
        /// Speed cap, px/tick.
        #[serde(alias = "max_speed")]
        max_speed: N,
    },
    /// Hovers (hovercraft): drives like `Tracked`, but the sea surface is ground to it, and
    /// on ice or water it glides on after the controls are let go.
    #[serde(rename_all = "camelCase")]
    Hover {
        /// Driving speed, px per tick.
        speed: N,
        /// Highest step it climbs, px.
        #[serde(alias = "max_step_px")]
        max_step_px: u32,
    },
    /// Walks (mech): like `Tracked`, plus a jump (Enter or W) of `jump` px/tick upward and
    /// twice `speed` forward.
    #[serde(rename_all = "camelCase")]
    Walker {
        /// Walking speed, px per tick.
        speed: N,
        /// Highest step it climbs, px.
        #[serde(alias = "max_step_px")]
        max_step_px: u32,
        /// Upward jump speed, px per tick.
        jump: N,
    },
    /// Swims (submarine): moves freely in any direction under the sea at up to `speed`
    /// px/tick (arrows or W/A/S/D). Out of the water it falls and is stranded.
    #[serde(rename_all = "camelCase")]
    Submarine {
        /// Top speed under water, px per tick.
        speed: N,
    },
    /// Burrows (drill rig): drives like `Tracked`, and where a wall blocks it, or while S
    /// is held, it drills a tunnel its own size at `speed`. Drilling burns fuel.
    #[serde(rename_all = "camelCase")]
    Burrow {
        /// Driving and drilling speed, px per tick.
        speed: N,
        /// Highest step it climbs without drilling, px.
        #[serde(alias = "max_step_px")]
        max_step_px: u32,
    },
}

impl VehicleDef {
    /// Convert decimals to [`Fx`].
    pub fn resolve(&self) -> Result<ResolvedVehicle, Vec<ResolveError>> {
        let mut errors = Vec::new();
        let mut fx = |field: &str, v: f64| {
            decimal_to_fx(v).unwrap_or_else(|error| {
                errors.push(ResolveError {
                    path: format!("{}.{field}", self.id),
                    error,
                });
                Fx::ZERO
            })
        };
        let movement = match &self.movement {
            Movement::Tracked { speed, max_step_px } => Movement::Tracked {
                speed: fx("movement.speed", *speed),
                max_step_px: *max_step_px,
            },
            Movement::Rotor {
                thrust,
                strafe,
                max_speed,
            } => Movement::Rotor {
                thrust: fx("movement.thrust", *thrust),
                strafe: fx("movement.strafe", *strafe),
                max_speed: fx("movement.maxSpeed", *max_speed),
            },
            Movement::Hover { speed, max_step_px } => Movement::Hover {
                speed: fx("movement.speed", *speed),
                max_step_px: *max_step_px,
            },
            Movement::Walker {
                speed,
                max_step_px,
                jump,
            } => Movement::Walker {
                speed: fx("movement.speed", *speed),
                max_step_px: *max_step_px,
                jump: fx("movement.jump", *jump),
            },
            Movement::Submarine { speed } => Movement::Submarine {
                speed: fx("movement.speed", *speed),
            },
            Movement::Burrow { speed, max_step_px } => Movement::Burrow {
                speed: fx("movement.speed", *speed),
                max_step_px: *max_step_px,
            },
        };
        let v = Vehicle {
            id: self.id.clone(),
            name: self.name.clone(),
            sprite: self.sprite.clone(),
            movement,
            radius_px: fx("radiusPx", self.radius_px),
            health: fx("health", self.health),
            damage_scale: fx("damageScale", self.damage_scale),
            fuel_ticks: self.fuel_ticks,
            weapons: self.weapons.clone(),
            wreck: self.wreck.clone(),
        };
        if errors.is_empty() {
            Ok(v)
        } else {
            Err(errors)
        }
    }
}

/// Validate one vehicle against the weapon definitions.
pub fn validate_vehicle(v: &VehicleDef, weapons: &[WeaponDef]) -> Report {
    let mut r = Report::default();
    let id = if v.id.is_empty() { "<no id>" } else { &v.id };
    let mut err = |field: &str, msg: String| {
        r.errors.push(Issue {
            path: format!("{id}.{field}"),
            message: msg,
        })
    };
    let ok_id = {
        let mut c = v.id.chars();
        matches!(c.next(), Some('a'..='z')) && c.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
    };
    if !ok_id {
        err("id", String::from("must be snake_case"));
    }
    if v.name.trim().is_empty() {
        err("name", String::from("must not be empty"));
    }
    let mut range = |field: &str, x: f64, lo: f64, hi: f64| {
        if !(lo..=hi).contains(&x) {
            err(field, format!("{x} is outside {lo}..={hi}"));
        }
    };
    range("radiusPx", v.radius_px, 4.0, 64.0);
    range("health", v.health, 1.0, 2000.0);
    range("damageScale", v.damage_scale, 0.0, 10.0);
    range("fuelTicks", v.fuel_ticks as f64, 0.0, 36_000.0);
    match &v.movement {
        Movement::Tracked { speed, max_step_px }
        | Movement::Hover { speed, max_step_px }
        | Movement::Burrow { speed, max_step_px } => {
            range("movement.speed", *speed, 0.05, 8.0);
            range("movement.maxStepPx", *max_step_px as f64, 0.0, 32.0);
        }
        Movement::Walker {
            speed,
            max_step_px,
            jump,
        } => {
            range("movement.speed", *speed, 0.05, 8.0);
            range("movement.maxStepPx", *max_step_px as f64, 0.0, 32.0);
            range("movement.jump", *jump, 0.5, 12.0);
        }
        Movement::Submarine { speed } => range("movement.speed", *speed, 0.05, 8.0),
        Movement::Rotor {
            thrust,
            strafe,
            max_speed,
        } => {
            range("movement.thrust", *thrust, 0.01, 2.0);
            range("movement.strafe", *strafe, 0.0, 2.0);
            range("movement.maxSpeed", *max_speed, 0.1, 16.0);
        }
    }
    let find = |wid: &str| weapons.iter().find(|w| w.id == wid);
    if v.weapons.is_empty() {
        r.errors.push(Issue {
            path: format!("{id}.weapons"),
            message: String::from("a vehicle needs at least one weapon"),
        });
    }
    for (i, w) in v.weapons.iter().enumerate() {
        match find(w) {
            Some(def) if def.tags.contains(&Tag::VehicleOnly) => {}
            Some(_) => r.errors.push(Issue {
                path: format!("{id}.weapons[{i}]"),
                message: format!("{w:?} must be tagged VehicleOnly"),
            }),
            None => r.errors.push(Issue {
                path: format!("{id}.weapons[{i}]"),
                message: format!("unknown weapon {w:?}"),
            }),
        }
    }
    match find(&v.wreck) {
        Some(def) if def.tags.contains(&Tag::Fragment) => {}
        Some(_) => r.errors.push(Issue {
            path: format!("{id}.wreck"),
            message: format!("{:?} must be a Fragment blast weapon", v.wreck),
        }),
        None => r.errors.push(Issue {
            path: format!("{id}.wreck"),
            message: format!("unknown weapon {:?}", v.wreck),
        }),
    }
    r.ok = r.errors.is_empty();
    r
}

/// Apply a scheme's per-kind overrides to the resolved table (§7.4 for vehicles). Unknown
/// kinds and fields that don't apply to a kind are reported, as `vehicles.overrides.<id>`
/// paths under `scheme_id`.
pub fn apply_overrides(
    vehicles: &[ResolvedVehicle],
    overrides: &alloc::collections::BTreeMap<String, crate::scheme::VehicleOverride>,
    scheme_id: &str,
) -> Result<Vec<ResolvedVehicle>, Report> {
    let mut out = vehicles.to_vec();
    let mut r = Report::default();
    for (id, o) in overrides {
        let path = |f: &str| format!("{scheme_id}.vehicles.overrides.{id}{f}");
        let Some(v) = out.iter_mut().find(|v| &v.id == id) else {
            r.errors.push(Issue {
                path: path(""),
                message: format!("unknown vehicle {id:?}"),
            });
            continue;
        };
        let fx = |f: &str, x: f64, r: &mut Report| match decimal_to_fx(x) {
            Ok(v) => Some(v),
            Err(e) => {
                r.errors.push(Issue {
                    path: path(f),
                    message: format!("{e:?}"),
                });
                None
            }
        };
        if let Some(x) = o.health.and_then(|x| fx(".health", x, &mut r)) {
            v.health = x;
        }
        if let Some(x) = o.damage_scale.and_then(|x| fx(".damageScale", x, &mut r)) {
            v.damage_scale = x;
        }
        if let Some(t) = o.fuel_ticks {
            v.fuel_ticks = t;
        }
        if let Some(x) = o.speed.and_then(|x| fx(".speed", x, &mut r)) {
            match &mut v.movement {
                Movement::Tracked { speed, .. }
                | Movement::Hover { speed, .. }
                | Movement::Walker { speed, .. }
                | Movement::Submarine { speed }
                | Movement::Burrow { speed, .. } => *speed = x,
                Movement::Rotor { max_speed, .. } => *max_speed = x,
            }
        }
        if let Some(x) = o.jump.and_then(|x| fx(".jump", x, &mut r)) {
            match &mut v.movement {
                Movement::Walker { jump, .. } => *jump = x,
                _ => r.errors.push(Issue {
                    path: path(".jump"),
                    message: String::from("does not apply to this vehicle"),
                }),
            }
        }
    }
    r.ok = r.errors.is_empty();
    if r.ok {
        Ok(out)
    } else {
        Err(r)
    }
}
