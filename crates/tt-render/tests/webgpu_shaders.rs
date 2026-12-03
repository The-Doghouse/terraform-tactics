//! Every shader module validates against the WebGPU baseline (#369): naga with no optional
//! capabilities (no push constants, f64, …) and full uniformity analysis, which is how a
//! browser's WGSL compiler judges them. Native drivers accept more, so a native run alone
//! doesn't prove the browser build will start.

const COMMON: &str = include_str!("../shaders/common.wgsl");
const PARTICLES: &str = include_str!("../shaders/particles_common.wgsl");

/// The modules as `tt-render` assembles them (see the `ShaderSource::Wgsl` call sites).
fn modules() -> Vec<(&'static str, String)> {
    let with_common = |name, body: &str| (name, [COMMON, body].concat());
    vec![
        with_common("background", include_str!("../shaders/background.wgsl")),
        with_common("tonemap", include_str!("../shaders/tonemap.wgsl")),
        with_common("terrain", include_str!("../shaders/terrain.wgsl")),
        with_common("water", include_str!("../shaders/water.wgsl")),
        with_common("lights", include_str!("../shaders/lights.wgsl")),
        with_common("sprite", include_str!("../shaders/sprite.wgsl")),
        with_common("bloom", include_str!("../shaders/bloom.wgsl")),
        with_common("hud", include_str!("../shaders/hud.wgsl")),
        with_common("motes", include_str!("../shaders/motes.wgsl")),
        (
            "particles_cs",
            [PARTICLES, include_str!("../shaders/particles_cs.wgsl")].concat(),
        ),
        (
            "particles_draw",
            [
                COMMON,
                PARTICLES,
                include_str!("../shaders/particles_draw.wgsl"),
            ]
            .concat(),
        ),
    ]
}

#[test]
fn every_shader_validates_for_webgpu() {
    let mut failures = Vec::new();
    for (name, src) in modules() {
        let module = match naga::front::wgsl::parse_str(&src) {
            Ok(m) => m,
            Err(e) => {
                failures.push(format!("{name}: {}", e.emit_to_string(&src)));
                continue;
            }
        };
        let mut v = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        );
        if let Err(e) = v.validate(&module) {
            failures.push(format!("{name}: {}", e.emit_to_string(&src)));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
