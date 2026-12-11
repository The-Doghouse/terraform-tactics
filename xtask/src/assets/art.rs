//! Procedural placeholder art (CLAUDE.md §21): sprites and per-theme terrain tiles.
//!
//! Everything is drawn from code with fixed seeds, so the output is reproducible and can be
//! regenerated instead of committed. Swap in real art by dropping PNGs with the same region
//! names into the pipeline later; the metadata format does not change.

use super::canvas::*;
use super::pack::Item;
use std::collections::BTreeMap;
use std::f32::consts::{PI, TAU};
use tt_proto::atlas::Animation;

const INK: Rgba = hex(0x1c1410);

thread_local! {
    /// Pixels per world px for the sprites being drawn (#438): set by [`sprites_at`].
    static SCALE: std::cell::Cell<u32> = const { std::cell::Cell::new(1) };
}

/// A `w` × `h` world-px sprite canvas at the current [`SCALE`].
fn canvas(w: u32, h: u32) -> Canvas {
    Canvas::scaled(w, h, SCALE.with(|s| s.get()))
}

/// Run `f` with sprites drawn at `scale` pixels per world px.
fn at_scale<T>(scale: u32, f: impl FnOnce() -> T) -> T {
    let before = SCALE.with(|s| s.replace(scale));
    let out = f();
    SCALE.with(|s| s.set(before));
    out
}

/// A packed image; `pivot` is in drawing units (world px), scaled with the canvas.
fn item(name: &str, img: Canvas, pivot: [i32; 2]) -> Item {
    let k = img.scale() as i32;
    Item {
        name: name.into(),
        img,
        pivot: [pivot[0] * k, pivot[1] * k],
        tint: false,
        tile: false,
    }
}

fn tinted(mut it: Item) -> Item {
    it.tint = true;
    it
}

/// Left-lit vertical shading between `light` and `dark` across `[x0, x1]`.
fn lit(light: Rgba, dark: Rgba, x0: f32, x1: f32) -> impl Fn(f32, f32) -> Rgba {
    move |x, _| mix(light, dark, (x - x0) / (x1 - x0))
}

// ------------------------------------------------------------------------------ worms

/// Pose parameters for one unit frame (32 × 32, facing right, feet at the bottom). The
/// atlas still calls the frames `worm/…`; the art is a mole (#403).
#[derive(Clone, Copy)]
struct Pose {
    bob: f32,     // body top offset, px (+ = lower)
    stretch: f32, // extra body length, px
    tail: f32,    // tail tip x offset
    eyes: Eyes,
    mouth: bool,             // an open "O" mouth (hurt, falling to its death)
    lean: f32,               // radians, + leans forward
    paw: Option<(f32, f32)>, // the paw's centre relative to the head's (#516), else in front
}

#[derive(Clone, Copy, PartialEq)]
enum Eyes {
    Open,
    Blink,
    /// Screwed shut: hurt, recoil.
    Squint,
    /// Crosses: dying.
    Cross,
}

/// A mole (#403), facing right: a plump body of dark velvet fur, a pink snout and nose,
/// a big pink digging paw in front, a pink foot and a stubby tail. The pose bends and
/// squashes it the way it did the worm, so every frame keeps its meaning.
fn mole(p: Pose) -> Canvas {
    mole_at(p, SCALE.with(|s| s.get()))
}

/// [`mole`] at `scale` pixels per unit.
/// A flak vest over a mole's body (#739, the owner's "bulletproof vests"): olive plates
/// with a collar, two chest pouches and a webbing belt, from just under the head to the
/// hips. `base` is the bottom of the body's axis and `head` its top, as in [`mole_at`];
/// the body is a capsule of radius 7 between them.
fn vest(c: &mut Canvas, base: (f32, f32), head: (f32, f32)) {
    let (top, bot) = (head.1 + 4.4, base.1 + 3.4);
    let shell = move |x: f32, y: f32| {
        capsule(base.0, base.1, head.0, head.1, 7.35)(x, y)
            .max(top - y)
            .max(y - bot)
    };
    c.shape(
        shell,
        INK,
        0.9,
        lit(hex(0x8a8a56), hex(0x3a3c22), 7.0, 22.0),
    );
    // The collar: a padded roll along the top edge.
    c.fill(
        move |x, y| {
            capsule(base.0 - 6.4, top + 0.9, base.0 + 6.4, top + 0.9, 0.9)(x, y).max(shell(x, y))
        },
        |_, _| [0.16, 0.17, 0.09, 0.55],
    );
    // Stitched plate seams down the front.
    for k in [-2.6f32, 2.2] {
        c.fill(
            capsule(base.0 + k, top + 2.4, base.0 + k * 1.05, bot - 2.2, 0.22),
            |_, _| [0.12, 0.12, 0.06, 0.45],
        );
    }
    // Two magazine pouches with flaps, on the front.
    for (px, py) in [(base.0 + 3.7, base.1 - 2.2), (base.0 + 0.4, base.1 - 2.0)] {
        c.shape(
            rbox(px, py, 1.55, 2.0, 0.5),
            INK,
            0.55,
            lit(hex(0x9a9862), hex(0x4a4a2a), px - 1.6, px + 1.6),
        );
        c.fill(
            capsule(px - 1.3, py - 1.0, px + 1.3, py - 1.0, 0.3),
            |_, _| [0.14, 0.14, 0.07, 0.7],
        );
    }
    // The webbing belt and its buckle.
    c.fill(
        move |x, y| {
            capsule(base.0 - 7.0, bot - 1.0, base.0 + 7.0, bot - 1.0, 0.95)(x, y).max(shell(x, y))
        },
        |_, _| hex(0x2e2c1c),
    );
    c.shape(
        rbox(base.0 + 2.2, bot - 1.0, 0.9, 0.8, 0.2),
        INK,
        0.35,
        |_, _| hex(0xb8aa6a),
    );
}

/// A heavy brow over an eye at `(ex, ey)`, slanting down toward the snout (#739): a
/// soldier's set look, not a baby's wide stare.
fn brow(c: &mut Canvas, ex: f32, ey: f32) {
    // A heavy upper lid of fur over the top of the eye, its edge slanting down toward the
    // snout, so the eyes are set and narrowed rather than round and wide.
    let lid = move |x: f32, y: f32| y - (ey - 0.75 + 0.28 * (x - ex));
    c.fill(
        move |x, y| circle(ex, ey, 2.05)(x, y).max(lid(x, y)),
        |_, _| hex(0x5e4e44),
    );
    c.fill(
        move |x, y| circle(ex, ey, 2.0)(x, y).max(lid(x, y).abs() - 0.28),
        |_, _| INK,
    );
    c.fill(
        capsule(ex - 2.0, ey - 2.4, ex + 1.6, ey - 1.5, 0.72),
        |_, _| INK,
    );
}

fn mole_at(p: Pose, scale: u32) -> Canvas {
    let mut c = Canvas::scaled(32, 32, scale);
    let (light, dark) = (hex(0x8e7a6e), hex(0x3e302a));
    let (pink, pink_dark) = (hex(0xf2a6a6), hex(0xc86a72));
    let base = (14.0, 24.5);
    let top_y = 14.0 + p.bob - p.stretch;
    let head = (base.0 + (base.1 - top_y) * p.lean.sin(), top_y);
    // Tail first, behind the body; `tail` swings it.
    c.shape(
        capsule(
            base.0 - 5.0,
            base.1 + 1.5,
            base.0 - 9.0 - 0.6 * p.tail,
            base.1 - 0.5,
            1.1,
        ),
        INK,
        0.8,
        |_, _| pink,
    );
    let body = capsule(base.0, base.1, head.0, head.1, 7.0);
    c.shape(body, INK, 1.2, lit(light, dark, 6.0, 24.0));
    // Velvet sheen along the back.
    c.fill(
        capsule(base.0 - 4.0, base.1 - 2.0, head.0 - 3.5, head.1 + 2.0, 1.3),
        |_, _| [1.0, 0.95, 0.9, 0.22],
    );
    vest(&mut c, base, head);
    // Feet.
    c.shape(ellipse(base.0 + 2.5, 30.0, 2.6, 1.4), INK, 0.8, |_, _| pink);
    // Snout and nose, forward of the head.
    let (sx, sy) = (head.0 + 7.0, head.1 + 1.6);
    c.shape(
        capsule(head.0 + 3.5, head.1 + 1.0, sx, sy, 1.7),
        INK,
        0.8,
        lit(pink, pink_dark, head.0 + 3.0, sx + 2.0),
    );
    c.shape(circle(sx + 1.4, sy - 0.2, 1.4), INK, 0.6, |_, _| {
        hex(0xd2505e)
    });
    // Front digging paw with three claws.
    let (px, py) = p
        .paw
        .map_or((base.0 + 5.8 + 0.3 * p.stretch, base.1 - 1.0), |(x, y)| {
            (head.0 + x, head.1 + y)
        });
    c.shape(ellipse(px, py, 2.9, 2.2), INK, 0.8, |_, _| pink);
    for k in [-1.0f32, 0.0, 1.0] {
        c.fill(
            capsule(px + 2.0, py + k * 1.1, px + 3.6, py + k * 1.5, 0.45),
            |_, _| hex(0xf6f0e6),
        );
    }
    // Eyes above the snout, big enough to survive the 8-bit style's 2 × 2 blocks.
    for ex in [head.0 - 0.2, head.0 + 3.8] {
        let ey = head.1 - 2.0;
        match p.eyes {
            Eyes::Blink => c.fill(capsule(ex - 1.3, ey, ex + 1.3, ey, 0.55), |_, _| INK),
            Eyes::Squint => {
                c.fill(capsule(ex - 1.3, ey - 0.8, ex + 1.0, ey, 0.5), |_, _| INK);
                c.fill(capsule(ex - 1.3, ey + 0.8, ex + 1.0, ey, 0.5), |_, _| INK);
            }
            Eyes::Cross => {
                c.fill(
                    capsule(ex - 1.2, ey - 1.2, ex + 1.2, ey + 1.2, 0.45),
                    |_, _| INK,
                );
                c.fill(
                    capsule(ex - 1.2, ey + 1.2, ex + 1.2, ey - 1.2, 0.45),
                    |_, _| INK,
                );
            }
            Eyes::Open => {
                c.shape(circle(ex, ey, 1.9), INK, 0.7, |_, _| hex(0xffffff));
                c.fill(circle(ex + 0.7, ey + 0.2, 0.95), |_, _| INK);
            }
        }
        brow(&mut c, ex, ey);
    }
    if p.mouth {
        c.shape(
            ellipse(head.0 + 4.6, head.1 + 4.0, 1.1, 1.3),
            INK,
            0.5,
            |_, _| hex(0x5a1a1a),
        );
    }
    c
}

/// A packed image with a fractional pivot in drawing units.
fn item_f(name: &str, img: Canvas, pivot: [f32; 2]) -> Item {
    let k = img.scale() as f32;
    let mut it = item(name, img, [0, 0]);
    it.pivot = [(pivot[0] * k).round() as i32, (pivot[1] * k).round() as i32];
    it
}

/// Hats a team wears (#518), `hat/<id>`: on one canvas, the head a radius-7 circle centred
/// at (14.5, 19) (its crown at y = 12; the mole faces +x). The pivot is where the rig's eyes
/// pivot (`rig::HEAD`, 1 px ahead of the head's centre and 0.5 below), so the rig puts them
/// on like the bandage. Ids are `tt_content::team::HATS`.
fn hats(items: &mut Vec<Item>) {
    const W: u32 = 28;
    const H: u32 = 30;
    const PIVOT: [f32; 2] = [15.5, 19.5];
    let (cx, top) = (14.5, 12.0);
    let steel = |c: &mut Canvas, sdf: &dyn Fn(f32, f32) -> f32| {
        c.shape(sdf, INK, 0.7, lit(hex(0xdfe6ee), hex(0x6c7684), 6.0, 23.0));
    };
    let mut add = |name: &str, c: Canvas| items.push(item_f(&format!("hat/{name}"), c, PIVOT));

    // Pirates: a black tricorn with gold trim and a white skull.
    let mut c = canvas(W, H);
    c.shape(
        ellipse(cx, top + 1.0, 10.0, 2.4),
        INK,
        0.6,
        lit(hex(0x3a3036), hex(0x141014), 4.0, 25.0),
    );
    c.shape(
        rbox(cx, top - 2.6, 5.6, 3.2, 2.2),
        INK,
        0.6,
        lit(hex(0x3a3036), hex(0x141014), 9.0, 20.0),
    );
    c.fill(
        capsule(cx - 9.0, top + 0.6, cx + 9.0, top + 0.6, 0.5),
        |_, _| hex(0xd8b04a),
    );
    c.fill(circle(cx + 0.6, top - 2.6, 1.3), |_, _| hex(0xf4efe6));
    c.fill(
        capsule(cx - 0.6, top - 1.0, cx + 1.8, top - 1.0, 0.35),
        |_, _| hex(0xf4efe6),
    );
    add("tricorn", c);

    // Classic (#673): an olive-drab steel helmet with a brim, camouflage netting and a
    // chin strap: the default team goes to war.
    let mut c = canvas(W, H);
    let top = top - 2.6; // worn high, clear of the eyes
    c.fill(
        capsule(cx - 4.2, top + 5.0, cx - 2.6, top + 11.5, 0.45),
        |_, _| hex(0x4a3a24),
    );
    c.shape(
        |x, y| circle(cx, top + 6.4, 7.8)(x, y).max(y - (top + 4.6)),
        INK,
        0.7,
        lit(hex(0x7a8050), hex(0x2c3020), 6.0, 22.0),
    );
    c.shape(
        ellipse(cx - 0.4, top + 4.9, 9.6, 1.5),
        INK,
        0.6,
        lit(hex(0x6e7448), hex(0x262a1a), 4.0, 24.0),
    );
    for k in [-5.0f32, -2.0, 1.0, 4.0] {
        c.fill(
            capsule(
                cx + k,
                top - 1.2 + k.abs() * 0.25,
                cx + k + 2.6,
                top + 4.0,
                0.32,
            ),
            |_, _| hex(0x3a3c26),
        );
    }
    c.fill(
        capsule(cx - 6.0, top + 1.4, cx + 6.0, top + 1.4, 0.3),
        |_, _| hex(0x3a3c26),
    );
    add("army", c);

    // Robots: a riveted metal cap with an antenna and a glowing tip.
    let mut c = canvas(W, H);
    c.fill(capsule(cx, top - 0.5, cx, top - 7.0, 0.55), |_, _| {
        hex(0x5c6672)
    });
    steel(&mut c, &|x, y| {
        circle(cx, top + 6.0, 7.0)(x, y).max(y - (top + 3.0))
    });
    for k in [-4.0f32, 0.0, 4.0] {
        c.fill(circle(cx + k, top + 1.6, 0.5), |_, _| hex(0x3a424c));
    }
    c.shape(circle(cx, top - 7.6, 1.6), INK, 0.5, |_, _| {
        [2.4, 0.5, 0.4, 1.0]
    });
    add("antenna", c);

    // Knights: a steel helmet with a nose guard and a red plume.
    let mut c = canvas(W, H);
    c.shape(
        capsule(cx - 1.0, top - 0.5, cx - 6.5, top + 1.0, 1.8),
        INK,
        0.6,
        lit(hex(0xe0484a), hex(0x8a1c22), 7.0, 14.0),
    );
    steel(&mut c, &|x, y| {
        circle(cx, top + 6.5, 7.6)(x, y).max(y - (top + 3.6))
    });
    c.shape(
        capsule(cx + 5.2, top + 2.0, cx + 5.2, top + 6.6, 0.7),
        INK,
        0.5,
        |_, _| hex(0xb8c0ca),
    );
    c.fill(
        capsule(cx - 6.8, top + 3.2, cx + 6.8, top + 3.2, 0.45),
        |_, _| hex(0x8a94a0),
    );
    add("helmet", c);

    // Ninjas: a dark headband knotted at the back, with a metal plate in front.
    let mut c = canvas(W, H);
    let band = hex(0x22263a);
    for (ex, ey) in [(cx - 11.5, top + 8.0), (cx - 11.0, top + 11.5)] {
        c.shape(
            capsule(cx - 6.6, top + 5.6, ex, ey, 0.8),
            INK,
            0.4,
            |_, _| band,
        );
    }
    c.shape(
        capsule(cx - 7.0, top + 5.8, cx + 6.6, top + 4.6, 1.3),
        INK,
        0.5,
        |_, _| band,
    );
    c.shape(
        rbox(cx + 3.6, top + 4.9, 2.0, 1.1, 0.4),
        INK,
        0.4,
        lit(hex(0xdde3ea), hex(0x8a96a2), 0.0, 28.0),
    );
    add("headband", c);

    // Chefs: a tall white toque, pleated, on a band.
    let mut c = canvas(W, H);
    let white = lit(hex(0xffffff), hex(0xcfd2d8), 6.0, 23.0);
    let puff = move |x: f32, y: f32| {
        circle(cx - 3.0, top - 6.0, 3.6)(x, y)
            .min(circle(cx, top - 8.0, 4.0)(x, y))
            .min(circle(cx + 3.0, top - 6.0, 3.6)(x, y))
            .min(rbox(cx, top - 3.0, 4.6, 3.6, 1.0)(x, y))
    };
    c.shape(puff, INK, 0.6, &white);
    for k in [-2.2f32, 0.0, 2.2] {
        c.fill(
            capsule(cx + k, top - 5.5, cx + k * 1.1, top - 0.6, 0.25),
            |_, _| [0.6, 0.62, 0.7, 0.5],
        );
    }
    c.shape(rbox(cx, top + 1.0, 5.4, 1.5, 0.6), INK, 0.6, &white);
    add("toque", c);

    // Astronauts: a glass bubble over the whole head, a highlight and a collar.
    let mut c = canvas(W, H);
    let (gx, gy, gr) = (cx, top + 7.0, 9.4);
    c.fill(
        |x, y| circle(gx, gy, gr)(x, y).abs() - 0.45,
        |_, _| [0.25, 0.3, 0.38, 0.9],
    );
    c.fill(circle(gx, gy, gr - 0.3), |_, _| [0.7, 0.88, 1.0, 0.18]);
    c.fill(
        |x, y| {
            circle(gx, gy, gr - 2.4)(x, y)
                .abs()
                .max(-(gx - 1.0 - x))
                .max(-(gy - 2.0 - y))
                - 0.6
        },
        |_, _| [1.0, 1.0, 1.0, 0.65],
    );
    c.shape(
        capsule(gx - 7.2, gy + 6.6, gx + 7.2, gy + 6.6, 1.2),
        INK,
        0.5,
        lit(hex(0xf4f6f8), hex(0x9aa4b0), 0.0, 28.0),
    );
    add("space_helmet", c);

    // Vikings: an iron cap with two curling horns.
    let mut c = canvas(W, H);
    let horn = lit(hex(0xf4ead2), hex(0xb6a27a), 0.0, 28.0);
    for side in [-1.0f32, 1.0] {
        let (x0, x1, x2) = (cx + side * 5.6, cx + side * 9.6, cx + side * 9.8);
        c.shape(capsule(x0, top + 1.6, x1, top - 2.4, 1.5), INK, 0.6, &horn);
        c.shape(capsule(x1, top - 2.4, x2, top - 6.4, 0.9), INK, 0.6, &horn);
    }
    steel(&mut c, &|x, y| {
        circle(cx, top + 6.0, 7.2)(x, y).max(y - (top + 3.4))
    });
    c.fill(capsule(cx, top - 1.0, cx, top + 3.2, 0.45), |_, _| {
        hex(0x8a94a0)
    });
    add("horns", c);

    // Spares for the team editor: a crown, a top hat, a cowboy hat and a beanie.
    let mut c = canvas(W, H);
    let gold = lit(hex(0xffe27a), hex(0xb8862a), 6.0, 23.0);
    c.shape(
        move |x, y| {
            let base = rbox(cx, top - 0.4, 5.6, 1.8, 0.4)(x, y);
            let spikes = [-4.2f32, 0.0, 4.2]
                .iter()
                .map(|k| capsule(cx + k, top - 1.0, cx + k, top - 5.2, 1.1)(x, y))
                .fold(f32::MAX, f32::min);
            base.min(spikes)
        },
        INK,
        0.6,
        &gold,
    );
    for (k, col) in [(-4.2f32, 0xe0403c), (0.0, 0x3c7de0), (4.2, 0x3cc070)] {
        c.fill(circle(cx + k, top - 5.0, 0.9), move |_, _| hex(col));
    }
    add("crown", c);

    let mut c = canvas(W, H);
    let felt = lit(hex(0x3a3640), hex(0x121016), 8.0, 21.0);
    c.shape(ellipse(cx, top + 1.0, 8.0, 1.6), INK, 0.6, &felt);
    c.shape(rbox(cx, top - 4.0, 4.4, 5.0, 0.6), INK, 0.6, &felt);
    c.fill(rbox(cx, top - 0.6, 4.4, 1.0, 0.2), |_, _| hex(0xa2283a));
    add("top_hat", c);

    let mut c = canvas(W, H);
    let leather = lit(hex(0xb88454), hex(0x6a4424), 4.0, 25.0);
    c.shape(ellipse(cx, top + 1.0, 11.0, 1.8), INK, 0.6, &leather);
    c.shape(
        move |x, y| {
            rbox(cx, top - 2.6, 5.0, 3.2, 2.4)(x, y).max(-(circle(cx, top - 7.2, 2.0)(x, y)))
        },
        INK,
        0.6,
        &leather,
    );
    c.fill(rbox(cx, top - 0.4, 5.0, 0.8, 0.2), |_, _| hex(0x3a2414));
    add("cowboy", c);

    let mut c = canvas(W, H);
    let knit = lit(hex(0xe2544a), hex(0x8e2a26), 6.0, 23.0);
    c.shape(
        move |x, y| circle(cx, top + 4.0, 7.2)(x, y).max(y - (top + 3.0)),
        INK,
        0.6,
        &knit,
    );
    c.shape(
        rbox(cx, top + 2.8, 7.4, 1.4, 0.7),
        INK,
        0.6,
        lit(hex(0xf4efe6), hex(0xc8c0b0), 6.0, 23.0),
    );
    c.shape(
        circle(cx - 0.5, top - 3.6, 2.0),
        INK,
        0.5,
        lit(hex(0xf4efe6), hex(0xc8c0b0), 11.0, 17.0),
    );
    for k in [-4.5f32, -1.5, 1.5, 4.5] {
        c.fill(
            capsule(cx + k, top - 1.0, cx + k * 1.1, top + 1.2, 0.25),
            |_, _| [0.4, 0.1, 0.1, 0.45],
        );
    }
    add("beanie", c);
}

