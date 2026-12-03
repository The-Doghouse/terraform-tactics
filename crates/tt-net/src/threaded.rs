//! What the QUIC and WebTransport endpoints share: a [`Transport`] whose network runs on its
//! own thread (a tokio runtime), fed through an outbox and read back through an inbox.

use crate::transport::{check_size, Channel, Packet, PeerId, Transport, TransportError};
use std::fmt;
use std::net::SocketAddr;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use tokio::sync::mpsc as amsc;

/// A message for the network thread to send.
pub(crate) struct Out {
    pub to: PeerId,
    pub channel: Channel,
    pub bytes: Vec<u8>,
}

/// An endpoint driven by a network thread: the host, or a client connected to it. `C` is
/// the lobby code a host hands out ([`crate::LobbyCode`] or [`crate::WtLobbyCode`]).
pub struct Threaded<C> {
    pub(crate) id: PeerId,
    pub(crate) out: amsc::UnboundedSender<Out>,
    pub(crate) inbox: mpsc::Receiver<Packet>,
    pub(crate) peers: Arc<Mutex<Vec<PeerId>>>,
    pub(crate) local_addr: SocketAddr,
    pub(crate) lobby: Option<C>,
    pub(crate) thread: Option<JoinHandle<()>>,
}

impl<C> fmt::Debug for Threaded<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(std::any::type_name::<Self>())
            .field("id", &self.id)
            .field("local_addr", &self.local_addr)
            .finish()
    }
}

impl<C: Clone> Threaded<C> {
    /// The host's lobby code, for players to join with (`None` on a client).
    pub fn lobby_code(&self) -> Option<C> {
        self.lobby.clone()
    }

    /// The bound address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Peers connected right now (the host's clients; a client's only peer is the host).
    pub fn peers(&self) -> Vec<PeerId> {
        self.peers.lock().map(|p| p.clone()).unwrap_or_default()
    }
}

impl<C> Drop for Threaded<C> {
    fn drop(&mut self) {
        // Closing the outbox ends the network loop, which closes the connections.
        let (dead, _) = amsc::unbounded_channel();
        self.out = dead;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl<C: Clone> Transport for Threaded<C> {
    fn local_id(&self) -> PeerId {
        self.id
    }

    fn send(&mut self, to: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), TransportError> {
        check_size(channel, bytes.len())?;
        if !self.peers().contains(&to) {
            return Err(TransportError::UnknownPeer(to));
        }
        self.out
            .send(Out {
                to,
                channel,
                bytes: bytes.to_vec(),
            })
            .map_err(|_| TransportError::Closed(to))
    }

    fn recv(&mut self) -> Option<Packet> {
        self.inbox.try_recv().ok()
    }
}

/// The single-threaded runtime a network thread runs on.
pub(crate) fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}
