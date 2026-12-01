# ADR 0003: Browser online play over WebTransport

**Status:** accepted (#378)

## Context

The browser build (#373) plays host-and-play over `memory_network`, but it can't join
online matches. Browsers can't open raw QUIC or UDP, so `tt_net::quic` can't run there.
`wasm32` already gives the same replay checksums as native (#372), so cross-play only
needs a transport. Two options were weighed:

1. **WebTransport** (HTTP/3 over QUIC) on the native host. Browsers can pin a self-signed
   certificate by hash (`serverCertificateHashes`), which matches the QUIC lobby code's
   pinning (§12.3). The certificate must be ECDSA P-256 and valid for at most 14 days.
   The host must be reachable over UDP. Safari support is newer than Chrome's, Edge's and
   Firefox's.
2. **A WebSocket relay.** It works in every browser, but needs a hosted, always-on server
   with a domain and a real TLS certificate. It is reliable-only.

## Decision

WebTransport (1). It needs no hosted infrastructure and keeps the trust model: the host
makes a fresh certificate and its hash travels in the lobby code.

- **Native host:** `tt_net::webtransport::WtEndpoint`, on `wtransport`, behind the default
  `webtransport` feature. It presents browser sessions through the same `Transport` trait,
  so lockstep and the authority are unchanged (§1 pillar 4).
- **Codes:** `tt_net::wtcode::WtLobbyCode`, `wt:<addr>#<sha256 hex>`, has no network
  dependencies, so the browser build shares it.
- **Wire:** a star topology with an id handshake. One bidirectional stream carries
  `u32`-length frames, each with a channel tag byte. Datagrams carry unreliable messages
  that fit. Bigger ones go on the stream tagged unreliable, since HTTP/3 leaves
  WebTransport datagrams slightly under `MAX_DATAGRAM`.
- **Hosting:**
  - The app's `--host` and `tt-server --listen` open it on the QUIC port + 1.
  - The QUIC and WebTransport endpoints share one `PeerIds` sequence, so slots fill in
    arrival order whichever way players come.
  - Hosts behind a relay get no browser endpoint: the UDP relay doesn't speak
    WebTransport.
- **Native joining:** `--join wt:…` joins over WebTransport too, which is how the native
  tests drive it.

## Consequences

- **Browser client (#399):** `tt_net::wtweb::WtWebClient` implements the wire above. It
  drives the browser's `WebTransport` through `js_sys::Reflect`, because web-sys hides its
  bindings behind an unstable cfg. `cargo xtask web --smoke` runs two headless Chromes
  against a native `tt-server --listen`.
- **Secure context:** browsers allow WebTransport only on `https://` pages or
  `localhost`, so a LAN game needs the page on an HTTPS host. Browser-to-browser play over
  WebRTC (ADR 0004) has no such limit.
- **NAT:** a host behind NAT can't take browser players until the relay gains a
  WebTransport front, which is a later issue.
- **Certificate lifetime:** a new certificate each time a host starts suits the 14-day
  limit. A host running longer than that would need to rotate its certificate.
- **Dependency:** `wtransport` brings its own HTTP/3 layer over the quinn version already
  in the tree.
