//! Weapon icons for the weapon grid (#421): `weapons/<id>`, 40 × 40, one per weapon.
//!
//! Weapons that fly as a sprite show that sprite, turned and scaled to fill the icon, so the
//! icon matches what the player sees in flight. The rest are drawn here from the same SDF
//! primitives as the other art, with the same dark ink outline, so they read at 32 px.

use super::canvas::*;
use super::pack::Item;
use std::f32::consts::PI;

/// Icon size, px.
pub const SIZE: u32 = 40;
const INK: Rgba = hex(0x1c1410);
const M: f32 = SIZE as f32 / 2.0;

/// A convex polygon (screen order, y down) as an approximate SDF.
fn polyv(pts: Vec<(f32, f32)>) -> impl Fn(f32, f32) -> f32 {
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

/// Union of two shapes.
fn or(a: impl Fn(f32, f32) -> f32, b: impl Fn(f32, f32) -> f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| a(x, y).min(b(x, y))
}

/// `src` drawn onto `dst` centred at `(cx, cy)`, scaled by `scale` and turned by `angle`
/// (radians, screen y down), with bilinear filtering.
fn blit(dst: &mut Canvas, src: &Canvas, cx: f32, cy: f32, scale: f32, angle: f32) {
    let (s, c) = angle.sin_cos();
    let (sw, sh) = (src.w as f32, src.h as f32);
    let sample = |u: f32, v: f32| -> Rgba {
        let (u, v) = (u - 0.5, v - 0.5);
        let (x0, y0) = (u.floor(), v.floor());
        let (fx, fy) = (u - x0, v - y0);
        let at = |x: f32, y: f32| -> Rgba {
            if x < 0.0 || y < 0.0 || x >= sw || y >= sh {
                [0.0; 4]
            } else {
                let p = src.get(x as u32, y as u32);
                [p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]]
            }
        };
        let (a, b) = (at(x0, y0), at(x0 + 1.0, y0));
        let (cc, d) = (at(x0, y0 + 1.0), at(x0 + 1.0, y0 + 1.0));
        let mut o = [0.0; 4];
        for i in 0..4 {
            o[i] = (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy)
                + (cc[i] * (1.0 - fx) + d[i] * fx) * fy;
        }
        if o[3] > 0.0 {
            [o[0] / o[3], o[1] / o[3], o[2] / o[3], o[3]]
        } else {
            o
        }
    };
    for y in 0..dst.h {
        for x in 0..dst.w {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            // Inverse transform into the source.
            let u = (dx * c + dy * s) / scale + sw / 2.0;
            let v = (-dx * s + dy * c) / scale + sh / 2.0;
            let p = sample(u, v);
            if p[3] > 0.0 {
                let d = dst.get(x, y);
                let a = p[3];
                let out = a + d[3] * (1.0 - a);
                let ch = |i: usize| (p[i] * a + d[i] * d[3] * (1.0 - a)) / out.max(1e-6);
                dst.set(x, y, [ch(0), ch(1), ch(2), out]);
            }
        }
    }
}

/// A sprite filling most of the icon, turned by `angle`.
fn sprite(c: &mut Canvas, src: &Canvas, angle: f32, fill: f32, at: (f32, f32)) {
    let (s, co) = (angle.sin().abs(), angle.cos().abs());
    let (w, h) = (src.w as f32, src.h as f32);
    let (bw, bh) = (w * co + h * s, w * s + h * co);
    let scale = (SIZE as f32 * fill / bw.max(bh)).min(3.0);
    // High-resolution sprites (#438) shrink by a box filter first, so thin parts don't
    // alias.
    let k = (1.0 / scale).floor() as u32;
    if k >= 2 {
        let small = src.downsample(k);
        return blit(c, &small, at.0, at.1, scale * k as f32, angle);
    }
    blit(c, src, at.0, at.1, scale, angle);
}

fn shade(light: Rgba, dark: Rgba) -> impl Fn(f32, f32) -> Rgba {
    move |x, y| mix(light, dark, ((x + y) / (2.0 * SIZE as f32)).clamp(0.0, 1.0))
}

/// A bomb falling from the top left, for air strikes: `n` copies of `src` in a diagonal.
fn salvo(c: &mut Canvas, src: &Canvas, n: usize, fill: f32) {
    for i in 0..n {
        let t = if n == 1 {
            0.5
        } else {
            i as f32 / (n - 1) as f32
        };
        let at = (10.0 + 20.0 * t, 10.0 + 18.0 * t);
        sprite(c, src, PI / 2.0, fill, at);
    }
}

