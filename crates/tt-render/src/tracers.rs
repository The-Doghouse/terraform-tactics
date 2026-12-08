//! Shots you can see (#511): every hitscan ray and beam (`SimEvent::Ray`) leaves a tracer,
//! styled by its weapon, plus a puff where it stopped. Presentation only.
//!
//! [`TracerStyle::for_weapon`] reads the weapon's content (its launch, effects and tags), so a
//! new hitscan weapon gets a sensible look with no code. [`Tracer::strokes`] turns a live
//! tracer into straight strokes (pure, unit-tested); the scene draws each as a stretched quad.

use glam::Vec2;
use tt_content::weapon::{EffectSpec, LaunchKind, ResolvedWeapon, Tag};
use tt_proto::RayEnd;

/// How a ray looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TracerStyle {
    /// A single round (handgun, shotgun, a vehicle's gun): a bright streak racing out, then a
    /// fading line, with a muzzle flash.
    Bullet,
    /// One round of a burst (SMG, minigun): thinner and quicker.
    Burst,
    /// A piercing rail: a lingering white-blue beam with a glow round it.
    Rail,
    /// Lightning: a forked, flickering bolt.
    Bolt,
    /// A freeze ray: an icy beam.
    Frost,
    /// A flame jet (the blowtorch): fire along the line, no beam.
    Flame,
}

impl TracerStyle {
    /// The look for `w`'s rays, from its content.
    pub fn for_weapon(w: &ResolvedWeapon) -> TracerStyle {
        let has = |f: fn(&EffectSpec<tt_proto::Fx>) -> bool| w.effects.iter().any(f);
        let fire = w.tags.contains(&Tag::Fire);
        if has(|e| matches!(e, EffectSpec::Freeze(_))) || w.tags.contains(&Tag::Ice) {
            TracerStyle::Frost
        } else if has(|e| matches!(e, EffectSpec::Beam(_))) {
            if fire {
                TracerStyle::Flame
            } else {
                TracerStyle::Bolt
            }
        } else if let LaunchKind::Hitscan(h) = &w.launch {
            if h.pierce >= 2 {
                TracerStyle::Rail
            } else if h.interval_ticks > 0 {
                TracerStyle::Burst
            } else {
                TracerStyle::Bullet
            }
        } else {
            TracerStyle::Bullet
        }
    }

    /// Seconds a tracer of this style stays on screen.
    pub fn life(self) -> f32 {
        match self {
            TracerStyle::Bullet => 0.14,
            TracerStyle::Burst => 0.09,
            TracerStyle::Rail => 0.7,
            TracerStyle::Bolt => 0.32,
            TracerStyle::Frost => 0.4,
            TracerStyle::Flame => 0.3,
        }
    }

    /// Whether the shot flashes at the muzzle.
    pub fn muzzle_flash(self) -> bool {
        matches!(
            self,
            TracerStyle::Bullet | TracerStyle::Burst | TracerStyle::Rail
        )
    }
}

/// One straight piece of a tracer: from `a` to `b`, `width` world px across, in `color`
/// (linear HDR RGB; values over 1 bloom) at `color[3]` opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    /// Start, world px.
    pub a: Vec2,
    /// End, world px.
    pub b: Vec2,
    /// Width, world px.
    pub width: f32,
    /// Linear RGB and opacity.
    pub color: [f32; 4],
}

/// A tracer on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tracer {
    /// Start, world px.
    pub from: Vec2,
    /// End, world px.
    pub to: Vec2,
    /// Its look.
    pub style: TracerStyle,
    /// Seconds since it appeared.
    pub age: f32,
    /// Seed for its shape (a bolt's forks), from the presentation RNG.
    pub seed: u32,
}

