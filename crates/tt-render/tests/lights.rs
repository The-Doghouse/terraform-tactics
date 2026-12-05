//! #162: blast light brightens the foreground (terrain, sprites), not the sky behind it.

use glam::Vec2;
use tt_proto::{Fx, SimEvent, Vec2Fx};
use tt_render::camera::Camera;
use tt_render::capture::{render_rgba, CAPTURE_FORMAT};
use tt_render::post::PostParams;
use tt_render::terrain::TerrainPalette;
use tt_render::{FrameParams, Gpu, Renderer};
use tt_terrain::{materials as m, MaterialTable, Terrain};

#[test]
fn explosion_light_skips_the_sky_and_lights_the_ground() {
    let Ok(gpu) = Gpu::new_headless() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let size = (320u32, 240u32);
    // Ground below y = 128 on a 256 x 256 map; the blast sits on the surface.
    let mut t = Terrain::new(256, 256, &MaterialTable::standard());
    for x in 0..256 {
        for y in 128..256 {
            t.set(x, y, m::SOIL);
        }
    }
    t.finish_tick();
    let frame = FrameParams {
        camera: Camera::new(Vec2::new(128.0, 128.0), 1.0, Vec2::new(320.0, 240.0)),
        time: 0.05,
        post: PostParams::OFF,
        ..FrameParams::default()
    };
    let shot = |lit: bool| {
        let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, size);
        r.set_terrain(&gpu, &t, &TerrainPalette::grassland());
        if lit {
            r.lighting().on_events(
                &[SimEvent::Explosion {
                    pos: Vec2Fx::from_ints(128, 128),
                    radius: Fx::from_int(30),
                    shake: Fx::from_int(0),
                    weapon: None,
                }],
                0.0,
            );
        }
        render_rgba(&gpu, &mut r, &frame).expect("render")
    };
    let (dark, lit) = (shot(false), shot(true));
    let px = |img: &[u8], x: u32, y: u32| {
        let i = ((y * size.0 + x) * 4) as usize;
        [img[i] as i32, img[i + 1] as i32, img[i + 2] as i32]
    };
    let sum = |p: [i32; 3]| p[0] + p[1] + p[2];
    // Sky 40 px above the blast: unchanged.
    let (sky0, sky1) = (px(&dark, 160, 80), px(&lit, 160, 80));
    for c in 0..3 {
        assert!(
            (sky0[c] - sky1[c]).abs() <= 2,
            "sky lit: {sky0:?} -> {sky1:?}"
        );
    }
    // Ground 20 px below it: brighter.
    let (g0, g1) = (px(&dark, 160, 140), px(&lit, 160, 140));
    assert!(sum(g1) > sum(g0) + 20, "ground not lit: {g0:?} -> {g1:?}");
}
