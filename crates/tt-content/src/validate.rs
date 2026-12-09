//! The single content validator (CLAUDE.md §13.4), shared by the loader, the in-game editors
//! and the HTTP API (`POST /weapons/validate`).
//!
//! - **Errors** make content unloadable.
//! - **Warnings** are suspicious but legal.
//! - **Balance hints** compare a weapon against the rest of the set; never errors.
//!
//! Paths use the JSON (camelCase) field names: `bazooka.charge.maxPower`.

use crate::weapon::*;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

/// One finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    /// Field path, e.g. `bazooka.launch.impact.restitution`.
    pub path: String,
    /// Human-readable explanation.
    pub message: String,
}

/// Validation result; the API returns it as `{ ok, errors, warnings, balanceHints }`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// `errors.is_empty()`.
    pub ok: bool,
    /// Must be fixed before the content loads.
    pub errors: Vec<Issue>,
    /// Legal but suspicious.
    pub warnings: Vec<Issue>,
    /// Balance comparisons against the rest of the set.
    pub balance_hints: Vec<Issue>,
}

impl Report {
    fn push(list: &mut Vec<Issue>, path: String, message: impl Into<String>) {
        list.push(Issue {
            path,
            message: message.into(),
        });
    }

    fn finish(mut self) -> Report {
        self.ok = self.errors.is_empty();
        self
    }

    /// Append another report's findings.
    pub fn merge(&mut self, other: Report) {
        self.errors.extend(other.errors);
        self.warnings.extend(other.warnings);
        self.balance_hints.extend(other.balance_hints);
        self.ok = self.errors.is_empty();
    }
}

struct V<'a> {
    id: &'a str,
    r: Report,
}

impl V<'_> {
    fn path(&self, field: &str) -> String {
        format!("{}.{field}", self.id)
    }
    fn error(&mut self, field: &str, msg: impl Into<String>) {
        let p = self.path(field);
        Report::push(&mut self.r.errors, p, msg);
    }
    fn warn(&mut self, field: &str, msg: impl Into<String>) {
        let p = self.path(field);
        Report::push(&mut self.r.warnings, p, msg);
    }
    /// `lo <= x <= hi` (NaN fails).
    fn range(&mut self, field: &str, x: f64, lo: f64, hi: f64) {
        if !(lo..=hi).contains(&x) {
            self.error(field, format!("{x} is outside {lo}..={hi}"));
        }
    }
    /// `x > 0` and finite.
    fn positive(&mut self, field: &str, x: f64) {
        if !(x > 0.0 && x.is_finite()) {
            self.error(field, format!("{x} must be a positive number"));
        }
    }
}

fn valid_id(id: &str) -> bool {
    // A parent's private copy of a fragment (`~parent/child`, `scheme::apply_layers`).
    if let Some((parent, child)) = id.strip_prefix('~').and_then(|r| r.rsplit_once('/')) {
        // A weapon mod's copy names the mod after a `+` (`~bazooka/+heavy`, #693).
        return valid_id(parent) && valid_id(child.strip_prefix('+').unwrap_or(child));
    }
    let mut chars = id.chars();
    matches!(chars.next(), Some('a'..='z'))
        && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
}

/// Largest coordinate magnitude Q32.32 can hold, with headroom for arithmetic.
const MAX_MAGNITUDE: f64 = 1_000_000.0;

