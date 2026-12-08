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
    /// The icon's atlas region (`weapons/<id>`, #421).
    pub icon: String,
    /// The quick-slot key it's pinned to, if any ("F2", #501): a badge on its cell.
    pub slot: Option<String>,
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
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WeaponGrid {
    /// Shown.
    pub open: bool,
    /// Highlighted cell `(row, column)`.
    pub cursor: (usize, usize),
    /// How far the pane has slid in, 0 (away) to 1 (in place) (#588).
    pub reveal: f32,
}

/// How long the pane takes to slide in, s (#588); out is a little quicker.
pub const SLIDE_IN_S: f32 = 0.2;
/// How long it takes to slide away, s.
pub const SLIDE_OUT_S: f32 = 0.14;

/// Ease out with a small overshoot past 1 (the pane lands and settles).
fn ease_out_back(x: f32) -> f32 {
    let c = 1.15;
    let y = x - 1.0;
    1.0 + (c + 1.0) * y * y * y + c * y * y
}

/// Ease out, cubic.
fn ease_out(x: f32) -> f32 {
    1.0 - (1.0 - x).powi(3)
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
    // Icon cells (#421): the header names the highlighted one.
    let (cw, ch, gap) = (66.0 * u, 58.0 * u, 5.0 * u);
    // The highlighted weapon's icon, name and description.
    let head = 14.0 * u + (64.0 * u).max(text * 1.3 + small + 14.0 * u) + 10.0 * u;
    let label_w = shown
        .iter()
        .map(|&r| HudBatch::text_width(&label(r), text))
        .fold(0.0, f32::max)
        + 6.0 * gap;
    let w = label_w + cols as f32 * (cw + gap) + gap;
    // The key help goes in a footer.
    let h = shown.len() as f32 * (ch + gap) + gap + head + small + 14.0 * u;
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
    /// Slide the pane toward open or away by `dt` seconds (#588). It works from the first
    /// frame either way: input never waits for the animation.
    pub fn animate(&mut self, dt: f32) {
        let dt = dt.max(0.0);
        self.reveal = if self.open {
            (self.reveal + dt / SLIDE_IN_S).min(1.0)
        } else {
            (self.reveal - dt / SLIDE_OUT_S).max(0.0)
        };
    }

    /// The pane is on screen (open, or still sliding away).
    pub fn visible(&self) -> bool {
        self.open || self.reveal > 0.0
    }

    /// How far it sits from its place, as a fraction of the distance it slides: in with a
    /// small overshoot, out accelerating away.
    fn slide(&self) -> f32 {
        let r = self.reveal.clamp(0.0, 1.0);
        if self.open {
            1.0 - ease_out_back(r)
        } else {
            (1.0 - r) * (1.0 - r)
        }
    }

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
        if !self.visible() {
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
        // The pane slides in from the right edge (#588), the world dimming behind it; its
        // rows follow a beat apart. Open (as here, with a whole reveal) it sits centred.
        let r = self.reveal.clamp(0.0, 1.0);
        let shown_frac = if self.open { r.max(0.0) } else { r };
        batch.rect(Vec2::ZERO, viewport, [0.0, 0.0, 0.0, 0.32 * shown_frac]);
        let travel = viewport.x - origin.x + 24.0 * u;
        let origin = origin + Vec2::new(travel * self.slide(), 0.0);
        let row_dx = |i: usize| {
            if !self.open {
                return 0.0;
            }
            let p = ((r - 0.25 - i as f32 * 0.05) / 0.6).clamp(0.0, 1.0);
            (1.0 - ease_out(p)) * 48.0 * u
        };
        // A soft shadow under the pane.
        batch.rect(
            origin + Vec2::new(-10.0 * u, 12.0 * u),
            Vec2::new(w + 20.0 * u, h),
            [0.0, 0.0, 0.0, 0.25 * shown_frac],
        );
        batch.panel(origin, Vec2::new(w, h), [0.06, 0.047, 0.038, 0.94]);
        // Header (#421): the highlighted weapon's icon, its name with ammo or lock, and
        // what it does; the keys on the right.
        let pad = 14.0 * u;
        if let Some(e) = self.highlighted(entries) {
            let big = (24.0 * u).max(16.0);
            let isz = 56.0 * u;
            let ic = origin + Vec2::new(pad + isz / 2.0, pad + isz / 2.0 + 2.0 * u);
            batch.panel(
                ic - Vec2::splat(isz / 2.0 + 4.0 * u),
                Vec2::splat(isz + 8.0 * u),
                category_color(e.category, 0.35),
            );
            batch.icon(&e.icon, ic, Vec2::splat(isz), false, WHITE);
            let tx = origin.x + pad + isz + 16.0 * u;
            batch.text(&e.name, Vec2::new(tx, origin.y + pad), big, WHITE);
            let state = if e.locked_rounds > 0 {
                Some((format!("Locked for {} more rounds", e.locked_rounds), LOCK))
            } else {
                match e.ammo {
                    Some(0) => Some(("None left".to_string(), LOCK)),
                    Some(n) => Some((format!("x{n}"), AMMO)),
                    None => Some(("Unlimited".to_string(), MUTED)),
                }
            };
            if let Some((t, c)) = state {
                let nx = tx + HudBatch::text_width(&e.name, big) + 12.0 * u;
                batch.text(
                    &t,
                    Vec2::new(nx, origin.y + pad + (big - small) * 0.6),
                    small,
                    c,
                );
            }
            if !e.description.is_empty() {
                batch.text(
                    &e.description,
                    Vec2::new(tx, origin.y + pad + big + 8.0 * u),
                    small,
                    [0.92, 0.9, 0.8, 1.0],
                );
            }
        }
        let keys = "Arrows or 1-9 move  -  Enter or click picks  -  F-key pins  -  Esc closes";
        batch.text_centered(
            keys,
            origin.x + w / 2.0,
            origin.y + h - small - 9.0 * u,
            small,
            MUTED,
        );
        for (i, &r) in shown.iter().enumerate() {
            let y = origin.y + head + i as f32 * (ch + gap);
            let origin = origin + Vec2::new(row_dx(i), 0.0);
            // The row's label after a strip in its category's colour.
            batch.rect(
                Vec2::new(origin.x + gap * 2.0, y + 6.0 * u),
                Vec2::new(4.0 * u, ch - 12.0 * u),
                category_color(ROWS[r], 1.0),
            );
            batch.text(
                &label(r),
                Vec2::new(origin.x + gap * 2.0 + 10.0 * u, y + (ch - text) / 2.0),
                text,
                MUTED,
            );
            for (c, e) in grid[r].iter().enumerate() {
                let min = Vec2::new(origin.x + label_w + c as f32 * (cw + gap), y);
                let hl = self.cursor == (r, c);
                let sel = current == Some(e.weapon);
                let usable = e.usable();
                // The highlight is an accent frame round a lifted cell; the weapon in hand
                // has a thin blue one.
                if hl {
                    let b = 3.0 * u;
                    batch.panel(min - Vec2::splat(b), Vec2::new(cw, ch) + 2.0 * b, ACCENT);
                } else if sel {
                    let b = 2.0 * u;
                    batch.panel(min - Vec2::splat(b), Vec2::new(cw, ch) + 2.0 * b, SELECTED);
                }
                let bg = if hl {
                    [0.22, 0.25, 0.32, 1.0]
                } else if usable {
                    [0.12, 0.14, 0.19, 0.98]
                } else {
                    [0.12, 0.1, 0.08, 0.98]
                };
                batch.panel(min, Vec2::new(cw, ch), bg);
                let isz = ch - 10.0 * u;
                let ic = min + Vec2::new(cw / 2.0, ch / 2.0);
                let dim = if usable { 1.0 } else { 0.55 };
                let a = if usable { 1.0 } else { 0.85 };
                batch.icon(&e.icon, ic, Vec2::splat(isz), false, [dim, dim, dim, a]);
                if e.locked_rounds > 0 {
                    padlock(
                        batch,
                        min + Vec2::new(cw - 11.0 * u, ch - 11.0 * u),
                        17.0 * u,
                        e.locked_rounds,
                        small,
                    );
                } else if let Some(n) = e.ammo {
                    let t = format!("x{n}");
                    let tw = HudBatch::text_width(&t, small);
                    let at = min + Vec2::new(cw - tw - 6.0 * u, ch - small - 4.0 * u);
                    batch.panel(
                        at - Vec2::new(3.0 * u, 1.0 * u),
                        Vec2::new(tw + 6.0 * u, small + 2.0 * u),
                        [0.0, 0.0, 0.0, 0.55],
                    );
                    batch.text(&t, at, small, if n == 0 { LOCK } else { AMMO });
                }
                // Its quick-slot key, top left (#501).
                if let Some(k) = &e.slot {
                    let at = min + Vec2::new(4.0 * u, 3.0 * u);
                    let tw = HudBatch::text_width(k, small);
                    batch.panel(
                        at - Vec2::new(2.0 * u, 1.0 * u),
                        Vec2::new(tw + 4.0 * u, small + 2.0 * u),
                        [0.0, 0.0, 0.0, 0.55],
                    );
                    batch.text(k, at, small, ACCENT);
                }
            }
        }
    }
}

