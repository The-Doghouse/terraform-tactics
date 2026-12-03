//! The kira mixer: four buses, a synthesized sound bank, and playback of [`plan`] requests.
//!
//! Without an audio device (CI, headless runs, a machine with no output) [`AudioEngine::new`]
//! still succeeds and the engine is silent: [`AudioEngine::is_live`] reports which.

use crate::plan::{plan, Bus, Context, Listener, PlayRequest, Throttle};
use crate::speech::SpeechBank;
use crate::{music, synth};
use kira::sound::static_sound::{StaticSoundData, StaticSoundSettings};
use kira::track::{TrackBuilder, TrackHandle};
use kira::{AudioManager, AudioManagerSettings, Decibels, DefaultBackend, Frame, Panning, Tween};
use std::collections::BTreeMap;
use std::sync::Arc;
use tt_proto::{SimEvent, SpeechCue};

/// Linear volumes `0..=1` per bus (from `settings.ron`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Volumes {
    /// Everything.
    pub master: f32,
    /// Weapons, explosions, pickups.
    pub sfx: f32,
    /// Speech.
    pub voice: f32,
    /// Music.
    pub music: f32,
    /// Ambient beds.
    pub ambience: f32,
}

impl Default for Volumes {
    fn default() -> Self {
        Volumes {
            master: 0.8,
            sfx: 1.0,
            voice: 0.8,
            music: 0.6,
            ambience: 0.5,
        }
    }
}

/// Linear 0..=1 → dB (−60 = silent).
pub fn to_db(v: f32) -> f32 {
    if v <= 0.001 {
        -60.0
    } else {
        (20.0 * v.log10()).max(-60.0)
    }
}

fn data(samples: Vec<f32>) -> StaticSoundData {
    let frames: Arc<[Frame]> = samples.into_iter().map(Frame::from_mono).collect();
    StaticSoundData {
        sample_rate: synth::RATE,
        frames,
        settings: StaticSoundSettings::default(),
        slice: None,
    }
}

/// The chip voicing's sound effects (#441): held at a quarter of the rate and quantized to
/// 6 bits, like an old console's sampler.
fn crush(samples: Vec<f32>) -> Vec<f32> {
    let mut held = 0.0;
    samples
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            if i % 4 == 0 {
                held = (v * 31.0).round() / 31.0;
            }
            held
        })
        .collect()
}

/// Placeholder bank in `voicing`: cue → variations. The stings follow the voicing, and the
/// chip crushes every effect.
fn bank(voicing: music::Voicing) -> BTreeMap<&'static str, Vec<StaticSoundData>> {
    let mut b: BTreeMap<&'static str, Vec<StaticSoundData>> = BTreeMap::new();
    let chip = voicing == music::Voicing::Chip;
    let mut add = |cue, v: Vec<Vec<f32>>| {
        b.insert(
            cue,
            v.into_iter()
                .map(|s| data(if chip { crush(s) } else { s }))
                .collect(),
        );
    };
    for (i, cue) in [
        "explode/small",
        "explode/medium",
        "explode/large",
        "explode/huge",
    ]
    .into_iter()
    .enumerate()
    {
        add(
            cue,
            (0..3)
                .map(|k| synth::explosion(i as u8, 11 + k + 7 * i as u32))
                .collect(),
        );
    }
    add("fire/generic", vec![synth::shot(3), synth::shot(4)]);
    add("fire/rocket", vec![synth::launch(5), synth::launch(6)]);
    add("fire/throw", vec![synth::throw()]);
    add("bounce", vec![synth::bounce()]);
    add("splash", vec![synth::splash(8), synth::splash(9)]);
    add("pickup", vec![synth::chime()]);
    add("mine/beep", vec![synth::beep(1200.0)]);
    add("ui/deny", vec![synth::deny()]);
    add("ui/tick", vec![synth::tick()]);
    add("ui/turn", vec![synth::turn_chime()]);
    add("ui/select", vec![synth::select()]);
    add("ui/hover", vec![synth::hover()]);
    add("ui/click", vec![synth::click()]);
    add(
        "ui/intro",
        music::sting("intro", voicing).into_iter().collect(),
    );
    add(
        "ui/fanfare",
        music::sting("fanfare", voicing).into_iter().collect(),
    );
    add("ui/crate", vec![synth::crate_drop()]);
    add("fire/charge", vec![synth::charge()]);
    add("mine/fizzle", vec![synth::fizzle(10)]);
    add("teleport", vec![synth::zap()]);
    add("fire/zap", vec![synth::zap()]);
    add("fire/flame", vec![synth::hiss(0.6, 31)]);
    add("fire/fuse", vec![synth::hiss(0.9, 32)]);
    add("fire/bow", vec![synth::twang()]);
    add("fire/super", vec![synth::power_up()]);
    add("move/whoosh", vec![synth::whoosh(33), synth::whoosh(34)]);
    add("hit/punch", vec![synth::thud(35), synth::thud(36)]);
    add("hit/bullet", vec![synth::ricochet(37), synth::ricochet(38)]);
    b
}

