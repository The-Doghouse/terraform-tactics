//! Where the game's files come from (#370).
//!
//! Native builds read `content/` and `assets/generated/` from the working directory or the
//! workspace, and keep the player's files in `~/.terraform-tactics/`. The browser has no
//! file system: its content and atlases are embedded at build time (`build.rs`), and the
//! player's files (settings, replays, saved schemes and maps) live in `localStorage`
//! through [`tt_ui::storage`]. Both load content through the same `tt_content::load`
//! parsing and validation, so the content hash is the same everywhere.

use std::path::{Path, PathBuf};
use tt_content::load::Source;
use tt_render::{Gpu, Renderer};
use tt_sim::Content;

#[cfg(any(target_arch = "wasm32", test))]
mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded.rs"));
}

/// The player's files: `~/.terraform-tactics` natively, `localStorage` in the browser.
pub fn data_dir() -> PathBuf {
    tt_ui::storage::data_dir()
}

/// The shipped content directory the game loads (`./content`, else the repo's).
#[cfg(not(target_arch = "wasm32"))]
pub fn content_dir() -> Option<PathBuf> {
    [
        PathBuf::from("content"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content"),
    ]
    .into_iter()
    .find(|d| d.join("weapons").is_dir())
}

/// Where the editors save schemes and maps so they load as content next time: the content
/// directory natively, the player's storage in the browser.
pub fn save_dir() -> Option<PathBuf> {
    #[cfg(not(target_arch = "wasm32"))]
    return content_dir();
    #[cfg(target_arch = "wasm32")]
    return Some(data_dir().join("content"));
}

/// The embedded content plus extra files (`schemes/<id>.ron`, …) on top.
#[cfg(any(target_arch = "wasm32", test))]
pub fn embedded_with(extra: &[(String, Vec<u8>)]) -> tt_content::load::MemSource<'static> {
    let mut m: tt_content::load::MemSource = embedded::CONTENT.iter().copied().collect();
    for (path, bytes) in extra {
        m.insert(path, bytes.clone());
    }
    m
}

/// What the player saved from the editors under `dir`, as content paths.
#[cfg(any(target_arch = "wasm32", test))]
fn saved_under(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for sub in ["schemes", "maps"] {
        for e in tt_ui::storage::list(&dir.join(sub)).unwrap_or_default() {
            let (Some(name), Ok(bytes)) = (
                e.path.file_name().map(|n| n.to_string_lossy().into_owned()),
                tt_ui::storage::read(&e.path),
            ) else {
                continue;
            };
            out.push((format!("{sub}/{name}"), bytes));
        }
    }
    out
}

/// The browser player's saved schemes and maps (the AI worker can't read storage, #377).
#[cfg(target_arch = "wasm32")]
pub fn saved_files() -> Vec<(String, Vec<u8>)> {
    save_dir().map(|d| saved_under(&d)).unwrap_or_default()
}

/// The embedded content plus what the player saved from the editors (browser).
#[cfg(any(target_arch = "wasm32", test))]
fn embedded_source(saved: Option<&Path>) -> tt_content::load::MemSource<'static> {
    embedded_with(&saved.map(saved_under).unwrap_or_default())
}

/// Run `f` over the game's content files (`None` if there are none).
fn with_content<R>(f: impl FnOnce(&dyn Source) -> R) -> Option<R> {
    #[cfg(not(target_arch = "wasm32"))]
    return content_dir().map(|d| f(&tt_content::load::DirSource(&d)));
    #[cfg(target_arch = "wasm32")]
    return Some(f(&embedded_source(save_dir().as_deref())));
}

/// Load, validate and hash the game's content.
pub fn load_content() -> anyhow::Result<Content> {
    match with_content(tt_content::load::load_from) {
        Some(Ok((c, _))) => Ok(c),
        Some(Err(e)) => anyhow::bail!("could not load content/: {e}"),
        None => anyhow::bail!("could not load content/: not found"),
    }
}

/// Shipped team content (`content/teams/*/team.ron`, #259), teams with a speech bank first
/// (audio deals banks round-robin in directory order, so names and voices line up).
/// Empty if none load: the HUD falls back to "Team N".
pub fn load_teams() -> Vec<tt_content::team::TeamDef> {
    with_content(|src| {
        let mut t = tt_content::load::read_teams_from(src).ok()?;
        let voiced = |id: &str| src.read(&format!("teams/{id}/speech.ron")).is_ok();
        t.sort_by_key(|d| (!voiced(&d.id), d.id.clone()));
        Some(t)
    })
    .flatten()
    .unwrap_or_default()
}

