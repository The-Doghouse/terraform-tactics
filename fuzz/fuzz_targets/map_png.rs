//! Any bytes as an imported map's PNG mask (`POST /maps/import`): decoded or rejected.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = tt_content::load::decode_png(data);
});
