// Background pass: sky gradient + sun (fullscreen), then parallax layers (one instanced draw,
// one quad per layer clipped to its vertical band). Group 1 = background uniform.

struct Layer {
    color: vec4<f32>, // linear rgb, a = opacity
    shape: vec4<f32>, // x: shape id, y: parallax, z: base_y, w: amplitude
    noise: vec4<f32>, // x: wavelength, y: seed, z: drift px/s, w: snow on peaks (0..1)
};

struct Background {
    anchor: vec4<f32>, // xy: anchor (world px), z: layer count
    sky_top: vec4<f32>,
    sky_bottom: vec4<f32>,
    sun: vec4<f32>,       // xy: screen uv, z: radius (fraction of height)
    sun_color: vec4<f32>,
    layers: array<Layer, 8>,
};

@group(1) @binding(0) var<uniform> bg: Background;
// Per screen column and layer (#587), from `fs_columns`: x = the layer's surface (layer px),
// y = its slope, z = the screen y below which nearer opaque layers hide it.
@group(2) @binding(0) var bg_cols: texture_2d<f32>;

const SHAPE_HILLS: u32 = 0u;
const SHAPE_MOUNTAINS: u32 = 1u;
const SHAPE_SKYLINE: u32 = 2u;
const SHAPE_CANOPY: u32 = 3u;
const SHAPE_CLOUDS: u32 = 4u;
const SHAPE_FOREST: u32 = 5u;
const SHAPE_MESAS: u32 = 6u;
const SHAPE_DUNES: u32 = 7u;
const SHAPE_ICEBERGS: u32 = 8u;
const SHAPE_SPIRES: u32 = 9u;
const SHAPE_VOLCANO: u32 = 10u;
const SHAPE_RUINS: u32 = 11u;
const SHAPE_KELP: u32 = 12u;

// --- Sky ---

