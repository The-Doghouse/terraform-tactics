//! Replay container read/write and the determinism verification harness (CLAUDE.md §3.4, §15).
//!
//! # Format (`.ttrp`)
//! ```text
//! b"TTRP"  u16-LE format version          -- uncompressed, sniffable
//! zstd stream of frames:
//!   varint(len) postcard(Frame)            -- repeated
//!   Frame::Header   once, first
//!   Frame::Input    one per tick, in tick order
//!   Frame::Checksum interleaved: checksum of the world after `tick` ticks
//!   Frame::End      once, last
//! ```
//! Frames make the file an append-only log: a match can be recorded live, and a crash leaves
//! a readable prefix. The reader treats input as untrusted (size caps, order validation) and
//! never panics on malformed data.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use tt_proto::{MapParams, PlayerId, TeamId, TickInput, PROTOCOL_VERSION, SIM_VERSION};
use tt_sim::turn::TeamSetup;
use tt_sim::{Content, World};

/// File magic.
pub const MAGIC: &[u8; 4] = b"TTRP";
/// Container format version.
pub const FORMAT_VERSION: u16 = 2;
/// Largest accepted frame (a `TickInput` is tens of bytes; headers are small).
pub const MAX_FRAME_BYTES: usize = 1 << 20;

/// A participant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerInfo {
    /// Display name.
    pub name: String,
    /// Team controlled.
    pub team: TeamId,
}

/// Everything needed to reconstruct the initial world.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayHeader {
    /// `SIM_VERSION` that recorded this replay.
    pub sim_version: u32,
    /// `PROTOCOL_VERSION` of the serialized types.
    pub protocol_version: u32,
    /// Content hash (must match the verifying content exactly).
    pub content_hash: u128,
    /// Hash of the resolved scheme / weapon table.
    pub scheme_hash: u128,
    /// Map parameters, once maps are part of match setup.
    pub map_params: Option<MapParams>,
    /// Match seed.
    pub seed: u64,
    /// Players, indexed by `PlayerId`.
    pub players: Vec<PlayerInfo>,
    /// `Rules::debug_input` (debug carve demo replays).
    pub debug_input: bool,
}

impl ReplayHeader {
    /// A header for the current build.
    pub fn new(content: &Content, seed: u64, players: Vec<PlayerInfo>) -> Self {
        ReplayHeader {
            sim_version: SIM_VERSION,
            protocol_version: PROTOCOL_VERSION,
            content_hash: content.hash,
            scheme_hash: 0,
            map_params: None,
            seed,
            players,
            debug_input: false,
        }
    }
}

/// One container frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Frame {
    /// First frame.
    Header(ReplayHeader),
    /// The input for `input.tick`.
    Input(TickInput),
    /// `World::checksum()` after `tick` ticks have been simulated.
    Checksum {
        /// World tick (ticks simulated) at which the checksum was taken.
        tick: u64,
        /// The checksum.
        value: u128,
    },
    /// Last frame.
    End {
        /// Total ticks simulated.
        final_tick: u64,
        /// Checksum at `final_tick`.
        final_checksum: u128,
    },
}

/// A fully loaded replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replay {
    /// Setup.
    pub header: ReplayHeader,
    /// Inputs, one per tick, in order starting at tick 0.
    pub inputs: Vec<TickInput>,
    /// `(tick, checksum)` in ascending tick order.
    pub checksums: Vec<(u64, u128)>,
    /// Final tick and checksum.
    pub final_tick: u64,
    /// Checksum at `final_tick`.
    pub final_checksum: u128,
}

/// Replay errors.
#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    /// I/O failure.
    #[error("i/o: {0}")]
    Io(#[from] io::Error),
    /// Not a `.ttrp` file.
    #[error("not a replay file (bad magic)")]
    BadMagic,
    /// Container version we can't read.
    #[error("unsupported replay format version {0} (this build reads {FORMAT_VERSION})")]
    UnsupportedFormat(u16),
    /// Frame could not be decoded.
    #[error("corrupt frame #{index}: {reason}")]
    Corrupt {
        /// Frame index.
        index: usize,
        /// What was wrong.
        reason: String,
    },
    /// Frames out of order / missing header or end.
    #[error("malformed replay: {0}")]
    Malformed(String),
}

