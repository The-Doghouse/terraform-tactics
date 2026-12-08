//! Point lights (§10.2 pass 7): explosion flashes and muzzle flashes, drawn additively into
//! the HDR scene in one instanced draw.
//!
//! Lights are presentation only: spawned from `SimEvent`s, aged by the frame clock, never
//! read back by the sim. A light *illuminates* what is already in the scene — the pass
//! blends `scene × (1 + light)` — so terrain, worms and sky near a blast brighten in their
//! own colours instead of being painted over with fog; the bloom pass supplies the halo.
//!
//! [`LightState`] also tracks the chromatic-aberration pulse, since both are "how hard did
//! things just go bang" and fade on the same clock.

use crate::gpu::Gpu;
use bytemuck::{Pod, Zeroable};
use glam::Vec2;
use tt_proto::SimEvent;

/// Most lights drawn per frame. Beyond this the faintest are dropped.
pub const MAX_LIGHTS: usize = 64;

/// One light: a radial falloff `(1 - d²/r²)²` scaled by `color`, fading out over `life`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointLight {
    /// Centre (world px).
    pub pos: Vec2,
    /// Radius of influence (world px).
    pub radius: f32,
    /// Linear HDR colour at full strength (values above 1 are expected).
    pub color: [f32; 3],
    /// Frame time it was spawned (seconds).
    pub born: f32,
    /// Seconds until fully faded. `f32::INFINITY` makes a steady light.
    pub life: f32,
}

impl PointLight {
    /// Strength in `[0, 1]` at `now`: a fast attack then a quadratic fade.
    pub fn strength(&self, now: f32) -> f32 {
        let age = now - self.born;
        if age < 0.0 || age >= self.life {
            return 0.0;
        }
        if self.life.is_infinite() {
            return 1.0;
        }
        let t = age / self.life;
        let attack = (age / 0.02).min(1.0);
        attack * (1.0 - t) * (1.0 - t)
    }
}

/// Firelight (#551): flames bucketed into 40-px cells, a warm light per cell that grows with
/// how many burn there and how much burn they have left, flickering with `time` (at most
/// `max`, the brightest first). Steady lights: pass them with the lava's to
/// [`LightState::set_steady`] each frame.
pub fn fire_lights(fires: &[crate::scene::FireSnap], time: f32, max: usize) -> Vec<PointLight> {
    const CELL: f32 = 40.0;
    let mut cells: std::collections::BTreeMap<(i32, i32), (Vec2, f32, u32)> = Default::default();
    for f in fires {
        let key = (
            (f.pos.x / CELL).floor() as i32,
            (f.pos.y / CELL).floor() as i32,
        );
        let e = cells.entry(key).or_insert((Vec2::ZERO, 0.0, 0));
        e.0 += f.pos;
        e.1 += f.burn.clamp(0.0, 1.0);
        e.2 += 1;
    }
    let mut out: Vec<PointLight> = cells
        .into_iter()
        .map(|((cx, cy), (sum, burn, n))| {
            let phase = time * 13.0 + (cx * 7 + cy * 13) as f32;
            let flick = 0.85 + 0.1 * phase.sin() + 0.05 * (phase * 2.7).sin();
            let heat = (burn / n as f32).sqrt() * (n as f32).sqrt().min(2.5) * flick;
            PointLight {
                pos: sum / n as f32 - Vec2::new(0.0, 4.0),
                radius: (26.0 + 10.0 * (n as f32).sqrt()).min(60.0),
                color: [0.7 * heat, 0.32 * heat, 0.08 * heat],
                born: 0.0,
                life: f32::INFINITY,
            }
        })
        .collect();
    out.sort_by(|a, b| b.color[0].total_cmp(&a.color[0]));
    out.truncate(max);
    out
}