@fragment
fn fs_sky(in: FullscreenOut) -> @location(0) vec4<f32> {
    // Behind the opaque layers (#587): the column table's first row says where the nearer
    // layers hide everything behind the first.
    if (bg.anchor.z > 0.5 && in.pos.y > textureLoad(bg_cols, vec2<i32>(i32(in.pos.x), 0), 0).z) {
        discard;
    }
    // Slight S-curve so the horizon band is wider than a linear lerp.
    var t = smoothstep(0.0, 1.0, in.uv.y);
    if (is_flat()) {
        t = floor(t * 4.0) / 3.0; // four solid bands (#124)
    }
    var c = mix(bg.sky_top.rgb, bg.sky_bottom.rgb, t);
    // A luminous horizon (#460): the band above the land glows in the sun's colour, most
    // of all beneath the sun, as in a low-sun painting. Not in flat or vector.
    if (bg.sun.z > 0.0 && !is_flat() && !is_vector()) {
        let sc = bg.sun_color.rgb / max(max(bg.sun_color.r, bg.sun_color.g), max(bg.sun_color.b, 1e-3));
        let band = exp(-abs(in.uv.y - 0.72) * 5.0) * smoothstep(0.25, 0.65, in.uv.y);
        let under = 0.3 + 0.7 * exp(-abs(in.uv.x - bg.sun.x) * 2.2);
        c = mix(c, c * 0.6 + sc * 0.55, band * under * 0.45);
    }
    if (bg.sun.z > 0.0) {
        let aspect = g.viewport.x / g.viewport.y;
        let rel = (in.uv - bg.sun.xy) * vec2<f32>(aspect, 1.0);
        let d = length(rel) / bg.sun.z;
        let disc = 1.0 - smoothstep(0.92, 1.0, d);
        let glow = select(exp(-d * 0.9) * 0.35, 0.0, is_flat());
        c = c + bg.sun_color.rgb * (disc + glow);
        // A wide, soft halo and faint light shafts fanning out from the sun (#439), turning
        // slowly. Not in the flat or vector looks.
        if (!is_flat() && !is_vector()) {
            let halo = exp(-d * 0.2) * 0.08;
            // Shafts fade out by ~16 radii (#587: not computed past that).
            var shafts = 0.0;
            if (d < 16.0) {
                let ang = atan2(rel.y, rel.x);
                let rays = noise1(ang * 6.0 + g.time * 0.03, 91u) * 0.7
                    + noise1(ang * 15.0 - g.time * 0.05, 92u) * 0.3;
                shafts = smoothstep(0.5, 1.0, rays) * exp(-d * 0.35) * smoothstep(1.0, 3.0, d) * 0.035;
            }
            c = c + bg.sun_color.rgb * (halo + shafts);
        }
    }
    // Distant birds (#576): two small flocks crossing slowly, wings beating, darker than
    // the sky behind them. `sun.w` is how much of the flock shows.
    // The flocks fly between 10% and 36% of the way down (#587: only there).
    if (bg.sun.w > 0.0 && in.uv.y > 0.08 && in.uv.y < 0.38) {
        let unit = g.viewport.y / 1080.0;
        var ink = 0.0;
        for (var k = 0u; k < 9u; k = k + 1u) {
            let flock = k / 5u; // 0 or 1
            if (hash1(i32(k), 301u) > bg.sun.w) { continue; }
            let dir = select(-1.0, 1.0, flock == 0u);
            let speed = 0.006 + 0.003 * f32(flock);
            let lead = fract(g.time * speed + f32(flock) * 0.53) * 1.5 - 0.25;
            let rank = f32(k % 5u);
            let side = select(-1.0, 1.0, (k % 2u) == 0u);
            let fx = select(lead, 1.0 - lead, dir < 0.0) - dir * rank * 0.011;
            let fy = 0.16 + 0.12 * f32(flock) + side * rank * 0.006
                + sin(g.time * 0.25 + f32(k)) * 0.004;
            let at = vec2<f32>(fx, fy) * g.viewport;
            let size = (4.0 + 2.0 * hash1(i32(k), 302u)) * unit;
            let flap = sin(g.time * (5.0 + hash1(i32(k), 303u) * 2.0) + f32(k) * 1.3);
            let tip = vec2<f32>(size, -flap * size * 0.6);
            let p = in.pos.xy;
            let d = min(
                seg_dist(p, at, at + vec2<f32>(-tip.x, tip.y)),
                seg_dist(p, at, at + tip),
            );
            ink = max(ink, 1.0 - smoothstep(0.5 * unit, 1.3 * unit, d));
        }
        c = mix(c, mix(c, bg.sky_top.rgb * 0.25, 0.75), ink * 0.8);
    }
    // Dither against banding in the long gradient.
    c = c + (ign(in.pos.xy) - 0.5) / 255.0;
    return vec4<f32>(c, 0.0); // alpha 0: not foreground (lights skip it, #162)
}

// --- Noise (presentation only: platform variance is fine here) ---

fn hash_u(x: u32) -> u32 {
    // PCG-style integer hash.
    var h = x * 747796405u + 2891336453u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    return (h >> 22u) ^ h;
}

fn hash1(i: i32, seed: u32) -> f32 {
    return f32(hash_u(bitcast<u32>(i) ^ hash_u(seed)) & 0xFFFFu) / 65535.0;
}

fn hash2(i: vec2<i32>, seed: u32) -> f32 {
    return hash1(i.x, hash_u(bitcast<u32>(i.y) ^ seed));
}

fn noise1(x: f32, seed: u32) -> f32 {
    let i = i32(floor(x));
    let f = fract(x);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(hash1(i, seed), hash1(i + 1, seed), u);
}

