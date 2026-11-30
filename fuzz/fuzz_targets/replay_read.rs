//! Any bytes as a replay file: rejected or read, never a panic (§15).
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = tt_replay::read(data);
});