// ----------------------------------------------------------------------------- writing

/// Streaming replay writer. Call [`ReplayWriter::finish`] to write the `End` frame.
pub struct ReplayWriter<W: Write> {
    enc: zstd::stream::write::Encoder<'static, W>,
    buf: Vec<u8>,
    next_tick: u64,
}

impl<W: Write> ReplayWriter<W> {
    /// Start a replay: writes magic, version, and the header frame.
    pub fn new(mut out: W, header: &ReplayHeader) -> Result<Self, ReplayError> {
        out.write_all(MAGIC)?;
        out.write_all(&FORMAT_VERSION.to_le_bytes())?;
        let mut enc = zstd::stream::write::Encoder::new(out, 9)?;
        // Frame checksum: bit-rot is reported as corruption at decompression time.
        enc.include_checksum(true)?;
        let mut w = ReplayWriter {
            enc,
            buf: Vec::with_capacity(256),
            next_tick: 0,
        };
        w.frame(&Frame::Header(header.clone()))?;
        Ok(w)
    }

    fn frame(&mut self, f: &Frame) -> Result<(), ReplayError> {
        self.buf.clear();
        let bytes = postcard::to_extend(f, core::mem::take(&mut self.buf))
            .map_err(|e| ReplayError::Malformed(format!("encode: {e}")))?;
        let mut len = [0u8; 10];
        let n = write_varint(bytes.len() as u64, &mut len);
        self.enc.write_all(&len[..n])?;
        self.enc.write_all(&bytes)?;
        self.buf = bytes;
        Ok(())
    }

    /// Record the input for the next tick. Inputs must be contiguous from tick 0.
    pub fn input(&mut self, input: &TickInput) -> Result<(), ReplayError> {
        if input.tick != self.next_tick {
            return Err(ReplayError::Malformed(format!(
                "input for tick {} recorded, expected {}",
                input.tick, self.next_tick
            )));
        }
        self.next_tick += 1;
        self.frame(&Frame::Input(input.clone()))
    }

    /// Record a checksum taken after `tick` ticks.
    pub fn checksum(&mut self, tick: u64, value: u128) -> Result<(), ReplayError> {
        self.frame(&Frame::Checksum { tick, value })
    }

    /// Write the `End` frame and flush the compressor. Returns the inner writer.
    pub fn finish(mut self, final_tick: u64, final_checksum: u128) -> Result<W, ReplayError> {
        self.frame(&Frame::End {
            final_tick,
            final_checksum,
        })?;
        Ok(self.enc.finish()?)
    }
}

fn write_varint(mut v: u64, out: &mut [u8; 10]) -> usize {
    let mut i = 0;
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out[i] = b;
            return i + 1;
        }
        out[i] = b | 0x80;
        i += 1;
    }
}

/// Reads a varint; `Ok(None)` on clean EOF before the first byte.
fn read_varint(r: &mut impl Read) -> Result<Option<u64>, io::Error> {
    let mut v: u64 = 0;
    for i in 0..10 {
        let mut b = [0u8; 1];
        if r.read(&mut b)? == 0 {
            return if i == 0 {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated length",
                ))
            };
        }
        v |= ((b[0] & 0x7f) as u64) << (7 * i);
        if b[0] & 0x80 == 0 {
            return Ok(Some(v));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "varint too long",
    ))
}

// ----------------------------------------------------------------------------- reading

