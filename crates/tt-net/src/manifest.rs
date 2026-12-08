//! Content manifests for the session handshake (§12.5 `ContentHandshake`).
//!
//! Two peers with different content must not start a match: they would desync on the first
//! shot. The content hash alone says *that* they differ. A [`Manifest`] also says *where*:
//! it hashes every item that reaches the sim (each resolved weapon, scheme preset,
//! environmental event, theme weather table, vehicle kind and imported map) on its own, so [`Manifest::diff`] can name
//! what is missing, extra or different.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tt_sim::checksum::checksum_of;
use tt_sim::Content;

/// What a peer has loaded, item by item.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// `tt_proto::SIM_VERSION` of the build.
    pub sim_version: u32,
    /// `Content::hash`.
    pub content_hash: u128,
    /// Item key (`weapon/bazooka`, `scheme/pro`, `effect/rain`, `themeWeather/arctic`,
    /// `vehicle/tank`, `map/twin_peaks`) →
    /// hash of its resolved form.
    pub items: BTreeMap<String, u128>,
}

impl Manifest {
    /// The manifest of loaded content. Pass the **base** content (before
    /// `Content::for_match`): the scheme travels with the match setup and each peer applies it
    /// to its own base.
    pub fn of(content: &Content) -> Manifest {
        let mut items = BTreeMap::new();
        for (_, w) in content.weapons.iter() {
            items.insert(format!("weapon/{}", w.id), checksum_of(w));
        }
        for (id, s) in &content.schemes {
            items.insert(format!("scheme/{id}"), checksum_of(s));
        }
        for e in &content.effects {
            items.insert(format!("effect/{}", e.id), checksum_of(e));
        }
        for (id, weights) in &content.theme_weather {
            items.insert(format!("themeWeather/{id}"), checksum_of(weights));
        }
        for v in &content.vehicles {
            items.insert(format!("vehicle/{}", v.id), checksum_of(v));
        }
        for (id, map) in &content.maps {
            items.insert(format!("map/{id}"), checksum_of(map));
        }
        for s in &content.craft.salvage {
            items.insert(format!("salvage/{}", s.id), checksum_of(s));
        }
        for r in &content.craft.recipes {
            items.insert(format!("recipe/{}", r.id), checksum_of(r));
        }
        Manifest {
            sim_version: tt_proto::SIM_VERSION,
            content_hash: content.hash,
            items,
        }
    }

    /// How `theirs` differs from `self` (the host's). Empty when they can play together.
    pub fn diff(&self, theirs: &Manifest) -> ManifestDiff {
        let mut d = ManifestDiff::default();
        if self.sim_version != theirs.sim_version {
            d.sim_version = Some((self.sim_version, theirs.sim_version));
        }
        for (k, v) in &self.items {
            match theirs.items.get(k) {
                None => d.missing.push(k.clone()),
                Some(w) if w != v => d.differs.push(k.clone()),
                Some(_) => {}
            }
        }
        d.extra = theirs
            .items
            .keys()
            .filter(|k| !self.items.contains_key(*k))
            .cloned()
            .collect();
        // Same items but another hash: something outside the per-item view (a format
        // change), still a mismatch.
        d.hash = self.content_hash != theirs.content_hash;
        d
    }
}

/// Where two manifests differ.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestDiff {
    /// `(host, peer)` sim versions, when they differ.
    pub sim_version: Option<(u32, u32)>,
    /// The content hashes differ.
    pub hash: bool,
    /// Items the host has and the peer lacks.
    pub missing: Vec<String>,
    /// Items the peer has and the host lacks.
    pub extra: Vec<String>,
    /// Items both have, with different values.
    pub differs: Vec<String>,
}

impl ManifestDiff {
    /// The peers can play together.
    pub fn is_empty(&self) -> bool {
        self.sim_version.is_none()
            && !self.hash
            && self.missing.is_empty()
            && self.extra.is_empty()
            && self.differs.is_empty()
    }
}

impl core::fmt::Display for ManifestDiff {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.is_empty() {
            return write!(f, "content matches");
        }
        let mut parts = Vec::new();
        if let Some((h, p)) = self.sim_version {
            parts.push(format!("sim version {p}, host has {h}"));
        }
        let list = |label: &str, v: &[String]| {
            const SHOWN: usize = 8;
            let mut s = format!(
                "{label} {}: {}",
                v.len(),
                v[..v.len().min(SHOWN)].join(", ")
            );
            if v.len() > SHOWN {
                s.push_str(&format!(", … ({} more)", v.len() - SHOWN));
            }
            s
        };
        if !self.missing.is_empty() {
            parts.push(list("missing", &self.missing));
        }
        if !self.extra.is_empty() {
            parts.push(list("not on host", &self.extra));
        }
        if !self.differs.is_empty() {
            parts.push(list("different", &self.differs));
        }
        if parts.is_empty() && self.hash {
            parts.push("content hash differs".into());
        }
        write!(f, "{}", parts.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content() -> Content {
        tt_content::load::load_dir(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../content"
        )))
        .unwrap()
        .0
    }

    #[test]
    fn identical_content_has_no_diff() {
        let c = content();
        let m = Manifest::of(&c);
        assert!(m.items.contains_key("weapon/bazooka"));
        assert!(m.items.contains_key("scheme/pro"));
        let d = m.diff(&Manifest::of(&c));
        assert!(d.is_empty(), "{d}");
        assert_eq!(d.to_string(), "content matches");
    }

    #[test]
    fn diff_names_missing_extra_and_changed_items() {
        let host = Manifest::of(&content());
        let mut peer = host.clone();
        peer.items.remove("weapon/bazooka");
        peer.items.insert("weapon/zz_custom".into(), 7);
        *peer.items.get_mut("scheme/pro").unwrap() ^= 1;
        peer.content_hash ^= 1;
        peer.sim_version += 1;
        let d = host.diff(&peer);
        assert_eq!(d.missing, ["weapon/bazooka"]);
        assert_eq!(d.extra, ["weapon/zz_custom"]);
        assert_eq!(d.differs, ["scheme/pro"]);
        assert!(d.hash);
        let text = d.to_string();
        assert!(text.contains("missing 1: weapon/bazooka"), "{text}");
        assert!(text.contains("different 1: scheme/pro"), "{text}");
        assert!(text.contains("sim version"), "{text}");
    }

    #[test]
    fn a_changed_weapon_value_shows_up_as_that_weapon() {
        let base = content();
        // A peer that edited one value in grenade.ron.
        let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../content"));
        let tmp = std::env::temp_dir().join(format!("tt-net-manifest-{}", std::process::id()));
        copy_dir(root, &tmp);
        let file = tmp.join("weapons/grenade.ron");
        let ron = std::fs::read_to_string(&file).unwrap();
        assert!(ron.contains("uses_per_turn: 1"), "fixture changed");
        std::fs::write(&file, ron.replace("uses_per_turn: 1", "uses_per_turn: 2")).unwrap();
        let other = tt_content::load::load_dir(&tmp).unwrap().0;
        std::fs::remove_dir_all(&tmp).ok();
        let d = Manifest::of(&base).diff(&Manifest::of(&other));
        assert_eq!(d.differs, ["weapon/grenade"]);
    }

    fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            let dest = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_dir(&e.path(), &dest);
            } else {
                std::fs::copy(e.path(), dest).unwrap();
            }
        }
    }
}
