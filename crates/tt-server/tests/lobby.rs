//! #281: a lobby's match runs on the server, with the house client playing AI slots.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tt_server::lobby::{Lobby, LobbyConfig, Slot};

fn base() -> Arc<tt_sim::Content> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    Arc::new(tt_content::load::load_dir(&root).expect("content").0)
}

fn cfg(slots: Vec<Slot>) -> LobbyConfig {
    LobbyConfig {
        name: "test".into(),
        scheme: "intermediate".into(),
        map_type: "classic_hills".into(),
        theme: "grassland".into(),
        size: "small".into(),
        seed: 3,
        slots,
        fast: true,
    }
}

#[test]
fn an_all_ai_lobby_plays_and_streams_events() {
    let mut lobby = Lobby::open(
        "l1".into(),
        cfg(vec![Slot::Ai { level: 2 }, Slot::Ai { level: 2 }]),
        "127.0.0.1:0".parse().unwrap(),
    )
    .expect("open");
    assert!(lobby.code.contains('#'), "a lobby code: {}", lobby.code);
    let live = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let l2 = live.clone();
    let feed = lobby
        .start(base(), move |v| {
            l2.store(v, std::sync::atomic::Ordering::SeqCst)
        })
        .expect("start");
    let mut rx = feed.events.subscribe();
    let t0 = Instant::now();
    let mut events = 0;
    while t0.elapsed() < Duration::from_secs(60) {
        while let Ok(e) = rx.try_recv() {
            assert!(e.contains("\"tick\""), "{e}");
            events += 1;
        }
        let s = feed.status();
        assert_ne!(s.state, "failed", "{s:?}");
        if s.tick > 1200 && events > 10 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let s = feed.status();
    assert!(s.tick > 1200, "it plays: {s:?}");
    assert_eq!(s.teams.len(), 2);
    assert!(events > 10, "events stream: {events}");
    assert!(
        live.load(std::sync::atomic::Ordering::SeqCst),
        "content frozen while it runs"
    );
    feed.stop();
}

#[test]
fn humans_must_connect_before_the_start() {
    let mut lobby = Lobby::open(
        "l2".into(),
        cfg(vec![Slot::Human, Slot::Ai { level: 1 }]),
        "127.0.0.1:0".parse().unwrap(),
    )
    .expect("open");
    let err = lobby.start(base(), |_| {}).err().expect("refused");
    assert!(err.contains("0 of 1"), "{err}");
    let bad = cfg(vec![Slot::Ai { level: 9 }, Slot::Ai { level: 1 }]);
    assert!(bad.check(&base()).is_err());
}

#[test]
fn a_human_joins_over_quic_with_the_lobby_code() {
    use tt_net::session::{decode_setup, SessionClient, SessionEvent};
    use tt_net::{LobbyCode, Manifest, PeerId, QuicEndpoint, WorldSim};
    let base = base();
    let mut c = cfg(vec![Slot::Human, Slot::Ai { level: 2 }]);
    c.fast = false;
    let mut lobby = Lobby::open("l3".into(), c, "127.0.0.1:0".parse().unwrap()).expect("open");
    let code: LobbyCode = lobby.code.parse().expect("code");
    // The human: a remote client, playing its slot with an AI here for convenience.
    let b2 = base.clone();
    let human = std::thread::spawn(move || {
        let ep = QuicEndpoint::connect(&code, Duration::from_secs(5)).expect("connect");
        let mut c = SessionClient::new(ep, PeerId(0), String::from("human"), Manifest::of(&b2));
        let t0 = Instant::now();
        let mut world = None;
        let (mut client, mut world) = loop {
            assert!(t0.elapsed() < Duration::from_secs(30), "no start");
            let mut started = false;
            while let Some(e) = c.poll().expect("poll") {
                match e {
                    SessionEvent::Setup(a) => {
                        let h: tt_replay::ReplayHeader = decode_setup(&a.setup).expect("setup");
                        let mc = tt_replay::match_content(&h, &b2).expect("content");
                        let w = tt_replay::try_initial_world(&h, &mc).expect("world");
                        c.map_ready(w.checksum()).expect("ready");
                        world = Some((w, mc));
                    }
                    SessionEvent::Start => {
                        started = true;
                        break;
                    }
                    SessionEvent::Countdown { .. } => {}
                    SessionEvent::Rejected(r) => panic!("rejected {r:?}"),
                }
            }
            if started {
                break (
                    c.into_lockstep(|_| {}).ok().expect("lockstep"),
                    world.take().expect("world"),
                );
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        let (ref mut w, ref mc) = world;
        let slots = client.slots().to_vec();
        assert_eq!(slots, [tt_proto::PlayerId(0)], "the human slot");
        let mut ai = tt_ai::AiPlayer::new(tt_ai::Profile::for_difficulty(2), 7);
        let t1 = Instant::now();
        while w.tick < 300 && t1.elapsed() < Duration::from_secs(30) {
            client.poll(t1.elapsed().as_millis() as u64).expect("poll");
            while client.ready() && w.tick < 300 {
                let input = ai.input(w, mc, slots[0], 2);
                client.set_held(slots[0], input.buttons);
                if let Some(cmd) = input.command {
                    client.queue_command(slots[0], cmd);
                }
                client
                    .step(&mut WorldSim {
                        world: w,
                        content: mc,
                    })
                    .expect("step");
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        w.tick
    });
    // Wait for it to connect, then start.
    let t0 = Instant::now();
    while lobby.connected() < 1 && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let feed = lobby
        .start(base, |_| {})
        .expect("start with the human connected");
    let ticks = human.join().expect("human thread");
    assert!(ticks >= 300, "the human's client played: {ticks}");
    let t1 = Instant::now();
    while feed.status().tick < 250 && t1.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(feed.status().tick >= 250, "{:?}", feed.status());
    feed.stop();
}

#[test]
fn server_chat_reaches_the_event_stream_cleaned_and_rate_limited() {
    // #288: chat is relayed by the host (never the sim), trimmed of control characters,
    // cut to 200 characters, one line per peer per 500 ms.
    let mut lobby = Lobby::open(
        "l4".into(),
        cfg(vec![Slot::Ai { level: 1 }, Slot::Ai { level: 1 }]),
        "127.0.0.1:0".parse().unwrap(),
    )
    .expect("open");
    let feed = lobby.start(base(), |_| {}).expect("start");
    let mut rx = feed.events.subscribe();
    let t0 = Instant::now();
    while feed.status().state != "playing" && t0.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(10));
    }
    feed.say(&format!("hello\u{7} {}", "x".repeat(300)));
    feed.say("too soon");
    let mut chats = Vec::new();
    let t1 = Instant::now();
    while t1.elapsed() < Duration::from_secs(3) {
        while let Ok(e) = rx.try_recv() {
            if e.contains("\"chat\"") {
                chats.push(e);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(chats.len(), 1, "rate limited: {chats:?}");
    let v: serde_json::Value = serde_json::from_str(&chats[0]).expect("json");
    let text = v["chat"]["text"].as_str().expect("text");
    assert!(text.starts_with("[server] hello x"), "{text}");
    assert!(!text.contains('\u{7}'));
    assert_eq!(text.chars().count(), 200);
    feed.stop();
}