/// Read and validate a whole replay.
pub fn read(mut input: impl Read) -> Result<Replay, ReplayError> {
    let mut head = [0u8; 6];
    input
        .read_exact(&mut head)
        .map_err(|_| ReplayError::BadMagic)?;
    if &head[..4] != MAGIC {
        return Err(ReplayError::BadMagic);
    }
    let version = u16::from_le_bytes([head[4], head[5]]);
    if version != FORMAT_VERSION {
        return Err(ReplayError::UnsupportedFormat(version));
    }
    let mut dec = io::BufReader::new(zstd::stream::read::Decoder::new(input)?);

    let mut header = None;
    let mut inputs = Vec::new();
    let mut checksums: Vec<(u64, u128)> = Vec::new();
    let mut end = None;
    let mut buf = Vec::new();
    let mut index = 0usize;
    while let Some(len) = read_varint(&mut dec)? {
        let len = len as usize;
        if len > MAX_FRAME_BYTES {
            return Err(ReplayError::Corrupt {
                index,
                reason: format!("frame of {len} bytes"),
            });
        }
        buf.resize(len, 0);
        dec.read_exact(&mut buf)?;
        let frame: Frame = postcard::from_bytes(&buf).map_err(|e| ReplayError::Corrupt {
            index,
            reason: e.to_string(),
        })?;
        if end.is_some() {
            return Err(ReplayError::Malformed("frames after End".into()));
        }
        match (frame, &header) {
            (Frame::Header(h), None) => header = Some(h),
            (Frame::Header(_), Some(_)) => {
                return Err(ReplayError::Malformed("second Header".into()))
            }
            (_, None) => return Err(ReplayError::Malformed("first frame is not Header".into())),
            (Frame::Input(t), Some(_)) => {
                if t.tick != inputs.len() as u64 {
                    return Err(ReplayError::Malformed(format!(
                        "input for tick {} at position {}",
                        t.tick,
                        inputs.len()
                    )));
                }
                inputs.push(t);
            }
            (Frame::Checksum { tick, value }, Some(_)) => {
                if checksums.last().is_some_and(|(t, _)| *t >= tick) {
                    return Err(ReplayError::Malformed(format!(
                        "checksum ticks not ascending at {tick}"
                    )));
                }
                checksums.push((tick, value));
            }
            (
                Frame::End {
                    final_tick,
                    final_checksum,
                },
                Some(_),
            ) => end = Some((final_tick, final_checksum)),
        }
        index += 1;
    }
    let header = header.ok_or_else(|| ReplayError::Malformed("empty replay".into()))?;
    let (final_tick, final_checksum) =
        end.ok_or_else(|| ReplayError::Malformed("missing End frame (truncated?)".into()))?;
    if final_tick > inputs.len() as u64 {
        return Err(ReplayError::Malformed(format!(
            "final tick {final_tick} beyond {} recorded inputs",
            inputs.len()
        )));
    }
    Ok(Replay {
        header,
        inputs,
        checksums,
        final_tick,
        final_checksum,
    })
}

// ----------------------------------------------------------------------------- verification

/// One checksum disagreement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mismatch {
    /// World tick.
    pub tick: u64,
    /// Recorded value.
    pub expected: u128,
    /// Re-simulated value.
    pub actual: u128,
}

/// Result of re-simulating a replay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    /// `true` if every checksum (including the final one) matched.
    pub ok: bool,
    /// Ticks re-simulated.
    pub ticks: u64,
    /// Checksums compared (including the final one).
    pub compared: usize,
    /// Disagreements, earliest first (capped at 16).
    pub mismatches: Vec<Mismatch>,
    /// Sim diagnostics after the run (must be zero).
    pub saturations: u64,
}

/// Why a replay can't be verified at all (distinct from a checksum mismatch).
#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
    /// Recorded by a different `SIM_VERSION`.
    #[error("replay is SIM_VERSION {replay}, this build is {build}: re-bless it")]
    SimVersion {
        /// Replay's.
        replay: u32,
        /// This build's.
        build: u32,
    },
    /// Content differs.
    #[error("content hash mismatch: replay {replay:#x}, loaded {loaded:#x}")]
    Content {
        /// Replay's.
        replay: u128,
        /// Loaded.
        loaded: u128,
    },
}

/// Build the initial world for a replay. Single place to extend as match setup grows
/// (teams, worm placement). With `map_params`, the map is regenerated deterministically;
/// without, the world gets a minimal empty terrain.
///
/// Falls back to the empty world if map generation fails, so verification reports a
/// checksum mismatch rather than aborting.
pub fn initial_world(header: &ReplayHeader, content: &Content) -> World {
    let mut world = match &header.map_params {
        Some(map) => {
            let teams = header.players.len().max(1) as u32;
            match World::generate(header.seed, content, map, &tt_mapgen_requirements(teams)) {
                Ok((mut w, spawns)) => {
                    // One team of WORMS_PER_TEAM per player (hot-seat/multi-team players
                    // arrive with lobby config, #26/#49).
                    let setup: Vec<TeamSetup> = (0..header.players.len())
                        .map(|p| TeamSetup {
                            player: PlayerId(p as u8),
                            worms: WORMS_PER_TEAM as u8,
                        })
                        .collect();
                    if setup.len() >= 2 {
                        // Failure leaves an idle world; verification then reports mismatches.
                        let _ = w.setup_match(&setup, &spawns, tt_proto::Fx::from_int(100));
                    }
                    w
                }
                Err(_) => World::new(header.seed, content),
            }
        }
        None => World::new(header.seed, content),
    };
    world.rules.debug_input = header.debug_input;
    world
}