/// Every key [`bank`] fills, so cue resolution can be checked without synthesizing.
const KEYS: &[&str] = &[
    "explode/small",
    "explode/medium",
    "explode/large",
    "explode/huge",
    "fire/generic",
    "fire/rocket",
    "fire/throw",
    "bounce",
    "splash",
    "pickup",
    "mine/beep",
    "ui/deny",
    "ui/tick",
    "ui/turn",
    "ui/select",
    "ui/hover",
    "ui/click",
    "ui/intro",
    "ui/fanfare",
    "ui/crate",
    "fire/charge",
    "mine/fizzle",
    "teleport",
    "fire/zap",
    "fire/flame",
    "fire/fuse",
    "fire/bow",
    "fire/super",
    "move/whoosh",
    "hit/punch",
    "hit/bullet",
];

/// The bank key a cue plays: itself, else its family (`fire/*` → generic shot,
/// `explode/*` → medium, launches and planes → rocket, movement tools → whoosh, placing
/// and melee → throw, blows → thud, bullets and arrows → ricochet).
pub fn resolve_cue(cue: &str) -> &'static str {
    if let Some(k) = KEYS.iter().find(|k| **k == cue) {
        return k;
    }
    match cue {
        crate::plan::QUAKE_CUE => "explode/large",
        c if c.starts_with("explode/") => "explode/medium",
        "fire/mortar" | "air/plane" => "fire/rocket",
        "fire/rope" | "fire/jet" | "place/chute" | "place/bungee" => "move/whoosh",
        "hit/bat" | "hit/nudge" => "hit/punch",
        c if c.starts_with("hit/") => "hit/bullet",
        c if c.starts_with("place/") || c.starts_with("melee/") => "fire/throw",
        _ => "fire/generic",
    }
}

struct Live {
    /// Kept alive: dropping the manager stops all sound.
    _manager: AudioManager,
    buses: [TrackHandle; 4],
}

/// Plays sim events. Presentation only: never in the determinism path (§16).
pub struct AudioEngine {
    live: Option<Live>,
    bank: BTreeMap<&'static str, Vec<StaticSoundData>>,
    speech: Vec<SpeechBank>,
    /// Pre-rendered babble per (bank, cue, line).
    voice: BTreeMap<(usize, SpeechCue, usize), StaticSoundData>,
    rng: u64,
    volumes: Volumes,
    /// Voice and rumble rate limits, on the engine's own (wall) clock.
    throttle: Throttle,
    started: web_time::Instant,
    /// The charging whine while it plays (#261).
    charge: Option<kira::sound::static_sound::StaticSoundHandle>,
    /// The theme's ambience bed (one of [`synth::AMBIENCE_BEDS`]) and its loop while it plays.
    ambience: &'static str,
    ambience_loop: Option<kira::sound::static_sound::StaticSoundHandle>,
    /// Beds rendered so far (synthesized on first use).
    beds: BTreeMap<&'static str, StaticSoundData>,
    /// The music track wanted (one of [`music::TRACKS`]), and its loop while it plays.
    music: Option<&'static str>,
    music_loop: Option<kira::sound::static_sound::StaticSoundHandle>,
    /// Tracks rendered so far, in [`AudioEngine::voicing`].
    tracks: BTreeMap<&'static str, StaticSoundData>,
    /// How the music and stings are voiced (#441): follows the graphics style.
    voicing: music::Voicing,
    /// Tracks being rendered on a worker thread (native only; a track takes a few hundred
    /// milliseconds, too long for the window thread).
    #[cfg(not(target_arch = "wasm32"))]
    rendering: BTreeMap<
        &'static str,
        (
            music::Voicing,
            std::sync::mpsc::Receiver<Vec<music::Stereo>>,
        ),
    >,
}