fn noise2(p: vec2<f32>, seed: u32) -> f32 {
    let i = vec2<i32>(floor(p));
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash2(i, seed);
    let b = hash2(i + vec2<i32>(1, 0), seed);
    let c = hash2(i + vec2<i32>(0, 1), seed);
    let d = hash2(i + vec2<i32>(1, 1), seed);
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

// Cloud density at warped layer-space q, row v (-1 top .. 1 bottom) (#460): billowing on
// top, flatter beneath.
fn cloud_density(q: vec2<f32>, v: f32, seed: u32) -> f32 {
    let n = noise2(q, seed) * 0.5 + noise2(q * 2.1, seed + 1u) * 0.25
        + noise2(q * 4.3, seed + 2u) * 0.15 + noise2(q * 9.1, seed + 3u) * 0.1;
    let shape = select(abs(v) * 0.9, v * 1.8, v > 0.0);
    return n * 1.1 - shape * 0.55 + 0.05;
}

// Distance from p to the segment a-b.
fn seg_dist(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let ab = b - a;
    let t = clamp(dot(p - a, ab) / max(dot(ab, ab), 1e-6), 0.0, 1.0);
    return length(p - a - ab * t);
}

// Mountain ranges in [0, 1] (#576): peaks at random heights joined by straight flanks,
// so crests are sharp and passes V-shaped (smooth noise leaves rounded, hanging valleys),
// with ridged detail breaking up the flanks.
fn ridged1(x: f32, seed: u32) -> f32 {
    let px = x * 1.7;
    let i = i32(floor(px));
    let f = fract(px);
    let a = 0.15 + 0.85 * hash1(i, seed);
    let b = 0.15 + 0.85 * hash1(i + 1, seed);
    // Concave flanks: steep near the peak, easing into the pass.
    let t = select(1.0 - (1.0 - f) * (1.0 - f), f * f, a > b);
    var h = mix(a, b, select(f, t, true)) * 0.8;
    var amp = 0.22;
    var fx = x * 4.1;
    for (var o = 1u; o < 4u; o = o + 1u) {
        let n = 1.0 - abs(noise1(fx, seed + o) * 2.0 - 1.0);
        h = h + (n - 0.5) * amp;
        fx = fx * 2.03;
        amp = amp * 0.5;
    }
    return clamp(h + 0.1, 0.0, 1.0);
}

// Smooth 1D fBm in [0, 1]: rolling hills.
fn rolling(x: f32, seed: u32) -> f32 {
    var h = 0.0;
    var amp = 0.6;
    var fx = x;
    for (var o = 0u; o < 3u; o = o + 1u) {
        h = h + noise1(fx, seed + o) * amp;
        fx = fx * 2.1;
        amp = amp * 0.4;
    }
    return clamp((h - 0.1) / 0.75, 0.0, 1.0);
}

// Where the volcano cone of the cell holding x (in wavelengths) peaks, in wavelengths.
fn volcano_peak(x: f32) -> f32 {
    return (floor(x * 0.3) + 0.5) / 0.3;
}

// Ridged 2D noise in [0, 1]: sharp crests, for gullies on mountain faces.
fn ridged2(p: vec2<f32>, seed: u32) -> f32 {
    let a = 1.0 - abs(noise2(p, seed) * 2.0 - 1.0);
    let b = 1.0 - abs(noise2(p * 2.2, seed + 1u) * 2.0 - 1.0);
    return a * 0.65 + b * 0.35;
}

// Normalised height in [0, 1] of a silhouette at layer-space x (in wavelengths).
fn silhouette(shape: u32, x: f32, seed: u32) -> f32 {
    switch shape {
        case 1u: { // mountains: ridged fBm
            return ridged1(x, seed);
        }
        case 2u: { // skyline: one building per wavelength, with occasional gaps and spires
            let cell = i32(floor(x));
            let r = hash1(cell, seed);
            var h = 0.2 + 0.8 * r * r;
            if (hash1(cell, seed + 7u) < 0.12) { h = 0.08; }
            let fx = fract(x);
            if (r > 0.85 && abs(fx - 0.5) < 0.06) { h = min(h + 0.25, 1.0); }
            return h;
        }
        case 3u: { // canopy: rolling base + round crowns
            let base = noise1(x * 0.35, seed) * 0.55 + 0.2;
            let crown_x = x * 3.0;
            let cell = i32(floor(crown_x));
            let fx = fract(crown_x) * 2.0 - 1.0;
            let crown = sqrt(max(1.0 - fx * fx, 0.0)) * (0.12 + 0.14 * hash1(cell, seed + 3u));
            return clamp(base + crown, 0.0, 1.0);
        }
        case 5u: { // forest: hills under a tree line of conifers, with clearings
            let ground = rolling(x * 0.6, seed) * 0.55;
            let tx = x * 14.0;
            let cell = i32(floor(tx));
            let fx = fract(tx) * 2.0 - 1.0;
            var tree = 0.0;
            if (noise1(x * 0.8, seed + 6u) > 0.32) {
                let th = 0.2 + 0.22 * hash1(cell, seed + 5u);
                // A pine: a narrow triangle with two tiers of boughs.
                let tier = 1.0 - 0.18 * step(0.5, fract((1.0 - abs(fx)) * 1.6));
                tree = th * max(1.0 - abs(fx) * 1.1, 0.0) * tier;
            }
            return clamp(ground + tree, 0.0, 1.0);
        }
        case 6u: { // mesas: flat tops, steep walls, a lower ledge, scree at the foot
            let n = noise1(x * 0.7, seed);
            let top = smoothstep(0.5, 0.55, n) * (0.74 + 0.04 * noise1(x * 3.0, seed + 1u));
            let ledge = smoothstep(0.38, 0.42, n) * 0.32;
            let scree = noise1(x * 2.0, seed + 3u) * 0.06 + noise1(x * 11.0, seed + 2u) * 0.03;
            return clamp(0.1 + max(top, ledge) + scree, 0.0, 1.0);
        }
        case 7u: { // dunes: long windward slopes up to a crest, then a steep slip face
            let w = x + noise1(x * 0.4, seed) * 0.6;
            let f = fract(w);
            let r = hash1(i32(floor(w)), seed + 1u);
            let rise = pow(f / 0.78, 1.4);
            let fall = (1.0 - f) / 0.22;
            let prof = select(fall * fall * (3.0 - 2.0 * fall), rise, f < 0.78);
            return clamp(0.1 + prof * (0.3 + 0.5 * r), 0.0, 1.0);
        }
        case 8u: { // icebergs: angular, faceted bergs out of a flat sea
            let tx = x * 1.2;
            let cell = i32(floor(tx));
            let fx = fract(tx);
            var h = 0.04;
            if (hash1(cell, seed) < 0.65) {
                let c = 0.3 + 0.4 * hash1(cell, seed + 1u);
                let w = 0.14 + 0.14 * hash1(cell, seed + 2u);
                let hb = 0.3 + 0.65 * hash1(cell, seed + 3u);
                let d = (fx - c) / w;
                // Facets: a slope that changes every quarter, tilted per berg.
                let tilt = (hash1(cell, seed + 4u) - 0.5) * 0.5;
                let k = floor(abs(d) * 4.0) / 4.0;
                let facet = 1.0 - k * 0.3 - abs(d) * 0.18 + d * tilt;
                let wall = 1.0 - smoothstep(0.86, 1.0, abs(d));
                h = max(h, hb * facet * wall);
            }
            return clamp(h, 0.0, 1.0);
        }
        case 9u: { // spires: thin needles of varied height over low ground
            let ground = 0.08 + noise1(x * 1.5, seed) * 0.12;
            let tx = x * 3.5;
            let cell = i32(floor(tx));
            let fx = fract(tx);
            var sp = 0.0;
            if (hash1(cell, seed + 1u) > 0.35) {
                let c = 0.5 + (hash1(cell, seed + 2u) - 0.5) * 0.3;
                let hh = 0.35 + 0.65 * hash1(cell, seed + 3u);
                let w = 0.16 + 0.14 * hash1(cell, seed + 4u);
                let d = abs(fx - c) / w;
                // Flared at the foot, needle at the tip.
                sp = hh * pow(max(1.0 - d, 0.0), 0.55) * (1.0 - 0.25 * d);
            }
            return clamp(max(ground, sp), 0.0, 1.0);
        }
        case 10u: { // volcano: a ridged range and a lone cone with a crater
            let m = ridged1(x, seed) * 0.5;
            let d = abs(x - volcano_peak(x)) * 0.3 * 2.0; // 0 at the peak, 1 at the cell edge
            var cone = max(1.0 - d * 1.8, 0.0) * 0.95;
            cone = cone - max(0.05 - d, 0.0) * 2.4; // the crater's notch
            return clamp(max(m, cone), 0.0, 1.0);
        }
        case 11u: { // ruins: broken towers, gaps of rubble
            let cell = i32(floor(x));
            let r = hash1(cell, seed);
            let fx = fract(x);
            var h = 0.12 + 0.6 * r * r;
            let broken = floor(noise1(x * 9.0, seed + 4u) * 4.0) / 4.0;
            h = h * (1.0 - 0.35 * broken);
            if (fx > 0.78) { h = h * 0.55; }
            if (hash1(cell, seed + 7u) < 0.3) { h = 0.05 + 0.06 * noise1(x * 6.0, seed + 5u); }
            return clamp(h, 0.0, 1.0);
        }
        case 12u: { // kelp: the sea bed (the strands are drawn in fs_layer)
            return rolling(x * 0.8, seed) * 0.25;
        }
        default: { // hills: smooth fBm
            return rolling(x, seed);
        }
    }
}

// --- Layers ---

struct LayerOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) layer: u32,
};

