//! Serde types shared by the simulation, the HTTP API and the netcode. **No logic.**
//!
//! Everything here is plain data with `serde` derives. Over the wire (JSON) fields are
//! `camelCase` (CLAUDE.md §13.3); in replays and lockstep frames the same types are encoded
//! with `postcard`. [`tt_fixed::Fx`] always serializes as its raw `i64`.
//!
//! Enums use serde's default **external** tagging (`{"variantName": {..}}`). Do not add
//! `#[serde(tag = "...")]` or `untagged`: postcard is not self-describing and cannot decode
//! them (the roundtrip tests catch this).
//!
//! See CLAUDE.md §2 for this crate's place in the dependency graph.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

pub mod atlas;
mod event;
mod ids;
mod input;
mod map;

pub use event::{
    Boon, CrateContents, DamageSource, RayEnd, Reaction, SimEvent, SpeechCue, EXTRA_TIME_S,
    MAX_POUR_POINTS, MAX_REACTION_POINTS,
};
pub use ids::{
    CrateId, DropId, EntityId, FireId, MaterialId, MineId, ObjectId, PlayerId, ProjectileId,
    RecipeId, SalvageId, SchemeId, TeamId, VehicleId, VehicleKindId, WeaponId, WormId,
};
pub use input::{AimAngle, Buttons, Command, PlayerInput, TickInput};
pub use map::{MapParams, MapSize, MapTypeId, ParamValue, Room, Structure, StructureKind, ThemeId};

pub use tt_fixed::{Fx, Vec2Fx};

/// Version of the simulation's observable behaviour.
///
/// **Bump this in any PR that changes `tt-sim`, `tt-terrain`, `tt-mapgen`, `tt-content` or
/// `tt-fixed` behaviour** (CLAUDE.md §19), and re-bless golden replays. Replays and lockstep
/// peers with a different `SIM_VERSION` are rejected up front instead of desyncing.
pub const SIM_VERSION: u32 = 115;

/// Version of the network/replay wire format of the types in this crate. Bump when a
/// serialized type changes shape (field added/removed/reordered, enum variant inserted).
pub const PROTOCOL_VERSION: u32 = 3;

/// Integer pixel coordinate on the terrain grid (+y down).
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct IVec2 {
    /// Column, in pixels.
    pub x: i32,
    /// Row, in pixels (+y is down).
    pub y: i32,
}

impl IVec2 {
    /// Construct from components.
    pub const fn new(x: i32, y: i32) -> IVec2 {
        IVec2 { x, y }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::string::ToString;

    fn sample_params() -> MapParams {
        let mut custom = BTreeMap::new();
        custom.insert(
            "roughness".to_string(),
            ParamValue::Fx(Fx::from_ratio(3, 5)),
        );
        custom.insert("peakCount".to_string(), ParamValue::Int(4));
        MapParams {
            map_type: MapTypeId("classic_hills".to_string()),
            theme: ThemeId("arctic".to_string()),
            size: MapSize::Medium,
            seed: 42,
            water_level: Fx::from_ratio(1, 10),
            cavern: false,
            object_density: Fx::HALF,
            bridges: 2,
            custom,
        }
    }

    fn roundtrip<
        T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + core::fmt::Debug,
    >(
        v: &T,
    ) {
        let json = serde_json::to_string(v).unwrap();
        assert_eq!(
            &serde_json::from_str::<T>(&json).unwrap(),
            v,
            "json: {json}"
        );
        let bin = postcard::to_allocvec(v).unwrap();
        assert_eq!(&postcard::from_bytes::<T>(&bin).unwrap(), v);
    }

    #[test]
    fn wire_is_camel_case_and_fx_is_raw() {
        let json = serde_json::to_string(&sample_params()).unwrap();
        assert!(json.contains("\"mapType\":\"classic_hills\""), "{json}");
        assert!(json.contains("\"objectDensity\":2147483648"), "{json}");
        assert!(json.contains("\"waterLevel\":"), "{json}");
        roundtrip(&sample_params());
    }

    #[test]
    fn input_roundtrip_and_size() {
        let mut t = TickInput::empty(7, 3);
        t.players[1] = PlayerInput {
            buttons: Buttons::LEFT | Buttons::FIRE,
            command: Some(Command::Target {
                at: IVec2::new(100, -5),
            }),
        };
        roundtrip(&t);
        assert_eq!(t.get(PlayerId(9)), &PlayerInput::EMPTY);
        // Idle frames must stay tiny on the wire (§12.1): 1 byte tick, 1 len, 2 bytes/player.
        let idle = postcard::to_allocvec(&TickInput::empty(1, 8)).unwrap();
        assert!(
            idle.len() <= 2 + 8 * 2,
            "idle frame is {} bytes",
            idle.len()
        );
    }

    #[test]
    fn events_roundtrip() {
        let w = WormId(EntityId {
            index: 3,
            generation: 1,
        });
        for e in [
            SimEvent::Explosion {
                pos: Vec2Fx::from_ints(10, 20),
                radius: Fx::from_int(44),
                shake: Fx::HALF,
                weapon: None,
            },
            SimEvent::Damaged {
                worm: w,
                amount: 45,
                source: DamageSource::Weapon {
                    weapon: WeaponId(0),
                    by: Some(w),
                },
            },
            SimEvent::Speech {
                worm: w,
                cue: SpeechCue::Hurt,
            },
            SimEvent::Healed {
                worm: w,
                amount: 25,
            },
            SimEvent::Teleported {
                worm: w,
                from: Vec2Fx::from_ints(1, 2),
                to: Vec2Fx::from_ints(3, 4),
            },
            SimEvent::SettingChanged { team: TeamId(1) },
            SimEvent::HomingLocked {
                id: ProjectileId(EntityId {
                    index: 1,
                    generation: 0,
                }),
                pos: Vec2Fx::from_ints(5, 6),
            },
            SimEvent::ChargeCancelled { team: TeamId(1) },
            SimEvent::Bumped {
                worm: w,
                pos: Vec2Fx::from_ints(5, 6),
                speed: Fx::ONE,
            },
            SimEvent::MatchEnded { winner: None },
        ] {
            roundtrip(&e);
        }
        let json = serde_json::to_string(&SimEvent::MatchEnded {
            winner: Some(TeamId(1)),
        })
        .unwrap();
        // Externally tagged: postcard (replays, lockstep) cannot decode internally tagged enums.
        assert_eq!(json, r#"{"matchEnded":{"winner":1}}"#);
    }

    #[test]
    fn map_sizes_are_chunk_aligned() {
        for s in [
            MapSize::Small,
            MapSize::Medium,
            MapSize::Large,
            MapSize::Huge,
        ] {
            let (w, h) = s.dims();
            assert!(w % 128 == 0 && h % 128 == 0 && w <= MapSize::MAX.0 && h <= MapSize::MAX.1);
        }
    }
}
