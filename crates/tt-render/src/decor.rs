//! Surface decoration (#577): plants, stones and bits that live on the terrain.
//!
//! Presentation only. [`Decor::scan`] walks the terrain once (when it's attached or
//! replaced) for floors open above and cave ceilings open below, and places pieces from the
//! theme's set by the surface's material. Every choice is a hash of the spot and the seed,
//! never the sim's RNG, so a map always gets the same dressing. Craters take away what loses
//! its footing ([`Decor::carve`]) and blasts scorch what's near ([`Decor::scorch`]). Plants
//! sway with the wind; stones don't. They draw on the Back layer: over the ground, behind
//! moles, so they never hide one.

use glam::Vec2;
use tt_proto::MaterialId;
use tt_terrain::{materials as m, Terrain};

/// Columns between candidate spots on a floor, px.
const FLOOR_STEP: i32 = 5;
/// Columns between candidate spots on a ceiling, px.
const CEILING_STEP: i32 = 9;
/// Air needed above a floor (or below a ceiling) for a piece, px.
const HEADROOM: i32 = 14;
/// At most this many pieces on a map.
pub const MAX_DECOR: usize = 6000;

/// One piece of decoration.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    /// Where it stands (the floor pixel's top edge) or hangs (the ceiling's bottom edge).
    pub root: Vec2,
    /// Its sprite (`decor/<name>` or `decor/hang/<name>`).
    pub sprite: &'static str,
    /// Hangs from a ceiling.
    pub hangs: bool,
    /// Sways in the wind (plants).
    pub sways: bool,
    /// Drawn mirrored.
    pub flip: bool,
    /// Size multiplier.
    pub scale: f32,
    /// Sway phase, radians.
    pub phase: f32,
    /// Tilt to sit along the slope, radians.
    pub tilt: f32,
    /// Scorched by a blast: dark, still.
    pub burnt: bool,
}

/// The dressing of one terrain.
#[derive(Clone, Debug, Default)]
pub struct Decor {
    /// The pieces, in scan order.
    pub pieces: Vec<Piece>,
    /// Rebuild at the next [`Decor::refresh`] (the terrain or theme changed).
    pub dirty: bool,
    /// The theme the pieces were picked for.
    pub theme: String,
}

/// What can grow on a surface: `(sprite, weight, sways)`.
type Set = &'static [(&'static str, u32, bool)];

