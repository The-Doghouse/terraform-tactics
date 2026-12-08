// Shared by every pass. Bind group 0 = frame globals.

struct Globals {
    view_proj: mat4x4<f32>,
    viewport: vec2<f32>,
    time: f32,
    exposure: f32,
    sky_top: vec4<f32>,
    sky_bottom: vec4<f32>,
    // xy: camera centre (world px), z: zoom (screen px per world px)
    cam: vec4<f32>,
    // x: 1 = output needs manual sRGB encoding (non-sRGB swapchain format)
    flags: vec4<u32>,
    // x: bloom intensity, y: bloom threshold, z: bloom knee, w: aberration (screen px)
    post: vec4<f32>,
    // Graphics style (§10.5): x = index (0 classic, 1 pixel8, 2 vector, 3 flat, 4 mono),
    // yzw = mono tint (linear). Passes branch on it.
    style: vec4<f32>,
    // Screen effects (#590): x = roll (radians), y = zoom-blur strength, zw = its centre (UV).
    fx: vec4<f32>,
    // Heat shimmer (#550): xy = centre (UV), z = radius (in UV height), w = strength.
    heat: array<vec4<f32>, 8>,
    // The 8-bit style's 32-colour palette, sRGB (#122).
    pixel8: array<vec4<f32>, 32>,
};

@group(0) @binding(0) var<uniform> g: Globals;

const STYLE_PIXEL8: f32 = 1.0;
const STYLE_VECTOR: f32 = 2.0;

fn is_pixel8() -> bool {
    return abs(g.style.x - STYLE_PIXEL8) < 0.5;
}

// Screen px per 8-bit pixel: about 320 virtual rows, a whole number (`pixel8::block_px`).
fn pixel8_block() -> f32 {
    return max(round(g.viewport.y / 320.0), 1.0);
}

// The 8-bit pixel (cell) a screen position falls in.
fn pixel8_cell(screen: vec2<f32>) -> vec2<f32> {
    return floor(screen / pixel8_block());
}

// 4×4 ordered (Bayer) threshold for a cell, in [0, 1).
fn bayer4(cell: vec2<f32>) -> f32 {
    let m = array<f32, 16>(0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0,
                           3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0);
    let x = u32(cell.x) & 3u;
    let y = u32(cell.y) & 3u;
    return (m[y * 4u + x] + 0.5) / 16.0;
}

// Quantize an sRGB colour to the nearest palette entry after an ordered-dither offset.
fn pixel8_quantize(srgb: vec3<f32>, cell: vec2<f32>) -> vec3<f32> {
    let c = srgb + vec3<f32>((bayer4(cell) - 0.5) * 0.1);
    var best = g.pixel8[0].rgb;
    var best_d = 1e9;
    for (var i = 0u; i < 32u; i = i + 1u) {
        let d = c - g.pixel8[i].rgb;
        let e = dot(d * d, vec3<f32>(2.0, 4.0, 3.0));
        if (e < best_d) {
            best_d = e;
            best = g.pixel8[i].rgb;
        }
    }
    return best;
}
const STYLE_FLAT: f32 = 3.0;

fn is_vector() -> bool {
    return abs(g.style.x - STYLE_VECTOR) < 0.5;
}

// Vector strokes (#123): coverage of a line centred on a signed-distance edge, `half_px`
// screen px each side, anti-aliased over about one screen px. `d_screen` is the signed
// distance in screen px, so the stroke keeps its width at any zoom.
fn stroke(d_screen: f32, half_px: f32) -> f32 {
    return 1.0 - smoothstep(half_px - 0.5, half_px + 0.5, abs(d_screen));
}
const STYLE_MONO: f32 = 4.0;

fn is_flat() -> bool {
    return abs(g.style.x - STYLE_FLAT) < 0.5;
}

fn is_mono() -> bool {
    return abs(g.style.x - STYLE_MONO) < 0.5;
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Mono (#125): any linear colour to one hue, the tint, at exactly its luminance after a
// contrast curve. The tint scaled to that luminance where it fits; past the tint's own
// brightest, the rest is made up with white, so highlights stay highlights (a hue mixed with
// white keeps its hue). `contrast` > 1 raises contrast around mid-grey in perceptual space,
// so a low-contrast scene still reads (§10.5: contrast kept high); the HUD's authored colours
// use 1, so its team brightness steps keep their spacing.
fn mono_map(c: vec3<f32>, contrast: f32) -> vec3<f32> {
    let tint = max(g.style.yzw, vec3<f32>(1e-4));
    var l = clamp(luma(c), 0.0, 1.0);
    let p = clamp((pow(l, 1.0 / 2.2) - 0.5) * contrast + 0.5, 0.0, 1.0);
    l = pow(p, 2.2);
    // Scale the whole tint, never past its brightest pure form: clamping channels one by
    // one would shift the hue as soon as one saturated.
    let top = max(tint.r, max(tint.g, tint.b));
    let base = tint * min(l / max(luma(tint), 1e-4), 1.0 / top);
    let lb = luma(base);
    let t = clamp((l - lb) / max(1.0 - lb, 1e-4), 0.0, 1.0);
    return base + (vec3<f32>(1.0) - base) * t;
}

struct FullscreenOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>, // (0,0) top-left
};

// One oversized triangle covering the screen: no vertex buffer, no seam.
@vertex
fn vs_fullscreen(@builtin(vertex_index) i: u32) -> FullscreenOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: FullscreenOut;
    o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2<f32>(p.x, 1.0 - p.y);
    return o;
}

// Interleaved gradient noise (Jimenez): cheap, stable per-pixel dither.
fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

// Screen pixel -> world pixel.
fn screen_to_world(p: vec2<f32>) -> vec2<f32> {
    return (p - g.viewport * 0.5) / g.cam.z + g.cam.xy;
}
