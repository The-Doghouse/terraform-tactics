//! The controls card (#266): every action with its keys, generated from the player's
//! bindings, so it stays right after rebinding. H shows it; it opens by itself on the first
//! local human turn until dismissed (`Settings::seen_controls`).

use crate::hud::key_label;
use crate::input::{Action, Bindings};
use glam::Vec2;
use tt_render::hud::HudBatch;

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
        ("Jump (twice: high jump)", one(Jump)),
        ("Back-jump", one(BackJump)),
        ("Fire (hold to charge)", one(Fire)),
        // Pointing aims and the buttons fire and pick (#522); not rebindable.
        ("Aim and fire with the mouse", "Point + L-click".to_owned()),
        ("Fuse seconds (timed weapons)", range(Fuse(1), Fuse(5))),
        ("Weapon grid", one(WeaponGrid)),
        ("Weapon wheel", "R-click".to_owned()),
        ("Weapon category", range(Category(1), Category(9))),
        (
            "Previous / next weapon",
            format!("{} / {}", one(PrevWeapon), one(NextWeapon)),
        ),
        ("Last weapon (swap back)", one(LastWeapon)),
        (
            "Quick weapon slots (in the grid: pin one)",
            range(QuickSlot(0), QuickSlot(9)),
        ),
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
        ("Centre on your mole", one(CenterCamera)),
        (
            "Zoom in / out",
            format!("{} / {}", one(ZoomIn), one(ZoomOut)),
        ),
        ("Whole-map view", one(MapView)),
        ("Pick your mole (manual select)", one(CycleOwnWorms)),
        ("Trajectory hint (some schemes)", one(ToggleTrajectory)),
        ("Chat", one(Chat)),
        ("Emote: wave, laugh, point, dance", one(Emote)),
        ("Craft from your materials", one(Craft)),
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

/// What a piece of card text is, so the app can colour it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardRole {
    /// "CONTROLS".
    Title,
    /// What an action does (one line of it: long labels wrap).
    Label,
    /// The keys for it.
    Keys,
    /// The hint at the bottom.
    Footer,
}

/// One piece of text on the card: `pos` is its top-left corner, `size` its cap height.
#[derive(Clone, Debug, PartialEq)]
pub struct CardText {
    /// What it is.
    pub role: CardRole,
    /// The text.
    pub text: String,
    /// Top-left corner, screen px.
    pub pos: Vec2,
    /// Cap height, px (never under [`crate::hud::MIN_TEXT`]).
    pub size: f32,
}

/// The controls card laid out for one window (#389): measured, so labels and keys never
/// overlap and the card stays on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct CardLayout {
    /// The backing panel: top-left corner and size.
    pub panel: (Vec2, Vec2),
    /// Everything to draw on it.
    pub texts: Vec<CardText>,
    /// How many pages the rows need (1 unless even the smallest layout can't fit them).
    pub pages: usize,
}

/// Gap kept between the card and the window edge, px.
const EDGE: f32 = 8.0;

