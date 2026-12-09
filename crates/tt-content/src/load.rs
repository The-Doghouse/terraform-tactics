//! RON parsing and `content/` directory loading (feature `std`).
//!
//! Layout: `<root>/weapons/*.ron` (one [`WeaponDef`] per file) and `<root>/schemes/*.ron`
//! (one [`Scheme`] per file), read in file-name order. The file stem must equal the `id`.

use crate::scheme::Scheme;
use crate::validate::Report;
use crate::weapon::WeaponDef;
use crate::{BuildError, Content};
use std::path::{Path, PathBuf};

/// Loading failure.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    /// File system.
    #[error("{path}: {source}")]
    Io {
        /// File or directory.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
    /// RON syntax or schema mismatch.
    #[error("{path}: {message}")]
    Parse {
        /// File.
        path: PathBuf,
        /// Parser message with line/column.
        message: String,
    },
    /// File name and `id` disagree.
    #[error("{path}: file stem must equal the id {id:?}")]
    Name {
        /// File.
        path: PathBuf,
        /// The id inside.
        id: String,
    },
    /// Validation or conversion failed.
    #[error("{0}")]
    Build(BuildError),
}

/// Where content files come from: a directory on disk ([`DirSource`]) or an in-memory
/// table ([`MemSource`], the browser build's embedded copy, #370). Paths are relative and
/// `/`-separated (`weapons/bazooka.ron`). Both load through the same parsing and validation,
/// so the content hash is the same.
pub trait Source {
    /// Names of the files and directories directly in `dir` (any order). A missing
    /// directory is an error of kind `NotFound`.
    fn list(&self, dir: &str) -> std::io::Result<Vec<String>>;
    /// A file's bytes.
    fn read(&self, path: &str) -> std::io::Result<Vec<u8>>;
    /// The path to show in errors.
    fn show(&self, path: &str) -> PathBuf;
}

/// Content files in a directory.
#[derive(Clone, Copy, Debug)]
pub struct DirSource<'a>(pub &'a Path);

impl Source for DirSource<'_> {
    fn list(&self, dir: &str) -> std::io::Result<Vec<String>> {
        std::fs::read_dir(self.0.join(dir))?
            .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect()
    }
    fn read(&self, path: &str) -> std::io::Result<Vec<u8>> {
        std::fs::read(self.0.join(path))
    }
    fn show(&self, path: &str) -> PathBuf {
        self.0.join(path)
    }
}

/// Content files held in memory, keyed by relative path.
#[derive(Clone, Debug, Default)]
pub struct MemSource<'a> {
    files: std::collections::BTreeMap<String, std::borrow::Cow<'a, [u8]>>,
}

impl<'a> MemSource<'a> {
    /// An empty set.
    pub fn new() -> MemSource<'a> {
        MemSource::default()
    }

    /// Add or replace a file (`/`-separated relative path).
    pub fn insert(&mut self, path: &str, bytes: impl Into<std::borrow::Cow<'a, [u8]>>) {
        self.files.insert(path.to_string(), bytes.into());
    }

    /// Every file path, sorted.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }
}

impl<'a> FromIterator<(&'a str, &'a [u8])> for MemSource<'a> {
    fn from_iter<I: IntoIterator<Item = (&'a str, &'a [u8])>>(iter: I) -> Self {
        let mut m = MemSource::new();
        for (p, b) in iter {
            m.insert(p, b);
        }
        m
    }
}

impl Source for MemSource<'_> {
    fn list(&self, dir: &str) -> std::io::Result<Vec<String>> {
        let prefix = format!("{}/", dir.trim_end_matches('/'));
        let mut out: Vec<String> = self
            .files
            .range(prefix.clone()..)
            .take_while(|(k, _)| k.starts_with(&prefix))
            .filter_map(|(k, _)| k[prefix.len()..].split('/').next().map(String::from))
            .collect();
        out.dedup();
        if out.is_empty() {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        Ok(out)
    }
    fn read(&self, path: &str) -> std::io::Result<Vec<u8>> {
        self.files
            .get(path)
            .map(|b| b.to_vec())
            .ok_or_else(|| std::io::ErrorKind::NotFound.into())
    }
    fn show(&self, path: &str) -> PathBuf {
        PathBuf::from(format!("<embedded>/{path}"))
    }
}

