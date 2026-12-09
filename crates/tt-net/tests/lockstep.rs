//! End-to-end lockstep: a host and three clients over the in-memory transport, each client
//! simulating its own `World` of a real match. A small host loop stands in for the
//! `tt-server` authority (#47): it closes a tick as soon as every player's input is in, or
//! after a deadline.
//!
//! Every client must end on the same checksum, which must match a reference world stepped
//! directly with the host's input log; no desync may be reported; and every command a client
//! queued must appear in the log exactly once, in order, however the network behaves.

use tt_fixed::Fx;
use tt_net::wire::{decode, encode, ClientMsg, HostMsg};
use tt_net::{
    memory_network, Channel, ClientConfig, LockstepClient, LockstepHost, LockstepSim, Lossy,
    MemoryEndpoint, PeerId, Transport, WorldSim,
};
use tt_proto::{
    Buttons, Command, MapParams, MapSize, MapTypeId, PlayerId, ThemeId, TickInput, WeaponId,
};
use tt_sim::turn::TeamSetup;
use tt_sim::{Content, MapRequirements, World};

const PLAYERS: usize = 3;

fn content() -> Content {
    let base = tt_content::load::workspace_content();
    base.for_preset("intermediate").expect("preset")
}

/// The match every peer builds independently (same seed, same map, same teams).
fn new_world(c: &Content) -> World {
    let map = MapParams {
        map_type: MapTypeId("classic_hills".into()),
        theme: ThemeId("grassland".into()),
        size: MapSize::Small,
        seed: 11,
        water_level: Fx::from_ratio(1, 10),
        cavern: false,
        object_density: Fx::ZERO,
        bridges: 0,
        custom: Default::default(),
    };
    let (mut w, spawns) =
        World::generate(11, c, &map, &MapRequirements::for_match(3, 2)).expect("map");
    let teams: Vec<TeamSetup> = (0..PLAYERS)
        .map(|p| TeamSetup {
            player: PlayerId(p as u8),
            worms: 2,
        })
        .collect();
    // No pause between turns (#342): these runs count turns in a fixed number of frames.
    w.rules.turn.interlude_ticks = 0;
    w.setup_match(&teams, &spawns, Fx::from_int(100))
        .expect("setup");
    w
}

struct Peer {
    client: LockstepClient<Lossy<MemoryEndpoint>>,
    world: World,
    queued: Vec<Command>,
}

struct Net {
    content: Content,
    host: LockstepHost,
    host_ep: Lossy<MemoryEndpoint>,
    peers: Vec<Peer>,
    now_ms: u64,
    /// Close a tick anyway after this many iterations without every input.
    deadline_iters: u32,
    stalled: u32,
    forced_closes: u32,
    stop_closing_at: Option<u64>,
    bazooka: WeaponId,
}

impl Net {
    fn new(loss_per_mille: u32, deadline_iters: u32) -> Net {
        let content = content();
        let mut eps = memory_network(PLAYERS as u16 + 1).into_iter();
        let host_ep = Lossy::new(eps.next().unwrap(), loss_per_mille, 1);
        let peers = eps
            .enumerate()
            .map(|(p, ep)| Peer {
                client: LockstepClient::new(
                    Lossy::new(ep, loss_per_mille, 100 + p as u64),
                    ClientConfig::new(PlayerId(p as u8), PLAYERS),
                ),
                world: new_world(&content),
                queued: Vec::new(),
            })
            .collect();
        let bazooka = content.weapons.id_of("bazooka").expect("bazooka");
        Net {
            content,
            host: LockstepHost::new(PLAYERS),
            host_ep,
            peers,
            now_ms: 0,
            deadline_iters,
            stalled: 0,
            forced_closes: 0,
            stop_closing_at: None,
            bazooka,
        }
    }

