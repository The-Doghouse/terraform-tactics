//! The weapon grid (CLAUDE.md §11.2–11.3): Tab-opened, categorized, keyboard-navigable.
//!
//! Rows are weapon categories in §7.3 order, so the hotbar digit `d` is row `d`:
//! 1 Projectile, 2 Hitscan, 3 Melee, 4 Placed, 5 Air, 6 Terrain tools, 7 Movement,
//! 8 Utility, 9 Elemental. Super has no digit and is reachable in the grid and with Q/E.
//!
//! - **Tab** toggles the grid. While it is open, the arrow keys move its cursor, **Enter** or
//!   **Space** selects and closes, and **Esc** closes. The input mapper withholds movement
//!   and fire from the worm meanwhile ([`crate::input::InputMapper::set_grid_open`]).
//! - **1–9** select the first usable weapon of that category, or the next one if the
//!   current weapon is already in it. With the grid open they move the cursor to that row.
//! - **Q / E** cycle within the current weapon's category.
//! - Locked weapons (`delay_turns`) show the rounds left, and limited ammo shows a count.
//!   Neither can be selected. `Fragment` weapons are never listed.
//!
//! The grid only *chooses*: selection goes to the sim as `Command::SelectWeapon`, and
//! availability comes from the sim (`World::weapon_status`).

use crate::input::UiAction;
use glam::Vec2;
use tt_content::weapon::Category;
use tt_proto::WeaponId;
use tt_render::hud::{HudBatch, Rgba};

/// Rows in display order (= hotbar digit − 1).
pub const ROWS: [Category; 10] = [
    Category::Projectile,
    Category::Hitscan,
    Category::Melee,
    Category::Placed,
    Category::Air,
    Category::TerrainTool,
    Category::Movement,
    Category::Utility,
    Category::Elemental,
    Category::Super,
];

/// Row label.
pub fn row_name(c: Category) -> &'static str {
    match c {
        Category::Projectile => "Projectile",
        Category::Hitscan => "Guns",
        Category::Melee => "Melee",
        Category::Placed => "Placed",
        Category::Air => "Air",
        Category::TerrainTool => "Terrain",
        Category::Movement => "Movement",
        Category::Utility => "Utility",
        Category::Elemental => "Elemental",
        Category::Super => "Super",
    }
}

/// One selectable weapon as the grid shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridEntry {
    /// The weapon.
    pub weapon: WeaponId,
    /// Display name.
    pub name: String,
    /// Grid row.
    pub category: Category,
    /// Uses left (`None` = infinite).
    pub ammo: Option<u32>,
    /// Rounds until unlocked (0 = available).
    pub locked_rounds: u32,
    /// One line on what it does (#359); empty if there is none.
    pub description: String,
}

/// The weapon `id`'s one-line description in `strings` (`weapon-desc-<id>`, #359), or
/// empty when there is none.
pub fn description(strings: &crate::i18n::Strings, id: &str) -> String {
    let key = format!("weapon-desc-{id}");
    let d = strings.get(&key);
    if d == key {
        String::new()
    } else {
        d
    }
}

/// Why `e` can't be selected now ("Thunder Grenade: locked for 3 more rounds"), if it
/// can't (#253).
pub fn refusal(e: &GridEntry) -> Option<String> {
    match (e.locked_rounds, e.ammo) {
        (0, Some(0)) => Some(format!("{}: none left", e.name)),
        (0, _) => None,
        (1, _) => Some(format!("{}: locked for 1 more round", e.name)),
        (n, _) => Some(format!("{}: locked for {n} more rounds", e.name)),
    }
}

impl GridEntry {
    /// Selectable now.
    pub fn usable(&self) -> bool {
        self.locked_rounds == 0 && self.ammo != Some(0)
    }
}

/// Grid state (presentation only).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WeaponGrid {
    /// Shown.
    pub open: bool,
    /// Highlighted cell `(row, column)`.
    pub cursor: (usize, usize),
}

/// Rows of `entries` (by [`ROWS`] order, then content order within a row).
fn rows(entries: &[GridEntry]) -> Vec<Vec<&GridEntry>> {
    ROWS.iter()
        .map(|c| entries.iter().filter(|e| e.category == *c).collect())
        .collect()
}