fn read_text(src: &dyn Source, path: &str) -> Result<String, LoadError> {
    let bytes = src.read(path).map_err(|source| LoadError::Io {
        path: src.show(path),
        source,
    })?;
    String::from_utf8(bytes).map_err(|e| LoadError::Parse {
        path: src.show(path),
        message: e.to_string(),
    })
}

/// Parse one weapon from RON text.
pub fn parse_weapon(src: &str) -> Result<WeaponDef, String> {
    ron::from_str(src).map_err(|e| e.to_string())
}

/// Parse one scheme from RON text. Optional fields take bare values (`damage: 50.0`), via
/// RON's `implicit_some` extension, because overrides are all-optional. `Some(..)` also
/// works.
pub fn parse_scheme(src: &str) -> Result<Scheme, String> {
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str(src)
        .map_err(|e| e.to_string())
}

/// Read and parse `<root>/weapons/*.ron` in file-name order. A missing `weapons/` directory
/// is an empty set.
pub fn read_weapons(root: &Path) -> Result<Vec<WeaponDef>, LoadError> {
    read_all(
        &DirSource(root),
        "weapons",
        parse_weapon,
        |w: &WeaponDef| w.id.clone(),
    )
}

/// Parse one environmental event from RON text.
pub fn parse_effect(src: &str) -> Result<crate::env::EnvEventDef, String> {
    ron::from_str(src).map_err(|e| e.to_string())
}

/// Read and parse `<root>/effects/*.ron` in file-name order (missing directory = none).
pub fn read_effects(root: &Path) -> Result<Vec<crate::env::EnvEventDef>, LoadError> {
    read_all(
        &DirSource(root),
        "effects",
        parse_effect,
        |e: &crate::env::EnvEventDef| e.id.clone(),
    )
}

/// Parse one vehicle file.
pub fn parse_vehicle(src: &str) -> Result<crate::vehicle::VehicleDef, String> {
    ron::from_str(src).map_err(|e| e.to_string())
}

/// Parse one leader card (#715).
pub fn parse_leader(src: &str) -> Result<crate::leader::LeaderDef, String> {
    ron::from_str(src).map_err(|e| e.to_string())
}

/// Read and parse `<root>/leaders/*.ron` in file-name order (missing directory = none).
pub fn read_leaders(root: &Path) -> Result<Vec<crate::leader::LeaderDef>, LoadError> {
    read_all(
        &DirSource(root),
        "leaders",
        parse_leader,
        |l: &crate::leader::LeaderDef| l.id.clone(),
    )
}

/// Parse one match modifier (#532).
pub fn parse_modifier(src: &str) -> Result<crate::modifier::Modifier, String> {
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str(src)
        .map_err(|e| e.to_string())
}

/// Parse one salvage kind (ADR 0005).
pub fn parse_salvage(src: &str) -> Result<crate::craft::Salvage, String> {
    ron::from_str(src).map_err(|e| e.to_string())
}

/// Parse one recipe (ADR 0005).
pub fn parse_recipe(src: &str) -> Result<crate::craft::RecipeDef, String> {
    ron::from_str(src).map_err(|e| e.to_string())
}

/// Read and parse `<root>/vehicles/*.ron` in file-name order (missing directory = none).
pub fn read_vehicles(root: &Path) -> Result<Vec<crate::vehicle::VehicleDef>, LoadError> {
    read_all(
        &DirSource(root),
        "vehicles",
        parse_vehicle,
        |v: &crate::vehicle::VehicleDef| v.id.clone(),
    )
}

/// Parse one theme file.
pub fn parse_theme(src: &str) -> Result<crate::theme::Theme, String> {
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str(src)
        .map_err(|e| e.to_string())
}

/// Read and parse `<root>/themes/*.ron` in file-name order (missing directory = none).
pub fn read_themes(root: &Path) -> Result<Vec<crate::theme::Theme>, LoadError> {
    read_all(
        &DirSource(root),
        "themes",
        parse_theme,
        |t: &crate::theme::Theme| t.id.clone(),
    )
}

/// Read and parse `<root>/modifiers/*.ron` in file-name order (missing directory = none).
pub fn read_modifiers(root: &Path) -> Result<Vec<crate::modifier::Modifier>, LoadError> {
    read_all(
        &DirSource(root),
        "modifiers",
        parse_modifier,
        |m: &crate::modifier::Modifier| m.id.clone(),
    )
}

