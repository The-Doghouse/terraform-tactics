//! The single content validator (CLAUDE.md §13.4), shared by the loader, the in-game editors
//! and the HTTP API (`POST /weapons/validate`).
//!
//! - **Errors** make content unloadable.
//! - **Warnings** are suspicious but legal.
//! - **Balance hints** compare a weapon against the rest of the set; never errors.
//!
//! Paths use the JSON (camelCase) field names: `bazooka.charge.maxPower`.

use crate::weapon::*;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

/// One finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    /// Field path, e.g. `bazooka.launch.impact.restitution`.
    pub path: String,
    /// Human-readable explanation.
    pub message: String,
}

/// Validation result; the API returns it as `{ ok, errors, warnings, balanceHints }`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    if w.ammo == Ammo::Limited(0) {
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
    match &w.launch {
        LaunchKind::Projectile(p) => {
            if p.sprite.is_empty() {
                v.warn(
                    "launch.sprite",
                    "no sprite: the projectile will be invisible",
                );
            }
            v.positive("launch.mass", p.mass);
            v.range("launch.drag", p.drag, 0.0, 0.999);
            v.range("launch.windFactor", p.wind_factor, -10.0, 10.0);
            v.range("launch.gravityScale", p.gravity_scale, -10.0, 10.0);
            if let Some(s) = p.launch_speed {
                v.range("launch.launchSpeed", s, 0.001, 256.0);
            }
            let fused = w.fuse.is_some();
            match &p.impact {
                ImpactBehaviour::Detonate => {}
                ImpactBehaviour::Bounce {
                    restitution,
                    max_bounces,
                } => {
                    v.range("launch.impact.restitution", *restitution, 0.0, 1.0);
                    if *max_bounces == 0 && !fused {
                        v.error(
                            "launch.impact",
                            "Bounce with maxBounces 0 and no fuse never detonates",
                        );
                    }
                }
                ImpactBehaviour::Stick => {
                    if !fused {
                        v.error("launch.impact", "Stick without a fuse never detonates");
                    }
                }
                ImpactBehaviour::Dig { depth } => {
                    v.range("launch.impact.depth", *depth, 1.0, 4096.0)
                }
                ImpactBehaviour::Cluster { spawn, count } => {
                    if spawn == &w.id {
                        v.error("launch.impact.spawn", "a cluster cannot spawn itself");
                    }
                    if !(1..=32).contains(count) {
                        v.error("launch.impact.count", format!("{count} is outside 1..=32"));
                    }
                }
                ImpactBehaviour::Pierce { count } => {
                    if *count == 0 {
                        v.error("launch.impact.count", "must be at least 1");
                    }
                }
            }
        }
        LaunchKind::Hitscan(h) => {
            v.range("launch.rangePx", h.range_px, 1.0, 8192.0);
            v.range("launch.spreadDeg", h.spread_deg, 0.0, 90.0);
            if !(1..=64).contains(&h.rays) {
                v.error("launch.rays", format!("{} is outside 1..=64", h.rays));
            }
        }
    }
    if w.effects.is_empty() {
        v.warn(
            "effects",
            "no effects: the weapon does nothing when it lands",
        );
    }
    for (i, e) in w.effects.iter().enumerate() {
        match e {
            EffectSpec::Explosion(x) => {
                let f = |n: &str| format!("effects[{i}].{n}");
                v.range(&f("damage"), x.damage, 0.0, 10_000.0);
                v.range(&f("radiusPx"), x.radius_px, 1.0, 4096.0);
                v.range(&f("terrainRadiusPx"), x.terrain_radius_px, 0.0, 4096.0);
                v.range(&f("knockback"), x.knockback, 0.0, 100.0);
                v.range(&f("shake"), x.shake, 0.0, 1.0);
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
    let mut n = |p: &str, x: f64| out.push((p.to_string(), x));
    n("crateProbability", w.crate_probability);
    if let Some(c) = &w.charge {
        n("charge.minPower", c.min_power);
        n("charge.maxPower", c.max_power);
    }
    if let AimMode::Angular { min_deg, max_deg } = w.aim {
        n("aim.minDeg", min_deg);
        n("aim.maxDeg", max_deg);
    }
    if let Some(f) = &w.fuse {
        n("fuse.seconds", f.seconds);
    }
    match &w.launch {
        LaunchKind::Projectile(p) => {
            n("launch.mass", p.mass);
            n("launch.drag", p.drag);
            n("launch.windFactor", p.wind_factor);
            n("launch.gravityScale", p.gravity_scale);
            if let Some(s) = p.launch_speed {
                n("launch.launchSpeed", s);
            }
            match &p.impact {
                ImpactBehaviour::Bounce { restitution, .. } => {
                    n("launch.impact.restitution", *restitution)
                }
                ImpactBehaviour::Dig { depth } => n("launch.impact.depth", *depth),
                _ => {}
            }
        }
        LaunchKind::Hitscan(h) => {
            n("launch.rangePx", h.range_px);
            n("launch.spreadDeg", h.spread_deg);
        }
    }
    for (i, e) in w.effects.iter().enumerate() {
        let EffectSpec::Explosion(x) = e;
        for (name, val) in [
            ("damage", x.damage),
            ("radiusPx", x.radius_px),
            ("terrainRadiusPx", x.terrain_radius_px),
            ("knockback", x.knockback),
            ("shake", x.shake),
        ] {
            n(&format!("effects[{i}].{name}"), val);
        }
    }
    out
}

fn max_radius(w: &WeaponDef) -> f64 {
    w.effects
        .iter()
        .map(|EffectSpec::Explosion(x)| x.radius_px)
        .fold(0.0, f64::max)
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
    for w in weapons {
        if let LaunchKind::Projectile(ProjectileSpec {
            impact: ImpactBehaviour::Cluster { spawn, .. },
            ..
        }) = &w.launch
        {
            if !ids.contains(spawn.as_str()) {
                Report::push(
                    &mut r.errors,
                    format!("{}.launch.impact.spawn", w.id),
                    format!("unknown weapon {spawn:?}"),
                );
            }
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
}
