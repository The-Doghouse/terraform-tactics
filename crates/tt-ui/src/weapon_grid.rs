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
//!
//! **Craft tab** (ADR 0005, #609): in schemes with crafting the pane has a second tab
//! (Q / E switch, K opens the pane on it, or click a tab). It shows the team's materials and
//! every recipe as a card: what it makes, each input as owned / needed, lit when it can be
//! crafted now. Arrows move, Enter or a click crafts (`Command::Craft`), and a recipe that
//! can't be crafted says why (`World::recipe_status`).

use crate::input::UiAction;
use glam::Vec2;
use tt_content::weapon::Category;
use tt_proto::{RecipeId, WeaponId};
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
    /// How to use it, quoting the player's keys (#575): "Aim, hold Enter to power up,
    /// release to throw  -  1-5 fuse  -  R bounce". Empty if there's nothing to say.
    pub how: String,
    /// A leader's special (#715) that the turn's mole can't use: only the leader can.
    pub leader_only: bool,
}

/// How to use `w`, in one line quoting the player's keys `k` (#575).
pub fn how_to<N>(w: &tt_content::weapon::Weapon<N>, k: &crate::hud::KeyHints) -> String {
    use tt_content::weapon::{AimMode, EffectSpec, ImpactBehaviour, LaunchKind, PaintShape};
    let fire = if k.mouse {
        format!("{} or click", k.fire)
    } else {
        k.fire.clone()
    };
    let mut parts = vec![match (&w.launch, &w.aim) {
        (LaunchKind::Movement(_), _) => format!("Press {fire} to use it"),
        (LaunchKind::VehicleEntry(_), _) => format!("Press {fire} to call it in"),
        (LaunchKind::Utility, _) if !w.ends_turn => format!("Press {fire} to use it now"),
        (_, AimMode::FreeCursor) if k.mouse => "Click where it goes".to_string(),
        (_, AimMode::FreeCursor) => {
            format!("Move the cursor ({} + arrows), then {}", k.cursor, k.fire)
        }
        (_, AimMode::Trajectory) => format!(
            "Pick the target ({} + arrows{}), then hold {}",
            k.cursor,
            if k.mouse { " or click" } else { "" },
            k.fire
        ),
        _ if w.charge.is_some() => {
            format!("Aim, hold {fire} to power up, release to fire")
        }
        _ => format!("Aim, then press {fire}"),
    }];
    if w.fuse.as_ref().is_some_and(|f| f.adjustable) {
        parts.push(format!("{} sets the fuse", k.fuse));
    }
    if let LaunchKind::Projectile(p) = &w.launch {
        if matches!(p.impact, ImpactBehaviour::Bounce { .. }) {
            parts.push(format!("{} bounce", k.variant));
        }
    }
    let bar = w.effects.iter().any(|e| {
        matches!(
            e,
            EffectSpec::TerrainPaint(p) if matches!(p.shape, PaintShape::Bar { .. })
        )
    });
    if bar {
        parts.push(format!("{} turns it", k.variant));
    }
    if w.uses_per_turn > 1 {
        parts.push(format!("{} shots a turn", w.uses_per_turn));
    }
    if !w.ends_turn && !matches!(w.launch, LaunchKind::Movement(_)) {
        parts.push("doesn't end the turn".to_string());
    }
    parts.join("  -  ")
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
    if e.leader_only && e.ammo != Some(0) {
        return Some(format!("{}: only your leader can use it", e.name));
    }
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
        self.locked_rounds == 0 && self.ammo != Some(0) && !self.leader_only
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
    /// The tab showing (#609).
    pub tab: Tab,
    /// The highlighted recipe card, by index in [`CraftView::entries`].
    pub craft_cursor: usize,
    /// The match has crafting: the Craft tab is there.
    pub craft_on: bool,
}

/// The weapon pane's tabs (#609).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    /// The weapon grid.
    #[default]
    Weapons,
    /// Recipes and the team's materials.
    Craft,
}

/// One input of a recipe as the Craft tab shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CraftInput {
    /// The salvage kind's icon (`salvage/<id>`).
    pub icon: String,
    /// Its name.
    pub name: String,
    /// How many the recipe takes.
    pub need: u8,
    /// How many the team holds.
    pub have: u16,
}

/// One recipe card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CraftEntry {
    /// The recipe.
    pub recipe: RecipeId,
    /// Its name.
    pub name: String,
    /// What it makes, in a few words ("+1 Dynamite", "Heals 25 HP").
    pub output: String,
    /// The output's icon (a weapon's, else a utility icon).
    pub icon: String,
    /// Its inputs.
    pub inputs: Vec<CraftInput>,
    /// Why it can't be crafted now, or `None` if it can.
    pub refusal: Option<String>,
}

