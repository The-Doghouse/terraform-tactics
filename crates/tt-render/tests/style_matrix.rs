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
    for id in IDS {
        let style = GraphicsStyle::from_id(id, SEPIA).expect("style");
        for t in &themes {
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
