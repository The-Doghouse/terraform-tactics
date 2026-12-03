// Background pass: sky gradient + sun (fullscreen), then parallax layers (one instanced draw,
// one quad per layer clipped to its vertical band). Group 1 = background uniform.

struct Layer {
    color: vec4<f32>, // linear rgb, a = opacity
    shape: vec4<f32>, // x: shape id, y: parallax, z: base_y, w: amplitude
    noise: vec4<f32>, // x: wavelength, y: seed, z: drift px/s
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

const SHAPE_HILLS: u32 = 0u;
const SHAPE_MOUNTAINS: u32 = 1u;
const SHAPE_SKYLINE: u32 = 2u;
const SHAPE_CANOPY: u32 = 3u;
const SHAPE_CLOUDS: u32 = 4u;

// --- Sky ---

@fragment
fn fs_sky(in: FullscreenOut) -> @location(0) vec4<f32> {
    // Slight S-curve so the horizon band is wider than a linear lerp.
    var t = smoothstep(0.0, 1.0, in.uv.y);
    if (is_flat()) {
        t = floor(t * 4.0) / 3.0; // four solid bands (#124)
    }
    var c = mix(bg.sky_top.rgb, bg.sky_bottom.rgb, t);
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
            let ang = atan2(rel.y, rel.x);
            let rays = noise1(ang * 6.0 + g.time * 0.03, 91u) * 0.7
                + noise1(ang * 15.0 - g.time * 0.05, 92u) * 0.3;
            let shafts = smoothstep(0.5, 1.0, rays) * exp(-d * 0.35) * smoothstep(1.0, 3.0, d) * 0.035;
            c = c + bg.sun_color.rgb * (halo + shafts);
        }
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

// Normalised height in [0, 1] of a silhouette at layer-space x (in wavelengths).
fn silhouette(shape: u32, x: f32, seed: u32) -> f32 {
    switch shape {
        case 1u: { // mountains: ridged fBm
            var h = 0.0;
            var amp = 0.6;
            var fx = x;
            for (var o = 0u; o < 4u; o = o + 1u) {
                let n = 1.0 - abs(noise1(fx, seed + o) * 2.0 - 1.0);
                h = h + n * n * amp;
                fx = fx * 2.03;
                amp = amp * 0.45;
            }
            return clamp(h, 0.0, 1.0);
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
        default: { // hills: smooth fBm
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
    if (u32(l.shape.x) == SHAPE_CLOUDS) { bot_l = base + amp; }
    let top = clamp((top_l - o.y) * s + g.viewport.y * 0.5 - 2.0, 0.0, g.viewport.y);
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
    if (shape == SHAPE_CLOUDS) {
        let q = vec2<f32>(lx / wl, (lp.y - base) / (wl * 0.35));
        let n = noise2(q, seed) * 0.6 + noise2(q * 2.3, seed + 1u) * 0.3
              + noise2(q * 5.1, seed + 2u) * 0.1;
        let band = 1.0 - smoothstep(0.4, 1.0, abs(lp.y - base) / amp);
        a = smoothstep(0.5, 0.68, n * band + band * 0.1);
        if (is_flat()) {
            a = smoothstep(0.585, 0.595, n * band + band * 0.1); // hard-edged (#124)
        }
        // Lit tops, shaded bellies (flat: one solid colour, #124).
        if (!is_flat()) {
            c = c * mix(1.08, 0.82, clamp((lp.y - base) / amp * 0.5 + 0.5, 0.0, 1.0));
        }
    } else {
        let surface = base - amp * silhouette(shape, lx / wl, seed);
        let depth = lp.y - surface; // layer px below the silhouette edge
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
            c = c * (1.0 + 0.12 * rim) * (1.0 - 0.18 * clamp(depth / (amp * 1.5), 0.0, 1.0));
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
        let haze = clamp(far * (0.28 + 0.3 * low), 0.0, 0.7);
        c = mix(c, sky, haze);
        if (bg.sun.z > 0.0) {
            let aspect = g.viewport.x / g.viewport.y;
            let ds = length((uv - bg.sun.xy) * vec2<f32>(aspect, 1.0));
            c = c + bg.sun_color.rgb * exp(-ds * 2.2) * 0.18 * far;
        }
    }
    a = a * l.color.a;
    return vec4<f32>(c * a, a); // premultiplied
}
