//! `cavern` (§6.1): a closed cave system.
//!
//! 1. **Seed grid.** 8-px cells: the border (2 cells) is wall, and the interior is wall
//!    with probability `fillPct`.
//! 2. **4-5 rule.** `smoothingPasses` rounds of cellular automaton: a cell becomes wall
//!    with ≥ 5 wall neighbours (of 8) and air with ≤ 3, otherwise it keeps its state.
//! 3. **Connectivity.** With `connectivity`, only the largest open region is kept and the
//!    rest is filled, so every cave is reachable.
//! 4. **Anchoring.** Wall regions not connected to the border are dissolved into air, so no
//!    floating rock can drop the moment it is carved (§5.2).
//! 5. **Pixels.** Cell states are interpolated bilinearly, plus a little fBm, and
//!    thresholded, which gives smooth rounded walls rather than 8-px steps. Rock lines the
//!    deep bottom and borders, soil elsewhere.
//!
//! Every border is closed, so all terrain is anchored (§5.2).

use crate::noise::{fbm_2d, Octaves};
use crate::params::{ParamDef, ParamKind, ParamSchema};
use crate::{GenContext, MapGenerator};
use alloc::vec;
use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_rng::Pcg64;
use tt_terrain::{materials as m, BorderFlags, Terrain};

/// Generator id.
pub const ID: &str = "cavern";

/// The `cavern` generator.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cavern;

/// Cell size of the automaton, px.
pub const CELL: i64 = 16;

static SCHEMA: ParamSchema = ParamSchema {
    params: &[
        ParamDef {
            key: "fillPct",
            description: "Initial share of wall cells (higher = tighter caves).",
            kind: ParamKind::Fx {
                // Percolation is sharp: below ~0.42 most walls float free (and are dissolved);
                // above ~0.50 the caves close up.
                min: Fx::from_raw(1_803_886_264),     // 0.42
                max: Fx::from_raw(2_147_483_648),     // 0.50
                default: Fx::from_raw(2_061_584_302), // 0.48
            },
        },
        ParamDef {
            key: "smoothingPasses",
            description: "Rounds of the 4-5 cellular automaton (more = smoother walls).",
            kind: ParamKind::Int {
                min: 1,
                max: 10,
                default: 5,
            },
        },
        ParamDef {
            key: "connectivity",
            description: "Keep only the largest open region so every cave is reachable.",
            kind: ParamKind::Bool { default: true },
        },
    ],
};

/// One 4-5 smoothing pass over the grid (`true` = wall). Outside the grid counts as wall.
fn smooth(g: &[bool], gw: usize, gh: usize) -> Vec<bool> {
    let at = |x: isize, y: isize| -> bool {
        if x < 0 || y < 0 || x >= gw as isize || y >= gh as isize {
            true
        } else {
            g[y as usize * gw + x as usize]
        }
    };
    let mut out = vec![true; gw * gh];
    for y in 0..gh {
        for x in 0..gw {
            let mut n = 0;
            for dy in -1..=1isize {
                for dx in -1..=1isize {
                    if (dx, dy) != (0, 0) && at(x as isize + dx, y as isize + dy) {
                        n += 1;
                    }
                }
            }
            let here = g[y * gw + x];
            out[y * gw + x] = if n >= 5 {
                true
            } else if n <= 3 {
                false
            } else {
                here
            };
        }
    }
    out
}

/// The most of the grid that may be wall (#745): past it the map fails the solid-fraction
/// check, so the cave's walls are worn back.
const MAX_WALL: (i64, i64) = (68, 100);

/// Wear back the cave's walls while the grid is too solid (#745): each pass turns wall
/// cells touching air (4-neighbours) with at most five wall neighbours of 8 into air, so the
/// cave only grows (it stays one body, and no pocket opens), up to four passes.
fn open_up(g: &mut [bool], gw: usize, gh: usize) {
    let inner = |x: usize, y: usize| x >= 2 && y >= 2 && x + 2 < gw && y + 2 < gh;
    for _ in 0..4 {
        let walls = g.iter().filter(|&&c| c).count() as i64;
        if walls * MAX_WALL.1 <= (gw * gh) as i64 * MAX_WALL.0 {
            return;
        }
        let before = g.to_vec();
        for y in 0..gh {
            for x in 0..gw {
                if !inner(x, y) || !before[y * gw + x] {
                    continue;
                }
                let at = |dx: i64, dy: i64| {
                    before[(y as i64 + dy) as usize * gw + (x as i64 + dx) as usize]
                };
                let touches = !at(1, 0) || !at(-1, 0) || !at(0, 1) || !at(0, -1);
                let n = (-1..=1)
                    .flat_map(|dy| (-1..=1).map(move |dx| (dx, dy)))
                    .filter(|&(dx, dy)| (dx, dy) != (0, 0) && at(dx, dy))
                    .count();
                if touches && n <= 5 {
                    g[y * gw + x] = false;
                }
            }
        }
    }
}

