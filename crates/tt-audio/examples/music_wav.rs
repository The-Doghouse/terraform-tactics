//! Write every music track (#408) as a WAV file in every voicing (#441), to listen to without
//! a sound device in the loop: `cargo run --release -p tt-audio --example music_wav -- OUT_DIR
//! [TRACK...]`. Files are `<track>-<voicing>.wav`, with the game's layers (#650) beside each
//! as `<track>-<voicing>-tension.wav` and `-dread.wav` (four bars, to loop over the track),
//! and its stings in key as `-victory.wav` and `-defeat.wav`.

use std::io::Write;
use tt_audio::music;
use tt_audio::synth::RATE;

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let out = std::path::PathBuf::from(args.next().unwrap_or_else(|| "music".into()));
    let pick: Vec<String> = args.collect();
    std::fs::create_dir_all(&out)?;
    for id in music::TRACKS {
        if !pick.is_empty() && !pick.iter().any(|p| p == id) {
            continue;
        }
        for (name, v) in [
            ("orchestral", music::Voicing::Orchestral),
            ("chip", music::Voicing::Chip),
            ("synth", music::Voicing::Synth),
        ] {
            let Some(sc) = music::score(id, v) else {
                continue;
            };
            write_wav(&out.join(format!("{id}-{name}.wav")), &sc.main)?;
            write_wav(&out.join(format!("{id}-{name}-tension.wav")), &sc.tension)?;
            write_wav(&out.join(format!("{id}-{name}-dread.wav")), &sc.dread)?;
            for (sting, mono) in [("victory", &sc.victory), ("defeat", &sc.defeat)] {
                let st: Vec<music::Stereo> = mono.iter().map(|&v| [v, v]).collect();
                write_wav(&out.join(format!("{id}-{name}-{sting}.wav")), &st)?;
            }
        }
    }
    Ok(())
}

fn write_wav(path: &std::path::Path, s: &[music::Stereo]) -> std::io::Result<()> {
    {
        let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
        let data = (s.len() * 4) as u32;
        f.write_all(b"RIFF")?;
        f.write_all(&(36 + data).to_le_bytes())?;
        f.write_all(b"WAVEfmt ")?;
        f.write_all(&16u32.to_le_bytes())?;
        f.write_all(&1u16.to_le_bytes())?; // PCM
        f.write_all(&2u16.to_le_bytes())?; // stereo
        f.write_all(&RATE.to_le_bytes())?;
        f.write_all(&(RATE * 4).to_le_bytes())?;
        f.write_all(&4u16.to_le_bytes())?;
        f.write_all(&16u16.to_le_bytes())?;
        f.write_all(b"data")?;
        f.write_all(&data.to_le_bytes())?;
        for &[l, r] in s {
            for v in [l, r] {
                f.write_all(&((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())?;
            }
        }
        println!("{}: {:.1} s", path.display(), s_len_secs(data));
    }
    Ok(())
}

fn s_len_secs(bytes: u32) -> f32 {
    bytes as f32 / 4.0 / RATE as f32
}
