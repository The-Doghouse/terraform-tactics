//! `SimEvent`s → what to play: pure, device-free and unit-tested.

use std::collections::BTreeMap;
use tt_proto::{DamageSource, SimEvent, SpeechCue, Vec2Fx, WeaponId, WormId};

/// Cue for an earthquake's rumble (`Quake` arrives every few ticks while one lasts).
pub const QUAKE_CUE: &str = "quake/rumble";
/// Seconds a team stays quiet after a line, except for death and victory.
pub const VOICE_COOLDOWN_S: f64 = 1.5;
/// Seconds between rumbles: about one rumble's length, so they chain instead of stacking.
pub const QUAKE_COOLDOWN_S: f64 = 1.5;

/// Per-frame rate limits on top of [`plan`]: a team's voice gets a cooldown, and an
/// earthquake's rumble plays one at a time. Time is the caller's clock, in seconds.
#[derive(Clone, Debug, Default)]
pub struct Throttle {
    voice_until: BTreeMap<u8, f64>,
    quake_until: f64,
}

impl Throttle {
    /// Drop what `reqs` would stack on lines and rumbles still playing at `now_s`.
    pub fn filter(&mut self, reqs: Vec<PlayRequest>, now_s: f64) -> Vec<PlayRequest> {
        reqs.into_iter()
            .filter(|r| {
                if r.cue == QUAKE_CUE {
                    if now_s < self.quake_until {
                        return false;
                    }
                    self.quake_until = now_s + QUAKE_COOLDOWN_S;
                    return true;
                }
                let Some((team, cue)) = r
                    .cue
                    .strip_prefix("speech:")
                    .and_then(|rest| rest.split_once(':'))
                    .and_then(|(t, c)| Some((t.parse::<u8>().ok()?, c)))
                else {
                    return true;
                };
                let urgent = matches!(cue, "Death" | "Drowning" | "Victory");
                let until = self.voice_until.entry(team).or_insert(f64::MIN);
                if now_s < *until && !urgent {
                    return false;
                }
                *until = now_s + VOICE_COOLDOWN_S;
                true
            })
            .collect()
    }
}

/// Mixer bus (§16).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bus {
    /// Weapons, explosions, pickups.
    Sfx,
    /// Team speech.
    Voice,
    /// Music.
    Music,
    /// Ambient beds.
    Ambience,
}

/// One sound to start.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayRequest {
    /// Bus it plays on.
    pub bus: Bus,
    /// Cue name (`"explode/large"`, `"fire/rocket"`, …), or `speech:<team>:<cue>`.
    pub cue: String,
    /// Stereo position, −1 (left) ..= 1 (right).
    pub pan: f32,
    /// Gain, dB (0 = as recorded).
    pub gain_db: f32,
    /// Far enough off screen to be heard muffled (#514): the engine plays it through a
    /// low-pass.
    pub muffled: bool,
    /// Seconds before it's heard (#651): sound takes a moment to arrive from off screen.
    pub delay_s: f32,
}

/// What a surface sounds like when something hits it (#651): bullets and bounces play
/// `impact/<surface>`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Surface {
    /// Soil and the like: a dull thud and crumbling.
    #[default]
    Dirt,
    /// Rock, stone, brick, concrete: a sharp crack and chips.
    Rock,
    /// A soft hiss.
    Sand,
    /// A muffled crunch.
    Snow,
    /// A glassy tink.
    Ice,
    /// Girders, barrels, mines, hulls: a clang.
    Metal,
    /// A hollow knock.
    Wood,
    /// Water or lava: a plip.
    Liquid,
    /// A mole: a soft thump.
    Flesh,
}

impl Surface {
    /// Every surface.
    pub const ALL: [Surface; 9] = [
        Surface::Dirt,
        Surface::Rock,
        Surface::Sand,
        Surface::Snow,
        Surface::Ice,
        Surface::Metal,
        Surface::Wood,
        Surface::Liquid,
        Surface::Flesh,
    ];

    /// Its impact cue.
    pub fn cue(self) -> &'static str {
        match self {
            Surface::Dirt => "impact/dirt",
            Surface::Rock => "impact/rock",
            Surface::Sand => "impact/sand",
            Surface::Snow => "impact/snow",
            Surface::Ice => "impact/ice",
            Surface::Metal => "impact/metal",
            Surface::Wood => "impact/wood",
            Surface::Liquid => "impact/liquid",
            Surface::Flesh => "impact/flesh",
        }
    }
}

/// Where the ears are: the camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listener {
    /// Camera centre, world px.
    pub center: [f32; 2],
    /// Half the visible world extent, px (x, y).
    pub half_extent: [f32; 2],
}

