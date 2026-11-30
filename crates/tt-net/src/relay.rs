//! A UDP relay for hosts behind NAT (§12.3, #50).
//!
//! A host that can't accept inbound UDP registers a lobby with a public relay
//! ([`Relay`], `tt-server --relay ADDR`). Clients send to the relay, and the relay forwards
//! between them and the host. QUIC runs end to end on top, so TLS and the pinned
//! certificate are unchanged: the relay sees only encrypted packets.
//!
//! The host's NAT only ever sees traffic between its one socket and the relay's one port,
//! which every NAT lets back in. That is why every packet carries a small header naming
//! its lobby or client, instead of the relay opening a port per peer.
//!
//! # Wire format (one UDP datagram each)
//! | Byte 0 | Rest | Direction |
//! | --- | --- | --- |
//! | `HOST_HELLO` | lobby `u64` | host → relay: register, or keep alive |
//! | `HOST_OK` | lobby `u64` | relay → host |
//! | `REFUSED` | lobby `u64` | relay → host: another address holds the lobby |
//! | `TO_HOST` | lobby `u64`, payload | client → relay |
//! | `FROM_CLIENT` | client tag `u32`, payload | relay → host |
//! | `TO_CLIENT` | client tag `u32`, payload | host → relay |
//! | `FROM_HOST` | payload | relay → client |
//!
//! Integers are little-endian. The lobby id is the first 8 bytes of the host's certificate
//! fingerprint, so only holders of the lobby code know it. A lobby belongs to the first
//! address that registers it, until that address is silent for [`EXPIRY`]. Client tags
//! are given out per lobby, in order of first contact.
//!
//! On the QUIC side, [`RelaySocket`] is a `quinn` [`AsyncUdpSocket`] that adds and strips
//! the headers. To `quinn`, a client is the relay's address and each of the host's
//! clients is a stand-in address that encodes its tag.

use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, UdpPoller};
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, IoSliceMut};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::oneshot;

/// Host registration or keep-alive.
pub const HOST_HELLO: u8 = 1;
/// Registration accepted.
pub const HOST_OK: u8 = 2;
/// Client → host.
pub const TO_HOST: u8 = 3;
/// Relay → host, from a client.
pub const FROM_CLIENT: u8 = 4;
/// Host → client.
pub const TO_CLIENT: u8 = 5;
/// Relay → client, from the host.
pub const FROM_HOST: u8 = 6;
/// Registration refused: the lobby is held by another address.
pub const REFUSED: u8 = 7;

/// A lobby or client the relay hasn't heard from for this long is forgotten.
pub const EXPIRY: Duration = Duration::from_secs(30);
/// How often a host re-registers.
pub const KEEPALIVE: Duration = Duration::from_secs(5);
/// Most lobbies one relay serves.
pub const MAX_LOBBIES: usize = 4096;
/// Most clients in one lobby.
pub const MAX_CLIENTS: usize = 64;
/// Largest datagram handled, header included.
const MAX_PACKET: usize = 4096;

/// A lobby id (the first 8 bytes of the host's certificate fingerprint).
pub type LobbyId = u64;

struct Lobby {
    host: SocketAddr,
    seen: Instant,
    next_tag: u32,
    /// Tag → (client address, last heard).
    clients: BTreeMap<u32, (SocketAddr, Instant)>,
}

/// Lobby bookkeeping, separate from the socket so it can be tested on its own.
#[derive(Default)]
struct Table {
    lobbies: BTreeMap<LobbyId, Lobby>,
    /// (lobby, client address) → tag.
    tags: BTreeMap<(LobbyId, SocketAddr), u32>,
    /// Host address → lobby.
    hosts: BTreeMap<SocketAddr, LobbyId>,
}

/// What the relay should send in answer to one datagram.
type Reply = Option<(SocketAddr, Vec<u8>)>;

