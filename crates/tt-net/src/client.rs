//! The client lockstep driver (§12.1): send local input `delay` ticks ahead, step the sim
//! only on the host's authoritative frames, and report checksums.
//!
//! [`LockstepClient`] owns a [`Transport`] link to the host but no clock: the caller passes
//! `now_ms` to [`LockstepClient::poll`] and decides how many ticks to step per frame (wall-clock
//! pacing stays in `tt-app`). Per frame:
//!
//! ```text
//! client.set_held(player, buttons); client.queue_command(player, ..); // local input
//! client.poll(now_ms)?;                                  // receive frames, pings, resends
//! while paced && client.step(&mut sim)?.is_some() {}     // step every available frame
//! ```
//!
//! A client owns one or more player *slots*: a networked player owns one, a hot-seat machine
//! owns every local team, and local AI players are slots too (§9.4: AI is a client). Every
//! slot's input for a tick travels in the same datagram.
//!
//! # Input timing
//! After stepping to tick `t`, the client has assigned inputs to every tick below
//! `t + delay`. Each new tick takes the currently held buttons and at most one queued
//! command. When the delay rises, the extra ticks repeat the held buttons; when it falls,
//! assignment pauses until the gap has shrunk. Either way no command is dropped or doubled,
//! and every tick is assigned exactly once.
//!
//! # Prediction
//! None here: the sim only ever sees host frames. The render-side input echo (§12.4) lives in
//! `tt-ui::input::LocalEcho`.

use crate::delay::DelayTuner;
use crate::transport::{Channel, PeerId, Transport, TransportError};
use crate::wire::{decode, encode, encode_inputs, ClientMsg, DecodeError, HostMsg};
use std::collections::{BTreeMap, VecDeque};
use tt_proto::{Buttons, Command, PlayerId, PlayerInput, TickInput};

/// A simulation the driver can step. Implemented for [`WorldSim`]; tests use stand-ins.
pub trait LockstepSim {
    /// The next tick to be simulated (`World::tick`).
    fn tick(&self) -> u64;
    /// Advance exactly one tick with the authoritative input.
    fn step(&mut self, input: &TickInput);
    /// State checksum at the current tick (`World::checksum`).
    fn checksum(&self) -> u128;
}

/// A `World` plus its match content, as a [`LockstepSim`].
pub struct WorldSim<'a> {
    /// The world.
    pub world: &'a mut tt_sim::World,
    /// Its match content.
    pub content: &'a tt_sim::Content,
}

impl LockstepSim for WorldSim<'_> {
    fn tick(&self) -> u64 {
        self.world.tick
    }
    fn step(&mut self, input: &TickInput) {
        self.world.step(input, self.content);
    }
    fn checksum(&self) -> u128 {
        self.world.checksum()
    }
}

/// Client settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientConfig {
    /// The player slots this client sends input for (at least one).
    pub slots: Vec<PlayerId>,
    /// Players in the match (length of every frame).
    pub players: usize,
    /// The host's transport id.
    pub host: PeerId,
    /// Input delay before any RTT is known, ticks.
    pub initial_delay: u32,
    /// Report a checksum whenever the sim reaches a multiple of this tick (must match every
    /// peer: the session handshake should exchange it, see `tt_sim::CHECKSUM_INTERVAL`).
    pub checksum_interval: u64,
    /// Ping the host this often, ms.
    pub ping_interval_ms: u64,
    /// Resend unconsumed inputs this often while not stepping, ms.
    pub resend_interval_ms: u64,
}

impl ClientConfig {
    /// Defaults for one slot, `player` of `players`, host at `PeerId(0)`.
    pub fn new(player: PlayerId, players: usize) -> Self {
        Self::for_slots(vec![player], players)
    }

    /// Defaults for a client owning several slots (hot-seat, local AI).
    pub fn for_slots(slots: Vec<PlayerId>, players: usize) -> Self {
        ClientConfig {
            slots,
            players,
            host: PeerId(0),
            initial_delay: crate::delay::DEFAULT_DELAY,
            checksum_interval: tt_sim::CHECKSUM_INTERVAL,
            ping_interval_ms: 250,
            resend_interval_ms: 16,
        }
    }
}

