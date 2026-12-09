// Terrain pass: material ids + edge SDF -> stylized, world-anchored procedural look.
// Drawn as one fullscreen triangle with premultiplied-alpha blending over the background.

struct MaterialLook {
    base: vec4<f32>,
    dark: vec4<f32>,
    accent: vec4<f32>,
    // x: pattern, y: emissive, z: crust depth px, w: grass(1)/rim(0)
    params: vec4<f32>,
};

struct Palette {
    looks: array<MaterialLook, 16>,
    // xy: direction towards the light (y-down), z: shadow strength, w: outline strength
    light: vec4<f32>,
    outline: vec4<f32>,
    rim: vec4<f32>,   // sun colour, linear (#459)
    shade: vec4<f32>, // sky colour, linear
};

struct TerrainInfo {
    size: vec2<f32>,
    sdf_range: f32,
    // Hidden interiors (#649): how many rooms, each's rect (min xy, max xy) and look
    // (x how much the facade shows, y the wall material).
    rooms: f32,
    room_rect: array<vec4<f32>, 24>,
    room_look: array<vec4<f32>, 24>,
};

@group(1) @binding(0) var mat_tex: texture_2d<u32>;
@group(1) @binding(1) var sdf_tex: texture_2d<f32>;
@group(1) @binding(2) var lin: sampler;
@group(1) @binding(3) var<uniform> pal: Palette;
@group(1) @binding(4) var<uniform> info: TerrainInfo;

// Crater scars (#513): a quarter-resolution RGBA8 layer stamped from events (R char,
// G soot, B frost, A stain), and the craters whose rims still glow.
struct Scars {
    // xy: world px the scar texture covers, z: glowing craters.
    size: vec4<f32>,
    // Per crater: centre xy, radius, intensity.
    hot: array<vec4<f32>, 16>,
    color: array<vec4<f32>, 16>,
};
@group(1) @binding(5) var scar_tex: texture_2d<f32>;
@group(1) @binding(6) var<uniform> scars: Scars;

// The baked shade (#587): cave occlusion (R) and the cave back wall (G) at a quarter of
// world resolution, rendered by `fs_bake` where the terrain changed, so the full-screen pass
// reads one texel instead of ~150 distance samples per air pixel.
@group(2) @binding(0) var bake_tex: texture_2d<f32>;
// The relief's gradient (#587) at world resolution, baked by `fs_relief` where materials
// change: sign(g) * sqrt(|g| / RELIEF_RANGE) mapped to 0..1, so gentle slopes keep their
// precision in 8 bits.
@group(2) @binding(1) var relief_tex: texture_2d<f32>;
const RELIEF_RANGE: f32 = 8.0;
// The painted ground colour (#587) at world resolution, baked by `fs_albedo` where the
// ground changes, for Medium and Low; alpha 0 where it animates (lava, water).
@group(2) @binding(2) var albedo_tex: texture_2d<f32>;
const BAKE_CELL: f32 = 4.0;

fn scar_at(w: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(scar_tex, lin, w / scars.size.xy, 0.0);
}

// ---------------------------------------------------------------- noise

fn hash2(p: vec2<f32>) -> f32 {
    let q = fract(p * vec2<f32>(0.1031, 0.1030));
    let r = q + dot(q, q.yx + 33.33);
    return fract((r.x + r.y) * r.x);
}

fn vnoise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash2(i);
    let b = hash2(i + vec2<f32>(1.0, 0.0));
    let c = hash2(i + vec2<f32>(0.0, 1.0));
    let d = hash2(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn fbm(p: vec2<f32>) -> f32 {
    var v = 0.0;
    var a = 0.5;
    var q = p;
    for (var i = 0; i < 4; i = i + 1) {
        v = v + a * vnoise(q);
        q = q * 2.03 + vec2<f32>(17.1, 9.7);
        a = a * 0.5;
    }
    return v;
}

// Cellular noise: x = distance to the nearest jittered cell point, y = that cell's id,
// z = distance to the second nearest (z - x is small on cell borders): pebbles, blocks.
fn cells(p: vec2<f32>) -> vec3<f32> {
    let i = floor(p);
    var best = 9.0;
    var second = 9.0;
    var id = 0.0;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let c = i + vec2<f32>(f32(x), f32(y));
            let o = vec2<f32>(hash2(c), hash2(c + 7.3));
            let d = length(c + o - p);
            if (d < best) {
                second = best;
                best = d;
                id = hash2(c + 3.1);
            } else if (d < second) {
                second = d;
            }
        }
    }
    return vec3<f32>(best, id, second);
}

// Painterly brush strokes (#332): noise stretched along a direction that drifts slowly
// across the map, so fills read as broad dabs of paint rather than uniform grain. Returns
// a brightness factor around 1.
fn brush(w: vec2<f32>) -> f32 {
    let ang = fbm(w * 0.004) * 4.0;
    let along = vec2<f32>(cos(ang), sin(ang));
    let q = vec2<f32>(dot(w, along) * 0.025, dot(w, vec2<f32>(-along.y, along.x)) * 0.22);
    let s = vnoise(q) * 0.65 + vnoise(q * 2.1 + 3.7) * 0.35;
    return 0.94 + 0.12 * s;
}

// ---------------------------------------------------------------- field access

fn sd_at(w: vec2<f32>) -> f32 {
    let uv = w / vec2<f32>(textureDimensions(sdf_tex));
    let v = textureSampleLevel(sdf_tex, lin, uv, 0.0).r;
    return (v * 255.0 - 128.0) / 6.0;
}

// The field near the edge, averaged over a ring 1.5 px out (#652): the terrain is a pixel
// grid, so its exact field steps at every pixel of a slope; the average rounds those steps
// into ramps and the edge and its rim read as clean curves at any zoom. Straight edges keep
// their place (the field is linear across them). Deep inside or far out, the plain field.
fn sd_smooth(w: vec2<f32>, d0: f32) -> f32 {
    if (abs(d0) > 4.0) { return d0; }
    var sum = d0 * 2.0;
    for (var k = 0; k < 8; k = k + 1) {
        let a = f32(k) * 0.785398 + 0.39;
        sum = sum + sd_at(w + vec2<f32>(cos(a), sin(a)) * 1.5);
    }
    return sum / 10.0;
}

fn mat_at(p: vec2<i32>) -> u32 {
    let dim = vec2<i32>(textureDimensions(mat_tex));
    if (any(p < vec2<i32>(0)) || any(p >= dim)) { return 0u; }
    return textureLoad(mat_tex, p, 0).r;
}

// Material for a sample point: the pixel's own, or (on the anti-aliased rim just outside
// the terrain) the nearest solid neighbour's.
fn material_near(w: vec2<f32>) -> u32 {
    let p = vec2<i32>(floor(w));
    var m = mat_at(p);
    if (m != 0u) { return m; }
    for (var r = 1; r <= 2; r = r + 1) {
        for (var y = -r; y <= r; y = y + 1) {
            for (var x = -r; x <= r; x = x + 1) {
                let n = mat_at(p + vec2<i32>(x, y));
                if (n != 0u) { return n; }
            }
        }
    }
    return 0u;
}

// ---------------------------------------------------------------- patterns

