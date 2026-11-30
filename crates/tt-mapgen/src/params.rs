//! Generator parameter schemas (§6): typed, ranged, defaulted. One schema drives validation
//! here, the lobby UI and (Phase 7) the OpenAPI `params_schema`.
//!
//! Keys are `camelCase`, matching the wire convention (§13.3), e.g. `"peakCount"`.

use crate::error::MapGenError;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::Serialize;
use tt_fixed::Fx;
use tt_proto::ParamValue;

/// Type, range and default of one parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ParamKind {
    /// Integer in `[min, max]`.
    Int {
        /// Inclusive minimum.
        min: i64,
        /// Inclusive maximum.
        max: i64,
        /// Value when absent.
        default: i64,
    },
    /// Fixed-point in `[min, max]`. An integer [`ParamValue::Int`] is also accepted.
    Fx {
        /// Inclusive minimum.
        min: Fx,
        /// Inclusive maximum.
        max: Fx,
        /// Value when absent.
        default: Fx,
    },
    /// Boolean.
    Bool {
        /// Value when absent.
        default: bool,
    },
    /// Text, e.g. the content id of an imported map. Any string is accepted here; the
    /// generator's [`crate::MapGenerator::check`] says whether it names something.
    Text {
        /// Value when absent.
        default: &'static str,
    },
}

/// One documented parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParamDef {
    /// Key in [`tt_proto::MapParams::custom`].
    pub key: &'static str,
    /// Human-readable description (UI tooltip, API docs).
    pub description: &'static str,
    /// Type, range, default.
    pub kind: ParamKind,
}

/// All parameters of one generator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ParamSchema {
    /// Parameters, in display order.
    pub params: &'static [ParamDef],
}

/// A value per schema key (defaults filled in), validated against the schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedParams {
    values: Vec<(&'static str, ParamValue)>,
}

impl ParamSchema {
    /// Validate `custom` against the schema and fill in defaults.
    ///
    /// Errors on unknown keys (catches typos), wrong types and out-of-range values.
    pub fn resolve(
        &self,
        custom: &BTreeMap<String, ParamValue>,
    ) -> Result<ResolvedParams, MapGenError> {
        if let Some(k) = custom
            .keys()
            .find(|k| !self.params.iter().any(|d| d.key == k.as_str()))
        {
            return Err(MapGenError::UnknownParam(k.clone()));
        }
        let invalid = |key: &str, reason: &'static str| MapGenError::InvalidParam {
            key: key.to_string(),
            reason,
        };
        let mut values = Vec::with_capacity(self.params.len());
        for d in self.params {
            let given = custom.get(d.key);
            let v = match (d.kind, given) {
                (ParamKind::Int { default, .. }, None) => ParamValue::Int(default),
                (ParamKind::Int { min, max, .. }, Some(&ParamValue::Int(v))) => {
                    if !(min..=max).contains(&v) {
                        return Err(invalid(d.key, "out of range"));
                    }
                    ParamValue::Int(v)
                }
                (ParamKind::Fx { default, .. }, None) => ParamValue::Fx(default),
                (ParamKind::Fx { min, max, .. }, Some(given)) => {
                    let v = match *given {
                        ParamValue::Fx(v) => v,
                        ParamValue::Int(i) if i.unsigned_abs() <= i32::MAX as u64 => {
                            Fx::from_int(i as i32)
                        }
                        ParamValue::Int(_) => return Err(invalid(d.key, "out of range")),
                        _ => return Err(invalid(d.key, "expected a number")),
                    };
                    if v < min || v > max {
                        return Err(invalid(d.key, "out of range"));
                    }
                    ParamValue::Fx(v)
                }
                (ParamKind::Bool { default }, None) => ParamValue::Bool(default),
                (ParamKind::Bool { .. }, Some(&ParamValue::Bool(b))) => ParamValue::Bool(b),
                (ParamKind::Text { default }, None) => ParamValue::Text(default.to_string()),
                (ParamKind::Text { .. }, Some(ParamValue::Text(t))) => ParamValue::Text(t.clone()),
                (ParamKind::Text { .. }, Some(_)) => return Err(invalid(d.key, "expected text")),
                (ParamKind::Int { .. }, Some(_)) => {
                    return Err(invalid(d.key, "expected an integer"))
                }
                (ParamKind::Bool { .. }, Some(_)) => {
                    return Err(invalid(d.key, "expected a boolean"))
                }
            };
            values.push((d.key, v));
        }
        Ok(ResolvedParams { values })
    }
}