impl Table {
    fn handle(&mut self, from: SocketAddr, pkt: &[u8], now: Instant) -> Reply {
        let (&kind, body) = pkt.split_first()?;
        match kind {
            HOST_HELLO => {
                let lobby = u64::from_le_bytes(body.get(..8)?.try_into().ok()?);
                let ok = match self.lobbies.get_mut(&lobby) {
                    Some(l) if l.host == from => {
                        l.seen = now;
                        true
                    }
                    Some(_) => false,
                    None if self.hosts.len() < MAX_LOBBIES && !self.hosts.contains_key(&from) => {
                        self.lobbies.insert(
                            lobby,
                            Lobby {
                                host: from,
                                seen: now,
                                next_tag: 1,
                                clients: BTreeMap::new(),
                            },
                        );
                        self.hosts.insert(from, lobby);
                        true
                    }
                    None => false,
                };
                let mut r = vec![if ok { HOST_OK } else { REFUSED }];
                r.extend(lobby.to_le_bytes());
                Some((from, r))
            }
            TO_HOST => {
                let lobby = u64::from_le_bytes(body.get(..8)?.try_into().ok()?);
                let l = self.lobbies.get_mut(&lobby)?;
                let tag = match self.tags.get(&(lobby, from)) {
                    Some(&t) => t,
                    None => {
                        if l.clients.len() >= MAX_CLIENTS || l.next_tag >= 1 << 24 {
                            return None;
                        }
                        let t = l.next_tag;
                        l.next_tag += 1;
                        self.tags.insert((lobby, from), t);
                        t
                    }
                };
                l.clients.insert(tag, (from, now));
                let mut r = Vec::with_capacity(body.len() - 8 + 5);
                r.push(FROM_CLIENT);
                r.extend(tag.to_le_bytes());
                r.extend(&body[8..]);
                Some((l.host, r))
            }
            TO_CLIENT => {
                let lobby = *self.hosts.get(&from)?;
                let l = self.lobbies.get_mut(&lobby)?;
                l.seen = now;
                let tag = u32::from_le_bytes(body.get(..4)?.try_into().ok()?);
                let (to, _) = *l.clients.get(&tag)?;
                let mut r = Vec::with_capacity(body.len() - 4 + 1);
                r.push(FROM_HOST);
                r.extend(&body[4..]);
                Some((to, r))
            }
            _ => None,
        }
    }

    /// Forget lobbies and clients silent for [`EXPIRY`].
    fn expire(&mut self, now: Instant) {
        let stale = |seen: Instant| now.saturating_duration_since(seen) > EXPIRY;
        let tags = &mut self.tags;
        let hosts = &mut self.hosts;
        self.lobbies.retain(|&id, l| {
            l.clients.retain(|_, (addr, seen)| {
                let keep = !stale(*seen);
                if !keep {
                    tags.remove(&(id, *addr));
                }
                keep
            });
            let keep = !stale(l.seen);
            if !keep {
                hosts.remove(&l.host);
                for (addr, _) in l.clients.values() {
                    tags.remove(&(id, *addr));
                }
            }
            keep
        });
    }
}

/// A running relay (`tt-server --relay ADDR`). Dropping it stops the relay.
pub struct Relay {
    local_addr: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl fmt::Debug for Relay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Relay")
            .field("local_addr", &self.local_addr)
            .finish()
    }
}

impl Relay {
    /// Listen on `bind` and relay until dropped.
    pub fn spawn(bind: SocketAddr) -> io::Result<Relay> {
        let std_sock = std::net::UdpSocket::bind(bind)?;
        std_sock.set_nonblocking(true)?;
        let local_addr = std_sock.local_addr()?;
        let (stop_tx, mut stop_rx) = oneshot::channel();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let thread = std::thread::Builder::new()
            .name("tt-relay".into())
            .spawn(move || {
                rt.block_on(async move {
                    let Ok(sock) = UdpSocket::from_std(std_sock) else {
                        return;
                    };
                    let mut table = Table::default();
                    let mut buf = vec![0u8; MAX_PACKET];
                    let mut sweep = tokio::time::interval(Duration::from_secs(5));
                    loop {
                        tokio::select! {
                            _ = &mut stop_rx => break,
                            _ = sweep.tick() => table.expire(Instant::now()),
                            r = sock.recv_from(&mut buf) => {
                                // Errors (e.g. ICMP port unreachable surfacing on some
                                // platforms) concern one peer, not the relay.
                                let Ok((n, from)) = r else { continue };
                                if let Some((to, out)) = table.handle(from, &buf[..n], Instant::now()) {
                                    let _ = sock.send_to(&out, to).await;
                                }
                            }
                        }
                    }
                });
            })?;
        Ok(Relay {
            local_addr,
            stop: Some(stop_tx),
            thread: Some(thread),
        })
    }

