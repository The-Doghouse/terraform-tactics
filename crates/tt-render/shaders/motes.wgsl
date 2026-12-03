// Weather motes (#440): one fullscreen pass per depth. Each layer is a grid of cells in
// screen space, scrolled by the wind (motes.rs integrates it) and parallaxed with the camera;
// a cell holds at most one mote, placed and shaped by a hash of the cell. Group 1 = motes.

struct Motes {
    params: vec4<f32>,            // x: kind, y: presence, z: wind
    layers: array<vec4<f32>, 3>,  // xy: scroll (px), zw: velocity (px/s)
    pad: vec4<f32>,
};

@group(1) @binding(0) var<uniform> motes: Motes;

const KIND_LEAVES: i32 = 1;
const KIND_SNOW: i32 = 2;
const KIND_RAIN: i32 = 3;
const KIND_SAND: i32 = 4;
const KIND_EMBERS: i32 = 5;
const KIND_DUST: i32 = 6;
const KIND_SPORES: i32 = 7;
const KIND_BUBBLES: i32 = 8;

fn mhash(p: vec2<f32>) -> vec4<f32> {
    var q = fract(vec4<f32>(p.xyxy) * vec4<f32>(0.1031, 0.1030, 0.0973, 0.1099));
    q = q + dot(q, q.wzxy + 33.33);
    return fract((q.xxyz + q.yzzw) * q.zywx);
}

// Distance from `p` to the segment centred on the origin along `dir` with half length `h`.
fn seg(p: vec2<f32>, dir: vec2<f32>, h: f32) -> f32 {
    let t = clamp(dot(p, dir), -h, h);
    return length(p - dir * t);
}

