// Instanced sprites (§10.3: one draw per layer). Group 1 = atlas.

@group(1) @binding(0) var atlas: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;

struct SpriteIn {
    @location(0) pos: vec2<f32>,    // world px of the pivot
    @location(1) size: vec2<f32>,   // world px
    @location(2) uv: vec4<f32>,     // u0 v0 u1 v1
    @location(3) pivot: vec2<f32>,  // fraction of size
    @location(4) rot_flip: vec2<f32>, // rotation (rad), horizontal flip (±1)
    @location(5) tint: vec4<f32>,   // linear rgb multiplier, alpha
};

struct SpriteOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) tint: vec4<f32>,
};

@vertex
fn vs_sprite(@builtin(vertex_index) v: u32, s: SpriteIn) -> SpriteOut {
    let corner = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    )[v];
    var local = (corner - s.pivot) * s.size;
    local.x = local.x * s.rot_flip.y;
    let c = cos(s.rot_flip.x);
    let sn = sin(s.rot_flip.x);
    local = vec2<f32>(local.x * c - local.y * sn, local.x * sn + local.y * c);
    var out: SpriteOut;
    out.pos = g.view_proj * vec4<f32>(s.pos + local, 0.0, 1.0);
    out.uv = mix(s.uv.xy, s.uv.zw, corner);
    out.tint = s.tint;
    return out;
}

@fragment
fn fs_sprite(in: SpriteOut) -> @location(0) vec4<f32> {
    // A slight negative bias (#652): art drawn at 3 texels per px reads crisp at play
    // zoom instead of a mip level's softness; the edge bleed keeps it fringe-free.
    let t = textureSampleBias(atlas, atlas_sampler, in.uv, -0.5);
    // A negative alpha draws the sprite's silhouette in the tint's colour (mole outlines, #510).
    if (in.tint.a < 0.0) {
        let s = t.a * -in.tint.a;
        return vec4<f32>(in.tint.rgb * s, s);
    }
    let a = t.a * in.tint.a;
    return vec4<f32>(t.rgb * in.tint.rgb * a, a); // premultiplied
}
