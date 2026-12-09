//! Terrain pass (§5.4, §10.2 step 3): material ids + edge SDF → procedural Worms-style look.

use crate::gpu::Gpu;
use crate::scars::{Looks, ScarMap, CELL as SCAR_CELL, MAX_HOT};
use crate::terrain_sdf::{chunk_sdf, DebrisView, SdfScratch, HALO};
use bytemuck::{Pod, Zeroable};
use tt_terrain::{materials as m, Terrain, CHUNK, CHUNK_PIXELS};

/// Number of material slots in the palette uniform.
pub const PALETTE_SLOTS: usize = 16;

/// How a material is drawn: colours plus a procedural pattern selector.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct MaterialLook {
    /// Main fill colour (linear RGB) + unused.
    pub base: [f32; 4],
    /// Secondary/shadow colour.
    pub dark: [f32; 4],
    /// Crust/accent colour (grass on top surfaces, rim elsewhere).
    pub accent: [f32; 4],
    /// x: pattern id, y: emissive strength, z: crust depth px, w: grass (1) or rim-only (0).
    pub params: [f32; 4],
}

/// Pattern ids understood by `terrain.wgsl`.
#[allow(missing_docs)]
pub mod pattern {
    pub const SOIL: f32 = 1.0;
    pub const ROCK: f32 = 2.0;
    pub const BEDROCK: f32 = 3.0;
    pub const ICE: f32 = 4.0;
    pub const SNOW: f32 = 5.0;
    pub const LAVA: f32 = 6.0;
    pub const WATER: f32 = 7.0;
    pub const GIRDER: f32 = 8.0;
    pub const CONCRETE: f32 = 9.0;
    pub const SAND: f32 = 10.0;
    pub const STRATA: f32 = 11.0;
    pub const ORE: f32 = 12.0;
    pub const WOOD: f32 = 13.0;
    pub const BRICK: f32 = 14.0;
    pub const LEAVES: f32 = 15.0;
}

pub(crate) fn srgb(c: u32) -> [f32; 4] {
    let ch = |s: u32| {
        let v = ((c >> s) & 0xFF) as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    [ch(16), ch(8), ch(0), 1.0]
}

/// The terrain palette: one [`MaterialLook`] per material id. Built from a content theme
/// with [`TerrainPalette::from_theme`]; [`TerrainPalette::grassland`] is the fallback.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct TerrainPalette {
    /// Looks indexed by material id.
    pub looks: [MaterialLook; PALETTE_SLOTS],
    /// Light direction (towards the light, y-down world), xy; z: shadow strength; w: outline.
    pub light: [f32; 4],
    /// Outline colour.
    pub outline: [f32; 4],
    /// Warm rim light on edges facing the sun: the sun's colour, linear (#459).
    pub rim: [f32; 4],
    /// Cool fill on edges turned from it: the sky's colour, linear (#459).
    pub shade: [f32; 4],
}

impl TerrainPalette {
    /// Convert a content theme (§6.4): each named material's look replaces the
    /// grassland default; materials the theme leaves out keep it.
    pub fn from_theme(t: &tt_content::theme::Theme) -> TerrainPalette {
        let mut p = TerrainPalette::grassland();
        let table = tt_terrain::MaterialTable::standard();
        let c = |c: &tt_content::theme::Color| srgb(c.rgb().unwrap_or(0xff00ff));
        for (i, slot) in p.looks.iter_mut().enumerate().take(table.len()) {
            let Some(name) = table.get(tt_proto::MaterialId(i as u8)).map(|m| &m.name) else {
                continue;
            };
            if let Some(l) = t.materials.get(name) {
                slot.base = c(&l.base);
                slot.dark = c(&l.dark);
                slot.accent = c(&l.accent);
                // params: [pattern (kept: it is per material, not per theme), emissive, crust, grass]
                slot.params[1] = l.emissive as f32;
                slot.params[2] = l.crust as f32;
                slot.params[3] = l.grass as f32;
            }
        }
        p.outline = c(&t.outline);
        // The light comes from the sun's side of the sky (#459): a sun on the right lights
        // the terrain from the upper right.
        if let Some(sun) = &t.sky.sun {
            let x = ((sun.x as f32 - 0.5) * 1.6).clamp(-0.8, 0.8);
            let y = -(1.0 - (sun.y as f32).clamp(0.0, 0.8) * 0.6);
            let l = (x * x + y * y).sqrt();
            p.light[0] = x / l;
            p.light[1] = y / l;
            p.rim = c(&sun.color);
        }
        p.shade = c(&t.sky.top);
        p
    }