    /// The bound address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Block until the relay stops (it only stops when dropped, so: forever).
    pub fn wait(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The stand-in address `quinn` sees for the host's client `tag`.
fn tag_addr(tag: u32) -> SocketAddr {
    let [_, b, c, d] = tag.to_be_bytes();
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(240, b, c, d)), 1)
}

/// Inverse of [`tag_addr`].
fn addr_tag(addr: SocketAddr) -> Option<u32> {
    match addr {
        SocketAddr::V4(v) if v.port() == 1 && v.ip().octets()[0] == 240 => {
            let [_, b, c, d] = v.ip().octets();
            Some(u32::from_be_bytes([0, b, c, d]))
        }
        _ => None,
    }
}

/// Which end of a relayed connection a [`RelaySocket`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The host of `lobby`.
    Host(LobbyId),
    /// A client of `lobby`.
    Client(LobbyId),
}

/// A `quinn` socket that talks through a [`Relay`]; see the [module docs](self).
#[derive(Debug)]
pub struct RelaySocket {
    sock: Arc<UdpSocket>,
    relay: SocketAddr,
    role: Role,
}

impl RelaySocket {
    /// Bind a local socket and, for a host, register `role`'s lobby with the relay
    /// (retrying for up to `timeout`). Needs a tokio runtime.
    pub async fn open(
        bind: SocketAddr,
        relay: SocketAddr,
        role: Role,
        timeout: Duration,
    ) -> io::Result<RelaySocket> {
        let sock = Arc::new(UdpSocket::bind(bind).await?);
        if let Role::Host(lobby) = role {
            register(&sock, relay, lobby, timeout).await?;
            // Keep the lobby (and the NAT mapping) alive for as long as the socket lives.
            let weak = Arc::downgrade(&sock);
            tokio::spawn(async move {
                let mut hello = vec![HOST_HELLO];
                hello.extend(lobby.to_le_bytes());
                loop {
                    tokio::time::sleep(KEEPALIVE).await;
                    let Some(s) = weak.upgrade() else { break };
                    let _ = s.send_to(&hello, relay).await;
                }
            });
        }
        Ok(RelaySocket { sock, relay, role })
    }
}

async fn register(
    sock: &UdpSocket,
    relay: SocketAddr,
    lobby: LobbyId,
    timeout: Duration,
) -> io::Result<()> {
    let mut hello = vec![HOST_HELLO];
    hello.extend(lobby.to_le_bytes());
    let deadline = tokio::time::Instant::now() + timeout;
    let mut buf = [0u8; 64];
    while tokio::time::Instant::now() < deadline {
        sock.send_to(&hello, relay).await?;
        let wait = tokio::time::timeout(Duration::from_millis(250), sock.recv_from(&mut buf));
        if let Ok(Ok((n, from))) = wait.await {
            if from == relay && n == 9 && buf[1..9] == lobby.to_le_bytes() {
                match buf[0] {
                    HOST_OK => return Ok(()),
                    REFUSED => {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            "the relay refused the lobby",
                        ))
                    }
                    _ => {}
                }
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!("no answer from the relay at {relay}"),
    ))
}

#[derive(Debug)]
struct Poller(Arc<UdpSocket>);

impl UdpPoller for Poller {
    fn poll_writable(self: Pin<&mut Self>, cx: &mut Context) -> Poll<io::Result<()>> {
        self.0.poll_send_ready(cx)
    }
}

