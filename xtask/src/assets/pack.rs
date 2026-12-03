//! Deterministic skyline (bottom-left) atlas packer with edge extrusion.

use super::canvas::Canvas;
use anyhow::{bail, Result};
use std::collections::BTreeMap;
use tt_proto::atlas::{Animation, Atlas, AtlasRegion, ATLAS_FORMAT};

/// Largest atlas edge we will produce.
pub const MAX_SIZE: u32 = 4096;

/// One image to pack.
pub struct Item {
    pub name: String,
    pub img: Canvas,
    pub pivot: [i32; 2],
    pub tint: bool,
    pub tile: bool,
}

/// Pixels of border copied around each region (clamped, or wrapped for tiles) so
/// bilinear sampling never bleeds a neighbour in.
pub const EXTRUDE: u32 = 2;

/// Skyline segment: `[x, x + w)` is filled up to `y`.
#[derive(Clone, Copy)]
struct Seg {
    x: u32,
    y: u32,
    w: u32,
}

/// Find the lowest-then-leftmost spot for a `w × h` rect; `None` if it does not fit.
fn place(sky: &[Seg], w: u32, h: u32, width: u32, height: u32) -> Option<(usize, u32, u32)> {
    let mut best: Option<(usize, u32, u32)> = None;
    for i in 0..sky.len() {
        let x = sky[i].x;
        if x + w > width {
            break;
        }
        // Height of the skyline under [x, x + w).
        let (mut y, mut span, mut j) = (0, 0, i);
        while span < w {
            y = y.max(sky[j].y);
            span += sky[j].w;
            j += 1;
        }
        if y + h > height {
            continue;
        }
        if best.is_none_or(|(_, bx, by)| y < by || (y == by && x < bx)) {
            best = Some((i, x, y));
        }
    }
    best
}

fn insert(sky: &mut Vec<Seg>, i: usize, x: u32, y: u32, w: u32) {
    sky.insert(i, Seg { x, y, w });
    // Trim the segments now covered by the new one.
    let end = x + w;
    let k = i + 1;
    while k < sky.len() && sky[k].x < end {
        let s = sky[k];
        if s.x + s.w <= end {
            sky.remove(k);
        } else {
            sky[k] = Seg {
                x: end,
                y: s.y,
                w: s.x + s.w - end,
            };
            break;
        }
    }
    // Merge equal-height neighbours.
    let mut k = 0;
    while k + 1 < sky.len() {
        if sky[k].y == sky[k + 1].y {
            sky[k].w += sky[k + 1].w;
            sky.remove(k + 1);
        } else {
            k += 1;
        }
    }
}

/// Try packing `order` into `width × height`; returns top-left (inside extrusion) per item.
fn try_pack(items: &[Item], order: &[usize], width: u32, height: u32) -> Option<Vec<(u32, u32)>> {
    let mut sky = vec![Seg {
        x: 0,
        y: 0,
        w: width,
    }];
    let mut pos = vec![(0, 0); items.len()];
    for &i in order {
        let (w, h) = (items[i].img.w + 2 * EXTRUDE, items[i].img.h + 2 * EXTRUDE);
        let (s, x, y) = place(&sky, w, h, width, height)?;
        insert(&mut sky, s, x, y + h, w);
        pos[i] = (x + EXTRUDE, y + EXTRUDE);
    }
    Some(pos)
}