/// Validate one weapon in isolation.
pub fn validate_weapon(w: &WeaponDef) -> Report {
    let mut v = V {
        id: if w.id.is_empty() { "<no id>" } else { &w.id },
        r: Report::default(),
    };
    if !valid_id(&w.id) {
        v.error("id", "must be snake_case: a-z first, then a-z, 0-9, _");
    }
    if w.name.trim().is_empty() {
        v.error("name", "must not be empty");
    }
    if w.uses_per_turn == 0 {
        v.error("usesPerTurn", "must be at least 1");
    }
    if w.tags.contains(&Tag::VehicleOnly) && w.crate_probability != 0.0 {
        v.error(
            "crateProbability",
            "a VehicleOnly weapon never comes from crates",
        );
    }
    if w.tags.contains(&Tag::Fragment) {
        if w.ammo != Ammo::Limited(0) {
            v.error(
                "ammo",
                "a Fragment must have Limited(0) ammo (never selectable)",
            );
        }
        if w.crate_probability != 0.0 {
            v.error("crateProbability", "a Fragment never comes from crates");
        }
    } else if w.tags.contains(&Tag::Leader) {
        // A leader's special (#715): its rounds come with the leader, never otherwise.
        if w.ammo != Ammo::Limited(0) {
            v.error("ammo", "a Leader special must have Limited(0) ammo");
        }
        if w.crate_probability != 0.0 {
            v.error(
                "crateProbability",
                "a Leader special never comes from crates",
            );
        }
    } else if w.ammo == Ammo::Limited(0) {
        v.warn("ammo", "Limited(0): the weapon can only come from crates");
    }
    v.range("crateProbability", w.crate_probability, 0.0, 1.0);
    if let Some(c) = &w.charge {
        v.range("charge.minPower", c.min_power, 0.0, 1.0);
        v.range("charge.maxPower", c.max_power, 0.0, 1.0);
        if c.min_power > c.max_power {
            v.error("charge", "minPower exceeds maxPower");
        }
        if c.charge_ticks == 0 {
            v.error("charge.chargeTicks", "must be at least 1");
        } else if c.charge_ticks > 600 {
            v.warn("charge.chargeTicks", "over 10 s to charge");
        }
    }
    if let AimMode::Angular { min_deg, max_deg } = w.aim {
        v.range("aim.minDeg", min_deg, -180.0, 180.0);
        v.range("aim.maxDeg", max_deg, -180.0, 180.0);
        if min_deg >= max_deg {
            v.error("aim", "minDeg must be below maxDeg");
        }
    }
    if let Some(f) = &w.fuse {
        if !(f.seconds > 0.0 && f.seconds <= 30.0) {
            v.error("fuse.seconds", format!("{} is outside (0, 30]", f.seconds));
        }
    }
    let fused = w.fuse.is_some();
    match &w.launch {
        LaunchKind::Projectile(p) | LaunchKind::Placed(p) => {
            projectile(&mut v, "launch", p, &w.id, fused)
        }
        LaunchKind::AirStrike(a) => {
            projectile(&mut v, "launch.projectile", &a.projectile, &w.id, fused);
            if !(1..=32).contains(&a.count) {
                v.error("launch.count", format!("{} is outside 1..=32", a.count));
            }
            v.range("launch.spacingPx", a.spacing_px, 0.0, 512.0);
            v.range("launch.speed", a.speed, 0.0, 64.0);
            if let Some(s) = a.plane_speed {
                v.range("launch.planeSpeed", s, 0.5, 16.0);
            }
            if let Some(c) = a.carry {
                v.range("launch.carry", c, 0.0, 1.0);
            }
            if w.aim != AimMode::FreeCursor {
                v.error(
                    "aim",
                    "AirStrike needs FreeCursor aim (it drops on the target)",
                );
            }
        }
        LaunchKind::Hitscan(h) => {
            v.range("launch.rangePx", h.range_px, 1.0, 8192.0);
            v.range("launch.spreadDeg", h.spread_deg, 0.0, 90.0);
            if !(1..=64).contains(&h.rays) {
                v.error("launch.rays", format!("{} is outside 1..=64", h.rays));
            }
            if h.pierce > 64 {
                v.error("launch.pierce", format!("{} is outside 0..=64", h.pierce));
            }
        }
        LaunchKind::Melee(m) => v.range("launch.reachPx", m.reach_px, 0.0, 256.0),
        LaunchKind::Movement(m) => match m {
            MovementSpec::Rope {
                max_length_px,
                climb_speed,
            } => {
                v.range("launch.maxLengthPx", *max_length_px, 16.0, 1024.0);
                v.range("launch.climbSpeed", *climb_speed, 0.1, 16.0);
            }
            MovementSpec::Bungee { rest_length_px } => {
                v.range("launch.restLengthPx", *rest_length_px, 8.0, 1024.0)
            }
            MovementSpec::Jetpack { fuel_ticks, thrust } => {
                if !(1..=3600).contains(fuel_ticks) {
                    v.error(
                        "launch.fuelTicks",
                        format!("{fuel_ticks} is outside 1..=3600"),
                    );
                }
                v.range("launch.thrust", *thrust, 0.01, 2.0);
            }
            MovementSpec::Parachute { fall_speed } => {
                v.range("launch.fallSpeed", *fall_speed, 0.1, 8.0)
            }
            MovementSpec::LowGravity { scale } => v.range("launch.scale", *scale, 0.05, 1.0),
        },
        LaunchKind::Dash(d) => {
            projectile(&mut v, "launch.projectile", &d.projectile, &w.id, fused);
            v.range("launch.speed", d.speed, 0.5, 64.0);
            v.range("launch.rangePx", d.range_px, 1.0, 4096.0);
        }
        LaunchKind::Utility => {}
        LaunchKind::Summon(_) => v.warn("launch", "Summon is not simulated yet (#33)"),
        LaunchKind::VehicleEntry(_) => {}
    }
    if w.effects.is_empty()
        && !matches!(
            w.launch,
            LaunchKind::Utility | LaunchKind::Movement(_) | LaunchKind::VehicleEntry(_)
        )
    {
        v.warn(
            "effects",
            "no effects: the weapon does nothing when it lands",
        );
    }
    for (i, e) in w.effects.iter().enumerate() {
        let f = |n: &str| format!("effects[{i}].{n}");
        match e {
            EffectSpec::Explosion(x) => {
                v.range(&f("damage"), x.damage, 0.0, 10_000.0);
                v.range(&f("radiusPx"), x.radius_px, 1.0, 4096.0);
                v.range(&f("terrainRadiusPx"), x.terrain_radius_px, 0.0, 4096.0);
                v.range(&f("knockback"), x.knockback, 0.0, 100.0);
                v.range(&f("shake"), x.shake, 0.0, 1.0);
            }
            EffectSpec::Cluster(c) => {
                cluster(&mut v, &format!("effects[{i}]"), &c.spawn, c.count, &w.id);
                v.range(&f("speed"), c.speed, 0.0, 64.0);
                v.range(&f("spreadDeg"), c.spread_deg, 0.0, 180.0);
            }
            EffectSpec::Burn(s) | EffectSpec::Poison(s) | EffectSpec::Freeze(s) => {
                v.range(&f("radiusPx"), s.radius_px, 0.0, 4096.0);
                v.range(&f("amount"), s.amount, 0.0, 10_000.0);
            }
            EffectSpec::Push(s) => {
                v.range(&f("radiusPx"), s.radius_px, 1.0, 4096.0);
                v.range(&f("force"), s.force, 0.0, 100.0);
            }
            EffectSpec::Teleport => {}
            EffectSpec::Heal(h) => {
                v.range(&f("amount"), h.amount, 0.0, 10_000.0);
                v.range(&f("radiusPx"), h.radius_px, 0.0, 4096.0);
            }
            EffectSpec::TerrainPaint(t) => {
                match material_id(&t.material) {
                    None => v.error(&f("material"), format!("unknown material {:?}", t.material)),
                    Some(0) => v.error(&f("material"), "painting air does nothing; use Drill"),
                    Some(_) => {}
                }
                match t.shape {
                    PaintShape::Circle { radius_px } => {
                        v.range(&f("shape.radiusPx"), radius_px, 1.0, 512.0)
                    }
                    PaintShape::Bar {
                        length_px,
                        thickness_px,
                    } => {
                        v.range(&f("shape.lengthPx"), length_px, 1.0, 1024.0);
                        v.range(&f("shape.thicknessPx"), thickness_px, 1.0, 256.0);
                    }
                }
            }
            EffectSpec::SpawnEntity(s) => {
                if !(1..=32).contains(&s.count) {
                    v.error(&f("count"), format!("{} is outside 1..=32", s.count));
                }
                v.range(&f("speed"), s.speed, 0.0, 64.0);
                if let Some(x) = s.fuse_seconds {
                    v.range(&f("fuseSeconds"), x, 0.0, 30.0);
                }
                if s.blast == w.id {
                    v.error(
                        &f("blast"),
                        "an object cannot blast with the weapon that spawns it",
                    );
                }
            }
            EffectSpec::Homing(h) => {
                v.range(&f("strength"), h.strength, 0.0, 1.0);
                if let Some(c) = h.cruise {
                    v.range(&f("cruise"), c, 0.5, 20.0);
                }
                if w.launch.projectile_spec().is_none() {
                    v.error(&format!("effects[{i}]"), "Homing needs a launched body");
                }
                if !matches!(w.aim, AimMode::Trajectory | AimMode::FreeCursor) {
                    v.warn(
                        &format!("effects[{i}]"),
                        "Homing without Trajectory/FreeCursor aim has no target",
                    );
                }
            }
            EffectSpec::Drill(d) => {
                v.range(&f("lengthPx"), d.length_px, 1.0, 4096.0);
                v.range(&f("radiusPx"), d.radius_px, 1.0, 256.0);
            }
            EffectSpec::Beam(b) => {
                v.range(&f("rangePx"), b.range_px, 1.0, 8192.0);
                v.range(&f("damagePerTick"), b.damage_per_tick, 0.0, 1000.0);
            }
            EffectSpec::SpawnWeather(_) => {}
            EffectSpec::CrateSpy => {}
            EffectSpec::Shield(sh) => {
                v.range(&f("factor"), sh.factor, 0.0, 1.0);
                if !(1..=20).contains(&sh.turns) {
                    v.error(&f("turns"), format!("{} is outside 1..=20", sh.turns));
                }
            }
            EffectSpec::Revive(r) => v.range(&f("hp"), r.hp, 1.0, 1000.0),
            EffectSpec::Rally(r) => v.range(&f("factor"), r.factor, 1.0, 5.0),
            EffectSpec::Cloud(c) => {
                v.range(&f("radiusPx"), c.radius_px, 4.0, 400.0);
                v.range(&f("poison"), c.poison, 0.0, 50.0);
                v.range(&f("damage"), c.damage, 0.0, 100.0);
                v.range(&f("drift"), c.drift, 0.0, 4.0);
                if c.turns == 0 || c.turns > 20 {
                    v.error(&f("turns"), "must be 1-20");
                }
            }
            EffectSpec::Attract(a) => {
                v.range(&f("radiusPx"), a.radius_px, 8.0, 600.0);
                v.range(&f("strength"), a.strength, 0.01, 2.0);
                if a.ticks == 0 || a.ticks > 600 {
                    v.error(&f("ticks"), "must be 1-600");
                }
            }
            EffectSpec::Buff(_) => {}
        }
    }
    // A Utility that doesn't end the turn is an instant action, not a shot (#363): only
    // effects that act on the user's own side make sense there.
    if matches!(w.launch, LaunchKind::Utility) && !w.ends_turn {
        for (i, e) in w.effects.iter().enumerate() {
            if !matches!(
                e,
                EffectSpec::CrateSpy
                    | EffectSpec::Shield(_)
                    | EffectSpec::Heal(_)
                    | EffectSpec::Revive(_)
                    | EffectSpec::Rally(_)
                    | EffectSpec::Buff(_)
            ) {
                v.error(
                    &format!("effects[{i}]"),
                    format!(
                        "{} can't be an instant action: a Utility with endsTurn: false may only \
                         have CrateSpy, Shield, Heal, Revive, Rally or Buff",
                        e.kind()
                    ),
                );
            }
        }
    }
    // Catch anything Q32.32 could not hold (also covered by resolve, but report it here so
    // the API's verdict matches the loader's).
    let flagged: BTreeSet<String> = v.r.errors.iter().map(|i| i.path.clone()).collect();
    for (field, x) in numbers(w) {
        if flagged.contains(&v.path(&field)) {
            continue; // already reported by a range check
        }
        if !x.is_finite() {
            v.error(&field, "must be a finite number");
        } else if x.abs() >= MAX_MAGNITUDE {
            v.error(&field, "magnitude too large for fixed point");
        }
    }
    v.r.finish()
}