/// What went wrong in the driver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetError {
    /// The transport refused a send.
    Transport(TransportError),
    /// The host sent something undecodable.
    Decode(DecodeError),
    /// The host sent a frame with the wrong number of players.
    BadFrame {
        /// The frame's tick.
        tick: u64,
        /// Players in it.
        players: usize,
    },
    /// The sim is not at the tick the driver expects (someone else stepped it).
    OutOfSync {
        /// Tick the driver expected.
        expected: u64,
        /// Tick the sim is at.
        actual: u64,
    },
}

impl core::fmt::Display for NetError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            NetError::Transport(e) => write!(f, "transport: {e}"),
            NetError::Decode(e) => write!(f, "decode: {e}"),
            NetError::BadFrame { tick, players } => {
                write!(f, "frame for tick {tick} has {players} players")
            }
            NetError::OutOfSync { expected, actual } => {
                write!(f, "sim at tick {actual}, driver expected {expected}")
            }
        }
    }
}

impl std::error::Error for NetError {}

/// Furthest ahead of the next tick to step that a received frame is kept, ticks.
pub const FRAME_WINDOW: u64 = 1 << 16;

impl From<TransportError> for NetError {
    fn from(e: TransportError) -> Self {
        NetError::Transport(e)
    }
}

/// Client lockstep driver. See the [module docs](self).
pub struct LockstepClient<T> {
    transport: T,
    cfg: ClientConfig,
    tuner: DelayTuner,
    /// Next tick to step.
    next_step: u64,
    /// Next tick (sequence) to assign an input to.
    next_seq: u64,
    /// Assigned inputs the host hasn't consumed: contiguous ticks, oldest first, starting at
    /// `next_seq - unacked.len()`; one input per slot each.
    unacked: VecDeque<Vec<PlayerInput>>,
    /// Received frames not yet stepped.
    frames: BTreeMap<u64, TickInput>,
    /// Frames `0..have` have been received.
    have: u64,
    /// Held buttons, per slot.
    held: Vec<Buttons>,
    /// Every button held at any point since the last assigned tick, per slot: a tap pressed
    /// and released while no tick was assigned (the delay just dropped) still reaches one
    /// tick (#183).
    since_assigned: Vec<Buttons>,
    /// Queued commands, per slot.
    commands: Vec<VecDeque<Command>>,
    /// In-flight pings: (nonce, sent at ms).
    pings: VecDeque<(u32, u64)>,
    next_nonce: u32,
    last_ping_ms: Option<u64>,
    last_input_send_ms: Option<u64>,
    now_ms: u64,
    rtt_ms: Option<u64>,
    desync: Option<crate::checksum::Desync>,
    started: bool,
    over_sent: bool,
    /// The host paused the match waiting for this peer, for up to this many ms.
    paused: Option<(PeerId, u64)>,
    /// Chat lines not yet taken.
    chat: Vec<(PeerId, Vec<PlayerId>, String)>,
    /// Players taken over from a dropped peer, not yet collected by [`Self::take_adopted`].
    adopted: Vec<PlayerId>,
    /// The host started a rematch (#668): this match is over for good.
    rematch: bool,
}

impl<T: Transport> LockstepClient<T> {
    /// A driver for a match starting at tick 0.
    pub fn new(transport: T, cfg: ClientConfig) -> Self {
        let n = cfg.slots.len();
        LockstepClient {
            transport,
            tuner: DelayTuner::new(cfg.initial_delay),
            cfg,
            next_step: 0,
            next_seq: 0,
            unacked: VecDeque::new(),
            frames: BTreeMap::new(),
            have: 0,
            held: vec![Buttons::empty(); n],
            since_assigned: vec![Buttons::empty(); n],
            commands: vec![VecDeque::new(); n],
            pings: VecDeque::new(),
            next_nonce: 0,
            last_ping_ms: None,
            last_input_send_ms: None,
            now_ms: 0,
            rtt_ms: None,
            desync: None,
            started: false,
            over_sent: false,
            paused: None,
            chat: Vec::new(),
            adopted: Vec::new(),
            rematch: false,
        }
    }