/// A bolt re-forks this often, seconds, so it flickers.
const BOLT_FLICKER_S: f32 = 0.05;
/// How long the muzzle flash shows, seconds.
const FLASH_S: f32 = 0.05;
/// How fast a round's hot head races from the muzzle to the end, world px per second: quick
/// enough to read as a shot, slow enough to see it go.
const HEAD_SPEED: f32 = 7200.0;

impl Tracer {
    /// A new tracer.
    pub fn new(from: Vec2, to: Vec2, style: TracerStyle, seed: u32) -> Tracer {
        Tracer {
            from,
            to,
            style,
            age: 0.0,
            seed,
        }
    }

    /// Seconds it shows: its style's life, plus a round's flight to the end.
    pub fn life(&self) -> f32 {
        self.style.life() + self.travel()
    }

    /// Seconds a round's head takes to reach the end (0 for beams).
    fn travel(&self) -> f32 {
        match self.style {
            TracerStyle::Bullet | TracerStyle::Burst => (self.to - self.from).length() / HEAD_SPEED,
            _ => 0.0,
        }
    }

    /// Still showing.
    pub fn alive(&self) -> bool {
        self.age < self.life()
    }

    /// Its strokes now, back to front.
    pub fn strokes(&self) -> Vec<Stroke> {
        let mut out = Vec::new();
        let t = (self.age / self.life()).clamp(0.0, 1.0);
        let fade = 1.0 - t;
        let d = self.to - self.from;
        let len = d.length();
        if len < 0.5 {
            return out;
        }
        let dir = d / len;
        let line = |w: f32, c: [f32; 3], a: f32| Stroke {
            a: self.from,
            b: self.to,
            width: w,
            color: [c[0], c[1], c[2], a],
        };
        match self.style {
            TracerStyle::Bullet | TracerStyle::Burst => {
                let thin = self.style == TracerStyle::Burst;
                // The line it left behind its head, fading, then the hot head itself.
                let travel = self.travel().max(1e-3);
                let k = (self.age / travel).min(1.0);
                let head = self.from + d * k;
                out.push(Stroke {
                    a: self.from,
                    b: head,
                    width: if thin { 0.7 } else { 1.0 },
                    color: [2.6, 2.1, 1.2, 0.8 * fade * fade],
                });
                let streak = if thin { 22.0_f32 } else { 36.0 };
                if k < 1.0 {
                    out.push(Stroke {
                        a: head - dir * streak.min(len * k),
                        b: head,
                        width: if thin { 1.2 } else { 1.8 },
                        color: [6.0, 4.8, 2.6, 1.0],
                    });
                }
            }
            TracerStyle::Rail => {
                out.push(line(7.0 * (0.6 + 0.4 * fade), [0.5, 0.9, 1.6], 0.35 * fade));
                out.push(line(1.6, [4.0, 6.0, 8.0], fade.powf(0.6)));
            }
            TracerStyle::Frost => {
                out.push(line(6.0, [0.5, 0.9, 1.3], 0.35 * fade));
                out.push(line(2.0, [1.8, 2.8, 3.4], fade.powf(0.7)));
            }
            TracerStyle::Bolt => {
                let flicker = (self.age / BOLT_FLICKER_S) as u32;
                let main = jag(
                    self.from,
                    self.to,
                    self.seed ^ flicker.wrapping_mul(0x9E37),
                    7.0,
                );
                // A fork or two off the main bolt.
                let mut forks = Vec::new();
                for f in 0..2u32 {
                    let h = hash(self.seed, 101 + f + flicker * 7);
                    let at = 1 + (h as usize % (main.len().saturating_sub(2)).max(1));
                    let p = main[at.min(main.len() - 1)];
                    // Forks reach up and out, never down into the ground.
                    let n = Vec2::new(-dir.y, dir.x);
                    let n = if n.y > 0.0 { -n } else { n };
                    let reach = (len * 0.25).min(60.0);
                    let end = p + (dir * 0.6 + n * 0.8).normalize() * reach;
                    forks.push(jag(p, end, h, 4.0));
                }
                let bright = if flicker.is_multiple_of(2) { 1.0 } else { 0.7 };
                for path in core::iter::once(&main).chain(forks.iter()) {
                    for pair in path.windows(2) {
                        out.push(Stroke {
                            a: pair[0],
                            b: pair[1],
                            width: 5.0,
                            color: [0.7, 0.9, 2.0, 0.35 * fade],
                        });
                    }
                }
                for (i, path) in core::iter::once(&main).chain(forks.iter()).enumerate() {
                    let w = if i == 0 { 1.4 } else { 0.8 };
                    for pair in path.windows(2) {
                        out.push(Stroke {
                            a: pair[0],
                            b: pair[1],
                            width: w,
                            color: [5.0, 6.0, 9.0, fade * bright],
                        });
                    }
                }
            }
            // The flame jet is all particles (see the scene); nothing to stroke.
            TracerStyle::Flame => {}
        }
        if self.style.muzzle_flash() && self.age < FLASH_S {
            // A star at the muzzle: a long spike along the shot and a short one across it.
            let f = 1.0 - self.age / FLASH_S;
            let n = Vec2::new(-dir.y, dir.x);
            let c = [6.0, 4.2, 1.6, f];
            let long = if self.style == TracerStyle::Burst {
                7.0
            } else {
                11.0
            };
            out.push(Stroke {
                a: self.from - dir * 1.0,
                b: self.from + dir * long,
                width: 3.5 * f + 1.0,
                color: c,
            });
            out.push(Stroke {
                a: self.from - n * 3.0,
                b: self.from + n * 3.0,
                width: 1.8,
                color: c,
            });
        }
        out
    }
}

