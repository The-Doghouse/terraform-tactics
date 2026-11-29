//! Render a frame headlessly and save it: `cargo run -p tt-render --example screenshot --release`
//! Writes `target/screenshots/bootstrap.png` and prints per-pass GPU timings.

use tt_render::capture::{render_png, CAPTURE_FORMAT};
use tt_render::{FrameParams, Gpu, Renderer};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let gpu = Gpu::new_headless()?;
    println!(
        "adapter: {}  (timestamps: {})",
        gpu.describe(),
        gpu.timestamps
    );
    let size = (1920, 1080);
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, size);
    let frame = FrameParams::default();
    // Warm up so timing readbacks have landed.
    let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: CAPTURE_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = tex.create_view(&Default::default());
    let t0 = std::time::Instant::now();
    for _ in 0..240 {
        r.render(&gpu, &view, &frame);
    }
    let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    println!(
        "cpu: {:.3} ms/frame (240 frames incl. submit)",
        t0.elapsed().as_secs_f64() * 1000.0 / 240.0
    );
    r.render(&gpu, &view, &frame);
    for t in r.timings() {
        println!("gpu pass {:<12} {:.4} ms", t.name, t.ms);
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/screenshots/bootstrap.png");
    render_png(&gpu, &mut r, &frame, &path)?;
    println!("wrote {}", path.display());
    Ok(())
}