/// How long one music track fades into the next.
const MUSIC_FADE: std::time::Duration = std::time::Duration::from_millis(2000);

/// The track a `music/<id>` cue (§6.4, #408) plays, or `None` if there is no such track.
pub fn music_track(cue: &str) -> Option<&'static str> {
    let id = cue.strip_prefix("music/")?;
    music::TRACKS.iter().copied().find(|t| *t == id)
}

fn stereo_data(samples: Vec<music::Stereo>) -> StaticSoundData {
    let frames: Arc<[Frame]> = samples
        .into_iter()
        .map(|[left, right]| Frame { left, right })
        .collect();
    StaticSoundData {
        sample_rate: synth::RATE,
        frames,
        settings: StaticSoundSettings::default(),
        slice: None,
    }
}

/// How long one ambience bed fades into the next when the theme changes.
const AMBIENCE_FADE: std::time::Duration = std::time::Duration::from_millis(1500);

/// The bed a theme's `ambience` cue (`ambience/<bed>`, §6.4) plays, or `None` if the synth
/// has no such bed.
pub fn ambience_bed(cue: &str) -> Option<&'static str> {
    let bed = cue.strip_prefix("ambience/")?;
    synth::AMBIENCE_BEDS.iter().copied().find(|b| *b == bed)
}

fn bus_index(b: Bus) -> usize {
    match b {
        Bus::Sfx => 0,
        Bus::Voice => 1,
        Bus::Music => 2,
        Bus::Ambience => 3,
    }
}

impl AudioEngine {
    /// Open the default output (silent if there is none) and start the ambience bed.
    pub fn new(speech: Vec<SpeechBank>, volumes: Volumes) -> AudioEngine {
        let mut e = Self::without_output(speech, volumes);
        e.start_output();
        e
    }

    /// Everything but the output: the cue bank and voices are synthesized, and nothing
    /// plays until [`AudioEngine::start_output`]. Browsers only let a page start sound after
    /// the player clicks or presses a key, so the web build opens the output then (#371).
    pub fn without_output(speech: Vec<SpeechBank>, volumes: Volumes) -> AudioEngine {
        let mut voice = BTreeMap::new();
        for (bi, b) in speech.iter().enumerate() {
            for (cue, lines) in &b.lines {
                for (li, line) in lines.iter().enumerate() {
                    let seed = (bi as u32) << 16 ^ (li as u32) << 8 ^ line.len() as u32;
                    let s = synth::babble(SpeechBank::syllables(line), 180.0 * b.pitch, seed);
                    voice.insert((bi, *cue, li), data(s));
                }
            }
        }
        AudioEngine {
            live: None,
            bank: bank(music::Voicing::default()),
            speech,
            voice,
            rng: 0x2545_F491_4F6C_DD1D,
            volumes,
            throttle: Throttle::default(),
            started: web_time::Instant::now(),
            charge: None,
            ambience: "wind",
            ambience_loop: None,
            beds: BTreeMap::new(),
            music: None,
            music_loop: None,
            tracks: BTreeMap::new(),
            voicing: music::Voicing::default(),
            #[cfg(not(target_arch = "wasm32"))]
            rendering: BTreeMap::new(),
        }
    }