/// The mole as a rig of parts (#442), each drawn on its own so the scene can move, turn and
/// squash it continuously. Geometry matches [`mole_at`] at rest; positions in the scene's
/// rig (`tt_render::rig`) are relative to the feet at `(15, 31)` of that drawing.
fn mole_rig(items: &mut Vec<Item>) {
    let (light, dark) = (hex(0x8e7a6e), hex(0x3e302a));
    let (pink, pink_dark) = (hex(0xf2a6a6), hex(0xc86a72));
    // Body, head, snout and nose; pivot at the bottom of the body, (14, 31.5).
    let mut body = canvas(32, 34);
    let (bx, by, hy) = (14.0, 26.5, 16.0);
    let shape = capsule(bx, by, bx, hy, 7.0);
    body.shape(shape, INK, 1.2, lit(light, dark, 6.0, 24.0));
    body.fill(
        capsule(bx - 4.0, by - 2.0, bx - 3.5, hy + 2.0, 1.3),
        |_, _| [1.0, 0.95, 0.9, 0.22],
    );
    let (sx, sy) = (bx + 7.0, hy + 1.6);
    body.shape(
        capsule(bx + 3.5, hy + 1.0, sx, sy, 1.7),
        INK,
        0.8,
        lit(pink, pink_dark, bx + 3.0, sx + 2.0),
    );
    body.shape(circle(sx + 1.4, sy - 0.2, 1.4), INK, 0.6, |_, _| {
        hex(0xd2505e)
    });
    items.push(item_f("mole/body", body, [bx, by + 7.0]));
    // The flak vest (#739), drawn on the body's canvas with its pivot, so it leans, bobs and
    // squashes with it; and a chest patch in white for the team's colour.
    let mut kit = canvas(32, 34);
    vest(&mut kit, (bx, by), (bx, hy));
    items.push(item_f("mole/vest", kit, [bx, by + 7.0]));
    let mut patch = canvas(32, 34);
    patch.shape(
        rbox(bx - 3.4, hy + 7.4, 1.5, 1.15, 0.3),
        INK,
        0.4,
        |_, _| hex(0xffffff),
    );
    items.push(item_f("mole/vest/patch", patch, [bx, by + 7.0]));
    // Tail, pivot at its root.
    let mut tail = canvas(12, 6);
    tail.shape(capsule(10.0, 3.5, 2.0, 2.0, 1.1), INK, 0.8, |_, _| pink);
    items.push(item_f("mole/tail", tail, [10.0, 3.5]));
    // A foot, pivot at its sole's centre.
    let mut foot = canvas(8, 5);
    foot.shape(ellipse(4.0, 2.5, 2.6, 1.4), INK, 0.8, |_, _| pink);
    items.push(item_f("mole/foot", foot, [4.0, 2.5]));
    // The front digging paw with three claws, pivot at its palm.
    let mut paw = canvas(10, 8);
    let (px, py) = (4.0, 4.0);
    paw.shape(ellipse(px, py, 2.9, 2.2), INK, 0.8, |_, _| pink);
    for k in [-1.0f32, 0.0, 1.0] {
        paw.fill(
            capsule(px + 2.0, py + k * 1.1, px + 3.6, py + k * 1.5, 0.45),
            |_, _| hex(0xf6f0e6),
        );
    }
    items.push(item_f("mole/paw", paw, [px, py]));
    // Eyes, pivot at the head's centre (the eyes sit 2 above it, 4 apart).
    for (name, eyes) in [
        ("open", Eyes::Open),
        ("blink", Eyes::Blink),
        ("squint", Eyes::Squint),
        ("cross", Eyes::Cross),
    ] {
        let mut c = canvas(12, 8);
        let (hx, hy) = (3.2, 6.0);
        for ex in [hx - 0.2, hx + 3.8] {
            let ey = hy - 2.0;
            match eyes {
                Eyes::Blink => c.fill(capsule(ex - 1.3, ey, ex + 1.3, ey, 0.55), |_, _| INK),
                Eyes::Squint => {
                    c.fill(capsule(ex - 1.3, ey - 0.8, ex + 1.0, ey, 0.5), |_, _| INK);
                    c.fill(capsule(ex - 1.3, ey + 0.8, ex + 1.0, ey, 0.5), |_, _| INK);
                }
                Eyes::Cross => {
                    c.fill(
                        capsule(ex - 1.2, ey - 1.2, ex + 1.2, ey + 1.2, 0.45),
                        |_, _| INK,
                    );
                    c.fill(
                        capsule(ex - 1.2, ey + 1.2, ex + 1.2, ey - 1.2, 0.45),
                        |_, _| INK,
                    );
                }
                Eyes::Open => {
                    c.shape(circle(ex, ey, 1.9), INK, 0.7, |_, _| hex(0xffffff));
                    c.fill(circle(ex + 0.7, ey + 0.2, 0.95), |_, _| INK);
                    // A catch-light, so the eyes look wet and alive.
                    c.fill(circle(ex + 0.3, ey - 0.5, 0.45), |_, _| {
                        [1.0, 1.0, 1.0, 0.9]
                    });
                }
            }
            if eyes != Eyes::Cross {
                brow(&mut c, ex, ey);
            }
        }
        items.push(item_f(&format!("mole/eyes/{name}"), c, [hx, hy]));
    }
    // Open eyes in two parts, so the pupils can look about (#516): the whites, and the
    // pupils centred in them (the rig shifts them, by default 0.8 forward and 0.2 down).
    {
        let (hx, hy) = (3.2, 6.0);
        let mut white = canvas(12, 8);
        let mut pupils = canvas(12, 8);
        for ex in [hx - 0.2, hx + 3.8] {
            let ey = hy - 2.0;
            white.shape(circle(ex, ey, 1.9), INK, 0.7, |_, _| hex(0xffffff));
            brow(&mut white, ex, ey);
            pupils.fill(circle(ex, ey, 0.95), |_, _| INK);
            pupils.fill(circle(ex - 0.5, ey - 0.7, 0.45), |_, _| {
                [1.0, 1.0, 1.0, 0.9]
            });
        }
        items.push(item_f("mole/eyes/white", white, [hx, hy]));
        items.push(item_f("mole/pupils", pupils, [hx, hy]));
    }
    // A bandage wrapped over the head of a hurt mole (#516), pivot at the head's centre.
    let mut bandage = canvas(16, 12);
    let (cx, cy) = (8.0, 8.0);
    let cream = hex(0xf1e6cf);
    bandage.shape(
        capsule(cx - 6.2, cy - 2.2, cx + 1.8, cy - 6.6, 1.35),
        INK,
        0.6,
        lit(cream, hex(0xc9b896), cx - 6.0, cx + 2.0),
    );
    for k in [-2.5f32, 0.0] {
        let (x, y) = (cx - 2.2 + k, cy - 4.4 - k * 0.55);
        bandage.fill(capsule(x - 0.5, y - 1.0, x + 0.5, y + 1.0, 0.25), |_, _| {
            [0.55, 0.45, 0.35, 0.6]
        });
    }
    // A small red cross on the dressing.
    let (rx, ry) = (cx - 2.6, cy - 4.0);
    bandage.fill(capsule(rx - 0.8, ry, rx + 0.8, ry, 0.3), |_, _| {
        hex(0xc8323c)
    });
    bandage.fill(capsule(rx, ry - 0.8, rx, ry + 0.8, 0.3), |_, _| {
        hex(0xc8323c)
    });
    items.push(item_f("mole/bandage", bandage, [cx, cy]));
    // A field radio for air strikes and call-ins (#516), lying along +x (the rig stands it
    // up), pivot at the box's centre.
    let mut radio = canvas(13, 8);
    radio.fill(capsule(7.5, 2.8, 12.4, 1.4, 0.45), |_, _| INK);
    radio.fill(circle(12.4, 1.4, 0.7), |_, _| INK);
    radio.shape(
        rbox(4.5, 4.0, 3.6, 2.7, 0.7),
        INK,
        0.7,
        lit(hex(0xb4c07a), hex(0x5a6438), 1.0, 8.0),
    );
    for k in [-1.2f32, 0.0, 1.2] {
        radio.fill(capsule(3.0 + k, 2.6, 3.0 + k, 5.4, 0.3), |_, _| {
            [0.12, 0.14, 0.08, 0.8]
        });
    }
    radio.fill(circle(6.6, 2.6, 0.7), |_, _| [1.6, 0.35, 0.25, 1.0]);
    items.push(item_f("mole/radio", radio, [4.5, 4.0]));
    // An open "O" mouth, pivot at the head's centre (it sits 4.6 right, 4 below).
    let mut mouth = canvas(6, 6);
    mouth.shape(ellipse(3.0, 3.0, 1.1, 1.3), INK, 0.5, |_, _| hex(0x5a1a1a));
    items.push(item_f("mole/mouth", mouth, [3.0 - 4.6, 3.0 - 4.0]));
}

/// The intro's mole (#422), open-eyed and blinking, drawn six times the size of the
/// sprite so it stays sharp on the title card.
pub fn splash() -> Vec<Item> {
    let rest = Pose {
        bob: 0.0,
        stretch: 0.0,
        tail: 0.0,
        eyes: Eyes::Open,
        mouth: false,
        lean: 0.0,
        paw: None,
    };
    let blink = Pose {
        eyes: Eyes::Blink,
        ..rest
    };
    vec![
        item("splash/mole", mole_at(rest, 6), [16, 32]),
        item("splash/blink", mole_at(blink, 6), [16, 32]),
        item_f("splash/logo", logotype(), [100.0, 25.0]),
    ]
}

/// A convex polygon's approximate SDF (screen order, y down).
fn convex(pts: Vec<(f32, f32)>) -> impl Fn(f32, f32) -> f32 {
    move |x, y| {
        let n = pts.len();
        (0..n)
            .map(|i| {
                let (ax, ay) = pts[i];
                let (bx, by) = pts[(i + 1) % n];
                let (ex, ey) = (bx - ax, by - ay);
                let len = (ex * ex + ey * ey).sqrt().max(1e-6);
                ((x - ax) * ey - (y - ay) * ex) / len
            })
            .fold(f32::MIN, f32::max)
    }
}

type Sdf = Box<dyn Fn(f32, f32) -> f32>;

