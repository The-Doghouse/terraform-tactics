//! `tt-server --headless`: run an all-AI match through the lockstep authority (§12.2, §17).
//!
//! ```text
//! tt-server --headless [--seed S] [--teams 2-8] [--size small|medium|large|huge]
//!           [--scheme ID] [--map TYPE] [--ai-level 1-5] [--ticks N]
//!           [--clients one|each] [--loss PER_MILLE] [--latency MS] [--jitter MS]
//!           [--replay FILE] [--content DIR]
//!           [--desync-dir DIR] [--inject-desync CLIENT@TICK]
//! ```
//!
//! Every client joins through the session handshake (§12.5), simulates its own world over
//! the in-memory transport and must agree with the others; the exit status is non-zero if
//! they don't. On a desync every client's state is dumped under `--desync-dir` (default
//! `~/.terraform-tactics/desync`, §3.4); `--inject-desync` forces one to test that path.
//! `--replay` saves the authority's input log as a replay (`cargo xtask verify-replay FILE`
//! re-checks it). Accepting remote players needs the QUIC transport (#48).

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use tt_proto::{MapParams, MapSize, MapTypeId, TeamId, ThemeId};
use tt_replay::{PlayerInfo, ReplayHeader};
use tt_server::soak::{self, Clients, SoakConfig};

struct Args {
    headless: bool,
    listen: Option<std::net::SocketAddr>,
    relay: Option<std::net::SocketAddr>,
    api: Option<std::net::SocketAddr>,
    insecure_local: bool,
    via_relay: Option<std::net::SocketAddr>,
    seed: u64,
    teams: u8,
    size: MapSize,
    scheme: String,
    map: String,
    ai_level: u8,
    /// `--modifiers N`: N match modifiers rolled per seed (#532).
    modifiers: u8,
    ticks: u64,
    turns: Option<u32>,
    clients: Clients,
    loss: u32,
    latency: u64,
    jitter: u64,
    replay: Option<PathBuf>,
    content: Option<PathBuf>,
    desync_dir: Option<PathBuf>,
    inject_desync: Option<(usize, u64)>,
    balance: Option<u32>,
    out: Option<PathBuf>,
    map_set: bool,
}

fn parse() -> Result<Args> {
    let mut a = Args {
        headless: false,
        listen: None,
        relay: None,
        api: None,
        insecure_local: false,
        via_relay: None,
        seed: 1,
        teams: 2,
        size: MapSize::Small,
        scheme: "intermediate".into(),
        map: "classic_hills".into(),
        ai_level: 3,
        modifiers: 0,
        ticks: 60 * 60 * 10,
        turns: None,
        clients: Clients::PerPlayer,
        loss: 0,
        latency: 0,
        jitter: 0,
        replay: None,
        content: None,
        desync_dir: None,
        inject_desync: None,
        balance: None,
        out: None,
        map_set: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut val = |name: &str| it.next().with_context(|| format!("{arg} needs {name}"));
        match arg.as_str() {
            "--headless" => a.headless = true,
            "--listen" => a.listen = Some(val("ADDR:PORT")?.parse()?),
            "--relay" => a.relay = Some(val("ADDR:PORT")?.parse()?),
            "--api" => a.api = Some(val("ADDR:PORT")?.parse()?),
            "--insecure-local" => a.insecure_local = true,
            "--via-relay" => a.via_relay = Some(val("ADDR:PORT")?.parse()?),
            "--seed" => a.seed = val("S")?.parse()?,
            "--teams" => a.teams = val("N")?.parse()?,
            "--scheme" => a.scheme = val("ID")?,
            "--map" => {
                a.map = val("TYPE")?;
                a.map_set = true;
            }
            "--balance" => {
                a.balance = Some(val("GAMES")?.parse()?);
                a.headless = true;
            }
            "--out" => a.out = Some(val("DIR")?.into()),
            "--ai-level" => a.ai_level = val("1-5")?.parse()?,
            "--modifiers" => a.modifiers = val("0-3")?.parse::<u8>()?.min(3),
            "--ticks" => a.ticks = val("N")?.parse()?,
            "--turns" => a.turns = Some(val("N")?.parse()?),
            "--loss" => a.loss = val("PER_MILLE")?.parse()?,
            "--latency" => a.latency = val("MS")?.parse()?,
            "--jitter" => a.jitter = val("MS")?.parse()?,
            "--replay" => a.replay = Some(val("FILE")?.into()),
            "--content" => a.content = Some(val("DIR")?.into()),
            "--desync-dir" => a.desync_dir = Some(val("DIR")?.into()),
            "--inject-desync" => {
                let v = val("CLIENT@TICK")?;
                let (c, t) = v.split_once('@').context("--inject-desync CLIENT@TICK")?;
                a.inject_desync = Some((c.parse()?, t.parse()?));
            }
            "--clients" => {
                a.clients = match val("one|each")?.as_str() {
                    "one" => Clients::One,
                    "each" => Clients::PerPlayer,
                    other => bail!("--clients one|each, not {other}"),
                }
            }
            "--size" => {
                a.size = match val("SIZE")?.as_str() {
                    "small" => MapSize::Small,
                    "medium" => MapSize::Medium,
                    "large" => MapSize::Large,
                    "huge" => MapSize::Huge,
                    other => bail!("--size small|medium|large|huge, not {other}"),
                }
            }
            "-h" | "--help" => {
                println!("tt-server --listen ADDR:PORT [--seed S] [--teams 2-8] [--size …] [--scheme ID] [--map TYPE]");
                println!("tt-server --via-relay ADDR:PORT [same options as --listen]");
                println!("tt-server --relay ADDR:PORT");
                println!("tt-server --api ADDR:PORT [--insecure-local] [--content DIR]   (alone, or with --listen/--via-relay)");
                println!("tt-server --headless [--seed S] [--teams 2-8] [--size small|medium|large|huge]");
                println!(
                    "          [--scheme ID] [--map TYPE] [--ai-level 1-5] [--ticks N] [--turns N]"
                );
                println!("          [--clients one|each] [--loss PER_MILLE] [--latency MS] [--jitter MS]");
                println!("          [--replay FILE] [--content DIR]");
                println!("          [--desync-dir DIR] [--inject-desync CLIENT@TICK]");
                println!("tt-server --balance GAMES [--seed S] [--teams N] [--scheme ID] [--map TYPE] [--ai-level 1-5] [--out DIR]");
                println!("          AI self-play balance report (#525): report.md and weapons.csv in DIR");
                std::process::exit(0);
            }
            other => bail!("unknown argument {other} (try --help)"),
        }
    }
    Ok(a)
}

