// Terrain pass: material ids + edge SDF -> stylized, world-anchored procedural look.
// Drawn as one fullscreen triangle with premultiplied-alpha blending over the background.

struct MaterialLook {
    base: vec4<f32>,
    dark: vec4<f32>,
    accent: vec4<f32>,
    // x: pattern, y: emissive, z: crust depth px, w: grass(1)/rim(0)
    params: vec4<f32>,
};

struct Palette {
    looks: array<MaterialLook, 16>,
    // xy: direction towards the light (y-down), z: shadow strength, w: outline strength
    light: vec4<f32>,
    outline: vec4<f32>,
};

struct TerrainInfo {
    size: vec2<f32>,
    sdf_range: f32,
    _pad: f32,
};

@group(1) @binding(0) var mat_tex: texture_2d<u32>;
@group(1) @binding(1) var sdf_tex: texture_2d<f32>;
@group(1) @binding(2) var lin: sampler;
@group(1) @binding(3) var<uniform> pal: Palette;
@group(1) @binding(4) var<uniform> info: TerrainInfo;

// ---------------------------------------------------------------- noise

fn hash2(p: vec2<f32>) -> f32 {
    let q = fract(p * vec2<f32>(0.1031, 0.1030));
    let r = q + dot(q, q.yx + 33.33);
    return fract((r.x + r.y) * r.x);
}

fn vnoise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash2(i);
    let b = hash2(i + vec2<f32>(1.0, 0.0));
    let c = hash2(i + vec2<f32>(0.0, 1.0));
    let d = hash2(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn fbm(p: vec2<f32>) -> f32 {
    var v = 0.0;
    var a = 0.5;
    var q = p;
    for (var i = 0; i < 4; i = i + 1) {
        v = v + a * vnoise(q);
        q = q * 2.03 + vec2<f32>(17.1, 9.7);
        a = a * 0.5;
    }
    return v;
}

// Distance to the nearest jittered cell point (cellular noise): pebbles, blocks.
fn cells(p: vec2<f32>) -> vec2<f32> {
    let i = floor(p);
    var best = 9.0;
    var id = 0.0;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let c = i + vec2<f32>(f32(x), f32(y));
            let o = vec2<f32>(hash2(c), hash2(c + 7.3));
            let d = length(c + o - p);
            if (d < best) { best = d; id = hash2(c + 3.1); }
        }
    }
    return vec2<f32>(best, id);
}

// Painterly brush strokes (#332): noise stretched along a direction that drifts slowly
// across the map, so fills read as broad dabs of paint rather than uniform grain. Returns
// a brightness factor around 1.
fn brush(w: vec2<f32>) -> f32 {
    let ang = fbm(w * 0.004) * 4.0;
    let along = vec2<f32>(cos(ang), sin(ang));
    let q = vec2<f32>(dot(w, along) * 0.025, dot(w, vec2<f32>(-along.y, along.x)) * 0.22);
    let s = vnoise(q) * 0.65 + vnoise(q * 2.1 + 3.7) * 0.35;
    return 0.94 + 0.12 * s;
}

// ---------------------------------------------------------------- field access

fn sd_at(w: vec2<f32>) -> f32 {
    let uv = w / vec2<f32>(textureDimensions(sdf_tex));
    let v = textureSampleLevel(sdf_tex, lin, uv, 0.0).r;
    return (v * 255.0 - 128.0) / 6.0;
}

fn mat_at(p: vec2<i32>) -> u32 {
    let dim = vec2<i32>(textureDimensions(mat_tex));
    if (any(p < vec2<i32>(0)) || any(p >= dim)) { return 0u; }
    return textureLoad(mat_tex, p, 0).r;
}

// Material for a sample point: the pixel's own, or (on the anti-aliased rim just outside
// the terrain) the nearest solid neighbour's.
fn material_near(w: vec2<f32>) -> u32 {
    let p = vec2<i32>(floor(w));
    var m = mat_at(p);
    if (m != 0u) { return m; }
    for (var r = 1; r <= 2; r = r + 1) {
        for (var y = -r; y <= r; y = y + 1) {
            for (var x = -r; x <= r; x = x + 1) {
                let n = mat_at(p + vec2<i32>(x, y));
                if (n != 0u) { return n; }
            }
        }
    }
    return 0u;
}