/// Little motion lines behind `(x, y)`, pointing away along `dir`.
fn whoosh(c: &mut Canvas, x: f32, y: f32, dir: (f32, f32), color: Rgba) {
    for k in [-1.0f32, 0.0, 1.0] {
        let (px, py) = (-dir.1 * k * 4.0, dir.0 * k * 4.0);
        let (ax, ay) = (x + px - dir.0 * 4.0, y + py - dir.1 * 4.0);
        let len = 6.0 - k.abs() * 2.0;
        c.fill(
            capsule(ax, ay, ax - dir.0 * len, ay - dir.1 * len, 0.9),
            |_, _| color,
        );
    }
}

/// Gunmetal, lit from above: `y0`..`y0 + h` light to dark.
fn steel(y0: f32, h: f32) -> impl Fn(f32, f32) -> Rgba {
    move |_, y| mix(hex(0x8a9096), hex(0x24282c), ((y - y0) / h).clamp(0.0, 1.0))
}

/// Furniture (stock, grip, forend) in `wood`, lit from above.
fn furniture(wood: Rgba, y0: f32, h: f32) -> impl Fn(f32, f32) -> Rgba {
    move |_, y| {
        mix(
            mix(wood, hex(0xf0e0c0), 0.25),
            mix(wood, INK, 0.45),
            ((y - y0) / h).clamp(0.0, 1.0),
        )
    }
}

/// A gun along +x (#746, issued kit): a barrel `barrel` long with a front sight, a
/// gunmetal receiver with an ejection port, a trigger guard and a raked grip in `wood`;
/// long guns get a stock. `extra` draws on top (magazines, pumps).
fn gun(c: &mut Canvas, barrel: f32, wood: Rgba, extra: impl Fn(&mut Canvas)) {
    let y = 17.0;
    let long = barrel > 20.0;
    let rx = if long { 15.0 } else { 12.0 };
    // Stock, behind everything.
    if long {
        c.shape(
            polyv(vec![
                (1.5, y + 1.0),
                (9.0, y - 1.5),
                (9.0, y + 4.0),
                (2.5, y + 7.5),
            ]),
            INK,
            1.0,
            furniture(wood, y - 2.0, 10.0),
        );
    }
    // Barrel and its front sight.
    let bx = rx + 5.0 + barrel / 2.0;
    c.shape(
        rbox(bx, y - 1.2, barrel / 2.0, 1.5, 0.6),
        INK,
        0.9,
        steel(y - 2.7, 3.0),
    );
    c.fill(
        rbox(bx + barrel / 2.0 - 1.0, y - 3.2, 0.6, 0.9, 0.2),
        |_, _| hex(0x2a2e32),
    );
    // Grip, raked back, and the trigger guard.
    c.shape(
        rotate(
            rbox(rx - 3.0, y + 7.0, 2.4, 5.2, 1.0),
            rx - 3.0,
            y + 7.0,
            -0.32,
        ),
        INK,
        1.0,
        furniture(wood, y + 2.0, 10.0),
    );
    c.fill(
        |px, py| (circle(rx + 1.6, y + 4.4, 2.2)(px, py)).abs() - 0.5,
        |_, _| hex(0x2a2e32),
    );
    // Receiver, a port and a rear sight.
    c.shape(
        rbox(rx, y + 0.4, 6.5, 3.3, 1.0),
        INK,
        1.0,
        steel(y - 3.0, 7.0),
    );
    c.fill(rbox(rx + 1.5, y - 0.6, 2.2, 0.7, 0.3), |_, _| hex(0x1a1c1e));
    c.fill(rbox(rx - 4.5, y - 3.4, 0.9, 0.7, 0.2), |_, _| hex(0x2a2e32));
    extra(c);
}

fn flame(c: &mut Canvas, x: f32, y: f32, len: f32, cold: bool) {
    let (outer, inner) = if cold {
        (hex(0x6ac8ff), hex(0xe8f8ff))
    } else {
        (hex(0xff7a1a), hex(0xffe060))
    };
    c.fill(
        polyv(vec![
            (x, y - 3.5),
            (x + len, y - 1.0),
            (x + len + 3.0, y),
            (x + len, y + 1.0),
            (x, y + 3.5),
        ]),
        |_, _| outer,
    );
    c.fill(
        polyv(vec![(x, y - 1.8), (x + len * 0.7, y), (x, y + 1.8)]),
        |_, _| inner,
    );
}

/// A lightning bolt.
fn bolt(c: &mut Canvas, color: Rgba) {
    let top = polyv(vec![(24.0, 3.0), (21.0, 22.0), (12.0, 22.0)]);
    let bottom = polyv(vec![(19.0, 18.0), (28.0, 18.0), (16.0, 37.0)]);
    c.shape(or(top, bottom), INK, 1.2, move |_, _| color);
}