/// The content directory: `--content DIR`, else `./content`, else the repo's.
fn content_dir(dir: Option<&Path>) -> Result<PathBuf> {
    let candidates: Vec<PathBuf> = match dir {
        Some(d) => vec![d.to_path_buf()],
        None => vec![
            PathBuf::from("content"),
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content"),
        ],
    };
    candidates
        .into_iter()
        .find(|d| d.join("weapons").is_dir())
        .context("could not find content/ (try --content DIR)")
}

fn load_content(dir: Option<&Path>) -> Result<tt_sim::Content> {
    let d = content_dir(dir)?;
    Ok(tt_content::load::load_dir(&d)
        .map_err(|e| anyhow::anyhow!("{}: {e}", d.display()))?
        .0)
}

fn main() -> Result<()> {
    let a = parse()?;
    if let Some(bind) = a.relay {
        // A relay for hosts behind NAT (§12.3): it forwards packets and runs no match.
        let relay = tt_net::Relay::spawn(bind)?;
        println!("relaying on {}", relay.local_addr());
        println!(
            "hosts use:  tt-server --via-relay {0}  or  terraform-tactics --host-via-relay {0}",
            relay.local_addr()
        );
        relay.wait();
        return Ok(());
    }
    // Shared with a dedicated host below, which flags live matches (§13.3: 409 mid-match).
    let mut api_store: Option<tt_server::api::content::Store> = None;
    if let Some(addr) = a.api {
        // The HTTP service (§13): alone it blocks; beside a host it runs in the background.
        let dir = content_dir(a.content.as_deref())?;
        let loaded = tt_server::api::content::ContentStore::load(&dir)
            .map_err(|e| anyhow::anyhow!("{}: {e}", dir.display()))?;
        let store = std::sync::Arc::new(std::sync::RwLock::new(loaded));
        api_store = Some(store.clone());
        let token = tt_server::api::generate_token()?;
        let cfg = tt_server::api::ApiConfig {
            token: token.clone(),
            insecure_local: a.insecure_local,
            store,
            replays: std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".terraform-tactics/replays")),
            // Lobbies' QUIC hosts listen where the API does.
            lobby_bind: addr.ip(),
        };
        println!("api on http://{addr}  (docs: /docs)  token: {token}");
        if a.insecure_local {
            println!("api: --insecure-local: loopback clients need no token");
        }
        let run = move || -> Result<()> {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            rt.block_on(tt_server::api::serve(addr, cfg))?;
            Ok(())
        };
        if !a.headless && a.listen.is_none() && a.via_relay.is_none() {
            return run();
        }
        std::thread::Builder::new()
            .name("tt-api".into())
            .spawn(move || {
                if let Err(e) = run() {
                    eprintln!("api: {e}");
                }
            })?;
    }
    if !a.headless && a.listen.is_none() && a.via_relay.is_none() {
        bail!("pick --listen ADDR:PORT or --via-relay ADDR:PORT (a dedicated host), --relay ADDR:PORT, --api ADDR:PORT, or --headless (an AI soak)");
    }
    let base = load_content(a.content.as_deref())?;
    let content = base
        .clone()
        .for_preset(&a.scheme)
        .map_err(|e| anyhow::anyhow!("scheme {:?}: {e}", a.scheme))?;
    let teams = a.teams.clamp(2, 8);
    let make_header = |seed: u64| {
        let mut header = ReplayHeader::new(
            &content,
            seed,
            (0..teams)
                .map(|t| PlayerInfo {
                    name: format!("AI {}", t + 1),
                    team: TeamId(t),
                })
                .collect(),
        );
        header.map_params = Some(content.resolve_map(MapParams {
            map_type: MapTypeId(a.map.clone()),
            theme: ThemeId("grassland".into()),
            size: a.size,
            seed,
            water_level: tt_proto::Fx::from_ratio(1, 10),
            cavern: false,
            object_density: tt_proto::Fx::ZERO,
            bridges: 0,
            custom: Default::default(),
        }));
        header
    };
    if let Some(games) = a.balance {
        return balance(&a, &base, &content, games);
    }
    let header = make_header(a.seed);
    if let Some(relay) = a.via_relay {
        return listen(Listen::Relay(relay), &base, &header, api_store.as_ref());
    }
    if let Some(bind) = a.listen {
        return listen(Listen::Direct(bind), &base, &header, api_store.as_ref());
    }
    let Some(target) = a.turns else {
        soak_match(&a, &content, &header, a.replay.clone())?;
        return Ok(());
    };
    // §17 soak: back-to-back matches on successive seeds until `target` turns have been
    // played. Any hang, disagreement or saturation fails the run.
    let (mut turns, mut matches) = (0u64, 0u64);
    let t0 = std::time::Instant::now();
    while turns < target as u64 {
        let seed = a.seed.wrapping_add(matches);
        let replay = a
            .replay
            .as_ref()
            .map(|p| p.with_extension(format!("seed{seed}.ttrp")));
        let r = soak_match(&a, &content, &make_header(seed), replay)?;
        turns += r.turns as u64;
        matches += 1;
    }
    println!(
        "soak: {turns} turns over {matches} matches, no hang, desync or saturation, in {:.1}s",
        t0.elapsed().as_secs_f64()
    );
    Ok(())
}

