//! The player's files: `settings.ron`, saved replays, editor saves (#370).
//!
//! Native builds read and write `~/.terraform-tactics/` ([`data_dir`]). The browser has no
//! file system, so there every path under [`data_dir`] is a `localStorage` key holding the
//! file. Text stays readable text (`settings.ron` is the same RON). Binary files (replays,
//! PNG masks) are base64. Each entry also records when it was written, so listings can
//! sort newest first. When the quota (about 5 MB) is full, the oldest file in the same
//! directory makes room. [`download`] hands the player a copy as a browser download.
//!
//! Callers keep using paths, so the game code is the same on both targets.

use std::io;
use std::path::{Path, PathBuf};

/// One stored file in a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Its path (under the listed directory).
    pub path: PathBuf,
    /// When it was last written, in seconds since the Unix epoch (0 if unknown).
    pub modified: u64,
}

/// Where the player's files live: `~/.terraform-tactics` natively (the current directory if
/// there is no home), and a `localStorage` namespace in the browser.
pub fn data_dir() -> PathBuf {
    if cfg!(target_arch = "wasm32") {
        return PathBuf::from("/terraform-tactics");
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
        .join(".terraform-tactics")
}

/// Read a file.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    imp::read(path)
}

/// Read a UTF-8 file.
pub fn read_to_string(path: &Path) -> io::Result<String> {
    String::from_utf8(read(path)?).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Write a file, creating its directory.
pub fn write(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    imp::write(path, bytes.as_ref())
}

/// Delete a file (missing is fine).
pub fn remove(path: &Path) -> io::Result<()> {
    imp::remove(path)
}

/// The files directly in `dir`, in no particular order (a missing directory is empty).
pub fn list(dir: &Path) -> io::Result<Vec<Entry>> {
    imp::list(dir)
}

/// Offer `bytes` to the player as a download named `name` (browser only; natively the
/// files are already on disk, so this is `Unsupported`).
pub fn download(name: &str, bytes: &[u8]) -> io::Result<()> {
    imp::download(name, bytes)
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use super::Entry;
    use std::io;
    use std::path::Path;

    pub fn read(path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, bytes)
    }

    pub fn remove(path: &Path) -> io::Result<()> {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    }

    pub fn list(dir: &Path) -> io::Result<Vec<Entry>> {
        let rd = match std::fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(rd
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| Entry {
                modified: e
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs()),
                path: e.path(),
            })
            .collect())
    }

    pub fn download(_name: &str, _bytes: &[u8]) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use super::{decode, encode, Entry};
    use std::io;
    use std::path::{Path, PathBuf};
    use wasm_bindgen::JsCast;

    fn store() -> io::Result<web_sys::Storage> {
        web_sys::window()
            .and_then(|w| w.local_storage().ok().flatten())
            .ok_or_else(|| io::Error::other("localStorage is unavailable"))
    }

    fn key(path: &Path) -> String {
        path.to_string_lossy().replace('\\', "/")
    }

    fn now() -> u64 {
        (js_sys::Date::now() / 1000.0) as u64
    }

    pub fn read(path: &Path) -> io::Result<Vec<u8>> {
        let v = store()?
            .get_item(&key(path))
            .ok()
            .flatten()
            .ok_or(io::ErrorKind::NotFound)?;
        decode(&v)
            .map(|(_, b)| b)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "corrupt entry"))
    }

    pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
        let s = store()?;
        let value = encode(now(), bytes);
        // Full: drop the oldest other file in the same directory and try again.
        for _ in 0..32 {
            if s.set_item(&key(path), &value).is_ok() {
                return Ok(());
            }
            let dir = path.parent().unwrap_or(Path::new(""));
            let oldest = list(dir)?
                .into_iter()
                .filter(|e| e.path != path)
                .min_by_key(|e| e.modified);
            match oldest {
                Some(e) => remove(&e.path)?,
                None => break,
            }
        }
        Err(io::Error::other("browser storage is full"))
    }

    pub fn remove(path: &Path) -> io::Result<()> {
        store()?
            .remove_item(&key(path))
            .map_err(|_| io::Error::other("localStorage remove failed"))
    }

    pub fn list(dir: &Path) -> io::Result<Vec<Entry>> {
        let s = store()?;
        let prefix = format!("{}/", key(dir).trim_end_matches('/'));
        let n = s.length().unwrap_or(0);
        let mut out = Vec::new();
        for i in 0..n {
            let Some(k) = s.key(i).ok().flatten() else {
                continue;
            };
            let Some(rest) = k.strip_prefix(&prefix) else {
                continue;
            };
            if rest.contains('/') {
                continue;
            }
            let modified = s
                .get_item(&k)
                .ok()
                .flatten()
                .and_then(|v| decode(&v))
                .map_or(0, |(t, _)| t);
            out.push(Entry {
                path: PathBuf::from(k),
                modified,
            });
        }
        Ok(out)
    }

    pub fn download(name: &str, bytes: &[u8]) -> io::Result<()> {
        let fail = |what: &str| io::Error::other(format!("download: {what}"));
        let array = js_sys::Uint8Array::from(bytes);
        let parts = js_sys::Array::of1(&array);
        let blob = web_sys::Blob::new_with_u8_array_sequence(&parts).map_err(|_| fail("blob"))?;
        let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(|_| fail("url"))?;
        let doc = web_sys::window()
            .and_then(|w| w.document())
            .ok_or_else(|| fail("no document"))?;
        let a: web_sys::HtmlAnchorElement = doc
            .create_element("a")
            .map_err(|_| fail("anchor"))?
            .dyn_into()
            .map_err(|_| fail("anchor"))?;
        a.set_href(&url);
        a.set_download(name);
        a.click();
        let _ = web_sys::Url::revoke_object_url(&url);
        Ok(())
    }
}