/// A crate, `w` wide, with a mark painted on the front.
fn crate_icon(c: &mut Canvas, face: Rgba, mark: impl Fn(&mut Canvas)) {
    c.shape(
        rbox(M, M + 2.0, 13.0, 12.0, 2.0),
        INK,
        1.2,
        shade(mix(face, hex(0xffffff), 0.25), face),
    );
    c.fill(rbox(M, M + 2.0, 13.0, 1.2, 0.0), |_, _| {
        mix(face, INK, 0.45)
    });
    mark(c);
}

/// The drawn icons, by weapon id.
fn drawn(id: &str, c: &mut Canvas, find: &dyn Fn(&str) -> Option<Canvas>) -> bool {
    let get = |n: &str| find(n).unwrap_or_else(|| Canvas::new(8, 8));
    match id {
        "handgun" => gun(c, 10.0, hex(0x3a3630), |_| {}),
        "shotgun" => gun(c, 18.0, hex(0x7a4a2a), |c| {
            // A tube magazine under the barrel and a wooden pump on it.
            c.shape(rbox(30.0, 19.0, 7.5, 1.1, 0.5), INK, 0.7, steel(17.9, 2.2));
            c.shape(
                rbox(28.0, 19.0, 4.2, 1.8, 0.8),
                INK,
                0.8,
                furniture(hex(0x7a4a2a), 17.2, 3.6),
            );
        }),
        "smg" => gun(c, 12.0, hex(0x2e3236), |c| {
            // A straight box magazine ahead of the grip, olive like the kit.
            c.shape(
                rotate(rbox(16.5, 25.0, 1.8, 4.6, 0.5), 16.5, 25.0, 0.12),
                INK,
                0.9,
                |_, y| mix(hex(0x7a8048), hex(0x2e321c), (y - 20.0) / 10.0),
            );
        }),
        "minigun" | "tank_mg" => {
            for k in [-3.0f32, 0.0, 3.0] {
                c.shape(rbox(25.0, 17.0 + k, 12.0, 1.1, 0.5), INK, 0.6, |_, _| {
                    hex(0x7a8088)
                });
            }
            c.shape(
                rbox(11.0, 19.0, 7.0, 6.0, 2.0),
                INK,
                1.0,
                shade(hex(0xb0b6bc), hex(0x50565c)),
            );
            c.shape(rbox(11.0, 27.0, 3.0, 4.0, 1.0), INK, 1.0, |_, _| {
                hex(0x6a4630)
            });
        }
        "railgun" => {
            c.shape(
                rbox(22.0, 18.0, 15.0, 3.0, 1.5),
                INK,
                1.0,
                shade(hex(0x8aa0c0), hex(0x34405a)),
            );
            for k in 0..4 {
                let x = 14.0 + k as f32 * 6.0;
                c.fill(rbox(x, 18.0, 1.0, 4.2, 0.5), |_, _| hex(0x60e0ff));
            }
            c.shape(
                rotate(rbox(10.0, 26.0, 2.6, 5.5, 1.2), 10.0, 26.0, -0.35),
                INK,
                1.0,
                |_, _| hex(0x3a3e44),
            );
        }
        "baseball_bat" => {
            let bat = rotate(
                or(
                    capsule(8.0, 20.0, 18.0, 20.0, 2.0),
                    capsule(18.0, 20.0, 33.0, 20.0, 4.6),
                ),
                M,
                M,
                -PI / 4.0,
            );
            c.shape(bat, INK, 1.2, shade(hex(0xe8c088), hex(0x9a6a3a)));
        }
        "uppercut" | "nudge" | "mech_stomp" => {
            // A gloved fist, with motion lines: up for an uppercut, forward for a nudge,
            // down for the mech's stomp.
            let (dir, glove) = match id {
                "uppercut" => ((0.0, -1.0), hex(0xa8322a)),
                "nudge" => ((1.0, 0.0), hex(0x7a7048)),
                _ => ((0.0, 1.0), hex(0x7a8088)),
            };
            let (x, y) = (M + dir.0 * 4.0, M + dir.1 * 4.0 + 2.0);
            c.shape(
                rbox(x, y, 9.0, 8.0, 4.0),
                INK,
                1.2,
                shade(mix(glove, hex(0xffffff), 0.3), glove),
            );
            c.shape(
                rbox(x - 6.0 * dir.0 - 1.0, y + 9.0 - 3.0 * dir.0, 5.0, 3.0, 1.0),
                INK,
                1.0,
                |_, _| hex(0xf0f0f0),
            );
            whoosh(c, x - dir.0 * 8.0, y - dir.1 * 8.0, dir, hex(0xffffff));
        }
        "flame_fist" => {
            c.shape(
                rbox(16.0, 24.0, 8.0, 7.0, 3.5),
                INK,
                1.2,
                shade(hex(0xffb060), hex(0xc0501a)),
            );
            sprite(c, &get("proj/fireball"), 0.0, 0.5, (26.0, 13.0));
        }
        "self_destruct" => {
            c.fill(circle(M, M, 18.0), |x, y| {
                let d = (((x - M).powi(2) + (y - M).powi(2)).sqrt() / 18.0).min(1.0);
                let mut k = mix(hex(0xffe070), hex(0xff4a1a), d);
                k[3] = 1.0 - d * d;
                k
            });
            sprite(c, &get("worm/idle/0"), 0.0, 0.85, (M, M + 1.0));
        }
        "mine" | "hover_mine" => sprite(c, &get("obj/mine"), 0.0, 0.85, (M, M + 4.0)),
        // Signature weapons (#524).
        "stink_bomb" => {
            for (x, y, r, a) in [
                (13.0, 14.0, 9.0, 0.55),
                (25.0, 11.0, 8.0, 0.5),
                (29.0, 20.0, 7.0, 0.45),
            ] {
                c.fill(circle(x, y, r), move |px, py| {
                    let d = (((px - x).powi(2) + (py - y).powi(2)).sqrt() / r).min(1.0);
                    let mut k = hex(0x9ad040);
                    k[3] = a * (1.0 - d * d);
                    k
                });
            }
            sprite(c, &get("proj/stink_bomb"), 0.0, 0.5, (M - 2.0, M + 8.0));
        }
        "black_hole" => {
            c.fill(circle(M, M, 17.0), |x, y| {
                let d = (((x - M).powi(2) + (y - M).powi(2)).sqrt() / 17.0).min(1.0);
                let mut k = mix(hex(0xe0a0ff), hex(0x6a20c0), d);
                k[3] = 1.0 - d * d;
                k
            });
            for i in 0..3 {
                let r = 7.0 + 4.0 * i as f32;
                c.fill(
                    move |x: f32, y: f32| {
                        let d = ((x - M).powi(2) + (y - M).powi(2)).sqrt();
                        (d - r).abs() - 0.6
                    },
                    move |_, _| {
                        let mut k = hex(0xf0d0ff);
                        k[3] = 0.6 - 0.15 * i as f32;
                        k
                    },
                );
            }
            c.fill(circle(M, M, 6.0), |_, _| hex(0x08040e));
        }
        "pinball" => {
            for (x0, y0, x1, y1) in [(6.0, 30.0, 16.0, 12.0), (16.0, 12.0, 26.0, 26.0)] {
                for k in 0..12 {
                    let t = k as f32 / 11.0;
                    let (x, y) = (x0 + (x1 - x0) * t, y0 + (y1 - y0) * t);
                    if k % 2 == 0 {
                        c.fill(circle(x, y, 0.9), |_, _| hex(0xd0d8e0));
                    }
                }
            }
            sprite(c, &get("proj/pinball"), 0.0, 0.42, (29.0, 29.0));
        }
        "laser_sight" => {
            c.shape(
                rbox(14.0, M, 9.0, 4.5, 1.5),
                INK,
                1.2,
                shade(hex(0x6a7480), hex(0x2a3038)),
            );
            c.fill(circle(23.0, M, 2.2), |_, _| hex(0xff4030));
            c.fill(rbox(31.0, M, 8.0, 0.8, 0.4), |_, _| hex(0xff3020));
            c.fill(circle(38.0, M, 2.0), |_, _| hex(0xff8060));
        }
        "quick_walk" => {
            sprite(c, &get("worm/idle/0"), 0.0, 0.7, (M + 4.0, M + 2.0));
            for dy in [-6.0, 0.0, 6.0] {
                whoosh(c, 9.0, M + dy, (-1.0, 0.0), hex(0xffffff));
            }
        }
        "double_damage" => {
            c.fill(circle(M, M, 17.0), |x, y| {
                let d = (((x - M).powi(2) + (y - M).powi(2)).sqrt() / 17.0).min(1.0);
                let mut k = mix(hex(0xffe070), hex(0xd0401a), d);
                k[3] = 1.0 - d.powi(3);
                k
            });
            c.shape(
                polyv(vec![
                    (12.0, 12.0),
                    (17.0, 12.0),
                    (M, 18.0),
                    (23.0, 12.0),
                    (28.0, 12.0),
                    (22.5, M),
                    (28.0, 28.0),
                    (23.0, 28.0),
                    (M, 22.0),
                    (17.0, 28.0),
                    (12.0, 28.0),
                    (17.5, M),
                ]),
                INK,
                1.2,
                |_, _| hex(0xffffff),
            );
        }
        "mole_squadron" => {
            salvo(c, &get("proj/mole_bomb"), 3, 0.4);
        }
        // Devices (#692).
        "sentry" => sprite(c, &get("obj/sentry"), 0.0, 0.85, (M, M + 1.0)),
        "launch_pad" => {
            sprite(c, &get("obj/pad"), 0.0, 0.8, (M, M + 8.0));
            whoosh(c, M, M - 6.0, (0.0, -1.0), hex(0xffffff));
        }
        "supply_beacon" => sprite(c, &get("obj/beacon"), 0.0, 0.85, (M, M)),
        "decoy" => sprite(c, &get("obj/decoy"), 0.0, 0.85, (M, M)),
        "shield_dome" => {
            c.fill(circle(M, M + 4.0, 16.0), |x, y| {
                let d = (((x - M).powi(2) + (y - M - 4.0).powi(2)).sqrt() / 16.0).min(1.0);
                let mut k = hex(0x8ad0ff);
                k[3] = if y > M + 10.0 {
                    0.0
                } else {
                    0.15 + 0.6 * d.powi(4)
                };
                k
            });
            sprite(c, &get("obj/dome"), 0.0, 0.6, (M, M + 8.0));
        }
        "proximity_charge" => {
            c.shape(
                rbox(M, 26.0, 11.0, 7.0, 2.0),
                INK,
                1.2,
                shade(hex(0x8a9a6a), hex(0x3a4a2a)),
            );
            c.fill(circle(M, 26.0, 2.6), |_, _| hex(0xff3020));
            for (r, a) in [(9.0f32, 0.9f32), (14.0, 0.6)] {
                let ring = move |x: f32, y: f32| {
                    (((x - M).powi(2) + (y - 20.0).powi(2)).sqrt() - r).abs() - 1.0
                };
                let cone = move |x: f32, y: f32| (x - M).abs() * 0.9 - (20.0 - y);
                c.fill(
                    move |x, y| ring(x, y).max(cone(x, y)),
                    move |_, _| {
                        let mut k = hex(0xff5040);
                        k[3] = a;
                        k
                    },
                );
            }
        }
        "mine_strike" => salvo(c, &get("obj/mine"), 3, 0.42),
        "air_strike" => salvo(c, &get("proj/airbomb"), 3, 0.42),
        "carpet_bomb" => salvo(c, &get("proj/bomblet"), 5, 0.3),
        "brick_strike" => salvo(c, &get("proj/brick"), 3, 0.42),
        "napalm_strike" => {
            salvo(c, &get("proj/napalm"), 2, 0.5);
            flame(c, 6.0, 34.0, 26.0, false);
        }
        "girder" | "bridge_kit" => {
            let n = if id == "girder" { 1 } else { 3 };
            for i in 0..n {
                let (cy, len) = if n == 1 {
                    (M, 17.0)
                } else {
                    (10.0 + i as f32 * 10.0, 14.0)
                };
                let off = if n == 1 { 0.0 } else { (i as f32 - 1.0) * 3.0 };
                let beam = rotate(rbox(M + off, cy, len, 3.6, 0.5), M + off, cy, -0.4);
                c.shape(beam, INK, 1.0, shade(hex(0xe0603a), hex(0x8a2a1a)));
                for k in -2..=2 {
                    let hx = M + off + k as f32 * len * 0.38;
                    let hole = rotate(circle(hx, cy, 1.3), M + off, cy, -0.4);
                    c.fill(hole, |_, _| hex(0x5a1a10));
                }
            }
        }
        "blowtorch" => {
            c.shape(
                rbox(13.0, 22.0, 9.0, 5.0, 2.5),
                INK,
                1.2,
                shade(hex(0xe0e070), hex(0x907a20)),
            );
            c.shape(rbox(23.5, 20.0, 3.0, 1.6, 0.6), INK, 0.8, |_, _| {
                hex(0x707880)
            });
            flame(c, 26.0, 20.0, 9.0, true);
        }
        "pneumatic_drill" => {
            c.shape(rbox(M, 8.0, 12.0, 2.6, 1.3), INK, 1.0, |_, _| hex(0x3a3e44));
            c.shape(
                rbox(M, 17.0, 5.5, 8.0, 2.0),
                INK,
                1.2,
                shade(hex(0xf0c040), hex(0xa07010)),
            );
            c.shape(
                polyv(vec![(M - 2.5, 25.0), (M + 2.5, 25.0), (M, 37.0)]),
                INK,
                1.0,
                |_, _| hex(0xb0b8c0),
            );
        }
        "earthquake_in_a_can" => {
            sprite(c, &get("proj/canister"), 0.0, 0.7, (M, M));
            let crack = or(
                capsule(8.0, 30.0, 14.0, 24.0, 0.9),
                or(
                    capsule(14.0, 24.0, 19.0, 31.0, 0.9),
                    capsule(19.0, 31.0, 30.0, 25.0, 0.9),
                ),
            );
            c.fill(crack, |_, _| INK);
        }
        "grapple_rope" | "bungee" => {
            let elastic = id == "bungee";
            // The line, from the bottom left up to a hook at the top right.
            let pts: Vec<(f32, f32)> = (0..=12)
                .map(|i| {
                    let t = i as f32 / 12.0;
                    let wig = if elastic {
                        (t * 6.0 * PI).sin() * 2.5
                    } else {
                        0.0
                    };
                    (6.0 + 22.0 * t + wig, 34.0 - 24.0 * t + wig)
                })
                .collect();
            let col = if elastic {
                hex(0x40c060)
            } else {
                hex(0xc8a060)
            };
            for w in pts.windows(2) {
                c.fill(capsule(w[0].0, w[0].1, w[1].0, w[1].1, 1.6), |_, _| INK);
                c.fill(capsule(w[0].0, w[0].1, w[1].0, w[1].1, 1.0), move |_, _| {
                    col
                });
            }
            let hook = or(
                capsule(28.0, 10.0, 33.0, 5.0, 1.6),
                or(
                    capsule(28.0, 10.0, 34.0, 12.0, 1.6),
                    capsule(28.0, 10.0, 26.0, 4.0, 1.6),
                ),
            );
            c.shape(hook, INK, 1.0, |_, _| hex(0xb0b8c0));
        }
        "jetpack" => {
            for x in [13.0f32, 27.0] {
                c.shape(
                    rbox(x, 16.0, 5.0, 10.0, 4.0),
                    INK,
                    1.2,
                    shade(hex(0xd0d8e0), hex(0x6a7480)),
                );
                c.fill(
                    polyv(vec![(x - 3.0, 27.0), (x + 3.0, 27.0), (x, 37.0)]),
                    |_, _| hex(0xff8a1a),
                );
                c.fill(
                    polyv(vec![(x - 1.5, 27.0), (x + 1.5, 27.0), (x, 33.0)]),
                    |_, _| hex(0xffe070),
                );
            }
            c.shape(rbox(M, 12.0, 3.0, 2.0, 0.8), INK, 1.0, |_, _| hex(0x404850));
        }
        "parachute" => {
            let canopy = move |x: f32, y: f32| {
                let d = ((x - M) / 17.0).powi(2) + ((y - 16.0) / 12.0).powi(2);
                (d.sqrt() - 1.0) * 12.0
            };
            let top = move |x: f32, y: f32| canopy(x, y).max(y - 16.0);
            c.shape(top, INK, 1.2, |x, _| {
                if ((x - 3.0) / 6.0) as i32 % 2 == 0 {
                    hex(0xe84a3a)
                } else {
                    hex(0xf4f0e8)
                }
            });
            for x in [5.0f32, M, 35.0] {
                c.fill(capsule(x, 16.0, M, 31.0, 0.6), |_, _| INK);
            }
            c.shape(rbox(M, 33.0, 3.0, 3.0, 1.0), INK, 1.0, |_, _| hex(0x5a4030));
        }
        "low_gravity" => {
            // A crescent moon with an up arrow.
            let moon = move |x: f32, y: f32| {
                circle(17.0, 20.0, 12.0)(x, y).max(-circle(22.0, 16.0, 10.0)(x, y))
            };
            c.shape(moon, INK, 1.2, |_, _| hex(0xf0e8b0));
            c.shape(
                or(
                    polyv(vec![(30.0, 6.0), (36.0, 14.0), (24.0, 14.0)]),
                    rbox(30.0, 20.0, 2.0, 7.0, 0.5),
                ),
                INK,
                1.0,
                |_, _| hex(0x80d0ff),
            );
        }
        "teleport" => {
            for (r, a) in [(16.0f32, 0.5f32), (11.0, 0.75), (6.0, 1.0)] {
                let ring = move |x: f32, y: f32| {
                    let d = ((x - M) / r).powi(2) + ((y - M) / (r * 0.55)).powi(2);
                    (d.sqrt() - 1.0).abs() * r - 1.4
                };
                c.fill(ring, move |_, _| {
                    let mut k = hex(0xc070ff);
                    k[3] = a;
                    k
                });
            }
            c.fill(circle(M, M, 2.5), |_, _| hex(0xffffff));
        }
        "crate_spy" => crate_icon(c, hex(0xb07a40), |c| {
            c.shape(ellipse(M, M + 2.0, 8.0, 5.0), INK, 1.0, |_, _| {
                hex(0xffffff)
            });
            c.fill(circle(M, M + 2.0, 3.2), |_, _| hex(0x2a6ad8));
            c.fill(circle(M, M + 2.0, 1.4), |_, _| INK);
        }),
        "health_boost" => {
            c.shape(rbox(M, M, 13.0, 13.0, 3.0), INK, 1.2, |_, _| hex(0xf4f4f0));
            let cross = or(rbox(M, M, 9.0, 3.2, 0.8), rbox(M, M, 3.2, 9.0, 0.8));
            c.fill(cross, |_, _| hex(0xe0302a));
        }
        "pass_turn" => {
            // An hourglass.
            c.shape(rbox(M, 6.0, 11.0, 2.0, 1.0), INK, 1.0, |_, _| hex(0x8a5a30));
            c.shape(rbox(M, 34.0, 11.0, 2.0, 1.0), INK, 1.0, |_, _| {
                hex(0x8a5a30)
            });
            let glass = or(
                polyv(vec![(11.0, 8.0), (29.0, 8.0), (M, 20.0)]),
                polyv(vec![(M, 20.0), (29.0, 32.0), (11.0, 32.0)]),
            );
            c.shape(glass, INK, 1.0, |_, _| [0.85, 0.92, 1.0, 0.8]);
            c.fill(
                polyv(vec![(14.0, 32.0), (M, 25.0), (26.0, 32.0)]),
                |_, _| hex(0xe8c060),
            );
        }
        "team_shield" => {
            let shield = move |x: f32, y: f32| {
                let top = rbox(M, 15.0, 13.0, 9.0, 3.0)(x, y);
                let tip = polyv(vec![(7.0, 18.0), (33.0, 18.0), (M, 37.0)])(x, y);
                top.min(tip)
            };
            c.shape(shield, INK, 1.2, shade(hex(0x90d0ff), hex(0x2a5ab0)));
            c.fill(rbox(M, 20.0, 2.0, 11.0, 0.5), |_, _| [1.0, 1.0, 1.0, 0.6]);
        }
        "flamethrower" | "freeze_ray" => {
            let cold = id == "freeze_ray";
            gun(
                c,
                10.0,
                if cold { hex(0x4a7ab0) } else { hex(0xa04a2a) },
                |_| {},
            );
            flame(c, 26.0, 16.0, 9.0, cold);
            if cold {
                for a in 0..3 {
                    let t = a as f32 * PI / 3.0;
                    let (dx, dy) = (t.cos() * 4.5, t.sin() * 4.5);
                    c.fill(
                        capsule(33.0 - dx, 8.0 - dy, 33.0 + dx, 8.0 + dy, 0.9),
                        |_, _| hex(0xe8f8ff),
                    );
                }
            }
        }
        "lightning_rod" => bolt(c, hex(0xffe040)),
        "nuclear_test" => {
            c.shape(circle(M, M, 17.0), INK, 1.0, |_, _| hex(0xffd820));
            for k in 0..3 {
                let a0 = -PI / 2.0 + k as f32 * 2.0 * PI / 3.0;
                let blade = move |x: f32, y: f32| {
                    let (dx, dy) = (x - M, y - M);
                    let r = (dx * dx + dy * dy).sqrt();
                    let a = dy.atan2(dx);
                    let da = ((a - a0 + PI).rem_euclid(2.0 * PI) - PI).abs();
                    (r - 14.0).max(5.0 - r).max((da - 0.52) * r)
                };
                c.fill(blade, |_, _| INK);
            }
            c.fill(circle(M, M, 3.0), |_, _| INK);
        }
        "tsunami" => {
            let wave = move |x: f32, y: f32| {
                let body = rbox(M, 30.0, 18.0, 8.0, 0.0)(x, y);
                let curl = circle(24.0, 18.0, 13.0)(x, y).max(-circle(18.0, 20.0, 8.0)(x, y));
                body.min(curl).max(y - 38.0)
            };
            c.shape(wave, INK, 1.2, |_, y| {
                mix(hex(0xa0e0ff), hex(0x1a5ab0), y / SIZE as f32)
            });
            c.fill(capsule(14.0, 9.0, 30.0, 7.0, 1.4), |_, _| hex(0xffffff));
        }
        "doomsday" => {
            sprite(c, &get("proj/meteor"), -0.6, 0.85, (M + 2.0, M + 2.0));
            c.fill(circle(M, M, 19.0), |x, y| {
                let d = ((x - M).powi(2) + (y - M).powi(2)).sqrt() / 19.0;
                let mut k = hex(0xff3010);
                k[3] = (d - 0.75).max(0.0) * 1.6;
                k
            });
        }
        "meteor_shower" => {
            let m = get("proj/meteor");
            for (x, y, f) in [(12.0, 12.0, 0.4), (27.0, 17.0, 0.45), (15.0, 29.0, 0.38)] {
                sprite(c, &m, -0.6, f, (x, y));
            }
        }
        _ => return false,
    }
    true
}

