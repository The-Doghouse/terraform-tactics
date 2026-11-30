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

struct LightOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>, // -1..1 across the light's square
    @location(1) color: vec3<f32>,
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
    return o;
}

@fragment
fn fs_light(in: LightOut) -> @location(0) vec4<f32> {
    let d2 = dot(in.local, in.local);
    if (d2 >= 1.0 || is_flat()) { discard; } // flat: no lighting (#124)
    let f = (1.0 - d2) * (1.0 - d2);
    // Light only the foreground: the sky and distant layers don't catch blast light.
    let cover = textureLoad(scene_copy, vec2<i32>(in.pos.xy), 0).a;
    return vec4<f32>(in.color * f * cover, 0.0);
}
