//! `cargo bench -p tt-rng`
use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use std::hint::black_box;
use tt_fixed::Fx;
use tt_rng::Pcg64;

fn bench(c: &mut Criterion) {
    let mut g = c.benchmark_group("rng");
    g.throughput(Throughput::Elements(1024));
    let mut rng = Pcg64::from_seed(1);
    g.bench_function("next_u64", |b| {
        b.iter(|| (0..1024).fold(0u64, |a, _| a ^ rng.next_u64()))
    });
    g.bench_function("below_6", |b| {
        b.iter(|| (0..1024).fold(0u64, |a, _| a ^ rng.below(6)))
    });
    g.bench_function("fx_in", |b| {
        b.iter(|| (0..1024).fold(0i64, |a, _| a ^ rng.fx_in(Fx::NEG_ONE, Fx::ONE).raw()))
    });
    g.bench_function("stream", |b| {
        b.iter(|| (0..1024u64).fold(0u64, |a, d| a ^ rng.stream(d).next_u64()))
    });
    g.finish();
    black_box(&rng);
}

criterion_group!(benches, bench);
criterion_main!(benches);
