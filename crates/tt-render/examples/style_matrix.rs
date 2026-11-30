//! `cargo run -p tt-render --example style_matrix --release`: the graphics-style screenshot
//! matrix (§10.5, #121) for review, every style × theme at 960×540, into
//! `target/screenshots/style-<style>-<theme>.png`.

#[path = "../tests/style_matrix_scene.rs"]
mod scene;

use tt_render::style::{GraphicsStyle, IDS, SEPIA};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let gpu = tt_render::Gpu::new_headless()?;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/screenshots");
    std::fs::create_dir_all(&dir)?;
    let size = (960u32, 540u32);
    for id in IDS {
        let style = GraphicsStyle::from_id(id, SEPIA).ok_or("style")?;
        for t in scene::themes() {
            let (px, err) = scene::render(&gpu, &t, style, size);
            if let Some(e) = err {
                eprintln!("{id} × {}: {e}", t.id);
            }
            let (sd, range) = scene::contrast(&px);
            let path = dir.join(format!("style-{id}-{}.png", t.id));
            let mut enc = png::Encoder::new(
                std::io::BufWriter::new(std::fs::File::create(&path)?),
                size.0,
                size.1,
            );
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()?.write_image_data(&px)?;
            println!(
                "{:<40} contrast sd {sd:.3} range {range:.3}",
                path.display()
            );
        }
    }
    Ok(())
}
