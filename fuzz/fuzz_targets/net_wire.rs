//! Any datagram or stream frame from the network: decoded or rejected, never a panic (§12).
#![no_main]
use libfuzzer_sys::fuzz_target;
use tt_net::wire::{decode, ClientMsg, HostMsg};

fuzz_target!(|data: &[u8]| {
    let _ = decode::<ClientMsg>(data);
    let _ = decode::<HostMsg>(data);
});