/// An axis box from `(x0, y0)` to `(x1, y1)` with corner radius `r`.
fn bx(x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> Sdf {
    Box::new(rbox(
        (x0 + x1) / 2.0,
        (y0 + y1) / 2.0,
        (x1 - x0) / 2.0,
        (y1 - y0) / 2.0,
        r,
    ))
}

/// One stencil letter of the logotype (#747) in a cell 14 units tall, and its width:
/// chunky strokes with the bridges a stencil leaves (thin gaps where strokes meet).
fn stencil_letter(ch: char) -> (Sdf, f32) {
    const S: f32 = 3.4; // stroke
    const G: f32 = 0.7; // bridge gap
    let union = |parts: Vec<Sdf>| -> Sdf {
        Box::new(move |x, y| parts.iter().map(|p| p(x, y)).fold(f32::MAX, f32::min))
    };
    let cut = |shape: Sdf, gaps: Vec<Sdf>| -> Sdf {
        Box::new(move |x, y| gaps.iter().fold(shape(x, y), |d, g| d.max(-g(x, y))))
    };
    let ring = |w: f32, r: f32| -> Sdf {
        let (o, i) = (bx(0.0, 0.0, w, 14.0, r), bx(S, S, w - S, 14.0 - S, 1.0));
        Box::new(move |x, y| o(x, y).max(-i(x, y)))
    };
    match ch {
        'T' => (
            cut(
                union(vec![
                    bx(0.0, 0.0, 11.0, S, 0.6),
                    bx(3.8, 0.0, 7.2, 14.0, 0.6),
                ]),
                vec![bx(3.0, S, 8.0, S + G, 0.0)],
            ),
            11.0,
        ),
        'E' | 'F' => {
            let mut parts = vec![
                bx(0.0, 0.0, S, 14.0, 0.6),
                bx(0.0, 0.0, 9.5, S, 0.6),
                bx(0.0, 5.3, 8.0, 5.3 + S, 0.6),
            ];
            if ch == 'E' {
                parts.push(bx(0.0, 14.0 - S, 9.5, 14.0, 0.6));
            }
            (cut(union(parts), vec![bx(S, -1.0, S + G, 15.0, 0.0)]), 9.5)
        }
        'R' => {
            let bowl = {
                let (o, i) = (
                    bx(0.0, 0.0, 10.5, 8.4, 3.4),
                    bx(S, S, 10.5 - S, 8.4 - S, 0.8),
                );
                Box::new(move |x: f32, y: f32| o(x, y).max(-i(x, y))) as Sdf
            };
            let leg: Sdf = Box::new(convex(vec![
                (4.8, 7.0),
                (8.4, 7.0),
                (11.0, 14.0),
                (7.2, 14.0),
            ]));
            (
                cut(
                    union(vec![bx(0.0, 0.0, S, 14.0, 0.6), bowl, leg]),
                    vec![bx(S, -1.0, S + G, 8.6, 0.0)],
                ),
                10.5,
            )
        }
        'A' => {
            let l: Sdf = Box::new(convex(vec![
                (4.3, 0.0),
                (7.2, 0.0),
                (3.5, 14.0),
                (0.0, 14.0),
            ]));
            let r: Sdf = Box::new(convex(vec![
                (4.8, 0.0),
                (7.7, 0.0),
                (12.0, 14.0),
                (8.5, 14.0),
            ]));
            (
                cut(
                    union(vec![l, r, bx(2.4, 8.2, 9.6, 8.2 + 2.8, 0.2)]),
                    vec![bx(5.65, -1.0, 6.35, 4.0, 0.0)],
                ),
                12.0,
            )
        }
        'O' => (
            cut(
                ring(11.0, 4.2),
                vec![
                    bx(5.15, -1.0, 5.85, S + 0.2, 0.0),
                    bx(5.15, 14.0 - S - 0.2, 5.85, 15.0, 0.0),
                ],
            ),
            11.0,
        ),
        'C' => (
            cut(
                ring(10.5, 4.2),
                vec![
                    bx(7.2, 4.6, 12.0, 9.4, 0.0),
                    bx(4.9, -1.0, 5.6, S + 0.2, 0.0),
                ],
            ),
            10.5,
        ),
        'M' => {
            let l: Sdf = Box::new(convex(vec![(0.0, 0.0), (3.6, 0.0), (8.7, 9.6), (5.3, 9.6)]));
            let r: Sdf = Box::new(convex(vec![
                (10.4, 0.0),
                (14.0, 0.0),
                (8.7, 9.6),
                (5.3, 9.6),
            ]));
            (
                cut(
                    union(vec![
                        bx(0.0, 0.0, S, 14.0, 0.6),
                        bx(14.0 - S, 0.0, 14.0, 14.0, 0.6),
                        l,
                        r,
                    ]),
                    vec![
                        bx(S, 2.0, S + G, 7.0, 0.0),
                        bx(14.0 - S - G, 2.0, 14.0 - S, 7.0, 0.0),
                    ],
                ),
                14.0,
            )
        }
        'I' => (bx(0.0, 0.0, S, 14.0, 0.6), S),
        'S' => (
            cut(
                union(vec![
                    bx(0.0, 0.0, 10.0, S, 1.6),
                    bx(0.0, 0.0, S, 7.0, 1.2),
                    bx(0.0, 5.3, 10.0, 5.3 + S, 1.2),
                    bx(10.0 - S, 7.0, 10.0, 14.0, 1.2),
                    bx(0.0, 14.0 - S, 10.0, 14.0, 1.6),
                ]),
                vec![
                    bx(S, -1.0, S + G, S + 0.2, 0.0),
                    bx(10.0 - S - G, 14.0 - S - 0.2, 10.0 - S, 15.0, 0.0),
                ],
            ),
            10.0,
        ),
        _ => (bx(0.0, 0.0, 0.0, 0.0, 0.0), 6.0),
    }
}

/// `text` as stencil letters, `k` units per letter unit, its top left at `(x0, y0)`.
fn stencil_word(text: &str, x0: f32, y0: f32, k: f32) -> (Sdf, f32) {
    let mut parts: Vec<(Sdf, f32)> = Vec::new();
    let mut x = 0.0;
    for ch in text.chars() {
        let (sdf, w) = stencil_letter(ch);
        parts.push((sdf, x));
        x += w + 1.6;
    }
    let width = (x - 1.6) * k;
    (
        Box::new(move |px, py| {
            let (u, v) = ((px - x0) / k, (py - y0) / k);
            parts
                .iter()
                .map(|(f, ox)| f(u - ox, v) * k)
                .fold(f32::MAX, f32::min)
        }),
        width,
    )
}

/// The logotype (#747, the north star: chaotic, goofy, epic): TERRAFORM in chunky stencil
/// letters over TACTICS between two bars, painted in the brand's warm orange worn to the
/// primer at the edges, outlined in ink, and extruded down and back into a dark block so
/// it has weight. 200 × 48 units, its centre the pivot.
fn logotype() -> Canvas {
    let mut c = Canvas::scaled(200, 50, 5);
    let (_, top_w) = stencil_word("TERRAFORM", 0.0, 2.0, 1.72);
    let x0 = (200.0 - top_w) / 2.0;
    let (top, _) = stencil_word("TERRAFORM", x0, 2.0, 1.72);
    let (_, low_w) = stencil_word("TACTICS", 0.0, 0.0, 0.92);
    let lx = (200.0 - low_w) / 2.0;
    let (low, _) = stencil_word("TACTICS", lx, 31.0, 0.92);
    let bars: Sdf = {
        let (a, b) = (
            bx(lx - 34.0, 35.6, lx - 6.0, 39.4, 0.6),
            bx(lx + low_w + 6.0, 35.6, lx + low_w + 34.0, 39.4, 0.6),
        );
        Box::new(move |x, y| a(x, y).min(b(x, y)))
    };
    let all = move |x: f32, y: f32| top(x, y).min(low(x, y)).min(bars(x, y));
    // The extrusion: the shape stepped down and back into a dark block.
    for i in (1..=10).rev() {
        let d = i as f32 * 0.22;
        let shade = mix(hex(0x3a200c), hex(0x170c04), i as f32 / 10.0);
        c.fill(|x, y| all(x - d, y - d * 1.2) - 0.9, move |_, _| shade);
    }
    // Ink outline, then the painted face.
    c.fill(|x, y| all(x, y) - 0.9, |_, _| INK);
    c.fill(&all, |x, y| {
        let t = (((y - 2.0) % 29.0) / 26.0).clamp(0.0, 1.0);
        let mut k = mix(hex(0xffc060), hex(0xd8661a), t);
        // A bevel of light along the top of each stroke.
        if all(x, y - 0.7) > 0.0 {
            k = mix(k, hex(0xfff0c8), 0.55);
        }
        // Worn paint: chips only along the edges show dark primer; a faint grime
        // mottles the face.
        let inside = -all(x, y);
        let n = tile_noise(x * 1.3, y * 1.3, 1024, 7);
        if inside < 1.1 && n > 0.7 {
            k = mix(k, hex(0x4a2410), 0.8);
        }
        let grime = tile_noise(x * 0.35, y * 0.35, 1024, 11);
        mix(k, hex(0x8a4012), (grime - 0.55).max(0.0) * 0.6)
    });
    c
}

/// Frames in the walk cycle (#409; the scene steps them by distance walked).
const WALK_FRAMES: usize = 8;
/// Frames from rest to a full breath (#409).
const BREATH_FRAMES: usize = 6;

impl Pose {
    const REST: Pose = Pose {
        bob: 0.0,
        stretch: 0.0,
        tail: 0.0,
        eyes: Eyes::Open,
        mouth: false,
        lean: 0.0,
        paw: None,
    };
}

fn worm_frames(items: &mut Vec<Item>, anims: &mut BTreeMap<String, Animation>) {
    let feet = [15, 31];
    let rest = Pose::REST;
    let mut add = |name: String, pose: Pose| items.push(item(&name, mole(pose), feet));
    add("worm/idle/0".into(), rest);
    add(
        "worm/idle/1".into(),
        Pose {
            eyes: Eyes::Blink,
            ..rest
        },
    );
    // Walk cycle (#409): eight frames, a bob, a tail swing and a body that stretches as
    // the paw reaches forward.
    for i in 0..WALK_FRAMES {
        let ph = i as f32 / WALK_FRAMES as f32 * TAU;
        add(
            format!("worm/walk/{i}"),
            Pose {
                bob: 1.5 * (1.0 - ph.cos()) * 0.5,
                stretch: 0.8 * ph.sin().max(0.0),
                tail: -2.5 * ph.sin(),
                lean: 0.12 + 0.06 * ph.sin(),
                ..rest
            },
        );
    }
    // Idle (#409): a slow breath, from rest to full, and a blink. The scene picks the
    // breath frame from a sine and blinks now and then.
    for i in 0..BREATH_FRAMES {
        let k = i as f32 / (BREATH_FRAMES - 1) as f32;
        add(
            format!("worm/breathe/{i}"),
            Pose {
                stretch: 1.0 * k,
                bob: -0.3 * k,
                tail: 0.6 * k,
                ..rest
            },
        );
    }
    add(
        "worm/blink".into(),
        Pose {
            eyes: Eyes::Blink,
            ..rest
        },
    );
    add(
        "worm/jump".into(),
        Pose {
            stretch: 3.0,
            tail: -3.0,
            lean: 0.2,
            ..rest
        },
    );
    add(
        "worm/fall".into(),
        Pose {
            bob: 2.0,
            tail: 2.0,
            lean: -0.15,
            ..rest
        },
    );
    // #331: expressive poses. Aim leans back when aiming up and forward when aiming down
    // (frames at -90, -45, 0, 45 and 90 degrees).
    for (i, aim) in [-90.0f32, -45.0, 0.0, 45.0, 90.0].iter().enumerate() {
        let k = aim / 90.0;
        add(
            format!("worm/aim/{i}"),
            Pose {
                lean: -0.3 * k,
                stretch: 1.0 + k.max(0.0),
                tail: -1.5 * k,
                ..rest
            },
        );
    }
    let poses = [
        // Kicked back by its own shot.
        (
            "worm/recoil",
            Pose {
                lean: -0.32,
                bob: 1.5,
                eyes: Eyes::Squint,
                ..rest
            },
        ),
        // Flinching from a hit.
        (
            "worm/hurt",
            Pose {
                lean: -0.25,
                bob: 2.5,
                eyes: Eyes::Squint,
                mouth: true,
                ..rest
            },
        ),
        // Squashed for a moment on landing.
        (
            "worm/land",
            Pose {
                bob: 3.5,
                stretch: -1.0,
                tail: 2.0,
                ..rest
            },
        ),
        // Hanging on a rope: stretched, tail dangling.
        (
            "worm/rope",
            Pose {
                stretch: 3.0,
                tail: -5.0,
                lean: 0.05,
                ..rest
            },
        ),
        // Leaning into the jetpack's thrust.
        (
            "worm/jetpack",
            Pose {
                lean: 0.35,
                tail: -4.0,
                stretch: 1.0,
                ..rest
            },
        ),
        // Dangling from a parachute.
        (
            "worm/parachute",
            Pose {
                stretch: 1.5,
                tail: 2.0,
                lean: -0.05,
                ..rest
            },
        ),
    ];
    for (name, pose) in poses {
        add(name.into(), pose);
    }
    // #516: cowering, reactions and emotes, the paw placed for each.
    let acts = [
        (
            "worm/cower",
            Pose {
                bob: 3.0,
                lean: -0.2,
                eyes: Eyes::Squint,
                mouth: true,
                tail: 2.0,
                paw: Some((1.0, -5.5)),
                ..rest
            },
        ),
        (
            "worm/cheer",
            Pose {
                stretch: 1.5,
                mouth: true,
                tail: -3.0,
                paw: Some((6.0, -6.0)),
                ..rest
            },
        ),
        (
            "worm/facepalm",
            Pose {
                bob: 1.0,
                lean: 0.18,
                eyes: Eyes::Blink,
                tail: 2.0,
                paw: Some((4.0, 0.5)),
                ..rest
            },
        ),
        (
            "worm/wave",
            Pose {
                mouth: true,
                lean: -0.05,
                paw: Some((7.0, -7.5)),
                ..rest
            },
        ),
        (
            "worm/laugh",
            Pose {
                lean: -0.18,
                eyes: Eyes::Squint,
                mouth: true,
                ..rest
            },
        ),
        (
            "worm/point",
            Pose {
                lean: 0.08,
                mouth: true,
                paw: Some((9.5, 4.0)),
                ..rest
            },
        ),
        (
            "worm/dance",
            Pose {
                lean: 0.25,
                tail: 4.0,
                eyes: Eyes::Squint,
                mouth: true,
                paw: Some((6.0, -7.0)),
                ..rest
            },
        ),
    ];
    for (name, pose) in acts {
        add(name.into(), pose);
    }
    // Dying: crossed eyes, wobbling as it sinks down into a heap.
    for i in 0..4 {
        let t = i as f32;
        add(
            format!("worm/die/{i}"),
            Pose {
                bob: 2.0 + 3.0 * t,
                lean: if i % 2 == 0 { 0.2 } else { -0.2 },
                tail: t,
                eyes: Eyes::Cross,
                mouth: i == 0,
                ..rest
            },
        );
    }
    // Drowning (#335): mouth open, flailing from side to side, reaching up.
    for i in 0..4 {
        let side = [0.35f32, 0.1, -0.35, -0.1][i];
        add(
            format!("worm/drown/{i}"),
            Pose {
                lean: side,
                stretch: 2.5,
                tail: -4.0 * side.signum(),
                mouth: true,
                eyes: if i % 2 == 0 { Eyes::Squint } else { Eyes::Open },
                ..rest
            },
        );
    }
    let anim = |frames: &[&str], frame_ms, looping| Animation {
        frames: frames.iter().map(|s| s.to_string()).collect(),
        frame_ms,
        looping,
    };
    anims.insert(
        "worm/idle".into(),
        anim(
            &["worm/idle/0", "worm/idle/0", "worm/idle/0", "worm/idle/1"],
            400,
            true,
        ),
    );
    anims.insert(
        "worm/drown".into(),
        anim(
            &[
                "worm/drown/0",
                "worm/drown/1",
                "worm/drown/2",
                "worm/drown/3",
            ],
            120,
            true,
        ),
    );
    anims.insert(
        "worm/die".into(),
        anim(
            &["worm/die/0", "worm/die/1", "worm/die/2", "worm/die/3"],
            110,
            false,
        ),
    );
    let walk: Vec<String> = (0..WALK_FRAMES).map(|i| format!("worm/walk/{i}")).collect();
    let walk: Vec<&str> = walk.iter().map(String::as_str).collect();
    anims.insert("worm/walk".into(), anim(&walk, 45, true));
}

// -------------------------------------------------------------------------- projectiles

fn rocket(body: Rgba, nose: Rgba) -> Canvas {
    rocket_banded(body, nose, hex(0xc8a83a))
}

/// A rocket (faces +x): gunmetal fins, a matte body lit from above with a painted band
/// behind the warhead, and a nose cone (#746: issued ordnance, not a toy).
fn rocket_banded(body: Rgba, nose: Rgba, band: Rgba) -> Canvas {
    let mut c = canvas(24, 12);
    // Fins, a darker one behind.
    c.shape(rbox(4.5, 6.0, 3.0, 5.0, 1.0), INK, 0.8, |_, y| {
        mix(hex(0x5a5e62), hex(0x26292c), (y - 1.0) / 10.0)
    });
    // Body: lit from above (y), not left to right, so it reads as a cylinder.
    c.shape(capsule(4.0, 6.0, 16.0, 6.0, 3.0), INK, 0.9, move |_, y| {
        let t = ((y - 3.0) / 6.0).clamp(0.0, 1.0);
        mix(mix(body, hex(0xf0ead8), 0.28), mix(body, INK, 0.45), t)
    });
    // A seam and the band.
    c.fill(rbox(7.6, 6.0, 0.25, 2.9, 0.0), |_, _| mix(body, INK, 0.5));
    c.fill(rbox(12.4, 6.0, 0.8, 2.95, 0.1), move |_, y| {
        mix(band, mix(band, INK, 0.5), ((y - 3.0) / 6.0).clamp(0.0, 1.0))
    });
    // The nose: an ogive cone.
    c.shape(
        |x, y| {
            circle(16.0, 6.0, 3.0)(x, y)
                .max(-(x - 15.0))
                .min(capsule(16.0, 6.0, 19.6, 6.0, 1.6)(x, y))
        },
        INK,
        0.6,
        move |_, y| {
            mix(
                mix(nose, hex(0xffffff), 0.2),
                mix(nose, INK, 0.4),
                (y - 3.0) / 6.0,
            )
        },
    );
    c
}

/// A drab sphere-ish round lit from the upper left, with only a faint sheen (#746: no
/// candy highlights).
fn drab(
    c: &mut Canvas,
    sdf: impl Fn(f32, f32) -> f32,
    light: Rgba,
    dark: Rgba,
    x0: f32,
    y0: f32,
    span: f32,
) {
    c.shape(sdf, INK, 0.85, move |x, y| {
        mix(light, dark, (((x - x0) + (y - y0)) / span).clamp(0.0, 1.0))
    });
}

fn ball(r: f32, size: u32, light: Rgba, dark: Rgba) -> Canvas {
    let mut c = canvas(size, size);
    let m = size as f32 / 2.0;
    c.shape(circle(m, m, r), INK, 0.9, move |x, y| {
        mix(light, dark, ((x - m + r) + (y - m + r)) / (4.0 * r))
    });
    c.fill(circle(m - r * 0.35, m - r * 0.35, r * 0.3), |_, _| {
        [1.0, 1.0, 1.0, 0.16]
    });
    c
}

fn projectiles(items: &mut Vec<Item>) {
    // Ordnance is issued kit (#746): olive drab, gunmetal and brass, stencil bands.
    items.push(item(
        "proj/rocket",
        rocket_banded(hex(0x5c6338), hex(0x3a3e40), hex(0xc8a83a)),
        [12, 6],
    ));
    // The homing missile: light grey with an orange band and a dark seeker glass.
    items.push(item(
        "proj/homing",
        rocket_banded(hex(0xa8aca0), hex(0x26343e), hex(0xd0702a)),
        [12, 6],
    ));
    // A frag grenade: a segmented olive body, a gunmetal fuse head, the spoon down its side
    // and the pin's ring.
    let mut g = canvas(14, 14);
    let body = |x: f32, y: f32| {
        let k = ((x - 7.0) / 4.3).powi(2) + ((y - 8.3) / 4.8).powi(2);
        (k.sqrt() - 1.0) * 4.3
    };
    drab(&mut g, body, hex(0x7a8048), hex(0x262a16), 2.5, 3.5, 13.0);
    // The grooves: two across, one down the middle, clipped to the body.
    for y in [6.6, 9.9] {
        g.fill(
            |x, yy| capsule(2.0, y, 12.0, y, 0.32)(x, yy).max(body(x, yy) + 0.5),
            |_, _| [0.08, 0.09, 0.05, 0.75],
        );
    }
    g.fill(
        |x, y| capsule(7.0, 3.6, 7.0, 13.0, 0.3)(x, y).max(body(x, y) + 0.5),
        |_, _| [0.08, 0.09, 0.05, 0.6],
    );
    // Fuse head and spoon.
    g.shape(rbox(7.0, 3.0, 1.9, 1.3, 0.4), INK, 0.5, |_, y| {
        mix(hex(0x8a8e90), hex(0x3a3e42), (y - 1.7) / 2.6)
    });
    g.shape(capsule(8.6, 2.4, 10.9, 7.6, 0.5), INK, 0.4, |_, _| {
        hex(0x9a9e98)
    });
    // The ring.
    g.fill(
        |x, y| (circle(4.4, 2.2, 1.35)(x, y)).abs() - 0.32,
        |_, _| hex(0xb8b4a8),
    );
    items.push(item("proj/grenade", g, [7, 7]));
    // Signature rounds (#524). A stink bomb: a drab canister with a green band, a whiff
    // of gas curling from its cap.
    let mut sb = ball(5.0, 14, hex(0x8a8a5a), hex(0x3e3e24));
    sb.fill(rbox(7.0, 7.6, 4.6, 1.0, 0.4), |_, _| hex(0x8acc3a));
    sb.shape(rbox(7.0, 1.8, 1.6, 1.2, 0.4), INK, 0.6, |_, _| {
        hex(0xb0b0b0)
    });
    items.push(item("proj/stink_bomb", sb, [7, 7]));
    // A black-hole grenade: a dark sphere with a violet glowing seam.
    let mut bh = ball(5.2, 14, hex(0x3a3050), hex(0x0e0a18));
    bh.fill(rbox(7.0, 7.0, 4.8, 0.6, 0.3), |_, _| hex(0xc070ff));
    bh.fill(circle(7.0, 7.0, 1.4), |_, _| hex(0xf0c0ff));
    items.push(item("proj/black_hole", bh, [7, 7]));
    // A pinball: polished steel with a hard highlight.
    let mut pb = ball(4.2, 12, hex(0xe8eef4), hex(0x5a6470));
    pb.fill(circle(4.6, 4.4, 1.2), |_, _| hex(0xffffff));
    items.push(item("proj/pinball", pb, [6, 6]));
    // The cluster bomb: a fat olive canister with a yellow stencil band and the bomblets'
    // caps showing through its ports.
    let mut cl = canvas(16, 16);
    drab(
        &mut cl,
        rbox(8.0, 8.8, 4.8, 5.6, 2.2),
        hex(0x7a8048),
        hex(0x262a16),
        3.0,
        3.0,
        17.0,
    );
    cl.fill(rbox(8.0, 5.4, 4.75, 0.7, 0.1), |_, _| hex(0xc8a83a));
    for (x, y) in [(5.8, 9.4), (10.2, 9.4), (8.0, 11.8)] {
        cl.fill(circle(x, y, 1.25), |_, _| hex(0x24272a));
        cl.fill(circle(x - 0.3, y - 0.3, 0.5), |_, _| hex(0x6a6e70));
    }
    cl.shape(rbox(8.0, 2.6, 2.4, 1.1, 0.5), INK, 0.5, |_, y| {
        mix(hex(0x8a8e90), hex(0x3a3e42), (y - 1.5) / 2.2)
    });
    items.push(item("proj/cluster", cl, [8, 8]));
    // A bomblet: a small gunmetal ball with a yellow band.
    let mut bl = ball(3.5, 10, hex(0x6a6e66), hex(0x1e2022));
    bl.fill(
        |x, y| rbox(5.0, 5.0, 3.6, 0.55, 0.1)(x, y).max(circle(5.0, 5.0, 3.5)(x, y)),
        |_, _| hex(0xc8a83a),
    );
    items.push(item("proj/bomblet", bl, [5, 5]));
    // A rolled carpet (#662): a red rug wound into a tube, a gold border stripe at each end,
    // its spiral end showing, tassels; it tumbles end over end as it falls.
    let k = 2.4; // art units to texels: about a third of a mole long
    let mut carpet = canvas(38, 22);
    carpet.shape(
        rbox(19.0, 11.0, 6.2 * k, 3.0 * k, 2.6 * k),
        INK,
        1.0,
        |_, y| {
            let t = ((y - 3.8) / 14.4).clamp(0.0, 1.0);
            mix(hex(0xd8503a), hex(0x7a1e18), t)
        },
    );
    // Gold borders near each end, a blue field between them with a diamond.
    for x in [19.0 - 4.0 * k, 19.0 + 4.0 * k] {
        carpet.fill(rbox(x, 11.0, 0.7 * k, 2.85 * k, 0.3 * k), |_, _| {
            hex(0xe8c060)
        });
    }
    carpet.fill(rbox(19.0, 11.0, 1.8 * k, 2.85 * k, 0.3 * k), |_, _| {
        hex(0x2a5a8a)
    });
    carpet.fill(
        |x, y| ((x - 19.0).abs() + (y - 11.0).abs()) - 2.2 * k,
        |_, _| hex(0xe8c060),
    );
    carpet.fill(
        |x, y| ((x - 19.0).abs() + (y - 11.0).abs()) - 1.1 * k,
        |_, _| hex(0xc03a2a),
    );
    // The rolled end: a spiral in two turns.
    carpet.fill(circle(19.0 + 6.0 * k, 11.0, 1.25 * k), |_, _| hex(0xe8c060));
    carpet.fill(circle(19.0 + 6.0 * k, 11.0, 0.8 * k), |_, _| hex(0x9a2a20));
    carpet.fill(circle(19.0 + 6.0 * k, 11.0, 0.35 * k), |_, _| hex(0x4a1410));
    // Tassels at the other end.
    for y in [-2.0, -0.7, 0.7, 2.0] {
        carpet.fill(
            rbox(19.0 - 6.9 * k, 11.0 + y * k, 0.9 * k, 0.22 * k, 0.15 * k),
            |_, _| hex(0xf0e0b0),
        );
    }
    items.push(item("proj/carpet", carpet, [19, 11]));
    items.push(item(
        "proj/pellet",
        ball(1.6, 6, hex(0xf0e0a0), hex(0xa08040)),
        [3, 3],
    ));
    // Dynamite (#600): a bundle of three sticks under black tape, about half a mole tall.
    // The fuse is drawn live by the scene, burning down from the top centre (`(4.5, 1.6)`).
    let mut d = canvas(9, 14);
    for x in [2.2, 4.5, 6.8] {
        d.shape(
            rbox(x, 7.8, 1.25, 5.9, 0.9),
            INK,
            0.6,
            lit(hex(0xc8503a), hex(0x6e2014), x - 1.2, x + 1.2),
        );
    }
    for y in [4.6, 10.8] {
        d.fill(rbox(4.5, y, 3.7, 0.75, 0.2), |_, _| hex(0x24201c));
    }
    items.push(item_f("proj/dynamite", d, [4.5, 13.7]));
}

/// Weapons as a mole holds them (#516), `held/<id>`, drawn pointing right with the pivot at
/// their centre: those whose grid icon is drawn tilted or as a symbol.
fn held_weapons(items: &mut Vec<Item>) {
    // A baseball bat: a taped handle and a thick barrel.
    let mut bat = canvas(15, 5);
    bat.shape(
        or2(
            capsule(1.0, 2.5, 6.0, 2.5, 0.75),
            capsule(6.0, 2.5, 13.6, 2.5, 1.55),
        ),
        INK,
        0.6,
        lit(hex(0xe8c088), hex(0x9a6a3a), 0.0, 14.0),
    );
    bat.fill(capsule(1.6, 2.5, 4.2, 2.5, 0.55), |_, _| hex(0x3a3a44));
    items.push(item_f("held/baseball_bat", bat, [7.5, 2.5]));
    // A girder carried overhead: a red I-beam with holes.
    let mut girder = canvas(20, 5);
    girder.shape(
        rbox(10.0, 2.5, 9.2, 1.6, 0.3),
        INK,
        0.6,
        lit(hex(0xe0603a), hex(0x8a2a1a), 0.0, 20.0),
    );
    for k in -3..=3 {
        girder.fill(circle(10.0 + k as f32 * 2.5, 2.5, 0.55), |_, _| {
            hex(0x5a1a10)
        });
    }
    items.push(item_f("held/girder", girder.clone(), [10.0, 2.5]));
    items.push(item_f("held/bridge_kit", girder, [10.0, 2.5]));
    // Boxing gloves for the uppercut and the nudge, a burning one for the flame fist.
    for (id, glove) in [
        ("uppercut", hex(0xd8322a)),
        ("nudge", hex(0x3a7ad8)),
        ("flame_fist", hex(0xf08a30)),
    ] {
        let mut c = canvas(9, 8);
        c.shape(
            rbox(5.0, 4.0, 3.2, 2.9, 1.6),
            INK,
            0.6,
            lit(mix(glove, hex(0xffffff), 0.3), glove, 2.0, 8.0),
        );
        c.shape(rbox(1.6, 4.2, 1.3, 1.9, 0.5), INK, 0.5, |_, _| {
            hex(0xf0f0f0)
        });
        if id == "flame_fist" {
            c.fill(circle(6.8, 2.0, 1.3), |_, _| [1.6, 0.9, 0.3, 0.9]);
        }
        items.push(item_f(&format!("held/{id}"), c, [4.5, 4.0]));
    }
}

/// The union of two shapes.
fn or2(a: impl Fn(f32, f32) -> f32, b: impl Fn(f32, f32) -> f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| a(x, y).min(b(x, y))
}

/// Convex polygon (vertices counter-clockwise in screen space, y down) as an approximate
/// SDF: the largest signed distance to its edge lines.
fn poly(pts: &'static [(f32, f32)]) -> impl Fn(f32, f32) -> f32 {
    move |x, y| {
        let n = pts.len();
        (0..n)
            .map(|i| {
                let (ax, ay) = pts[i];
                let (bx, by) = pts[(i + 1) % n];
                let (ex, ey) = (bx - ax, by - ay);
                let len = (ex * ex + ey * ey).sqrt().max(1e-6);
                // Outward normal for clockwise-on-screen order.
                ((x - ax) * ey - (y - ay) * ex) / len
            })
            .fold(f32::MIN, f32::max)
    }
}

/// Distinct shapes for the rest of the roster (#200): every family reads at a glance.
/// Long things are drawn facing +x, because the renderer turns them along their velocity.
fn more_projectiles(items: &mut Vec<Item>) {
    // Turnip: a white bulb blushing purple at the top, with a green leaf tuft and a root.
    let turnip = |w: u32, h: u32, s: f32| {
        let mut c = canvas(w, h);
        let (cx, cy) = (w as f32 / 2.0, h as f32 * 0.58);
        for d in [-1.0f32, 0.0, 1.0] {
            c.fill(
                capsule(
                    cx + d * 1.6 * s,
                    cy - 3.0 * s,
                    cx + d * 3.2 * s,
                    cy - 6.6 * s,
                    0.9 * s,
                ),
                |_, _| hex(0x4a6a2a),
            );
        }
        c.fill(
            capsule(cx, cy + 3.0 * s, cx, cy + 5.4 * s, 0.6 * s),
            |_, _| hex(0xd8ccb8),
        );
        c.shape(
            circle(cx, cy, 4.2 * s),
            INK,
            0.8 * s.max(0.7),
            move |_, y| {
                mix(
                    hex(0x6a2e5a),
                    hex(0xe2d8c2),
                    ((y - (cy - 4.0 * s)) / (6.0 * s)).clamp(0.0, 1.0),
                )
            },
        );
        c
    };
    items.push(item("proj/turnip", turnip(18, 16, 1.0), [9, 9]));
    items.push(item("proj/turnip_small", turnip(11, 10, 0.6), [5, 6]));

    // Thunder grenade: a steel-blue orb with a yellow lightning band and a short fuse cap.
    let mut h = canvas(16, 20);
    h.shape(circle(8.0, 13.0, 6.0), INK, 0.9, |x, y| {
        mix(hex(0x7a8690), hex(0x1c2228), ((x - 2.0) + (y - 7.0)) / 20.0)
    });
    // A copper coil wound round its equator.
    h.fill(
        |x, y| rbox(8.0, 12.0, 6.0, 1.5, 0.2)(x, y).max(circle(8.0, 13.0, 6.0)(x, y)),
        |x, _| {
            if (x * 2.2) as i32 % 2 == 0 {
                hex(0xb8743a)
            } else {
                hex(0x6a3a1a)
            }
        },
    );
    for (a, b) in [
        ((3.5, 12.2), (7.5, 10.8)),
        ((7.5, 10.8), (8.6, 13.4)),
        ((8.6, 13.4), (12.6, 11.8)),
    ] {
        h.fill(capsule(a.0, a.1 + 3.0, b.0, b.1 + 3.0, 0.7), |_, _| {
            hex(0xe8d040)
        });
    }
    h.shape(rbox(8.0, 6.0, 2.2, 1.6, 0.4), INK, 0.7, |_, _| {
        hex(0x5a5e66)
    });
    h.fill(capsule(8.0, 4.4, 9.5, 1.6, 0.6), |_, _| hex(0xc89a5a));
    items.push(item("proj/thunder", h, [8, 13]));

    // Acid flask (#746): a stoppered brown-glass field bottle, the acid's sickly glow
    // showing low in it, a paper label with a black band.
    let mut f = canvas(14, 18);
    let bottle =
        |x: f32, y: f32| circle(7.0, 12.0, 5.0)(x, y).min(rbox(7.0, 5.0, 2.0, 3.5, 0.6)(x, y));
    f.shape(bottle, INK, 0.8, |x, y| {
        mix(hex(0x6a5a34), hex(0x241c10), ((x - 2.0) + (y - 6.0)) / 18.0)
    });
    f.fill(
        |x, y| bottle(x, y).max(-(y - 11.0)).max(bottle(x, y) + 0.7),
        |x, y| {
            mix(
                hex(0xb8c840),
                hex(0x4a6a1a),
                ((x - 2.0) + (y - 11.0)) / 12.0,
            )
        },
    );
    f.fill(rbox(7.0, 12.2, 4.4, 1.6, 0.2), |_, _| hex(0xd8ccae));
    f.fill(rbox(7.0, 12.2, 4.4, 0.45, 0.0), |_, _| hex(0x2a241c));
    f.fill(rbox(7.0, 2.0, 2.4, 1.4, 0.5), |_, _| hex(0x8a6a44));
    f.fill(circle(4.8, 9.6, 0.9), |_, _| [1.0, 1.0, 1.0, 0.25]);
    items.push(item("proj/flask", f, [7, 11]));

    // Sticky bomb (#746): a charge in a sock of glue, ochre goo dripping off it, a
    // gunmetal fuse cap on top.
    let mut st = canvas(16, 16);
    st.shape(
        |x, y| {
            circle(8.0, 7.0, 5.5)(x, y)
                .min(capsule(4.5, 9.0, 4.5, 13.0, 1.2)(x, y))
                .min(capsule(10.5, 10.0, 10.5, 14.0, 1.0)(x, y))
        },
        INK,
        0.8,
        |x, y| mix(hex(0xc8a848), hex(0x5a4416), (x + y) / 26.0),
    );
    st.fill(circle(6.2, 5.2, 1.2), |_, _| [1.0, 0.95, 0.8, 0.3]);
    st.shape(rbox(8.0, 1.8, 1.8, 1.1, 0.4), INK, 0.5, |_, y| {
        mix(hex(0x8a8e90), hex(0x3a3e42), (y - 0.7) / 2.2)
    });
    items.push(item("proj/sticky", st, [8, 7]));

    // Flame fist: a glowing fireball.
    let mut fb = canvas(18, 18);
    fb.fill(circle(9.0, 9.0, 8.5), |x, y| {
        let d = ((x - 9.0).powi(2) + (y - 9.0).powi(2)).sqrt() / 8.5;
        [
            1.0,
            0.55 + 0.4 * (1.0 - d),
            0.1,
            (1.0 - d).clamp(0.0, 1.0) * 0.7,
        ]
    });
    fb.fill(circle(9.0, 9.0, 4.8), |x, y| {
        mix(
            hex(0xfffbe0),
            hex(0xff9a20),
            ((x - 9.0).powi(2) + (y - 9.0).powi(2)).sqrt() / 4.8,
        )
    });
    items.push(item("proj/fireball", fb, [9, 9]));

    // Lava bomb: dark rock with glowing cracks.
    let mut lb = canvas(16, 16);
    lb.shape(circle(8.0, 8.0, 6.0), INK, 0.8, |x, y| {
        mix(hex(0x5a4a44), hex(0x2a201c), (x + y) / 26.0)
    });
    for (a, b) in [
        ((3.5, 7.0), (8.0, 9.0)),
        ((8.0, 9.0), (12.0, 5.5)),
        ((8.0, 9.0), (9.5, 13.0)),
    ] {
        lb.fill(capsule(a.0, a.1, b.0, b.1, 0.7), |_, _| hex(0xff7a18));
    }
    items.push(item("proj/lavabomb", lb, [8, 8]));

    // Arrow (faces +x): shaft, head and fletching.
    let mut ar = canvas(24, 8);
    ar.fill(capsule(3.0, 4.0, 18.0, 4.0, 0.8), |_, _| hex(0x8a5a2a));
    ar.shape(
        poly(&[(17.0, 1.2), (23.0, 4.0), (17.0, 6.8)]),
        INK,
        0.6,
        |_, _| hex(0xc8ccd0),
    );
    for d in [-1.0f32, 1.0] {
        ar.fill(
            capsule(1.0, 4.0 + d * 2.6, 6.0, 4.0 + d * 0.6, 0.9),
            |_, _| hex(0xe8e0d0),
        );
    }
    items.push(item("proj/arrow", ar, [12, 4]));

    // Brick strike: a red clay brick with mortar lines.
    let mut le = canvas(16, 12);
    le.shape(rbox(8.0, 6.0, 6.5, 4.0, 0.6), INK, 0.8, |x, y| {
        mix(hex(0xd8684a), hex(0x8a2e1e), (x + y) / 26.0)
    });
    le.fill(capsule(2.5, 6.0, 13.5, 6.0, 0.35), |_, _| hex(0xe8d8c0));
    for (x, y) in [(6.0, 4.0), (10.0, 8.0)] {
        le.fill(capsule(x, y - 1.6, x, y + 1.6, 0.35), |_, _| hex(0xe8d8c0));
    }
    items.push(item("proj/brick", le, [8, 6]));

    // Mortar shell (faces +x): brass body, dark nose.
    let mut sh = canvas(20, 10);
    sh.shape(
        |x, y| rbox(8.0, 5.0, 6.0, 3.2, 0.8)(x, y).min(circle(13.5, 5.0, 3.2)(x, y).max(x - 17.5)),
        INK,
        0.8,
        lit(hex(0xf0d080), hex(0xa07830), 0.0, 10.0),
    );
    sh.fill(rbox(3.0, 5.0, 1.2, 3.6, 0.3), |_, _| hex(0x5a4a3a));
    items.push(item("proj/shell", sh, [10, 5]));

    // Air-strike bomb (faces +x, nose first): olive teardrop, tail fins.
    let airbomb = |body: Rgba, stripe: Rgba| {
        let mut c = canvas(22, 14);
        // Tail fins stick out above and below the body.
        c.shape(rbox(3.4, 7.0, 2.6, 6.2, 0.8), INK, 0.6, |_, _| {
            hex(0x9aa090)
        });
        c.shape(
            capsule(6.0, 7.0, 15.5, 7.0, 4.0),
            INK,
            0.9,
            lit(mix(body, hex(0xffffff), 0.25), body, 0.0, 12.0),
        );
        c.fill(rbox(10.0, 7.0, 0.9, 4.0, 0.2), move |_, _| stripe);
        c
    };
    items.push(item(
        "proj/airbomb",
        airbomb(hex(0x5a6a3a), hex(0xd8c040)),
        [11, 7],
    ));
    items.push(item(
        "proj/napalm",
        airbomb(hex(0x8a3a22), hex(0xd8b840)),
        [11, 7],
    ));

    // Drill missile (faces +x): a rocket with a ridged drill bit.
    let mut dr = rocket(hex(0x8a6a3a), hex(0x8a6a3a));
    dr.shape(
        poly(&[(17.0, 2.0), (23.5, 6.0), (17.0, 10.0)]),
        INK,
        0.6,
        |x, _| {
            if (x * 1.6) as i32 % 2 == 0 {
                hex(0xe0e4e8)
            } else {
                hex(0x8a9098)
            }
        },
    );
    items.push(item("proj/drill", dr, [12, 6]));

    // Heli bomb: a round black bomb with fins.
    let mut bo = canvas(14, 18);
    bo.fill(rbox(7.0, 3.0, 4.0, 2.2, 0.6), |_, _| hex(0x50585e));
    bo.shape(circle(7.0, 11.0, 5.5), INK, 0.8, |x, y| {
        mix(hex(0x6a7078), hex(0x1a1c20), ((x - 2.0) + (y - 6.0)) / 18.0)
    });
    bo.fill(circle(5.2, 9.0, 1.4), |_, _| [1.0, 1.0, 1.0, 0.45]);
    items.push(item("proj/bomb", bo, [7, 11]));

    // Landmine cluster canister.
    let mut ca = canvas(14, 16);
    ca.shape(
        rbox(7.0, 8.0, 5.0, 6.5, 1.6),
        INK,
        0.8,
        lit(hex(0x7a8048), hex(0x2e321c), 2.0, 12.0),
    );
    ca.fill(circle(7.0, 8.0, 2.2), |_, _| hex(0x9a2e22));
    ca.fill(rbox(7.0, 2.0, 5.0, 0.8, 0.2), |_, _| hex(0xc8a83a));
    items.push(item("proj/canister", ca, [7, 8]));

    // Meteor (faces +x, flying right): a big rock with a burning edge and a fiery tail.
    let mut me = canvas(40, 32);
    me.fill(capsule(2.0, 16.0, 22.0, 16.0, 9.0), |x, _| {
        let t = (x / 22.0).clamp(0.0, 1.0);
        [1.0, 0.45 + 0.4 * t, 0.08, 0.15 + 0.55 * t]
    });
    let rock = |x: f32, y: f32| {
        let a = (y - 16.0).atan2(x - 26.0);
        let r = 10.5 + 1.6 * (a * 3.0).sin() + 1.0 * (a * 7.0 + 1.3).sin();
        ((x - 26.0).powi(2) + (y - 16.0).powi(2)).sqrt() - r
    };
    me.fill(|x, y| rock(x, y) - 1.6, |_, _| hex(0xff8a20));
    me.fill(rock, |x, y| {
        let n = hash((x * 0.6) as i32, (y * 0.6) as i32, 77);
        mix(
            hex(0x6a5a50),
            hex(0x2a221e),
            ((x - 18.0) + (y - 8.0)) / 34.0 + n * 0.15,
        )
    });
    for (cx, cy, r) in [(24.0, 12.0, 2.2), (29.0, 19.0, 1.6), (22.0, 20.0, 1.3)] {
        me.fill(circle(cx, cy, r), |_, _| hex(0x1e1814));
    }
    items.push(item("proj/meteor", me, [26, 16]));

    // Anvil drop: a huge iron anvil.
    let mut dk = canvas(44, 36);
    let anvil = |x: f32, y: f32| {
        rbox(18.0, 9.0, 14.0, 3.5, 1.0)(x, y) // face
            .min(poly(&[(31.0, 5.5), (43.0, 8.5), (31.0, 12.5)])(x, y)) // horn
            .min(rbox(21.0, 18.0, 5.0, 6.5, 1.0)(x, y)) // waist
            .min(poly(&[
                (13.0, 24.0),
                (29.0, 24.0),
                (34.0, 34.0),
                (8.0, 34.0),
            ])(x, y)) // foot
    };
    dk.shape(anvil, INK, 1.0, |x, y| {
        let n = hash(x as i32, y as i32, 91);
        mix(hex(0x8a9098), hex(0x2e3238), (y / 36.0) + n * 0.1)
    });
    dk.fill(capsule(4.0, 7.2, 38.0, 8.4, 0.7), |_, _| hex(0xc8d0d8));
    items.push(item("proj/anvil", dk, [22, 18]));

    // Walking bombs (#490): a little mole marching with a bomb strapped to its back, facing
    // +x (the renderer mirrors it going left). The super mole wears a cape and goggles.
    let mole_bomb = |hero: bool| {
        let mut c = canvas(22, 18);
        if hero {
            c.shape(
                poly(&[(13.0, 7.5), (15.0, 9.5), (4.0, 15.5), (0.5, 9.5)]),
                INK,
                0.6,
                |x, y| mix(hex(0xf04a3a), hex(0x9a1a1a), (x + y) / 26.0),
            );
        }
        for fx in [7.5f32, 13.5] {
            c.shape(capsule(fx, 16.4, fx + 1.6, 16.9, 1.0), INK, 0.5, |_, _| {
                hex(0xe8a0a0)
            });
        }
        c.shape(ellipse(11.0, 12.0, 8.0, 5.0), INK, 0.8, |x, y| {
            mix(hex(0x9a6a46), hex(0x4a2e1e), ((x - 4.0) + (y - 8.0)) / 20.0)
        });
        c.shape(ellipse(18.4, 12.6, 2.7, 2.0), INK, 0.6, |_, _| {
            hex(0xd8b08a)
        });
        c.fill(circle(20.6, 12.2, 1.1), |_, _| hex(0xf07a96));
        if hero {
            c.shape(rbox(16.4, 10.0, 1.8, 1.3, 0.6), INK, 0.5, |_, _| {
                hex(0x9ad8ff)
            });
        }
        c.fill(circle(16.5, 10.0, 0.8), |_, _| INK);
        c.fill(circle(16.8, 9.7, 0.3), |_, _| [1.0, 1.0, 1.0, 0.9]);
        // The bomb, its strap and its lit fuse.
        c.fill(capsule(5.0, 9.4, 13.0, 8.0, 0.7), |_, _| hex(0x3a2418));
        c.shape(circle(8.0, 6.4, 4.2), INK, 0.7, |x, y| {
            mix(hex(0x5a5e6a), hex(0x15171c), ((x - 4.0) + (y - 2.0)) / 10.0)
        });
        c.fill(circle(6.7, 5.1, 1.0), |_, _| [1.0, 1.0, 1.0, 0.45]);
        c.fill(capsule(5.4, 3.3, 3.8, 1.5, 0.45), |_, _| hex(0xc8a06a));
        c.fill(circle(3.5, 1.3, 1.0), |_, _| hex(0xffd23a));
        c.fill(circle(3.5, 1.3, 0.5), |_, _| hex(0xfff6d0));
        c
    };
    items.push(item("proj/mole_bomb", mole_bomb(false), [11, 12]));
    items.push(item("proj/super_mole", mole_bomb(true), [11, 12]));
}

// ------------------------------------------------------------------------------ objects

/// A field crate (#752): a painted plank face lit from above with grime low down, a frame
/// of boards, steel corner brackets with rivets, then the type's stencil `mark`.
fn crate_box(face: Rgba, edge: Rgba, mark: impl Fn(&mut Canvas)) -> Canvas {
    let mut c = canvas(28, 28);
    let paint = move |x: f32, y: f32| {
        let t = ((y - 2.0) / 24.0).clamp(0.0, 1.0);
        let k = mix(mix(face, hex(0xf8f0d8), 0.12), mix(face, INK, 0.25), t);
        // Weathering: a faint mottle and grime gathering at the foot.
        let n = tile_noise(x * 0.6, y * 0.6, 1024, 3);
        let k = mix(k, mix(face, INK, 0.4), (n - 0.6).max(0.0) * 0.8);
        mix(k, hex(0x4a3a26), ((y - 21.0) / 5.0).clamp(0.0, 1.0) * 0.35)
    };
    c.shape(rbox(14.0, 14.0, 12.0, 12.0, 1.4), INK, 1.0, paint);
    // Plank seams across the face.
    for y in [9.6, 18.4] {
        c.fill(rbox(14.0, y, 10.0, 0.25, 0.0), move |_, _| {
            mix(face, INK, 0.45)
        });
    }
    // The frame boards.
    let ring = |x: f32, y: f32| {
        let o = rbox(14.0, 14.0, 12.0, 12.0, 1.4)(x, y);
        (-o - 2.0).max(o)
    };
    c.fill(ring, move |_, y| {
        mix(
            edge,
            mix(edge, INK, 0.35),
            ((y - 2.0) / 24.0).clamp(0.0, 1.0),
        )
    });
    // Steel corner brackets and rivets.
    for (cx, cy, sx, sy) in [
        (2.0, 2.0, 1.0, 1.0),
        (26.0, 2.0, -1.0, 1.0),
        (2.0, 26.0, 1.0, -1.0),
        (26.0, 26.0, -1.0, -1.0),
    ] {
        c.fill(
            move |x, y| convex_tri((cx, cy), (cx + sx * 5.0, cy), (cx, cy + sy * 5.0))(x, y),
            |_, y| mix(hex(0x8a8e8c), hex(0x2e3032), (y - 2.0) / 24.0),
        );
        c.fill(circle(cx + sx * 1.6, cy + sy * 1.6, 0.45), |_, _| {
            hex(0x1a1c1e)
        });
    }
    mark(&mut c);
    c
}

/// A filled triangle's approximate SDF.
fn convex_tri(a: (f32, f32), b: (f32, f32), cc: (f32, f32)) -> impl Fn(f32, f32) -> f32 {
    let pts = {
        // Wind them consistently.
        let cross = (b.0 - a.0) * (cc.1 - a.1) - (b.1 - a.1) * (cc.0 - a.0);
        if cross > 0.0 {
            vec![a, b, cc]
        } else {
            vec![a, cc, b]
        }
    };
    convex(pts)
}

/// Stencil paint for crate marks.
const CRATE_STENCIL: Rgba = hex(0xe2dcc4);

fn objects(items: &mut Vec<Item>) {
    // Weapons: an olive ammo crate stencilled with three rounds over a bar.
    items.push(item(
        "crate/weapon",
        crate_box(hex(0x6e7444), hex(0x4a4e2c), |c| {
            for x in [10.0f32, 14.0, 18.0] {
                c.fill(
                    move |px, py| capsule(x, 9.2, x, 15.0, 1.3)(px, py).max(-(py - 7.0)),
                    |_, _| CRATE_STENCIL,
                );
                c.fill(rbox(x, 17.2, 1.5, 1.2, 0.2), |_, _| CRATE_STENCIL);
            }
            c.fill(rbox(14.0, 20.6, 6.5, 0.8, 0.1), |_, _| CRATE_STENCIL);
        }),
        [14, 27],
    ));
    // Health: a worn white medical case with a red cross.
    items.push(item(
        "crate/health",
        crate_box(hex(0xd8d4c4), hex(0x9a968a), |c| {
            c.fill(rbox(14.0, 14.0, 7.0, 2.4, 0.3), |_, _| hex(0xb02a22));
            c.fill(rbox(14.0, 14.0, 2.4, 7.0, 0.3), |_, _| hex(0xb02a22));
        }),
        [14, 27],
    ));
    // Utility: a grey equipment case under a band of hazard chevrons, a wrench stencilled.
    items.push(item(
        "crate/utility",
        crate_box(hex(0x6e767e), hex(0x464c52), |c| {
            c.fill(rbox(14.0, 7.4, 10.0, 2.0, 0.0), |x, y| {
                if ((x + y) * 0.55) as i32 % 2 == 0 {
                    hex(0xd8a82a)
                } else {
                    hex(0x1e1e1a)
                }
            });
            c.fill(
                rotate(rbox(14.0, 16.0, 6.0, 1.1, 0.5), 14.0, 16.0, -PI / 4.0),
                |_, _| CRATE_STENCIL,
            );
            for (x, y) in [(18.4, 11.6), (9.6, 20.4)] {
                c.fill(
                    move |px, py| {
                        circle(x, y, 2.4)(px, py).max(-circle(x + 0.9, y - 0.9, 1.2)(px, py))
                    },
                    |_, _| CRATE_STENCIL,
                );
            }
        }),
        [14, 27],
    ));
    // A loot cache (#694): a dark oak chest bound in iron, with a domed lid, studs and a
    // brass lock plate.
    items.push(item(
        "crate/cache",
        {
            let mut c = canvas(28, 28);
            let oak = |_: f32, y: f32| mix(hex(0x6e4424), hex(0x3a2210), (y - 6.0) / 22.0);
            // Body, then the domed lid.
            c.shape(rbox(14.0, 17.5, 12.0, 8.5, 1.5), INK, 1.0, oak);
            c.shape(
                |x, y| capsule(5.0, 10.5, 23.0, 10.5, 5.0)(x, y).max(y - 10.5),
                INK,
                1.0,
                oak,
            );
            // Iron bands over the lid and down the body.
            for bx in [7.0f32, 21.0] {
                c.fill(rbox(bx, 15.5, 1.4, 11.0, 0.4), |_, y| {
                    mix(hex(0x9aa0a8), hex(0x444850), (y - 5.0) / 20.0)
                });
                for sy in [9.0f32, 15.0, 21.0, 24.0] {
                    c.fill(circle(bx, sy, 0.6), |_, _| hex(0xd8dce0));
                }
            }
            // The lid's seam and rim.
            c.fill(rbox(14.0, 10.8, 12.4, 0.8, 0.3), |_, _| hex(0x2a1808));
            // A brass lock plate and keyhole.
            c.shape(rbox(14.0, 12.5, 2.8, 3.4, 0.8), INK, 0.6, |_, y| {
                mix(hex(0xf2cf5a), hex(0xa07418), (y - 9.0) / 7.0)
            });
            c.fill(circle(14.0, 12.0, 0.8), |_, _| hex(0x2a1808));
            c.fill(rbox(14.0, 13.6, 0.35, 1.0, 0.1), |_, _| hex(0x2a1808));
            // A glint on the lid.
            c.fill(capsule(9.5, 7.6, 12.0, 6.8, 0.6), |_, _| {
                [1.0, 0.95, 0.85, 0.35]
            });
            c
        },
        [14, 27],
    ));
    // A donor crate (#567): a fallen team's weapons, in a dark footlocker with its dog tags
    // hung on a ball chain over the lid.
    items.push(item(
        "crate/donor",
        crate_box(hex(0x3e3c36), hex(0x26241f), |c| {
            // The chain, a loop of beads.
            for k in 0..15 {
                let t = k as f32 / 14.0;
                let x = 8.0 + 12.0 * t;
                let y = 6.5 + 5.0 * (t * PI).sin();
                c.fill(circle(x, y, 0.45), |_, _| hex(0xb8bcb8));
            }
            for (x, y, a) in [(12.6, 15.0, -0.18), (15.6, 15.6, 0.14)] {
                c.shape(
                    rotate(rbox(x, y, 2.6, 4.0, 1.6), x, y, a),
                    INK,
                    0.5,
                    |px, py| {
                        mix(
                            hex(0xe0e4e2),
                            hex(0x7a7e80),
                            ((px - 10.0) + (py - 11.0)) / 12.0,
                        )
                    },
                );
                for r in [-1.6f32, -0.4, 0.8] {
                    c.fill(rotate(rbox(x, y + r, 1.5, 0.22, 0.1), x, y, a), |_, _| {
                        hex(0x4a4e50)
                    });
                }
            }
        }),
        [14, 27],
    ));
    // A jetpack (#600), worn on the mole's back: two steel tanks on a strap with nozzles
    // below; the scene draws the flames. Facing right, its nozzles at (2.4, 9.6) and
    // (5.6, 9.6); pivot at its centre.
    let mut jp = canvas(8, 11);
    for x in [2.4, 5.6] {
        jp.shape(
            capsule(x, 2.6, x, 7.4, 1.75),
            INK,
            0.6,
            lit(hex(0xc8ccd2), hex(0x5a6068), x - 1.6, x + 1.6),
        );
        jp.shape(rbox(x, 9.2, 0.9, 0.9, 0.3), INK, 0.5, |_, _| hex(0x2a2c30));
    }
    jp.fill(rbox(4.0, 5.0, 3.9, 0.7, 0.2), |_, _| hex(0x6a3a20));
    jp.fill(circle(4.0, 2.2, 0.8), |_, _| hex(0xe8b040));
    items.push(item_f("mole/jetpack", jp, [4.0, 5.5]));
    // A mine (#600): its physical size (a third of a mole wide), a low steel dome on a
    // base plate, with a socket for the light; the light is its own part
    // (`obj/mine/led`) so the scene can blink it bright.
    let mut m = canvas(12, 7);
    m.shape(
        rbox(6.0, 6.0, 5.6, 0.9, 0.5),
        INK,
        0.6,
        lit(hex(0x4a4e54), hex(0x1e2024), 1.0, 11.0),
    );
    m.shape(
        |x, y| circle(6.0, 6.2, 4.4)(x, y).max(y - 5.4),
        INK,
        0.7,
        lit(hex(0x7a8088), hex(0x2a2e34), 2.0, 10.0),
    );
    for x in [3.2, 8.8] {
        m.fill(circle(x, 4.6, 0.45), |_, _| hex(0x1a1c20));
    }
    m.fill(circle(6.0, 2.1, 1.15), |_, _| hex(0x1a1c20));
    items.push(item_f("obj/mine", m, [6.0, 6.9]));
    // A warp pipe (#717): a pipe rising out of the ground and turning sideways into a
    // flanged mouth, facing right, in light steel so the scene tints each pair its colour.
    // Pivot on the ground under the mouth's rim.
    let shade = |top: Rgba, bottom: Rgba, y0: f32, y1: f32| {
        move |_: f32, y: f32| mix(top, bottom, (y - y0) / (y1 - y0))
    };
    let mut pp = canvas(20, 20);
    // The elbow down into the ground.
    pp.shape(
        rbox(6.0, 17.0, 5.6, 4.5, 0.6),
        INK,
        0.7,
        lit(hex(0xf0f0f0), hex(0x7c7c7c), 1.0, 11.5),
    );
    pp.shape(
        circle(6.0, 13.0, 5.6),
        INK,
        0.7,
        lit(hex(0xf4f4f4), hex(0x808080), 1.0, 11.5),
    );
    // The run to the mouth.
    pp.shape(
        rbox(10.0, 13.0, 4.5, 5.6, 0.4),
        INK,
        0.7,
        shade(hex(0xffffff), hex(0x6c6c6c), 7.5, 18.6),
    );
    // The flange.
    pp.shape(
        rbox(16.0, 13.0, 1.8, 6.8, 0.8),
        INK,
        0.8,
        shade(hex(0xffffff), hex(0x5e5e5e), 6.2, 19.8),
    );
    for y in [7.6, 18.4] {
        pp.fill(circle(16.0, y, 0.45), |_, _| hex(0x3a3a3a));
    }
    // The dark inside of the mouth.
    pp.fill(ellipse(17.7, 13.0, 1.1, 4.9), |_, _| hex(0x101010));
    // A rivet band on the run.
    pp.fill(rbox(9.0, 13.0, 0.5, 5.6, 0.2), |_, _| hex(0x9a9a9a));
    items.push(item_f("obj/pipe", pp, [17.5, 19.6]));
    let mut led = canvas(3, 3);
    led.fill(circle(1.5, 1.5, 0.95), |_, _| [1.0, 1.0, 1.0, 1.0]);
    items.push(item_f("obj/mine/led", led, [1.5, 1.5]));
    // Devices (#692), each its physical size, pivot on the ground under its middle, drawn
    // facing right in olive drab; the scene adds the team light and the moving parts.
    let olive = |a: f32, b: f32| lit(hex(0x7e8a52), hex(0x2e3420), a, b);
    let steel = |a: f32, b: f32| lit(hex(0xb4bac2), hex(0x464c54), a, b);
    // Sentry: a tripod, a drum body and a barrel with a muzzle brake.
    let mut st = canvas(16, 14);
    for (x0, x1) in [(8.0, 2.5), (8.0, 13.5), (8.0, 8.0)] {
        st.shape(capsule(x0, 8.5, x1, 13.2, 0.75), INK, 0.5, steel(1.0, 15.0));
    }
    st.shape(rbox(7.5, 6.6, 4.2, 2.9, 1.2), INK, 0.7, olive(3.0, 12.0));
    st.shape(rbox(12.6, 5.8, 3.2, 0.95, 0.4), INK, 0.6, steel(9.0, 16.0));
    st.shape(rbox(15.0, 5.8, 0.7, 1.3, 0.3), INK, 0.5, |_, _| {
        hex(0x2a2c30)
    });
    st.fill(rbox(6.0, 4.2, 2.2, 0.8, 0.3), |_, _| hex(0x2a3018));
    st.fill(circle(5.2, 6.8, 0.9), |_, _| hex(0x1a1c20));
    items.push(item_f("obj/sentry", st, [8.0, 13.6]));
    // Dome: a squat emitter; the bubble is drawn by the scene.
    let mut dm = canvas(14, 8);
    dm.shape(rbox(7.0, 6.6, 6.4, 1.2, 0.5), INK, 0.6, steel(1.0, 13.0));
    dm.shape(
        |x, y| circle(7.0, 6.4, 4.6)(x, y).max(y - 5.6),
        INK,
        0.7,
        olive(2.5, 11.5),
    );
    dm.fill(circle(7.0, 3.0, 1.4), |_, _| hex(0x9ad8ff));
    for x in [3.4, 10.6] {
        dm.fill(circle(x, 4.9, 0.5), |_, _| hex(0x1a1c20));
    }
    items.push(item_f("obj/dome", dm, [7.0, 7.7]));
    // Launch pad: a sprung plate on a base, chevrons pointing up.
    let mut lp = canvas(16, 7);
    lp.shape(rbox(8.0, 5.6, 7.5, 1.2, 0.5), INK, 0.6, steel(0.5, 15.5));
    for x in [4.0, 8.0, 12.0] {
        lp.shape(
            capsule(x, 3.4, x, 4.8, 0.6),
            INK,
            0.4,
            steel(x - 1.0, x + 1.0),
        );
    }
    lp.shape(rbox(8.0, 2.4, 7.2, 1.0, 0.4), INK, 0.6, |x, _| {
        if ((x * 0.7) as i32) % 2 == 0 {
            hex(0xe8c020)
        } else {
            hex(0x2a2a2a)
        }
    });
    items.push(item_f("obj/pad", lp, [8.0, 6.7]));
    // Beacon: a stake with a lamp on top and an aerial.
    let mut bc = canvas(8, 16);
    bc.shape(rbox(4.0, 14.6, 3.2, 0.9, 0.4), INK, 0.5, steel(0.5, 7.5));
    bc.shape(rbox(4.0, 9.5, 1.3, 4.6, 0.4), INK, 0.5, olive(2.5, 5.5));
    bc.shape(rbox(4.0, 4.4, 2.2, 1.2, 0.5), INK, 0.5, steel(1.5, 6.5));
    bc.fill(circle(4.0, 2.4, 1.3), |_, _| hex(0xfff0e0));
    bc.shape(capsule(5.6, 4.0, 7.2, 0.6, 0.3), INK, 0.3, |_, _| {
        hex(0x3a3a3a)
    });
    items.push(item_f("obj/beacon", bc, [4.0, 15.5]));
    // Decoy: an inflatable mole on a stand, a little too pink, with a valve.
    let mut dc = canvas(12, 18);
    dc.shape(rbox(6.0, 16.8, 4.0, 0.9, 0.4), INK, 0.5, steel(1.0, 11.0));
    dc.shape(capsule(6.0, 6.0, 6.0, 13.6, 4.2), INK, 0.8, |x, y| {
        mix(
            hex(0xd8a0a0),
            hex(0x8a5a5a),
            ((x - 2.0) / 8.0 + (y - 2.0) / 30.0).clamp(0.0, 1.0),
        )
    });
    dc.fill(circle(8.2, 5.4, 1.2), |_, _| hex(0xffffff));
    dc.fill(circle(8.5, 5.4, 0.55), |_, _| hex(0x1a1a1a));
    dc.fill(circle(10.2, 7.2, 0.9), |_, _| hex(0xe07070));
    dc.fill(rbox(6.0, 10.5, 3.2, 0.4, 0.2), |_, _| hex(0xa06a6a));
    dc.fill(circle(3.0, 12.0, 0.6), |_, _| hex(0xe0d040));
    items.push(item_f("obj/decoy", dc, [6.0, 17.6]));
    // A barrel (#600, #752): an oil drum about a mole's height, red paint gone to rust in
    // streaks, rolling hoops, a flammable diamond.
    let mut b = canvas(12, 15);
    b.shape(rbox(6.0, 7.6, 4.9, 6.9, 1.0), INK, 0.8, |x, y| {
        let k = lit(hex(0xb83a24), hex(0x5a160c), 1.5, 10.5)(x, y);
        let streak = tile_noise(x * 2.4, y * 0.3, 1024, 5);
        let rust = (streak - 0.55).max(0.0) * 1.6 + ((y - 9.0) / 6.0).clamp(0.0, 1.0) * 0.25;
        mix(k, hex(0x6a3a1a), rust.min(0.8))
    });
    for y in [1.6, 5.4, 9.8, 13.6] {
        b.fill(rbox(6.0, y, 4.9, 0.4, 0.1), |x, _| {
            lit(hex(0xd0583a), hex(0x4a1208), 1.5, 10.5)(x, 0.0)
        });
    }
    b.fill(
        |x, y| ((x - 6.0).abs() + (y - 7.6).abs()) - 2.3,
        |_, _| hex(0xd8a02a),
    );
    b.fill(
        |x, y| ((x - 6.0).abs() + (y - 7.6).abs()) - 1.6,
        |_, _| hex(0xb02a18),
    );
    b.fill(circle(6.0, 8.0, 0.55), |_, _| hex(0xe8c040));
    items.push(item_f("obj/barrel", b, [6.0, 14.6]));
    // Vehicles (§9.2), pivot at the base; drawn facing right. Each whole sprite is its
    // rig's parts at rest (#749), so the icon, the fallback and the rig agree.
    let mut tank = canvas(32, 24);
    veh_tracks(&mut tank, 16.0, 18.5, 14.0, 4.0);
    tank_hull(&mut tank);
    for x in [6.0, 11.0, 16.0, 21.0, 26.0] {
        tank.fill(circle(x, 18.5, 2.0), |_, _| hex(0x5a5e54));
        tank.fill(circle(x, 18.5, 0.7), |_, _| hex(0x2a2c26));
    }
    tank_barrel(&mut tank);
    tank_turret(&mut tank);
    items.push(item("veh/tank", tank, [16, 23]));
    let mut heli = canvas(34, 24);
    heli_body(&mut heli);
    heli.fill(rbox(13.0, 4.5, 12.0, 0.6, 0.4), |_, _| hex(0x2a2c30));
    heli.fill(rbox(31.0, 9.0, 0.45, 3.2, 0.4), |_, _| hex(0x2a2c30));
    items.push(item("veh/helicopter", heli, [13, 23]));
    let mut hover = canvas(32, 20);
    hover_skirt(&mut hover);
    hover_deck(&mut hover);
    hover.fill(rbox(6.0, 6.0, 0.7, 3.6, 0.3), |_, _| hex(0x2a2c30));
    items.push(item("veh/hovercraft", hover, [16, 19]));
    let mut mech = canvas(28, 32);
    for x in [9.0, 19.0] {
        mech_leg(&mut mech, x);
    }
    mech_body(&mut mech);
    items.push(item("veh/mech", mech, [14, 31]));
    let mut sub = canvas(36, 18);
    sub_hull(&mut sub);
    sub.fill(rbox(2.5, 12.0, 1.0, 3.8, 0.5), |_, _| hex(0x8a7440));
    items.push(item("veh/submarine", sub, [17, 17]));
    let mut rig = canvas(36, 24);
    veh_tracks(&mut rig, 15.0, 19.0, 12.0, 3.5);
    for x in [6.0, 11.0, 16.0, 21.0] {
        rig.fill(circle(x, 19.0, 1.8), |_, _| hex(0x5a5e54));
    }
    rig_cab(&mut rig);
    rig_bit(&mut rig, 0.0);
    items.push(item("veh/drill_rig", rig, [15, 23]));
    // Vehicle rigs (#589): each kind's parts, drawn in the same frame as its whole sprite
    // above (so they line up at rest), each pivoting where it turns. Joints are listed in
    // `tt_render::vehicle_rig`; keep them in step.
    vehicle_parts(items);
    salvage_items(items);
    leader_items(items);
    let mut gs = canvas(20, 26);
    gs.shape(
        |x, y| rbox(10.0, 15.0, 7.5, 10.0, 1.0)(x, y).min(circle(10.0, 9.0, 7.5)(x, y)),
        INK,
        1.0,
        lit(hex(0xb0b4b8), hex(0x60646a), 2.0, 18.0),
    );
    gs.fill(rbox(10.0, 11.0, 1.0, 5.0, 0.3), |_, _| hex(0x50545a));
    gs.fill(rbox(10.0, 9.0, 3.5, 1.0, 0.3), |_, _| hex(0x50545a));
    items.push(item("obj/gravestone", gs, [10, 25]));
}

// --------------------------------------------------------------------- HUD + particles

/// Team identity glyphs (§11.4: never colour alone). White, tinted at draw time.
fn glyphs(items: &mut Vec<Item>) {
    let star = |x: f32, y: f32| {
        let (dx, dy) = (x - 8.0, y - 8.5);
        let a = dy.atan2(dx);
        let r = 6.5 * (0.62 + 0.38 * (2.5 * a + PI / 2.0).cos().abs().powf(2.0));
        (dx * dx + dy * dy).sqrt() - r
    };
    let shapes: [Box<dyn Fn(f32, f32) -> f32>; 8] = [
        Box::new(circle(8.0, 8.0, 6.0)),
        Box::new(rbox(8.0, 8.0, 5.5, 5.5, 0.8)),
        Box::new(|x: f32, y: f32| {
            // Triangle pointing up.
            let (px, py) = ((x - 8.0).abs(), y - 9.5);
            (px * 0.866 + py * 0.5).max(-py - 5.0) - 2.0
        }),
        Box::new(rotate(rbox(8.0, 8.0, 5.0, 5.0, 0.6), 8.0, 8.0, PI / 4.0)),
        Box::new(star),
        Box::new(|x: f32, y: f32| {
            rbox(8.0, 8.0, 6.0, 2.0, 0.5)(x, y).min(rbox(8.0, 8.0, 2.0, 6.0, 0.5)(x, y))
        }),
        Box::new(|x: f32, y: f32| {
            // Hexagon.
            let (px, py) = ((x - 8.0).abs(), (y - 8.0).abs());
            (px * 0.866 + py * 0.5).max(py) - 5.8
        }),
        Box::new(|x: f32, y: f32| {
            let d = circle(8.0, 8.0, 5.0)(x, y);
            d.abs() - 1.6
        }),
    ];
    for (i, s) in shapes.iter().enumerate() {
        let mut c = canvas(16, 16);
        c.shape(s, [0.0, 0.0, 0.0, 0.8], 1.0, |_, _| hex(0xffffff));
        items.push(tinted(item(&format!("glyph/{i}"), c, [8, 8])));
    }
    // The active worm's marker (#250): a down-pointing arrow, tinted by team.
    let mut arrow = canvas(16, 18);
    arrow.shape(
        |x: f32, y: f32| {
            // A triangle pointing down (tip at y = 16) on a short stem.
            let tri = ((x - 8.0).abs() - (16.0 - y) * 0.5)
                .max(y - 16.0)
                .max(7.0 - y);
            tri.min(rbox(8.0, 4.0, 2.2, 3.5, 0.5)(x, y))
        },
        [0.0, 0.0, 0.0, 0.85],
        1.2,
        |_, _| hex(0xffffff),
    );
    items.push(tinted(item("ui/arrow", arrow, [8, 17])));
}

fn hud_and_particles(items: &mut Vec<Item>) {
    let mut x = canvas(24, 24);
    let ring = |px: f32, py: f32| circle(12.0, 12.0, 7.0)(px, py).abs() - 1.0;
    x.shape(ring, [0.0, 0.0, 0.0, 0.6], 1.0, |_, _| hex(0xffffff));
    for a in 0..4 {
        let ang = a as f32 * PI / 2.0;
        let (s, c) = ang.sin_cos();
        x.shape(
            capsule(
                12.0 + c * 6.0,
                12.0 + s * 6.0,
                12.0 + c * 10.5,
                12.0 + s * 10.5,
                0.9,
            ),
            [0.0, 0.0, 0.0, 0.6],
            1.0,
            |_, _| hex(0xffffff),
        );
    }
    items.push(tinted(item("hud/crosshair", x, [12, 12])));

    // Solid white for HUD rectangles (bars, panels): sample its centre.
    let mut white = canvas(8, 8);
    white.fill(|_, _| -1.0, |_, _| hex(0xffffff));
    items.push(tinted(item("hud/white", white, [4, 4])));
    // Right-pointing arrow (wind indicator; flip for left).
    let mut arrow = canvas(20, 16);
    arrow.shape(
        |px, py| {
            let tri = (py - 8.0).abs() * 0.9 + (px - 17.0);
            tri.max(3.0 - px)
        },
        [0.0, 0.0, 0.0, 0.7],
        1.2,
        |_, _| hex(0xffffff),
    );
    items.push(tinted(item("hud/arrow", arrow, [10, 8])));
    // The HUD redesign (#579): a soft-edged disc (dial faces, pips, badges), a ring, and a
    // chevron (the wind gauge), all white to be tinted.
    let mut disc = canvas(32, 32);
    disc.fill(circle(16.0, 16.0, 15.0), |_, _| hex(0xffffff));
    items.push(tinted(item("hud/disc", disc, [16, 16])));
    let mut ring = canvas(32, 32);
    ring.fill(
        |px, py| circle(16.0, 16.0, 14.0)(px, py).abs() - 1.6,
        |_, _| hex(0xffffff),
    );
    items.push(tinted(item("hud/ring", ring, [16, 16])));
    let mut chevron = canvas(12, 16);
    chevron.fill(
        |px, py| {
            // A ">" stroke: the distance to a bent line, 2.2 px thick.
            let d = ((py - 8.0).abs() * 0.75 + px - 8.0).abs() / 1.25;
            d.max(1.0 - px).max(px - 11.0) - 1.4
        },
        |_, _| hex(0xffffff),
    );
    items.push(tinted(item("hud/chevron", chevron, [6, 8])));
    // A skull (#567): a doomed mole's plate. White to be tinted; the eyes and nose cut out.
    let mut skull = canvas(16, 16);
    skull.fill(
        |px, py| {
            let dome = circle(8.0, 6.8, 5.8)(px, py);
            // The jaw: a rounded box under the dome.
            let jx = (px - 8.0).abs() - 3.4;
            let jy = (py - 11.8).abs() - 2.4;
            let jaw =
                jx.max(jy).min(0.0) + (jx.max(0.0).powi(2) + jy.max(0.0).powi(2)).sqrt() - 0.6;
            let head = dome.min(jaw);
            let eye = circle(5.7, 7.4, 1.75)(px, py).min(circle(10.3, 7.4, 1.75)(px, py));
            let nose = (9.5 - py)
                .max(py - 11.4)
                .max((px - 8.0).abs() - (11.4 - py) * 0.6);
            let teeth = ((px - 8.0).abs() - 2.6)
                .max((py - 13.6).abs() - 0.6)
                .max(0.55 - ((px - 8.0 + 0.85).rem_euclid(1.7) - 0.85).abs());
            head.max(-eye).max(-nose).max(-teeth)
        },
        |_, _| hex(0xffffff),
    );
    items.push(tinted(item("hud/skull", skull, [8, 8])));

    // A soft contact shadow (#438): a blurred black ellipse, drawn under things on the
    // ground and stretched to their width.
    let mut shadow = canvas(32, 10);
    shadow.fill(
        |_, _| -1.0,
        |x, y| {
            let (u, v) = ((x - 16.0) / 16.0, (y - 5.0) / 5.0);
            let r2 = u * u + v * v;
            [0.0, 0.0, 0.0, ((1.0 - r2).max(0.0)).powf(1.6)]
        },
    );
    items.push(item("fx/shadow", shadow, [16, 5]));

    let mut smoke = canvas(32, 32);
    smoke.fill(circle(16.0, 16.0, 15.0), |px, py| {
        let d = (((px - 16.0).powi(2) + (py - 16.0).powi(2)).sqrt() / 15.0).min(1.0);
        let n = tile_fbm(px, py, 32.0, 3, 3, 77);
        [1.0, 1.0, 1.0, (1.0 - d * d) * (0.55 + 0.45 * n)]
    });
    items.push(tinted(item("fx/smoke", smoke, [16, 16])));
    // Clods (#513): lumpy chunks of ground thrown out of a crater, pale and lit as solids so
    // the renderer can tint them by the material they came from. Three shapes.
    for (k, seed) in [3.0f32, 7.0, 11.0].into_iter().enumerate() {
        let mut clod = canvas(12, 12);
        let shape = move |x: f32, y: f32| {
            let (dx, dy) = (x - 6.0, y - 6.0);
            let a = dy.atan2(dx);
            let r = 4.3 + 1.1 * (3.0 * a + seed).sin() + 0.7 * (5.0 * a + 2.0 * seed).sin();
            (dx * dx + dy * dy).sqrt() - r
        };
        clod.fill(shape, move |x, y| {
            let n = tile_fbm(x * 2.0, y * 2.0, 24.0, 4, 3, 40 + seed as u32);
            let g = 0.72 + 0.35 * n;
            [g, g * 0.98, g * 0.95, 1.0]
        });
        clod.relight(2.0, 0.08);
        items.push(tinted(item(&format!("fx/clod/{k}"), clod, [6, 6])));
    }
    let mut spark = canvas(8, 8);
    spark.fill(circle(4.0, 4.0, 3.5), |px, py| {
        let d = ((px - 4.0).powi(2) + (py - 4.0).powi(2)).sqrt() / 3.5;
        [1.0, 1.0, 1.0, (1.0 - d).clamp(0.0, 1.0).powf(1.5)]
    });
    items.push(tinted(item("fx/spark", spark, [4, 4])));
    let mut chunk = canvas(8, 8);
    chunk.shape(
        rotate(rbox(4.0, 4.0, 2.5, 2.0, 0.6), 4.0, 4.0, 0.4),
        [0.0, 0.0, 0.0, 0.7],
        0.7,
        |_, _| hex(0xffffff),
    );
    items.push(tinted(item("fx/debris", chunk, [4, 4])));
    // Team shield bubble (#363): a bright rim, a faint fill and a highlight, white for tinting.
    let mut bubble = canvas(32, 32);
    bubble.fill(circle(16.0, 16.0, 15.5), |px, py| {
        let d = ((px - 16.0).powi(2) + (py - 16.0).powi(2)).sqrt() / 15.0;
        let rim = (1.0 - ((d - 0.92) / 0.1).abs()).clamp(0.0, 1.0);
        let shine =
            (1.0 - (((px - 10.0).powi(2) + (py - 9.0).powi(2)).sqrt() / 4.0)).clamp(0.0, 1.0);
        let a = (0.12 + 0.85 * rim + 0.6 * shine).min(1.0);
        [1.0, 1.0, 1.0, if d <= 1.03 { a } else { 0.0 }]
    });
    items.push(tinted(item("fx/shield", bubble, [16, 16])));
    // Blasts (#512), white for tinting: a soft glow for flashes, a shockwave ring, a soft
    // streak for arcs and pillars of light, and the ice block a frozen mole stands in.
    let mut glow = canvas(32, 32);
    glow.fill(circle(16.0, 16.0, 16.0), |px, py| {
        let d = (((px - 16.0).powi(2) + (py - 16.0).powi(2)).sqrt() / 16.0).min(1.0);
        [1.0, 1.0, 1.0, (1.0 - d).powf(1.8)]
    });
    items.push(tinted(item("fx/glow", glow, [16, 16])));
    let mut ring = canvas(48, 48);
    ring.fill(circle(24.0, 24.0, 24.0), |px, py| {
        let d = ((px - 24.0).powi(2) + (py - 24.0).powi(2)).sqrt() / 24.0;
        // A bright leading edge with a soft wake inside it.
        let edge = (1.0 - ((d - 0.93) / 0.06).abs()).clamp(0.0, 1.0);
        let wake = ((d - 0.55) / 0.38).clamp(0.0, 1.0).powi(2) * 0.35;
        [
            1.0,
            1.0,
            1.0,
            (edge + wake).min(1.0) * if d <= 1.0 { 1.0 } else { 0.0 },
        ]
    });
    items.push(tinted(item("fx/ring", ring, [24, 24])));
    let mut streak = canvas(32, 8);
    streak.fill(rbox(16.0, 4.0, 16.0, 4.0, 0.0), |px, py| {
        let across = 1.0 - ((py - 4.0) / 4.0).abs();
        let along = (1.0 - ((px - 16.0) / 16.0).abs()).min(0.25) / 0.25;
        [1.0, 1.0, 1.0, across.max(0.0).powf(1.5) * along]
    });
    items.push(tinted(item("fx/streak", streak, [16, 4])));
    let mut ice = canvas(24, 32);
    ice.shape(
        rbox(12.0, 16.0, 10.5, 14.5, 2.5),
        [0.85, 0.95, 1.0, 0.9],
        0.8,
        |px, py| {
            let shine = (1.0 - ((px - 7.0 + (py - 8.0) * 0.4).abs() / 2.0)).clamp(0.0, 1.0);
            let a = 0.14 + 0.5 * shine * if py < 22.0 { 1.0 } else { 0.0 };
            [0.75 + 0.25 * shine, 0.9 + 0.1 * shine, 1.0, a]
        },
    );
    // A couple of cracks.
    ice.fill(capsule(15.0, 6.0, 18.5, 12.0, 0.3), |_, _| {
        [1.0, 1.0, 1.0, 0.7]
    });
    ice.fill(capsule(18.5, 12.0, 16.5, 16.0, 0.3), |_, _| {
        [1.0, 1.0, 1.0, 0.6]
    });
    items.push(item("fx/iceblock", ice, [12, 16]));
}

/// All sprites plus their animations.
/// Texels per world px of the classic sprites (#438): sharp at play zoom on a 4K screen.
pub const SPRITE_SCALE: u32 = 3;

/// Every sprite at [`SPRITE_SCALE`], the mole as a rig.
pub fn sprites() -> (Vec<Item>, BTreeMap<String, Animation>) {
    sprites_at(SPRITE_SCALE, Mole::Rig)
}

/// How the mole is drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mole {
    /// As a rig of parts (#442), plus the resting frame (`worm/idle/0`, for icons and art
    /// checks) and `worm/jump` (self-destruct's projectile).
    Rig,
    /// As whole frames per pose (#331, #409): the 8-bit style's stepped animation.
    Frames,
}

