//! `cargo xtask assets [--out DIR] [--style ID] [--check]`: generate placeholder art and pack
//! atlases.
//!
//! Writes `<DIR>/{sprites,terrain,font}.{png,ron}` (default `assets/generated/`). Output is a pure
//! function of this code, so the directory is gitignored and regenerated on demand. `--check`
//! regenerates in memory and fails if the files on disk are missing or stale.
//!
//! `--style flat` (#124) writes `<DIR>/flat/sprites.*`: the same sprites and layout, with each
//! pixel's brightness posterized to three tones (hue and saturation kept), so shading
//! gradients become flat, icon-like bands. `--style vector` (#123) writes
//! `<DIR>/vector/sprites.*`: every sprite with a dark one-pixel outline drawn round its shape
//! inside its own cell, before packing, so nothing bleeds into a neighbour. `--style pixel8`
//! (#122) writes `<DIR>/pixel8/sprites.*`: every sprite in 2×2 blocks of one colour with
//! hard alpha, for chunky pixel art. Other styles use the classic atlas.

mod art;
mod canvas;
mod font;
mod icons;
mod pack;
pub mod stamp;

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use tt_proto::atlas::Atlas;

/// One packed atlas, encoded.
struct Output {
    stem: &'static str,
    png: Vec<u8>,
    ron: String,
    atlas: Atlas,
}

fn encode_png(img: &canvas::Canvas) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, img.w, img.h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        // The browser build embeds every atlas (#374): spend the time to keep them small.
        enc.set_compression(png::Compression::High);
        enc.write_header()?.write_image_data(&img.to_rgba8())?;
    }
    Ok(out)
}

/// Three flat tones per hue (#124): HSV value snapped to the nearest of these.
const FLAT_TONES: [f32; 3] = [0.38, 0.68, 0.96];

/// One pixel of the flat style: brightness posterized, hue and saturation kept.
fn flatten(c: canvas::Rgba) -> canvas::Rgba {
    let v = c[0].max(c[1]).max(c[2]);
    if c[3] <= 0.0 || v <= 0.0 {
        return c;
    }
    let q = FLAT_TONES
        .iter()
        .copied()
        .min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs()))
        .unwrap_or(v);
    let k = q / v;
    [c[0] * k, c[1] * k, c[2] * k, c[3]]
}

/// The vector style's outline colour: a near-black ink.
const VECTOR_INK: canvas::Rgba = [0.07, 0.07, 0.09, 1.0];

/// The vector style's sprite atlas: every sprite outlined in its own cell, then packed (#123).
/// Texels per world px of the flat and vector sprites: their clean shapes stay sharp at 2,
/// and the browser build carries every style's atlas.
const CLEAN_SCALE: u32 = 2;

fn build_vector() -> Result<Vec<Output>> {
    let (mut sprites, anims) = art::sprites_at(CLEAN_SCALE, art::Mole::Rig);
    for it in &mut sprites {
        // Tinted sprites (team colour, particles) are tinted by multiplication, so a dark ink
        // stays dark under any tint.
        it.img.outline(VECTOR_INK);
    }
    let (img, atlas) = pack::pack("sprites.png", &sprites, anims)?;
    let ron = ron::ser::to_string_pretty(&atlas, ron::ser::PrettyConfig::default())?;
    Ok(vec![Output {
        stem: "sprites",
        png: encode_png(&img)?,
        ron: ron + "\n",
        atlas,
    }])
}

/// The 8-bit style's sprite atlas: every sprite pixelated in its own cell, then packed (#122).
fn build_pixel8() -> Result<Vec<Output>> {
    // Drawn at one texel per world px, then blocked: 8-bit art has no use for more.
    let (mut sprites, anims) = art::sprites_at(1, art::Mole::Frames);
    for it in &mut sprites {
        it.img.pixelate(2);
    }
    let (img, atlas) = pack::pack("sprites.png", &sprites, anims)?;
    let ron = ron::ser::to_string_pretty(&atlas, ron::ser::PrettyConfig::default())?;
    Ok(vec![Output {
        stem: "sprites",
        png: encode_png(&img)?,
        ron: ron + "\n",
        atlas,
    }])
}

