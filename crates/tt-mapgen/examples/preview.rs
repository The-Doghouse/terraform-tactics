//! Render generated maps to PNG for eyeballing.
//!
//! `cargo run -p tt-mapgen --example preview -- <out.png> [type] [seed] [size] [key=value…]`
//!
//! `size` is `small|medium|large|huge`; `key=value` sets a custom parameter (integers as
//! `peakCount=6`, fixed-point as thousandths: `roughness=800m` → 0.8), plus the special keys
//! `water=<thousandths>`, `cavern=1`, `objects=<thousandths>` (object density, which also
//! sets how much scenery is stamped), `theme=<id>` and `areas=1` (accept the first attempt
//! however split it is, and colour each spawn tick by its reach area). Spawn points are
//! drawn as red ticks.

use std::collections::BTreeMap;
use tt_fixed::Fx;
use tt_mapgen::{generate_map, Registry, Requirements};
use tt_proto::{MapParams, MapSize, MapTypeId, ParamValue, ThemeId};
use tt_terrain::{materials as m, MaterialTable};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = args.first().cloned().unwrap_or_else(|| "map.png".into());
    let map_type = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "classic_hills".into());
    let seed: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1);
    let size = match args.get(3).map(String::as_str) {
        Some("medium") => MapSize::Medium,
        Some("large") => MapSize::Large,
        Some("huge") => MapSize::Huge,
        _ => MapSize::Small,
    };
    let mut custom = BTreeMap::new();
    let (mut water, mut cavern) = (Fx::from_ratio(1, 10), false);
    let (mut objects, mut theme) = (Fx::ZERO, "grassland".to_string());
    let mut areas = false;
    for kv in args.iter().skip(4) {
        let (k, v) = kv.split_once('=').expect("key=value");
        if k == "theme" {
            theme = v.to_string();
            continue;
        }
        let val = if let Some(milli) = v.strip_suffix('m') {
            ParamValue::Fx(Fx::from_ratio(milli.parse().expect("number"), 1000))
        } else {
            ParamValue::Int(v.parse().expect("integer"))
        };
        match (k, val) {
            ("water", ParamValue::Int(n)) => water = Fx::from_ratio(n, 1000),
            ("cavern", ParamValue::Int(n)) => cavern = n != 0,
            ("objects", ParamValue::Int(n)) => objects = Fx::from_ratio(n, 1000),
            ("areas", ParamValue::Int(n)) => areas = n != 0,
            (k, val) => {
                custom.insert(k.to_string(), val);
            }
        }
    }
    let params = MapParams {
        map_type: MapTypeId(map_type),
        theme: ThemeId(theme),
        size,
        seed,
        water_level: water,
        cavern,
        object_density: objects,
        bridges: 0,
        custom,
    };
    let mut req = Requirements::default();
    if areas {
        req.min_reachable = Fx::ZERO;
    }
    let t0 = std::time::Instant::now();
    let map = generate_map(
        &Registry::standard(),
        &params,
        &MaterialTable::standard(),
        &req,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let dt = t0.elapsed();
    let t = &map.terrain;
    let (w, h) = (t.width(), t.height());
    let water_y = t.water_level.floor_int();
    let mut px = vec![0u8; (w * h * 3) as usize];
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let c: [u8; 3] = match t.material_at(x, y) {
                m::AIR if y as i64 >= water_y => [40, 70, 150],
                m::AIR => [150, 190, 230],
                m::SOIL => [120, 85, 50],
                m::ROCK => [90, 90, 95],
                m::ICE => [190, 225, 245],
                m::SNOW => [245, 248, 252],
                m::SAND => [226, 192, 132],
                m::GIRDER => [170, 60, 40],
                m::CONCRETE => [175, 170, 160],
                m::WATER => [60, 110, 200],
                m::LAVA => [255, 110, 20],
                m::BEDROCK => [45, 45, 55],
                _ => [255, 0, 255],
            };
            let i = ((y as u32 * w + x as u32) * 3) as usize;
            px[i..i + 3].copy_from_slice(&c);
        }
    }
    let field = areas.then(|| tt_mapgen::ReachField::new(t, &req.reach));
    for p in &map.spawn_points {
        let colour = match field.as_ref().and_then(|f| f.component_at(*p)) {
            Some(c) => {
                let k = (c as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                [
                    (k >> 56) as u8 | 0x40,
                    (k >> 48) as u8 | 0x40,
                    (k >> 40) as u8 | 0x40,
                ]
            }
            None => [230, 20, 20],
        };
        let wide = if areas { 3 } else { 0 };
        for dy in 0..10 + 2 * wide {
            for dx in -wide..=wide {
                let x = (p.x + dx).clamp(0, w as i32 - 1) as u32;
                let y = (p.y - dy).max(0) as u32;
                let i = ((y * w + x) * 3) as usize;
                px[i..i + 3].copy_from_slice(&colour);
            }
        }
    }
    let file = std::fs::File::create(&out).expect("create");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&px).unwrap();
    println!(
        "{out}: {}×{} {} attempts={} solid={} spawns={} props={} hash={:032x} in {dt:?}",
        w,
        h,
        map.stats.map_type.0,
        map.stats.attempts,
        map.stats.solid_fraction,
        map.spawn_points.len(),
        map.scenery.len(),
        t.state_hash()
    );
    for p in &map.set_pieces {
        println!("set piece {:?} at {} {}", p.kind, p.at.x, p.at.y);
    }
}