    /// A temperate "grassland" placeholder theme.
    pub fn grassland() -> TerrainPalette {
        let look =
            |base: u32, dark: u32, accent: u32, pat: f32, emissive: f32, crust: f32, grass: f32| {
                MaterialLook {
                    base: srgb(base),
                    dark: srgb(dark),
                    accent: srgb(accent),
                    params: [pat, emissive, crust, grass],
                }
            };
        let mut looks = [MaterialLook::zeroed(); PALETTE_SLOTS];
        looks[m::SOIL.0 as usize] =
            look(0x6f5236, 0x3a291c, 0x6f8c3c, pattern::SOIL, 0.0, 6.0, 1.0);
        looks[m::ROCK.0 as usize] =
            look(0x857b6d, 0x4a443d, 0x627f38, pattern::ROCK, 0.0, 4.0, 1.0);
        looks[m::BEDROCK.0 as usize] = look(
            0x4a4e5c,
            0x23252d,
            0x2e313b,
            pattern::BEDROCK,
            0.0,
            2.0,
            0.0,
        );
        looks[m::ICE.0 as usize] = look(0xbfe6f5, 0x6fb0d0, 0xffffff, pattern::ICE, 0.0, 3.0, 0.0);
        looks[m::SNOW.0 as usize] =
            look(0xf2f6fa, 0xbccbdc, 0xffffff, pattern::SNOW, 0.0, 3.0, 0.0);
        looks[m::LAVA.0 as usize] =
            look(0xff6a10, 0xa01800, 0xffd040, pattern::LAVA, 2.2, 0.0, 0.0);
        looks[m::WATER.0 as usize] =
            look(0x4f86b0, 0x1a3a5c, 0xbfe0f5, pattern::WATER, 0.0, 0.0, 0.0);
        looks[m::GIRDER.0 as usize] =
            look(0xc0603a, 0x6a2e18, 0xe89a70, pattern::GIRDER, 0.0, 0.0, 0.0);
        looks[m::CONCRETE.0 as usize] = look(
            0xa8a8a0,
            0x6c6c66,
            0xc8c8c0,
            pattern::CONCRETE,
            0.0,
            2.0,
            0.0,
        );
        // Sand (#521): warm, pale, no grass; desert themes give their own.
        looks[m::SAND.0 as usize] =
            look(0xe2c084, 0xa87c46, 0xf4e0b0, pattern::SAND, 0.0, 3.0, 0.0);
        // Strata and ore (#648): grey shale bands; gold in quartz.
        looks[m::STRATA.0 as usize] =
            look(0x8a8478, 0x55504a, 0xa39882, pattern::STRATA, 0.0, 4.0, 1.0);
        looks[m::ORE.0 as usize] = look(0x6e665c, 0x3c3731, 0xffd35a, pattern::ORE, 0.0, 4.0, 0.0);
        // Building materials (#649): weathered timber; red brick with pale mortar.
        looks[m::WOOD.0 as usize] =
            look(0x9a6a3e, 0x5a3a1e, 0xc0905a, pattern::WOOD, 0.0, 2.0, 0.0);
        looks[m::BRICK.0 as usize] =
            look(0xa4543a, 0x6a3020, 0xd8c8b0, pattern::BRICK, 0.0, 2.0, 0.0);
        // Leaves (#718): an olive canopy, dark in its depths, catching the light on top.
        looks[m::LEAVES.0 as usize] =
            look(0x5f7a34, 0x2c3d1a, 0x9fb85a, pattern::LEAVES, 0.0, 0.0, 0.0);
        TerrainPalette {
            looks,
            light: [-0.45, -0.89, 0.38, 1.0],
            outline: srgb(0x2a1a0e),
            rim: srgb(0xfff1c9),
            shade: srgb(0x4f6a8c),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TerrainInfo {
    size: [f32; 2],
    sdf_range: f32,
    /// How many rooms (#649) follow.
    rooms: f32,
    /// Hidden interiors (#649): each room's rect (min xy, max xy), world px.
    room_rect: [[f32; 4]; crate::rooms::MAX_ROOMS],
    /// Each room's look: x how much the facade shows, y its wall material.
    room_look: [[f32; 4]; crate::rooms::MAX_ROOMS],
}

/// The scar layer's uniform (#513): what the scar texture covers, and the craters still
/// glowing.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ScarUniform {
    /// xy: world px the scar texture covers, z: glowing craters, w: unused.
    size: [f32; 4],
    /// Per crater: centre xy, radius, intensity.
    hot: [[f32; 4]; MAX_HOT],
    /// Per crater: glow colour (HDR).
    color: [[f32; 4]; MAX_HOT],
}

/// Upload statistics for one sync.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncStats {
    /// Chunks whose material texels were uploaded.
    pub chunks: u32,
    /// Chunks whose SDF was recomputed (changed chunks plus neighbours).
    pub sdf_chunks: u32,
}

/// GPU-side terrain: textures kept in sync with a [`Terrain`] by chunk revision.
pub struct TerrainRenderer {
    /// The terrain's info uniform (size, and the rooms of #649) and what was last written.
    info: wgpu::Buffer,
    info_now: TerrainInfo,
    chunks: (u32, u32),
    mat_tex: wgpu::Texture,
    sdf_tex: wgpu::Texture,
    palette: wgpu::Buffer,
    pub(crate) bind: wgpu::BindGroup,
    seen: Vec<Option<u32>>,
    /// Chunks that had falling debris stamped in at the last sync (re-uploaded clean once
    /// the debris has moved on).
    stamped: Vec<usize>,
    /// Crater scars (#513), kept on the CPU and uploaded where they change.
    scars: ScarMap,
    scar_tex: wgpu::Texture,
    scar_buf: wgpu::Buffer,
    /// The baked shade (#587): cave occlusion and back walls at 1/`BAKE_CELL` resolution.
    pub(crate) bake_view: wgpu::TextureView,
    pub(crate) bake_bind: wgpu::BindGroup,
    /// Texels of the bake still to render (x0, y0, x1, y1), after terrain changes.
    bake_dirty: Option<[u32; 4]>,
    /// The bake's size in texels.
    bake_size: (u32, u32),
    /// The relief gradient at world resolution (#587), and the chunks to re-bake (`None`:
    /// all of it).
    pub(crate) relief_view: wgpu::TextureView,
    /// The painted ground colour at world resolution (#587), and the chunks to re-bake
    /// (`None`: all of them).
    pub(crate) albedo_view: wgpu::TextureView,
    albedo_dirty: Option<Vec<usize>>,
    relief_dirty: Option<Vec<usize>>,
}

pub(crate) fn bind_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let tex = |binding, sample_type| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let buf = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("terrain"),
        entries: &[
            tex(0, wgpu::TextureSampleType::Uint),
            tex(1, wgpu::TextureSampleType::Float { filterable: true }),
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            buf(3),
            buf(4),
            tex(5, wgpu::TextureSampleType::Float { filterable: true }),
            buf(6),
        ],
    })
}