// Screen px per layer px. Screen-locked layers (p = 0) are authored for the virtual 1080p
// screen (§10.2) so they look the same at any resolution; world-locked ones (p = 1) use zoom.
fn layer_scale(l: Layer) -> f32 {
    return mix(g.viewport.y / 1080.0, g.cam.z, l.shape.y);
}

// Layer-space origin: what layer-space point sits at the screen centre.
fn layer_origin(l: Layer) -> vec2<f32> {
    let p = l.shape.y;
    return vec2<f32>(g.cam.x * p, bg.anchor.y + (g.cam.y - bg.anchor.y) * p);
}

// Layer `l`'s surface at screen x `sx` (layer px), and with `slope`, its slope (#587).
fn layer_surface(l: Layer, sx: f32, with_slope: bool) -> vec2<f32> {
    let s = layer_scale(l);
    let o = layer_origin(l);
    let wl = l.noise.x;
    let seed = u32(l.noise.y);
    let lx = ((sx - g.viewport.x * 0.5) / s + o.x + l.noise.z * g.time) / wl;
    let shape = u32(l.shape.x);
    let surf = bg.anchor.y + l.shape.z - l.shape.w * silhouette(shape, lx, seed);
    var slope = 0.0;
    if (with_slope) {
        // Mountains light their faces by the flank's slope, not the crest's jags (#652):
        // a fine slope there flips column to column and streaks the face.
        let dx = select(0.02, 0.12, shape == SHAPE_MOUNTAINS);
        slope = (silhouette(shape, lx + dx, seed) - silhouette(shape, lx - dx, seed)) / (2.0 * dx);
    }
    return vec2<f32>(surf, slope);
}