/// Worms per team in replay-built matches.
pub const WORMS_PER_TEAM: u32 = 4;

fn tt_mapgen_requirements(teams: u32) -> tt_sim::MapRequirements {
    tt_sim::MapRequirements::for_match(teams, WORMS_PER_TEAM)
}

/// Re-simulate `replay` and compare every recorded checksum (§3.4).
pub fn verify(replay: &Replay, content: &Content) -> Result<VerifyReport, VerifyError> {
    if replay.header.sim_version != SIM_VERSION {
        return Err(VerifyError::SimVersion {
            replay: replay.header.sim_version,
            build: SIM_VERSION,
        });
    }
    if replay.header.content_hash != content.hash {
        return Err(VerifyError::Content {
            replay: replay.header.content_hash,
            loaded: content.hash,
        });
    }
    let mut world = initial_world(&replay.header, content);
    let expected: Vec<(u64, u128)> = replay
        .checksums
        .iter()
        .copied()
        .chain(core::iter::once((replay.final_tick, replay.final_checksum)))
        .collect();
    let mut cursor = 0;
    let mut mismatches = Vec::new();
    let mut compared = 0;
    let mut check = |world: &World, cursor: &mut usize| {
        while let Some(&(tick, value)) = expected.get(*cursor) {
            if tick != world.tick {
                break;
            }
            *cursor += 1;
            compared += 1;
            let actual = world.checksum();
            if actual != value && mismatches.len() < 16 {
                mismatches.push(Mismatch {
                    tick,
                    expected: value,
                    actual,
                });
            }
        }
    };
    check(&world, &mut cursor);
    for input in &replay.inputs[..replay.final_tick as usize] {
        world.step(input, content);
        check(&world, &mut cursor);
    }
    // Checksums recorded for ticks never reached (or out of order w.r.t. stepping) count
    // as failures rather than being silently skipped.
    let unchecked = expected.len() - cursor;
    Ok(VerifyReport {
        ok: mismatches.is_empty() && unchecked == 0,
        ticks: world.tick,
        compared,
        mismatches,
        saturations: world.diagnostics.saturations,
    })
}

/// Simulate `inputs` from the header's initial world and write a replay with checksums every
/// `interval` ticks. Used to record test cases and to re-bless after an intentional sim change.
pub fn record<W: Write>(
    out: W,
    header: &ReplayHeader,
    inputs: &[TickInput],
    content: &Content,
    interval: u64,
) -> Result<W, ReplayError> {
    let interval = interval.max(1);
    let mut world = initial_world(header, content);
    let mut w = ReplayWriter::new(out, header)?;
    w.checksum(0, world.checksum())?;
    for input in inputs {
        w.input(input)?;
        world.step(input, content);
        if world.tick.is_multiple_of(interval) {
            w.checksum(world.tick, world.checksum())?;
        }
    }
    let final_checksum = world.checksum();
    w.finish(world.tick, final_checksum)
}

