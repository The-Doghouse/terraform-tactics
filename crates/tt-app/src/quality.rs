//! Picking the graphics quality by measured frame time (#587).
//!
//! On `Auto`, [`Governor`] watches each frame's cost: the GPU's own time when the renderer
//! can time its passes, else the wall time between frames. It takes the median of every
//! [`WINDOW`] frames, and two windows in a row over budget ([`GPU_BUDGET_MS`],
//! [`WALL_BUDGET_MS`]) step the tier down. Only GPU timings can show headroom (behind vsync
//! the wall time is the refresh period), so only they step it back up. The tier it settles on is remembered in its own small file, so the
//! next launch starts there rather than stuttering while it finds it again.

use tt_render::Quality;
use tt_ui::input::QualitySetting;

/// The GPU's budget a frame: 60 fps' 16.7 ms less room for the CPU's share.
pub const GPU_BUDGET_MS: f32 = 13.0;
/// The wall time's: behind vsync a 60 Hz frame takes 16.7 ms however light it is, so only
/// frames clearly missing it (under ~52 fps) count as too slow.
pub const WALL_BUDGET_MS: f32 = 19.0;
/// Frames per measurement.
pub const WINDOW: usize = 90;
/// Windows over budget in a row before stepping down.
const DOWN_AFTER: u32 = 2;
/// Windows with plenty of headroom (GPU under this share of the budget) before stepping up.
const UP_AFTER: u32 = 10;
const UP_SHARE: f32 = 0.35;
/// Frames longer than this are hitches (loading, a hidden window), not load: ignored.
const HITCH_MS: f32 = 250.0;

/// The quality tier, chosen or measured.
#[derive(Debug)]
pub struct Governor {
    setting: QualitySetting,
    tier: Quality,
    samples: Vec<f32>,
    /// The samples come from GPU timings.
    gpu: bool,
    over: u32,
    under: u32,
    /// Windows to skip after a change, while the new tier settles.
    settle: u32,
}

impl Governor {
    /// A governor for `setting`; on `Auto` it starts at `remembered` (else High).
    pub fn new(setting: QualitySetting, remembered: Option<Quality>) -> Governor {
        Governor {
            setting,
            tier: setting
                .fixed()
                .unwrap_or(remembered.unwrap_or(Quality::High)),
            samples: Vec::with_capacity(WINDOW),
            gpu: false,
            over: 0,
            under: 0,
            settle: 1,
        }
    }

    /// The tier to draw at.
    pub fn tier(&self) -> Quality {
        self.tier
    }

    /// The player changed the setting: a fixed tier applies at once; `Auto` carries on
    /// from the tier now in use.
    pub fn set_setting(&mut self, setting: QualitySetting) {
        self.setting = setting;
        if let Some(t) = setting.fixed() {
            self.tier = t;
        }
        self.reset();
    }

    fn reset(&mut self) {
        self.samples.clear();
        self.over = 0;
        self.under = 0;
        self.settle = 1;
    }

    /// One frame: `wall_ms` since the last one, and `gpu_ms`, the GPU's time for it if the
    /// renderer measures that. Returns the new tier when it changes.
    pub fn frame(&mut self, wall_ms: f32, gpu_ms: Option<f32>) -> Option<Quality> {
        if self.setting != QualitySetting::Auto || wall_ms > HITCH_MS {
            return None;
        }
        let gpu = gpu_ms.filter(|g| *g > 0.0);
        if gpu.is_some() != self.gpu {
            // The measure changed (timings started or stopped): start the window again.
            self.gpu = gpu.is_some();
            self.samples.clear();
        }
        self.samples.push(gpu.unwrap_or(wall_ms));
        if self.samples.len() < WINDOW {
            return None;
        }
        self.samples.sort_by(f32::total_cmp);
        let median = self.samples[WINDOW / 2];
        self.samples.clear();
        if self.settle > 0 {
            self.settle -= 1;
            return None;
        }
        let budget = if self.gpu {
            GPU_BUDGET_MS
        } else {
            WALL_BUDGET_MS
        };
        self.over = if median > budget { self.over + 1 } else { 0 };
        self.under = if self.gpu && median < budget * UP_SHARE {
            self.under + 1
        } else {
            0
        };
        let next = if self.over >= DOWN_AFTER {
            self.tier.lower()
        } else if self.under >= UP_AFTER {
            higher(self.tier)
        } else {
            None
        };
        let next = next?;
        self.tier = next;
        self.reset();
        Some(next)
    }
}

