//! Lockstep over real QUIC sockets on loopback (#48): the authority and two clients, each on
//! its own `QuicEndpoint`, agree tick by tick.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use tt_net::{ClientConfig, LockstepClient, LockstepSim, PeerId, QuicEndpoint, Transport};
use tt_proto::{Buttons, PlayerId, TickInput};
use tt_server::authority::{Authority, AuthorityConfig};

/// A sim that folds every player's buttons into a hash.
#[derive(Default)]
struct Fold {
    tick: u64,
    h: u128,
    at_120: Option<u128>,
}

impl LockstepSim for Fold {
    fn tick(&self) -> u64 {
        self.tick
    }
    fn step(&mut self, input: &TickInput) {
        for p in &input.players {
            self.h = self
                .h
                .wrapping_mul(131)
                .wrapping_add(p.buttons.bits() as u128 + 1);
        }
        self.tick += 1;
        if self.tick == 120 {
            self.at_120 = Some(self.h);
        }
    }
    fn checksum(&self) -> u128 {
        self.h
    }
}

#[test]
fn authority_and_clients_run_lockstep_over_quic() {
    let host = QuicEndpoint::host("127.0.0.1:0".parse().unwrap()).expect("host");
    let code = host.lobby_code().expect("code");
    let peers: BTreeMap<PeerId, Vec<PlayerId>> = [
        (PeerId(1), vec![PlayerId(0)]),
        (PeerId(2), vec![PlayerId(1)]),
    ]
    .into();
    let mut auth = Authority::new(host, AuthorityConfig::new(2, peers));
    let mut clients: Vec<_> = (0..2u8)
        .map(|p| {
            let ep = QuicEndpoint::connect(&code, Duration::from_secs(5)).expect("connect");
            assert_eq!(ep.local_id(), PeerId(p as u16 + 1));
            LockstepClient::new(ep, ClientConfig::new(PlayerId(p), 2))
        })
        .collect();
    let mut sims = [Fold::default(), Fold::default()];
    let t0 = Instant::now();
    while sims.iter().any(|s| s.tick < 120) && t0.elapsed() < Duration::from_secs(20) {
        let now = t0.elapsed().as_millis() as u64;
        auth.poll(now);
        for (i, (c, sim)) in clients.iter_mut().zip(&mut sims).enumerate() {
            // Each player holds something different, changing over time.
            let b = if (sim.tick / 10 + i as u64).is_multiple_of(2) {
                Buttons::LEFT
            } else {
                Buttons::FIRE
            };
            c.set_held(PlayerId(i as u8), b);
            c.poll(now).expect("poll");
            while c.step(sim).expect("step").is_some() {}
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        sims.iter().all(|s| s.tick >= 120),
        "ticks {:?}",
        sims.map(|s| s.tick)
    );
    // Both clients simulated the same inputs in the same order.
    assert!(sims[0].at_120.is_some());
    assert_eq!(sims[0].at_120, sims[1].at_120);
    // Both players' (different) inputs made it into the frames.
    let log = auth.host().log();
    assert!(log.iter().any(|f| f.players[0].buttons == Buttons::LEFT));
    assert!(log.iter().any(|f| f.players[1].buttons == Buttons::LEFT));
    assert!(log
        .iter()
        .any(|f| f.players[0].buttons != f.players[1].buttons));
    assert!(clients.iter().all(|c| c.desync().is_none()));
    assert_eq!(auth.stats().bad_messages, 0);
}