/// Read and parse `<root>/salvage/*.ron` in file-name order (missing directory = none).
pub fn read_salvage(root: &Path) -> Result<Vec<crate::craft::Salvage>, LoadError> {
    read_all(
        &DirSource(root),
        "salvage",
        parse_salvage,
        |s: &crate::craft::Salvage| s.id.clone(),
    )
}

/// Read and parse `<root>/recipes/*.ron` in file-name order (missing directory = none).
pub fn read_recipes(root: &Path) -> Result<Vec<crate::craft::RecipeDef>, LoadError> {
    read_all(
        &DirSource(root),
        "recipes",
        parse_recipe,
        |r: &crate::craft::RecipeDef| r.id.clone(),
    )
}

/// Parse one imported map definition.
pub fn parse_map(src: &str) -> Result<crate::map::MapDef, String> {
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str(src)
        .map_err(|e| e.to_string())
}

/// Decode a PNG into RGBA pixels (any bit depth and colour type; palette transparency is
/// kept).
pub fn decode_png(bytes: &[u8]) -> Result<crate::map::Rgba, String> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().map_err(|e| e.to_string())?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| String::from("image too large"))?;
    let mut buf = vec![0; size];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let data = &buf[..info.buffer_size()];
    let (w, h) = (info.width as usize, info.height as usize);
    let stride = info.line_size;
    let mut pixels = Vec::with_capacity(w * h);
    for row in data.chunks(stride).take(h) {
        match info.color_type {
            png::ColorType::Rgba => pixels.extend(row.as_chunks::<4>().0.iter().copied()),
            png::ColorType::Rgb => pixels.extend(
                row.as_chunks::<3>()
                    .0
                    .iter()
                    .map(|&[r, g, b]| [r, g, b, 255]),
            ),
            png::ColorType::GrayscaleAlpha => {
                pixels.extend(row.as_chunks::<2>().0.iter().map(|&[g, a]| [g, g, g, a]))
            }
            png::ColorType::Grayscale => pixels.extend(row.iter().map(|&g| [g, g, g, 255])),
            png::ColorType::Indexed => return Err(String::from("palette was not expanded")),
        }
    }
    if pixels.len() != w * h {
        return Err(String::from("truncated image"));
    }
    Ok(crate::map::Rgba {
        width: info.width,
        height: info.height,
        pixels,
    })
}

/// Read `<root>/maps/*.ron` in file-name order, each with its mask `<id>.png` beside it
/// (missing directory = none).
pub fn read_maps(root: &Path) -> Result<Vec<(crate::map::MapDef, crate::map::Rgba)>, LoadError> {
    read_maps_from(&DirSource(root))
}

/// [`read_maps`] from any [`Source`].
pub fn read_maps_from(
    src: &dyn Source,
) -> Result<Vec<(crate::map::MapDef, crate::map::Rgba)>, LoadError> {
    let defs = read_all(src, "maps", parse_map, |m: &crate::map::MapDef| {
        m.id.clone()
    })?;
    defs.into_iter()
        .map(|d| {
            let rel = format!("maps/{}.png", d.id);
            let bytes = src.read(&rel).map_err(|source| LoadError::Io {
                path: src.show(&rel),
                source,
            })?;
            let mask = decode_png(&bytes).map_err(|message| LoadError::Parse {
                path: src.show(&rel),
                message,
            })?;
            Ok((d, mask))
        })
        .collect()
}

/// Parse one team file.
pub fn parse_team(src: &str) -> Result<crate::team::TeamDef, String> {
    ron::from_str(src).map_err(|e| e.to_string())
}

/// Read `<root>/teams/<id>/team.ron` for every team directory that has one, in directory
/// order (missing directory = none). The directory name must equal the `id`.
pub fn read_teams(root: &Path) -> Result<Vec<crate::team::TeamDef>, LoadError> {
    read_teams_from(&DirSource(root))
}

