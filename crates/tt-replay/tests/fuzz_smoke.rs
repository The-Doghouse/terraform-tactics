//! Stable smoke fuzzing (#71): mutated replay files must be rejected, never panic. The
//! cargo-fuzz target `replay_read` (`fuzz/`) runs the same body under libFuzzer nightly.

use std::path::Path;

/// A small seeded mutator: bit flips, byte sets, truncation, splices and duplicated spans.
struct Mutator(u64);

impl Mutator {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn mutate(&mut self, base: &[u8]) -> Vec<u8> {
        let mut b = base.to_vec();
        for _ in 0..1 + self.below(4) {
            if b.is_empty() {
                b.push(self.next() as u8);
                continue;
            }
            let i = self.below(b.len());
            match self.below(6) {
                0 => b[i] ^= 1 << self.below(8),
                1 => b[i] = self.next() as u8,
                2 => b.truncate(i),
                3 => {
                    let j = self.below(b.len());
                    let (lo, hi) = (i.min(j), i.max(j));
                    let span = b[lo..hi].to_vec();
                    b.splice(hi..hi, span);
                }
                4 => {
                    b.remove(i);
                }
                _ => b[i] = [0x00, 0xff, 0x7f, 0x80][self.below(4)],
            }
        }
        b
    }
}

#[test]
fn mutated_replays_are_rejected_not_panics() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/replays");
    let mut seeds: Vec<Vec<u8>> = std::fs::read_dir(&dir)
        .expect("fixtures")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "ttrp"))
        .take(6)
        .map(|p| std::fs::read(p).expect("read"))
        .collect();
    // Decompressed payloads, so mutations reach the frame parser (most raw mutations die in
    // zstd).
    let payloads: Vec<(Vec<u8>, Vec<u8>)> = seeds
        .iter()
        .map(|f| (f[..6].to_vec(), zstd::decode_all(&f[6..]).expect("zstd")))
        .collect();
    seeds.push(Vec::new());
    seeds.push(b"TTRP".to_vec());
    let mut m = Mutator(0x5EED_F00D);
    // Raw bytes.
    for k in 0..2000 {
        let data = m.mutate(&seeds[k % seeds.len()]);
        let _ = tt_replay::read(data.as_slice());
    }
    // Mutated frames, recompressed.
    for k in 0..3000 {
        let (head, body) = &payloads[k % payloads.len()];
        let mut data = head.clone();
        data.extend(zstd::encode_all(m.mutate(body).as_slice(), 1).expect("zstd"));
        let _ = tt_replay::read(data.as_slice());
    }
}
