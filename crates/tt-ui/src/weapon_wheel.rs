//! The weapon wheel (#522): a quick pick of up to eight weapons, the team's recent ones and its
//! quick slots, laid out round a point. The mouse (right-click opens it where the pointer is)
//! or a pad's right stick points at a slice; a click, Enter or the pad's South picks it; Esc,
//! or pointing at the middle and confirming, closes it. The grid (Tab) stays for the full
//! roster.

use crate::weapon_grid::{category_color, GridEntry};
use glam::Vec2;
use tt_proto::WeaponId;
use tt_render::hud::HudBatch;

/// At most this many slices.
pub const MAX_SLICES: usize = 8;
/// The wheel's radius to the slices' centres, HUD units (1 = 1080p px).
const RADIUS: f32 = 120.0;
/// Inside this many HUD units of the middle, nothing is pointed at.
const DEAD: f32 = 36.0;

/// The weapon wheel's state.
#[derive(Clone, Debug, Default)]
pub struct WeaponWheel {
    /// Open, and where (screen px).
    at: Option<Vec2>,
    /// The weapons on it, clockwise from the top.
    entries: Vec<GridEntry>,
    /// The slice pointed at.
    hover: Option<usize>,
}

/// The wheel's entries: `recent` weapons first (most recent first), then `slots`, each once,
/// only those in `available` (the grid's entries, which carry ammo and locks) that can be
/// used now, at most [`MAX_SLICES`].
pub fn entries(available: &[GridEntry], recent: &[WeaponId], slots: &[WeaponId]) -> Vec<GridEntry> {
    let mut out: Vec<GridEntry> = Vec::new();
    for id in recent.iter().chain(slots) {
        if out.len() >= MAX_SLICES || out.iter().any(|e| e.weapon == *id) {
            continue;
        }
        if let Some(e) = available.iter().find(|e| e.weapon == *id) {
            if e.locked_rounds == 0 && e.ammo != Some(0) {
                out.push(e.clone());
            }
        }
    }
    out
}

impl WeaponWheel {
    /// Open at screen point `at` with `entries` (nothing happens with none).
    pub fn open(&mut self, at: Vec2, entries: Vec<GridEntry>) {
        if entries.is_empty() {
            return;
        }
        self.at = Some(at);
        self.entries = entries;
        self.hover = None;
    }

    /// Close without picking.
    pub fn close(&mut self) {
        self.at = None;
        self.hover = None;
    }

    /// Whether it's open.
    pub fn is_open(&self) -> bool {
        self.at.is_some()
    }

    /// Its weapons, clockwise from the top.
    pub fn entries(&self) -> &[GridEntry] {
        &self.entries
    }

    /// The slice pointed at.
    pub fn hovered(&self) -> Option<usize> {
        self.hover
    }

    /// Point at screen `p` (the mouse): the slice in that direction from the middle, or
    /// none inside the dead zone. `scale` is the HUD scale.
    pub fn point(&mut self, p: Vec2, scale: f32) {
        if let Some(c) = self.at {
            let d = p - c;
            self.hover = (d.length() >= DEAD * scale).then(|| self.slice_toward(d));
        }
    }

    /// Point along `dir` (a pad's right stick: x right, y up); `None` (at rest) keeps it.
    pub fn steer(&mut self, dir: Option<Vec2>) {
        if let (Some(_), Some(d)) = (self.at, dir) {
            self.hover = Some(self.slice_toward(Vec2::new(d.x, -d.y)));
        }
    }

    /// Pick the slice pointed at: its weapon, and the wheel closes. Pointing at nothing just
    /// closes it.
    pub fn confirm(&mut self) -> Option<WeaponId> {
        let picked = self
            .hover
            .and_then(|i| self.entries.get(i))
            .map(|e| e.weapon);
        self.close();
        picked
    }

    /// The slice toward screen direction `d` (y down), clockwise from the top.
    fn slice_toward(&self, d: Vec2) -> usize {
        let n = self.entries.len().max(1);
        // Angle clockwise from straight up, 0..TAU.
        let a = d.x.atan2(-d.y).rem_euclid(std::f32::consts::TAU);
        let step = std::f32::consts::TAU / n as f32;
        ((a + step / 2.0) / step) as usize % n
    }

    /// Slice `i`'s centre (screen px) for a wheel at `c`.
    fn centre(&self, c: Vec2, i: usize, scale: f32) -> Vec2 {
        let n = self.entries.len().max(1);
        let a = i as f32 * std::f32::consts::TAU / n as f32;
        c + Vec2::new(a.sin(), -a.cos()) * RADIUS * scale
    }

