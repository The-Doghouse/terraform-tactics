//! QUIC [`Transport`] over `quinn` (§12.3): the network counterpart of
//! [`crate::MemoryEndpoint`].
//!
//! - **Topology.** A star: the host listens ([`QuicEndpoint::host`]) and is `PeerId(0)`.
//!   Every client connects to it ([`QuicEndpoint::connect`]) and is given the next id, 1, 2,
//!   and so on, in connection order. The host sends the id as the first frame on the
//!   reliable stream. Clients talk only to the host, which relays (§12.2).
//! - **Channels.** Reliable messages go on one bidirectional stream per connection, framed
//!   as a little-endian `u32` length plus the bytes. Unreliable ones are QUIC datagrams of at
//!   most [`MAX_DATAGRAM`] bytes.
//! - **Trust.** The host makes a fresh self-signed certificate. Its SHA-256 fingerprint
//!   travels in the [`LobbyCode`], and a client accepts only that certificate (pinning),
//!   with no certificate authorities.
//! - **Relay.** A host behind NAT can go through a [`crate::relay::Relay`] instead
//!   ([`QuicEndpoint::host_via_relay`]). Its lobby code then starts with `relay:` and names
//!   the relay's address, and clients connect through the relay with no other change.
//! - **Threads.** The [`Transport`] side is synchronous and non-blocking, like the in-memory
//!   one. Each endpoint runs `quinn` on its own current-thread tokio runtime in a background
//!   thread and talks to it over channels. Dropping the endpoint shuts it down.

use crate::transport::{check_size, Channel, Packet, PeerId, PeerIds, Transport, TransportError};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::net::SocketAddr;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::mpsc as amsc;

/// ALPN protocol id.
const ALPN: &[u8] = b"tt/1";
/// Name the host's certificate is issued to (not checked: the fingerprint is).
const SERVER_NAME: &str = "terraform-tactics";
/// Largest reliable frame accepted, bytes (a corrupt length can't make us allocate more).
const MAX_FRAME: usize = 16 << 20;

/// Why a QUIC endpoint couldn't start.
#[derive(Debug)]
pub enum QuicError {
    /// Binding, TLS or certificate setup failed.
    Setup(String),
    /// Couldn't connect to the host, or it didn't assign an id in time.
    Connect(String),
    /// A lobby code that doesn't parse.
    BadLobbyCode(String),
}

impl fmt::Display for QuicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QuicError::Setup(e) => write!(f, "QUIC setup: {e}"),
            QuicError::Connect(e) => write!(f, "QUIC connect: {e}"),
            QuicError::BadLobbyCode(e) => write!(f, "bad lobby code: {e}"),
        }
    }
}

impl std::error::Error for QuicError {}

/// SHA-256 of the host's certificate (DER).
pub type Fingerprint = [u8; 32];

/// What a client needs to join: the host's address and its certificate fingerprint.
/// Written as `<addr>#<64 hex digits>`, e.g. `203.0.113.7:7777#9f86d0…`. A host behind a
/// relay is `relay:<relay addr>#<64 hex digits>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LobbyCode {
    /// Host address, or the relay's when `relayed`.
    pub addr: SocketAddr,
    /// Pinned certificate fingerprint.
    pub fingerprint: Fingerprint,
    /// Reach the host through the relay at `addr` ([`crate::relay`]).
    pub relayed: bool,
}

impl LobbyCode {
    /// The relay lobby id: the fingerprint's first 8 bytes.
    pub fn lobby_id(&self) -> crate::relay::LobbyId {
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.fingerprint[..8]);
        u64::from_le_bytes(b)
    }
}

impl fmt::Display for LobbyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.relayed {
            write!(f, "relay:")?;
        }
        write!(f, "{}#", self.addr)?;
        for b in self.fingerprint {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl std::str::FromStr for LobbyCode {
    type Err = QuicError;
    fn from_str(s: &str) -> Result<Self, QuicError> {
        let bad = || QuicError::BadLobbyCode(s.to_string());
        let (relayed, rest) = match s.strip_prefix("relay:") {
            Some(r) => (true, r),
            None => (false, s),
        };
        let (addr, hex) = rest.rsplit_once('#').ok_or_else(bad)?;
        let addr: SocketAddr = addr.parse().map_err(|_| bad())?;
        if hex.len() != 64 || !hex.is_ascii() {
            return Err(bad());
        }
        let mut fingerprint = [0u8; 32];
        for (i, b) in fingerprint.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| bad())?;
        }
        Ok(LobbyCode {
            addr,
            fingerprint,
            relayed,
        })
    }
}

