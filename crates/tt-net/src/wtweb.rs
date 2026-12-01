//! The browser's WebTransport client (#399): how a browser joins a native host
//! ([`crate::webtransport`], ADR 0003). wasm32 only, behind the `webtransport-web` feature.
//!
//! It speaks the host's wire: open one bidirectional stream and write an empty frame, then
//! the host's first frame is this client's id (`u16` LE). Frames are a `u32` LE length
//! (including the tag), a channel tag ([`TAG_RELIABLE`] or [`TAG_UNRELIABLE`]), then the
//! bytes. Unreliable messages go as datagrams when they fit `maxDatagramSize`, otherwise
//! on the stream tagged unreliable.
//!
//! web-sys keeps its WebTransport bindings behind `--cfg=web_sys_unstable_apis`, so this
//! drives the browser's API through `js_sys::Reflect` instead: the API is stable in every
//! browser that has it, and the build needs no special flags.
//!
//! Connecting is asynchronous: [`WtWebClient::connect`] returns at once, and
//! [`WtWebClient::id`] is `Some` once the host has answered. Sends before then wait in a
//! queue (reliable) or are dropped (unreliable).

use crate::transport::{check_size, Channel, Packet, PeerId, Transport, TransportError};
use crate::wtcode::{WtLobbyCode, TAG_RELIABLE, TAG_UNRELIABLE};
use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

/// Largest frame accepted, bytes (as the host).
const MAX_FRAME: usize = 16 << 20;

#[derive(Default)]
struct Inner {
    id: Option<PeerId>,
    failed: Option<String>,
    inbox: VecDeque<Packet>,
    /// The stream's writer, once it is open.
    writer: Option<JsValue>,
    /// The datagram writer and the largest datagram it takes.
    datagrams: Option<(JsValue, usize)>,
    /// Reliable frames sent before the stream opened.
    queued: Vec<Vec<u8>>,
    transport: Option<JsValue>,
}

/// A browser's connection to a native host, as a [`Transport`].
pub struct WtWebClient {
    inner: Rc<RefCell<Inner>>,
    /// Swallows write rejections (a closing session), which would otherwise be reported
    /// as unhandled.
    ignore: Closure<dyn FnMut(JsValue)>,
}

impl Drop for WtWebClient {
    fn drop(&mut self) {
        if let Some(t) = self.inner.borrow_mut().transport.take() {
            let _ = call(&t, "close", &[]);
        }
    }
}

fn get(v: &JsValue, key: &str) -> Result<JsValue, JsValue> {
    Reflect::get(v, &JsValue::from_str(key))
}

fn call(v: &JsValue, method: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let f: Function = get(v, method)?.dyn_into()?;
    f.apply(v, &args.iter().collect::<Array>())
}

async fn wait(v: JsValue) -> Result<JsValue, JsValue> {
    JsFuture::from(v.dyn_into::<Promise>()?).await
}

fn js_err(e: JsValue) -> String {
    e.dyn_ref::<js_sys::Error>()
        .map(|e| String::from(e.message()))
        .or_else(|| e.as_string())
        .unwrap_or_else(|| format!("{e:?}"))
}

/// `[u32 LE len incl. tag][tag][bytes]`.
fn frame(tag: u8, bytes: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(bytes.len() + 5);
    f.extend_from_slice(&(bytes.len() as u32 + 1).to_le_bytes());
    f.push(tag);
    f.extend_from_slice(bytes);
    f
}

impl WtWebClient {
    /// Start connecting to the host behind `code`. Fails at once only if this browser has
    /// no WebTransport (or the page isn't a secure context: `https://`, or `localhost`).
    pub fn connect(code: &WtLobbyCode) -> Result<WtWebClient, String> {
        let global = js_sys::global();
        let ctor = get(&global, "WebTransport").unwrap_or(JsValue::UNDEFINED);
        let Ok(ctor) = ctor.dyn_into::<Function>() else {
            return Err(
                if get(&global, "isSecureContext")
                    .ok()
                    .and_then(|v| v.as_bool())
                    == Some(false)
                {
                    "joining a host needs the page on https:// (or localhost)".into()
                } else {
                    "this browser has no WebTransport".into()
                },
            );
        };
        let hash = Object::new();
        let set = |o: &Object, k: &str, v: &JsValue| Reflect::set(o, &JsValue::from_str(k), v);
        let opts = Object::new();
        (|| {
            set(&hash, "algorithm", &"sha-256".into())?;
            set(&hash, "value", &Uint8Array::from(&code.hash[..]).into())?;
            set(&opts, "serverCertificateHashes", &Array::of1(&hash).into())?;
            Ok::<_, JsValue>(())
        })()
        .map_err(js_err)?;
        let t =
            Reflect::construct(&ctor, &Array::of2(&code.url().into(), &opts)).map_err(js_err)?;
        let inner = Rc::new(RefCell::new(Inner {
            transport: Some(t.clone()),
            ..Inner::default()
        }));
        let run_inner = inner.clone();
        wasm_bindgen_futures::spawn_local(async move {
            if let Err(e) = run(t, run_inner.clone()).await {
                let mut i = run_inner.borrow_mut();
                i.failed.get_or_insert_with(|| js_err(e));
            }
        });
        Ok(WtWebClient {
            inner,
            ignore: Closure::new(|_: JsValue| {}),
        })
    }