    /// One 16 ms frame: the host loop, then every client.
    fn iterate(&mut self, play: bool) {
        self.now_ms += 16;
        // Host: receive, close, send frames.
        while let Some(pkt) = self.host_ep.recv() {
            let player = PlayerId(pkt.from.0 as u8 - 1);
            let msg: ClientMsg = decode(&pkt.bytes).expect("client msg");
            if let Some(reply) = self.host.handle(&[player], msg) {
                self.host_ep
                    .send(pkt.from, Channel::Unreliable, &encode(&reply))
                    .unwrap();
            }
        }
        let may_close =
            |h: &LockstepHost, stop: Option<u64>| stop.is_none_or(|s| h.next_tick() < s);
        let mut closed = 0;
        while self.host.is_ready() && may_close(&self.host, self.stop_closing_at) && closed < 8 {
            self.host.close_tick();
            closed += 1;
        }
        if closed == 0 && may_close(&self.host, self.stop_closing_at) {
            self.stalled += 1;
            if self.stalled >= self.deadline_iters {
                self.host.close_tick();
                self.forced_closes += 1;
                self.stalled = 0;
            }
        } else {
            self.stalled = 0;
        }
        for d in self.host.take_desyncs() {
            for p in 0..PLAYERS {
                let msg = encode(&HostMsg::Desync {
                    tick: d.tick,
                    values: d.values.clone(),
                });
                self.host_ep
                    .send(PeerId(p as u16 + 1), Channel::Reliable, &msg)
                    .unwrap();
            }
        }
        for p in 0..PLAYERS {
            let bytes = self.host.frames_for(&[PlayerId(p as u8)]).unwrap();
            self.host_ep
                .send(PeerId(p as u16 + 1), Channel::Unreliable, &bytes)
                .unwrap();
        }
        // Clients: local input from a script, then poll and step.
        let bazooka = self.bazooka;
        for (p, peer) in self.peers.iter_mut().enumerate() {
            let t = peer.world.tick;
            let mine = peer
                .world
                .active
                .is_some_and(|a| a.player == PlayerId(p as u8));
            let held = if play && mine {
                match (t / 20) % 6 {
                    0 => Buttons::RIGHT,
                    1 => Buttons::RIGHT | Buttons::UP,
                    2 => Buttons::LEFT,
                    3 => Buttons::FIRE,
                    4 => Buttons::JUMP, // crouch, then leap (#477)
                    _ => Buttons::empty(),
                }
            } else {
                Buttons::empty()
            };
            let me = PlayerId(p as u8);
            peer.client.set_held(me, held);
            if play && mine && t % 97 == 1 {
                let c = Command::SelectWeapon { weapon: bazooka };
                peer.client.queue_command(me, c.clone());
                peer.queued.push(c);
            }
            peer.client.poll(self.now_ms).expect("poll");
            let mut sim = WorldSim {
                world: &mut peer.world,
                content: &self.content,
            };
            for _ in 0..4 {
                if peer.client.step(&mut sim).expect("step").is_none() {
                    break;
                }
            }
        }
    }

    /// Play `iters` frames, then stop closing ticks and drain until every client has stepped
    /// every closed tick and every queued command has been consumed.
    fn run(&mut self, iters: u32) -> u64 {
        for _ in 0..iters {
            self.iterate(true);
        }
        // Drain: no new input; keep closing until all queued commands are in the log.
        for _ in 0..400 {
            self.iterate(false);
            if self.peers.iter().all(|p| p.client.queued_commands() == 0)
                && commands_in_log(&self.host)
                    == self.peers.iter().map(|p| p.queued.len()).sum::<usize>()
            {
                break;
            }
        }
        let end = self.host.next_tick();
        self.stop_closing_at = Some(end);
        for _ in 0..400 {
            self.iterate(false);
            if self.peers.iter().all(|p| p.world.tick == end) {
                break;
            }
        }
        end
    }
}

fn commands_in_log(h: &LockstepHost) -> usize {
    h.log()
        .iter()
        .flat_map(|f| &f.players)
        .filter(|i| i.command.is_some())
        .count()
}

