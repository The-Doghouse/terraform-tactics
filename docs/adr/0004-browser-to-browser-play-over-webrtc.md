# ADR 0004: Browser-to-browser play over WebRTC

**Status:** accepted (#401)

## Context

ADR 0003 lets browsers join a **native** host over WebTransport. But two friends who
only have browsers then still need someone to run a native game process, and WebTransport
needs the page served over HTTPS (a secure context). Browsers can't listen for incoming
connections, so a browser can't be a WebTransport host.

WebRTC data channels are the one way two browsers connect directly. They work on plain
`http://` pages too. The catch is signalling: before connecting, each side must learn the
other's ICE credentials, DTLS fingerprint and candidate addresses, which normally travel
through a server.

## Decision

A browser hosts other browsers over WebRTC, with the players carrying the signalling by
hand. Nothing runs but the static page.

- **Transport:** `tt_net::webrtc::RtcEndpoint` (wasm32, the `webrtc` feature) presents
  each peer connection through the same `Transport` trait, so the session, the authority
  and lockstep are unchanged (§1 pillar 4). The host's browser runs the authority inline
  on wall time, as the browser already does for local matches (#373).
- **Channels:** two per connection, negotiated with fixed ids so neither side waits for
  `ondatachannel`. Id 0 is reliable and ordered. Its messages are cut into 16 KiB pieces,
  each led by a "more follows" byte, since browsers cap a data channel message. Id 1 is
  unordered with no retransmits, for the redundant input datagrams.
- **Codes:** `tt_net::rtccode::RtcCode`, `tt1-` plus base64url, holds only what differs
  between descriptions. That is the ufrag, the password, the SHA-256 fingerprint, the DTLS
  role, up to 8 UDP candidates, and the joiner's peer id. Both sides rebuild a full SDP
  from one data-channel template, so a code is about 150 characters instead of a
  kilobyte. It is pure Rust and tested natively.
- **Exchange:** non-trickle. A code is ready when ICE gathering completes, or 2.5 s after
  the first candidate. The host's invite goes out as a link (`?join=tt1-…`). Opening it
  joins, and shows a reply code to send back, which the host pastes. The game's egui text
  fields can't paste in a browser, so codes are copied and pasted in an HTML panel on the
  page (`#tt-net`).
- **Candidates:** a public STUN server (`stun.l.google.com`) adds a reflexive candidate,
  so players on different networks can often connect. On a LAN the host candidates
  connect without it: browsers hide them behind mDNS names, which resolve on the same
  network.
- **Setup without blocking:** a match waiting on players is a `game::Pending`, polled once
  a frame in the browser. Native `Game::new_with` loops on the same poll.

## Consequences

- **Two pastes:** every remote player needs one invite and one reply, instead of the one
  code QUIC and WebTransport need. Hosts invite players one at a time.
- **The host's tab is the match:** closing or reloading it ends the game. A background
  tab's frames slow down, and so does the match for everyone.
- **NAT:** without a TURN relay, players behind symmetric NATs can't connect across the
  internet. On one LAN they can, unless mDNS is blocked there.
- **Cross-play:** a browser can't join a native host over WebRTC, and a native host can't
  invite browsers this way. Browser-to-native play stays on WebTransport (#399).
- **Test:** `cargo xtask web --smoke` runs two headless Chromes, one hosting the other.
  They swap codes through the smoke server's mailbox, and both must play 10 s with no
  desync.
