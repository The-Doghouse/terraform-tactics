//! `cargo bench -p tt-ui --bench hud` (#70): laying out a busy frame's HUD (8 teams, 64
//! nameplates, banner, damage numbers, kill feed), CPU only.
use criterion::{criterion_group, criterion_main, Criterion};
use glam::Vec2;
use std::path::Path;
use tt_fixed::{Fx, Vec2Fx};
use tt_proto::{DamageSource, SimEvent, TeamId};
use tt_render::camera::Camera;
use tt_render::hud::HudBatch;
use tt_render::scene::SceneSnapshot;
use tt_sim::entities::Worm;
use tt_sim::World;
use tt_ui::hud::{HudState, HudStyle};

fn bench(c: &mut Criterion) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    let content = tt_content::load::load_dir(&root).expect("content").0;
    let mut w = World::new(1, &content);
    for t in 0..8u8 {
        for i in 0..8 {
            w.worms.insert(Worm::new(
                TeamId(t),
                Vec2Fx::from_ints(200 + i * 90, 300 + t as i32 * 60),
                Fx::from_int(100),
            ));
        }
    }
    let snap = SceneSnapshot::capture(&w, &content);
    let ids: Vec<_> = snap.worms.iter().map(|w| w.id).collect();
    let cam = Camera::new(Vec2::new(600.0, 500.0), 1.0, Vec2::new(1920.0, 1080.0));
    let mut hud = HudState::default();
    hud.announce_turn(&snap, 0, ids[0], None, 0.0);
    let events: Vec<SimEvent> = ids
        .iter()
        .take(16)
        .map(|&worm| SimEvent::Damaged {
            worm,
            amount: 12,
            source: DamageSource::Fall,
        })
        .chain([SimEvent::Died {
            worm: ids[9],
            source: DamageSource::Drown,
        }])
        .collect();
    hud.on_events(&events, &snap, 0.1, &|_| String::new());
    let mut batch = HudBatch::default();
    c.bench_function("frame/hud_8_teams_64_worms", |b| {
        b.iter(|| {
            hud.build(
                &mut batch,
                &snap,
                &snap,
                0.5,
                &cam,
                Some(12.0),
                0.2,
                0.016,
                HudStyle::default(),
            );
            batch.items.len()
        })
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
