//! `cargo bench -p tt-terrain`
use criterion::{criterion_group, criterion_main, Criterion};
use std::hint::black_box;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::IVec2;
use tt_terrain::{materials as m, MaterialTable, Terrain};

/// Large map (4096×1536), solid below y=700.
fn big() -> Terrain {
    let mut t = Terrain::new(4096, 1536, &MaterialTable::standard());
    t.fill_with(|_, y| if y >= 700 { m::SOIL } else { m::AIR });
    t
}

fn bench(c: &mut Criterion) {
    let base = big();
    c.bench_function("carve_circle_r44 (bazooka)", |b| {
        b.iter_batched_ref(
            || base.clone(),
            |t| t.carve_circle(IVec2::new(2000, 720), 44),
            criterion::BatchSize::LargeInput,
        )
    });
    c.bench_function("carve_circle_r150 (nuke)", |b| {
        b.iter_batched_ref(
            || base.clone(),
            |t| t.carve_circle(IVec2::new(2000, 720), 150),
            criterion::BatchSize::LargeInput,
        )
    });
    c.bench_function("carve_capsule_400px_r8 (blowtorch)", |b| {
        b.iter_batched_ref(
            || base.clone(),
            |t| t.carve_capsule(IVec2::new(1800, 720), IVec2::new(2200, 800), 8),
            criterion::BatchSize::LargeInput,
        )
    });
    let mut t = base.clone();
    for i in 0..64 {
        t.carve_circle(IVec2::new(64 * i, 700), 30);
    }
    c.bench_function("finish_tick_after_64_craters", |b| {
        b.iter_batched_ref(
            || t.clone(),
            |t| t.finish_tick(),
            criterion::BatchSize::LargeInput,
        )
    });
    let t = base.clone();
    c.bench_function("state_hash_4096x1536", |b| {
        b.iter(|| black_box(t.state_hash()))
    });
    c.bench_function("ray_4000px_through_air", |b| {
        b.iter(|| t.first_solid_along(IVec2::new(0, 100), IVec2::new(4000, 650)))
    });
    let r = Fx::from_int(5);
    c.bench_function("swept_circle_10px_fall (worm/tick)", |b| {
        b.iter(|| {
            t.swept_circle(
                Vec2Fx::from_ints(1000, 680),
                Vec2Fx::from_ints(1003, 690),
                r,
            )
        })
    });
    c.bench_function("circle_overlaps_r5", |b| {
        b.iter(|| t.circle_overlaps(Vec2Fx::from_ints(1000, 690), r))
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
