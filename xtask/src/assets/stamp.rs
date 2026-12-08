// The art generator's fingerprint (#570). `cargo xtask assets` writes it beside the atlases as
// `stamp`; `tt-app`'s build script `include!`s this file and compiles the same hash in, so the
// game can tell an atlas made by older generator code and rebuild it. Std only, no crates:
// a build script includes it.

/// The files whose contents decide the generated art, relative to the workspace root.
pub const ART_INPUTS: [&str; 2] = ["xtask/src/assets", "xtask/fonts"];

/// The stamp file's name in each atlas directory.
pub const STAMP_FILE: &str = "stamp";

/// FNV-1a over every input file's path (relative, `/`-separated) and bytes, in sorted order,
/// as 16 hex digits. Line endings are normalised so a Windows checkout agrees.
pub fn art_hash(root: &std::path::Path) -> String {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    for input in ART_INPUTS {
        walk(&root.join(input), &mut files);
    }
    let mut keyed: Vec<(String, std::path::PathBuf)> = files
        .into_iter()
        .filter_map(|p| {
            let rel = p
                .strip_prefix(root)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            Some((rel, p))
        })
        .collect();
    keyed.sort();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for (rel, path) in keyed {
        eat(rel.as_bytes());
        eat(&[0]);
        let bytes = std::fs::read(&path).unwrap_or_default();
        let text = bytes
            .iter()
            .filter(|b| **b != b'\r')
            .copied()
            .collect::<Vec<u8>>();
        eat(&text);
        eat(&[0]);
    }
    format!("{h:016x}")
}