// One layer's contribution at screen position `px`: premultiplied colour and alpha.
fn layer(px: vec2<f32>, l: i32) -> vec4<f32> {
    let kind = i32(motes.params.x + 0.5);
    let presence = motes.params.y;
    if (kind == 0 || presence <= 0.001) { return vec4<f32>(0.0); }
    let k = g.viewport.y / 1080.0;
    let cell = array<f32, 3>(70.0, 100.0, 170.0)[l] * k;
    let size = array<f32, 3>(0.55, 0.8, 1.3)[l] * k;
    let par = array<f32, 3>(0.15, 0.3, 0.6)[l];
    let lv = motes.layers[l];
    let lp = px + g.cam.xy * g.cam.z * par - lv.xy;
    let id = floor(lp / cell);
    let h = mhash(id + f32(l) * 17.0);
    // Fewer in front: it's there for depth, not to cover the play.
    let density = presence * select(1.0, 0.25, l == 2);
    if (h.x > density) { return vec4<f32>(0.0); }
    let centre = (id + 0.25 + 0.5 * h.yz) * cell;
    var p = lp - centre;
    let vel = lv.zw;
    let speed = length(vel);
    let dir = select(vec2<f32>(0.0, 1.0), vel / speed, speed > 1e-3);
    let t = g.time;
    var col = vec3<f32>(1.0);
    var a = 0.0;
    switch kind {
        case 1: { // leaves: tumbling ellipses, fluttering sideways
            p = p + vec2<f32>(sin(t * 2.3 + h.w * 30.0), cos(t * 1.7 + h.y * 20.0) * 0.5) * 6.0 * size;
            let ang = t * (1.5 + 2.0 * h.w) + h.z * 6.28;
            let r = vec2<f32>(cos(ang) * p.x + sin(ang) * p.y, -sin(ang) * p.x + cos(ang) * p.y);
            let e = length(r / vec2<f32>(4.5 * size, 1.8 * size * (0.4 + 0.6 * abs(cos(ang * 0.7)))));
            a = 1.0 - smoothstep(0.7, 1.0, e);
            col = mix(vec3<f32>(0.25, 0.42, 0.08), vec3<f32>(0.75, 0.42, 0.08), h.w);
        }
        case 2: { // snow: soft flakes, drawn out into streaks in a strong wind
            let r = (1.4 + 1.4 * h.w) * size;
            let streak = clamp(speed * 0.02 - 1.5, 0.0, 14.0) * size;
            let d = seg(p + vec2<f32>(sin(t * 1.3 + h.y * 9.0) * 3.0 * size, 0.0), dir, streak);
            a = 1.0 - smoothstep(r * 0.35, r, d);
            col = vec3<f32>(0.95, 0.97, 1.0);
        }
        case 3: { // rain: thin streaks along the fall
            let d = seg(p, dir, (8.0 + 6.0 * h.w) * size);
            a = (1.0 - smoothstep(0.35 * size, 0.9 * size, d)) * 0.55;
            col = vec3<f32>(0.7, 0.76, 0.86);
        }
        case 4: { // sand: short streaks along the wind
            let d = seg(p, dir, (3.0 + 5.0 * h.w) * size);
            a = (1.0 - smoothstep(0.4 * size, 1.0 * size, d)) * 0.7;
            col = vec3<f32>(0.78, 0.64, 0.42);
        }
        case 5: { // embers: glowing, flickering, rising with a wobble
            p.x = p.x + sin(t * 3.0 + h.w * 20.0) * 4.0 * size;
            let d = length(p);
            let flick = 0.6 + 0.4 * sin(t * (7.0 + 5.0 * h.y) + h.z * 30.0);
            a = (1.0 - smoothstep(0.4 * size, 1.6 * size, d)) * flick;
            col = vec3<f32>(2.4, 0.9, 0.25);
        }
        case 6: { // dust and grit
            let d = length(p);
            a = (1.0 - smoothstep(0.3 * size, 1.1 * size, d)) * 0.6;
            col = vec3<f32>(0.6, 0.58, 0.54);
        }
        case 7: { // spores: soft glows, drifting in slow loops
            p = p + vec2<f32>(sin(t * 0.9 + h.w * 12.0), cos(t * 0.7 + h.y * 12.0)) * 8.0 * size;
            let d = length(p);
            a = exp(-d * d / (6.0 * size * size)) * 0.8;
            col = mix(vec3<f32>(0.4, 1.4, 1.2), vec3<f32>(1.2, 0.5, 1.4), h.w);
        }
        case 8: { // bubbles: thin rings with a highlight, wobbling up
            p.x = p.x + sin(t * 2.0 + h.w * 15.0) * 3.0 * size;
            let r = (2.0 + 2.5 * h.w) * size;
            let ring = 1.0 - smoothstep(0.35 * size, 0.9 * size, abs(length(p) - r));
            let glint = 1.0 - smoothstep(0.2 * size, 0.8 * size, length(p + vec2<f32>(r * 0.4, r * 0.45)));
            a = max(ring * 0.6, glint);
            col = vec3<f32>(0.75, 0.92, 1.0);
        }
        default: {}
    }
    if (a <= 0.001) { return vec4<f32>(0.0); }
    // Behind the terrain the air between thins them into the sky (#439's haze).
    let uv = px / g.viewport;
    let sky = mix(g.sky_top.rgb, g.sky_bottom.rgb, smoothstep(0.0, 1.0, uv.y));
    let haze = array<f32, 3>(0.55, 0.3, 0.0)[l];
    col = mix(col, sky, haze);
    let fade = array<f32, 3>(0.45, 0.6, 0.35)[l];
    let alpha = a * fade * min(presence * 2.0, 1.0);
    return vec4<f32>(col * alpha, alpha);
}

fn over(dst: vec4<f32>, src: vec4<f32>) -> vec4<f32> {
    return src + dst * (1.0 - src.a);
}

@fragment
fn fs_motes_back(in: FullscreenOut) -> @location(0) vec4<f32> {
    let c = over(layer(in.pos.xy, 0), layer(in.pos.xy, 1));
    if (c.a <= 0.001) { discard; }
    return c;
}

@fragment
fn fs_motes_front(in: FullscreenOut) -> @location(0) vec4<f32> {
    let c = layer(in.pos.xy, 2);
    if (c.a <= 0.001) { discard; }
    return c;
}
