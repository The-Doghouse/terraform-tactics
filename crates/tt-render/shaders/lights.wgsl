// Point lights: one instanced quad per light, blended as scene × (1 + light).

struct Light {
    pos_radius: vec4<f32>, // xy: centre (world px), z: radius (world px)
    color: vec4<f32>,      // rgb: colour × strength
};

struct Lights {
    items: array<Light, 64>,
};

@group(1) @binding(0) var<uniform> lights: Lights;
// A copy of the HDR scene: alpha is foreground coverage, 0 on sky and parallax (#162).
@group(2) @binding(0) var scene_copy: texture_2d<f32>;
// The terrain's edge distance field (#439): blast light falls on the terrain's relief.
@group(2) @binding(1) var terrain_sdf: texture_2d<f32>;
@group(2) @binding(2) var sdf_lin: sampler;

fn terrain_d(w: vec2<f32>) -> f32 {
    let uv = w / vec2<f32>(textureDimensions(terrain_sdf));
    return (textureSampleLevel(terrain_sdf, sdf_lin, uv, 0.0).r * 255.0 - 128.0) / 6.0;
}

struct LightOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>, // -1..1 across the light's square
    @location(1) color: vec3<f32>,
    @location(2) world: vec2<f32>,
    @location(3) @interpolate(flat) light: vec3<f32>, // centre xy, radius
};

@vertex
fn vs_light(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> LightOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let l = lights.items[i];
    let c = corners[v];
    let world = l.pos_radius.xy + c * l.pos_radius.z;
    var o: LightOut;
    o.pos = g.view_proj * vec4<f32>(world, 0.0, 1.0);
    o.local = c;
    o.color = l.color.rgb;
    o.world = world;
    o.light = l.pos_radius.xyz;
    return o;
}

@fragment
fn fs_light(in: LightOut) -> @location(0) vec4<f32> {
    let d2 = dot(in.local, in.local);
    if (d2 >= 1.0 || is_flat()) { discard; } // flat: no lighting (#124)
    let f = (1.0 - d2) * (1.0 - d2);
    // Light only the foreground: the sky and distant layers don't catch blast light.
    let cover = textureLoad(scene_copy, vec2<i32>(in.pos.xy), 0).a;
    // On the terrain, light by its rounded-slab normal (as terrain.wgsl shades it): faces
    // turned to the blast catch it, the far sides of ridges and crater rims stay darker.
    var k = 1.0;
    let d = terrain_d(in.world);
    if (d > 0.0 && !is_vector()) {
        let e = 1.5;
        let gr = vec2<f32>(terrain_d(in.world + vec2<f32>(e, 0.0)) - terrain_d(in.world - vec2<f32>(e, 0.0)),
                           terrain_d(in.world + vec2<f32>(0.0, e)) - terrain_d(in.world - vec2<f32>(0.0, e)));
        let gl = length(gr);
        let n2 = select(vec2<f32>(0.0), -gr / gl, gl > 1e-4);
        let u = 1.0 - clamp(d / 16.0, 0.0, 1.0);
        let n = normalize(vec3<f32>(n2 * u, sqrt(max(1.0 - u * u, 0.0)) + 0.1));
        let to = normalize(vec3<f32>(in.light.xy - in.world, in.light.z * 0.35));
        k = 0.35 + 1.3 * max(dot(n, to), 0.0);
    }
    return vec4<f32>(in.color * f * cover * k, 0.0);
}
