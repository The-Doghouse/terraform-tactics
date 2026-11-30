// The sea: below a gently waving surface at wp.level (world y), refract the scene copy with
// a scrolling distortion, tint by depth, and light a foam line at the surface.

struct WaterParams {
    // x: surface level (world y), y: wave amplitude (world px), zw: unused
    level: vec4<f32>,
};

@group(1) @binding(0) var scene: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;
@group(1) @binding(2) var<uniform> wp: WaterParams;

fn surface(x: f32) -> f32 {
    let a = wp.level.y;
    return wp.level.x
        + sin(x * 0.045 + g.time * 1.6) * a
        + sin(x * 0.13 - g.time * 2.3) * a * 0.45;
}

@fragment
fn fs_water(in: FullscreenOut) -> @location(0) vec4<f32> {
    let w = screen_to_world(in.pos.xy);
    let s = surface(w.x);
    if (w.y < s) {
        discard;
    }
    let depth = w.y - s;
    // Vector (#123): a smooth depth gradient under a crisp 1.5-px surface stroke, no
    // refraction wobble or caustics.
    if (is_vector()) {
        let deep_v = 1.0 - exp(-depth * 0.012);
        var vc = mix(vec3<f32>(0.12, 0.42, 0.62), vec3<f32>(0.015, 0.06, 0.16), deep_v);
        vc = mix(vc, vec3<f32>(0.9, 0.96, 1.0), stroke(depth * g.cam.z, 0.75));
        return vec4<f32>(vc, 1.0);
    }
    // Flat (#124): two solid tones (a shallow band, then deep) under a plain surface line.
    if (is_flat()) {
        var fc = select(vec3<f32>(0.03, 0.16, 0.32), vec3<f32>(0.10, 0.38, 0.58), depth < 24.0);
        fc = select(fc, vec3<f32>(0.85, 0.92, 0.96), depth < 2.0);
        return vec4<f32>(fc, 1.0);
    }
    // Refraction: a slow, world-anchored wobble, in screen pixels.
    let wob = vec2<f32>(
        sin(w.y * 0.08 + g.time * 2.0) + 0.5 * sin(w.x * 0.05 + g.time * 1.3),
        cos(w.x * 0.07 + g.time * 1.7)
    ) * 2.5 * g.cam.z;
    let uv = clamp((in.pos.xy + wob) / g.viewport, vec2<f32>(0.0), vec2<f32>(1.0));
    let refr = textureSampleLevel(scene, samp, uv, 0.0).rgb;
    let deep = 1.0 - exp(-depth * 0.012);
    let shallow_c = vec3<f32>(0.12, 0.42, 0.62);
    let deep_c = vec3<f32>(0.015, 0.06, 0.16);
    let tint = mix(shallow_c, deep_c, deep);
    var c = mix(refr * vec3<f32>(0.5, 0.78, 0.95), tint, 0.45 + 0.5 * deep);
    // Caustics: two domain-warped wave fields; where they cancel, bright net-like lines.
    let p = w * 0.045;
    let c1 = sin(p.x * 1.0 + g.time * 1.1 + 1.7 * sin(p.y * 1.3 + g.time * 0.7));
    let c2 = sin(p.y * 1.4 - g.time * 0.9 + 1.5 * sin(p.x * 0.8 - g.time * 0.6));
    let caustic = pow(1.0 - abs(c1 + c2) * 0.5, 10.0);
    c = c + vec3<f32>(0.4, 0.6, 0.65) * caustic * (1.0 - deep) * 0.35;
    // Foam line on the surface (about 2 world px), slightly HDR so it sparkles in bloom.
    let foam = 1.0 - smoothstep(0.0, 2.2, depth);
    c = mix(c, vec3<f32>(1.1, 1.25, 1.35), foam);
    return vec4<f32>(c, 1.0);
}
