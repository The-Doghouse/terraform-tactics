//! Imported map masks (§6.1 `imported`, #129).
//!
//! A [`MapAsset`] is a hand-drawn map shipped as content: `tt-content` decodes its PNG and
//! maps each colour to a [`MaterialId`] on the std side, then stores the grid here,
//! run-length encoded. `tt-mapgen`'s `imported` generator copies it into a [`Terrain`],
//! so the generator stays `no_std` and pure. The asset is part of the content hash, so peers
//! with different masks are rejected at the handshake.

use crate::grid::{BorderFlags, Terrain};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;
use tt_proto::MaterialId;

/// A material grid, row-major and run-length encoded.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MaterialMask {
    width: u32,
    height: u32,
    /// `(material, length)` runs covering the grid row by row. A run may span rows.
    runs: Vec<(MaterialId, u32)>,
}

impl MaterialMask {
    /// Encode `pixels` (row-major, `width × height` of them). `None` if the length is wrong.
    pub fn from_pixels(width: u32, height: u32, pixels: &[MaterialId]) -> Option<MaterialMask> {
        if pixels.len() as u64 != width as u64 * height as u64 {
            return None;
        }
        let mut runs: Vec<(MaterialId, u32)> = Vec::new();
        for &m in pixels {
            match runs.last_mut() {
                Some((last, n)) if *last == m && *n < u32::MAX => *n += 1,
                _ => runs.push((m, 1)),
            }
        }
        Some(MaterialMask {
            width,
            height,
            runs,
        })
    }

    /// Width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Number of runs (a rough measure of the encoded size).
    pub fn run_count(&self) -> usize {
        self.runs.len()
    }

    /// Decode into a row-major grid.
    pub fn decode(&self) -> Vec<MaterialId> {
        let mut out = Vec::with_capacity(self.width as usize * self.height as usize);
        for &(m, n) in &self.runs {
            out.extend(core::iter::repeat_n(m, n as usize));
        }
        out
    }

    /// Fill `terrain` from the mask, scaled to the terrain's size by nearest neighbour
    /// (integer-exact; a 1:1 copy when the sizes match). Rebuilds all metadata. An empty
    /// mask leaves the terrain all air.
    pub fn paint_into(&self, terrain: &mut Terrain) {
        let grid = self.decode();
        let (mw, mh) = (self.width as i64, self.height as i64);
        let (tw, th) = (terrain.width() as i64, terrain.height() as i64);
        if mw == 0 || mh == 0 || grid.len() as i64 != mw * mh {
            terrain.fill_with(|_, _| crate::materials::AIR);
            return;
        }
        // Pixel centre mapping: source = floor((dst + ½) · m / t).
        terrain.fill_with(|x, y| {
            let sx = ((2 * x as i64 + 1) * mw / (2 * tw)).min(mw - 1);
            let sy = ((2 * y as i64 + 1) * mh / (2 * th)).min(mh - 1);
            grid[(sy * mw + sx) as usize]
        });
    }
}

/// An imported map (content: `content/maps/<id>.ron` plus its PNG).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MapAsset {
    /// Content id (the `map` parameter of the `imported` type).
    pub id: String,
    /// Display name.
    pub name: String,
    /// The material grid.
    pub mask: MaterialMask,
    /// Indestructible map edges.
    pub border: BorderFlags,
    /// Sea level as a fraction of the height from the bottom; `None` takes the request's
    /// `MapParams::water_level`.
    pub water_level: Option<Fx>,
}

/// Imported maps by id.
pub type MapAssets = BTreeMap<String, MapAsset>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::materials as m;
    use crate::MaterialTable;

    #[test]
    fn roundtrip_and_scale() {
        let px = [m::AIR, m::AIR, m::SOIL, m::ROCK, m::ROCK, m::ROCK];
        let mask = MaterialMask::from_pixels(3, 2, &px).unwrap();
        assert_eq!(mask.run_count(), 3);
        assert_eq!(mask.decode(), px);
        assert!(MaterialMask::from_pixels(4, 2, &px).is_none());

        let table = MaterialTable::standard();
        let mut t = Terrain::new(3, 2, &table);
        mask.paint_into(&mut t);
        assert_eq!(t.material_at(2, 0), m::SOIL);
        assert_eq!(t.material_at(0, 1), m::ROCK);

        // Doubled: every source pixel becomes a 2×2 block.
        let mut t = Terrain::new(6, 4, &table);
        mask.paint_into(&mut t);
        for (x, y, want) in [
            (4, 0, m::SOIL),
            (5, 1, m::SOIL),
            (3, 1, m::AIR),
            (0, 2, m::ROCK),
        ] {
            assert_eq!(t.material_at(x, y), want, "({x}, {y})");
        }
    }
}
