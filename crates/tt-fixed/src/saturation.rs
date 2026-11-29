//! Process-wide saturation counter.
//!
//! Saturation means a result was clamped to the `i64` range, which is always a bug in
//! game logic or content (e.g. a weapon with absurd knockback). The counter is a
//! **diagnostic alarm, not simulation state**: it never influences a result and is never part
//! of the checksum. `tt-sim` copies it into `World::diagnostics` and tests assert it is zero.
//!
//! It is process-global (not per-`World`) because `Fx` operators cannot carry context. When
//! several worlds step concurrently (AI forward models, a host plus a local client) their
//! counts mix; that is acceptable for an alarm that must always read zero.

use core::sync::atomic::{AtomicUsize, Ordering};

static SATURATIONS: AtomicUsize = AtomicUsize::new(0);

#[cold]
#[inline(never)]
pub(crate) fn record() {
    SATURATIONS.fetch_add(1, Ordering::Relaxed);
}

/// Total saturating operations since process start (or the last [`take_saturations`]).
pub fn saturation_count() -> usize {
    SATURATIONS.load(Ordering::Relaxed)
}

/// Returns the current count and resets it to zero.
pub fn take_saturations() -> usize {
    SATURATIONS.swap(0, Ordering::Relaxed)
}