fn pattern_color(look: MaterialLook, w: vec2<f32>, t: f32) -> vec3<f32> {
    let kind = i32(look.params.x + 0.5);
    let base = look.base.rgb;
    let dark = look.dark.rgb;
    switch kind {
        case 1: { // soil: painted earth (#459): broad strokes and soft strata, a few stones
            let n = fbm(w * 0.018);
            let strata = 0.5 + 0.5 * sin(w.y * 0.07 + n * 5.0);
            var c = mix(dark, base, 0.5 + 0.5 * smoothstep(0.25, 0.75, n));
            c = c * (0.93 + 0.07 * strata);
            // Large stones, rare: lit on top, shaded below, tinted from the soil.
            let st = cells(w * 0.03);
            if (st.y < 0.06) {
                let lumpy = st.x + (fbm(w * 0.12) - 0.5) * 0.1;
                let stone = 1.0 - smoothstep(0.24, 0.3, lumpy);
                if (stone > 0.0) {
                    let above = cells((w - vec2<f32>(0.0, 3.0)) * 0.03).x;
                    let shade = clamp((above - st.x) * 6.0, -1.0, 1.0);
                    let tone = mix(base * 0.95, vec3<f32>(0.5, 0.48, 0.45), 0.45);
                    var sc = tone * (1.0 + 0.3 * shade) * (0.92 + 0.16 * fbm(w * 0.15));
                    sc = mix(sc, dark * 0.6, smoothstep(0.2, 0.28, lumpy));
                    c = mix(c, sc, stone);
                }
            }
            return c;
        }
        case 2: { // rock: blocky with cracks
            let cl = rock_cells(w);
            let crack = smoothstep(0.0, 0.08, abs(fbm(w * 0.09) - 0.5));
            let seam = smoothstep(0.0, 0.1 + 0.25 * fbm(w * 0.04), cl.z - cl.x);
            var c = mix(dark, base, 0.45 + 0.55 * cl.y);
            c = c * (0.75 + 0.25 * crack) * (0.85 + 0.15 * fbm(w * 0.3)) * (0.7 + 0.3 * seam);
            return c;
        }
        case 3: { // bedrock: dark diagonal hatching
            let h = step(0.5, fract((w.x + w.y) * 0.08));
            return mix(dark, base, 0.35 + 0.25 * h + 0.3 * fbm(w * 0.06));
        }
        case 4: { // ice: pale with streaks and glints
            let streak = smoothstep(0.55, 0.8, fbm(vec2<f32>(w.x * 0.02 + w.y * 0.06, w.y * 0.01)));
            let glint = step(0.985, hash2(floor(w * 0.5)));
            return mix(base, dark, 0.35 * fbm(w * 0.03)) + streak * 0.25 + glint * 0.6;
        }
        case 5: { // snow
            return mix(dark, base, 0.75 + 0.25 * fbm(w * 0.08));
        }
        case 6: { // lava: animated, emissive
            let flow = fbm(w * 0.04 + vec2<f32>(t * 0.15, t * 0.05));
            let hot = smoothstep(0.35, 0.75, flow);
            return mix(dark, base, hot) * (1.0 + look.params.y * hot * hot);
        }
        case 7: { // water pocket
            return mix(dark, base, 0.5 + 0.5 * fbm(w * 0.05 + t * 0.2));
        }
        case 8: { // girder: steel beam with rivets
            let fy = fract(w.y / 12.0);
            let edge = step(fy, 0.12) + step(0.88, fy);
            let riv = 1.0 - smoothstep(1.0, 1.6, length(vec2<f32>(fract(w.x / 10.0) * 10.0 - 5.0, fy * 12.0 - 6.0)));
            return mix(base, dark, edge * 0.6) + look.accent.rgb * riv * 0.35;
        }
        case 9: { // concrete blocks
            let b = vec2<f32>(w.x / 24.0 + step(1.0, fract(w.y / 24.0) * 2.0) * 0.5, w.y / 12.0);
            let mortar = step(0.94, fract(b.x)) + step(0.9, fract(b.y));
            return mix(base * (0.9 + 0.15 * hash2(floor(b))), dark, clamp(mortar, 0.0, 1.0) * 0.7);
        }
        case 10: { // sand (#521): wind ripples over fine grain, darker in the troughs
            let rip = sand_ripples(w);
            var c = mix(dark, base, 0.62 + 0.25 * rip + 0.13 * fbm(w * 0.025));
            c = c * (0.96 + 0.08 * hash2(floor(w)));
            return c;
        }
        case 11: { // strata (#648): bands of sedimentary rock, folded, of varying
            // thickness and shade, split into long blocks along the bedding
            let b = strata_bands(w);
            var c = mix(dark, base, 0.3 + 0.55 * b.y);
            c = mix(c, look.accent.rgb, 0.35 * smoothstep(0.75, 0.95, b.y));
            c = c * (0.72 + 0.28 * b.z) * (0.9 + 0.1 * fbm(w * 0.2));
            return c;
        }
        case 12: { // ore (#648): host rock seamed with veins and set with glinting crystals
            let cl = rock_cells(w);
            var c = mix(dark, base, 0.4 + 0.5 * cl.y) * (0.85 + 0.15 * fbm(w * 0.3));
            let vein = 1.0 - smoothstep(0.0, 0.06, abs(fbm(w * 0.05) - 0.5));
            let gem = cells(w * 0.12);
            let crystal = 1.0 - smoothstep(0.12, 0.2, gem.x);
            let glint = step(0.97, hash2(floor(w * 0.5))) * 0.8;
            let acc = look.accent.rgb;
            c = mix(c, acc * (0.6 + 0.5 * gem.y), max(vein * 0.7, crystal * 0.9));
            return c + acc * glint * max(crystal, vein);
        }
        case 13: { // wood (#649): planks with grain, knots and dark gaps
            let pl = wood_planks(w);
            let grain = 0.5 + 0.5 * sin(pl.x * 0.9 + fbm(w * vec2<f32>(0.02, 0.2)) * 6.0);
            var c = mix(dark, base, 0.55 + 0.3 * pl.y + 0.15 * grain);
            let knot = cells(w * 0.07);
            c = mix(c, dark * 0.8, (1.0 - smoothstep(0.05, 0.12, knot.x)) * step(knot.y, 0.15));
            return c * (0.55 + 0.45 * pl.z);
        }
        case 14: { // brick (#649): running bond courses in mortar
            let br = brick_courses(w);
            var c = mix(dark, base, 0.55 + 0.45 * br.y) * (0.9 + 0.1 * fbm(w * 0.25));
            return mix(look.accent.rgb * 0.8, c, br.x);
        }
        case 15: { // leaves (#718): clumps of foliage, dark between them, lit leaf tips
            let lf = leaf_clumps(w);
            var c = mix(dark, base, 0.25 + 0.75 * lf.x);
            c = mix(c, look.accent.rgb, 0.45 * lf.y);
            return c * (0.9 + 0.1 * hash2(floor(w * 0.5)));
        }
        default: { return base; }
    }
}

