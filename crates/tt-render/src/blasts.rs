//! Blasts with character (#512): each weapon's explosion has a [`Style`] judged from its
//! content (tags, effects, impact cue), so a grenade, napalm, the freeze ray, acid and the
//! thunder grenade each look their own way. Presentation only: nothing here reaches the sim
//! or the content hash, and an unknown weapon falls back to [`Style::Frag`].
//!
//! A blast is layered: a 1–2 frame flash, the fireball flipbook tinted by style, a shockwave
//! ring, and particles (embers, a smoke column that lingers and drifts with the wind, shards,
//! splatter); electric and holy blasts throw arcs, and the holy one a pillar of light.

use glam::Vec2;
use tt_content::weapon::{EffectSpec, ResolvedWeapon, Tag};
use tt_content::WeaponTable;
use tt_proto::Fx;

/// How a weapon's explosion looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    /// A plain high-explosive blast: fireball, ring, embers and smoke.
    #[default]
    Frag,
    /// A bullet, pellet, arrow or punch: a puff of dust and a few sparks, no fireball.
    Puff,
    /// Fire: an orange fireball, many embers, dark smoke.
    Fire,
    /// Frost: an icy burst, shards and mist.
    Ice,
    /// Acid and poison: green splatter and fumes.
    Acid,
    /// Electric: a blue-white burst and crawling arcs.
    Electric,
    /// Holy (the thunder grenade): a golden burst, arcs and a pillar of light.
    Holy,
    /// Nuclear and doomsday: a long flash, a huge ring and a mushroom of smoke.
    Nuclear,
}

impl Style {
    /// Judge a weapon's blast from its content. The same reading as the audio's element
    /// layers (`tt-app`'s `blast_layer`), so what you see and hear agree.
    pub fn of(w: &ResolvedWeapon) -> Style {
        let has = |f: fn(&EffectSpec<Fx>) -> bool| w.effects.iter().any(f);
        let biggest = w
            .effects
            .iter()
            .filter_map(|e| match e {
                EffectSpec::Explosion(x) => Some(x.radius_px),
                _ => None,
            })
            .max()
            .unwrap_or(Fx::ZERO);
        let hit = w.sounds.impact.starts_with("hit/");
        if w.id == "thunder_grenade" {
            Style::Holy
        } else if w.tags.contains(&Tag::Super) && biggest >= Fx::from_int(100) {
            Style::Nuclear
        } else if w.tags.contains(&Tag::Fire) || has(|e| matches!(e, EffectSpec::Burn(_))) {
            Style::Fire
        } else if w.tags.contains(&Tag::Ice) || has(|e| matches!(e, EffectSpec::Freeze(_))) {
            Style::Ice
        } else if has(|e| matches!(e, EffectSpec::Poison(_))) {
            Style::Acid
        } else if has(|e| matches!(e, EffectSpec::Beam(_))) {
            Style::Electric
        } else if hit {
            Style::Puff
        } else {
            Style::Frag
        }
    }

    /// Every weapon's style, indexed by `WeaponId`.
    pub fn table(weapons: &WeaponTable) -> Vec<Style> {
        let mut out = vec![Style::Frag; weapons.len()];
        for (id, w) in weapons.iter() {
            if let Some(s) = out.get_mut(id.0 as usize) {
                *s = Style::of(w);
            }
        }
        out
    }

    /// The fireball's tint (HDR, so bloom picks it up).
    pub fn tint(self) -> [f32; 4] {
        match self {
            Style::Frag | Style::Puff => [2.2, 1.8, 1.5, 1.0],
            Style::Fire => [3.0, 1.6, 0.8, 1.0],
            Style::Ice => [1.6, 2.4, 3.2, 1.0],
            Style::Acid => [1.3, 2.6, 0.9, 1.0],
            Style::Electric => [1.8, 2.2, 3.6, 1.0],
            Style::Holy => [3.4, 3.0, 1.8, 1.0],
            Style::Nuclear => [3.6, 2.6, 1.6, 1.0],
        }
    }

