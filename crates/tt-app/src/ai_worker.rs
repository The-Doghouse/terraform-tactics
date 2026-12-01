//! AI planning in a Web Worker (#377).
//!
//! Natively an AI plans on a thread (§9.4). A browser page has one thread unless it sends
//! special headers, which static hosts such as GitHub Pages can't. So the web build plans
//! in a dedicated worker that runs a second copy of the same wasm module (`ai-worker.js`)
//! and only talks by messages:
//!
//! - [`ToWorker::Init`]: the match header plus the player's saved content files (workers
//!   have no `localStorage`). The worker builds the same match content (the hashes must
//!   agree) and the tick-0 world.
//! - [`ToWorker::Plan`]: the inputs stepped since the last request, the main world's
//!   checksum, and the `AiPlayer` as bytes. The sim is deterministic (§3), so the worker
//!   steps its own copy of the world to the same tick and checks the checksum. It then runs
//!   `AiPlayer::prepare` with the scheme's full `ai.think_ms` and sends the player back.
//!
//! Any failure (no worker, a mismatch, a panic) falls back to planning on the main thread
//! under a short deadline, as before.

use serde::{Deserialize, Serialize};
use tt_proto::{PlayerId, TickInput};
use tt_sim::{Content, World};

/// A message to the worker.
#[derive(Debug, Serialize, Deserialize)]
pub enum ToWorker {
    /// Build the match.
    Init {
        /// `tt_net::session::encode_setup` of the match's `ReplayHeader`.
        header: Vec<u8>,
        /// Saved schemes and maps (`schemes/<id>.ron`, …) on top of the embedded content.
        saved: Vec<(String, Vec<u8>)>,
        /// The main thread's match content hash.
        content_hash: u128,
    },
    /// Plan one AI player's next move.
    Plan {
        /// Inputs stepped since the last request (or since tick 0).
        inputs: Vec<TickInput>,
        /// The main world's checksum after them.
        checksum: u128,
        /// The `AiPlayer`, postcard.
        ai: Vec<u8>,
        /// Whose move.
        player: PlayerId,
        /// Players in the match.
        players: usize,
        /// Planning deadline, ms.
        think_ms: u64,
    },
}

/// The worker's answer.
#[derive(Debug, Serialize, Deserialize)]
pub enum FromWorker {
    /// The match is built.
    Ready,
    /// The planned `AiPlayer`, postcard.
    Planned {
        /// The player.
        ai: Vec<u8>,
        /// How long `prepare` took, ms.
        ms: f64,
    },
    /// Something went wrong; the main thread plans instead from now on.
    Failed(String),
}

/// The worker's side: its copy of the match.
#[derive(Default)]
pub struct WorkerState {
    matched: Option<(Content, World)>,
}

impl WorkerState {
    /// Handle one message.
    pub fn handle(&mut self, msg: ToWorker) -> FromWorker {
        match self.try_handle(msg) {
            Ok(r) => r,
            Err(e) => {
                self.matched = None;
                FromWorker::Failed(e)
            }
        }
    }

