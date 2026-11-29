//! Host-side input assembly (§12.2): collect, order and stamp inputs into frames.
//!
//! [`LockstepHost`] is a pure state machine: it never reads a clock or touches a transport.
//! The authority loop (`tt-server`, #47) feeds it decoded [`ClientMsg`]s, decides **when** to
//! close the next tick (as soon as [`LockstepHost::is_ready`], or at a wall-clock deadline
//! when a player is late), and sends [`LockstepHost::frames_for`] to each player.
//!
//! # Stamping
//! A player's inputs are a stream tagged with the ticks they were meant for. Closing tick `T`
//! takes, for each player, every queued input tagged `≤ T`:
//!
//! - **On time** (exactly one): used as-is.
//! - **Late** (several, after a deadline close skipped them): merged. Held buttons come from
//!   the newest, and every command is kept, in order, one per tick. A late player's commands
//!   are delayed, never lost.
//! - **Missing**: the player's last buttons are held and no command is issued. Holding (not
//!   releasing) means a late packet can't, say, fire a charging weapon early.
//!
//! The result is the authoritative [`TickInput`]: every client steps exactly these frames,
//! so arrival timing can change *what* happens but never makes peers disagree.

use crate::checksum::{ChecksumBook, Desync};
use crate::wire::{encode_frames, ClientMsg, HostMsg};
use std::collections::{BTreeMap, VecDeque};
use tt_proto::{Buttons, Command, PlayerId, PlayerInput, TickInput};

/// Per-player bookkeeping.
#[derive(Clone, Debug, Default)]
struct Slot {
    /// Unconsumed inputs by sequence (tick tag).
    queue: BTreeMap<u64, PlayerInput>,
    /// Every sequence `< consumed` is in a closed frame.
    consumed: u64,
    /// Commands from merged late inputs waiting for a tick.
    carry: VecDeque<Command>,
    /// Buttons of the last input used, held while the player is missing.
    held: Buttons,
    /// The client has frames `0..have`.
    have: u64,
}

/// Host input assembler. See the [module docs](self).
#[derive(Clone, Debug)]
pub struct LockstepHost {
    slots: Vec<Slot>,
    log: Vec<TickInput>,
    book: ChecksumBook,
    desyncs: Vec<Desync>,
}

impl LockstepHost {
    /// For `players` players (`PlayerId(0)..PlayerId(players - 1)`).
    pub fn new(players: usize) -> Self {
        LockstepHost {
            slots: vec![Slot::default(); players],
            log: Vec::new(),
            book: ChecksumBook::new(players),
            desyncs: Vec::new(),
        }
    }

    /// Number of players.
    pub fn players(&self) -> usize {
        self.slots.len()
    }

    /// The next tick to close.
    pub fn next_tick(&self) -> u64 {
        self.log.len() as u64
    }

    /// Every closed frame, from tick 0: the match's input log (replays, late joiners).
    pub fn log(&self) -> &[TickInput] {
        &self.log
    }

    /// Handle a message from `player`. Returns an immediate reply for that player, if any.
    /// Messages from unknown players are ignored.
    pub fn handle(&mut self, player: PlayerId, msg: ClientMsg) -> Option<HostMsg> {
        let next = self.next_tick();
        let slot = self.slots.get_mut(player.0 as usize)?;
        match msg {
            ClientMsg::Inputs {
                first,
                inputs,
                have_frames,
            } => {
                for (k, input) in inputs.into_iter().enumerate() {
                    let seq = first + k as u64;
                    if seq >= slot.consumed {
                        // First copy wins: resends of an input are identical anyway.
                        slot.queue.entry(seq).or_insert(input);
                    }
                }
                slot.have = slot.have.max(have_frames.min(next));
                None
            }
            ClientMsg::Checksum { tick, value } => {
                if let Some(d) = self.book.record(player, tick, value) {
                    self.desyncs.push(d);
                }
                None
            }
            ClientMsg::Ping { nonce } => Some(HostMsg::Pong { nonce }),
        }
    }