/// Every sprite at `scale` texels per world px. Big, soft effects (blasts, smoke) are
/// drawn at most at 2, which they don't need more than.
pub fn sprites_at(scale: u32, how: Mole) -> (Vec<Item>, BTreeMap<String, Animation>) {
    let mut items = Vec::new();
    let mut anims = BTreeMap::new();
    at_scale(scale, || {
        hats(&mut items);
        match how {
            Mole::Frames => worm_frames(&mut items, &mut anims),
            Mole::Rig => {
                mole_rig(&mut items);
                items.push(item("worm/idle/0", mole(Pose::REST), [15, 31]));
                // Self-destruct flies the mole itself as a projectile.
                let jump = Pose {
                    stretch: 3.0,
                    tail: -3.0,
                    lean: 0.2,
                    ..Pose::REST
                };
                items.push(item("worm/jump", mole(jump), [15, 31]));
            }
        }
        projectiles(&mut items);
        more_projectiles(&mut items);
        held_weapons(&mut items);
        objects(&mut items);
        decor_items(&mut items);
    });
    // Solid things get volume (#438); glyphs, effects and the HUD's art stay flat.
    for it in &mut items {
        it.img.relight(3.0, 0.35);
    }
    at_scale(scale, || glyphs(&mut items));
    at_scale(scale.min(2), || {
        effects(&mut items, &mut anims);
        hud_and_particles(&mut items);
    });
    // Weapon icons (#421) last: some reuse the sprites above.
    let content = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../content");
    let icons = super::icons::weapon_icons(&super::icons::roster(&content), &items);
    items.extend(icons);
    (items, anims)
}

