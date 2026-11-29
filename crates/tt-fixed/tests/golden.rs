//! Golden determinism test: every `Fx` operation over a fixed pseudo-random input set is
//! hashed and compared to a pinned value. If this fails, the numeric behaviour of `tt-fixed`
//! changed — which changes the simulation. Either revert, or (if intentional) bump
//! `SIM_VERSION`, re-bless golden replays, and update `EXPECTED` with the justification in the
//! PR (CLAUDE.md §19). CI runs this on x86-64 and aarch64, so it also guards cross-platform
//! drift.

use tt_fixed::{Fx, Vec2Fx};

const EXPECTED: u64 = 0x8a83_3ffe_dc05_9885;

struct Fnv(u64);
impl Fnv {
    fn eat(&mut self, v: i64) {
        for b in v.to_le_bytes() {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

/// Integer LCG (inputs only; independent of tt-rng).
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 as i64
    }
}

#[test]
fn golden_hash() {
    let mut h = Fnv(0xcbf2_9ce4_8422_2325);
    let mut rng = Lcg(0x5EED);
    for i in 0..20_000 {
        // Mix of full-range and game-scale values.
        let a = rng.next();
        let b = rng.next();
        let (a, b) = if i % 2 == 0 {
            (a, b)
        } else {
            (a >> 20, b >> 20)
        };
        let (fa, fb) = (Fx::from_raw(a), Fx::from_raw(b));
        h.eat((fa + fb).raw());
        h.eat((fa - fb).raw());
        h.eat((fa * fb).raw());
        h.eat((fa / fb).raw());
        h.eat(fa.abs().sqrt().raw());
        h.eat(fa.sin().raw());
        h.eat(fa.cos().raw());
        h.eat(Fx::atan2(fa, fb).raw());
        h.eat(fa.mul_div(fb, Fx::from_raw(b ^ 0x1234_5678)).raw());
        let v = Vec2Fx::new(fa, fb);
        h.eat(v.length().raw());
        let n = v.normalize_or_zero();
        h.eat(n.x.raw());
        h.eat(n.y.raw());
        let r = v.rotate(Fx::from_raw(a >> 28));
        h.eat(r.x.raw());
        h.eat(r.y.raw());
    }
    let _ = tt_fixed::take_saturations(); // saturation is expected on full-range inputs here
    assert_eq!(
        h.0, EXPECTED,
        "tt-fixed numeric output changed: got {:#018x}",
        h.0
    );
}

#[test]
fn table_hash_is_stable() {
    let mut h = Fnv(0xcbf2_9ce4_8422_2325);
    for &v in tt_fixed::SIN_TABLE_QUARTER.iter() {
        h.eat(v);
    }
    assert_eq!(h.0, TABLE_EXPECTED, "sine table changed: got {:#018x}", h.0);
}

const TABLE_EXPECTED: u64 = 0x40e9_439e_32eb_f0ba;