// Wood's planks (#649): x along the grain, y the plank's shade, z its seams (0 at a gap).
fn wood_planks(w: vec2<f32>) -> vec3<f32> {
    let row = floor(w.y / 6.0);
    let off = hash2(vec2<f32>(row, 1.0)) * 40.0;
    let along = (w.x + off) / 34.0;
    let gap_y = smoothstep(0.0, 0.16, min(fract(w.y / 6.0), 1.0 - fract(w.y / 6.0)));
    let gap_x = smoothstep(0.0, 0.03, min(fract(along), 1.0 - fract(along)));
    return vec3<f32>(w.x, hash2(vec2<f32>(row, floor(along))), gap_y * gap_x);
}

// Leaf clumps (#718): x how far into a clump (1 at its heart), y lit leaf tips.
fn leaf_clumps(w: vec2<f32>) -> vec2<f32> {
    let a = cells(w * 0.16);
    let b = cells(w * 0.33 + vec2<f32>(3.1, 7.7));
    let clump = 1.0 - smoothstep(0.15, 0.55, a.x);
    let leaf = 1.0 - smoothstep(0.1, 0.35, b.x);
    let tip = step(0.82, hash2(floor(w * 0.7))) * leaf;
    return vec2<f32>(clamp(clump * 0.6 + leaf * 0.5, 0.0, 1.0), tip);
}

// Brick courses (#649): x 1 on a brick, 0 in the mortar; y the brick's shade.
fn brick_courses(w: vec2<f32>) -> vec2<f32> {
    let row = floor(w.y / 5.0);
    let bx = (w.x + (row % 2.0) * 5.0) / 10.0;
    let my = smoothstep(0.0, 0.2, min(fract(w.y / 5.0), 1.0 - fract(w.y / 5.0)));
    let mx = smoothstep(0.0, 0.1, min(fract(bx), 1.0 - fract(bx)));
    return vec2<f32>(my * mx, hash2(vec2<f32>(row, floor(bx))));
}

// Strata's bands (#648): x the band coordinate, y the band's shade (0..1), z its block
// seams (0 at a seam). Shared by the colour and the relief.
fn strata_bands(w: vec2<f32>) -> vec3<f32> {
    let fold = fbm(w * vec2<f32>(0.004, 0.01)) * 60.0 + fbm(w * 0.02) * 8.0;
    let v = (w.y + fold) / 11.0;
    let band = floor(v);
    let shade = hash2(vec2<f32>(band, 7.0));
    // Long blocks along each band, offset band to band.
    let bx = (w.x + hash2(vec2<f32>(band, 3.0)) * 97.0) / (40.0 + 50.0 * shade);
    let seam_y = smoothstep(0.0, 0.12, min(fract(v), 1.0 - fract(v)));
    let seam_x = smoothstep(0.0, 0.03, min(fract(bx), 1.0 - fract(bx)));
    return vec3<f32>(v, shade, seam_y * mix(1.0, seam_x, 0.7));
}

// Sand's ripples (#521): long wavy crests, shared by the colour and the relief.
fn sand_ripples(w: vec2<f32>) -> f32 {
    let warp = fbm(w * 0.015) * 9.0;
    return 0.5 + 0.5 * sin(w.x * 0.22 + w.y * 0.5 + warp);
}

// ---------------------------------------------------------------- rooms (#649)

// A structure's room at `w` (rect `r`, walls of material `wall`, facade `style`), with
// its facade showing by `hide`. The interior is the wall's pattern, dim, warmed by a lamp
// under the ceiling and darker into the corners. The facade (style 0) is the wall's front
// with shuttered windows and a plank door at each end; style 1 is seamless, the mass the
// room was dug into; style 2 has round portholes.
fn room_color(w: vec2<f32>, r: vec4<f32>, wall: u32, hide: f32, style: u32) -> vec4<f32> {
    let look = pal.looks[min(wall, 15u)];
    let base = pattern_color(look, w, g.time);
    let size = r.zw - r.xy;
    let local = (w - r.xy) / size;
    let lamp = 1.0 - smoothstep(0.0, 0.75, length((local - vec2<f32>(0.5, 0.15)) * vec2<f32>(1.0, 1.6)));
    let corner = smoothstep(0.0, 0.12, min(min(local.x, 1.0 - local.x), 1.0 - local.y));
    var inside = base * (0.22 + 0.35 * lamp) * (0.6 + 0.4 * corner)
        + vec3<f32>(0.10, 0.06, 0.02) * lamp;
    inside = inside * (0.55 + 0.45 * smoothstep(0.0, 3.0, r.w - w.y));
    if (hide <= 0.001) {
        return vec4<f32>(inside, 1.0);
    }
    // Seamless: shaded like the lit ground around it.
    var front = base * 0.84;
    if (style != 1u) {
        front = base * 0.92;
        let wy = (w.y - r.y) / size.y;
        let pitch = 34.0;
        let cell = fract((w.x - r.x - size.x * 0.5) / pitch + 0.5) - 0.5;
        if (style == 0u) {
            let win = step(abs(cell) * pitch, 6.0) * step(0.25, wy) * step(wy, 0.62);
            let frame_w = step(abs(cell) * pitch, 7.5) * step(0.2, wy) * step(wy, 0.67) * (1.0 - win);
            let slat = 0.6 + 0.4 * step(0.5, fract(w.y / 3.0));
            let glass = vec3<f32>(0.05, 0.045, 0.06) * slat + vec3<f32>(0.08, 0.05, 0.02) * (1.0 - wy);
            front = mix(front, look.dark.rgb * 0.6, frame_w);
            front = mix(front, glass, win);
        } else {
            let pc = vec2<f32>(cell * pitch, (wy - 0.45) * size.y);
            let pr = length(pc);
            let glass = vec3<f32>(0.08, 0.12, 0.14) + vec3<f32>(0.15) * step(pr, 2.0) * step(pc.y, 0.0);
            front = mix(front, look.dark.rgb * 0.5, step(pr, 7.0));
            front = mix(front, glass, step(pr, 5.0));
        }
        // A plank door at each end, up to door height.
        let ex = min(w.x - r.x, r.z - w.x);
        let door = step(ex, 6.5) * step(r.w - 24.0, w.y);
        let planks = 0.7 + 0.3 * step(0.15, fract(w.x / 3.0));
        let dc = vec3<f32>(0.32, 0.19, 0.09) * planks * (0.85 + 0.15 * fbm(w * vec2<f32>(0.1, 0.6)));
        front = mix(front, dc, door);
        // Under the eaves, set back a little from the walls.
        front = front * (0.8 + 0.2 * smoothstep(0.0, 6.0, w.y - r.y));
    }
    return vec4<f32>(mix(inside, front, hide), 1.0);
}

// ---------------------------------------------------------------- relief (#437)

// Rock's blocks: cells stretched along the strata and warped, so they read as broken rock
// rather than paving. Shared by the colour and the relief.
fn rock_cells(w: vec2<f32>) -> vec3<f32> {
    let warp = vec2<f32>(fbm(w * 0.013), fbm(w * 0.013 + 5.2)) - 0.5;
    return cells(w * vec2<f32>(0.03, 0.055) + warp * 2.2);
}