/// Fill every open region but the largest (4-connected).
fn keep_largest(g: &mut [bool], gw: usize, gh: usize) {
    let mut label = vec![0u32; gw * gh];
    let mut sizes = vec![0usize]; // label 0 = wall / unvisited
    let mut stack = Vec::new();
    for start in 0..gw * gh {
        if g[start] || label[start] != 0 {
            continue;
        }
        let id = sizes.len() as u32;
        sizes.push(0);
        label[start] = id;
        stack.push(start);
        while let Some(i) = stack.pop() {
            sizes[id as usize] += 1;
            let (x, y) = (i % gw, i / gw);
            let mut push = |j: usize| {
                if !g[j] && label[j] == 0 {
                    label[j] = id;
                    stack.push(j);
                }
            };
            if x > 0 {
                push(i - 1);
            }
            if x + 1 < gw {
                push(i + 1);
            }
            if y > 0 {
                push(i - gw);
            }
            if y + 1 < gh {
                push(i + gw);
            }
        }
    }
    // Largest region; ties go to the lowest label (scan order), so it is deterministic.
    let best = (1..sizes.len())
        .max_by_key(|&i| (sizes[i], usize::MAX - i))
        .unwrap_or(0) as u32;
    for i in 0..gw * gh {
        if !g[i] && label[i] != best {
            g[i] = true;
        }
    }
}

/// Turn every wall region (8-connected) that does not touch the grid's edge into air.
fn drop_floating_walls(g: &mut [bool], gw: usize, gh: usize) {
    let mut anchored = vec![false; gw * gh];
    let mut stack: Vec<usize> = (0..gw * gh)
        .filter(|&i| {
            let (x, y) = (i % gw, i / gw);
            g[i] && (x == 0 || y == 0 || x + 1 == gw || y + 1 == gh)
        })
        .collect();
    for &i in &stack {
        anchored[i] = true;
    }
    while let Some(i) = stack.pop() {
        let (x, y) = ((i % gw) as isize, (i / gw) as isize);
        for dy in -1..=1isize {
            for dx in -1..=1isize {
                let (nx, ny) = (x + dx, y + dy);
                if nx < 0 || ny < 0 || nx >= gw as isize || ny >= gh as isize {
                    continue;
                }
                let j = ny as usize * gw + nx as usize;
                if g[j] && !anchored[j] {
                    anchored[j] = true;
                    stack.push(j);
                }
            }
        }
    }
    for i in 0..gw * gh {
        if g[i] && !anchored[i] {
            g[i] = false;
        }
    }
}

impl MapGenerator for Cavern {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Cavern"
    }

    fn params_schema(&self) -> &'static ParamSchema {
        &SCHEMA
    }

    /// Tall shafts and ledges are rope and jetpack territory (#743, #745): no walkable
    /// share is required; every spawn must be in the cave's air, which `keep_largest`
    /// makes one body (checked by `OpenAir`).
    fn min_reachable_fraction(&self) -> Option<Fx> {
        Some(Fx::ZERO)
    }

    fn generate(&self, ctx: &GenContext<'_>, rng: &mut Pcg64) -> Terrain {
        let (w, h) = ctx.params.size.dims();
        let (gw, gh) = (
            (w as i64 / CELL + 2) as usize,
            (h as i64 / CELL + 2) as usize,
        );
        let fill = ctx.custom.fx("fillPct");
        let mut g = vec![true; gw * gh];
        for y in 2..gh.saturating_sub(2) {
            for x in 2..gw.saturating_sub(2) {
                g[y * gw + x] = rng.unit() < fill;
            }
        }
        for _ in 0..ctx.custom.int("smoothingPasses") {
            g = smooth(&g, gw, gh);
        }
        if ctx.custom.bool("connectivity") {
            keep_largest(&mut g, gw, gh);
        }
        drop_floating_walls(&mut g, gw, gh);
        open_up(&mut g, gw, gh);
        let edge_seed = rng.next_u64();
        let oct = Octaves {
            count: 2,
            gain: Fx::HALF,
        };
        let (wi, hi, cell) = (w as i32, h as i32, CELL as i32);
        let mut t = Terrain::new(w, h, ctx.materials);
        let water = ctx.params.water_level.clamp(Fx::ZERO, Fx::from_ratio(1, 5));
        let hf = Fx::from_int(hi);
        t.water_level = hf - water * hf;
        t.border = BorderFlags::all();
        let wall = |cx: i32, cy: i32| -> i32 {
            let (cx, cy) = (cx.clamp(0, gw as i32 - 1), cy.clamp(0, gh as i32 - 1));
            g[cy as usize * gw + cx as usize] as i32
        };
        t.fill_with(|x, y| {
            // Bilinear over cell centres, in 1/64ths.
            let (px, py) = (x - cell / 2, y - cell / 2);
            let (cx, cy) = (px.div_euclid(cell), py.div_euclid(cell));
            let (fx, fy) = (
                px.rem_euclid(cell) * 64 / cell,
                py.rem_euclid(cell) * 64 / cell,
            );
            let top = wall(cx, cy) * (64 - fx) + wall(cx + 1, cy) * fx;
            let bot = wall(cx, cy + 1) * (64 - fx) + wall(cx + 1, cy + 1) * fx;
            let v = top * (64 - fy) + bot * fy; // 0..4096
                                                // Noise only matters near a wall's edge; skip it deep inside rock or air.
            let jitter = if (600..3500).contains(&v) {
                (fbm_2d(
                    edge_seed,
                    Fx::from_ratio(x as i64, 48),
                    Fx::from_ratio(y as i64, 48),
                    oct,
                ) * 700)
                    .floor_int() as i32
            } else {
                0
            };
            if v + jitter > 2048 {
                let near_border = x < 24 || y < 24 || x >= wi - 24;
                if y > hi - hi / 8 || near_border {
                    m::ROCK
                } else {
                    m::SOIL
                }
            } else {
                m::AIR
            }
        });
        t
    }
}
