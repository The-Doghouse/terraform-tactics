//! Sprite atlases on the GPU: `tt_proto::atlas::Atlas` metadata + its PNG (CLAUDE.md §21).
//!
//! The placeholder atlases come from `cargo xtask assets` (`assets/generated/`, gitignored).
//! If the files are missing, [`GpuAtlas::fallback`] provides a 1-region white atlas so the game
//! still renders (every sprite becomes a tinted box) instead of failing.

use crate::gpu::Gpu;
use std::collections::BTreeMap;
use std::path::Path;
use tt_proto::atlas::{Atlas, AtlasRegion, ATLAS_FORMAT};

/// Atlas loading failure.
#[derive(Debug, thiserror::Error)]
pub enum AtlasError {
    /// File system.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// Metadata RON.
    #[error("metadata: {0}")]
    Ron(#[from] ron::error::SpannedError),
    /// PNG decode.
    #[error("png: {0}")]
    Png(#[from] png::DecodingError),
    /// Unsupported content.
    #[error("{0}")]
    Invalid(String),
}

/// UV rectangle and pivot of one region, ready for instancing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteRegion {
    /// `(u0, v0, u1, v1)`.
    pub uv: [f32; 4],
    /// Size in world px: texels over the region's scale (#438).
    pub size: [f32; 2],
    /// Pivot as a fraction of the size, `(0, 0)` = top-left.
    pub pivot: [f32; 2],
}

/// Mip levels of a sprite atlas (#438): enough to shrink art drawn at 3 texels per world
/// px down to a zoomed-out view, few enough that the packer's 2-px extrusion still keeps
/// neighbours from bleeding in.
pub const MIP_LEVELS: u32 = 3;

/// The atlas and its mip levels, each half the last: `(width, height, RGBA8)`. Averaged in
/// linear light with premultiplied alpha, so edges don't darken.
pub fn mip_chain(rgba: &[u8], width: u32, height: u32) -> Vec<(u32, u32, Vec<u8>)> {
    let to_lin: Vec<f32> = (0..256)
        .map(|v| {
            let c = v as f32 / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        })
        .collect();
    let to_srgb = |l: f32| {
        let c = if l <= 0.003_130_8 {
            l * 12.92
        } else {
            1.055 * l.powf(1.0 / 2.4) - 0.055
        };
        (c.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    let mut base = rgba.to_vec();
    bleed_edges(&mut base, width, height, EDGE_BLEED_PX);
    let mut out = vec![(width, height, base)];
    while out.len() < MIP_LEVELS as usize {
        let (w, h, src) = out
            .last()
            .map(|(w, h, p)| (*w, *h, p.as_slice()))
            .unwrap_or_default();
        if w < 2 || h < 2 {
            break;
        }
        let (nw, nh) = (w / 2, h / 2);
        let mut px = vec![0u8; (nw * nh * 4) as usize];
        for y in 0..nh {
            for x in 0..nw {
                let (mut sum, mut a) = ([0.0f32; 3], 0.0f32);
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let i = (((y * 2 + dy) * w + x * 2 + dx) * 4) as usize;
                    let pa = src[i + 3] as f32 / 255.0;
                    for k in 0..3 {
                        sum[k] += to_lin[src[i + k] as usize] * pa;
                    }
                    a += pa;
                }
                let o = ((y * nw + x) * 4) as usize;
                if a > 0.0 {
                    for k in 0..3 {
                        px[o + k] = to_srgb(sum[k] / a);
                    }
                } else {
                    // Clear: keep the bled colour around it (#652), not black.
                    for k in 0..3 {
                        let mut l = 0.0;
                        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                            let i = (((y * 2 + dy) * w + x * 2 + dx) * 4) as usize;
                            l += to_lin[src[i + k] as usize];
                        }
                        px[o + k] = to_srgb(l / 4.0);
                    }
                }
                px[o + 3] = (a / 4.0 * 255.0).round() as u8;
            }
        }
        out.push((nw, nh, px));
    }
    out
}

/// How far [`bleed_edges`] spreads colour into clear texels: the packer's extrusion (2 px)
/// and then some, since a bleed never crosses into a neighbour's opaque texels.
pub const EDGE_BLEED_PX: u32 = 4;

/// Give clear texels the colour of the art beside them (#652), alpha left at 0, `passes`
/// texels out. Filtering samples them at a sprite's edge; black ones would darken every
/// outline into a fringe.
pub fn bleed_edges(rgba: &mut [u8], width: u32, height: u32, passes: u32) {
    let (w, h) = (width as usize, height as usize);
    // Which texels have a colour of their own (or a bled one): opaque to start.
    let mut has: Vec<bool> = rgba.as_chunks::<4>().0.iter().map(|p| p[3] > 0).collect();
    let mut next = has.clone();
    for _ in 0..passes {
        let mut changed = false;
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if has[i] {
                    continue;
                }
                let (mut sum, mut n) = ([0u32; 3], 0u32);
                for (dx, dy) in [
                    (-1i32, 0i32),
                    (1, 0),
                    (0, -1),
                    (0, 1),
                    (-1, -1),
                    (1, -1),
                    (-1, 1),
                    (1, 1),
                ] {
                    let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                    if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                        continue;
                    }
                    let j = ny as usize * w + nx as usize;
                    if has[j] {
                        for k in 0..3 {
                            sum[k] += u32::from(rgba[j * 4 + k]);
                        }
                        n += 1;
                    }
                }
                if n > 0 {
                    for k in 0..3 {
                        rgba[i * 4 + k] = sum[k].checked_div(n).unwrap_or(0) as u8;
                    }
                    next[i] = true;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
        has.copy_from_slice(&next);
    }
}

/// Reads a named asset file (`sprites.ron`, `sprites.png`, …) into memory.
pub type FileReader<'a> = dyn FnMut(&str) -> std::io::Result<Vec<u8>> + 'a;

/// A [`FileReader`] over a directory.
pub fn dir_reader(dir: &Path) -> impl FnMut(&str) -> std::io::Result<Vec<u8>> + '_ {
    move |name| std::fs::read(dir.join(name))
}