// The crest smoothed over a fifth of a wavelength (#652), layer px: what a mountain's face
// is shaded down from, so the crest's small jags don't run down it as vertical streaks.
fn broad_surface(l: Layer, sx: f32) -> f32 {
    let s = layer_scale(l);
    let o = layer_origin(l);
    let wl = l.noise.x;
    let seed = u32(l.noise.y);
    let lx = ((sx - g.viewport.x * 0.5) / s + o.x + l.noise.z * g.time) / wl;
    let shape = u32(l.shape.x);
    var h = 0.0;
    for (var k = -2; k <= 2; k = k + 1) {
        h = h + silhouette(shape, lx + f32(k) * 0.05, seed) * (3.0 - abs(f32(k)));
    }
    return bg.anchor.y + l.shape.z - l.shape.w * h / 9.0;
}

// Whether layer `l` hides what's behind it below its surface, down to the screen's bottom.
fn occluder(l: Layer) -> bool {
    let shape = u32(l.shape.x);
    if (shape == SHAPE_CLOUDS || shape == SHAPE_KELP || l.color.a < 0.999) { return false; }
    let bottom = (bg.anchor.y + l.shape.z + l.shape.w * 64.0 - layer_origin(l).y) * layer_scale(l)
        + g.viewport.y * 0.5;
    return bottom >= g.viewport.y;
}

// The column table (#587): one texel per screen column (x) and layer (y). Each layer's
// silhouette depends only on x, so it's evaluated once per column, not per pixel, and the
// nearer layers' surfaces say where a layer can't be seen.
@fragment
fn fs_columns(in: FullscreenOut) -> @location(0) vec4<f32> {
    let i = u32(in.pos.y);
    let n = min(u32(bg.anchor.z), 8u);
    if (i >= n) { return vec4<f32>(0.0, 0.0, 1e9, 0.0); }
    let l = bg.layers[i];
    var sv = vec2<f32>(0.0);
    var broad = 0.0;
    if (u32(l.shape.x) != SHAPE_CLOUDS) {
        sv = layer_surface(l, in.pos.x, true);
        broad = sv.x;
        if (u32(l.shape.x) == SHAPE_MOUNTAINS) {
            broad = broad_surface(l, in.pos.x);
        }
    }
    var occ = 1e9;
    for (var j = i + 1u; j < n; j = j + 1u) {
        let lj = bg.layers[j];
        if (occluder(lj)) {
            let y = (layer_surface(lj, in.pos.x, false).x - layer_origin(lj).y) * layer_scale(lj)
                + g.viewport.y * 0.5;
            occ = min(occ, y + 1.5);
        }
    }
    return vec4<f32>(sv.x, sv.y, occ, broad);
}

