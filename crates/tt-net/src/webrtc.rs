//! Browser-to-browser play over WebRTC data channels (#401, ADR 0004): a [`Transport`] for
//! the wasm32 build, with no server anywhere.
//!
//! The host's browser opens one `RTCPeerConnection` per invited player. The players carry
//! the signalling by hand ([`crate::rtccode`]): the host's [`RtcEndpoint::invite_code`] goes
//! to the joiner, who opens [`RtcEndpoint::join`] with it and sends back its
//! [`RtcEndpoint::reply_code`], which the host [`RtcEndpoint::accept`]s.
//!
//! Each connection has two data channels, negotiated out of band with fixed ids:
//!
//! - id 0, reliable and ordered: [`Channel::Reliable`]. Messages are cut into pieces of at
//!   most [`RELIABLE_PIECE`] bytes, each led by a byte that is 1 while more follow.
//! - id 1, unordered with no retransmits: [`Channel::Unreliable`].
//!
//! Sends before the channels open are queued (reliable) or dropped (unreliable, as a
//! network would). Everything is polled: JS promises and events only fill shared cells.

use crate::rtccode::{Kind, RtcCode, CHANNEL_RELIABLE, CHANNEL_UNRELIABLE, RELIABLE_PIECE};
use crate::transport::{check_size, Channel, Packet, PeerId, Transport, TransportError};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    MessageEvent, RtcConfiguration, RtcDataChannel, RtcDataChannelInit, RtcDataChannelState,
    RtcDataChannelType, RtcIceGatheringState, RtcPeerConnection, RtcPeerConnectionState,
    RtcSdpType, RtcSessionDescriptionInit,
};

/// A public STUN server, so players on different networks get a reflexive candidate. On a
/// LAN the host candidates connect without it; when it can't be reached (offline), the
/// code is ready after [`GATHER_MS`] anyway.
pub const STUN: &str = "stun:stun.l.google.com:19302";
/// Stop waiting for more candidates this long after gathering starts (when there is one).
pub const GATHER_MS: f64 = 2500.0;

fn now_ms() -> f64 {
    js_sys::Date::now()
}

/// Where a connection's local code stands.
#[derive(Clone, Debug)]
enum Local {
    /// The description is being made.
    Pending,
    /// Gathering candidates since this time.
    Gathering(f64),
    /// The code to hand over.
    Ready(RtcCode),
    /// It couldn't be made.
    Failed(String),
}

/// One peer connection and its two channels.
struct Link {
    pc: RtcPeerConnection,
    reliable: RtcDataChannel,
    unreliable: RtcDataChannel,
    kind: Kind,
    peer: u16,
    local: Rc<RefCell<Local>>,
    /// Reliable messages sent before the channel opened.
    queued: Vec<Vec<u8>>,
    /// Set when `setRemoteDescription` fails.
    remote_error: Rc<RefCell<Option<String>>>,
    /// Kept alive for the channels' callbacks.
    _closures: Vec<Closure<dyn FnMut(MessageEvent)>>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.reliable.set_onmessage(None);
        self.unreliable.set_onmessage(None);
        self.pc.close();
    }
}