/// Lava glow: sample the visible terrain on a 16-px grid, bucket lava into 96-px cells,
/// and make a warm light per cell scaled by how much lava it holds (at most `max`, the
/// fullest first). `view` is the visible world rectangle.
pub fn lava_lights(
    terrain: &tt_terrain::Terrain,
    view: (Vec2, Vec2),
    max: usize,
) -> Vec<PointLight> {
    const STEP: i32 = 16;
    const CELL: i32 = 96;
    let lava = tt_terrain::materials::LAVA;
    let (w, h) = (terrain.width() as i32, terrain.height() as i32);
    let (x0, y0) = (
        (view.0.x as i32).max(0) / CELL * CELL,
        (view.0.y as i32).max(0) / CELL * CELL,
    );
    let (x1, y1) = ((view.1.x as i32).min(w), (view.1.y as i32).min(h));
    let mut out = Vec::new();
    let per_cell = (CELL / STEP) * (CELL / STEP);
    let mut cy = y0;
    while cy < y1 {
        let mut cx = x0;
        while cx < x1 {
            let (mut n, mut sx, mut sy) = (0, 0i64, 0i64);
            for y in (cy..(cy + CELL).min(h)).step_by(STEP as usize) {
                for x in (cx..(cx + CELL).min(w)).step_by(STEP as usize) {
                    if terrain.material_at(x, y) == lava {
                        n += 1;
                        sx += x as i64;
                        sy += y as i64;
                    }
                }
            }
            if n > 0 {
                let k = n as f32 / per_cell as f32;
                out.push(PointLight {
                    pos: Vec2::new(sx as f32 / n as f32, sy as f32 / n as f32),
                    radius: 70.0 + 90.0 * k,
                    color: [1.8 * (0.4 + k), 0.7 * (0.4 + k), 0.15],
                    born: 0.0,
                    life: f32::INFINITY,
                });
            }
            cx += CELL;
        }
        cy += CELL;
    }
    out.sort_by(|a, b| b.radius.total_cmp(&a.radius));
    out.truncate(max);
    out
}

/// Per-light GPU record (32 bytes, `std140`-compatible).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct LightGpu {
    /// xy: centre (world px), z: radius (world px), w: unused.
    pub pos_radius: [f32; 4],
    /// rgb: colour × strength, a: unused.
    pub color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LightBlock {
    lights: [LightGpu; MAX_LIGHTS],
}

/// CPU light list + aberration pulse.
#[derive(Clone, Debug, Default)]
pub struct LightState {
    lights: Vec<PointLight>,
    /// Lights recomputed every frame (lava glow), drawn at full strength.
    steady: Vec<PointLight>,
    /// `(born, amount)` of the strongest recent aberration pulse.
    pulse: (f32, f32),
    /// `(where, born, strength)` of the last nuclear blast's zoom blur (#590).
    blur: Option<(glam::Vec2, f32, f32)>,
    /// Hot air over fresh blasts (#550): `(where, radius, born, strength)`.
    heat: Vec<(glam::Vec2, f32, f32, f32)>,
    /// Each weapon's blast style, by `WeaponId` (#512): its light's colours.
    pub blast_styles: Vec<crate::blasts::Style>,
}

/// Seconds an aberration pulse takes to fade.
const PULSE_S: f32 = 0.35;
/// Seconds a nuclear blast's zoom blur takes to fade (#590).
pub const BLUR_S: f32 = 0.7;
/// Seconds the air over a blast shimmers (#550).
pub const HEAT_S: f32 = 2.2;

fn v2(v: tt_proto::Vec2Fx) -> Vec2 {
    let f = crate::scene::to_f32;
    Vec2::new(f(v.x), f(v.y))
}

