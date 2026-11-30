//! `cargo bench -p tt-render --bench frame` (#70): the CPU side of a frame that every
//! machine pays, whatever its GPU: capturing the scene snapshot from the world. (GPU pass
//! timings come from `Renderer::timings`, which need an adapter, so CI can't bench them.)
use criterion::{criterion_group, criterion_main, Criterion};
use std::path::Path;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::TeamId;
use tt_render::scene::SceneSnapshot;
use tt_sim::entities::{Projectile, Worm};
use tt_sim::{Content, World};

fn content() -> Content {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    tt_content::load::load_dir(&root).expect("content").0
}

/// 8 teams of 8 worms and `projectiles` grenades in flight.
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
    let grenade = content.weapons.id_of("grenade").expect("grenade");
    for i in 0..projectiles {
        let mut p = Projectile::new(
            grenade,
            Vec2Fx::from_ints(i % 128, -(i / 128) * 4),
            Vec2Fx::ZERO,
        );
        p.fuse_ticks = Some(u32::MAX);
        w.projectiles.insert(p);
    }
    w
}

fn bench(c: &mut Criterion) {
    let content = content();
    let busy = world(&content, 200);
    c.bench_function("frame/snapshot_64_worms_200_projectiles", |b| {
        b.iter(|| SceneSnapshot::capture(&busy, &content))
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
