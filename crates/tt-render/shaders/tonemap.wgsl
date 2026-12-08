// HDR scene -> output. Bloom composite, aberration pulse, exposure, hue-preserving
// shoulder, optional sRGB encode, dither.

@group(1) @binding(0) var hdr: texture_2d<f32>;
@group(1) @binding(1) var bloom: texture_2d<f32>;
@group(1) @binding(2) var lin: sampler;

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

fn srgb_decode(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_tonemap(in: FullscreenOut) -> @location(0) vec4<f32> {
    // 8-bit (#122): one sample per virtual pixel (its centre), so the scene reads as a low
    // resolution render upscaled with nearest-neighbour filtering.
    var at = in.pos.xy;
    if (is_pixel8()) {
        at = (pixel8_cell(in.pos.xy) + 0.5) * pixel8_block();
    }
    // Screen effects (#590): a heavy shake rolls the picture, zoomed in just enough that
    // its corners stay covered; a nuclear blast smears it outward from the blast.
    var uv = in.uv;
    let roll = g.fx.x;
    var moved = roll != 0.0 || g.fx.y > 0.0;
    if (roll != 0.0) {
        let asp = g.viewport.x / g.viewport.y;
        let cs = cos(roll);
        let sn = sin(roll);
        let fill = abs(cs) + abs(sn) * max(asp, 1.0 / asp);
        let d = (uv - 0.5) * vec2<f32>(asp, 1.0);
        let r = vec2<f32>(cs * d.x - sn * d.y, sn * d.x + cs * d.y) / fill;
        uv = r / vec2<f32>(asp, 1.0) + 0.5;
    }
    // Hot air over blasts, lava and fire (#550): the picture wavers inside each disc, the
    // ripples rising. Not in the flat, vector or 8-bit styles.
    if (!is_flat() && !is_vector() && !is_pixel8()) {
        let asp = g.viewport.x / g.viewport.y;
        var off = vec2<f32>(0.0);
        for (var i = 0; i < 8; i = i + 1) {
            let h = g.heat[i];
            if (h.w <= 0.0) {
                continue;
            }
            let d = (uv - h.xy) * vec2<f32>(asp, 1.0) / max(h.z, 1e-4);
            let q = dot(d, d);
            if (q < 1.0) {
                let fall = (1.0 - q) * (1.0 - q);
                let p = uv * g.viewport / 7.0;
                off = off + vec2<f32>(
                    sin(p.y * 1.3 + g.time * 9.0 + sin(p.x * 0.7)),
                    0.6 * cos(p.x * 1.1 + p.y * 0.4 + g.time * 7.0)
                ) * fall * h.w;
            }
        }
        if (dot(off, off) > 0.0) {
            uv = uv + off * (2.5 * g.viewport.y / 1080.0) / g.viewport;
            moved = true;
        }
    }
    var hdr_c = textureLoad(hdr, vec2<i32>(at), 0).rgb;
    // The scene drawn at a lower resolution (#587): scale it up smoothly.
    if (g.flags.z == 1u || moved) {
        hdr_c = textureSampleLevel(hdr, lin, uv, 0.0).rgb;
    }
    // The upscale sharpened (#652): contrast-adaptive, like AMD's CAS. The four neighbours
    // one scene texel away bound it, so edges firm up without halos, and flat areas are
    // left alone. Not in pixel8, whose blocks are already hard.
    if (g.flags.z == 1u && !moved && !is_pixel8()) {
        let t = 1.0 / vec2<f32>(textureDimensions(hdr));
        let n = textureSampleLevel(hdr, lin, uv + vec2<f32>(0.0, -t.y), 0.0).rgb;
        let so = textureSampleLevel(hdr, lin, uv + vec2<f32>(0.0, t.y), 0.0).rgb;
        let e = textureSampleLevel(hdr, lin, uv + vec2<f32>(t.x, 0.0), 0.0).rgb;
        let w = textureSampleLevel(hdr, lin, uv + vec2<f32>(-t.x, 0.0), 0.0).rgb;
        let lo = min(hdr_c, min(min(n, so), min(e, w)));
        let hi = max(hdr_c, max(max(n, so), max(e, w)));
        // Less where the neighbourhood already spans a lot (it's an edge, keep it clean).
        let span = max(hi - lo, vec3<f32>(1e-4));
        let amt = 0.55 * clamp(1.0 - span / max(hi, vec3<f32>(1e-3)), vec3<f32>(0.0), vec3<f32>(1.0));
        let sharp = hdr_c + (hdr_c - (n + so + e + w) * 0.25) * amt;
        hdr_c = clamp(sharp, lo, hi);
    }
    if (g.fx.y > 0.0 && !is_flat()) {
        // Eight taps toward the blast, the nearest weighted most.
        let toward = (g.fx.zw - uv) * (0.09 * g.fx.y);
        var sum = hdr_c;
        var w = 1.0;
        for (var i = 1; i < 8; i = i + 1) {
            let k = f32(i) / 7.0;
            let wi = 1.0 - 0.6 * k;
            sum = sum + textureSampleLevel(hdr, lin, uv + toward * k, 0.0).rgb * wi;
            w = w + wi;
        }
        hdr_c = sum / w;
    }
    // Chromatic aberration (explosion pulse): red and blue split radially, growing towards
    // the edges; the centre of the screen stays sharp.
    if (g.post.w > 0.0 && !is_flat() && !is_pixel8()) {
        let d = uv - 0.5;
        let off = d * (g.post.w * 2.0 / g.viewport);
        hdr_c.r = textureSampleLevel(hdr, lin, uv + off, 0.0).r;
        hdr_c.b = textureSampleLevel(hdr, lin, uv - off, 0.0).b;
    }
    if (g.post.x > 0.0 && !is_flat() && !is_pixel8()) {
        hdr_c = hdr_c + textureSampleLevel(bloom, lin, uv, 0.0).rgb * g.post.x;
    }
    var c = tonemap(hdr_c * g.exposure);
    // The classic look's grade (#439): shadows a touch cooler, highlights a touch warmer,
    // and a soft vignette that draws the eye to the middle. Authored mid-tones barely move.
    if (g.style.x < 0.5) {
        let l = luma(c);
        let split = mix(vec3<f32>(0.97, 0.99, 1.04), vec3<f32>(1.03, 1.0, 0.96), smoothstep(0.05, 0.6, l));
        c = c * split;
        // A field-worn grade (#673): colour pulled back a fifth, shadows drawn toward a
        // smoky olive, a firmer mid-tone contrast, so the diorama reads as a battlefield
        // rather than a toy box. Lights and blasts (bright, saturated) keep their punch.
        let l2 = luma(c);
        let worn = 0.2 * (1.0 - smoothstep(0.7, 1.4, l2));
        c = mix(c, vec3<f32>(l2), worn);
        let olive = vec3<f32>(1.0, 1.02, 0.9);
        c = c * mix(olive, vec3<f32>(1.0), smoothstep(0.02, 0.35, l2));
        let pe = sqrt(max(c, vec3<f32>(0.0)));
        let curved = pe + (pe - 0.5) * 0.12 * (1.0 - abs(pe - 0.5) * 2.0);
        c = curved * curved;
        let v = in.uv - 0.5;
        c = c * (1.0 - 0.32 * smoothstep(0.2, 0.75, dot(v, v) * 2.2));
        // Film grain, faint and moving, strongest in the mid-tones.
        let gr = ign(in.pos.xy + vec2<f32>(fract(g.time * 7.3) * 113.0, fract(g.time * 3.1) * 71.0)) - 0.5;
        c = c * (1.0 + gr * 0.05 * (1.0 - abs(luma(c) - 0.4)));
    }
    if (is_mono()) {
        c = mono_map(c, 1.15);
    }
    if (is_pixel8()) {
        // The theme's 32 colours with ordered dithering; lights become palette steps.
        let q = pixel8_quantize(srgb_encode(c), pixel8_cell(in.pos.xy));
        if (g.flags.x == 1u) {
            return vec4<f32>(q, 1.0);
        }
        return vec4<f32>(srgb_decode(q), 1.0);
    }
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