/// Per-match lookups the app supplies (tt-audio cannot see content or the world).
#[derive(Clone, Debug, Default)]
pub struct Context {
    /// Fire cue per weapon (`Weapon::sounds.fire`), indexed by `WeaponId`.
    pub fire_cues: Vec<String>,
    /// Impact cue per weapon (`Weapon::sounds.impact`), indexed by `WeaponId`. Played when
    /// the weapon hurts a worm, for `hit/*` cues (explosions already sound by size).
    pub impact_cues: Vec<String>,
    /// Element layer cue per weapon (`blast/fire`, … or empty), indexed by `WeaponId`:
    /// played over the size of its explosions (#514).
    pub blast_layers: Vec<String>,
    /// Team index of each worm (for speech).
    pub team_of: BTreeMap<WormId, u8>,
    /// The surface of each terrain material, indexed by `MaterialId` (#651); materials
    /// past the end are dirt.
    pub surfaces: Vec<Surface>,
}

impl Context {
    /// What a bounce or a ray that stopped on `end` hit.
    pub fn surface(&self, end: &tt_proto::RayEnd) -> Option<Surface> {
        match end {
            tt_proto::RayEnd::Terrain(m) if m.0 == 0 => None,
            tt_proto::RayEnd::Terrain(m) => {
                Some(self.surfaces.get(m.0 as usize).copied().unwrap_or_default())
            }
            tt_proto::RayEnd::Worm(_) => Some(Surface::Flesh),
            tt_proto::RayEnd::Object(_) => Some(Surface::Metal),
            tt_proto::RayEnd::Nothing => None,
        }
    }

    /// Whether weapon `w` fires bullets (its rays hit with an impact, #651), as against
    /// beams, bolts and flames.
    pub fn fires_bullets(&self, w: WeaponId) -> bool {
        matches!(
            self.fire_cues.get(w.0 as usize).map(String::as_str),
            Some(
                "fire/handgun"
                    | "fire/shotgun"
                    | "fire/smg"
                    | "fire/minigun"
                    | "fire/generic"
                    | "fire/railgun"
            )
        )
    }
}

fn fx(v: tt_proto::Fx) -> f32 {
    v.raw() as f32 / 4_294_967_296.0
}

/// Explosion size tier from its damage radius.
pub fn explosion_cue(radius_px: f32) -> &'static str {
    match radius_px {
        r if r < 22.0 => "explode/small",
        r if r < 55.0 => "explode/medium",
        r if r < 95.0 => "explode/large",
        _ => "explode/huge",
    }
}

/// A sound that follows something alive while it lasts (#514): a rocket's burn, a lit fuse,
/// a vehicle's engine. The app lists them every frame; the engine starts, moves and stops
/// their loops to match.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopSource {
    /// Stable while the thing lives (e.g. its entity id with a kind tag).
    pub key: u64,
    /// The loop's cue (`loop/rocket`, …).
    pub cue: &'static str,
    /// Where it is, world px.
    pub pos: [f32; 2],
    /// How fast it moves, world px per second (for Doppler).
    pub vel: [f32; 2],
    /// Its own pitch, 1 = as synthesized (a falling bomb's whistle drops; an engine revs).
    pub rate: f32,
    /// Its own level, dB.
    pub gain_db: f32,
}

/// How a [`LoopSource`] sounds from the listener: pan, gain (dB), pitch and whether it's
/// muffled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoopMix {
    /// −1 (left) to 1 (right).
    pub pan: f32,
    /// dB.
    pub gain_db: f32,
    /// Playback rate: its own, shifted by Doppler.
    pub rate: f32,
    /// Far enough to play through the low-pass.
    pub muffled: bool,
}

/// The speed of sound for Doppler, world px per second: slow enough that a rocket's pass is
/// heard, fast enough that a walking mole isn't.
pub const SOUND_PX_S: f32 = 1500.0;
/// At most this many loops play at once, the nearest first.
pub const MAX_LOOPS: usize = 8;

/// How `s` sounds from `l`; `None` when too far to hear.
pub fn loop_mix(l: &Listener, s: &LoopSource) -> Option<LoopMix> {
    let (pan, gain, muffled) = spatial(l, s.pos)?;
    let to_ear = [l.center[0] - s.pos[0], l.center[1] - s.pos[1]];
    let d = (to_ear[0] * to_ear[0] + to_ear[1] * to_ear[1])
        .sqrt()
        .max(1.0);
    // Closing speed: positive when it comes toward the listener, raising the pitch.
    let closing = (s.vel[0] * to_ear[0] + s.vel[1] * to_ear[1]) / d;
    let doppler = (SOUND_PX_S / (SOUND_PX_S - closing).max(SOUND_PX_S * 0.5)).clamp(0.7, 1.4);
    Some(LoopMix {
        pan,
        gain_db: gain + s.gain_db,
        rate: (s.rate * doppler).clamp(0.25, 4.0),
        muffled,
    })
}