impl AsyncUdpSocket for RelaySocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(Poller(self.sock.clone()))
    }

    fn try_send(&self, t: &Transmit) -> io::Result<()> {
        let mut pkt = Vec::with_capacity(t.contents.len() + 9);
        match self.role {
            Role::Host(_) => {
                // Not one of ours: nowhere to send it (unreliable by contract).
                let Some(tag) = addr_tag(t.destination) else {
                    return Ok(());
                };
                pkt.push(TO_CLIENT);
                pkt.extend(tag.to_le_bytes());
            }
            Role::Client(lobby) => {
                pkt.push(TO_HOST);
                pkt.extend(lobby.to_le_bytes());
            }
        }
        pkt.extend_from_slice(t.contents);
        self.sock.try_send_to(&pkt, self.relay).map(|_| ())
    }

    fn poll_recv(
        &self,
        cx: &mut Context,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let (Some(out), Some(m)) = (bufs.first_mut(), meta.first_mut()) else {
            return Poll::Ready(Ok(0));
        };
        let mut scratch = [0u8; MAX_PACKET];
        loop {
            let mut rb = tokio::io::ReadBuf::new(&mut scratch);
            let from = match self.sock.poll_recv_from(cx, &mut rb) {
                Poll::Ready(Ok(a)) => a,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            };
            let pkt = rb.filled();
            if from != self.relay || pkt.is_empty() {
                continue;
            }
            let (addr, payload) = match (self.role, pkt[0]) {
                (Role::Host(_), FROM_CLIENT) if pkt.len() >= 5 => {
                    let tag = u32::from_le_bytes([pkt[1], pkt[2], pkt[3], pkt[4]]);
                    (tag_addr(tag), &pkt[5..])
                }
                (Role::Client(_), FROM_HOST) => (self.relay, &pkt[1..]),
                // Registration answers and anything unexpected.
                _ => continue,
            };
            if payload.len() > out.len() {
                continue;
            }
            out[..payload.len()].copy_from_slice(payload);
            *m = RecvMeta {
                addr,
                len: payload.len(),
                stride: payload.len(),
                ecn: None,
                dst_ip: None,
            };
            return Poll::Ready(Ok(1));
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.sock.local_addr()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> SocketAddr {
        s.parse().expect("literal")
    }

    fn hello(lobby: u64) -> Vec<u8> {
        let mut v = vec![HOST_HELLO];
        v.extend(lobby.to_le_bytes());
        v
    }

    #[test]
    fn tag_addresses_round_trip() {
        for t in [1, 2, 255, 256, 70_000, (1 << 24) - 1] {
            assert_eq!(addr_tag(tag_addr(t)), Some(t));
        }
        assert_eq!(addr_tag(a("127.0.0.1:1")), None);
    }

    #[test]
    fn table_routes_between_host_and_clients() {
        let now = Instant::now();
        let mut t = Table::default();
        let (host, c1, c2) = (a("1.1.1.1:5"), a("2.2.2.2:6"), a("3.3.3.3:7"));
        assert_eq!(t.handle(host, &hello(9), now).unwrap().1[0], HOST_OK);
        // Someone else can't take the lobby.
        assert_eq!(t.handle(c1, &hello(9), now).unwrap().1[0], REFUSED);
        // Clients get tags in order of first contact.
        let mut to_host = vec![TO_HOST];
        to_host.extend(9u64.to_le_bytes());
        to_host.extend(b"hi");
        let (to, out) = t.handle(c1, &to_host, now).unwrap();
        assert_eq!(
            (to, out),
            (host, [&[FROM_CLIENT, 1, 0, 0, 0][..], b"hi"].concat())
        );
        let (_, out) = t.handle(c2, &to_host, now).unwrap();
        assert_eq!(out[1], 2);
        // The host answers client 2.
        let (to, out) = t
            .handle(host, &[TO_CLIENT, 2, 0, 0, 0, b'y', b'o'], now)
            .unwrap();
        assert_eq!((to, out), (c2, vec![FROM_HOST, b'y', b'o']));
        // Only the host can send to clients, and only to known tags.
        assert!(t.handle(c1, &[TO_CLIENT, 2, 0, 0, 0], now).is_none());
        assert!(t.handle(host, &[TO_CLIENT, 7, 0, 0, 0], now).is_none());
        // Unknown lobbies and junk go nowhere.
        let mut stray = to_host.clone();
        stray[1] ^= 1;
        assert!(t.handle(c1, &stray, now).is_none());
        assert!(t.handle(c1, &[], now).is_none());
        assert!(t.handle(c1, &[TO_HOST, 1], now).is_none());
        // Silence expires everything.
        t.expire(now + EXPIRY + Duration::from_secs(1));
        assert!(t.lobbies.is_empty() && t.tags.is_empty() && t.hosts.is_empty());
        assert_eq!(t.handle(c1, &hello(9), now).unwrap().1[0], HOST_OK);
    }
}