// A height field per pattern, in world px, matching the colour pattern's features (pebbles
// and stones stand proud of soil, rock breaks into chunky blocks with grooved seams, ice into
// facets). Only its slope is used: it tilts the lighting normal so the fill reads as a
// sculpted surface rather than a flat cut-out.
fn relief(kind: i32, w: vec2<f32>) -> f32 {
    // Broad lumps under every natural material, so even the bulk has volume.
    let macro_h = fbm(w * 0.02) * 14.0;
    switch kind {
        case 1: { // soil: lumpy earth, raised pebbles and stones
            var h = macro_h + fbm(w * 0.03) * 5.0 + fbm(w * 0.12) * 1.0;
            let st = cells(w * 0.03);
            if (st.y < 0.06) {
                let k = 1.0 - smoothstep(0.0, 0.3, st.x);
                h = h + sqrt(k) * 7.0;
            }
            return h;
        }
        case 2: { // rock: blocks with bevelled seams, each at its own height
            let cl = rock_cells(w);
            let seam = smoothstep(0.0, 0.16 + 0.3 * fbm(w * 0.04), cl.z - cl.x);
            return macro_h + seam * (3.0 + 3.0 * cl.y) + fbm(w * 0.3) * 1.5 + fbm(w * 0.09) * 2.0;
        }
        case 3: { // bedrock: ridged strata
            let r = abs(fract((w.x + w.y) * 0.04) - 0.5);
            return macro_h + smoothstep(0.0, 0.25, r) * 2.0 + fbm(w * 0.1) * 1.5;
        }
        case 4: { // ice: faceted
            let cl = cells(w * 0.03);
            return macro_h * 0.5 + smoothstep(0.0, 0.08, cl.z - cl.x) * (2.0 + 4.0 * cl.y);
        }
        case 5: { // snow: soft drifts
            return macro_h + fbm(w * 0.08) * 1.5;
        }
        case 11: { // strata: bands stepping in and out, seams grooved
            let b = strata_bands(w);
            return macro_h + b.y * 3.0 + b.z * 2.0 + fbm(w * 0.2) * 1.0;
        }
        case 12: { // ore: rock with crystals standing proud
            let cl = rock_cells(w);
            let gem = cells(w * 0.12);
            let seam = smoothstep(0.0, 0.16, cl.z - cl.x);
            return macro_h + seam * 4.0 + (1.0 - smoothstep(0.1, 0.2, gem.x)) * 3.0;
        }
        case 13: { // wood: planks proud of their gaps
            let pl = wood_planks(w);
            return pl.z * 1.5 + pl.y * 0.6;
        }
        case 14: { // brick: bricks proud of recessed mortar
            let br = brick_courses(w);
            return br.x * 1.6 + br.y * 0.4;
        }
        case 15: { // leaves: bumpy clumps
            return leaf_clumps(w).x * 3.0;
        }
        case 10: { // sand: soft dunes and ripples
            return macro_h * 0.7 + sand_ripples(w) * 1.2 + fbm(w * 0.1) * 0.6;
        }
        case 8: { // girder: raised flanges and rivet heads
            let fy = fract(w.y / 12.0);
            let flange = 1.0 - smoothstep(0.1, 0.18, min(fy, 1.0 - fy));
            let rv = length(vec2<f32>(fract(w.x / 10.0) * 10.0 - 5.0, fy * 12.0 - 6.0));
            return flange * 2.0 + sqrt(max(1.0 - rv / 1.6, 0.0)) * 1.5;
        }
        case 9: { // concrete: blocks proud of recessed mortar
            let b = vec2<f32>(w.x / 24.0 + step(1.0, fract(w.y / 24.0) * 2.0) * 0.5, w.y / 12.0);
            let fx = min(fract(b.x), 1.0 - fract(b.x)) * 24.0;
            let fy = min(fract(b.y), 1.0 - fract(b.y)) * 12.0;
            return smoothstep(0.3, 1.8, min(fx, fy)) * 2.0 + fbm(w * 0.2) * 0.5;
        }
        default: { return 0.0; }
    }
}

// Specular strength and shininess per pattern: wet rock and ice glint, soil barely does.
fn shine(kind: i32) -> vec2<f32> {
    switch kind {
        case 1: { return vec2<f32>(0.05, 12.0); }
        case 2: { return vec2<f32>(0.22, 24.0); }
        case 3: { return vec2<f32>(0.18, 20.0); }
        case 4: { return vec2<f32>(0.85, 70.0); }
        case 5: { return vec2<f32>(0.20, 10.0); }
        case 10: { return vec2<f32>(0.06, 10.0); }
        case 11: { return vec2<f32>(0.18, 20.0); }
        case 12: { return vec2<f32>(0.7, 60.0); }
        case 13: { return vec2<f32>(0.08, 12.0); }
        case 14: { return vec2<f32>(0.1, 14.0); }
        case 15: { return vec2<f32>(0.12, 16.0); }
        case 8: { return vec2<f32>(0.55, 40.0); }
        case 9: { return vec2<f32>(0.08, 12.0); }
        default: { return vec2<f32>(0.0, 1.0); }
    }
}

// Pattern colour with smooth transitions between materials: the 2x2 texel neighbourhood is
// blended bilinearly (only where materials differ), so seams such as soil->rock are smooth at
// any zoom instead of stair-stepped. Returns the colour and the dominant material.
struct Blended {
    color: vec3<f32>,
    dominant: u32,
};

fn blended_pattern(w: vec2<f32>, fallback: u32, t: f32) -> Blended {
    let p = w - 0.5;
    let i = vec2<i32>(floor(p));
    let f = p - floor(p);
    var ms = array<u32, 4>(mat_at(i), mat_at(i + vec2<i32>(1, 0)), mat_at(i + vec2<i32>(0, 1)), mat_at(i + vec2<i32>(1, 1)));
    let ws = array<f32, 4>((1.0 - f.x) * (1.0 - f.y), f.x * (1.0 - f.y), (1.0 - f.x) * f.y, f.x * f.y);
    for (var k = 0; k < 4; k = k + 1) {
        if (ms[k] == 0u) { ms[k] = fallback; }
    }
    var out: Blended;
    if (ms[0] == ms[1] && ms[0] == ms[2] && ms[0] == ms[3]) {
        out.color = pattern_color(pal.looks[min(ms[0], 15u)], w, t);
        out.dominant = ms[0];
        return out;
    }
    var c = vec3<f32>(0.0);
    var best = -1.0;
    for (var k = 0; k < 4; k = k + 1) {
        // Sum the weight of every texel sharing this material (evaluate each pattern once).
        var wk = 0.0;
        var first = true;
        for (var j = 0; j < 4; j = j + 1) {
            if (ms[j] == ms[k]) {
                wk = wk + ws[j];
                if (j < k) { first = false; }
            }
        }
        if (first) {
            c = c + wk * pattern_color(pal.looks[min(ms[k], 15u)], w, t);
            if (wk > best) { best = wk; out.dominant = ms[k]; }
        }
    }
    // A faint seam darkens material boundaries for definition.
    out.color = c * 0.93;
    return out;
}

