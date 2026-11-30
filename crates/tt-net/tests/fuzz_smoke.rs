//! Stable smoke fuzzing (#71): the host and clients decode packets from the network, so any
//! bytes must decode to a message or an error, never a panic. The cargo-fuzz target
//! `net_wire` (`fuzz/`) runs the same body under libFuzzer nightly.

use tt_net::wire::{decode, ClientMsg, HostMsg};

#[test]
fn random_and_mutated_packets_decode_or_fail_cleanly() {
    let mut x = 0x0BAD_C0DEu64;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for _ in 0..20_000 {
        let len = (next() % 64) as usize;
        let bytes: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        let _ = decode::<ClientMsg>(&bytes);
        let _ = decode::<HostMsg>(&bytes);
    }
}
