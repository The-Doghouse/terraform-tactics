//! Any text as every kind of content file (the API accepts the same types as JSON):
//! parsed and validated, or rejected, never a panic (§13.4).
#![no_main]
use libfuzzer_sys::fuzz_target;
use tt_content::load::*;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(w) = parse_weapon(s) {
        let _ = tt_content::validate::validate_weapon(&w);
        let _ = tt_content::Content::build(&[w]);
    }
    let _ = parse_scheme(s);
    let _ = parse_vehicle(s);
    let _ = parse_effect(s);
    let _ = parse_theme(s);
    let _ = parse_map(s);
    if let Ok(t) = parse_team(s) {
        let _ = tt_content::team::validate_team(&t);
    }
});
