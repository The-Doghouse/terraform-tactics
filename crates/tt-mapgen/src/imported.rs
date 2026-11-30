//! `imported` (§6.1, #129): terrain from a hand-drawn mask shipped as content.
//!
//! The mask is a [`tt_terrain::MapAsset`] (`content/maps/<id>.ron` plus a PNG, decoded by
//! `tt-content`), reached through [`GenContext::maps`]. The `map` parameter names it. The
//! mask is copied 1:1 when the requested size matches it, else scaled by nearest neighbour.
//!
//! An imported map is chosen on purpose, so it is never retried or replaced by the
//! `classic_hills` fallback: a mask that fails §6.3 validation is an error.

use crate::error::MapGenError;
use crate::params::{ParamDef, ParamKind, ParamSchema};
use crate::{GenContext, MapGenerator};
use alloc::string::ToString;
use tt_fixed::Fx;
use tt_rng::Pcg64;
use tt_terrain::{BorderFlags, Terrain};

/// Generator id.
pub const ID: &str = "imported";

/// The `imported` generator.
#[derive(Clone, Copy, Debug, Default)]
pub struct Imported;

static SCHEMA: ParamSchema = ParamSchema {
    params: &[ParamDef {
        key: "map",
        description: "Content id of the imported map (content/maps/<id>.ron).",
        kind: ParamKind::Text { default: "" },
    }],
};

impl MapGenerator for Imported {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Imported"
    }

    fn params_schema(&self) -> &'static ParamSchema {
        &SCHEMA
    }

    fn check(&self, ctx: &GenContext<'_>) -> Result<(), MapGenError> {
        let id = ctx.custom.text("map");
        if ctx.maps.contains_key(id) {
            Ok(())
        } else {
            Err(MapGenError::UnknownMap(id.to_string()))
        }
    }

    /// The same mask every time: retrying can't help.
    fn max_attempts(&self) -> u32 {
        1
    }

    fn fallback(&self) -> bool {
        false
    }

    /// Authored maps may be as sparse as the author likes.
    fn min_solid_fraction(&self) -> Option<Fx> {
        Some(Fx::from_ratio(1, 200))
    }

    /// The author decides what is reachable; a map that strands worms is their call.
    fn min_reachable_fraction(&self) -> Option<Fx> {
        Some(Fx::ZERO)
    }

    fn generate(&self, ctx: &GenContext<'_>, _rng: &mut Pcg64) -> Terrain {
        let (w, h) = ctx.params.size.dims();
        let mut t = Terrain::new(w, h, ctx.materials);
        let Some(asset) = ctx.maps.get(ctx.custom.text("map")) else {
            // `check` rules this out; an empty map then fails validation.
            return t;
        };
        let hf = Fx::from_int(h as i32);
        let water = asset
            .water_level
            .unwrap_or(ctx.params.water_level)
            .clamp(Fx::ZERO, Fx::ONE);
        t.water_level = hf - water * hf;
        t.border = asset.border & BorderFlags::all();
        asset.mask.paint_into(&mut t);
        t
    }
}
