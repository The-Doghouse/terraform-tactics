//! `wildlands` (#469): an elaborate landscape. The default map type.
//!
//! 1. **Regions.** The land is split into a few broad regions (about one per 1100 px, #663:
//!    landforms that read from across the map, not a patchwork), each a different
//!    landform: rolling hills, a mesa with a cliff on one side and a ramp on the other,
//!    pinnacles, terraces of short steps, dunes with slip faces, a basin, a field of
//!    craters, or a chasm down to the sea. Neighbouring regions blend over a wide band, the
//!    land towers up to a tenth of the map's height from the top (#738), and slopes into the sea
//!    at both ends with open sea beyond (a coast's cliff stands back from the edge too).
//! 2. **Ground.** A deep body of soil over a rock plinth by the sea (rock rises under the
//!    soil only where the land is low), with soil pockets in the rock. The theme sets the
//!    crust: snow in the arctic, thin soil over rock in volcanic lands, sand over sandstone
//!    in the desert.
//!    **Relief** (#728, [`sculpt::relief`]): a 2D field folds the band round the surface,
//!    so the land has shelves, lips and undercuts anywhere, wilder in some stretches than
//!    others; whatever it leaves hanging is cleared ([`Canvas::drop_loose`]).
//! 3. **Features** ([`crate::sculpt`]), scaled by `features`: a few big halls, cave
//!    systems (#728: two to four chambers with level floors, joined by passages a mole can
//!    jump through and opening onto a hillside, the lowest sometimes holding a pool), the
//!    odd single cave mouth (no winding tunnels or shafts, #663), lakes in the land's
//!    bowls, tall spires and sea stacks rising from the sea bed, sea
//!    grottos eating into the land's foot at the coasts, undercut overhangs below cliffs, natural
//!    arch windows through narrow ridges, a bridge over every chasm (a stone arch, or girders
//!    in the city), lakes in basins (lava in volcanic lands, ice in the arctic) with
//!    stepping stones across, floating islands with bedrock cores, hoodoos (crystal or ice
//!    spires on alien and arctic worlds), half-buried boulders, sea stacks off the shores,
//!    icicles under arctic ledges, and ruins (a ruined city in the urban theme).
//!
//! 0. **Layout** (`layout`, #475): the whole map's silhouette. A continent; an archipelago
//!    of islands joined by sea arches over the straits; highlands rising to a central
//!    massif; a valley between two high ends, spanned by an arch; or a coast whose
//!    plateau ends in a sheer sea cliff on one side.
//!
//! Everything scales with the map, and is a pure function of the parameters and the RNG.

use crate::noise::{fbm_1d, ridged_1d, Octaves};
use crate::params::{ParamDef, ParamKind, ParamSchema};
use crate::sculpt::{self, Canvas, Op};
use crate::{GenContext, MapGenerator};
use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_proto::MaterialId;
use tt_rng::Pcg64;
use tt_terrain::{materials as m, BorderFlags, Terrain};

/// Generator id.
pub const ID: &str = "wildlands";

/// The `wildlands` generator.
#[derive(Clone, Copy, Debug, Default)]
pub struct Wildlands;

static SCHEMA: ParamSchema = ParamSchema {
    params: &[
        ParamDef {
            key: "features",
            description: "How much is carved and built on the land: caves, arches, islands, \
                          hoodoos, ruins. 0 = bare landforms, 1 = as many as fit.",
            kind: ParamKind::Fx {
                min: Fx::ZERO,
                max: Fx::ONE,
                default: Fx::from_raw(3_006_477_107), // 0.7
            },
        },
        ParamDef {
            key: "layout",
            description: "The whole map's silhouette: 0 = random, 1 = continent, \
                          2 = archipelago, 3 = highlands, 4 = valley, 5 = coast.",
            kind: ParamKind::Int {
                min: 0,
                max: 5,
                default: 0,
            },
        },
        ParamDef {
            key: "regions",
            description: "Number of landform regions across the map; 0 picks one per ~650 px.",
            kind: ParamKind::Int {
                min: 0,
                max: 16,
                default: 0,
            },
        },
    ],
};

/// A region's landform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Hills,
    Mesa,
    Spires,
    Terraces,
    Dunes,
    Basin,
    Craters,
    Chasm,
    Arch,
}

const KINDS: [Kind; 9] = [
    Kind::Hills,
    Kind::Mesa,
    Kind::Spires,
    Kind::Terraces,
    Kind::Dunes,
    Kind::Basin,
    Kind::Craters,
    Kind::Chasm,
    Kind::Arch,
];

/// The whole map's silhouette (#475).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    Continent,
    Archipelago,
    Highlands,
    Valley,
    /// A plateau ending in a sea cliff; `true` puts the cliff on the right.
    Coast(bool),
}

impl Layout {
    /// The layout `param` names, or a weighted random one for 0.
    fn pick(param: i64, rng: &mut Pcg64) -> Layout {
        let k = if param == 0 {
            // Islands come up as often as one landmass (#674).
            let w = [2, 3, 2, 2, 2].map(Fx::from_i64);
            rng.weighted_index(&w).unwrap_or(0) as i64 + 1
        } else {
            param
        };
        match k {
            2 => Layout::Archipelago,
            3 => Layout::Highlands,
            4 => Layout::Valley,
            5 => Layout::Coast(rng.chance(Fx::HALF)),
            _ => Layout::Continent,
        }
    }

    /// The land's mean height at `u` (0..1 across the map), as a fraction of the land
    /// band. Regions vary about it by [`Layout::jitter`]; archipelago straits are dug by
    /// the caller.
    fn mean(self, u: Fx) -> Fx {
        let c = (u * 2 - Fx::ONE).abs(); // 0 in the middle, 1 at the ends
        match self {
            // #738: substantial land, filling most of the map's height.
            Layout::Continent => fx(50, 100),
            Layout::Archipelago => fx(48, 100),
            Layout::Highlands => {
                let bell = Fx::ONE - c * c;
                fx(18, 100) + bell * bell.sqrt() * fx(68, 100)
            }
            Layout::Valley => fx(22, 100) + c * c * fx(62, 100),
            Layout::Coast(right) => {
                let k = if right { u } else { Fx::ONE - u };
                // The low end is a shore just above the sea, not a drowned plain (#648).
                fx(20, 100) + crate::noise::fade(k) * fx(64, 100)
            }
        }
    }

    /// How far a region's level strays from the mean.
    fn jitter(self) -> Fx {
        match self {
            // Regions stand at clearly different heights (#674): plateaus over lowlands.
            Layout::Continent => fx(30, 100),
            _ => fx(24, 100),
        }
    }
}

/// The look of the land, from the theme id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Temperate,
    Desert,
    Arctic,
    Volcanic,
    Urban,
    Jungle,
    Alien,
}

impl Look {
    fn of(theme: &str) -> Look {
        match theme {
            "desert" => Look::Desert,
            "arctic" => Look::Arctic,
            "volcanic" => Look::Volcanic,
            "urban" => Look::Urban,
            "jungle" => Look::Jungle,
            "alien" => Look::Alien,
            _ => Look::Temperate,
        }
    }

    /// Weights (percent-ish) for each of [`KINDS`].
    fn weights(self) -> [i64; 9] {
        //            Hills Mesa Spires Terr Dunes Basin Crat Chasm Arch
        match self {
            Look::Temperate => [26, 14, 10, 12, 4, 14, 6, 10, 12],
            Look::Desert => [6, 24, 12, 8, 26, 6, 6, 10, 16],
            Look::Arctic => [16, 12, 20, 12, 6, 14, 4, 10, 12],
            Look::Volcanic => [10, 12, 22, 8, 2, 14, 20, 10, 8],
            Look::Urban => [22, 14, 6, 22, 2, 10, 10, 10, 6],
            Look::Jungle => [26, 10, 14, 10, 2, 18, 4, 10, 12],
            Look::Alien => [12, 12, 20, 8, 6, 10, 16, 10, 14],
        }
    }