/// [`read_teams`] from any [`Source`].
pub fn read_teams_from(src: &dyn Source) -> Result<Vec<crate::team::TeamDef>, LoadError> {
    let mut dirs = match src.list("teams") {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(source) => {
            return Err(LoadError::Io {
                path: src.show("teams"),
                source,
            })
        }
    };
    dirs.sort();
    let mut out = Vec::with_capacity(dirs.len());
    for d in dirs {
        let rel = format!("teams/{d}/team.ron");
        let text = match src.read(&rel) {
            Ok(b) => String::from_utf8(b).map_err(|e| LoadError::Parse {
                path: src.show(&rel),
                message: e.to_string(),
            })?,
            // A file, or a team directory without a `team.ron` (speech only).
            Err(_) => continue,
        };
        let path = src.show(&rel);
        let t = parse_team(&text).map_err(|message| LoadError::Parse {
            path: path.clone(),
            message,
        })?;
        if d != t.id {
            return Err(LoadError::Name { path, id: t.id });
        }
        out.push(t);
    }
    Ok(out)
}

/// Read and parse `<root>/schemes/*.ron` in file-name order (missing directory = none).
pub fn read_schemes(root: &Path) -> Result<Vec<Scheme>, LoadError> {
    read_all(&DirSource(root), "schemes", parse_scheme, |s: &Scheme| {
        s.id.clone()
    })
}

fn read_all<T>(
    src: &dyn Source,
    sub: &str,
    parse: fn(&str) -> Result<T, String>,
    id_of: fn(&T) -> String,
) -> Result<Vec<T>, LoadError> {
    let mut files = match src.list(sub) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(source) => {
            return Err(LoadError::Io {
                path: src.show(sub),
                source,
            })
        }
    };
    files.retain(|f| f.ends_with(".ron"));
    files.sort();
    let mut out = Vec::with_capacity(files.len());
    for name in files {
        let rel = format!("{sub}/{name}");
        let text = read_text(src, &rel)?;
        let w = parse(&text).map_err(|message| LoadError::Parse {
            path: src.show(&rel),
            message,
        })?;
        let id = id_of(&w);
        if name.strip_suffix(".ron") != Some(id.as_str()) {
            return Err(LoadError::Name {
                path: src.show(&rel),
                id,
            });
        }
        out.push(w);
    }
    Ok(out)
}

/// The repository's own `content/`, for tests, benches and tools (the path is fixed when
/// this crate is built, so it means nothing in a shipped binary).
pub fn workspace_content() -> Content {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    load_dir(&root).expect("the repository's content loads").0
}

/// Load, validate, resolve and hash a content directory (e.g. the repo's `content/`).
pub fn load_dir(root: &Path) -> Result<(Content, Report), LoadError> {
    load_from(&DirSource(root))
}

