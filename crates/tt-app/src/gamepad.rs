//! Gamepads (#67, §11.3): gilrs events become `Pad*` key names (`PadSouth`, `PadDPadLeft`,
//! `PadStickLeft`, …) fed to the same input mapper as the keyboard, so a pad mirrors the keys
//! and rebinds like them. The left stick is a four-way d-pad with hysteresis. The right stick
//! aims by pointing, and the pads rumble (#522).

use gilrs::ff::{BaseEffect, BaseEffectType, EffectBuilder, Replay, Ticks};
use gilrs::{Axis, Button, EventType, Gilrs};
use tt_ui::input::KeyName;

/// Stick deflection that presses a direction, and the one that releases it.
const PRESS: f32 = 0.5;
const RELEASE: f32 = 0.35;

/// Every gamepad on the machine (none is fine: the game runs without).
pub struct Pads {
    gilrs: Option<Gilrs>,
    /// Stick directions held: left, right, up, down.
    stick: [bool; 4],
    /// The right stick's position (x right, y up), last seen.
    right: [f32; 2],
    /// Rumble effects still playing (dropping one stops it).
    effects: Vec<(gilrs::ff::Effect, std::time::Instant)>,
}

/// The right stick's position as an aim direction (#522): `None` inside the dead zone.
pub fn stick_aim(x: f32, y: f32) -> Option<[f32; 2]> {
    ((x * x + y * y).sqrt() >= 0.3).then_some([x, y])
}

/// A button's key name, e.g. `PadSouth`.
pub fn button_name(b: Button) -> Option<KeyName> {
    match b {
        Button::Unknown => None,
        b => Some(KeyName(format!("Pad{b:?}"))),
    }
}

/// Stick axis values to the four direction names, given what's held: `(name, now held)`
/// for each direction that changed.
pub fn stick_changes(held: &mut [bool; 4], x: f32, y: f32) -> Vec<(KeyName, bool)> {
    const NAMES: [&str; 4] = [
        "PadStickLeft",
        "PadStickRight",
        "PadStickUp",
        "PadStickDown",
    ];
    // gilrs: +y is up.
    let along = [-x, x, y, -y];
    let mut out = Vec::new();
    for k in 0..4 {
        let now = if held[k] {
            along[k] > RELEASE
        } else {
            along[k] > PRESS
        };
        if now != held[k] {
            held[k] = now;
            out.push((KeyName(NAMES[k].to_owned()), now));
        }
    }
    out
}