/// Ellipse centred on `(cx, cy)` with radii `(a, b)` (an approximate distance, good for
/// anti-aliasing).
fn ellipse(cx: f32, cy: f32, a: f32, b: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| {
        let (u, v) = ((x - cx) / a, (y - cy) / b);
        ((u * u + v * v).sqrt() - 1.0) * a.min(b)
    }
}

/// #72: a crate's parachute canopy and the explosion flipbook.
fn effects(items: &mut Vec<Item>, anims: &mut BTreeMap<String, Animation>) {
    // Canopy: a striped dome with a scalloped hem, and four lines down to the crate's top
    // (the pivot).
    let (w, h) = (40u32, 36u32);
    let mut c = canvas(w, h);
    let (cx, top) = (20.0, 15.0);
    for x in [-14.0f32, -5.0, 5.0, 14.0] {
        c.fill(capsule(cx + x, top, cx + x * 0.25, 35.0, 0.45), |_, _| {
            hex(0x5a4a3a)
        });
    }
    let dome = move |x: f32, y: f32| {
        let scallop = (y - top) - 1.6 * ((x - cx) * 0.5).cos().abs();
        ellipse(cx, top, 19.0, 13.0)(x, y).max(scallop)
    };
    c.fill(dome, move |x, y| {
        let gore = (((x - cx) / 19.0).clamp(-1.0, 1.0).asin() / PI * 5.0 + 2.5).floor() as i32;
        let base = if gore % 2 == 0 {
            hex(0xe8463a)
        } else {
            hex(0xf6f2e8)
        };
        // Lit from above: darker towards the hem.
        mix(
            base,
            hex(0x3a2a2a),
            ((y - 3.0) / 14.0).clamp(0.0, 1.0) * 0.35,
        )
    });
    items.push(item("crate/parachute", c, [20, 35]));

    // Explosion flipbooks (#72, #409, #512): a billowing fireball of overlapping lobes and
    // turbulence that swells fast and slows, rises, cools from white through yellow, orange
    // and red to soot, and thins away; the ring, flash and lingering smoke are separate.
    // Three warm variants (`fx/blast`, `fx/blast1`, `fx/blast2`) and a neutral one to tint
    // by element (`fx/burst`: white-hot to grey). 20 frames of 30 ms each.
    for (name, seed, warm) in [
        ("fx/blast", 11u32, true),
        ("fx/blast1", 23, true),
        ("fx/blast2", 37, true),
        ("fx/burst", 51, false),
    ] {
        let mut frames = Vec::new();
        for i in 0..BLAST_FRAMES {
            let t = i as f32 / (BLAST_FRAMES - 1) as f32;
            let c = fireball(t, seed, warm);
            let frame = format!("{name}/{i}");
            frames.push(frame.clone());
            items.push(item(&frame, c, [32, 32]));
        }
        anims.insert(
            name.into(),
            Animation {
                frames,
                frame_ms: 30,
                looping: false,
            },
        );
    }
    // Flames (#551): three looping tongues of fire, 12 frames of 50 ms each.
    for (name, seed) in [("fx/flame", 61u32), ("fx/flame1", 73), ("fx/flame2", 89)] {
        let mut frames = Vec::new();
        for i in 0..FLAME_FRAMES {
            let c = flame(i as f32 / FLAME_FRAMES as f32, seed);
            let frame = format!("{name}/{i}");
            frames.push(frame.clone());
            items.push(item(&frame, c, [8, 25]));
        }
        anims.insert(
            name.into(),
            Animation {
                frames,
                frame_ms: 50,
                looping: true,
            },
        );
    }
}

/// Frames in each looping flame flipbook (#551).
const FLAME_FRAMES: usize = 12;

/// Frames in each explosion flipbook (#512).
const BLAST_FRAMES: usize = 20;

/// One frame of a looping flame at phase `t` (0..1) for flipbook `seed` (#551): a tongue of
/// fire on a 16 x 28 canvas with its base at (8, 25), licked upward by turbulence that scrolls
/// one full tile per loop, so the last frame runs into the first. Hot white-yellow at the
/// root, orange, then red tips thinning into nothing.
fn flame(t: f32, seed: u32) -> Canvas {
    let mut c = canvas(16, 28);
    let smooth = |a: f32, b: f32, x: f32| {
        let u = ((x - a) / (b - a)).clamp(0.0, 1.0);
        u * u * (3.0 - 2.0 * u)
    };
    c.fill(
        |_, _| -1.0,
        move |x, y| {
            // Height up the flame: 0 at the base, 1 at the tip.
            let h = (25.0 - y) / 23.0;
            if !(-0.12..=1.0).contains(&h) {
                return [0.0; 4];
            }
            // Turbulence scrolling up, tiling in y so the loop is seamless.
            let n1 = tile_fbm(x * 1.3, y * 1.3 + t * 36.0, 36.0, 4, 3, seed) - 0.5;
            let n2 = tile_fbm(x * 2.1 + 7.0, y * 2.1 + t * 72.0, 72.0, 6, 3, seed + 5) - 0.5;
            // The tongue sways more towards its tip.
            let sway = (n1 * 7.0 + (t * std::f32::consts::TAU + seed as f32).sin() * 1.2) * h;
            let hw = 6.2 * (1.0 - h).max(0.0).powf(0.8) * (0.55 + 0.45 * smooth(-0.12, 0.25, h));
            let dx = (x - 8.0 - sway).abs();
            let dens = 1.0 - dx / hw.max(0.3) - n2 * 0.9 * h;
            let edge = smooth(0.0, 0.35, dens);
            let heat = (dens * 0.75 + (1.0 - h) * 0.5 + n2 * 0.45 - 0.3).clamp(0.0, 1.0);
            let stops = [
                (0.0, hex(0x5a1e10)),
                (0.25, hex(0xc0381a)),
                (0.5, hex(0xff7a20)),
                (0.75, hex(0xffc84a)),
                (1.0, hex(0xfff6d0)),
            ];
            let col = ramp(&stops, heat);
            // Thin, ragged tips; the root fades into the ground.
            let a = edge * (1.0 - smooth(0.7, 1.0, h)) * smooth(-0.12, 0.02, h);
            [col[0], col[1], col[2], a]
        },
    );
    c
}

