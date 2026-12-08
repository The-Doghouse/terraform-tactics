//! The performance overlay (#578): F12 shows frame rate, frame and GPU time, the quality
//! tier, the costliest passes and a graph of recent frame times against the 60 fps line.
//! Window-level like F11 (not a rebindable action), and presentation only.

use glam::Vec2;
use std::collections::VecDeque;
use tt_render::hud::HudBatch;

/// Frames the graph shows.
pub const HISTORY: usize = 240;
/// The graph's top, ms (two 60 Hz frames).
const GRAPH_MS: f32 = 33.4;
/// 60 fps' frame.
const FRAME_60_MS: f32 = 1000.0 / 60.0;

/// Recent frames, newest last.
#[derive(Debug, Default)]
pub struct PerfGraph {
    /// Wall time between frames, ms.
    frames: VecDeque<f32>,
    /// The GPU's time for each frame (lagging a frame or two), ms; 0 without timings.
    gpu: VecDeque<f32>,
    /// The latest per-pass timings, costliest first.
    passes: Vec<(&'static str, f32)>,
    /// The quality tier in use.
    pub quality: Option<tt_render::Quality>,
}

impl PerfGraph {
    /// Record a frame: `wall_ms` since the last one, and the renderer's latest timings.
    pub fn push(&mut self, wall_ms: f32, timings: &[tt_render::PassTiming]) {
        if self.frames.len() == HISTORY {
            self.frames.pop_front();
            self.gpu.pop_front();
        }
        self.frames.push_back(wall_ms);
        self.gpu.push_back(timings.iter().map(|t| t.ms).sum());
        self.passes = timings.iter().map(|t| (t.name, t.ms)).collect();
        self.passes.sort_by(|a, b| b.1.total_cmp(&a.1));
    }

    /// Mean wall time over the last second or so, ms.
    pub fn mean_ms(&self) -> f32 {
        let n = self.frames.len().min(60);
        if n == 0 {
            return 0.0;
        }
        self.frames.iter().rev().take(n).sum::<f32>() / n as f32
    }

    /// The slowest of the frames shown, ms.
    pub fn worst_ms(&self) -> f32 {
        self.frames.iter().copied().fold(0.0, f32::max)
    }

    /// Draw it in the top-left corner, `u` HUD units per 1080p px.
    pub fn draw(&self, batch: &mut HudBatch, u: f32) {
        let text = (14.0 * u).max(14.0);
        let pad = 10.0 * u;
        let mean = self.mean_ms();
        let gpu = self.gpu.back().copied().unwrap_or(0.0);
        let ok = [0.55, 0.95, 0.5, 1.0];
        let tone = |ms: f32| {
            if ms <= FRAME_60_MS * 1.05 {
                ok
            } else if ms <= FRAME_60_MS * 1.5 {
                [1.0, 0.75, 0.3, 1.0]
            } else {
                [1.0, 0.4, 0.3, 1.0]
            }
        };
        let fps = if mean > 0.0 { 1000.0 / mean } else { 0.0 };
        let mut lines = vec![(
            format!(
                "{fps:.0} fps   frame {mean:.1} ms   worst {:.1} ms",
                self.worst_ms()
            ),
            tone(mean),
        )];
        let gpu_line = if gpu > 0.0 {
            format!("GPU {gpu:.2} ms")
        } else {
            "GPU time not measured here".to_string()
        };
        let quality = self
            .quality
            .map_or(String::new(), |q| format!("   quality {q:?}"));
        lines.push((format!("{gpu_line}{quality}"), [0.92, 0.9, 0.82, 1.0]));
        for (name, ms) in self.passes.iter().take(5) {
            lines.push((format!("  {name:<12} {ms:6.2} ms"), [0.75, 0.73, 0.66, 1.0]));
        }
        let text_w = lines
            .iter()
            .map(|(l, _)| HudBatch::text_width(l, text))
            .fold(0.0, f32::max);
        let gw = (HISTORY as f32 * 1.5 * u).max(text_w);
        let gh = 70.0 * u;
        let size = Vec2::new(
            gw + 2.0 * pad,
            lines.len() as f32 * text * 1.25 + gh + 2.5 * pad,
        );
        let at = Vec2::new(16.0 * u, 70.0 * u);
        batch.panel(at, size, [0.05, 0.04, 0.03, 0.82]);
        let mut y = at.y + pad;
        for (l, c) in &lines {
            batch.text(l, Vec2::new(at.x + pad, y), text, *c);
            y += text * 1.25;
        }
        // The graph: a bar a frame (the GPU's share darker at its foot), the 60 fps line
        // across it.
        let g0 = Vec2::new(at.x + pad, y + pad * 0.5);
        batch.rect(g0, Vec2::new(gw, gh), [0.0, 0.0, 0.0, 0.35]);
        let bar = gw / HISTORY as f32;
        let start = HISTORY - self.frames.len();
        for (i, (&ms, &g)) in self.frames.iter().zip(&self.gpu).enumerate() {
            let x = g0.x + (start + i) as f32 * bar;
            let h = (ms / GRAPH_MS).min(1.0) * gh;
            batch.rect(
                Vec2::new(x, g0.y + gh - h),
                Vec2::new(bar.max(1.0), h),
                tone(ms),
            );
            if g > 0.0 {
                let hg = (g / GRAPH_MS).min(1.0) * gh;
                batch.rect(
                    Vec2::new(x, g0.y + gh - hg),
                    Vec2::new(bar.max(1.0), hg),
                    [0.2, 0.45, 0.9, 0.9],
                );
            }
        }
        let y60 = g0.y + gh - FRAME_60_MS / GRAPH_MS * gh;
        batch.rect(
            Vec2::new(g0.x, y60),
            Vec2::new(gw, u.max(1.0)),
            [1.0, 1.0, 1.0, 0.5],
        );
        batch.text(
            "60 fps",
            Vec2::new(
                g0.x + gw - HudBatch::text_width("60 fps", text),
                y60 - text - 2.0,
            ),
            text,
            [1.0, 1.0, 1.0, 0.6],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_keeps_a_window_of_frames_and_draws() {
        let mut p = PerfGraph::default();
        let t = [tt_render::PassTiming {
            name: "terrain",
            ms: 2.0,
        }];
        for i in 0..HISTORY + 50 {
            p.push(if i % 10 == 0 { 40.0 } else { 16.0 }, &t);
        }
        assert_eq!(p.frames.len(), HISTORY);
        assert!((p.worst_ms() - 40.0).abs() < 1e-3);
        assert!(p.mean_ms() > 16.0 && p.mean_ms() < 20.0);
        let mut b = HudBatch::default();
        p.draw(&mut b, 1.0);
        assert!(!b.items.is_empty());
    }
}