    fn slot(&self, player: PlayerId) -> Option<usize> {
        self.cfg.slots.iter().position(|&p| p == player)
    }

    /// Buttons `player` holds right now; they apply to the next tick this client assigns.
    /// Returns `false` (and does nothing) if `player` isn't one of this client's slots.
    pub fn set_held(&mut self, player: PlayerId, buttons: Buttons) -> bool {
        let Some(s) = self.slot(player) else {
            return false;
        };
        self.held[s] = buttons;
        self.since_assigned[s] |= buttons;
        true
    }

    /// Queue a command for `player`; each slot's commands go out one per assigned tick, in
    /// order. Returns `false` if `player` isn't one of this client's slots.
    pub fn queue_command(&mut self, player: PlayerId, command: Command) -> bool {
        let Some(s) = self.slot(player) else {
            return false;
        };
        self.commands[s].push_back(command);
        true
    }

    /// Commands queued (over all slots) but not yet assigned to a tick.
    pub fn queued_commands(&self) -> usize {
        self.commands.iter().map(VecDeque::len).sum()
    }

    /// Whether the next tick's frame has arrived, so [`LockstepClient::step`] would step.
    pub fn ready(&self) -> bool {
        self.frames.contains_key(&self.next_step)
    }

    /// The next tick this client will step.
    pub fn next_tick(&self) -> u64 {
        self.next_step
    }

    /// Current input delay, ticks.
    pub fn delay(&self) -> u32 {
        self.tuner.delay()
    }

    /// Latest round-trip time to the host, ms.
    pub fn rtt_ms(&self) -> Option<u64> {
        self.rtt_ms
    }

    /// Received frames waiting to be stepped (how far behind the host this client is).
    pub fn buffered(&self) -> usize {
        self.frames.len()
    }

    /// The first disagreement the host reported (the tick and every player's checksum
    /// there), once it has. The match must stop stepping and dump its state (§3.4).
    pub fn desync(&self) -> Option<&crate::checksum::Desync> {
        self.desync.as_ref()
    }

    /// The match ended for this peer after `tick` ticks with `World::checksum` `checksum`
    /// (§12.5 `PostMatch`). Sent once; the host compares it like any checksum.
    pub fn report_over(&mut self, tick: u64, checksum: u128) -> Result<(), NetError> {
        if self.over_sent {
            return Ok(());
        }
        self.over_sent = true;
        self.send(Channel::Reliable, &ClientMsg::Over { tick, checksum })
    }

    /// Send a chat line to every peer (through the host, which relays it back here too).
    pub fn send_chat(&mut self, text: &str) -> Result<(), NetError> {
        self.send(
            Channel::Reliable,
            &ClientMsg::Chat {
                text: text.to_owned(),
            },
        )
    }

    /// Chat lines received since the last call: `(sender, its players, text)`.
    pub fn take_chat(&mut self) -> Vec<(PeerId, Vec<PlayerId>, String)> {
        std::mem::take(&mut self.chat)
    }

    /// The player slots this client owns.
    pub fn slots(&self) -> &[PlayerId] {
        &self.cfg.slots
    }

    /// The transport (e.g. to read loss statistics in tests).
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// The host has started a rematch on this connection (#668): stop stepping and hand the
    /// transport to [`Self::into_session`]. Nothing after the host's
    /// [`HostMsg::Rematch`] is read, so the new session sees it all.
    pub fn rematch(&self) -> bool {
        self.rematch
    }

    /// Back to the session (#668): a [`SessionClient`](crate::SessionClient) on the same
    /// transport and host, in `Lobby`, that says hello as `name` with `manifest` on its first
    /// poll.
    pub fn into_session(
        self,
        name: impl Into<String>,
        manifest: crate::Manifest,
    ) -> crate::SessionClient<T> {
        crate::SessionClient::new(self.transport, self.cfg.host, name, manifest)
    }

