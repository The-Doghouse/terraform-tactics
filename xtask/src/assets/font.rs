//! The HUD font (#410): Roboto Medium (Apache-2.0, `xtask/fonts/`, subset to ASCII) turned
//! into a signed distance field, so text stays crisp at any scale and can be outlined in the
//! shader. It replaced a 5×7 pixel font.
//!
//! Each printable ASCII character gets a cell sized to its outline plus `PAD` texels of
//! distance range on every side, rasterized at `CAP` texels per cap height. Alpha is 0.5 on
//! the glyph edge, and ±0.5 over ±`PAD` texels; RGB is white.
//!
//! Glyphs are proportional, so the renderer needs each one's advance and where its cell sits
//! relative to the pen. [`metrics_source`] writes them as Rust,
//! `crates/tt-render/src/font_metrics.rs`, so `HudBatch::text_width` stays a pure function.

use super::canvas::Canvas;
use super::pack::Item;
use ab_glyph::{Font, FontRef, ScaleFont};

/// The font file.
const TTF: &[u8] = include_bytes!("../../fonts/Roboto-Medium-ascii.ttf");
/// Texels per cap height in the atlas.
pub const CAP: f32 = 40.0;
/// Distance-field range on each side, texels.
pub const PAD: i32 = 6;
/// Supersampling for the distance transform.
const SS: i32 = 4;

/// Where one glyph's cell sits, in cap heights: `(advance, left, top, width, height)`.
/// `left` is from the pen, `top` from the cap line (the top of an `H`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub advance: f32,
    pub left: f32,
    pub top: f32,
    pub w: f32,
    pub h: f32,
}

fn font() -> FontRef<'static> {
    FontRef::try_from_slice(TTF).expect("the bundled font parses")
}

/// The `PxScale` (pixels per ascent-to-descent height) that makes an `H` exactly `CAP`
/// texels tall.
fn em_px(f: &FontRef<'_>) -> f32 {
    let h = f.outline(f.glyph_id('H')).expect("H has an outline");
    let cap_units = (h.bounds.max.y - h.bounds.min.y).abs();
    CAP * f.height_unscaled() / cap_units
}

/// One squared-distance pass (Felzenszwalb & Huttenlocher) over `f`, in place.
fn edt_1d(f: &mut [f32]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    let mut d = vec![0.0f32; n];
    let mut v = vec![0usize; n];
    let mut z = vec![0.0f32; n + 1];
    let mut k = 0usize;
    z[0] = f32::NEG_INFINITY;
    z[1] = f32::INFINITY;
    for q in 1..n {
        loop {
            let p = v[k];
            let s = ((f[q] + (q * q) as f32) - (f[p] + (p * p) as f32)) / (2.0 * (q - p) as f32);
            if s <= z[k] {
                if k == 0 {
                    v[0] = q;
                    z[0] = f32::NEG_INFINITY;
                    z[1] = f32::INFINITY;
                    break;
                }
                k -= 1;
            } else {
                k += 1;
                v[k] = q;
                z[k] = s;
                z[k + 1] = f32::INFINITY;
                break;
            }
        }
    }
    k = 0;
    for (q, out) in d.iter_mut().enumerate() {
        while z[k + 1] < q as f32 {
            k += 1;
        }
        let p = v[k];
        *out = (q as f32 - p as f32).powi(2) + f[p];
    }
    f.copy_from_slice(&d);
}

/// Squared distance from every pixel to the nearest pixel where `set` is true.
fn edt(set: &[bool], w: usize, h: usize) -> Vec<f32> {
    const FAR: f32 = 1e12;
    let mut g: Vec<f32> = set.iter().map(|&s| if s { 0.0 } else { FAR }).collect();
    let mut col = vec![0.0f32; h];
    for x in 0..w {
        for y in 0..h {
            col[y] = g[y * w + x];
        }
        edt_1d(&mut col);
        for y in 0..h {
            g[y * w + x] = col[y];
        }
    }
    for row in g.chunks_mut(w) {
        edt_1d(row);
    }
    g
}

/// One glyph's distance field and metrics (`None` image for blanks like space).
fn glyph(f: &FontRef<'static>, ch: char) -> (Option<Canvas>, Metrics) {
    let scale = em_px(f);
    let sf = f.as_scaled(scale);
    let id = f.glyph_id(ch);
    let advance = sf.h_advance(id) / CAP;
    let hi = f.as_scaled(scale * SS as f32);
    let g = id.with_scale_and_position(scale * SS as f32, ab_glyph::point(0.0, 0.0));
    let Some(outline) = hi.outline_glyph(g) else {
        return (
            None,
            Metrics {
                advance,
                left: 0.0,
                top: 0.0,
                w: 0.0,
                h: 0.0,
            },
        );
    };
    // The cell, in atlas texels, relative to the pen on the baseline (y down).
    let b = outline.px_bounds();
    let x0 = (b.min.x / SS as f32).floor() as i32 - PAD;
    let y0 = (b.min.y / SS as f32).floor() as i32 - PAD;
    let x1 = (b.max.x / SS as f32).ceil() as i32 + PAD;
    let y1 = (b.max.y / SS as f32).ceil() as i32 + PAD;
    let (cw, ch_) = ((x1 - x0) as usize, (y1 - y0) as usize);
    // Coverage at SS× over the whole cell.
    let (hw, hh) = (cw * SS as usize, ch_ * SS as usize);
    let mut cover = vec![0.0f32; hw * hh];
    let (ox, oy) = (
        b.min.x.floor() as i32 - x0 * SS,
        b.min.y.floor() as i32 - y0 * SS,
    );
    outline.draw(|x, y, c| {
        let (px, py) = (x as i32 + ox, y as i32 + oy);
        if px >= 0 && py >= 0 && (px as usize) < hw && (py as usize) < hh {
            cover[py as usize * hw + px as usize] = c;
        }
    });
    let inside: Vec<bool> = cover.iter().map(|&c| c >= 0.5).collect();
    let outside: Vec<bool> = inside.iter().map(|&i| !i).collect();
    let to_in = edt(&inside, hw, hh);
    let to_out = edt(&outside, hw, hh);
    let mut img = Canvas::new(cw as u32, ch_ as u32);
    for ty in 0..ch_ {
        for tx in 0..cw {
            // The hi-res pixel at the texel's centre.
            let (hx, hy) = (
                tx * SS as usize + SS as usize / 2,
                ty * SS as usize + SS as usize / 2,
            );
            let i = hy * hw + hx;
            // Signed distance in texels, positive inside, measured to the edge between
            // pixels (half a hi-res pixel short of the centre-to-centre distance).
            let d = if inside[i] {
                (to_out[i].sqrt() - 0.5) / SS as f32
            } else {
                -(to_in[i].sqrt() - 0.5) / SS as f32
            };
            let a = (0.5 + d / (2.0 * PAD as f32)).clamp(0.0, 1.0);
            img.set(tx as u32, ty as u32, [1.0, 1.0, 1.0, a]);
        }
    }
    (
        Some(img),
        Metrics {
            advance,
            left: x0 as f32 / CAP,
            top: (y0 as f32 + CAP) / CAP,
            w: cw as f32 / CAP,
            h: ch_ as f32 / CAP,
        },
    )
}

