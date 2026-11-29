//! In-memory [`Transport`] (§12.2 host-and-play): channels between endpoints in one process.
//!
//! [`memory_network`] builds a fully connected set of endpoints. Endpoints are `Send`, so the
//! host can run on a tokio runtime while the local client runs on the game thread. Nothing is
//! ever lost: wrap an endpoint in [`Lossy`] to drop unreliable messages in tests.

use crate::transport::{check_size, Channel, Packet, PeerId, Transport, TransportError};
use std::collections::BTreeMap;
use std::sync::mpsc::{channel, Receiver, Sender};

/// One endpoint of an in-memory network.
#[derive(Debug)]
pub struct MemoryEndpoint {
    id: PeerId,
    links: BTreeMap<PeerId, Sender<Packet>>,
    rx: Receiver<Packet>,
}

/// `n` fully connected endpoints with ids `0..n` (`PeerId(0)` is the host by convention).
pub fn memory_network(n: u16) -> Vec<MemoryEndpoint> {
    let (txs, rxs): (Vec<_>, Vec<_>) = (0..n).map(|_| channel::<Packet>()).unzip();
    rxs.into_iter()
        .enumerate()
        .map(|(i, rx)| MemoryEndpoint {
            id: PeerId(i as u16),
            links: txs
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != i)
                .map(|(j, tx)| (PeerId(j as u16), tx.clone()))
                .collect(),
            rx,
        })
        .collect()
}

impl Transport for MemoryEndpoint {
    fn local_id(&self) -> PeerId {
        self.id
    }

    fn send(&mut self, to: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), TransportError> {
        check_size(channel, bytes.len())?;
        let link = self.links.get(&to).ok_or(TransportError::UnknownPeer(to))?;
        link.send(Packet {
            from: self.id,
            channel,
            bytes: bytes.to_vec(),
        })
        .map_err(|_| TransportError::Closed(to))
    }

    fn recv(&mut self) -> Option<Packet> {
        self.rx.try_recv().ok()
    }
}

/// Drops a deterministic fraction of **unreliable** sends (reliable ones always arrive).
/// For tests of redundancy and resend; the full latency/loss harness is #52.
#[derive(Debug)]
pub struct Lossy<T> {
    inner: T,
    loss_per_mille: u32,
    state: u64,
    dropped: u64,
}

impl<T: Transport> Lossy<T> {
    /// Drop `loss_per_mille`/1000 of unreliable sends, chosen by an LCG seeded with `seed`.
    pub fn new(inner: T, loss_per_mille: u32, seed: u64) -> Self {
        Lossy {
            inner,
            loss_per_mille: loss_per_mille.min(1000),
            state: seed ^ 0x9E37_79B9_7F4A_7C15,
            dropped: 0,
        }
    }

    /// Unreliable messages dropped so far.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// The wrapped transport.
    pub fn inner_mut(&mut self) -> &mut T {
        &mut self.inner
    }
}

impl<T: Transport> Transport for Lossy<T> {
    fn local_id(&self) -> PeerId {
        self.inner.local_id()
    }

    fn send(&mut self, to: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), TransportError> {
        check_size(channel, bytes.len())?;
        if channel == Channel::Unreliable {
            self.state = self
                .state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            if ((self.state >> 33) % 1000) < self.loss_per_mille as u64 {
                self.dropped += 1;
                return Ok(());
            }
        }
        self.inner.send(to, channel, bytes)
    }

    fn recv(&mut self) -> Option<Packet> {
        self.inner.recv()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::MAX_DATAGRAM;

    #[test]
    fn delivers_between_every_pair_in_order() {
        let mut net = memory_network(3);
        for (from, ep) in net.iter_mut().enumerate() {
            for to in (0..3u16).filter(|&to| to as usize != from) {
                for k in 0..3u8 {
                    ep.send(PeerId(to), Channel::Reliable, &[from as u8, k])
                        .unwrap();
                }
            }
        }
        for (i, ep) in net.iter_mut().enumerate() {
            let got: Vec<_> = std::iter::from_fn(|| ep.recv()).collect();
            assert_eq!(got.len(), 6, "endpoint {i}");
            for from in (0..3).filter(|&f| f != i) {
                let ks: Vec<u8> = got
                    .iter()
                    .filter(|p| p.from == PeerId(from as u16))
                    .map(|p| p.bytes[1])
                    .collect();
                assert_eq!(ks, [0, 1, 2]);
            }
        }
    }

    #[test]
    fn rejects_unknown_peers_oversize_datagrams_and_closed_links() {
        let mut net = memory_network(2);
        assert_eq!(
            net[0].send(PeerId(0), Channel::Reliable, b"me"),
            Err(TransportError::UnknownPeer(PeerId(0)))
        );
        let big = vec![0u8; MAX_DATAGRAM + 1];
        assert!(matches!(
            net[0].send(PeerId(1), Channel::Unreliable, &big),
            Err(TransportError::TooLarge { .. })
        ));
        assert!(net[0].send(PeerId(1), Channel::Reliable, &big).is_ok());
        let b = net.pop().unwrap();
        drop(b);
        assert_eq!(
            net[0].send(PeerId(1), Channel::Reliable, b"x"),
            Err(TransportError::Closed(PeerId(1)))
        );
    }

    #[test]
    fn lossy_drops_only_unreliable_and_is_deterministic() {
        let run = || {
            let mut net = memory_network(2);
            let b = net.pop().unwrap();
            let mut a = Lossy::new(net.pop().unwrap(), 300, 7);
            let mut b = b;
            for i in 0..1000u32 {
                a.send(PeerId(1), Channel::Unreliable, &i.to_le_bytes())
                    .unwrap();
                a.send(PeerId(1), Channel::Reliable, &i.to_le_bytes())
                    .unwrap();
            }
            let got: Vec<_> = std::iter::from_fn(|| b.recv()).collect();
            let rel = got
                .iter()
                .filter(|p| p.channel == Channel::Reliable)
                .count();
            let unrel: Vec<_> = got
                .iter()
                .filter(|p| p.channel == Channel::Unreliable)
                .map(|p| p.bytes.clone())
                .collect();
            (rel, unrel, a.dropped())
        };
        let (rel, unrel, dropped) = run();
        assert_eq!(rel, 1000);
        assert_eq!(unrel.len() as u64 + dropped, 1000);
        assert!((250..350).contains(&dropped), "{dropped}");
        assert_eq!(run().1, unrel);
    }
}