/// The pieces for a floor of material `mat` in theme `theme`.
fn floor_set(theme: &str, mat: MaterialId, cave: bool) -> Set {
    let soil = mat == m::SOIL || mat == m::SAND;
    let rock = mat == m::ROCK || mat == m::CONCRETE || mat == m::STRATA || mat == m::ORE;
    let snow = mat == m::SNOW || mat == m::ICE;
    match theme {
        _ if snow => &[
            ("decor/drift", 5, false),
            ("decor/twig", 2, false),
            ("decor/bush_frost", 2, true),
        ],
        "desert" if soil => &[
            ("decor/cactus", 3, false),
            ("decor/dry_grass", 4, true),
            ("decor/pebbles_sand", 4, false),
            ("decor/bones", 1, false),
            ("decor/bush_dry", 2, true),
            ("decor/sandbags", 1, false),
            ("decor/casing", 1, false),
        ],
        "arctic" => &[
            ("decor/pebbles", 3, false),
            ("decor/twig", 2, false),
            ("decor/bush_frost", 3, true),
            ("decor/stakes", 1, false),
        ],
        "volcanic" => &[
            ("decor/ember_rock", 3, false),
            ("decor/pebbles_dark", 4, false),
            ("decor/dry_grass", 2, true),
            ("decor/bones", 1, false),
        ],
        "urban" if rock => &[
            ("decor/junk", 3, false),
            ("decor/weeds", 3, true),
            ("decor/pebbles", 2, false),
            ("decor/casing", 1, false),
            ("decor/sandbags", 1, false),
        ],
        "urban" => &[
            ("decor/weeds", 4, true),
            ("decor/junk", 2, false),
            ("decor/bush2", 2, true),
            ("decor/pebbles", 2, false),
            ("decor/sandbags", 1, false),
            ("decor/stakes", 1, false),
            ("decor/helmet", 1, false),
        ],
        "alien" => &[
            ("decor/crystals", 3, false),
            ("decor/bush_alien", 3, true),
            ("decor/mushroom_glow", 2, false),
            ("decor/pebbles_dark", 2, false),
        ],
        "underwater" => &[
            ("decor/coral", 3, true),
            ("decor/seaweed", 4, true),
            ("decor/pebbles_sand", 3, false),
        ],
        _ if cave && soil => &[
            ("decor/mushroom", 2, false),
            ("decor/mushroom_brown", 3, false),
            ("decor/pebbles", 3, false),
            ("decor/fern", 1, true),
        ],
        _ if rock => &[
            ("decor/rock_moss", 2, false),
            ("decor/pebbles", 4, false),
            ("decor/rock", 2, false),
        ],
        "jungle" => &[
            ("decor/bigleaf", 4, true),
            ("decor/fern", 4, true),
            ("decor/bush", 2, true),
            ("decor/flower_red", 2, true),
            ("decor/mushroom", 1, false),
        ],
        // A field that has seen fighting (#673): scrub and a few wildflowers, wire,
        // sandbags and a lost helmet.
        _ if soil => &[
            ("decor/bush", 3, true),
            ("decor/bush2", 3, true),
            ("decor/flower_white", 1, true),
            ("decor/flower_yellow", 1, true),
            ("decor/fern", 2, true),
            ("decor/reeds", 2, true),
            ("decor/pebbles", 2, false),
            ("decor/rock_moss", 2, false),
            ("decor/stakes", 1, false),
            ("decor/sandbags", 1, false),
            ("decor/helmet", 1, false),
        ],
        _ => &[],
    }
}

/// What hangs from a ceiling of material `mat` in theme `theme`.
fn ceiling_set(theme: &str, mat: MaterialId) -> Set {
    if mat == m::GIRDER || mat == m::BEDROCK {
        return &[];
    }
    match theme {
        "arctic" => &[("decor/hang/icicles", 1, false)],
        "jungle" | "alien" => &[("decor/hang/vine", 3, true), ("decor/hang/roots", 1, true)],
        "urban" => &[("decor/hang/cable", 1, true), ("decor/hang/roots", 1, true)],
        "volcanic" | "underwater" => &[],
        _ => &[("decor/hang/roots", 3, true), ("decor/hang/vine", 1, true)],
    }
}

/// A well-mixed 32-bit hash of a spot and the seed.
fn hash(x: i32, y: i32, seed: u32, salt: u32) -> u32 {
    let mut h = (x as u32)
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add((y as u32).wrapping_mul(0x85EB_CA77))
        .wrapping_add(seed.wrapping_mul(0xC2B2_AE3D))
        .wrapping_add(salt.wrapping_mul(0x27D4_EB2F));
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^ (h >> 15)
}

/// `[0, 1)` from a hash.
fn unit(h: u32) -> f32 {
    (h >> 8) as f32 / (1u32 << 24) as f32
}

fn pick(set: Set, h: u32) -> Option<(&'static str, bool)> {
    let total: u32 = set.iter().map(|(_, w, _)| w).sum();
    if total == 0 {
        return None;
    }
    let mut r = h % total;
    for (s, w, sways) in set {
        if r < *w {
            return Some((s, *sways));
        }
        r -= w;
    }
    None
}

/// Decorative ground: solid, destructible, not a liquid (craters carve it, so it's real).
fn ground(t: &Terrain, x: i32, y: i32) -> Option<MaterialId> {
    let mat = t.material_at(x, y);
    (t.solid_at(x, y) && mat != m::LAVA && mat != m::WATER && mat != m::BEDROCK).then_some(mat)
}

fn air(t: &Terrain, x: i32, y: i32) -> bool {
    !t.solid_at(x, y) && t.material_at(x, y) == m::AIR
}