    /// The fireball flipbook a blast plays (#512): one of three warm variants for fire and
    /// high explosive, picked by the blast's seed so a cluster's blasts don't all match, or
    /// the neutral `fx/burst` that [`Style::tint`] colours for the elements.
    pub fn flipbook(self, seed: u32) -> &'static str {
        match self {
            Style::Ice | Style::Acid | Style::Electric | Style::Holy => "fx/burst",
            _ => ["fx/blast", "fx/blast1", "fx/blast2"][seed as usize % 3],
        }
    }

    /// The tint the flipbook is drawn with: the warm art carries its own colour, so it only
    /// gets an HDR lift (warmer for fire, hotter for nuclear); the neutral burst takes the
    /// style's colour.
    pub fn flipbook_tint(self) -> [f32; 4] {
        match self {
            Style::Frag | Style::Puff => [2.0, 1.9, 1.8, 1.0],
            Style::Fire => [2.6, 1.9, 1.4, 1.0],
            Style::Nuclear => [3.0, 2.7, 2.3, 1.0],
            _ => self.tint(),
        }
    }

    /// The light it throws: a hot core and a wider wash (HDR colours).
    pub fn light(self) -> ([f32; 3], [f32; 3]) {
        match self {
            Style::Frag | Style::Puff => ([6.0, 4.6, 3.0], [2.4, 1.2, 0.4]),
            Style::Fire => ([7.0, 4.2, 1.8], [3.0, 1.2, 0.3]),
            Style::Ice => ([3.6, 5.0, 7.0], [0.8, 1.6, 2.6]),
            Style::Acid => ([3.0, 6.0, 2.0], [0.8, 2.2, 0.5]),
            Style::Electric => ([4.0, 5.0, 8.0], [1.0, 1.6, 3.0]),
            Style::Holy => ([7.0, 6.4, 4.0], [3.0, 2.4, 1.0]),
            Style::Nuclear => ([9.0, 7.0, 5.0], [3.6, 2.0, 0.8]),
        }
    }

    /// The flat style's blast (#550): an outer and an inner disc, `(colour, scale)`, in the
    /// style's light colours at full saturation (flat has no bloom to carry soft HDR).
    pub fn flat_discs(self) -> [([f32; 3], f32); 2] {
        let (core, rim) = self.light();
        // Saturated, then lifted so they come out of the tonemap strong rather than pastel.
        let norm = |c: [f32; 3], k: f32| {
            let m = c[0].max(c[1]).max(c[2]).max(1e-3);
            let lo = c[0].min(c[1]).min(c[2]) / m;
            // Spread away from the palest channel so the colour reads as a colour.
            let f = |x: f32| ((x / m - lo) / (1.0 - lo).max(1e-3)).powf(1.4) * k;
            [f(c[0]), f(c[1]), f(c[2])]
        };
        [(norm(rim, 1.6), 1.0), (norm(core, 2.4), 0.6)]
    }

    /// How hard the air shimmers over it afterwards (#550): 0 for puffs and cold blasts.
    pub fn heat(self) -> f32 {
        match self {
            Style::Puff | Style::Ice => 0.0,
            Style::Acid | Style::Electric => 0.35,
            Style::Frag | Style::Holy => 0.8,
            Style::Fire => 1.0,
            Style::Nuclear => 1.4,
        }
    }

    /// How strong its shockwave ring is (0: none).
    pub fn ring(self) -> f32 {
        match self {
            Style::Puff => 0.0,
            Style::Acid => 0.5,
            Style::Frag | Style::Fire | Style::Ice => 0.8,
            Style::Electric => 0.9,
            Style::Holy | Style::Nuclear => 1.3,
        }
    }

    /// How long the flash lasts, s.
    pub fn flash_s(self) -> f32 {
        match self {
            Style::Puff => 0.03,
            Style::Nuclear => 0.3,
            Style::Holy => 0.12,
            _ => 0.06,
        }
    }

    /// Whether it plays the fireball flipbook.
    pub fn fireball(self) -> bool {
        self != Style::Puff
    }

    /// The fireball plays this many times slower (big, slow blasts).
    pub fn slow(self) -> f32 {
        match self {
            Style::Nuclear => 2.5,
            Style::Holy => 1.5,
            _ => 1.0,
        }
    }

    /// Whether it throws crawling arcs.
    pub fn arcs(self) -> bool {
        matches!(self, Style::Electric | Style::Holy)
    }

    /// How long its blast layers (flash, fireball, ring, arcs, pillar) last, s.
    pub fn life_s(self) -> f32 {
        match self {
            // At least the 0.6 s fireball, times its slow-down.
            Style::Nuclear => 1.6,
            Style::Holy => 1.0,
            _ => 0.62,
        }
    }
}

/// One blast playing out.
#[derive(Clone, Copy, Debug)]
pub struct Blast {
    /// Where.
    pub pos: Vec2,
    /// Its radius, px.
    pub radius: f32,
    /// Seconds since it went off.
    pub age: f32,
    /// How it looks.
    pub style: Style,
    /// A per-blast seed for its arcs.
    pub seed: u32,
}

