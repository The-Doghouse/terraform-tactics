//! Environmental events (CLAUDE.md §8.2): content, one per `content/effects/<id>.ron`.
//!
//! ```ron
//! EnvEvent(id: "earthquake", name: "Earthquake", kind: Earthquake(magnitude: 1.0, duration_ticks: 240))
//! ```
//! Schemes weight these ids in `environment.weights` (§8.3). The sim's scheduler picks and
//! telegraphs them (`tt_sim::environment`). Like weapons, `EnvEvent<f64>` is the authoring
//! form and `EnvEvent<Fx>` the resolved one.

use crate::fixed::decimal_to_fx;
use crate::validate::{Issue, Report};
use crate::weapon::ResolveError;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;

/// An environmental event definition.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct EnvEvent<N> {
    /// Stable id, `snake_case` (the scheme weight key).
    pub id: String,
    /// Banner text ("Earthquake!").
    pub name: String,
    /// What happens.
    pub kind: EnvKind<N>,
}

/// Authoring form.
pub type EnvEventDef = EnvEvent<f64>;
/// Sim form.
pub type ResolvedEnvEvent = EnvEvent<Fx>;

/// The mechanisms (§8.2). More land with #43/#44 (acid rain, snow, eruption, …).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all_fields = "camelCase")]
pub enum EnvKind<N> {
    /// Shaking: grounded worms are jolted, and unsupported terrain is re-checked and
    /// falls (chunk by chunk).
    #[serde(rename_all = "camelCase")]
    Earthquake {
        /// Jolt strength (1 = standard).
        magnitude: N,
        /// How long it shakes, ticks.
        #[serde(alias = "duration_ticks")]
        duration_ticks: u32,
    },
    /// Rain: puts fires out and, with `raisesWater`, raises the sea by `intensity` px/s.
    #[serde(rename_all = "camelCase")]
    Rain {
        /// Water rise, px per second.
        intensity: N,
        /// Turns it lasts.
        turns: u32,
        /// Whether the sea rises.
        #[serde(default, alias = "raises_water")]
        raises_water: bool,
    },
    /// The sea rises and falls around its level.
    #[serde(rename_all = "camelCase")]
    Tide {
        /// Swing above and below the base level, px.
        #[serde(alias = "amplitude_px")]
        amplitude_px: N,
        /// One full cycle, ticks.
        #[serde(alias = "period_ticks")]
        period_ticks: u32,
        /// Turns it lasts.
        turns: u32,
    },
    /// The sea rises `px` over `ticks` (tsunami, nuclear test, sudden death).
    #[serde(rename_all = "camelCase")]
    WaterRise {
        /// Total rise, px.
        px: N,
        /// Over this many ticks.
        ticks: u32,
    },
    /// Bodies of weapon `weapon` fall from the sky at random x every `intervalTicks`.
    #[serde(rename_all = "camelCase")]
    MeteorShower {
        /// Weapon id of the falling body (must launch a body).
        weapon: String,
        /// Ticks between meteors.
        #[serde(alias = "interval_ticks")]
        interval_ticks: u32,
        /// Turns it lasts.
        turns: u32,
    },
    /// Acid rain: every `intervalTicks`, worms open to the sky take `damage`, and soft
    /// surface pixels (soil, snow) dissolve.
    #[serde(rename_all = "camelCase")]
    AcidRain {
        /// HP per hit.
        damage: N,
        /// Ticks between hits.
        #[serde(alias = "interval_ticks")]
        interval_ticks: u32,
        /// Turns it lasts.
        turns: u32,
    },
    /// Snow: every `intervalTicks`, a snow crust settles on surfaces.
    #[serde(rename_all = "camelCase")]
    Snow {
        /// Ticks between snowfalls.
        #[serde(alias = "interval_ticks")]
        interval_ticks: u32,
        /// Turns it lasts.
        turns: u32,
    },
    /// Thaw: every `intervalTicks`, surface ice melts away.
    #[serde(rename_all = "camelCase")]
    Thaw {
        /// Ticks between melts.
        #[serde(alias = "interval_ticks")]
        interval_ticks: u32,
        /// Turns it lasts.
        turns: u32,
    },
    /// Sandstorm: the wind is pushed one way and visibility drops.
    #[serde(rename_all = "camelCase")]
    Sandstorm {
        /// Added to the wind strength (−1..=1).
        #[serde(alias = "wind_bias")]
        wind_bias: N,
        /// How much of the scene stays visible, `0..=1` (presentation).
        visibility: N,
        /// Turns it lasts.
        turns: u32,
    },
    /// Fog: visibility drops (presentation only).
    #[serde(rename_all = "camelCase")]
    Fog {
        /// How much of the scene stays visible, `0..=1`.
        visibility: N,
        /// Turns it lasts.
        turns: u32,
    },
    /// Lava wells up from `vents` points on the surface, `rate` pixels per vent per CA step
    /// (every 6 ticks), and flows (`tt_sim::liquid`).
    #[serde(rename_all = "camelCase")]
    Eruption {
        /// Vent count.
        vents: u32,
        /// Lava pixels per vent per CA step.
        rate: u32,
        /// Turns it lasts.
        turns: u32,
    },
    /// Everything falls slower.
    #[serde(rename_all = "camelCase")]
    LowGravity {
        /// Gravity multiplier.
        scale: N,
        /// Turns it lasts.
        turns: u32,
    },
}