/// The next tier up, if any.
fn higher(q: Quality) -> Option<Quality> {
    match q {
        Quality::High => None,
        Quality::Medium => Some(Quality::High),
        Quality::Low => Some(Quality::Medium),
    }
}

/// A tier's name in the remembered-tier file.
pub fn tier_name(q: Quality) -> &'static str {
    match q {
        Quality::High => "high",
        Quality::Medium => "medium",
        Quality::Low => "low",
    }
}

/// The tier a remembered-tier file names.
pub fn parse_tier(s: &str) -> Option<Quality> {
    Quality::ALL.into_iter().find(|q| tier_name(*q) == s.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(g: &mut Governor, frames: usize, wall: f32, gpu: Option<f32>) -> Vec<Quality> {
        (0..frames).filter_map(|_| g.frame(wall, gpu)).collect()
    }

    #[test]
    fn slow_frames_step_down_one_tier_at_a_time_and_stop_at_low() {
        let mut g = Governor::new(QualitySetting::Auto, None);
        assert_eq!(g.tier(), Quality::High);
        // The first window settles; two slow ones step down.
        assert_eq!(run(&mut g, WINDOW * 3, 30.0, None), vec![Quality::Medium]);
        assert_eq!(run(&mut g, WINDOW * 3, 30.0, None), vec![Quality::Low]);
        assert!(run(&mut g, WINDOW * 6, 30.0, None).is_empty());
    }

    #[test]
    fn steady_frames_and_hitches_change_nothing() {
        let mut g = Governor::new(QualitySetting::Auto, None);
        assert!(run(&mut g, WINDOW * 10, 16.6, None).is_empty());
        // A hitch now and then is not load.
        for i in 0..WINDOW * 10 {
            assert!(g
                .frame(if i % 20 == 0 { 400.0 } else { 16.6 }, None)
                .is_none());
        }
        // A few long frames in a window don't move the median.
        for i in 0..WINDOW * 10 {
            assert!(g
                .frame(if i % 5 == 0 { 40.0 } else { 16.6 }, None)
                .is_none());
        }
        assert_eq!(g.tier(), Quality::High);
    }

    #[test]
    fn gpu_headroom_steps_back_up_but_wall_time_never_does() {
        let mut g = Governor::new(QualitySetting::Auto, Some(Quality::Low));
        assert_eq!(g.tier(), Quality::Low);
        assert!(
            run(&mut g, WINDOW * 20, 6.9, None).is_empty(),
            "behind vsync"
        );
        let up = run(&mut g, WINDOW * 11, 6.9, Some(2.0));
        assert_eq!(up, vec![Quality::Medium]);
    }

    #[test]
    fn a_fixed_setting_never_moves() {
        let mut g = Governor::new(QualitySetting::Medium, Some(Quality::Low));
        assert_eq!(g.tier(), Quality::Medium);
        assert!(run(&mut g, WINDOW * 10, 60.0, None).is_empty());
        g.set_setting(QualitySetting::Low);
        assert_eq!(g.tier(), Quality::Low);
    }

    #[test]
    fn tier_names_round_trip() {
        for q in Quality::ALL {
            assert_eq!(parse_tier(tier_name(q)), Some(q));
        }
        assert_eq!(parse_tier("ultra"), None);
    }
}
