//! Copy-paste signalling for browser-to-browser play over WebRTC (#401), with no network
//! dependencies, so it is tested natively and shared with the browser's transport
//! ([`crate::webrtc`]).
//!
//! Two browsers can only connect once each knows the other's ICE credentials, DTLS
//! fingerprint and candidate addresses. With no server to carry them, the players do: the
//! host's **invite** goes to the joiner (as text or a `?join=` link), and the joiner's
//! **reply** comes back. A full SDP is about a kilobyte of mostly boilerplate, so a code
//! carries only what differs and both sides rebuild the SDP from one data-channel template
//! ([`RtcCode::to_sdp`]).
//!
//! A code is `tt1-` then base64url (no padding) of:
//!
//! ```text
//! u8 kind (0 invite, 1 reply) · u16 LE peer id · u8 setup (0 actpass, 1 active, 2 passive)
//! u8 len + ice-ufrag · u8 len + ice-pwd · [u8; 32] SHA-256 fingerprint
//! u8 count, then per candidate: u8 (type << 4 | address kind) · address · u16 LE port
//! ```
//!
//! Address kinds: 0 IPv4 (4 bytes), 1 IPv6 (16), 2 an mDNS name `<uuid>.local` (16, the
//! UUID). Only UDP candidates for component 1 are kept; anything else in the SDP is
//! dropped, since the template rebuilds it.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

/// The text prefix of a code (format version 1).
pub const PREFIX: &str = "tt1-";
/// At most this many candidates go in a code (the rest are dropped, highest priority kept).
pub const MAX_CANDIDATES: usize = 8;
/// Data channel ids, negotiated out of band (`negotiated: true`), so neither side waits
/// for an `ondatachannel` event.
pub const CHANNEL_RELIABLE: u16 = 0;
/// The unreliable channel (`ordered: false, maxRetransmits: 0`).
pub const CHANNEL_UNRELIABLE: u16 = 1;
/// Reliable messages are cut into pieces of at most this many bytes (browsers cap a data
/// channel message, 256 KiB in Chrome), each led by a byte: 1 if more pieces follow.
pub const RELIABLE_PIECE: usize = 16 * 1024;

/// Which half of the exchange a code is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The host's offer, for the joiner.
    Invite,
    /// The joiner's answer, for the host.
    Reply,
}

/// The DTLS role (`a=setup:`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setup {
    /// An offer's: either role.
    ActPass,
    /// Starts the DTLS handshake.
    Active,
    /// Waits for it.
    Passive,
}

impl Setup {
    fn name(self) -> &'static str {
        match self {
            Setup::ActPass => "actpass",
            Setup::Active => "active",
            Setup::Passive => "passive",
        }
    }
}

/// A candidate's type (`typ`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CandidateType {
    /// The machine's own address (on a LAN, the one that matters).
    Host,
    /// Peer reflexive.
    Prflx,
    /// The address a STUN server saw (across NATs).
    Srflx,
    /// A TURN relay's.
    Relay,
}

impl CandidateType {
    fn name(self) -> &'static str {
        match self {
            CandidateType::Host => "host",
            CandidateType::Prflx => "prflx",
            CandidateType::Srflx => "srflx",
            CandidateType::Relay => "relay",
        }
    }
    /// RFC 8445 §5.1.2.2 type preferences.
    fn preference(self) -> u32 {
        match self {
            CandidateType::Host => 126,
            CandidateType::Prflx => 110,
            CandidateType::Srflx => 100,
            CandidateType::Relay => 0,
        }
    }
}

/// Where a candidate is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Address {
    /// IPv4.
    V4(Ipv4Addr),
    /// IPv6.
    V6(Ipv6Addr),
    /// `<uuid>.local`: browsers hide LAN addresses behind mDNS names, which the other
    /// browser resolves on the same network.
    Mdns([u8; 16]),
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Address::V4(a) => write!(f, "{a}"),
            Address::V6(a) => write!(f, "{a}"),
            Address::Mdns(u) => {
                for (i, b) in u.iter().enumerate() {
                    if matches!(i, 4 | 6 | 8 | 10) {
                        f.write_str("-")?;
                    }
                    write!(f, "{b:02x}")?;
                }
                f.write_str(".local")
            }
        }
    }
}