impl EnvEventDef {
    /// Convert decimals to [`Fx`].
    pub fn resolve(&self) -> Result<ResolvedEnvEvent, Vec<ResolveError>> {
        let mut errors = Vec::new();
        let mut fx = |field: &str, v: f64| {
            decimal_to_fx(v).unwrap_or_else(|error| {
                errors.push(ResolveError {
                    path: format!("{}.kind.{field}", self.id),
                    error,
                });
                Fx::ZERO
            })
        };
        let kind = match &self.kind {
            EnvKind::Earthquake {
                magnitude,
                duration_ticks,
            } => EnvKind::Earthquake {
                magnitude: fx("magnitude", *magnitude),
                duration_ticks: *duration_ticks,
            },
            EnvKind::Rain {
                intensity,
                turns,
                raises_water,
            } => EnvKind::Rain {
                intensity: fx("intensity", *intensity),
                turns: *turns,
                raises_water: *raises_water,
            },
            EnvKind::Tide {
                amplitude_px,
                period_ticks,
                turns,
            } => EnvKind::Tide {
                amplitude_px: fx("amplitudePx", *amplitude_px),
                period_ticks: *period_ticks,
                turns: *turns,
            },
            EnvKind::LowGravity { scale, turns } => EnvKind::LowGravity {
                scale: fx("scale", *scale),
                turns: *turns,
            },
            EnvKind::WaterRise { px, ticks } => EnvKind::WaterRise {
                px: fx("px", *px),
                ticks: *ticks,
            },
            EnvKind::AcidRain {
                damage,
                interval_ticks,
                turns,
            } => EnvKind::AcidRain {
                damage: fx("damage", *damage),
                interval_ticks: *interval_ticks,
                turns: *turns,
            },
            EnvKind::Snow {
                interval_ticks,
                turns,
            } => EnvKind::Snow {
                interval_ticks: *interval_ticks,
                turns: *turns,
            },
            EnvKind::Thaw {
                interval_ticks,
                turns,
            } => EnvKind::Thaw {
                interval_ticks: *interval_ticks,
                turns: *turns,
            },
            EnvKind::Sandstorm {
                wind_bias,
                visibility,
                turns,
            } => EnvKind::Sandstorm {
                wind_bias: fx("windBias", *wind_bias),
                visibility: fx("visibility", *visibility),
                turns: *turns,
            },
            EnvKind::Eruption { vents, rate, turns } => EnvKind::Eruption {
                vents: *vents,
                rate: *rate,
                turns: *turns,
            },
            EnvKind::Fog { visibility, turns } => EnvKind::Fog {
                visibility: fx("visibility", *visibility),
                turns: *turns,
            },
            EnvKind::MeteorShower {
                weapon,
                interval_ticks,
                turns,
            } => EnvKind::MeteorShower {
                weapon: weapon.clone(),
                interval_ticks: *interval_ticks,
                turns: *turns,
            },
        };
        if errors.is_empty() {
            Ok(EnvEvent {
                id: self.id.clone(),
                name: self.name.clone(),
                kind,
            })
        } else {
            Err(errors)
        }
    }
}

