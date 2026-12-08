//! Render every built-in background theme over a small terrain into one contact sheet:
//! `cargo run -p tt-render --example background_gallery --release`
//! Writes `target/screenshots/background_gallery.png` (4 × 2 tiles). With a theme id
//! (`-- volcanic`), writes that one at 1920 × 1080 to `background_<id>.png`.

use glam::Vec2;
use tt_render::background::BUILTIN_THEMES;
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::terrain::TerrainPalette;
use tt_render::{BackgroundTheme, FrameParams, Gpu, Renderer};
use tt_terrain::{materials as m, IVec2, MaterialTable, Terrain};

fn ground() -> Terrain {
    let (w, h) = (1536u32, 768u32);
    let mut t = Terrain::new(w, h, &MaterialTable::standard());
    for x in 0..w as i32 {
        let xf = x as f32;
        let top = 470.0 + 60.0 * (xf / 170.0).sin() + 25.0 * (xf / 53.0).cos();
        for y in top as i32..h as i32 {
            t.set(x, y, m::SOIL);
        }
    }
    t.carve_circle(IVec2::new(700, 480), 60);
    t.finish_tick();
    t
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let gpu = Gpu::new_headless()?;
    let only = std::env::args().nth(1);
    let tile = if only.is_some() {
        (1920u32, 1080u32)
    } else {
        (960u32, 540u32)
    };
    let (cols, rows) = if only.is_some() { (1, 1) } else { (4u32, 2u32) };
    let themes: Vec<&str> = match &only {
        Some(id) => vec![id.as_str()],
        None => BUILTIN_THEMES.to_vec(),
    };
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, tile);
    r.set_terrain(&gpu, &ground(), &TerrainPalette::grassland());
    let vp = Vec2::new(tile.0 as f32, tile.1 as f32);
    let frame = FrameParams {
        // High enough that the land fills the bottom third and the layers show.
        camera: Camera::new(Vec2::new(768.0, 380.0), vp.y / 800.0, vp),
        time: 2.0,
        ..Default::default()
    };
    let (sw, sh) = (tile.0 * cols, tile.1 * rows);
    let mut sheet = vec![0u8; (sw * sh * 4) as usize];
    for (i, id) in themes.iter().enumerate() {
        let theme = BackgroundTheme::builtin(id).ok_or("missing builtin")?;
        theme.validate()?;
        r.set_background(&theme);
        let rgba = render_rgba(&gpu, &mut r, &frame)?;
        let (ox, oy) = ((i as u32 % cols) * tile.0, (i as u32 / cols) * tile.1);
        for y in 0..tile.1 {
            let src = (y * tile.0 * 4) as usize;
            let dst = (((oy + y) * sw + ox) * 4) as usize;
            sheet[dst..dst + tile.0 as usize * 4]
                .copy_from_slice(&rgba[src..src + tile.0 as usize * 4]);
        }
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(match &only {
        Some(id) => format!("../../target/screenshots/background_{id}.png"),
        None => "../../target/screenshots/background_gallery.png".into(),
    });
    std::fs::create_dir_all(path.parent().ok_or("no parent")?)?;
    let mut enc = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(&path)?),
        sw,
        sh,
    );
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&sheet)?;
    println!("wrote {}", path.display());
    Ok(())
}
