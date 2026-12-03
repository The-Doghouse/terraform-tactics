// Screen-space HUD (§11.1): rects/icons from the sprite atlas and SDF text from the font atlas,
// one draw call. Colours arrive as straight-alpha sRGB. Drawn after tonemap, unaffected by shake.

@group(1) @binding(0) var sprites: texture_2d<f32>;
@group(1) @binding(1) var font: texture_2d<f32>;
@group(1) @binding(2) var hud_sampler: sampler;

struct QuadIn {
    @location(0) pos: vec2<f32>,   // top-left, screen px
    @location(1) size: vec2<f32>,  // screen px
    @location(2) uv: vec4<f32>,
    @location(3) color: vec4<f32>, // sRGB, straight alpha
    @location(4) mode: vec4<f32>,  // x: 0 sprite / 1 text / 2 panel, y: outline width (SDF
                                   // units) or panel corner radius (px), z: flip
};

struct QuadOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) mode: vec4<f32>,
};

@vertex
fn vs_hud(@builtin(vertex_index) v: u32, q: QuadIn) -> QuadOut {
    let corner = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    )[v];
    let p = q.pos + corner * q.size;
    var out: QuadOut;
    out.pos = vec4<f32>(p.x / g.viewport.x * 2.0 - 1.0, 1.0 - p.y / g.viewport.y * 2.0, 0.0, 1.0);
    var c = corner;
    if (q.mode.x < 1.5 && q.mode.z > 0.5) { c.x = 1.0 - c.x; } // panels keep zw for size
    out.uv = mix(q.uv.xy, q.uv.zw, c);
    out.color = q.color;
    out.mode = q.mode;
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3<f32>(0.0031308));
}

@fragment
fn fs_hud(in: QuadOut) -> @location(0) vec4<f32> {
    var rgb: vec3<f32>;
    var a: f32;
    // 8-bit (#122): sample once per HUD pixel of 1/540 of the screen height (2 px at 1080p),
    // with hard text edges, so text reads as a pixel font. The 14 px minimum is 7 such
    // pixels tall.
    var uv = in.uv;
    let hb = max(round(g.viewport.y / 540.0), 1.0);
    let snap = (floor(in.pos.xy / hb) + 0.5) * hb - in.pos.xy;
    let duv_x = dpdx(in.uv);
    let duv_y = dpdy(in.uv);
    if (is_pixel8()) {
        uv = in.uv + duv_x * snap.x + duv_y * snap.y;
    }
    let s = textureSampleGrad(sprites, hud_sampler, uv, duv_x, duv_y);
    let d = textureSampleGrad(font, hud_sampler, uv, duv_x, duv_y).a;
    var w = max(fwidth(d), 1e-4) * 0.75; // derivatives must be taken in uniform control flow
    if (is_pixel8()) {
        w = 1e-4;
    }
    if (in.mode.x > 1.5) {
        // Panel (#333): `uv` is the local position in px and `mode.zw` the size.
        let size = in.mode.zw;
        let r = in.mode.y;
        let half = size * 0.5;
        let q = abs(uv - half) - (half - vec2<f32>(r));
        let sd = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r; // < 0 inside
        let hard = is_pixel8();
        let edge = select(smoothstep(0.5, -0.5, sd), step(sd, 0.0), hard);
        var c = srgb_to_linear(in.color.rgb);
        var alpha = in.color.a;
        if (!is_flat()) {
            // A thin dark outline along the edge, then a light (gold) bevel line inside it that is
            // brightest along the top.
            let ring = select(smoothstep(-1.6, -0.6, sd), step(-1.0, sd), hard);
            let rim = select(smoothstep(-2.8, -2.0, sd) * (1.0 - smoothstep(-1.8, -1.0, sd)),
                             step(-2.0, sd) * step(sd, -1.0), hard);
            let lit = mix(0.28, 0.06, clamp(uv.y / max(size.y, 1.0), 0.0, 1.0));
            // Warm ink with a gold bevel (#463), to belong to the painted world.
            c = mix(c, vec3<f32>(1.0, 0.78, 0.45), rim * lit);
            c = mix(c, vec3<f32>(0.02, 0.012, 0.006), ring * 0.8);
            alpha = max(alpha, max(ring * 0.75, rim * lit * 2.0));
        }
        rgb = c;
        a = alpha * edge;
    } else if (in.mode.x < 0.5) {
        rgb = srgb_to_linear(in.color.rgb) * s.rgb;
        a = s.a * in.color.a;
    } else {
        let fill = smoothstep(0.5 - w, 0.5 + w, d);
        let edge = 0.5 - in.mode.y;
        let outer = smoothstep(edge - w, edge + w, d);
        rgb = mix(vec3<f32>(0.0), srgb_to_linear(in.color.rgb), fill);
        a = max(outer, fill) * in.color.a;
    }
    if (is_mono()) {
        rgb = mono_map(rgb, 1.0); // the HUD is one hue too; teams differ by brightness (#125)
    }
    if (g.flags.x == 1u) {
        rgb = linear_to_srgb(rgb);
    }
    return vec4<f32>(rgb * a, a);
}
