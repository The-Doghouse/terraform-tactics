//! The frame graph (§10.2): fixed pass order over an HDR scene target.

use crate::background::BackgroundTheme;
use crate::camera::Camera;
use crate::gpu::Gpu;
use crate::hud::HudGpu;
use crate::lighting::{LightGpuPass, LightState};
use crate::post::{Bloom, BloomTargets, PostParams};
use crate::scene::SceneGpu;
use crate::terrain::{SyncStats, TerrainPalette, TerrainRenderer};
use crate::timing::{GpuTimer, PassTiming};
use crate::uniforms::UniformRing;
use bytemuck::{Pod, Zeroable};
use tt_terrain::Terrain;

/// How much the renderer spends per frame (#587). Presentation only, like the style; the
/// app picks one by measured frame time (`settings.ron` `graphics.quality`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Quality {
    /// Everything: the terrain's relief evaluated per pixel at full resolution.
    #[default]
    High,
    /// The relief read from a baked texture (a touch softer up close).
    Medium,
    /// As medium, with the scene drawn at [`Quality::LOW_SCALE`] of the window and scaled up
    /// (the HUD stays sharp).
    Low,
}

impl Quality {
    /// The scene's resolution at [`Quality::Low`], as a fraction of the window's.
    pub const LOW_SCALE: f32 = 0.75;

    /// Every tier, best first.
    pub const ALL: [Quality; 3] = [Quality::High, Quality::Medium, Quality::Low];

    /// The next tier down, if any.
    pub fn lower(self) -> Option<Quality> {
        match self {
            Quality::High => Some(Quality::Medium),
            Quality::Medium => Some(Quality::Low),
            Quality::Low => None,
        }
    }
}

/// The background column table's format (#587): surface, slope, occluder line. Full floats
/// where the GPU can render to them; else half floats (some GL drivers can't render to
/// `Rgba32Float`), a little coarser on very tall layers.
fn cols_format(gpu: &Gpu) -> wgpu::TextureFormat {
    let full = wgpu::TextureFormat::Rgba32Float;
    if gpu
        .adapter
        .get_texture_format_features(full)
        .allowed_usages
        .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
    {
        full
    } else {
        wgpu::TextureFormat::Rgba16Float
    }
}
/// Scene target format: linear HDR.
pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Passes in execution order (§10.2). Passes without work this frame are skipped entirely
/// (no empty render passes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PassId {
    /// Dirty terrain chunks, instance buffers, uniforms (CPU→GPU copies only).
    Upload,
    /// Sky gradient + parallax layers.
    Background,
    /// Terrain chunks: material + edge distance → theme atlas.
    Terrain,
    /// Water and lava surfaces.
    Water,
    /// Worms, vehicles, crates, projectiles.
    Entities,
    /// GPU particles.
    Particles,
    /// Additive point lights.
    Lighting,
    /// Bloom, chromatic aberration.
    Post,
    /// HDR → output.
    Tonemap,
    /// HUD and egui (sRGB, unaffected by shake).
    Ui,
}

impl PassId {
    /// Stable name (timings, GPU debug labels).
    pub const fn name(self) -> &'static str {
        match self {
            PassId::Upload => "upload",
            PassId::Background => "background",
            PassId::Terrain => "terrain",
            PassId::Water => "water",
            PassId::Entities => "entities",
            PassId::Particles => "particles",
            PassId::Lighting => "lighting",
            PassId::Post => "post",
            PassId::Tonemap => "tonemap",
            PassId::Ui => "ui",
        }
    }
}

/// Everything a frame needs from the app (presentation state only).
#[derive(Clone, Copy, Debug)]
pub struct FrameParams {
    /// View (shake already applied).
    pub camera: Camera,
    /// Seconds since start (animation).
    pub time: f32,
    /// Exposure multiplier before tonemapping.
    pub exposure: f32,
    /// Bloom and aberration settings.
    pub post: PostParams,
    /// Sea level (world y) for the water pass; `None` = no sea.
    pub water_level: Option<f32>,
    /// The shake's roll, radians (#590): tonemap turns the scene (never the HUD) and
    /// zooms in just enough to keep the corners covered.
    pub roll: f32,
}