/// A lingering puff of smoke or a bubble (#512), stepped and drawn on the CPU as an
/// `fx/smoke` sprite, so a smoke column can rise, spread and drift with the wind for
/// seconds with a fade the GPU particles can't give (and on WebGL2, which has none).
#[derive(Clone, Copy, Debug)]
pub struct Puff {
    /// Centre, px.
    pub pos: Vec2,
    /// Velocity, px/s.
    pub vel: Vec2,
    /// Diameter at birth, px.
    pub size: f32,
    /// How much it grows over its life (1: to twice its size).
    pub grow: f32,
    /// Seconds since birth (negative: not yet).
    pub age: f32,
    /// Seconds it lasts.
    pub life: f32,
    /// Colour (linear, premultiplied by the sprite) and peak opacity.
    pub color: [f32; 4],
    /// The speed it rises towards, px/s.
    pub rise: f32,
    /// How strongly the wind carries it (px/s at full wind).
    pub drift: f32,
    /// A bubble (drawn as a ringed bubble in front of things) rather than smoke.
    pub bubble: bool,
}

impl Puff {
    /// Advance by `dt` in `wind` (−1..1).
    pub fn step(&mut self, dt: f32, wind: f32) {
        self.age += dt;
        if self.age < 0.0 {
            return;
        }
        let target = Vec2::new(wind * self.drift, -self.rise);
        self.vel += (target - self.vel) * (1.0 - (-dt * 0.9).exp());
        self.pos += self.vel * dt;
    }

    /// Its opacity now: in quickly, held, out over the second half.
    pub fn alpha(&self) -> f32 {
        if self.age < 0.0 {
            return 0.0;
        }
        let t = (self.age / self.life).clamp(0.0, 1.0);
        let smooth = |a: f32, b: f32, x: f32| {
            let u = ((x - a) / (b - a)).clamp(0.0, 1.0);
            u * u * (3.0 - 2.0 * u)
        };
        self.color[3] * smooth(0.0, 0.12, t) * (1.0 - smooth(0.45, 1.0, t))
    }

    /// Its diameter now, px.
    pub fn diameter(&self) -> f32 {
        self.size * (1.0 + self.grow * (self.age / self.life).clamp(0.0, 1.0))
    }

    /// Whether it has faded away.
    pub fn done(&self) -> bool {
        self.age >= self.life
    }
}

/// At most this many puffs linger at once; the oldest go first.
pub const MAX_PUFFS: usize = 600;

/// How long the shockwave ring takes to spread, s.
pub const RING_S: f32 = 0.35;
/// How long arcs crawl, s.
pub const ARCS_S: f32 = 0.45;
/// How long the holy pillar of light stands, s.
pub const PILLAR_S: f32 = 0.9;

/// A hash of a few integers to `0..1`.
pub fn hash01(a: u32, b: u32, c: u32) -> f32 {
    let mut h = a
        .wrapping_mul(0x9E37_79B9)
        .wrapping_add(b.wrapping_mul(0x85EB_CA6B))
        .wrapping_add(c.wrapping_mul(0xC2B2_AE35));
    h ^= h >> 16;
    h = h.wrapping_mul(0x7FEB_352D);
    h ^= h >> 15;
    (h & 0x00FF_FFFF) as f32 / 0x0100_0000 as f32
}