/// A jagged path from `a` to `b`: about one kink every 16 px, each pushed up to `amp` px
/// sideways, the ends pinned.
fn jag(a: Vec2, b: Vec2, seed: u32, amp: f32) -> Vec<Vec2> {
    let d = b - a;
    let len = d.length();
    let n = ((len / 16.0) as usize).clamp(2, 48);
    let side = if len > 0.0 {
        Vec2::new(-d.y, d.x) / len
    } else {
        Vec2::ZERO
    };
    (0..=n)
        .map(|i| {
            let t = i as f32 / n as f32;
            let off = if i == 0 || i == n {
                0.0
            } else {
                (hash(seed, i as u32) as f32 / u32::MAX as f32 * 2.0 - 1.0) * amp
            };
            a + d * t + side * off
        })
        .collect()
}

/// A small integer hash (presentation only).
fn hash(seed: u32, i: u32) -> u32 {
    let mut x = seed ^ i.wrapping_mul(0x9E37_79B9);
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^ (x >> 16)
}

/// What the puff where a ray stopped looks like: dust, sparks, chips or shards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Impact {
    /// No puff: the ray ran its full reach.
    None,
    /// Soft ground: dirt clods and dust.
    Dirt,
    /// Snow: a white puff.
    Snow,
    /// Rock, bedrock, concrete: chips, a few sparks and grey dust.
    Stone,
    /// Ice: pale shards.
    Ice,
    /// Girders and map objects: bright sparks.
    Metal,
    /// Lava: embers.
    Embers,
    /// A mole: a dust puff.
    Mole,
}

