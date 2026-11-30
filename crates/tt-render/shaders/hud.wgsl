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
    @location(4) mode: vec4<f32>,  // x: 0 sprite / 1 text, y: outline width (SDF units), z: flip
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
    if (q.mode.z > 0.5) { c.x = 1.0 - c.x; }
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
    let s = textureSample(sprites, hud_sampler, in.uv);
    let d = textureSample(font, hud_sampler, in.uv).a;
    let w = max(fwidth(d), 1e-4) * 0.75; // derivatives must be taken in uniform control flow
    if (in.mode.x < 0.5) {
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