/// The crawling arcs of an electric or holy blast at `age`: jagged polylines from the centre
/// outward, re-struck every 50 ms. Each is a list of points.
pub fn arcs(b: &Blast) -> Vec<Vec<Vec2>> {
    if !b.style.arcs() || b.age >= ARCS_S {
        return Vec::new();
    }
    let strike = (b.age / 0.05) as u32;
    let n = if b.style == Style::Holy { 7 } else { 5 };
    let reach = b.radius * (1.0 + 0.4 * (b.age / ARCS_S));
    (0..n)
        .map(|i| {
            let a = std::f32::consts::TAU * (i as f32 + hash01(b.seed, strike, i)) / n as f32;
            let dir = Vec2::new(a.cos(), a.sin());
            let side = dir.perp();
            let len = reach * (0.6 + 0.6 * hash01(b.seed, strike, i + 100));
            (0..=6)
                .map(|k| {
                    let t = k as f32 / 6.0;
                    let j = if k == 0 || k == 6 {
                        0.0
                    } else {
                        hash01(b.seed ^ 0x5bd1, strike * 8 + k, i) - 0.5
                    };
                    b.pos + dir * len * t + side * j * b.radius * 0.35
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_blasts_are_two_bold_discs_in_their_colours() {
        // #550: solid, saturated tones (not pastel), the core smaller and brighter.
        for style in [
            Style::Frag,
            Style::Fire,
            Style::Ice,
            Style::Acid,
            Style::Holy,
        ] {
            let [(rim, outer), (core, inner)] = style.flat_discs();
            assert!(inner < outer);
            let spread = |c: [f32; 3]| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
            assert!(spread(rim) > 0.8, "{style:?} rim is a colour: {rim:?}");
            assert!(core.iter().sum::<f32>() > rim.iter().sum::<f32>() * 0.9);
        }
        let [(fire, _), _] = Style::Fire.flat_discs();
        let [(ice, _), _] = Style::Ice.flat_discs();
        assert!(fire[0] > fire[2] && ice[2] > ice[0], "fire warm, ice cold");
    }

    #[test]
    fn fire_varies_and_the_elements_tint_one_burst() {
        // A cluster's blasts cycle through the three warm fireballs.
        let books: std::collections::BTreeSet<_> =
            (0..3).map(|s| Style::Frag.flipbook(s)).collect();
        assert_eq!(books.len(), 3);
        for s in [Style::Ice, Style::Acid, Style::Electric, Style::Holy] {
            assert_eq!(s.flipbook(7), "fx/burst");
            assert_eq!(
                s.flipbook_tint(),
                s.tint(),
                "the neutral art takes the colour"
            );
        }
        // Warm art carries its colour, so its lift stays near neutral.
        let [r, g, b, _] = Style::Frag.flipbook_tint();
        assert!(r / b < 1.3, "{r} {g} {b}");
        // Every layer lives as long as the slowed fireball.
        for s in [Style::Frag, Style::Fire, Style::Holy, Style::Nuclear] {
            assert!(s.life_s() >= 0.6 * s.slow(), "{s:?}");
        }
    }

    #[test]
    fn shipped_weapons_get_the_styles_they_should() {
        let content = tt_content::load::workspace_content();
        let style = |id: &str| {
            let w = content
                .weapons
                .id_of(id)
                .and_then(|i| content.weapons.get(i));
            Style::of(w.unwrap_or_else(|| panic!("{id}")))
        };
        assert_eq!(style("bazooka"), Style::Frag);
        assert_eq!(style("grenade"), Style::Frag);
        assert_eq!(style("shotgun"), Style::Puff);
        assert_eq!(style("minigun"), Style::Puff);
        assert_eq!(style("barrel_blast"), Style::Fire);
        assert_eq!(style("lava_bomb"), Style::Fire);
        assert_eq!(style("acid_flask"), Style::Acid);
        assert_eq!(style("thunder_grenade"), Style::Holy);
        let table = Style::table(&content.weapons);
        assert_eq!(table.len(), content.weapons.len());
    }

    #[test]
    fn puffs_rise_drift_with_the_wind_and_fade() {
        let mut p = Puff {
            pos: Vec2::ZERO,
            vel: Vec2::ZERO,
            size: 20.0,
            grow: 1.0,
            age: 0.0,
            life: 4.0,
            color: [0.5, 0.5, 0.5, 0.6],
            rise: 25.0,
            drift: 30.0,
            bubble: false,
        };
        let mut peak: f32 = 0.0;
        for _ in 0..250 {
            p.step(1.0 / 60.0, 1.0);
            peak = peak.max(p.alpha());
        }
        assert!(
            p.pos.y < -20.0 && p.pos.x > 10.0,
            "rose and drifted: {}",
            p.pos
        );
        assert!((peak - 0.6).abs() < 0.05, "{peak}");
        assert!(p.alpha() < 0.01 && p.done());
        assert!(p.diameter() > 39.0);
    }

    #[test]
    fn arcs_crawl_out_from_the_centre_then_stop() {
        let mut b = Blast {
            pos: Vec2::new(100.0, 100.0),
            radius: 40.0,
            age: 0.1,
            style: Style::Electric,
            seed: 7,
        };
        let a = arcs(&b);
        assert_eq!(a.len(), 5);
        for bolt in &a {
            assert_eq!(bolt[0], b.pos, "starts at the centre");
            let end = (*bolt.last().expect("end") - b.pos).length();
            assert!(end > 20.0 && end < 90.0, "{end}");
        }
        b.age = 0.12;
        assert_ne!(arcs(&b), a, "re-struck");
        b.age = ARCS_S;
        assert!(arcs(&b).is_empty());
        b.style = Style::Frag;
        b.age = 0.1;
        assert!(arcs(&b).is_empty(), "only electric and holy blasts arc");
    }
}
