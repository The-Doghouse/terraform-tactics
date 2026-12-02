//! Screen-space HUD batcher (CLAUDE.md §11.1): rectangles, sprite icons and SDF text, drawn in
//! the UI pass after tonemapping (so screen shake and exposure never touch it) with **one**
//! draw call.
//!
//! [`HudBatch`] is plain data that the UI fills each frame. Layout lives in `tt-ui`; this module
//! only knows how to draw. Text uses the SDF font atlas from `cargo xtask assets`
//! (`font.{png,ron}`, proportional Roboto Medium, #410). Sizes are cap heights in screen px.

use crate::atlas::{AtlasError, GpuAtlas};
use crate::gpu::Gpu;
use bytemuck::{Pod, Zeroable};
use glam::Vec2;
use std::path::Path;

/// sRGB colour with straight alpha.
pub type Rgba = [f32; 4];

/// One HUD element.
#[derive(Clone, Debug, PartialEq)]
pub enum HudItem {
    /// Solid rectangle.
    Rect {
        /// Top-left, px.
        min: Vec2,
        /// Size, px.
        size: Vec2,
        /// Colour.
        color: Rgba,
    },
    /// A skinned background panel (#333): a rounded rectangle with a bevel highlight and a
    /// thin dark outline, drawn per graphics style (flat drops the bevel and outline; pixel8
    /// gets hard, stepped corners from its HUD grid).
    Panel {
        /// Top-left, px.
        min: Vec2,
        /// Size, px.
        size: Vec2,
        /// Fill colour.
        color: Rgba,
    },
    /// A sprite-atlas region, centred.
    Icon {
        /// Region name (e.g. `"glyph/3"` for team glyph 3, `"hud/arrow"`).
        region: String,
        /// Centre, px.
        center: Vec2,
        /// Size, px.
        size: Vec2,
        /// Mirror horizontally.
        flip: bool,
        /// Tint.
        color: Rgba,
    },
    /// A line of text.
    Text {
        /// The text (printable ASCII; anything else draws as `?`).
        text: String,
        /// Top-left of the first glyph's cap box, px.
        pos: Vec2,
        /// Cap height, px.
        size: f32,
        /// Fill colour.
        color: Rgba,
        /// Dark outline (legibility over any background, §1.6).
        outline: bool,
    },
}

/// Corner radius of a panel of `size`, px: 6 px, but never more than a third of its
/// shorter side.
pub fn panel_radius(size: Vec2) -> f32 {
    6.0f32.min(size.x.min(size.y) / 3.0).max(0.0)
}

/// Everything the HUD draws this frame, in order (later items on top).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HudBatch {
    /// Items, back to front.
    pub items: Vec<HudItem>,
}

/// The font's metrics for `ch` (`?` for anything outside printable ASCII): `(advance, left,
/// top, width, height)` in cap heights (#410).
pub fn glyph_metrics(ch: char) -> [f32; 5] {
    let code = if (' '..='~').contains(&ch) { ch } else { '?' };
    crate::font_metrics::GLYPHS[code as usize - 32]
}

/// The code of the atlas glyph drawn for `ch`.
fn glyph_code(ch: char) -> u32 {
    if (' '..='~').contains(&ch) {
        ch as u32
    } else {
        '?' as u32
    }
}

impl HudBatch {
    /// Width of `text` at cap height `size`: the sum of its glyphs' advances (the font is
    /// proportional, #410).
    pub fn text_width(text: &str, size: f32) -> f32 {
        text.chars().map(|c| glyph_metrics(c)[0]).sum::<f32>() * size
    }

    /// Solid rectangle.
    pub fn rect(&mut self, min: Vec2, size: Vec2, color: Rgba) {
        self.items.push(HudItem::Rect { min, size, color });
    }

    /// Skinned background panel (#333).
    pub fn panel(&mut self, min: Vec2, size: Vec2, color: Rgba) {
        self.items.push(HudItem::Panel { min, size, color });
    }

    /// Sprite icon centred at `center`.
    pub fn icon(&mut self, region: &str, center: Vec2, size: Vec2, flip: bool, color: Rgba) {
        self.items.push(HudItem::Icon {
            region: region.to_string(),
            center,
            size,
            flip,
            color,
        });
    }