impl ResolvedParams {
    fn get(&self, key: &str) -> Option<&ParamValue> {
        self.values.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    /// Integer parameter. Returns 0 for a key not in the schema (a generator bug, caught by
    /// its tests).
    pub fn int(&self, key: &str) -> i64 {
        match self.get(key) {
            Some(ParamValue::Int(v)) => *v,
            _ => 0,
        }
    }

    /// Fixed-point parameter (0 if not in the schema).
    pub fn fx(&self, key: &str) -> Fx {
        match self.get(key) {
            Some(ParamValue::Fx(v)) => *v,
            _ => Fx::ZERO,
        }
    }

    /// Text parameter (`""` if not in the schema).
    pub fn text(&self, key: &str) -> &str {
        match self.get(key) {
            Some(ParamValue::Text(t)) => t,
            _ => "",
        }
    }

    /// Boolean parameter (`false` if not in the schema).
    pub fn bool(&self, key: &str) -> bool {
        matches!(self.get(key), Some(ParamValue::Bool(true)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static SCHEMA: ParamSchema = ParamSchema {
        params: &[
            ParamDef {
                key: "count",
                description: "",
                kind: ParamKind::Int {
                    min: 1,
                    max: 10,
                    default: 3,
                },
            },
            ParamDef {
                key: "amount",
                description: "",
                kind: ParamKind::Fx {
                    min: Fx::ZERO,
                    max: Fx::TWO,
                    default: Fx::HALF,
                },
            },
            ParamDef {
                key: "flag",
                description: "",
                kind: ParamKind::Bool { default: true },
            },
            ParamDef {
                key: "name",
                description: "",
                kind: ParamKind::Text { default: "x" },
            },
        ],
    };

    fn map(entries: &[(&str, ParamValue)]) -> BTreeMap<String, ParamValue> {
        entries
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn defaults_and_overrides() {
        let r = SCHEMA.resolve(&BTreeMap::new()).unwrap();
        assert_eq!(
            (
                r.int("count"),
                r.fx("amount"),
                r.bool("flag"),
                r.text("name")
            ),
            (3, Fx::HALF, true, "x")
        );
        let r = SCHEMA
            .resolve(&map(&[("name", ParamValue::Text("y".into()))]))
            .unwrap();
        assert_eq!(r.text("name"), "y");
        let r = SCHEMA
            .resolve(&map(&[
                ("count", ParamValue::Int(10)),
                ("amount", ParamValue::Int(2)),
                ("flag", ParamValue::Bool(false)),
            ]))
            .unwrap();
        assert_eq!(
            (r.int("count"), r.fx("amount"), r.bool("flag")),
            (10, Fx::TWO, false)
        );
    }

    #[test]
    fn rejects_bad_input() {
        let bad = [
            map(&[("cuont", ParamValue::Int(2))]),
            map(&[("count", ParamValue::Int(0))]),
            map(&[("count", ParamValue::Fx(Fx::ONE))]),
            map(&[("amount", ParamValue::Fx(Fx::from_int(3)))]),
            map(&[("amount", ParamValue::Int(i64::MAX))]),
            map(&[("flag", ParamValue::Int(1))]),
            map(&[("name", ParamValue::Int(1))]),
        ];
        for b in &bad {
            assert!(SCHEMA.resolve(b).is_err(), "{b:?}");
        }
    }
}