/// Word-wrap `text` so every line `fits` (a word too long for a line is split).
fn wrap(text: &str, fits: impl Fn(&str) -> bool) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split(' ') {
        let mut word = word.to_string();
        while !fits(&word) && word.chars().count() > 1 {
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            // The longest head that fits, at least one character.
            let n = (1..word.chars().count())
                .rev()
                .find(|&n| fits(&word.chars().take(n).collect::<String>()))
                .unwrap_or(1);
            let head: String = word.chars().take(n).collect();
            word = word.chars().skip(n).collect();
            lines.push(head);
        }
        let joined = if cur.is_empty() {
            word.clone()
        } else {
            format!("{cur} {word}")
        };
        if fits(&joined) || cur.is_empty() {
            cur = joined;
        } else {
            lines.push(std::mem::replace(&mut cur, word));
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

/// One way to lay the card out: a text size, line spacing and column count.
struct Trial {
    size: f32,
    line: f32,
    cols: usize,
    label_w: f32,
    keys_w: f32,
    /// Each row's label lines.
    wrapped: Vec<Vec<String>>,
}

impl Trial {
    fn new(rows: &[(&str, String)], size: f32, line_f: f32, cols: usize, vw: f32) -> Option<Trial> {
        let line = size * line_f;
        let keys_w = rows
            .iter()
            .map(|(_, k)| HudBatch::text_width(k, size))
            .fold(0.0, f32::max);
        let natural = rows
            .iter()
            .map(|(w, _)| HudBatch::text_width(w, size))
            .fold(0.0, f32::max);
        let (pad, gap, col_gap) = (1.4 * size, size, 2.0 * size);
        let avail = (vw - 2.0 * EDGE - 2.0 * pad - (cols - 1) as f32 * col_gap) / cols as f32;
        let label_w = natural.min(avail - gap - keys_w);
        // Wrapping narrower than this makes a label hard to read.
        if label_w < HudBatch::text_width("Previous / next", size) {
            return None;
        }
        let fits = |s: &str| HudBatch::text_width(s, size) <= label_w + 0.01;
        let wrapped = rows.iter().map(|(w, _)| wrap(w, fits)).collect();
        Some(Trial {
            size,
            line,
            cols,
            label_w,
            keys_w,
            wrapped,
        })
    }

    fn pad(&self) -> f32 {
        1.4 * self.size
    }

    fn col_w(&self) -> f32 {
        self.label_w + self.size + self.keys_w
    }

    fn width(&self, footer: &str) -> f32 {
        let body = self.cols as f32 * self.col_w() + (self.cols - 1) as f32 * 2.0 * self.size;
        body.max(HudBatch::text_width(footer, self.size)) + 2.0 * self.pad()
    }

    /// Title and its gap above the rows, footer and its gap below, and padding.
    fn chrome_h(&self) -> f32 {
        self.size * 1.4 + self.size * 1.2 + self.size * 1.2 + self.size + 2.0 * self.pad() * 0.75
    }

    fn row_h(&self, i: usize) -> f32 {
        self.wrapped[i].len() as f32 * self.line
    }

    /// Split rows `range` into `cols` columns in order, keeping the tallest column short.
    fn columns(&self, range: std::ops::Range<usize>) -> Vec<std::ops::Range<usize>> {
        let (a, b) = (range.start, range.end);
        if self.cols == 1 || b - a < 2 {
            return std::iter::once(a..b).collect();
        }
        let total: f32 = (a..b).map(|i| self.row_h(i)).sum();
        let best = (a + 1..b)
            .min_by(|&x, &y| {
                let h = |k: usize| {
                    let left: f32 = (a..k).map(|i| self.row_h(i)).sum();
                    left.max(total - left)
                };
                h(x).total_cmp(&h(y))
            })
            .unwrap_or(b);
        vec![a..best, best..b]
    }

    fn body_h(&self, range: std::ops::Range<usize>) -> f32 {
        self.columns(range)
            .into_iter()
            .map(|c| c.map(|i| self.row_h(i)).sum::<f32>())
            .fold(0.0, f32::max)
    }
}

const FOOTER: &str = "Any key closes this. H opens it again.";

fn paged_footer(page: usize, pages: usize) -> String {
    format!(
        "Page {}/{pages}  PgDn/PgUp: more. Other keys close.",
        page + 1
    )
}

/// Lay out the controls card `rows` ([`controls_card`]) in a `viewport`-sized window at HUD
/// unit `unit` (1 at 1080p). It tries the full size in two columns, then one, then smaller
/// text (never under 14 px, §11.4) with tighter lines and wrapped labels. If even that
/// can't fit every row, the rows go on pages and `page` (wrapped) picks one.
pub fn card_layout(
    rows: &[(&'static str, String)],
    viewport: Vec2,
    unit: f32,
    page: usize,
) -> CardLayout {
    let min = crate::hud::MIN_TEXT;
    let (max_w, max_h) = (viewport.x - 2.0 * EDGE, viewport.y - 2.0 * EDGE);
    let mut sizes = vec![(16.0 * unit).max(min)];
    while let Some(&s) = sizes.last() {
        if s <= min {
            break;
        }
        sizes.push((s * 0.9).max(min));
    }
    let mut smallest = None;
    for &size in &sizes {
        for line_f in [1.45, 1.25] {
            for cols in [2, 1] {
                let Some(t) = Trial::new(rows, size, line_f, cols, viewport.x) else {
                    continue;
                };
                let h = t.chrome_h() + t.body_h(0..rows.len());
                if t.width(FOOTER) <= max_w && h <= max_h {
                    return place(
                        &t,
                        rows,
                        std::iter::once(0..rows.len()).collect(),
                        0,
                        viewport,
                        FOOTER.into(),
                    );
                }
                if size <= min && line_f < 1.3 {
                    // Prefer two columns for paging: fewer pages.
                    smallest.get_or_insert(t);
                }
            }
        }
    }
    // Nothing fits: pages at the smallest size.
    let t = match smallest {
        Some(t) => t,
        None => Trial {
            size: min,
            line: min * 1.25,
            cols: 1,
            label_w: rows
                .iter()
                .map(|(w, _)| HudBatch::text_width(w, min))
                .fold(0.0, f32::max),
            keys_w: rows
                .iter()
                .map(|(_, k)| HudBatch::text_width(k, min))
                .fold(0.0, f32::max),
            wrapped: rows.iter().map(|(w, _)| vec![w.to_string()]).collect(),
        },
    };
    let room = (max_h - t.chrome_h()).max(t.line);
    let mut pages: Vec<std::ops::Range<usize>> = Vec::new();
    let mut start = 0;
    while start < rows.len() {
        let mut end = start + 1;
        while end < rows.len() && t.body_h(start..end + 1) <= room {
            end += 1;
        }
        pages.push(start..end);
        start = end;
    }
    let n = pages.len();
    let page = page % n;
    let footer = paged_footer(page, n);
    let mut l = place(&t, rows, pages.clone(), page, viewport, footer);
    l.pages = n;
    l
}

/// Position page `page` of `t`'s rows, centred in the window.
fn place(
    t: &Trial,
    rows: &[(&'static str, String)],
    pages: Vec<std::ops::Range<usize>>,
    page: usize,
    viewport: Vec2,
    footer: String,
) -> CardLayout {
    let s = t.size;
    // Size the panel for the tallest page, so flipping pages doesn't resize it.
    let body = pages
        .iter()
        .map(|r| t.body_h(r.clone()))
        .fold(0.0, f32::max);
    let w = t.width(&footer);
    let h = t.chrome_h() + body;
    let min = Vec2::new((viewport.x - w) / 2.0, (viewport.y - h) / 2.0).max(Vec2::splat(EDGE));
    let pad_y = t.pad() * 0.75;
    let mut texts = vec![CardText {
        role: CardRole::Title,
        text: "CONTROLS".into(),
        pos: Vec2::new(
            min.x + (w - HudBatch::text_width("CONTROLS", s * 1.4)) / 2.0,
            min.y + pad_y,
        ),
        size: s * 1.4,
    }];
    let top = min.y + pad_y + s * 1.4 + s * 1.2;
    let body_w = t.cols as f32 * t.col_w() + (t.cols - 1) as f32 * 2.0 * s;
    let left = min.x + (w - body_w) / 2.0;
    for (c, col) in t.columns(pages[page].clone()).into_iter().enumerate() {
        let x = left + c as f32 * (t.col_w() + 2.0 * s);
        let mut y = top;
        for i in col {
            for (k, line) in t.wrapped[i].iter().enumerate() {
                texts.push(CardText {
                    role: CardRole::Label,
                    text: line.clone(),
                    pos: Vec2::new(x, y + k as f32 * t.line),
                    size: s,
                });
            }
            let keys = &rows[i].1;
            texts.push(CardText {
                role: CardRole::Keys,
                text: keys.clone(),
                pos: Vec2::new(x + t.col_w() - HudBatch::text_width(keys, s), y),
                size: s,
            });
            y += t.row_h(i);
        }
    }
    texts.push(CardText {
        role: CardRole::Footer,
        pos: Vec2::new(
            min.x + (w - HudBatch::text_width(&footer, s)) / 2.0,
            min.y + h - pad_y - s,
        ),
        text: footer,
        size: s,
    });
    CardLayout {
        panel: (min, Vec2::new(w, h)),
        texts,
        pages: 1,
    }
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
            Some("Enter")
        );
        assert_eq!(
            get(&card, "Fuse seconds (timed weapons)").as_deref(),
            Some("1-5")
        );
        assert_eq!(
            get(&card, "Quick weapon slots (in the grid: pin one)").as_deref(),
            Some("F1-F10")
        );
        assert_eq!(get(&card, "Last weapon (swap back)").as_deref(), Some("`"));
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

    /// Every piece of text inside the panel, the panel inside the window, nothing
    /// overlapping, nothing under 14 px; returns the labels shown.
    fn check(l: &CardLayout, vp: Vec2) -> Vec<String> {
        let (pmin, psize) = l.panel;
        assert!(pmin.x >= 0.0 && pmin.y >= 0.0, "panel off screen: {pmin}");
        assert!(
            pmin.x + psize.x <= vp.x + 0.01 && pmin.y + psize.y <= vp.y + 0.01,
            "panel {pmin} {psize} in {vp}"
        );
        let rect = |t: &CardText| {
            (
                t.pos,
                t.pos + Vec2::new(HudBatch::text_width(&t.text, t.size), t.size),
            )
        };
        for t in &l.texts {
            assert!(t.size >= crate::hud::MIN_TEXT, "{} at {}", t.text, t.size);
            let (a, b) = rect(t);
            assert!(
                a.x >= pmin.x && a.y >= pmin.y,
                "{:?} outside the panel",
                t.text
            );
            assert!(
                b.x <= pmin.x + psize.x + 0.01 && b.y <= pmin.y + psize.y + 0.01,
                "{:?} outside the panel",
                t.text
            );
        }
        for (i, p) in l.texts.iter().enumerate() {
            for q in &l.texts[i + 1..] {
                let ((a0, a1), (b0, b1)) = (rect(p), rect(q));
                let apart = a1.x <= b0.x || b1.x <= a0.x || a1.y <= b0.y || b1.y <= a0.y;
                assert!(apart, "{:?} overlaps {:?} at {vp}", p.text, q.text);
            }
        }
        l.texts
            .iter()
            .filter(|t| t.role == CardRole::Label)
            .map(|t| t.text.clone())
            .collect()
    }

    #[test]
    fn the_card_fits_small_windows_without_overlap() {
        // #389: seen at 800 × 360 and 1000 × 560 in the browser.
        let rows = controls_card(&Bindings::default());
        let all: String = rows.iter().map(|(w, _)| w.replace(' ', "")).collect();
        for (w, h, scale) in [
            (800.0, 360.0, 1.0),
            (1000.0, 560.0, 1.0),
            (640.0, 360.0, 1.0),
            (1280.0, 720.0, 1.0),
            (1920.0, 1080.0, 1.0),
            (1920.0, 1080.0, 2.0),
            (2560.0, 1440.0, 1.5),
        ] {
            let vp = Vec2::new(w, h);
            let unit = h / 1080.0 * scale;
            let first = card_layout(&rows, vp, unit, 0);
            let mut shown = String::new();
            for page in 0..first.pages {
                let l = card_layout(&rows, vp, unit, page);
                assert_eq!(l.panel, first.panel, "pages keep the panel");
                shown += &check(&l, vp).concat().replace(' ', "");
            }
            assert_eq!(shown, all, "every row, once, in order at {vp}");
            if h >= 720.0 {
                assert_eq!(first.pages, 1, "one page at {vp}");
            }
        }
        let big = card_layout(&rows, Vec2::new(1920.0, 1080.0), 1.0, 0);
        assert_eq!(big.texts[1].size, 16.0, "full size where it fits");
    }

    #[test]
    fn wrapping_keeps_words_and_splits_long_ones() {
        let n = |k: usize| move |s: &str| s.chars().count() <= k;
        assert_eq!(
            wrap("Fine aim / careful step (hold)", n(12)),
            vec!["Fine aim /", "careful step", "(hold)"]
        );
        assert_eq!(wrap("abcdefghij", n(4)), vec!["abcd", "efgh", "ij"]);
        assert_eq!(wrap("", n(4)), vec![""]);
    }
}