    /// Draw it (if open), kept on screen. `scale` is the HUD scale (1 = 1080p).
    pub fn draw(&self, batch: &mut HudBatch, viewport: Vec2, scale: f32) {
        let Some(at) = self.at else {
            return;
        };
        let u = scale;
        let reach = (RADIUS + 44.0) * u;
        let c = at.clamp(
            Vec2::splat(reach),
            (viewport - Vec2::splat(reach)).max(Vec2::splat(reach)),
        );
        // A dark disc of panels behind it.
        let back = (RADIUS + 52.0) * u;
        batch.panel(
            c - Vec2::splat(back),
            Vec2::splat(back * 2.0),
            [0.06, 0.047, 0.038, 0.78],
        );
        let cell = 64.0 * u;
        for (i, e) in self.entries.iter().enumerate() {
            let p = self.centre(c, i, u);
            let lit = self.hover == Some(i);
            let size = if lit { cell * 1.18 } else { cell };
            batch.panel(
                p - Vec2::splat(size / 2.0),
                Vec2::splat(size),
                category_color(e.category, if lit { 0.75 } else { 0.32 }),
            );
            batch.icon(&e.icon, p, Vec2::splat(size * 0.78), false, [1.0; 4]);
            if let Some(n) = e.ammo {
                let small = (14.0 * u).max(14.0);
                batch.text(
                    &format!("x{n}"),
                    p + Vec2::new(size * 0.18, size * 0.12),
                    small,
                    [1.0, 0.86, 0.45, 1.0],
                );
            }
        }
        // The pointed weapon's name in the middle.
        let text = (20.0 * u).max(14.0);
        let name = self
            .hover
            .and_then(|i| self.entries.get(i))
            .map_or("Pick a weapon", |e| e.name.as_str());
        batch.text_centered(name, c.x, c.y - text / 2.0, text, [1.0, 0.95, 0.85, 1.0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_content::weapon::Category;

    fn e(id: u16, ammo: Option<u32>, locked: u32) -> GridEntry {
        GridEntry {
            weapon: WeaponId(id),
            name: format!("w{id}"),
            category: Category::Projectile,
            ammo,
            locked_rounds: locked,
            description: String::new(),
            how: String::new(),
            leader_only: false,
            icon: String::new(),
            slot: None,
        }
    }

    #[test]
    fn recent_first_then_slots_each_once_and_only_usable() {
        let avail = [
            e(1, None, 0),
            e(2, Some(0), 0),
            e(3, None, 2),
            e(4, Some(3), 0),
            e(5, None, 0),
        ];
        let ids = |v: Vec<GridEntry>| v.into_iter().map(|e| e.weapon.0).collect::<Vec<_>>();
        let w = WeaponId;
        assert_eq!(
            ids(entries(
                &avail,
                &[w(4), w(2), w(1)],
                &[w(1), w(3), w(5), w(9)]
            )),
            [4, 1, 5]
        );
        let many: Vec<GridEntry> = (0..20).map(|i| e(i, None, 0)).collect();
        let all: Vec<WeaponId> = (0..20).map(w).collect();
        assert_eq!(entries(&many, &all, &[]).len(), MAX_SLICES);
    }

    #[test]
    fn pointing_picks_the_slice_in_that_direction() {
        let mut wh = WeaponWheel::default();
        wh.open(
            Vec2::new(500.0, 400.0),
            (0..4).map(|i| e(i, None, 0)).collect(),
        );
        assert!(wh.is_open());
        // Four slices: up, right, down, left.
        for (p, want) in [
            (Vec2::new(500.0, 300.0), 0),
            (Vec2::new(600.0, 400.0), 1),
            (Vec2::new(500.0, 500.0), 2),
            (Vec2::new(400.0, 400.0), 3),
        ] {
            wh.point(p, 1.0);
            assert_eq!(wh.hovered(), Some(want), "{p}");
        }
        // The middle points at nothing; confirming there just closes.
        wh.point(Vec2::new(505.0, 400.0), 1.0);
        assert_eq!(wh.hovered(), None);
        assert_eq!(wh.confirm(), None);
        assert!(!wh.is_open());
        // A stick (y up) picks too.
        wh.open(Vec2::ZERO, (0..4).map(|i| e(i, None, 0)).collect());
        wh.steer(Some(Vec2::new(0.0, -1.0)));
        assert_eq!(wh.confirm(), Some(WeaponId(2)), "down");
        // Nothing to show, nothing opens.
        wh.open(Vec2::ZERO, Vec::new());
        assert!(!wh.is_open());
    }
}