impl Address {
    fn parse(s: &str) -> Option<Address> {
        if let Ok(a) = s.parse::<Ipv4Addr>() {
            return Some(Address::V4(a));
        }
        if let Ok(a) = s.parse::<Ipv6Addr>() {
            return Some(Address::V6(a));
        }
        let uuid = s.strip_suffix(".local")?;
        let hex: Vec<u8> = uuid.bytes().filter(|&b| b != b'-').collect();
        if hex.len() != 32 || uuid.len() != 36 {
            return None;
        }
        let mut out = [0u8; 16];
        for (i, o) in out.iter_mut().enumerate() {
            *o = u8::from_str_radix(std::str::from_utf8(&hex[2 * i..2 * i + 2]).ok()?, 16).ok()?;
        }
        Some(Address::Mdns(out))
    }
}

/// One ICE candidate (UDP, component 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// Type.
    pub kind: CandidateType,
    /// Address.
    pub addr: Address,
    /// UDP port.
    pub port: u16,
}

/// One side's connection details: an invite or a reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RtcCode {
    /// Invite or reply.
    pub kind: Kind,
    /// The joiner's peer id on the host's transport: chosen by the host in the invite,
    /// echoed in the reply so the host knows which invite it answers.
    pub peer: u16,
    /// DTLS role.
    pub setup: Setup,
    /// `a=ice-ufrag`.
    pub ufrag: String,
    /// `a=ice-pwd`.
    pub pwd: String,
    /// The SHA-256 DTLS certificate fingerprint.
    pub fingerprint: [u8; 32],
    /// Where to reach this side.
    pub candidates: Vec<Candidate>,
}

/// Text that isn't a code, or an SDP missing what a code needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadCode(pub String);

impl fmt::Display for BadCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BadCode {}

impl RtcCode {
    /// The code for a local description (`RTCPeerConnection.localDescription.sdp`).
    pub fn from_sdp(kind: Kind, peer: u16, sdp: &str) -> Result<RtcCode, BadCode> {
        let mut ufrag = None;
        let mut pwd = None;
        let mut fingerprint = None;
        let mut setup = None;
        let mut candidates: Vec<(u32, Candidate)> = Vec::new();
        for line in sdp.lines().map(str::trim) {
            let Some(attr) = line.strip_prefix("a=") else {
                continue;
            };
            let (name, value) = attr.split_once(':').unwrap_or((attr, ""));
            match name {
                "ice-ufrag" if ufrag.is_none() => ufrag = Some(value.to_string()),
                "ice-pwd" if pwd.is_none() => pwd = Some(value.to_string()),
                "setup" if setup.is_none() => {
                    setup = match value {
                        "actpass" => Some(Setup::ActPass),
                        "active" => Some(Setup::Active),
                        "passive" => Some(Setup::Passive),
                        _ => None,
                    }
                }
                "fingerprint" if fingerprint.is_none() => {
                    let (alg, hex) = value.split_once(' ').unwrap_or(("", ""));
                    if alg.eq_ignore_ascii_case("sha-256") {
                        fingerprint = parse_fingerprint(hex);
                    }
                }
                "candidate" => {
                    if let Some(c) = parse_candidate(value) {
                        if !candidates.iter().any(|(_, k)| *k == c.1) {
                            candidates.push(c);
                        }
                    }
                }
                _ => {}
            }
        }
        let missing = |what: &str| BadCode(format!("the connection description has no {what}"));
        let ufrag = ufrag.ok_or_else(|| missing("ICE username"))?;
        let pwd = pwd.ok_or_else(|| missing("ICE password"))?;
        if ufrag.len() > 255 || pwd.len() > 255 {
            return Err(BadCode("ICE credentials too long".into()));
        }
        // Highest priority first, as the browser would try them.
        candidates.sort_by_key(|c| std::cmp::Reverse(c.0));
        candidates.truncate(MAX_CANDIDATES);
        Ok(RtcCode {
            kind,
            peer,
            setup: setup.ok_or_else(|| missing("DTLS role"))?,
            ufrag,
            pwd,
            fingerprint: fingerprint.ok_or_else(|| missing("SHA-256 fingerprint"))?,
            candidates: candidates.into_iter().map(|c| c.1).collect(),
        })
    }

