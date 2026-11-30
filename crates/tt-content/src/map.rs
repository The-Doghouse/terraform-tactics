//! Imported maps (CLAUDE.md §6.1 `imported`, #129): content, one per
//! `content/maps/<id>.ron` plus the mask `content/maps/<id>.png`.
//!
//! The RON names the map and maps each mask colour to a terrain material. The loader
//! ([`crate::load`], std only) decodes the PNG to RGBA; [`MapDef::build`] turns those
//! pixels into a [`MapAsset`] (a run-length-encoded material grid). Fully transparent
//! pixels are air whatever their colour. Any other colour must be in `materialMapping`; an
//! unknown one is an error naming the colour and the first pixel that uses it.
//!
//! Assets join the content hash and the session manifest (`map/<id>`), so peers with a
//! different mask are rejected at the handshake. A match picks one with map type
//! `imported` and the custom parameter `map: "<id>"`.
//!
//! ```ron
//! MapDef(
//!     id: "twin_peaks",
//!     name: "Twin Peaks",
//!     material_mapping: { "#000000": "air", "#5a8f3c": "soil", "#6b6b6b": "rock" },
//!     water_level: Some(0.08),   // fraction of the height; omit to use the lobby's
//!     border: [Left, Right],     // indestructible edges
//! )
//! ```

use crate::fixed::decimal_to_fx;
use crate::theme::Color;
use crate::validate::{Issue, Report};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_proto::{MapSize, MaterialId};
use tt_terrain::{BorderFlags, MapAsset, MaterialMask, MaterialTable};

/// Smallest mask (mapgen's minimum map size).
pub const MIN_SIZE: (u32, u32) = (256, 128);

/// An imported map definition (the RON half; the mask is the PNG beside it).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MapDef {
    /// Stable id, `snake_case`; also the PNG's file stem.
    pub id: String,
    /// Display name.
    pub name: String,
    /// `#rrggbb` mask colour → material name (`"air"`, `"soil"`, `"rock"`, …).
    #[serde(alias = "material_mapping")]
    pub material_mapping: BTreeMap<Color, String>,
    /// Sea level as a fraction of the map height, from the bottom, in `[0, 1]`. `None`
    /// uses the lobby's `MapParams::water_level`.
    #[serde(default, alias = "water_level")]
    pub water_level: Option<f64>,
    /// Map edges that are indestructible walls.
    #[serde(default)]
    pub border: Vec<Side>,
}

/// A map edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum Side {
    /// x < 0.
    Left,
    /// x ≥ width.
    Right,
    /// y < 0 (a roof).
    Top,
    /// y ≥ height (no open sea bed).
    Bottom,
}

impl Side {
    fn flag(self) -> BorderFlags {
        match self {
            Side::Left => BorderFlags::LEFT,
            Side::Right => BorderFlags::RIGHT,
            Side::Top => BorderFlags::TOP,
            Side::Bottom => BorderFlags::BOTTOM,
        }
    }
}

/// A decoded mask: `width × height` RGBA pixels, row-major.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgba {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `[r, g, b, a]` per pixel.
    pub pixels: Vec<[u8; 4]>,
}