/// Every printable ASCII character: its atlas item (named `glyph/<code>`; none for space)
/// and its metrics, in code order from 32.
pub fn glyph_set() -> (Vec<Item>, Vec<Metrics>) {
    let f = font();
    let mut items = Vec::new();
    let mut metrics = Vec::new();
    for code in 32u32..=126 {
        let ch = char::from_u32(code).unwrap_or('?');
        let (img, m) = glyph(&f, ch);
        if let Some(img) = img {
            items.push(Item {
                name: format!("glyph/{code}"),
                img,
                pivot: [0, 0],
                tint: true,
                tile: false,
            });
        }
        metrics.push(m);
    }
    (items, metrics)
}

/// The atlas items.
pub fn glyphs() -> Vec<Item> {
    glyph_set().0
}

/// `crates/tt-render/src/font_metrics.rs`: the glyph metrics as Rust.
pub fn metrics_source() -> String {
    let (_, metrics) = glyph_set();
    let mut s = String::from(
        "//! HUD font glyph metrics (#410), generated by `cargo xtask assets` from\n\
         //! `xtask/fonts/Roboto-Medium-ascii.ttf`. Don't edit: regenerate.\n\
         //!\n\
         //! Per printable ASCII character from 32, in cap heights: `(advance, left, top, width,\n\
         //! height)`. `left` is the cell's offset from the pen, `top` its offset below the cap\n\
         //! line. The cell includes the distance field's padding.\n\n\
         /// Glyph metrics, ASCII 32..=126.\n\
         #[rustfmt::skip]\n\
         pub const GLYPHS: [[f32; 5]; 95] = [\n",
    );
    for (i, m) in metrics.iter().enumerate() {
        s.push_str(&format!(
            "    [{:.5}, {:.5}, {:.5}, {:.5}, {:.5}], // {:?}\n",
            m.advance,
            m.left,
            m.top,
            m.w,
            m.h,
            char::from_u32(32 + i as u32).unwrap_or('?')
        ));
    }
    s.push_str("];\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_are_cap_tall_and_proportional() {
        let (items, metrics) = glyph_set();
        assert_eq!(metrics.len(), 95);
        assert_eq!(items.len(), 94, "everything but space has a cell");
        let m = |c: char| metrics[c as usize - 32];
        // An H's cell spans the cap height plus padding on both sides.
        let h = m('H');
        assert!(
            (h.h - (CAP + 2.0 * PAD as f32) / CAP).abs() < 2.0 / CAP,
            "{h:?}"
        );
        assert!((h.top + PAD as f32 / CAP).abs() < 1.5 / CAP, "{h:?}");
        // Proportional: an i is narrower than an M; descenders go below the baseline.
        assert!(m('i').advance < 0.6 * m('M').advance);
        let g = m('g');
        assert!(g.top + g.h > 1.15, "{g:?}");
        assert!(m(' ').advance > 0.2);
    }

    #[test]
    fn the_field_is_half_on_edges_and_falls_off_outside() {
        let items = glyphs();
        // '|': a bar, centred in its cell.
        let i = items.iter().position(|it| it.name == "glyph/124").unwrap();
        let bar = &items[i].img;
        let (cx, cy) = (bar.w / 2, bar.h / 2);
        assert!(bar.get(cx, cy)[3] > 0.55, "inside the bar");
        assert!(bar.get(0, cy)[3] < 0.05, "far outside");
        assert!(bar.get(1, cy)[3] < 0.15, "outside");
        assert!(bar.get(cx - 3, cy)[3] < bar.get(cx - 1, cy)[3], "falls off");
    }

    #[test]
    fn edt_matches_brute_force() {
        let (w, h) = (9, 7);
        let set: Vec<bool> = (0..w * h).map(|i| i == 3 * w + 4 || i == 5).collect();
        let d = edt(&set, w, h);
        for y in 0..h {
            for x in 0..w {
                let brute = [(4usize, 3usize), (5, 0)]
                    .iter()
                    .map(|&(sx, sy)| {
                        (x as f32 - sx as f32).powi(2) + (y as f32 - sy as f32).powi(2)
                    })
                    .fold(f32::INFINITY, f32::min);
                assert_eq!(d[y * w + x], brute, "({x}, {y})");
            }
        }
    }
}
