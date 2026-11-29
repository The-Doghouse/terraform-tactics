//! State checksums (CLAUDE.md §3.4).
//!
//! The canonical byte encoding of state is its **postcard** encoding: deterministic, compact,
//! and identical on every platform (fixed little-endian varints; no hash-ordered maps exist in
//! sim state). Instead of materializing bytes, [`Fnv128`] is a postcard `Flavor` that hashes
//! them as they are produced, so checksumming allocates nothing.

use serde::Serialize;

const FNV128_OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
const FNV128_PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

/// Streaming FNV-1a, 128-bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fnv128(u128);

impl Default for Fnv128 {
    fn default() -> Self {
        Fnv128(FNV128_OFFSET)
    }
}

impl Fnv128 {
    /// A fresh hasher.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed bytes.
    #[inline]
    pub fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ b as u128).wrapping_mul(FNV128_PRIME);
        }
    }

    /// Feed a value's canonical (postcard) encoding.
    ///
    /// Serialization into a hasher cannot fail for sim types (no unsupported serde features:
    /// see `tt-proto`'s tagging rule); a failure is a programming error and is folded into the
    /// hash as a distinct marker rather than panicking inside the sim.
    pub fn write_value<T: Serialize + ?Sized>(&mut self, value: &T) {
        match postcard::serialize_with_flavor::<T, &mut Fnv128, ()>(value, self) {
            Ok(()) => {}
            Err(_) => {
                debug_assert!(false, "checksum serialization failed");
                self.write(b"\xffSERIALIZE_ERROR");
            }
        }
    }

    /// The digest.
    pub fn finish(self) -> u128 {
        self.0
    }
}

impl postcard::ser_flavors::Flavor for &mut Fnv128 {
    type Output = ();

    #[inline]
    fn try_push(&mut self, data: u8) -> postcard::Result<()> {
        self.0 = (self.0 ^ data as u128).wrapping_mul(FNV128_PRIME);
        Ok(())
    }

    #[inline]
    fn try_extend(&mut self, data: &[u8]) -> postcard::Result<()> {
        self.write(data);
        Ok(())
    }

    fn finalize(self) -> postcard::Result<()> {
        Ok(())
    }
}

/// Checksum of one serializable value.
pub fn checksum_of<T: Serialize + ?Sized>(value: &T) -> u128 {
    let mut h = Fnv128::new();
    h.write_value(value);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv128_reference_vectors() {
        // Published FNV-1a 128-bit test vectors.
        assert_eq!(Fnv128::new().finish(), 0x6c62272e07bb014262b821756295c58d);
        let mut h = Fnv128::new();
        h.write(b"a");
        assert_eq!(h.finish(), 0xd228cb696f1a8caf78912b704e4a8964);
        let mut h = Fnv128::new();
        h.write(b"foobar");
        assert_eq!(h.finish(), 0x343e1662793c64bf6f0d3597ba446f18);
    }

    #[test]
    fn flavor_matches_materialized_bytes() {
        let v = (42u64, -7i64, [1u8, 2, 3], Some(tt_fixed::Fx::PI));
        let bytes = postcard::to_allocvec(&v).unwrap();
        let mut h = Fnv128::new();
        h.write(&bytes);
        assert_eq!(checksum_of(&v), h.finish());
    }
}