impl Pads {
    pub fn new() -> Pads {
        let gilrs = match Gilrs::new() {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("gamepad: {e}; playing without");
                None
            }
        };
        Pads {
            gilrs,
            stick: [false; 4],
            right: [0.0; 2],
            effects: Vec::new(),
        }
    }

    /// Where the right stick points (x right, y up), or `None` at rest (#522).
    pub fn right_stick(&self) -> Option<[f32; 2]> {
        stick_aim(self.right[0], self.right[1])
    }

    /// Rumble every pad that can, at `strength` (`0..=1`) for `ms` milliseconds (#522).
    pub fn rumble(&mut self, strength: f32, ms: u32) {
        let now = std::time::Instant::now();
        self.effects.retain(|(_, until)| *until > now);
        let Some(g) = self.gilrs.as_mut() else {
            return;
        };
        let ids: Vec<_> = g
            .gamepads()
            .filter(|(_, p)| p.is_ff_supported())
            .map(|(id, _)| id)
            .collect();
        if ids.is_empty() || strength <= 0.0 || self.effects.len() >= 4 {
            return;
        }
        let magnitude = (strength.clamp(0.0, 1.0) * u16::MAX as f32) as u16;
        let play_for = Ticks::from_ms(ms);
        let built = EffectBuilder::new()
            .add_effect(BaseEffect {
                kind: BaseEffectType::Strong { magnitude },
                scheduling: Replay {
                    play_for,
                    ..Default::default()
                },
                ..Default::default()
            })
            .add_effect(BaseEffect {
                kind: BaseEffectType::Weak {
                    magnitude: magnitude / 2,
                },
                scheduling: Replay {
                    play_for,
                    ..Default::default()
                },
                ..Default::default()
            })
            .gamepads(&ids)
            .finish(g);
        if let Ok(e) = built {
            if e.play().is_ok() {
                let until = now + std::time::Duration::from_millis(u64::from(ms) + 50);
                self.effects.push((e, until));
            }
        }
    }

    /// Drain pad events: `f(key, pressed)` for each press and release.
    pub fn poll(&mut self, mut f: impl FnMut(KeyName, bool)) {
        let Some(g) = self.gilrs.as_mut() else {
            return;
        };
        while let Some(ev) = g.next_event() {
            match ev.event {
                EventType::ButtonPressed(b, _) => {
                    if let Some(k) = button_name(b) {
                        f(k, true);
                    }
                }
                EventType::ButtonReleased(b, _) => {
                    if let Some(k) = button_name(b) {
                        f(k, false);
                    }
                }
                EventType::AxisChanged(Axis::LeftStickX | Axis::LeftStickY, _, _) => {
                    let pad = g.gamepad(ev.id);
                    let (x, y) = (pad.value(Axis::LeftStickX), pad.value(Axis::LeftStickY));
                    for (k, down) in stick_changes(&mut self.stick, x, y) {
                        f(k, down);
                    }
                }
                EventType::AxisChanged(Axis::RightStickX | Axis::RightStickY, _, _) => {
                    let pad = g.gamepad(ev.id);
                    self.right = [pad.value(Axis::RightStickX), pad.value(Axis::RightStickY)];
                }
                EventType::Disconnected => {
                    self.right = [0.0; 2];
                    // Release what the stick held, so nothing sticks down.
                    for (k, down) in stick_changes(&mut self.stick, 0.0, 0.0) {
                        f(k, down);
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_right_stick_aims_outside_its_dead_zone() {
        assert_eq!(stick_aim(0.1, 0.1), None);
        assert_eq!(stick_aim(0.6, 0.2), Some([0.6, 0.2]));
        assert_eq!(stick_aim(0.0, -0.9), Some([0.0, -0.9]));
    }

    #[test]
    fn buttons_and_the_stick_become_pad_key_names() {
        assert_eq!(button_name(Button::South).unwrap().0, "PadSouth");
        assert_eq!(button_name(Button::DPadLeft).unwrap().0, "PadDPadLeft");
        assert!(button_name(Button::Unknown).is_none());
        let mut held = [false; 4];
        let names = |v: Vec<(KeyName, bool)>| -> Vec<(String, bool)> {
            v.into_iter().map(|(k, d)| (k.0, d)).collect()
        };
        assert_eq!(
            names(stick_changes(&mut held, -0.8, 0.0)),
            [("PadStickLeft".into(), true)]
        );
        // Hysteresis: easing back to 0.4 keeps it held; 0.2 lets go.
        assert!(stick_changes(&mut held, -0.4, 0.0).is_empty());
        assert_eq!(
            names(stick_changes(&mut held, -0.2, 0.0)),
            [("PadStickLeft".into(), false)]
        );
        // Up is +y.
        assert_eq!(
            names(stick_changes(&mut held, 0.0, 0.9)),
            [("PadStickUp".into(), true)]
        );
        // Every default pad name is one this bridge produces.
        let b = tt_ui::input::Bindings::default();
        let pads: Vec<&str> =
            b.0.values()
                .flatten()
                .map(|k| k.0.as_str())
                .filter(|k| k.starts_with("Pad"))
                .collect();
        assert!(pads.len() > 10);
        let known = [
            "PadSouth",
            "PadEast",
            "PadNorth",
            "PadWest",
            "PadLeftTrigger",
            "PadLeftTrigger2",
            "PadRightTrigger",
            "PadRightTrigger2",
            "PadSelect",
            "PadStart",
            "PadDPadUp",
            "PadDPadDown",
            "PadDPadLeft",
            "PadDPadRight",
            "PadStickLeft",
            "PadStickRight",
            "PadStickUp",
            "PadStickDown",
            "PadRightThumb",
        ];
        for p in pads {
            assert!(known.contains(&p), "{p}");
        }
        for b in [
            Button::South,
            Button::East,
            Button::North,
            Button::West,
            Button::LeftTrigger,
            Button::LeftTrigger2,
            Button::RightTrigger,
            Button::RightTrigger2,
            Button::Select,
            Button::Start,
            Button::DPadUp,
            Button::DPadDown,
            Button::DPadLeft,
            Button::DPadRight,
            Button::RightThumb,
        ] {
            assert!(known.contains(&button_name(b).unwrap().0.as_str()));
        }
    }
}
