//! Match modifiers on screen (#532): slot-machine reels as the match opens, then a badge
//! in the bottom right listing what's in play.
//!
//! The reels spin through every modifier's name, slowing, and land one by one on the
//! match's own (the sim already has them: this is presentation only). Each swap is a tick
//! and each landing a clunk, taken by the app with [`ModifierReel::take_cues`].

use glam::Vec2;
use tt_render::hud::{HudBatch, Rgba};

use crate::hud::{CREAM, MIN_TEXT};

const GOLD: Rgba = [1.0, 0.8, 0.36, 1.0];
const CARD: Rgba = [0.09, 0.075, 0.06, 1.0];
/// When the first reel lands, s after the card shows.
const FIRST_LAND_S: f32 = 1.1;
/// Between landings.
const LAND_GAP_S: f32 = 0.6;
/// How long the card holds once every reel has landed.
const HOLD_S: f32 = 2.4;
const FADE_S: f32 = 0.4;
/// The reels' clatter, at most this often.
const TICK_GAP_S: f32 = 0.06;

/// One modifier as shown: name and line.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    /// Display name.
    pub name: String,
    /// What it does.
    pub description: String,
}

/// The reels and the badge.
#[derive(Clone, Debug, Default)]
pub struct ModifierReel {
    active: Vec<Shown>,
    /// Every modifier's name, for the spin.
    pool: Vec<String>,
    /// When the card first drew.
    start: Option<f32>,
    /// Each reel's spin, in names (a tick at each whole one), and reels landed.
    phase: Vec<f32>,
    /// The last draw's time, for the spin.
    last: Option<f32>,
    /// When the last tick sounded: at most one every [`TICK_GAP_S`], however many reels.
    tick_at: f32,
    landed: usize,
    ticks: u32,
    lands: u32,
}

impl ModifierReel {
    /// A match starts with `active` modifiers; `pool` names every modifier there is.
    /// Starts the reels again on the next draw.
    pub fn set(&mut self, active: Vec<Shown>, pool: Vec<String>) {
        *self = ModifierReel {
            phase: vec![0.0; active.len()],
            active,
            pool,
            ..ModifierReel::default()
        };
    }

    /// What's in play.
    pub fn active(&self) -> &[Shown] {
        &self.active
    }

    /// Sounds since the last call: reel ticks and landings (each at most one a frame).
    pub fn take_cues(&mut self) -> (bool, bool) {
        let c = (self.ticks > 0, self.lands > 0);
        self.ticks = 0;
        self.lands = 0;
        c
    }

    /// Whether the reels' card is still up at `time`.
    pub fn showing(&self, time: f32) -> bool {
        !self.active.is_empty() && self.start.is_none_or(|s| time - s < self.card_s())
    }

    fn land_s(i: usize) -> f32 {
        FIRST_LAND_S + LAND_GAP_S * i as f32
    }

    fn card_s(&self) -> f32 {
        Self::land_s(self.active.len().saturating_sub(1)) + HOLD_S + FADE_S
    }

