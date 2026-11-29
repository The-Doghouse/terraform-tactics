// HDR scene -> output. Exposure, hue-preserving shoulder, optional sRGB encode, dither.

@group(1) @binding(0) var hdr: texture_2d<f32>;

// Stylized-game tonemap: authored colours (<= KNEE) pass through unchanged so art looks
// exactly as painted; brighter values roll off smoothly on the max channel (hue preserved),
// and only genuinely hot values (explosions, lava cores) desaturate towards white.
const KNEE: f32 = 0.7;

fn shoulder(x: f32) -> f32 {
    if (x <= KNEE) { return x; }
    let t = (x - KNEE) / (1.0 - KNEE);
    return KNEE + (1.0 - KNEE) * t / (1.0 + t);
}

fn tonemap(c: vec3<f32>) -> vec3<f32> {
    let m = max(max(c.r, c.g), max(c.b, 1e-6));
    let s = shoulder(m);
    let hue_kept = c * (s / m);
    let white_hot = smoothstep(1.2, 6.0, m);
    return mix(hue_kept, vec3<f32>(s), white_hot * 0.85);
}

fn srgb_encode(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

@fragment
fn fs_tonemap(in: FullscreenOut) -> @location(0) vec4<f32> {
    let hdr_c = textureLoad(hdr, vec2<i32>(in.pos.xy), 0).rgb;
    var c = tonemap(hdr_c * g.exposure);
    // Dither in output space (±0.5 LSB of 8-bit) to kill gradient banding.
    let n = (ign(in.pos.xy) - 0.5) / 255.0;
    if (g.flags.x == 1u) {
        c = srgb_encode(c) + n;
    } else {
        // Hardware sRGB encode follows: dither in the equivalent linear step.
        c = max(c + n * (c * 2.0 + 0.01), vec3<f32>(0.0));
    }
    return vec4<f32>(c, 1.0);
}