@vertex
fn vs_layer(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> LayerOut {
    let l = bg.layers[i];
    let s = layer_scale(l);
    let o = layer_origin(l);
    let base = bg.anchor.y + l.shape.z;
    let amp = l.shape.w;
    // Vertical band in layer space -> screen px.
    let top_l = base - amp;
    var bot_l = base + amp * 64.0; // solid silhouettes extend to the screen bottom
    var top_l2 = top_l;
    let kind = u32(l.shape.x);
    if (kind == SHAPE_CLOUDS) { bot_l = base + amp; }
    if (kind == SHAPE_VOLCANO) { top_l2 = base - amp * 4.0; } // the plume
    if (kind == SHAPE_KELP) { top_l2 = base - amp * 1.6; } // strands overtop the band
    let top = clamp((top_l2 - o.y) * s + g.viewport.y * 0.5 - 2.0, 0.0, g.viewport.y);
    let bot = clamp((bot_l - o.y) * s + g.viewport.y * 0.5, 0.0, g.viewport.y);
    // Two triangles: (0,1,2) (2,1,3) over corners x∈{0,1}, y∈{top,bot}.
    let corner = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    )[v];
    let sy = mix(top, bot, corner.y);
    var out: LayerOut;
    out.pos = vec4<f32>(corner.x * 2.0 - 1.0, 1.0 - 2.0 * sy / g.viewport.y, 0.0, 1.0);
    out.layer = i;
    return out;
}