// ---------------------------------------------------------------- patterns

fn pattern_color(look: MaterialLook, w: vec2<f32>, t: f32) -> vec3<f32> {
    let kind = i32(look.params.x + 0.5);
    let base = look.base.rgb;
    let dark = look.dark.rgb;
    switch kind {
        case 1: { // soil: mottled earth, strata, pebbles
            let n = fbm(w * 0.045);
            let strata = 0.5 + 0.5 * sin(w.y * 0.11 + n * 6.0);
            var c = mix(dark, base, 0.55 + 0.45 * n);
            c = c * (0.9 + 0.1 * strata);
            let pc = cells(w * 0.16);
            if (pc.y < 0.35) {
                let peb = 1.0 - smoothstep(0.18, 0.30, pc.x);
                c = mix(c, mix(dark, base * 1.15, pc.y * 2.5), peb * 0.85);
            }
            // Embedded stones (#332): sparse, lit on top and shaded below, with a dark rim.
            let st = cells(w * 0.055);
            if (st.y < 0.14) {
                let lumpy = st.x + (fbm(w * 0.25) - 0.5) * 0.08; // irregular, not round
                let stone = 1.0 - smoothstep(0.22, 0.27, lumpy);
                if (stone > 0.0) {
                    let above = cells((w - vec2<f32>(0.0, 2.5)) * 0.055).x;
                    let shade = clamp((above - st.x) * 9.0, -1.0, 1.0);
                    let grey = mix(vec3<f32>(0.40, 0.39, 0.37), base * 0.8, 0.25 + 0.5 * st.y / 0.14);
                    var sc = grey * (1.0 + 0.35 * shade) * (0.9 + 0.2 * fbm(w * 0.4));
                    sc = mix(sc, dark * 0.5, smoothstep(0.17, 0.25, lumpy));
                    c = mix(c, sc, stone);
                }
            }
            return c;
        }
        case 2: { // rock: blocky with cracks
            let cl = cells(w * 0.05);
            let crack = smoothstep(0.0, 0.08, abs(fbm(w * 0.09) - 0.5));
            var c = mix(dark, base, 0.45 + 0.55 * cl.y);
            c = c * (0.75 + 0.25 * crack) * (0.85 + 0.15 * fbm(w * 0.3));
            return c;
        }
        case 3: { // bedrock: dark diagonal hatching
            let h = step(0.5, fract((w.x + w.y) * 0.08));
            return mix(dark, base, 0.35 + 0.25 * h + 0.3 * fbm(w * 0.06));
        }
        case 4: { // ice: pale with streaks and glints
            let streak = smoothstep(0.55, 0.8, fbm(vec2<f32>(w.x * 0.02 + w.y * 0.06, w.y * 0.01)));
            let glint = step(0.985, hash2(floor(w * 0.5)));
            return mix(base, dark, 0.35 * fbm(w * 0.03)) + streak * 0.25 + glint * 0.6;
        }
        case 5: { // snow
            return mix(dark, base, 0.75 + 0.25 * fbm(w * 0.08));
        }
        case 6: { // lava: animated, emissive
            let flow = fbm(w * 0.04 + vec2<f32>(t * 0.15, t * 0.05));
            let hot = smoothstep(0.35, 0.75, flow);
            return mix(dark, base, hot) * (1.0 + look.params.y * hot * hot);
        }
        case 7: { // water pocket
            return mix(dark, base, 0.5 + 0.5 * fbm(w * 0.05 + t * 0.2));
        }
        case 8: { // girder: steel beam with rivets
            let fy = fract(w.y / 12.0);
            let edge = step(fy, 0.12) + step(0.88, fy);
            let riv = 1.0 - smoothstep(1.0, 1.6, length(vec2<f32>(fract(w.x / 10.0) * 10.0 - 5.0, fy * 12.0 - 6.0)));
            return mix(base, dark, edge * 0.6) + look.accent.rgb * riv * 0.35;
        }
        case 9: { // concrete blocks
            let b = vec2<f32>(w.x / 24.0 + step(1.0, fract(w.y / 24.0) * 2.0) * 0.5, w.y / 12.0);
            let mortar = step(0.94, fract(b.x)) + step(0.9, fract(b.y));
            return mix(base * (0.9 + 0.15 * hash2(floor(b))), dark, clamp(mortar, 0.0, 1.0) * 0.7);
        }
        default: { return base; }
    }
}