// The material with the most weight among the 2x2 texels round `w`, as `blended_pattern`
// picks it, without painting anything.
fn dominant_at(w: vec2<f32>, fallback: u32) -> u32 {
    let p = w - 0.5;
    let i = vec2<i32>(floor(p));
    let f = p - floor(p);
    var ms = array<u32, 4>(mat_at(i), mat_at(i + vec2<i32>(1, 0)), mat_at(i + vec2<i32>(0, 1)), mat_at(i + vec2<i32>(1, 1)));
    let ws = array<f32, 4>((1.0 - f.x) * (1.0 - f.y), f.x * (1.0 - f.y), (1.0 - f.x) * f.y, f.x * f.y);
    for (var k = 0; k < 4; k = k + 1) {
        if (ms[k] == 0u) { ms[k] = fallback; }
    }
    var best = -1.0;
    var dom = ms[0];
    for (var k = 0; k < 4; k = k + 1) {
        var wk = 0.0;
        var first = true;
        for (var j = 0; j < 4; j = j + 1) {
            if (ms[j] == ms[k]) {
                wk = wk + ws[j];
                if (j < k) { first = false; }
            }
        }
        if (first && wk > best) { best = wk; dom = ms[k]; }
    }
    return dom;
}

// The ground's painted colour at `w` (depth `d` px in), before its crust, scars and
// light: the blended patterns, brush strokes and roots. Static but for lava and water, so
// Medium and Low read it baked (#587).
fn ground_albedo(w: vec2<f32>, m_near: u32, d: f32) -> Blended {
    var bl = blended_pattern(w, m_near, g.time);
    let look = pal.looks[min(bl.dominant, 15u)];
    let kind = i32(look.params.x + 0.5);
    let depth = max(d, 0.0);
    // Hand-painted variation (#332) on natural materials: soil, rock, bedrock, ice, snow.
    if (kind >= 1 && kind <= 5) {
        bl.color = bl.color * brush(w);
    }
    // Roots threading through the soil under grassy surfaces (#332).
    if (kind == 1 && look.params.w > 0.0) {
        let rd = depth - look.params.z;
        if (rd > 0.0 && rd < 30.0) {
            let line = abs(fbm(vec2<f32>(w.x * 0.035, w.y * 0.08)) - 0.5);
            let root = 1.0 - smoothstep(0.012, 0.035, line);
            let gate = smoothstep(0.5, 0.65, vnoise(w * 0.025));
            let fade = 1.0 - smoothstep(10.0, 30.0, rd);
            bl.color = mix(bl.color, look.dark.rgb * 0.55, root * gate * fade * 0.75);
        }
    }
    return bl;
}

fn animated(m: u32) -> bool {
    let k = i32(pal.looks[min(m, 15u)].params.x + 0.5);
    return k == 6 || k == 7;
}

// Albedo bake (#587): one texel per world px. Alpha 0 where lava or water is within a
// pixel, so the terrain pass paints those live.
@fragment
fn fs_albedo(in: FullscreenOut) -> @location(0) vec4<f32> {
    let w = in.pos.xy;
    let p = vec2<i32>(floor(w));
    var live = false;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let m = mat_at(p + vec2<i32>(x, y));
            if (m != 0u && animated(m)) { live = true; }
        }
    }
    let m_near = material_near(w);
    if (m_near == 0u) { return vec4<f32>(0.0, 0.0, 0.0, 1.0); }
    if (live) { return vec4<f32>(0.0); }
    let bl = ground_albedo(w, m_near, sd_at(w));
    return vec4<f32>(min(bl.color, vec3<f32>(1.0)), 1.0);
}

// The back wall of a cave (#472): the rock look, dimmed and cooled toward the sky's shade,
// in broad strokes with faint strata, so it reads as rock farther back than the playfield.
// Solid samples (soft, 0..20) in the 320 px straight up from `w`, 16 px apart.
fn roof_thickness(w: vec2<f32>) -> f32 {
    var thick = 0.0;
    for (var k = 1; k <= 20; k = k + 1) {
        thick = thick + smoothstep(-2.0, 2.0, sd_at(w - vec2<f32>(0.0, f32(k) * 16.0)));
    }
    return thick;
}

fn cave_wall(w: vec2<f32>) -> vec3<f32> {
    let rock = pal.looks[2];
    let n = fbm(w * 0.012);
    let strata = 0.5 + 0.5 * sin(w.y * 0.05 + n * 4.0);
    var c = mix(rock.dark.rgb, rock.base.rgb, 0.45 + 0.35 * n) * (0.85 + 0.15 * strata);
    c = c * brush(w * 0.7);
    return mix(c * 0.5, pal.shade.rgb * 0.22, 0.25) + vec3<f32>(0.012);
}

// How much of a cave's back wall shows at `w` (0..1): rock over it, and around it.
fn wall_factor(w: vec2<f32>) -> f32 {
    var wall = 0.0;
    // Rock over it: solid samples in the ~320 px straight up, counted rather than
    // taking the first hit, since a cave's ceiling is thick rock and a floating island
    // over a valley is a thin slab with sky above it. Columns either side are averaged
    // in, so an island's thin drips don't count as thick. Sky pixels stop after one.
    var roof = 0.0;
    let thick = roof_thickness(w);
    if (thick > 2.5) {
        let avg = (thick + roof_thickness(w - vec2<f32>(14.0, 0.0))
            + roof_thickness(w + vec2<f32>(14.0, 0.0))) / 3.0;
        roof = smoothstep(3.0, 5.0, avg);
    }
    if (roof > 0.01) {
        var sides = 0.0;
        var lr = 1.0;
        for (var k = 0; k < 8; k = k + 1) {
            let a = f32(k) * 0.7854;
            let dir = vec2<f32>(cos(a), sin(a));
            // Level rays reach further, so long halls count as caves too.
            let level = k == 0 || k == 4;
            let n = select(10, 12, level);
            var hit = 0.0;
            for (var r = 1; r <= n; r = r + 1) {
                let d = f32(r) * 14.0 + f32(r * r) * 3.0;
                hit = max(hit, smoothstep(-2.0, 2.0, sd_at(w + dir * d)));
            }
            sides = sides + hit;
            // Rock to the left and right as well as above: open air under a floating
            // island isn't a cave.
            if (level) {
                lr = lr * hit;
            }
        }
        wall = roof * lr * smoothstep(5.0, 7.5, sides);
    }
    return wall;
}

// Ambient occlusion at `w` (0..1): how much of the surrounding ring is solid, the ring
// above counting most.
fn cave_occ(w: vec2<f32>) -> f32 {
    var occ = 0.0;
    var wsum = 0.0;
    for (var k = 0; k < 8; k = k + 1) {
        let a = f32(k) * 0.7854;
        let dir = vec2<f32>(cos(a), sin(a));
        let wt = 1.0 - 0.6 * dir.y;
        occ = occ + wt * (smoothstep(-2.0, 2.0, sd_at(w + dir * 14.0))
            + smoothstep(-2.0, 2.0, sd_at(w + dir * 34.0)));
        wsum = wsum + 2.0 * wt;
    }
    return smoothstep(0.3, 0.8, occ / wsum);
}

fn baked_at(w: vec2<f32>) -> vec4<f32> {
    let uv = w / (vec2<f32>(textureDimensions(bake_tex)) * BAKE_CELL);
    return textureSampleLevel(bake_tex, lin, uv, 0.0);
}

fn relief_grad_at(w: vec2<f32>) -> vec2<f32> {
    let e = textureSampleLevel(relief_tex, lin, w / vec2<f32>(textureDimensions(relief_tex)), 0.0).xy * 2.0 - 1.0;
    return sign(e) * e * e * RELIEF_RANGE;
}

