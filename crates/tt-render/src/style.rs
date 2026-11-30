//! Graphics styles (§10.5, #121): how the game looks, chosen by the player and switchable at
//! any time. Presentation only: the sim, replays, netcode and content hash never see it.
//!
//! The renderer is one renderer. The style reaches every pass as the `g.style` uniform
//! (`x` = [`GraphicsStyle::index`], `yzw` = the mono tint in linear light), so a pass can
//! branch on it, or pick a pipeline variant cached per style. `classic` is today's look and
//! the only one drawn so far; the others fall back to it until their issues land (#122
//! 8-bit, #123 vector, #124 flat, #125 mono). Each style may have its own sprite atlas in
//! `assets/generated/<id>/`, falling back to the classic one ([`GraphicsStyle::atlas_dirs`]).

/// A graphics style.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum GraphicsStyle {
    /// Procedural crust-and-fill terrain, painted sprites, HDR lighting and bloom.
    #[default]
    Classic,
    /// 8-bit: low resolution, a fixed palette, ordered dithering (#122).
    Pixel8,
    /// Crisp strokes and gradient fills (#123).
    Vector,
    /// Solid two-tone colours, no lighting (#124).
    Flat,
    /// One hue, by luminance (#125), tinted with this colour (sRGB `0..=1`).
    Mono {
        /// The tint.
        tint: [f32; 3],
    },
}

/// The default mono tint: a warm sepia.
pub const SEPIA: [f32; 3] = [0.85, 0.70, 0.55];

/// Every style id, in cycle order.
pub const IDS: [&str; 5] = ["classic", "pixel8", "vector", "flat", "mono"];

impl GraphicsStyle {
    /// The style called `id` (`settings.ron` `graphics.style`), with `tint` for mono.
    pub fn from_id(id: &str, tint: [f32; 3]) -> Option<GraphicsStyle> {
        Some(match id {
            "classic" => GraphicsStyle::Classic,
            "pixel8" => GraphicsStyle::Pixel8,
            "vector" => GraphicsStyle::Vector,
            "flat" => GraphicsStyle::Flat,
            "mono" => GraphicsStyle::Mono { tint },
            _ => return None,
        })
    }

    /// Its id.
    pub fn id(self) -> &'static str {
        IDS[self.index() as usize]
    }

    /// Its index (the uniform's `x`).
    pub fn index(self) -> u32 {
        match self {
            GraphicsStyle::Classic => 0,
            GraphicsStyle::Pixel8 => 1,
            GraphicsStyle::Vector => 2,
            GraphicsStyle::Flat => 3,
            GraphicsStyle::Mono { .. } => 4,
        }
    }

    /// The next style (a debug cycle key), keeping `tint` for mono.
    pub fn next(self, tint: [f32; 3]) -> GraphicsStyle {
        let i = (self.index() as usize + 1) % IDS.len();
        GraphicsStyle::from_id(IDS[i], tint).unwrap_or_default()
    }

    /// The `g.style` uniform: index, then the tint in linear light.
    pub fn uniform(self) -> [f32; 4] {
        let lin = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let t = match self {
            GraphicsStyle::Mono { tint } => tint,
            _ => SEPIA,
        };
        [self.index() as f32, lin(t[0]), lin(t[1]), lin(t[2])]
    }

    /// Where its sprite atlas may be, under an `assets/generated` directory: its own
    /// subdirectory first, then the classic atlas.
    pub fn atlas_dirs(self, generated: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        if self != GraphicsStyle::Classic {
            out.push(generated.join(self.id()));
        }
        out.push(generated.to_path_buf());
        out
    }
}

/// `#rrggbb` → sRGB `0..=1`.
pub fn parse_hex(s: &str) -> Option<[f32; 3]> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some([
        ((v >> 16) & 255) as f32 / 255.0,
        ((v >> 8) & 255) as f32 / 255.0,
        (v & 255) as f32 / 255.0,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_cycle_and_fall_back_to_classic_art() {
        for id in IDS {
            let s = GraphicsStyle::from_id(id, SEPIA).expect(id);
            assert_eq!(s.id(), id);
        }
        assert_eq!(GraphicsStyle::from_id("nope", SEPIA), None);
        let mut s = GraphicsStyle::Classic;
        let mut seen = Vec::new();
        for _ in 0..5 {
            seen.push(s.id());
            s = s.next(SEPIA);
        }
        assert_eq!(seen, IDS);
        assert_eq!(s, GraphicsStyle::Classic, "the cycle wraps");
        let g = std::path::Path::new("assets/generated");
        assert_eq!(GraphicsStyle::Classic.atlas_dirs(g), [g.to_path_buf()]);
        assert_eq!(
            GraphicsStyle::Flat.atlas_dirs(g),
            [g.join("flat"), g.to_path_buf()]
        );
        assert_eq!(GraphicsStyle::Flat.uniform()[0], 3.0);
        assert_eq!(parse_hex("#ff8000"), Some([1.0, 128.0 / 255.0, 0.0]));
    }
}