/// A stored value: `<unix secs> t:<text>` for UTF-8, `<unix secs> b:<base64>` otherwise.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn encode(modified: u64, bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => format!("{modified} t:{text}"),
        Err(_) => format!("{modified} b:{}", base64_encode(bytes)),
    }
}

/// The inverse of [`encode`]: `(modified, bytes)`.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn decode(value: &str) -> Option<(u64, Vec<u8>)> {
    let (t, rest) = value.split_once(' ')?;
    let t = t.parse().ok()?;
    if let Some(text) = rest.strip_prefix("t:") {
        Some((t, text.as_bytes().to_vec()))
    } else {
        Some((t, base64_decode(rest.strip_prefix("b:")?)?))
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding.
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if i <= c.len() {
                out.push(B64[(n >> shift & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Decode [`base64_encode`]'s output (`None` if malformed).
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=').as_bytes();
    let val = |c: u8| B64.iter().position(|&b| b == c).map(|v| v as u32);
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for c in s.chunks(4) {
        if c.len() == 1 {
            return None;
        }
        let mut n = 0;
        for (i, &ch) in c.iter().enumerate() {
            n |= val(ch)? << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if c.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if c.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_every_length() {
        for len in 0..40 {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let s = base64_encode(&bytes);
            assert_eq!(s.len() % 4, 0);
            assert_eq!(base64_decode(&s).as_deref(), Some(&bytes[..]), "{s}");
        }
        assert_eq!(base64_encode(b"Man"), "TWFu");
        assert_eq!(base64_encode(b"Ma"), "TWE=");
        assert_eq!(base64_decode("T"), None);
        assert_eq!(base64_decode("T!=="), None);
    }

    #[test]
    fn stored_values_keep_text_readable() {
        let v = encode(7, b"(language: \"fr\")");
        assert_eq!(v, "7 t:(language: \"fr\")");
        assert_eq!(decode(&v), Some((7, b"(language: \"fr\")".to_vec())));
        let bin = [0xff, 0, 0x80];
        let v = encode(9, &bin);
        assert!(v.starts_with("9 b:"));
        assert_eq!(decode(&v), Some((9, bin.to_vec())));
    }

    #[test]
    fn native_files_round_trip() {
        let dir = std::env::temp_dir().join(format!("tt-storage-{}", std::process::id()));
        let f = dir.join("sub").join("a.bin");
        write(&f, [1u8, 2, 3]).expect("write");
        assert_eq!(read(&f).expect("read"), vec![1, 2, 3]);
        let l = list(&dir.join("sub")).expect("list");
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].path, f);
        assert!(l[0].modified > 0);
        remove(&f).expect("remove");
        remove(&f).expect("missing is fine");
        assert!(list(&dir.join("nope")).expect("missing dir").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
