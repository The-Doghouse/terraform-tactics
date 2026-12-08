//! [`Terrain`] storage, chunk metadata and hashing.

use crate::debris::FallingDebris;
use crate::material::{MaterialFlags, MaterialTable};
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;
use tt_proto::{IVec2, MaterialId};

/// Chunk edge length in pixels.
pub const CHUNK: u32 = 128;
/// Pixels per chunk.
pub const CHUNK_PIXELS: usize = (CHUNK * CHUNK) as usize;
const SHIFT: u32 = 7; // log2(CHUNK)
const MASK: u32 = CHUNK - 1;
/// Coarse cell edge (pixels): one occupancy bit per 8×8 cell, 16×16 cells per chunk.
pub(crate) const CELL: u32 = 8;
const CELLS_PER_ROW: u32 = CHUNK / CELL; // 16

bitflags::bitflags! {
    /// Map edges that are indestructible walls: out-of-bounds pixels on these sides read as
    /// solid bedrock. Unflagged sides are open air (falling off the bottom means the sea).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub struct BorderFlags: u8 {
        /// x < 0.
        const LEFT   = 1 << 0;
        /// x >= width.
        const RIGHT  = 1 << 1;
        /// y < 0 (cavern roof).
        const TOP    = 1 << 2;
        /// y >= height.
        const BOTTOM = 1 << 3;
    }
}

/// Per-chunk metadata (§5.1).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChunkMeta {
    /// Bumped (wrapping) on every change to the chunk's pixels. Consumers (renderer upload,
    /// distance-field rebuild) compare against the revision they last saw.
    pub revision: u32,
    /// Number of non-air pixels.
    pub solid_count: u32,
    /// One bit per 8×8 cell: set if the cell has any non-air pixel. Bit `cy * 16 + cx`.
    pub coarse: [u64; 4],
    /// Content hash of the chunk's pixels, valid unless `stale`.
    hash: u64,
    stale: bool,
}

impl ChunkMeta {
    /// No non-air pixels.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.solid_count == 0
    }

    /// Every pixel non-air.
    #[inline]
    pub fn is_full(&self) -> bool {
        self.solid_count as usize == CHUNK_PIXELS
    }

    /// Coarse bit for local cell `(cx, cy)` in `0..16`.
    #[inline]
    pub fn cell_occupied(&self, cx: u32, cy: u32) -> bool {
        let bit = cy * CELLS_PER_ROW + cx;
        self.coarse[(bit >> 6) as usize] & (1u64 << (bit & 63)) != 0
    }
}

/// The destructible world grid (§5).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terrain {
    width: u32,
    height: u32,
    chunks_x: u32,
    chunks_y: u32,
    /// Tiled pixel storage: chunk-major, row-major within a chunk.
    pixels: Box<[u8]>,
    chunks: Box<[ChunkMeta]>,
    /// Length 256, indexed by material id (a boxed slice: serde has no impl for [T; 256]).
    flags: Box<[MaterialFlags]>,
    /// Sea level: pixels with `y >= water_level` are underwater.
    pub water_level: Fx,
    /// Indestructible map edges.
    pub border: BorderFlags,
    /// Falling bodies (§5.2), in creation order. See [`crate::FallingDebris`].
    pub(crate) debris: Vec<FallingDebris>,
    /// Serial for the next falling body.
    pub(crate) debris_serial: u32,
    /// Grains that may move (#521), keyed `(u32::MAX − y, x)`: bottom-up, then left to
    /// right. See the `grains` module.
    #[serde(default)]
    pub(crate) grains: alloc::collections::BTreeSet<(u32, u32)>,
}

