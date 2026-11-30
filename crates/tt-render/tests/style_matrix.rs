//! #121: the graphics-style screenshot matrix as a smoke test: every style × every theme
//! renders the scripted scene with no wgpu validation errors and readable contrast. Skips
//! without a GPU adapter. `cargo run -p tt-render --example style_matrix` writes the images.

#[path = "style_matrix_scene.rs"]
mod scene;

use tt_render::style::{GraphicsStyle, IDS, SEPIA};

#[test]
fn every_style_and_theme_renders_cleanly_with_contrast() {
    let Ok(gpu) = tt_render::Gpu::new_headless() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let themes = scene::themes();
    assert_eq!(themes.len(), 8);
    assert_eq!(
        IDS[0], "classic",
        "classic renders first: vector is measured against it"
    );
    let mut classic_rough = Vec::new();
    for id in IDS {
        let style = GraphicsStyle::from_id(id, SEPIA).expect("style");
        for (ti, t) in themes.iter().enumerate() {
            let (px, err) = scene::render(&gpu, t, style, (320, 180));
            assert_eq!(err, None, "{id} × {}: wgpu validation error", t.id);
            let (sd, range) = scene::contrast(&px);
            assert!(
                sd > 0.04 && range > 0.3,
                "{id} × {}: flat image (sd {sd:.3}, range {range:.3})",
                t.id
            );
            let solid = solid_share(&px);
            std::println!("{id} × {}: solid-colour share {solid:.3}", t.id);
            if matches!(style, GraphicsStyle::Classic | GraphicsStyle::Vector) {
                // Texture is sub-pixel at 320 px, so measure it on a larger render.
                let (big, err) = scene::render(&gpu, t, style, (960, 540));
                assert_eq!(err, None, "{id} × {}: wgpu validation error", t.id);
                let rough = texture(&big, 960, 200);
                std::println!("{id} × {}: texture {rough:.4}", t.id);
                if style == GraphicsStyle::Classic {
                    classic_rough.push(rough);
                } else {
                    // #123: smooth fills and no noise textures, so far less fine texture
                    // than classic's patterned terrain and caustics.
                    let base = classic_rough[ti];
                    assert!(
                        rough < base * 0.5,
                        "vector × {}: texture {rough:.4} is not under half classic's {base:.4}",
                        t.id
                    );
                }
            }
            if style == GraphicsStyle::Pixel8 {
                // #122: at 960×540 an 8-bit pixel is 2×2 screen px, and the image uses only
                // the theme's 32 palette colours.
                let (big, err) = scene::render(&gpu, t, style, (960, 540));
                assert_eq!(err, None, "{id} × {}: wgpu validation error", t.id);
                let px = big.as_chunks::<4>().0;
                let colours: std::collections::BTreeSet<[u8; 4]> = px.iter().copied().collect();
                std::println!("pixel8 × {}: {} colours", t.id, colours.len());
                assert!(
                    colours.len() <= 32,
                    "pixel8 × {}: {} colours",
                    t.id,
                    colours.len()
                );
                let blocky = (0..270).all(|by| {
                    (0..480).all(|bx| {
                        let at = |x: usize, y: usize| px[(by * 2 + y) * 960 + bx * 2 + x];
                        let c = at(0, 0);
                        at(1, 0) == c && at(0, 1) == c && at(1, 1) == c
                    })
                });
                assert!(blocky, "pixel8 × {}: not 2×2 blocks", t.id);
            }
            if style == GraphicsStyle::Flat {
                // #124: a few solid colours, no patterns, lighting or bloom.
                assert!(
                    solid >= 0.95,
                    "flat × {}: only {solid:.3} of the image is solid colours",
                    t.id
                );
            }
            if let GraphicsStyle::Mono { tint } = style {
                // #125: one hue. Every pixel with any colour in it has the tint's hue.
                let want = hue(tint).expect("a tinted tint");
                let off = px
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter_map(|p| hue([p[0], p[1], p[2]].map(|c| c as f32 / 255.0)))
                    .filter(|h| angle(*h, want) > 12.0)
                    .count();
                if off > 0 {
                    let bad: Vec<[u8; 4]> = px
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .filter(|p| {
                            hue([p[0], p[1], p[2]].map(|c| c as f32 / 255.0))
                                .is_some_and(|h| angle(h, want) > 12.0)
                        })
                        .take(6)
                        .copied()
                        .collect();
                    eprintln!("mono × {}: want hue {want:.0}, e.g. {bad:?}", t.id);
                }
                assert_eq!(off, 0, "mono × {}: {off} pixels off the tint's hue", t.id);
            }
        }
    }
}

/// Fine texture below row `top` (under the sky, whose anti-banding dither would count): the
/// share of pixels whose luminance differs from the mean of their four neighbours by 1.2–3%.
/// Noise patterns and caustics are low-contrast and cover whole areas; strokes and edges
/// are high-contrast, so they mostly fall outside the band.
fn texture(px: &[u8], w: usize, top: usize) -> f32 {
    let l: Vec<f32> = px
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0)
        .collect();
    let h = l.len() / w;
    let mut n = 0;
    for y in top + 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            let m = (l[i - 1] + l[i + 1] + l[i - w] + l[i + w]) / 4.0;
            let d = (l[i] - m).abs();
            if d > 0.012 && d < 0.03 {
                n += 1;
            }
        }
    }
    n as f32 / ((w - 2) * (h - top - 2)) as f32
}

/// HSV hue in degrees, or `None` when the colour is too grey or dark to have one.
fn hue(c: [f32; 3]) -> Option<f32> {
    let (mx, mn) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
    let d = mx - mn;
    // Dither (±½ LSB) and 8-bit rounding make near-greys hueless noise.
    if mx < 0.1 || d < 0.06 {
        return None;
    }
    let h = if mx == c[0] {
        ((c[1] - c[2]) / d).rem_euclid(6.0)
    } else if mx == c[1] {
        (c[2] - c[0]) / d + 2.0
    } else {
        (c[0] - c[1]) / d + 4.0
    };
    Some(h * 60.0)
}

fn angle(a: f32, b: f32) -> f32 {
    let d = (a - b).abs() % 360.0;
    d.min(360.0 - d)
}

/// Share of the image covered by colours that each fill at least 0.2% of it (6 bits per
/// channel, so the output dither doesn't split a solid colour in two).
fn solid_share(px: &[u8]) -> f32 {
    let mut counts = std::collections::BTreeMap::<[u8; 3], u32>::new();
    let pixels = px.as_chunks::<4>().0;
    for p in pixels {
        *counts.entry([p[0] >> 2, p[1] >> 2, p[2] >> 2]).or_default() += 1;
    }
    let n = pixels.len().max(1) as f32;
    counts
        .values()
        .filter(|&&c| c as f32 / n >= 0.002)
        .sum::<u32>() as f32
        / n
}
