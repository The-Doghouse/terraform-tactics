//! Per-pass GPU timings via timestamp queries, read back without stalling.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

/// Measured GPU time of one pass.
#[derive(Clone, Debug, PartialEq)]
pub struct PassTiming {
    /// Pass name.
    pub name: &'static str,
    /// Milliseconds of GPU time.
    pub ms: f32,
}

const MAX_PASSES: u32 = 32;
const RING: usize = 3;

const FREE: u8 = 0;
const PENDING: u8 = 1;
const READY: u8 = 2;

struct Slot {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    names: Vec<&'static str>,
}

/// Records begin/end timestamps per pass and reads them back through a 3-deep ring of
/// mappable buffers, so the CPU never waits on the GPU. Results lag 1–3 frames.
pub(crate) struct GpuTimer {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    slots: Vec<Slot>,
    frame: usize,
    names: Vec<&'static str>,
    period_ns: f32,
    latest: Vec<PassTiming>,
}

impl GpuTimer {
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> GpuTimer {
        let size = (MAX_PASSES * 2) as u64 * 8;
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("pass timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: MAX_PASSES * 2,
        });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("timestamp resolve"),
            size,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let slots = (0..RING)
            .map(|_| Slot {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("timestamp readback"),
                    size,
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                state: Arc::new(AtomicU8::new(FREE)),
                names: Vec::new(),
            })
            .collect();
        GpuTimer {
            queries,
            resolve,
            slots,
            frame: 0,
            names: Vec::new(),
            period_ns: queue.get_timestamp_period(),
            latest: Vec::new(),
        }
    }

    pub(crate) fn begin_frame(&mut self) {
        self.names.clear();
    }

    /// Timestamp writes for the next pass, if capacity remains.
    pub(crate) fn pass(
        &mut self,
        name: &'static str,
    ) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        self.reserve(name)
            .map(|(query_set, b, e)| wgpu::RenderPassTimestampWrites {
                query_set,
                beginning_of_pass_write_index: Some(b),
                end_of_pass_write_index: Some(e),
            })
    }

    /// Reserve one timing entry spanning several passes: returns the query set and the
    /// (begin, end) indices, to be written by the first and last pass of the span.
    pub(crate) fn reserve(&mut self, name: &'static str) -> Option<(&wgpu::QuerySet, u32, u32)> {
        let i = self.names.len() as u32;
        if i >= MAX_PASSES {
            return None;
        }
        self.names.push(name);
        Some((&self.queries, 2 * i, 2 * i + 1))
    }

    /// Resolve this frame's queries into the next free readback slot (skipped if all slots
    /// are still in flight — we drop a sample rather than stall).
    pub(crate) fn resolve(&mut self, encoder: &mut wgpu::CommandEncoder) -> Option<usize> {
        let n = self.names.len() as u32;
        if n == 0 {
            return None;
        }
        let idx = self.frame % RING;
        self.frame += 1;
        let slot = &mut self.slots[idx];
        if slot.state.load(Ordering::Acquire) != FREE {
            return None;
        }
        encoder.resolve_query_set(&self.queries, 0..2 * n, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &slot.buffer, 0, (2 * n) as u64 * 8);
        slot.names.clone_from(&self.names);
        Some(idx)
    }

    /// After submission: start mapping the slot used this frame.
    pub(crate) fn after_submit(&mut self, used: Option<usize>) {
        if let Some(idx) = used {
            let slot = &self.slots[idx];
            slot.state.store(PENDING, Ordering::Release);
            let state = slot.state.clone();
            slot.buffer.map_async(wgpu::MapMode::Read, .., move |r| {
                state.store(if r.is_ok() { READY } else { FREE }, Ordering::Release);
            });
        }
    }

    /// Collect any finished readbacks (non-blocking).
    pub(crate) fn collect(&mut self, device: &wgpu::Device) {
        let _ = device.poll(wgpu::PollType::Poll);
        for slot in &mut self.slots {
            if slot.state.load(Ordering::Acquire) != READY {
                continue;
            }
            if let Ok(view) = slot.buffer.get_mapped_range(..) {
                let stamps: &[u64] = bytemuck::cast_slice(&view[..slot.names.len() * 16]);
                self.latest = slot
                    .names
                    .iter()
                    .enumerate()
                    .map(|(i, &name)| PassTiming {
                        name,
                        ms: stamps[2 * i + 1].saturating_sub(stamps[2 * i]) as f32 * self.period_ns
                            / 1e6,
                    })
                    .collect();
            }
            slot.buffer.unmap();
            slot.state.store(FREE, Ordering::Release);
        }
    }

    pub(crate) fn latest(&self) -> &[PassTiming] {
        &self.latest
    }
}