    /// This client's id, once the host has assigned it.
    pub fn id(&self) -> Option<PeerId> {
        self.inner.borrow().id
    }

    /// Why the connection failed or closed, if it did.
    pub fn failed(&self) -> Option<String> {
        self.inner.borrow().failed.clone()
    }

    fn write(&self, writer: &JsValue, bytes: &[u8]) -> Result<(), JsValue> {
        let p = call(writer, "write", &[Uint8Array::from(bytes).into()])?;
        if let Ok(p) = p.dyn_into::<Promise>() {
            let _ = p.catch(&self.ignore);
        }
        Ok(())
    }
}

/// Connect, say hello, take the id, then read frames and datagrams until the session ends.
async fn run(t: JsValue, inner: Rc<RefCell<Inner>>) -> Result<(), JsValue> {
    wait(get(&t, "ready")?).await?;
    let bidi = wait(call(&t, "createBidirectionalStream", &[])?).await?;
    let writer = call(&get(&bidi, "writable")?, "getWriter", &[])?;
    let reader = call(&get(&bidi, "readable")?, "getReader", &[])?;
    let hello = frame(TAG_RELIABLE, &[]);
    let _ = call(&writer, "write", &[Uint8Array::from(&hello[..]).into()])?;
    let dg = get(&t, "datagrams")?;
    let max = get(&dg, "maxDatagramSize")?.as_f64().unwrap_or(0.0) as usize;
    let dg_writer = call(&get(&dg, "writable")?, "getWriter", &[])?;
    let dg_reader = call(&get(&dg, "readable")?, "getReader", &[])?;
    {
        let mut i = inner.borrow_mut();
        for f in std::mem::take(&mut i.queued) {
            let _ = call(&writer, "write", &[Uint8Array::from(&f[..]).into()]);
        }
        i.writer = Some(writer);
        i.datagrams = Some((dg_writer, max));
    }
    // Datagrams, until the session closes.
    let dg_inner = inner.clone();
    wasm_bindgen_futures::spawn_local(async move {
        while let Ok(r) = wait(call(&dg_reader, "read", &[]).unwrap_or(JsValue::NULL)).await {
            if get(&r, "done").ok().and_then(|d| d.as_bool()) != Some(false) {
                break;
            }
            let Ok(v) = get(&r, "value") else { break };
            dg_inner.borrow_mut().inbox.push_back(Packet {
                from: PeerId(0),
                channel: Channel::Unreliable,
                bytes: Uint8Array::new(&v).to_vec(),
            });
        }
    });
    // The stream: the id first, then messages.
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let r = wait(call(&reader, "read", &[])?).await?;
        if get(&r, "done")?.as_bool() != Some(false) {
            break;
        }
        buf.extend(Uint8Array::new(&get(&r, "value")?).to_vec());
        while buf.len() >= 4 {
            let n = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
            if n == 0 || n > MAX_FRAME {
                return Err("the host sent a bad frame".into());
            }
            if buf.len() < 4 + n {
                break;
            }
            let tag = buf[4];
            let bytes = buf[5..4 + n].to_vec();
            buf.drain(..4 + n);
            let mut i = inner.borrow_mut();
            if i.id.is_none() {
                let id: [u8; 2] = bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| JsValue::from_str("the host sent no id"))?;
                i.id = Some(PeerId(u16::from_le_bytes(id)));
                continue;
            }
            let channel = match tag {
                TAG_RELIABLE => Channel::Reliable,
                TAG_UNRELIABLE => Channel::Unreliable,
                _ => return Err("the host sent an unknown channel".into()),
            };
            i.inbox.push_back(Packet {
                from: PeerId(0),
                channel,
                bytes,
            });
        }
    }
    inner
        .borrow_mut()
        .failed
        .get_or_insert_with(|| "the host closed the connection".into());
    Ok(())
}

impl Transport for WtWebClient {
    fn local_id(&self) -> PeerId {
        // Only asked once the session has started, after the id arrived.
        self.id().unwrap_or(PeerId(u16::MAX))
    }

    fn send(&mut self, to: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), TransportError> {
        check_size(channel, bytes.len())?;
        if to != PeerId(0) {
            return Err(TransportError::UnknownPeer(to));
        }
        if self.failed().is_some() {
            return Err(TransportError::Closed(to));
        }
        let (writer, datagrams) = {
            let i = self.inner.borrow();
            (i.writer.clone(), i.datagrams.clone())
        };
        let r = match (channel, writer) {
            (Channel::Reliable, None) => {
                self.inner
                    .borrow_mut()
                    .queued
                    .push(frame(TAG_RELIABLE, bytes));
                Ok(())
            }
            (Channel::Reliable, Some(w)) => self.write(&w, &frame(TAG_RELIABLE, bytes)),
            // Not connected yet: lost, as a datagram would be.
            (Channel::Unreliable, None) => Ok(()),
            (Channel::Unreliable, Some(w)) => match datagrams {
                Some((dw, max)) if bytes.len() <= max => self.write(&dw, bytes),
                _ => self.write(&w, &frame(TAG_UNRELIABLE, bytes)),
            },
        };
        r.map_err(|_| TransportError::Closed(to))
    }

    fn recv(&mut self) -> Option<Packet> {
        self.inner.borrow_mut().inbox.pop_front()
    }
}