impl LightState {
    /// Spawn lights (and aberration) for this frame's sim events, stamped at `now`.
    pub fn on_events<'a>(&mut self, events: impl IntoIterator<Item = &'a SimEvent>, now: f32) {
        for e in events {
            match e {
                SimEvent::Explosion {
                    pos,
                    radius,
                    shake,
                    weapon,
                } => {
                    let r = crate::scene::to_f32(*radius).clamp(4.0, 400.0);
                    let s = crate::scene::to_f32(*shake).clamp(0.0, 1.0);
                    // A hot core plus a wider, longer wash, in the blast's colours (#512).
                    let style = weapon
                        .and_then(|w| self.blast_styles.get(w.0 as usize).copied())
                        .unwrap_or_default();
                    let (core, wash) = style.light();
                    let long = if style == crate::blasts::Style::Nuclear {
                        3.0
                    } else {
                        1.0
                    };
                    self.push(PointLight {
                        pos: v2(*pos),
                        radius: r * 2.0,
                        color: core,
                        born: now,
                        life: 0.18 * long,
                    });
                    self.push(PointLight {
                        pos: v2(*pos),
                        // The wash stays near the blast (#162: 4.5 radii lit a third of
                        // a zoomed-in frame).
                        radius: r * 3.0,
                        color: wash,
                        born: now,
                        life: 0.6 * long,
                    });
                    self.add_pulse(now, 0.35 + 0.65 * s);
                    // The air over it shimmers for a while (#550).
                    let h = style.heat();
                    if h > 0.0 {
                        self.heat
                            .push((v2(*pos) - Vec2::new(0.0, r * 0.4), r * 1.6, now, h));
                    }
                    // A nuclear blast smears the picture outward from it for a moment.
                    if style == crate::blasts::Style::Nuclear {
                        self.blur = Some((v2(*pos), now, 1.0));
                    }
                }
                // Where a ray struck (#511): a quick small flash.
                SimEvent::Ray { to, end, .. } if *end != tt_proto::RayEnd::Nothing => {
                    self.push(PointLight {
                        pos: v2(*to),
                        radius: 28.0,
                        color: [2.2, 1.9, 1.5],
                        born: now,
                        life: 0.08,
                    })
                }
                SimEvent::Fired { pos, .. } => self.push(PointLight {
                    pos: v2(*pos),
                    radius: 48.0,
                    color: [2.5, 1.9, 1.0],
                    born: now,
                    life: 0.09,
                }),
                _ => {}
            }
        }
    }

    /// Replace the steady lights (call each frame, e.g. with [`lava_lights`]).
    pub fn set_steady(&mut self, lights: Vec<PointLight>) {
        self.steady = lights;
    }

    /// Add a light (lava glow, flares, …).
    pub fn push(&mut self, light: PointLight) {
        self.lights.push(light);
    }

    fn add_pulse(&mut self, now: f32, amount: f32) {
        if amount >= self.aberration(now) {
            self.pulse = (now, amount.min(1.0));
        }
    }

    /// Chromatic-aberration strength in `[0, 1]` at `now`.
    pub fn aberration(&self, now: f32) -> f32 {
        let age = now - self.pulse.0;
        if !(0.0..PULSE_S).contains(&age) {
            return 0.0;
        }
        let t = 1.0 - age / PULSE_S;
        self.pulse.1 * t * t
    }

    /// The zoom blur now (#590): where it centres (world px) and how strong, 0..1, easing
    /// out over [`BLUR_S`].
    pub fn zoom_blur(&self, now: f32) -> Option<(glam::Vec2, f32)> {
        let (at, born, k) = self.blur?;
        let age = now - born;
        if !(0.0..BLUR_S).contains(&age) {
            return None;
        }
        let t = 1.0 - age / BLUR_S;
        Some((at, k * t * t))
    }

    /// The hot spots to shimmer now (#550), strongest first, at most `n`: fresh blasts
    /// (fading over [`HEAT_S`]) and the steady lights of lava and fire, as
    /// `(where, radius, strength)` in world px.
    pub fn heat(&mut self, now: f32, n: usize) -> Vec<(Vec2, f32, f32)> {
        self.heat.retain(|h| now - h.2 < HEAT_S);
        let mut out: Vec<(Vec2, f32, f32)> = self
            .heat
            .iter()
            .map(|&(at, r, born, k)| {
                let t = (now - born) / HEAT_S;
                // Builds over the first tenth, then dies away.
                let env = (t * 10.0).min(1.0) * (1.0 - t) * (1.0 - t);
                (at, r, k * env)
            })
            .chain(
                self.steady
                    .iter()
                    // Warm steady lights only (lava, fire): red over blue.
                    .filter(|l| l.color[0] > l.color[2] * 1.5)
                    .map(|l| (l.pos - Vec2::new(0.0, l.radius * 0.3), l.radius * 0.9, 0.35)),
            )
            .filter(|h| h.2 > 0.02)
            .collect();
        out.sort_by(|a, b| b.2.total_cmp(&a.2));
        out.truncate(n);
        out
    }

    /// Lights currently alive (including ones that will be culled by [`MAX_LIGHTS`]).
    pub fn len(&self) -> usize {
        self.lights.len()
    }

    /// No lights alive.
    pub fn is_empty(&self) -> bool {
        self.lights.is_empty()
    }

    /// Drop faded lights, then return the brightest [`MAX_LIGHTS`] as GPU records.
    pub fn gather(&mut self, now: f32) -> Vec<LightGpu> {
        self.lights.retain(|l| now - l.born < l.life);
        let mut lit: Vec<(f32, &PointLight)> = self
            .lights
            .iter()
            .map(|l| (l.strength(now), l))
            .chain(self.steady.iter().map(|l| (1.0, l)))
            .filter(|(s, _)| *s > 0.0)
            .collect();
        if lit.len() > MAX_LIGHTS {
            // Brightest first by peak channel × strength × area; ties keep spawn order.
            let key = |(s, l): &(f32, &PointLight)| {
                s * l.color.iter().copied().fold(0.0, f32::max) * l.radius
            };
            lit.sort_by(|a, b| key(b).total_cmp(&key(a)));
            lit.truncate(MAX_LIGHTS);
        }
        lit.into_iter()
            .map(|(s, l)| LightGpu {
                pos_radius: [l.pos.x, l.pos.y, l.radius, 0.0],
                color: [l.color[0] * s, l.color[1] * s, l.color[2] * s, 0.0],
            })
            .collect()
    }
}

