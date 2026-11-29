//! Throughput of the hot fixed-point primitives. Run: `cargo bench -p tt-fixed`.
use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use std::hint::black_box;
use tt_fixed::{Fx, Vec2Fx};

const N: usize = 4096;

fn inputs() -> Vec<Fx> {
    let mut s = 0x1234_5678_9abc_def0u64;
    (0..N)
        .map(|_| {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            Fx::from_raw((s as i64) >> 22) // ~±2^9, game-scale
        })
        .collect()
}

fn sum(it: impl Iterator<Item = Fx>) -> Fx {
    it.fold(Fx::ZERO, |a, v| a + v)
}

fn bench(c: &mut Criterion) {
    let xs = inputs();
    let pairs = || xs.windows(2).map(|w| (w[0], w[1]));
    let mut g = c.benchmark_group("fx");
    g.throughput(Throughput::Elements(N as u64));
    g.bench_function("mul", |b| b.iter(|| sum(pairs().map(|(a, b)| a * b))));
    g.bench_function("div", |b| b.iter(|| sum(pairs().map(|(a, b)| a / b))));
    g.bench_function("sqrt", |b| {
        b.iter(|| sum(xs.iter().map(|x| x.abs().sqrt())))
    });
    g.bench_function("sin_cos", |b| {
        b.iter(|| {
            sum(xs.iter().map(|x| {
                let (s, c) = x.sin_cos();
                s + c
            }))
        })
    });
    g.bench_function("atan2", |b| {
        b.iter(|| sum(pairs().map(|(a, b)| Fx::atan2(a, b))))
    });
    g.bench_function("vec_length", |b| {
        b.iter(|| sum(pairs().map(|(a, b)| Vec2Fx::new(a, b).length())))
    });
    g.finish();
    black_box(&xs);
}

criterion_group!(benches, bench);
criterion_main!(benches);
