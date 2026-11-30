//! `cargo xtask assets [--out DIR] [--check]`: generate placeholder art and pack atlases.
//!
//! Writes `<DIR>/{sprites,terrain,font}.{png,ron}` (default `assets/generated/`). Output is a pure
//! function of this code, so the directory is gitignored and regenerated on demand. `--check`
//! regenerates in memory and fails if the files on disk are missing or stale.

mod art;
mod canvas;
mod font;
mod pack;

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
        enc.write_header()?.write_image_data(&img.to_rgba8())?;
    }
    Ok(out)
}

fn build() -> Result<Vec<Output>> {
    let (sprites, anims) = art::sprites();
    let sets = [
        ("sprites", sprites, anims),
        ("terrain", art::terrain_tiles(), Default::default()),
        ("font", font::glyphs(), Default::default()),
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
    // falls back to the classic one. Only classic has art so far (#122–#125 add theirs).
    if let Some(style) = flag(args, "--style").filter(|s| *s != "classic") {
        if !tt_render::style::IDS.contains(&style) {
            bail!(
                "assets: unknown style {style} (known: {})",
                tt_render::style::IDS.join(", ")
            );
        }
        println!("assets: no {style} art yet; the game uses the classic atlas for it");
        return Ok(());
    }
    let out: PathBuf =
        flag(args, "--out").map_or_else(|| root.join("assets/generated"), PathBuf::from);
    let check = args.iter().any(|a| a == "--check");
    let outs = build()?;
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
    if !check {
        println!("assets: wrote {}", out.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
