//! #590: a heavy shake rolls the picture in tonemap, never leaving a corner uncovered.
//! (Its own test binary: two headless GPUs in one process can deadlock some drivers.)

use glam::Vec2;
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::post::PostParams;
use tt_render::terrain::TerrainPalette;
use tt_render::{FrameParams, Gpu, Renderer};
use tt_terrain::{materials as m, MaterialTable, Terrain};

#[test]
fn a_heavy_shake_rolls_the_scene_and_keeps_it_covered() {
    // #590: the roll turns the picture in tonemap.
    let Ok(gpu) = Gpu::new_headless() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let size = (320u32, 240u32);
    let mut t = Terrain::new(256, 256, &MaterialTable::standard());
    for x in 0..256 {
        for y in 128..256 {
            t.set(x, y, m::SOIL);
        }
    }
    t.finish_tick();
    let shot = |roll: f32| {
        let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, size);
        r.set_terrain(&gpu, &t, &TerrainPalette::grassland());
        let frame = FrameParams {
            camera: Camera::new(Vec2::new(128.0, 128.0), 1.0, Vec2::new(320.0, 240.0)),
            post: PostParams::OFF,
            roll,
            ..FrameParams::default()
        };
        render_rgba(&gpu, &mut r, &frame).expect("render")
    };
    // How far a column of the rolled frame sits below the same column level: the shift
    // that best lines them up.
    let lum = |img: &[u8], x: u32, y: i32| {
        let i = ((y as u32 * size.0 + x) * 4) as usize;
        img[i] as i32 + img[i + 1] as i32 + img[i + 2] as i32
    };
    let shift = |a: &[u8], b: &[u8], x: u32| {
        (-16..=16)
            .min_by_key(|&d| {
                (95..165)
                    .map(|y| (lum(a, x, y) - lum(b, x, y + d)).abs())
                    .sum::<i32>()
            })
            .unwrap()
    };
    let flat = shot(0.0);
    assert_eq!(shift(&flat, &flat, 30), 0);
    let rolled = shot(0.03);
    let (l, r) = (shift(&flat, &rolled, 50), shift(&flat, &rolled, 270));
    assert!((l - r).abs() >= 4, "tilted: left {l}, right {r}");
    // The corners still show the scene, not black.
    for (x, y) in [(0, 0), (319, 0), (0, 239), (319, 239)] {
        let i = ((y * size.0 + x) * 4) as usize;
        let s: u32 = rolled[i..i + 3].iter().map(|&c| c as u32).sum();
        assert!(s > 30, "corner {x},{y} black");
    }
}