    /// Receive and process everything waiting; send pings and resends that are due.
    pub fn poll(&mut self, now_ms: u64) -> Result<(), NetError> {
        self.now_ms = now_ms;
        if self.rematch {
            return Ok(());
        }
        if !self.started {
            self.started = true;
            self.assign_inputs();
            self.send_inputs()?;
        }
        while let Some(pkt) = self.transport.recv() {
            if pkt.from != self.cfg.host {
                continue;
            }
            match decode::<HostMsg>(&pkt.bytes).map_err(NetError::Decode)? {
                HostMsg::Frames {
                    first,
                    frames,
                    consumed,
                } => {
                    for (k, players) in frames.into_iter().enumerate() {
                        let Some(tick) = first.checked_add(k as u64) else {
                            break;
                        };
                        // Frames come from the first one this client lacks; one far beyond
                        // is crafted or corrupt, and would grow `frames` without bound (#184).
                        if tick >= self.next_step.saturating_add(FRAME_WINDOW) {
                            break;
                        }
                        if players.len() != self.cfg.players {
                            return Err(NetError::BadFrame {
                                tick,
                                players: players.len(),
                            });
                        }
                        if tick >= self.next_step {
                            self.frames
                                .entry(tick)
                                .or_insert(TickInput { tick, players });
                        }
                    }
                    self.have = self.have.max(self.next_step);
                    while self.frames.contains_key(&self.have) {
                        self.have += 1;
                    }
                    let oldest = self.next_seq - self.unacked.len() as u64;
                    let done = consumed
                        .saturating_sub(oldest)
                        .min(self.unacked.len() as u64);
                    self.unacked.drain(..done as usize);
                }
                HostMsg::Pong { nonce } => {
                    if let Some(i) = self.pings.iter().position(|&(n, _)| n == nonce) {
                        let (_, sent) = self.pings[i];
                        self.pings.drain(..=i);
                        let rtt = now_ms.saturating_sub(sent);
                        self.rtt_ms = Some(rtt);
                        self.tuner.sample(rtt * 1000);
                    }
                }
                HostMsg::Desync { tick, values } => {
                    if self.desync.as_ref().is_none_or(|d| tick < d.tick) {
                        self.desync = Some(crate::checksum::Desync { tick, values });
                    }
                }
                HostMsg::Paused { peer, grace_ms } => self.paused = Some((peer, grace_ms)),
                HostMsg::Resumed => self.paused = None,
                HostMsg::Chat {
                    from,
                    players,
                    text,
                } => {
                    // Bounded: a client that never takes its chat doesn't grow forever.
                    if self.chat.len() < 256 {
                        self.chat.push((from, players, text));
                    }
                }
                HostMsg::Takeover { players, to } => {
                    if to == self.transport.local_id() {
                        self.adopt(&players);
                    }
                }
                // The rest belongs to the next match's session: leave it queued.
                HostMsg::Rematch => {
                    self.rematch = true;
                    return Ok(());
                }
                // Session messages ([`crate::session`]); a late duplicate is harmless.
                HostMsg::Setup { .. }
                | HostMsg::Reject(_)
                | HostMsg::Countdown { .. }
                | HostMsg::Start => {}
            }
        }
        if self
            .last_ping_ms
            .is_none_or(|t| now_ms >= t + self.cfg.ping_interval_ms)
        {
            self.last_ping_ms = Some(now_ms);
            let nonce = self.next_nonce;
            self.next_nonce = self.next_nonce.wrapping_add(1);
            self.pings.push_back((nonce, now_ms));
            while self.pings.len() > 16 {
                self.pings.pop_front(); // lost pings
            }
            self.send(Channel::Unreliable, &ClientMsg::Ping { nonce })?;
        }
        if self
            .last_input_send_ms
            .is_none_or(|t| now_ms >= t + self.cfg.resend_interval_ms)
        {
            // Keep the host informed while stalled (lost inputs, `have_frames` for resends).
            self.send_inputs()?;
        }
        Ok(())
    }

    /// Step one tick if its frame has arrived. Returns the tick stepped, or `None` if the
    /// frame isn't here yet (the sim waits: that is lockstep).
    pub fn step<S: LockstepSim>(&mut self, sim: &mut S) -> Result<Option<u64>, NetError> {
        if sim.tick() != self.next_step {
            return Err(NetError::OutOfSync {
                expected: self.next_step,
                actual: sim.tick(),
            });
        }
        if self.rematch {
            return Ok(None);
        }
        let Some(frame) = self.frames.remove(&self.next_step) else {
            return Ok(None);
        };
        sim.step(&frame);
        let stepped = self.next_step;
        self.next_step += 1;
        if self.cfg.checksum_interval > 0 && sim.tick().is_multiple_of(self.cfg.checksum_interval) {
            let msg = ClientMsg::Checksum {
                tick: sim.tick(),
                value: sim.checksum(),
            };
            self.send(Channel::Reliable, &msg)?;
        }
        self.assign_inputs();
        self.send_inputs()?;
        Ok(Some(stepped))
    }