/// The flat style's sprite atlas: classic's, flattened (same regions).
fn build_flat() -> Result<Vec<Output>> {
    let (sprites, anims) = art::sprites_at(CLEAN_SCALE, art::Mole::Rig);
    let (mut img, atlas) = pack::pack("sprites.png", &sprites, anims)?;
    img.map_px(flatten);
    let ron = ron::ser::to_string_pretty(&atlas, ron::ser::PrettyConfig::default())?;
    Ok(vec![Output {
        stem: "sprites",
        png: encode_png(&img)?,
        ron: ron + "\n",
        atlas,
    }])
}

fn build() -> Result<Vec<Output>> {
    let (sprites, anims) = art::sprites();
    let sets = [
        ("sprites", sprites, anims),
        ("terrain", art::terrain_tiles(), Default::default()),
        ("font", font::glyphs(), Default::default()),
        ("splash", art::splash(), Default::default()),
    ];
    let mut outs = Vec::new();
    for (stem, items, anims) in sets {
        let (img, atlas) = pack::pack(&format!("{stem}.png"), &items, anims)?;
        let ron = ron::ser::to_string_pretty(&atlas, ron::ser::PrettyConfig::default())?;
        outs.push(Output {
            stem,
            png: encode_png(&img)?,
            ron: ron + "\n",
            atlas,
        });
    }
    Ok(outs)
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

pub fn run(root: &Path, args: &[String]) -> Result<()> {
    crate::strict_args("assets", args, &["--out", "--style"], &["--check"])?;
    // Graphics styles (§10.5): each may have its own atlas in assets/generated/<style>/, and
    // falls back to the classic one. Flat has its own (#124); the rest follow in #122/#123.
    let style = flag(args, "--style").filter(|s| *s != "classic");
    if let Some(style) = style {
        if !tt_render::style::IDS.contains(&style) {
            bail!(
                "assets: unknown style {style} (known: {})",
                tt_render::style::IDS.join(", ")
            );
        }
        if !matches!(style, "flat" | "vector" | "pixel8") {
            println!("assets: no {style} art yet; the game uses the classic atlas for it");
            return Ok(());
        }
    }
    let generated =
        flag(args, "--out").map_or_else(|| root.join("assets/generated"), PathBuf::from);
    let out: PathBuf = match style {
        Some(s) => generated.join(s),
        None => generated,
    };
    let check = args.iter().any(|a| a == "--check");
    let outs = match style {
        Some("flat") => build_flat()?,
        Some("vector") => build_vector()?,
        Some("pixel8") => build_pixel8()?,
        _ => build()?,
    };
    for o in &outs {
        let files = [
            (out.join(format!("{}.png", o.stem)), o.png.as_slice()),
            (out.join(format!("{}.ron", o.stem)), o.ron.as_bytes()),
        ];
        for (path, bytes) in files {
            if check {
                let disk = std::fs::read(&path).unwrap_or_default();
                if disk != bytes {
                    bail!(
                        "{} is missing or stale: run `cargo xtask assets`",
                        path.display()
                    );
                }
            } else {
                std::fs::create_dir_all(&out).with_context(|| out.display().to_string())?;
                std::fs::write(&path, bytes).with_context(|| path.display().to_string())?;
            }
        }
        println!(
            "assets: {:<8} {}×{}  {} regions, {} animations{}",
            o.stem,
            o.atlas.width,
            o.atlas.height,
            o.atlas.regions.len(),
            o.atlas.animations.len(),
            if check { "  (up to date)" } else { "" }
        );
    }
    // The generator's fingerprint (#570): the game rebuilds atlases whose stamp differs.
    let stamp_path = out.join(stamp::STAMP_FILE);
    let stamp = stamp::art_hash(root) + "\n";
    if check {
        if std::fs::read_to_string(&stamp_path).unwrap_or_default() != stamp {
            bail!(
                "{} is stale: run `cargo xtask assets`",
                stamp_path.display()
            );
        }
    } else {
        std::fs::write(&stamp_path, &stamp).with_context(|| stamp_path.display().to_string())?;
    }
    if style.is_none() {
        // The HUD font's metrics are source, so text layout stays a pure function (#410).
        let path = root.join(METRICS);
        let src = font::metrics_source();
        if check {
            if std::fs::read_to_string(&path).unwrap_or_default() != src {
                bail!("{} is stale: run `cargo xtask assets`", path.display());
            }
        } else {
            std::fs::write(&path, src).with_context(|| path.display().to_string())?;
        }
    }
    if !check {
        println!("assets: wrote {}", out.display());
    }
    Ok(())
}

/// Where the font metrics go, from the repo root.
const METRICS: &str = "crates/tt-render/src/font_metrics.rs";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_font_metrics_are_current() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let disk = std::fs::read_to_string(root.join(METRICS)).unwrap_or_default();
        assert!(
            disk == font::metrics_source(),
            "{METRICS} is stale: run `cargo xtask assets`"
        );
    }

    #[test]
    fn output_is_deterministic_and_roundtrips() {
        let (a, b) = (build().unwrap(), build().unwrap());
        for (x, y) in a.iter().zip(&b) {
            assert!(x.png == y.png, "{} png differs between runs", x.stem);
            assert_eq!(x.ron, y.ron);
            let back: Atlas = ron::from_str(&x.ron).unwrap();
            assert_eq!(back, x.atlas);
        }
    }

    #[test]
    fn flat_sprites_keep_the_layout_and_use_three_tones_per_hue() {
        let classic = build().unwrap();
        let flat = build_flat().unwrap();
        let (c, f) = (&classic[0], &flat[0]);
        assert_eq!((c.stem, f.stem), ("sprites", "sprites"));
        // A drop-in atlas: the same regions at the same world sizes, if fewer texels.
        assert!(c.atlas.regions.keys().eq(f.atlas.regions.keys()));
        for (name, r) in &c.atlas.regions {
            let q = &f.atlas.regions[name];
            let world = |r: &tt_proto::atlas::AtlasRegion| r.w as f32 / r.scale as f32;
            assert!((world(r) - world(q)).abs() <= 1.0, "{name}");
        }
        // Every opaque pixel's brightness is one of the tones.
        for p in [
            [0.9, 0.5, 0.1, 1.0],
            [0.2, 0.2, 0.25, 1.0],
            [0.6, 0.7, 0.65, 0.5],
        ] {
            let q = flatten(p);
            let v = q[0].max(q[1]).max(q[2]);
            assert!(FLAT_TONES.iter().any(|t| (t - v).abs() < 1e-5), "{q:?}");
            assert_eq!(q[3], p[3], "alpha kept");
            // Hue kept: channel ratios unchanged.
            assert!((q[0] * p[1] - q[1] * p[0]).abs() < 1e-5);
        }
        assert_eq!(flatten([0.0, 0.0, 0.0, 0.0]), [0.0, 0.0, 0.0, 0.0]);
        assert!(build_flat().unwrap()[0].png == f.png, "deterministic");
    }

    #[test]
    fn worms_have_expressive_poses() {
        // #331: the 8-bit style's renderer picks these by name.
        let (items, anims) = art::sprites_at(1, art::Mole::Frames);
        let mut want: Vec<String> = (0..5).map(|i| format!("worm/aim/{i}")).collect();
        want.extend((0..4).map(|i| format!("worm/die/{i}")));
        want.extend((0..4).map(|i| format!("worm/drown/{i}")));
        for n in ["recoil", "hurt", "land", "rope", "jetpack", "parachute"] {
            want.push(format!("worm/{n}"));
        }
        for n in &want {
            assert!(items.iter().any(|i| &i.name == n), "{n}");
        }
        assert!(!anims["worm/die"].looping);
        assert_eq!(anims["worm/die"].frames.len(), 4);
        assert!(anims["worm/drown"].looping);
    }

    #[test]
    fn crates_have_a_canopy_and_explosions_a_flipbook() {
        // #72.
        let (items, anims) = art::sprites();
        let canopy = items
            .iter()
            .find(|i| i.name == "crate/parachute")
            .expect("canopy");
        let k = canopy.img.scale() as i32;
        assert_eq!(
            canopy.pivot,
            [20 * k, 35 * k],
            "hangs from the bottom centre"
        );
        // Three warm fireballs and a neutral burst to tint (#512), 20 frames each.
        // Three looping flames (#551), 12 frames each.
        for name in ["fx/flame", "fx/flame1", "fx/flame2"] {
            let flame = &anims[name];
            assert_eq!(flame.frames.len(), 12, "{name}");
            assert!(flame.looping);
        }
        for name in ["fx/blast", "fx/blast1", "fx/blast2", "fx/burst"] {
            let blast = &anims[name];
            assert_eq!(blast.frames.len(), 20, "{name}");
            assert!(!blast.looping);
            for f in &blast.frames {
                assert!(items.iter().any(|i| &i.name == f), "{f}");
            }
        }
        // The classic mole is a rig (#442): every part the scene's rig names, and the
        // resting frame the weapon icons and art checks use.
        for n in [
            "mole/body",
            "mole/tail",
            "mole/foot",
            "mole/paw",
            "mole/mouth",
            "mole/eyes/open",
            "mole/eyes/blink",
            "mole/eyes/squint",
            "mole/eyes/cross",
            "fx/glow",
            "fx/ring",
            "fx/streak",
            "fx/iceblock",
            "fx/clod/0",
            "fx/clod/1",
            "fx/clod/2",
            "mole/eyes/white",
            "mole/pupils",
            "mole/bandage",
            "mole/radio",
            "worm/idle/0",
        ] {
            assert!(items.iter().any(|i| i.name == n), "{n}");
        }
        let (frames, anims) = art::sprites_at(1, art::Mole::Frames);
        assert_eq!(anims["worm/walk"].frames.len(), 8, "#409");
        for n in ["worm/breathe/0", "worm/breathe/5", "worm/blink"] {
            assert!(frames.iter().any(|i| i.name == n), "{n}");
        }
    }

    #[test]
    fn pixel8_sprites_are_two_by_two_blocks_with_hard_alpha() {
        let mut c = canvas::Canvas::new(4, 2);
        c.map_px(|_| [0.0, 0.0, 0.0, 0.0]);
        c.set(0, 0, [1.0, 0.0, 0.0, 1.0]);
        c.set(1, 0, [0.0, 0.0, 1.0, 1.0]);
        c.set(2, 0, [1.0, 1.0, 1.0, 0.8]);
        c.pixelate(2);
        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            assert_eq!(
                c.get(x, y),
                [0.5, 0.0, 0.5, 1.0],
                "half opaque: kept, averaged"
            );
        }
        assert_eq!(c.get(3, 1)[3], 0.0, "a quarter opaque: dropped");
        let p = build_pixel8().unwrap();
        assert!(build_pixel8().unwrap()[0].png == p[0].png, "deterministic");
    }

    #[test]
    fn vector_sprites_are_outlined_in_their_own_cells() {
        let mut c = canvas::Canvas::new(5, 5);
        c.map_px(|_| [0.0, 0.0, 0.0, 0.0]);
        c.set(2, 2, [1.0, 0.5, 0.2, 1.0]);
        c.outline(VECTOR_INK);
        assert_eq!(c.get(2, 2), [1.0, 0.5, 0.2, 1.0], "the shape is kept");
        assert_eq!(c.get(1, 1), VECTOR_INK, "a ring round it");
        assert_eq!(c.get(3, 2), VECTOR_INK);
        assert_eq!(c.get(0, 0)[3], 0.0, "nothing further out");
        let v = build_vector().unwrap();
        assert_eq!(v[0].stem, "sprites");
        assert!(build_vector().unwrap()[0].png == v[0].png, "deterministic");
    }

    #[test]
    fn terrain_covers_every_theme() {
        let outs = build().unwrap();
        let terrain = &outs.iter().find(|o| o.stem == "terrain").unwrap().atlas;
        for id in art::theme_ids() {
            for kind in ["fill", "crust"] {
                let r = &terrain.regions[&format!("{id}/{kind}")];
                assert!(r.tile && r.w == art::TILE && r.h == art::TILE);
            }
        }
    }
}