/// The floor's height under column `x` near `y` (the first solid pixel at or below
/// `y - 3`, within 6 px), for the slope.
fn floor_near(t: &Terrain, x: i32, y: i32) -> Option<i32> {
    (y - 3..=y + 6).find(|&yy| t.solid_at(x, yy) && air(t, x, yy - 1))
}

impl Decor {
    /// Mark for a rebuild with theme `theme` (at the next [`Decor::refresh`]).
    pub fn set_theme(&mut self, theme: &str) {
        if self.theme != theme {
            self.theme = theme.to_string();
            self.dirty = true;
        }
    }

    /// Rebuild from `terrain` if marked dirty.
    pub fn refresh(&mut self, terrain: &Terrain) {
        if self.dirty {
            self.dirty = false;
            self.pieces = Self::scan(terrain, &self.theme);
        }
    }

    /// Dress `terrain` for `theme`.
    pub fn scan(t: &Terrain, theme: &str) -> Vec<Piece> {
        let (w, h) = (t.width() as i32, t.height() as i32);
        let sea = tt_render_sea(t);
        let seed = (w as u32).wrapping_mul(31) ^ (h as u32).wrapping_mul(17) ^ theme.len() as u32;
        let mut out = Vec::new();
        let mut x = 2;
        while x < w - 2 && out.len() < MAX_DECOR {
            // Jitter the column so the spacing doesn't read as a grid.
            let cx = x + (hash(x, 0, seed, 1) % FLOOR_STEP as u32) as i32;
            let mut open = 0; // air run above, px
            let mut sky = true; // nothing solid above yet
            for y in 0..h {
                if air(t, cx, y) {
                    open += 1;
                    continue;
                }
                let Some(mat) = ground(t, cx, y) else {
                    open = 0;
                    if t.solid_at(cx, y) {
                        sky = false;
                    }
                    continue;
                };
                // A floor with headroom, above the sea.
                if open >= HEADROOM && (y as f32) < sea - 2.0 {
                    let hh = hash(cx, y, seed, 2);
                    let density = if sky { 0.62 } else { 0.42 };
                    if unit(hh) < density {
                        let left = floor_near(t, cx - 3, y);
                        let right = floor_near(t, cx + 3, y);
                        if let (Some(l), Some(r)) = (left, right) {
                            let slope = (r - l) as f32 / 6.0;
                            if slope.abs() < 1.1 {
                                if let Some((sprite, sways)) =
                                    pick(floor_set(theme, mat, !sky), hash(cx, y, seed, 3))
                                {
                                    out.push(Piece {
                                        root: Vec2::new(cx as f32 + 0.5, y as f32 + 0.6),
                                        sprite,
                                        hangs: false,
                                        sways,
                                        flip: hash(cx, y, seed, 4) & 1 == 1,
                                        scale: 0.8 + 0.4 * unit(hash(cx, y, seed, 5)),
                                        phase: unit(hash(cx, y, seed, 6)) * std::f32::consts::TAU,
                                        tilt: slope.atan() * 0.8,
                                        burnt: false,
                                    });
                                }
                            }
                        }
                    }
                }
                // A ceiling: solid here with a long drop of air under it.
                if cx % CEILING_STEP < FLOOR_STEP
                    && (1..=HEADROOM + 6).all(|d| air(t, cx, y + d))
                    && !sky
                    && ((y + HEADROOM) as f32) < sea
                {
                    let hh = hash(cx, y, seed, 7);
                    if unit(hh) < 0.35 {
                        if let Some((sprite, sways)) =
                            pick(ceiling_set(theme, mat), hash(cx, y, seed, 8))
                        {
                            out.push(Piece {
                                root: Vec2::new(cx as f32 + 0.5, y as f32 + 1.0),
                                sprite,
                                hangs: true,
                                sways,
                                flip: hash(cx, y, seed, 9) & 1 == 1,
                                scale: 0.8 + 0.5 * unit(hash(cx, y, seed, 10)),
                                phase: unit(hash(cx, y, seed, 11)) * std::f32::consts::TAU,
                                tilt: 0.0,
                                burnt: false,
                            });
                        }
                    }
                }
                sky = false;
                open = 0;
            }
            x += FLOOR_STEP;
        }
        out
    }

