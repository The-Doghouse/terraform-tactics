//! `cargo bench -p tt-sim`
use criterion::{criterion_group, criterion_main, BatchSize, Criterion};
use std::path::Path;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{TeamId, TickInput};
use tt_sim::entities::{Projectile, Worm};
use tt_sim::{Content, World};

fn content() -> Content {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    tt_content::load::load_dir(&root).expect("content").0
}

fn world(content: &Content, projectiles: i32) -> World {
    let mut w = World::new(1, content);
    for t in 0..8u8 {
        for i in 0..8 {
            w.worms.insert(Worm::new(
                TeamId(t),
                Vec2Fx::from_ints(i * 40, t as i32 * 10),
                Fx::from_int(100),
            ));
        }
    }
    // Grenades on long fuses: they stay in flight for the whole measurement.
    let grenade = content.weapons.id_of("grenade").expect("grenade");
    for i in 0..projectiles {
        let mut p = Projectile::new(
            grenade,
            Vec2Fx::from_ints(i % 128, -(i / 128) * 4),
            Vec2Fx::from_ints(1, -1),
        );
        p.fuse_ticks = Some(u32::MAX);
        w.projectiles.insert(p);
    }
    w
}

fn bench(c: &mut Criterion) {
    let content = content();
    let mut w = world(&content, 0);
    c.bench_function("world/step_64_worms", |b| {
        b.iter(|| {
            let input = TickInput::empty(w.tick, 8);
            w.step(&input, &content);
        })
    });
    c.bench_function("world/step_10k_projectiles", |b| {
        b.iter_batched(
            || world(&content, 10_000),
            |mut w| w.step(&TickInput::empty(0, 8), &content),
            BatchSize::LargeInput,
        )
    });
    let w = world(&content, 1000);
    c.bench_function("world/checksum_64_worms_1000_projectiles", |b| {
        b.iter(|| w.checksum())
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
