//! Stable smoke fuzzing (#71): mutated content files must give an error, never a panic, in
//! parsing and validation. The cargo-fuzz target `content_ron` (`fuzz/`) runs the same body
//! under libFuzzer nightly.

use std::path::Path;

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
    /// Text-aware mutations: numbers, punctuation and identifiers are where RON breaks.
    fn mutate(&mut self, base: &str) -> String {
        let mut b: Vec<char> = base.chars().collect();
        const TOKENS: &[&str] = &[
            "-1",
            "0",
            "1e308",
            "-1e308",
            "NaN",
            "inf",
            "4294967296",
            "18446744073709551616",
            "(",
            ")",
            "[",
            "]",
            ",",
            ":",
            "\"",
            "None",
            "Some(",
            "Limited(0)",
            "\u{0}",
            "",
        ];
        for _ in 0..1 + self.below(3) {
            if b.is_empty() {
                break;
            }
            let i = self.below(b.len());
            match self.below(4) {
                0 => {
                    let t = TOKENS[self.below(TOKENS.len())];
                    let end = (i + self.below(6)).min(b.len());
                    b.splice(i..end, t.chars());
                }
                1 => {
                    b.remove(i);
                }
                2 => {
                    let j = self.below(b.len());
                    let (lo, hi) = (i.min(j), i.max(j).min(lo_cap(i.min(j), b.len())));
                    let span: Vec<char> = b[lo..hi].to_vec();
                    b.splice(hi..hi, span);
                }
                _ => b[i] = char::from(self.next() as u8 & 0x7f),
            }
        }
        b.into_iter().collect()
    }
}

fn lo_cap(lo: usize, len: usize) -> usize {
    (lo + 64).min(len)
}

fn files(kind: &str) -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../content")
        .join(kind);
    let mut out = Vec::new();
    for e in std::fs::read_dir(&dir).expect(kind).flatten() {
        let p = e.path();
        let f = if p.is_dir() { p.join("team.ron") } else { p };
        if f.extension().is_some_and(|x| x == "ron") {
            if let Ok(s) = std::fs::read_to_string(&f) {
                out.push(s);
            }
        }
    }
    out
}

/// A content directory and how to parse (and validate) one of its files.
type Kind = (&'static str, fn(&str));

#[test]
fn mutated_content_files_are_errors_not_panics() {
    use tt_content::load::*;
    let mut m = Mutator(0xC0_47E7);
    let kinds: [Kind; 7] = [
        ("weapons", |s| {
            if let Ok(w) = parse_weapon(s) {
                let _ = tt_content::validate::validate_weapon(&w);
            }
        }),
        ("schemes", |s| drop(parse_scheme(s))),
        ("vehicles", |s| drop(parse_vehicle(s))),
        ("effects", |s| drop(parse_effect(s))),
        ("themes", |s| drop(parse_theme(s))),
        ("maps", |s| drop(parse_map(s))),
        ("teams", |s| {
            if let Ok(t) = parse_team(s) {
                let _ = tt_content::team::validate_team(&t);
            }
        }),
    ];
    for (kind, run) in kinds {
        let seeds = files(kind);
        assert!(!seeds.is_empty(), "{kind}");
        for k in 0..600 {
            run(&m.mutate(&seeds[k % seeds.len()]));
        }
    }
}

#[test]
fn content_built_from_mutated_weapons_and_schemes_is_an_error_not_a_panic() {
    // Resolution (decimal → Fx, overrides, scheme rules) on hostile numbers, as the API's
    // POST /weapons and /schemes would feed it.
    use tt_content::load::*;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    let weapons = read_weapons(&root).expect("weapons");
    let (full, _) = load_dir(&root).expect("content");
    let wsrc = files("weapons");
    let ssrc = files("schemes");
    let mut m = Mutator(0xB01D_FACE);
    let (mut built, mut resolved) = (0, 0);
    for k in 0..150 {
        if let Ok(w) = parse_weapon(&m.mutate(&wsrc[k % wsrc.len()])) {
            built += 1;
            let mut ws = weapons.clone();
            match ws.iter_mut().find(|x| x.id == w.id) {
                Some(slot) => *slot = w,
                None => ws.push(w),
            }
            let _ = tt_content::Content::build(&ws);
        }
        if let Ok(s) = parse_scheme(&m.mutate(&ssrc[k % ssrc.len()])) {
            // Resolved against everything shipped, as a match or the API would.
            if full.for_match(&s, None).is_ok() {
                resolved += 1;
            }
        }
    }
    // Enough mutants survive parsing for this to test resolution, not just the parser.
    assert!(
        built > 15 && resolved > 15,
        "built {built}, resolved {resolved}"
    );
}