/// A material the team holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PouchItem {
    /// Icon (`salvage/<id>`).
    pub icon: String,
    /// Name.
    pub name: String,
    /// How many.
    pub count: u16,
}

/// What the Craft tab shows, built by the app from the world each frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CraftView {
    /// Every recipe the match allows.
    pub entries: Vec<CraftEntry>,
    /// Every material kind, held or not.
    pub pouch: Vec<PouchItem>,
}

/// What a Craft tab action came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CraftOutcome {
    /// Nothing for the sim.
    None,
    /// Send `Command::Craft`.
    Craft(RecipeId),
    /// The highlighted recipe can't be crafted: say why (`ui/deny`).
    Refused(String),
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
    let head = 14.0 * u + (64.0 * u).max(text * 1.3 + 2.0 * small + 18.0 * u) + 10.0 * u;
    let label_w = shown
        .iter()
        .map(|&r| HudBatch::text_width(&label(r), text))
        .fold(0.0, f32::max)
        + 6.0 * gap;
    let w = label_w + cols as f32 * (cw + gap) + gap;
    // Wide enough for the header's longest line (#575): its description or how-to, beside
    // the icon (14 px padding, a 56 px icon, 16 px gap), but never wider than the window.
    let head_w = entries
        .iter()
        .map(|e| {
            HudBatch::text_width(&e.how, small).max(HudBatch::text_width(&e.description, small))
        })
        .fold(0.0, f32::max)
        + (14.0 + 56.0 + 16.0 + 14.0) * u;
    let w = w.max(head_w.min(viewport.x - 24.0 * u));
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
        if self.open && self.tab == Tab::Craft {
            match action {
                UiAction::GridMove(..) | UiAction::GridConfirm | UiAction::Category(_) => {
                    return None
                }
                _ => {}
            }
        }
        match action {
            UiAction::GridTab(_) if self.open => {
                if self.craft_on {
                    self.tab = match self.tab {
                        Tab::Weapons => Tab::Craft,
                        Tab::Craft => Tab::Weapons,
                    };
                }
                None
            }
            UiAction::CraftPane => {
                if self.craft_on {
                    if self.open && self.tab == Tab::Craft {
                        self.open = false;
                    } else {
                        self.open = true;
                        self.tab = Tab::Craft;
                    }
                }
                None
            }
            UiAction::WeaponGrid => {
                self.open = !self.open;
                self.tab = Tab::Weapons;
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

    /// React to a UI action on the Craft tab (#609); anything else is `None`.
    pub fn handle_craft(&mut self, action: UiAction, view: &CraftView) -> CraftOutcome {
        if !self.open || self.tab != Tab::Craft || view.entries.is_empty() {
            return CraftOutcome::None;
        }
        let n = view.entries.len();
        self.craft_cursor = self.craft_cursor.min(n - 1);
        match action {
            UiAction::GridMove(dx, dy) => {
                let (row, col) = (self.craft_cursor / 2, self.craft_cursor % 2);
                let rows = n.div_ceil(2);
                let col = (col as i32 + i32::from(dx)).rem_euclid(2) as usize;
                let row = (row as i32 + i32::from(dy)).rem_euclid(rows as i32) as usize;
                self.craft_cursor = (row * 2 + col).min(n - 1);
                CraftOutcome::None
            }
            UiAction::GridConfirm => self.craft_selected(view),
            _ => CraftOutcome::None,
        }
    }

    /// Craft the highlighted recipe, or say why not.
    pub fn craft_selected(&mut self, view: &CraftView) -> CraftOutcome {
        let Some(e) = view.entries.get(self.craft_cursor) else {
            return CraftOutcome::None;
        };
        match &e.refusal {
            None => {
                self.open = false;
                CraftOutcome::Craft(e.recipe)
            }
            Some(why) => CraftOutcome::Refused(format!("{}: {why}", e.name)),
        }
    }

    /// The recipe card under screen point `at` on the Craft tab (mouse hover and click).
    pub fn craft_at(
        &self,
        entries: &[GridEntry],
        view: &CraftView,
        viewport: Vec2,
        scale: f32,
        at: Vec2,
    ) -> Option<usize> {
        if !self.open || self.tab != Tab::Craft {
            return None;
        }
        let l = self.pane(entries, Some(view), viewport, scale);
        let c = craft_layout(&l, view.entries.len());
        (0..view.entries.len()).find(|&i| {
            let (min, size) = c.card(i);
            at.x >= min.x && at.x < min.x + size.x && at.y >= min.y && at.y < min.y + size.y
        })
    }

    /// The tab whose label is under screen point `at`, if the pane has tabs.
    pub fn tab_at(
        &self,
        entries: &[GridEntry],
        viewport: Vec2,
        scale: f32,
        at: Vec2,
    ) -> Option<Tab> {
        if !self.open || !self.craft_on {
            return None;
        }
        let l = layout(entries, viewport, scale);
        let l = if self.tab == Tab::Craft {
            craft_pane(l, 17, viewport)
        } else {
            l
        };
        tab_rects(&l).into_iter().find_map(|(tab, min, size)| {
            (at.x >= min.x && at.x < min.x + size.x && at.y >= min.y && at.y < min.y + size.y)
                .then_some(tab)
        })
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

    /// The cell `(row, column)` holding `weapon`, if it's listed.
    pub fn position_of(
        &self,
        entries: &[GridEntry],
        weapon: Option<WeaponId>,
    ) -> Option<(usize, usize)> {
        let weapon = weapon?;
        rows(entries)
            .iter()
            .enumerate()
            .find_map(|(r, row)| row.iter().position(|e| e.weapon == weapon).map(|c| (r, c)))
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
        if !self.open || self.tab == Tab::Craft {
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
        craft: Option<&CraftView>,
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
        } = self.pane(entries, craft, viewport, scale);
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
        let full = self.pane(entries, craft, viewport, scale);
        let shift = origin - full.origin;
        if self.craft_on {
            for (tab, min, size) in tab_rects(&full) {
                let on = tab == self.tab;
                let min = min + shift;
                batch.panel(
                    min,
                    size,
                    if on {
                        [0.06, 0.047, 0.038, 0.94]
                    } else {
                        [0.03, 0.025, 0.02, 0.8]
                    },
                );
                if on {
                    batch.rect(
                        min + Vec2::new(6.0 * u, 2.0 * u),
                        Vec2::new(size.x - 12.0 * u, 2.5 * u),
                        ACCENT,
                    );
                }
                let (name, key) = match tab {
                    Tab::Weapons => ("Weapons", "Q"),
                    Tab::Craft => ("Craft", "E"),
                };
                let label = format!("{name}  {key}");
                batch.text_centered(
                    &label,
                    min.x + size.x / 2.0,
                    min.y + (size.y - small) / 2.0,
                    small,
                    if on { WHITE } else { MUTED },
                );
            }
        }
        if self.tab == Tab::Craft {
            if let Some(view) = craft {
                self.draw_craft(batch, view, &full, shift, r);
            }
            return;
        }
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
            // How to use it (#575), in the accent colour.
            if !e.how.is_empty() {
                batch.text(
                    &e.how,
                    Vec2::new(tx, origin.y + pad + big + small + 12.0 * u),
                    small,
                    [1.0, 0.8, 0.42, 1.0],
                );
            }
        }
        let keys = if self.craft_on {
            "Arrows or 1-9 move  -  Enter or click picks  -  F-key pins  -  E crafts  -  Esc closes"
        } else {
            "Arrows or 1-9 move  -  Enter or click picks  -  F-key pins  -  Esc closes"
        };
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

impl WeaponGrid {
    /// The Craft tab's contents in the pane laid out by `l`, moved by `shift` (the slide).
    fn draw_craft(&self, batch: &mut HudBatch, view: &CraftView, l: &Layout, shift: Vec2, r: f32) {
        let (u, small, text) = (l.u, l.small, l.text);
        let origin = l.origin + shift;
        let pad = 14.0 * u;
        // Header: the team's materials, held ones bright.
        batch.text(
            "Materials",
            origin + Vec2::new(pad, pad),
            (20.0 * u).max(16.0),
            WHITE,
        );
        let isz = 30.0 * u;
        let mut x = origin.x + pad;
        let y = origin.y + pad + (20.0 * u).max(16.0) + 10.0 * u;
        for p in &view.pouch {
            let held = p.count > 0;
            let t = p.count.to_string();
            let tw = HudBatch::text_width(&t, text);
            let cell = isz + 8.0 * u + tw + 14.0 * u;
            batch.panel(
                Vec2::new(x, y),
                Vec2::new(cell - 6.0 * u, isz + 6.0 * u),
                if held {
                    [0.16, 0.13, 0.08, 0.95]
                } else {
                    [0.08, 0.07, 0.06, 0.8]
                },
            );
            let k = if held { 1.0 } else { 0.45 };
            batch.icon(
                &p.icon,
                Vec2::new(x + 3.0 * u + isz / 2.0, y + 3.0 * u + isz / 2.0),
                Vec2::splat(isz),
                false,
                [k, k, k, 1.0],
            );
            batch.text(
                &t,
                Vec2::new(x + isz + 8.0 * u, y + (isz + 6.0 * u - text) / 2.0),
                text,
                if held { AMMO } else { MUTED },
            );
            x += cell;
        }
        // Recipe cards, two columns.
        let c = craft_layout(l, view.entries.len());
        for (i, e) in view.entries.iter().enumerate() {
            let (min, size) = c.card(i);
            let row = i / 2;
            let p = ((r - 0.25 - row as f32 * 0.05) / 0.6).clamp(0.0, 1.0);
            let dx = if self.open {
                (1.0 - ease_out(p)) * 48.0 * u
            } else {
                0.0
            };
            let min = min + shift + Vec2::new(dx, 0.0);
            let hl = self.craft_cursor == i;
            let ready = e.refusal.is_none();
            if hl {
                let b = 3.0 * u;
                batch.panel(min - Vec2::splat(b), size + 2.0 * b, ACCENT);
            }
            let bg = match (hl, ready) {
                (true, _) => [0.24, 0.2, 0.14, 1.0],
                (false, true) => [0.17, 0.14, 0.09, 0.98],
                (false, false) => [0.1, 0.085, 0.07, 0.98],
            };
            batch.panel(min, size, bg);
            if ready {
                batch.rect(
                    min + Vec2::new(0.0, 4.0 * u),
                    Vec2::new(3.5 * u, size.y - 8.0 * u),
                    GOOD,
                );
            }
            let osz = size.y - 10.0 * u;
            let dim = if ready { 1.0 } else { 0.6 };
            batch.icon(
                &e.icon,
                min + Vec2::new(5.0 * u + osz / 2.0, size.y / 2.0),
                Vec2::splat(osz),
                false,
                [dim, dim, dim, 1.0],
            );
            let tx = min.x + osz + 14.0 * u;
            batch.text(
                &e.name,
                Vec2::new(tx, min.y + 5.0 * u),
                text,
                if ready { WHITE } else { MUTED },
            );
            let nw = HudBatch::text_width(&e.name, text);
            let ox = tx + nw + 10.0 * u;
            if ox + HudBatch::text_width(&e.output, small) < min.x + size.x - 6.0 * u {
                batch.text(
                    &e.output,
                    Vec2::new(ox, min.y + 5.0 * u + (text - small) * 0.6),
                    small,
                    AMMO,
                );
            }
            // Inputs: icon, then owned / needed (red when short).
            let iy = min.y + size.y - small - 6.0 * u;
            let is = small * 1.3;
            let mut ix = tx;
            for inp in &e.inputs {
                batch.icon(
                    &inp.icon,
                    Vec2::new(ix + is / 2.0, iy + small / 2.0),
                    Vec2::splat(is),
                    false,
                    WHITE,
                );
                let t = format!("{}/{}", inp.have.min(99), inp.need);
                let enough = inp.have >= u16::from(inp.need);
                batch.text(
                    &t,
                    Vec2::new(ix + is + 3.0 * u, iy),
                    small,
                    if enough { GOOD } else { LOCK },
                );
                ix += is + HudBatch::text_width(&t, small) + 14.0 * u;
            }
        }
        // Footer: the highlighted recipe's state, then the keys.
        if let Some(e) = view.entries.get(self.craft_cursor) {
            let (t, col) = match &e.refusal {
                None => (format!("Enter crafts {}: {}", e.name, e.output), AMMO),
                Some(why) => (format!("{}: {why}", e.name), LOCK),
            };
            batch.text_centered(
                &t,
                origin.x + l.w / 2.0,
                origin.y + l.h - 2.0 * small - 16.0 * u,
                small,
                col,
            );
        }
        if view.entries.is_empty() {
            batch.text_centered(
                "No recipes in this match",
                origin.x + l.w / 2.0,
                origin.y + l.h / 2.0,
                text,
                MUTED,
            );
        }
        batch.text_centered(
            "Arrows move  -  Enter or click crafts  -  Q weapons  -  Esc closes",
            origin.x + l.w / 2.0,
            origin.y + l.h - small - 9.0 * u,
            small,
            MUTED,
        );
    }
}

impl WeaponGrid {
    /// The pane's layout for the tab showing: the weapon grid's, grown on the Craft tab
    /// until its cards fit (the pane keeps its size when switching tabs where it can).
    fn pane(
        &self,
        entries: &[GridEntry],
        craft: Option<&CraftView>,
        viewport: Vec2,
        scale: f32,
    ) -> Layout {
        let l = layout(entries, viewport, scale);
        match (self.tab, craft) {
            (Tab::Craft, Some(v)) => craft_pane(l, v.entries.len(), viewport),
            _ => l,
        }
    }
}

/// `l` grown (and re-centred) so `n` recipe cards fit at a comfortable size, within the
/// window, leaving room for the tabs above.
fn craft_pane(mut l: Layout, n: usize, viewport: Vec2) -> Layout {
    let u = l.u;
    let rows = n.div_ceil(2).max(1) as f32;
    let card = (l.small * 2.0 + 18.0 * u).max(44.0 * u);
    let need_h = craft_head(&l) + craft_foot(&l) + rows * (card + 6.0 * u);
    let need_w = 760.0 * u;
    let tabs = l.small + 16.0 * u;
    l.h = l.h.max(need_h).min(viewport.y - tabs - 4.0);
    l.w = l.w.max(need_w).min(0.97 * viewport.x);
    l.origin = Vec2::new(
        (viewport.x - l.w) * 0.5,
        ((viewport.y - l.h) * 0.5).max(tabs + 2.0),
    );
    l
}

fn craft_head(l: &Layout) -> f32 {
    let u = l.u;
    14.0 * u + (20.0 * u).max(16.0) + 10.0 * u + 36.0 * u + 12.0 * u
}

fn craft_foot(l: &Layout) -> f32 {
    2.0 * l.small + 30.0 * l.u
}

/// Where the Craft tab's cards go inside the pane laid out by `l`.
struct CraftLayout {
    top: Vec2,
    card: Vec2,
    gap: f32,
}

impl CraftLayout {
    fn card(&self, i: usize) -> (Vec2, Vec2) {
        let (row, col) = (i / 2, i % 2);
        let min = self.top
            + Vec2::new(
                col as f32 * (self.card.x + self.gap),
                row as f32 * (self.card.y + self.gap),
            );
        (min, self.card)
    }
}

fn craft_layout(l: &Layout, n: usize) -> CraftLayout {
    let u = l.u;
    let pad = 14.0 * u;
    let gap = 6.0 * u;
    let head = craft_head(l);
    let foot = craft_foot(l);
    let rows = n.div_ceil(2).max(1) as f32;
    let avail = l.h - head - foot;
    let ch = ((avail - gap * (rows - 1.0)) / rows).min(64.0 * u);
    let cw = (l.w - 2.0 * pad - gap) / 2.0;
    CraftLayout {
        top: l.origin + Vec2::new(pad, head),
        card: Vec2::new(cw, ch),
        gap,
    }
}

/// The pane's two tab labels, above its top-left corner: `(tab, min, size)`.
fn tab_rects(l: &Layout) -> [(Tab, Vec2, Vec2); 2] {
    let u = l.u;
    let size = Vec2::new(
        HudBatch::text_width("Weapons  Q", l.small) + 28.0 * u,
        l.small + 14.0 * u,
    );
    let y = (l.origin.y - size.y + 2.0 * u).max(0.0);
    let x = l.origin.x + 14.0 * u;
    [
        (Tab::Weapons, Vec2::new(x, y), size),
        (Tab::Craft, Vec2::new(x + size.x + 6.0 * u, y), size),
    ]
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
const GOOD: Rgba = [0.55, 0.95, 0.5, 1.0];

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
            how: String::new(),
            leader_only: false,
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
            g.draw(&mut b, &s, None, None, vp, 1.0);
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
        g.draw(&mut b, &s, None, None, vp, 1.0);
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
            None,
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

    #[test]
    fn how_to_quotes_the_keys_for_each_kind_of_weapon() {
        // #575.
        let c = tt_content::load::workspace_content();
        let k = crate::hud::KeyHints::default();
        let how = |id: &str| how_to(c.weapons.get(c.weapons.id_of(id).unwrap()).unwrap(), &k);
        assert!(
            how("bazooka").contains("hold Enter to power up"),
            "{}",
            how("bazooka")
        );
        let g = how("grenade");
        assert!(
            g.contains("1-5 sets the fuse") && g.contains("R bounce"),
            "{g}"
        );
        assert!(how("girder").contains("R turns it"), "{}", how("girder"));
        assert!(
            how("teleport").contains("Ctrl + arrows"),
            "{}",
            how("teleport")
        );
        let mouse = crate::hud::KeyHints {
            mouse: true,
            ..Default::default()
        };
        let t = how_to(
            c.weapons.get(c.weapons.id_of("teleport").unwrap()).unwrap(),
            &mouse,
        );
        assert_eq!(t, "Click where it goes");
    }
}