impl Impact {
    /// The puff for what a ray ended on.
    pub fn of(end: RayEnd) -> Impact {
        use tt_terrain::materials as m;
        match end {
            RayEnd::Nothing => Impact::None,
            RayEnd::Worm(_) => Impact::Mole,
            RayEnd::Object(_) => Impact::Metal,
            RayEnd::Terrain(id) if id == m::SNOW => Impact::Snow,
            RayEnd::Terrain(id) if id == m::ICE => Impact::Ice,
            RayEnd::Terrain(id) if id == m::GIRDER => Impact::Metal,
            RayEnd::Terrain(id) if id == m::LAVA => Impact::Embers,
            RayEnd::Terrain(id)
                if id == m::ROCK
                    || id == m::BEDROCK
                    || id == m::CONCRETE
                    || id == m::STRATA
                    || id == m::ORE =>
            {
                Impact::Stone
            }
            RayEnd::Terrain(_) => Impact::Dirt,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn weapon(id: &str) -> ResolvedWeapon {
        let c = tt_content::load::workspace_content();
        let w = c.weapons.id_of(id).expect(id);
        c.weapons.get(w).expect(id).clone()
    }

    #[test]
    fn every_ray_weapon_gets_its_own_look() {
        let style = |id| TracerStyle::for_weapon(&weapon(id));
        assert_eq!(style("handgun"), TracerStyle::Bullet);
        assert_eq!(style("shotgun"), TracerStyle::Bullet);
        assert_eq!(style("tank_mg"), TracerStyle::Bullet);
        assert_eq!(style("smg"), TracerStyle::Burst);
        assert_eq!(style("minigun"), TracerStyle::Burst);
        assert_eq!(style("railgun"), TracerStyle::Rail);
        assert_eq!(style("freeze_ray"), TracerStyle::Frost);
        assert_eq!(style("lightning_rod"), TracerStyle::Bolt);
        assert_eq!(style("blowtorch"), TracerStyle::Flame);
    }

    #[test]
    fn tracers_fade_and_end() {
        let from = Vec2::new(0.0, 0.0);
        let to = Vec2::new(300.0, -40.0);
        for style in [
            TracerStyle::Bullet,
            TracerStyle::Burst,
            TracerStyle::Rail,
            TracerStyle::Bolt,
            TracerStyle::Frost,
        ] {
            let mut t = Tracer::new(from, to, style, 7);
            assert!(!t.strokes().is_empty(), "{style:?} shows at once");
            let mut last = f32::MAX;
            while t.alive() {
                let a: f32 = t.strokes().iter().map(|s| s.color[3] * s.width).sum();
                assert!(
                    a <= last + 1e-3 || style == TracerStyle::Bolt,
                    "{style:?} fades"
                );
                last = a;
                t.age += 1.0 / 60.0;
            }
            assert!(t.age < 1.0, "{style:?} gone within a second");
        }
    }

    #[test]
    fn strokes_stay_on_the_ray() {
        let from = Vec2::new(10.0, 20.0);
        let to = Vec2::new(410.0, 20.0);
        for style in [TracerStyle::Bullet, TracerStyle::Rail, TracerStyle::Bolt] {
            let mut t = Tracer::new(from, to, style, 3);
            t.age = 0.02;
            for s in t.strokes() {
                for p in [s.a, s.b] {
                    // Within the bolt's sway or a fork's reach of the line, and between ends
                    // (a muzzle flash pokes a few px back).
                    assert!(p.x >= from.x - 4.0 && p.x <= to.x + 4.0, "{style:?} {p}");
                    assert!((p.y - 20.0).abs() <= 70.0, "{style:?} {p}");
                }
            }
        }
        // A bolt's ends are pinned to the ray's.
        let path = jag(from, to, 9, 7.0);
        assert_eq!((path[0], *path.last().unwrap()), (from, to));
    }

    #[test]
    fn puffs_follow_what_the_ray_hit() {
        use tt_terrain::materials as m;
        assert_eq!(Impact::of(RayEnd::Nothing), Impact::None);
        assert_eq!(Impact::of(RayEnd::Terrain(m::ROCK)), Impact::Stone);
        assert_eq!(Impact::of(RayEnd::Terrain(m::SOIL)), Impact::Dirt);
        assert_eq!(Impact::of(RayEnd::Terrain(m::ICE)), Impact::Ice);
        assert_eq!(Impact::of(RayEnd::Terrain(m::GIRDER)), Impact::Metal);
        assert_eq!(Impact::of(RayEnd::Terrain(m::SNOW)), Impact::Snow);
    }
}