impl MapDef {
    /// Validate the definition and its mask and build the sim-side asset. Every problem
    /// is reported, not just the first.
    pub fn build(&self, mask: &Rgba) -> Result<MapAsset, Report> {
        let mut r = Report::default();
        let err = |r: &mut Report, field: &str, message: String| {
            r.errors.push(Issue {
                path: format!("{}.{field}", self.id),
                message,
            })
        };
        let table = MaterialTable::standard();
        let by_name: BTreeMap<&str, MaterialId> = (0..table.len())
            .filter_map(|i| {
                let id = MaterialId(i as u8);
                table.get(id).map(|m| (m.name.as_str(), id))
            })
            .collect();
        let mut colours: BTreeMap<u32, MaterialId> = BTreeMap::new();
        for (c, name) in &self.material_mapping {
            let Some(rgb) = c.rgb() else {
                err(
                    &mut r,
                    "materialMapping",
                    format!("{:?} is not #rrggbb", c.0),
                );
                continue;
            };
            match by_name.get(name.as_str()) {
                Some(&m) => {
                    if colours.insert(rgb, m).is_some() {
                        err(
                            &mut r,
                            "materialMapping",
                            format!("#{rgb:06x} is mapped twice"),
                        );
                    }
                }
                None => err(
                    &mut r,
                    "materialMapping",
                    format!("{:?}: unknown material {name:?}", c.0),
                ),
            }
        }
        let water_level = match self.water_level {
            None => None,
            Some(w) if (0.0..=1.0).contains(&w) => decimal_to_fx(w).ok(),
            Some(w) => {
                err(&mut r, "waterLevel", format!("{w} is outside [0, 1]"));
                None
            }
        };
        let (max_w, max_h) = MapSize::MAX;
        let (w, h) = (mask.width, mask.height);
        if w < MIN_SIZE.0 || h < MIN_SIZE.1 || w > max_w || h > max_h {
            err(
                &mut r,
                "mask",
                format!(
                    "{w}×{h} is outside {}×{} to {max_w}×{max_h}",
                    MIN_SIZE.0, MIN_SIZE.1
                ),
            );
        }
        if mask.pixels.len() as u64 != w as u64 * h as u64 {
            err(
                &mut r,
                "mask",
                String::from("pixel count does not match size"),
            );
        }
        if !r.errors.is_empty() {
            r.ok = false;
            return Err(r);
        }
        let mut grid = Vec::with_capacity(mask.pixels.len());
        let mut unknown: BTreeMap<u32, usize> = BTreeMap::new();
        for (i, &[cr, cg, cb, ca]) in mask.pixels.iter().enumerate() {
            if ca == 0 {
                grid.push(tt_terrain::materials::AIR);
                continue;
            }
            let rgb = (cr as u32) << 16 | (cg as u32) << 8 | cb as u32;
            match colours.get(&rgb) {
                Some(&m) => grid.push(m),
                None => {
                    unknown.entry(rgb).or_insert(i);
                    grid.push(tt_terrain::materials::AIR);
                }
            }
        }
        for (rgb, i) in unknown {
            let (x, y) = (i as u32 % w, i as u32 / w);
            err(
                &mut r,
                "mask",
                format!("colour #{rgb:06x} at pixel ({x}, {y}) is not in materialMapping"),
            );
        }
        if !r.errors.is_empty() {
            r.ok = false;
            return Err(r);
        }
        let Some(mask) = MaterialMask::from_pixels(w, h, &grid) else {
            err(
                &mut r,
                "mask",
                String::from("pixel count does not match size"),
            );
            r.ok = false;
            return Err(r);
        };
        Ok(MapAsset {
            id: self.id.clone(),
            name: self.name.clone(),
            mask,
            border: self
                .border
                .iter()
                .fold(BorderFlags::empty(), |b, s| b | s.flag()),
            water_level,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_terrain::materials as m;

    fn def() -> MapDef {
        MapDef {
            id: "t".into(),
            name: "T".into(),
            material_mapping: [
                (Color("#000000".into()), "air".into()),
                (Color("#00ff00".into()), "soil".into()),
            ]
            .into_iter()
            .collect(),
            water_level: Some(0.25),
            border: alloc::vec![Side::Left, Side::Bottom],
        }
    }

    fn mask(f: impl Fn(u32, u32) -> [u8; 4]) -> Rgba {
        let (width, height) = MIN_SIZE;
        Rgba {
            width,
            height,
            pixels: (0..height)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .map(|(x, y)| f(x, y))
                .collect(),
        }
    }

    #[test]
    fn builds_a_mask() {
        let a = def()
            .build(&mask(|_, y| {
                if y >= 64 {
                    [0, 255, 0, 255]
                } else if y == 0 {
                    [9, 9, 9, 0] // transparent: air whatever the colour
                } else {
                    [0, 0, 0, 255]
                }
            }))
            .expect("valid");
        assert_eq!(a.border, BorderFlags::LEFT | BorderFlags::BOTTOM);
        assert_eq!(a.water_level, Some(tt_fixed::Fx::from_ratio(1, 4)));
        let g = a.mask.decode();
        assert_eq!(g[0], m::AIR);
        assert_eq!(g[(64 * MIN_SIZE.0) as usize], m::SOIL);
        assert_eq!(a.mask.run_count(), 2);
    }

    #[test]
    fn unknown_colour_names_colour_and_pixel() {
        let e = def()
            .build(&mask(|x, y| {
                if (x, y) == (7, 3) {
                    [1, 2, 3, 255]
                } else {
                    [0, 0, 0, 255]
                }
            }))
            .expect_err("unknown colour");
        assert_eq!(e.errors.len(), 1, "{e:?}");
        assert_eq!(
            e.errors[0].message,
            "colour #010203 at pixel (7, 3) is not in materialMapping"
        );
    }

    #[test]
    fn bad_definitions_are_reported() {
        let mut d = def();
        d.material_mapping
            .insert(Color("#123".into()), "soil".into());
        d.material_mapping
            .insert(Color("#ffffff".into()), "cheese".into());
        d.water_level = Some(1.5);
        let small = Rgba {
            width: 10,
            height: 10,
            pixels: alloc::vec![[0, 0, 0, 255]; 100],
        };
        let e = d.build(&small).expect_err("invalid");
        assert_eq!(e.errors.len(), 4, "{e:?}");
    }
}
