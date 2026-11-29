// GPU particles: compute integration + instanced quads (§10.2 step 6). Cosmetic only.
// Group 1 = atlas, group 2 = particle storage + parameters.

struct Particle {
    pos: vec2<f32>,
    vel: vec2<f32>,
    life: f32,      // seconds left (<= 0: dead)
    max_life: f32,
    size: f32,      // px at birth
    kind: u32,      // 0 smoke, 1 spark, 2 debris, 3 droplet
    color: vec4<f32>,
};

struct Params {
    dt: f32,
    gravity: f32,   // px/s²
    wind: f32,      // px/s² (smoke only)
    count: u32,
    // kind -> atlas uv rect
    uv: array<vec4<f32>, 4>,
};