/// A padlock in a locked weapon's cell, centred at `c`, `s` wide, with the rounds left
/// beside it.
fn padlock(batch: &mut HudBatch, c: Vec2, s: f32, rounds: u32, text: f32) {
    let body = Vec2::new(s, s * 0.75);
    let top = c + Vec2::new(-body.x / 2.0, -body.y / 2.0 + s * 0.2);
    // The shackle: three bars.
    let t = (s * 0.14).max(2.0);
    let sw = body.x * 0.62;
    let sx = c.x - sw / 2.0;
    let sy = top.y - s * 0.42;
    batch.rect(Vec2::new(sx, sy), Vec2::new(t, s * 0.46), LOCK_METAL);
    batch.rect(
        Vec2::new(sx + sw - t, sy),
        Vec2::new(t, s * 0.46),
        LOCK_METAL,
    );
    batch.rect(Vec2::new(sx, sy), Vec2::new(sw, t), LOCK_METAL);
    batch.panel(top, body, [0.86, 0.66, 0.24, 1.0]);
    // The rounds left, on a dark backing just left of the lock.
    let n = rounds.to_string();
    let w = HudBatch::text_width(&n, text);
    let at = Vec2::new(top.x - w - 4.0, c.y + body.y / 2.0 - text);
    batch.panel(
        at - Vec2::new(2.0, 1.0),
        Vec2::new(w + 4.0, text + 2.0),
        [0.0, 0.0, 0.0, 0.55],
    );
    batch.text(&n, at, text, LOCK);
}