/// One frame of a fireball at `t` (0..1) for flipbook `seed` (#512): its widest lobes span
/// about 58 px of the 64 px canvas, and it stays inside the frame as it rises. `warm` colours it by temperature (white, yellow, orange,
/// red, soot); otherwise white-hot to grey, for the renderer to tint by element.
fn fireball(t: f32, seed: u32, warm: bool) -> Canvas {
    let mut c = canvas(64, 64);
    let rand = |k: u32| {
        let mut h = seed.wrapping_mul(0x9E37_79B9) ^ k.wrapping_mul(0x85EB_CA6B);
        h ^= h >> 15;
        h = h.wrapping_mul(0x2C1B_3C6D);
        h ^= h >> 12;
        (h & 0xFFFF) as f32 / 65536.0
    };
    // Swells fast and slows, as a blast does, and rises as it cools.
    let grow = 1.0 - (1.0 - t).powf(2.6);
    let big = 7.0 + 19.0 * grow;
    let lift = 4.0 * t * t;
    let lobes: Vec<(f32, f32, f32)> = (0..8)
        .map(|k| {
            let a = std::f32::consts::TAU * (k as f32 + 0.6 * rand(k)) / 8.0;
            let d = big * (0.3 + 0.25 * rand(k + 10));
            let r = big * (0.45 + 0.25 * rand(k + 20));
            // Upper lobes rise more: the cloud leans into a cap.
            let up = (-a.sin()).max(0.0) * lift;
            (32.0 + a.cos() * d, 32.0 + a.sin() * d - lift - up, r)
        })
        .collect();
    let smooth = |a: f32, b: f32, x: f32| {
        let u = ((x - a) / (b - a)).clamp(0.0, 1.0);
        u * u * (3.0 - 2.0 * u)
    };
    c.fill(
        |x, y| circle(32.0, 32.0, 31.5)(x, y),
        move |x, y| {
            // Density: the strongest lobe, plus the core, roughened by turbulence that rolls
            // outward as it grows.
            let mut dens: f32 = 0.0;
            for &(cx, cy, r) in &lobes {
                let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() / r;
                dens = dens.max(1.0 - d);
            }
            let core = 1.0 - ((x - 32.0).powi(2) + (y - 32.0 + lift).powi(2)).sqrt() / (big * 0.7);
            dens = dens.max(core);
            let n = tile_fbm(x + t * 9.0, y - t * 14.0, 64.0, 6, 4, seed) - 0.5;
            let edge = smooth(0.0, 0.18, dens + n * (0.35 + 0.4 * t));
            // Thins away late; smoke puffs carry on in the renderer.
            let fade = 1.0 - smooth(0.6, 1.0, t) * 0.9;
            // Softly inside the frame, so no wisp is cut off at its edge.
            let rim = ((x - 32.0).powi(2) + (y - 32.0).powi(2)).sqrt();
            let fade = fade * (1.0 - smooth(25.0, 31.0, rim));
            // Temperature: hottest deep inside and early, cooling outward and over time.
            // Mostly by depth from the core, so the lobes don't each glow like petals.
            let heat =
                (dens * 0.5 + core.max(0.0) * 1.1 + n * 0.8 + 0.4 - t * 1.25).clamp(0.0, 1.0);
            let col = if warm {
                let stops = [
                    (0.0, hex(0x2e2724)),
                    (0.18, hex(0x5a1e10)),
                    (0.38, hex(0xd2501a)),
                    (0.62, hex(0xffa832)),
                    (0.82, hex(0xfff0b0)),
                    (1.0, hex(0xffffff)),
                ];
                ramp(&stops, heat)
            } else {
                let g = 0.35 + 0.65 * heat;
                [g, g, g, 1.0]
            };
            [col[0], col[1], col[2], edge * fade]
        },
    );
    c
}

/// A colour ramp through `stops` (position, colour), at `x`.
fn ramp(stops: &[(f32, Rgba)], x: f32) -> Rgba {
    let x = x.clamp(0.0, 1.0);
    for w in stops.windows(2) {
        let ((a, ca), (b, cb)) = (w[0], w[1]);
        if x <= b {
            return mix(ca, cb, (x - a) / (b - a).max(1e-6));
        }
    }
    stops.last().map_or([1.0; 4], |s| s.1)
}

// ---------------------------------------------------------------------- terrain tiles

/// Terrain tile edge, px.
pub const TILE: u32 = 128;

#[derive(Clone, Copy)]
enum Crust {
    Grass,
    Ripple,
    Snow,
    Ash,
    Brick,
    Crystal,
    Coral,
}

struct ThemeArt {
    id: &'static str,
    fill: (u32, u32, u32), // base, dark, speck
    strata: bool,
    crust: Crust,
    crust_colors: (u32, u32),
}

const THEMES: [ThemeArt; 8] = [
    ThemeArt {
        id: "grassland",
        fill: (0x9a6a3c, 0x5e3b1f, 0xc89a62),
        strata: false,
        crust: Crust::Grass,
        crust_colors: (0x6fbf34, 0x2f6a1a),
    },
    ThemeArt {
        id: "desert",
        fill: (0xd8b07a, 0xa07848, 0xf0d8a8),
        strata: true,
        crust: Crust::Ripple,
        crust_colors: (0xf0d49a, 0xc09a60),
    },
    ThemeArt {
        id: "arctic",
        fill: (0x8a9cb0, 0x56657a, 0xc8d8e8),
        strata: true,
        crust: Crust::Snow,
        crust_colors: (0xffffff, 0xb8cce0),
    },
    ThemeArt {
        id: "volcanic",
        fill: (0x4a3a38, 0x241a1a, 0xe0602a),
        strata: true,
        crust: Crust::Ash,
        crust_colors: (0x5a5250, 0x2a2424),
    },
    ThemeArt {
        id: "urban",
        fill: (0x8a8680, 0x55524e, 0xb0aca4),
        strata: false,
        crust: Crust::Brick,
        crust_colors: (0xb05a3a, 0x6a3020),
    },
    ThemeArt {
        id: "jungle",
        fill: (0x6a4a2a, 0x3a2814, 0x8a7040),
        strata: false,
        crust: Crust::Grass,
        crust_colors: (0x3aa040, 0x145a20),
    },
    ThemeArt {
        id: "alien",
        fill: (0x5a3a7a, 0x2a1a44, 0x60e0b0),
        strata: false,
        crust: Crust::Crystal,
        crust_colors: (0x70f0c0, 0x2a8a8a),
    },
    ThemeArt {
        id: "underwater",
        fill: (0xc0a878, 0x7a6a48, 0xe8dcc0),
        strata: true,
        crust: Crust::Coral,
        crust_colors: (0xf07a8a, 0x8a3a6a),
    },
];

/// Tileable Worley noise: distances to the nearest and second-nearest feature points.
fn cells(u: f32, v: f32, n: i32, seed: u32) -> (f32, f32) {
    let k = n as f32 / TILE as f32;
    let (x, y) = (u * k, v * k);
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    let (mut f1, mut f2) = (f32::MAX, f32::MAX);
    for j in -1..=1 {
        for i in -1..=1 {
            let (cx, cy) = (ix + i, iy + j);
            let (wx, wy) = (cx.rem_euclid(n), cy.rem_euclid(n));
            let px = cx as f32 + hash(wx, wy, seed);
            let py = cy as f32 + hash(wx, wy, seed ^ 0x9e37);
            let d = ((x - px).powi(2) + (y - py).powi(2)).sqrt();
            if d < f1 {
                f2 = f1;
                f1 = d;
            } else if d < f2 {
                f2 = d;
            }
        }
    }
    (f1, f2)
}

fn tile(f: impl Fn(f32, f32) -> Rgba) -> Canvas {
    let mut c = Canvas::new(TILE, TILE);
    for y in 0..TILE {
        for x in 0..TILE {
            c.set(x, y, f(x as f32, y as f32));
        }
    }
    c
}

fn fill_tile(t: &ThemeArt, seed: u32) -> Canvas {
    let (base, dark, speck) = (hex(t.fill.0), hex(t.fill.1), hex(t.fill.2));
    let size = TILE as f32;
    tile(|u, v| {
        let n = tile_fbm(u, v, size, 4, 4, seed);
        let mut c = mix(base, dark, (n - 0.35) * 1.6);
        if t.strata {
            let band = ((v / size * 6.0 + 0.8 * tile_fbm(u, v, size, 2, 2, seed + 9)) * TAU).sin();
            c = mix(c, dark, 0.18 * (band * 0.5 + 0.5));
        }
        // Pebble cracks.
        let (f1, f2) = cells(u, v, 8, seed + 3);
        c = mix(c, dark, (1.0 - ((f2 - f1) * 14.0).clamp(0.0, 1.0)) * 0.35);
        let h = hash(u as i32, v as i32, seed + 5);
        if h > 0.985 {
            c = mix(c, speck, 0.8);
        } else if h < 0.012 {
            c = mix(c, dark, 0.7);
        }
        c
    })
}

fn crust_tile(t: &ThemeArt, seed: u32) -> Canvas {
    let (hi, lo) = (hex(t.crust_colors.0), hex(t.crust_colors.1));
    let size = TILE as f32;
    tile(|u, v| {
        let n = tile_fbm(u, v, size, 4, 3, seed);
        match t.crust {
            Crust::Grass => {
                // Vertical blades: per-column shade, wobbling with depth.
                let col = (u + 3.0 * (v / size * TAU * 2.0).sin()).rem_euclid(size) as i32;
                let blade = hash(col, 0, seed);
                mix(lo, hi, 0.25 + 0.55 * blade + 0.3 * (n - 0.5))
            }
            Crust::Ripple => {
                let r = ((v / size * 10.0 + 1.2 * n) * TAU).sin() * 0.5 + 0.5;
                mix(lo, hi, 0.35 + 0.5 * r)
            }
            Crust::Snow => {
                let sparkle = if hash(u as i32, v as i32, seed) > 0.992 {
                    0.3
                } else {
                    0.0
                };
                mix(lo, hi, 0.55 + 0.6 * (n - 0.5) + sparkle)
            }
            Crust::Ash => {
                let ember = hash(u as i32, v as i32, seed) > 0.994;
                if ember {
                    hex(0xff7a2a)
                } else {
                    mix(lo, hi, n)
                }
            }
            Crust::Brick => {
                let row = (v / 16.0).floor();
                let off = if row as i32 % 2 == 0 { 0.0 } else { 16.0 };
                let (bx, by) = ((u + off).rem_euclid(32.0), v.rem_euclid(16.0));
                if bx < 2.0 || by < 2.0 {
                    hex(0xa8a098)
                } else {
                    let id = hash(((u + off) / 32.0) as i32 % 4, row as i32, seed);
                    mix(hi, lo, 0.2 + 0.4 * id + 0.3 * (n - 0.5))
                }
            }
            Crust::Crystal => {
                let (f1, f2) = cells(u, v, 6, seed);
                let facet = ((f2 - f1) * 3.0).clamp(0.0, 1.0);
                mix(lo, hi, 0.3 + 0.7 * facet * (1.0 - f1 * 0.5))
            }
            Crust::Coral => {
                let (f1, _) = cells(u, v, 10, seed);
                let blob = 1.0 - (f1 * 1.6).clamp(0.0, 1.0);
                mix(lo, hi, 0.25 + 0.75 * blob)
            }
        }
    })
}

/// One fill and one crust tile per theme.
pub fn terrain_tiles() -> Vec<Item> {
    let mut items = Vec::new();
    for (i, t) in THEMES.iter().enumerate() {
        let seed = 1000 + i as u32 * 31;
        for (kind, img) in [
            ("fill", fill_tile(t, seed)),
            ("crust", crust_tile(t, seed + 17)),
        ] {
            items.push(Item {
                name: format!("{}/{kind}", t.id),
                img,
                pivot: [0, 0],
                tint: false,
                tile: true,
            });
        }
    }
    items
}

/// Leaders (#715): `leader/crown`, the badge over a leading mole, and `leader/<id>`, each
/// card's icon: a heraldic shield in the card's colour with its emblem. Pivot at the centre.
fn leader_items(items: &mut Vec<Item>) {
    const C: f32 = 7.0;
    let new = || canvas(14, 14);
    // The crown: three points with jewels over a band.
    let mut c = new();
    c.shape(
        or2(
            poly(&[
                (1.6, 11.0),
                (1.2, 4.0),
                (4.4, 7.0),
                (7.0, 2.2),
                (9.6, 7.0),
                (12.8, 4.0),
                (12.4, 11.0),
            ]),
            rbox(C, 10.6, 5.6, 1.4, 0.4),
        ),
        INK,
        0.8,
        lit(hex(0xffe07a), hex(0xb07a18), 2.0, 12.0),
    );
    c.fill(circle(7.0, 8.6, 1.0), |_, _| hex(0xe02a3a));
    c.fill(circle(4.0, 9.4, 0.7), |_, _| hex(0x3a7ae0));
    c.fill(circle(10.0, 9.4, 0.7), |_, _| hex(0x3ac07a));
    for (x, y) in [(1.2, 4.0), (7.0, 2.2), (12.8, 4.0)] {
        c.fill(circle(x, y, 0.8), |_, _| hex(0xfff4c4));
    }
    items.push(item_f("leader/crown", c, [C, C]));
    // The cards: a shield, then an emblem in cream.
    let shield = || {
        poly(&[
            (1.4, 1.6),
            (12.6, 1.6),
            (12.4, 7.0),
            (10.4, 10.6),
            (7.0, 12.8),
            (3.6, 10.6),
            (1.6, 7.0),
        ])
    };
    let cream = |_: f32, _: f32| hex(0xf6ecd2);
    let dark = |_: f32, _: f32| hex(0x2a221c);
    let cards: [(&str, u32, u32); 8] = [
        ("medic", 0xe8e4dc, 0x8a8478),
        ("sapper", 0x9a6a3a, 0x4a3018),
        ("gunner", 0x7a8a4a, 0x3a4420),
        ("warlord", 0xb83a2e, 0x5a1610),
        ("scout", 0x3a9a94, 0x1a4a48),
        ("juggernaut", 0x7a8088, 0x34383e),
        ("alchemist", 0x7a4aa8, 0x3a2058),
        ("engineer", 0xd88a2a, 0x7a4410),
    ];
    for (id, hi, lo) in cards {
        let mut c = new();
        c.shape(shield(), INK, 0.8, lit(hex(hi), hex(lo), 2.0, 12.0));
        match id {
            "medic" => {
                c.fill(rbox(C, 6.4, 1.1, 3.4, 0.2), |_, _| hex(0xd02a2a));
                c.fill(rbox(C, 6.4, 3.4, 1.1, 0.2), |_, _| hex(0xd02a2a));
            }
            "sapper" => {
                c.fill(circle(6.4, 7.6, 3.0), dark);
                c.fill(capsule(8.4, 5.0, 10.2, 3.2, 0.5), dark);
                c.fill(circle(10.6, 2.8, 0.9), |_, _| hex(0xffc040));
                c.fill(circle(5.4, 6.6, 0.8), |_, _| hex(0x8a8070));
            }
            "gunner" => {
                c.fill(circle(C, 6.6, 3.6), cream);
                c.fill(circle(C, 6.6, 2.6), |_, _| hex(0x7a8a4a));
                c.fill(rbox(C, 6.6, 4.4, 0.4, 0.1), cream);
                c.fill(rbox(C, 6.6, 0.4, 4.4, 0.1), cream);
                c.fill(circle(C, 6.6, 0.8), |_, _| hex(0xd02a2a));
            }
            "warlord" => {
                c.fill(capsule(3.6, 3.6, 10.2, 10.0, 0.6), cream);
                c.fill(capsule(10.4, 3.6, 3.8, 10.0, 0.6), cream);
                c.fill(capsule(3.0, 9.2, 4.8, 10.8, 0.6), dark);
                c.fill(capsule(11.0, 9.2, 9.2, 10.8, 0.6), dark);
            }
            "scout" => {
                c.fill(
                    poly(&[(3.0, 9.4), (7.0, 3.0), (11.0, 9.4), (7.0, 7.2)]),
                    cream,
                );
            }
            "juggernaut" => {
                c.fill(rbox(C, 7.4, 3.4, 3.0, 0.6), cream);
                c.fill(rbox(C, 4.0, 2.2, 1.0, 0.3), cream);
                c.fill(rbox(C, 7.4, 2.2, 0.5, 0.1), |_, _| hex(0x34383e));
            }
            "alchemist" => {
                c.fill(circle(C, 8.0, 3.0), cream);
                c.fill(rbox(C, 4.0, 1.0, 2.0, 0.3), cream);
                c.fill(circle(C, 8.6, 2.0), |_, _| hex(0x5ae08a));
                c.fill(circle(6.0, 7.6, 0.5), |_, _| hex(0xd8ffe4));
            }
            _ => {
                // Engineer: an I-beam.
                c.fill(rbox(C, 3.8, 3.6, 0.8, 0.2), cream);
                c.fill(rbox(C, 9.4, 3.6, 0.8, 0.2), cream);
                c.fill(rbox(C, 6.6, 1.0, 2.6, 0.1), cream);
            }
        }
        items.push(item_f(&format!("leader/{id}"), c, [C, C]));
    }
}

/// Theme ids covered by [`terrain_tiles`] (must match `tt_render::background::BUILTIN_THEMES`).
/// Vehicle rig parts (#589), facing right, in each kind's whole-sprite frame.
/// Crafting salvage (ADR 0005, #609): one small piece per kind, drawn in the world where a
/// drop lies and as its icon in the Craft tab. Pivot at the centre.
fn salvage_items(items: &mut Vec<Item>) {
    const C: f32 = 5.0;
    let new = || canvas(10, 10);
    // Scrap: a bent plate with rivets.
    let mut c = new();
    c.shape(
        rotate(rbox(C, C, 3.6, 2.4, 0.6), C, C, -0.35),
        INK,
        0.8,
        lit(hex(0xb8c2cc), hex(0x5a646e), 2.0, 8.0),
    );
    c.fill(
        rotate(rbox(C, C + 1.2, 3.0, 0.3, 0.1), C, C, -0.35),
        |_, _| hex(0x48525c),
    );
    for (x, y) in [(3.0, 4.6), (6.8, 3.4), (3.6, 6.6), (7.2, 5.4)] {
        c.fill(circle(x, y, 0.45), |_, _| hex(0xe8eef2));
    }
    items.push(item_f("salvage/scrap", c, [C, C]));
    // Powder: a tied sack with a black spill.
    let mut c = new();
    c.shape(
        |x, y| circle(C, 6.0, 3.2)(x, y).min(rbox(C, 2.6, 1.0, 1.0, 0.4)(x, y)),
        INK,
        0.8,
        lit(hex(0xd8bc84), hex(0x8a6a3a), 2.0, 9.0),
    );
    c.fill(rbox(C, 3.4, 1.6, 0.35, 0.2), |_, _| hex(0x6a3a20));
    c.fill(circle(7.6, 8.6, 1.2), |_, _| hex(0x24201c));
    c.fill(circle(8.8, 8.9, 0.6), |_, _| hex(0x24201c));
    items.push(item_f("salvage/powder", c, [C, C]));
    // Stone: a rounded grey chunk.
    let mut c = new();
    c.shape(
        poly(&[
            (1.6, 6.2),
            (2.8, 2.8),
            (6.0, 1.8),
            (8.6, 4.0),
            (8.4, 7.6),
            (4.4, 8.6),
        ]),
        INK,
        0.8,
        lit(hex(0xb0aa9e), hex(0x5e584e), 2.0, 8.5),
    );
    c.fill(circle(4.0, 4.2, 0.6), |_, _| hex(0xd4cec2));
    items.push(item_f("salvage/stone", c, [C, C]));
    // Wire: a spool, dark flanges either side of copper windings, a loose end.
    let mut c = new();
    c.fill(capsule(7.4, 6.6, 9.4, 8.8, 0.35), |_, _| hex(0xe0904a));
    c.shape(
        rbox(C, C, 2.6, 2.9, 0.6),
        INK,
        0.6,
        lit(hex(0xf0a860), hex(0xa0521e), 2.0, 8.0),
    );
    let mut y = 2.6;
    while y < 7.6 {
        c.fill(rbox(C, y, 2.5, 0.16, 0.1), |_, _| hex(0x8a4418));
        y += 0.9;
    }
    for x in [1.9, 8.1] {
        c.shape(
            rbox(x, C, 0.8, 4.0, 0.4),
            INK,
            0.6,
            lit(hex(0x6a6e74), hex(0x34363a), 1.0, 9.0),
        );
    }
    items.push(item_f("salvage/wire", c, [C, C]));
    // Crystal: a violet cluster with a bright facet.
    let mut c = new();
    c.shape(
        or2(
            poly(&[(3.6, 9.0), (2.4, 4.0), (4.4, 0.8), (6.2, 4.0), (5.6, 9.0)]),
            poly(&[(5.4, 9.0), (6.4, 5.2), (8.2, 3.6), (8.8, 6.0), (7.6, 9.0)]),
        ),
        INK,
        0.7,
        lit(hex(0xd8a8ff), hex(0x6a3aa8), 1.0, 9.0),
    );
    c.fill(
        poly(&[(3.6, 8.0), (3.0, 4.2), (4.4, 1.8), (4.2, 8.0)]),
        |_, _| hex(0xf4e4ff),
    );
    items.push(item_f("salvage/crystal", c, [C, C]));
    // Ice shard: a pale splinter.
    let mut c = new();
    c.shape(
        poly(&[(2.0, 8.6), (3.4, 3.0), (6.6, 0.8), (8.2, 4.4), (5.0, 9.2)]),
        INK,
        0.7,
        lit(hex(0xeaf8ff), hex(0x6aa8d0), 1.0, 9.0),
    );
    c.fill(
        poly(&[(3.4, 7.6), (4.2, 3.6), (6.2, 2.0), (4.6, 7.8)]),
        |_, _| hex(0xffffff),
    );
    items.push(item_f("salvage/ice_shard", c, [C, C]));
    // Lava rock: dark basalt with glowing cracks.
    let mut c = new();
    c.shape(
        poly(&[
            (1.4, 6.6),
            (2.6, 2.6),
            (6.4, 1.6),
            (8.8, 4.6),
            (8.0, 8.2),
            (3.8, 8.8),
        ]),
        INK,
        0.8,
        lit(hex(0x5a4a44), hex(0x241c1a), 2.0, 8.5),
    );
    c.fill(capsule(3.0, 4.0, 5.4, 6.0, 0.35), |_, _| hex(0xffa040));
    c.fill(capsule(5.4, 6.0, 7.6, 4.8, 0.3), |_, _| hex(0xff7a20));
    c.fill(capsule(5.4, 6.0, 5.0, 8.2, 0.28), |_, _| hex(0xff7a20));
    items.push(item_f("salvage/lava_rock", c, [C, C]));
    // Alien alloy: a green-sheened hex nut.
    let mut c = new();
    let hexa: Vec<(f32, f32)> = (0..6)
        .map(|k| {
            let t = k as f32 * TAU / 6.0 + PI / 6.0;
            (C + t.cos() * 4.0, C + t.sin() * 4.0)
        })
        .collect();
    let hexa: &'static [(f32, f32)] = Box::leak(hexa.into_boxed_slice());
    c.shape(
        poly(hexa),
        INK,
        0.8,
        lit(hex(0x9af0c8), hex(0x2a7a6a), 1.0, 9.0),
    );
    c.fill(circle(C, C, 1.5), |_, _| hex(0x103a34));
    c.fill(capsule(2.6, 3.8, 4.4, 2.6, 0.35), |_, _| hex(0xe4fff4));
    items.push(item_f("salvage/alien_alloy", c, [C, C]));
}

