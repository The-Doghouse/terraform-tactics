//! `cargo bench -p tt-sim --bench liquid`: one CA step over a large, fully active lava mass
//! (the budget caps the work at `CA_BUDGET` cells however big the lake is), and one tick of
//! a sand avalanche (#521, capped at `GRAIN_BUDGET` grains).
use criterion::{criterion_group, criterion_main, BatchSize, Criterion};
use tt_proto::TickInput;
use tt_sim::{Content, World};
use tt_terrain::{materials as m, MaterialTable, Terrain};

fn lava_world() -> World {
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    for x in 0..1024 {
        for y in 400..512 {
            t.set(x, y, m::ROCK);
        }
    }
    t.finish_tick();
    let mut w = World::with_terrain(1, &Content::default(), t);
    // A 200 × 100 block of lava in the air: 20 000 active cells.
    for y in 100..200 {
        for x in 400..600 {
            tt_sim::liquid::pour(&mut w, x, y, m::LAVA);
        }
    }
    w
}

/// A 300 × 100 dune undercut by a crater: tens of thousands of grains awake.
fn dune_world() -> World {
    let mut t = Terrain::new(1024, 512, &MaterialTable::standard());
    for x in 0..1024 {
        for y in 400..512 {
            t.set(x, y, m::ROCK);
        }
        if (350..650).contains(&x) {
            for y in 300..400 {
                t.set(x, y, m::SAND);
            }
        }
    }
    t.finish_tick();
    let mut w = World::with_terrain(1, &Content::default(), t);
    for (x, y) in [(340, 330), (660, 330), (500, 390)] {
        let r = w.terrain.carve_circle(tt_proto::IVec2::new(x, y), 60);
        tt_sim::liquid::wake_region(&mut w, r);
    }
    // Get it pouring hard before measuring.
    for _ in 0..20 {
        w.step(&TickInput::empty(w.tick, 0), &Content::default());
    }
    w
}

fn bench(c: &mut Criterion) {
    c.bench_function("sand avalanche tick (budget 3072)", |b| {
        b.iter_batched(
            dune_world,
            |mut w| {
                w.step(&TickInput::empty(w.tick, 0), &Content::default());
                w
            },
            BatchSize::LargeInput,
        )
    });
    c.bench_function("liquid CA step (20k active, budget 4096)", |b| {
        b.iter_batched(
            lava_world,
            |mut w| {
                // Six ticks: exactly one CA step.
                for _ in 0..6 {
                    w.step(&TickInput::empty(w.tick, 0), &Content::default());
                }
                w
            },
            BatchSize::LargeInput,
        )
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