fn fingerprint_of(cert: &[u8]) -> Fingerprint {
    Sha256::digest(cert).into()
}

/// Accepts exactly one certificate: the one whose fingerprint is pinned.
#[derive(Debug)]
struct Pinned {
    fingerprint: Fingerprint,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if fingerprint_of(end_entity.as_ref()) == self.fingerprint {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "host certificate doesn't match the lobby code".into(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn transport_config() -> Arc<quinn::TransportConfig> {
    let mut t = quinn::TransportConfig::default();
    // Room for a full MAX_DATAGRAM plus QUIC overhead on an ordinary 1500-byte path.
    t.initial_mtu(1400);
    t.keep_alive_interval(Some(Duration::from_secs(2)));
    t.max_idle_timeout(Some(
        quinn::IdleTimeout::try_from(Duration::from_secs(30)).expect("30 s is a valid timeout"),
    ));
    Arc::new(t)
}

/// One message for the network thread.
struct Out {
    to: PeerId,
    channel: Channel,
    bytes: Vec<u8>,
}

/// A connection the network thread can write to.
struct Link {
    conn: quinn::Connection,
    reliable: amsc::UnboundedSender<Vec<u8>>,
}

/// A QUIC endpoint: the host, or a client connected to it. See the [module docs](self).
pub struct QuicEndpoint {
    id: PeerId,
    out: amsc::UnboundedSender<Out>,
    inbox: mpsc::Receiver<Packet>,
    peers: Arc<Mutex<Vec<PeerId>>>,
    local_addr: SocketAddr,
    lobby: Option<LobbyCode>,
    thread: Option<JoinHandle<()>>,
}

impl fmt::Debug for QuicEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuicEndpoint")
            .field("id", &self.id)
            .field("local_addr", &self.local_addr)
            .finish()
    }
}

impl QuicEndpoint {
    /// Listen on `bind` as the host (`PeerId(0)`) with a fresh self-signed certificate.
    /// [`QuicEndpoint::lobby_code`] is what clients need to join.
    pub fn host(bind: SocketAddr) -> Result<QuicEndpoint, QuicError> {
        Self::host_from(bind, 1)
    }

    /// [`QuicEndpoint::host`], numbering remote peers from `first_id` (host-and-play keeps
    /// the low ids for its in-memory local client, see [`crate::Mux`]).
    pub fn host_from(bind: SocketAddr, first_id: u16) -> Result<QuicEndpoint, QuicError> {
        Self::host_with(Via::Direct(bind), PeerIds::starting_at(first_id))
    }

    /// [`QuicEndpoint::host`], taking remote peers' ids from `ids`, which other host
    /// endpoints may share (a WebTransport endpoint for browsers, #378).
    pub fn host_shared(bind: SocketAddr, ids: PeerIds) -> Result<QuicEndpoint, QuicError> {
        Self::host_with(Via::Direct(bind), ids)
    }

    /// Host through the relay at `relay` (#50): register a lobby there and take clients
    /// through it. Numbers remote peers from `first_id`, like [`QuicEndpoint::host_from`].
    /// The lobby code names the relay.
    pub fn host_via_relay(relay: SocketAddr, first_id: u16) -> Result<QuicEndpoint, QuicError> {
        Self::host_with(Via::Relay(relay), PeerIds::starting_at(first_id))
    }

    fn host_with(via: Via, ids: PeerIds) -> Result<QuicEndpoint, QuicError> {
        let setup = |e: &dyn fmt::Display| QuicError::Setup(e.to_string());
        let cert = rcgen::generate_simple_self_signed(vec![SERVER_NAME.to_string()])
            .map_err(|e| setup(&e))?;
        let der = cert.cert.der().clone();
        let fingerprint = fingerprint_of(der.as_ref());
        let code = move |addr| LobbyCode {
            addr,
            fingerprint,
            relayed: matches!(via, Via::Relay(_)),
        };
        let key = PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
        let mut tls = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| setup(&e))?
            .with_no_client_auth()
            .with_single_cert(vec![der], key.into())
            .map_err(|e| setup(&e))?;
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let crypto = QuicServerConfig::try_from(tls).map_err(|e| setup(&e))?;
        let mut server = quinn::ServerConfig::with_crypto(Arc::new(crypto));
        server.transport_config(transport_config());

