//! Per-frame uniform ring buffer (§10.2 upload pass).

/// A ring of uniform slots for per-draw data addressed by dynamic offsets. Writes are staged
/// on the CPU and uploaded with **one** `write_buffer` per frame.
pub struct UniformRing {
    buffer: wgpu::Buffer,
    staging: Vec<u8>,
    align: u32,
    capacity: u32,
}

impl UniformRing {
    /// A ring with `capacity` bytes, slot alignment from the device limits.
    pub fn new(device: &wgpu::Device, capacity: u32) -> UniformRing {
        let align = device.limits().min_uniform_buffer_offset_alignment.max(16);
        let capacity = capacity.next_multiple_of(align);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniform ring"),
            size: capacity as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        UniformRing {
            buffer,
            staging: Vec::with_capacity(capacity as usize),
            align,
            capacity,
        }
    }

    /// Start a frame: forget last frame's slots.
    pub fn begin_frame(&mut self) {
        self.staging.clear();
    }

    /// Stage `value`; returns its dynamic offset, or `None` if the ring is full.
    pub fn push<T: bytemuck::Pod>(&mut self, value: &T) -> Option<u32> {
        let offset = (self.staging.len() as u32).next_multiple_of(self.align);
        let end = offset as usize + size_of::<T>();
        if end > self.capacity as usize {
            return None;
        }
        self.staging.resize(offset as usize, 0);
        self.staging.extend_from_slice(bytemuck::bytes_of(value));
        Some(offset)
    }

    /// Upload everything staged this frame.
    pub fn flush(&self, queue: &wgpu::Queue) {
        if !self.staging.is_empty() {
            queue.write_buffer(&self.buffer, 0, &self.staging);
        }
    }

    /// The GPU buffer (bind with `has_dynamic_offset: true`).
    pub fn buffer(&self) -> &wgpu::Buffer {
        &self.buffer
    }
}
