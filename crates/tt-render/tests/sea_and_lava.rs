//! #515: what the sea takes sinks as a ghost; what falls into lava splashes and crusts.

use glam::Vec2;
use tt_render::capture::CAPTURE_FORMAT;
use tt_render::scene::{CrateSnap, Echo, Layer, SceneSnapshot, SINK_S};
use tt_render::{Gpu, Renderer};

fn near(r: &mut Renderer, at: Vec2, reach: f32) -> usize {
    r.scene()
        .state
        .instances(Layer::Main)
        .iter()
        .filter(|i| i.position().distance(at) < reach)
        .count()
}

#[test]
fn a_crate_the_sea_takes_sinks_and_fades() {
    let Ok(gpu) = Gpu::new_headless() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, (320, 240));
    let at = Vec2::new(100.0, 196.0);
    let prev = SceneSnapshot {
        crates: vec![CrateSnap {
            id: tt_proto::CrateId(tt_proto::EntityId {
                index: 0,
                generation: 0,
            }),
            pos: at,
            sprite: "crate/weapon",
            parachute: false,
            spied: None,
        }],
        crate_radius: 6.0,
        sea_y: Some(200.0),
        ..Default::default()
    };
    let cur = SceneSnapshot {
        crates: Vec::new(),
        ..prev.clone()
    };
    r.scene().prepare(&prev, &prev, 1.0, Echo::default(), 0.0);
    r.scene().prepare(&prev, &cur, 1.0, Echo::default(), 0.1);
    assert!(near(&mut r, at, 20.0) > 0, "it's drawn where it went in");
    // Half-way it's deeper.
    r.scene()
        .prepare(&cur, &cur, 1.0, Echo::default(), 0.1 + SINK_S * 0.5);
    let y = r
        .scene()
        .state
        .instances(Layer::Main)
        .iter()
        .map(|i| i.position().y)
        .fold(f32::MIN, f32::max);
    assert!(y > at.y + 30.0, "sinking: {y}");
    r.scene()
        .prepare(&cur, &cur, 1.0, Echo::default(), 0.2 + SINK_S);
    assert_eq!(near(&mut r, at, 200.0), 0, "gone");
    // A crate opened on dry land leaves nothing.
    let dry = SceneSnapshot {
        sea_y: Some(400.0),
        ..prev.clone()
    };
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, (320, 240));
    r.scene().prepare(&dry, &dry, 1.0, Echo::default(), 0.0);
    let gone = SceneSnapshot {
        crates: Vec::new(),
        ..dry.clone()
    };
    r.scene().prepare(&dry, &gone, 1.0, Echo::default(), 0.1);
    assert_eq!(near(&mut r, at, 40.0), 0);
}

#[test]
fn a_dip_into_lava_splashes_once_and_leaves_a_crust() {
    let Ok(gpu) = Gpu::new_headless() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut r = Renderer::new(&gpu, CAPTURE_FORMAT, (320, 240));
    let at = Vec2::new(150.0, 180.0);
    let snap = SceneSnapshot {
        tick: 7,
        lava_dips: vec![(at, 0.8)],
        ..Default::default()
    };
    let before = r.scene().state.pending_particles();
    r.scene().prepare(&snap, &snap, 1.0, Echo::default(), 0.0);
    let after = r.scene().state.pending_particles();
    assert!(
        after - before > 15,
        "blobs, embers and smoke: {}",
        after - before
    );
    // Drawn again for the same tick (a second frame): no second splash.
    r.scene().prepare(&snap, &snap, 1.0, Echo::default(), 0.016);
    assert!(r.scene().state.pending_particles() - after < 5);
}

#[test]
fn a_mole_falling_into_lava_dips_once() {
    use tt_terrain::{materials as m, MaterialTable, Terrain};
    let content = tt_content::load::workspace_content()
        .for_preset("intermediate")
        .expect("scheme");
    let mut t = Terrain::new(400, 300, &MaterialTable::standard());
    for x in 0..400 {
        for y in 260..300 {
            t.set(x, y, m::ROCK);
        }
        for y in 220..260 {
            t.set(
                x,
                y,
                if (150..250).contains(&x) {
                    m::LAVA
                } else {
                    m::ROCK
                },
            );
        }
    }
    t.finish_tick();
    let mut world = tt_sim::World::with_terrain(1, &content, t);
    world.spawn_worm(
        tt_proto::TeamId(0),
        tt_proto::IVec2::new(200, 150),
        tt_proto::Fx::from_int(100),
    );
    let mut dips = Vec::new();
    for _ in 0..120 {
        world.step(&tt_proto::TickInput::empty(world.tick, 1), &content);
        world.events.drain().for_each(drop);
        let snap = SceneSnapshot::capture(&world, &content);
        dips.extend(snap.lava_dips);
    }
    assert_eq!(dips.len(), 1, "{dips:?}");
    let (at, k) = dips[0];
    assert_eq!(at.y, 220.0, "at the lava's surface");
    assert!((195.0..205.0).contains(&at.x) && k > 0.3, "{at:?} {k}");
}