// Pattern colour with smooth transitions between materials: the 2x2 texel neighbourhood is
// blended bilinearly (only where materials differ), so seams such as soil->rock are smooth at
// any zoom instead of stair-stepped. Returns the colour and the dominant material.
struct Blended {
    color: vec3<f32>,
    dominant: u32,
};

fn blended_pattern(w: vec2<f32>, fallback: u32, t: f32) -> Blended {
    let p = w - 0.5;
    let i = vec2<i32>(floor(p));
    let f = p - floor(p);
    var ms = array<u32, 4>(mat_at(i), mat_at(i + vec2<i32>(1, 0)), mat_at(i + vec2<i32>(0, 1)), mat_at(i + vec2<i32>(1, 1)));
    let ws = array<f32, 4>((1.0 - f.x) * (1.0 - f.y), f.x * (1.0 - f.y), (1.0 - f.x) * f.y, f.x * f.y);
    for (var k = 0; k < 4; k = k + 1) {
        if (ms[k] == 0u) { ms[k] = fallback; }
    }
    var out: Blended;
    if (ms[0] == ms[1] && ms[0] == ms[2] && ms[0] == ms[3]) {
        out.color = pattern_color(pal.looks[min(ms[0], 15u)], w, t);
        out.dominant = ms[0];
        return out;
    }
    var c = vec3<f32>(0.0);
    var best = -1.0;
    for (var k = 0; k < 4; k = k + 1) {
        // Sum the weight of every texel sharing this material (evaluate each pattern once).
        var wk = 0.0;
        var first = true;
        for (var j = 0; j < 4; j = j + 1) {
            if (ms[j] == ms[k]) {
                wk = wk + ws[j];
                if (j < k) { first = false; }
            }
        }
        if (first) {
            c = c + wk * pattern_color(pal.looks[min(ms[k], 15u)], w, t);
            if (wk > best) { best = wk; out.dominant = ms[k]; }
        }
    }
    // A faint seam darkens material boundaries for definition.
    out.color = c * 0.93;
    return out;
}

// ---------------------------------------------------------------- main