impl Terrain {
    /// An all-air terrain. Dimensions are clamped to at least 1 px; storage is padded to
    /// whole chunks (padding is never writable and reads as out-of-bounds).
    pub fn new(width: u32, height: u32, materials: &MaterialTable) -> Terrain {
        let (width, height) = (width.max(1), height.max(1));
        let chunks_x = width.div_ceil(CHUNK);
        let chunks_y = height.div_ceil(CHUNK);
        let n = (chunks_x * chunks_y) as usize;
        let mut t = Terrain {
            width,
            height,
            chunks_x,
            chunks_y,
            pixels: vec![0u8; n * CHUNK_PIXELS].into_boxed_slice(),
            chunks: vec![ChunkMeta::default(); n].into_boxed_slice(),
            flags: materials.flag_table().to_vec().into_boxed_slice(),
            water_level: Fx::from_int(height as i32),
            border: BorderFlags::empty(),
            debris: Vec::new(),
            debris_serial: 0,
            grains: alloc::collections::BTreeSet::new(),
        };
        for c in 0..n {
            t.rehash_chunk(c);
        }
        t
    }

    /// Width in pixels.
    #[inline]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[inline]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Chunks per row.
    #[inline]
    pub fn chunks_x(&self) -> u32 {
        self.chunks_x
    }

    /// Chunk rows.
    #[inline]
    pub fn chunks_y(&self) -> u32 {
        self.chunks_y
    }

    /// Metadata of chunk `(cx, cy)`.
    #[inline]
    pub fn chunk(&self, cx: u32, cy: u32) -> &ChunkMeta {
        &self.chunks[(cy * self.chunks_x + cx) as usize]
    }

    /// All chunk metadata, index `cy * chunks_x + cx`.
    #[inline]
    pub fn chunks(&self) -> &[ChunkMeta] {
        &self.chunks
    }

    /// The 128×128 material bytes of chunk index `c` (row-major), ready for a GPU upload
    /// as an `R8Uint` tile.
    #[inline]
    pub fn chunk_pixels(&self, c: usize) -> &[u8] {
        &self.pixels[c * CHUNK_PIXELS..(c + 1) * CHUNK_PIXELS]
    }

    /// Flags for a material id.
    #[inline]
    pub fn material_flags(&self, m: MaterialId) -> MaterialFlags {
        self.flags[m.0 as usize]
    }

    #[inline]
    pub(crate) fn in_bounds(&self, x: i32, y: i32) -> bool {
        (x as u32) < self.width && (y as u32) < self.height
    }

    /// Storage index of an in-bounds pixel.
    #[inline]
    pub(crate) fn index(&self, x: u32, y: u32) -> usize {
        let c = (y >> SHIFT) * self.chunks_x + (x >> SHIFT);
        ((c as usize) << (2 * SHIFT)) | (((y & MASK) << SHIFT) | (x & MASK)) as usize
    }

    /// Material at `(x, y)`; out-of-bounds is air, or bedrock on a flagged border.
    #[inline]
    pub fn material_at(&self, x: i32, y: i32) -> MaterialId {
        if self.in_bounds(x, y) {
            MaterialId(self.pixels[self.index(x as u32, y as u32)])
        } else if self.oob_solid(x, y) {
            crate::materials::BEDROCK
        } else {
            MaterialId::AIR
        }
    }

    #[inline]
    pub(crate) fn oob_solid(&self, x: i32, y: i32) -> bool {
        (x < 0 && self.border.contains(BorderFlags::LEFT))
            || (x >= self.width as i32 && self.border.contains(BorderFlags::RIGHT))
            || (y < 0 && self.border.contains(BorderFlags::TOP))
            || (y >= self.height as i32 && self.border.contains(BorderFlags::BOTTOM))
    }

    /// `true` if `(x, y)` collides (solid, non-liquid material, or a flagged border).
    #[inline]
    pub fn is_solid(&self, x: i32, y: i32) -> bool {
        if self.in_bounds(x, y) {
            self.flags[self.pixels[self.index(x as u32, y as u32)] as usize]
                .contains(MaterialFlags::SOLID)
        } else {
            self.oob_solid(x, y)
        }
    }

    /// Alias of [`Terrain::is_solid`] matching the §5.3 name.
    #[inline]
    pub fn solid_at(&self, x: i32, y: i32) -> bool {
        self.is_solid(x, y)
    }

