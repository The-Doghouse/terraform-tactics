//! The browser build's glue (#373): the page's query string as flags, the canvas, the async
//! GPU start, deferred jobs in place of worker threads, and errors the player can see.
//!
//! The page (`web/index.html`, #374) may provide `#tt-error` (an error box) and
//! `#tt-loading` (hidden once the menu is up); without them errors go to a `<pre>` appended
//! to the body, and always to the console.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use tt_render::{Gpu, GpuError};
use wasm_bindgen::JsCast;
use winit::window::{Window, WindowAttributes};

/// `?scheme=pro&ai=1&seed=3&debug-carve` as `--scheme pro --ai 1 --seed 3 --debug-carve`.
pub fn query_args() -> Vec<String> {
    let search = web_sys::window()
        .and_then(|w| w.location().search().ok())
        .unwrap_or_default();
    args_from_query(&search)
}

fn args_from_query(search: &str) -> Vec<String> {
    let Ok(params) = web_sys::UrlSearchParams::new_with_str(search) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let Ok(entries) = js_sys::try_iter(&params.entries()) else {
        return out;
    };
    for pair in entries.into_iter().flatten().flatten() {
        let pair = js_sys::Array::from(&pair);
        let (Some(k), v) = (pair.get(0).as_string(), pair.get(1).as_string()) else {
            continue;
        };
        out.push(format!("--{}", k.replace('_', "-")));
        if let Some(v) = v.filter(|v| !v.is_empty()) {
            out.push(v);
        }
    }
    out
}

/// Panics go to the console (and the page), not to a stderr nobody sees. Warnings and
/// errors logged by libraries (wgpu's GPU errors among them) go to the console too.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| fatal(&format!("panic: {info}"))));
    if log::set_logger(&ConsoleLog).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

struct ConsoleLog;

impl log::Log for ConsoleLog {
    /// Warnings and errors from everyone; the game's own info lines too.
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.level() <= log::Level::Warn
            || m.level() <= log::Level::Info && m.target().starts_with("terraform_tactics")
    }
    fn log(&self, r: &log::Record<'_>) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let msg = format!("{}: {}", r.target(), r.args()).into();
        match r.level() {
            log::Level::Error => web_sys::console::error_1(&msg),
            log::Level::Warn => web_sys::console::warn_1(&msg),
            _ => web_sys::console::log_1(&msg),
        }
    }
    fn flush(&self) {}
}

/// Show an error the game can't continue past.
pub fn fatal(msg: &str) {
    web_sys::console::error_1(&msg.into());
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    hide(&doc, "tt-loading");
    let el = doc.get_element_by_id("tt-error").or_else(|| {
        let pre = doc.create_element("pre").ok()?;
        pre.set_id("tt-error");
        doc.body()?.append_child(&pre).ok()?;
        Some(pre)
    });
    if let Some(el) = el {
        el.set_text_content(Some(msg));
        if let Ok(h) = el.dyn_into::<web_sys::HtmlElement>() {
            let _ = h.style().set_property("display", "block");
        }
    }
}

/// The game is up: hide the page's loading indicator.
pub fn loaded() {
    if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        hide(&doc, "tt-loading");
    }
}

/// The page's "Click to play" was clicked (`<body data-tt-started>`): the intro may start,
/// and so may sound (#422).
pub fn started() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.body())
        .is_some_and(|b| b.has_attribute("data-tt-started"))
}

/// A match is on screen: `<body data-tt="playing">` (the smoke test waits for it).
pub fn playing() {
    if let Some(body) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.body())
    {
        let _ = body.set_attribute("data-tt", "playing");
    }
}

fn hide(doc: &web_sys::Document, id: &str) {
    if let Some(h) = doc
        .get_element_by_id(id)
        .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
    {
        let _ = h.style().set_property("display", "none");
    }
}

/// The window is a canvas: the page's `#tt-canvas` if it has one, else a new one appended
/// to the body.
pub fn window_attributes(attrs: WindowAttributes) -> WindowAttributes {
    use winit::platform::web::WindowAttributesExtWebSys;
    let canvas = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id("tt-canvas"))
        .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok());
    match canvas {
        Some(c) => attrs.with_canvas(Some(c)),
        None => attrs.with_append(true),
    }
    .with_prevent_default(true)
}

/// Fill the page: winit follows the canvas's CSS size (and the device pixel ratio), so a
/// full-page canvas resizes with the browser window.
pub fn fit_canvas(window: &Window) {
    use winit::platform::web::WindowExtWebSys;
    let Some(canvas) = window.canvas() else {
        return;
    };
    let style = canvas.style();
    for (k, v) in [
        ("width", "100vw"),
        ("height", "100vh"),
        ("display", "block"),
        ("outline", "none"),
    ] {
        let _ = style.set_property(k, v);
    }
    canvas.set_tab_index(0);
    let _ = canvas.focus();
}

thread_local! {
    static DEFERRED: RefCell<Vec<Box<dyn FnOnce()>>> = const { RefCell::new(Vec::new()) };
}

/// Queue a job for [`run_deferred`].
pub fn defer(job: Box<dyn FnOnce()>) {
    DEFERRED.with(|d| d.borrow_mut().push(job));
}

