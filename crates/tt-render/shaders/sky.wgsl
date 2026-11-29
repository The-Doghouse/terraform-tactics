// Background pass: vertical sky gradient in linear HDR (parallax layers arrive with #13).

@fragment
fn fs_sky(in: FullscreenOut) -> @location(0) vec4<f32> {
    // Slight S-curve so the horizon band is wider than a linear lerp.
    let t = smoothstep(0.0, 1.0, in.uv.y);
    let c = mix(g.sky_top.rgb, g.sky_bottom.rgb, t);
    return vec4<f32>(c, 1.0);
}