/// A category's colour (#421), for the row strip and the header's icon backing.
pub fn category_color(c: Category, alpha: f32) -> Rgba {
    let rgb = match c {
        Category::Projectile => [0.95, 0.55, 0.25],
        Category::Hitscan => [0.75, 0.78, 0.85],
        Category::Melee => [0.92, 0.35, 0.32],
        Category::Placed => [0.95, 0.8, 0.3],
        Category::Air => [0.45, 0.7, 0.98],
        Category::TerrainTool => [0.7, 0.5, 0.32],
        Category::Movement => [0.45, 0.85, 0.55],
        Category::Utility => [0.95, 0.95, 0.95],
        Category::Elemental => [0.3, 0.85, 0.85],
        Category::Super => [0.8, 0.45, 0.95],
    };
    [rgb[0], rgb[1], rgb[2], alpha]
}

const ACCENT: Rgba = [1.0, 0.63, 0.24, 1.0];
const SELECTED: Rgba = [0.35, 0.6, 1.0, 1.0];
const AMMO: Rgba = [1.0, 0.86, 0.45, 1.0];
const LOCK_METAL: Rgba = [0.72, 0.74, 0.78, 1.0];

const WHITE: Rgba = [1.0, 1.0, 1.0, 1.0];
const MUTED: Rgba = [0.8, 0.82, 0.88, 1.0];
const LOCK: Rgba = [1.0, 0.45, 0.35, 1.0];

