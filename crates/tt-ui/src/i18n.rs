//! Localization scaffolding (#69): Fluent string tables, one per language, embedded at
//! build time (`crates/tt-ui/i18n/<lang>.ftl`). [`Strings::get`] looks a key up in the
//! chosen language, then en-US, then returns the key itself, so a missing translation shows
//! English and a missing key is visible rather than blank. The language is `settings.ron`
//! `language`.

use fluent_bundle::concurrent::FluentBundle;
use fluent_bundle::{FluentArgs, FluentResource, FluentValue};
use unic_langid::LanguageIdentifier;

/// Languages with a string table: `(code, its own name)`.
pub const LANGUAGES: &[(&str, &str)] = &[("en-US", "English"), ("fr", "Français")];

/// The default (and complete) language.
pub const FALLBACK: &str = "en-US";

fn source(lang: &str) -> Option<&'static str> {
    match lang {
        "en-US" => Some(include_str!("../i18n/en-US.ftl")),
        "fr" => Some(include_str!("../i18n/fr.ftl")),
        _ => None,
    }
}

fn bundle(lang: &str) -> Option<FluentBundle<FluentResource>> {
    let src = source(lang)?;
    let id: LanguageIdentifier = lang.parse().ok()?;
    let res = FluentResource::try_new(src.to_owned()).ok()?;
    let mut b = FluentBundle::new_concurrent(vec![id]);
    // No bidi isolation marks around arguments: the HUD and egui fonts would draw them.
    b.set_use_isolating(false);
    b.add_resource(res).ok()?;
    Some(b)
}

/// One language's strings, with en-US behind it.
pub struct Strings {
    lang: String,
    chosen: Option<FluentBundle<FluentResource>>,
    fallback: Option<FluentBundle<FluentResource>>,
}

impl std::fmt::Debug for Strings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Strings").field("lang", &self.lang).finish()
    }
}

impl Clone for Strings {
    fn clone(&self) -> Self {
        Strings::new(&self.lang)
    }
}

impl Default for Strings {
    fn default() -> Self {
        Strings::new(FALLBACK)
    }
}

impl Strings {
    /// Strings for `lang` (an unknown language is en-US).
    pub fn new(lang: &str) -> Strings {
        Strings {
            lang: lang.to_owned(),
            chosen: (lang != FALLBACK).then(|| bundle(lang)).flatten(),
            fallback: bundle(FALLBACK),
        }
    }

    /// The language asked for.
    pub fn lang(&self) -> &str {
        &self.lang
    }

    /// `key` in this language, else en-US, else the key.
    pub fn get(&self, key: &str) -> String {
        self.fmt(key, &[])
    }

    /// `key` with `$name` arguments filled in.
    pub fn fmt(&self, key: &str, args: &[(&str, &str)]) -> String {
        let mut fa = FluentArgs::new();
        for (k, v) in args {
            fa.set(*k, FluentValue::from(*v));
        }
        for b in [&self.chosen, &self.fallback].into_iter().flatten() {
            if let Some(pattern) = b.get_message(key).and_then(|m| m.value()) {
                let mut errors = Vec::new();
                return b
                    .format_pattern(pattern, Some(&fa), &mut errors)
                    .into_owned();
            }
        }
        key.to_owned()
    }

    /// Whether `key` exists in `lang`'s own table (not counting the fallback).
    pub fn has(lang: &str, key: &str) -> bool {
        bundle(lang).is_some_and(|b| b.has_message(key))
    }

    /// Every message id in `lang`'s table.
    pub fn keys(lang: &str) -> Vec<String> {
        let Some(src) = source(lang) else {
            return Vec::new();
        };
        src.lines()
            .filter_map(|l| {
                let (k, _) = l.split_once('=')?;
                let k = k.trim();
                (!k.is_empty() && !l.starts_with(['#', ' '])).then(|| k.to_owned())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_falls_back_to_english_then_the_key() {
        let fr = Strings::new("fr");
        assert_eq!(fr.get("menu-play"), "Jouer");
        assert_eq!(
            fr.get("settings-display"),
            "Display",
            "untranslated: English"
        );
        assert_eq!(
            fr.get("no-such-key"),
            "no-such-key",
            "missing: the key, visibly"
        );
        let en = Strings::new("xx-unknown");
        assert_eq!(en.get("menu-quit"), "Quit");
        assert_eq!(
            Strings::default().fmt("settings-controls-hint", &[("path", "~/s.ron")]),
            "To change a key, edit ~/s.ron."
        );
    }

    #[test]
    fn every_table_parses_and_only_has_english_keys() {
        let en = Strings::keys(FALLBACK);
        assert!(en.len() > 10);
        for (lang, _) in LANGUAGES {
            assert!(bundle(lang).is_some(), "{lang} doesn't parse");
            for k in Strings::keys(lang) {
                assert!(en.contains(&k), "{lang}: {k} isn't an en-US key");
            }
        }
    }

    #[test]
    fn every_key_the_code_uses_exists_in_english() {
        // Every quoted `menu-…` / `settings-…` literal in tt-ui's sources (keys are passed
        // through helpers and arrays, so match the literals themselves).
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut used = Vec::new();
        for e in std::fs::read_dir(dir).expect("src").flatten() {
            if e.path().ends_with("i18n.rs") {
                continue;
            }
            let s = std::fs::read_to_string(e.path()).unwrap_or_default();
            for lit in s.split('"').skip(1).step_by(2) {
                let is_key = (lit.starts_with("menu-") || lit.starts_with("settings-"))
                    && lit.chars().all(|c| c.is_ascii_lowercase() || c == '-');
                if is_key {
                    used.push(lit.to_owned());
                }
            }
        }
        assert!(used.len() > 10, "{used:?}");
        let en = Strings::keys(FALLBACK);
        for k in &used {
            assert!(en.contains(k), "{k} is used but not in en-US.ftl");
        }
    }
}
