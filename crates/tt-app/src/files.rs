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

/// The teams that come first, in this order; the rest follow by id (#259, #517).
const LEAD_TEAMS: [&str; 3] = ["classic", "pirate", "robot"];

/// Shipped team content (`content/teams/*/team.ron`, #259): Classic, Pirates and Robots
/// first, then the rest by id. Team `i` of a match takes team `i` (wrapping), and speaks with
/// [`speech_banks`]`[i]`, which follows the same order. Empty if none load: the HUD falls
/// back to "Team N".
pub fn load_teams() -> Vec<tt_content::team::TeamDef> {
    with_content(|src| {
        let mut t = tt_content::load::read_teams_from(src).ok()?;
        t.sort_by_key(|d| {
            let lead = LEAD_TEAMS.iter().position(|l| *l == d.id);
            (lead.unwrap_or(LEAD_TEAMS.len()), d.id.clone())
        });
        Some(t)
    })
    .flatten()
    .unwrap_or_default()
}

/// One speech bank per team of [`load_teams`], in its order (#517): the team folder's
/// `speech.ron`, or for a team without one, the first team's bank at a different pitch, so
/// voices never slide out of step with names.
pub fn speech_banks() -> Vec<tt_audio::SpeechBank> {
    let teams = load_teams();
    with_content(|src| {
        let read = |id: &str| {
            let path = format!("teams/{id}/speech.ron");
            let text = String::from_utf8(src.read(&path).ok()?).ok()?;
            tt_audio::SpeechBank::from_ron(&text)
                .map_err(|e| eprintln!("speech banks: {path}: {e}"))
                .ok()
        };
        let banks: Vec<Option<tt_audio::SpeechBank>> = teams.iter().map(|t| read(&t.id)).collect();
        let spare = banks.iter().flatten().next().cloned();
        banks
            .into_iter()
            .zip(&teams)
            .enumerate()
            .filter_map(|(i, (b, t))| {
                b.or_else(|| {
                    spare.clone().map(|mut s| {
                        s.name = t.name.clone();
                        s.pitch *= 0.85 + 0.1 * (i % 4) as f32;
                        s
                    })
                })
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

/// The intro's art from the `splash` atlas: the mole, open-eyed and blinking (#422), and
/// the logotype (#747).
pub struct SplashArt {
    pub mole: [egui::ColorImage; 2],
    pub logo: Option<egui::ColorImage>,
}

/// The intro's art; `None` when `cargo xtask assets` hasn't made it.
pub fn splash_images() -> Option<SplashArt> {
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
    Some(SplashArt {
        mole: [image("splash/mole")?, image("splash/blink")?],
        logo: image("splash/logo"),
    })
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
        // Names and voices pair up: bank i is team i's (#517).
        let (teams, banks) = (load_teams(), speech_banks());
        assert!(!teams.is_empty());
        assert_eq!(banks.len(), teams.len());
        for (t, b) in teams.iter().zip(&banks) {
            assert_eq!(b.name, t.name, "{}", t.id);
        }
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

/// The art generator's fingerprint this build was compiled with (#570).
#[cfg(not(target_arch = "wasm32"))]
pub const ART_HASH: &str = env!("TT_ART_HASH");

/// The styles with an atlas of their own (`cargo xtask assets --style <s>`), beside classic.
#[cfg(not(target_arch = "wasm32"))]
const STYLE_ATLASES: [&str; 3] = ["flat", "vector", "pixel8"];

/// Atlases on disk that this build's art generator didn't make (#570): the generated
/// directory the game reads and, for each stale atlas, the `cargo xtask assets` arguments
/// that rebuild it. Empty when every stamp matches.
#[cfg(not(target_arch = "wasm32"))]
pub fn stale_art() -> (PathBuf, Vec<Vec<String>>) {
    let candidates = [
        PathBuf::from("assets/generated"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/generated"),
    ];
    let dir = candidates
        .iter()
        .find(|d| d.join("sprites.ron").is_file())
        .unwrap_or(&candidates[1])
        .clone();
    let stale =
        |d: &Path| std::fs::read_to_string(d.join("stamp")).map_or(true, |s| s.trim() != ART_HASH);
    let mut jobs = Vec::new();
    if stale(&dir) {
        jobs.push(vec![
            "assets".into(),
            "--out".into(),
            dir.display().to_string(),
        ]);
    }
    for s in STYLE_ATLASES {
        if stale(&dir.join(s)) {
            jobs.push(vec![
                "assets".into(),
                "--style".into(),
                s.into(),
                "--out".into(),
                dir.display().to_string(),
            ]);
        }
    }
    (dir, jobs)
}

/// The workspace this binary was built from, when it's still there to rebuild art with.
#[cfg(not(target_arch = "wasm32"))]
pub fn workspace_root() -> Option<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    root.join("xtask/Cargo.toml").is_file().then_some(root)
}

/// Rebuild stale atlases off the window thread (#570): runs each `cargo xtask` job in the
/// workspace and reports the first failure. The window keeps drawing meanwhile.
#[cfg(not(target_arch = "wasm32"))]
pub fn rebuild_art(
    root: PathBuf,
    jobs: Vec<Vec<String>>,
) -> std::sync::mpsc::Receiver<Result<(), String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let mut result = Ok(());
        for job in jobs {
            let out = std::process::Command::new(&cargo)
                .arg("xtask")
                .args(&job)
                .current_dir(&root)
                .stdin(std::process::Stdio::null())
                .output();
            match out {
                Ok(o) if o.status.success() => {}
                Ok(o) => {
                    let err = String::from_utf8_lossy(&o.stderr);
                    let last = err.lines().rev().find(|l| !l.trim().is_empty());
                    result = Err(last.unwrap_or("cargo xtask assets failed").to_string());
                    break;
                }
                Err(e) => {
                    result = Err(format!("couldn't run cargo: {e}"));
                    break;
                }
            }
        }
        let _ = tx.send(result);
    });
    rx
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(dead_code)]
mod art_stamp_tests {
    include!("../../../xtask/src/assets/stamp.rs");

    #[test]
    fn compiled_art_hash_matches_the_generator_sources() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert_eq!(super::ART_HASH, art_hash(&root));
    }

    #[test]
    fn stale_art_names_a_rebuild_for_each_out_of_date_atlas() {
        let (_, jobs) = super::stale_art();
        for job in &jobs {
            assert_eq!(job[0], "assets");
            assert!(job.iter().any(|a| a == "--out"));
        }
    }
}