// Relief bake (#587): one texel per world px, the gradient of its own material's relief.
@fragment
fn fs_relief(in: FullscreenOut) -> @location(0) vec4<f32> {
    let m = mat_at(vec2<i32>(in.pos.xy));
    if (m == 0u) { return vec4<f32>(0.5, 0.5, 0.0, 0.0); }
    let kind = i32(pal.looks[min(m, 15u)].params.x + 0.5);
    let w = in.pos.xy;
    let h0 = relief(kind, w);
    let hg = vec2<f32>(relief(kind, w + vec2<f32>(1.0, 0.0)) - h0, relief(kind, w + vec2<f32>(0.0, 1.0)) - h0);
    let e = sign(hg) * sqrt(min(abs(hg) / RELIEF_RANGE, vec2<f32>(1.0)));
    return vec4<f32>(e * 0.5 + 0.5, 0.0, 0.0);
}

// The SDF's average on a ring of radius 8 px round `w`, for the cavity term.
fn ring_avg(w: vec2<f32>) -> f32 {
    var ring = 0.0;
    for (var k = 0; k < 6; k = k + 1) {
        let a = f32(k) * 1.0472 + 0.3;
        ring = ring + sd_at(w + vec2<f32>(cos(a), sin(a)) * 8.0);
    }
    return ring / 6.0;
}

// The land's soft shadow on what's behind it, past the crisp near one: two offset taps
// toward the light, wide and faint.
fn far_drop(w: vec2<f32>) -> f32 {
    let ldir = normalize(pal.light.xy);
    return max(smoothstep(-8.0, 2.0, sd_at(w + ldir * 12.0)) * 0.75,
               smoothstep(-10.0, 2.0, sd_at(w + ldir * 22.0)) * 0.5);
}

// Bake pass (#587): one texel per BAKE_CELL world px. R cave occlusion, G back wall, B the
// cavity ring's average (encoded over the SDF's range), A the far drop shadow: all smooth,
// so a quarter resolution reads the same, and the full-screen pass takes one texel for
// what was ~160 distance samples.
@fragment
fn fs_bake(in: FullscreenOut) -> @location(0) vec4<f32> {
    let w = in.pos.xy * BAKE_CELL;
    let ring = ring_avg(w) / (2.0 * info.sdf_range) + 0.5;
    return vec4<f32>(cave_occ(w), wall_factor(w), ring, far_drop(w));
}

// ---------------------------------------------------------------- main

// The stencil mark (#587): survives only where the terrain pass will paint opaque ground
// (well inside its anti-aliased edge), so the background isn't shaded under it.
@fragment
fn fs_mask(in: FullscreenOut) -> @location(0) vec4<f32> {
    let w = screen_to_world(in.pos.xy);
    if (any(w < vec2<f32>(0.0)) || any(w > info.size)) { discard; }
    let aa = max(1.0 / g.cam.z, 0.6) * 0.75;
    // (A margin for the smoothed edge, which may sit up to a pixel further in.)
    if (sd_at(w) < aa + 1.5) { discard; }
    return vec4<f32>(0.0);
}

