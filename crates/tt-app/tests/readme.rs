//! The README stays in step with the game (#199): every default key, every command-line flag,
//! and its example scheme and settings file are checked here.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn readme() -> String {
    std::fs::read_to_string(root().join("README.md")).expect("README.md")
}

/// The ```ron block of the README that contains `marker`.
fn ron_block(readme: &str, marker: &str) -> String {
    readme
        .split("```ron")
        .skip(1)
        .map(|b| b.split("```").next().unwrap_or_default())
        .find(|b| b.contains(marker))
        .unwrap_or_else(|| panic!("no ```ron block with {marker}"))
        .to_string()
}

/// `"--flag"` literals in a source file's argument parser.
fn flags(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in src.split("\"--").skip(1) {
        let name: String = part
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        if !name.is_empty() && part[name.len()..].starts_with('"') {
            out.push(format!("--{name}"));
        }
    }
    out.sort();
    out.dedup();
    out
}

#[test]
fn every_command_line_flag_is_documented() {
    let r = readme();
    for file in ["crates/tt-app/src/main.rs", "crates/tt-server/src/main.rs"] {
        let src = std::fs::read_to_string(root().join(file)).expect(file);
        let found = flags(&src);
        assert!(found.len() > 5, "{file}: parsed {found:?}");
        for f in found {
            if f == "--help" {
                continue;
            }
            // As a whole word (so `--ai` isn't satisfied by `--ai-level`).
            let documented = r.match_indices(&f).any(|(i, _)| {
                r[i + f.len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '-'))
            });
            assert!(documented, "{file}: {f} is not in README.md");
        }
    }
}

#[test]
fn every_default_key_is_documented() {
    let r = readme();
    let ron = tt_ui::input::Settings::default().to_ron().expect("ron");
    let bindings = ron.split("quick_slots").next().unwrap_or_default();
    for key in bindings.split('"').skip(1).step_by(2) {
        // Ranges are written as `Digit1` … `Digit9` and `F1` … `F12`.
        let doc = match key {
            k if k.starts_with("Digit") => "`Digit1` … `Digit9`".to_string(),
            k if k.starts_with('F') && k[1..].chars().all(|c| c.is_ascii_digit()) => {
                "`F1` … `F12`".to_string()
            }
            k => format!("`{k}`"),
        };
        assert!(r.contains(&doc), "default key {key} is not in README.md");
    }
}

#[test]
fn the_example_settings_file_parses() {
    let src = ron_block(&readme(), "bindings:");
    let s = tt_ui::input::Settings::from_ron(&src).expect("README settings example");
    assert_eq!(s.quick_slots.first(), Some(&Some("bazooka".to_string())));
}

#[test]
fn the_example_scheme_loads() {
    // Load the shipped content plus the README's scheme, as a player would add it.
    let src = ron_block(&readme(), "Scheme(");
    let dir = std::env::temp_dir().join(format!("tt-readme-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&root().join("content"), &dir);
    std::fs::write(dir.join("schemes/my_rules.ron"), src).expect("write");
    let (base, _) = tt_content::load::load_dir(&dir).expect("content with the example");
    let c = base
        .for_preset("my_rules")
        .expect("the README scheme resolves");
    assert!(c.scheme.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("mkdir");
    for e in std::fs::read_dir(from).expect("read_dir").flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).expect("copy");
        }
    }
}

#[test]
fn every_bound_ui_action_has_a_handler() {
    // #257: a documented key that does nothing is a bug. An action with a default key that
    // the mapper turns into a same-named `UiAction` must be handled somewhere in the app
    // (or by the weapon grid).
    let input =
        std::fs::read_to_string(root().join("crates/tt-ui/src/input.rs")).expect("input.rs");
    let ui_enum = input
        .split("pub enum UiAction {")
        .nth(1)
        .and_then(|s| s.split("\n}").next())
        .expect("UiAction enum");
    let variants: Vec<String> = ui_enum
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with("//") && !l.is_empty())
        .map(|l| {
            l.chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
        })
        .filter(|n| !n.is_empty())
        .collect();
    let mut handlers = String::new();
    for f in [
        "crates/tt-app/src/main.rs",
        "crates/tt-app/src/game.rs",
        "crates/tt-ui/src/weapon_grid.rs",
    ] {
        handlers += &std::fs::read_to_string(root().join(f)).expect(f);
    }
    let settings = tt_ui::input::Settings::default();
    let mut checked = 0;
    for (action, keys) in &settings.bindings.0 {
        if keys.is_empty() {
            continue;
        }
        let name: String = format!("{action:?}")
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if !variants.contains(&name) {
            continue; // a held button or a sim command, not a UI action
        }
        checked += 1;
        assert!(
            handlers.contains(&format!("UiAction::{name}")),
            "{name} has a default key but nothing handles UiAction::{name}"
        );
    }
    assert!(checked > 5, "checked only {checked}");
}