    /// Every player has an input for the next tick, so closing it now delays nobody.
    pub fn is_ready(&self) -> bool {
        let t = self.next_tick();
        self.slots
            .iter()
            .all(|s| s.consumed > t || s.queue.keys().next().is_some_and(|&seq| seq <= t))
    }

    /// Players whose input for the next tick hasn't arrived (who a deadline close would
    /// treat as missing).
    pub fn waiting_on(&self) -> Vec<PlayerId> {
        let t = self.next_tick();
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| !(s.consumed > t || s.queue.keys().next().is_some_and(|&q| q <= t)))
            .map(|(p, _)| PlayerId(p as u8))
            .collect()
    }

    /// Close the next tick (see the module docs for late and missing inputs) and return it.
    pub fn close_tick(&mut self) -> &TickInput {
        let t = self.next_tick();
        let players = self
            .slots
            .iter_mut()
            .map(|s| {
                let late = s.queue.split_off(&(t + 1));
                let due = std::mem::replace(&mut s.queue, late);
                if let Some((&last, _)) = due.last_key_value() {
                    s.consumed = s.consumed.max(last + 1);
                }
                for input in due.values() {
                    s.held = input.buttons;
                    s.carry.extend(input.command.clone());
                }
                PlayerInput {
                    buttons: s.held,
                    command: s.carry.pop_front(),
                }
            })
            .collect();
        self.log.push(TickInput { tick: t, players });
        // `push` just happened, so the log is non-empty.
        &self.log[self.log.len() - 1]
    }

    /// The `Frames` datagram for `player`: everything from the first frame it lacks, as much
    /// as fits, plus its consumed-input mark. `None` for an unknown player.
    pub fn frames_for(&self, player: PlayerId) -> Option<Vec<u8>> {
        let slot = self.slots.get(player.0 as usize)?;
        let from = slot.have.min(self.next_tick());
        let (bytes, _) = encode_frames(from, &self.log[from as usize..], slot.consumed);
        Some(bytes)
    }

    /// New checksum disagreements since the last call. The authority loop broadcasts a
    /// [`HostMsg::Desync`] for each and halts the match (§3.4; dumps are #49).
    pub fn take_desyncs(&mut self) -> Vec<Desync> {
        std::mem::take(&mut self.desyncs)
    }

    /// First tick found to disagree, if any.
    pub fn first_desync(&self) -> Option<u64> {
        self.book.first_desync()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::decode;
    use tt_proto::WeaponId;

    fn input(b: Buttons, c: Option<u16>) -> PlayerInput {
        PlayerInput {
            buttons: b,
            command: c.map(|w| Command::SelectWeapon {
                weapon: WeaponId(w),
            }),
        }
    }

    fn send(h: &mut LockstepHost, p: u8, first: u64, inputs: Vec<PlayerInput>) {
        h.handle(
            PlayerId(p),
            ClientMsg::Inputs {
                first,
                inputs,
                have_frames: 0,
            },
        );
    }

    #[test]
    fn on_time_inputs_pass_through_and_readiness_tracks_every_player() {
        let mut h = LockstepHost::new(2);
        assert!(!h.is_ready());
        send(
            &mut h,
            0,
            0,
            vec![input(Buttons::LEFT, Some(1)), input(Buttons::RIGHT, None)],
        );
        assert_eq!(h.waiting_on(), [PlayerId(1)]);
        send(&mut h, 1, 0, vec![input(Buttons::JUMP, None)]);
        assert!(h.is_ready());
        let f = h.close_tick().clone();
        assert_eq!(f.tick, 0);
        assert_eq!(f.players[0], input(Buttons::LEFT, Some(1)));
        assert_eq!(f.players[1], input(Buttons::JUMP, None));
        assert!(!h.is_ready(), "player 1 has nothing for tick 1");
        assert_eq!(h.close_tick().players[0], input(Buttons::RIGHT, None));
    }

    #[test]
    fn missing_holds_buttons_and_late_inputs_merge_without_losing_commands() {
        let mut h = LockstepHost::new(1);
        send(&mut h, 0, 0, vec![input(Buttons::FIRE, None)]);
        h.close_tick();
        // Ticks 1 and 2 close at a deadline: the player is missing, FIRE stays held.
        assert_eq!(h.close_tick().players[0], input(Buttons::FIRE, None));
        assert_eq!(h.close_tick().players[0], input(Buttons::FIRE, None));
        // Inputs 1..=4 arrive late, two with commands.
        send(
            &mut h,
            0,
            1,
            vec![
                input(Buttons::FIRE, Some(5)),
                input(Buttons::empty(), None),
                input(Buttons::UP, Some(6)),
                input(Buttons::UP, None),
            ],
        );
        // Tick 3 takes 1..=3 (merged: newest buttons, first command), tick 4 takes 4 plus
        // the carried command.
        assert_eq!(h.close_tick().players[0], input(Buttons::UP, Some(5)));
        assert_eq!(h.close_tick().players[0], input(Buttons::UP, Some(6)));
        assert_eq!(h.close_tick().players[0], input(Buttons::UP, None));
        // Resends of consumed inputs are ignored.
        send(&mut h, 0, 1, vec![input(Buttons::DOWN, Some(9)); 4]);
        assert_eq!(h.close_tick().players[0], input(Buttons::UP, None));
    }

    #[test]
    fn duplicate_inputs_keep_the_first_copy() {
        let mut h = LockstepHost::new(1);
        send(&mut h, 0, 0, vec![input(Buttons::LEFT, None)]);
        send(&mut h, 0, 0, vec![input(Buttons::RIGHT, None)]);
        assert_eq!(h.close_tick().players[0].buttons, Buttons::LEFT);
    }

    #[test]
    fn frames_resend_from_what_the_client_has() {
        let mut h = LockstepHost::new(1);
        for _ in 0..5 {
            h.close_tick();
        }
        let get = |h: &LockstepHost| match decode::<HostMsg>(&h.frames_for(PlayerId(0)).unwrap()) {
            Ok(HostMsg::Frames { first, frames, .. }) => (first, frames.len()),
            other => panic!("{other:?}"),
        };
        assert_eq!(get(&h), (0, 5));
        h.handle(
            PlayerId(0),
            ClientMsg::Inputs {
                first: 0,
                inputs: vec![],
                have_frames: 3,
            },
        );
        assert_eq!(get(&h), (3, 2));
        // A client can't claim frames that don't exist yet.
        h.handle(
            PlayerId(0),
            ClientMsg::Inputs {
                first: 0,
                inputs: vec![],
                have_frames: 99,
            },
        );
        assert_eq!(get(&h), (5, 0));
        assert!(h.frames_for(PlayerId(3)).is_none());
    }

    #[test]
    fn pings_are_answered_and_checksums_compared() {
        let mut h = LockstepHost::new(2);
        assert_eq!(
            h.handle(PlayerId(1), ClientMsg::Ping { nonce: 4 }),
            Some(HostMsg::Pong { nonce: 4 })
        );
        h.handle(PlayerId(0), ClientMsg::Checksum { tick: 30, value: 1 });
        h.handle(PlayerId(1), ClientMsg::Checksum { tick: 30, value: 1 });
        assert!(h.take_desyncs().is_empty());
        h.handle(PlayerId(0), ClientMsg::Checksum { tick: 60, value: 1 });
        h.handle(PlayerId(1), ClientMsg::Checksum { tick: 60, value: 2 });
        assert_eq!(h.take_desyncs()[0].tick, 60);
        assert_eq!(h.first_desync(), Some(60));
        assert!(h
            .handle(PlayerId(7), ClientMsg::Ping { nonce: 1 })
            .is_none());
    }
}