/// A row's label: "1 Ballistic", or the bare name past the digit rows.
fn label(r: usize) -> String {
    if r < 9 {
        format!("{} {}", r + 1, row_name(ROWS[r]))
    } else {
        row_name(ROWS[r]).to_string()
    }
}

/// Where the grid and its cells go on screen (shared by drawing and mouse hits).
struct Layout {
    u: f32,
    text: f32,
    small: f32,
    cw: f32,
    ch: f32,
    gap: f32,
    head: f32,
    label_w: f32,
    origin: Vec2,
    w: f32,
    h: f32,
    /// The non-empty rows, top to bottom.
    shown: Vec<usize>,
}

fn layout(entries: &[GridEntry], viewport: Vec2, scale: f32) -> Layout {
    let u = (viewport.y / 1080.0).max(0.5) * scale;
    let l = layout_at(entries, viewport, u);
    // Too big for the window (a wide row in a narrow window, #411): shrink to fit, a
    // little short of the edges. Text keeps its 14 px floor.
    let fit = (0.97 * viewport.x / l.w).min(0.94 * viewport.y / l.h);
    if fit < 1.0 {
        // Text doesn't shrink below 14 px, so the labels may not shrink in step: iterate.
        let mut u2 = u * fit;
        for _ in 0..4 {
            let l2 = layout_at(entries, viewport, u2);
            let f = (0.97 * viewport.x / l2.w).min(0.94 * viewport.y / l2.h);
            if f >= 1.0 {
                return l2;
            }
            u2 *= f;
        }
        return layout_at(entries, viewport, u2);
    }
    l
}

fn layout_at(entries: &[GridEntry], viewport: Vec2, u: f32) -> Layout {
    let grid = rows(entries);
    let shown: Vec<usize> = (0..grid.len()).filter(|&r| !grid[r].is_empty()).collect();
    let cols = grid.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let text = (15.0 * u).max(14.0);
    let small = (14.0 * u).max(14.0);
    let (cw, ch, gap) = (170.0 * u, 58.0 * u, 4.0 * u);
    // Name, description and the key help.
    let head = 8.0 * u + text + 6.0 * u + 2.0 * (small + 6.0 * u) + 6.0 * u;
    let label_w = shown
        .iter()
        .map(|&r| HudBatch::text_width(&label(r), text))
        .fold(0.0, f32::max)
        + 6.0 * gap;
    let w = label_w + cols as f32 * (cw + gap) + gap;
    let h = shown.len() as f32 * (ch + gap) + gap + head;
    let origin = (viewport - Vec2::new(w, h)) * 0.5;
    Layout {
        u,
        text,
        small,
        cw,
        ch,
        gap,
        head,
        label_w,
        origin,
        w,
        h,
        shown,
    }
}

impl WeaponGrid {
    /// React to a UI action. Returns a weapon to select (send `SelectWeapon`), if any.
    /// `current` is the selected weapon.
    pub fn handle(
        &mut self,
        action: UiAction,
        entries: &[GridEntry],
        current: Option<WeaponId>,
    ) -> Option<WeaponId> {
        let grid = rows(entries);
        let find = |w: WeaponId| {
            grid.iter()
                .enumerate()
                .find_map(|(r, row)| row.iter().position(|e| e.weapon == w).map(|c| (r, c)))
        };
        match action {
            UiAction::WeaponGrid => {
                self.open = !self.open;
                if self.open {
                    self.cursor = current
                        .and_then(find)
                        .or_else(|| first_cell(&grid))
                        .unwrap_or((0, 0));
                }
                None
            }
            UiAction::GridClose => {
                self.open = false;
                None
            }
            UiAction::GridMove(dx, dy) if self.open => {
                self.step(&grid, dx, dy);
                None
            }
            UiAction::GridConfirm if self.open => {
                let e = grid.get(self.cursor.0)?.get(self.cursor.1)?;
                if e.usable() {
                    self.open = false;
                    Some(e.weapon)
                } else {
                    None
                }
            }
            UiAction::Category(d) => {
                let r = (d as usize).checked_sub(1)?;
                let row = grid.get(r)?;
                if self.open {
                    if !row.is_empty() {
                        self.cursor = (r, 0);
                    }
                    return None;
                }
                // Next usable after the current weapon if it is in this row, else the first.
                let start = current
                    .and_then(|w| row.iter().position(|e| e.weapon == w))
                    .map_or(0, |i| i + 1);
                (0..row.len())
                    .map(|k| row[(start + k) % row.len()])
                    .find(|e| e.usable())
                    .map(|e| e.weapon)
            }
            UiAction::PrevWeapon | UiAction::NextWeapon => {
                // Nothing selected: start from the first usable weapon (#251).
                let Some((r, c)) = current.and_then(find) else {
                    return grid.iter().flatten().find(|e| e.usable()).map(|e| e.weapon);
                };
                let row = &grid[r];
                let n = row.len();
                let fwd = action == UiAction::NextWeapon;
                (1..n)
                    .map(|k| if fwd { (c + k) % n } else { (c + n - k) % n })
                    .map(|i| row[i])
                    .find(|e| e.usable())
                    .map(|e| e.weapon)
            }
            _ => None,
        }
    }