fn first_cell(grid: &[Vec<&GridEntry>]) -> Option<(usize, usize)> {
    grid.iter().position(|r| !r.is_empty()).map(|r| (r, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(i: u16, cat: Category, ammo: Option<u32>, locked: u32) -> GridEntry {
        GridEntry {
            icon: String::new(),
            weapon: WeaponId(i),
            name: format!("w{i}"),
            category: cat,
            ammo,
            locked_rounds: locked,
            description: String::new(),
            slot: None,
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
    fn the_pane_slides_in_from_the_right_and_out_again() {
        // #588: it slides like a pane, overshooting a touch, and keeps drawing while it
        // slides away.
        let (mut g, s) = (WeaponGrid::default(), set());
        let vp = Vec2::new(1920.0, 1080.0);
        let pane_x = |g: &WeaponGrid| {
            let mut b = HudBatch::default();
            g.draw(&mut b, &s, None, vp, 1.0);
            b.items.iter().find_map(|i| match i {
                tt_render::hud::HudItem::Panel { min, .. } => Some(min.x),
                _ => None,
            })
        };
        g.handle(UiAction::WeaponGrid, &s, None);
        g.animate(1.0);
        let rest = pane_x(&g).expect("open");
        g.reveal = 0.0;
        g.animate(SLIDE_IN_S * 0.3);
        let early = pane_x(&g).expect("sliding in");
        assert!(
            early > rest + 100.0,
            "still coming from the right: {early} vs {rest}"
        );
        let mut xs = Vec::new();
        for _ in 0..20 {
            g.animate(SLIDE_IN_S / 20.0);
            xs.push(pane_x(&g).expect("sliding"));
        }
        assert!(xs.iter().any(|x| *x < rest - 0.5), "a small overshoot");
        assert!((xs.last().unwrap() - rest).abs() < 0.5, "and it settles");
        g.handle(UiAction::WeaponGrid, &s, None);
        assert!(!g.open);
        g.animate(SLIDE_OUT_S * 0.5);
        assert!(pane_x(&g).expect("sliding away") > rest);
        g.animate(SLIDE_OUT_S);
        assert!(!g.visible() && pane_x(&g).is_none(), "gone");
    }

    #[test]
    fn the_mouse_finds_the_cell_it_points_at() {
        // #345: hover and click use the same layout as drawing.
        let (mut g, s) = (WeaponGrid::default(), set());
        let vp = Vec2::new(1920.0, 1080.0);
        assert_eq!(g.cell_at(&s, vp, 1.0, vp / 2.0), None, "closed");
        g.handle(UiAction::WeaponGrid, &s, Some(WeaponId(3)));
        g.animate(1.0); // slid in (#588)
        let mut b = HudBatch::default();
        g.draw(&mut b, &s, None, vp, 1.0);
        // Each drawn cell (66 x 58 at 1080p) maps back to a distinct cell.
        let cells: Vec<Vec2> = b
            .items
            .iter()
            .filter_map(|i| match i {
                tt_render::hud::HudItem::Panel { min, size, .. }
                    if (size.x - 66.0).abs() < 0.5 && (size.y - 58.0).abs() < 0.5 =>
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
    fn cells_show_icons_and_the_header_names_the_highlighted_weapon_in_full() {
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
        let icons = b
            .items
            .iter()
            .filter(|i| matches!(i, tt_render::hud::HudItem::Icon { .. }))
            .count();
        assert_eq!(icons, entries.len() + 1, "one per cell, and the header's");
    }
}