/// Validate one event definition.
pub fn validate_event(e: &EnvEventDef) -> Report {
    let mut r = Report::default();
    let id = if e.id.is_empty() { "<no id>" } else { &e.id };
    let mut err = |field: &str, msg: String| {
        r.errors.push(Issue {
            path: format!("{id}.{field}"),
            message: msg,
        })
    };
    let ok_id = {
        let mut c = e.id.chars();
        matches!(c.next(), Some('a'..='z')) && c.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
    };
    if !ok_id {
        err(
            "id",
            String::from("must be snake_case: a-z first, then a-z, 0-9, _"),
        );
    }
    if e.name.trim().is_empty() {
        err("name", String::from("must not be empty"));
    }
    let mut range = |field: &str, x: f64, lo: f64, hi: f64| {
        if !(lo..=hi).contains(&x) {
            err(
                &format!("kind.{field}"),
                format!("{x} is outside {lo}..={hi}"),
            );
        }
    };
    match &e.kind {
        EnvKind::Earthquake {
            magnitude,
            duration_ticks,
        } => {
            range("magnitude", *magnitude, 0.0, 5.0);
            range("durationTicks", *duration_ticks as f64, 1.0, 3600.0);
        }
        EnvKind::Rain {
            intensity, turns, ..
        } => {
            range("intensity", *intensity, 0.0, 60.0);
            range("turns", *turns as f64, 1.0, 20.0);
        }
        EnvKind::Tide {
            amplitude_px,
            period_ticks,
            turns,
        } => {
            range("amplitudePx", *amplitude_px, 0.0, 512.0);
            range("periodTicks", *period_ticks as f64, 60.0, 36_000.0);
            range("turns", *turns as f64, 1.0, 20.0);
        }
        EnvKind::LowGravity { scale, turns } => {
            range("scale", *scale, 0.05, 1.0);
            range("turns", *turns as f64, 1.0, 20.0);
        }
        EnvKind::WaterRise { px, ticks } => {
            range("px", *px, 0.0, 1024.0);
            range("ticks", *ticks as f64, 1.0, 3600.0);
        }
        EnvKind::AcidRain {
            damage,
            interval_ticks,
            turns,
        } => {
            range("damage", *damage, 0.0, 100.0);
            range("intervalTicks", *interval_ticks as f64, 1.0, 600.0);
            range("turns", *turns as f64, 1.0, 20.0);
        }
        EnvKind::Snow {
            interval_ticks,
            turns,
        }
        | EnvKind::Thaw {
            interval_ticks,
            turns,
        } => {
            range("intervalTicks", *interval_ticks as f64, 1.0, 600.0);
            range("turns", *turns as f64, 1.0, 20.0);
        }
        EnvKind::Sandstorm {
            wind_bias,
            visibility,
            turns,
        } => {
            range("windBias", *wind_bias, -1.0, 1.0);
            range("visibility", *visibility, 0.0, 1.0);
            range("turns", *turns as f64, 1.0, 20.0);
        }
        EnvKind::Eruption { vents, rate, turns } => {
            range("vents", *vents as f64, 1.0, 16.0);
            range("rate", *rate as f64, 1.0, 64.0);
            range("turns", *turns as f64, 1.0, 20.0);
        }
        EnvKind::Fog { visibility, turns } => {
            range("visibility", *visibility, 0.0, 1.0);
            range("turns", *turns as f64, 1.0, 20.0);
        }
        EnvKind::MeteorShower {
            interval_ticks,
            turns,
            ..
        } => {
            range("intervalTicks", *interval_ticks as f64, 1.0, 600.0);
            range("turns", *turns as f64, 1.0, 20.0);
        }
    }
    r.ok = r.errors.is_empty();
    r
}