    /// Move the cursor, skipping empty rows and clamping the column to the row length.
    fn step(&mut self, grid: &[Vec<&GridEntry>], dx: i8, dy: i8) {
        let (mut r, mut c) = self.cursor;
        if dy != 0 {
            let n = grid.len();
            for _ in 0..n {
                r = (r as isize + dy as isize).rem_euclid(n as isize) as usize;
                if !grid[r].is_empty() {
                    break;
                }
            }
            c = c.min(grid[r].len().saturating_sub(1));
        }
        if dx != 0 {
            let len = grid[r].len().max(1);
            c = (c as isize + dx as isize).rem_euclid(len as isize) as usize;
        }
        self.cursor = (r, c);
    }

    /// The highlighted weapon.
    pub fn highlighted<'a>(&self, entries: &'a [GridEntry]) -> Option<&'a GridEntry> {
        rows(entries)
            .get(self.cursor.0)?
            .get(self.cursor.1)
            .copied()
    }

    /// The cell `(row, column)` under screen point `at`, as [`WeaponGrid::draw`] lays it
    /// out (mouse hover and click, #345). `None` off the cells or while closed.
    pub fn cell_at(
        &self,
        entries: &[GridEntry],
        viewport: Vec2,
        scale: f32,
        at: Vec2,
    ) -> Option<(usize, usize)> {
        if !self.open {
            return None;
        }
        let l = layout(entries, viewport, scale);
        let grid = rows(entries);
        for (i, &r) in l.shown.iter().enumerate() {
            let y = l.origin.y + l.head + i as f32 * (l.ch + l.gap);
            for c in 0..grid[r].len() {
                let min = Vec2::new(l.origin.x + l.label_w + c as f32 * (l.cw + l.gap), y);
                if at.x >= min.x && at.x < min.x + l.cw && at.y >= min.y && at.y < min.y + l.ch {
                    return Some((r, c));
                }
            }
        }
        None
    }

    /// Draw the grid (if open) centred on screen. `scale` is the HUD scale (1 = 1080p).
    pub fn draw(
        &self,
        batch: &mut HudBatch,
        entries: &[GridEntry],
        current: Option<WeaponId>,
        viewport: Vec2,
        scale: f32,
    ) {
        if !self.open {
            return;
        }
        let Layout {
            u,
            text,
            small,
            cw,
            ch,
            gap,
            head,
            label_w,
            origin,
            w,
            h,
            shown,
        } = layout(entries, viewport, scale);
        let grid = rows(entries);
        batch.panel(origin, Vec2::new(w, h), [0.02, 0.03, 0.06, 0.92]);
        // Header: the highlighted weapon in full (cells may wrap or shorten long names).
        if let Some(e) = self.highlighted(entries) {
            let state = if e.locked_rounds > 0 {
                format!("  (locked for {} more rounds)", e.locked_rounds)
            } else {
                match e.ammo {
                    Some(0) => "  (none left)".to_string(),
                    Some(n) => format!("  x{n}"),
                    None => String::new(),
                }
            };
            batch.text(
                &format!("{}{state}", e.name),
                origin + Vec2::new(gap * 2.0, 8.0 * u),
                text,
                WHITE,
            );
        }
        if let Some(e) = self
            .highlighted(entries)
            .filter(|e| !e.description.is_empty())
        {
            batch.text(
                &e.description,
                origin + Vec2::new(gap * 2.0, 8.0 * u + text + 6.0 * u),
                small,
                [0.92, 0.9, 0.8, 1.0],
            );
        }
        batch.text(
            "Arrows or 1-9 move (or point), Enter or click selects, Esc closes",
            origin + Vec2::new(gap * 2.0, 8.0 * u + text + 6.0 * u + small + 6.0 * u),
            small,
            MUTED,
        );
        for (i, &r) in shown.iter().enumerate() {
            let y = origin.y + head + i as f32 * (ch + gap);
            batch.text(
                &label(r),
                Vec2::new(origin.x + gap * 2.0, y + ch * 0.3),
                text,
                MUTED,
            );
            for (c, e) in grid[r].iter().enumerate() {
                let min = Vec2::new(origin.x + label_w + c as f32 * (cw + gap), y);
                let hl = self.cursor == (r, c);
                let sel = current == Some(e.weapon);
                let bg = if hl {
                    [0.95, 0.85, 0.3, 0.95]
                } else if sel {
                    [0.3, 0.5, 0.85, 0.9]
                } else {
                    [0.15, 0.17, 0.22, 0.97]
                };
                batch.panel(min, Vec2::new(cw, ch), bg);
                let fg: Rgba = if hl { [0.05, 0.05, 0.05, 1.0] } else { WHITE };
                let fg = if e.usable() {
                    fg
                } else {
                    [fg[0], fg[1], fg[2], 0.45]
                };
                for (k, line) in wrap2(&e.name, cw - 10.0 * u, text).iter().enumerate() {
                    let at = min + Vec2::new(5.0 * u, 4.0 * u + k as f32 * (text + 2.0 * u));
                    batch.text(line, at, text, fg);
                }
                if e.locked_rounds > 0 {
                    let t = format!("locked {}", e.locked_rounds);
                    batch.text(
                        &t,
                        min + Vec2::new(5.0 * u, ch - small - 4.0 * u),
                        small,
                        LOCK,
                    );
                } else if let Some(n) = e.ammo {
                    let t = format!("x{n}");
                    let tw = HudBatch::text_width(&t, small);
                    batch.text(
                        &t,
                        min + Vec2::new(cw - tw - 5.0 * u, ch - small - 4.0 * u),
                        small,
                        if n == 0 { LOCK } else { fg },
                    );
                }
            }
        }
    }
}

