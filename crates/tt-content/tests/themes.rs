//! #41: themes are content (§6.4).

use std::path::Path;
use tt_content::load::{
    load_dir, read_effects, read_schemes, read_themes, read_vehicles, read_weapons,
};
use tt_content::theme::{Color, Theme, SHIPPED};
use tt_content::Content;
use tt_fixed::Fx;

fn repo_content() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../content"))
}

/// The repo's content without themes.
fn base() -> Content {
    let root = repo_content();
    let w = read_weapons(root).expect("weapons");
    let s = read_schemes(root).expect("schemes");
    let e = read_effects(root).expect("effects");
    let mut c = Content::build_all(&w, &s, &e).expect("build").0;
    c.add_vehicles(&read_vehicles(root).expect("vehicles"))
        .expect("vehicles");
    c
}

#[test]
fn all_shipped_themes_load_and_validate() {
    let (c, report) = load_dir(repo_content()).expect("content loads");
    assert!(report.ok, "{report:?}");
    for id in SHIPPED {
        let t = c
            .themes
            .get(id)
            .unwrap_or_else(|| panic!("missing theme {id}"));
        assert!(!t.layers.is_empty(), "{id}: no parallax layers");
        assert!(t.materials.contains_key("soil") && t.materials.contains_key("rock"));
    }
    assert_eq!(c.themes.len(), SHIPPED.len());
    // Volcanic maps favour eruptions; arctic maps never erupt.
    assert!(c.theme_weather["volcanic"]["eruption"] > Fx::ONE);
    assert_eq!(c.theme_weather["arctic"]["eruption"], Fx::ZERO);
}

#[test]
fn bad_themes_are_rejected_with_paths() {
    let mut themes = read_themes(repo_content()).expect("themes");
    let t = &mut themes[0];
    t.sky.top = Color("blue".into());
    t.weather.insert("no_such_event".into(), 2.0);
    let soil = t.materials["soil"].clone();
    t.materials.insert("cheese".into(), soil);
    t.layers[0].parallax = 0.9; // later layers are nearer, so this breaks the order
    let err = base().add_themes(&themes).expect_err("must fail");
    let msg = format!("{err:?}");
    for path in [
        "sky.top",
        "weather.no_such_event",
        "materials.cheese",
        "layers[1].parallax",
    ] {
        assert!(msg.contains(path), "{path} not reported in {msg}");
    }
}

#[test]
fn only_weather_reaches_the_hash() {
    let with = |edit: &dyn Fn(&mut Vec<Theme>)| {
        let mut themes = read_themes(repo_content()).expect("themes");
        edit(&mut themes);
        let mut c = base();
        c.add_themes(&themes).expect("valid");
        // load_dir adds the imported maps next.
        c.add_maps(&tt_content::load::read_maps(repo_content()).expect("maps"))
            .expect("maps");
        // Then crafting (ADR 0005).
        c.add_crafting(
            &tt_content::load::read_salvage(repo_content()).expect("salvage"),
            &tt_content::load::read_recipes(repo_content()).expect("recipes"),
        )
        .expect("crafting");
        // Then leaders (#715).
        c.add_leaders(&tt_content::load::read_leaders(repo_content()).expect("leaders"))
            .expect("leaders");
        c.hash
    };
    let shipped = with(&|_| {});
    assert_eq!(shipped, load_dir(repo_content()).expect("load").0.hash);
    assert_ne!(shipped, base().hash, "shipped weather is hashed");
    let recoloured = with(&|t| t[0].sky.top = Color("#000000".into()));
    assert_eq!(recoloured, shipped, "presentation must not change the hash");
    let reweighted = with(&|t| {
        t[0].weather.insert("rain".into(), 9.0);
    });
    assert_ne!(reweighted, shipped, "weather must change the hash");
}
