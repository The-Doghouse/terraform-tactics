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

/// A clock shared by a test's [`Delayed`] endpoints and its driver, in ms (virtual: the
/// driver advances it).
#[derive(Clone, Debug, Default)]
pub struct VirtualClock(std::sync::Arc<std::sync::atomic::AtomicU64>);

impl VirtualClock {
    /// The current time, ms.
    pub fn now(&self) -> u64 {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Set the time, ms.
    pub fn set(&self, ms: u64) {
        self.0.store(ms, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Delivers what arrives `latency_ms` (one way) after it arrived, by a [`VirtualClock`]
/// (#52). Unreliable datagrams also get up to `jitter_ms` of extra, deterministic delay, so
/// they can arrive out of order; reliable messages keep their order. Wrap the receiving
/// side: a packet waits here until it is due. With [`Lossy`] this is the latency/loss
/// harness for §17.
#[derive(Debug)]
pub struct Delayed<T> {
    inner: T,
    clock: VirtualClock,
    latency_ms: u64,
    jitter_ms: u64,
    state: u64,
    /// `(due, arrival order, packet)`.
    waiting: BTreeMap<(u64, u64), Packet>,
    arrivals: u64,
    last_reliable_due: u64,
}

impl<T: Transport> Delayed<T> {
    /// Hold every incoming packet `latency_ms` (plus up to `jitter_ms` for unreliable ones,
    /// from an LCG seeded with `seed`).
    pub fn new(inner: T, clock: VirtualClock, latency_ms: u64, jitter_ms: u64, seed: u64) -> Self {
        Delayed {
            inner,
            clock,
            latency_ms,
            jitter_ms,
            state: seed ^ 0xD1B5_4A32_D192_ED03,
            waiting: BTreeMap::new(),
            arrivals: 0,
            last_reliable_due: 0,
        }
    }

    /// The wrapped transport.
    pub fn inner_mut(&mut self) -> &mut T {
        &mut self.inner
    }
}

impl<T: Transport> Transport for Delayed<T> {
    fn local_id(&self) -> PeerId {
        self.inner.local_id()
    }

    fn send(&mut self, to: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), TransportError> {
        self.inner.send(to, channel, bytes)
    }

    fn recv(&mut self) -> Option<Packet> {
        let now = self.clock.now();
        while let Some(p) = self.inner.recv() {
            let mut due = now + self.latency_ms;
            if p.channel == Channel::Unreliable && self.jitter_ms > 0 {
                self.state = self
                    .state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                due += (self.state >> 33) % (self.jitter_ms + 1);
            } else if p.channel == Channel::Reliable {
                // In order, like a stream.
                due = due.max(self.last_reliable_due);
                self.last_reliable_due = due;
            }
            self.waiting.insert((due, self.arrivals), p);
            self.arrivals += 1;
        }
        let (&key, _) = self.waiting.iter().next()?;
        if key.0 > now {
            return None;
        }
        self.waiting.remove(&key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::MAX_DATAGRAM;

    #[test]
    fn delayed_holds_packets_for_the_latency_and_keeps_reliable_order() {
        let mut net = memory_network(2);
        let b = net.pop().unwrap();
        let mut a = net.pop().unwrap();
        let clock = VirtualClock::default();
        let mut b = Delayed::new(b, clock.clone(), 100, 30, 7);
        for k in 0..5u8 {
            a.send(PeerId(1), Channel::Reliable, &[k]).unwrap();
            a.send(PeerId(1), Channel::Unreliable, &[100 + k]).unwrap();
        }
        assert!(b.recv().is_none(), "nothing before it's due");
        clock.set(99);
        assert!(b.recv().is_none());
        clock.set(130);
        let got: Vec<Packet> = std::iter::from_fn(|| b.recv()).collect();
        assert_eq!(got.len(), 10);
        let reliable: Vec<u8> = got
            .iter()
            .filter(|p| p.channel == Channel::Reliable)
            .map(|p| p.bytes[0])
            .collect();
        assert_eq!(reliable, [0, 1, 2, 3, 4]);
    }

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