const WHITE: Rgba = [1.0, 1.0, 1.0, 1.0];
const MUTED: Rgba = [0.8, 0.82, 0.88, 1.0];
const LOCK: Rgba = [1.0, 0.45, 0.35, 1.0];

/// Word-wrap `s` into at most two lines of `max_w` at `size`; whatever still doesn't fit
/// is shortened with ".".
fn wrap2(s: &str, max_w: f32, size: f32) -> Vec<String> {
    if HudBatch::text_width(s, size) <= max_w {
        return vec![s.to_string()];
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    let mut first = String::new();
    let mut used = 0;
    for w in &words {
        let next = if first.is_empty() {
            w.to_string()
        } else {
            format!("{first} {w}")
        };
        if HudBatch::text_width(&next, size) > max_w {
            break;
        }
        first = next;
        used += 1;
    }
    if used == 0 {
        // One long word: shorten it.
        return vec![fit(s, max_w, size)];
    }
    let rest = words[used..].join(" ");
    if rest.is_empty() {
        return vec![first];
    }
    vec![first, fit(&rest, max_w, size)]
}

/// Truncate `s` with "…" to fit `max_w` at `size`.
fn fit(s: &str, max_w: f32, size: f32) -> String {
    if HudBatch::text_width(s, size) <= max_w {
        return s.to_string();
    }
    let mut out: String = s.to_string();
    while !out.is_empty() && HudBatch::text_width(&format!("{out}."), size) > max_w {
        out.pop();
    }
    format!("{}.", out.trim_end())
}

fn first_cell(grid: &[Vec<&GridEntry>]) -> Option<(usize, usize)> {
    grid.iter().position(|r| !r.is_empty()).map(|r| (r, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(i: u16, cat: Category, ammo: Option<u32>, locked: u32) -> GridEntry {
        GridEntry {
            weapon: WeaponId(i),
            name: format!("w{i}"),
            category: cat,
            ammo,
            locked_rounds: locked,
            description: String::new(),
        }
    }

    fn set() -> Vec<GridEntry> {
        vec![
            e(0, Category::Projectile, None, 0),
            e(1, Category::Projectile, Some(0), 0), // out of ammo
            e(2, Category::Projectile, Some(2), 0),
            e(3, Category::Hitscan, None, 0),
            e(4, Category::Air, Some(1), 2), // locked
            e(5, Category::Air, Some(1), 0),
        ]
    }

    #[test]
    fn hotbar_selects_and_cycles_usable_weapons_in_a_category() {
        let (mut g, s) = (WeaponGrid::default(), set());
        assert_eq!(g.handle(UiAction::Category(1), &s, None), Some(WeaponId(0)));
        // Again: next usable in the row, skipping the empty one.
        assert_eq!(
            g.handle(UiAction::Category(1), &s, Some(WeaponId(0))),
            Some(WeaponId(2))
        );
        assert_eq!(
            g.handle(UiAction::Category(1), &s, Some(WeaponId(2))),
            Some(WeaponId(0))
        );
        // Air: the locked one is skipped.
        assert_eq!(g.handle(UiAction::Category(5), &s, None), Some(WeaponId(5)));
        // An empty category selects nothing.
        assert_eq!(g.handle(UiAction::Category(7), &s, None), None);
        // Q/E cycle within the current category.
        assert_eq!(
            g.handle(UiAction::NextWeapon, &s, Some(WeaponId(0))),
            Some(WeaponId(2))
        );
        assert_eq!(
            g.handle(UiAction::PrevWeapon, &s, Some(WeaponId(0))),
            Some(WeaponId(2))
        );
        assert_eq!(
            g.handle(UiAction::NextWeapon, &s, Some(WeaponId(3))),
            None,
            "alone"
        );
        // Nothing selected: Q/E start from the first usable weapon (#251).
        let first = s.iter().find(|e| e.usable()).map(|e| e.weapon);
        assert!(first.is_some());
        assert_eq!(g.handle(UiAction::NextWeapon, &s, None), first);
    }

    #[test]
    fn a_full_roster_fits_every_window() {
        // #411: the Super row is 11 wide, which ran off a 1600 px window.
        let mut s = Vec::new();
        let cats = [
            (Category::Projectile, 8),
            (Category::Hitscan, 6),
            (Category::Melee, 5),
            (Category::Placed, 4),
            (Category::Air, 5),
            (Category::TerrainTool, 6),
            (Category::Movement, 6),
            (Category::Utility, 4),
            (Category::Elemental, 5),
            (Category::Super, 11),
        ];
        for (cat, n) in cats {
            for _ in 0..n {
                s.push(e(s.len() as u16, cat, Some(2), 0));
            }
        }
        for vp in [
            Vec2::new(1920.0, 1080.0),
            Vec2::new(1600.0, 900.0),
            Vec2::new(1280.0, 720.0),
            Vec2::new(1024.0, 768.0),
        ] {
            for scale in [1.0, 1.5] {
                let l = layout(&s, vp, scale);
                assert!(
                    l.origin.x >= 0.0 && l.origin.y >= 0.0,
                    "{vp} x{scale}: {:?}",
                    l.origin
                );
                assert!(
                    l.w <= vp.x && l.h <= vp.y,
                    "{vp} x{scale}: {} x {}",
                    l.w,
                    l.h
                );
            }
        }
    }

    #[test]
    fn the_mouse_finds_the_cell_it_points_at() {
        // #345: hover and click use the same layout as drawing.
        let (mut g, s) = (WeaponGrid::default(), set());
        let vp = Vec2::new(1920.0, 1080.0);
        assert_eq!(g.cell_at(&s, vp, 1.0, vp / 2.0), None, "closed");
        g.handle(UiAction::WeaponGrid, &s, Some(WeaponId(3)));
        let mut b = HudBatch::default();
        g.draw(&mut b, &s, None, vp, 1.0);
        // Each drawn cell (170 x 58 at 1080p) maps back to a distinct cell.
        let cells: Vec<Vec2> = b
            .items
            .iter()
            .filter_map(|i| match i {
                tt_render::hud::HudItem::Panel { min, size, .. }
                    if (size.x - 170.0).abs() < 0.5 && (size.y - 58.0).abs() < 0.5 =>
                {
                    Some(*min + *size / 2.0)
                }
                _ => None,
            })
            .collect();
        assert_eq!(cells.len(), s.len());
        let mut hit: Vec<(usize, usize)> = cells
            .iter()
            .map(|c| g.cell_at(&s, vp, 1.0, *c).expect("a cell"))
            .collect();
        hit.sort_unstable();
        hit.dedup();
        assert_eq!(hit.len(), s.len());
        assert_eq!(g.cell_at(&s, vp, 1.0, Vec2::ZERO), None, "outside the grid");
    }

    #[test]
    fn grid_is_keyboard_navigable() {
        let (mut g, s) = (WeaponGrid::default(), set());
        g.handle(UiAction::WeaponGrid, &s, Some(WeaponId(3)));
        assert!(g.open);
        assert_eq!(
            g.highlighted(&s).map(|e| e.weapon),
            Some(WeaponId(3)),
            "opens on current"
        );
        // Down skips the empty Melee/Placed rows to Air.
        g.handle(UiAction::GridMove(0, 1), &s, None);
        assert_eq!(g.cursor.0, 4);
        // The locked weapon cannot be confirmed; the next one can.
        assert_eq!(g.handle(UiAction::GridConfirm, &s, None), None);
        assert!(g.open);
        g.handle(UiAction::GridMove(1, 0), &s, None);
        assert_eq!(g.handle(UiAction::GridConfirm, &s, None), Some(WeaponId(5)));
        assert!(!g.open);
        // Wraps upward past the top; columns clamp.
        g.handle(UiAction::WeaponGrid, &s, Some(WeaponId(2)));
        g.handle(UiAction::GridMove(0, 1), &s, None);
        assert_eq!(g.cursor, (1, 0));
        g.handle(UiAction::GridMove(0, -1), &s, None);
        g.handle(UiAction::GridMove(0, -1), &s, None);
        assert_eq!(g.cursor.0, 4, "wrapped to the last non-empty row");
        // Digits jump rows while open; Esc closes.
        g.handle(UiAction::Category(2), &s, None);
        assert_eq!(g.cursor, (1, 0));
        g.handle(UiAction::GridClose, &s, None);
        assert!(!g.open);
    }

    #[test]
    fn long_names_are_truncated() {
        let w = HudBatch::text_width("Thunder Grenade", 15.0);
        let f = fit("Thunder Grenade", w * 0.6, 15.0);
        assert!(f.ends_with('.') && HudBatch::text_width(&f, 15.0) <= w * 0.6);
        assert_eq!(fit("SMG", 1000.0, 15.0), "SMG");
    }

    #[test]
    fn long_names_wrap_and_the_header_names_the_highlighted_weapon_in_full() {
        let size = 15.0;
        let w = 160.0;
        let lines = wrap2("Thunder Grenade", w, size);
        assert!(lines.len() == 2, "{lines:?}");
        assert!(lines.iter().all(|l| HudBatch::text_width(l, size) <= w));
        assert!(!lines.concat().contains('.'), "two lines fit it: {lines:?}");
        assert_eq!(wrap2("Bazooka", w, size), ["Bazooka"]);
        let mut entries = set();
        entries[0].name = "Thunder Grenade".into();
        let mut g = WeaponGrid::default();
        g.handle(UiAction::WeaponGrid, &entries, Some(WeaponId(0)));
        let mut b = HudBatch::default();
        g.draw(
            &mut b,
            &entries,
            Some(WeaponId(0)),
            Vec2::new(1920.0, 1080.0),
            1.0,
        );
        let texts: Vec<String> = b
            .items
            .iter()
            .filter_map(|i| match i {
                tt_render::hud::HudItem::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"Thunder Grenade".to_string()), "{texts:?}");
    }
}
