//! Headless rendering to PNG (visual checks without a window; snapshot tests later).

use crate::frame::{FrameParams, Renderer};
use crate::gpu::Gpu;
use std::path::Path;

/// Format used for captures (what a typical sRGB swapchain looks like).
pub const CAPTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// Capture errors.
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    /// Renderer was built for a different output format.
    #[error("renderer output format must be {CAPTURE_FORMAT:?}")]
    Format,
    /// Readback failed.
    #[error("buffer map failed")]
    Map,
    /// File I/O.
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    /// PNG encoding.
    #[error("png: {0}")]
    Png(#[from] png::EncodingError),
}

/// Render one frame offscreen and return tightly packed RGBA8 (sRGB) rows.
pub fn render_rgba(
    gpu: &Gpu,
    renderer: &mut Renderer,
    frame: &FrameParams,
) -> Result<Vec<u8>, CaptureError> {
    if renderer.output_format() != CAPTURE_FORMAT {
        return Err(CaptureError::Format);
    }
    let (w, h) = renderer.size();
    let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("capture"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: CAPTURE_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    renderer.render(gpu, &tex.create_view(&Default::default()), frame);

    let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("capture readback"),
        size: (row * h) as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = gpu.device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buf.map_async(wgpu::MapMode::Read, .., move |r| {
        let _ = tx.send(r.is_ok());
    });
    let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    if !rx.recv().unwrap_or(false) {
        return Err(CaptureError::Map);
    }
    let view = buf.get_mapped_range(..).map_err(|_| CaptureError::Map)?;
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h as usize {
        let start = y * row as usize;
        out.extend_from_slice(&view[start..start + w as usize * 4]);
    }
    Ok(out)
}

/// Render one frame offscreen and write it as a PNG.
pub fn render_png(
    gpu: &Gpu,
    renderer: &mut Renderer,
    frame: &FrameParams,
    path: &Path,
) -> Result<(), CaptureError> {
    let rgba = render_rgba(gpu, renderer, frame)?;
    let (w, h) = renderer.size();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    enc.write_header()?.write_image_data(&rgba)?;
    Ok(())
}
