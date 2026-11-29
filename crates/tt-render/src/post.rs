//! Post (§10.2 pass 8): dual-filter (Kawase) bloom and the chromatic-aberration pulse.
//!
//! Bloom runs on a half-resolution chain of [`LEVELS`] textures. The first downsample applies
//! a soft threshold (only HDR values above [`PostParams::bloom_threshold`] glow — authored
//! colours stay crisp) with Karis-weighted taps to stop single bright pixels flickering.
//! Each further level halves again; the upsample walk then adds every level back onto the
//! one above it, so level 0 ends up holding the whole blurred pyramid. Tonemap samples it
//! bilinearly and adds `bloom × bloom_intensity` before tone mapping. Aberration is applied
//! in tonemap too (a radial red/blue split), so post costs no extra full-resolution pass.

use bytemuck::{Pod, Zeroable};

/// Bloom pyramid depth. Level 0 is ½ resolution, level `LEVELS - 1` is 1/32.
pub const LEVELS: usize = 5;

/// Post-processing knobs (presentation settings, not sim state).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PostParams {
    /// How much of the bloom pyramid is added back. `0` skips the bloom passes entirely.
    pub bloom_intensity: f32,
    /// Max-channel HDR value where glow starts.
    pub bloom_threshold: f32,
    /// Soft-knee width around the threshold (no hard cutoff ring).
    pub bloom_knee: f32,
    /// Multiplier on the explosion aberration pulse; `0` disables it (accessibility).
    pub aberration_scale: f32,
}

impl Default for PostParams {
    fn default() -> Self {
        PostParams {
            bloom_intensity: 0.22,
            bloom_threshold: 1.0,
            bloom_knee: 0.5,
            aberration_scale: 1.0,
        }
    }
}

impl PostParams {
    /// Everything off: what the scene looked like before this pass existed.
    pub const OFF: PostParams = PostParams {
        bloom_intensity: 0.0,
        bloom_threshold: 1.0,
        bloom_knee: 0.5,
        aberration_scale: 0.0,
    };
}

/// `post` vector in the frame globals: (intensity, threshold, knee, aberration px).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct PostGlobals(pub [f32; 4]);

/// Size of bloom level `i` for a `size` target.
pub(crate) fn level_size(size: (u32, u32), i: usize) -> (u32, u32) {
    let d = 2u32 << i;
    ((size.0 / d).max(1), (size.1 / d).max(1))
}

pub(crate) struct BloomLevel {
    pub view: wgpu::TextureView,
    /// Samples this level (for the next down, or the up into the level above).
    pub bind: wgpu::BindGroup,
}

/// Size-dependent bloom textures (rebuilt on resize).
pub(crate) struct BloomTargets {
    pub levels: Vec<BloomLevel>,
    /// Samples the full-resolution HDR scene (prefilter input).
    pub hdr_bind: wgpu::BindGroup,
}

/// Size-independent bloom pipelines.
pub(crate) struct Bloom {
    pub layout: wgpu::BindGroupLayout,
    pub sampler: wgpu::Sampler,
    prefilter: wgpu::RenderPipeline,
    down: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
}

impl Bloom {
    pub(crate) fn new(
        device: &wgpu::Device,
        globals_layout: &wgpu::BindGroupLayout,
        common: &str,
        format: wgpu::TextureFormat,
    ) -> Bloom {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom input"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("bloom"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bloom"),
            source: wgpu::ShaderSource::Wgsl(
                [common, include_str!("../shaders/bloom.wgsl")]
                    .concat()
                    .into(),
            ),
        });
        let layouts = [Some(globals_layout), Some(&layout)];
        let mk = |label, fs, blend| {
            crate::frame::pipeline(
                device,
                label,
                &module,
                "vs_fullscreen",
                fs,
                &layouts,
                format,
                blend,
            )
        };
        let additive = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent::REPLACE,
        };
        Bloom {
            prefilter: mk("bloom prefilter", "fs_prefilter", None),
            down: mk("bloom down", "fs_down", None),
            up: mk("bloom up", "fs_up", Some(additive)),
            layout,
            sampler,
        }
    }

    fn bind(&self, device: &wgpu::Device, view: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bloom input"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }

    pub(crate) fn targets(
        &self,
        device: &wgpu::Device,
        hdr_view: &wgpu::TextureView,
        size: (u32, u32),
        format: wgpu::TextureFormat,
    ) -> BloomTargets {
        let levels = (0..LEVELS)
            .map(|i| {
                let (w, h) = level_size(size, i);
                let tex = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("bloom level"),
                    size: wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let view = tex.create_view(&Default::default());
                let bind = self.bind(device, &view);
                BloomLevel { view, bind }
            })
            .collect();
        BloomTargets {
            levels,
            hdr_bind: self.bind(device, hdr_view),
        }
    }

    /// Record the down and up walks. `timestamps` (if any) bracket the whole chain: the
    /// first pass writes the begin stamp and the last the end stamp.
    pub(crate) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        globals: &wgpu::BindGroup,
        t: &BloomTargets,
        timestamps: Option<(&wgpu::QuerySet, u32, u32)>,
    ) {
        let last_pass = 2 * LEVELS - 2;
        let mut n = 0usize;
        let mut run = |encoder: &mut wgpu::CommandEncoder,
                       target: &wgpu::TextureView,
                       load: wgpu::LoadOp<wgpu::Color>,
                       pipe: &wgpu::RenderPipeline,
                       input: &wgpu::BindGroup| {
            let ts = timestamps.map(|(q, b, e)| wgpu::RenderPassTimestampWrites {
                query_set: q,
                beginning_of_pass_write_index: (n == 0).then_some(b),
                end_of_pass_write_index: (n == last_pass).then_some(e),
            });
            let ts = ts.filter(|w| {
                w.beginning_of_pass_write_index.is_some() || w.end_of_pass_write_index.is_some()
            });
            n += 1;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("post: bloom"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, globals, &[]);
            pass.set_bind_group(1, input, &[]);
            pass.draw(0..3, 0..1);
        };
        let clear = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
        run(
            encoder,
            &t.levels[0].view,
            clear,
            &self.prefilter,
            &t.hdr_bind,
        );
        for i in 1..LEVELS {
            run(
                encoder,
                &t.levels[i].view,
                clear,
                &self.down,
                &t.levels[i - 1].bind,
            );
        }
        for i in (1..LEVELS).rev() {
            run(
                encoder,
                &t.levels[i - 1].view,
                wgpu::LoadOp::Load,
                &self.up,
                &t.levels[i].bind,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_sizes_halve_and_never_reach_zero() {
        assert_eq!(level_size((1920, 1080), 0), (960, 540));
        assert_eq!(level_size((1920, 1080), 4), (60, 33));
        assert_eq!(level_size((3, 1), LEVELS - 1), (1, 1));
    }
}
