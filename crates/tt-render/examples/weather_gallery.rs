//! Weather motes for review (#440): `cargo run -p tt-render --example weather_gallery`. Every
//! theme's own motes in a moderate wind, then rain, a blizzard and a sandstorm, in the classic
//! style at 1920 × 1080. Writes `target/screenshots/weather.png`, a grid of the frames'
//! upper-left quarters (sky and far terrain, where the motes show), at full resolution.

#[path = "../tests/style_matrix_scene.rs"]
mod scene;

use tt_render::motes::MoteKind;
use tt_render::style::GraphicsStyle;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let gpu = tt_render::Gpu::new_headless()?;
    let size = (1920u32, 1080u32);
    let themes = scene::themes();
    let mut shots: Vec<(String, f32, Option<MoteKind>)> =
        themes.iter().map(|t| (t.id.clone(), 0.5, None)).collect();
    shots.push(("grassland".into(), 0.4, Some(MoteKind::Rain)));
    shots.push(("arctic".into(), 1.3, Some(MoteKind::Snow)));
    shots.push(("desert".into(), 1.2, Some(MoteKind::Sand)));
    let (cols, cw, ch) = (4u32, size.0 / 2, size.1 / 2);
    let rows = (shots.len() as u32).div_ceil(cols);
    let (w, h) = (cw * cols, ch * rows);
    let mut sheet = vec![0u8; (w * h * 4) as usize];
    for (i, (id, wind, weather)) in shots.iter().enumerate() {
        let theme = themes.iter().find(|t| &t.id == id).ok_or("theme")?;
        let (px, err) = scene::render_with(&gpu, theme, GraphicsStyle::Classic, size, |r| {
            let m = &mut r.scene().state.motes;
            for _ in 0..600 {
                m.step(1.0 / 60.0, *wind, *weather);
            }
        });
        if let Some(e) = err {
            eprintln!("{id}: {e}");
        }
        // The upper-left quarter, at full resolution.
        let (cx, cy) = (i as u32 % cols * cw, i as u32 / cols * ch);
        for y in 0..ch {
            let src = ((y * size.0) * 4) as usize;
            let dst = (((cy + y) * w + cx) * 4) as usize;
            sheet[dst..dst + (cw * 4) as usize].copy_from_slice(&px[src..src + (cw * 4) as usize]);
        }
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/screenshots/weather.png");
    std::fs::create_dir_all(path.parent().ok_or("dir")?)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}