impl Link {
    /// A connection to `from` (as this side sees it), its messages going to `inbox`.
    fn new(
        kind: Kind,
        peer: u16,
        from: PeerId,
        inbox: &Rc<RefCell<VecDeque<Packet>>>,
    ) -> Result<Link, String> {
        let cfg = RtcConfiguration::new();
        let server = web_sys::RtcIceServer::new();
        server.set_urls(&JsValue::from_str(STUN));
        cfg.set_ice_servers(&js_sys::Array::of1(&server));
        let pc = RtcPeerConnection::new_with_configuration(&cfg).map_err(js_err)?;
        let channel = |id: u16, reliable: bool| {
            let init = RtcDataChannelInit::new();
            init.set_negotiated(true);
            init.set_id(id);
            if !reliable {
                init.set_ordered(false);
                init.set_max_retransmits(0);
            }
            let label = if reliable { "reliable" } else { "unreliable" };
            let dc = pc.create_data_channel_with_data_channel_dict(label, &init);
            dc.set_binary_type(RtcDataChannelType::Arraybuffer);
            dc
        };
        let reliable = channel(CHANNEL_RELIABLE, true);
        let unreliable = channel(CHANNEL_UNRELIABLE, false);
        let mut closures = Vec::new();
        // Reliable: reassemble pieces.
        let (q, partial) = (inbox.clone(), Rc::new(RefCell::new(Vec::new())));
        let on_reliable = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            let bytes = js_sys::Uint8Array::new(&e.data()).to_vec();
            let Some((&more, piece)) = bytes.split_first() else {
                return;
            };
            let mut buf = partial.borrow_mut();
            buf.extend_from_slice(piece);
            if more == 0 {
                q.borrow_mut().push_back(Packet {
                    from,
                    channel: Channel::Reliable,
                    bytes: std::mem::take(&mut *buf),
                });
            }
        });
        reliable.set_onmessage(Some(on_reliable.as_ref().unchecked_ref()));
        closures.push(on_reliable);
        let q = inbox.clone();
        let on_unreliable = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            q.borrow_mut().push_back(Packet {
                from,
                channel: Channel::Unreliable,
                bytes: js_sys::Uint8Array::new(&e.data()).to_vec(),
            });
        });
        unreliable.set_onmessage(Some(on_unreliable.as_ref().unchecked_ref()));
        closures.push(on_unreliable);
        Ok(Link {
            pc,
            reliable,
            unreliable,
            kind,
            peer,
            local: Rc::new(RefCell::new(Local::Pending)),
            queued: Vec::new(),
            remote_error: Rc::new(RefCell::new(None)),
            _closures: closures,
        })
    }

    /// Make the local description: an offer, or (after the remote offer) an answer.
    fn describe(&self, remote: Option<RtcCode>) {
        let (pc, local, kind) = (self.pc.clone(), self.local.clone(), self.kind);
        wasm_bindgen_futures::spawn_local(async move {
            let r: Result<(), JsValue> = async {
                if let Some(offer) = remote {
                    let init = RtcSessionDescriptionInit::new(RtcSdpType::Offer);
                    init.set_sdp(&offer.to_sdp());
                    JsFuture::from(pc.set_remote_description(&init)).await?;
                }
                let made = match kind {
                    Kind::Invite => JsFuture::from(pc.create_offer()).await?,
                    Kind::Reply => JsFuture::from(pc.create_answer()).await?,
                };
                let sdp = js_sys::Reflect::get(&made, &"sdp".into())?
                    .as_string()
                    .unwrap_or_default();
                let init = RtcSessionDescriptionInit::new(match kind {
                    Kind::Invite => RtcSdpType::Offer,
                    Kind::Reply => RtcSdpType::Answer,
                });
                init.set_sdp(&sdp);
                JsFuture::from(pc.set_local_description(&init)).await?;
                Ok(())
            }
            .await;
            *local.borrow_mut() = match r {
                Ok(()) => Local::Gathering(now_ms()),
                Err(e) => Local::Failed(js_err(e)),
            };
        });
    }

    /// The code, once candidates are gathered (or [`GATHER_MS`] passed with at least one).
    fn code(&self) -> Option<Result<RtcCode, String>> {
        let mut local = self.local.borrow_mut();
        match &*local {
            Local::Pending => None,
            Local::Ready(c) => Some(Ok(c.clone())),
            Local::Failed(e) => Some(Err(e.clone())),
            Local::Gathering(since) => {
                let done = self.pc.ice_gathering_state() == RtcIceGatheringState::Complete;
                let sdp = self.pc.local_description()?.sdp();
                let has_candidate = sdp.contains("a=candidate:");
                if !(done || has_candidate && now_ms() - since > GATHER_MS) {
                    return None;
                }
                let r = RtcCode::from_sdp(self.kind, self.peer, &sdp).map_err(|e| e.to_string());
                *local = match &r {
                    Ok(c) => Local::Ready(c.clone()),
                    Err(e) => Local::Failed(e.clone()),
                };
                Some(r)
            }
        }
    }

    fn open(&self) -> bool {
        self.reliable.ready_state() == RtcDataChannelState::Open
    }

    fn failed(&self) -> Option<String> {
        if let Some(e) = self.remote_error.borrow().clone() {
            return Some(e);
        }
        if let Local::Failed(e) = &*self.local.borrow() {
            return Some(e.clone());
        }
        match self.pc.connection_state() {
            RtcPeerConnectionState::Failed => Some("the connection failed".into()),
            RtcPeerConnectionState::Closed => Some("the connection closed".into()),
            _ => None,
        }
    }

    fn send_reliable(&self, bytes: &[u8]) -> Result<(), JsValue> {
        let mut pieces = bytes.chunks(RELIABLE_PIECE).peekable();
        if pieces.peek().is_none() {
            return self.reliable.send_with_u8_array(&[0]);
        }
        let mut buf = Vec::with_capacity(RELIABLE_PIECE + 1);
        while let Some(p) = pieces.next() {
            buf.clear();
            buf.push(pieces.peek().is_some() as u8);
            buf.extend_from_slice(p);
            self.reliable.send_with_u8_array(&buf)?;
        }
        Ok(())
    }

    fn flush(&mut self) {
        if self.open() && !self.queued.is_empty() {
            for m in std::mem::take(&mut self.queued) {
                let _ = self.send_reliable(&m);
            }
        }
    }
}

