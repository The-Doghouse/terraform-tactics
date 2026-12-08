//! Weather motes (#440): leaves, snow, rain, sand, embers, dust, spores or bubbles drifting
//! with the wind, for atmosphere. Presentation only: drawn procedurally by `motes.wgsl` (no
//! particles, no RNG), from a scroll offset per depth layer that integrates the wind here.
//!
//! Two layers sit behind the terrain (small, faint and hazed toward the sky, with parallax);
//! a sparse third drifts in front of it, fainter still. The theme picks the kind; rain, snow
//! and sandstorms override it while they run, and strong wind turns snow into a blizzard.

use crate::gpu::Gpu;
use bytemuck::{Pod, Zeroable};
use glam::Vec2;

/// What drifts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MoteKind {
    /// Nothing.
    #[default]
    None,
    /// Tumbling leaves (grassland, jungle).
    Leaves,
    /// Snowflakes (arctic, snow events).
    Snow,
    /// Rain streaks (rain events).
    Rain,
    /// Blown sand (desert, sandstorms).
    Sand,
    /// Rising embers and ash (volcanic).
    Embers,
    /// Dust and grit (urban).
    Dust,
    /// Glowing spores (alien).
    Spores,
    /// Rising bubbles (underwater).
    Bubbles,
}

impl MoteKind {
    /// The kind a theme drifts by default.
    pub fn for_theme(id: &str) -> MoteKind {
        match id {
            "grassland" | "jungle" => MoteKind::Leaves,
            "arctic" => MoteKind::Snow,
            "desert" => MoteKind::Sand,
            "volcanic" => MoteKind::Embers,
            "urban" => MoteKind::Dust,
            "alien" => MoteKind::Spores,
            "underwater" => MoteKind::Bubbles,
            _ => MoteKind::None,
        }
    }

    fn index(self) -> f32 {
        self as u8 as f32
    }

    /// `(fall speed px/s, how much the wind carries it, presence 0..1)`.
    fn motion(self) -> (f32, f32, f32) {
        match self {
            MoteKind::None => (0.0, 0.0, 0.0),
            MoteKind::Leaves => (28.0, 1.0, 0.18),
            MoteKind::Snow => (34.0, 0.9, 0.45),
            MoteKind::Rain => (520.0, 0.5, 0.6),
            MoteKind::Sand => (6.0, 1.6, 0.35),
            MoteKind::Embers => (-24.0, 0.6, 0.22),
            MoteKind::Dust => (8.0, 0.9, 0.2),
            MoteKind::Spores => (-6.0, 0.4, 0.25),
            MoteKind::Bubbles => (-30.0, 0.15, 0.2),
        }
    }
}

/// Depth layers: far and mid behind the terrain, near in front of it.
pub const LAYERS: usize = 3;
/// How fast each layer moves relative to the nearest (parallax of speed).
const LAYER_SPEED: [f32; LAYERS] = [0.45, 0.7, 1.0];
/// Wind at full strength (1.0), in px/s for the nearest layer.
const WIND_PX_S: f32 = 260.0;

/// The motes' state: the kind and how far each layer has drifted.
#[derive(Clone, Debug, Default)]
pub struct Motes {
    theme: MoteKind,
    kind: MoteKind,
    /// Drift so far per layer, screen px at the layer's scale.
    scroll: [Vec2; LAYERS],
    /// Current velocity per layer, px/s (for streak direction).
    vel: [Vec2; LAYERS],
    /// Eased wind, −1..1.
    wind: f32,
    /// Eased presence, 0..1, so a change of kind fades rather than pops.
    presence: f32,
}

impl Motes {
    /// The theme's default kind (§6.4).
    pub fn set_theme(&mut self, id: &str) {
        self.theme = MoteKind::for_theme(id);
    }

    /// The kind drifting now.
    pub fn kind(&self) -> MoteKind {
        self.kind
    }

    /// Advance `dt` seconds with the sim's `wind` (−1..1) and any running weather that
    /// overrides the theme.
    pub fn step(&mut self, dt: f32, wind: f32, weather: Option<MoteKind>) {
        let dt = dt.clamp(0.0, 0.25);
        let want = weather.unwrap_or(self.theme);
        // A new kind fades the old out first, then in.
        if want != self.kind {
            self.presence -= dt * 1.5;
            if self.presence <= 0.0 {
                self.presence = 0.0;
                self.kind = want;
            }
        } else {
            let (_, _, p) = self.kind.motion();
            let mut full = if weather.is_some() { p * 1.8 } else { p };
            // A strong wind whips snow and sand into a blizzard or a dust storm.
            if matches!(self.kind, MoteKind::Snow | MoteKind::Sand) {
                full *= 1.0 + 0.9 * self.wind.abs();
            }
            let full = full.min(1.0);
            self.presence += (full - self.presence) * (dt * 1.2).min(1.0);
        }
        self.wind += (wind.clamp(-1.5, 1.5) - self.wind) * (dt * 1.5).min(1.0);
        let (fall, carry, _) = self.kind.motion();
        for (i, k) in LAYER_SPEED.iter().enumerate() {
            let v = Vec2::new(self.wind * WIND_PX_S * carry + 6.0 * carry, fall) * *k;
            self.vel[i] = v;
            self.scroll[i] += v * dt;
            // Keep the offsets small so f32 stays precise; the shader's cells repeat
            // every 4096 px anyway.
            self.scroll[i] = Vec2::new(
                self.scroll[i].x.rem_euclid(4096.0),
                self.scroll[i].y.rem_euclid(4096.0),
            );
        }
    }

