//! GPU device setup.

/// Why a GPU could not be initialized.
#[derive(Debug, thiserror::Error)]
pub enum GpuError {
    /// No adapter on any enabled backend (including the software fallback).
    #[error("no suitable GPU adapter found (tried backends {0:?}, then fallback)")]
    NoAdapter(wgpu::Backends),
    /// Device creation failed.
    #[error("device request failed: {0}")]
    Device(#[from] wgpu::RequestDeviceError),
}

/// Instance, adapter, device and queue.
pub struct Gpu {
    /// The wgpu instance (needed by the app to create surfaces).
    pub instance: wgpu::Instance,
    /// Chosen adapter.
    pub adapter: wgpu::Adapter,
    /// Logical device.
    pub device: wgpu::Device,
    /// Submission queue.
    pub queue: wgpu::Queue,
    /// `true` if per-pass GPU timestamps are available.
    pub timestamps: bool,
}

impl Gpu {
    /// Initialize without a surface (tests, screenshots, headless server previews).
    pub fn new_headless() -> Result<Gpu, GpuError> {
        Self::new(|_| None).map(|(gpu, _)| gpu)
    }

    /// Initialize, optionally requiring compatibility with a surface the caller creates from
    /// the instance (`tt-app` passes its window surface). The surface is returned for the
    /// caller to configure. Backends can be forced with the
    /// `WGPU_BACKEND` environment variable (e.g. `vulkan`, `gl`); default is the primary
    /// native backend for the platform (Vulkan / Metal / DX12), then a software fallback.
    pub fn new<'w>(
        make_surface: impl FnOnce(&wgpu::Instance) -> Option<wgpu::Surface<'w>>,
    ) -> Result<(Gpu, Option<wgpu::Surface<'w>>), GpuError> {
        let backends =
            wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY | wgpu::Backends::GL);
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            flags: wgpu::InstanceFlags::from_build_config().with_env(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = make_surface(&instance);
        let request = |fallback: bool| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: fallback,
                compatible_surface: surface.as_ref(),
                ..Default::default()
            }))
        };
        let adapter = request(false)
            .or_else(|_| request(true))
            .map_err(|_| GpuError::NoAdapter(backends))?;

        let wanted = wgpu::Features::TIMESTAMP_QUERY;
        let features = adapter.features() & wanted;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("tt-render device"),
                required_features: features,
                required_limits: adapter.limits(),
                memory_hints: wgpu::MemoryHints::Performance,
                ..Default::default()
            }))?;
        let timestamps = features.contains(wgpu::Features::TIMESTAMP_QUERY);
        Ok((
            Gpu {
                instance,
                adapter,
                device,
                queue,
                timestamps,
            },
            surface,
        ))
    }

    /// Human-readable adapter description.
    pub fn describe(&self) -> String {
        let i = self.adapter.get_info();
        format!("{} ({:?}, {:?})", i.name, i.backend, i.device_type)
    }
}