    /// Draw the reels (while they show) or the badge. `scale` is the HUD scale; `hide`
    /// keeps the badge off while a pane covers its corner, and `wait` holds the reels
    /// (unstarted or paused, not drawn) while a card such as the controls covers them.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        batch: &mut HudBatch,
        vp: Vec2,
        scale: f32,
        time: f32,
        hide: bool,
        wait: bool,
    ) {
        if self.active.is_empty() {
            return;
        }
        let dt = self.last.map_or(0.0, |l| (time - l).clamp(0.0, 0.1));
        self.last = Some(time);
        if wait && self.showing(time) {
            if let Some(s) = self.start.as_mut() {
                *s += dt;
            }
            return;
        }
        let u = (vp.y / 1080.0).max(0.5) * scale;
        let small = (14.0 * u).max(MIN_TEXT);
        let start = *self.start.get_or_insert(time);
        let t = time - start;
        if t < self.card_s() {
            self.reels(batch, vp, u, small, t, dt);
        } else if !hide {
            self.badge(batch, vp, u, small);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn reels(&mut self, batch: &mut HudBatch, vp: Vec2, u: f32, small: f32, t: f32, dt: f32) {
        let n = self.active.len();
        let fade = ((self.card_s() - t) / FADE_S).clamp(0.0, 1.0) * (t / 0.2).clamp(0.0, 1.0);
        let title = (24.0 * u).max(MIN_TEXT);
        let name = (26.0 * u).max(MIN_TEXT);
        let row_h = name + small + 26.0 * u;
        let w = (620.0 * u).min(vp.x - 40.0 * u);
        let h = title + 30.0 * u + row_h * n as f32 + 10.0 * u;
        let min = Vec2::new((vp.x - w) / 2.0, vp.y * 0.33);
        let a = |c: Rgba, k: f32| [c[0], c[1], c[2], c[3] * fade * k];
        batch.panel(min, Vec2::new(w, h), a(CARD, 1.0));
        batch.text_centered(
            "MATCH MODIFIERS",
            vp.x / 2.0,
            min.y + 14.0 * u,
            title,
            a(GOLD, 1.0),
        );
        for (i, m) in self.active.iter().enumerate() {
            let y = min.y + title + 30.0 * u + row_h * i as f32;
            let land = Self::land_s(i);
            // The slot's window.
            let slot = Vec2::new(w - 60.0 * u, name + 14.0 * u);
            let smin = Vec2::new(min.x + 30.0 * u, y);
            batch.panel(smin, slot, a([0.0, 0.0, 0.0, 0.55], 1.0));
            if t < land {
                // Spinning: names swap ever slower as the landing nears, each sliding down
                // through the window.
                let left = (land - t).max(0.0);
                let rate = 4.0 + 22.0 * (left / land).powf(1.5);
                let before = self.phase[i];
                self.phase[i] += rate * dt;
                if self.phase[i].floor() > before.floor() && t - self.tick_at >= TICK_GAP_S {
                    self.tick_at = t;
                    self.ticks += 1;
                }
                let k = self.phase[i] as u32 + i as u32 * 7;
                let frac = self.phase[i].fract();
                let pick = if self.pool.is_empty() {
                    m.name.as_str()
                } else {
                    let h = (k as usize).wrapping_mul(2_654_435_761) ^ (i * 40503);
                    self.pool[h % self.pool.len()].as_str()
                };
                let dy = (frac - 0.5) * name * 0.5;
                let alpha = 1.0 - (frac - 0.5).abs() * 1.4;
                batch.text_centered(
                    pick,
                    vp.x / 2.0,
                    y + 7.0 * u + dy,
                    name,
                    a([0.8, 0.78, 0.74, 1.0], alpha.max(0.1)),
                );
            } else {
                if i >= self.landed {
                    self.landed = i + 1;
                    self.lands += 1;
                }
                // Landed: the name pops in gold and its line appears under the slot.
                let since = t - land;
                let pop = 1.0 + 0.18 * (1.0 - (since / 0.25).clamp(0.0, 1.0));
                let flash = (1.0 - since / 0.4).clamp(0.0, 1.0);
                if flash > 0.0 {
                    batch.panel(smin, slot, a([1.0, 0.85, 0.4, 0.35], flash));
                }
                let sz = name * pop;
                batch.text_centered(
                    &m.name,
                    vp.x / 2.0,
                    y + 7.0 * u - (sz - name) / 2.0,
                    sz,
                    a(GOLD, 1.0),
                );
                let line = (since / 0.3).clamp(0.0, 1.0);
                batch.text_centered(
                    &m.description,
                    vp.x / 2.0,
                    y + slot.y + 6.0 * u,
                    small,
                    a(CREAM, line),
                );
            }
        }
    }

    fn badge(&self, batch: &mut HudBatch, vp: Vec2, u: f32, small: f32) {
        let pad = 8.0 * u;
        let h = small + 2.0 * pad;
        let dot = small * 0.55;
        let right = vp.x - 20.0 * u;
        let bottom = vp.y - 20.0 * u;
        for (i, m) in self.active.iter().rev().enumerate() {
            let w = dot + 8.0 * u + HudBatch::text_width(&m.name, small) + 2.0 * pad;
            let min = Vec2::new(right - w, bottom - h * (i + 1) as f32 - 6.0 * u * i as f32);
            batch.panel(min, Vec2::new(w, h), [0.0, 0.0, 0.0, 0.5]);
            batch.icon(
                "hud/disc",
                min + Vec2::new(pad + dot / 2.0, h / 2.0),
                Vec2::splat(dot),
                false,
                GOLD,
            );
            batch.text(
                &m.name,
                min + Vec2::new(pad + dot + 8.0 * u, pad),
                small,
                CREAM,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(n: &str) -> Shown {
        Shown {
            name: n.into(),
            description: format!("{n} does things"),
        }
    }

    #[test]
    fn reels_tick_land_in_order_then_leave_a_badge() {
        let mut r = ModifierReel::default();
        r.set(
            vec![shown("Moon Base"), shown("Glass Jaw")],
            vec!["Moon Base".into(), "Glass Jaw".into(), "Blitz".into()],
        );
        let mut b = HudBatch::default();
        let vp = Vec2::new(1920.0, 1080.0);
        let (mut ticks, mut lands) = (0, 0);
        let mut t = 10.0;
        while t < 16.5 {
            b.clear();
            r.draw(&mut b, vp, 1.0, t, false, t < 10.5);
            let (k, l) = r.take_cues();
            ticks += u32::from(k);
            lands += u32::from(l);
            t += 1.0 / 60.0;
        }
        assert!((15..=60).contains(&ticks), "{ticks} ticks");
        assert_eq!(lands, 2);
        assert!(!r.showing(t));
        // The badge is two plates with the names.
        assert!(!b.items.is_empty());
        let mut none = ModifierReel::default();
        none.draw(&mut b, vp, 1.0, 0.0, false, false);
        assert!(!none.showing(0.0));
    }
}
