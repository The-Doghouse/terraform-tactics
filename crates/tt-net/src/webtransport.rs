//! WebTransport [`Transport`] for the host (§12.3, ADR 0003, #378): how browsers join.
//!
//! Browsers can't speak raw QUIC, but they can open WebTransport sessions (HTTP/3 over
//! QUIC) and pin a self-signed certificate by its SHA-256 hash
//! (`serverCertificateHashes`), the same trust model as the QUIC lobby code. The host
//! runs this endpoint beside its [`crate::QuicEndpoint`] and combines the two with
//! [`crate::Mux`], so the authority sees one transport and lockstep is unchanged.
//!
//! - **Certificate.** A fresh ECDSA P-256 certificate per host, valid for 14 days (the
//!   browser's limit for hash-pinned certificates). Its hash travels in the
//!   [`WtLobbyCode`], `wt:<addr>#<64 hex digits>`.
//! - **Topology.** A star, as with QUIC: the host is `PeerId(0)`, and each session gets the
//!   next id from `first_id`. Pick a range that doesn't meet the QUIC endpoint's (the app
//!   numbers browsers from [`WEB_FIRST_ID`]).
//! - **Wire.** The client opens one bidirectional stream and writes an empty frame; the
//!   host answers with its id (`u16` LE). Frames are a `u32` LE length, then a channel tag
//!   byte ([`TAG_RELIABLE`] or [`TAG_UNRELIABLE`]), then the bytes. Unreliable messages go
//!   as datagrams when they fit the session's datagram size, and otherwise on the stream
//!   with [`TAG_UNRELIABLE`], so the receiver still sees them as unreliable. HTTP/3 leaves
//!   WebTransport datagrams a little under [`crate::MAX_DATAGRAM`].
//! - **Threads.** Like [`crate::QuicEndpoint`]: `wtransport` on its own current-thread
//!   tokio runtime in a background thread, behind a synchronous, non-blocking
//!   [`Transport`].
//!
//! [`WtEndpoint::connect`] is the native client, for tests and tools. The browser client
//! is `crate::wtweb::WtWebClient` (wasm32, #399), on the same wire.

use crate::transport::{check_size, Channel, Packet, PeerId, PeerIds, Transport, TransportError};
use crate::wtcode::WtLobbyCode;
use std::collections::BTreeMap;
use std::fmt;
use std::net::SocketAddr;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::mpsc as amsc;
use wtransport::{ClientConfig, Endpoint, Identity, ServerConfig};

pub use crate::wtcode::{TAG_RELIABLE, TAG_UNRELIABLE, WEB_FIRST_ID};

/// Largest frame accepted, bytes (a corrupt length can't make us allocate more).
const MAX_FRAME: usize = 16 << 20;
/// A silent session is dropped after this long; keep-alives go out well inside it.
const IDLE_TIMEOUT: Duration = Duration::from_secs(10);
const KEEP_ALIVE: Duration = Duration::from_secs(2);

/// Why a WebTransport endpoint couldn't start.
#[derive(Debug)]
pub enum WtError {
    /// Binding or certificate setup failed.
    Setup(String),
    /// Couldn't connect to the host, or it didn't assign an id in time.
    Connect(String),
}

impl fmt::Display for WtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WtError::Setup(e) => write!(f, "WebTransport setup: {e}"),
            WtError::Connect(e) => write!(f, "WebTransport connect: {e}"),
        }
    }
}

impl std::error::Error for WtError {}

/// One message for the network thread.
struct Out {
    to: PeerId,
    channel: Channel,
    bytes: Vec<u8>,
}

/// A session the network thread can write to.
struct Link {
    conn: wtransport::Connection,
    stream: amsc::UnboundedSender<(u8, Vec<u8>)>,
}

/// A WebTransport endpoint: the host, or a native client connected to it. See the
/// [module docs](self).
pub struct WtEndpoint {
    id: PeerId,
    out: amsc::UnboundedSender<Out>,
    inbox: mpsc::Receiver<Packet>,
    peers: Arc<Mutex<Vec<PeerId>>>,
    local_addr: SocketAddr,
    lobby: Option<WtLobbyCode>,
    thread: Option<JoinHandle<()>>,
}

