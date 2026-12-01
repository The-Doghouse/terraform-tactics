//! The [`Transport`] abstraction (§12.2–12.3): message delivery between peers, nothing more.
//!
//! A transport moves opaque byte messages on two channels:
//!
//! - [`Channel::Reliable`]: delivered once, in order (QUIC stream in #48). Any size.
//! - [`Channel::Unreliable`]: may be lost or reordered, never duplicated into garbage
//!   (QUIC datagram). At most [`MAX_DATAGRAM`] bytes, so the protocol stays honest on every
//!   transport.
//!
//! Transports are polled, never blocking: the lockstep driver and host call
//! [`Transport::recv`] until it returns `None`. Host-and-play uses the in-memory transport
//! ([`crate::memory`]) through this same trait, so there is no singleplayer special case.

use core::fmt;

/// Largest unreliable message, bytes. Fits one QUIC datagram on a 1280-byte-MTU path.
pub const MAX_DATAGRAM: usize = 1200;

/// A peer on a transport. The host is conventionally `PeerId(0)`.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct PeerId(pub u16);

/// Delivery guarantee of a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
    /// Delivered exactly once, in order with other reliable messages to the same peer.
    Reliable,
    /// Best effort: may be dropped or reordered. At most [`MAX_DATAGRAM`] bytes.
    Unreliable,
}

/// A received message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    /// Sender.
    pub from: PeerId,
    /// Channel it arrived on.
    pub channel: Channel,
    /// Payload.
    pub bytes: Vec<u8>,
}

/// Why a send failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportError {
    /// No link to this peer.
    UnknownPeer(PeerId),
    /// The peer is gone (its endpoint was dropped or the connection closed).
    Closed(PeerId),
    /// An unreliable message over [`MAX_DATAGRAM`].
    TooLarge {
        /// Message size.
        len: usize,
        /// Limit.
        max: usize,
    },
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportError::UnknownPeer(p) => write!(f, "no link to peer {}", p.0),
            TransportError::Closed(p) => write!(f, "peer {} disconnected", p.0),
            TransportError::TooLarge { len, max } => {
                write!(f, "datagram of {len} bytes exceeds {max}")
            }
        }
    }
}

impl std::error::Error for TransportError {}

/// Message delivery between peers (§12.2). Implemented by the in-memory transport here and
/// by the QUIC transport (#48).
pub trait Transport {
    /// This endpoint's id.
    fn local_id(&self) -> PeerId;

    /// Queue `bytes` for `to`. Unreliable messages may be silently dropped by the network,
    /// but an oversize one is an error.
    fn send(&mut self, to: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), TransportError>;

    /// Next received message, or `None` if nothing is waiting. Never blocks.
    fn recv(&mut self) -> Option<Packet>;
}

/// Check the unreliable size limit (shared by every transport).
pub fn check_size(channel: Channel, len: usize) -> Result<(), TransportError> {
    if channel == Channel::Unreliable && len > MAX_DATAGRAM {
        Err(TransportError::TooLarge {
            len,
            max: MAX_DATAGRAM,
        })
    } else {
        Ok(())
    }
}

impl<T: Transport + ?Sized> Transport for Box<T> {
    fn local_id(&self) -> PeerId {
        (**self).local_id()
    }
    fn send(&mut self, to: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), TransportError> {
        (**self).send(to, channel, bytes)
    }
    fn recv(&mut self) -> Option<Packet> {
        (**self).recv()
    }
}

/// Two transports as one, for a host with both local and remote peers (host-and-play with
/// players joining over QUIC, #231): sends go to `a` when it knows the peer, else to `b`;
/// receives drain `a` first. Both must use the same local id.
#[derive(Debug)]
pub struct Mux<A, B> {
    /// The first transport (e.g. the in-memory link to the local client).
    pub a: A,
    /// The second (e.g. QUIC to remote peers).
    pub b: B,
}

impl<A: Transport, B: Transport> Transport for Mux<A, B> {
    fn local_id(&self) -> PeerId {
        self.a.local_id()
    }
    fn send(&mut self, to: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), TransportError> {
        match self.a.send(to, channel, bytes) {
            Err(TransportError::UnknownPeer(_)) => self.b.send(to, channel, bytes),
            r => r,
        }
    }
    fn recv(&mut self) -> Option<Packet> {
        self.a.recv().or_else(|| self.b.recv())
    }
}

/// Peer ids handed out in connection order, shared by every host endpoint (QUIC and
/// WebTransport, #378), so the authority's slots fill in the order players arrive,
/// whichever transport they come over.
#[derive(Clone, Debug)]
pub struct PeerIds(std::sync::Arc<std::sync::atomic::AtomicU16>);

impl PeerIds {
    /// Start at `first` (at least 1; the host is 0).
    pub fn starting_at(first: u16) -> PeerIds {
        PeerIds(std::sync::Arc::new(std::sync::atomic::AtomicU16::new(
            first.max(1),
        )))
    }

    /// The next id (saturating at `u16::MAX`).
    pub fn next(&self) -> PeerId {
        use std::sync::atomic::Ordering;
        let mut cur = self.0.load(Ordering::SeqCst);
        loop {
            match self.0.compare_exchange(
                cur,
                cur.saturating_add(1),
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return PeerId(cur),
                Err(v) => cur = v,
            }
        }
    }
}

/// The address to put in a lobby code for a host bound to `bound`. A host bound to every
/// interface (`0.0.0.0` or `::`) can't be reached at that address, so the code names the
/// one this machine would use to reach the internet: its LAN address at home. No packet
/// is sent (connecting a UDP socket only picks a route). Anything else is kept.
pub fn advertised(bound: std::net::SocketAddr) -> std::net::SocketAddr {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
    if !bound.ip().is_unspecified() {
        return bound;
    }
    let (any, probe): (IpAddr, SocketAddr) = if bound.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED.into(), ([192, 0, 2, 1], 9).into())
    } else {
        (
            Ipv6Addr::UNSPECIFIED.into(),
            (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1), 9).into(),
        )
    };
    UdpSocket::bind((any, 0))
        .and_then(|s| {
            s.connect(probe)?;
            s.local_addr()
        })
        .ok()
        .filter(|a| !a.ip().is_unspecified() && !a.ip().is_loopback())
        .map_or(bound, |a| SocketAddr::new(a.ip(), bound.port()))
}

#[cfg(test)]
mod advertised_tests {
    use super::advertised;

    #[test]
    fn specific_addresses_are_kept_and_wildcards_get_a_real_one() {
        let lo: std::net::SocketAddr = "127.0.0.1:7777".parse().unwrap();
        assert_eq!(advertised(lo), lo);
        let any: std::net::SocketAddr = "0.0.0.0:7777".parse().unwrap();
        let a = advertised(any);
        assert_eq!(a.port(), 7777);
        // On a machine with a route, it's that interface's address; with none, the
        // wildcard stays (a code that is no worse than before).
        assert!(a == any || !a.ip().is_unspecified());
    }
}
