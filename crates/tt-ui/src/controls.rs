//! The controls card (#266): every action with its keys, generated from the player's
//! bindings, so it stays right after rebinding. H shows it; it opens by itself on the first
//! local human turn until dismissed (`Settings::seen_controls`).

use crate::hud::key_label;
use crate::input::{Action, Bindings};

/// One card row per line: `(what it does, its keys)`. Actions without a key are left out;
/// numbered families (`Digit1` … `Digit9`, `F1` … `F12`, fuse 1–5) are one row.
pub fn controls_card(b: &Bindings) -> Vec<(&'static str, String)> {
    use Action::*;
    let keys = |a: Action| -> Vec<String> {
        b.0.get(&a)
            .map(|k| k.iter().map(|k| key_label(&k.0)).collect())
            .unwrap_or_default()
    };
    // The first key only: the card is for finding a key, and alternates crowd it.
    let one = |a: Action| keys(a).into_iter().next().unwrap_or_default();
    let range = |first: Action, last: Action| {
        let (f, l) = (keys(first), keys(last));
        match (f.first(), l.first()) {
            (Some(f), Some(l)) => format!("{f}-{l}"),
            _ => String::new(),
        }
    };
    let rows: Vec<(&'static str, String)> = vec![
        ("Walk", format!("{} / {}", one(WalkLeft), one(WalkRight))),
        ("Aim", format!("{} / {}", one(AimUp), one(AimDown))),
        ("Fine aim / careful step (hold)", one(Fine)),
        ("Jump (twice: backflip)", one(Jump)),
        ("Back-jump", one(BackJump)),
        ("Fire (hold to charge)", one(Fire)),
        ("Fuse seconds (timed weapons)", range(Fuse(1), Fuse(5))),
        ("Weapon grid", one(WeaponGrid)),
        ("Weapon category", range(Category(1), Category(9))),
        (
            "Previous / next weapon",
            format!("{} / {}", one(PrevWeapon), one(NextWeapon)),
        ),
        ("Quick weapon slots", range(QuickSlot(0), QuickSlot(11))),
        ("Target cursor (hold + arrows)", one(Cursor)),
        (
            "Next enemy as target",
            format!(
                "{}+{}",
                keys(Cursor).first().cloned().unwrap_or_default(),
                one(WeaponGrid)
            ),
        ),
        ("Enter / leave vehicle", one(ToggleVehicle)),
        (
            "Drive (riding)",
            format!(
                "{} {} {} {}",
                one(VehicleUp),
                one(VehicleLeft),
                one(VehicleDown),
                one(VehicleRight)
            ),
        ),
        ("Centre on your worm", one(CenterCamera)),
        (
            "Zoom in / out",
            format!("{} / {}", one(ZoomIn), one(ZoomOut)),
        ),
        ("Whole-map view", one(MapView)),
        ("Pick your worm (manual select)", one(CycleOwnWorms)),
        ("Trajectory hint (some schemes)", one(ToggleTrajectory)),
        ("Chat", one(Chat)),
        ("Bookmark the replay", one(Bookmark)),
        ("Pause", one(Pause)),
        ("This card", one(Help)),
    ];
    rows.into_iter()
        .filter(|(_, k)| {
            !k.trim().is_empty()
                && !k
                    .trim_matches(|c| c == '/' || c == ' ' || c == '+')
                    .is_empty()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_follows_the_bindings() {
        let mut b = Bindings::default();
        let card = controls_card(&b);
        let get = |c: &[(&str, String)], what: &str| {
            c.iter().find(|(w, _)| *w == what).map(|(_, k)| k.clone())
        };
        assert_eq!(
            get(&card, "Fire (hold to charge)").as_deref(),
            Some("Space")
        );
        assert_eq!(
            get(&card, "Fuse seconds (timed weapons)").as_deref(),
            Some("1-5")
        );
        assert_eq!(get(&card, "Quick weapon slots").as_deref(), Some("F1-F12"));
        assert_eq!(get(&card, "This card").as_deref(), Some("H"));
        b.0.insert(Action::Fire, vec!["KeyF".into()]);
        b.0.insert(Action::Bookmark, vec![]);
        let card = controls_card(&b);
        assert_eq!(
            get(&card, "Fire (hold to charge)").as_deref(),
            Some("F"),
            "rebinding shows"
        );
        assert_eq!(
            get(&card, "Bookmark the replay"),
            None,
            "unbound rows are left out"
        );
        assert!(card.len() > 15);
    }
}