impl fmt::Debug for WtEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WtEndpoint")
            .field("id", &self.id)
            .field("local_addr", &self.local_addr)
            .finish()
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, WtError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| WtError::Setup(e.to_string()))
}

impl WtEndpoint {
    /// Listen on `bind` as the host (`PeerId(0)`), numbering sessions from `first_id`, with
    /// a fresh 14-day certificate. [`WtEndpoint::lobby_code`] is what browsers need.
    pub fn host_from(bind: SocketAddr, first_id: u16) -> Result<WtEndpoint, WtError> {
        Self::host_shared(bind, PeerIds::starting_at(first_id))
    }

    /// [`WtEndpoint::host_from`], taking ids from `ids`, shared with the host's QUIC
    /// endpoint so slots fill in arrival order across both.
    pub fn host_shared(bind: SocketAddr, ids: PeerIds) -> Result<WtEndpoint, WtError> {
        let setup = |e: &dyn fmt::Display| WtError::Setup(e.to_string());
        let mut names = vec!["localhost".to_string(), bind.ip().to_string()];
        names.dedup();
        let identity = Identity::self_signed(names).map_err(|e| setup(&e))?;
        let hash = *identity
            .certificate_chain()
            .as_slice()
            .first()
            .ok_or_else(|| WtError::Setup("no certificate".into()))?
            .hash()
            .as_ref();
        let config = ServerConfig::builder()
            .with_bind_address(bind)
            .with_identity(identity)
            .keep_alive_interval(Some(KEEP_ALIVE))
            .max_idle_timeout(Some(IDLE_TIMEOUT))
            .map_err(|e| setup(&e))?
            .build();
        let (out_tx, out_rx) = amsc::unbounded_channel();
        let (in_tx, in_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let peers = Arc::new(Mutex::new(Vec::new()));
        let peers2 = peers.clone();
        let thread = std::thread::Builder::new()
            .name("tt-wt-host".into())
            .spawn(move || {
                let rt = match runtime() {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                rt.block_on(async move {
                    let endpoint = match Endpoint::server(config) {
                        Ok(e) => e,
                        Err(e) => {
                            let _ = ready_tx.send(Err(WtError::Setup(e.to_string())));
                            return;
                        }
                    };
                    let addr = endpoint
                        .local_addr()
                        .map_err(|e| WtError::Setup(e.to_string()));
                    let _ = ready_tx.send(addr);
                    host_loop(endpoint, out_rx, in_tx, peers2, ids).await;
                });
            })
            .map_err(|e| setup(&e))?;
        let local = ready_rx
            .recv()
            .map_err(|e| WtError::Setup(e.to_string()))??;
        Ok(WtEndpoint {
            id: PeerId(0),
            out: out_tx,
            inbox: in_rx,
            peers,
            local_addr: local,
            lobby: Some(WtLobbyCode {
                addr: crate::transport::advertised(local),
                hash,
            }),
            thread: Some(thread),
        })
    }

    /// Connect to the host in `code` natively (its certificate must have the code's hash),
    /// waiting up to `timeout` for the id. Browsers use the web build's client instead.
    pub fn connect(code: &WtLobbyCode, timeout: Duration) -> Result<WtEndpoint, WtError> {
        let fail = |e: &dyn fmt::Display| WtError::Connect(e.to_string());
        // Bind the host's address family: dual-stack IPv6 isn't available everywhere.
        let any = if code.addr.is_ipv4() {
            SocketAddr::from(([0, 0, 0, 0], 0))
        } else {
            SocketAddr::from(([0u16; 8], 0))
        };
        let config = ClientConfig::builder()
            .with_bind_address(any)
            .with_server_certificate_hashes([wtransport::tls::Sha256Digest::new(code.hash)])
            .keep_alive_interval(Some(KEEP_ALIVE))
            .max_idle_timeout(Some(IDLE_TIMEOUT))
            .map_err(|e| fail(&e))?
            .build();
        let url = code.url();
        let (out_tx, out_rx) = amsc::unbounded_channel();
        let (in_tx, in_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let peers = Arc::new(Mutex::new(vec![PeerId(0)]));
        let thread = std::thread::Builder::new()
            .name("tt-wt-client".into())
            .spawn(move || {
                let rt = match runtime() {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                rt.block_on(async move {
                    let joined = async {
                        let endpoint = Endpoint::client(config).map_err(|e| e.to_string())?;
                        let conn = endpoint.connect(url).await.map_err(|e| e.to_string())?;
                        let (mut send, mut recv) = conn
                            .open_bi()
                            .await
                            .map_err(|e| e.to_string())?
                            .await
                            .map_err(|e| e.to_string())?;
                        write_frame(&mut send, TAG_RELIABLE, &[])
                            .await
                            .then_some(())
                            .ok_or("hello")?;
                        let (_, id) = read_frame(&mut recv).await.ok_or("no id")?;
                        let id: [u8; 2] = id.as_slice().try_into().map_err(|_| "bad id")?;
                        Ok::<_, String>((
                            endpoint,
                            conn,
                            send,
                            recv,
                            PeerId(u16::from_le_bytes(id)),
                        ))
                    };
                    match tokio::time::timeout(timeout, joined).await {
                        Ok(Ok((endpoint, conn, send, recv, id))) => {
                            let local = endpoint.local_addr().unwrap_or(any);
                            let _ = ready_tx.send(Ok((id, local)));
                            spawn_readers(conn.clone(), recv, PeerId(0), in_tx);
                            let stream = spawn_writer(send);
                            let mut links = BTreeMap::new();
                            links.insert(PeerId(0), Link { conn, stream });
                            let mut out = out_rx;
                            while let Some(msg) = out.recv().await {
                                deliver(&links, msg);
                            }
                            for l in links.values() {
                                l.conn.close(0u32.into(), b"client closed");
                            }
                        }
                        Ok(Err(e)) => {
                            let _ = ready_tx.send(Err(WtError::Connect(e)));
                        }
                        Err(_) => {
                            let _ = ready_tx.send(Err(WtError::Connect("timed out".into())));
                        }
                    }
                });
            })
            .map_err(|e| fail(&e))?;
        let (id, local) = ready_rx.recv().map_err(|e| fail(&e))??;
        Ok(WtEndpoint {
            id,
            out: out_tx,
            inbox: in_rx,
            peers,
            local_addr: local,
            lobby: None,
            thread: Some(thread),
        })
    }

    /// What browsers need to join (hosts only).
    pub fn lobby_code(&self) -> Option<WtLobbyCode> {
        self.lobby
    }

    /// The bound address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Peers connected right now.
    pub fn peers(&self) -> Vec<PeerId> {
        self.peers.lock().map(|p| p.clone()).unwrap_or_default()
    }
}

impl Drop for WtEndpoint {
    fn drop(&mut self) {
        // Closing the outbox ends the network loop, which closes the sessions.
        let (dead, _) = amsc::unbounded_channel();
        self.out = dead;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Transport for WtEndpoint {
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

async fn write_frame(s: &mut wtransport::SendStream, tag: u8, bytes: &[u8]) -> bool {
    let len = (bytes.len() as u32 + 1).to_le_bytes();
    s.write_all(&len).await.is_ok()
        && s.write_all(&[tag]).await.is_ok()
        && s.write_all(bytes).await.is_ok()
}

/// One frame: its tag and bytes. `None` at the end of the stream or on a bad frame.
async fn read_frame(r: &mut wtransport::RecvStream) -> Option<(u8, Vec<u8>)> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await.ok()?;
    let n = u32::from_le_bytes(len) as usize;
    if n == 0 || n > MAX_FRAME {
        return None;
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf).await.ok()?;
    let tag = buf.remove(0);
    Some((tag, buf))
}

/// Forward a session's stream frames and datagrams into `inbox` as coming from `from`.
fn spawn_readers(
    conn: wtransport::Connection,
    mut recv: wtransport::RecvStream,
    from: PeerId,
    inbox: mpsc::Sender<Packet>,
) {
    let inbox2 = inbox.clone();
    tokio::spawn(async move {
        while let Some((tag, bytes)) = read_frame(&mut recv).await {
            let channel = match tag {
                TAG_RELIABLE => Channel::Reliable,
                TAG_UNRELIABLE => Channel::Unreliable,
                _ => break, // not our protocol: drop the session's stream
            };
            if inbox
                .send(Packet {
                    from,
                    channel,
                    bytes,
                })
                .is_err()
            {
                break;
            }
        }
    });
    tokio::spawn(async move {
        while let Ok(d) = conn.receive_datagram().await {
            let p = Packet {
                from,
                channel: Channel::Unreliable,
                bytes: d.payload().to_vec(),
            };
            if inbox2.send(p).is_err() {
                break;
            }
        }
    });
}

/// A writer task for one session's stream.
fn spawn_writer(mut send: wtransport::SendStream) -> amsc::UnboundedSender<(u8, Vec<u8>)> {
    let (tx, mut rx) = amsc::unbounded_channel::<(u8, Vec<u8>)>();
    tokio::spawn(async move {
        while let Some((tag, bytes)) = rx.recv().await {
            if !write_frame(&mut send, tag, &bytes).await {
                break;
            }
        }
        let _ = send.finish().await;
    });
    tx
}

fn deliver(links: &BTreeMap<PeerId, Link>, out: Out) {
    let Some(link) = links.get(&out.to) else {
        return;
    };
    match out.channel {
        Channel::Reliable => {
            let _ = link.stream.send((TAG_RELIABLE, out.bytes));
        }
        Channel::Unreliable => {
            let fits = link
                .conn
                .max_datagram_size()
                .is_some_and(|m| out.bytes.len() <= m);
            if fits {
                // A full buffer or a closed session drops it: unreliable by contract.
                let _ = link.conn.send_datagram(out.bytes);
            } else {
                // Too big for a WebTransport datagram: the stream still delivers it.
                let _ = link.stream.send((TAG_UNRELIABLE, out.bytes));
            }
        }
    }
}

async fn host_loop(
    endpoint: Endpoint<wtransport::endpoint::endpoint_side::Server>,
    mut out: amsc::UnboundedReceiver<Out>,
    inbox: mpsc::Sender<Packet>,
    peers: Arc<Mutex<Vec<PeerId>>>,
    ids: PeerIds,
) {
    let (joined_tx, mut joined_rx) = amsc::unbounded_channel::<(PeerId, Link)>();
    let mut links: BTreeMap<PeerId, Link> = BTreeMap::new();
    loop {
        tokio::select! {
            incoming = endpoint.accept() => {
                let id = ids.next();
                let inbox = inbox.clone();
                let joined = joined_tx.clone();
                tokio::spawn(async move {
                    let Ok(request) = incoming.await else { return };
                    let Ok(conn) = request.accept().await else { return };
                    let Ok((mut send, mut recv)) = conn.accept_bi().await else { return };
                    // The client opens with an empty frame; the host answers with its id.
                    if read_frame(&mut recv).await.is_none()
                        || !write_frame(&mut send, TAG_RELIABLE, &id.0.to_le_bytes()).await
                    {
                        return;
                    }
                    spawn_readers(conn.clone(), recv, id, inbox);
                    let stream = spawn_writer(send);
                    let _ = joined.send((id, Link { conn, stream }));
                });
            }
            Some((id, link)) = joined_rx.recv() => {
                links.insert(id, link);
                if let Ok(mut p) = peers.lock() {
                    p.push(id);
                }
            }
            msg = out.recv() => {
                let Some(msg) = msg else { break };
                deliver(&links, msg);
            }
        }
    }
    for l in links.values() {
        l.conn.close(0u32.into(), b"host closed");
    }
    endpoint.wait_idle().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loopback() -> SocketAddr {
        "127.0.0.1:0".parse().unwrap()
    }

    fn collect(ep: &mut WtEndpoint, n: usize) -> Vec<Packet> {
        let mut got = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while got.len() < n && std::time::Instant::now() < deadline {
            match ep.recv() {
                Some(p) => got.push(p),
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        got
    }

    #[test]
    fn host_and_native_clients_exchange_reliable_and_unreliable_messages() {
        let mut host = WtEndpoint::host_from(loopback(), WEB_FIRST_ID).unwrap();
        let code = host.lobby_code().unwrap();
        let text = code.to_string();
        assert!(text.starts_with("wt:127.0.0.1:"), "{text}");
        let mut a = WtEndpoint::connect(&code, Duration::from_secs(10)).unwrap();
        let mut b = WtEndpoint::connect(&code, Duration::from_secs(10)).unwrap();
        let mut ids = vec![a.local_id(), b.local_id()];
        ids.sort();
        assert_eq!(ids, vec![PeerId(WEB_FIRST_ID), PeerId(WEB_FIRST_ID + 1)]);
        // Wait for the host to register both.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while host.peers().len() < 2 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        a.send(PeerId(0), Channel::Reliable, b"hello").unwrap();
        b.send(PeerId(0), Channel::Unreliable, b"datagram").unwrap();
        let mut got = collect(&mut host, 2);
        got.sort_by_key(|p| p.from);
        assert_eq!(got.len(), 2);
        let (pa, pb) = (&got[0], &got[1]);
        let (pa, pb) = if pa.from == a.local_id() {
            (pa, pb)
        } else {
            (pb, pa)
        };
        assert_eq!(
            (pa.channel, pa.bytes.as_slice()),
            (Channel::Reliable, &b"hello"[..])
        );
        assert_eq!(
            (pb.channel, pb.bytes.as_slice()),
            (Channel::Unreliable, &b"datagram"[..])
        );
        // Host to client, both channels, including an unreliable message too big for a
        // WebTransport datagram (it goes on the stream, still marked unreliable).
        let big = vec![7u8; crate::MAX_DATAGRAM];
        host.send(a.local_id(), Channel::Reliable, b"frame")
            .unwrap();
        host.send(a.local_id(), Channel::Unreliable, &big).unwrap();
        let got = collect(&mut a, 2);
        assert!(got
            .iter()
            .any(|p| p.channel == Channel::Reliable && p.bytes == b"frame"));
        assert!(got
            .iter()
            .any(|p| p.channel == Channel::Unreliable && p.bytes == big));
        assert!(matches!(
            host.send(PeerId(9), Channel::Reliable, b"x"),
            Err(TransportError::UnknownPeer(_))
        ));
    }

    #[test]
    fn quic_and_webtransport_hosts_share_one_id_sequence() {
        let ids = PeerIds::starting_at(2);
        let quic = crate::QuicEndpoint::host_shared(loopback(), ids.clone()).unwrap();
        let wt = WtEndpoint::host_shared(loopback(), ids).unwrap();
        let q1 = crate::QuicEndpoint::connect(&quic.lobby_code().unwrap(), Duration::from_secs(10))
            .unwrap();
        let w1 = WtEndpoint::connect(&wt.lobby_code().unwrap(), Duration::from_secs(10)).unwrap();
        let q2 = crate::QuicEndpoint::connect(&quic.lobby_code().unwrap(), Duration::from_secs(10))
            .unwrap();
        assert_eq!(
            [q1.local_id(), w1.local_id(), q2.local_id()],
            [PeerId(2), PeerId(3), PeerId(4)],
            "arrival order, whichever transport"
        );
    }

    #[test]
    fn a_client_refuses_a_host_whose_certificate_hash_differs() {
        let host = WtEndpoint::host_from(loopback(), WEB_FIRST_ID).unwrap();
        let mut code = host.lobby_code().unwrap();
        code.hash[0] ^= 1;
        assert!(WtEndpoint::connect(&code, Duration::from_secs(5)).is_err());
    }
}