/// Read and decode `<stem>.ron` and its PNG into metadata plus straight RGBA8.
pub fn decode(stem: &str, read: &mut FileReader<'_>) -> Result<(Atlas, Vec<u8>), AtlasError> {
    let text = read(&format!("{stem}.ron"))?;
    let text =
        std::str::from_utf8(&text).map_err(|e| AtlasError::Invalid(format!("{stem}.ron: {e}")))?;
    let meta: Atlas = ron::from_str(text)?;
    if meta.format != ATLAS_FORMAT {
        return Err(AtlasError::Invalid(format!(
            "atlas format {} (expected {ATLAS_FORMAT})",
            meta.format
        )));
    }
    meta.validate().map_err(AtlasError::Invalid)?;
    let png_bytes = read(&meta.image)?;
    let decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    let mut reader = decoder.read_info()?;
    let mut buf = vec![0; reader.output_buffer_size().unwrap_or(0)];
    let info = reader.next_frame(&mut buf)?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return Err(AtlasError::Invalid("atlas PNG must be 8-bit RGBA".into()));
    }
    if (info.width, info.height) != (meta.width, meta.height) {
        return Err(AtlasError::Invalid("PNG size differs from metadata".into()));
    }
    buf.truncate(info.buffer_size());
    Ok((meta, buf))
}

/// A texture atlas uploaded to the GPU.
pub struct GpuAtlas {
    /// Sampled view (sRGB, so shaders read linear colour).
    pub view: wgpu::TextureView,
    regions: BTreeMap<String, SpriteRegion>,
    animations: BTreeMap<String, (Vec<String>, f32, bool)>,
    fallback: SpriteRegion,
}

fn region_uv(r: &AtlasRegion, w: u32, h: u32) -> SpriteRegion {
    let (w, h, s) = (w as f32, h as f32, r.scale.max(1) as f32);
    SpriteRegion {
        uv: [
            r.x as f32 / w,
            r.y as f32 / h,
            (r.x + r.w) as f32 / w,
            (r.y + r.h) as f32 / h,
        ],
        size: [r.w as f32 / s, r.h as f32 / s],
        pivot: [
            r.pivot[0] as f32 / r.w as f32,
            r.pivot[1] as f32 / r.h as f32,
        ],
    }
}