    /// Set one pixel (clipped to bounds). Prefer the bulk operations for anything larger.
    pub fn set(&mut self, x: i32, y: i32, m: MaterialId) -> bool {
        if !self.in_bounds(x, y) {
            return false;
        }
        let changed = self.write_span(y as u32, x as u32, x as u32, |_| m.0);
        if changed > 0 {
            self.refresh_coarse(IVec2::new(x, y), IVec2::new(x + 1, y + 1));
        }
        changed > 0
    }

    /// Fill every pixel from `f(x, y)` (mapgen). Rebuilds all metadata.
    pub fn fill_with(&mut self, mut f: impl FnMut(i32, i32) -> MaterialId) {
        for y in 0..self.height {
            for x in 0..self.width {
                let i = self.index(x, y);
                self.pixels[i] = f(x as i32, y as i32).0;
            }
        }
        self.rebuild_meta();
    }

    /// Recompute every chunk's metadata from pixels (after bulk edits).
    pub fn rebuild_meta(&mut self) {
        for c in 0..self.chunks.len() {
            let px = &self.pixels[c * CHUNK_PIXELS..(c + 1) * CHUNK_PIXELS];
            let solid = px.iter().filter(|&&p| p != 0).count() as u32;
            let meta = &mut self.chunks[c];
            meta.solid_count = solid;
            meta.revision = meta.revision.wrapping_add(1);
            meta.stale = true;
        }
        let (w, h) = (self.width as i32, self.height as i32);
        self.refresh_coarse(IVec2::new(0, 0), IVec2::new(w, h));
        self.finish_tick();
    }

    /// Apply `op` to pixels `x0..=x1` of row `y` (in bounds, `x0 <= x1`), maintaining
    /// `solid_count`, `revision` and staleness. Returns the number of pixels changed.
    /// The caller must call [`Terrain::refresh_coarse`] for the affected rectangle.
    #[inline]
    pub(crate) fn write_span(
        &mut self,
        y: u32,
        x0: u32,
        x1: u32,
        mut op: impl FnMut(u8) -> u8,
    ) -> u32 {
        let mut changed = 0;
        let mut x = x0;
        while x <= x1 {
            // One contiguous run per chunk.
            let run_end = (x | MASK).min(x1);
            let c = ((y >> SHIFT) * self.chunks_x + (x >> SHIFT)) as usize;
            let base = self.index(x, y);
            let len = (run_end - x + 1) as usize;
            let mut delta: i32 = 0;
            let mut run_changed = 0;
            for p in &mut self.pixels[base..base + len] {
                let old = *p;
                let new = op(old);
                if new != old {
                    delta += (new != 0) as i32 - (old != 0) as i32;
                    *p = new;
                    run_changed += 1;
                }
            }
            if run_changed > 0 {
                let meta = &mut self.chunks[c];
                meta.solid_count = (meta.solid_count as i32 + delta) as u32;
                meta.revision = meta.revision.wrapping_add(1);
                meta.stale = true;
                changed += run_changed;
            }
            x = run_end + 1;
        }
        changed
    }

    /// Recompute coarse occupancy bits for every 8×8 cell overlapping `[min, max)`.
    pub(crate) fn refresh_coarse(&mut self, min: IVec2, max: IVec2) {
        let x0 = min.x.max(0) as u32 / CELL;
        let y0 = min.y.max(0) as u32 / CELL;
        let x1 = (max.x.min(self.width as i32) - 1).max(0) as u32 / CELL;
        let y1 = (max.y.min(self.height as i32) - 1).max(0) as u32 / CELL;
        if max.x <= min.x || max.y <= min.y {
            return;
        }
        for cy in y0..=y1 {
            for cx in x0..=x1 {
                let (px, py) = (cx * CELL, cy * CELL);
                let mut any = 0u64;
                for row in 0..CELL {
                    let i = self.index(px, py + row);
                    let mut w = [0u8; 8];
                    w.copy_from_slice(&self.pixels[i..i + 8]);
                    any |= u64::from_le_bytes(w);
                }
                let c = ((py >> SHIFT) * self.chunks_x + (px >> SHIFT)) as usize;
                let bit = ((py & MASK) / CELL) * CELLS_PER_ROW + (px & MASK) / CELL;
                let word = &mut self.chunks[c].coarse[(bit >> 6) as usize];
                if any != 0 {
                    *word |= 1u64 << (bit & 63);
                } else {
                    *word &= !(1u64 << (bit & 63));
                }
            }
        }
    }