    /// The SDP to hand `setRemoteDescription` (type `offer` for an invite, `answer` for a
    /// reply): one SCTP data-channel section, as browsers offer it, with this code's
    /// credentials, fingerprint and candidates.
    pub fn to_sdp(&self) -> String {
        let mut s = String::with_capacity(768);
        let mut line = |l: &str| {
            s.push_str(l);
            s.push_str("\r\n");
        };
        line("v=0");
        line(&format!(
            "o=- {} 2 IN IP4 127.0.0.1",
            1000 + self.peer as u64
        ));
        line("s=-");
        line("t=0 0");
        line("a=group:BUNDLE 0");
        line("a=msid-semantic: WMS");
        line("m=application 9 UDP/DTLS/SCTP webrtc-datachannel");
        line("c=IN IP4 0.0.0.0");
        line(&format!("a=ice-ufrag:{}", self.ufrag));
        line(&format!("a=ice-pwd:{}", self.pwd));
        line("a=ice-options:trickle");
        let fp: Vec<String> = self
            .fingerprint
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect();
        line(&format!("a=fingerprint:sha-256 {}", fp.join(":")));
        line(&format!("a=setup:{}", self.setup.name()));
        line("a=mid:0");
        line("a=sctp-port:5000");
        line("a=max-message-size:262144");
        for (i, c) in self.candidates.iter().enumerate() {
            let prio = (c.kind.preference() << 24) | ((65535 - i as u32) << 8) | 255;
            let mut l = format!(
                "a=candidate:{} 1 udp {prio} {} {} typ {}",
                i + 1,
                c.addr,
                c.port,
                c.kind.name()
            );
            if c.kind != CandidateType::Host {
                l.push_str(" raddr 0.0.0.0 rport 0");
            }
            line(&l);
        }
        line("a=end-of-candidates");
        s
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(64 + 19 * self.candidates.len());
        b.push(match self.kind {
            Kind::Invite => 0,
            Kind::Reply => 1,
        });
        b.extend_from_slice(&self.peer.to_le_bytes());
        b.push(match self.setup {
            Setup::ActPass => 0,
            Setup::Active => 1,
            Setup::Passive => 2,
        });
        for s in [&self.ufrag, &self.pwd] {
            b.push(s.len() as u8);
            b.extend_from_slice(s.as_bytes());
        }
        b.extend_from_slice(&self.fingerprint);
        b.push(self.candidates.len() as u8);
        for c in &self.candidates {
            let t = match c.kind {
                CandidateType::Host => 0u8,
                CandidateType::Prflx => 1,
                CandidateType::Srflx => 2,
                CandidateType::Relay => 3,
            };
            match c.addr {
                Address::V4(a) => {
                    b.push(t << 4);
                    b.extend_from_slice(&a.octets());
                }
                Address::V6(a) => {
                    b.push(t << 4 | 1);
                    b.extend_from_slice(&a.octets());
                }
                Address::Mdns(u) => {
                    b.push(t << 4 | 2);
                    b.extend_from_slice(&u);
                }
            }
            b.extend_from_slice(&c.port.to_le_bytes());
        }
        b
    }

    fn from_bytes(b: &[u8]) -> Option<RtcCode> {
        let mut r = Reader(b);
        let kind = match r.u8()? {
            0 => Kind::Invite,
            1 => Kind::Reply,
            _ => return None,
        };
        let peer = u16::from_le_bytes(r.take(2)?.try_into().ok()?);
        let setup = match r.u8()? {
            0 => Setup::ActPass,
            1 => Setup::Active,
            2 => Setup::Passive,
            _ => return None,
        };
        let mut text = || {
            let n = r.u8()? as usize;
            let s = std::str::from_utf8(r.take(n)?).ok()?;
            // Ice-chars only (RFC 8839): nothing that could break the SDP rebuilt from it.
            s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/')
                .then(|| s.to_string())
        };
        let ufrag = text()?;
        let pwd = text()?;
        let fingerprint: [u8; 32] = r.take(32)?.try_into().ok()?;
        let n = r.u8()? as usize;
        if n > MAX_CANDIDATES {
            return None;
        }
        let mut candidates = Vec::with_capacity(n);
        for _ in 0..n {
            let tag = r.u8()?;
            let kind = match tag >> 4 {
                0 => CandidateType::Host,
                1 => CandidateType::Prflx,
                2 => CandidateType::Srflx,
                3 => CandidateType::Relay,
                _ => return None,
            };
            let addr = match tag & 15 {
                0 => Address::V4(<[u8; 4]>::try_from(r.take(4)?).ok()?.into()),
                1 => Address::V6(<[u8; 16]>::try_from(r.take(16)?).ok()?.into()),
                2 => Address::Mdns(r.take(16)?.try_into().ok()?),
                _ => return None,
            };
            let port = u16::from_le_bytes(r.take(2)?.try_into().ok()?);
            candidates.push(Candidate { kind, addr, port });
        }
        r.0.is_empty().then_some(RtcCode {
            kind,
            peer,
            setup,
            ufrag,
            pwd,
            fingerprint,
            candidates,
        })
    }
}

