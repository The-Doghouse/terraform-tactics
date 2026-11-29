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
    read_all(root, "weapons", parse_weapon, |w: &WeaponDef| w.id.clone())
}

/// Parse one environmental event from RON text.
pub fn parse_effect(src: &str) -> Result<crate::env::EnvEventDef, String> {
    ron::from_str(src).map_err(|e| e.to_string())
}

/// Read and parse `<root>/effects/*.ron` in file-name order (missing directory = none).
pub fn read_effects(root: &Path) -> Result<Vec<crate::env::EnvEventDef>, LoadError> {
    read_all(
        root,
        "effects",
        parse_effect,
        |e: &crate::env::EnvEventDef| e.id.clone(),
    )
}

/// Parse one vehicle file.
pub fn parse_vehicle(src: &str) -> Result<crate::vehicle::VehicleDef, String> {
    ron::from_str(src).map_err(|e| e.to_string())
}

/// Read and parse `<root>/vehicles/*.ron` in file-name order (missing directory = none).
pub fn read_vehicles(root: &Path) -> Result<Vec<crate::vehicle::VehicleDef>, LoadError> {
    read_all(
        root,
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
    read_all(root, "themes", parse_theme, |t: &crate::theme::Theme| {
        t.id.clone()
    })
}

/// Read and parse `<root>/schemes/*.ron` in file-name order (missing directory = none).
pub fn read_schemes(root: &Path) -> Result<Vec<Scheme>, LoadError> {
    read_all(root, "schemes", parse_scheme, |s: &Scheme| s.id.clone())
}

fn read_all<T>(
    root: &Path,
    sub: &str,
    parse: fn(&str) -> Result<T, String>,
    id_of: fn(&T) -> String,
) -> Result<Vec<T>, LoadError> {
    let dir = root.join(sub);
    let io = |path: &Path| {
        let path = path.to_path_buf();
        move |source| LoadError::Io { path, source }
    };
    let mut files: Vec<PathBuf> = match std::fs::read_dir(&dir) {
        Ok(rd) => rd
            .map(|e| e.map(|e| e.path()))
            .collect::<Result<_, _>>()
            .map_err(io(&dir))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(io(&dir)(e)),
    };
    files.retain(|p| p.extension().is_some_and(|x| x == "ron"));
    files.sort();
    let mut out = Vec::with_capacity(files.len());
    for path in files {
        let src = std::fs::read_to_string(&path).map_err(io(&path))?;
        let w = parse(&src).map_err(|message| LoadError::Parse {
            path: path.clone(),
            message,
        })?;
        let id = id_of(&w);
        if path.file_stem().and_then(|s| s.to_str()) != Some(id.as_str()) {
            return Err(LoadError::Name { path, id });
        }
        out.push(w);
    }
    Ok(out)
}

/// Load, validate, resolve and hash a content directory (e.g. the repo's `content/`).
pub fn load_dir(root: &Path) -> Result<(Content, Report), LoadError> {
    let weapons = read_weapons(root)?;
    let schemes = read_schemes(root)?;
    let effects = read_effects(root)?;
    let themes = read_themes(root)?;
    let vehicles = read_vehicles(root)?;
    let (mut content, mut report) =
        Content::build_all(&weapons, &schemes, &effects).map_err(LoadError::Build)?;
    report.merge(content.add_vehicles(&vehicles).map_err(LoadError::Build)?);
    report.merge(content.add_themes(&themes).map_err(LoadError::Build)?);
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
            "banana_bomb",
            "holy_hand_grenade",
            "sticky_bomb",
            "shotgun",
            "handgun",
            "uzi",
            "minigun",
            "longbow",
            "railgun",
            "cluster_fragment",
            "banana_fragment",
        ] {
            assert!(content.weapons.id_of(id).is_some(), "{id} missing");
        }
        assert_ne!(content.hash, 0);
    }
}