fn ellipse(cx: f32, cy: f32, a: f32, b: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| {
        let k = ((x - cx) / a).powi(2) + ((y - cy) / b).powi(2);
        (k.sqrt() - 1.0) * a.min(b)
    }
}

/// Leader specials (#715) and the card whose badge they show (#746), so a special reads
/// as its leader's. The Sapper's satchel has a drawing of its own.
const SPECIALS: [(&str, &str); 7] = [
    ("field_surgery", "medic"),
    ("gunner_volley", "gunner"),
    ("steel_wall", "engineer"),
    ("elixir", "alchemist"),
    ("scout_blink", "scout"),
    ("bulwark", "juggernaut"),
    ("war_cry", "warlord"),
];

/// The icon for weapon `id` whose flight sprite (if any) is `sprite_name`, drawing from the
/// atlas's other sprites through `find`.
pub fn icon(id: &str, sprite_name: Option<&str>, find: &dyn Fn(&str) -> Option<Canvas>) -> Canvas {
    icon_of(id, sprite_name, find).unwrap_or_else(|| {
        // A plain badge, so a new weapon never shows a hole.
        let mut c = Canvas::new(SIZE, SIZE);
        c.shape(
            circle(M, M, 14.0),
            INK,
            1.2,
            shade(hex(0xc0c8d0), hex(0x606870)),
        );
        c
    })
}

