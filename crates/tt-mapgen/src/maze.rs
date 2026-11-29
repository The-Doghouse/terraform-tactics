//! `maze` (§6.1): a thick-walled maze.
//!
//! A recursive-backtracker (randomised depth-first) maze on `cellSize`-px cells gives one
//! path between any two cells. `braidPct` of the dead ends then get an extra wall knocked
//! out, creating loops so it is less of a corridor crawl. Walls are a quarter of a cell
//! thick (soil over a rock core). The border is closed, so everything is anchored (§5.2).

use crate::params::{ParamDef, ParamKind, ParamSchema};
use crate::{GenContext, MapGenerator};
use alloc::vec;
use alloc::vec::Vec;
use tt_fixed::Fx;
use tt_rng::Pcg64;
use tt_terrain::{materials as m, BorderFlags, Terrain};

/// Generator id.
pub const ID: &str = "maze";

/// The `maze` generator.
#[derive(Clone, Copy, Debug, Default)]
pub struct Maze;

static SCHEMA: ParamSchema = ParamSchema {
    params: &[
        ParamDef {
            key: "cellSize",
            description: "Corridor pitch, px (corridors are three quarters of it).",
            kind: ParamKind::Int {
                min: 56,
                max: 256,
                default: 96,
            },
        },
        ParamDef {
            key: "braidPct",
            description: "Share of dead ends opened into loops.",
            kind: ParamKind::Fx {
                min: Fx::ZERO,
                max: Fx::ONE,
                default: Fx::HALF,
            },
        },
    ],
};

const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

impl MapGenerator for Maze {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Maze"
    }

    fn params_schema(&self) -> &'static ParamSchema {
        &SCHEMA
    }

    fn generate(&self, ctx: &GenContext<'_>, rng: &mut Pcg64) -> Terrain {
        let (w, h) = ctx.params.size.dims();
        let (wi, hi) = (w as i32, h as i32);
        let cell = ctx.custom.int("cellSize") as i32;
        let wall = (cell / 4).max(12);
        let (gw, gh) = (((wi - wall) / cell).max(2), ((hi - wall) / cell).max(2));
        // open[c] bit d: passage from cell c in DIRS[d].
        let mut open = vec![0u8; (gw * gh) as usize];
        let idx = |x: i32, y: i32| (y * gw + x) as usize;
        let mut seen = vec![false; (gw * gh) as usize];
        let mut stack: Vec<(i32, i32)> = vec![(0, gh - 1)];
        seen[idx(0, gh - 1)] = true;
        while let Some(&(x, y)) = stack.last() {
            let mut choices: Vec<usize> = Vec::new();
            for (d, (dx, dy)) in DIRS.iter().enumerate() {
                let (nx, ny) = (x + dx, y + dy);
                if nx >= 0 && ny >= 0 && nx < gw && ny < gh && !seen[idx(nx, ny)] {
                    choices.push(d);
                }
            }
            if choices.is_empty() {
                stack.pop();
                continue;
            }
            let d = choices[rng.below(choices.len() as u64) as usize];
            let (nx, ny) = (x + DIRS[d].0, y + DIRS[d].1);
            open[idx(x, y)] |= 1 << d;
            open[idx(nx, ny)] |= 1 << (d ^ 1);
            seen[idx(nx, ny)] = true;
            stack.push((nx, ny));
        }
        // Braid: open one more wall in some dead ends.
        let braid = ctx.custom.fx("braidPct");
        for y in 0..gh {
            for x in 0..gw {
                if open[idx(x, y)].count_ones() != 1 || rng.unit() >= braid {
                    continue;
                }
                let walls: Vec<usize> = (0..4)
                    .filter(|&d| {
                        let (nx, ny) = (x + DIRS[d].0, y + DIRS[d].1);
                        open[idx(x, y)] & (1 << d) == 0 && nx >= 0 && ny >= 0 && nx < gw && ny < gh
                    })
                    .collect();
                if let Some(&d) = walls.get(rng.below(walls.len().max(1) as u64) as usize) {
                    let (nx, ny) = (x + DIRS[d].0, y + DIRS[d].1);
                    open[idx(x, y)] |= 1 << d;
                    open[idx(nx, ny)] |= 1 << (d ^ 1);
                }
            }
        }
        let (ox, oy) = ((wi - gw * cell - wall) / 2, (hi - gh * cell - wall) / 2);
        let mut t = Terrain::new(w, h, ctx.materials);
        let hf = Fx::from_int(hi);
        // Water stays under the maze floor, so no corridor is flooded.
        let water = ctx
            .params
            .water_level
            .clamp(Fx::ZERO, Fx::from_ratio(1, 10));
        let floor = Fx::from_int(oy + gh * cell + wall);
        t.water_level = (hf - water * hf).max(floor);
        t.border = BorderFlags::all();
        t.fill_with(|x, y| {
            let (lx, ly) = (x - ox - wall, y - oy - wall);
            let solid = if lx < 0 || ly < 0 || lx >= gw * cell || ly >= gh * cell {
                true
            } else {
                let (cx, cy) = (lx / cell, ly / cell);
                let (fx, fy) = (lx % cell, ly % cell);
                let o = open[idx(cx, cy)];
                // Inside a cell: the corridor is [0, cell − wall) on each axis; the last
                // `wall` px are the wall to the next cell, open where there is a passage.
                let in_x = fx < cell - wall;
                let in_y = fy < cell - wall;
                match (in_x, in_y) {
                    (true, true) => false,
                    (false, true) => o & 1 == 0, // wall to the right (+x)
                    (true, false) => o & 4 == 0, // wall below (+y)
                    // A pillar stands only where a wall meets it; a lone pillar would float.
                    (false, false) => {
                        let below = if cy + 1 < gh {
                            open[idx(cx, cy + 1)] & 1 == 0
                        } else {
                            true
                        };
                        let right = if cx + 1 < gw {
                            open[idx(cx + 1, cy)] & 4 == 0
                        } else {
                            true
                        };
                        o & 1 == 0 || o & 4 == 0 || below || right
                    }
                }
            };
            if !solid {
                m::AIR
            } else if x < 24 || y < 24 || x >= wi - 24 || y >= hi - 24 {
                m::ROCK
            } else {
                m::SOIL
            }
        });
        t
    }
}
