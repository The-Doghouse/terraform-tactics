//! `cargo bench -p tt-sim`
use criterion::{criterion_group, criterion_main, Criterion};
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{TeamId, TickInput};
use tt_sim::entities::{Projectile, Worm};
use tt_sim::{Content, World};

fn world() -> World {
    let mut w = World::new(1, &Content::default());
    for t in 0..8u8 {
        for i in 0..8 {
            w.worms.insert(Worm {
                team: TeamId(t),
                pos: Vec2Fx::from_ints(i * 40, t as i32 * 10),
                vel: Vec2Fx::ZERO,
                health: Fx::from_int(100),
            });
        }
    }
    for i in 0..1000 {
        w.projectiles.insert(Projectile {
            weapon: tt_proto::WeaponId(0),
            pos: Vec2Fx::from_ints(i, i),
            vel: Vec2Fx::from_ints(1, -1),
            age_ticks: 0,
        });
    }
    w
}

fn bench(c: &mut Criterion) {
    let content = Content::default();
    let mut w = world();
    c.bench_function("world/step_empty", |b| {
        b.iter(|| {
            let input = TickInput::empty(w.tick, 8);
            w.step(&input, &content);
        })
    });
    let w = world();
    c.bench_function("world/checksum_64_worms_1000_projectiles", |b| {
        b.iter(|| w.checksum())
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