/// The icon for `id`, or `None` when nothing but the fallback badge would show.
fn icon_of(
    id: &str,
    sprite_name: Option<&str>,
    find: &dyn Fn(&str) -> Option<Canvas>,
) -> Option<Canvas> {
    let mut c = Canvas::new(SIZE, SIZE);
    if drawn(id, &mut c, find) {
        return Some(c);
    }
    if let Some((_, card)) = SPECIALS.iter().find(|(w, _)| *w == id) {
        let badge = find(&format!("leader/{card}"))?;
        sprite(&mut c, &badge, 0.0, 0.92, (M, M));
        return Some(c);
    }
    if let Some(kind) = id.strip_prefix("call_") {
        if let Some(v) = find(&format!("veh/{kind}")) {
            sprite(&mut c, &v, 0.0, 0.92, (M, M));
            return Some(c);
        }
    }
    let s = sprite_name.and_then(find)?;
    // Long things fly nose first along +x: turn them up and to the right.
    let angle = if s.w > s.h * 3 / 2 { -PI / 4.0 } else { 0.0 };
    sprite(&mut c, &s, angle, 0.88, (M, M));
    Some(c)
}

/// Every weapon's icon, as atlas items named `weapons/<id>`. `weapons` is `(id, sprite)` for
/// each weapon; `sprites` are the atlas's other items, to draw from.
pub fn weapon_icons(weapons: &[(String, Option<String>)], sprites: &[Item]) -> Vec<Item> {
    let find = |n: &str| sprites.iter().find(|i| i.name == n).map(|i| i.img.clone());
    weapons
        .iter()
        .map(|(id, spr)| Item {
            name: format!("weapons/{id}"),
            img: icon(id, spr.as_deref(), &find),
            pivot: [(SIZE / 2) as i32; 2],
            tint: false,
            tile: false,
        })
        .collect()
}

