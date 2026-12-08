// Particle quads. Group 1 = atlas, group 2 = particles (read-only) + params.

@group(1) @binding(0) var atlas: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;
@group(2) @binding(0) var<storage, read> particles: array<Particle>;
@group(2) @binding(1) var<uniform> params: Params;

struct PartOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_particle(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> PartOut {
    var out: PartOut;
    let p = particles[i];
    if (p.life <= 0.0) {
        out.pos = vec4<f32>(2.0, 2.0, 0.0, 1.0); // off-screen, zero area
        return out;
    }
    let corner = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    )[v];
    let age = 1.0 - clamp(p.life / max(p.max_life, 1e-3), 0.0, 1.0);
    var size = p.size;
    if (p.kind == 0u) { size = p.size * (1.0 + 1.5 * age); } // smoke billows
    let world = p.pos + (corner - vec2<f32>(0.5)) * size;
    out.pos = g.view_proj * vec4<f32>(world, 0.0, 1.0);
    let r = params.uv[min(p.kind, 3u)];
    out.uv = mix(r.xy, r.zw, corner);
    var fade = 1.0 - age;
    if (p.kind == 0u) { fade = fade * fade; }
    out.color = vec4<f32>(p.color.rgb, p.color.a * fade);
    return out;
}

@fragment
fn fs_particle(in: PartOut) -> @location(0) vec4<f32> {
    let t = textureSample(atlas, atlas_sampler, in.uv);
    if (is_pixel8() || is_flat()) {
        // Chunky (#122) or flat (#124): the particle's shape with hard edges in its solid
        // colour; tonemap's blocks make 8-bit pixels of it. (The whole quad made billowing
        // smoke into big squares, #550.)
        let pa = step(0.5, t.a) * in.color.a;
        return vec4<f32>(in.color.rgb * pa, pa);
    }
    if (is_vector()) {
        // Geometric (#123): the particle's shape, hard-edged, in its solid colour.
        let va = smoothstep(0.45, 0.55, t.a) * in.color.a;
        return vec4<f32>(in.color.rgb * va, va);
    }
    let a = t.a * in.color.a;
    return vec4<f32>(t.rgb * in.color.rgb * a, a);
}