/// GPU side: one uniform block of [`MAX_LIGHTS`] lights, one pipeline, one draw.
pub(crate) struct LightGpuPass {
    buffer: wgpu::Buffer,
    bind: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
    count: u32,
    /// The scene copy the lights read foreground coverage from (#162), and the terrain's
    /// edge distance field they shade its relief by (#439).
    scene_layout: wgpu::BindGroupLayout,
    scene_bind: Option<wgpu::BindGroup>,
    scene_view: Option<wgpu::TextureView>,
    sdf_view: wgpu::TextureView,
    sdf_sampler: wgpu::Sampler,
}

impl LightGpuPass {
    pub(crate) fn new(
        gpu: &Gpu,
        globals_layout: &wgpu::BindGroupLayout,
        common: &str,
        format: wgpu::TextureFormat,
    ) -> LightGpuPass {
        let device = &gpu.device;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lights"),
            size: size_of::<LightBlock>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lights"),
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
        // Group 2: a copy of the HDR scene; its alpha is foreground coverage (terrain,
        // sprites, water), 0 on the sky and parallax layers (#162).
        let scene_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lights scene"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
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
        // No terrain yet: a 1-texel field that reads as open air everywhere.
        let empty = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("lights: no terrain"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &empty,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[0u8],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(1),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let sdf_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("lights sdf"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lights"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("lights"),
            source: wgpu::ShaderSource::Wgsl(
                [common, include_str!("../shaders/lights.wgsl")]
                    .concat()
                    .into(),
            ),
        });
        // out = dst + src × dst = scene × (1 + light).
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Dst,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let pipeline = crate::frame::pipeline(
            device,
            "lights",
            &module,
            "vs_light",
            "fs_light",
            &[Some(globals_layout), Some(&layout), Some(&scene_layout)],
            format,
            Some(blend),
        );
        LightGpuPass {
            buffer,
            bind,
            pipeline,
            count: 0,
            scene_layout,
            scene_bind: None,
            scene_view: None,
            sdf_view: empty.create_view(&Default::default()),
            sdf_sampler,
        }
    }