/// `(id, sprite)` for every weapon in `content/weapons/`, read straight from the RON text
/// (the asset pipeline doesn't load content).
pub fn roster(content_dir: &std::path::Path) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir(content_dir.join("weapons")) else {
        return out;
    };
    let mut files: Vec<_> = dir.flatten().map(|e| e.path()).collect();
    files.sort();
    for f in files {
        if f.extension().and_then(|e| e.to_str()) != Some("ron") {
            continue;
        }
        let Some(id) = f.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let text = std::fs::read_to_string(&f).unwrap_or_default();
        let sprite = text
            .split("sprite:")
            .nth(1)
            .and_then(|s| s.split('"').nth(1))
            .map(str::to_owned);
        out.push((id.to_owned(), sprite));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shipped_weapon_gets_a_visible_icon() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let roster = roster(&root.join("content"));
        assert!(roster.len() > 60, "{}", roster.len());
        let (items, _) = super::super::art::sprites();
        for it in items.iter().filter(|i| i.name.starts_with("weapons/")) {
            let ink = (0..SIZE * SIZE)
                .filter(|&k| it.img.get(k % SIZE, k / SIZE)[3] > 0.5)
                .count();
            assert!(ink > 120, "{} is nearly empty ({ink} px)", it.name);
        }
        for (id, _) in &roster {
            assert!(
                items.iter().any(|i| i.name == format!("weapons/{id}")),
                "no icon for {id}"
            );
        }
    }

    /// #746: every weapon a player can see in the grid has a real icon, never the fallback
    /// badge (the leader specials used to be grey discs). Fragments are hidden.
    #[test]
    fn no_listed_weapon_shows_the_fallback_badge() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let (items, _) = super::super::art::sprites();
        let find = |n: &str| items.iter().find(|i| i.name == n).map(|i| i.img.clone());
        for (id, spr) in roster(&root.join("content")) {
            let text =
                std::fs::read_to_string(root.join(format!("content/weapons/{id}.ron"))).unwrap();
            if text.contains("Fragment") {
                continue;
            }
            assert!(
                icon_of(&id, spr.as_deref(), &find).is_some(),
                "{id} would show the fallback badge"
            );
        }
    }
}