    /// Take over `players` from a dropped peer (§12.5): they become this client's slots,
    /// with empty input for the ticks already assigned.
    fn adopt(&mut self, players: &[PlayerId]) {
        for &p in players {
            if self.cfg.slots.contains(&p) {
                continue;
            }
            self.cfg.slots.push(p);
            self.held.push(Buttons::empty());
            self.since_assigned.push(Buttons::empty());
            self.commands.push(VecDeque::new());
            for tick in &mut self.unacked {
                tick.push(PlayerInput::EMPTY);
            }
            self.adopted.push(p);
        }
    }

    /// The match is paused while the host waits for `peer` to come back (up to `ms`).
    pub fn paused(&self) -> Option<(PeerId, u64)> {
        self.paused
    }

    /// Players this client took over from dropped peers since the last call: play them
    /// (e.g. with an AI).
    pub fn take_adopted(&mut self) -> Vec<PlayerId> {
        std::mem::take(&mut self.adopted)
    }

    /// Assign inputs to every tick below `next_step + delay` (see the module docs).
    fn assign_inputs(&mut self) {
        let target = self.next_step + self.tuner.delay() as u64;
        let mut first = true;
        while self.next_seq < target {
            let tick = (0..self.cfg.slots.len())
                .map(|s| PlayerInput {
                    buttons: if first {
                        self.held[s] | self.since_assigned[s]
                    } else {
                        self.held[s]
                    },
                    command: if first {
                        self.commands[s].pop_front()
                    } else {
                        None
                    },
                })
                .collect();
            if first {
                self.since_assigned.copy_from_slice(&self.held);
            }
            first = false;
            self.unacked.push_back(tick);
            self.next_seq += 1;
        }
    }

    fn send_inputs(&mut self) -> Result<(), NetError> {
        self.last_input_send_ms = Some(self.now_ms);
        let first = self.next_seq - self.unacked.len() as u64;
        let inputs = self.unacked.make_contiguous();
        let (bytes, _) = encode_inputs(first, &self.cfg.slots, inputs, self.have);
        self.transport
            .send(self.cfg.host, Channel::Unreliable, &bytes)?;
        Ok(())
    }