/// Run the jobs queued so far.
pub fn run_deferred() {
    let jobs = DEFERRED.with(|d| std::mem::take(&mut *d.borrow_mut()));
    for job in jobs {
        job();
    }
}

type GpuResult = Result<(Gpu, Option<wgpu::Surface<'static>>), GpuError>;

/// A window whose GPU is starting: browsers hand out adapters and devices asynchronously.
pub struct PendingGpu {
    /// The window (canvas).
    pub window: Arc<Window>,
    slot: Rc<RefCell<Option<GpuResult>>>,
}

impl PendingGpu {
    /// Start the GPU for `window` on `backends`.
    pub fn start(window: Arc<Window>, backends: wgpu::Backends) -> PendingGpu {
        let slot = Rc::new(RefCell::new(None));
        let (w, s) = (window.clone(), slot.clone());
        wasm_bindgen_futures::spawn_local(async move {
            let surface_window = w.clone();
            let r = Gpu::new_async_with(backends, move |inst| {
                inst.create_surface(surface_window).ok()
            })
            .await;
            *s.borrow_mut() = Some(r);
            w.request_redraw();
        });
        PendingGpu { window, slot }
    }

    /// The GPU, once it is ready (or why it failed).
    pub fn take(&self) -> Option<GpuResult> {
        self.slot.borrow_mut().take()
    }
}

/// What the page's code panel shows (#401): the copy-paste half of WebRTC signalling,
/// in HTML because the game's own text fields can't paste in a browser.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Panel {
    /// What to do.
    pub title: String,
    /// A code or link to copy.
    pub code: Option<String>,
    /// A box to paste into, with this placeholder.
    pub input: Option<String>,
    /// The paste box's button.
    pub button: String,
    /// A problem with the last paste.
    pub error: Option<String>,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

/// Show `panel` on the page's `#tt-net` (or hide it). Only changes touch the page.
pub fn code_panel(panel: Option<&Panel>) {
    let changed = PANEL.with(|p| {
        let mut p = p.borrow_mut();
        let changed = p.as_ref() != panel;
        *p = panel.cloned();
        changed
    });
    if !changed {
        return;
    }
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let el = |id: &str| doc.get_element_by_id(id);
    let show = |id: &str, on: bool| {
        if let Some(h) = el(id).and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()) {
            let _ = h
                .style()
                .set_property("display", if on { "" } else { "none" });
        }
    };
    let Some(p) = panel else {
        show("tt-net", false);
        return;
    };
    if let Some(e) = el("tt-net-title") {
        e.set_text_content(Some(&p.title));
    }
    show("tt-net-code-row", p.code.is_some());
    if let Some(e) =
        el("tt-net-code").and_then(|e| e.dyn_into::<web_sys::HtmlTextAreaElement>().ok())
    {
        e.set_value(p.code.as_deref().unwrap_or(""));
    }
    show("tt-net-input-row", p.input.is_some());
    if let Some(e) = el("tt-net-input").and_then(|e| e.dyn_into::<web_sys::HtmlInputElement>().ok())
    {
        e.set_placeholder(p.input.as_deref().unwrap_or(""));
    }
    if let Some(e) = el("tt-net-go") {
        e.set_text_content(Some(&p.button));
    }
    if let Some(e) = el("tt-net-error") {
        e.set_text_content(Some(p.error.as_deref().unwrap_or("")));
    }
    show("tt-net", true);
}

/// Text submitted in the code panel's paste box since the last call (the page sets
/// `data-submit` on `#tt-net-input` when its button is pressed or Enter typed).
pub fn take_panel_input() -> Option<String> {
    let input = web_sys::window()?
        .document()?
        .get_element_by_id("tt-net-input")?
        .dyn_into::<web_sys::HtmlInputElement>()
        .ok()?;
    let text = input.get_attribute("data-submit")?;
    let _ = input.remove_attribute("data-submit");
    input.set_value("");
    Some(text).filter(|t| !t.trim().is_empty())
}

/// This page with `?join=<code>`: opening it joins the match.
pub fn invite_link(code: &str) -> String {
    let loc = web_sys::window().map(|w| w.location());
    let base = loc
        .and_then(|l| Some(format!("{}{}", l.origin().ok()?, l.pathname().ok()?)))
        .unwrap_or_default();
    format!("{base}?join={code}")
}

/// `<body data-tick="N" data-net="…">`: how far the match has stepped and any net
/// trouble (a pause or a desync), for the page's smoke test (#401).
pub fn match_state(tick: u64, net: Option<&str>) {
    let Some(body) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.body())
    else {
        return;
    };
    let _ = body.set_attribute("data-tick", &tick.to_string());
    match net {
        Some(n) => {
            let _ = body.set_attribute("data-net", n);
        }
        None => {
            let _ = body.remove_attribute("data-net");
        }
    }
}

/// The page was opened as `localhost` (or a loopback address), so links to it only work
/// on this machine.
pub fn page_is_local() -> bool {
    let host = web_sys::window()
        .and_then(|w| w.location().hostname().ok())
        .unwrap_or_default();
    host == "localhost" || host.starts_with("127.") || host == "[::1]"
}