/// Surface decoration (#577): plants, stones and bits that live on the terrain, per theme.
/// Standing pieces pivot at the middle of their base; hanging ones (`decor/hang/*`) at the
/// middle of their top.
fn decor_items(items: &mut Vec<Item>) {
    let leaf =
        |c: &mut Canvas, x: f32, y: f32, len: f32, ang: f32, w: f32, light: Rgba, dark: Rgba| {
            let (s, co) = ang.sin_cos();
            let (ex, ey) = (x + co * len, y + s * len);
            c.shape(
                capsule(x, y, ex, ey, w),
                INK,
                0.35,
                lit(light, dark, y.min(ey) - w, y.max(ey) + w),
            );
        };
    // Bush: overlapping leafy balls with a few berries or blossoms.
    for (name, light, dark, dot) in [
        ("bush", hex(0x7cc04a), hex(0x2e6a24), Some(hex(0xd8423a))),
        ("bush2", hex(0x93c858), hex(0x3c7428), None),
        ("bush_dry", hex(0xb89a58), hex(0x6a5426), None),
        ("bush_frost", hex(0xc8e0e4), hex(0x6a8a94), None),
        (
            "bush_alien",
            hex(0xd07ae0),
            hex(0x5a2a7a),
            Some(hex(0x9af0ff)),
        ),
    ] {
        let mut c = canvas(12, 8);
        let blobs = [
            (3.4, 5.6, 2.6),
            (6.0, 4.4, 3.4),
            (8.8, 5.6, 2.6),
            (5.0, 6.4, 2.2),
            (7.4, 6.4, 2.2),
        ];
        c.shape(
            move |x, y| {
                blobs
                    .iter()
                    .map(|&(bx, by, r)| circle(bx, by, r)(x, y))
                    .fold(f32::MAX, f32::min)
                    .max(y - 7.9)
            },
            INK,
            0.5,
            lit(light, dark, 1.0, 8.0),
        );
        for (x, y) in [(4.6, 3.6), (6.8, 2.8), (8.4, 4.4)] {
            c.fill(circle(x, y, 0.55), move |_, _| {
                mix(light, hex(0xffffff), 0.35)
            });
        }
        if let Some(d) = dot {
            for (x, y) in [(3.4, 4.6), (7.4, 3.6), (9.2, 5.6), (5.6, 5.8)] {
                c.fill(circle(x, y, 0.5), move |_, _| d);
            }
        }
        items.push(item_f(&format!("decor/{name}"), c, [6.0, 7.9]));
    }
    // Flowers: a stem, two leaves and a bloom.
    for (name, petal, heart) in [
        ("flower_red", hex(0xe84a4a), hex(0xffd84a)),
        ("flower_yellow", hex(0xffd23a), hex(0xb0601e)),
        ("flower_white", hex(0xf4f4ee), hex(0xffc83a)),
        ("flower_blue", hex(0x6a8cff), hex(0xfff0a0)),
    ] {
        let mut c = canvas(5, 8);
        c.fill(capsule(2.5, 7.9, 2.5, 3.0, 0.3), |_, _| hex(0x3c7a2a));
        leaf(
            &mut c,
            2.5,
            6.2,
            1.6,
            -0.5,
            0.5,
            hex(0x6ab04a),
            hex(0x2e6a24),
        );
        leaf(
            &mut c,
            2.5,
            5.6,
            1.6,
            PI + 0.5,
            0.5,
            hex(0x6ab04a),
            hex(0x2e6a24),
        );
        for k in 0..5 {
            let t = k as f32 * TAU / 5.0;
            c.shape(
                circle(2.5 + t.cos() * 1.0, 2.4 + t.sin() * 1.0, 0.85),
                INK,
                0.3,
                move |_, _| petal,
            );
        }
        c.fill(circle(2.5, 2.4, 0.6), move |_, _| heart);
        items.push(item_f(&format!("decor/{name}"), c, [2.5, 7.9]));
    }
    // Fern: arching fronds.
    let mut c = canvas(10, 8);
    for (ang, len) in [
        (-2.3, 4.6),
        (-1.9, 5.6),
        (-1.57, 6.0),
        (-1.25, 5.6),
        (-0.85, 4.6),
    ] {
        leaf(
            &mut c,
            5.0,
            7.8,
            len,
            ang,
            0.55,
            hex(0x5aa83a),
            hex(0x245a1a),
        );
    }
    items.push(item_f("decor/fern", c, [5.0, 7.9]));
    // Big-leaf plant (jungle).
    let mut c = canvas(12, 10);
    for (ang, len) in [(-2.5, 5.5), (-1.95, 7.0), (-1.2, 7.0), (-0.65, 5.5)] {
        leaf(
            &mut c,
            6.0,
            9.8,
            len,
            ang,
            1.3,
            hex(0x4ab06a),
            hex(0x1a5a34),
        );
    }
    items.push(item_f("decor/bigleaf", c, [6.0, 9.9]));
    // Reeds and dry grass: thin blades.
    for (name, light, dark, tip) in [
        ("reeds", hex(0x8ab84a), hex(0x3a6024), Some(hex(0x6a4428))),
        ("dry_grass", hex(0xd8c078), hex(0x8a7038), None),
        ("weeds", hex(0x7aa848), hex(0x3a5a24), None),
    ] {
        let mut c = canvas(7, 9);
        for (k, (x, h, lean)) in [
            (1.6, 6.0, -0.5),
            (2.8, 8.0, -0.15),
            (3.6, 7.2, 0.1),
            (4.6, 8.4, 0.3),
            (5.6, 5.6, 0.6),
        ]
        .into_iter()
        .enumerate()
        {
            c.fill(
                capsule(x, 8.9, x + lean * 1.6, 8.9 - h, 0.32),
                move |_, y| mix(dark, light, 1.0 - y / 9.0),
            );
            if let (Some(t), true) = (tip, k % 2 == 1) {
                c.fill(
                    capsule(x + lean * 1.5, 9.4 - h, x + lean * 1.6, 8.0 - h + 2.6, 0.55),
                    move |_, _| t,
                );
            }
        }
        items.push(item_f(&format!("decor/{name}"), c, [3.5, 8.95]));
    }
    // Pebbles: a few stones half sunk.
    for (name, light, dark) in [
        ("pebbles", hex(0xb4ada0), hex(0x625a4e)),
        ("pebbles_dark", hex(0x6a625c), hex(0x2a2624)),
        ("pebbles_sand", hex(0xe0c890), hex(0x9a7a44)),
    ] {
        let mut c = canvas(9, 4);
        for (x, y, rx, ry) in [
            (2.2, 3.0, 1.6, 1.1),
            (4.8, 2.6, 2.0, 1.5),
            (7.2, 3.2, 1.2, 0.8),
        ] {
            c.shape(
                ellipse(x, y, rx, ry),
                INK,
                0.4,
                lit(light, dark, y - ry, y + ry),
            );
        }
        items.push(item_f(&format!("decor/{name}"), c, [4.5, 3.95]));
    }
    // A rock: a weathered boulder with moss on top (or not).
    for (name, moss) in [("rock_moss", true), ("rock", false)] {
        let mut c = canvas(9, 6);
        c.shape(
            poly(&[
                (0.6, 5.9),
                (1.4, 2.6),
                (3.6, 0.9),
                (6.6, 1.2),
                (8.4, 3.4),
                (8.6, 5.9),
            ]),
            INK,
            0.6,
            lit(hex(0xa8a296), hex(0x524c44), 0.5, 6.0),
        );
        if moss {
            c.fill(
                |x, y| (y - (1.6 + 0.4 * (x * 1.7).sin())).max(circle(4.4, 1.2, 3.6)(x, y)),
                |_, _| hex(0x6aa040),
            );
        }
        items.push(item_f(&format!("decor/{name}"), c, [4.6, 5.95]));
    }
    // Mushrooms: a cluster of caps.
    for (name, cap, spots, glow) in [
        ("mushroom", hex(0xd8463a), Some(hex(0xfff4e8)), false),
        ("mushroom_brown", hex(0xa8743a), None, false),
        ("mushroom_glow", hex(0x6af0d8), None, true),
    ] {
        let mut c = canvas(7, 6);
        for (x, h, r) in [(2.2, 3.4, 1.6), (4.8, 4.6, 2.0)] {
            c.fill(capsule(x, 5.9, x, 5.9 - h + r * 0.5, 0.45), |_, _| {
                hex(0xefe4d0)
            });
            let top = 5.9 - h;
            c.shape(
                move |px, py| circle(x, top + r * 0.6, r)(px, py).max(py - (top + r * 0.6)),
                INK,
                0.4,
                lit(
                    if glow {
                        mix(cap, hex(0xffffff), 0.5)
                    } else {
                        mix(cap, hex(0xffffff), 0.15)
                    },
                    mix(cap, hex(0x000000), 0.35),
                    top - r * 0.4,
                    top + r * 0.6,
                ),
            );
            if let Some(sp) = spots {
                c.fill(circle(x - r * 0.35, top + 0.2, 0.35), move |_, _| sp);
                c.fill(circle(x + r * 0.3, top - 0.1, 0.3), move |_, _| sp);
            }
        }
        items.push(item_f(&format!("decor/{name}"), c, [3.5, 5.95]));
    }
    // Small cactus (desert).
    let mut c = canvas(6, 9);
    let green = lit(hex(0x7ab05a), hex(0x2e5a2a), 0.5, 5.5);
    c.shape(
        |x, y| {
            capsule(3.0, 8.9, 3.0, 1.6, 1.2)(x, y)
                .min(
                    capsule(3.0, 6.0, 1.0, 4.4, 0.65)(x, y)
                        .min(capsule(1.0, 4.6, 1.0, 3.0, 0.65)(x, y)),
                )
                .min(
                    capsule(3.0, 5.0, 5.0, 3.8, 0.6)(x, y)
                        .min(capsule(5.0, 4.0, 5.0, 2.2, 0.6)(x, y)),
                )
        },
        INK,
        0.5,
        green,
    );
    c.fill(circle(3.0, 1.2, 0.6), |_, _| hex(0xff8ab0));
    items.push(item_f("decor/cactus", c, [3.0, 8.95]));
    // Bones: a skull and a long bone.
    let mut c = canvas(9, 4);
    c.shape(capsule(1.2, 3.2, 5.4, 2.6, 0.45), INK, 0.35, |_, _| {
        hex(0xeee6d4)
    });
    for (x, y) in [(1.0, 2.8), (1.0, 3.6), (5.6, 2.2), (5.6, 3.0)] {
        c.shape(circle(x, y, 0.55), INK, 0.3, |_, _| hex(0xeee6d4));
    }
    c.shape(
        |x, y| circle(7.2, 2.2, 1.6)(x, y).min(rbox(7.2, 3.3, 1.0, 0.6, 0.3)(x, y)),
        INK,
        0.4,
        lit(hex(0xf4ecdc), hex(0xa89c84), 0.5, 4.0),
    );
    c.fill(circle(6.6, 2.2, 0.4), |_, _| hex(0x2a2420));
    c.fill(circle(7.8, 2.2, 0.4), |_, _| hex(0x2a2420));
    items.push(item_f("decor/bones", c, [4.5, 3.95]));
    // Snow drift: a soft heap.
    let mut c = canvas(12, 4);
    c.shape(
        |x, y| ellipse(6.0, 4.4, 5.8, 3.2)(x, y).max(y - 3.95),
        INK,
        0.3,
        lit(hex(0xffffff), hex(0xb8d0e0), 1.0, 4.0),
    );
    items.push(item_f("decor/drift", c, [6.0, 3.95]));
    // Twig: a dead branch.
    let mut c = canvas(8, 6);
    c.fill(capsule(1.0, 5.6, 6.6, 1.6, 0.4), |_, _| hex(0x5a4430));
    c.fill(capsule(4.0, 3.6, 3.6, 0.8, 0.3), |_, _| hex(0x5a4430));
    c.fill(capsule(5.2, 2.6, 7.4, 2.4, 0.25), |_, _| hex(0x5a4430));
    items.push(item_f("decor/twig", c, [3.0, 5.95]));
    // Ember rock: cooling lava rock with a glowing seam.
    let mut c = canvas(7, 5);
    c.shape(
        poly(&[(0.5, 4.9), (1.2, 2.0), (3.6, 0.8), (6.2, 2.0), (6.6, 4.9)]),
        INK,
        0.5,
        lit(hex(0x4a3c38), hex(0x1e1816), 0.5, 5.0),
    );
    c.fill(capsule(1.8, 3.2, 3.6, 2.2, 0.3), |_, _| hex(0xffa040));
    c.fill(capsule(3.6, 2.2, 5.2, 3.6, 0.25), |_, _| hex(0xff6a20));
    items.push(item_f("decor/ember_rock", c, [3.5, 4.95]));
    // Crystal shards (alien).
    let mut c = canvas(7, 8);
    for (x, h, lean, col) in [
        (2.0, 5.0, -0.6, hex(0x9af0ff)),
        (3.6, 7.6, 0.0, hex(0xd8a8ff)),
        (5.2, 4.4, 0.7, hex(0x9af0ff)),
    ] {
        let top = (x + lean * 1.5, 7.9 - h);
        let pts: &'static [(f32, f32)] =
            Box::leak(vec![(x - 0.9, 7.9), top, (x + 0.9, 7.9)].into_boxed_slice());
        c.shape(
            poly(pts),
            INK,
            0.4,
            lit(
                mix(col, hex(0xffffff), 0.4),
                mix(col, hex(0x000000), 0.4),
                top.1,
                8.0,
            ),
        );
    }
    items.push(item_f("decor/crystals", c, [3.5, 7.95]));
    // Coral and seaweed (underwater).
    let mut c = canvas(8, 8);
    for (a, b) in [
        ((4.0, 7.9), (4.0, 2.0)),
        ((4.0, 5.6), (1.6, 3.0)),
        ((4.0, 4.6), (6.6, 1.8)),
        ((1.6, 3.0), (1.2, 1.0)),
        ((6.6, 1.8), (7.2, 0.8)),
    ] {
        c.fill(capsule(a.0, a.1, b.0, b.1, 0.7), |_, y| {
            mix(hex(0xff7a6a), hex(0xb03a4a), y / 8.0)
        });
    }
    items.push(item_f("decor/coral", c, [4.0, 7.95]));
    let mut c = canvas(5, 10);
    c.fill(
        |x, y| (x - (2.5 + (y * 0.9).sin() * 1.1)).abs() - 0.7,
        |_, y| mix(hex(0x6ac06a), hex(0x1e5a3a), y / 10.0),
    );
    items.push(item_f("decor/seaweed", c, [2.5, 9.95]));
    // Junk (urban): a dented can and a brick.
    let mut c = canvas(8, 4);
    c.shape(
        rbox(2.6, 2.6, 2.2, 1.3, 0.3),
        INK,
        0.4,
        lit(hex(0xb84a3a), hex(0x6a2a20), 1.0, 4.0),
    );
    c.shape(
        rotate(rbox(6.0, 2.6, 1.0, 1.4, 0.4), 6.0, 2.6, 0.3),
        INK,
        0.4,
        lit(hex(0xd0d4d8), hex(0x7a7e84), 1.0, 4.0),
    );
    items.push(item_f("decor/junk", c, [4.0, 3.95]));
    // The fight's leavings (#673, warlike): sandbags, wire stakes, a dented helmet and a
    // spent shell casing, in worn khaki, wood, steel and brass.
    let mut c = canvas(13, 7);
    for (cx, cy) in [(3.3, 5.0), (6.6, 5.1), (9.8, 5.0), (5.0, 2.6), (8.2, 2.7)] {
        c.shape(rbox(cx, cy, 1.7, 1.1, 0.9), INK, 0.35, move |x, y| {
            let tie = ((x - cx).abs() < 0.25) as i32 as f32 * 0.25;
            mix(
                mix(hex(0xb4a47a), hex(0x6e6244), (y - cy + 1.1) / 2.2),
                hex(0x4a4232),
                tie,
            )
        });
    }
    items.push(item_f("decor/sandbags", c, [6.5, 6.4]));
    let mut c = canvas(12, 9);
    for (a, b) in [
        ((2.0, 8.6), (5.2, 1.0)),
        ((5.4, 8.6), (2.4, 1.2)),
        ((7.4, 8.6), (10.2, 1.4)),
    ] {
        c.shape(capsule(a.0, a.1, b.0, b.1, 0.45), INK, 0.3, |_, y| {
            mix(hex(0x8a6a48), hex(0x4a3624), y / 9.0)
        });
    }
    // Barbed wire sagging between the stakes, with its barbs.
    c.fill(
        |x, y| (y - (3.4 + 1.2 * ((x - 6.0) / 5.0).powi(2))).abs() - 0.18,
        |_, _| hex(0x3a3c40),
    );
    for k in 0..6 {
        let x = 1.6 + k as f32 * 1.8;
        let y = 3.4 + 1.2 * ((x - 6.0) / 5.0).powi(2);
        c.fill(capsule(x - 0.4, y - 0.4, x + 0.4, y + 0.4, 0.12), |_, _| {
            hex(0x55585c)
        });
    }
    items.push(item_f("decor/stakes", c, [6.0, 8.6]));
    let mut c = canvas(8, 4);
    c.shape(
        |x, y| ellipse(4.0, 3.6, 3.0, 2.6)(x, y).max(y - 3.4),
        INK,
        0.35,
        lit(hex(0x7a7e62), hex(0x3c3e30), 1.5, 6.5),
    );
    c.fill(rbox(4.0, 3.4, 3.6, 0.35, 0.2), |_, _| hex(0x4a4c3a));
    c.fill(
        |x, y| ellipse(5.2, 1.8, 0.6, 0.45)(x, y),
        |_, _| hex(0x2a2a22),
    ); // the dent
    items.push(item_f("decor/helmet", c, [4.0, 3.75]));
    let mut c = canvas(9, 4);
    c.shape(rbox(3.8, 2.2, 3.0, 1.1, 0.3), INK, 0.35, |_, y| {
        mix(hex(0xe8c26a), hex(0x8a6a2a), y / 3.4)
    });
    c.shape(
        |x, y| ellipse(7.0, 2.2, 1.0, 1.1)(x, y),
        INK,
        0.35,
        |_, y| mix(hex(0x9a8c78), hex(0x4a443a), y / 3.4),
    );
    items.push(item_f("decor/casing", c, [4.5, 3.4]));
    // Hanging: roots, vines, a cable and icicles (pivot at the top).
    let mut c = canvas(6, 10);
    for (x0, x1, len) in [(2.0, 1.2, 7.0), (3.2, 3.8, 9.6), (4.2, 5.0, 5.4)] {
        c.fill(capsule(x0, 0.0, x1, len, 0.35), |_, y| {
            mix(hex(0x7a5a3a), hex(0x4a3220), y / 10.0)
        });
    }
    items.push(item_f("decor/hang/roots", c, [3.0, 0.05]));
    let mut c = canvas(6, 14);
    c.fill(
        |x, y| (x - (3.0 + (y * 0.6).sin() * 0.9)).abs() - 0.35,
        |_, _| hex(0x3a7a2a),
    );
    for k in 0..6 {
        let y = 1.5 + k as f32 * 2.1;
        let x = 3.0 + (y * 0.6).sin() * 0.9;
        let side = if k % 2 == 0 { 1.0 } else { -1.0 };
        leaf(
            &mut c,
            x,
            y,
            1.6,
            if side > 0.0 { 0.5 } else { PI - 0.5 },
            0.6,
            hex(0x6ac04a),
            hex(0x2a6a24),
        );
    }
    items.push(item_f("decor/hang/vine", c, [3.0, 0.05]));
    let mut c = canvas(12, 6);
    c.fill(
        |x, y| (y - (0.4 + 5.0 * (1.0 - ((x - 6.0) / 6.0).powi(2)))).abs() - 0.45,
        |_, _| hex(0x24262a),
    );
    items.push(item_f("decor/hang/cable", c, [6.0, 0.05]));
    let mut c = canvas(6, 8);
    for (x, len) in [(1.4, 4.0), (3.0, 7.6), (4.6, 5.0)] {
        let pts: &'static [(f32, f32)] =
            Box::leak(vec![(x - 0.8, 0.0), (x + 0.8, 0.0), (x, len)].into_boxed_slice());
        c.shape(
            poly(pts),
            INK,
            0.3,
            lit(hex(0xffffff), hex(0x9ac8e8), 0.0, 8.0),
        );
    }
    items.push(item_f("decor/hang/icicles", c, [3.0, 0.05]));
}

// ------------------------------------------------------------------------- vehicles
// Service liveries (#749): olive drab armour, a field-grey gunship, a navy-grey hovercraft
// and submarine, a worn engineering-yellow drill rig; stencilled markings, panel lines,
// mud low down, dark tinted glass. The pivots and windows match `tt_render::vehicle_rig`.

/// Olive drab, as the kit.
const OD: Rgba = hex(0x6e7444);
/// Field grey for the gunship and the mech.
const FIELD: Rgba = hex(0x6a6e5e);
/// Navy grey for the hovercraft and the submarine.
const NAVY: Rgba = hex(0x5a6672);
/// Engineering yellow, worn.
const ENG: Rgba = hex(0xc8962a);
/// Stencil paint.
const STENCIL: Rgba = hex(0xd8d2b8);
/// Mud.
const MUD: Rgba = hex(0x4a3a26);

/// Armour in `base`, lit from above across `[y0, y1]`, muddied below `mud_from`.
fn armour(base: Rgba, y0: f32, y1: f32, mud_from: f32) -> impl Fn(f32, f32) -> Rgba {
    move |_, y| {
        let t = ((y - y0) / (y1 - y0)).clamp(0.0, 1.0);
        let lit = mix(mix(base, hex(0xf0ead0), 0.22), mix(base, INK, 0.5), t);
        let m = ((y - mud_from) / 3.0).clamp(0.0, 1.0) * 0.55;
        mix(lit, MUD, m)
    }
}

/// Dark tinted glass with a cool glint at its upper left.
fn glass(c: &mut Canvas, sdf: impl Fn(f32, f32) -> f32 + Copy, gx: f32, gy: f32) {
    c.fill(sdf, |x, y| {
        mix(hex(0x4a5a58), hex(0x1a2224), ((x - gx) + (y - gy)) / 8.0)
    });
    c.fill(
        move |x, y| sdf(x, y).max(circle(gx, gy, 1.0)(x, y)),
        |_, _| [0.75, 0.85, 0.85, 0.7],
    );
}

/// A panel line along `a`–`b`.
fn seam(c: &mut Canvas, a: (f32, f32), b: (f32, f32), base: Rgba) {
    c.fill(capsule(a.0, a.1, b.0, b.1, 0.22), move |_, _| {
        mix(base, INK, 0.55)
    });
}

/// Running gear: a track loop with tread plates, mud on its lower run.
fn veh_tracks(c: &mut Canvas, cx: f32, cy: f32, hx: f32, hy: f32) {
    c.shape(
        rbox(cx, cy, hx, hy, hy - 0.5),
        INK,
        1.0,
        armour(hex(0x44463e), cy - hy, cy + hy, cy + 1.0),
    );
    let mut x = cx - hx + 1.5;
    while x < cx + hx - 1.0 {
        for yy in [cy - hy + 0.5, cy + hy - 0.5] {
            c.fill(rbox(x, yy, 0.45, 0.45, 0.1), |_, _| hex(0x18190f));
        }
        x += 2.0;
    }
}

fn tank_hull(c: &mut Canvas) {
    // A sloped glacis at the front, a raked back, skirts over the tracks.
    let hull = |x: f32, y: f32| {
        rbox(16.0, 12.5, 11.5, 3.6, 0.8)(x, y)
            .max((x + (y - 9.0) * 1.1 - 28.0) / 1.5)
            .max((-x + (y - 9.0) * 0.6 + 4.5) / 1.2)
    };
    c.shape(hull, INK, 1.0, armour(OD, 9.0, 16.0, 14.0));
    seam(c, (6.0, 13.6), (26.0, 13.6), OD);
    // Skirt bolts, a towing hook and a stencilled chevron and number bars.
    for x in [7.5, 12.0, 16.5, 21.0] {
        c.fill(circle(x, 15.0, 0.4), |_, _| hex(0x34381e));
    }
    c.fill(capsule(19.2, 10.6, 20.4, 12.0, 0.32), |_, _| STENCIL);
    c.fill(capsule(20.4, 12.0, 21.6, 10.6, 0.32), |_, _| STENCIL);
    for x in [8.0, 9.4] {
        c.fill(rbox(x, 11.4, 0.35, 0.9, 0.05), |_, _| STENCIL);
    }
    // Jerrycan on the back deck.
    c.shape(rbox(6.2, 8.4, 1.4, 1.1, 0.3), INK, 0.4, |_, _| {
        hex(0x5a6038)
    });
}