    fn send(&mut self, channel: Channel, msg: &ClientMsg) -> Result<(), NetError> {
        self.transport.send(self.cfg.host, channel, &encode(msg))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::memory_network;
    use crate::wire::encode_frames;

    /// A sim that just folds inputs into a hash.
    #[derive(Default)]
    struct Fold {
        tick: u64,
        h: u128,
        seen: Vec<TickInput>,
    }

    impl LockstepSim for Fold {
        fn tick(&self) -> u64 {
            self.tick
        }
        fn step(&mut self, input: &TickInput) {
            self.h = self.h.wrapping_mul(31).wrapping_add(input.tick as u128 + 1);
            self.seen.push(input.clone());
            self.tick += 1;
        }
        fn checksum(&self) -> u128 {
            self.h
        }
    }

    fn client_and_host() -> (
        LockstepClient<crate::memory::MemoryEndpoint>,
        crate::memory::MemoryEndpoint,
    ) {
        let mut net = memory_network(2);
        let c = net.pop().unwrap();
        let host = net.pop().unwrap();
        let mut cfg = ClientConfig::new(PlayerId(0), 1);
        cfg.checksum_interval = 2;
        (LockstepClient::new(c, cfg), host)
    }

    fn host_msgs(host: &mut crate::memory::MemoryEndpoint) -> Vec<(Channel, ClientMsg)> {
        std::iter::from_fn(|| host.recv())
            .map(|p| (p.channel, decode::<ClientMsg>(&p.bytes).unwrap()))
            .collect()
    }

    #[test]
    fn a_tap_while_the_delay_drops_still_reaches_a_tick() {
        // #183: when the delay falls, one step assigns no tick; a one-tick tap given then
        // used to vanish.
        let (mut c, mut host) = client_and_host();
        let mut sim = Fold::default();
        c.poll(0).unwrap(); // ticks 0..3 at delay 3
        c.tuner = DelayTuner::new(2);
        let frame = |host: &mut crate::memory::MemoryEndpoint, t: u64| {
            let f = [TickInput::empty(t, 1)];
            host.send(
                PeerId(1),
                Channel::Unreliable,
                &encode_frames(t, &f, t + 1).0,
            )
            .unwrap();
        };
        frame(&mut host, 0);
        c.poll(1).unwrap();
        c.step(&mut sim).unwrap();
        assert_eq!(c.next_seq, 3, "the delay dropped: nothing new assigned");
        c.set_held(PlayerId(0), Buttons::FIRE);
        c.set_held(PlayerId(0), Buttons::empty());
        frame(&mut host, 1);
        c.poll(2).unwrap();
        c.step(&mut sim).unwrap();
        let last = c.unacked.back().expect("tick 3 assigned");
        assert!(last[0].buttons.contains(Buttons::FIRE), "the tap survived");
        // And only once: the next tick is clean.
        frame(&mut host, 2);
        c.poll(3).unwrap();
        c.step(&mut sim).unwrap();
        assert!(!c.unacked.back().expect("t4")[0]
            .buttons
            .contains(Buttons::FIRE));
    }

    #[test]
    fn starts_by_covering_the_delay_and_steps_only_on_frames() {
        let (mut c, mut host) = client_and_host();
        let mut sim = Fold::default();
        assert!(c.set_held(PlayerId(0), Buttons::RIGHT));
        assert!(!c.set_held(PlayerId(5), Buttons::LEFT), "not a slot");
        c.poll(0).unwrap();
        let msgs = host_msgs(&mut host);
        let inputs = msgs
            .iter()
            .find_map(|(_, m)| match m {
                ClientMsg::Inputs { first, inputs, .. } => {
                    assert!(inputs.iter().all(|t| t[0].buttons == Buttons::RIGHT));
                    Some((*first, inputs.len()))
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(inputs, (0, 3), "ticks 0..delay");
        assert_eq!(c.step(&mut sim).unwrap(), None, "no frame yet");
        assert!(!c.ready());
        let frames: Vec<_> = (0..2).map(|t| TickInput::empty(t, 1)).collect();
        host.send(
            PeerId(1),
            Channel::Unreliable,
            &encode_frames(0, &frames, 2).0,
        )
        .unwrap();
        c.poll(1).unwrap();
        assert!(c.ready());
        assert_eq!(c.step(&mut sim).unwrap(), Some(0));
        assert_eq!(c.step(&mut sim).unwrap(), Some(1));
        assert_eq!(c.step(&mut sim).unwrap(), None);
        assert_eq!(sim.tick, 2);
        // Stepping to tick 2 reported a checksum, and inputs now cover ticks 2..5 (0 and 1
        // were consumed).
        let msgs = host_msgs(&mut host);
        assert!(msgs.iter().any(|(ch, m)| *ch == Channel::Reliable
            && *m
                == ClientMsg::Checksum {
                    tick: 2,
                    value: sim.h
                }));
        let last = msgs
            .iter()
            .rev()
            .find_map(|(_, m)| match m {
                ClientMsg::Inputs {
                    first,
                    inputs,
                    have_frames,
                    ..
                } => Some((*first, inputs.len(), *have_frames)),
                _ => None,
            })
            .unwrap();
        assert_eq!(last, (2, 3, 2));
    }

    #[test]
    fn commands_go_one_per_tick_and_out_of_sync_sims_are_refused() {
        let (mut c, mut host) = client_and_host();
        c.queue_command(PlayerId(0), Command::SkipTurn);
        c.queue_command(PlayerId(0), Command::CycleVariant);
        c.poll(0).unwrap();
        let Some((_, ClientMsg::Inputs { inputs, .. })) = host_msgs(&mut host)
            .into_iter()
            .find(|(_, m)| matches!(m, ClientMsg::Inputs { .. }))
        else {
            panic!()
        };
        // The start assigns three ticks in one go: only the first takes a command.
        assert_eq!(inputs[0][0].command, Some(Command::SkipTurn));
        assert_eq!(inputs[1][0].command, None);
        assert_eq!(c.queued_commands(), 1);
        let mut sim = Fold {
            tick: 5,
            ..Fold::default()
        };
        assert_eq!(
            c.step(&mut sim),
            Err(NetError::OutOfSync {
                expected: 0,
                actual: 5
            })
        );
    }

    #[test]
    fn a_multi_slot_client_sends_every_slot_per_tick() {
        let mut net = memory_network(2);
        let ep = net.pop().unwrap();
        let mut host = net.pop().unwrap();
        let mut c = LockstepClient::new(
            ep,
            ClientConfig::for_slots(vec![PlayerId(2), PlayerId(0)], 3),
        );
        c.set_held(PlayerId(0), Buttons::LEFT);
        c.set_held(PlayerId(2), Buttons::JUMP);
        c.queue_command(PlayerId(2), Command::SkipTurn);
        c.poll(0).unwrap();
        let Some((_, ClientMsg::Inputs { slots, inputs, .. })) = host_msgs(&mut host)
            .into_iter()
            .find(|(_, m)| matches!(m, ClientMsg::Inputs { .. }))
        else {
            panic!()
        };
        assert_eq!(slots, [PlayerId(2), PlayerId(0)]);
        assert_eq!(inputs[0][0].buttons, Buttons::JUMP);
        assert_eq!(inputs[0][0].command, Some(Command::SkipTurn));
        assert_eq!(inputs[0][1].buttons, Buttons::LEFT);
        assert_eq!(inputs[0][1].command, None);
    }

    #[test]
    fn crafted_frame_ticks_are_ignored_not_stored() {
        // #184: `first + k` overflowed, and frames at any future tick were kept.
        let (mut c, mut host) = client_and_host();
        c.poll(0).unwrap();
        for first in [u64::MAX, FRAME_WINDOW, 1 << 40] {
            host.send(
                PeerId(1),
                Channel::Unreliable,
                &encode(&HostMsg::Frames {
                    first,
                    frames: vec![vec![PlayerInput::EMPTY]; 2],
                    consumed: 0,
                }),
            )
            .unwrap();
        }
        c.poll(10).unwrap();
        assert!(
            c.frames.is_empty(),
            "{:?}",
            c.frames.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn pongs_measure_rtt_and_desync_is_reported() {
        let (mut c, mut host) = client_and_host();
        c.poll(100).unwrap();
        let nonce = host_msgs(&mut host)
            .into_iter()
            .find_map(|(_, m)| match m {
                ClientMsg::Ping { nonce } => Some(nonce),
                _ => None,
            })
            .unwrap();
        host.send(
            PeerId(1),
            Channel::Unreliable,
            &encode(&HostMsg::Pong { nonce }),
        )
        .unwrap();
        host.send(
            PeerId(1),
            Channel::Reliable,
            &encode(&HostMsg::Desync {
                tick: 90,
                values: vec![Some(1), Some(2)],
            }),
        )
        .unwrap();
        c.poll(220).unwrap();
        assert_eq!(c.rtt_ms(), Some(120));
        assert!(
            c.delay() > 3,
            "120 ms RTT needs more than the default delay"
        );
        assert_eq!(c.desync().map(|d| d.tick), Some(90));
    }

    #[test]
    fn malformed_frames_are_errors() {
        let (mut c, mut host) = client_and_host();
        let frames = vec![TickInput::empty(0, 3)];
        host.send(
            PeerId(1),
            Channel::Unreliable,
            &encode_frames(0, &frames, 0).0,
        )
        .unwrap();
        assert_eq!(
            c.poll(0),
            Err(NetError::BadFrame {
                tick: 0,
                players: 3
            })
        );
        host.send(PeerId(1), Channel::Unreliable, &[0xEE]).unwrap();
        assert!(matches!(c.poll(1), Err(NetError::Decode(_))));
    }
}