    /// The music track wanted (it plays once rendered and the output is open).
    pub fn music(&self) -> Option<&'static str> {
        self.music
    }

    /// Switch the music to `cue` (`music/<track>`, §6.4), fading the old track out over
    /// [`MUSIC_FADE`] and the new one in. An unknown cue fades the music out; the same track
    /// again does nothing. A track is synthesized on first use, on a worker thread where
    /// there is one, and starts when it is ready ([`AudioEngine::update`]).
    pub fn set_music(&mut self, cue: &str) {
        let track = music_track(cue);
        if track == self.music {
            return;
        }
        self.music = track;
        if let Some(mut old) = self.music_loop.take() {
            old.stop(Tween {
                duration: MUSIC_FADE,
                ..Tween::default()
            });
        }
        self.play_music();
    }

    /// Start the wanted track if it's ready and the output is open, or start rendering it.
    fn play_music(&mut self) {
        let Some(track) = self.music else { return };
        if self.music_loop.is_some() {
            return;
        }
        // Nothing to hear without an output, so nothing is rendered (CI, headless runs).
        if self.live.is_none() {
            return;
        }
        let Some(sound) = self.tracks.get(track) else {
            #[cfg(not(target_arch = "wasm32"))]
            {
                let voicing = self.voicing;
                self.rendering.entry(track).or_insert_with(|| {
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(music::render(track, voicing).unwrap_or_default());
                    });
                    (voicing, rx)
                });
            }
            // No threads in the browser: render now. The output opens on the player's first
            // click, so that's when the menu track is made.
            #[cfg(target_arch = "wasm32")]
            {
                let data = stereo_data(music::render(track, self.voicing).unwrap_or_default());
                self.tracks.insert(track, data);
                self.play_music();
            }
            return;
        };
        let Some(l) = &mut self.live else { return };
        let s = sound.loop_region(..).fade_in_tween(Tween {
            duration: MUSIC_FADE,
            ..Tween::default()
        });
        self.music_loop = l.buses[bus_index(Bus::Music)].play(s).ok();
    }

    /// How the music and stings are voiced.
    pub fn voicing(&self) -> music::Voicing {
        self.voicing
    }

    /// Voice the music, stings and effects for the graphics style (#441,
    /// [`music::Voicing::for_style`]). A change re-synthesizes the bank and re-renders the
    /// playing track, which cross-fades in over [`MUSIC_FADE`]; the same voicing again does
    /// nothing.
    pub fn set_voicing(&mut self, voicing: music::Voicing) {
        if voicing == self.voicing {
            return;
        }
        self.voicing = voicing;
        self.bank = bank(voicing);
        self.tracks.clear();
        #[cfg(not(target_arch = "wasm32"))]
        self.rendering.clear();
        if let Some(mut old) = self.music_loop.take() {
            old.stop(Tween {
                duration: MUSIC_FADE,
                ..Tween::default()
            });
        }
        self.play_music();
    }

    /// Collect tracks that finished rendering, and start the wanted one. Call once a frame
    /// ([`AudioEngine::on_events`] does).
    pub fn update(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let voicing = self.voicing;
            let done: Vec<&'static str> = self
                .rendering
                .iter()
                .filter_map(|(t, (v, rx))| rx.try_recv().ok().map(|s| (*t, *v, s)))
                .map(|(t, v, s)| {
                    // A track rendered for a voicing since replaced is dropped.
                    if v == voicing {
                        self.tracks.insert(t, stereo_data(s));
                    }
                    t
                })
                .collect();
            for t in done {
                self.rendering.remove(t);
            }
        }
        if self.music_loop.is_none() {
            self.play_music();
        }
    }

    /// The ambience bed playing (or that will play once the output opens).
    pub fn ambience(&self) -> &'static str {
        self.ambience
    }

    /// Switch the ambience bed to a theme's `ambience` cue (§6.4), fading the old bed out
    /// and the new one in. An unknown cue plays the wind bed; the same bed again does
    /// nothing.
    pub fn set_ambience(&mut self, cue: &str) {
        let bed = ambience_bed(cue).unwrap_or("wind");
        if bed == self.ambience && (self.ambience_loop.is_some() || self.live.is_none()) {
            return;
        }
        self.ambience = bed;
        if let Some(mut old) = self.ambience_loop.take() {
            old.stop(Tween {
                duration: AMBIENCE_FADE,
                ..Tween::default()
            });
        }
        self.play_ambience(Some(AMBIENCE_FADE));
    }

    /// Start the current bed looping on the ambience bus (with an optional fade-in).
    fn play_ambience(&mut self, fade: Option<std::time::Duration>) {
        let Some(l) = &mut self.live else { return };
        let bed = self.ambience;
        let sound = self
            .beds
            .entry(bed)
            .or_insert_with(|| data(synth::ambience(bed).unwrap_or_default()));
        let mut s = sound.loop_region(..);
        if let Some(d) = fade {
            s = s.fade_in_tween(Tween {
                duration: d,
                ..Tween::default()
            });
        }
        self.ambience_loop = l.buses[bus_index(Bus::Ambience)].play(s).ok();
    }

    /// Open the default output and start the ambience bed, if it isn't open yet. Returns
    /// whether sound is playing (`false`: no output device, so the engine stays silent).
    pub fn start_output(&mut self) -> bool {
        if self.live.is_some() {
            return true;
        }
        self.live = AudioManager::<DefaultBackend>::new(AudioManagerSettings::default())
            .ok()
            .and_then(|mut manager| {
                let mut mk = || manager.add_sub_track(TrackBuilder::new()).ok();
                let buses = [mk()?, mk()?, mk()?, mk()?];
                Some(Live {
                    _manager: manager,
                    buses,
                })
            });
        self.set_volumes(self.volumes);
        self.play_ambience(None);
        self.play_music();
        self.live.is_some()
    }

    /// Whether an output device is playing.
    pub fn is_live(&self) -> bool {
        self.live.is_some()
    }

    /// Current volumes.
    pub fn volumes(&self) -> Volumes {
        self.volumes
    }

    /// Apply per-bus volumes (master multiplies each).
    pub fn set_volumes(&mut self, v: Volumes) {
        self.volumes = v;
        if let Some(l) = &mut self.live {
            for (i, bus) in [v.sfx, v.voice, v.music, v.ambience]
                .into_iter()
                .enumerate()
            {
                l.buses[i].set_volume(Decibels(to_db(bus * v.master)), Tween::default());
            }
        }
    }

    fn rand(&mut self, n: usize) -> usize {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng % n.max(1) as u64) as usize
    }

    /// Play everything this frame's events call for. Returns what was requested (for tests
    /// and debug overlays), whether or not a device is live.
    pub fn on_events(
        &mut self,
        events: &[SimEvent],
        listener: &Listener,
        ctx: &Context,
    ) -> Vec<PlayRequest> {
        self.update();
        let now = self.started.elapsed().as_secs_f64();
        let reqs = self.throttle.filter(plan(events, listener, ctx), now);
        for r in &reqs {
            let sound = if let Some(rest) = r.cue.strip_prefix("speech:") {
                self.speech_line(rest)
            } else {
                let key = resolve_cue(&r.cue);
                let n = self.bank.get(key).map_or(0, Vec::len);
                let k = self.rand(n);
                self.bank.get(key).and_then(|v| v.get(k)).cloned()
            };
            let (Some(sound), Some(l)) = (sound, &mut self.live) else {
                continue;
            };
            let s = sound.volume(Decibels(r.gain_db)).panning(Panning(r.pan));
            let _ = l.buses[bus_index(r.bus)].play(s);
        }
        reqs
    }

    /// Start the charging whine (a no-op if it is already playing).
    pub fn start_charge(&mut self) {
        if self.charge.is_some() {
            return;
        }
        let sound = self
            .bank
            .get("fire/charge")
            .and_then(|v| v.first())
            .cloned();
        if let (Some(sound), Some(l)) = (sound, &mut self.live) {
            self.charge = l.buses[bus_index(Bus::Sfx)].play(sound).ok();
        }
    }

    /// Stop the charging whine (released or fired).
    pub fn stop_charge(&mut self) {
        if let Some(mut h) = self.charge.take() {
            h.stop(Tween {
                duration: std::time::Duration::from_millis(40),
                ..Tween::default()
            });
        }
    }

    /// Play an interface cue (e.g. `ui/deny`), centred, on the SFX bus. `charge:start` and
    /// `charge:stop` drive the charging whine.
    pub fn play_ui(&mut self, cue: &str) {
        match cue {
            "charge:start" => return self.start_charge(),
            "charge:stop" => return self.stop_charge(),
            _ => {}
        }
        let key = resolve_cue(cue);
        let sound = self.bank.get(key).and_then(|v| v.first()).cloned();
        if let (Some(sound), Some(l)) = (sound, &mut self.live) {
            let _ = l.buses[bus_index(Bus::Sfx)].play(sound);
        }
    }

    /// `"<team>:<Cue>"` → a babbled line from that team's bank (banks assigned round-robin).
    fn speech_line(&mut self, rest: &str) -> Option<StaticSoundData> {
        if self.speech.is_empty() {
            return None;
        }
        let (team, cue) = rest.split_once(':')?;
        let bank = team.parse::<usize>().ok()? % self.speech.len();
        let (cue, lines) = self.speech[bank]
            .lines
            .iter()
            .find(|(c, _)| format!("{c:?}") == cue)
            .map(|(c, l)| (*c, l.len()))?;
        let li = self.rand(lines);
        self.voice.get(&(bank, cue, li)).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_list_exactly_the_bank() {
        let mut keys: Vec<&str> = KEYS.to_vec();
        keys.sort_unstable();
        for v in [music::Voicing::Orchestral, music::Voicing::Chip] {
            let b = bank(v);
            assert_eq!(b.keys().copied().collect::<Vec<_>>(), keys);
        }
    }

    #[test]
    fn the_chip_crushes_effects_and_a_silent_engine_follows_the_style() {
        let c = crush((0..64).map(|i| (i as f32 * 0.37).sin()).collect());
        // Held for four samples, on 6-bit steps.
        assert!(c.chunks(4).all(|q| q.iter().all(|v| *v == q[0])));
        assert!(c
            .iter()
            .all(|v| ((v * 31.0).round() - v * 31.0).abs() < 1e-4));
        let mut e = AudioEngine::without_output(Vec::new(), Volumes::default());
        assert_eq!(e.voicing(), music::Voicing::Orchestral);
        e.set_voicing(music::Voicing::Chip);
        assert_eq!(e.voicing(), music::Voicing::Chip);
    }

    #[test]
    fn every_cue_family_resolves_into_the_bank() {
        let b = bank(music::Voicing::default());
        for cue in [
            "explode/small",
            "explode/huge",
            "explode/weird",
            "fire/rocket",
            "fire/shotgun",
            "fire/mortar",
            "air/plane",
            "place/mine",
            "melee/swing",
            "bounce",
            "splash",
            "pickup",
            "mine/beep",
            "mine/fizzle",
            "teleport",
            "anything",
        ] {
            assert!(b.contains_key(resolve_cue(cue)), "{cue}");
        }
    }

    #[test]
    fn theme_cues_name_beds_and_a_silent_engine_tracks_the_choice() {
        assert_eq!(ambience_bed("ambience/meadow"), Some("meadow"));
        assert_eq!(ambience_bed("meadow"), None, "needs the ambience/ prefix");
        assert_eq!(ambience_bed("ambience/lounge"), None);
        let mut e = AudioEngine::without_output(Vec::new(), Volumes::default());
        assert_eq!(e.ambience(), "wind");
        e.set_ambience("ambience/rumble");
        assert_eq!(e.ambience(), "rumble");
        e.set_ambience("ambience/lounge");
        assert_eq!(e.ambience(), "wind", "unknown beds fall back to wind");
    }

    #[test]
    fn music_cues_name_tracks_and_a_silent_engine_tracks_the_choice() {
        assert_eq!(music_track("music/desert"), Some("desert"));
        assert_eq!(music_track("desert"), None, "needs the music/ prefix");
        assert_eq!(music_track("music/polka"), None);
        let mut e = AudioEngine::without_output(Vec::new(), Volumes::default());
        assert_eq!(e.music(), None);
        e.set_music("music/menu");
        assert_eq!(e.music(), Some("menu"));
        e.update();
        assert!(e.tracks.is_empty(), "nothing is rendered without an output");
        e.set_music("music/polka");
        assert_eq!(e.music(), None, "an unknown track is silence");
    }

    #[test]
    fn volumes_map_to_decibels() {
        assert_eq!(to_db(1.0), 0.0);
        assert_eq!(to_db(0.0), -60.0);
        assert!((to_db(0.5) + 6.02).abs() < 0.01);
    }
}
