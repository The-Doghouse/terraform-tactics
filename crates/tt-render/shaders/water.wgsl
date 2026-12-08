// The sea: below a gently waving surface at wp.level (world y), refract the scene copy with
// a scrolling distortion, tint by depth, and light a foam line at the surface.

struct WaterParams {
    // x: surface level (world y), y: wave amplitude (world px), z: sun screen x, w: sun (1/0)
    level: vec4<f32>,
    shallow: vec4<f32>, // the theme's water colour, linear (#461)
    deep: vec4<f32>,
    sun: vec4<f32>,     // sun colour, normalised
    // The waves' height field (#515): x = world x of cell 0, y = cell width, z = cells.
    waves: vec4<f32>,
};

@group(1) @binding(0) var scene: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;
@group(1) @binding(2) var<uniform> wp: WaterParams;
@group(1) @binding(3) var heights: texture_2d<f32>;

// The waves at world x (#515), interpolated between cells; calm outside the field.
fn wave(x: f32) -> f32 {
    let n = i32(wp.waves.z);
    if (n < 2) {
        return 0.0;
    }
    let f = clamp((x - wp.waves.x) / wp.waves.y - 0.5, 0.0, f32(n - 1));
    let i = i32(floor(f));
    let a = textureLoad(heights, vec2<i32>(i, 0), 0).r;
    let b = textureLoad(heights, vec2<i32>(min(i + 1, n - 1), 0), 0).r;
    return mix(a, b, f - f32(i));
}

fn surface(x: f32) -> f32 {
    let a = wp.level.y;
    return wp.level.x
        + wave(x)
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
    // The sea is a mirror (#461): near the surface it shows the sky and the land above it,
    // flipped about the waterline and broken up by ripples; with depth it turns to the
    // theme's water colour over a faint refraction of what lies beneath. Glints gather
    // under the sun.
    let wob = vec2<f32>(
        sin(w.y * 0.08 + g.time * 2.0) + 0.5 * sin(w.x * 0.05 + g.time * 1.3),
        cos(w.x * 0.07 + g.time * 1.7)
    ) * 2.5 * g.cam.z;
    let uv = clamp((in.pos.xy + wob) / g.viewport, vec2<f32>(0.0), vec2<f32>(1.0));
    let refr = textureSampleLevel(scene, samp, uv, 0.0).rgb;
    // Ripples: long horizontal streaks that stretch the reflection, moving slowly.
    let rp = vec2<f32>(w.x * 0.02, w.y * 0.25);
    let ripple = sin(rp.y + g.time * 1.4 + 2.0 * sin(rp.x + g.time * 0.3))
        * 0.5 + sin(w.y * 0.6 - g.time * 2.2 + w.x * 0.01) * 0.5;
    let surf_screen = (s - g.cam.y) * g.cam.z + g.viewport.y * 0.5;
    let mirror_y = 2.0 * surf_screen - in.pos.y + ripple * (1.5 + depth * 0.08) * g.cam.z;
    let mirror_uv = vec2<f32>(
        clamp((in.pos.x + ripple * 3.0 * g.cam.z) / g.viewport.x, 0.0, 1.0),
        clamp(mirror_y / g.viewport.y, 0.0, 1.0),
    );
    let refl = textureSampleLevel(scene, samp, mirror_uv, 0.0).rgb;
    let deep = 1.0 - exp(-depth * 0.012);
    let tint = mix(wp.shallow.rgb, wp.deep.rgb * 0.6, deep);
    var c = mix(refr * mix(wp.shallow.rgb * 1.6, vec3<f32>(1.0), 0.3), tint, 0.55 + 0.4 * deep);
    // Fresnel-ish: the mirror is strongest right at the surface and fades with depth.
    let mirror = 0.7 * exp(-depth * 0.025) + 0.08;
    c = mix(c, refl * (wp.shallow.rgb * 0.5 + 0.55), mirror);
    // Caustics, faint, only near the surface.
    let p = w * 0.045;
    let c1 = sin(p.x * 1.0 + g.time * 1.1 + 1.7 * sin(p.y * 1.3 + g.time * 0.7));
    let c2 = sin(p.y * 1.4 - g.time * 0.9 + 1.5 * sin(p.x * 0.8 - g.time * 0.6));
    let caustic = pow(1.0 - abs(c1 + c2) * 0.5, 10.0);
    c = c + wp.shallow.rgb * caustic * (1.0 - deep) * 0.25;
    // Glints: ripple crests catching the sun, in a column under it.
    if (wp.level.w > 0.0) {
        let col = exp(-pow((in.pos.x / g.viewport.x - wp.level.z) * 4.0, 2.0));
        let crest = smoothstep(0.75, 0.98, ripple);
        c = c + wp.sun.rgb * crest * col * exp(-depth * 0.02) * 1.4;
    }
    // Foam line on the surface (about 2 world px), slightly HDR so it sparkles in bloom.
    // It froths where the waves are steep (#515).
    let slope = abs(wave(w.x + 3.0) - wave(w.x - 3.0)) / 6.0;
    let foam = 1.0 - smoothstep(0.0, 2.2 + 6.0 * min(slope, 1.0), depth);
    c = mix(c, vec3<f32>(1.1, 1.2, 1.25), foam * 0.8);
    return vec4<f32>(c, 1.0);
}
