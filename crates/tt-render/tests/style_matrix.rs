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
        }
    }
}
