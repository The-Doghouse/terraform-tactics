// Particle integration (compute). Group 0 = particles (read-write) + params.

@group(0) @binding(0) var<storage, read_write> particles: array<Particle>;
@group(0) @binding(1) var<uniform> params: Params;

@compute @workgroup_size(64)
fn cs_particles(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if (i >= params.count) { return; }
    var p = particles[i];
    if (p.life <= 0.0) { return; }
    let dt = params.dt;
    var accel = vec2<f32>(0.0, params.gravity);
    var drag = 0.6;
    switch p.kind {
        case 0u: { accel = vec2<f32>(params.wind, -40.0); drag = 2.2; }     // smoke rises
        case 1u: { drag = 1.2; }                                             // sparks
        case 2u: { accel = vec2<f32>(0.0, params.gravity * 1.4); drag = 0.2; } // debris
        default: { drag = 0.4; }                                             // droplets
    }
    p.vel = (p.vel + accel * dt) * max(0.0, 1.0 - drag * dt);
    p.pos = p.pos + p.vel * dt;
    p.life = p.life - dt;
    particles[i] = p;
}

