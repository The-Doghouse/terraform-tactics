//! `cargo bench -p tt-sim --bench liquid`: one CA step over a large, fully active lava mass
//! (the budget caps the work at `CA_BUDGET` cells however big the lake is).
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

fn bench(c: &mut Criterion) {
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