    fn uniform(&self) -> MotesUniform {
        let mut layers = [[0.0; 4]; LAYERS];
        for i in 0..LAYERS {
            layers[i] = [
                self.scroll[i].x,
                self.scroll[i].y,
                self.vel[i].x,
                self.vel[i].y,
            ];
        }
        MotesUniform {
            params: [self.kind.index(), self.presence, self.wind, 0.0],
            layers,
            _pad: [0.0; 4],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MotesUniform {
    /// x: kind, y: presence 0..1, z: wind.
    params: [f32; 4],
    /// Per layer: xy scroll, zw velocity (px/s).
    layers: [[f32; 4]; LAYERS],
    _pad: [f32; 4],
}

/// GPU side: the uniform and the two pipelines (behind and in front of the terrain).
pub(crate) struct MotesGpu {
    buffer: wgpu::Buffer,
    bind: wgpu::BindGroup,
    back: wgpu::RenderPipeline,
    front: wgpu::RenderPipeline,
}

impl MotesGpu {
    pub(crate) fn new(
        gpu: &Gpu,
        globals_layout: &wgpu::BindGroupLayout,
        common: &str,
        format: wgpu::TextureFormat,
    ) -> MotesGpu {
        let device = &gpu.device;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("motes"),
            size: size_of::<MotesUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("motes"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("motes"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("motes"),
            source: wgpu::ShaderSource::Wgsl(
                [common, include_str!("../shaders/motes.wgsl")]
                    .concat()
                    .into(),
            ),
        });
        // Premultiplied colour; alpha kept, so motes never count as foreground for lights.
        let blend = wgpu::BlendState {
            color: wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING.color,
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let make = |label, entry, ds| {
            crate::frame::pipeline_ds(
                device,
                label,
                &module,
                "vs_fullscreen",
                entry,
                &[Some(globals_layout), Some(&layout)],
                format,
                Some(blend),
                ds,
            )
        };
        MotesGpu {
            // Drawn in the background pass, under the terrain's stencil (#587).
            back: make(
                "motes behind",
                "fs_motes_back",
                Some(crate::frame::stencil(false)),
            ),
            front: make("motes in front", "fs_motes_front", None),
            buffer,
            bind,
        }
    }

    pub(crate) fn upload(&self, gpu: &Gpu, motes: &Motes) {
        gpu.queue
            .write_buffer(&self.buffer, 0, bytemuck::bytes_of(&motes.uniform()));
    }

    /// Draw the far and mid layers (after the parallax layers, before the terrain).
    pub(crate) fn draw_back(&self, pass: &mut wgpu::RenderPass<'_>, globals: &wgpu::BindGroup) {
        pass.set_pipeline(&self.back);
        pass.set_bind_group(0, globals, &[]);
        pass.set_bind_group(1, &self.bind, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Draw the near layer (after the sprites).
    pub(crate) fn draw_front(&self, pass: &mut wgpu::RenderPass<'_>, globals: &wgpu::BindGroup) {
        pass.set_pipeline(&self.front);
        pass.set_bind_group(0, globals, &[]);
        pass.set_bind_group(1, &self.bind, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn themes_pick_their_motes_and_wind_carries_them() {
        assert_eq!(MoteKind::for_theme("arctic"), MoteKind::Snow);
        assert_eq!(MoteKind::for_theme("underwater"), MoteKind::Bubbles);
        assert_eq!(MoteKind::for_theme("nope"), MoteKind::None);
        let mut m = Motes::default();
        m.set_theme("arctic");
        for _ in 0..240 {
            m.step(1.0 / 60.0, 1.0, None);
        }
        assert_eq!(m.kind(), MoteKind::Snow);
        assert!(m.presence > 0.3, "{}", m.presence);
        // Downwind and falling; the near layer faster than the far.
        assert!(m.vel[2].x > 150.0 && m.vel[2].y > 0.0, "{:?}", m.vel[2]);
        assert!(m.vel[0].x < m.vel[2].x);
        // Bubbles rise.
        let mut b = Motes::default();
        b.set_theme("underwater");
        for _ in 0..240 {
            b.step(1.0 / 60.0, 0.0, None);
        }
        assert!(b.vel[1].y < 0.0);
    }

    #[test]
    fn weather_fades_the_theme_out_and_its_own_kind_in() {
        let mut m = Motes::default();
        m.set_theme("grassland");
        for _ in 0..240 {
            m.step(1.0 / 60.0, 0.2, None);
        }
        assert_eq!(m.kind(), MoteKind::Leaves);
        m.step(1.0 / 60.0, 0.2, Some(MoteKind::Rain));
        assert_eq!(m.kind(), MoteKind::Leaves, "fades out first");
        for _ in 0..240 {
            m.step(1.0 / 60.0, 0.2, Some(MoteKind::Rain));
        }
        assert_eq!(m.kind(), MoteKind::Rain);
        assert!(m.presence > 0.6, "heavier while it rains");
    }
}