    fn try_handle(&mut self, msg: ToWorker) -> Result<FromWorker, String> {
        match msg {
            ToWorker::Init {
                header,
                saved,
                content_hash,
            } => {
                let header: tt_replay::ReplayHeader =
                    tt_net::session::decode_setup(&header).map_err(|e| format!("header: {e}"))?;
                let base = tt_content::load::load_from(&crate::files::embedded_with(&saved))
                    .map_err(|e| format!("content: {e}"))?
                    .0;
                let content =
                    tt_replay::match_content(&header, &base).map_err(|e| format!("{e}"))?;
                if content.hash != content_hash {
                    return Err("the worker's content differs from the page's".into());
                }
                let world = tt_replay::initial_world(&header, &content);
                self.matched = Some((content, world));
                Ok(FromWorker::Ready)
            }
            ToWorker::Plan {
                inputs,
                checksum,
                ai,
                player,
                players,
                think_ms,
            } => {
                let (content, world) = self.matched.as_mut().ok_or("not initialised")?;
                for input in &inputs {
                    world.step(input, content);
                    world.events.drain().for_each(drop);
                }
                if world.checksum() != checksum {
                    return Err(format!(
                        "the worker's world diverged at tick {}",
                        world.tick
                    ));
                }
                let ai: tt_ai::AiPlayer =
                    postcard::from_bytes(&ai).map_err(|e| format!("ai: {e}"))?;
                let start = web_time::Instant::now();
                let deadline = std::time::Duration::from_millis(think_ms);
                let mut ai = ai.with_deadline(move || start.elapsed() > deadline);
                ai.prepare(world, content, player, players);
                let ms = start.elapsed().as_secs_f64() * 1e3;
                let ai = postcard::to_allocvec(&ai).map_err(|e| format!("ai: {e}"))?;
                Ok(FromWorker::Planned { ai, ms })
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub use web::{AiWorker, WORKER_THINK_MS};

#[cfg(target_arch = "wasm32")]
mod web {
    use super::{FromWorker, ToWorker, WorkerState};
    use std::cell::RefCell;
    use std::sync::mpsc::{channel, Receiver};
    use wasm_bindgen::prelude::*;
    use wasm_bindgen::JsCast;

    /// The worker plans on its own thread, so it gets the scheme's full `ai.think_ms`, but
    /// never more than this.
    pub const WORKER_THINK_MS: u64 = 2_000;

    thread_local! {
        static STATE: RefCell<WorkerState> = RefCell::new(WorkerState::default());
    }

    /// The worker's entry point: `ai-worker.js` passes each message's bytes here and posts
    /// back what it returns.
    #[wasm_bindgen]
    pub fn tt_ai_worker(msg: Vec<u8>) -> Vec<u8> {
        let reply = match postcard::from_bytes::<ToWorker>(&msg) {
            Ok(m) => STATE.with(|s| s.borrow_mut().handle(m)),
            Err(e) => FromWorker::Failed(format!("message: {e}")),
        };
        postcard::to_allocvec(&reply).unwrap_or_default()
    }

    /// The page's handle on the worker.
    pub struct AiWorker {
        worker: web_sys::Worker,
        rx: Receiver<FromWorker>,
        _on_message: Closure<dyn FnMut(web_sys::MessageEvent)>,
        _on_error: Closure<dyn FnMut(web_sys::Event)>,
    }

    impl AiWorker {
        /// Start `ai-worker.js` (beside the page) and send it `init`. `None` if the
        /// browser won't start it.
        pub fn start(init: &ToWorker) -> Option<AiWorker> {
            let opts = web_sys::WorkerOptions::new();
            opts.set_type(web_sys::WorkerType::Module);
            let base = web_sys::window()?.document()?.base_uri().ok()??;
            let url = web_sys::Url::new_with_base("ai-worker.js", &base).ok()?;
            let worker = web_sys::Worker::new_with_options(&url.href(), &opts).ok()?;
            let (tx, rx) = channel();
            let err_tx = tx.clone();
            let on_message = Closure::<dyn FnMut(_)>::new(move |e: web_sys::MessageEvent| {
                let bytes = js_sys::Uint8Array::new(&e.data()).to_vec();
                let msg = postcard::from_bytes(&bytes)
                    .unwrap_or_else(|e| FromWorker::Failed(format!("reply: {e}")));
                let _ = tx.send(msg);
            });
            let on_error = Closure::<dyn FnMut(_)>::new(move |_: web_sys::Event| {
                let _ = err_tx.send(FromWorker::Failed("the AI worker failed".into()));
            });
            worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
            worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
            let w = AiWorker {
                worker,
                rx,
                _on_message: on_message,
                _on_error: on_error,
            };
            w.send(init).then_some(w)
        }

        /// Post a message (`false` if it couldn't be sent).
        pub fn send(&self, msg: &ToWorker) -> bool {
            let Ok(bytes) = postcard::to_allocvec(msg) else {
                return false;
            };
            let array = js_sys::Uint8Array::from(&bytes[..]);
            let transfer = js_sys::Array::of1(&array.buffer());
            self.worker
                .post_message_with_transfer(&array, &transfer)
                .is_ok()
        }

        /// The next reply, if one has arrived.
        pub fn try_recv(&self) -> Option<FromWorker> {
            self.rx.try_recv().ok()
        }
    }

    impl Drop for AiWorker {
        fn drop(&mut self) {
            self.worker.terminate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The worker's copy of the match follows the inputs and plans what the main thread
    /// would: same checksum, same `AiPlayer` afterwards.
    #[test]
    fn the_worker_mirrors_the_match_and_plans_identically() {
        let mut cfg = crate::game::tests::cfg(false);
        cfg.ai_teams = 1;
        let mut g = crate::game::Game::new(&cfg, glam::Vec2::new(1280.0, 720.0)).unwrap();
        let mut w = WorkerState::default();
        let init = ToWorker::Init {
            header: tt_net::session::encode_setup(&g.header),
            saved: Vec::new(),
            content_hash: g.content.hash,
        };
        assert!(matches!(w.handle(init), FromWorker::Ready));
        // Play a while, logging the inputs as the web build does.
        g.worker_log = Some(Vec::new());
        for _ in 0..300 {
            g.update(crate::game::STEP_S);
        }
        let inputs = g.worker_log.replace(Vec::new()).unwrap_or_default();
        assert!(!inputs.is_empty());
        let player = PlayerId(1);
        let fresh = || tt_ai::AiPlayer::new(tt_ai::Profile::for_difficulty(3), 9);
        let reply = w.handle(ToWorker::Plan {
            inputs,
            checksum: g.world.checksum(),
            ai: postcard::to_allocvec(&fresh()).unwrap(),
            player,
            players: 2,
            think_ms: 60_000,
        });
        let FromWorker::Planned { ai, .. } = reply else {
            panic!("{reply:?}");
        };
        let mut theirs: tt_ai::AiPlayer = postcard::from_bytes(&ai).unwrap();
        let mut ours = fresh();
        ours.prepare(&g.world, &g.content, player, 2);
        assert_eq!(theirs.last, ours.last, "same decision");
        for _ in 0..20 {
            assert_eq!(
                theirs.input(&g.world, &g.content, player, 2),
                ours.input(&g.world, &g.content, player, 2)
            );
        }
        // A world that drifted is refused (the page then plans itself).
        let bad = w.handle(ToWorker::Plan {
            inputs: Vec::new(),
            checksum: 1,
            ai: postcard::to_allocvec(&fresh()).unwrap(),
            player,
            players: 2,
            think_ms: 10,
        });
        assert!(matches!(bad, FromWorker::Failed(_)));
    }
}