@fragment
fn fs_terrain(in: FullscreenOut) -> @location(0) vec4<f32> {
    let w = screen_to_world(in.pos.xy);
    if (any(w < vec2<f32>(-32.0)) || any(w > info.size + 32.0)) { discard; }

    let d = sd_smooth(w, sd_at(w)); // + inside, px
    let px = 1.0 / g.cam.z;           // world px per screen px
    let aa = max(px, 0.6) * 0.75;     // edge softness
    let coverage = smoothstep(-aa, aa, d);

    // Shadow cast onto the background (light from the upper left), so the land stands in
    // front of it. Past flat and vector's crisp drop shadow (#437), it reaches further and
    // softer, and the backdrop darkens inside caves and under overhangs (occlusion: how much
    // of the surrounding ring is solid, the ring above counting most).
    let ldir = normalize(pal.light.xy);
    // The bake (#587): cave occlusion, back wall, cavity ring and far drop shadow.
    let classic = !is_flat() && !is_vector();
    var bk = vec4<f32>(0.0, 0.0, 0.5, 0.0);
    if (classic) {
        bk = baked_at(w);
    }
    var shadow = 0.0;
    // Cave back walls (#472): air with ground over it and around it is the inside of the
    // land, so it shows dim rock rather than the sky and hills behind the map.
    var wall = 0.0;
    if (coverage < 0.999) {
        // The near shadow's tap is 5 px off, so it can't reach ground from 11 px out.
        var drop = 0.0;
        if (d > -11.0) {
            drop = smoothstep(-6.0, 1.5, sd_at(w + ldir * 5.0));
        }
        var cave = 0.0;
        if (classic) {
            drop = max(drop, bk.a);
            cave = bk.r * 0.5;
            wall = bk.g;
        }
        shadow = max(drop * pal.light.z, cave) * (1.0 - coverage);
    }

    // Rooms of structures (#649): inside one, the air is the room's interior (a dim back
    // wall in the wall's material, warmed by a lamp), and while it's hidden the facade
    // covers it: the wall's front with shuttered windows.
    if (coverage <= 0.001) {
        let n = u32(info.rooms);
        for (var i = 0u; i < n; i = i + 1u) {
            let r = info.room_rect[i];
            if (all(w >= r.xy) && all(w < r.zw)) {
                let lk = info.room_look[i];
                return room_color(w, r, u32(lk.y), lk.x, u32(lk.z));
            }
        }
    }

    if (coverage <= 0.001 && !is_vector()) {
        // Grass tufts (#332): irregular clumps of blades standing up to ~7 px proud of
        // grassy surfaces that face up. Not in flat, which keeps a clean silhouette.
        if (d > -8.0 && !is_flat()) {
            let te = 4.0; // the broad slope, not the pixel staircase (#670)
            let tg = vec2<f32>(sd_at(w + vec2<f32>(te, 0.0)) - sd_at(w - vec2<f32>(te, 0.0)),
                               sd_at(w + vec2<f32>(0.0, te)) - sd_at(w - vec2<f32>(0.0, te)));
            let tl = length(tg);
            let tn = select(vec2<f32>(0.0, -1.0), -tg / tl, tl > 1e-4);
            let tup = -tn.y;
            if (tup > 0.6) {
                let below = material_near(w - tn * (1.5 - d));
                let tlook = pal.looks[min(below, 15u)];
                if (below != 0u && tlook.params.w > 0.0) {
                    // Blades stand in world columns (#670). Measured along the surface's
                    // tangent, the per-pixel jitter of the normal reshuffled the cells from
                    // one pixel to the next, so slopes shimmered as the view moved.
                    let along = w.x;
                    let k = along * 0.55;
                    let cell = floor(k);
                    let f = fract(k) - 0.5 + (hash2(vec2<f32>(cell, 1.0)) - 0.5) * 0.3;
                    let clump = smoothstep(0.35, 0.65, vnoise(vec2<f32>(along * 0.05, 2.0)));
                    var tall = (2.0 + 5.0 * hash2(vec2<f32>(cell, 7.0))) * clump
                        * smoothstep(0.6, 0.85, tup);
                    // Scorched grass (#513) is burnt short and dark; rimed grass goes white.
                    let tsc = scar_at(w + tn * 3.0);
                    let burnt = smoothstep(0.2, 0.6, max(tsc.r, tsc.g * 0.8));
                    let rimed = smoothstep(0.2, 0.6, tsc.b);
                    tall = tall * (1.0 - 0.7 * burnt);
                    let lean = (hash2(vec2<f32>(cell, 3.0)) - 0.5) * 0.8;
                    let h = -d;
                    // A blade tapers to a point and leans as it rises.
                    let half = 0.5 * (1.0 - h / max(tall, 0.01));
                    let off = abs(f - lean * h / max(tall, 0.01) * 0.5);
                    let inside = (half - off) / max(px * 0.55, 0.01);
                    // A soft tip a screen pixel long, so tips don't crawl as the view moves.
                    let tip = clamp((tall - h) / max(px, 0.01), 0.0, 1.0);
                    let blade = clamp(inside, 0.0, 1.0) * tip * step(0.01, tall);
                    if (blade > 0.001) {
                        var gc = tlook.accent.rgb * mix(1.15, 0.85, h / max(tall, 0.01))
                            * (0.85 + 0.3 * hash2(vec2<f32>(cell, 11.0)));
                        gc = mix(gc, vec3<f32>(0.07, 0.055, 0.04), burnt * 0.9);
                        gc = mix(gc, vec3<f32>(0.82, 0.9, 1.0), rimed * 0.8);
                        let ba = max(blade, shadow);
                        return vec4<f32>(gc * blade, ba);
                    }
                }
            }
        }
        if (wall > 0.001) {
            return vec4<f32>(cave_wall(w) * wall * (1.0 - shadow * 0.6), max(wall, shadow));
        }
        if (shadow <= 0.001) { discard; }
        return vec4<f32>(0.0, 0.0, 0.0, shadow);
    }

    // Vector (#123): a ~1.5 screen-px stroke straddles the edge, so it reaches past the
    // terrain's own coverage; handle that ring before the inside-only early outs.
    let d_screen = d / px;
    let vstroke = select(0.0, stroke(d_screen, 0.75), is_vector());
    if (coverage <= 0.001) {
        if (vstroke > 0.001) {
            return vec4<f32>(pal.outline.rgb * vstroke, max(vstroke, shadow));
        }
        if (shadow <= 0.001) { discard; }
        return vec4<f32>(0.0, 0.0, 0.0, shadow);
    }

    let m_near = material_near(w);
    if (m_near == 0u) {
        return vec4<f32>(0.0, 0.0, 0.0, shadow);
    }

    // Outward normal from the SDF gradient (positive inside, so it points into air). Deep
    // in the ground (past the bevel and the crust) nothing reads it, so it isn't sampled.
    var n = vec2<f32>(0.0, -1.0);
    let edge_reach = max(16.0, pal.looks[min(m_near, 15u)].params.z + 3.0);
    if (d < edge_reach) {
        let e = 3.0; // wide enough to step over the pixel staircase (#670)
        let grad = vec2<f32>(sd_at(w + vec2<f32>(e, 0.0)) - sd_at(w - vec2<f32>(e, 0.0)),
                             sd_at(w + vec2<f32>(0.0, e)) - sd_at(w - vec2<f32>(0.0, e)));
        let gl = length(grad);
        n = select(vec2<f32>(0.0, -1.0), -grad / gl, gl > 1e-4);
    }

    // Vector (#123): a smooth gradient fill per material (lighter near the surface, deeper
    // further in), a smooth grass band on surfaces facing up, and the edge stroke on top. No
    // noise patterns.
    if (is_vector()) {
        let vl = pal.looks[min(m_near, 15u)];
        let depth_v = max(d, 0.0);
        var vc = mix(vl.base.rgb * 1.12, vl.base.rgb * 0.78, smoothstep(0.0, info.sdf_range, depth_v));
        let crust_v = vl.params.z;
        if (crust_v > 0.0 && vl.params.w > 0.0) {
            let grass = smoothstep(0.5, 0.7, -n.y) * (1.0 - smoothstep(crust_v - 1.0, crust_v, depth_v));
            vc = mix(vc, vl.accent.rgb, grass);
        }
        vc = mix(vc, pal.outline.rgb, vstroke);
        let va = coverage + shadow * (1.0 - coverage);
        return vec4<f32>(vc * max(coverage, vstroke), max(va, vstroke));
    }

    // Flat (#124): the material's solid fill and one crust tone, nothing else. Grass colour
    // on surfaces facing up, the dark tone on the rest of the edge. No patterns, seams,
    // bevel or depth shading. The soft drop shadow stays.
    if (is_flat()) {
        let fl = pal.looks[min(m_near, 15u)];
        var fc = fl.base.rgb;
        let crust = fl.params.z;
        if (crust > 0.0 && max(d, 0.0) < crust) {
            let grassy = fl.params.w > 0.0 && -n.y > 0.55;
            fc = select(fl.dark.rgb, fl.accent.rgb, grassy);
        }
        let fa = coverage + shadow * (1.0 - coverage);
        return vec4<f32>(fc * coverage, fa);
    }

    // The painted colour: per pixel at High, else baked (#587) but where it animates.
    var c: vec3<f32>;
    var dominant: u32;
    var baked = vec4<f32>(0.0);
    if (g.flags.y != 0u) {
        baked = textureSampleLevel(albedo_tex, lin, w / vec2<f32>(textureDimensions(albedo_tex)), 0.0);
    }
    if (baked.a > 0.99) {
        c = baked.rgb;
        dominant = dominant_at(w, m_near);
    } else {
        let bl = ground_albedo(w, m_near, d);
        c = bl.color;
        dominant = bl.dominant;
    }
    let look = pal.looks[min(dominant, 15u)];
    let depth = max(d, 0.0);
    let kind = i32(look.params.x + 0.5);

    // Crust: grass on upward-facing surfaces, dark rim on carved/vertical faces.
    let crust_px = look.params.z;
    // Whether a face holds grass goes by its broad slope (#670): the 1.5 px normal follows
    // the pixel staircase, so on a slope near the threshold grass came and went in bars.
    var up = clamp(-n.y, 0.0, 1.0);
    if (crust_px > 0.0 && look.params.w > 0.0 && depth < crust_px + 3.0) {
        let eb = 4.0;
        let gb = vec2<f32>(sd_at(w + vec2<f32>(eb, 0.0)) - sd_at(w - vec2<f32>(eb, 0.0)),
                           sd_at(w + vec2<f32>(0.0, eb)) - sd_at(w - vec2<f32>(0.0, eb)));
        let gbl = length(gb);
        up = select(up, clamp(gb.y / gbl, 0.0, 1.0), gbl > 1e-4);
    }
    if (crust_px > 0.0 && depth < min(info.sdf_range - 1.0, crust_px + 3.0)) {
        // Blade noise runs along the surface: keyed by the x of the surface point above this
        // pixel (#670). A dot with the per-pixel tangent jittered with the normal and
        // hatched slopes into stripes that crawled as the view moved.
        let along = (w + n * depth).x;
        let jag = (vnoise(vec2<f32>(along * 0.35, 0.0)) - 0.5) * 3.0 + (vnoise(vec2<f32>(along * 1.7, 5.0)) - 0.5) * 1.6;
        let grass_w = smoothstep(0.55, 0.85, up) * look.params.w;
        let grass_depth = crust_px + jag;
        if (grass_w > 0.0 && depth < grass_depth) {
            let shade = 0.78 + 0.3 * vnoise(vec2<f32>(along * 0.9, depth * 0.4));
            let g_col = look.accent.rgb * shade * mix(1.15, 0.8, depth / max(grass_depth, 0.01));
            c = mix(c, g_col, grass_w);
        }
        // Rim: a darker band along faces that don't hold grass; the lighting below does
        // most of the edge definition now.
        let rim = (1.0 - smoothstep(0.0, crust_px * 0.6, depth)) * (1.0 - grass_w * 0.8);
        c = mix(c, look.dark.rgb * 0.8, rim * 0.3);
    }

    // Scars (#513): soot washes the surface grey around a blast, its rim is charred black,
    // frost rimes and acid stains, all soaking into the surface band and broken up by
    // noise so they read as painted, not stamped. Before the lighting, so they're lit as
    // the ground they're on.
    let sc = scar_at(w + (vec2<f32>(vnoise(w * 0.11), vnoise(w * 0.11 + 17.0)) - 0.5) * 6.0);
    // How burnt the surface is: it no longer catches the sun's warm rim or a sheen.
    var scorch = 0.0;
    if (any(sc > vec4<f32>(0.004))) {
        let n1 = fbm(w * 0.09);
        let band = 1.0 - smoothstep(4.0, 22.0, depth);
        let soot = smoothstep(0.02, 0.7, sc.g * (0.6 + 0.8 * n1)) * band;
        c = mix(c, c * 0.42 + vec3<f32>(0.02), soot * 0.85);
        let char_band = 1.0 - smoothstep(3.0, 12.0 + 6.0 * n1, depth);
        let charred = smoothstep(0.25, 0.75, sc.r * (0.75 + 0.5 * n1)) * char_band;
        scorch = max(charred, soot * 0.7);
        c = mix(c, vec3<f32>(0.035, 0.03, 0.028) + c * 0.06, charred * 0.92);
        let frost = smoothstep(0.1, 0.7, sc.b * (0.7 + 0.6 * n1)) * band;
        let sparkle = step(0.93, hash2(floor(w * 0.7)));
        c = mix(c, vec3<f32>(0.8, 0.9, 1.0) * (0.9 + 0.5 * sparkle), frost * 0.75);
        let stain = smoothstep(0.1, 0.8, sc.a * (0.6 + 0.8 * n1)) * band;
        c = mix(c, c * vec3<f32>(0.55, 0.8, 0.3) + vec3<f32>(0.06, 0.1, 0.0), stain * 0.8);
    }

    // Lighting (#437): the terrain is a slab with rounded edges, lit from the upper left
    // front. Across the bevel the normal turns from facing the viewer to the 2D edge
    // normal, so tops catch the light and undersides fall into shade; inside, the relief
    // height field tilts it.
    if (kind != 6 && kind != 7) {
        let u = 1.0 - clamp(depth / 16.0, 0.0, 1.0);
        var nrm = vec3<f32>(n * u, sqrt(max(1.0 - u * u, 0.0)) + 0.1);
        let detail = smoothstep(0.15, 0.6, g.cam.z) * (1.0 - u * 0.6);
        if (detail > 0.01) {
            var hg: vec2<f32>;
            if (g.flags.y == 0u) {
                // High quality: the relief itself, a fraction of a screen pixel apart.
                let re = clamp(px, 0.6, 2.0);
                let h0 = relief(kind, w);
                hg = vec2<f32>(relief(kind, w + vec2<f32>(re, 0.0)) - h0,
                               relief(kind, w + vec2<f32>(0.0, re)) - h0) / re;
            } else {
                // Baked (#587); zoomed out, four taps a screen pixel apart smooth it.
                hg = relief_grad_at(w);
                if (px > 1.2) {
                    let o = px * 0.35;
                    hg = (hg + relief_grad_at(w + vec2<f32>(o, o)) + relief_grad_at(w + vec2<f32>(-o, o))
                        + relief_grad_at(w + vec2<f32>(o, -o))) * 0.25;
                }
            }
            nrm = nrm + vec3<f32>(-hg * 0.7 * detail, 0.0);
        }
        nrm = normalize(nrm);
        let l3 = normalize(vec3<f32>(ldir * 0.85, 0.5));
        let amb = 0.36;
        let kd = 1.0;
        let lit = (amb + kd * max(dot(nrm, l3), 0.0)) / (amb + kd * l3.z);
        // Cavity: the SDF's local average against its own value is positive in crevices
        // and under overhangs, negative on exposed lips.
        // (The ring's average is baked, #587.)
        let cavity = (bk.b - 0.5) * 2.0 * info.sdf_range - d;
        let ao = clamp(1.0 - cavity * 0.05, 0.6, 1.1);
        c = c * lit * ao;
        // Painted light (#459): edges turned to the sun catch a warm rim of its colour, and
        // those turned away fall toward the sky's cool colour, across the bevel only.
        let facing = dot(n, ldir);
        let edge = 1.0 - smoothstep(0.0, 3.5 + 2.0 * px, depth);
        c = c + pal.rim.rgb * edge * smoothstep(0.1, 0.8, facing) * 0.55 * (1.0 - scorch);
        c = mix(c, c * 0.7 + pal.shade.rgb * 0.12, u * smoothstep(0.0, -0.8, facing) * 0.6);
        let sh = shine(kind);
        let hv = normalize(l3 + vec3<f32>(0.0, 0.0, 1.0));
        c = c + vec3<f32>(1.0, 0.96, 0.88) * sh.x * pow(max(dot(nrm, hv), 0.0), sh.y) * 0.6
            * (1.0 - scorch);
    }
    // Depth: the bulk darkens a little towards its middle.
    c = c * mix(1.0, 0.85, smoothstep(4.0, info.sdf_range, depth));

    // Fresh craters (#513): the rim glows hot and flickers, cooling over a few seconds.
    let nh = min(i32(scars.size.z), 16);
    for (var k = 0; k < nh; k = k + 1) {
        let hk = scars.hot[k];
        let dk = distance(w, hk.xy) - hk.z;
        if (dk < 14.0 && hk.w > 0.001) {
            let surf = 1.0 - smoothstep(0.0, 7.0, depth);
            let flick = 0.7 + 0.6 * vnoise(w * 0.25 + vec2<f32>(g.time * 3.0, 0.0));
            let ring = (1.0 - smoothstep(-2.0, 12.0, dk)) * surf * flick;
            c = c + scars.color[k].rgb * ring * hk.w;
        }
    }

    // A soft outline just inside the edge, for readability at any zoom (pillar 6).
    let ol = (1.0 - smoothstep(0.4, 0.4 + 1.2 * max(px, 0.75), depth)) * pal.light.w;
    c = mix(c, pal.outline.rgb, ol * 0.6);

    // Premultiplied: terrain over shadow.
    let a = coverage + shadow * (1.0 - coverage);
    return vec4<f32>(c * coverage, a);
}