/// World px per texel of the baked shade (#587); `BAKE_CELL` in `terrain.wgsl`.
pub(crate) const BAKE_CELL: u32 = 4;
/// How far a terrain change reaches in the baked shade, world px: the back wall's level
/// rays (12 steps, 600 px) sideways, its roof scan (320 px) and vertical rays (440 px) up
/// and down.
const BAKE_REACH: (i32, i32) = (608, 448);
/// The baked shade's format.
pub(crate) const BAKE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// The baked relief gradient's format (#587).
pub(crate) const RELIEF_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg8Unorm;
/// The baked albedo's format (#587): the painted ground colour at world resolution, for
/// Medium and Low. sRGB keeps its darks smooth; alpha 0 marks animated ground (lava,
/// water) that the terrain pass paints live.
pub(crate) const ALBEDO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// The terrain pass's group 2: the baked shade (#587).
pub(crate) fn bake_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("terrain bake"),
        entries: &[0, 1, 2].map(|binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }),
    })
}

impl TerrainRenderer {
    /// A view of the edge distance field (for the lights, #439).
    pub(crate) fn sdf_view(&self) -> wgpu::TextureView {
        self.sdf_tex.create_view(&Default::default())
    }

    pub(crate) fn new(
        gpu: &Gpu,
        layout: &wgpu::BindGroupLayout,
        bake_layout: &wgpu::BindGroupLayout,
        terrain: &Terrain,
        palette: &TerrainPalette,
    ) -> Self {
        let device = &gpu.device;
        let (cw, ch) = (terrain.chunks_x(), terrain.chunks_y());
        let size = (cw * CHUNK, ch * CHUNK);
        let tex = |label, format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let scars = ScarMap::new(size.0, size.1);
        let scar_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("terrain scars"),
            size: wgpu::Extent3d {
                width: scars.size().0,
                height: scars.size().1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let scar_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("terrain scar glow"),
            size: size_of::<ScarUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut su = ScarUniform::zeroed();
        su.size = [
            (scars.size().0 * SCAR_CELL) as f32,
            (scars.size().1 * SCAR_CELL) as f32,
            0.0,
            0.0,
        ];
        gpu.queue
            .write_buffer(&scar_buf, 0, bytemuck::bytes_of(&su));
        let mat_tex = tex("terrain materials", wgpu::TextureFormat::R8Uint);
        let sdf_tex = tex("terrain sdf", wgpu::TextureFormat::R8Unorm);
        let palette_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("terrain palette"),
            size: size_of::<TerrainPalette>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue
            .write_buffer(&palette_buf, 0, bytemuck::bytes_of(palette));
        let info = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("terrain info"),
            size: size_of::<TerrainInfo>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ti = TerrainInfo {
            size: [terrain.width() as f32, terrain.height() as f32],
            sdf_range: crate::terrain_sdf::RANGE_PX,
            rooms: 0.0,
            room_rect: [[0.0; 4]; crate::rooms::MAX_ROOMS],
            room_look: [[0.0; 4]; crate::rooms::MAX_ROOMS],
        };
        gpu.queue.write_buffer(&info, 0, bytemuck::bytes_of(&ti));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("terrain sdf"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("terrain"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &mat_tex.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &sdf_tex.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: palette_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: info.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(
                        &scar_tex.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: scar_buf.as_entire_binding(),
                },
            ],
        });
        let bake_size = (size.0 / BAKE_CELL, size.1 / BAKE_CELL);
        let bake_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("terrain bake"),
            size: wgpu::Extent3d {
                width: bake_size.0,
                height: bake_size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: BAKE_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let bake_view = bake_tex.create_view(&Default::default());
        let relief_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("terrain relief"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: RELIEF_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let relief_view = relief_tex.create_view(&Default::default());
        let albedo_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("terrain albedo"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: ALBEDO_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let albedo_view = albedo_tex.create_view(&Default::default());
        let bake_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("terrain bake"),
            layout: bake_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&bake_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&relief_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&albedo_view),
                },
            ],
        });
        TerrainRenderer {
            info,
            info_now: ti,
            relief_view,
            relief_dirty: None,
            albedo_view,
            albedo_dirty: None,
            bake_view,
            bake_bind,
            bake_dirty: Some([0, 0, bake_size.0, bake_size.1]),
            bake_size,
            chunks: (cw, ch),
            mat_tex,
            sdf_tex,
            palette: palette_buf,
            bind,
            seen: vec![None; (cw * ch) as usize],
            stamped: Vec::new(),
            scars,
            scar_tex,
            scar_buf,
        }
    }

    /// Write the rooms' facades (#649) for the terrain shader, when they changed.
    pub fn set_rooms(&mut self, gpu: &Gpu, veils: &crate::rooms::Veils) {
        let (rect, look, n) = veils.uniform();
        if n as f32 == self.info_now.rooms
            && rect == self.info_now.room_rect
            && look == self.info_now.room_look
        {
            return;
        }
        self.info_now.rooms = n as f32;
        self.info_now.room_rect = rect;
        self.info_now.room_look = look;
        gpu.queue
            .write_buffer(&self.info, 0, bytemuck::bytes_of(&self.info_now));
    }

    /// Mark the scars from events (#513). `now` (the renderer's clock) starts fresh craters
    /// glowing; `None` rebuilds cold, as after a replay seek.
    pub fn scar(&mut self, events: &[tt_proto::SimEvent], looks: &Looks<'_>, now: Option<f32>) {
        self.scars.apply(events, looks, now);
    }

    /// The scars as they stand.
    pub fn scars(&self) -> &ScarMap {
        &self.scars
    }

    /// Upload changed scar texels and this frame's crater glow.
    pub(crate) fn upload_scars(&mut self, gpu: &Gpu, now: f32) {
        if let Some(((x0, y0, x1, y1), data)) = self.scars.take_dirty() {
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.scar_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: x0, y: y0, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                &data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some((x1 - x0) * 4),
                    rows_per_image: Some(y1 - y0),
                },
                wgpu::Extent3d {
                    width: x1 - x0,
                    height: y1 - y0,
                    depth_or_array_layers: 1,
                },
            );
        }
        let glow = self.scars.glow(now);
        let mut su = ScarUniform::zeroed();
        let (w, h) = self.scars.size();
        su.size = [
            (w * SCAR_CELL) as f32,
            (h * SCAR_CELL) as f32,
            glow.len() as f32,
            0.0,
        ];
        for (i, (hot, color)) in glow.into_iter().take(MAX_HOT).enumerate() {
            su.hot[i] = hot;
            su.color[i] = color;
        }
        gpu.queue
            .write_buffer(&self.scar_buf, 0, bytemuck::bytes_of(&su));
    }

    /// `true` if this renderer was built for a terrain of these dimensions.
    pub fn matches(&self, terrain: &Terrain) -> bool {
        self.chunks == (terrain.chunks_x(), terrain.chunks_y())
    }

    /// Replace the palette (theme change).
    pub fn set_palette(&mut self, gpu: &Gpu, palette: &TerrainPalette) {
        gpu.queue
            .write_buffer(&self.palette, 0, bytemuck::bytes_of(palette));
        // The bake holds the far drop shadow, cast along the theme's light, and the albedo
        // the theme's colours (#587).
        self.bake_dirty = Some([0, 0, self.bake_size.0, self.bake_size.1]);
        self.albedo_dirty = None;
    }

    fn write_tile(&self, gpu: &Gpu, tex: &wgpu::Texture, c: usize, data: &[u8]) {
        let (cx, cy) = (c as u32 % self.chunks.0, c as u32 / self.chunks.0);
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: cx * CHUNK,
                    y: cy * CHUNK,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(CHUNK),
                rows_per_image: Some(CHUNK),
            },
            wgpu::Extent3d {
                width: CHUNK,
                height: CHUNK,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Mark world px `x0..x1, y0..y1` for re-baking, growing the pending region.
    fn dirty_bake(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        let (bw, bh) = (
            self.chunks.0 * CHUNK / BAKE_CELL,
            self.chunks.1 * CHUNK / BAKE_CELL,
        );
        let cell = BAKE_CELL as i32;
        let r = [
            (x0.div_euclid(cell)).clamp(0, bw as i32) as u32,
            (y0.div_euclid(cell)).clamp(0, bh as i32) as u32,
            ((x1 + cell - 1).div_euclid(cell)).clamp(0, bw as i32) as u32,
            ((y1 + cell - 1).div_euclid(cell)).clamp(0, bh as i32) as u32,
        ];
        if r[0] >= r[2] || r[1] >= r[3] {
            return;
        }
        self.bake_dirty = Some(match self.bake_dirty {
            Some(d) => [
                d[0].min(r[0]),
                d[1].min(r[1]),
                d[2].max(r[2]),
                d[3].max(r[3]),
            ],
            None => r,
        });
    }

    /// The relief to re-bake now (#587), as world px rectangles (x, y, w, h), clearing it.
    pub(crate) fn take_relief(&mut self) -> Vec<[u32; 4]> {
        let (cw, ch) = self.chunks;
        match self.relief_dirty.replace(Vec::new()) {
            None => vec![[0, 0, cw * CHUNK, ch * CHUNK]],
            Some(cs) => cs
                .into_iter()
                .map(|c| [c as u32 % cw * CHUNK, c as u32 / cw * CHUNK, CHUNK, CHUNK])
                .collect(),
        }
    }

    /// The albedo to re-bake now (#587), as world px rectangles (x, y, w, h), clearing it.
    pub(crate) fn take_albedo(&mut self) -> Vec<[u32; 4]> {
        let (cw, ch) = self.chunks;
        match self.albedo_dirty.replace(Vec::new()) {
            None => vec![[0, 0, cw * CHUNK, ch * CHUNK]],
            Some(mut cs) => {
                cs.sort_unstable();
                cs.dedup();
                cs
            }
            .into_iter()
            .map(|c| [c as u32 % cw * CHUNK, c as u32 / cw * CHUNK, CHUNK, CHUNK])
            .collect(),
        }
    }

    /// The bake texels to render now, clearing them (#587).
    pub(crate) fn take_bake(&mut self) -> Option<[u32; 4]> {
        self.bake_dirty.take()
    }

    /// Upload chunks whose revision changed since the last sync, and recompute the SDF for
    /// them and their neighbours (edge distances cross chunk seams).
    pub fn sync(&mut self, gpu: &Gpu, terrain: &Terrain) -> SyncStats {
        let (cw, ch) = self.chunks;
        let metas = terrain.chunks();
        let mut sdf_dirty = vec![false; metas.len()];
        let mut stats = SyncStats::default();
        let reach = (HALO as u32).div_ceil(CHUNK) as i32; // 1
                                                          // Falling debris is not in the material grid while it falls (§5.2): stamp it into
                                                          // the chunks it overlaps (presentation only), and re-upload the chunks it left.
        let debris: Vec<DebrisView<'_>> = terrain
            .debris()
            .iter()
            .map(|d| {
                let p = d.top_left();
                DebrisView {
                    x: p.x,
                    y: p.y,
                    w: d.width(),
                    h: d.height(),
                    pixels: d.pixels(),
                }
            })
            .collect();
        let k = CHUNK as i32;
        let now: Vec<usize> = (0..metas.len())
            .filter(|&c| {
                let (x0, y0) = ((c as u32 % cw) as i32 * k, (c as u32 / cw) as i32 * k);
                debris.iter().any(|d| d.overlaps(x0, y0, x0 + k, y0 + k))
            })
            .collect();
        for &c in self.stamped.iter().chain(&now) {
            self.seen[c] = None;
        }
        self.stamped = now.clone();
        for (c, meta) in metas.iter().enumerate() {
            if self.seen[c] == Some(meta.revision) {
                continue;
            }
            self.seen[c] = Some(meta.revision);
            if now.contains(&c) {
                let (x0, y0) = ((c as u32 % cw) as i32 * k, (c as u32 / cw) as i32 * k);
                let mut tile = terrain.chunk_pixels(c).to_vec();
                for (i, px) in tile.iter_mut().enumerate() {
                    if *px == 0 {
                        let (x, y) = (
                            x0 + (i as u32 % CHUNK) as i32,
                            y0 + (i as u32 / CHUNK) as i32,
                        );
                        *px = debris
                            .iter()
                            .map(|d| d.at(x, y))
                            .find(|&m| m != 0)
                            .unwrap_or(0);
                    }
                }
                self.write_tile(gpu, &self.mat_tex, c, &tile);
                // Next sync uploads it again (clean, or at the debris' new position).
                self.seen[c] = None;
            } else {
                self.write_tile(gpu, &self.mat_tex, c, terrain.chunk_pixels(c));
            }
            stats.chunks += 1;
            if let Some(d) = &mut self.relief_dirty {
                d.push(c);
            }
            let (cx, cy) = ((c as u32 % cw) as i32, (c as u32 / cw) as i32);
            self.dirty_bake(
                cx * k - BAKE_REACH.0,
                cy * k - BAKE_REACH.1,
                (cx + 1) * k + BAKE_REACH.0,
                (cy + 1) * k + BAKE_REACH.1,
            );
            for dy in -reach..=reach {
                for dx in -reach..=reach {
                    let (nx, ny) = (cx + dx, cy + dy);
                    if nx >= 0 && ny >= 0 && (nx as u32) < cw && (ny as u32) < ch {
                        sdf_dirty[(ny as u32 * cw + nx as u32) as usize] = true;
                    }
                }
            }
        }
        // Compute dirty SDF tiles in parallel (presentation-only work), then upload in order.
        let dirty: Vec<usize> = sdf_dirty
            .iter()
            .enumerate()
            .filter(|(_, d)| **d)
            .map(|(c, _)| c)
            .collect();
        let tiles: Vec<(usize, Vec<u8>)> = {
            use rayon::prelude::*;
            dirty
                .par_iter()
                .map_init(SdfScratch::default, |scratch, &c| {
                    let (cx, cy) = (c as u32 % cw, c as u32 / cw);
                    // `oob`: what an out-of-map neighbour counts as (out of bounds is air).
                    let neighbourhood = |f: fn(&tt_terrain::ChunkMeta) -> bool, oob: bool| {
                        (-1i32..=1).all(|dy| {
                            (-1i32..=1).all(|dx| {
                                let (nx, ny) = (cx as i32 + dx, cy as i32 + dy);
                                if nx < 0 || ny < 0 || nx as u32 >= cw || ny as u32 >= ch {
                                    oob
                                } else {
                                    f(&metas[(ny as u32 * cw + nx as u32) as usize])
                                }
                            })
                        })
                    };
                    let mut out = vec![0u8; CHUNK_PIXELS];
                    let (x0, y0) = (cx as i32 * k - HALO, cy as i32 * k - HALO);
                    let near_debris = debris
                        .iter()
                        .any(|d| d.overlaps(x0, y0, x0 + k + 2 * HALO, y0 + k + 2 * HALO));
                    if near_debris {
                        chunk_sdf(terrain, &debris, cx, cy, scratch, &mut out);
                    } else if neighbourhood(|m| m.is_empty(), true) {
                        // all far-outside: zeros
                    } else if neighbourhood(|m| m.is_full(), false) {
                        out.fill(255);
                    } else {
                        chunk_sdf(terrain, &[], cx, cy, scratch, &mut out);
                    }
                    (c, out)
                })
                .collect()
        };
        for (c, tile) in &tiles {
            self.write_tile(gpu, &self.sdf_tex, *c, tile);
        }
        // The albedo's roots follow the depth, so it re-bakes wherever the field changed.
        if let Some(a) = &mut self.albedo_dirty {
            a.extend(&dirty);
        }
        stats.sdf_chunks = tiles.len() as u32;
        stats
    }
}