    /// A crater of `radius` px at `center` was carved: drop what lost its footing near it.
    pub fn carve(&mut self, t: &Terrain, center: Vec2, radius: f32) {
        let reach = radius + 14.0;
        self.pieces.retain(|p| {
            if p.root.distance(center) > reach {
                return true;
            }
            let (x, y) = (p.root.x.floor() as i32, p.root.y.floor() as i32);
            if p.hangs {
                t.solid_at(x, y - 1) && air(t, x, y + 1)
            } else {
                t.solid_at(x, y) && air(t, x, y - 2)
            }
        });
    }

    /// A blast of `radius` px at `center`: what it reaches is scorched.
    pub fn scorch(&mut self, center: Vec2, radius: f32) {
        let reach = radius * 1.4 + 6.0;
        for p in &mut self.pieces {
            if !p.burnt && p.root.distance(center) < reach {
                p.burnt = true;
            }
        }
    }
}

/// The sea's surface, px (presentation only).
fn tt_render_sea(t: &Terrain) -> f32 {
    crate::scene::to_f32(t.water_level)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_terrain::MaterialTable;

    fn field() -> Terrain {
        let mut t = Terrain::new(512, 256, &MaterialTable::standard());
        for x in 0..512 {
            for y in 160..256 {
                t.set(x, y, m::SOIL);
            }
            // A cave roof over the right half.
            if x > 300 {
                for y in 80..100 {
                    t.set(x, y, m::ROCK);
                }
            }
        }
        t.water_level = tt_proto::Fx::from_int(250);
        t.finish_tick();
        t
    }

    #[test]
    fn a_field_is_dressed_the_same_every_time() {
        let t = field();
        let a = Decor::scan(&t, "grassland");
        let b = Decor::scan(&t, "grassland");
        assert_eq!(a, b);
        let floors = a.iter().filter(|p| !p.hangs).count();
        assert!(floors > 40, "{floors} pieces on 512 px of meadow");
        assert!(a.iter().any(|p| p.hangs), "roots under the cave roof");
        // Every floor piece stands on the ground, every hanging one under the roof.
        for p in &a {
            let (x, y) = (p.root.x as i32, p.root.y as i32);
            if p.hangs {
                assert!(t.solid_at(x, y - 1) && !t.solid_at(x, y + 1), "{p:?}");
            } else {
                assert!(t.solid_at(x, y) && !t.solid_at(x, y - 1), "{p:?}");
            }
        }
    }

    #[test]
    fn themes_pick_their_own_pieces() {
        let t = field();
        let desert = Decor::scan(&t, "desert");
        assert!(desert.iter().any(|p| p.sprite == "decor/cactus"));
        assert!(!desert.iter().any(|p| p.sprite.starts_with("decor/flower")));
        let arctic = Decor::scan(&t, "arctic");
        assert!(arctic.iter().any(|p| p.sprite == "decor/hang/icicles"));
    }

    #[test]
    fn a_crater_takes_what_it_undercut_and_scorches_round_it() {
        let mut t = field();
        let mut d = Decor {
            pieces: Decor::scan(&t, "grassland"),
            ..Default::default()
        };
        let before = d.pieces.len();
        let c = tt_proto::IVec2::new(100, 165);
        t.carve_circle(c, 30);
        d.carve(&t, Vec2::new(100.0, 165.0), 30.0);
        assert!(d.pieces.len() < before);
        assert!(!d
            .pieces
            .iter()
            .any(|p| p.root.distance(Vec2::new(100.0, 165.0)) < 28.0));
        d.scorch(Vec2::new(100.0, 165.0), 30.0);
        assert!(d.pieces.iter().any(|p| p.burnt));
        assert!(d.pieces.iter().any(|p| !p.burnt), "far ones aren't");
    }
}