/// The loops to play now: the audible sources, nearest first, at most [`MAX_LOOPS`].
pub fn loop_plan(l: &Listener, sources: &[LoopSource]) -> Vec<(u64, &'static str, LoopMix)> {
    let mut v: Vec<(f32, u64, &'static str, LoopMix)> = sources
        .iter()
        .filter_map(|s| {
            let m = loop_mix(l, s)?;
            let d = (s.pos[0] - l.center[0]).hypot(s.pos[1] - l.center[1]);
            Some((d, s.key, s.cue, m))
        })
        .collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    v.truncate(MAX_LOOPS);
    v.into_iter().map(|(_, k, c, m)| (k, c, m)).collect()
}

/// Beyond this many half-screens from the centre a sound is muffled (#514).
pub const MUFFLE_AT: f32 = 1.6;
/// The longest a far sound is delayed, seconds (#651): enough to place it, not enough to
/// lose it from what caused it.
pub const MAX_DELAY_S: f32 = 0.12;

/// How long a sound from `pos` takes to arrive, seconds (#651): nothing on screen, then
/// the distance past the screen's edge at [`SOUND_PX_S`], at most [`MAX_DELAY_S`].
pub fn delay_for(l: &Listener, pos: [f32; 2]) -> f32 {
    let dx = ((pos[0] - l.center[0]).abs() - l.half_extent[0]).max(0.0);
    let dy = ((pos[1] - l.center[1]).abs() - l.half_extent[1]).max(0.0);
    ((dx * dx + dy * dy).sqrt() / SOUND_PX_S).min(MAX_DELAY_S)
}

/// Pan and gain for a sound at `pos`, and whether it's far enough to be muffled; `None`
/// when too far off screen to hear.
pub fn spatial(l: &Listener, pos: [f32; 2]) -> Option<(f32, f32, bool)> {
    let dx = (pos[0] - l.center[0]) / l.half_extent[0].max(1.0);
    let dy = (pos[1] - l.center[1]) / l.half_extent[1].max(1.0);
    let d = (dx * dx + dy * dy).sqrt();
    if d > 4.0 {
        return None;
    }
    let pan = (dx * 0.8).clamp(-1.0, 1.0);
    // Full volume on screen, then −8 dB per screen-width of distance.
    let gain = -8.0 * (d - 1.0).max(0.0);
    Some((pan, gain, d > MUFFLE_AT))
}

/// Everything `events` should make heard.
pub fn plan(events: &[SimEvent], l: &Listener, ctx: &Context) -> Vec<PlayRequest> {
    let mut out = Vec::new();
    let ipos =
        |p: tt_proto::IVec2| Vec2Fx::new(tt_proto::Fx::from_int(p.x), tt_proto::Fx::from_int(p.y));
    let sfx = |out: &mut Vec<PlayRequest>, cue: &str, pos: Vec2Fx, extra_db: f32| {
        let at = [fx(pos.x), fx(pos.y)];
        if let Some((pan, gain, muffled)) = spatial(l, at) {
            out.push(PlayRequest {
                bus: Bus::Sfx,
                cue: cue.to_string(),
                pan,
                gain_db: gain + extra_db,
                muffled,
                delay_s: delay_for(l, at),
            });
        }
    };
    let mut speech: Vec<(u8, SpeechCue)> = Vec::new();
    // One sound per kind of element reaction a frame (#689): a burning house reports every
    // flame.
    let mut reacted: Vec<tt_proto::Reaction> = Vec::new();
    let mut hits: Vec<WeaponId> = Vec::new();
    for e in events {
        if let SimEvent::Damaged {
            source: DamageSource::Weapon { weapon, .. },
            ..
        } = e
        {
            // One hit sound per weapon per frame (a shotgun blast is one sound).
            if !hits.contains(weapon) && impact_cue(ctx, *weapon).is_some() {
                hits.push(*weapon);
            }
        }
        match e {
            SimEvent::Fired { weapon, pos, .. } => {
                let cue = fire_cue(ctx, *weapon);
                sfx(&mut out, cue, *pos, 0.0);
            }
            SimEvent::Explosion {
                pos,
                radius,
                weapon,
                ..
            } => {
                sfx(&mut out, explosion_cue(fx(*radius)), *pos, 0.0);
                // Its element over the size (#514).
                if let Some(layer) = weapon.and_then(|w| blast_layer(ctx, w)) {
                    sfx(&mut out, layer, *pos, -2.0);
                }
            }
            // A bounce sounds of what it hit (#651): the round's knock over the surface.
            SimEvent::Bounced { pos, speed, on, .. } => {
                let s = fx(*speed);
                if s > 0.5 {
                    let gain = (s / 6.0).clamp(0.0, 1.0) * 6.0 - 6.0;
                    sfx(&mut out, "bounce", *pos, gain - 4.0);
                    if let Some(surface) = ctx.surface(on) {
                        sfx(&mut out, surface.cue(), *pos, gain);
                    }
                }
            }
            // A bullet that stops on the ground or an object (#651); one that hits a mole
            // sounds through its `hit/*` cue instead.
            SimEvent::Ray {
                weapon, to, end, ..
            } if ctx.fires_bullets(*weapon) => {
                if let Some(surface) = ctx.surface(end).filter(|s| *s != Surface::Flesh) {
                    sfx(&mut out, surface.cue(), *to, -3.0);
                }
            }
            SimEvent::Bumped { pos, .. } => sfx(&mut out, "hit/punch", *pos, 0.0),
            // Falling terrain lands (#520): louder for heavier, faster bodies.
            SimEvent::DebrisLanded {
                pos,
                pixels,
                speed,
                shattered,
            } => {
                let weight =
                    ((*pixels as f32).sqrt() / 40.0).min(1.5) * (fx(*speed) / 8.0).min(1.0);
                let cue = if *shattered {
                    "debris/shatter"
                } else {
                    "debris/thud"
                };
                sfx(
                    &mut out,
                    cue,
                    *pos,
                    (weight.clamp(0.1, 1.0).log10() * 20.0).max(-14.0),
                );
            }
            // The motor lights as it locks on (#500).
            SimEvent::HomingLocked { pos, .. } => sfx(&mut out, "fire/rocket", *pos, 0.0),
            SimEvent::Splash { pos, .. } => sfx(&mut out, "splash", *pos, 0.0),
            // Elements reacting with the world (#689).
            SimEvent::Reacted { kind, points, .. } if !reacted.contains(kind) => {
                reacted.push(*kind);
                if let Some(p) = points.first() {
                    let (cue, db) = match kind {
                        tt_proto::Reaction::Burn => ("fire/flamethrower", -12.0),
                        tt_proto::Reaction::Melt => ("splash", -16.0),
                        tt_proto::Reaction::Quench => ("splash", -12.0),
                        tt_proto::Reaction::Freeze => ("impact/ice", 0.0),
                        tt_proto::Reaction::Conduct => ("fire/zap", 2.0),
                    };
                    sfx(&mut out, cue, Vec2Fx::from_ints(p.x, p.y), db);
                }
            }
            // The ground crumbling (#711): a rumble under everything and the crust going.
            SimEvent::Crumbled { points, .. } => {
                out.push(PlayRequest {
                    bus: Bus::Sfx,
                    cue: QUAKE_CUE.into(),
                    pan: 0.0,
                    gain_db: -6.0,
                    muffled: false,
                    delay_s: 0.0,
                });
                if let Some(p) = points.get(points.len() / 2) {
                    sfx(&mut out, "debris/thud", Vec2Fx::from_ints(p.x, p.y), -4.0);
                }
            }
            SimEvent::Quake { .. } => out.push(PlayRequest {
                bus: Bus::Sfx,
                cue: QUAKE_CUE.into(),
                pan: 0.0,
                gain_db: -10.0,
                muffled: false,
                delay_s: 0.0,
            }),
            SimEvent::MineTriggered { pos, .. } => sfx(&mut out, "mine/beep", *pos, 0.0),
            SimEvent::MineDud { pos, .. } => sfx(&mut out, "mine/fizzle", *pos, 0.0),
            SimEvent::Teleported { to, .. } => sfx(&mut out, "teleport", *to, 0.0),
            // Devices (#692): a sentry's shot, a launch pad's spring and whoosh, a
            // beacon's call and a decoy's chirp.
            SimEvent::SentryFired { from, .. } => sfx(&mut out, "fire/handgun", *from, -2.0),
            SimEvent::Launched { pos, .. } => {
                sfx(&mut out, "fire/jet", *pos, -3.0);
                sfx(&mut out, "move/whoosh", *pos, -2.0);
            }
            SimEvent::BeaconCalled { pos } => sfx(&mut out, "mine/beep", *pos, -2.0),
            // Hazards (#524): the gas hisses out, a well hums open and booms shut, a boost
            // sounds like it.
            SimEvent::CloudLaid { pos, .. } => sfx(&mut out, "fire/flame", *pos, -4.0),
            SimEvent::WellOpened { pos, .. } => sfx(&mut out, "fire/super", *pos, -1.0),
            SimEvent::WellCollapsed { pos } => sfx(&mut out, "fire/zap", *pos, 0.0),
            SimEvent::Decoyed { at, .. } => sfx(&mut out, "mine/beep", *at, -4.0),
            // Vents (#730): a low rumble a turn ahead; a geyser roars up in a rush of
            // spray, a lava vent booms and hisses.
            SimEvent::VentRumbling { at, .. } => {
                sfx(&mut out, QUAKE_CUE, ipos(*at), -8.0);
            }
            SimEvent::VentErupted { at, lava } => {
                if *lava {
                    sfx(&mut out, "explode/medium", ipos(*at), -2.0);
                    sfx(&mut out, "fire/flame", ipos(*at), -2.0);
                } else {
                    sfx(&mut out, "splash", ipos(*at), 2.0);
                    sfx(&mut out, "fire/jet", ipos(*at), -2.0);
                }
            }
            // A tree grew (#718): a soft rustle of leaves.
            SimEvent::TreeGrew { at, .. } => sfx(&mut out, "foley/step/soft", ipos(*at), -10.0),
            // Warp pipes (#717): a hollow whoosh in, a pop and a landing thump out.
            SimEvent::PipeEnter { from, .. } => sfx(&mut out, "move/whoosh", ipos(*from), 0.0),
            SimEvent::PipeExit { at, .. } => {
                sfx(&mut out, "move/whoosh", ipos(*at), -4.0);
                sfx(&mut out, "pickup", ipos(*at), -8.0);
            }
            SimEvent::PipeShot { from, to } => {
                sfx(&mut out, "move/whoosh", ipos(*from), -2.0);
                sfx(&mut out, "move/whoosh", ipos(*to), -2.0);
            }
            SimEvent::SalvageCollected { pos, .. } => sfx(&mut out, "pickup", *pos, -6.0),
            SimEvent::Crafted { .. } => out.push(PlayRequest {
                bus: Bus::Sfx,
                cue: "pickup".into(),
                pan: 0.0,
                gain_db: 0.0,
                muffled: false,
                delay_s: 0.0,
            }),
            SimEvent::CrateCollected { worm, .. } | SimEvent::Healed { worm, .. } => {
                if let (SimEvent::CrateCollected { .. }, Some(t)) = (e, ctx.team_of.get(worm)) {
                    speech.push((*t, SpeechCue::CrateGet));
                }
                out.push(PlayRequest {
                    bus: Bus::Sfx,
                    // A crate opens with its own bright arpeggio (#586).
                    cue: if matches!(e, SimEvent::CrateCollected { .. }) {
                        "pickup/crate"
                    } else {
                        "pickup"
                    }
                    .into(),
                    pan: 0.0,
                    gain_db: -2.0,
                    muffled: false,
                    delay_s: 0.0,
                })
            }
            SimEvent::TurnStarted { team, .. } => speech.push((team.0, SpeechCue::TurnStart)),
            // Leaders (#715): a war cry is shouted by the whole team; a mole back from the
            // dead says so, over the heal's chime.
            SimEvent::Rallied { team, .. } => speech.push((team.0, SpeechCue::Fire)),
            // A boost (#524): the team cheers.
            SimEvent::Buffed { team, .. } => speech.push((team.0, SpeechCue::Fire)),
            // The draft (#716): a card taken thunks down, and the team is pleased with it.
            SimEvent::Drafted { team, .. } => {
                speech.push((team.0, SpeechCue::CrateGet));
                out.push(PlayRequest {
                    bus: Bus::Sfx,
                    cue: "ui/select".into(),
                    pan: 0.0,
                    gain_db: -1.0,
                    muffled: false,
                    delay_s: 0.0,
                });
            }
            SimEvent::Revived { worm, .. } => {
                if let Some(t) = ctx.team_of.get(worm) {
                    speech.push((*t, SpeechCue::CrateGet));
                }
                out.push(PlayRequest {
                    bus: Bus::Sfx,
                    cue: "pickup".into(),
                    pan: 0.0,
                    gain_db: 0.0,
                    muffled: false,
                    delay_s: 0.0,
                });
            }
            // Lava and acid hurt every few ticks: no "ouch" for each one (deaths still speak).
            SimEvent::Damaged { source, .. } if *source == DamageSource::Environment => {}
            // A big weapon hit throws the mole: it screams instead of saying ouch (#517).
            SimEvent::Damaged {
                worm,
                amount,
                source,
            } => {
                if let Some(t) = ctx.team_of.get(worm) {
                    let thrown =
                        matches!(source, DamageSource::Weapon { .. }) && *amount >= FLUNG_HP;
                    speech.push((
                        *t,
                        if thrown {
                            SpeechCue::Flung
                        } else {
                            SpeechCue::Hurt
                        },
                    ));
                }
            }
            SimEvent::Died { worm, source } => {
                let victim = ctx.team_of.get(worm).copied();
                if let Some(t) = victim {
                    let drowned = *source == DamageSource::Drown;
                    speech.push((
                        t,
                        if drowned {
                            SpeechCue::Drowning
                        } else {
                            SpeechCue::Death
                        },
                    ));
                }
                // The shooter's team crows over an enemy it killed.
                if let DamageSource::Weapon { by: Some(by), .. } = source {
                    if let Some(k) = ctx.team_of.get(by).copied().filter(|k| Some(*k) != victim) {
                        speech.push((k, SpeechCue::Kill));
                    }
                }
            }
            SimEvent::MatchEnded { winner: Some(t) } => speech.push((t.0, SpeechCue::Victory)),
            SimEvent::Speech { worm, cue } => {
                if let Some(t) = ctx.team_of.get(worm) {
                    speech.push((*t, *cue));
                }
            }
            _ => {}
        }
    }
    for w in hits {
        if let Some(cue) = impact_cue(ctx, w) {
            out.push(PlayRequest {
                bus: Bus::Sfx,
                cue: cue.to_string(),
                pan: 0.0,
                gain_db: -2.0,
                muffled: false,
                delay_s: 0.0,
            });
        }
    }
    // One line per team per frame (the most important: death > victory > flung > hurt >
    // kill > rest).
    speech.sort_by_key(|(t, c)| (*t, priority(*c)));
    speech.dedup_by_key(|(t, _)| *t);
    for (team, cue) in speech {
        out.push(PlayRequest {
            bus: Bus::Voice,
            cue: format!("speech:{team}:{cue:?}"),
            pan: 0.0,
            gain_db: 0.0,
            muffled: false,
            delay_s: 0.0,
        });
    }
    out
}

/// A weapon hit this big (HP) makes the victim scream ([`SpeechCue::Flung`], #517).
pub const FLUNG_HP: u16 = 25;

fn priority(c: SpeechCue) -> u8 {
    match c {
        SpeechCue::Death | SpeechCue::Drowning => 0,
        SpeechCue::Victory => 1,
        SpeechCue::Flung => 2,
        SpeechCue::Hurt => 3,
        SpeechCue::Kill => 4,
        _ => 5,
    }
}

fn blast_layer(ctx: &Context, w: WeaponId) -> Option<&str> {
    ctx.blast_layers
        .get(w.0 as usize)
        .map(String::as_str)
        .filter(|s| !s.is_empty())
}

fn impact_cue(ctx: &Context, w: WeaponId) -> Option<&str> {
    ctx.impact_cues
        .get(w.0 as usize)
        .map(String::as_str)
        .filter(|s| s.starts_with("hit/"))
}

fn fire_cue(ctx: &Context, w: WeaponId) -> &str {
    ctx.fire_cues
        .get(w.0 as usize)
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("fire/generic")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_proto::{DamageSource, EntityId, Fx, TeamId};

    fn l() -> Listener {
        Listener {
            center: [500.0, 300.0],
            half_extent: [400.0, 220.0],
        }
    }

    fn worm(i: u32) -> WormId {
        WormId(EntityId {
            index: i,
            generation: 0,
        })
    }

    #[test]
    fn bullets_and_bounces_sound_of_what_they_hit() {
        // #651: rock cracks, girders clang; a bullet into a mole sounds by its hit cue.
        let ctx = Context {
            fire_cues: vec!["fire/handgun".into(), "fire/zap".into()],
            surfaces: vec![Surface::Dirt, Surface::Dirt, Surface::Rock, Surface::Metal],
            ..Context::default()
        };
        let ray = |w: u32, end| SimEvent::Ray {
            weapon: WeaponId(w as _),
            from: Vec2Fx::from_ints(400, 300),
            to: Vec2Fx::from_ints(520, 300),
            end,
        };
        let cues = |ev: &[SimEvent]| -> Vec<String> {
            plan(ev, &l(), &ctx).into_iter().map(|r| r.cue).collect()
        };
        assert_eq!(
            cues(&[ray(0, tt_proto::RayEnd::Terrain(tt_proto::MaterialId(2)))]),
            ["impact/rock"]
        );
        assert_eq!(
            cues(&[ray(0, tt_proto::RayEnd::Terrain(tt_proto::MaterialId(9)))]),
            ["impact/dirt"],
            "materials past the table are dirt"
        );
        assert!(cues(&[ray(0, tt_proto::RayEnd::Worm(worm(1)))]).is_empty());
        assert!(cues(&[ray(0, tt_proto::RayEnd::Nothing)]).is_empty());
        assert!(
            cues(&[ray(1, tt_proto::RayEnd::Terrain(tt_proto::MaterialId(2)))]).is_empty(),
            "a beam isn't a bullet"
        );
        let bounce = SimEvent::Bounced {
            id: tt_proto::ProjectileId(EntityId {
                index: 0,
                generation: 0,
            }),
            pos: Vec2Fx::from_ints(500, 300),
            speed: Fx::from_int(4),
            on: tt_proto::RayEnd::Terrain(tt_proto::MaterialId(3)),
        };
        assert_eq!(cues(&[bounce]), ["bounce", "impact/metal"]);
        for s in Surface::ALL {
            assert!(s.cue().starts_with("impact/"));
        }
    }

    #[test]
    fn far_sounds_arrive_a_little_late() {
        // #651: on screen at once; past the edge by the speed of sound, capped.
        assert_eq!(delay_for(&l(), [500.0, 300.0]), 0.0);
        assert_eq!(delay_for(&l(), [899.0, 300.0]), 0.0);
        let d = delay_for(&l(), [900.0 + 75.0, 300.0]);
        assert!((d - 0.05).abs() < 1e-3, "{d}");
        assert_eq!(delay_for(&l(), [5000.0, 300.0]), MAX_DELAY_S);
    }

    #[test]
    fn explosions_scale_and_pan_with_position() {
        let ev = [
            SimEvent::Explosion {
                pos: Vec2Fx::from_ints(100, 300),
                radius: Fx::from_int(20),
                shake: Fx::ZERO,
                weapon: None,
            },
            SimEvent::Explosion {
                pos: Vec2Fx::from_ints(900, 300),
                radius: Fx::from_int(110),
                shake: Fx::ZERO,
                weapon: None,
            },
            SimEvent::Explosion {
                pos: Vec2Fx::from_ints(9000, 300),
                radius: Fx::from_int(44),
                shake: Fx::ZERO,
                weapon: None,
            },
        ];
        let p = plan(&ev, &l(), &Context::default());
        assert_eq!(p.len(), 2, "the far-off one is inaudible");
        assert_eq!(p[0].cue, "explode/small");
        assert!(p[0].pan < -0.5 && p[1].pan > 0.5);
        assert_eq!(p[1].cue, "explode/huge");
        assert_eq!(p[0].gain_db, 0.0, "on screen: full volume");
    }

    #[test]
    fn loops_pan_fade_and_shift_with_doppler() {
        // #514.
        let src = |x: f32, vx: f32| LoopSource {
            key: x as u64,
            cue: "loop/rocket",
            pos: [x, 300.0],
            vel: [vx, 0.0],
            rate: 1.0,
            gain_db: 0.0,
        };
        // Listener centred at (500, 300), half extent (500, 300).
        let still = loop_mix(&l(), &src(800.0, 0.0)).unwrap();
        assert!(still.pan > 0.0 && (still.rate - 1.0).abs() < 1e-6);
        // Coming toward the listener: higher; going away: lower.
        let coming = loop_mix(&l(), &src(800.0, -600.0)).unwrap();
        let going = loop_mix(&l(), &src(800.0, 600.0)).unwrap();
        assert!(
            coming.rate > 1.2 && going.rate < 0.8,
            "{coming:?} {going:?}"
        );
        // Far off: muffled and quieter; out of earshot: gone.
        let far = loop_mix(&l(), &src(500.0 + 900.0, 0.0)).unwrap();
        assert!(far.muffled && far.gain_db < -5.0);
        assert!(loop_mix(&l(), &src(500.0 + 2100.0, 0.0)).is_none());
        // Many at once: the nearest [`MAX_LOOPS`].
        let many: Vec<LoopSource> = (0..20).map(|k| src(500.0 + k as f32 * 40.0, 0.0)).collect();
        let p = loop_plan(&l(), &many);
        assert_eq!(p.len(), MAX_LOOPS);
        assert_eq!(p[0].0, 500);
    }

    #[test]
    fn element_layers_play_over_the_size_and_far_blasts_are_muffled() {
        // #514.
        let ctx = Context {
            blast_layers: vec![String::new(), "blast/fire".into()],
            ..Default::default()
        };
        let boom = |x: i32, w: Option<u16>| SimEvent::Explosion {
            pos: Vec2Fx::from_ints(x, 300),
            radius: Fx::from_int(44),
            shake: Fx::ZERO,
            weapon: w.map(WeaponId),
        };
        let p = plan(
            &[boom(500, Some(0)), boom(520, Some(1)), boom(510, None)],
            &l(),
            &ctx,
        );
        let cues: Vec<&str> = p.iter().map(|r| r.cue.as_str()).collect();
        assert_eq!(
            cues,
            [
                "explode/medium",
                "explode/medium",
                "blast/fire",
                "explode/medium"
            ]
        );
        assert!(p.iter().all(|r| !r.muffled), "on screen");
        // Two screens away: still heard, quieter and muffled.
        let far = plan(&[boom(500 + 800, None)], &l(), &ctx);
        assert_eq!(far.len(), 1);
        assert!(far[0].muffled && far[0].gain_db < -5.0, "{:?}", far[0]);
    }

    #[test]
    fn weapons_use_their_fire_cue_with_a_fallback() {
        let ctx = Context {
            fire_cues: vec!["fire/rocket".into(), String::new()],
            ..Default::default()
        };
        let fired = |w: u16| SimEvent::Fired {
            worm: worm(0),
            weapon: WeaponId(w as _),
            pos: Vec2Fx::from_ints(500, 300),
            dir: Vec2Fx::ZERO,
        };
        let p = plan(&[fired(0), fired(1), fired(9)], &l(), &ctx);
        let cues: Vec<&str> = p.iter().map(|r| r.cue.as_str()).collect();
        assert_eq!(cues, ["fire/rocket", "fire/generic", "fire/generic"]);
    }

    #[test]
    fn non_explosive_hits_play_their_impact_cue_once_per_frame() {
        let ctx = Context {
            impact_cues: vec!["hit/pellet".into(), "explode/medium".into()],
            ..Default::default()
        };
        let dmg = |w: u16, i: u32| SimEvent::Damaged {
            worm: worm(i),
            amount: 10,
            source: DamageSource::Weapon {
                weapon: WeaponId(w as _),
                by: None,
            },
        };
        // Two pellets on two worms, plus an explosive weapon's damage.
        let p = plan(&[dmg(0, 1), dmg(0, 2), dmg(1, 1)], &l(), &ctx);
        let cues: Vec<&str> = p.iter().map(|r| r.cue.as_str()).collect();
        assert_eq!(cues, ["hit/pellet"]);
    }

    #[test]
    fn hurt_speech_cools_down_but_death_always_speaks() {
        let mut ctx = Context::default();
        ctx.team_of.insert(worm(1), 1);
        let hurt = |source| SimEvent::Damaged {
            worm: worm(1),
            amount: 5,
            source,
        };
        let voice = |r: &[PlayRequest]| r.iter().filter(|r| r.bus == Bus::Voice).count();
        // Lava (environment) ticks never say "ouch".
        assert_eq!(
            voice(&plan(&[hurt(DamageSource::Environment)], &l(), &ctx)),
            0
        );
        // Flames every 10 ticks for 3 s: one line per cooldown, not one per hit.
        let mut th = Throttle::default();
        let mut lines = 0;
        for i in 0..18 {
            let p = plan(&[hurt(DamageSource::Fall)], &l(), &ctx);
            lines += voice(&th.filter(p, i as f64 / 6.0));
        }
        assert_eq!(lines, 2, "at 0 s and 1.5 s");
        let died = SimEvent::Died {
            worm: worm(1),
            source: DamageSource::Fall,
        };
        let p = th.filter(plan(&[died], &l(), &ctx), 3.05);
        assert_eq!(voice(&p), 1, "death cuts through the cooldown");
    }

    #[test]
    fn an_earthquake_rumbles_one_at_a_time() {
        let mut th = Throttle::default();
        let quake = SimEvent::Quake { strength: Fx::ONE };
        // A Quake every 6 ticks for 4 s.
        let rumbles: usize = (0..40)
            .map(|i| {
                let p = plan(core::slice::from_ref(&quake), &l(), &Context::default());
                th.filter(p, i as f64 * 0.1).len()
            })
            .sum();
        assert_eq!(rumbles, 3, "at 0, 1.5 and 3 s");
    }

    #[test]
    fn speech_picks_one_line_per_team_by_priority() {
        let mut ctx = Context::default();
        ctx.team_of.insert(worm(1), 1);
        let hurt = SimEvent::Damaged {
            worm: worm(1),
            amount: 10,
            source: DamageSource::Fall,
        };
        let died = SimEvent::Died {
            worm: worm(1),
            source: DamageSource::Fall,
        };
        let start = SimEvent::TurnStarted {
            team: TeamId(0),
            worm: worm(0),
        };
        let p = plan(&[hurt, died, start], &l(), &ctx);
        let voice: Vec<&str> = p
            .iter()
            .filter(|r| r.bus == Bus::Voice)
            .map(|r| r.cue.as_str())
            .collect();
        assert_eq!(voice, ["speech:0:TurnStart", "speech:1:Death"]);
    }

    #[test]
    fn big_hits_scream_drowning_gurgles_and_killers_crow() {
        // #517.
        let mut ctx = Context::default();
        ctx.team_of.insert(worm(0), 0);
        ctx.team_of.insert(worm(1), 1);
        let voice = |events: &[SimEvent]| -> Vec<String> {
            plan(events, &l(), &ctx)
                .into_iter()
                .filter(|r| r.bus == Bus::Voice)
                .map(|r| r.cue)
                .collect()
        };
        let by = DamageSource::Weapon {
            weapon: WeaponId(0),
            by: Some(worm(0)),
        };
        let hit = |amount| SimEvent::Damaged {
            worm: worm(1),
            amount,
            source: by,
        };
        assert_eq!(voice(&[hit(10)]), ["speech:1:Hurt"]);
        assert_eq!(voice(&[hit(40)]), ["speech:1:Flung"]);
        let drowned = SimEvent::Died {
            worm: worm(1),
            source: DamageSource::Drown,
        };
        assert_eq!(voice(&[drowned]), ["speech:1:Drowning"]);
        let killed = SimEvent::Died {
            worm: worm(1),
            source: by,
        };
        assert_eq!(voice(&[killed]), ["speech:0:Kill", "speech:1:Death"]);
        // Killing your own teammate is no boast.
        let own = SimEvent::Died {
            worm: worm(1),
            source: DamageSource::Weapon {
                weapon: WeaponId(0),
                by: Some(worm(1)),
            },
        };
        assert_eq!(voice(&[own]), ["speech:1:Death"]);
        // Drowning cuts through the voice cooldown like death.
        let mut th = Throttle::default();
        let reqs = |c: &str| {
            vec![PlayRequest {
                bus: Bus::Voice,
                cue: c.into(),
                pan: 0.0,
                gain_db: 0.0,
                muffled: false,
                delay_s: 0.0,
            }]
        };
        assert_eq!(th.filter(reqs("speech:1:Hurt"), 0.0).len(), 1);
        assert_eq!(th.filter(reqs("speech:1:Hurt"), 0.5).len(), 0);
        assert_eq!(th.filter(reqs("speech:1:Drowning"), 0.6).len(), 1);
    }
}