impl GpuAtlas {
    /// Load `<dir>/<stem>.ron` and the PNG it names.
    pub fn load(gpu: &Gpu, dir: &Path, stem: &str) -> Result<GpuAtlas, AtlasError> {
        Self::load_with(gpu, stem, &mut dir_reader(dir))
    }

    /// Load `<stem>.ron` and the PNG it names through `read`, which returns a file's bytes by
    /// name: [`dir_reader`] on native, an embedded table in the browser (#369).
    pub fn load_with(
        gpu: &Gpu,
        stem: &str,
        read: &mut FileReader<'_>,
    ) -> Result<GpuAtlas, AtlasError> {
        let (meta, rgba) = decode(stem, read)?;
        Ok(Self::from_rgba(gpu, &meta, &rgba))
    }

    /// Build from decoded RGBA8 (straight alpha, sRGB) and metadata. The texture carries
    /// [`MIP_LEVELS`] mip levels (#438), so high-resolution art shrinks without aliasing.
    pub fn from_rgba(gpu: &Gpu, meta: &Atlas, rgba: &[u8]) -> GpuAtlas {
        let levels = mip_chain(rgba, meta.width, meta.height);
        let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sprite atlas"),
            size: wgpu::Extent3d {
                width: meta.width,
                height: meta.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (level, (w, h, px)) in levels.iter().enumerate() {
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: level as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                px,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: Some(*h),
                },
                wgpu::Extent3d {
                    width: *w,
                    height: *h,
                    depth_or_array_layers: 1,
                },
            );
        }
        let regions = meta
            .regions
            .iter()
            .map(|(k, r)| (k.clone(), region_uv(r, meta.width, meta.height)))
            .collect();
        let animations = meta
            .animations
            .iter()
            .map(|(k, a)| {
                (
                    k.clone(),
                    (a.frames.clone(), a.frame_ms as f32 / 1000.0, a.looping),
                )
            })
            .collect();
        GpuAtlas {
            view: tex.create_view(&Default::default()),
            regions,
            animations,
            fallback: SpriteRegion {
                uv: [0.0, 0.0, 1.0 / meta.width as f32, 1.0 / meta.height as f32],
                size: [12.0, 12.0],
                pivot: [0.5, 0.5],
            },
        }
    }

    /// A 4×4 white atlas with no regions: every lookup returns a tintable box.
    pub fn fallback(gpu: &Gpu) -> GpuAtlas {
        let meta = Atlas {
            format: ATLAS_FORMAT,
            image: String::new(),
            width: 4,
            height: 4,
            regions: BTreeMap::new(),
            animations: BTreeMap::new(),
        };
        Self::from_rgba(gpu, &meta, &[255u8; 4 * 4 * 4])
    }

    /// Region by name, or a small white box if missing.
    pub fn region(&self, name: &str) -> SpriteRegion {
        self.regions.get(name).copied().unwrap_or(self.fallback)
    }

    /// `true` if the region exists (i.e. real art is loaded).
    pub fn has(&self, name: &str) -> bool {
        self.regions.contains_key(name)
    }

    /// How long non-looping animation `name` plays, s, if there is one.
    pub fn duration(&self, name: &str) -> Option<f32> {
        self.animations
            .get(name)
            .map(|(frames, dt, _)| frames.len() as f32 * dt)
    }

    /// Frame of animation `name` at `t` seconds, or `fallback` if there is no such animation.
    pub fn frame(&self, name: &str, t: f32, fallback: &str) -> SpriteRegion {
        match self.animations.get(name) {
            Some((frames, dt, looping)) if !frames.is_empty() && *dt > 0.0 => {
                let n = frames.len();
                let i = (t.max(0.0) / dt) as usize;
                let i = if *looping { i % n } else { i.min(n - 1) };
                self.region(&frames[i])
            }
            _ => self.region(fallback),
        }
    }
}