/// Reference: step a fresh world with the host's log, no network at all.
fn reference(net: &Net, end: u64) -> u128 {
    let mut w = new_world(&net.content);
    let mut sim = WorldSim {
        world: &mut w,
        content: &net.content,
    };
    for f in &net.host.log()[..end as usize] {
        sim.step(f);
    }
    sim.checksum()
}

fn check(net: &Net, end: u64) {
    assert!(end > 600, "match barely progressed: {end}");
    // A real match happened: several turns, and shots landed.
    let w = &net.peers[0].world;
    assert!(w.turn.turn_number >= 4, "turn {}", w.turn.turn_number);
    assert!(
        w.worms.iter().any(|(_, x)| x.health < Fx::from_int(100)),
        "nobody was hurt"
    );
    let want = reference(net, end);
    for (p, peer) in net.peers.iter().enumerate() {
        assert_eq!(peer.world.tick, end, "client {p} didn't catch up");
        assert_eq!(peer.world.checksum(), want, "client {p} diverged");
        assert_eq!(peer.client.desync(), None);
    }
    assert_eq!(net.host.first_desync(), None);
    // Commands: each player's, in order, exactly once.
    for (p, peer) in net.peers.iter().enumerate() {
        let logged: Vec<&Command> = net
            .host
            .log()
            .iter()
            .filter_map(|f| f.players[p].command.as_ref())
            .collect();
        assert_eq!(logged, peer.queued.iter().collect::<Vec<_>>(), "player {p}");
    }
    let frame_check: Vec<&TickInput> = net.host.log().iter().collect();
    for (t, f) in frame_check.iter().enumerate() {
        assert_eq!(f.tick, t as u64);
        assert_eq!(f.players.len(), PLAYERS);
    }
}

#[test]
fn clean_network_every_peer_agrees() {
    let mut net = Net::new(0, 1_000_000);
    let end = net.run(900);
    check(&net, end);
    assert_eq!(net.forced_closes, 0);
    assert!(
        net.peers.iter().any(|p| !p.queued.is_empty()),
        "script issued commands"
    );
    for p in &net.peers {
        assert_eq!(
            p.client.delay(),
            tt_net::delay::MIN_DELAY,
            "zero RTT → minimum delay"
        );
    }
}

#[test]
fn heavy_loss_and_deadline_closes_still_agree() {
    // 30% of datagrams in both directions lost, and the host closes a tick after 2 frames
    // without every input: late inputs get merged, but no peer may disagree and no command
    // may be lost.
    let mut net = Net::new(300, 2);
    // Longer than the others: under heavy loss, and with blasted moles sliding before a
    // turn settles (#487), and leaders dealt (#715), four turns take more frames.
    let end = net.run(1500);
    check(&net, end);
    assert!(net.forced_closes > 0, "deadline path exercised");
    let dropped: u64 = net
        .peers
        .iter_mut()
        .map(|p| p.client.transport_mut().dropped())
        .sum::<u64>()
        + net.host_ep.dropped();
    assert!(dropped > 500, "{dropped}");
}

#[test]
fn a_diverging_peer_is_reported_as_a_desync() {
    let mut net = Net::new(0, 1_000_000);
    for _ in 0..30 {
        net.iterate(true);
    }
    // Corrupt one client's world: it now disagrees with everyone at its next checksum.
    net.peers[1]
        .world
        .worms
        .iter_mut()
        .for_each(|(_, w)| w.health += Fx::ONE);
    let before = net.peers[1].world.tick;
    for _ in 0..30 {
        net.iterate(true);
    }
    let bad = net.host.first_desync().expect("desync detected");
    assert!(bad > before, "{bad} vs {before}");
    for p in &net.peers {
        assert_eq!(
            p.client.desync().map(|d| d.tick),
            Some(bad),
            "every peer told"
        );
    }
}