/// Every decimal field with its path (for blanket finiteness/range checks).
fn numbers(w: &WeaponDef) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let _ = w.map(&mut |p, x| out.push((p.to_string(), x)));
    out
}

fn projectile(v: &mut V<'_>, p: &str, s: &ProjectileSpec<f64>, id: &str, fused: bool) {
    let f = |n: &str| format!("{p}.{n}");
    if s.sprite.is_empty() {
        v.warn(&f("sprite"), "no sprite: the projectile will be invisible");
    }
    v.positive(&f("mass"), s.mass);
    v.range(&f("drag"), s.drag, 0.0, 0.999);
    v.range(&f("windFactor"), s.wind_factor, -10.0, 10.0);
    v.range(&f("gravityScale"), s.gravity_scale, -10.0, 10.0);
    if let Some(x) = s.launch_speed {
        v.range(&f("launchSpeed"), x, 0.001, 256.0);
    }
    match &s.impact {
        ImpactBehaviour::Detonate => {}
        ImpactBehaviour::Bounce {
            restitution,
            max_bounces,
        } => {
            v.range(&f("impact.restitution"), *restitution, 0.0, 1.0);
            if *max_bounces == 0 && !fused {
                v.error(
                    &f("impact"),
                    "Bounce with maxBounces 0 and no fuse never detonates",
                );
            }
        }
        ImpactBehaviour::Stick => {
            if !fused {
                v.error(&f("impact"), "Stick without a fuse never detonates");
            }
        }
        ImpactBehaviour::Dig { depth, width_px } => {
            v.range(&f("impact.depth"), *depth, 1.0, 4096.0);
            if let Some(x) = width_px {
                v.range(&f("impact.widthPx"), *x, 1.0, 256.0);
            }
        }
        ImpactBehaviour::Cluster { spawn, count } => cluster(v, &f("impact"), spawn, *count, id),
        ImpactBehaviour::Pierce { count }
        | ImpactBehaviour::Smash { count }
        | ImpactBehaviour::Ricochet { count } => {
            if *count == 0 {
                v.error(&f("impact.count"), "must be at least 1");
            }
        }
        ImpactBehaviour::Walk { speed, hop, fly } => {
            v.range(&f("impact.speed"), *speed, 0.05, 8.0);
            v.range(&f("impact.hop"), *hop, 0.0, 16.0);
            if let Some(x) = fly {
                v.range(&f("impact.fly.speed"), x.speed, 0.1, 16.0);
                v.range(&f("impact.fly.turnDeg"), x.turn_deg, 0.0, 45.0);
            }
            if !fused {
                v.error(&f("impact"), "Walk without a fuse may never detonate");
            }
        }
    }
}

