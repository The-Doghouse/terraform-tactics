// Dual-filter (Kawase) bloom. g.post = (intensity, threshold, knee, aberration px).

@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;

fn tap(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(src, samp, uv, 0.0).rgb;
}

// Soft-knee threshold on the max channel (hue preserved).
fn threshold(c: vec3<f32>) -> vec3<f32> {
    let br = max(max(c.r, c.g), c.b);
    let th = g.post.y;
    let knee = max(g.post.z, 1e-4);
    var soft = clamp(br - th + knee, 0.0, 2.0 * knee);
    soft = soft * soft / (4.0 * knee);
    let w = max(soft, br - th) / max(br, 1e-4);
    return c * w;
}

// Karis weight: 1 / (1 + luma) so a single hot pixel can't dominate (no fireflies).
fn karis(c: vec3<f32>) -> f32 {
    return 1.0 / (1.0 + dot(c, vec3<f32>(0.2126, 0.7152, 0.0722)));
}

fn texel() -> vec2<f32> {
    return 1.0 / vec2<f32>(textureDimensions(src));
}

// Full-res HDR -> level 0: threshold + Karis-weighted 5-tap dual-filter downsample.
@fragment
fn fs_prefilter(in: FullscreenOut) -> @location(0) vec4<f32> {
    let t = texel();
    var acc = vec3<f32>(0.0);
    var wsum = 0.0;
    let offs = array<vec2<f32>, 5>(
        vec2<f32>(0.0, 0.0), vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0),
        vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, 1.0),
    );
    for (var i = 0; i < 5; i = i + 1) {
        let c = threshold(min(tap(in.uv + offs[i] * t), vec3<f32>(64.0)));
        let w = karis(c) * select(1.0, 4.0, i == 0);
        acc = acc + c * w;
        wsum = wsum + w;
    }
    return vec4<f32>(acc / max(wsum, 1e-4), 1.0);
}

@fragment
fn fs_down(in: FullscreenOut) -> @location(0) vec4<f32> {
    let t = texel();
    var c = tap(in.uv) * 4.0;
    c = c + tap(in.uv + vec2<f32>(-t.x, -t.y));
    c = c + tap(in.uv + vec2<f32>(t.x, -t.y));
    c = c + tap(in.uv + vec2<f32>(-t.x, t.y));
    c = c + tap(in.uv + vec2<f32>(t.x, t.y));
    return vec4<f32>(c / 8.0, 1.0);
}

// Smaller level -> larger level, added onto what the down walk left there.
@fragment
fn fs_up(in: FullscreenOut) -> @location(0) vec4<f32> {
    let t = texel();
    var c = tap(in.uv + vec2<f32>(-2.0 * t.x, 0.0));
    c = c + tap(in.uv + vec2<f32>(2.0 * t.x, 0.0));
    c = c + tap(in.uv + vec2<f32>(0.0, -2.0 * t.y));
    c = c + tap(in.uv + vec2<f32>(0.0, 2.0 * t.y));
    c = c + tap(in.uv + vec2<f32>(-t.x, -t.y)) * 2.0;
    c = c + tap(in.uv + vec2<f32>(t.x, -t.y)) * 2.0;
    c = c + tap(in.uv + vec2<f32>(-t.x, t.y)) * 2.0;
    c = c + tap(in.uv + vec2<f32>(t.x, t.y)) * 2.0;
    return vec4<f32>(c / 12.0, 1.0);
}
