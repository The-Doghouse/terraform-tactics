//! The WebTransport lobby code and wire constants (#378), with no network dependencies, so
//! the browser build (which can't use [`crate::webtransport`]) shares them.

use std::fmt;
use std::net::SocketAddr;

/// Stream frame tag: a reliable message.
pub const TAG_RELIABLE: u8 = 0;
/// Stream frame tag: an unreliable message too big for a WebTransport datagram.
pub const TAG_UNRELIABLE: u8 = 1;
/// The app numbers browser peers from here, clear of QUIC peers (which start at 2).
pub const WEB_FIRST_ID: u16 = 1000;

/// What a browser needs to join over WebTransport: the host's address and the SHA-256 of
/// its certificate (`serverCertificateHashes`). Written `wt:<addr>#<64 hex digits>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WtLobbyCode {
    /// Host address (UDP).
    pub addr: SocketAddr,
    /// SHA-256 of the host's certificate (DER).
    pub hash: [u8; 32],
}

/// A string that isn't a WebTransport lobby code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadWtCode(pub String);

impl fmt::Display for BadWtCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bad WebTransport lobby code: {}", self.0)
    }
}

impl std::error::Error for BadWtCode {}

impl WtLobbyCode {
    /// The session URL, `https://<addr>/`.
    pub fn url(&self) -> String {
        format!("https://{}/", self.addr)
    }
}

impl fmt::Display for WtLobbyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "wt:{}#", self.addr)?;
        for b in self.hash {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl std::str::FromStr for WtLobbyCode {
    type Err = BadWtCode;
    fn from_str(s: &str) -> Result<Self, BadWtCode> {
        let bad = || BadWtCode(s.to_string());
        let rest = s.trim().strip_prefix("wt:").ok_or_else(bad)?;
        let (addr, hex) = rest.rsplit_once('#').ok_or_else(bad)?;
        let addr: SocketAddr = addr.parse().map_err(|_| bad())?;
        if hex.len() != 64 || !hex.is_ascii() {
            return Err(bad());
        }
        let mut hash = [0u8; 32];
        for (i, b) in hash.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| bad())?;
        }
        Ok(WtLobbyCode { addr, hash })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip_and_reject_garbage() {
        let code = WtLobbyCode {
            addr: "[::1]:7778".parse().unwrap(),
            hash: [0xab; 32],
        };
        let s = code.to_string();
        assert!(s.starts_with("wt:[::1]:7778#abab"), "{s}");
        assert_eq!(s.parse::<WtLobbyCode>(), Ok(code));
        assert_eq!(code.url(), "https://[::1]:7778/");
        for bad in [
            "",
            "wt:",
            "127.0.0.1:1#00",
            "wt:nowhere#00",
            "wt:127.0.0.1:1#zz",
        ] {
            assert!(bad.parse::<WtLobbyCode>().is_err(), "{bad}");
        }
    }
}