    /// Point the lights at the scene copy (after the targets are made or resized).
    pub(crate) fn set_scene(&mut self, device: &wgpu::Device, scene: wgpu::TextureView) {
        self.scene_view = Some(scene);
        self.rebind(device);
    }

    /// Point the lights at the terrain's edge distance field (when the terrain is made).
    pub(crate) fn set_terrain_sdf(&mut self, device: &wgpu::Device, sdf: wgpu::TextureView) {
        self.sdf_view = sdf;
        self.rebind(device);
    }

    fn rebind(&mut self, device: &wgpu::Device) {
        let Some(scene) = &self.scene_view else {
            return;
        };
        self.scene_bind = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lights scene"),
            layout: &self.scene_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(scene),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&self.sdf_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sdf_sampler),
                },
            ],
        }));
    }

    pub(crate) fn upload(&mut self, gpu: &Gpu, lights: &[LightGpu]) {
        let n = lights.len().min(MAX_LIGHTS);
        self.count = n as u32;
        if n > 0 {
            gpu.queue
                .write_buffer(&self.buffer, 0, bytemuck::cast_slice(&lights[..n]));
        }
    }

    pub(crate) fn has_lights(&self) -> bool {
        self.count > 0
    }

    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, globals: &wgpu::BindGroup) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, globals, &[]);
        pass.set_bind_group(1, &self.bind, &[]);
        let Some(scene) = &self.scene_bind else {
            return;
        };
        pass.set_bind_group(2, scene, &[]);
        pass.draw(0..6, 0..self.count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_blasts_and_lava_shimmer_cold_ones_do_not() {
        // #550.
        let mut l = LightState {
            blast_styles: vec![crate::blasts::Style::Fire, crate::blasts::Style::Ice],
            ..Default::default()
        };
        let blast = |w: u16, x: i32| SimEvent::Explosion {
            pos: tt_proto::Vec2Fx::from_ints(x, 100),
            radius: tt_proto::Fx::from_int(30),
            shake: tt_proto::Fx::from_int(0),
            weapon: Some(tt_proto::WeaponId(w)),
        };
        l.on_events(&[blast(0, 100), blast(1, 300)], 0.0);
        let h = l.heat(0.3, 8);
        assert_eq!(h.len(), 1, "the fire shimmers, the ice doesn't: {h:?}");
        assert!(h[0].0.x == 100.0 && h[0].2 > 0.3);
        assert!(l.heat(HEAT_S + 0.1, 8).is_empty(), "and it dies away");
        l.set_steady(vec![PointLight {
            pos: Vec2::new(50.0, 50.0),
            radius: 40.0,
            color: [3.0, 1.0, 0.2],
            born: 0.0,
            life: f32::INFINITY,
        }]);
        assert_eq!(l.heat(5.0, 8).len(), 1, "lava keeps the air moving");
    }
    use tt_proto::{Fx, Vec2Fx};

    fn boom() -> SimEvent {
        SimEvent::Explosion {
            pos: Vec2Fx::from_ints(100, 50),
            radius: Fx::from_int(44),
            shake: Fx::HALF,
            weapon: None,
        }
    }

    #[test]
    fn explosion_lights_fade_and_expire() {
        let mut s = LightState::default();
        s.on_events(&[boom()], 1.0);
        assert_eq!(s.len(), 2);
        let peak: f32 = s.gather(1.03).iter().map(|l| l.color[0]).sum();
        let later: f32 = s.gather(1.3).iter().map(|l| l.color[0]).sum();
        assert!(peak > later && later > 0.0, "{peak} {later}");
        assert!(s.gather(2.0).is_empty());
        assert!(s.is_empty(), "expired lights are dropped");
    }

    #[test]
    fn weapon_blasts_light_too() {
        let mut s = LightState::default();
        let SimEvent::Explosion {
            pos, radius, shake, ..
        } = boom()
        else {
            unreachable!()
        };
        let e = SimEvent::Explosion {
            pos,
            radius,
            shake,
            weapon: Some(tt_proto::WeaponId(3)),
        };
        s.on_events(&[e], 1.0);
        assert_eq!(
            s.len(),
            2,
            "a weapon's blast lights the scene like any other"
        );
    }

    #[test]
    fn light_count_is_capped_keeping_the_brightest() {
        let mut s = LightState::default();
        for i in 0..(MAX_LIGHTS + 10) {
            s.push(PointLight {
                pos: Vec2::ZERO,
                radius: 10.0 + i as f32,
                color: [1.0; 3],
                born: 0.0,
                life: f32::INFINITY,
            });
        }
        let g = s.gather(0.5);
        assert_eq!(g.len(), MAX_LIGHTS);
        assert!(g.iter().all(|l| l.pos_radius[2] >= 20.0), "dimmest dropped");
    }

    #[test]
    fn lava_pools_glow_and_steady_lights_are_drawn() {
        use tt_terrain::{materials as m, MaterialTable, Terrain};
        let mut t = Terrain::new(512, 256, &MaterialTable::standard());
        for x in 100..200 {
            for y in 200..220 {
                t.set(x, y, m::LAVA);
            }
        }
        t.finish_tick();
        let view = (Vec2::ZERO, Vec2::new(512.0, 256.0));
        let ls = lava_lights(&t, view, 24);
        // Firelight (#551): one light per cluster, brighter with more flames and more burn.
        let flame = |x: f32, burn: f32| crate::scene::FireSnap {
            pos: Vec2::new(x, 100.0),
            burn,
            stuck: true,
            seed: 0,
        };
        let lone = fire_lights(&[flame(10.0, 1.0)], 0.0, 8);
        let crowd = fire_lights(
            &[flame(10.0, 1.0), flame(14.0, 1.0), flame(18.0, 1.0)],
            0.0,
            8,
        );
        let dying = fire_lights(&[flame(10.0, 0.1)], 0.0, 8);
        assert_eq!((lone.len(), crowd.len()), (1, 1), "clustered");
        assert!(crowd[0].color[0] > lone[0].color[0] && crowd[0].radius > lone[0].radius);
        assert!(dying[0].color[0] < lone[0].color[0], "guttering flames dim");
        assert_eq!(
            fire_lights(&[flame(10.0, 1.0), flame(300.0, 1.0)], 0.0, 1).len(),
            1
        );
        assert!(!ls.is_empty() && ls.len() <= 24);
        assert!(ls.iter().all(|l| (100.0..200.0).contains(&l.pos.x)));
        assert!(lava_lights(&t, (Vec2::new(300.0, 0.0), Vec2::new(512.0, 256.0)), 24).is_empty());
        let mut s = LightState::default();
        s.set_steady(ls.clone());
        assert_eq!(s.gather(5.0).len(), ls.len(), "steady lights never fade");
    }

    #[test]
    fn aberration_pulses_then_decays() {
        let mut s = LightState::default();
        assert_eq!(s.aberration(0.0), 0.0);
        s.on_events(&[boom()], 2.0);
        let a = s.aberration(2.0);
        assert!(a > 0.5 && a <= 1.0, "{a}");
        assert!(s.aberration(2.2) < a);
        assert_eq!(s.aberration(2.0 + PULSE_S + 0.01), 0.0);
        // A weaker event mid-pulse does not cut the stronger one short.
        s.on_events(
            &[SimEvent::Explosion {
                pos: Vec2Fx::from_ints(0, 0),
                radius: Fx::from_int(5),
                shake: Fx::ZERO,
                weapon: None,
            }],
            2.01,
        );
        assert!(s.aberration(2.01) > 0.5);
    }
}
