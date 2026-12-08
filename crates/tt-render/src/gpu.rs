//! GPU device setup.

/// Why a GPU could not be initialized.
#[derive(Debug, thiserror::Error)]
pub enum GpuError {
    /// No adapter on any enabled backend (including the software fallback).
    #[error("no suitable GPU adapter found (tried backends {0:?}, then fallback)")]
    NoAdapter(wgpu::Backends),
    /// The browser has no WebGPU (`navigator.gpu` is missing or gave no adapter).
    #[error("this browser doesn't support WebGPU; try a current Chrome, Edge, Safari or Firefox")]
    NoWebGpu,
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
    /// `true` if compute shaders and storage buffers in vertex shaders work (not on WebGL2,
    /// #376): the GPU particle pool needs both.
    pub compute: bool,
}

impl Gpu {
    /// Initialize without a surface (tests, screenshots, headless server previews).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new_headless() -> Result<Gpu, GpuError> {
        Self::new(|_| None).map(|(gpu, _)| gpu)
    }

    /// Initialize, optionally requiring compatibility with a surface the caller creates from
    /// the instance (`tt-app` passes its window surface). The surface is returned for the
    /// caller to configure. Blocks on [`Gpu::new_async`], so it is native only: a browser
    /// can't block its main thread and must await `new_async`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new<'w>(
        make_surface: impl FnOnce(&wgpu::Instance) -> Option<wgpu::Surface<'w>>,
    ) -> Result<(Gpu, Option<wgpu::Surface<'w>>), GpuError> {
        pollster::block_on(Self::new_async(make_surface))
    }

    /// The backends to try. Native: the `WGPU_BACKEND` environment variable (e.g. `vulkan`,
    /// `gl`), else the primary backend for the platform (Vulkan / Metal / DX12) plus GL, then
    /// a software fallback. Browser: WebGPU, else WebGL2 (#376).
    pub fn backends() -> wgpu::Backends {
        if cfg!(target_arch = "wasm32") {
            wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL
        } else {
            wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY | wgpu::Backends::GL)
        }
    }

    /// [`Gpu::new`] as a future, for the browser (`wasm_bindgen_futures::spawn_local`).
    pub async fn new_async<'w>(
        make_surface: impl FnOnce(&wgpu::Instance) -> Option<wgpu::Surface<'w>>,
    ) -> Result<(Gpu, Option<wgpu::Surface<'w>>), GpuError> {
        Self::new_async_with(Self::backends(), make_surface).await
    }

    /// [`Gpu::new_async`] on chosen backends (the web build's `?webgl` forces WebGL2).
    pub async fn new_async_with<'w>(
        backends: wgpu::Backends,
        make_surface: impl FnOnce(&wgpu::Instance) -> Option<wgpu::Surface<'w>>,
    ) -> Result<(Gpu, Option<wgpu::Surface<'w>>), GpuError> {
        // In the browser, exactly one of WebGPU and WebGL2: a canvas holds one kind of
        // context, so an instance with both can draw through the wrong one. WebGPU when it
        // gives an adapter, else WebGL2.
        #[cfg(target_arch = "wasm32")]
        let backends = if backends.contains(wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL) {
            if wgpu::util::is_browser_webgpu_supported().await {
                wgpu::Backends::BROWSER_WEBGPU
            } else {
                wgpu::Backends::GL
            }
        } else {
            backends
        };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            flags: wgpu::InstanceFlags::from_build_config().with_env(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = make_surface(&instance);
        let options = |fallback: bool| wgpu::RequestAdapterOptions {
            // `WGPU_POWER_PREF=low` picks the integrated GPU, to measure there (#587).
            power_preference: wgpu::PowerPreference::from_env()
                .unwrap_or(wgpu::PowerPreference::HighPerformance),
            force_fallback_adapter: fallback,
            compatible_surface: surface.as_ref(),
            ..Default::default()
        };
        let adapter = match instance.request_adapter(&options(false)).await {
            Ok(a) => a,
            Err(_) if cfg!(target_arch = "wasm32") => return Err(GpuError::NoWebGpu),
            Err(_) => instance
                .request_adapter(&options(true))
                .await
                .map_err(|_| GpuError::NoAdapter(backends))?,
        };

        // Timestamps are optional: per-pass timings are empty without them (§17 perf).
        // Packed float render targets halve the bloom chain's bandwidth (#587).
        let wanted = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::RG11B10UFLOAT_RENDERABLE;
        let features = adapter.features() & wanted;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("tt-render device"),
                required_features: features,
                required_limits: adapter.limits(),
                memory_hints: wgpu::MemoryHints::Performance,
                ..Default::default()
            })
            .await?;
        let timestamps = features.contains(wgpu::Features::TIMESTAMP_QUERY);
        let downlevel = adapter.get_downlevel_capabilities();
        let compute = downlevel
            .flags
            .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
            && device.limits().max_storage_buffers_per_shader_stage > 0;
        Ok((
            Gpu {
                instance,
                adapter,
                device,
                queue,
                timestamps,
                compute,
            },
            surface,
        ))
    }

    /// The bloom chain's format (#587): packed `Rg11b10Ufloat` (4 bytes a texel; bloom
    /// is never negative and needs no alpha) where it can be rendered to, else half floats.
    pub fn bloom_format(&self) -> wgpu::TextureFormat {
        if self
            .device
            .features()
            .contains(wgpu::Features::RG11B10UFLOAT_RENDERABLE)
        {
            wgpu::TextureFormat::Rg11b10Ufloat
        } else {
            wgpu::TextureFormat::Rgba16Float
        }
    }

    /// Human-readable adapter description.
    pub fn describe(&self) -> String {
        let i = self.adapter.get_info();
        format!("{} ({:?}, {:?})", i.name, i.backend, i.device_type)
    }
}

/// A render pass that draws into `view` after `load` (a clear or the existing contents),
/// timed with `timestamps` when GPU timing is on.
/// [`color_pass`] with a stencil attachment, cleared to 0 (#587: the background skips what
/// the terrain covers).
pub(crate) fn color_stencil_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    label: &str,
    view: &wgpu::TextureView,
    stencil: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
) -> wgpu::RenderPass<'e> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: stencil,
            depth_ops: None,
            stencil_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(0),
                store: wgpu::StoreOp::Discard,
            }),
        }),
        timestamp_writes: timestamps,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

pub(crate) fn color_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    label: &str,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
) -> wgpu::RenderPass<'e> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: timestamps,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}