/// Re-simulate a replay's inputs under the current build and return a fresh replay with the
/// current `SIM_VERSION` and checksums. Only for **intentional** sim changes (CLAUDE.md §19).
pub fn rebless(replay: &Replay, content: &Content, interval: u64) -> Result<Vec<u8>, ReplayError> {
    let mut header = replay.header.clone();
    header.sim_version = SIM_VERSION;
    header.protocol_version = PROTOCOL_VERSION;
    header.content_hash = content.hash;
    record(
        Vec::new(),
        &header,
        &replay.inputs[..replay.final_tick as usize],
        content,
        interval,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_proto::{Buttons, Command, IVec2, PlayerInput};

    fn inputs(n: u64) -> Vec<TickInput> {
        (0..n)
            .map(|t| {
                let mut i = TickInput::empty(t, 2);
                if t.is_multiple_of(7) {
                    i.players[1] = PlayerInput {
                        buttons: Buttons::RIGHT | Buttons::JUMP,
                        command: t.is_multiple_of(21).then_some(Command::Target {
                            at: IVec2::new(t as i32, 5),
                        }),
                    };
                }
                i
            })
            .collect()
    }

    fn header() -> ReplayHeader {
        ReplayHeader::new(
            &Content::default(),
            99,
            vec![
                PlayerInfo {
                    name: "a".into(),
                    team: TeamId(0),
                },
                PlayerInfo {
                    name: "b".into(),
                    team: TeamId(1),
                },
            ],
        )
    }

    fn recorded(n: u64) -> Vec<u8> {
        record(Vec::new(), &header(), &inputs(n), &Content::default(), 30).unwrap()
    }

    #[test]
    fn roundtrip_and_verify() {
        let bytes = recorded(600);
        let r = read(&bytes[..]).unwrap();
        assert_eq!(r.header, header());
        assert_eq!(r.inputs, inputs(600));
        assert_eq!(r.checksums.len(), 21); // tick 0 + every 30
        let rep = verify(&r, &Content::default()).unwrap();
        assert!(rep.ok, "{rep:?}");
        assert_eq!((rep.ticks, rep.compared, rep.saturations), (600, 22, 0));
        // Size budget (§15: minutes in a few KB). Checksums are incompressible (16 B each, two
        // per second in release); inputs compress to almost nothing.
        let per_second = bytes.len() / 10;
        assert!(per_second < 200, "{} bytes for 10 s", bytes.len());
    }

    #[test]
    fn detects_tampered_checksum() {
        let mut r = read(&recorded(120)[..]).unwrap();
        r.checksums[2].1 ^= 1;
        let rep = verify(&r, &Content::default()).unwrap();
        assert!(!rep.ok);
        assert_eq!(rep.mismatches[0].tick, r.checksums[2].0);
    }

    #[test]
    fn detects_changed_input() {
        let mut r = read(&recorded(120)[..]).unwrap();
        // Tick 59's input is in state (prev_input) when the tick-60 checksum is taken. (With
        // the placeholder sim, inputs don't yet have lasting effects beyond one tick.)
        r.inputs[59].players[0].buttons = Buttons::FIRE;
        assert!(!verify(&r, &Content::default()).unwrap().ok);
    }

    #[test]
    fn rejects_version_and_content_mismatch() {
        let mut r = read(&recorded(10)[..]).unwrap();
        assert!(matches!(
            verify(
                &r,
                &Content {
                    hash: 5,
                    ..Default::default()
                }
            ),
            Err(VerifyError::Content { .. })
        ));
        r.header.sim_version += 1;
        assert!(matches!(
            verify(&r, &Content::default()),
            Err(VerifyError::SimVersion { .. })
        ));
    }

    #[test]
    fn rebless_produces_a_valid_replay() {
        let r = read(&recorded(90)[..]).unwrap();
        let fresh = read(&rebless(&r, &Content::default(), 10).unwrap()[..]).unwrap();
        assert!(verify(&fresh, &Content::default()).unwrap().ok);
        assert_eq!(fresh.inputs, r.inputs);
    }

    #[test]
    fn malformed_inputs_error_not_panic() {
        assert!(matches!(read(&b"nope"[..]), Err(ReplayError::BadMagic)));
        assert!(matches!(
            read(&b"TTRP\x09\x00"[..]),
            Err(ReplayError::UnsupportedFormat(9))
        ));
        let bytes = recorded(60);
        // Truncate at every length: must always be an Err, never a panic or a bogus Ok.
        for cut in 0..bytes.len() {
            assert!(read(&bytes[..cut]).is_err(), "cut at {cut} parsed OK");
        }
        // Writer rejects gaps.
        let mut w = ReplayWriter::new(Vec::new(), &header()).unwrap();
        assert!(w.input(&TickInput::empty(3, 2)).is_err());
    }

    proptest::proptest! {
        #[test]
        fn random_bytes_never_panic(tail in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..512)) {
            let mut bytes = b"TTRP\x02\x00".to_vec();
            bytes.extend(tail);
            let _ = read(&bytes[..]);
        }
    }
}