    /// What fills a basin.
    fn lake(self) -> MaterialId {
        match self {
            Look::Volcanic => m::LAVA,
            Look::Arctic => m::ICE,
            _ => m::WATER,
        }
    }
}

fn fx(n: i64, d: i64) -> Fx {
    Fx::from_ratio(n, d)
}

/// One region: its landform, span and parameters drawn once.
#[derive(Clone, Copy, Debug)]
struct Region {
    kind: Kind,
    x0: i32,
    x1: i32,
    /// Base level, as a fraction of the land band.
    level: Fx,
    seed: u64,
    /// Mesa: which side holds the cliff (`true` = right). Chasm: gap half-width (px).
    flip: bool,
    gap: i32,
}

/// Height of `reg`'s landform at column `x`, as a fraction of the land band (can exceed
/// `[0, 1]` slightly; clamped by the caller). `None` for the open gap of a chasm.
fn landform(reg: &Region, x: i32, crater_r: i32) -> Option<Fx> {
    let oct = |n| Octaves {
        count: n,
        gain: Fx::HALF,
    };
    let span = (reg.x1 - reg.x0).max(1);
    let u = fx((x - reg.x0) as i64, span as i64); // 0..1 across the region (may overshoot)
    let s = reg.seed;
    let px = |wl: i64| fx(x as i64, wl);
    let base = reg.level + fbm_1d(s, px(300), oct(3)) / 10;
    Some(match reg.kind {
        Kind::Hills => {
            // Real hills (#674): a broad swell and knolls on it.
            base + fbm_1d(s ^ 1, px(260), oct(4)) / 4 + fbm_1d(s ^ 2, px(70), oct(2)) / 24
        }
        Kind::Mesa => {
            // A table: cliff on one side, a long ramp on the other.
            let (a, b) = (fx(25, 100), fx(70, 100));
            let k = if reg.flip { u } else { Fx::ONE - u };
            let top = reg.level + fx(32, 100) + fbm_1d(s ^ 3, px(80), oct(2)) / 60;
            let low = reg.level - fx(10, 100);
            if k < a {
                // the ramp up
                low.lerp(top, crate::noise::fade(k / a))
            } else if k < b {
                top
            } else {
                // the cliff: a steep drop over ~9% of the region, rounded at the lip and
                // the foot (#648); the overhang pass undercuts it
                let t = ((k - b) * 11).clamp(Fx::ZERO, Fx::ONE);
                top.lerp(low, crate::noise::fade(t)) + fbm_1d(s ^ 4, px(30), oct(2)) / 40
            }
        }
        Kind::Spires => {
            // Pinnacles: ridged crests, softened at the very top so they read as rock towers
            // rather than needles.
            // Broad enough to stand on (#648): a needle is a spike, not a pinnacle.
            // One octave: a second sawtoothed the ridgeline (#663).
            let r = ridged_1d(s ^ 5, px(420), oct(1)); // -1..1, sharp crests
            let crest = ((r + Fx::ONE) / 2).min(fx(85, 100));
            base - fx(6, 100) + crest * fx(62, 100) + fbm_1d(s ^ 15, px(60), oct(2)) / 60
        }
        Kind::Terraces => {
            // Hills, cut into steps a worm can jump up (≤ 20 px each; the caller snaps).
            base + fbm_1d(s ^ 6, px(260), oct(3)) / 5
        }
        Kind::Dunes => {
            // Asymmetric waves: a long windward slope and a short slip face.
            let ph = (px(170) + fbm_1d(s ^ 7, px(600), oct(2))).fract();
            let tri = if ph < fx(75, 100) {
                ph / fx(75, 100)
            } else {
                (Fx::ONE - ph) * 4
            };
            reg.level - fx(4, 100) + tri * fx(11, 100) + fbm_1d(s ^ 8, px(90), oct(2)) / 50
        }
        Kind::Basin => {
            // A bowl, deepest in the middle.
            let c = (u * 2 - Fx::ONE).abs().min(Fx::ONE);
            let bowl = Fx::ONE - c * c;
            reg.level + fx(6, 100) - bowl * fx(30, 100) + fbm_1d(s ^ 9, px(70), oct(2)) / 40
        }
        Kind::Craters => {
            // Gentle ground pocked with round craters, each with a raised rim.
            let mut v = base + fbm_1d(s ^ 10, px(200), oct(3)) / 12;
            let cell = crater_r * 3;
            let k = (x - reg.x0).div_euclid(cell);
            let cx = reg.x0 + k * cell + cell / 2;
            let h = crate::noise::value_1d(s ^ 11, Fx::from_i64(k as i64)); // -1..1
            let r = crater_r * 3 / 4 + (h * (crater_r / 4)).floor_int() as i32;
            let d = (x - cx).abs();
            if h > fx(-50, 100) && d < r + r / 3 {
                let t = fx(d as i64, r.max(1) as i64);
                if t < Fx::ONE {
                    v -= (Fx::ONE - t * t) * fx(10, 100);
                } else {
                    v += (Fx::ONE - (t - Fx::ONE) * 3) * fx(2, 100);
                }
            }
            v
        }
        Kind::Arch => {
            // A valley between two shoulders; the arch over it is added as a feature.
            let c = (u * 2 - Fx::ONE).abs().min(Fx::ONE);
            let dip = if c < fx(70, 100) {
                let t = c / fx(70, 100);
                Fx::ONE - t * t
            } else {
                Fx::ZERO
            };
            base + fx(10, 100) - dip * fx(34, 100) + fbm_1d(s ^ 14, px(60), oct(2)) / 40
        }
        Kind::Chasm => {
            // Ground on both sides; the canyon itself is carved as a feature.
            let _ = span;
            base + fx(6, 100) + fbm_1d(s ^ 13, px(150), oct(3)) / 8
        }
    })
}