/// One headless AI match through the full netcode (§17). Prints a summary line, saves the
/// replay to `replay` if given, and fails on a hang, a disagreement or an `Fx` saturation.
fn soak_match(
    a: &Args,
    content: &tt_sim::Content,
    header: &ReplayHeader,
    replay: Option<PathBuf>,
) -> Result<soak::SoakReport> {
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    let cfg = SoakConfig {
        ai_level: a.ai_level,
        clients: a.clients,
        max_ticks: a.ticks,
        loss_per_mille: a.loss,
        latency_ms: a.latency,
        jitter_ms: a.jitter,
        inject_desync: a.inject_desync,
        desync_dir: Some(
            a.desync_dir
                .clone()
                .unwrap_or_else(|| home.join(".terraform-tactics/desync")),
        ),
        ..SoakConfig::new(header.clone())
    };
    let t0 = std::time::Instant::now();
    let r = soak::run(&cfg, content)?;
    let dt = t0.elapsed().as_secs_f64();
    println!(
        "seed={} ticks={} ({:.0} s of play) turns={} over={} hung={} phase={:?} agree={} saturations={} checksum={:032x} forced_closes={} in {dt:.2}s ({:.0}x real time)",
        header.seed,
        r.ticks,
        r.ticks as f64 / 60.0,
        r.turns,
        r.over,
        r.hung,
        r.phase,
        r.agree,
        r.saturations,
        r.checksum,
        r.stats.forced_closes,
        r.ticks as f64 / 60.0 / dt.max(1e-9),
    );
    if let Some(path) = &replay {
        let bytes = r.replay(header)?;
        std::fs::write(path, bytes).with_context(|| path.display().to_string())?;
        println!("replay: {}", path.display());
    }
    if let Some(dir) = &r.dump {
        println!("desync dump: {}", dir.display());
    }
    if r.hung {
        bail!(
            "the match hung at tick {} (nothing stepped for a long while)",
            r.ticks
        );
    }
    if !r.agree {
        match &r.desync {
            Some(d) => bail!("clients disagreed: desync at tick {}", d.tick),
            None => bail!("clients disagreed: desync"),
        }
    }
    if r.saturations > 0 {
        bail!(
            "{} fixed-point saturations (§3.1: must be 0)",
            r.saturations
        );
    }
    Ok(r)
}