fn cluster(v: &mut V<'_>, p: &str, spawn: &str, count: u32, id: &str) {
    if spawn == id {
        v.error(&format!("{p}.spawn"), "a cluster cannot spawn itself");
    }
    if !(1..=32).contains(&count) {
        v.error(&format!("{p}.count"), format!("{count} is outside 1..=32"));
    }
}

/// `(path, spawned weapon id)` for every cluster reference in `w`.
fn cluster_refs(w: &WeaponDef) -> Vec<(String, &str)> {
    let mut out = Vec::new();
    if let Some(p) = w.launch.projectile_spec() {
        if let ImpactBehaviour::Cluster { spawn, .. } = &p.impact {
            let base = if matches!(w.launch, LaunchKind::AirStrike(_) | LaunchKind::Dash(_)) {
                "launch.projectile"
            } else {
                "launch"
            };
            out.push((format!("{base}.impact.spawn"), spawn.as_str()));
        }
    }
    for (i, e) in w.effects.iter().enumerate() {
        if let EffectSpec::Cluster(c) = e {
            out.push((format!("effects[{i}].spawn"), c.spawn.as_str()));
        }
    }
    out
}

fn max_radius(w: &WeaponDef) -> f64 {
    w.effects
        .iter()
        .filter_map(|e| match e {
            EffectSpec::Explosion(x) => Some(x.radius_px),
            _ => None,
        })
        .fold(0.0, f64::max)
}