    /// `true` if the 8×8 cell containing in-bounds pixel `(x, y)` has any non-air pixel.
    #[inline]
    pub(crate) fn cell_occupied_at(&self, x: u32, y: u32) -> bool {
        let c = &self.chunks[((y >> SHIFT) * self.chunks_x + (x >> SHIFT)) as usize];
        c.cell_occupied((x & MASK) / CELL, (y & MASK) / CELL)
    }

    // ------------------------------------------------------------------ hashing

    fn rehash_chunk(&mut self, c: usize) {
        let px = &self.pixels[c * CHUNK_PIXELS..(c + 1) * CHUNK_PIXELS];
        let meta = &mut self.chunks[c];
        meta.hash = hash_bytes(px);
        meta.stale = false;
    }

    /// End-of-tick bookkeeping: rehash chunks changed this tick. `tt-sim` calls this once
    /// per `World::step`, so many carves in one tick cost one rehash per touched chunk.
    pub fn finish_tick(&mut self) {
        for c in 0..self.chunks.len() {
            if self.chunks[c].stale {
                self.rehash_chunk(c);
            }
        }
    }

    /// Hash of all gameplay-relevant terrain state (dimensions, water, border, material
    /// flags, every pixel, falling debris), for `World::checksum`. Exact even if
    /// [`Terrain::finish_tick`] has not run (stale chunks are hashed on the fly).
    pub fn state_hash(&self) -> u128 {
        let mut h = Fnv128::new();
        h.u64(self.width as u64 | (self.height as u64) << 32);
        h.u64(self.water_level.raw() as u64);
        h.u64(self.border.bits() as u64);
        for f in self.flags.iter() {
            h.byte(f.bits());
        }
        for (c, meta) in self.chunks.iter().enumerate() {
            let ch = if meta.stale {
                hash_bytes(self.chunk_pixels(c))
            } else {
                meta.hash
            };
            h.u64(ch);
        }
        // Debris section only once debris has ever existed, so debris-free terrain hashes
        // exactly as before debris was added.
        if !self.debris.is_empty() || self.debris_serial != 0 {
            h.u64(self.debris_serial as u64 | (self.debris.len() as u64) << 32);
            for d in &self.debris {
                h.u64(d.serial() as u64 | (d.width() as u64) << 32);
                h.u64(d.height() as u64);
                h.u64(d.position().x.raw() as u64);
                h.u64(d.position().y.raw() as u64);
                h.u64(d.velocity_y().raw() as u64);
                // The pose (#520): sideways speed, angle and spin.
                h.u64(d.velocity().x.raw() as u64);
                h.u64(d.angle().raw() as u64);
                h.u64(d.spin().raw() as u64);
                for &b in d.pixels() {
                    h.byte(b);
                }
            }
        }
        // Awake grains (#521), only while any are, so still terrain hashes as before.
        if !self.grains.is_empty() {
            h.u64(self.grains.len() as u64);
            for &(ry, x) in &self.grains {
                h.u64((ry as u64) << 32 | x as u64);
            }
        }
        h.0
    }
}

/// Fast 64-bit content hash, word-at-a-time, little-endian (platform-independent).
fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0x9E37_79B9_7F4A_7C15 ^ bytes.len() as u64;
    for w in bytes.as_chunks::<8>().0 {
        h = (h ^ u64::from_le_bytes(*w))
            .wrapping_mul(0xFF51_AFD7_ED55_8CCD)
            .rotate_left(31);
    }
    // Finalize (SplitMix64).
    h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^ (h >> 31)
}

struct Fnv128(u128);
impl Fnv128 {
    fn new() -> Self {
        Fnv128(0x6c62_272e_07bb_0142_62b8_2175_6295_c58d)
    }
    fn byte(&mut self, b: u8) {
        self.0 = (self.0 ^ b as u128).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    fn u64(&mut self, v: u64) {
        for b in v.to_le_bytes() {
            self.byte(b);
        }
    }
}