        let (out_tx, out_rx) = amsc::unbounded_channel();
        let (in_tx, in_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let peers = Arc::new(Mutex::new(Vec::new()));
        let peers2 = peers.clone();
        let thread = std::thread::Builder::new()
            .name("tt-quic-host".into())
            .spawn(move || {
                let rt = match runtime() {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                rt.block_on(async move {
                    let lobby = code(via.addr()).lobby_id();
                    let endpoint = match server_endpoint(via, server, lobby).await {
                        Ok(e) => e,
                        Err(e) => {
                            let _ = ready_tx.send(Err(QuicError::Setup(e.to_string())));
                            return;
                        }
                    };
                    let addr = match via {
                        Via::Direct(_) => endpoint.local_addr(),
                        Via::Relay(relay) => Ok(relay),
                    };
                    let _ = ready_tx.send(addr.map_err(|e| QuicError::Setup(e.to_string())));
                    host_loop(endpoint, out_rx, in_tx, peers2, ids).await;
                });
            })
            .map_err(|e| setup(&e))?;
        let public = ready_rx
            .recv()
            .map_err(|e| QuicError::Setup(e.to_string()))??;
        Ok(QuicEndpoint {
            id: PeerId(0),
            out: out_tx,
            inbox: in_rx,
            peers,
            local_addr: public,
            lobby: Some(code(crate::transport::advertised(public))),
            thread: Some(thread),
        })
    }

    /// Connect to the host in `code` (its certificate must match the code's fingerprint)
    /// and wait up to `timeout` for it to assign this client an id.
    pub fn connect(code: &LobbyCode, timeout: Duration) -> Result<QuicEndpoint, QuicError> {
        let conn_err = |e: &dyn fmt::Display| QuicError::Connect(e.to_string());
        let p = provider();
        let mut tls = rustls::ClientConfig::builder_with_provider(p.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| QuicError::Setup(e.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned {
                fingerprint: code.fingerprint,
                provider: p,
            }))
            .with_no_client_auth();
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let crypto =
            QuicClientConfig::try_from(tls).map_err(|e| QuicError::Setup(e.to_string()))?;
        let mut client = quinn::ClientConfig::new(Arc::new(crypto));
        client.transport_config(transport_config());
        let bind: SocketAddr = if code.addr.is_ipv6() {
            "[::]:0".parse().expect("literal")
        } else {
            "0.0.0.0:0".parse().expect("literal")
        };
        let host_addr = code.addr;
        let relay = code.relayed.then(|| (code.addr, code.lobby_id()));

        let (out_tx, out_rx) = amsc::unbounded_channel();
        let (in_tx, in_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("tt-quic-client".into())
            .spawn(move || {
                let rt = match runtime() {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                rt.block_on(async move {
                    match client_connect(bind, client, host_addr, relay).await {
                        Ok((endpoint, conn, send, recv, id)) => {
                            let local = endpoint.local_addr().unwrap_or(bind);
                            let _ = ready_tx.send(Ok((id, local)));
                            client_loop(conn, send, recv, out_rx, in_tx).await;
                            endpoint.close(0u32.into(), b"bye");
                            endpoint.wait_idle().await;
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                        }
                    }
                });
            })
            .map_err(|e| conn_err(&e))?;
        let (id, local_addr) = ready_rx.recv_timeout(timeout).map_err(|e| conn_err(&e))??;
        Ok(QuicEndpoint {
            id,
            out: out_tx,
            inbox: in_rx,
            peers: Arc::new(Mutex::new(vec![PeerId(0)])),
            local_addr,
            lobby: None,
            thread: Some(thread),
        })
    }

    /// The host's lobby code (`None` on a client).
    pub fn lobby_code(&self) -> Option<LobbyCode> {
        self.lobby
    }

    /// The bound UDP address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Peers connected right now (the host's clients; a client's only peer is the host).
    pub fn peers(&self) -> Vec<PeerId> {
        self.peers.lock().map(|p| p.clone()).unwrap_or_default()
    }
}

impl Drop for QuicEndpoint {
    fn drop(&mut self) {
        // Closing the outbox ends the network loop, which closes the connections.
        let (dead, _) = amsc::unbounded_channel();
        self.out = dead;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Transport for QuicEndpoint {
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

fn runtime() -> Result<tokio::runtime::Runtime, QuicError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| QuicError::Setup(e.to_string()))
}

async fn write_frame(s: &mut quinn::SendStream, bytes: &[u8]) -> bool {
    let len = (bytes.len() as u32).to_le_bytes();
    s.write_all(&len).await.is_ok() && s.write_all(bytes).await.is_ok()
}

async fn read_frame(r: &mut quinn::RecvStream) -> Option<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await.ok()?;
    let n = u32::from_le_bytes(len) as usize;
    if n > MAX_FRAME {
        return None;
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf).await.ok()?;
    Some(buf)
}

/// Forward a connection's reliable frames and datagrams into `inbox` as coming from `from`.
fn spawn_readers(
    conn: quinn::Connection,
    mut recv: quinn::RecvStream,
    from: PeerId,
    inbox: mpsc::Sender<Packet>,
) {
    let inbox2 = inbox.clone();
    tokio::spawn(async move {
        while let Some(bytes) = read_frame(&mut recv).await {
            let p = Packet {
                from,
                channel: Channel::Reliable,
                bytes,
            };
            if inbox.send(p).is_err() {
                break;
            }
        }
    });
    tokio::spawn(async move {
        while let Ok(d) = conn.read_datagram().await {
            let p = Packet {
                from,
                channel: Channel::Unreliable,
                bytes: d.to_vec(),
            };
            if inbox2.send(p).is_err() {
                break;
            }
        }
    });
}

/// A writer task for one connection's reliable stream.
fn spawn_writer(mut send: quinn::SendStream) -> amsc::UnboundedSender<Vec<u8>> {
    let (tx, mut rx) = amsc::unbounded_channel::<Vec<u8>>();
    tokio::spawn(async move {
        while let Some(bytes) = rx.recv().await {
            if !write_frame(&mut send, &bytes).await {
                break;
            }
        }
        let _ = send.finish();
    });
    tx
}

fn deliver(links: &BTreeMap<PeerId, Link>, out: Out) {
    let Some(link) = links.get(&out.to) else {
        return;
    };
    match out.channel {
        Channel::Reliable => {
            let _ = link.reliable.send(out.bytes);
        }
        Channel::Unreliable => {
            // A full send buffer or a closed connection drops it: unreliable by contract.
            let _ = link.conn.send_datagram(bytes::Bytes::from(out.bytes));
        }
    }
}

async fn host_loop(
    endpoint: quinn::Endpoint,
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
                let Some(incoming) = incoming else { break };
                let id = ids.next();
                let inbox = inbox.clone();
                let joined = joined_tx.clone();
                tokio::spawn(async move {
                    let Ok(conn) = incoming.await else { return };
                    let Ok((mut send, mut recv)) = conn.accept_bi().await else { return };
                    // The client opens with an empty frame; the host answers with its id.
                    if read_frame(&mut recv).await.is_none()
                        || !write_frame(&mut send, &id.0.to_le_bytes()).await
                    {
                        return;
                    }
                    spawn_readers(conn.clone(), recv, id, inbox);
                    let reliable = spawn_writer(send);
                    let _ = joined.send((id, Link { conn, reliable }));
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

type Connected = (
    quinn::Endpoint,
    quinn::Connection,
    quinn::SendStream,
    quinn::RecvStream,
    PeerId,
);

/// How a host is reached.
#[derive(Clone, Copy, Debug)]
enum Via {
    /// Listening on this address.
    Direct(SocketAddr),
    /// Through the relay at this address.
    Relay(SocketAddr),
}

impl Via {
    fn addr(self) -> SocketAddr {
        match self {
            Via::Direct(a) | Via::Relay(a) => a,
        }
    }
}

/// Any local address of the same family as `peer`.
fn unspecified_for(peer: SocketAddr) -> SocketAddr {
    if peer.is_ipv6() {
        "[::]:0".parse().expect("literal")
    } else {
        "0.0.0.0:0".parse().expect("literal")
    }
}

/// How long a host waits for the relay to accept its lobby.
const RELAY_REGISTER_TIMEOUT: Duration = Duration::from_secs(5);

async fn server_endpoint(
    via: Via,
    server: quinn::ServerConfig,
    lobby: crate::relay::LobbyId,
) -> std::io::Result<quinn::Endpoint> {
    match via {
        Via::Direct(bind) => quinn::Endpoint::server(server, bind),
        Via::Relay(relay) => {
            let sock = crate::relay::RelaySocket::open(
                unspecified_for(relay),
                relay,
                crate::relay::Role::Host(lobby),
                RELAY_REGISTER_TIMEOUT,
            )
            .await?;
            quinn::Endpoint::new_with_abstract_socket(
                quinn::EndpointConfig::default(),
                Some(server),
                Arc::new(sock),
                Arc::new(quinn::TokioRuntime),
            )
        }
    }
}

async fn client_connect(
    bind: SocketAddr,
    cfg: quinn::ClientConfig,
    host: SocketAddr,
    relay: Option<(SocketAddr, crate::relay::LobbyId)>,
) -> Result<Connected, QuicError> {
    let err = |e: &dyn fmt::Display| QuicError::Connect(e.to_string());
    let endpoint = match relay {
        None => quinn::Endpoint::client(bind).map_err(|e| err(&e))?,
        Some((relay, lobby)) => {
            let sock = crate::relay::RelaySocket::open(
                bind,
                relay,
                crate::relay::Role::Client(lobby),
                Duration::ZERO,
            )
            .await
            .map_err(|e| err(&e))?;
            quinn::Endpoint::new_with_abstract_socket(
                quinn::EndpointConfig::default(),
                None,
                Arc::new(sock),
                Arc::new(quinn::TokioRuntime),
            )
            .map_err(|e| err(&e))?
        }
    };
    let conn = endpoint
        .connect_with(cfg, host, SERVER_NAME)
        .map_err(|e| err(&e))?
        .await
        .map_err(|e| err(&e))?;
    let (mut send, mut recv) = conn.open_bi().await.map_err(|e| err(&e))?;
    // A stream only reaches the host once something is written on it.
    if !write_frame(&mut send, &[]).await {
        return Err(QuicError::Connect("stream closed".into()));
    }
    let id = read_frame(&mut recv)
        .await
        .filter(|f| f.len() == 2)
        .ok_or_else(|| QuicError::Connect("no id from the host".into()))?;
    Ok((
        endpoint,
        conn,
        send,
        recv,
        PeerId(u16::from_le_bytes([id[0], id[1]])),
    ))
}

async fn client_loop(
    conn: quinn::Connection,
    send: quinn::SendStream,
    recv: quinn::RecvStream,
    mut out: amsc::UnboundedReceiver<Out>,
    inbox: mpsc::Sender<Packet>,
) {
    let host = PeerId(0);
    spawn_readers(conn.clone(), recv, host, inbox);
    let mut links = BTreeMap::new();
    links.insert(
        host,
        Link {
            conn: conn.clone(),
            reliable: spawn_writer(send),
        },
    );
    while let Some(msg) = out.recv().await {
        deliver(&links, msg);
    }
    conn.close(0u32.into(), b"client closed");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::MAX_DATAGRAM;
    use std::time::Instant;

    fn loopback() -> SocketAddr {
        "127.0.0.1:0".parse().expect("literal")
    }

    /// Poll `ep` until `n` packets arrive or 5 s pass.
    fn collect(ep: &mut QuicEndpoint, n: usize) -> Vec<Packet> {
        let t0 = Instant::now();
        let mut got = Vec::new();
        while got.len() < n && t0.elapsed() < Duration::from_secs(5) {
            match ep.recv() {
                Some(p) => got.push(p),
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        got
    }

    #[test]
    fn lobby_codes_round_trip() {
        let mut code = LobbyCode {
            addr: "203.0.113.7:7777".parse().unwrap(),
            fingerprint: core::array::from_fn(|i| i as u8 * 7),
            relayed: false,
        };
        let s = code.to_string();
        assert_eq!(s.parse::<LobbyCode>().unwrap(), code);
        code.relayed = true;
        let s = code.to_string();
        assert!(s.starts_with("relay:203.0.113.7:7777#"), "{s}");
        assert_eq!(s.parse::<LobbyCode>().unwrap(), code);
        assert!("203.0.113.7:7777#abc".parse::<LobbyCode>().is_err());
        assert!("nonsense".parse::<LobbyCode>().is_err());
    }

    #[test]
    fn host_and_clients_exchange_reliable_and_datagram_messages() {
        let mut host = QuicEndpoint::host(loopback()).expect("host");
        let code = host.lobby_code().expect("code");
        let mut a = QuicEndpoint::connect(&code, Duration::from_secs(5)).expect("a");
        let mut b = QuicEndpoint::connect(&code, Duration::from_secs(5)).expect("b");
        assert_eq!((a.local_id(), b.local_id()), (PeerId(1), PeerId(2)));
        // Wait for the host to register both.
        let t0 = Instant::now();
        while host.peers().len() < 2 && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(host.peers(), [PeerId(1), PeerId(2)]);

        // Reliable: in order, both ways.
        for k in 0..50u8 {
            a.send(PeerId(0), Channel::Reliable, &[k; 3000]).unwrap();
        }
        let got = collect(&mut host, 50);
        assert_eq!(got.len(), 50);
        assert!(got.iter().all(|p| p.from == PeerId(1)));
        assert!(got
            .iter()
            .enumerate()
            .all(|(k, p)| p.bytes == [k as u8; 3000]));
        host.send(PeerId(2), Channel::Reliable, b"hello b").unwrap();
        assert_eq!(collect(&mut b, 1)[0].bytes, b"hello b");

        // Unreliable: a full MAX_DATAGRAM fits (loopback doesn't lose them).
        b.send(PeerId(0), Channel::Unreliable, &[9; MAX_DATAGRAM])
            .unwrap();
        let d = collect(&mut host, 1);
        assert_eq!(d.len(), 1, "a {MAX_DATAGRAM}-byte datagram arrives");
        assert_eq!((d[0].from, d[0].channel), (PeerId(2), Channel::Unreliable));
        assert!(b
            .send(PeerId(0), Channel::Unreliable, &[0; MAX_DATAGRAM + 1])
            .is_err());
        assert_eq!(
            a.send(PeerId(5), Channel::Reliable, b"x"),
            Err(TransportError::UnknownPeer(PeerId(5)))
        );
    }

    #[test]
    fn host_and_clients_talk_through_a_relay() {
        let relay = crate::relay::Relay::spawn(loopback()).expect("relay");
        let mut host = QuicEndpoint::host_via_relay(relay.local_addr(), 1).expect("host");
        let code = host.lobby_code().expect("code");
        assert!(code.relayed && code.addr == relay.local_addr());
        let code: LobbyCode = code.to_string().parse().expect("round trip");
        let mut a = QuicEndpoint::connect(&code, Duration::from_secs(5)).expect("a");
        let mut b = QuicEndpoint::connect(&code, Duration::from_secs(5)).expect("b");
        assert_eq!((a.local_id(), b.local_id()), (PeerId(1), PeerId(2)));
        let t0 = Instant::now();
        while host.peers().len() < 2 && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        for k in 0..20u8 {
            a.send(PeerId(0), Channel::Reliable, &[k; 3000]).unwrap();
        }
        let got = collect(&mut host, 20);
        assert_eq!(got.len(), 20);
        assert!(got
            .iter()
            .enumerate()
            .all(|(k, p)| p.from == PeerId(1) && p.bytes == [k as u8; 3000]));
        host.send(PeerId(2), Channel::Reliable, b"hello b").unwrap();
        assert_eq!(collect(&mut b, 1)[0].bytes, b"hello b");
        b.send(PeerId(0), Channel::Unreliable, &[9; MAX_DATAGRAM])
            .unwrap();
        let d = collect(&mut host, 1);
        assert_eq!(d.len(), 1, "a full datagram crosses the relay");
        assert_eq!((d[0].from, d[0].channel), (PeerId(2), Channel::Unreliable));
        // A tampered code can't reach the lobby (or the pinned certificate).
        let mut wrong = code;
        wrong.fingerprint[0] ^= 1;
        assert!(QuicEndpoint::connect(&wrong, Duration::from_secs(2)).is_err());
    }

    #[test]
    fn hosting_needs_a_live_relay() {
        // Nothing listens here: registration times out instead of hanging.
        let dead = std::net::UdpSocket::bind(loopback()).expect("bind");
        let addr = dead.local_addr().expect("addr");
        drop(dead);
        assert!(matches!(
            QuicEndpoint::host_via_relay(addr, 1),
            Err(QuicError::Setup(_))
        ));
    }

    #[test]
    fn a_client_refuses_a_host_whose_certificate_isnt_pinned() {
        let host = QuicEndpoint::host(loopback()).expect("host");
        let mut code = host.lobby_code().expect("code");
        code.fingerprint[0] ^= 1;
        let r = QuicEndpoint::connect(&code, Duration::from_secs(5));
        assert!(matches!(r, Err(QuicError::Connect(_))), "{r:?}");
    }
}