fn cluster_cycle(start: &WeaponDef, by_id: &BTreeMap<&str, &WeaponDef>) -> bool {
    let mut stack: Vec<&str> = cluster_refs(start).into_iter().map(|(_, s)| s).collect();
    let mut seen = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if id == start.id {
            return true;
        }
        if !seen.insert(id) {
            continue;
        }
        if let Some(w) = by_id.get(id) {
            stack.extend(cluster_refs(w).into_iter().map(|(_, s)| s));
        }
    }
    false
}

/// Validate a whole set: each weapon, plus unique ids, cross-references and balance hints.
pub fn validate_weapons(weapons: &[WeaponDef]) -> Report {
    let mut r = Report::default();
    let mut ids = BTreeSet::new();
    for w in weapons {
        r.merge(validate_weapon(w));
        if !ids.insert(w.id.as_str()) {
            Report::push(&mut r.errors, format!("{}.id", w.id), "duplicate weapon id");
        }
    }
    let by_id: BTreeMap<&str, &WeaponDef> = weapons.iter().map(|w| (w.id.as_str(), w)).collect();
    for w in weapons {
        for (path, spawn) in cluster_refs(w) {
            match by_id.get(spawn) {
                None => Report::push(
                    &mut r.errors,
                    format!("{}.{path}", w.id),
                    format!("unknown weapon {spawn:?}"),
                ),
                Some(b) if b.launch.projectile_spec().is_none() => Report::push(
                    &mut r.errors,
                    format!("{}.{path}", w.id),
                    format!("{spawn:?} does not launch a body"),
                ),
                Some(_) => {}
            }
        }
        for (i, e) in w.effects.iter().enumerate() {
            let EffectSpec::SpawnEntity(sp) = e else {
                continue;
            };
            let path = format!("{}.effects[{i}].blast", w.id);
            match by_id.get(sp.blast.as_str()) {
                None => Report::push(
                    &mut r.errors,
                    path,
                    format!("unknown weapon {:?}", sp.blast),
                ),
                Some(b)
                    if b.effects
                        .iter()
                        .any(|e| matches!(e, EffectSpec::SpawnEntity(_))) =>
                {
                    Report::push(
                        &mut r.errors,
                        path,
                        format!(
                            "{:?} spawns objects itself (objects would multiply)",
                            sp.blast
                        ),
                    )
                }
                Some(_) => {}
            }
        }
        // A gravity well's collapse blast (#524) must be a weapon that doesn't make wells.
        for (i, e) in w.effects.iter().enumerate() {
            let EffectSpec::Attract(at) = e else {
                continue;
            };
            let Some(blast) = &at.blast else {
                continue;
            };
            let path = format!("{}.effects[{i}].blast", w.id);
            match by_id.get(blast.as_str()) {
                None => Report::push(&mut r.errors, path, format!("unknown weapon {blast:?}")),
                Some(b)
                    if b.effects
                        .iter()
                        .any(|e| matches!(e, EffectSpec::Attract(_))) =>
                {
                    Report::push(
                        &mut r.errors,
                        path,
                        format!("{blast:?} makes a well itself (wells would multiply)"),
                    )
                }
                Some(_) => {}
            }
        }
        // Cluster chains must end: a → b → a would multiply forever.
        if cluster_cycle(w, &by_id) {
            Report::push(
                &mut r.errors,
                format!("{}.effects", w.id),
                "cluster spawns lead back to this weapon",
            );
        }
        // "radius 400 px exceeds 3× the largest shipped weapon" (§13.4).
        let others = weapons
            .iter()
            .filter(|o| o.id != w.id)
            .map(max_radius)
            .fold(0.0, f64::max);
        let mine = max_radius(w);
        if others > 0.0 && mine > 3.0 * others {
            Report::push(
                &mut r.balance_hints,
                format!("{}.effects", w.id),
                format!("radius {mine} px exceeds 3× the largest other weapon ({others} px)"),
            );
        }
    }
    r.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::bazooka;

    fn paths(list: &[Issue]) -> Vec<&str> {
        list.iter().map(|i| i.path.as_str()).collect()
    }

    #[test]
    fn reference_weapon_is_clean() {
        let r = validate_weapon(&bazooka());
        assert!(r.ok && r.warnings.is_empty(), "{r:?}");
    }

    #[test]
    fn field_errors_have_paths() {
        let mut w = bazooka();
        w.id = "Bad-Id".into();
        if let Some(c) = &mut w.charge {
            c.min_power = 0.9;
            c.max_power = 0.5;
        }
        w.aim = AimMode::Angular {
            min_deg: 10.0,
            max_deg: 10.0,
        };
        let r = validate_weapon(&w);
        assert!(!r.ok);
        let p = paths(&r.errors);
        assert!(p.contains(&"Bad-Id.id"), "{p:?}");
        assert!(p.contains(&"Bad-Id.charge"), "{p:?}");
        assert!(p.contains(&"Bad-Id.aim"), "{p:?}");
    }

    #[test]
    fn nan_is_reported_once() {
        let mut w = bazooka();
        if let LaunchKind::Projectile(p) = &mut w.launch {
            p.drag = f64::NAN;
        }
        let r = validate_weapon(&w);
        assert_eq!(paths(&r.errors), ["bazooka.launch.drag"]);
    }

    #[test]
    fn undetonatable_projectiles_are_errors() {
        let mut w = bazooka();
        if let LaunchKind::Projectile(p) = &mut w.launch {
            p.impact = ImpactBehaviour::Bounce {
                restitution: 0.5,
                max_bounces: 0,
            };
        }
        assert_eq!(
            paths(&validate_weapon(&w).errors),
            ["bazooka.launch.impact"]
        );
        w.fuse = Some(Fuse {
            seconds: 3.0,
            adjustable: true,
        });
        assert!(validate_weapon(&w).ok);
    }

    #[test]
    fn set_rules_duplicates_references_and_balance() {
        let mut cluster = bazooka();
        cluster.id = "cluster".into();
        if let LaunchKind::Projectile(p) = &mut cluster.launch {
            p.impact = ImpactBehaviour::Cluster {
                spawn: "bomblet".into(),
                count: 5,
            };
        }
        let r = validate_weapons(&[bazooka(), bazooka(), cluster.clone()]);
        let p = paths(&r.errors);
        assert!(p.contains(&"bazooka.id"), "{p:?}");
        assert!(p.contains(&"cluster.launch.impact.spawn"), "{p:?}");

        let mut nuke = bazooka();
        nuke.id = "nuke".into();
        nuke.effects = alloc::vec![EffectSpec::Explosion(ExplosionSpec {
            damage: 100.0,
            radius_px: 400.0,
            falloff: Falloff::Linear,
            knockback: 2.0,
            terrain_radius_px: 400.0,
            shake: 1.0,
        })];
        let r = validate_weapons(&[bazooka(), nuke]);
        assert!(r.ok, "balance hints are never errors");
        assert_eq!(paths(&r.balance_hints), ["nuke.effects"]);
    }

    fn with(
        launch: LaunchKind<f64>,
        aim: AimMode<f64>,
        effects: Vec<EffectSpec<f64>>,
    ) -> WeaponDef {
        let mut w = bazooka();
        w.launch = launch;
        w.aim = aim;
        w.effects = effects;
        w
    }

    fn body() -> ProjectileSpec<f64> {
        match bazooka().launch {
            LaunchKind::Projectile(p) => p,
            _ => unreachable!(),
        }
    }

    /// One weapon per launch kind and effect, all valid; stubs only warn.
    fn every_node() -> Vec<WeaponDef> {
        let boom = bazooka().effects;
        let status = StatusSpec {
            radius_px: 30.0,
            amount: 5.0,
            turns: 3,
        };
        let mut out = alloc::vec![
            with(LaunchKind::Placed(body()), AimMode::None, boom.clone()),
            with(
                LaunchKind::AirStrike(AirStrikeSpec {
                    projectile: body(),
                    count: 5,
                    spacing_px: 20.0,
                    speed: 3.0,
                    plane_speed: Some(5.0),
                    carry: None,
                }),
                AimMode::FreeCursor,
                boom.clone(),
            ),
            with(
                LaunchKind::Melee(MeleeSpec { reach_px: 12.0 }),
                AimMode::DirectionOnly,
                boom.clone(),
            ),
            with(
                LaunchKind::Utility,
                AimMode::FreeCursor,
                alloc::vec![EffectSpec::Teleport]
            ),
            with(
                LaunchKind::Summon(SummonSpec {
                    entity: "sheep".into(),
                }),
                AimMode::None,
                boom.clone(),
            ),
            with(
                LaunchKind::VehicleEntry(VehicleEntrySpec {
                    vehicle: "tank".into(),
                }),
                AimMode::None,
                Vec::new(),
            ),
        ];
        let effects = alloc::vec![
            EffectSpec::Cluster(ClusterSpec {
                spawn: "bazooka".into(),
                count: 4,
                speed: 3.0,
                spread_deg: 40.0,
            }),
            EffectSpec::Burn(status.clone()),
            EffectSpec::Poison(status.clone()),
            EffectSpec::Freeze(status),
            EffectSpec::Push(PushSpec {
                radius_px: 20.0,
                force: 2.0,
                falloff: Falloff::None,
                directional: true,
            }),
            EffectSpec::Heal(HealSpec {
                amount: 25.0,
                radius_px: 0.0,
                team: false,
            }),
            EffectSpec::TerrainPaint(PaintSpec {
                material: "girder".into(),
                shape: PaintShape::Bar {
                    length_px: 60.0,
                    thickness_px: 6.0,
                },
                material_id: 0,
            }),
            EffectSpec::SpawnEntity(SpawnEntitySpec {
                entity: EntityKind::Mine,
                count: 3,
                speed: 2.0,
                blast: "bazooka".into(),
                fuse_seconds: Some(1.0),
            }),
            EffectSpec::Homing(HomingSpec {
                strength: 0.1,
                delay_ticks: 10,
                cruise: Some(5.0),
                lock_ticks: 100,
            }),
            EffectSpec::Drill(DrillSpec {
                length_px: 100.0,
                radius_px: 8.0,
                down: false,
                speed_px: Some(1.0),
                damage: Some(0.5),
            }),
            EffectSpec::Beam(BeamSpec {
                range_px: 500.0,
                damage_per_tick: 1.0,
                duration_ticks: 60,
            }),
            EffectSpec::SpawnWeather(SpawnWeatherSpec {
                event: "earthquake".into(),
            }),
            EffectSpec::CrateSpy,
            EffectSpec::Shield(ShieldSpec {
                factor: 0.5,
                turns: 1,
            }),
            EffectSpec::Cloud(CloudSpec {
                radius_px: 60.0,
                poison: 5.0,
                damage: 5.0,
                turns: 3,
                drift: 0.3,
            }),
            EffectSpec::Attract(AttractSpec {
                radius_px: 120.0,
                strength: 0.3,
                ticks: 120,
                blast: None,
            }),
        ];
        let mut w = with(
            LaunchKind::Projectile(ProjectileSpec {
                impact: ImpactBehaviour::Dig {
                    depth: 50.0,
                    width_px: Some(10.0),
                },
                ..body()
            }),
            AimMode::Trajectory,
            effects,
        );
        w.id = "kitchen_sink".into();
        out.push(w);
        for (i, w) in out.iter_mut().enumerate().take(6) {
            w.id = format!("node_{i}");
        }
        out.push(bazooka());
        out
    }

    #[test]
    fn every_node_validates_resolves_and_roundtrips() {
        let set = every_node();
        let r = validate_weapons(&set);
        assert!(r.ok, "{:?}", r.errors);
        let stubs: Vec<&str> = r.warnings.iter().map(|i| i.message.as_str()).collect();
        // Summon is the one stub node left (VehicleEntry is simulated since #55).
        assert!(
            stubs
                .iter()
                .any(|m| m.starts_with("Summon") && m.contains("not simulated")),
            "{stubs:?}"
        );
        for w in &set {
            let json = serde_json::to_string(w).expect("json");
            let back: WeaponDef = serde_json::from_str(&json).expect(&json);
            assert_eq!(&back, w);
            let resolved = w.resolve().expect("resolves");
            // Every decimal is visited exactly once by `map` (the resolve walk).
            let mut n = 0;
            let _ = w.map(&mut |_, _| n += 1);
            let mut m = 0;
            let _ = resolved.map(&mut |_, _| m += 1);
            assert_eq!(n, m);
        }
        let sink = set.iter().find(|w| w.id == "kitchen_sink").expect("sink");
        let EffectSpec::TerrainPaint(p) = &sink.resolve().expect("ok").effects[6] else {
            panic!("paint");
        };
        assert_eq!(Some(p.material_id), crate::weapon::material_id("girder"));
        assert_ne!(p.material_id, 0);
    }

    #[test]
    fn node_rules() {
        // AirStrike needs a cursor; unknown material; homing without a body.
        let mut strike = every_node().remove(1);
        strike.aim = AimMode::None;
        assert_eq!(paths(&validate_weapon(&strike).errors), ["node_1.aim"]);
        let paint = with(
            LaunchKind::Utility,
            AimMode::FreeCursor,
            alloc::vec![EffectSpec::TerrainPaint(PaintSpec {
                material: "cheese".into(),
                shape: PaintShape::Circle { radius_px: 5.0 },
                material_id: 0,
            })],
        );
        assert_eq!(
            paths(&validate_weapon(&paint).errors),
            ["bazooka.effects[0].material"]
        );
        let homing = with(
            LaunchKind::Utility,
            AimMode::Trajectory,
            alloc::vec![EffectSpec::Homing(HomingSpec {
                strength: 0.5,
                delay_ticks: 0,
                cruise: None,
                lock_ticks: 0,
            })],
        );
        assert_eq!(
            paths(&validate_weapon(&homing).errors),
            ["bazooka.effects[0]"]
        );
        // Range checks reach nested nodes with their paths.
        let mut deep = every_node().remove(1);
        if let LaunchKind::AirStrike(a) = &mut deep.launch {
            a.projectile.drag = 5.0;
        }
        assert_eq!(
            paths(&validate_weapon(&deep).errors),
            ["node_1.launch.projectile.drag"]
        );
    }

    #[test]
    fn cluster_cycles_and_bodiless_spawns_are_errors() {
        let cluster_of = |id: &str, spawn: &str| {
            let mut w = with(
                LaunchKind::Projectile(body()),
                AimMode::None,
                alloc::vec![EffectSpec::Cluster(ClusterSpec {
                    spawn: spawn.into(),
                    count: 3,
                    speed: 2.0,
                    spread_deg: 30.0,
                })],
            );
            w.id = id.into();
            w
        };
        let r = validate_weapons(&[cluster_of("a", "b"), cluster_of("b", "a")]);
        assert_eq!(paths(&r.errors), ["a.effects", "b.effects"]);
        let mut util = bazooka();
        util.id = "util".into();
        util.launch = LaunchKind::Utility;
        let r = validate_weapons(&[cluster_of("a", "util"), util]);
        assert_eq!(paths(&r.errors), ["a.effects[0].spawn"]);
    }
}