@fragment
fn fs_layer(in: LayerOut) -> @location(0) vec4<f32> {
    let col = textureLoad(bg_cols, vec2<i32>(i32(in.pos.x), i32(in.layer)), 0);
    // Hidden behind nearer layers (#587).
    if (in.pos.y > col.z) { discard; }
    let l = bg.layers[in.layer];
    let s = layer_scale(l);
    let o = layer_origin(l);
    let lp = (in.pos.xy - g.viewport * 0.5) / s + o;
    let shape = u32(l.shape.x);
    let base = bg.anchor.y + l.shape.z;
    let amp = l.shape.w;
    let wl = l.noise.x;
    let seed = u32(l.noise.y);
    let lx = lp.x + l.noise.z * g.time;
    var a: f32;
    var c = l.color.rgb;
    // Toward the sun, in layer space: the side clouds and slopes are lit from (#460).
    let sun_side = select(-1.0, 1.0, bg.sun.x >= 0.5);
    let sun_tint = bg.sun_color.rgb / max(max(bg.sun_color.r, bg.sun_color.g), max(bg.sun_color.b, 1e-3));
    if (shape == SHAPE_CLOUDS) {
        // Cumulus (#460): domain-warped fBm with flat-ish bellies and billowing tops, lit
        // where the density toward the sun thins, shaded in the belly with the sky's colour.
        let q = vec2<f32>(lx / wl, (lp.y - base) / (wl * 0.35));
        let v = (lp.y - base) / amp; // -1 top .. 1 bottom
        let warp = vec2<f32>(noise2(q * 0.7, seed + 9u), noise2(q * 0.7 + 3.1, seed + 10u)) - 0.5;
        let qw = q + warp * 0.6;
        let dens = cloud_density(qw, v, seed);
        let toward = vec2<f32>(sun_side * 0.12, -0.1);
        let dens_t = cloud_density(qw + toward, v - 0.15, seed);
        a = smoothstep(0.42, 0.6, dens);
        if (is_flat()) {
            a = smoothstep(0.505, 0.515, dens); // hard-edged (#124)
        }
        if (!is_flat()) {
            let lit = clamp(0.5 + (dens - dens_t) * 4.0, 0.0, 1.0);
            let belly = smoothstep(-0.2, 0.8, v);
            let bright = mix(c * 1.05, mix(vec3<f32>(1.0), sun_tint, 0.35) * max(c.r, max(c.g, c.b)) * 1.12, lit);
            let shadowed = mix(c * 0.72, bg.sky_top.rgb * 0.9, 0.35);
            c = mix(bright, shadowed, clamp(belly * 0.7 + (1.0 - lit) * 0.35, 0.0, 1.0));
            // Thin edges glow with the light behind them.
            c = c + sun_tint * (1.0 - smoothstep(0.42, 0.52, dens)) * 0.12;
        }
    } else {
        let surface = col.x;
        var depth = lp.y - surface; // layer px below the silhouette edge
        if (shape == SHAPE_KELP) {
            // Kelp (#576): strands rooted in the sea bed, swaying, thinner at the tips.
            let cell0 = i32(floor(lx / wl * 3.0));
            for (var k = -1; k <= 1; k = k + 1) {
                let cell = cell0 + k;
                if (hash1(cell, seed + 7u) < 0.3) { continue; }
                let root = (f32(cell) + 0.2 + 0.6 * hash1(cell, seed + 8u)) / 3.0 * wl;
                let tall = amp * (0.6 + 0.9 * hash1(cell, seed + 9u));
                let up = base - lp.y;
                if (up < 0.0 || up > tall) { continue; }
                let t = up / tall;
                let sway = (sin(g.time * 0.7 + f32(cell) * 1.7 - up * 0.015) * 0.06
                    + sin(g.time * 1.3 + f32(cell)) * 0.015) * wl * t;
                // Blades along the stalk: wider every so often, tapering to the tip.
                let blade = 0.5 + 0.5 * sin(up * 0.09 + f32(cell));
                let width = wl * (0.012 + 0.03 * blade * blade) * (1.0 - t * 0.55);
                depth = max(depth, width - abs(lx - root - sway));
            }
        }
        // One-screen-pixel antialiased edge.
        a = clamp(depth * s + 0.5, 0.0, 1.0);
        // Faint lit rim, then gentle darkening with depth.
        let rim = 1.0 - smoothstep(0.0, 3.0 / s + 1.0, depth);
        if (is_vector()) {
            // A clean 1-px stroke along the silhouette, over a smooth gradient (#123).
            let line = stroke(depth * s, 0.5);
            c = mix(c * (1.0 - 0.18 * clamp(depth / (amp * 1.5), 0.0, 1.0)), c * 0.6, line);
            a = max(a, line);
        } else if (!is_flat()) {
            // Below the smoothed crest (#652): faces are shaded from it, not the jagged
            // edge, whose every jag would otherwise run down the face as a streak.
            let bdepth = max(lp.y - col.w, 0.0);
            c = c * (1.0 + 0.12 * rim) * (1.0 - 0.18 * clamp(bdepth / (amp * 1.5), 0.0, 1.0));
            // Painted light on the slopes (#460): the silhouette's own slope, and on
            // mountains gullies running down from the crest, lit on the sun's side.
            let slope = col.y;
            var facing = clamp(slope * sun_side * 0.5, -1.0, 1.0) * (1.0 - smoothstep(0.0, amp * 0.8, depth));
            if (shape == SHAPE_MOUNTAINS) {
                // Gullies: ridged noise stretched down the face, a little sheared so they
                // run diagonally down the flanks rather than straight down the screen.
                let along = bdepth / max(amp, 1.0);
                let gq = vec2<f32>(lx / wl * 3.2 + along * (slope * 0.6 + 0.5), along * 2.4);
                let gl = ridged2(gq, seed + 40u);
                let gr = ridged2(gq + vec2<f32>(0.04, 0.0), seed + 40u);
                facing = clamp(clamp(slope * sun_side * 0.5, -1.0, 1.0) * 0.6
                    + (gr - gl) * sun_side * 1.6, -1.0, 1.0)
                    * (1.0 - smoothstep(amp * 0.3, amp * 1.1, bdepth));
                // Snow on the peaks, holding to the lit faces and gullies.
                let snow = l.noise.w;
                if (snow > 0.0) {
                    let line = amp * (0.15 + 0.3 * snow) * (0.6 + 0.8 * gl);
                    let s_amt = (1.0 - smoothstep(line * 0.6, line, bdepth)) * snow;
                    let white = mix(vec3<f32>(0.85, 0.88, 0.95), sun_tint, 0.25);
                    c = mix(c, white * max(c.r, max(c.g, c.b)) * 1.6, s_amt * (0.6 + 0.4 * clamp(facing + 0.5, 0.0, 1.0)));
                }
            }
            if (shape == SHAPE_CANOPY) {
                // Round crowns: lit on the sun side of each.
                let cx = fract(lx / wl * 3.0) * 2.0 - 1.0;
                facing = clamp(facing + cx * sun_side * 0.6, -1.0, 1.0) * (1.0 - smoothstep(0.0, amp * 0.5, depth));
            }
            let lit_c = mix(c, c * 0.8 + sun_tint * max(c.r, max(c.g, c.b)) * 0.45, clamp(facing, 0.0, 1.0));
            c = mix(lit_c, c * 0.62 + bg.sky_top.rgb * 0.08, clamp(-facing, 0.0, 1.0) * 0.85);
            // Broad brush texture, so far planes aren't flat cut-outs.
            let br = noise2(vec2<f32>(lx / wl * 4.0, bdepth / max(amp, 1.0) * 3.0), seed + 50u);
            c = c * (0.95 + 0.1 * br);
        }
    }
    // Aerial perspective (#439): the further a layer (the less it moves with the camera),
    // the more it fades into the sky's colour behind it, most of all low down where the air
    // is thickest, and the warmer it glows on the sun's side. Not in flat or vector.
    if (!is_flat() && !is_vector()) {
        let far = 1.0 - clamp(l.shape.y, 0.0, 1.0);
        let uv = in.pos.xy / g.viewport;
        let sky = mix(bg.sky_top.rgb, bg.sky_bottom.rgb, smoothstep(0.0, 1.0, uv.y));
        let low = smoothstep(0.35, 1.0, uv.y);
        let haze = clamp(far * (0.2 + 0.25 * low), 0.0, 0.6);
        c = mix(c, sky, haze);
        if (bg.sun.z > 0.0) {
            let aspect = g.viewport.x / g.viewport.y;
            let ds = length((uv - bg.sun.xy) * vec2<f32>(aspect, 1.0));
            c = c + bg.sun_color.rgb * exp(-ds * 2.2) * 0.18 * far;
        }
    }
    if (shape == SHAPE_VOLCANO) {
        // A plume (#576) rising from the crater, billowing, widening and drifting over.
        let peak_x = volcano_peak(lx / wl) * wl;
        let peak_y = base - amp * 0.95;
        let up = peak_y - lp.y;
        if (up > -amp * 0.05 && a < 1.0) {
            let t = clamp(up / (amp * 3.0), 0.0, 1.0);
            let off = lx - peak_x - up * up / (amp * 6.0) - sin(up * 0.01 - g.time * 0.2) * amp * 0.06;
            let w = amp * (0.12 + 0.9 * t);
            let q = vec2<f32>(off / max(w, 1.0), (up - g.time * 12.0) / (amp * 0.3));
            let n = noise2(q * vec2<f32>(1.2, 1.0), seed + 60u) * 0.6
                + noise2(q * 2.7, seed + 61u) * 0.4;
            let body = 1.0 - smoothstep(0.3, 1.0, abs(off) / max(w, 1.0));
            var smoke = smoothstep(0.2, 0.5, n * body) * (1.0 - t * t) * smoothstep(-amp * 0.05, amp * 0.1, up);
            if (is_flat()) { smoke = step(0.3, smoke) * 0.8; }
            let glow = exp(-max(up, 0.0) / (amp * 0.2)) * 0.7; // lit from the crater
            // Ash: grey-brown, shaded in its folds, glowing at its foot.
            let ash = mix(vec3<f32>(0.09, 0.07, 0.07), l.color.rgb * 0.9, 0.5) * (0.7 + 0.6 * n);
            let col = mix(ash, vec3<f32>(1.0, 0.35, 0.08) * 0.8, glow);
            c = mix(col, c, a);
            a = max(a, smoke * 0.85);
        }
    }
    a = a * l.color.a;
    return vec4<f32>(c * a, a); // premultiplied
}