/// Where a dedicated host takes players.
enum Listen {
    /// On this address.
    Direct(std::net::SocketAddr),
    /// Through the relay at this address (#50).
    Relay(std::net::SocketAddr),
}

/// A dedicated host (§12.2): one remote player per team joins over QUIC with the printed
/// lobby code, then the authority runs the match until every peer reports the end.
fn listen(
    how: Listen,
    base: &tt_sim::Content,
    header: &ReplayHeader,
    api: Option<&tt_server::api::content::Store>,
) -> Result<()> {
    // Content is frozen from the content handshake until the match is over (§13.3).
    let mut live = false;
    let mut set_live = |now: bool| {
        if now != live {
            if let Some(s) = api.and_then(|s| s.read().ok()) {
                if now {
                    s.begin_match()
                } else {
                    s.end_match()
                }
            }
            live = now;
        }
    };
    use tt_net::{Manifest, PeerId, PeerIds, Phase, QuicEndpoint, Transport, WtEndpoint};
    use tt_proto::PlayerId;
    use tt_server::{AuthorityConfig, Session, SessionConfig};
    // QUIC and WebTransport (browsers, #378) share one id sequence: slots fill in arrival
    // order whichever way players come. Browsers can't use the UDP relay.
    let ids = PeerIds::starting_at(1);
    let (ep, web) = match how {
        Listen::Direct(bind) => {
            let port = if bind.port() == 0 {
                0
            } else {
                bind.port().wrapping_add(1)
            };
            let web =
                WtEndpoint::host_shared(std::net::SocketAddr::new(bind.ip(), port), ids.clone())
                    .map_err(|e| eprintln!("no browser endpoint: {e}"))
                    .ok();
            (QuicEndpoint::host_shared(bind, ids)?, web)
        }
        Listen::Relay(relay) => (QuicEndpoint::host_via_relay(relay, 1)?, None),
    };
    let code = ep.lobby_code().context("lobby code")?;
    let teams = header.players.len();
    if code.relayed {
        println!("hosting through the relay at {}", code.addr);
    } else {
        println!("listening on {}", ep.local_addr());
    }
    println!("players join with:  terraform-tactics --join {code}");
    if let Some(w) = web.as_ref().and_then(|w| w.lobby_code()) {
        println!("browsers join with: {w}");
    }
    let ep: Box<dyn Transport + Send> = match web {
        Some(web) => Box::new(tt_net::Mux { a: ep, b: web }),
        None => Box::new(ep),
    };
    let peers = (0..teams)
        .map(|t| (PeerId(t as u16 + 1), vec![PlayerId(t as u8)]))
        .collect();
    let mut session = Session::new(
        ep,
        SessionConfig {
            authority: AuthorityConfig::new(teams, peers),
            manifest: Manifest::of(base),
            setup: tt_net::session::encode_setup(header),
            checksum_interval: tt_sim::CHECKSUM_INTERVAL,
            expected_checksum: None,
            countdown_ms: 3000,
        },
    );
    let t0 = std::time::Instant::now();
    let mut last = Phase::Lobby;
    loop {
        session.poll(t0.elapsed().as_millis() as u64);
        let phase = session.phase();
        if phase != last {
            println!("{phase:?}");
            last = phase;
            set_live(!matches!(phase, Phase::Lobby | Phase::PostMatch));
        }
        if phase == Phase::PostMatch {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
}

/// The balance report (#525): `games` AI-vs-AI matches on successive seeds, in parallel,
/// each on the scheme's map (or `--map`) in a theme picked by the seed, replayed for its
/// events. Writes `report.md` and `weapons.csv` to `--out` (default `target/balance`).
fn balance(a: &Args, base: &tt_sim::Content, content: &tt_sim::Content, games: u32) -> Result<()> {
    use tt_server::balance::{observe, Report, Targets};
    let scheme_map = content
        .scheme
        .as_ref()
        .map(|s| s.def.map.clone())
        .unwrap_or_default();
    let map_type = if a.map_set {
        a.map.clone()
    } else if scheme_map.map_type.is_empty() {
        "wildlands".into()
    } else {
        scheme_map.map_type.clone()
    };
    let themes: Vec<String> = content.themes.keys().cloned().collect();
    let density =
        tt_content::fixed::decimal_to_fx(scheme_map.object_density).unwrap_or(tt_proto::Fx::ZERO);
    let teams = a.teams.clamp(2, 8);
    let header_for = |seed: u64, content: &tt_sim::Content| {
        let mut header = ReplayHeader::new(
            content,
            seed,
            (0..teams)
                .map(|t| PlayerInfo {
                    name: format!("AI {}", t + 1),
                    team: TeamId(t),
                })
                .collect(),
        );
        let theme = themes
            .get((seed % themes.len().max(1) as u64) as usize)
            .cloned()
            .unwrap_or_else(|| "grassland".into());
        header.map_params = Some(content.resolve_map(MapParams {
            map_type: MapTypeId(map_type.clone()),
            theme: ThemeId(theme),
            size: a.size,
            seed,
            water_level: tt_proto::Fx::from_ratio(1, 10),
            cavern: false,
            object_density: density,
            bridges: 0,
            custom: Default::default(),
        }));
        header
    };
    let targets_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../balance/targets.ron");
    let targets: Targets = match std::fs::read_to_string(&targets_path) {
        Ok(t) => ron::from_str(&t).with_context(|| targets_path.display().to_string())?,
        Err(_) => Targets::default(),
    };
    let t0 = std::time::Instant::now();
    let next = std::sync::atomic::AtomicU32::new(0);
    let done = std::sync::Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(games as usize)
        .max(1);
    std::thread::scope(|sc| {
        for _ in 0..workers {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= games {
                    break;
                }
                let seed = a.seed.wrapping_add(i as u64);
                // Modifiers rolled for this seed (#532), as Quick Match would.
                let rolled;
                let content = if a.modifiers > 0 {
                    let ids = base.roll_modifiers(seed, a.modifiers as usize);
                    match base.for_preset_with(&a.scheme, &ids) {
                        Ok(c) => {
                            eprintln!("balance: seed {seed}: modifiers {ids:?}");
                            rolled = c;
                            &rolled
                        }
                        Err(e) => {
                            eprintln!("balance: seed {seed}: modifiers {ids:?}: {e}");
                            return;
                        }
                    }
                } else {
                    content
                };
                let header = header_for(seed, content);
                let cfg = SoakConfig {
                    ai_level: a.ai_level,
                    clients: Clients::One,
                    max_ticks: a.ticks,
                    ..SoakConfig::new(header.clone())
                };
                match soak::run(&cfg, content) {
                    Ok(r) => {
                        let m = observe(&header, &r.log, content);
                        eprintln!(
                            "balance: seed {seed}: {} turns, winner {:?}",
                            m.turns, m.winner
                        );
                        if let Ok(mut d) = done.lock() {
                            d.push(m);
                        }
                    }
                    Err(e) => eprintln!("balance: seed {seed}: {e}"),
                }
            });
        }
    });
    let mut matches = done.into_inner().unwrap_or_default();
    matches.sort_by_key(|m| m.seed);
    let mut report = Report::default();
    for m in matches {
        report.push(m);
    }
    let out = a
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from("target/balance"));
    std::fs::create_dir_all(&out)?;
    let title = format!(
        "{} on {map_type}, AI tier {}, {teams} teams",
        a.scheme, a.ai_level
    );
    std::fs::write(out.join("report.md"), report.markdown(&title, &targets))?;
    std::fs::write(out.join("weapons.csv"), report.csv())?;
    let s = report.summary();
    println!(
        "balance: {} matches in {:.0}s: {:.1} effective weapons, infinite {:.0}%, top {} {:.0}%, battlefield kills {:.0}%, events {:.0}%, vehicles {:.0}%, first team {:.0}%, median {} turns",
        s.matches,
        t0.elapsed().as_secs_f64(),
        s.effective_weapons,
        s.infinite_share * 100.0,
        s.top.0,
        s.top.1 * 100.0,
        s.hazard_kill_share * 100.0,
        s.event_share * 100.0,
        s.vehicle_share * 100.0,
        s.first_player_wins * 100.0,
        s.median_turns
    );
    for w in report.warnings(&targets) {
        println!("  warning: {w}");
    }
    println!("balance: wrote {}", out.join("report.md").display());
    Ok(())
}
