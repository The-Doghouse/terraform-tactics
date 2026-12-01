//! The replay digest (`cargo xtask replay-digest`), built for `wasm32-unknown-unknown`,
//! the browser build's target, so `cargo xtask determinism-wasm` can compare it with the
//! host's (#372). wasm32 is 32-bit with emulated 64/128-bit arithmetic, like i686.
//!
//! It is a `wasm-bindgen` module for Node: the driver hands it the content files and each
//! replay's bytes (no file system), and it returns one digest line per replay.
//! Natively it compiles to nothing.

#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::cell::RefCell;
    use tt_content::load::MemSource;
    use wasm_bindgen::prelude::*;

    thread_local! {
        static FILES: RefCell<Vec<(String, Vec<u8>)>> = const { RefCell::new(Vec::new()) };
        static CONTENT: RefCell<Option<tt_sim::Content>> = const { RefCell::new(None) };
    }

    /// Add one content file (path relative to `content/`, `/`-separated).
    #[wasm_bindgen]
    pub fn add_content(path: String, bytes: Vec<u8>) {
        FILES.with(|f| f.borrow_mut().push((path, bytes)));
    }

    /// Re-simulate a replay and return `"<name> tick=<t> checksum=<hex>"`, the format of
    /// `cargo xtask replay-digest`.
    #[wasm_bindgen]
    pub fn digest(name: String, replay: Vec<u8>) -> Result<String, String> {
        CONTENT.with(|c| {
            let mut c = c.borrow_mut();
            if c.is_none() {
                let files = FILES.with(|f| f.borrow().clone());
                let src: MemSource = files
                    .iter()
                    .map(|(p, b)| (p.as_str(), b.as_slice()))
                    .collect();
                let (content, _) =
                    tt_content::load::load_from(&src).map_err(|e| format!("content: {e}"))?;
                *c = Some(content);
            }
            let content = c.as_ref().ok_or("no content")?;
            let replay = tt_replay::read(&replay[..]).map_err(|e| format!("{name}: {e}"))?;
            let mut world = tt_replay::initial_world(&replay.header, content);
            for input in &replay.inputs[..replay.final_tick as usize] {
                world.step(input, content);
            }
            Ok(format!(
                "{name} tick={} checksum={:#034x}",
                world.tick,
                world.checksum()
            ))
        })
    }
}