/// Pack `items` into the smallest power-of-two atlas that fits (growing width first).
pub fn pack(
    image_name: &str,
    items: &[Item],
    animations: BTreeMap<String, Animation>,
) -> Result<(Canvas, Atlas)> {
    let mut names = BTreeMap::new();
    for (i, it) in items.iter().enumerate() {
        if names.insert(it.name.as_str(), i).is_some() {
            bail!("duplicate atlas region {:?}", it.name);
        }
    }
    // Tallest first, then widest, then name: stable and packs well.
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&a, &b| {
        let (ia, ib) = (&items[a], &items[b]);
        (ib.img.h, ib.img.w, &ia.name).cmp(&(ia.img.h, ia.img.w, &ib.name))
    });
    let (mut w, mut h) = (64u32, 64u32);
    let pos = loop {
        if let Some(p) = try_pack(items, &order, w, h) {
            break p;
        }
        if w > h {
            h *= 2;
        } else {
            w *= 2;
        }
        if w > MAX_SIZE || h > MAX_SIZE {
            bail!("{image_name}: does not fit in {MAX_SIZE}²");
        }
    };
    let mut out = Canvas::new(w, h);
    let mut regions = BTreeMap::new();
    for (it, &(x, y)) in items.iter().zip(&pos) {
        let (iw, ih) = (it.img.w as i32, it.img.h as i32);
        let e = EXTRUDE as i32;
        for dy in -e..ih + e {
            for dx in -e..iw + e {
                let (sx, sy) = if it.tile {
                    (dx.rem_euclid(iw), dy.rem_euclid(ih))
                } else {
                    (dx.clamp(0, iw - 1), dy.clamp(0, ih - 1))
                };
                out.set(
                    (x as i32 + dx) as u32,
                    (y as i32 + dy) as u32,
                    it.img.get(sx as u32, sy as u32),
                );
            }
        }
        regions.insert(
            it.name.clone(),
            AtlasRegion {
                x,
                y,
                w: it.img.w,
                h: it.img.h,
                pivot: it.pivot,
                tint: it.tint,
                tile: it.tile,
                scale: it.img.scale(),
            },
        );
    }
    let atlas = Atlas {
        format: ATLAS_FORMAT,
        image: image_name.to_string(),
        width: w,
        height: h,
        regions,
        animations,
    };
    if let Err(e) = atlas.validate() {
        bail!("{image_name}: {e}");
    }
    Ok((out, atlas))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::canvas::hex;

    fn item(name: &str, w: u32, h: u32, shade: u32) -> Item {
        let mut img = Canvas::new(w, h);
        for y in 0..h {
            for x in 0..w {
                img.set(x, y, hex(shade));
            }
        }
        Item {
            name: name.into(),
            img,
            pivot: [0, 0],
            tint: false,
            tile: false,
        }
    }

    #[test]
    fn regions_do_not_overlap_including_extrusion() {
        let items: Vec<Item> = (0..40)
            .map(|i| {
                item(
                    &format!("r{i}"),
                    5 + (i * 7) % 29,
                    4 + (i * 11) % 23,
                    0x808080,
                )
            })
            .collect();
        let (_, atlas) = pack("t.png", &items, BTreeMap::new()).unwrap();
        let rects: Vec<_> = atlas
            .regions
            .values()
            .map(|r| {
                let e = EXTRUDE;
                (r.x - e, r.y - e, r.x + r.w + e, r.y + r.h + e)
            })
            .collect();
        for (i, a) in rects.iter().enumerate() {
            assert!(a.2 <= atlas.width && a.3 <= atlas.height);
            for b in &rects[i + 1..] {
                let overlap = a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3;
                assert!(!overlap, "{a:?} overlaps {b:?}");
            }
        }
    }

    #[test]
    fn pixels_land_where_metadata_says() {
        let items = vec![item("a", 10, 6, 0xff0000), item("b", 3, 12, 0x00ff00)];
        let (img, atlas) = pack("t.png", &items, BTreeMap::new()).unwrap();
        let a = &atlas.regions["a"];
        assert_eq!(img.get(a.x, a.y), hex(0xff0000));
        assert_eq!(img.get(a.x + a.w - 1, a.y + a.h - 1), hex(0xff0000));
        // Extrusion copies the edge outward.
        assert_eq!(img.get(a.x - 1, a.y - 1), hex(0xff0000));
        let b = &atlas.regions["b"];
        assert_eq!(img.get(b.x + 2, b.y + 11), hex(0x00ff00));
    }

    #[test]
    fn duplicate_names_are_rejected() {
        let items = vec![item("a", 2, 2, 0), item("a", 2, 2, 0)];
        assert!(pack("t.png", &items, BTreeMap::new()).is_err());
    }
}