fn js_err(e: JsValue) -> String {
    e.dyn_ref::<js_sys::Error>()
        .map(|e| String::from(e.message()))
        .or_else(|| e.as_string())
        .unwrap_or_else(|| format!("{e:?}"))
}

/// One browser's end of a WebRTC match: the host's links to every invited player, or a
/// joiner's link to the host (`PeerId(0)`).
pub struct RtcEndpoint {
    local: PeerId,
    links: BTreeMap<PeerId, Link>,
    inbox: Rc<RefCell<VecDeque<Packet>>>,
}

impl RtcEndpoint {
    /// The host's endpoint (`PeerId(0)`), with no players invited yet.
    pub fn host() -> RtcEndpoint {
        RtcEndpoint {
            local: PeerId(0),
            links: BTreeMap::new(),
            inbox: Rc::default(),
        }
    }

    /// Start an invitation for the player who will be `peer`; its code comes from
    /// [`Self::invite_code`]. Re-inviting a peer replaces its connection.
    pub fn invite(&mut self, peer: PeerId) -> Result<(), String> {
        let link = Link::new(Kind::Invite, peer.0, peer, &self.inbox)?;
        link.describe(None);
        self.links.insert(peer, link);
        Ok(())
    }

    /// The invite for `peer`: `None` while it is being made.
    pub fn invite_code(&self, peer: PeerId) -> Option<Result<RtcCode, String>> {
        self.links.get(&peer)?.code()
    }

    /// Take a joiner's reply: the connection it answers opens.
    pub fn accept(&mut self, reply: &RtcCode) -> Result<(), String> {
        if reply.kind != Kind::Reply {
            return Err("that's an invite code; paste the code your friend sent back".into());
        }
        let peer = PeerId(reply.peer);
        let link = self
            .links
            .get(&peer)
            .ok_or_else(|| "that reply doesn't answer any invite of this match".to_string())?;
        let init = RtcSessionDescriptionInit::new(RtcSdpType::Answer);
        init.set_sdp(&reply.to_sdp());
        let (p, err) = (
            link.pc.set_remote_description(&init),
            link.remote_error.clone(),
        );
        wasm_bindgen_futures::spawn_local(async move {
            if let Err(e) = JsFuture::from(p).await {
                *err.borrow_mut() = Some(js_err(e));
            }
        });
        Ok(())
    }

    /// A joiner's endpoint, from the host's invite. Its local id is the one the invite
    /// assigns; the reply to send back comes from [`Self::reply_code`].
    pub fn join(invite: &RtcCode) -> Result<RtcEndpoint, String> {
        if invite.kind != Kind::Invite {
            return Err("that's a reply code; paste the invite from the host".into());
        }
        let inbox = Rc::default();
        let link = Link::new(Kind::Reply, invite.peer, PeerId(0), &inbox)?;
        link.describe(Some(invite.clone()));
        Ok(RtcEndpoint {
            local: PeerId(invite.peer),
            links: [(PeerId(0), link)].into(),
            inbox,
        })
    }

    /// The joiner's reply for the host: `None` while it is being made.
    pub fn reply_code(&self) -> Option<Result<RtcCode, String>> {
        self.links.get(&PeerId(0))?.code()
    }

    /// Whether the link to `peer` is open.
    pub fn connected(&self, peer: PeerId) -> bool {
        self.links.get(&peer).is_some_and(Link::open)
    }

    /// Why the link to `peer` failed, if it did.
    pub fn failed(&self, peer: PeerId) -> Option<String> {
        self.links.get(&peer)?.failed()
    }

    /// The peers with a link (open or not).
    pub fn peers(&self) -> Vec<PeerId> {
        self.links.keys().copied().collect()
    }
}

impl Transport for RtcEndpoint {
    fn local_id(&self) -> PeerId {
        self.local
    }

    fn send(&mut self, to: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), TransportError> {
        check_size(channel, bytes.len())?;
        let link = self
            .links
            .get_mut(&to)
            .ok_or(TransportError::UnknownPeer(to))?;
        if link.failed().is_some() {
            return Err(TransportError::Closed(to));
        }
        link.flush();
        let open = link.open();
        match channel {
            Channel::Reliable if open => link
                .send_reliable(bytes)
                .map_err(|_| TransportError::Closed(to)),
            Channel::Reliable => {
                link.queued.push(bytes.to_vec());
                Ok(())
            }
            Channel::Unreliable => {
                if link.unreliable.ready_state() == RtcDataChannelState::Open {
                    // A full buffer or a closing channel loses the datagram, as UDP would.
                    let _ = link.unreliable.send_with_u8_array(bytes);
                }
                Ok(())
            }
        }
    }

    fn recv(&mut self) -> Option<Packet> {
        for link in self.links.values_mut() {
            link.flush();
        }
        self.inbox.borrow_mut().pop_front()
    }
}