impl MapGenerator for Wildlands {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Wildlands"
    }

    fn params_schema(&self) -> &'static ParamSchema {
        &SCHEMA
    }

    fn reads_theme(&self) -> bool {
        true
    }

    /// The map isn't meant to be walked end to end (#743, the owner): cliffs, islands and
    /// high ground are rope, jetpack, teleport and helicopter territory. Moles start
    /// anywhere open to the sky, spread over every area, not herded into one.
    fn min_reachable_fraction(&self) -> Option<Fx> {
        Some(Fx::ZERO)
    }

    fn generate(&self, ctx: &GenContext<'_>, rng: &mut Pcg64) -> Terrain {
        let (w, h) = ctx.params.size.dims();
        let (w, h) = (w as i32, h as i32);
        let look = Look::of(&ctx.params.theme.0);
        let features = ctx.custom.fx("features");
        // Feature sizes are authored for a 1024-px-tall map.
        let sc = |v: i32| (v * h / 1024).max(v / 2);
        let water = ctx.params.water_level.clamp(fx(3, 100), fx(40, 100));
        let water_y = (Fx::from_i64(h as i64) - water * h).floor_int() as i32;
        // The land band: from just above the sea to a tenth of the way down (#738: land
        // that towers over the moles, as in W.M.D). Layouts keep their mean below the top,
        // so most of the map still has sky over it to fight in.
        let (low_y, high_y) = (water_y - sc(30), h * 10 / 100);
        let band = (low_y - high_y).max(40);

        // ---- 1. Regions
        let mut n = ctx.custom.int("regions") as i32;
        if n == 0 {
            // Broad landforms (#663) that read from across the map, but at least three
            // (#674): with two, small and medium maps never had an inner region, so never
            // a strait, a canyon or a valley's arch, and every seed was one plain lump.
            n = (w / 680).clamp(3, 8);
        }
        let n = n.clamp(1, (w / 220).max(1));
        // The land's ends slope into the sea (#663), each over its own length (#674), so
        // no two maps end alike.
        let shore = (w / 10).max(32);
        // Tall land (#738) needs long shores, or its ends are sheer walls.
        let shore_a = rng.int_in((w / 9).max(32) as i64, (w / 5).max(33) as i64) as i32;
        let shore_b = rng.int_in((w / 9).max(32) as i64, (w / 5).max(33) as i64) as i32;
        let land = w - 2 * shore;
        let mut cuts: Vec<i32> = (0..=n).map(|i| shore + land * i / n).collect();
        for c in cuts.iter_mut().take(n as usize).skip(1) {
            *c += rng.int_in(-(land / n / 6) as i64, (land / n / 6) as i64) as i32;
        }
        cuts[0] = 0;
        cuts[n as usize] = w;
        let layout = Layout::pick(ctx.custom.int("layout"), rng);
        // Archipelago straits: every other (or third) inner region, never the ends.
        let stride = if n >= 7 { 3 } else { 2 };
        let strait = |i: usize| {
            layout == Layout::Archipelago && i > 0 && i + 1 < n as usize && i % stride == stride - 1
        };
        let weights: Vec<Fx> = look.weights().iter().map(|&p| Fx::from_i64(p)).collect();
        let mut regions: Vec<Region> = Vec::with_capacity(n as usize);
        let mut chasms = 0;
        let max_chasms = (w / 1500).max(1);
        for i in 0..n as usize {
            let mut kind;
            loop {
                kind = KINDS[rng.weighted_index(&weights).unwrap_or(0)];
                let edge = i == 0 || i + 1 == n as usize;
                let repeat = regions.last().is_some_and(|r| r.kind == kind);
                let chasm_ok = !edge && chasms < max_chasms && layout != Layout::Archipelago;
                if !repeat && (kind != Kind::Chasm || chasm_ok) {
                    break;
                }
            }
            if strait(i) {
                kind = Kind::Chasm;
            } else if layout == Layout::Valley && i == n as usize / 2 && n >= 3 {
                // A landmark arch spans the valley floor (a lake there would cut the map
                // in two: moles can't swim).
                kind = Kind::Arch;
            }
            if kind == Kind::Chasm {
                chasms += 1;
            }
            regions.push(Region {
                kind,
                x0: cuts[i],
                x1: cuts[i + 1],
                level: rng.fx_in(-layout.jitter(), layout.jitter()),
                seed: rng.next_u64(),
                flip: rng.chance(Fx::HALF),
                gap: if strait(i) {
                    rng.int_in(sc(80) as i64, sc(120) as i64) as i32
                } else {
                    rng.int_in(sc(45) as i64, sc(80) as i64) as i32
                },
            });
        }

        // ---- Surface: each region's landform, blended across boundaries.
        // Where the straits are, so the islands slope down to them.
        let straits: Vec<(i32, i32)> = regions
            .iter()
            .enumerate()
            .filter(|&(i, _)| strait(i))
            .map(|(_, r)| ((r.x0 + r.x1) / 2, (r.x1 - r.x0) * 9 / 10))
            .collect();
        // A coast's cliff side meets the sea almost at once.
        // Even a sea cliff stands back from the map's edge (#663), with sea before it to
        // be knocked into.
        let cliff = -sc(240).max(120);
        let (shore_l, shore_r) = match layout {
            Layout::Coast(true) => (shore_a, cliff),
            Layout::Coast(false) => (cliff, shore_b),
            _ => (shore_a, shore_b),
        };
        let blend = sc(160);
        let crater_r = sc(60);
        let mut surface: Vec<Option<i32>> = Vec::with_capacity(w as usize);
        let mut ri = 0usize;
        for x in 0..w {
            while ri + 1 < regions.len() && x >= regions[ri].x1 {
                ri += 1;
            }
            let reg = &regions[ri];
            let mut v = landform(reg, x, crater_r);
            // Blend with a neighbour within `blend` px of a boundary (not across a gap).
            let nb = if x - reg.x0 < blend && ri > 0 {
                Some((&regions[ri - 1], x - reg.x0))
            } else if reg.x1 - x <= blend && ri + 1 < regions.len() {
                Some((&regions[ri + 1], reg.x1 - x))
            } else {
                None
            };
            if let (Some(own), Some((other, d))) = (v, nb) {
                if let Some(ov) = landform(other, x, crater_r) {
                    let t = fx((blend - d) as i64, (2 * blend) as i64);
                    v = Some(own.lerp(ov, crate::noise::fade(t)));
                }
            }
            let mut lift = layout.mean(fx(x as i64, w as i64));
            // Straits dig down below the sea, so the islands slope into it.
            for &(mx, reach) in &straits {
                let d = (x - mx).abs();
                if d < reach {
                    let t = crate::noise::fade(Fx::ONE - fx(d as i64, reach as i64));
                    lift -= t * fx(85, 100);
                }
            }
            surface.push(v.map(|f| {
                let f = (f + lift).clamp(fx(-40, 100), Fx::ONE);
                let mut y = low_y - (f * band).floor_int() as i32;
                if reg.kind == Kind::Terraces {
                    // Soft steps (#648): a flat tread for most of each step, then a short,
                    // rounded rise to the next, no taller than a mole can jump.
                    let step = sc(18).min(20);
                    let k = y.div_euclid(step) * step;
                    let into = (y - k) as i64;
                    let t = fx((into - step as i64 * 3 / 5).max(0), step as i64 * 2 / 5);
                    y = k + (crate::noise::fade(t) * step).floor_int() as i32;
                }
                // Taper into the sea at both ends.
                let (edge, shore) = if x < w / 2 {
                    (x, shore_l)
                } else {
                    (w - 1 - x, shore_r)
                };
                let sea_floor = water_y + sc(40);
                if shore < 0 {
                    // A sea cliff (#648): the plateau runs out to a rounded lip a little
                    // inside the map and drops steeply to a strand of sea, never a wall
                    // cut by the map's edge.
                    let reach = -shore;
                    if edge < reach {
                        let k = fx((edge - reach / 2).max(0) as i64, (reach / 2) as i64);
                        let t = crate::noise::fade(crate::noise::fade(k));
                        y = sea_floor + (((y - sea_floor) as i64 * t.raw()) >> 32) as i32;
                    }
                } else if edge < shore {
                    // Open sea for the first fifth, then a beach rising to the land.
                    let k = fx((edge - shore / 5).max(0) as i64, (shore * 4 / 5) as i64);
                    let t = crate::noise::fade(k);
                    y = sea_floor + (((y - sea_floor) as i64 * t.raw()) >> 32) as i32;
                }
                y.clamp(h / 16, h - 4)
            }));
        }

        // ---- 2. Ground
        let mut c = Canvas::new(w, h);
        let soil_seed = rng.next_u64();
        let oct3 = Octaves {
            count: 3,
            gain: Fx::HALF,
        };
        // The land is earth (#663): a deep body of soil, the rock showing only in the
        // depths and the cave walls there, never a quarry face under a skin of grass.
        let (soil_base, crust) = match look {
            Look::Volcanic => (sc(40), None),
            Look::Desert => (sc(150), Some((m::SAND, sc(14)))),
            Look::Arctic => (sc(90), Some((m::SNOW, sc(9)))),
            Look::Alien => (sc(120), None),
            _ => (sc(200), None),
        };
        let plinth = match look {
            Look::Desert | Look::Volcanic | Look::Arctic => h,
            _ => sc(190),
        };
        let plinth_seed = rng.next_u64();
        for x in 0..w {
            match surface[x as usize] {
                Some(y) => {
                    let n = fbm_1d(soil_seed, fx(x as i64, 140), oct3);
                    let mut depth = soil_base + (n * (soil_base / 2)).floor_int() as i32;
                    // Steep faces show their rock (#738): soil holds on gentle ground, so a
                    // cliff is a cliff of stone under a cap of earth.
                    let slope = |d: i32| {
                        let a = surface[(x - d).clamp(0, w - 1) as usize].unwrap_or(y);
                        let b = surface[(x + d).clamp(0, w - 1) as usize].unwrap_or(y);
                        (a - b).abs()
                    };
                    let steep = slope(sc(10)).max(slope(sc(24)) / 2);
                    if steep > sc(22) {
                        let k = (steep - sc(22)).min(sc(24));
                        depth = depth * (sc(24) - k).max(sc(6)) / sc(24);
                    }
                    // Rock is the land's plinth by the sea (#663), its top a ragged,
                    // rolling line (never a ruled shelf, #738), rising under the soil
                    // where the land is low.
                    let roll = fbm_1d(plinth_seed, fx(x as i64, sc(320) as i64), oct3);
                    let plinth_top = water_y - plinth + (roll * sc(60)).floor_int() as i32;
                    let rock = (y + depth.max(sc(10))).max(plinth_top);
                    c.column(x, y, rock, Op::Fill(m::SOIL));
                    c.column(x, rock, h, Op::Fill(m::ROCK));
                    if let Some((mat, d)) = crust {
                        c.column(x, y, y + d, Op::Fill(mat));
                    }
                }
                None => {
                    // The bottom of a chasm: a sea bed under the water.
                    c.column(x, water_y + sc(50), h, Op::Fill(m::ROCK));
                }
            }
        }
        // Canyons: carve each chasm as a V of ragged walls down into the sea, then mark its
        // open columns so nothing is built in the gap.
        for reg in regions.iter().filter(|r| r.kind == Kind::Chasm) {
            let mid = (reg.x0 + reg.x1) / 2
                + rng.int_in(
                    -((reg.x1 - reg.x0) / 10) as i64,
                    ((reg.x1 - reg.x0) / 10) as i64,
                ) as i32;
            let rim = (mid - reg.gap * 2..=mid + reg.gap * 2)
                .filter_map(|x| surface[x.clamp(0, w - 1) as usize])
                .min()
                .unwrap_or(water_y);
            let floor = water_y + sc(40);
            let seed = rng.next_u64();
            let mut prev = (mid, rim - sc(20));
            let mut y = rim - sc(20);
            while y < floor {
                y += sc(16).max(8);
                let t = fx((y - rim).max(0) as i64, (floor - rim).max(1) as i64);
                let wob = fbm_1d(seed, fx(y as i64, 60), oct3) * (reg.gap / 2);
                let cx = mid + wob.floor_int() as i32;
                // Wide at the top, narrowing with depth: a V whose walls lean by its
                // depth (#738), so a deep gorge is a gorge, not a ruled slot.
                let lean = ((Fx::ONE - t) * ((floor - rim).max(0) / 4)).floor_int() as i32;
                let r = reg.gap - (t * (reg.gap * 2 / 5)).floor_int() as i32 + lean;
                c.capsule(prev, (cx, y), r, Op::Carve);
                // Ledges: now and then a shelf juts from one wall.
                if rng.chance(fx(1, 6)) && y < water_y - sc(30) {
                    let side = if rng.chance(Fx::HALF) { -1 } else { 1 };
                    let lx = cx + side * (r - sc(6));
                    c.ellipse(lx, y + sc(4), sc(16), sc(5).max(4), Op::Fill(m::ROCK));
                }
                prev = (cx, y);
            }
            for x in (mid - reg.gap * 2).max(0)..(mid + reg.gap * 2).min(w) {
                if c.top(x) >= water_y - sc(24) {
                    surface[x as usize] = None;
                }
            }
        }
        let top_of = |x: i32| surface[x.clamp(0, w - 1) as usize].unwrap_or(h);
        // Rock lenses in the soil and soil pockets in the rock, for texture in cliffs.
        for _ in 0..w / 90 {
            let x = rng.int_in(0, (w - 1) as i64) as i32;
            let y = top_of(x) + rng.int_in(sc(16) as i64, sc(120) as i64) as i32;
            let (rx, ry) = (rng.int_in(16, 60) as i32, rng.int_in(5, 14) as i32);
            // Soil pockets in the rock only: rock lenses spotted the soil (#663).
            if c.get(x, y) == m::ROCK {
                c.ellipse(x, y, sc(rx), sc(ry), Op::Paint(m::SOIL));
            }
        }
        // Strata (#648): bands of sedimentary rock folding through the rock under the
        // soil, a few px to tens of px thick, so the depths read as layered ground.
        let fold_seed = rng.next_u64();
        let period = sc(46).max(30);
        for x in 0..w {
            let Some(top) = surface[x as usize] else {
                continue;
            };
            let fold = (fbm_1d(fold_seed, fx(x as i64, sc(520) as i64), oct3) * sc(90)
                + fbm_1d(fold_seed ^ 9, fx(x as i64, 90), oct3) * 6)
                .floor_int() as i32;
            // Bands roughly follow the surface, half as steeply.
            let lift = (top - low_y) / 2 + fold;
            for y in top..h {
                if c.get(x, y) != m::ROCK {
                    continue;
                }
                let v = (y - lift).rem_euclid(period);
                // A thick band and a thin one in each period.
                if v < period * 2 / 7 || (period / 2..period / 2 + period / 9).contains(&v) {
                    c.set(x, y, m::STRATA);
                }
            }
        }
        // Rock veins through the soil: thin wandering seams.
        for _ in 0..w / 320 {
            let mut x = rng.int_in(0, (w - 1) as i64) as i32;
            let mut y = top_of(x) + rng.int_in(sc(10) as i64, sc(50) as i64) as i32;
            let mut dir = rng.int_in(0, 15) as i32;
            let r = rng.int_in(2, 4) as i32;
            for _ in 0..rng.int_in(6, 14) {
                dir += rng.int_in(-1, 1) as i32;
                // Mostly level: steer back toward the horizontal.
                dir = dir.rem_euclid(16);
                if (3..=5).contains(&dir) || (11..=13).contains(&dir) {
                    dir += if dir < 8 { -1 } else { 1 };
                }
                let (dx, dy) = sculpt::dir16(dir);
                let (nx, ny) = (x + dx * sc(14) / 1024, y + dy * sc(14) / 1024);
                let (a, b) = ((x, y), (nx, ny));
                for xx in a.0.min(b.0) - r..=a.0.max(b.0) + r {
                    for yy in a.1.min(b.1) - r..=a.1.max(b.1) + r {
                        // Within r of the segment (squared, integers).
                        let (sx, sy) = ((b.0 - a.0) as i64, (b.1 - a.1) as i64);
                        let (px, py) = ((xx - a.0) as i64, (yy - a.1) as i64);
                        let l2 = (sx * sx + sy * sy).max(1);
                        let t = (px * sx + py * sy).clamp(0, l2);
                        let (ex, ey) = (px * l2 - t * sx, py * l2 - t * sy);
                        if ex * ex + ey * ey <= (r as i64 * l2).pow(2) && c.get(xx, yy) == m::SOIL {
                            c.set(xx, yy, m::ROCK);
                        }
                    }
                }
                (x, y) = (nx, ny);
            }
        }
        // Ore pockets in the rock: small clusters, some to be found in cave walls.
        for _ in 0..w / 260 {
            let x = rng.int_in(0, (w - 1) as i64) as i32;
            let top = top_of(x);
            if top >= water_y {
                continue;
            }
            let y = rng.int_in(
                (top + soil_base) as i64,
                (water_y + sc(30)).max(top + soil_base + 1) as i64,
            ) as i32;
            for k in 0..rng.int_in(1, 3) as i32 {
                let (ox, oy) = (
                    x + k * rng.int_in(-12, 12) as i32,
                    y + k * rng.int_in(-8, 8) as i32,
                );
                let (rx, ry) = (rng.int_in(5, 12) as i32, rng.int_in(4, 8) as i32);
                for yy in oy - ry..=oy + ry {
                    for xx in ox - rx..=ox + rx {
                        let (dx, dy) = ((xx - ox) as i64, (yy - oy) as i64);
                        let (a, b) = (rx as i64, ry as i64);
                        let g = c.get(xx, yy);
                        if dx * dx * b * b + dy * dy * a * a <= a * a * b * b
                            && (g == m::ROCK || g == m::STRATA)
                        {
                            c.set(xx, yy, m::ORE);
                        }
                    }
                }
            }
        }
        let amount = |base: i32| ((base as i64 * features.raw()) >> 32) as i32;

        // ---- 2b. Relief (#728): fold the land round its surface, so it has shelves,
        // lips and undercuts everywhere, not one height per column. Wilder in some places
        // than others, gentle on steps, dunes and a lake's bowl.
        if features > Fx::ZERO {
            let relief_seed = rng.next_u64() ^ theme_salt(&ctx.params.theme.0);
            let calm_seed = rng.next_u64();
            let kind_at = |x: i32| {
                regions
                    .iter()
                    .find(|r| x >= r.x0 && x < r.x1)
                    .map_or(Kind::Hills, |r| r.kind)
            };
            // Chunky (#738): big folds, shelves several moles deep.
            let base_amp = ((sc(110) as i64 * features.raw()) >> 32) as i32;
            let amp = |x: i32| {
                let k = match kind_at(x) {
                    Kind::Hills | Kind::Spires | Kind::Chasm => 100,
                    Kind::Mesa | Kind::Arch | Kind::Craters => 80,
                    Kind::Basin => 45,
                    Kind::Terraces => 30,
                    Kind::Dunes => 15,
                };
                // Wild and calm stretches along the map: about 35% to 135%.
                let wander = fbm_1d(calm_seed, fx(x as i64, sc(900) as i64), oct3);
                let m = fx(85, 100) + wander;
                // Fading out over the shores, so the beaches stay beaches.
                let edge = x.min(w - 1 - x);
                let shore_k = fx(edge.min(shore) as i64, shore.max(1) as i64);
                let a = (m * (base_amp * k / 100) * shore_k).floor_int() as i32;
                a.clamp(0, sc(150))
            };
            let fill = match look {
                Look::Desert | Look::Arctic | Look::Volcanic => m::ROCK,
                _ => m::SOIL,
            };
            sculpt::relief(
                &mut c,
                relief_seed,
                &surface,
                &amp,
                (sc(380) as i64, sc(120) as i64),
                fill,
            );
        }

        // ---- 3. Features
        let inner = (shore, w - shore);
        let cave_mat = match look {
            Look::Arctic | Look::Alien => m::ICE,
            _ => m::ROCK,
        };
        // Underground halls, below a crust under the surface.
        let crust_px = sc(70);
        let hall_lo = |x: i32| top_of(x).min(h) + crust_px;
        let hall_hi = water_y - sc(30);
        // A few big halls, not a sponge (#663).
        let threshold = fx(46, 100) - (features * fx(10, 100));
        // Hollow in places, solid in others: the threshold wanders along the map.
        let density_seed = rng.next_u64() ^ theme_salt(&ctx.params.theme.0);
        let local =
            |x: i32| threshold + fbm_1d(density_seed, fx(x as i64, sc(700) as i64), oct3) / 4;
        if features > Fx::ZERO {
            let seed = rng.next_u64() ^ theme_salt(&ctx.params.theme.0);
            sculpt::caverns(
                &mut c,
                seed,
                (inner.0 + sc(40), inner.1 - sc(40)),
                &hall_lo,
                hall_hi,
                sc(5).max(4),
                // Rounder than wide (#648): chambers with domed roofs, not slabs.
                (sc(190) as i64, sc(110) as i64),
                &local,
            );
        }
        // Cave systems (#728): chambers with level floors, joined by passages a mole can
        // walk and jump through, opening onto a hillside, the lowest now and then holding
        // a pool. Places to go, not bubbles in the rock.
        let pass_r = sc(18).max(16);
        let want = amount(w / 700 + 2);
        let mut systems = 0;
        for _ in 0..want * 3 {
            if systems >= want {
                break;
            }
            let n = rng.int_in(2, 4) as i32;
            let step = rng.int_in(sc(170) as i64, sc(260) as i64) as i32;
            let span = step * (n - 1);
            if inner.1 - inner.0 < span + sc(240) {
                continue;
            }
            let x0 = rng.int_in(
                (inner.0 + sc(110)) as i64,
                (inner.1 - sc(110) - span) as i64,
            ) as i32;
            let mut rooms: Vec<(i32, i32, i32, i32)> = Vec::new();
            let mut ok = true;
            for k in 0..n {
                let rx = rng.int_in(sc(60) as i64, sc(105) as i64) as i32;
                let ry = rng.int_in(sc(34) as i64, sc(52) as i64) as i32;
                let cx = x0 + k * step + rng.int_in(-(step / 6) as i64, (step / 6) as i64) as i32;
                // Under every column it spans, with a crust of ground above.
                let roof = (cx - rx..=cx + rx).map(top_of).max().unwrap_or(h);
                let lo = roof + sc(55) + ry;
                let hi = water_y - sc(36) - ry;
                if surface[cx.clamp(0, w - 1) as usize].is_none() || hi <= lo {
                    ok = false;
                    break;
                }
                let cy = rng.int_in(lo as i64, hi as i64) as i32;
                rooms.push((cx, cy, rx, ry));
            }
            if !ok || rooms.len() < 2 {
                continue;
            }
            // A mouth: from the highest room up to the hillside beside it, by the side
            // that breaks out soonest. A system with no short way out isn't dug: a sealed
            // cave strands whoever spawns in it, and a long tunnel slices the hill apart.
            let &(cx, cy, rx, ry) = rooms.iter().min_by_key(|r| r.1).unwrap_or(&rooms[0]);
            let (sx, sy) = (sc(34), sc(20));
            let way_out = |dir: i32| {
                let (mut mx, mut my) = (cx + dir * rx / 2, cy + ry / 2 - pass_r);
                for k in 0..7 {
                    if my < c.top(mx) - pass_r {
                        return Some(k);
                    }
                    mx += dir * sx;
                    my -= sy;
                }
                None
            };
            let dir = match (way_out(-1), way_out(1)) {
                (Some(a), Some(b)) => {
                    if a <= b {
                        -1
                    } else {
                        1
                    }
                }
                (Some(_), None) => -1,
                (None, Some(_)) => 1,
                (None, None) => continue,
            };
            systems += 1;
            for &(cx, cy, rx, ry) in &rooms {
                c.chamber(cx, cy, rx, ry, ry / 2, cave_mat);
            }
            // Passages between neighbours, from floor to floor, roomy enough to jump in.
            for pair in rooms.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                let ya = a.1 + a.3 / 2 - pass_r;
                let yb = b.1 + b.3 / 2 - pass_r;
                let mid = (
                    (a.0 + b.0) / 2,
                    ya.min(yb) - rng.int_in(0, sc(30) as i64) as i32,
                );
                c.capsule((a.0, ya), mid, pass_r, Op::Carve);
                c.capsule(mid, (b.0, yb), pass_r, Op::Carve);
            }
            let (mut mx, mut my) = (cx + dir * rx / 2, cy + ry / 2 - pass_r);
            for _ in 0..8 {
                if my < c.top(mx) - pass_r {
                    break;
                }
                let (nx, ny) = (mx + dir * sx, my - sy);
                c.capsule((mx, my), (nx, ny), pass_r + sc(3), Op::Carve);
                (mx, my) = (nx, ny);
            }
            // A pool in the lowest room's floor, flush with it, now and then.
            let &(px, py, prx, pry) = rooms.iter().max_by_key(|r| r.1).unwrap_or(&rooms[0]);
            if rng.chance(fx(1, 2)) && look.lake() == m::WATER {
                let level = py + pry / 2;
                let half = prx * 3 / 5;
                let depth = sc(12).max(10);
                for x in px - half..=px + half {
                    let e = (x - px).abs();
                    let d = (depth - depth * e * e / (half * half).max(1)).max(0);
                    for y in level..level + d {
                        c.set(x, y, m::WATER);
                    }
                    c.column(x, level + d, level + d + sc(10), Op::Fill(cave_mat));
                }
            }
        }
        // Now and then a single cave opening into a hillside, as before.
        for _ in 0..amount(w / 1800 + 1) {
            let x = rng.int_in((inner.0 + sc(80)) as i64, (inner.1 - sc(80)) as i64) as i32;
            if surface[x as usize].is_none() {
                continue;
            }
            // Into the hill from its lower side.
            let dir = if top_of(x - sc(30)) > top_of(x + sc(30)) {
                1
            } else {
                -1
            };
            let top = top_of(x);
            let r = rng.int_in(sc(22) as i64, sc(30) as i64) as i32;
            if top + sc(150) >= water_y {
                continue;
            }
            let (mut cx, mut cy) = (x, top + r / 2);
            for k in 0..3 {
                let (nx, ny) = (cx + dir * sc(40), cy + sc(22));
                c.capsule((cx, cy), (nx, ny), r + k * sc(6), Op::Carve);
                (cx, cy) = (nx, ny);
            }
            let (rx, ry) = (
                rng.int_in(sc(55) as i64, sc(85) as i64) as i32,
                rng.int_in(sc(34) as i64, sc(46) as i64) as i32,
            );
            if cy + ry < water_y - sc(16) {
                c.ellipse(cx + dir * rx / 2, cy, rx, ry, Op::Carve);
            }
        }
        // Sea grottos (#663): where the land meets the sea the waves have eaten into its
        // foot, leaving an overhang over the water like the classics' islands.
        for side in [-1i32, 1] {
            if !rng.chance(features) {
                continue;
            }
            // The coast: the first column from this end whose ground stands over the sea.
            let mut x = if side < 0 { 0 } else { w - 1 };
            while (0..w).contains(&x) && c.top(x) >= water_y - sc(40) {
                x -= side;
            }
            if !(inner.0 - shore..inner.1 + shore).contains(&x) {
                continue;
            }
            let rx = rng.int_in(sc(50) as i64, sc(90) as i64) as i32;
            let ry = rng.int_in(sc(36) as i64, sc(60) as i64) as i32;
            let cx = x - side * rx / 3;
            let roof = (cx - rx..=cx + rx).map(|xx| c.top(xx)).max().unwrap_or(h);
            if roof + sc(80) > water_y - ry {
                continue;
            }
            c.ellipse(cx, water_y, rx, ry, Op::Carve);
        }
        // Smooth the land (#648): no stair steps, scallops or single-pixel noise anywhere.
        // The thin things (spikes, bridges, ruins, hoodoos) come after.
        c.smooth(3);
        c.fill_pockets(sc(70) as usize * sc(70) as usize);
        // Nothing the relief and caves cut loose may hang unanchored (#728).
        c.drop_loose();
        // Stalactites and stalagmites in the halls and tunnels.
        if features > Fx::ZERO {
            sculpt::formations(
                &mut c,
                rng,
                (inner.0, inner.1),
                &|x| top_of(x) + sc(24),
                hall_hi,
                sc(64).max(32),
                cave_mat,
            );
        }

        // Overhangs: undercut every big cliff on its low side.
        let mut last_overhang = -1000;
        let mut x = inner.0;
        while x < inner.1 - 30 {
            let (a, b) = (top_of(x), top_of(x + 28));
            let drop = (a - b).abs();
            if drop > sc(48)
                && x - last_overhang > sc(140)
                && surface[x as usize].is_some()
                && surface[(x + 28) as usize].is_some()
                && rng.chance(features)
            {
                // `hi` is the lip side, `lo` the foot side; the cut goes into the face.
                let (lip, foot, dir) = if a < b { (a, b, -1) } else { (b, a, 1) };
                let face = x + 14;
                let ry = (drop / 3).max(sc(14));
                let rx = (drop / 2).clamp(sc(18), sc(50));
                let cy = foot - ry + sc(4);
                if cy - ry - lip >= sc(16) {
                    c.ellipse(face + dir * rx / 3, cy, rx, ry, Op::Carve);
                    last_overhang = x;
                    if look == Look::Arctic {
                        for k in 0..rx / 6 {
                            let ix = face + dir * (rx / 3 - rx / 2 + k * 6);
                            let ceil = cy - ry + 1;
                            c.spike_down(
                                ix,
                                c.lowest_solid_near(ix, ceil - sc(10), ceil + 2) + 1,
                                3,
                                rng.int_in(6, 16) as i32,
                                Op::Add(m::ICE),
                            );
                        }
                    }
                }
            }
            x += 4;
        }

        // Arch windows: through ridges narrow enough to break out on both sides.
        for _ in 0..amount(w / 900 + 1) {
            let x = rng.int_in(inner.0 as i64, inner.1 as i64) as i32;
            let top = top_of(x);
            let (rx, ry) = (
                rng.int_in(sc(26) as i64, sc(48) as i64) as i32,
                rng.int_in(sc(18) as i64, sc(32) as i64) as i32,
            );
            let cy = top + sc(26) + ry;
            if cy + ry >= water_y - sc(10) || surface[x as usize].is_none() {
                continue;
            }
            // How wide is the ground at the window's middle row?
            let mut l = x;
            while l > 0 && c.solid(l - 1, cy) {
                l -= 1;
            }
            let mut r = x;
            while r < w - 1 && c.solid(r + 1, cy) {
                r += 1;
            }
            if r - l < 2 * rx - sc(8) {
                c.ellipse(x, cy, rx, ry, Op::Carve);
            }
        }

        // Landmark arches over the valleys of Arch regions.
        for reg in regions.iter().filter(|r| r.kind == Kind::Arch) {
            let (x0, x1) = (reg.x0.max(inner.0), reg.x1.min(inner.1));
            if x1 - x0 < sc(160) {
                continue;
            }
            let span = (x1 - x0) * 3 / 10;
            let cx = (x0 + x1) / 2;
            let thick = rng.int_in(sc(26) as i64, sc(40) as i64) as i32;
            let (fl, fr) = (top_of(cx - span), top_of(cx + span));
            let floor = top_of(cx);
            let deck = fl.min(fr) - sc(6);
            // Both legs stand on ground (#738): down to the lowest ground under either
            // leg, never a hook ending in the air.
            // The ground as carved (the relief has folded it since `surface` was drawn).
            let leg = |a: i32| {
                (a - thick..=a + thick)
                    .map(|x| (deck.max(0)..h).find(|&y| c.solid(x, y)).unwrap_or(h))
                    .max()
                    .unwrap_or(h)
            };
            let foot = floor.max(leg(cx - span)).max(leg(cx + span));
            let ry = (foot - deck).max(sc(30)) + sc(10);
            if deck < h / 8 || deck + ry >= water_y {
                continue;
            }
            c.arch(cx, deck + ry, span + thick, ry, thick, Op::Fill(m::ROCK));
            for x in cx - span - thick..=cx + span + thick {
                let t = c.top(x);
                if t < h && t <= deck + ry / 2 {
                    c.column(x, t, t + 5, Op::Paint(m::SOIL));
                }
            }
        }

        // Bridges over chasms: a stone arch, or girders in the city. Only now and then
        // (#743, the owner): a chasm or a strait is meant to be crossed with a rope, a
        // jetpack, a teleport or a helicopter, not walked over.
        for reg in regions.iter().filter(|r| r.kind == Kind::Chasm) {
            if !rng.chance(fx(1, 4)) {
                continue;
            }
            let gx: Vec<i32> = (reg.x0..reg.x1)
                .filter(|&x| surface[x as usize].is_none())
                .collect();
            let (Some(&g0), Some(&g1)) = (gx.first(), gx.last()) else {
                continue;
            };
            let (rl, rr) = (c.top(g0 - sc(30)), c.top(g1 + sc(30)));
            // Clear of the sea even where the rims slope down into it (straits).
            let deck = (rl.max(rr) - sc(4)).min(water_y - sc(36));
            // Span from wall to wall at deck height.
            let mid = (g0 + g1) / 2;
            let lim = (reg.x1 - reg.x0).max(sc(200));
            let wall = |dir: i32| {
                let mut x = mid;
                while (x - mid).abs() < lim && !c.solid(x, deck + 4) {
                    x += dir;
                }
                x
            };
            let (l, r) = (wall(-1), wall(1));
            let half = (r - l) / 2 + sc(14);
            let cx = (l + r) / 2;
            let (g0, g1) = (l, r);
            if look == Look::Urban {
                for x in g0 - sc(24)..=g1 + sc(24) {
                    c.column(x, deck, deck + sc(9).max(6), Op::Fill(m::GIRDER));
                }
                if rng.chance(Fx::HALF) {
                    let d2 = deck + sc(70);
                    for x in g0 - sc(10)..=g1 + sc(10) {
                        c.column(x, d2, d2 + 7, Op::Fill(m::GIRDER));
                    }
                }
            } else if look == Look::Arctic {
                // An ice bridge (#696): a sagging slab of ice with a snow crust and
                // icicles under it. Fire melts it (#689).
                let span = (g1 - g0 + sc(40)).max(1);
                for x in g0 - sc(20)..=g1 + sc(20) {
                    let u = x - (g0 - sc(20));
                    let sag = sc(14) * 4 * u * (span - u) / (span * span);
                    let y = deck + sag;
                    c.column(x, y, y + sc(10).max(8), Op::Fill(m::ICE));
                    c.column(x, y - 2, y, Op::Add(m::SNOW));
                }
                for _ in 0..(g1 - g0) / 30 {
                    let x = rng.int_in(g0 as i64, g1 as i64) as i32;
                    let base = c.lowest_solid_near(x, deck - 4, deck + sc(40));
                    let len = rng.int_in(8, 22) as i32;
                    c.spike_down(x, base, rng.int_in(3, 5) as i32, len, Op::Fill(m::ICE));
                }
            } else {
                let ry = rng.int_in(sc(36) as i64, sc(60) as i64) as i32;
                c.arch(cx, deck + ry, half, ry, sc(16).max(12), Op::Fill(m::ROCK));
                // A soil deck so grass grows on it.
                for x in cx - half..=cx + half {
                    let t = c.top(x);
                    if t < h && (t - deck).abs() < ry {
                        c.column(x, t, t + 4, Op::Paint(m::SOIL));
                    }
                }
            }
        }

        // Lakes: fill each basin's bowl up to its lower rim.
        for reg in regions.iter().filter(|r| r.kind == Kind::Basin) {
            let (x0, x1) = (reg.x0.max(inner.0), reg.x1.min(inner.1));
            if x1 - x0 < 40 {
                continue;
            }
            let xm = (x0..x1).max_by_key(|&x| (top_of(x), -x)).unwrap_or(x0);
            let rim_l = (x0..xm).map(top_of).min().unwrap_or(h);
            let rim_r = (xm..x1).map(top_of).min().unwrap_or(h);
            // A lake, not a reservoir (#648): never deeper than a couple of moles' jumps,
            // so stepping stones are stones, not pillars.
            let level = (rim_l.max(rim_r) + sc(6)).max(top_of(xm) - sc(34).max(26));
            if level >= top_of(xm) - sc(8) || level >= water_y - sc(10) {
                continue;
            }
            let fill = look.lake();
            let fill_from = |range: &mut dyn Iterator<Item = i32>, c: &mut Canvas| {
                let mut last = xm;
                for x in range {
                    let t = top_of(x);
                    if t <= level {
                        break;
                    }
                    c.column(x, level, t, Op::Fill(fill));
                    // Seal the lake bed over any shaft or cave beneath, so it can't drain.
                    c.column(x, t, t + sc(24), Op::Add(m::ROCK));
                    last = x;
                }
                last
            };
            let right = fill_from(&mut (xm..x1), &mut c);
            let left = fill_from(&mut (x0..xm).rev(), &mut c);
            // Stepping stones across a liquid lake too wide to jump, so it doesn't cut the
            // map in two. The pitch is in world px: a mole's jump, not the map's scale.
            if fill != m::ICE && right - left > 60 {
                let count = (right - left) / 50;
                let pitch = (right - left) / (count + 1);
                for k in 1..=count {
                    let sx = left + pitch * k + rng.int_in(-4, 4) as i32;
                    let half = rng.int_in(6, 11) as i32;
                    // Alternately low and high: reachability counts a jump up (8-26 px)
                    // or a drop, not a hop between equal heights.
                    let top = level
                        - if k % 2 == 0 {
                            rng.int_in(16, 22)
                        } else {
                            rng.int_in(3, 6)
                        } as i32;
                    for x in sx - half..=sx + half {
                        let e = (x - sx).abs();
                        let y = top + e * e / (half * 2);
                        c.column(x, y, top_of(x).max(y), Op::Fill(m::ROCK));
                    }
                }
            }
        }

        // Lakes in the land's bowls (#728), wherever the ground dips between higher ground
        // on both sides, not only in basins: up to a couple of moles deep, sealed below,
        // with stepping stones across the wide ones.
        if look.lake() != m::LAVA || rng.chance(fx(1, 2)) {
            let fill = look.lake();
            let reach = sc(130);
            let mut x = inner.0 + sc(40);
            let mut made = 0;
            while x < inner.1 - sc(40) && made < amount(w / 700 + 2) {
                let t = c.top(x);
                // A bottom: the lowest column in its neighbourhood, above the sea.
                let low = (x - sc(30)..=x + sc(30)).all(|xx| c.top(xx) <= t);
                if !low || t >= water_y - sc(30) || surface[x as usize].is_none() {
                    x += sc(16).max(8);
                    continue;
                }
                let rim_l = (x - reach..x).map(|xx| c.top(xx)).min().unwrap_or(h);
                let rim_r = (x + 1..=x + reach).map(|xx| c.top(xx)).min().unwrap_or(h);
                let level = (rim_l.max(rim_r) + sc(6)).max(t - sc(34).max(26));
                if level >= t - sc(10) {
                    x += sc(16).max(8);
                    continue;
                }
                // Its shores: where the ground rises through the level on each side.
                let mut l = x;
                while l > x - reach && c.top(l - 1) > level {
                    l -= 1;
                }
                let mut r = x;
                while r < x + reach && c.top(r + 1) > level {
                    r += 1;
                }
                // The true bottom of its bowl, so the depth cap holds across it.
                let bottom = (l..=r).all(|xx| c.top(xx) <= t + 3);
                if l <= x - reach || r >= x + reach || r - l < sc(40) || !bottom {
                    x += sc(16).max(8);
                    continue;
                }
                for xx in l..=r {
                    let tt = c.top(xx);
                    c.column(xx, level, tt, Op::Fill(fill));
                    c.column(xx, tt, tt + sc(24), Op::Add(m::ROCK));
                }
                if fill != m::ICE && r - l > 44 {
                    let count = (r - l) / 38;
                    let pitch = (r - l) / (count + 1);
                    for k in 1..=count {
                        let sx = l + pitch * k + rng.int_in(-4, 4) as i32;
                        let half = rng.int_in(6, 11) as i32;
                        let top = level
                            - if k % 2 == 0 {
                                rng.int_in(12, 16)
                            } else {
                                rng.int_in(3, 6)
                            } as i32;
                        for xx in sx - half..=sx + half {
                            let e = (xx - sx).abs();
                            let y = top + e * e / (half * 2);
                            let floor = (y..h).find(|&yy| c.solid(xx, yy)).unwrap_or(h);
                            c.column(xx, y, floor, Op::Fill(m::ROCK));
                        }
                    }
                }
                made += 1;
                x = r + sc(120);
            }
        }

        // Floating islands, anchored by bedrock cores.
        // Few and big (#738): a floating island is a landmark, not a crumb.
        let islands = amount(w / 900 + if look == Look::Alien { 2 } else { 1 });
        // Islands are their own reach areas, so their spawn points count against the
        // main one: keep their total width to about a tenth of the map.
        let mut island_budget = w / 8;
        for _ in 0..islands {
            let x = rng.int_in(
                (inner.0 + sc(120)) as i64,
                (inner.1 - sc(120)).max(inner.0 + sc(121)) as i64,
            ) as i32;
            let half = rng.int_in(sc(110) as i64, sc(190) as i64) as i32;
            let thick = rng.int_in(sc(60) as i64, sc(110) as i64) as i32;
            if 2 * half > island_budget {
                continue;
            }
            let ground = (x - half..=x + half).map(top_of).min().unwrap_or(h);
            let lo = (h / 9).max(ground - sc(320));
            let hi = ground - sc(110) - thick;
            if hi <= lo {
                continue;
            }
            let top = rng.int_in(lo as i64, hi as i64) as i32;
            // Keep clear of anything already up there.
            let clear = (x - half - 20..=x + half + 20)
                .step_by(6)
                .all(|xx| c.top(xx) > top + thick * 2 + sc(60));
            if !clear {
                continue;
            }
            let (skin, body) = match look {
                Look::Arctic => (m::SNOW, m::ICE),
                Look::Volcanic => (m::ROCK, m::ROCK),
                _ => (m::SOIL, m::ROCK),
            };
            sculpt::floating_island(&mut c, rng, x, top, half, thick, skin, body);
            island_budget -= 2 * half;
        }

        // Hoodoos and spires on rugged ground.
        let spire_mat = match look {
            Look::Alien | Look::Arctic => m::ICE,
            _ => m::ROCK,
        };
        for reg in &regions {
            let k = match reg.kind {
                Kind::Spires | Kind::Mesa | Kind::Craters => 3,
                Kind::Dunes | Kind::Terraces => 1,
                _ => 0,
            };
            for _ in 0..amount(k) {
                let (x0, x1) = (reg.x0.max(inner.0) + 30, reg.x1.min(inner.1) - 30);
                if x1 <= x0 {
                    continue;
                }
                let x = rng.int_in(x0 as i64, x1 as i64) as i32;
                let slope = (top_of(x - 8) - top_of(x + 8)).abs();
                // On the land itself, never on an island or a ledge over it.
                let on_land = (c.top(x) - top_of(x)).abs() < sc(10);
                if surface[x as usize].is_none() || slope > sc(12) || top_of(x) < h / 4 || !on_land
                {
                    continue;
                }
                let height = rng.int_in(sc(40) as i64, sc(105) as i64) as i32;
                let half = rng.int_in(sc(5).max(5) as i64, sc(8).max(6) as i64) as i32;
                sculpt::hoodoo(&mut c, rng, x, height, half, spire_mat);
            }
        }

        // Spires (#728): tall rock towers and needles standing on the land, landmarks to
        // climb, hide behind and topple. More where the land is rugged.
        let rugged = regions
            .iter()
            .filter(|r| matches!(r.kind, Kind::Spires | Kind::Mesa | Kind::Craters))
            .count() as i32;
        let mut placed: Vec<i32> = Vec::new();
        for _ in 0..amount(w / 900 + 1 + rugged) * 3 {
            if placed.len() as i32 >= amount(w / 900 + 1 + rugged) {
                break;
            }
            let x = rng.int_in((inner.0 + sc(60)) as i64, (inner.1 - sc(60)) as i64) as i32;
            if surface[x as usize].is_none() || placed.iter().any(|&p| (p - x).abs() < sc(260)) {
                continue;
            }
            let half = rng.int_in(sc(24) as i64, sc(46) as i64) as i32;
            let base = (x - half..=x + half).map(|xx| c.top(xx)).max().unwrap_or(h);
            let flat = (x - half..=x + half).map(|xx| c.top(xx)).min().unwrap_or(h);
            // On the land itself, on open ground: not on a cliff edge, a ledge with a drop
            // under it, or a floating island.
            let held = (base..base + sc(110)).all(|y| c.solid(x, y));
            if base - flat > half || base >= water_y - sc(16) || !held {
                continue;
            }
            let height = rng.int_in(sc(160) as i64, sc(340) as i64) as i32;
            if base - height < h / 14 {
                continue;
            }
            let peak = rng.chance(fx(1, 3));
            sculpt::spire(
                &mut c,
                rng.next_u64(),
                x,
                base,
                height,
                half,
                peak,
                spire_mat,
            );
            placed.push(x);
        }

        // Boulders, half buried: few and big, lumpy rather than round (#738).
        for _ in 0..amount(w / 700) {
            let x = rng.int_in(inner.0 as i64, inner.1 as i64) as i32;
            if surface[x as usize].is_none() {
                continue;
            }
            let r = rng.int_in(sc(18) as i64, sc(30) as i64) as i32;
            let t = c.top(x);
            c.ellipse(x, t + r / 3, r + r / 3, r, Op::Add(m::ROCK));
            c.ellipse(x + r / 2, t, r * 2 / 3, r * 2 / 3, Op::Add(m::ROCK));
        }

        // Ruins: a ruined city in the urban theme, an occasional old tower elsewhere.
        let ruins = match look {
            Look::Urban => amount(w / 500 + 2),
            Look::Desert | Look::Jungle | Look::Temperate => {
                amount(1) + i32::from(rng.chance(fx(1, 3))) - 1
            }
            _ => 0,
        };
        for _ in 0..ruins.max(0) {
            let width = rng.int_in(sc(60) as i64, sc(130) as i64) as i32;
            let x = rng.int_in(inner.0 as i64, (inner.1 - width) as i64) as i32;
            let tops: Vec<i32> = (x..x + width).map(top_of).collect();
            let (lo, hi) = (
                *tops.iter().min().unwrap_or(&h),
                *tops.iter().max().unwrap_or(&h),
            );
            if hi - lo > sc(40) || hi >= water_y - sc(20) || tops.contains(&h) {
                continue;
            }
            let storey = sc(44).max(34);
            let height = storey * rng.int_in(2, 4) as i32 + sc(10);
            if lo - height < h / 10 {
                continue;
            }
            sculpt::ruin(&mut c, rng, x, width, height, storey);
        }

        // Sea stacks off both shores.
        for side in [0, 1] {
            if !rng.chance(features) {
                continue;
            }
            let x = if side == 0 {
                rng.int_in((shore / 4) as i64, (shore / 2) as i64) as i32
            } else {
                w - rng.int_in((shore / 4) as i64, (shore / 2) as i64) as i32
            };
            // A tall stack rising from the sea bed (#728).
            let half = rng.int_in(sc(16) as i64, sc(30) as i64) as i32;
            let bed = c.top(x).min(h - 2);
            let top = water_y - rng.int_in(sc(40) as i64, sc(150) as i64) as i32;
            if bed - top > sc(20) {
                sculpt::spire(
                    &mut c,
                    rng.next_u64(),
                    x,
                    bed,
                    bed - top,
                    half,
                    false,
                    m::ROCK,
                );
            }
        }

        // Nothing fiddly left floating (#738).
        c.drop_crumbs(sc(80) as usize * sc(80) as usize);
        let mut t = c.to_terrain(ctx.materials);
        t.water_level = Fx::from_i64(water_y as i64);
        t.border = BorderFlags::empty();
        t
    }
}

/// A salt from the theme id, so the same seed under another theme carves other caves.
fn theme_salt(theme: &str) -> u64 {
    theme.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3)
    })
}
