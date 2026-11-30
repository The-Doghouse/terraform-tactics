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
    // yzw = mono tint (linear). Passes branch on it; only classic is drawn so far (#121).
    style: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;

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