/// [`load_dir`] from any [`Source`], such as the browser build's embedded copy.
pub fn load_from(src: &dyn Source) -> Result<(Content, Report), LoadError> {
    let weapons = read_all(src, "weapons", parse_weapon, |w: &WeaponDef| w.id.clone())?;
    let schemes = read_all(src, "schemes", parse_scheme, |s: &Scheme| s.id.clone())?;
    let effects = read_all(
        src,
        "effects",
        parse_effect,
        |e: &crate::env::EnvEventDef| e.id.clone(),
    )?;
    let themes = read_all(src, "themes", parse_theme, |t: &crate::theme::Theme| {
        t.id.clone()
    })?;
    let vehicles = read_all(
        src,
        "vehicles",
        parse_vehicle,
        |v: &crate::vehicle::VehicleDef| v.id.clone(),
    )?;
    let maps = read_maps_from(src)?;
    let salvage = read_all(
        src,
        "salvage",
        parse_salvage,
        |s: &crate::craft::Salvage| s.id.clone(),
    )?;
    let recipes = read_all(
        src,
        "recipes",
        parse_recipe,
        |r: &crate::craft::RecipeDef| r.id.clone(),
    )?;
    let modifiers = read_all(
        src,
        "modifiers",
        parse_modifier,
        |m: &crate::modifier::Modifier| m.id.clone(),
    )?;
    let leaders = read_all(
        src,
        "leaders",
        parse_leader,
        |l: &crate::leader::LeaderDef| l.id.clone(),
    )?;
    let (mut content, mut report) =
        Content::build_all(&weapons, &schemes, &effects).map_err(LoadError::Build)?;
    report.merge(
        content
            .add_modifiers(&modifiers)
            .map_err(LoadError::Build)?,
    );
    report.merge(content.add_vehicles(&vehicles).map_err(LoadError::Build)?);
    report.merge(content.add_themes(&themes).map_err(LoadError::Build)?);
    report.merge(content.add_maps(&maps).map_err(LoadError::Build)?);
    report.merge(
        content
            .add_crafting(&salvage, &recipes)
            .map_err(LoadError::Build)?,
    );
    report.merge(content.add_leaders(&leaders).map_err(LoadError::Build)?);
    Ok((content, report))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The §7.1 example, verbatim.
    const SPEC_BAZOOKA: &str = r#"
// content/weapons/bazooka.ron
Weapon(
    id: "bazooka",
    name: "Bazooka",
    category: Projectile,
    icon: "weapons/bazooka",
    ammo: Infinite,
    uses_per_turn: 1,
    ends_turn: true,
    charge: Some(Charge(min_power: 0.0, max_power: 1.0, charge_ticks: 60)),
    aim: Angular(min_deg: -90.0, max_deg: 90.0),
    fuse: None,
    launch: Projectile(ProjectileSpec(
        sprite: "proj/rocket",
        mass: 1.0,
        drag: 0.002,
        wind_factor: 1.0,
        gravity_scale: 1.0,
        impact: Detonate,
        trail: Some("smoke"),
    )),
    effects: [
        Explosion(ExplosionSpec(
            damage: 45,
            radius_px: 44,
            falloff: Linear,
            knockback: 1.0,
            terrain_radius_px: 44,
            shake: 0.6,
        )),
    ],
    sounds: (fire: "fire/rocket", impact: "explode/medium"),
    tags: [Standard, WindAffected],
)
"#;

    #[test]
    fn spec_example_parses_and_matches() {
        let w = parse_weapon(SPEC_BAZOOKA).expect("§7.1 example must parse");
        assert_eq!(w, crate::tests::bazooka());
        assert!(crate::validate::validate_weapon(&w).ok);
    }

    #[test]
    fn json_is_camel_case_and_roundtrips() {
        let w = parse_weapon(SPEC_BAZOOKA).expect("parse");
        let json = serde_json::to_string(&w).expect("json");
        assert!(json.contains("\"usesPerTurn\":1"), "{json}");
        assert!(json.contains("\"minDeg\":-90.0"), "{json}");
        assert_eq!(serde_json::from_str::<WeaponDef>(&json).expect("back"), w);
    }

    #[test]
    fn parse_errors_carry_positions() {
        let e = parse_weapon("Weapon(id: 3)").expect_err("bad");
        assert!(e.contains("1:"), "{e}");
    }

    #[test]
    fn shipped_content_loads() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        let (content, report) = load_dir(&root).unwrap_or_else(|e| panic!("{e}"));
        assert!(report.ok, "{report:?}");
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        // §7.3 ballistic + hitscan families (#28) and their fragments.
        for id in [
            "bazooka",
            "homing_missile",
            "mortar",
            "grenade",
            "cluster_bomb",
            "turnip_bomb",
            "thunder_grenade",
            "sticky_bomb",
            "shotgun",
            "handgun",
            "smg",
            "minigun",
            "longbow",
            "railgun",
            "cluster_fragment",
            "turnip_fragment",
        ] {
            assert!(content.weapons.id_of(id).is_some(), "{id} missing");
        }
        assert_ne!(content.hash, 0);
    }

    /// The browser build loads an in-memory copy (#370): same content, same hash.
    #[test]
    fn an_in_memory_copy_loads_with_the_same_hash() {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            for e in std::fs::read_dir(dir).expect("dir").flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(root, &p, out);
                } else {
                    let rel = p.strip_prefix(root).expect("under root");
                    let rel = rel.to_string_lossy().replace('\\', "/");
                    out.push((rel, std::fs::read(&p).expect("read")));
                }
            }
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        let mut files = Vec::new();
        walk(&root, &root, &mut files);
        let mem: MemSource = files
            .iter()
            .map(|(p, b)| (p.as_str(), b.as_slice()))
            .collect();
        let (disk, _) = load_dir(&root).expect("disk");
        let (copy, report) = load_from(&mem).expect("memory");
        assert!(report.ok);
        assert_eq!(copy.hash, disk.hash);
        assert_eq!(
            read_teams_from(&mem).expect("teams"),
            read_teams(&root).expect("teams")
        );
        assert!(mem.list("nope").is_err());
    }
}