impl Default for FrameParams {
    fn default() -> Self {
        FrameParams {
            camera: Camera::new(glam::Vec2::ZERO, 1.0, glam::Vec2::new(1920.0, 1080.0)),
            time: 0.0,
            exposure: 1.0,
            post: PostParams::default(),
            water_level: None,
            roll: 0.0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    viewport: [f32; 2],
    time: f32,
    exposure: f32,
    sky_top: [f32; 4],
    sky_bottom: [f32; 4],
    cam: [f32; 4],
    flags: [u32; 4],
    post: [f32; 4],
    /// The graphics style (§10.5): x = index, yzw = mono tint (linear).
    style: [f32; 4],
    /// Screen effects (#590): x = roll (radians), y = zoom-blur strength, zw = its centre
    /// (scene UV).
    fx: [f32; 4],
    /// Heat shimmer (#550): up to [`HEAT_DISCS`] discs, `(centre u, centre v, radius in v,
    /// strength)`; strength 0 is unused.
    heat: [[f32; 4]; HEAT_DISCS],
    /// The 8-bit style's palette, sRGB (#122); zeros in other styles.
    pixel8: [[f32; 4]; crate::pixel8::PALETTE_SIZE],
}

/// Heat-shimmer discs a frame (#550).
const HEAT_DISCS: usize = 8;

/// Aberration split at full pulse, in screen pixels at 1080p (scaled with the viewport).
const ABERRATION_PX: f32 = 6.0;

struct Targets {
    size: (u32, u32),
    hdr: wgpu::Texture,
    /// A copy of the scene before the water pass (what the water refracts).
    scene_copy: wgpu::Texture,
    water_bind: wgpu::BindGroup,
    hdr_view: wgpu::TextureView,
    /// The background pass's stencil (#587).
    stencil_view: wgpu::TextureView,
    tonemap_bind: wgpu::BindGroup,
    bloom: BloomTargets,
}

/// The renderer: owns pipelines, targets and per-frame resources.
pub struct Renderer {
    output_format: wgpu::TextureFormat,
    globals: wgpu::Buffer,
    globals_bind: wgpu::BindGroup,
    hdr_layout: wgpu::BindGroupLayout,
    sky: wgpu::RenderPipeline,
    layers: wgpu::RenderPipeline,
    /// The parallax layers' column table (#587): pipeline, layout, and the table itself
    /// (its width, view and bind group), made for the target's width.
    columns: wgpu::RenderPipeline,
    cols_layout: wgpu::BindGroupLayout,
    /// The column table's format ([`cols_format`]).
    cols_format: wgpu::TextureFormat,
    cols: Option<(u32, wgpu::TextureView, wgpu::BindGroup)>,
    bg_buffer: wgpu::Buffer,
    bg_bind: wgpu::BindGroup,
    bg_theme: BackgroundTheme,
    palette: TerrainPalette,
    bg_anchor: [f32; 2],
    bg_dirty: bool,
    tonemap: wgpu::RenderPipeline,
    terrain_layout: wgpu::BindGroupLayout,
    bake_layout: wgpu::BindGroupLayout,
    terrain_pipeline: wgpu::RenderPipeline,
    bake_pipeline: wgpu::RenderPipeline,
    /// Marks what the terrain covers, so the background skips it (#587).
    mask_pipeline: wgpu::RenderPipeline,
    /// Bakes the painted ground (#587).
    albedo_pipeline: wgpu::RenderPipeline,
    relief_pipeline: wgpu::RenderPipeline,
    terrain: Option<TerrainRenderer>,
    scene: SceneGpu,
    hud: HudGpu,
    lights: LightGpuPass,
    motes: crate::motes::MotesGpu,
    lighting: LightState,
    bloom: Bloom,
    water: WaterGpu,
    targets: Targets,
    /// Per-draw uniform ring for passes as they land.
    pub uniforms: UniformRing,
    timer: Option<GpuTimer>,
    /// The graphics style (§10.5, #121).
    style: crate::style::GraphicsStyle,
    quality: Quality,
    /// The window's size; the scene targets are this times the quality's scale.
    out_size: (u32, u32),
    /// The HUD's globals: the scene's, with the window's size (#587).
    hud_globals: wgpu::Buffer,
    hud_globals_bind: wgpu::BindGroup,
}

fn shader(device: &wgpu::Device, label: &str, src: &str) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(src.into()),
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn pipeline(
    device: &wgpu::Device,
    label: &str,
    module: &wgpu::ShaderModule,
    vs: &str,
    fs: &str,
    layouts: &[Option<&wgpu::BindGroupLayout>],
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    pipeline_ds(device, label, module, vs, fs, layouts, format, blend, None)
}

/// The background pass's stencil (#587): the terrain marks the pixels it will cover
/// opaquely, and the sky, parallax layers and far motes skip them.
pub(crate) const STENCIL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Stencil8;

/// Stencil state for the background pass: `mark` writes 1 where the fragment survives;
/// otherwise draw only where it is still 0.
pub(crate) fn stencil(mark: bool) -> wgpu::DepthStencilState {
    let face = if mark {
        wgpu::StencilFaceState {
            compare: wgpu::CompareFunction::Always,
            fail_op: wgpu::StencilOperation::Keep,
            depth_fail_op: wgpu::StencilOperation::Keep,
            pass_op: wgpu::StencilOperation::Replace,
        }
    } else {
        wgpu::StencilFaceState {
            compare: wgpu::CompareFunction::NotEqual,
            fail_op: wgpu::StencilOperation::Keep,
            depth_fail_op: wgpu::StencilOperation::Keep,
            pass_op: wgpu::StencilOperation::Keep,
        }
    };
    wgpu::DepthStencilState {
        format: STENCIL_FORMAT,
        depth_write_enabled: Some(false),
        depth_compare: Some(wgpu::CompareFunction::Always),
        stencil: wgpu::StencilState {
            front: face,
            back: face,
            read_mask: 0xff,
            write_mask: 0xff,
        },
        bias: wgpu::DepthBiasState::default(),
    }
}

/// [`pipeline`] with a depth-stencil state.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pipeline_ds(
    device: &wgpu::Device,
    label: &str,
    module: &wgpu::ShaderModule,
    vs: &str,
    fs: &str,
    layouts: &[Option<&wgpu::BindGroupLayout>],
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    depth_stencil: Option<wgpu::DepthStencilState>,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: layouts,
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(vs),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fs),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                // The stencil mark writes no colour.
                write_mask: if fs == "fs_mask" {
                    wgpu::ColorWrites::empty()
                } else {
                    wgpu::ColorWrites::ALL
                },
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl Renderer {
    /// Create a renderer drawing into `output_format` targets of `size` pixels.
    pub fn new(gpu: &Gpu, output_format: wgpu::TextureFormat, size: (u32, u32)) -> Renderer {
        let device = &gpu.device;
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame globals"),
            size: size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let globals_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals"),
            layout: &globals_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: globals.as_entire_binding(),
            }],
        });
        let hud_globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hud globals"),
            size: size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let hud_globals_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hud globals"),
            layout: &globals_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: hud_globals.as_entire_binding(),
            }],
        });
        let hdr_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tonemap input"),
            entries: &[
                // 0: HDR scene, 1: bloom level 0, 2: linear sampler.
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
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let common = include_str!("../shaders/common.wgsl");
        let bg_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("background"),
            size: size_of::<crate::background::BackgroundUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bg_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("background"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let bg_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("background"),
            layout: &bg_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: bg_buffer.as_entire_binding(),
            }],
        });
        let bg_mod = shader(
            device,
            "background",
            &[common, include_str!("../shaders/background.wgsl")].concat(),
        );
        let tm_mod = shader(
            device,
            "tonemap",
            &[common, include_str!("../shaders/tonemap.wgsl")].concat(),
        );
        // The parallax layers' column table (#587): one texel per screen column and layer.
        let cols_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("background columns"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let sky = pipeline_ds(
            device,
            "sky",
            &bg_mod,
            "vs_fullscreen",
            "fs_sky",
            &[Some(&globals_layout), Some(&bg_layout), Some(&cols_layout)],
            HDR_FORMAT,
            None,
            Some(stencil(false)),
        );
        let columns = pipeline(
            device,
            "background columns",
            &bg_mod,
            "vs_fullscreen",
            "fs_columns",
            &[Some(&globals_layout), Some(&bg_layout)],
            cols_format(gpu),
            None,
        );
        let layers = pipeline_ds(
            device,
            "parallax layers",
            &bg_mod,
            "vs_layer",
            "fs_layer",
            &[Some(&globals_layout), Some(&bg_layout), Some(&cols_layout)],
            HDR_FORMAT,
            // Colour blends as usual; alpha stays 0, so distant layers aren't foreground
            // and blast light skips them (#162).
            Some(wgpu::BlendState {
                color: wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING.color,
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            }),
            Some(stencil(false)),
        );
        let tonemap = pipeline(
            device,
            "tonemap",
            &tm_mod,
            "vs_fullscreen",
            "fs_tonemap",
            &[Some(&globals_layout), Some(&hdr_layout)],
            output_format,
            None,
        );
        let terrain_layout = crate::terrain::bind_layout(device);
        let bake_layout = crate::terrain::bake_layout(device);
        let terrain_mod = shader(
            device,
            "terrain",
            &[common, include_str!("../shaders/terrain.wgsl")].concat(),
        );
        // The terrain's stencil mark under the background (#587).
        let mask_pipeline = pipeline_ds(
            device,
            "terrain mask",
            &terrain_mod,
            "vs_fullscreen",
            "fs_mask",
            &[Some(&globals_layout), Some(&terrain_layout)],
            HDR_FORMAT,
            None,
            Some(stencil(true)),
        );
        let terrain_pipeline = pipeline(
            device,
            "terrain",
            &terrain_mod,
            "vs_fullscreen",
            "fs_terrain",
            &[
                Some(&globals_layout),
                Some(&terrain_layout),
                Some(&bake_layout),
            ],
            HDR_FORMAT,
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        );
        // The relief gradient baked where materials change (#587).
        let relief_pipeline = pipeline(
            device,
            "terrain relief",
            &terrain_mod,
            "vs_fullscreen",
            "fs_relief",
            &[Some(&globals_layout), Some(&terrain_layout)],
            crate::terrain::RELIEF_FORMAT,
            None,
        );
        // The painted ground baked where it changes (#587), for Medium and Low.
        let albedo_pipeline = pipeline(
            device,
            "terrain albedo",
            &terrain_mod,
            "vs_fullscreen",
            "fs_albedo",
            &[Some(&globals_layout), Some(&terrain_layout)],
            crate::terrain::ALBEDO_FORMAT,
            None,
        );
        // Cave shade baked where the terrain changes (#587).
        let bake_pipeline = pipeline(
            device,
            "terrain bake",
            &terrain_mod,
            "vs_fullscreen",
            "fs_bake",
            &[Some(&globals_layout), Some(&terrain_layout)],
            crate::terrain::BAKE_FORMAT,
            None,
        );
        let bloom = Bloom::new(device, &globals_layout, common, gpu.bloom_format());
        let water = WaterGpu::new(device, &globals_layout, common);
        let targets = Self::make_targets(device, &hdr_layout, &bloom, &water, size);
        let mut lights = LightGpuPass::new(gpu, &globals_layout, common, HDR_FORMAT);
        let motes = crate::motes::MotesGpu::new(gpu, &globals_layout, common, HDR_FORMAT);
        lights.set_scene(device, targets.scene_copy.create_view(&Default::default()));
        let scene = SceneGpu::new(gpu, &globals_layout, common, HDR_FORMAT);
        let hud = HudGpu::new(gpu, &globals_layout, common, output_format);
        Renderer {
            scene,
            hud,
            lights,
            motes,
            lighting: LightState::default(),
            bloom,
            water,
            terrain_layout,
            bake_layout,
            terrain_pipeline,
            bake_pipeline,
            albedo_pipeline,
            mask_pipeline,
            relief_pipeline,
            terrain: None,
            output_format,
            globals,
            globals_bind,
            hdr_layout,
            sky,
            layers,
            columns,
            cols_layout,
            cols_format: cols_format(gpu),
            cols: None,
            bg_buffer,
            bg_bind,
            bg_theme: BackgroundTheme::grassland(),
            palette: TerrainPalette::grassland(),
            bg_anchor: [size.0 as f32 * 0.5, size.1 as f32 * 0.5],
            bg_dirty: true,
            tonemap,
            targets,
            uniforms: UniformRing::new(device, 1 << 20),
            timer: gpu.timestamps.then(|| GpuTimer::new(device, &gpu.queue)),
            style: crate::style::GraphicsStyle::Classic,
            quality: Quality::High,
            out_size: size,
            hud_globals,
            hud_globals_bind,
        }
    }

    fn make_targets(
        device: &wgpu::Device,
        hdr_layout: &wgpu::BindGroupLayout,
        bloom: &Bloom,
        water: &WaterGpu,
        size: (u32, u32),
    ) -> Targets {
        let size = (size.0.max(1), size.1.max(1));
        let hdr = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hdr scene"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let hdr_view = hdr.create_view(&Default::default());
        let stencil_view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("background stencil"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: STENCIL_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let scene_copy = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scene copy (water refraction)"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let water_bind = water.bind(
            device,
            &scene_copy.create_view(&Default::default()),
            &bloom.sampler,
        );
        let bloom_targets = bloom.targets(device, &hdr_view, size, bloom.format);
        let tonemap_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tonemap input"),
            layout: hdr_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&hdr_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&bloom_targets.levels[0].view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&bloom.sampler),
                },
            ],
        });
        Targets {
            size,
            hdr,
            scene_copy,
            water_bind,
            hdr_view,
            stencil_view,
            tonemap_bind,
            bloom: bloom_targets,
        }
    }

    /// Resize for a window of `size` px.
    pub fn resize(&mut self, gpu: &Gpu, size: (u32, u32)) {
        self.out_size = size;
        self.fit_targets(gpu);
    }

    /// The quality tier (#587).
    pub fn quality(&self) -> Quality {
        self.quality
    }

    /// Set the quality tier (#587); takes effect next frame.
    pub fn set_quality(&mut self, gpu: &Gpu, quality: Quality) {
        self.quality = quality;
        self.fit_targets(gpu);
    }

    /// The scene's size: the window's, scaled at [`Quality::Low`] (never in pixel8, which is
    /// already blocky).
    fn scene_size(&self) -> (u32, u32) {
        let pixel8 = matches!(self.style, crate::style::GraphicsStyle::Pixel8);
        if self.quality == Quality::Low && !pixel8 {
            let k = Quality::LOW_SCALE;
            (
                ((self.out_size.0 as f32 * k).round() as u32).max(1),
                ((self.out_size.1 as f32 * k).round() as u32).max(1),
            )
        } else {
            self.out_size
        }
    }

    /// Make the scene targets the size the window and quality call for.
    fn fit_targets(&mut self, gpu: &Gpu) {
        let size = self.scene_size();
        if size != self.targets.size {
            self.targets = Self::make_targets(
                &gpu.device,
                &self.hdr_layout,
                &self.bloom,
                &self.water,
                size,
            );
            self.lights.set_scene(
                &gpu.device,
                self.targets.scene_copy.create_view(&Default::default()),
            );
        }
    }

    /// The window's size (what [`Renderer::render`] draws into).
    pub fn size(&self) -> (u32, u32) {
        self.out_size
    }

    /// Output format this renderer was built for.
    pub fn output_format(&self) -> wgpu::TextureFormat {
        self.output_format
    }

    /// Set the background theme (sky + parallax layers). Takes effect next frame.
    /// Layers beyond [`crate::background::MAX_LAYERS`] are dropped; call
    /// [`BackgroundTheme::validate`] first to catch that.
    pub fn set_background(&mut self, theme: &BackgroundTheme) {
        self.bg_theme = theme.clone();
        self.bg_dirty = true;
        self.scene.state.motes.set_theme(&theme.id);
        self.scene.state.decor.set_theme(&theme.id);
    }

    /// The current background theme.
    pub fn background(&self) -> &BackgroundTheme {
        &self.bg_theme
    }

    /// World point parallax layer heights are measured from. [`Renderer::set_terrain`] sets
    /// it to the terrain's centre.
    pub fn set_background_anchor(&mut self, anchor: glam::Vec2) {
        self.bg_anchor = anchor.to_array();
        self.bg_dirty = true;
    }

    /// Attach (or replace) the terrain to draw, uploading it fully. Also re-anchors the
    /// parallax layers on the terrain's centre.
    pub fn set_terrain(
        &mut self,
        gpu: &Gpu,
        terrain: &Terrain,
        palette: &TerrainPalette,
    ) -> SyncStats {
        self.palette = *palette;
        self.set_background_anchor(glam::Vec2::new(
            terrain.width() as f32 * 0.5,
            terrain.height() as f32 * 0.5,
        ));
        self.scene.state.material_colors = crate::debris::MatColors::table(palette);
        self.scene.state.decor.dirty = true;
        let mut tr = TerrainRenderer::new(
            gpu,
            &self.terrain_layout,
            &self.bake_layout,
            terrain,
            palette,
        );
        let stats = tr.sync(gpu, terrain);
        self.lights.set_terrain_sdf(&gpu.device, tr.sdf_view());
        self.terrain = Some(tr);
        stats
    }

    /// Upload terrain chunks changed since the last sync (call once per rendered frame).
    /// Re-creates GPU resources if the terrain's dimensions changed.
    pub fn sync_terrain(&mut self, gpu: &Gpu, terrain: &Terrain) -> SyncStats {
        match &mut self.terrain {
            Some(tr) if tr.matches(terrain) => tr.sync(gpu, terrain),
            _ => {
                let palette = self.palette;
                self.set_terrain(gpu, terrain, &palette)
            }
        }
    }

    /// Switch the terrain palette (theme change), keeping it for later re-creations.
    pub fn set_palette(&mut self, gpu: &Gpu, palette: &TerrainPalette) {
        self.palette = *palette;
        self.scene.state.material_colors = crate::debris::MatColors::table(palette);
        if let Some(tr) = &mut self.terrain {
            tr.set_palette(gpu, palette);
        }
    }

    /// The attached terrain renderer, if any.
    pub fn terrain(&self) -> Option<&TerrainRenderer> {
        self.terrain.as_ref()
    }

    /// Sprites, animation state and particles.
    pub fn scene(&mut self) -> &mut SceneGpu {
        &mut self.scene
    }

    /// Switch the graphics style (§10.5). It takes effect on the next frame through the
    /// `g.style` uniform, with no reload; the app also loads the style's atlas if it has one
    /// ([`crate::style::GraphicsStyle::atlas_dirs`]).
    pub fn set_style(&mut self, style: crate::style::GraphicsStyle) {
        self.style = style;
        self.scene.state.style = style; // team colours follow the style (#125)
    }

    /// Colour dust and debris particles for a theme (§6.4), linear RGB; see
    /// [`crate::scene::particle_tint`]. Presentation only, kept until changed.
    pub fn set_particle_tint(&mut self, rgb: [f32; 3]) {
        self.scene.state.particle_tint = rgb;
    }

    /// Learn the match's weapons (#511, #512): their tracer looks and blast styles, so rays,
    /// blasts and their light look like the weapon. Call with the match content at match
    /// start, like [`Renderer::set_particle_tint`].
    pub fn set_weapons(&mut self, content: &tt_content::Content) {
        self.scene.state.set_weapons(content);
        let styles = crate::blasts::Style::table(&content.weapons);
        self.lighting.blast_styles = styles.clone();
        self.scene.state.blast_styles = styles;
    }

    /// Mark the terrain's scars from this frame's events (#513): blasts char and soot the
    /// ground, rays and flames scorch it, frost rimes and acid stains. `now` (the frame
    /// clock, as in [`FrameParams::time`]) starts fresh craters glowing; pass `None` to
    /// rebuild cold, as after a replay seek replaced the terrain. Call after
    /// [`Renderer::set_weapons`] so marks follow each weapon's style.
    pub fn scar(&mut self, events: &[tt_proto::SimEvent], now: Option<f32>) {
        let Some(t) = &mut self.terrain else {
            return;
        };
        let looks = crate::scars::Looks {
            blasts: &self.scene.state.blast_styles,
            tracers: &self.scene.state.tracer_styles,
        };
        t.scar(events, &looks, now);
    }

    /// The current graphics style.
    pub fn style(&self) -> crate::style::GraphicsStyle {
        self.style
    }

    /// Load the sprite atlas `<dir>/sprites.{ron,png}` (from `cargo xtask assets`). On error
    /// the built-in fallback stays (tinted boxes) and the error is returned for reporting.
    pub fn load_sprites(
        &mut self,
        gpu: &Gpu,
        dir: &std::path::Path,
    ) -> Result<(), crate::atlas::AtlasError> {
        self.load_sprites_with(gpu, &mut crate::atlas::dir_reader(dir))
    }

    /// [`Renderer::load_sprites`] through a [`crate::atlas::FileReader`], e.g. an embedded
    /// copy of the generated assets in the browser (#369).
    pub fn load_sprites_with(
        &mut self,
        gpu: &Gpu,
        read: &mut crate::atlas::FileReader<'_>,
    ) -> Result<(), crate::atlas::AtlasError> {
        let atlas = crate::atlas::GpuAtlas::load_with(gpu, "sprites", read)?;
        self.scene.set_atlas(gpu, atlas);
        self.hud.load_with(gpu, read)
    }

    /// Point lights and the aberration pulse: feed it `SimEvent`s each frame
    /// ([`LightState::on_events`]) stamped with the same clock as [`FrameParams::time`].
    pub fn lighting(&mut self) -> &mut LightState {
        &mut self.lighting
    }

    /// The HUD batcher (fill a [`crate::hud::HudBatch`] and call `prepare` each frame).
    pub fn hud(&mut self) -> &mut HudGpu {
        &mut self.hud
    }

    /// Latest per-pass GPU timings (lag 1–3 frames; empty without timestamp support).
    pub fn timings(&self) -> &[PassTiming] {
        self.timer.as_ref().map_or(&[], |t| t.latest())
    }

    /// Render one frame into `output` (a swapchain view or an offscreen texture of the
    /// renderer's size and output format).
    pub fn render(&mut self, gpu: &Gpu, output: &wgpu::TextureView, frame: &FrameParams) {
        // A style change in or out of pixel8 can change the scene's size.
        self.fit_targets(gpu);
        if let Some(t) = &mut self.timer {
            t.collect(&gpu.device);
            t.begin_frame();
        }
        // --- Upload ---
        let needs_srgb_encode = !self.output_format.is_srgb();
        if let Some(t) = &mut self.terrain {
            t.set_rooms(gpu, &self.scene.state.veils);
        }
        if self.bg_dirty {
            gpu.queue.write_buffer(
                &self.bg_buffer,
                0,
                bytemuck::bytes_of(&self.bg_theme.gpu(self.bg_anchor)),
            );
            self.bg_dirty = false;
        }
        let (sky_top, sky_bottom) = (self.bg_theme.sky_top, self.bg_theme.sky_bottom);
        let lights = self.lighting.gather(frame.time);
        self.motes.upload(gpu, &self.scene.state.motes);
        let motes_on = self.scene.state.motes.kind() != crate::motes::MoteKind::None;
        self.lights.upload(gpu, &lights);
        let post = frame.post;
        let aberration = self.lighting.aberration(frame.time)
            * post.aberration_scale.max(0.0)
            * ABERRATION_PX
            * (self.targets.size.1 as f32 / 1080.0);
        let bloom_on = post.bloom_intensity > 0.0;
        let pixel8 = matches!(self.style, crate::style::GraphicsStyle::Pixel8);
        let mut camera = frame.camera;
        // At a reduced scene resolution (#587), the same view in fewer pixels.
        let scale = self.targets.size.1 as f32 / self.out_size.1.max(1) as f32;
        camera.zoom *= scale;
        camera.viewport = glam::Vec2::new(self.targets.size.0 as f32, self.targets.size.1 as f32);
        if pixel8 {
            // Snap the view to whole 8-bit pixels so the scene doesn't crawl as it pans (#122).
            let world = crate::pixel8::block_px(self.targets.size.1 as f32) / camera.zoom;
            camera.center = (camera.center / world).round() * world;
        }
        let globals = Globals {
            view_proj: camera.view_proj().to_cols_array_2d(),
            viewport: [self.targets.size.0 as f32, self.targets.size.1 as f32],
            time: frame.time,
            exposure: frame.exposure,
            sky_top: [sky_top[0], sky_top[1], sky_top[2], 1.0],
            sky_bottom: [sky_bottom[0], sky_bottom[1], sky_bottom[2], 1.0],
            cam: [camera.center.x, camera.center.y, camera.zoom, 0.0],
            // y: the quality tier (0 high, 1 medium, 2 low); z: the scene is scaled.
            flags: [
                needs_srgb_encode as u32,
                self.quality as u32,
                u32::from(self.targets.size != self.out_size),
                0,
            ],
            post: [
                if bloom_on { post.bloom_intensity } else { 0.0 },
                post.bloom_threshold,
                post.bloom_knee,
                aberration,
            ],
            style: self.style.uniform(),
            fx: {
                let blur = self
                    .lighting
                    .zoom_blur(frame.time)
                    .map(|(at, k)| (frame.camera.world_to_screen(at) / frame.camera.viewport, k));
                let (c, k) = blur.unwrap_or((glam::Vec2::splat(0.5), 0.0));
                [
                    if pixel8 { 0.0 } else { frame.roll },
                    if pixel8 {
                        0.0
                    } else {
                        k * post.aberration_scale.clamp(0.0, 1.0)
                    },
                    c.x,
                    c.y,
                ]
            },
            heat: {
                let mut out = [[0.0; 4]; HEAT_DISCS];
                let cam = frame.camera;
                for (o, (at, r, k)) in out
                    .iter_mut()
                    .zip(self.lighting.heat(frame.time, HEAT_DISCS))
                {
                    let c = cam.world_to_screen(at) / cam.viewport;
                    *o = [c.x, c.y, r * cam.zoom / cam.viewport.y, k];
                }
                out
            },
            pixel8: if pixel8 {
                crate::pixel8::palette(&self.bg_theme, &self.palette)
            } else {
                [[0.0; 4]; crate::pixel8::PALETTE_SIZE]
            },
        };
        gpu.queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&globals));
        let hud_globals = Globals {
            viewport: [self.out_size.0 as f32, self.out_size.1 as f32],
            ..globals
        };
        gpu.queue
            .write_buffer(&self.hud_globals, 0, bytemuck::bytes_of(&hud_globals));
        self.uniforms.flush(&gpu.queue);
        self.uniforms.begin_frame();
        self.scene.upload(gpu);
        if let Some(t) = &mut self.terrain {
            t.upload_scars(gpu, frame.time);
        }
        self.hud.upload(gpu);

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        let particles = self.scene.has_particles();
        if particles {
            self.scene.simulate(&mut encoder);
        }
        // --- Background columns (#587): each layer's silhouette once per screen column ---
        // Always made: the sky reads it too.
        let n_layers = self.bg_theme.layer_count();
        {
            let width = self.targets.size.0;
            if self.cols.as_ref().map(|c| c.0) != Some(width) {
                let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("background columns"),
                    size: wgpu::Extent3d {
                        width,
                        height: crate::background::MAX_LAYERS as u32,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: self.cols_format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let view = tex.create_view(&Default::default());
                let bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("background columns"),
                    layout: &self.cols_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    }],
                });
                self.cols = Some((width, view, bind));
            }
            if let Some((_, view, _)) = &self.cols {
                let mut pass = crate::gpu::color_pass(
                    &mut encoder,
                    "background columns",
                    view,
                    wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    None,
                );
                pass.set_pipeline(&self.columns);
                pass.set_bind_group(0, &self.globals_bind, &[]);
                pass.set_bind_group(1, &self.bg_bind, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        // --- Background (clears the HDR target) ---
        {
            let ts = self
                .timer
                .as_mut()
                .and_then(|t| t.pass(PassId::Background.name()));
            let mut pass = crate::gpu::color_stencil_pass(
                &mut encoder,
                PassId::Background.name(),
                &self.targets.hdr_view,
                &self.targets.stencil_view,
                // Alpha 0 (not foreground, #162): the sky skips pixels hidden behind the
                // layers (#587), and they keep this.
                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                ts,
            );
            pass.set_stencil_reference(1);
            // What the terrain will cover opaquely gets no background (#587).
            if let Some(terrain) = &self.terrain {
                pass.set_pipeline(&self.mask_pipeline);
                pass.set_bind_group(0, &self.globals_bind, &[]);
                pass.set_bind_group(1, &terrain.bind, &[]);
                pass.draw(0..3, 0..1);
            }
            pass.set_pipeline(&self.sky);
            pass.set_bind_group(0, &self.globals_bind, &[]);
            pass.set_bind_group(1, &self.bg_bind, &[]);
            if let Some((_, _, cols)) = &self.cols {
                pass.set_bind_group(2, cols, &[]);
            }
            pass.draw(0..3, 0..1);
            if let (true, Some((_, _, cols))) = (n_layers > 0, &self.cols) {
                // All parallax layers in one instanced draw (§10.3).
                pass.set_pipeline(&self.layers);
                pass.set_bind_group(2, cols, &[]);
                pass.draw(0..6, 0..n_layers);
            }
            if motes_on {
                self.motes.draw_back(&mut pass, &self.globals_bind);
            }
        }
        // --- Terrain bake (#587): cave shade where the terrain changed ---
        if let Some(terrain) = &mut self.terrain {
            let relief = terrain.take_relief();
            if !relief.is_empty() {
                let mut pass = crate::gpu::color_pass(
                    &mut encoder,
                    "terrain relief",
                    &terrain.relief_view,
                    wgpu::LoadOp::Load,
                    None,
                );
                pass.set_pipeline(&self.relief_pipeline);
                pass.set_bind_group(0, &self.globals_bind, &[]);
                pass.set_bind_group(1, &terrain.bind, &[]);
                for [x, y, w, h] in relief {
                    pass.set_scissor_rect(x, y, w, h);
                    pass.draw(0..3, 0..1);
                }
            }
            let albedo = terrain.take_albedo();
            if !albedo.is_empty() {
                let mut pass = crate::gpu::color_pass(
                    &mut encoder,
                    "terrain albedo",
                    &terrain.albedo_view,
                    wgpu::LoadOp::Load,
                    None,
                );
                pass.set_pipeline(&self.albedo_pipeline);
                pass.set_bind_group(0, &self.globals_bind, &[]);
                pass.set_bind_group(1, &terrain.bind, &[]);
                for [x, y, w, h] in albedo {
                    pass.set_scissor_rect(x, y, w, h);
                    pass.draw(0..3, 0..1);
                }
            }
            if let Some([x0, y0, x1, y1]) = terrain.take_bake() {
                let mut pass = crate::gpu::color_pass(
                    &mut encoder,
                    "terrain bake",
                    &terrain.bake_view,
                    wgpu::LoadOp::Load,
                    None,
                );
                pass.set_pipeline(&self.bake_pipeline);
                pass.set_bind_group(0, &self.globals_bind, &[]);
                pass.set_bind_group(1, &terrain.bind, &[]);
                pass.set_scissor_rect(x0, y0, x1 - x0, y1 - y0);
                pass.draw(0..3, 0..1);
            }
        }
        // --- Terrain ---
        if let Some(terrain) = &self.terrain {
            let ts = self
                .timer
                .as_mut()
                .and_then(|t| t.pass(PassId::Terrain.name()));
            let mut pass = crate::gpu::color_pass(
                &mut encoder,
                PassId::Terrain.name(),
                &self.targets.hdr_view,
                wgpu::LoadOp::Load,
                ts,
            );
            pass.set_pipeline(&self.terrain_pipeline);
            pass.set_bind_group(0, &self.globals_bind, &[]);
            pass.set_bind_group(1, &terrain.bind, &[]);
            pass.set_bind_group(2, &terrain.bake_bind, &[]);
            pass.draw(0..3, 0..1);
        }
        // --- Water: refract a copy of the scene below the waving surface ---
        if let Some(level) = frame.water_level {
            let (_, max) = frame.camera.visible_rect(8.0);
            if level < max.y {
                // The theme's sea colours and its sun, for the mirror and glints (#461).
                let wl = self.palette.looks[tt_terrain::materials::WATER.0 as usize];
                let sun = self.bg_theme.sun_color;
                let peak = sun[0].max(sun[1]).max(sun[2]).max(1e-3);
                // The waves (#515), uploaded when they moved.
                let waves = &mut self.scene.state.waves;
                if waves.dirty && !waves.is_empty() {
                    waves.dirty = false;
                    gpu.queue.write_texture(
                        self.water.heights.as_image_copy(),
                        bytemuck::cast_slice(waves.heights()),
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: None,
                            rows_per_image: None,
                        },
                        wgpu::Extent3d {
                            width: waves.len() as u32,
                            height: 1,
                            depth_or_array_layers: 1,
                        },
                    );
                }
                let (wx0, wn) = (waves.x0(), waves.len() as f32);
                let params: [f32; 20] = [
                    level,
                    2.0,
                    self.bg_theme.sun_pos[0],
                    if self.bg_theme.sun_radius > 0.0 {
                        1.0
                    } else {
                        0.0
                    },
                    wl.base[0],
                    wl.base[1],
                    wl.base[2],
                    0.0,
                    wl.dark[0],
                    wl.dark[1],
                    wl.dark[2],
                    0.0,
                    sun[0] / peak,
                    sun[1] / peak,
                    sun[2] / peak,
                    0.0,
                    wx0,
                    crate::waves::CELL,
                    wn,
                    0.0,
                ];
                gpu.queue
                    .write_buffer(&self.water.params, 0, bytemuck::bytes_of(&params));
                encoder.copy_texture_to_texture(
                    self.targets.hdr.as_image_copy(),
                    self.targets.scene_copy.as_image_copy(),
                    wgpu::Extent3d {
                        width: self.targets.size.0,
                        height: self.targets.size.1,
                        depth_or_array_layers: 1,
                    },
                );
                let ts = self
                    .timer
                    .as_mut()
                    .and_then(|t| t.pass(PassId::Water.name()));
                let mut pass = crate::gpu::color_pass(
                    &mut encoder,
                    PassId::Water.name(),
                    &self.targets.hdr_view,
                    wgpu::LoadOp::Load,
                    ts,
                );
                pass.set_pipeline(&self.water.pipeline);
                pass.set_bind_group(0, &self.globals_bind, &[]);
                pass.set_bind_group(1, &self.targets.water_bind, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        // --- Entities (one draw per sprite layer) ---
        if self.scene.has_sprites() || motes_on {
            let ts = self
                .timer
                .as_mut()
                .and_then(|t| t.pass(PassId::Entities.name()));
            let mut pass = crate::gpu::color_pass(
                &mut encoder,
                PassId::Entities.name(),
                &self.targets.hdr_view,
                wgpu::LoadOp::Load,
                ts,
            );
            if self.scene.has_sprites() {
                self.scene.draw_sprites(&mut pass, &self.globals_bind);
            }
            // The near motes drift in front of everything in the world (#440).
            if motes_on {
                self.motes.draw_front(&mut pass, &self.globals_bind);
            }
        }
        // --- Particles ---
        if particles {
            let ts = self
                .timer
                .as_mut()
                .and_then(|t| t.pass(PassId::Particles.name()));
            let mut pass = crate::gpu::color_pass(
                &mut encoder,
                PassId::Particles.name(),
                &self.targets.hdr_view,
                wgpu::LoadOp::Load,
                ts,
            );
            self.scene.draw_particles(&mut pass, &self.globals_bind);
        }
        // --- Lighting (one instanced draw, scene × (1 + light × coverage)) ---
        if self.lights.has_lights() {
            // The lights read foreground coverage from a copy of the scene (#162).
            encoder.copy_texture_to_texture(
                self.targets.hdr.as_image_copy(),
                self.targets.scene_copy.as_image_copy(),
                wgpu::Extent3d {
                    width: self.targets.size.0,
                    height: self.targets.size.1,
                    depth_or_array_layers: 1,
                },
            );
            let ts = self
                .timer
                .as_mut()
                .and_then(|t| t.pass(PassId::Lighting.name()));
            let mut pass = crate::gpu::color_pass(
                &mut encoder,
                PassId::Lighting.name(),
                &self.targets.hdr_view,
                wgpu::LoadOp::Load,
                ts,
            );
            self.lights.draw(&mut pass, &self.globals_bind);
        }
        // --- Post: bloom pyramid (aberration and composite happen in tonemap) ---
        if bloom_on {
            let ts = self
                .timer
                .as_mut()
                .and_then(|t| t.reserve(PassId::Post.name()));
            self.bloom
                .encode(&mut encoder, &self.globals_bind, &self.targets.bloom, ts);
        }
        // --- Tonemap ---
        {
            let ts = self
                .timer
                .as_mut()
                .and_then(|t| t.pass(PassId::Tonemap.name()));
            let mut pass = crate::gpu::color_pass(
                &mut encoder,
                PassId::Tonemap.name(),
                output,
                wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                ts,
            );
            pass.set_pipeline(&self.tonemap);
            pass.set_bind_group(0, &self.globals_bind, &[]);
            pass.set_bind_group(1, &self.targets.tonemap_bind, &[]);
            pass.draw(0..3, 0..1);
        }
        // --- UI: HUD (sRGB output, after tonemap: shake and exposure never touch it) ---
        if self.hud.has_quads() {
            let ts = self.timer.as_mut().and_then(|t| t.pass(PassId::Ui.name()));
            let mut pass = crate::gpu::color_pass(
                &mut encoder,
                PassId::Ui.name(),
                output,
                wgpu::LoadOp::Load,
                ts,
            );
            self.hud.draw(&mut pass, &self.hud_globals_bind);
        }
        let used = self.timer.as_mut().and_then(|t| t.resolve(&mut encoder));
        gpu.queue.submit([encoder.finish()]);
        if let Some(t) = &mut self.timer {
            t.after_submit(used);
        }
    }
}

/// The water pass's pipeline and parameters (§10.2 pass 4).
struct WaterGpu {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    params: wgpu::Buffer,
    /// The surface's wave heights (#515), one texel a cell, world px (+ down).
    heights: wgpu::Texture,
    heights_view: wgpu::TextureView,
}

impl WaterGpu {
    fn new(device: &wgpu::Device, globals: &wgpu::BindGroupLayout, common: &str) -> WaterGpu {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("water"),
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
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let heights = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("wave heights"),
            size: wgpu::Extent3d {
                width: crate::waves::MAX_CELLS as u32,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let heights_view = heights.create_view(&Default::default());
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("water params"),
            size: 80,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let module = shader(
            device,
            "water",
            &[common, include_str!("../shaders/water.wgsl")].concat(),
        );
        let pipeline = pipeline(
            device,
            "water",
            &module,
            "vs_fullscreen",
            "fs_water",
            &[Some(globals), Some(&layout)],
            HDR_FORMAT,
            None,
        );
        WaterGpu {
            layout,
            pipeline,
            params,
            heights,
            heights_view,
        }
    }

    fn bind(
        &self,
        device: &wgpu::Device,
        scene: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("water"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(scene),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&self.heights_view),
                },
            ],
        })
    }
}
