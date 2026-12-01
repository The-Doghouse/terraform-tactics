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
    /// All passes in order.
    pub const ORDER: [PassId; 10] = [
        PassId::Upload,
        PassId::Background,
        PassId::Terrain,
        PassId::Water,
        PassId::Entities,
        PassId::Particles,
        PassId::Lighting,
        PassId::Post,
        PassId::Tonemap,
        PassId::Ui,
    ];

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
}

impl Default for FrameParams {
    fn default() -> Self {
        FrameParams {
            camera: Camera::new(glam::Vec2::ZERO, 1.0, glam::Vec2::new(1920.0, 1080.0)),
            time: 0.0,
            exposure: 1.0,
            post: PostParams::default(),
            water_level: None,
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
    /// The 8-bit style's palette, sRGB (#122); zeros in other styles.
    pixel8: [[f32; 4]; crate::pixel8::PALETTE_SIZE],
}

/// Aberration split at full pulse, in screen pixels at 1080p (scaled with the viewport).
const ABERRATION_PX: f32 = 6.0;

struct Targets {
    size: (u32, u32),
    hdr: wgpu::Texture,
    /// A copy of the scene before the water pass (what the water refracts).
    scene_copy: wgpu::Texture,
    water_bind: wgpu::BindGroup,
    hdr_view: wgpu::TextureView,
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
    bg_buffer: wgpu::Buffer,
    bg_bind: wgpu::BindGroup,
    bg_theme: BackgroundTheme,
    palette: TerrainPalette,
    bg_anchor: [f32; 2],
    bg_dirty: bool,
    tonemap: wgpu::RenderPipeline,
    terrain_layout: wgpu::BindGroupLayout,
    terrain_pipeline: wgpu::RenderPipeline,
    terrain: Option<TerrainRenderer>,
    scene: SceneGpu,
    hud: HudGpu,
    lights: LightGpuPass,
    lighting: LightState,
    bloom: Bloom,
    water: WaterGpu,
    targets: Targets,
    /// Per-draw uniform ring for passes as they land.
    pub uniforms: UniformRing,
    timer: Option<GpuTimer>,
    /// The graphics style (§10.5, #121).
    style: crate::style::GraphicsStyle,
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
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fs),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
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
        let sky = pipeline(
            device,
            "sky",
            &bg_mod,
            "vs_fullscreen",
            "fs_sky",
            &[Some(&globals_layout), Some(&bg_layout)],
            HDR_FORMAT,
            None,
        );
        let layers = pipeline(
            device,
            "parallax layers",
            &bg_mod,
            "vs_layer",
            "fs_layer",
            &[Some(&globals_layout), Some(&bg_layout)],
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
        let terrain_mod = shader(
            device,
            "terrain",
            &[common, include_str!("../shaders/terrain.wgsl")].concat(),
        );
        let terrain_pipeline = pipeline(
            device,
            "terrain",
            &terrain_mod,
            "vs_fullscreen",
            "fs_terrain",
            &[Some(&globals_layout), Some(&terrain_layout)],
            HDR_FORMAT,
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        );
        let bloom = Bloom::new(device, &globals_layout, common, HDR_FORMAT);
        let water = WaterGpu::new(device, &globals_layout, common);
        let targets = Self::make_targets(device, &hdr_layout, &bloom, &water, size);
        let mut lights = LightGpuPass::new(gpu, &globals_layout, common, HDR_FORMAT);
        lights.set_scene(device, &targets.scene_copy.create_view(&Default::default()));
        let scene = SceneGpu::new(gpu, &globals_layout, common, HDR_FORMAT);
        let hud = HudGpu::new(gpu, &globals_layout, common, output_format);
        Renderer {
            scene,
            hud,
            lights,
            lighting: LightState::default(),
            bloom,
            water,
            terrain_layout,
            terrain_pipeline,
            terrain: None,
            output_format,
            globals,
            globals_bind,
            hdr_layout,
            sky,
            layers,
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
        let bloom_targets = bloom.targets(device, &hdr_view, size, HDR_FORMAT);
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
            tonemap_bind,
            bloom: bloom_targets,
        }
    }

    /// Resize internal targets (window resize).
    pub fn resize(&mut self, gpu: &Gpu, size: (u32, u32)) {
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
                &self.targets.scene_copy.create_view(&Default::default()),
            );
        }
    }

    /// Current target size.
    pub fn size(&self) -> (u32, u32) {
        self.targets.size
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
        let mut tr = TerrainRenderer::new(gpu, &self.terrain_layout, terrain, palette);
        let stats = tr.sync(gpu, terrain);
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
        if let Some(tr) = &self.terrain {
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
        if let Some(t) = &mut self.timer {
            t.collect(&gpu.device);
            t.begin_frame();
        }
        // --- Upload ---
        let needs_srgb_encode = !self.output_format.is_srgb();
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
        self.lights.upload(gpu, &lights);
        let post = frame.post;
        let aberration = self.lighting.aberration(frame.time)
            * post.aberration_scale.max(0.0)
            * ABERRATION_PX
            * (self.targets.size.1 as f32 / 1080.0);
        let bloom_on = post.bloom_intensity > 0.0;
        let pixel8 = matches!(self.style, crate::style::GraphicsStyle::Pixel8);
        let mut camera = frame.camera;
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
            flags: [needs_srgb_encode as u32, 0, 0, 0],
            post: [
                if bloom_on { post.bloom_intensity } else { 0.0 },
                post.bloom_threshold,
                post.bloom_knee,
                aberration,
            ],
            style: self.style.uniform(),
            pixel8: if pixel8 {
                crate::pixel8::palette(&self.bg_theme, &self.palette)
            } else {
                [[0.0; 4]; crate::pixel8::PALETTE_SIZE]
            },
        };
        gpu.queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&globals));
        self.uniforms.flush(&gpu.queue);
        self.uniforms.begin_frame();
        self.scene.upload(gpu);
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
        // --- Background (clears the HDR target) ---
        {
            let ts = self
                .timer
                .as_mut()
                .and_then(|t| t.pass(PassId::Background.name()));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(PassId::Background.name()),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.hdr_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.sky);
            pass.set_bind_group(0, &self.globals_bind, &[]);
            pass.set_bind_group(1, &self.bg_bind, &[]);
            pass.draw(0..3, 0..1);
            let n = self.bg_theme.layer_count();
            if n > 0 {
                // All parallax layers in one instanced draw (§10.3).
                pass.set_pipeline(&self.layers);
                pass.draw(0..6, 0..n);
            }
        }
        // --- Terrain ---
        if let Some(terrain) = &self.terrain {
            let ts = self
                .timer
                .as_mut()
                .and_then(|t| t.pass(PassId::Terrain.name()));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(PassId::Terrain.name()),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.hdr_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.terrain_pipeline);
            pass.set_bind_group(0, &self.globals_bind, &[]);
            pass.set_bind_group(1, &terrain.bind, &[]);
            pass.draw(0..3, 0..1);
        }
        // --- Water: refract a copy of the scene below the waving surface ---
        if let Some(level) = frame.water_level {
            let (_, max) = frame.camera.visible_rect(8.0);
            if level < max.y {
                gpu.queue.write_buffer(
                    &self.water.params,
                    0,
                    bytemuck::bytes_of(&[level, 2.0f32, 0.0, 0.0]),
                );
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
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(PassId::Water.name()),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.targets.hdr_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: ts,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.water.pipeline);
                pass.set_bind_group(0, &self.globals_bind, &[]);
                pass.set_bind_group(1, &self.targets.water_bind, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        // --- Entities (one draw per sprite layer) ---
        if self.scene.has_sprites() {
            let ts = self
                .timer
                .as_mut()
                .and_then(|t| t.pass(PassId::Entities.name()));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(PassId::Entities.name()),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.hdr_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.scene.draw_sprites(&mut pass, &self.globals_bind);
        }
        // --- Particles ---
        if particles {
            let ts = self
                .timer
                .as_mut()
                .and_then(|t| t.pass(PassId::Particles.name()));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(PassId::Particles.name()),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.hdr_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });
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
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(PassId::Lighting.name()),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.hdr_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });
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
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(PassId::Tonemap.name()),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: output,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.tonemap);
            pass.set_bind_group(0, &self.globals_bind, &[]);
            pass.set_bind_group(1, &self.targets.tonemap_bind, &[]);
            pass.draw(0..3, 0..1);
        }
        // --- UI: HUD (sRGB output, after tonemap: shake and exposure never touch it) ---
        if self.hud.has_quads() {
            let ts = self.timer.as_mut().and_then(|t| t.pass(PassId::Ui.name()));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(PassId::Ui.name()),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: output,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.hud.draw(&mut pass, &self.globals_bind);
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
            ],
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("water params"),
            size: 16,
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
            ],
        })
    }
}