fn tank_turret(c: &mut Canvas) {
    // A low, faceted turret with a mantlet, a hatch and a periscope.
    let t = |x: f32, y: f32| {
        rbox(13.5, 7.6, 5.4, 2.6, 1.2)(x, y)
            .max((x + (y - 5.0) * 0.8 - 19.5) / 1.3)
            .max(y - 9.5)
    };
    c.shape(
        t,
        INK,
        1.0,
        armour(mix(OD, hex(0xffffff), 0.05), 4.5, 9.5, 20.0),
    );
    c.shape(
        rbox(19.0, 7.4, 1.3, 1.6, 0.4),
        INK,
        0.6,
        armour(OD, 5.8, 9.0, 20.0),
    );
    c.fill(rbox(12.8, 4.6, 2.0, 0.55, 0.3), |_, _| hex(0x3a3e24));
    c.fill(rbox(16.0, 4.6, 0.5, 0.7, 0.1), |_, _| hex(0x2a2c26));
    seam(c, (9.0, 8.4), (17.5, 8.4), OD);
}

fn tank_barrel(c: &mut Canvas) {
    c.shape(
        rbox(23.5, 7.4, 6.5, 0.95, 0.4),
        INK,
        1.0,
        armour(OD, 6.4, 8.4, 20.0),
    );
    // A fume extractor and the muzzle brake.
    c.shape(
        rbox(24.0, 7.4, 1.3, 1.25, 0.4),
        INK,
        0.4,
        armour(OD, 6.2, 8.6, 20.0),
    );
    c.shape(rbox(29.6, 7.4, 1.0, 1.4, 0.3), INK, 0.5, |_, _| {
        hex(0x3a3e24)
    });
}

fn heli_body(c: &mut Canvas) {
    // A gunship: a canopy nose, a tapering boom, a fin at the tail rotor, a stub wing with
    // a rocket pod, skids.
    let cabin = |x: f32, y: f32| {
        let nose = circle(17.5, 14.0, 5.5)(x, y);
        let box_ = rbox(12.0, 14.0, 6.0, 5.5, 2.5)(x, y);
        nose.min(box_)
            .max(y - 19.5)
            .max(9.0 - y + (x - 18.0).max(0.0) * 0.4)
    };
    let boom = |x: f32, y: f32| {
        let t = ((x - 16.0) / 15.0).clamp(0.0, 1.0);
        rbox(24.0, 11.8 - t * 0.6, 8.0, 2.4 - t * 1.3, 0.8)(x, y)
    };
    let fin = rbox(31.0, 9.6, 1.4, 3.6, 0.6);
    c.shape(
        move |x, y| cabin(x, y).min(boom(x, y)).min(fin(x, y)),
        INK,
        1.0,
        armour(FIELD, 8.0, 20.0, 18.0),
    );
    // Engine housing under the mast with an exhaust.
    c.shape(
        rbox(12.0, 7.6, 4.2, 1.4, 1.0),
        INK,
        0.6,
        armour(FIELD, 6.2, 9.0, 30.0),
    );
    c.fill(rbox(8.4, 8.0, 0.9, 0.7, 0.3), |_, _| hex(0x2a2c26));
    c.fill(rbox(13.0, 5.6, 0.8, 1.4, 0.3), |_, _| hex(0x2a2c30));
    // Canopy: tinted glass over the crew (the rider's eyes are at (16, 12.5)).
    glass(
        c,
        |x, y| circle(16.5, 12.6, 3.3)(x, y).max(y - 15.0).max(11.5 - x),
        15.0,
        10.6,
    );
    seam(c, (9.0, 15.5), (20.5, 15.5), FIELD);
    seam(c, (11.0, 10.0), (11.0, 18.5), FIELD);
    // Stub wing and rocket pod, a stencilled number on the boom.
    c.shape(rbox(11.0, 16.6, 3.6, 0.6, 0.3), INK, 0.5, |_, _| {
        hex(0x4a4e42)
    });
    c.shape(rbox(11.0, 17.9, 2.8, 1.0, 0.9), INK, 0.5, |_, _| {
        hex(0x3a3e34)
    });
    c.fill(circle(13.6, 17.9, 0.5), |_, _| hex(0x1a1c1e));
    for x in [22.0, 23.3] {
        c.fill(rbox(x, 11.6, 0.35, 0.9, 0.05), |_, _| STENCIL);
    }
    // Skids on struts.
    c.fill(rbox(13.0, 22.5, 8.0, 0.6, 0.3), |_, _| hex(0x2a2c30));
    c.fill(capsule(20.6, 22.4, 21.6, 21.6, 0.5), |_, _| hex(0x2a2c30));
    for x in [9.0, 17.0] {
        c.fill(rbox(x, 21.0, 0.45, 1.6, 0.2), |_, _| hex(0x2a2c30));
    }
}

fn hover_skirt(c: &mut Canvas) {
    c.shape(
        rbox(16.0, 16.0, 14.0, 3.0, 3.0),
        INK,
        1.0,
        armour(hex(0x34363a), 13.0, 19.0, 30.0),
    );
    for x in [6.0, 11.0, 16.0, 21.0, 26.0] {
        c.fill(rbox(x, 17.0, 0.25, 1.6, 0.1), |_, _| hex(0x0e0e12));
    }
}

fn hover_deck(c: &mut Canvas) {
    // A grey landing craft: a raised bridge with tinted windows, a bow ramp, a hull number.
    c.shape(
        |x, y| rbox(15.0, 11.0, 11.5, 3.0, 1.2)(x, y).min(rbox(19.0, 8.6, 4.6, 2.6, 1.0)(x, y)),
        INK,
        1.0,
        armour(NAVY, 6.0, 14.0, 30.0),
    );
    glass(c, |x, y| rbox(20.0, 8.9, 3.2, 1.1, 0.5)(x, y), 18.0, 8.1);
    // The bow ramp, raised.
    c.shape(
        |x, y| rbox(26.6, 11.0, 1.2, 2.6, 0.5)(x, y),
        INK,
        0.6,
        armour(mix(NAVY, INK, 0.15), 8.5, 13.5, 30.0),
    );
    seam(c, (4.5, 12.6), (25.0, 12.6), NAVY);
    for x in [9.0, 10.4] {
        c.fill(rbox(x, 11.2, 0.4, 1.0, 0.05), |_, _| STENCIL);
    }
    // The fan's duct.
    c.shape(
        |x, y| circle(6.0, 6.0, 4.5)(x, y).max(-circle(6.0, 6.0, 3.6)(x, y)),
        INK,
        0.8,
        armour(NAVY, 1.5, 10.5, 30.0),
    );
    c.fill(rbox(6.0, 10.4, 0.8, 1.2, 0.3), |_, _| hex(0x34383e));
}

fn mech_leg(c: &mut Canvas, x: f32) {
    c.shape(
        |px, py| {
            rbox(x, 24.0, 2.3, 6.2, 1.0)(px, py).min(rbox(x + 1.0, 30.0, 4.0, 1.2, 0.5)(px, py))
        },
        INK,
        1.0,
        armour(hex(0x5a5e60), 18.0, 31.0, 28.5),
    );
    // A piston down the shin and hazard stripes on the foot.
    c.fill(rbox(x - 0.9, 25.0, 0.45, 4.0, 0.2), |_, _| hex(0xa8aca8));
    c.fill(circle(x, 24.5, 1.1), |_, _| hex(0x2a2e34));
    c.fill(
        move |px, py| rbox(x + 1.0, 30.0, 4.0, 1.2, 0.5)(px, py),
        |px, _| {
            if (px * 0.9) as i32 % 2 == 0 {
                mix(ENG, MUD, 0.3)
            } else {
                hex(0x1e1e1a)
            }
        },
    );
}

fn mech_body(c: &mut Canvas) {
    // An armoured walker: a hull with a sloped brow over a slit visor (the rider's eyes at
    // (18, 9.5)), shoulder armour, an exhaust stack, the hips' joints.
    c.shape(
        |x, y| rbox(14.0, 12.0, 10.0, 7.5, 2.0)(x, y).max((x + (5.0 - y) * 0.8 - 23.0) / 1.3),
        INK,
        1.0,
        armour(FIELD, 4.5, 19.5, 17.5),
    );
    glass(c, |x, y| rbox(18.0, 9.5, 4.5, 1.6, 0.6)(x, y), 15.5, 8.6);
    c.fill(rbox(18.0, 9.5, 4.5, 0.35, 0.1), |_, _| {
        [0.85, 0.6, 0.2, 0.55]
    });
    c.shape(
        rbox(7.0, 8.0, 3.4, 3.0, 1.2),
        INK,
        0.6,
        armour(mix(FIELD, OD, 0.5), 5.0, 11.0, 30.0),
    );
    c.fill(rbox(25.0, 14.0, 2.5, 1.5, 0.5), |_, _| hex(0x3a3e44));
    c.fill(rbox(5.2, 3.8, 0.8, 1.8, 0.3), |_, _| hex(0x2a2c26));
    seam(c, (4.5, 16.5), (23.5, 16.5), FIELD);
    for x in [9.0, 10.3] {
        c.fill(rbox(x, 13.8, 0.4, 1.0, 0.05), |_, _| STENCIL);
    }
    for x in [9.0, 19.0] {
        c.fill(circle(x, 18.5, 1.6), |_, _| hex(0x3a3e44));
    }
}

fn sub_hull(c: &mut Canvas) {
    let hull = |x: f32, y: f32| {
        rbox(17.0, 12.0, 15.0, 4.5, 4.5)(x, y).min(rbox(15.0, 6.0, 4.0, 3.0, 1.0)(x, y))
    };
    c.shape(hull, INK, 1.0, armour(NAVY, 3.0, 16.5, 40.0));
    // The red-brown anti-fouling under the waterline.
    c.fill(
        move |x, y| hull(x, y).max(13.6 - y),
        |_, y| mix(hex(0x7a3428), hex(0x3a1610), (y - 13.6) / 3.0),
    );
    seam(c, (3.0, 13.6), (31.5, 13.6), hex(0x7a3428));
    // A small porthole (the rider's eyes at (24, 11.5)), a hull number, the periscope.
    glass(c, |x, y| circle(24.0, 11.5, 1.6)(x, y), 23.4, 10.9);
    for x in [9.0, 10.4] {
        c.fill(rbox(x, 10.4, 0.4, 1.1, 0.05), |_, _| STENCIL);
    }
    c.fill(rbox(16.0, 2.5, 0.5, 1.5, 0.3), |_, _| hex(0x2a2c30));
    c.fill(rbox(13.0, 4.6, 1.8, 0.4, 0.2), |_, _| mix(NAVY, INK, 0.4));
}

fn rig_cab(c: &mut Canvas) {
    // A worn yellow engineering cab with a hazard-striped bumper, grime and a window (the
    // rider's eyes at (11, 11)).
    c.shape(
        rbox(13.0, 12.5, 9.0, 4.0, 1.5),
        INK,
        1.0,
        armour(ENG, 8.5, 16.5, 14.5),
    );
    glass(c, |x, y| rbox(11.0, 11.0, 3.0, 1.8, 0.6)(x, y), 9.0, 10.0);
    c.fill(
        |x, y| rbox(21.0, 14.5, 1.4, 1.8, 0.3)(x, y),
        |x, y| {
            if ((x + y) * 0.9) as i32 % 2 == 0 {
                ENG
            } else {
                hex(0x1e1e1a)
            }
        },
    );
    for x in [5.0, 9.0, 17.0] {
        c.fill(rbox(x, 15.5, 0.8, 0.8, 0.2), |_, _| hex(0x2a2c26));
    }
    seam(c, (5.0, 13.8), (20.0, 13.8), ENG);
    c.fill(rbox(4.5, 6.8, 0.9, 2.2, 0.4), |_, _| hex(0x3a3c40));
    // A beacon on the roof.
    c.fill(rbox(16.0, 8.0, 1.0, 0.6, 0.4), |_, _| hex(0xc86a1a));
}

fn rig_bit(c: &mut Canvas, off: f32) {
    let cone = |x: f32, y: f32| {
        let half = (34.0 - x) * 0.5;
        ((y - 13.0).abs() - half).max(22.0 - x).max(x - 34.0)
    };
    c.shape(cone, INK, 1.0, lit(hex(0xa8aca8), hex(0x4a4e52), 8.0, 18.0));
    // A spiral flute: slanted dark bands, shifted by half a pitch in the second frame.
    c.fill(
        move |x, y| {
            let band = ((x + (y - 13.0) * 0.8 + off) / 2.5).fract() - 0.5;
            (band.abs() - 0.14).max(cone(x, y) + 0.4)
        },
        |_, _| hex(0x3a3e42),
    );
}

fn vehicle_parts(items: &mut Vec<Item>) {
    // A road wheel: rim, hub and spokes so its turning shows; pivot at its centre.
    let mut wheel = canvas(5, 5);
    wheel.shape(
        circle(2.5, 2.5, 2.0),
        INK,
        0.6,
        lit(hex(0x7a7e72), hex(0x3e4238), 0.5, 4.5),
    );
    wheel.fill(circle(2.5, 2.5, 0.7), |_, _| hex(0x2a2c26));
    for a in 0..3 {
        let t = a as f32 * std::f32::consts::TAU / 3.0;
        let (sx, sy) = (2.5 + t.cos() * 1.4, 2.5 + t.sin() * 1.4);
        wheel.fill(circle(sx, sy, 0.35), |_, _| hex(0x2a2c26));
    }
    items.push(item_f("veh/wheel", wheel, [2.5, 2.5]));

    // Tank: tracks, hull, turret and barrel (both pivot at the turret ring, (14, 8)).
    let mut tracks = canvas(32, 24);
    veh_tracks(&mut tracks, 16.0, 18.5, 14.0, 4.0);
    items.push(item("veh/tank/tracks", tracks, [16, 23]));
    let mut hull = canvas(32, 24);
    tank_hull(&mut hull);
    items.push(item("veh/tank/hull", hull, [16, 23]));
    let mut dome = canvas(32, 24);
    tank_turret(&mut dome);
    items.push(item_f("veh/tank/turret", dome, [14.0, 8.0]));
    let mut barrel = canvas(32, 24);
    tank_barrel(&mut barrel);
    items.push(item_f("veh/tank/barrel", barrel, [14.0, 8.0]));

    // Helicopter: the body with its mast; the main rotor blade (pivot at its middle) and
    // the tail rotor (pivot at its hub) spin on their own.
    let mut body = canvas(34, 24);
    heli_body(&mut body);
    items.push(item("veh/helicopter/body", body, [13, 23]));
    let mut blade = canvas(26, 2);
    blade.fill(rbox(13.0, 1.0, 12.5, 0.55, 0.5), |_, _| hex(0x2a2c30));
    blade.fill(rbox(1.2, 1.0, 0.8, 0.5, 0.3), |_, _| hex(0xc8a83a));
    blade.fill(rbox(24.8, 1.0, 0.8, 0.5, 0.3), |_, _| hex(0xc8a83a));
    blade.fill(circle(13.0, 1.0, 0.9), |_, _| hex(0x5a5e66));
    items.push(item_f("veh/helicopter/blade", blade, [13.0, 1.0]));
    let mut tail = canvas(7, 7);
    tail.fill(rbox(3.5, 3.5, 3.2, 0.45, 0.4), |_, _| hex(0x2a2c30));
    tail.fill(rbox(3.5, 3.5, 0.45, 3.2, 0.4), |_, _| hex(0x2a2c30));
    tail.fill(circle(3.5, 3.5, 0.7), |_, _| hex(0x5a5e66));
    items.push(item_f("veh/helicopter/tail", tail, [3.5, 3.5]));

    // The strike plane (#662): a stubby propeller bomber flying right (the scene mirrors
    // it), a long fuselage with a glazed nose, a wing seen edge-on, a tail fin, and a bomb
    // bay; the propeller is its own part, spun by the scene. Olive drab over a grey belly.
    let mut plane = canvas(56, 22);
    plane.shape(
        |x, y| {
            let fuselage = rbox(27.0, 11.0, 20.0, 4.6, 4.2)(x, y);
            let nose = circle(46.0, 11.0, 4.4)(x, y);
            let fin = |x: f32, y: f32| {
                // A swept fin rising from the tail.
                let t = ((x - 6.0) / 8.0).clamp(0.0, 1.0);
                rbox(10.0, 6.0 + 3.0 * t, 4.5, 5.0 - 2.0 * t, 1.0)(x, y)
            };
            fuselage.min(nose).min(fin(x, y))
        },
        INK,
        1.0,
        |_, y| {
            if y > 12.0 {
                mix(hex(0x8a908a), hex(0x4a4e4a), (y - 12.0) / 4.0)
            } else {
                mix(
                    mix(OD, hex(0xf0ead0), 0.2),
                    OD,
                    ((y - 2.0) / 10.0).clamp(0.0, 1.0),
                )
            }
        },
    );
    // Wing, edge-on, with the engine nacelle under it.
    plane.shape(rbox(28.0, 12.0, 9.0, 1.3, 1.2), INK, 0.8, |_, _| {
        mix(OD, INK, 0.3)
    });
    plane.shape(
        rbox(33.0, 14.5, 4.0, 2.0, 1.8),
        INK,
        0.8,
        armour(OD, 12.5, 16.5, 30.0),
    );
    // Tailplane.
    plane.fill(rbox(9.0, 11.5, 4.5, 0.9, 0.8), |_, _| mix(OD, INK, 0.35));
    // Glazed nose and cockpit.
    glass(&mut plane, |x, y| circle(46.5, 10.2, 2.6)(x, y), 45.8, 9.2);
    glass(
        &mut plane,
        |x, y| rbox(39.0, 7.6, 2.6, 1.3, 1.0)(x, y),
        37.5,
        7.0,
    );
    // Roundel and bomb bay doors.
    plane.fill(circle(20.0, 10.0, 2.0), |_, _| STENCIL);
    plane.fill(circle(20.0, 10.0, 1.1), |_, _| hex(0x9a2e22));
    plane.fill(rbox(26.0, 15.4, 5.0, 0.5, 0.3), |_, _| INK);
    items.push(item_f("veh/plane/body", plane, [28.0, 11.0]));
    // The propeller seen side-on: a blade whose length the scene swings, and the spinner.
    let mut prop = canvas(4, 14);
    prop.fill(rbox(2.0, 7.0, 0.8, 6.6, 0.7), |_, _| hex(0x2a2c30));
    prop.fill(rbox(2.0, 1.0, 0.8, 0.6, 0.4), |_, _| hex(0xc8a83a));
    prop.fill(rbox(2.0, 13.0, 0.8, 0.6, 0.4), |_, _| hex(0xc8a83a));
    prop.fill(circle(2.0, 7.0, 1.4), |_, _| hex(0x8a8e88));
    items.push(item_f("veh/plane/prop", prop, [2.0, 7.0]));

    // Hovercraft: the rubber skirt, the deck with its fan housing, the fan's blades.
    let mut skirt = canvas(32, 20);
    hover_skirt(&mut skirt);
    items.push(item("veh/hovercraft/skirt", skirt, [16, 19]));
    let mut deck = canvas(32, 20);
    hover_deck(&mut deck);
    items.push(item("veh/hovercraft/deck", deck, [16, 19]));
    let mut fan = canvas(8, 8);
    for a in 0..3 {
        let t = a as f32 * std::f32::consts::TAU / 3.0;
        let (dx, dy) = (t.cos(), t.sin());
        fan.fill(
            move |x, y| capsule(4.0, 4.0, 4.0 + dx * 3.3, 4.0 + dy * 3.3, 0.7)(x, y),
            |_, _| hex(0x2a2c30),
        );
    }
    fan.fill(circle(4.0, 4.0, 0.9), |_, _| hex(0xa0a4a8));
    items.push(item_f("veh/hovercraft/fan", fan, [4.0, 4.0]));

    // Mech: the body; a leg (thigh and shin as one, with its foot) pivoting at the hip.
    let mut mbody = canvas(28, 32);
    mech_body(&mut mbody);
    items.push(item("veh/mech/body", mbody, [14, 31]));
    let mut leg = canvas(28, 32);
    mech_leg(&mut leg, 9.0);
    items.push(item_f("veh/mech/leg", leg, [9.0, 18.5]));

    // Submarine: the hull with its tower; the propeller (pivot at its hub) turns.
    let mut shull = canvas(36, 18);
    sub_hull(&mut shull);
    items.push(item("veh/submarine/hull", shull, [17, 17]));
    let mut prop = canvas(3, 9);
    prop.fill(rbox(1.5, 4.5, 1.0, 4.2, 0.9), |_, _| hex(0x8a7440));
    prop.fill(circle(1.5, 4.5, 0.8), |_, _| hex(0x4a3e20));
    items.push(item_f("veh/submarine/prop", prop, [1.5, 4.5]));

    // Drill rig: tracks, cab, and the bit in two frames (its spiral a half turn apart).
    let mut rtracks = canvas(36, 24);
    veh_tracks(&mut rtracks, 15.0, 19.0, 12.0, 3.5);
    items.push(item("veh/drill_rig/tracks", rtracks, [15, 23]));
    let mut cab = canvas(36, 24);
    rig_cab(&mut cab);
    items.push(item("veh/drill_rig/cab", cab, [15, 23]));
    for (n, off) in [("veh/drill_rig/bit", 0.0), ("veh/drill_rig/bit1", 1.25)] {
        let mut bit = canvas(36, 24);
        rig_bit(&mut bit, off);
        items.push(item_f(n, bit, [22.0, 13.0]));
    }
}

#[cfg(test)]
pub fn theme_ids() -> Vec<&'static str> {
    THEMES.iter().map(|t| t.id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_tiles_are_seamless() {
        let step = |a: Rgba, b: Rgba| (0..3).map(|c| (a[c] - b[c]).abs()).sum::<f32>();
        for it in terrain_tiles() {
            let (img, n) = (&it.img, TILE);
            let mean = |f: &dyn Fn(u32) -> f32| (0..n).map(f).sum::<f32>() / n as f32;
            // Wrap seams vs. an interior column/row: a seam must look like any other step.
            let seam_x = mean(&|k| step(img.get(0, k), img.get(n - 1, k)));
            let mid_x = mean(&|k| step(img.get(n / 2, k), img.get(n / 2 - 1, k)));
            let seam_y = mean(&|k| step(img.get(k, 0), img.get(k, n - 1)));
            let mid_y = mean(&|k| step(img.get(k, n / 2), img.get(k, n / 2 - 1)));
            assert!(
                seam_x <= mid_x * 2.0 + 0.02 && seam_y <= mid_y * 2.0 + 0.02,
                "{}: seam {seam_x:.3}/{seam_y:.3} vs interior {mid_x:.3}/{mid_y:.3}",
                it.name
            );
        }
    }

    #[test]
    fn every_sprite_the_content_names_is_drawn() {
        // #200 (and the missing `proj/bomb` of #166): a weapon naming a sprite the atlas
        // lacks draws as a white box.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../content");
        let (content, _) = tt_content::load::load_dir(&root).expect("content");
        let (items, anims) = sprites();
        let drawn: std::collections::BTreeSet<&str> = items
            .iter()
            .map(|i| i.name.as_str())
            .chain(anims.keys().map(String::as_str))
            .collect();
        let mut names = std::collections::BTreeSet::new();
        for (_, w) in content.weapons.iter() {
            if let Some(spec) = w.launch.projectile_spec() {
                assert!(
                    drawn.contains(spec.sprite.as_str()),
                    "{}: sprite {:?} isn't in the atlas",
                    w.id,
                    spec.sprite
                );
                names.insert(spec.sprite.clone());
            }
        }
        for v in &content.vehicles {
            assert!(
                drawn.contains(v.sprite.as_str()),
                "{}: sprite {:?} isn't in the atlas",
                v.id,
                v.sprite
            );
        }
        // Variety: the roster's projectiles use many distinct shapes, not a few balls.
        assert!(
            names.len() >= 20,
            "only {} distinct projectile sprites",
            names.len()
        );
    }

    #[test]
    fn every_hat_is_drawn_and_every_shipped_team_wears_one() {
        // #518: a hat the content can name, the art draws, and the renderer maps.
        let (items, _) = sprites();
        for h in tt_content::team::HATS {
            let region = format!("hat/{h}");
            assert!(
                items.iter().any(|i| i.name == region),
                "{region} isn't drawn"
            );
            assert_eq!(tt_render::scene::hat_region(h), Some(region.as_str()));
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../content");
        let teams = tt_content::load::read_teams(&root).expect("teams");
        let mut worn = std::collections::BTreeSet::new();
        for t in &teams {
            if t.id != "classic" {
                let hat = t
                    .hat
                    .as_deref()
                    .unwrap_or_else(|| panic!("{} wears no hat", t.id));
                assert!(worn.insert(hat), "{}: {hat} is another team's", t.id);
            }
        }
    }

    #[test]
    fn eight_themes() {
        assert_eq!(theme_ids().len(), 8);
    }
}