@fragment
fn fs_terrain(in: FullscreenOut) -> @location(0) vec4<f32> {
    let w = screen_to_world(in.pos.xy);
    if (any(w < vec2<f32>(-32.0)) || any(w > info.size + 32.0)) { discard; }

    let d = sd_at(w);                // + inside, px
    let px = 1.0 / g.cam.z;           // world px per screen px
    let aa = max(px, 0.6) * 0.75;     // edge softness
    let coverage = smoothstep(-aa, aa, d);

    // Drop shadow cast onto the background (light from the upper left).
    let ldir = normalize(pal.light.xy);
    let sd_shadow = sd_at(w + ldir * 5.0);
    let shadow = smoothstep(-6.0, 1.5, sd_shadow) * pal.light.z * (1.0 - coverage);

    if (coverage <= 0.001 && !is_vector()) {
        // Grass tufts (#332): irregular clumps of blades standing up to ~7 px proud of
        // grassy surfaces that face up. Not in flat, which keeps a clean silhouette.
        if (d > -8.0 && !is_flat()) {
            let te = 1.5;
            let tg = vec2<f32>(sd_at(w + vec2<f32>(te, 0.0)) - sd_at(w - vec2<f32>(te, 0.0)),
                               sd_at(w + vec2<f32>(0.0, te)) - sd_at(w - vec2<f32>(0.0, te)));
            let tl = length(tg);
            let tn = select(vec2<f32>(0.0, -1.0), -tg / tl, tl > 1e-4);
            let tup = -tn.y;
            if (tup > 0.6) {
                let below = material_near(w - tn * (1.5 - d));
                let tlook = pal.looks[min(below, 15u)];
                if (below != 0u && tlook.params.w > 0.0) {
                    let along = dot(w, vec2<f32>(-tn.y, tn.x));
                    let k = along * 0.55;
                    let cell = floor(k);
                    let f = fract(k) - 0.5 + (hash2(vec2<f32>(cell, 1.0)) - 0.5) * 0.3;
                    let clump = smoothstep(0.35, 0.65, vnoise(vec2<f32>(along * 0.05, 2.0)));
                    let tall = (2.0 + 5.0 * hash2(vec2<f32>(cell, 7.0))) * clump
                        * smoothstep(0.6, 0.85, tup);
                    let lean = (hash2(vec2<f32>(cell, 3.0)) - 0.5) * 0.8;
                    let h = -d;
                    // A blade tapers to a point and leans as it rises.
                    let half = 0.5 * (1.0 - h / max(tall, 0.01));
                    let off = abs(f - lean * h / max(tall, 0.01) * 0.5);
                    let inside = (half - off) / max(px * 0.55, 0.01);
                    let blade = clamp(inside, 0.0, 1.0) * step(h, tall) * step(0.01, tall);
                    if (blade > 0.001) {
                        let gc = tlook.accent.rgb * mix(1.15, 0.85, h / max(tall, 0.01))
                            * (0.85 + 0.3 * hash2(vec2<f32>(cell, 11.0)));
                        let ba = max(blade, shadow);
                        return vec4<f32>(gc * blade, ba);
                    }
                }
            }
        }
        if (shadow <= 0.001) { discard; }
        return vec4<f32>(0.0, 0.0, 0.0, shadow);
    }

    // Vector (#123): a ~1.5 screen-px stroke straddles the edge, so it reaches past the
    // terrain's own coverage; handle that ring before the inside-only early outs.
    let d_screen = d / px;
    let vstroke = select(0.0, stroke(d_screen, 0.75), is_vector());
    if (coverage <= 0.001) {
        if (vstroke > 0.001) {
            return vec4<f32>(pal.outline.rgb * vstroke, max(vstroke, shadow));
        }
        if (shadow <= 0.001) { discard; }
        return vec4<f32>(0.0, 0.0, 0.0, shadow);
    }

    let m_near = material_near(w);
    if (m_near == 0u) {
        return vec4<f32>(0.0, 0.0, 0.0, shadow);
    }

    // Outward normal from the SDF gradient (positive inside, so it points into air).
    let e = 1.5;
    let grad = vec2<f32>(sd_at(w + vec2<f32>(e, 0.0)) - sd_at(w - vec2<f32>(e, 0.0)),
                         sd_at(w + vec2<f32>(0.0, e)) - sd_at(w - vec2<f32>(0.0, e)));
    let gl = length(grad);
    let n = select(vec2<f32>(0.0, -1.0), -grad / gl, gl > 1e-4);

    // Vector (#123): a smooth gradient fill per material (lighter near the surface, deeper
    // further in), a smooth grass band on surfaces facing up, and the edge stroke on top. No
    // noise patterns.
    if (is_vector()) {
        let vl = pal.looks[min(m_near, 15u)];
        let depth_v = max(d, 0.0);
        var vc = mix(vl.base.rgb * 1.12, vl.base.rgb * 0.78, smoothstep(0.0, info.sdf_range, depth_v));
        let crust_v = vl.params.z;
        if (crust_v > 0.0 && vl.params.w > 0.0) {
            let grass = smoothstep(0.5, 0.7, -n.y) * (1.0 - smoothstep(crust_v - 1.0, crust_v, depth_v));
            vc = mix(vc, vl.accent.rgb, grass);
        }
        vc = mix(vc, pal.outline.rgb, vstroke);
        let va = coverage + shadow * (1.0 - coverage);
        return vec4<f32>(vc * max(coverage, vstroke), max(va, vstroke));
    }

    // Flat (#124): the material's solid fill and one crust tone, nothing else. Grass colour
    // on surfaces facing up, the dark tone on the rest of the edge. No patterns, seams,
    // bevel or depth shading. The soft drop shadow stays.
    if (is_flat()) {
        let fl = pal.looks[min(m_near, 15u)];
        var fc = fl.base.rgb;
        let crust = fl.params.z;
        if (crust > 0.0 && max(d, 0.0) < crust) {
            let grassy = fl.params.w > 0.0 && -n.y > 0.55;
            fc = select(fl.dark.rgb, fl.accent.rgb, grassy);
        }
        let fa = coverage + shadow * (1.0 - coverage);
        return vec4<f32>(fc * coverage, fa);
    }

    let bl = blended_pattern(w, m_near, g.time);
    let look = pal.looks[min(bl.dominant, 15u)];
    var c = bl.color;
    let depth = max(d, 0.0);
    // Hand-painted variation (#332) on natural materials: soil, rock, bedrock, ice, snow.
    let kind = i32(look.params.x + 0.5);
    if (kind >= 1 && kind <= 5) {
        c = c * brush(w);
    }
    // Roots threading through the soil under grassy surfaces (#332).
    if (kind == 1 && look.params.w > 0.0) {
        let rd = depth - look.params.z;
        if (rd > 0.0 && rd < 30.0) {
            let line = abs(fbm(vec2<f32>(w.x * 0.035, w.y * 0.08)) - 0.5);
            let root = 1.0 - smoothstep(0.012, 0.035, line);
            let gate = smoothstep(0.5, 0.65, vnoise(w * 0.025));
            let fade = 1.0 - smoothstep(10.0, 30.0, rd);
            c = mix(c, look.dark.rgb * 0.55, root * gate * fade * 0.75);
        }
    }

    // Crust: grass on upward-facing surfaces, dark rim on carved/vertical faces.
    let up = clamp(-n.y, 0.0, 1.0);
    let crust_px = look.params.z;
    if (crust_px > 0.0 && depth < info.sdf_range - 1.0) {
        // Blade noise runs along the surface tangent, so slopes don't hatch into stripes.
        let along = dot(w, vec2<f32>(-n.y, n.x));
        let jag = (vnoise(vec2<f32>(along * 0.35, 0.0)) - 0.5) * 3.0 + (vnoise(vec2<f32>(along * 1.7, 5.0)) - 0.5) * 1.6;
        let grass_w = smoothstep(0.55, 0.85, up) * look.params.w;
        let grass_depth = crust_px + jag;
        if (grass_w > 0.0 && depth < grass_depth) {
            let shade = 0.78 + 0.3 * vnoise(vec2<f32>(along * 0.9, depth * 0.4));
            let g_col = look.accent.rgb * shade * mix(1.15, 0.8, depth / max(grass_depth, 0.01));
            c = mix(c, g_col, grass_w);
        }
        // Rim: darker band along every edge, strongest on faces that don't hold grass.
        let rim = (1.0 - smoothstep(0.0, crust_px * 0.6, depth)) * (1.0 - grass_w * 0.8);
        c = mix(c, look.dark.rgb * 0.8, rim * 0.55);
    }

    // Bevel lighting near edges, fading to flat inside.
    let bevel = 1.0 - smoothstep(0.0, 7.0, depth);
    let lambert = dot(n, ldir);
    c = c * (1.0 + bevel * 0.35 * lambert);
    // Gentle darkening with depth gives the bulk some volume.
    c = c * mix(1.0, 0.82, smoothstep(4.0, info.sdf_range, depth));

    // Outline just inside the edge.
    let ol = (1.0 - smoothstep(0.4, 0.4 + 1.2 * max(px, 0.75), depth)) * pal.light.w;
    c = mix(c, pal.outline.rgb, ol * 0.85);

    // Premultiplied: terrain over shadow.
    let a = coverage + shadow * (1.0 - coverage);
    return vec4<f32>(c * coverage, a);
}
