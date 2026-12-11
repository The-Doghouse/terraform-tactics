//! The intro (#422): a short title card before the main menu, drawn with egui over the
//! menu's backdrop (or black while that is still being built).
//!
//! The logotype drops in and lands with a thud and a puff of dust, a mole pops up beside it
//! and blinks, a line fades in under it, and then everything fades to the menu, which
//! fades in as it goes. The `ui/intro` sting is timed to it. Any key or click skips to the
//! fade. It plays once per launch, not with command-line matches, and not when
//! `settings.ron` has `skip_intro: true`.

use egui::{Color32, FontId, Pos2, Vec2};

/// When the logotype lands, s (the sting's thud).
const LAND: f32 = 0.75;
/// When the mole pops up.
const POP: f32 = 0.9;
/// When the fade to the menu starts, and how long it takes.
const FADE: f32 = 2.3;
const FADE_S: f32 = 0.6;
/// The whole intro, s.
pub const LENGTH: f32 = FADE + FADE_S;

/// One piece of dust thrown up by the landing.
#[derive(Clone, Copy)]
struct Dust {
    pos: Vec2,
    vel: Vec2,
    r: f32,
}

/// The intro's state.
pub struct Splash {
    t: f32,
    dust: Vec<Dust>,
    /// The mole's open and blinking frames, if the atlas had them.
    mole: Option<[egui::TextureHandle; 2]>,
    /// The logotype (#747), if the atlas had it; else the title is set in the UI font.
    logo: Option<egui::TextureHandle>,
    sting_due: bool,
}