impl fmt::Display for RtcCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(PREFIX)?;
        f.write_str(&base64url(&self.to_bytes()))
    }
}

impl std::str::FromStr for RtcCode {
    type Err = BadCode;
    /// A code as pasted: whitespace anywhere (chat apps wrap long lines) is ignored, and a
    /// whole invite link works too (the `join=` parameter is read).
    fn from_str(s: &str) -> Result<RtcCode, BadCode> {
        let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        let text = match compact.find("join=") {
            Some(i) => compact[i + 5..].split(['&', '#']).next().unwrap_or(""),
            None => compact.as_str(),
        };
        let bad = || BadCode("that isn't a game code (they start with tt1-)".into());
        let body = text.strip_prefix(PREFIX).ok_or_else(bad)?;
        let bytes = unbase64url(body).ok_or_else(bad)?;
        RtcCode::from_bytes(&bytes).ok_or_else(|| BadCode("that game code is damaged".into()))
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
}

/// `XX:YY:…` (32 bytes).
fn parse_fingerprint(hex: &str) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    let mut parts = hex.trim().split(':');
    for o in out.iter_mut() {
        *o = u8::from_str_radix(parts.next()?, 16).ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// `<foundation> <component> <transport> <priority> <address> <port> typ <type> …`, kept
/// only for UDP and component 1. Returns the priority too.
fn parse_candidate(v: &str) -> Option<(u32, Candidate)> {
    let f: Vec<&str> = v.split_whitespace().collect();
    if f.len() < 8 || f[1] != "1" || !f[2].eq_ignore_ascii_case("udp") || f[6] != "typ" {
        return None;
    }
    let kind = match f[7] {
        "host" => CandidateType::Host,
        "prflx" => CandidateType::Prflx,
        "srflx" => CandidateType::Srflx,
        "relay" => CandidateType::Relay,
        _ => return None,
    };
    Some((
        f[3].parse().ok()?,
        Candidate {
            kind,
            addr: Address::parse(f[4])?,
            port: f[5].parse().ok()?,
        },
    ))
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64url(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 4 / 3 + 3);
    for chunk in b.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &x)| n | (x as u32) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            s.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    s
}

fn unbase64url(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = B64.iter().position(|&x| x == c)? as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    // Leftover bits must be padding zeros, and a lone 6-bit group can't end a code.
    (bits < 6 && acc == 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An offer as Chrome writes it (trimmed of nothing).
    const CHROME_OFFER: &str = "v=0\r\n\
o=- 4567890123456789012 2 IN IP4 127.0.0.1\r\n\
s=-\r\n\
t=0 0\r\n\
a=group:BUNDLE 0\r\n\
a=extmap-allow-mixed\r\n\
a=msid-semantic: WMS\r\n\
m=application 51234 UDP/DTLS/SCTP webrtc-datachannel\r\n\
c=IN IP4 192.168.1.20\r\n\
a=candidate:1467250027 1 udp 2122260223 4bd29c2f-1a8a-4a0e-9a4d-0f5c3d2a9b71.local 51234 typ host generation 0 network-id 1\r\n\
a=candidate:2999745851 1 udp 2122194687 192.168.1.20 51235 typ host generation 0\r\n\
a=candidate:1 1 tcp 1518280447 192.168.1.20 9 typ host tcptype active generation 0\r\n\
a=candidate:842163049 1 udp 1686052607 203.0.113.7 40000 typ srflx raddr 0.0.0.0 rport 0 generation 0\r\n\
a=candidate:5 1 udp 2122129151 fe80::1 51236 typ host generation 0\r\n\
a=ice-ufrag:aB3d\r\n\
a=ice-pwd:Qw3rTy/uIoP+asDfGhJkLzXc\r\n\
a=ice-options:trickle\r\n\
a=fingerprint:sha-256 6B:8B:5D:EA:59:04:20:23:29:C8:87:1C:CC:87:32:BE:DD:8C:66:A5:8E:50:55:EA:8C:D3:B6:5C:09:5E:79:F2\r\n\
a=setup:actpass\r\n\
a=mid:0\r\n\
a=sctp-port:5000\r\n\
a=max-message-size:262144\r\n";

    #[test]
    fn a_chrome_offer_becomes_a_short_code_and_back() {
        let code = RtcCode::from_sdp(Kind::Invite, 2, CHROME_OFFER).unwrap();
        assert_eq!(code.ufrag, "aB3d");
        assert_eq!(code.pwd, "Qw3rTy/uIoP+asDfGhJkLzXc");
        assert_eq!(code.setup, Setup::ActPass);
        assert_eq!(code.fingerprint[0], 0x6B);
        assert_eq!(code.fingerprint[31], 0xF2);
        // TCP is dropped; the rest are kept, highest priority first.
        assert_eq!(code.candidates.len(), 4);
        assert_eq!(
            code.candidates[0].addr.to_string(),
            "4bd29c2f-1a8a-4a0e-9a4d-0f5c3d2a9b71.local"
        );
        assert_eq!(code.candidates[0].port, 51234);
        assert_eq!(code.candidates[3].kind, CandidateType::Srflx);
        let text = code.to_string();
        assert!(text.starts_with(PREFIX));
        assert!(text.len() < 200, "{} chars: {text}", text.len());
        assert_eq!(text.parse::<RtcCode>().unwrap(), code);
    }

    #[test]
    fn the_rebuilt_sdp_carries_everything_the_code_has() {
        let code = RtcCode::from_sdp(Kind::Invite, 2, CHROME_OFFER).unwrap();
        let sdp = code.to_sdp();
        for want in [
            "a=ice-ufrag:aB3d\r\n",
            "a=ice-pwd:Qw3rTy/uIoP+asDfGhJkLzXc\r\n",
            "a=setup:actpass\r\n",
            "m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n",
            " 4bd29c2f-1a8a-4a0e-9a4d-0f5c3d2a9b71.local 51234 typ host\r\n",
            " 203.0.113.7 40000 typ srflx raddr 0.0.0.0 rport 0\r\n",
            " fe80::1 51236 typ host\r\n",
            "a=end-of-candidates\r\n",
        ] {
            assert!(sdp.contains(want), "{want:?} missing from\n{sdp}");
        }
        assert!(sdp.contains("a=fingerprint:sha-256 6B:8B:5D:EA:"));
        // The rebuilt SDP reads back to the same code.
        assert_eq!(RtcCode::from_sdp(Kind::Invite, 2, &sdp).unwrap(), code);
    }

    #[test]
    fn pasted_codes_survive_wrapping_and_links() {
        let code = RtcCode::from_sdp(Kind::Reply, 7, CHROME_OFFER).unwrap();
        let text = code.to_string();
        let (a, b) = text.split_at(30);
        let wrapped = format!("  {a}\n {b}\n");
        assert_eq!(wrapped.parse::<RtcCode>().unwrap(), code);
        let link = format!("https://example.org/tt/?join={text}&ai=0");
        assert_eq!(link.parse::<RtcCode>().unwrap(), code);
    }

    #[test]
    fn damaged_codes_are_refused_with_a_reason() {
        let text = RtcCode::from_sdp(Kind::Invite, 2, CHROME_OFFER)
            .unwrap()
            .to_string();
        assert!("hello".parse::<RtcCode>().is_err());
        assert!(text[..text.len() - 5].parse::<RtcCode>().is_err());
        let e = format!("{}x", text).parse::<RtcCode>().unwrap_err();
        assert!(e.0.contains("damaged") || e.0.contains("tt1-"), "{e}");
        // Every truncation fails cleanly (no panic).
        for n in 0..text.len() {
            let _ = text[..n].parse::<RtcCode>();
        }
    }

    #[test]
    fn descriptions_missing_credentials_are_refused() {
        let no_pwd: String = CHROME_OFFER
            .lines()
            .filter(|l| !l.starts_with("a=ice-pwd"))
            .collect::<Vec<_>>()
            .join("\r\n");
        assert!(RtcCode::from_sdp(Kind::Invite, 2, &no_pwd).is_err());
    }

    #[test]
    fn base64url_round_trips_every_length() {
        for n in 0..40u8 {
            let b: Vec<u8> = (0..n).map(|i| i.wrapping_mul(37).wrapping_add(n)).collect();
            assert_eq!(unbase64url(&base64url(&b)).unwrap(), b);
        }
    }
}