    /// Text with its top-left at `pos`.
    pub fn text(&mut self, text: &str, pos: Vec2, size: f32, color: Rgba) {
        self.items.push(HudItem::Text {
            text: text.to_string(),
            pos,
            size,
            color,
            outline: true,
        });
    }

    /// Text centred horizontally on `center_x`.
    pub fn text_centered(&mut self, text: &str, center_x: f32, top: f32, size: f32, color: Rgba) {
        let w = Self::text_width(text, size);
        self.text(text, Vec2::new(center_x - w / 2.0, top), size, color);
    }

    /// Remove everything.
    pub fn clear(&mut self) {
        self.items.clear();
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct Quad {
    pos: [f32; 2],
    size: [f32; 2],
    uv: [f32; 4],
    color: [f32; 4],
    mode: [f32; 4],
}

/// GPU side of the HUD.
pub struct HudGpu {
    sprites: GpuAtlas,
    font: GpuAtlas,
    layout: wgpu::BindGroupLayout,
    bind: wgpu::BindGroup,
    sampler: wgpu::Sampler,
    pipeline: wgpu::RenderPipeline,
    buffer: Option<(wgpu::Buffer, u32)>,
    count: u32,
    staged: Vec<Quad>,
}

fn make_bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    s: &GpuAtlas,
    f: &GpuAtlas,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("hud"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&s.view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&f.view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

impl HudGpu {
    pub(crate) fn new(
        gpu: &Gpu,
        globals_layout: &wgpu::BindGroupLayout,
        common: &str,
        format: wgpu::TextureFormat,
    ) -> HudGpu {
        let device = &gpu.device;
        let tex = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hud"),
            entries: &[
                tex(0),
                tex(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("hud"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let (sprites, font) = (GpuAtlas::fallback(gpu), GpuAtlas::fallback(gpu));
        let bind = make_bind(device, &layout, &sprites, &font, &sampler);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("hud"),
            source: wgpu::ShaderSource::Wgsl(
                [common, include_str!("../shaders/hud.wgsl")]
                    .concat()
                    .into(),
            ),
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("hud"),
            bind_group_layouts: &[Some(globals_layout), Some(&layout)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("hud"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_hud"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Quad>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attrs,
                })],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_hud"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        HudGpu {
            sprites,
            font,
            layout,
            bind,
            sampler,
            pipeline,
            buffer: None,
            count: 0,
            staged: Vec::new(),
        }
    }

    /// Load `<dir>/sprites.*` and `<dir>/font.*`.
    pub fn load(&mut self, gpu: &Gpu, dir: &Path) -> Result<(), AtlasError> {
        self.load_with(gpu, &mut crate::atlas::dir_reader(dir))
    }

    /// Load `sprites.*` and `font.*` through a [`crate::atlas::FileReader`].
    pub fn load_with(
        &mut self,
        gpu: &Gpu,
        read: &mut crate::atlas::FileReader<'_>,
    ) -> Result<(), AtlasError> {
        let sprites = GpuAtlas::load_with(gpu, "sprites", read)?;
        let font = GpuAtlas::load_with(gpu, "font", read)?;
        self.bind = make_bind(&gpu.device, &self.layout, &sprites, &font, &self.sampler);
        self.sprites = sprites;
        self.font = font;
        Ok(())
    }

    /// Resolve the batch into quads (CPU).
    pub fn prepare(&mut self, batch: &HudBatch) {
        self.staged.clear();
        let white = {
            let r = self.sprites.region("hud/white");
            let (cu, cv) = ((r.uv[0] + r.uv[2]) / 2.0, (r.uv[1] + r.uv[3]) / 2.0);
            [cu, cv, cu, cv]
        };
        for item in &batch.items {
            match item {
                HudItem::Rect { min, size, color } => self.staged.push(Quad {
                    pos: min.to_array(),
                    size: size.to_array(),
                    uv: white,
                    color: *color,
                    mode: [0.0; 4],
                }),
                // Local px in `uv`; the shader rounds the corners (mode 2).
                HudItem::Panel { min, size, color } => self.staged.push(Quad {
                    pos: min.to_array(),
                    size: size.to_array(),
                    uv: [0.0, 0.0, size.x, size.y],
                    color: *color,
                    mode: [2.0, panel_radius(*size), size.x, size.y],
                }),
                HudItem::Icon {
                    region,
                    center,
                    size,
                    flip,
                    color,
                } => {
                    let r = self.sprites.region(region);
                    self.staged.push(Quad {
                        pos: (*center - *size / 2.0).to_array(),
                        size: size.to_array(),
                        uv: r.uv,
                        color: *color,
                        mode: [0.0, 0.0, *flip as u8 as f32, 0.0],
                    });
                }
                HudItem::Text {
                    text,
                    pos,
                    size,
                    color,
                    outline,
                } => {
                    // Each glyph's cell sits at its own offset from the pen (#410).
                    let mut x = pos.x;
                    for ch in text.chars() {
                        let [advance, left, top, w, h] = glyph_metrics(ch);
                        if w > 0.0 {
                            let r = self.font.region(&format!("glyph/{}", glyph_code(ch)));
                            self.staged.push(Quad {
                                pos: [x + left * size, pos.y + top * size],
                                size: [w * size, h * size],
                                uv: r.uv,
                                color: *color,
                                mode: [1.0, if *outline { 0.18 } else { 0.0 }, 0.0, 0.0],
                            });
                        }
                        x += advance * size;
                    }
                }
            }
        }
    }

    pub(crate) fn upload(&mut self, gpu: &Gpu) {
        self.count = self.staged.len() as u32;
        if self.staged.is_empty() {
            return;
        }
        let need = self.count;
        if !self.buffer.as_ref().is_some_and(|(_, cap)| *cap >= need) {
            let cap = need.next_power_of_two().max(256);
            let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("hud quads"),
                size: (cap as usize * size_of::<Quad>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.buffer = Some((buf, cap));
        }
        if let Some((buf, _)) = &self.buffer {
            gpu.queue
                .write_buffer(buf, 0, bytemuck::cast_slice(&self.staged));
        }
    }

    pub(crate) fn has_quads(&self) -> bool {
        self.count > 0
    }

    pub(crate) fn draw<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        globals: &'a wgpu::BindGroup,
    ) {
        if let Some((buf, _)) = &self.buffer {
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, globals, &[]);
            pass.set_bind_group(1, &self.bind, &[]);
            pass.set_vertex_buffer(0, buf.slice(..));
            pass.draw(0..6, 0..self.count);
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn panels_are_rounded_but_never_rounder_than_they_are_small() {
        // #333.
        assert_eq!(panel_radius(Vec2::new(400.0, 60.0)), 6.0);
        assert_eq!(panel_radius(Vec2::new(40.0, 12.0)), 4.0);
        assert_eq!(panel_radius(Vec2::ZERO), 0.0);
        let mut b = HudBatch::default();
        b.panel(
            Vec2::new(1.0, 2.0),
            Vec2::new(3.0, 4.0),
            [0.0, 0.0, 0.0, 0.5],
        );
        assert!(matches!(b.items[0], HudItem::Panel { .. }));
    }
    use super::*;

    #[test]
    fn text_width_is_proportional() {
        assert_eq!(HudBatch::text_width("", 14.0), 0.0);
        let (i, m) = (
            HudBatch::text_width("iiii", 14.0),
            HudBatch::text_width("MMMM", 14.0),
        );
        assert!(i < 0.5 * m, "{i} vs {m}");
        let ab = HudBatch::text_width("AB", 14.0);
        let sum = HudBatch::text_width("A", 14.0) + HudBatch::text_width("B", 14.0);
        assert!((ab - sum).abs() < 1e-4);
        // Characters outside ASCII take the width of '?'.
        assert_eq!(
            HudBatch::text_width("é", 14.0),
            HudBatch::text_width("?", 14.0)
        );
    }

    #[test]
    fn quad_layout_matches_wgsl() {
        assert_eq!(size_of::<Quad>(), 64);
    }
}