/// Ease out with a little overshoot.
fn back_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0) - 1.0;
    1.0 + t * t * (2.7 * t + 1.7)
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Splash {
    /// A new intro from the `splash` atlas's art.
    pub fn new(ctx: &egui::Context, art: Option<crate::files::SplashArt>) -> Splash {
        let o = egui::TextureOptions::LINEAR;
        let (mole, logo) = match art {
            Some(a) => (
                Some([
                    ctx.load_texture("splash-mole", a.mole[0].clone(), o),
                    ctx.load_texture("splash-mole-blink", a.mole[1].clone(), o),
                ]),
                a.logo.map(|l| ctx.load_texture("splash-logo", l, o)),
            ),
            None => (None, None),
        };
        Splash {
            t: 0.0,
            dust: Vec::new(),
            mole,
            logo,
            sting_due: true,
        }
    }

    /// Whether it's over (the menu takes the frame).
    pub fn done(&self) -> bool {
        self.t >= LENGTH
    }

    /// How opaque the menu under it is: 0 until the fade, then up to 1.
    pub fn menu_alpha(&self) -> f32 {
        smooth((self.t - FADE) / FADE_S)
    }

    /// A key or click: skip to the fade (or finish it).
    pub fn skip(&mut self) {
        self.t = if self.t < FADE { FADE } else { LENGTH };
        self.sting_due = false;
    }

    /// Advance by `dt` seconds. Returns true once, when the sting should start.
    pub fn advance(&mut self, dt: f32) -> bool {
        let before = self.t;
        self.t += dt.min(0.1);
        if before < LAND && self.t >= LAND {
            // The landing throws dust from under the logotype.
            let mut seed = 0x9e37_79b9u32;
            let mut rnd = move || {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed >> 8) as f32 / (1u32 << 24) as f32
            };
            self.dust = (0..28)
                .map(|i| {
                    let side = if i % 2 == 0 { -1.0 } else { 1.0 };
                    Dust {
                        pos: Vec2::new(side * (0.1 + 0.35 * rnd()), 0.0),
                        vel: Vec2::new(side * (0.15 + 0.4 * rnd()), -(0.25 + 0.45 * rnd())),
                        r: 0.004 + 0.008 * rnd(),
                    }
                })
                .collect();
        }
        let g = 1.6;
        for d in &mut self.dust {
            d.vel.y += g * dt;
            d.pos += d.vel * dt;
        }
        std::mem::take(&mut self.sting_due)
    }

    /// Draw it on egui's top layer over the whole window.
    pub fn draw(&self, ctx: &egui::Context) {
        let rect = ctx.content_rect();
        let p = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("splash"),
        ));
        let (w, h) = (rect.width(), rect.height());
        let unit = h.min(w * 0.6);
        let fade = 1.0 - smooth((self.t - FADE) / FADE_S);
        // Black, thinning to show the backdrop as the menu fades in.
        p.rect_filled(rect, 0.0, Color32::from_black_alpha((235.0 * fade) as u8));
        if fade <= 0.0 {
            return;
        }
        let alpha = |a: f32| (255.0 * a.clamp(0.0, 1.0) * fade) as u8;
        // A landing shake.
        let shake = if (LAND..LAND + 0.2).contains(&self.t) {
            let k = 1.0 - (self.t - LAND) / 0.2;
            Vec2::new(0.0, (self.t * 90.0).sin() * 6.0 * k)
        } else {
            Vec2::ZERO
        };
        let base = Pos2::new(rect.center().x, rect.top() + h * 0.42) + shake;
        // The logotype drops from above the window.
        let drop = back_out((self.t - 0.3) / (LAND - 0.3));
        let size = unit * 0.11;
        let title_at = Pos2::new(base.x, base.y - (1.0 - drop) * h * 0.7);
        // The logotype art (#747) is 4:1, as wide as the old title set in type.
        let logo_w = (w * 0.62).min(unit * 1.6);
        let logo_rect = egui::Rect::from_center_size(
            title_at - Vec2::new(0.0, logo_w / 8.0),
            Vec2::new(logo_w, logo_w / 4.0),
        );
        // The mole pops up behind the logotype's top right, peeking over it, and blinks.
        if let (Some(mole), true, true) = (&self.mole, self.t > POP, self.logo.is_some()) {
            let s = back_out((self.t - POP) / 0.35) * unit * 0.2;
            let centre = Pos2::new(
                logo_rect.right() - logo_w * 0.16,
                logo_rect.top() - s * 0.18,
            );
            let blink = (1.75..1.88).contains(&self.t);
            p.image(
                mole[usize::from(blink)].id(),
                egui::Rect::from_center_size(centre, Vec2::splat(s)),
                egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::from_white_alpha(alpha(1.0)),
            );
        }
        if let (Some(logo), true) = (&self.logo, self.t > 0.3) {
            p.image(
                logo.id(),
                logo_rect,
                egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::from_white_alpha(alpha(1.0)),
            );
        } else if self.t > 0.3 {
            let font = FontId::proportional(size);
            for (d, a) in [(6.0, 0.35), (3.5, 0.5), (2.0, 0.7)] {
                p.text(
                    title_at + Vec2::new(d * 0.6, d),
                    egui::Align2::CENTER_BOTTOM,
                    "TERRAFORM TACTICS",
                    font.clone(),
                    Color32::from_black_alpha(alpha(a)),
                );
            }
            // A dark rim, then the face twice a hair apart: egui has no bold weight.
            let rim = Color32::from_rgba_unmultiplied(0x3a, 0x1c, 0x08, alpha(1.0));
            let k = size * 0.03;
            for (dx, dy) in [
                (-1.0, 0.0),
                (1.0, 0.0),
                (0.0, -1.0),
                (0.0, 1.0),
                (-0.7, -0.7),
                (0.7, -0.7),
                (-0.7, 0.7),
                (0.7, 0.7),
            ] {
                p.text(
                    title_at + Vec2::new(dx * k, dy * k),
                    egui::Align2::CENTER_BOTTOM,
                    "TERRAFORM TACTICS",
                    font.clone(),
                    rim,
                );
            }
            for dx in [-0.012, 0.012] {
                p.text(
                    title_at + Vec2::new(dx * size, 0.0),
                    egui::Align2::CENTER_BOTTOM,
                    "TERRAFORM TACTICS",
                    font.clone(),
                    Color32::from_rgba_unmultiplied(0xff, 0xa0, 0x3c, alpha(1.0)),
                );
            }
        }
        // Dust from the landing.
        for d in &self.dust {
            let life = 1.0 - (self.t - LAND) / 1.1;
            if life > 0.0 {
                let at = base + Vec2::new(d.pos.x * unit, d.pos.y * unit);
                p.circle_filled(
                    at,
                    d.r * unit * (1.0 + (1.0 - life)),
                    Color32::from_rgba_unmultiplied(0xa8, 0x82, 0x58, alpha(life * 0.9)),
                );
            }
        }
        // Without the logotype's art, the mole pops up on the right of the title.
        if let (Some(mole), true, None) = (&self.mole, self.t > POP, &self.logo) {
            let s = back_out((self.t - POP) / 0.35) * unit * 0.16;
            let half = title_width(ctx, size) / 2.0;
            let centre = Pos2::new(base.x + half + unit * 0.12, base.y - s * 0.5);
            let blink = (1.75..1.88).contains(&self.t);
            p.image(
                mole[usize::from(blink)].id(),
                egui::Rect::from_center_size(centre, Vec2::splat(s)),
                egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::from_white_alpha(alpha(1.0)),
            );
        }
        // The tag line.
        let tag = smooth((self.t - 1.15) / 0.4);
        if tag > 0.0 {
            p.text(
                Pos2::new(base.x, base.y + unit * 0.05),
                egui::Align2::CENTER_TOP,
                "Dig in. Aim well.",
                FontId::proportional(unit * 0.035),
                Color32::from_rgba_unmultiplied(0xe8, 0xe4, 0xd8, alpha(tag)),
            );
        }
    }
}

/// The logotype's width at `size`, for placing the mole beside it.
fn title_width(ctx: &egui::Context, size: f32) -> f32 {
    ctx.fonts_mut(|f| {
        f.layout_no_wrap(
            "TERRAFORM TACTICS".into(),
            FontId::proportional(size),
            Color32::WHITE,
        )
        .size()
        .x
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_intro_runs_its_course_and_a_key_skips_to_the_fade() {
        let ctx = egui::Context::default();
        let mut s = Splash::new(&ctx, None);
        assert!(s.advance(0.0), "the sting starts with it");
        assert!(!s.advance(0.016), "once");
        assert_eq!(s.menu_alpha(), 0.0);
        while s.t < LAND + 0.1 {
            s.advance(1.0 / 60.0);
        }
        assert!(!s.dust.is_empty(), "the landing throws dust");
        s.skip();
        assert!(!s.done() && s.menu_alpha() == 0.0, "the fade still plays");
        for _ in 0..60 {
            s.advance(1.0 / 60.0);
        }
        assert!(s.done() && s.menu_alpha() == 1.0);
        let mut s = Splash::new(&ctx, None);
        s.skip();
        s.skip();
        assert!(s.done(), "a second key ends it");
    }
}
