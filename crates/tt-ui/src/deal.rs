//! Quick Match deals three battles (#690): each a map type, theme, scheme preset and
//! modifier roll on its own seed. The player picks one (Enter takes the first), rerolls a
//! card, or copies its battle code to play the same setup again from Custom match.
//!
//! The deal is weighted away from what was played lately (`settings.ron`
//! `recent_battles`), and the three cards never share a map type or a preset, so every
//! map type and preset gets seen. Menu-side only: the match is built from the picked
//! setup like any other.

use crate::menu::Catalog;

/// How many recent battles the deal steers away from.
pub const RECENT: usize = 12;

/// One battle on offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Battle {
    /// Scheme preset id.
    pub scheme: String,
    /// Map type (or imported map) id.
    pub map: String,
    /// Theme id.
    pub theme: String,
    /// `small` … `huge`.
    pub size: String,
    /// Modifiers rolled from the seed, 0–3.
    pub modifiers: u8,
    /// Match seed.
    pub seed: u64,
}

fn splitmix(x: &mut u64) -> u64 {
    *x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The size's letter in a code.
fn size_letter(s: &str) -> char {
    match s {
        "medium" => 'm',
        "large" => 'l',
        "huge" => 'h',
        _ => 's',
    }
}

const B36: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

fn base36(mut n: u64) -> String {
    let mut out = Vec::new();
    loop {
        out.push(B36[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

impl Battle {
    /// The battle code: `scheme.map.theme.<size><modifiers>.<seed in base 36>`, e.g.
    /// `pro.cavern.arctic.s1.k3f9`. Paste it into Custom match to play this again.
    pub fn code(&self) -> String {
        format!(
            "{}.{}.{}.{}{}.{}",
            self.scheme,
            self.map,
            self.theme,
            size_letter(&self.size),
            self.modifiers.min(3),
            base36(self.seed)
        )
    }

    /// Read a battle code back (`None` if it isn't one). Ids aren't checked against the
    /// catalog here.
    pub fn parse(code: &str) -> Option<Battle> {
        let parts: Vec<&str> = code.trim().split('.').collect();
        let [scheme, map, theme, sm, seed] = parts.as_slice() else {
            return None;
        };
        let ok = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        };
        if !(ok(scheme) && ok(map) && ok(theme)) {
            return None;
        }
        let mut sm = sm.chars();
        let size = match sm.next()? {
            's' => "small",
            'm' => "medium",
            'l' => "large",
            'h' => "huge",
            _ => return None,
        };
        let modifiers = sm.next()?.to_digit(10)? as u8;
        if sm.next().is_some() || modifiers > 3 {
            return None;
        }
        let seed = u64::from_str_radix(&seed.to_ascii_lowercase(), 36).ok()?;
        Some(Battle {
            scheme: (*scheme).into(),
            map: (*map).into(),
            theme: (*theme).into(),
            size: size.into(),
            modifiers,
            seed,
        })
    }

    /// The `recent_battles` entry for this battle.
    pub fn recent_key(&self) -> String {
        format!("{}/{}", self.scheme, self.map)
    }
}

/// Pick from `items` weighted away from what `recent` shows (each recent use of an item
/// divides its weight), skipping `taken`.
fn pick<'a>(
    x: &mut u64,
    items: &'a [String],
    used: impl Fn(&str) -> usize,
    taken: &[&str],
) -> Option<&'a String> {
    let w: Vec<u64> = items
        .iter()
        .map(|i| {
            if taken.contains(&i.as_str()) {
                0
            } else {
                1000 / (1 + 2 * used(i) as u64)
            }
        })
        .collect();
    let total: u64 = w.iter().sum();
    if total == 0 {
        return items.first();
    }
    let mut r = splitmix(x) % total;
    for (i, wi) in items.iter().zip(&w) {
        if r < *wi {
            return Some(i);
        }
        r -= wi;
    }
    items.last()
}

/// One battle from `x`, avoiding the maps and schemes in `taken`.
fn battle(
    x: &mut u64,
    cat: &Catalog,
    recent: &[String],
    size: &str,
    modifiers: u8,
    taken: (&[&str], &[&str]),
) -> Battle {
    let schemes: Vec<String> = cat.schemes.iter().map(|(id, _)| id.clone()).collect();
    let in_recent = |part: usize| {
        move |id: &str| {
            recent
                .iter()
                .filter(|r| r.split('/').nth(part) == Some(id))
                .count()
        }
    };
    let scheme = pick(x, &schemes, in_recent(0), taken.0)
        .cloned()
        .unwrap_or_else(|| "intermediate".into());
    let map = pick(x, &cat.maps, in_recent(1), taken.1)
        .cloned()
        .unwrap_or_else(|| "wildlands".into());
    // A preset made for one map type plays on it (#530: forts on forts).
    let map = if scheme == "forts" && cat.maps.iter().any(|m| m == "forts") {
        "forts".into()
    } else {
        map
    };
    let theme = if cat.themes.is_empty() {
        "grassland".into()
    } else {
        cat.themes[(splitmix(x) % cat.themes.len() as u64) as usize].clone()
    };
    Battle {
        scheme,
        map,
        theme,
        size: size.into(),
        modifiers,
        seed: (splitmix(x) >> 40) + 1,
    }
}

/// Three battles from `entropy`: different map types and presets, weighted away from
/// `recent` (`scheme/map` entries, newest last).
pub fn deal(
    entropy: u64,
    cat: &Catalog,
    recent: &[String],
    size: &str,
    modifiers: u8,
) -> [Battle; 3] {
    let mut x = entropy ^ 0x6465_616c; // "deal"
    let a = battle(&mut x, cat, recent, size, modifiers, (&[], &[]));
    let b = battle(
        &mut x,
        cat,
        recent,
        size,
        modifiers,
        (&[a.scheme.as_str()], &[a.map.as_str()]),
    );
    let c = battle(
        &mut x,
        cat,
        recent,
        size,
        modifiers,
        (
            &[a.scheme.as_str(), b.scheme.as_str()],
            &[a.map.as_str(), b.map.as_str()],
        ),
    );
    [a, b, c]
}

/// A new battle for card `i` of `hand`, from `entropy`, unlike the other two cards.
pub fn reroll(hand: &mut [Battle; 3], i: usize, entropy: u64, cat: &Catalog, recent: &[String]) {
    let mut x = entropy ^ 0x7265_726f_6c6c; // "reroll"
    let others: Vec<&Battle> = hand
        .iter()
        .enumerate()
        .filter(|(j, _)| *j != i)
        .map(|(_, b)| b)
        .collect();
    // The card's own map and scheme too, so a reroll always changes something.
    let schemes: Vec<&str> = others
        .iter()
        .map(|b| b.scheme.as_str())
        .chain([hand[i].scheme.as_str()])
        .collect();
    let maps: Vec<&str> = others
        .iter()
        .map(|b| b.map.as_str())
        .chain([hand[i].map.as_str()])
        .collect();
    let new = battle(
        &mut x,
        cat,
        recent,
        &hand[i].size,
        hand[i].modifiers,
        (&schemes, &maps),
    );
    hand[i] = new;
}

/// `recent` with `b` played: newest last, at most [`RECENT`].
pub fn remember(recent: &mut Vec<String>, b: &Battle) {
    recent.push(b.recent_key());
    let over = recent.len().saturating_sub(RECENT);
    recent.drain(..over);
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn catalog() -> Catalog {
        Catalog {
            schemes: [
                "beginner",
                "intermediate",
                "pro",
                "shopper",
                "crazy_crates",
                "artillery",
                "darkside",
                "vehicles_only",
                "survivor",
                "blast_zone",
            ]
            .iter()
            .map(|s| (s.to_string(), s.to_string()))
            .collect(),
            maps: [
                "wildlands",
                "classic_hills",
                "multi_island",
                "cavern",
                "tunnels",
                "floating_platforms",
                "sky_arena",
                "canyon",
                "maze",
                "ice_shelf",
                "volcano",
                "twin_peaks",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            themes: vec!["grassland".into(), "arctic".into(), "desert".into()],
        }
    }

    #[test]
    fn deals_cover_the_maps_and_presets_and_never_repeat_within_a_hand() {
        let cat = catalog();
        let (mut maps, mut schemes) = (
            std::collections::BTreeSet::new(),
            std::collections::BTreeSet::new(),
        );
        let mut recent = Vec::new();
        for n in 0..50u64 {
            let hand = deal(n.wrapping_mul(0x1234_5678_9abc), &cat, &recent, "small", 1);
            assert_ne!(hand[0].map, hand[1].map);
            assert_ne!(hand[1].map, hand[2].map);
            assert_ne!(hand[0].map, hand[2].map);
            assert_ne!(hand[0].scheme, hand[1].scheme);
            assert_ne!(hand[1].scheme, hand[2].scheme);
            for b in &hand {
                maps.insert(b.map.clone());
                schemes.insert(b.scheme.clone());
            }
            remember(&mut recent, &hand[0]);
        }
        assert!(maps.len() >= 8, "{maps:?}");
        assert!(schemes.len() >= 6, "{schemes:?}");
        assert_eq!(recent.len(), RECENT);
        assert_eq!(
            deal(7, &cat, &[], "small", 1),
            deal(7, &cat, &[], "small", 1)
        );
    }

    #[test]
    fn recent_battles_come_up_less() {
        let cat = catalog();
        let recent: Vec<String> = (0..RECENT).map(|_| "pro/cavern".to_string()).collect();
        let hits = (0..300u64)
            .filter(|n| deal(*n * 7919, &cat, &recent, "small", 1)[0].map == "cavern")
            .count();
        assert!(hits < 300 / 12 / 2, "cavern came first {hits} times in 300");
    }

    #[test]
    fn a_reroll_changes_the_card_and_keeps_the_hand_distinct() {
        let cat = catalog();
        let mut hand = deal(42, &cat, &[], "medium", 2);
        let was = hand[1].clone();
        reroll(&mut hand, 1, 99, &cat, &[]);
        assert_ne!(hand[1].map, was.map);
        assert_ne!(hand[1].scheme, was.scheme);
        assert_ne!(hand[1].map, hand[0].map);
        assert_ne!(hand[1].map, hand[2].map);
        assert_eq!((hand[1].size.as_str(), hand[1].modifiers), ("medium", 2));
    }

    #[test]
    fn battle_codes_round_trip() {
        let cat = catalog();
        for b in deal(5, &cat, &[], "large", 3) {
            let code = b.code();
            assert_eq!(Battle::parse(&code), Some(b.clone()), "{code}");
            assert!(Battle::parse(&code.to_uppercase()).is_none());
        }
        assert_eq!(
            Battle::parse(" pro.cavern.arctic.s1.k3f9 ").map(|b| b.seed),
            Some(u64::from_str_radix("k3f9", 36).unwrap())
        );
        for bad in [
            "",
            "pro.cavern",
            "pro.cavern.arctic.x1.k3",
            "pro.cavern.arctic.s9.k3",
            "P!.a.b.s1.1",
        ] {
            assert_eq!(Battle::parse(bad), None, "{bad}");
        }
    }
}