/// Every `teams/*/speech.ron`, in directory-name order (what `SpeechBank::load_all` reads).
pub fn speech_banks() -> Vec<tt_audio::SpeechBank> {
    with_content(|src| {
        let mut dirs = src.list("teams").unwrap_or_default();
        dirs.sort();
        dirs.iter()
            .filter_map(|d| {
                let path = format!("teams/{d}/speech.ron");
                let text = String::from_utf8(src.read(&path).ok()?).ok()?;
                tt_audio::SpeechBank::from_ron(&text)
                    .map_err(|e| eprintln!("speech banks: {path}: {e}"))
                    .ok()
            })
            .collect()
    })
    .unwrap_or_default()
}

/// Load the sprite and font atlases for the renderer's style (its own, else classic,
/// §10.5), reporting failure: the renderer then draws placeholder boxes.
pub fn load_sprites(renderer: &mut Renderer, gpu: &Gpu) {
    let style = renderer.style();
    let mut last = None;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let generated = [
            PathBuf::from("assets/generated"),
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/generated"),
        ];
        for dir in generated.iter().flat_map(|g| style.atlas_dirs(g)) {
            match renderer.load_sprites(gpu, &dir) {
                Ok(()) => return,
                Err(e) => last = Some(e),
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    for prefix in style.atlas_dirs(Path::new("")) {
        match renderer.load_sprites_with(gpu, &mut asset_reader(&prefix)) {
            Ok(()) => return,
            Err(e) => last = Some(e),
        }
    }
    if let Some(e) = last {
        eprintln!("sprites: {e} — drawing placeholder boxes (run `cargo xtask assets`)");
    }
}

/// The intro's mole, open-eyed and blinking (#422), from the `splash` atlas; `None` when
/// `cargo xtask assets` hasn't made it.
pub fn splash_images() -> Option<[egui::ColorImage; 2]> {
    #[cfg(not(target_arch = "wasm32"))]
    let decoded = [
        PathBuf::from("assets/generated"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/generated"),
    ]
    .iter()
    .find_map(|d| tt_render::atlas::decode("splash", &mut tt_render::atlas::dir_reader(d)).ok());
    #[cfg(target_arch = "wasm32")]
    let decoded = tt_render::atlas::decode("splash", &mut asset_reader(Path::new(""))).ok();
    let (atlas, rgba) = decoded?;
    let image = |name: &str| {
        let r = atlas.regions.get(name)?;
        let mut px = Vec::with_capacity((r.w * r.h * 4) as usize);
        for y in r.y..r.y + r.h {
            let row = ((y * atlas.width + r.x) * 4) as usize;
            px.extend_from_slice(&rgba[row..row + (r.w * 4) as usize]);
        }
        Some(egui::ColorImage::from_rgba_unmultiplied(
            [r.w as usize, r.h as usize],
            &px,
        ))
    };
    Some([image("splash/mole")?, image("splash/blink")?])
}

/// Reads embedded atlas files under `prefix` (a style's directory, or the classic root).
#[cfg(any(target_arch = "wasm32", test))]
fn asset_reader(prefix: &Path) -> impl FnMut(&str) -> std::io::Result<Vec<u8>> + '_ {
    move |name| {
        let key = prefix.join(name).to_string_lossy().replace('\\', "/");
        embedded::ASSETS
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, b)| b.to_vec())
            .ok_or_else(|| std::io::ErrorKind::NotFound.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The browser's embedded copy is the same content as `content/` (#370).
    #[test]
    fn embedded_content_has_the_native_hash() {
        let native = load_content().expect("content/");
        let (web, report) = tt_content::load::load_from(&embedded_source(None)).expect("embedded");
        assert!(report.ok);
        assert_eq!(web.hash, native.hash);
        assert!(!speech_banks().is_empty());
        assert!(!load_teams().is_empty());
    }

    /// Saved editor files join the embedded content, as they would from `localStorage`.
    #[test]
    fn saved_schemes_load_beside_the_embedded_ones() {
        let dir = std::env::temp_dir().join(format!("tt-app-saved-{}", std::process::id()));
        let src = embedded::CONTENT
            .iter()
            .find(|(p, _)| *p == "schemes/pro.ron")
            .expect("pro")
            .1;
        let text = String::from_utf8(src.to_vec())
            .expect("utf8")
            .replace("id: \"pro\"", "id: \"mine\"");
        tt_ui::storage::write(&dir.join("schemes/mine.ron"), text).expect("write");
        let (c, _) = tt_content::load::load_from(&embedded_source(Some(&dir))).expect("with saved");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(c.schemes.contains_key("mine"), "saved scheme missing");
    }

    /// The embedded atlases are the generated ones, when `cargo xtask assets` has run.
    #[test]
    fn embedded_atlases_match_the_generated_files() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/generated");
        if !dir.join("sprites.ron").is_file() {
            return;
        }
        for name in ["sprites.ron", "sprites.png", "font.ron", "font.png"] {
            let embedded = asset_reader(Path::new(""))(name).expect(name);
            assert_eq!(
                embedded,
                std::fs::read(dir.join(name)).expect(name),
                "{name}"
            );
        }
    }
}
