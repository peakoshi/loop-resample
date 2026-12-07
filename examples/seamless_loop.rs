use std::env;
use std::error::Error;
use std::f64::consts::TAU;
use std::fs::OpenOptions;
use std::io::{self, BufWriter, Write};
use std::num::{NonZeroU16, NonZeroU32};

use loop_resample::{resample, Budget, Clip, LoopFrames};

const SOURCE_HZ: u32 = 48_000;
const OUTPUT_HZ: u32 = 44_100;
const TONE_HZ: f64 = 1_000.0;
const AMPLITUDE: f64 = 0.8;
const SEAM_FRAMES: usize = 40;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let write_audio = match args.as_slice() {
        [] => false,
        [flag] if flag == "--wav" => true,
        _ => return Err("usage: seamless_loop [--wav]".into()),
    };

    let source_loop = LoopFrames {
        start: 0,
        end: 4_800,
    };
    let input: Vec<f32> = (0..source_loop.end)
        .map(|frame| {
            (AMPLITUDE * (TAU * TONE_HZ * frame as f64 / f64::from(SOURCE_HZ)).cos()) as f32
        })
        .collect();
    let clip = Clip {
        samples: &input,
        rate_hz: NonZeroU32::new(SOURCE_HZ).unwrap(),
        channels: NonZeroU16::MIN,
        loop_frames: None,
    };
    let to = NonZeroU32::new(OUTPUT_HZ).unwrap();
    let padded = resample(clip, to, Budget::default())?;
    let wrapped = resample(
        Clip {
            loop_frames: Some(source_loop),
            ..clip
        },
        to,
        Budget::default(),
    )?;
    let loop_frames = wrapped.loop_frames.unwrap();
    let start = loop_frames.start as usize;
    let end = loop_frames.end as usize;

    println!("48,000 Hz -> 44,100 Hz, mono 1,000 Hz tone");
    println!(
        "Input loop [{}..{}) -> output loop [{start}..{end})",
        source_loop.start, source_loop.end
    );
    for (label, frames) in [
        ("Loop start", start..start + SEAM_FRAMES),
        ("Loop end", end - SEAM_FRAMES..end),
    ] {
        let peak_error = |samples: &[f32]| {
            frames
                .clone()
                .map(|frame| {
                    let phase = TAU * TONE_HZ * (frame - start) as f64 / f64::from(OUTPUT_HZ);
                    (f64::from(samples[frame]) - AMPLITUDE * phase.cos()).abs()
                })
                .fold(0.0, f64::max)
        };
        let padded_error = peak_error(&padded.samples);
        let wrapped_error = peak_error(&wrapped.samples);
        let reduction_db = 20.0 * (padded_error / wrapped_error).log10();
        println!(
            "{label} ({SEAM_FRAMES} frames): zero-padded {padded_error:.8}, \
             loop-wrapped {wrapped_error:.8}, reduction {reduction_db:.1} dB"
        );
    }
    println!("Samples near the repeat (last four | first four)");
    for (label, samples) in [
        ("Zero-padded", &padded.samples),
        ("Loop-wrapped", &wrapped.samples),
    ] {
        print!("{label:>12} ");
        for value in &samples[end - 4..end] {
            print!(" {value:>6.3}");
        }
        print!(" |");
        for value in &samples[start..start + 4] {
            print!(" {value:>6.3}");
        }
        println!();
    }

    if write_audio {
        write_wav("zero-padded.wav", &padded.samples[start..end])?;
        write_wav("wrapped.wav", &wrapped.samples[start..end])?;
    }
    Ok(())
}

fn write_wav(path: &str, loop_samples: &[f32]) -> io::Result<()> {
    const REPEATS: u32 = 12;
    let pcm_bytes = loop_samples.len() as u32 * REPEATS * 2;
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let mut writer = BufWriter::new(file);
    writer.write_all(b"RIFF")?;
    writer.write_all(&(36 + pcm_bytes).to_le_bytes())?;
    writer.write_all(b"WAVEfmt ")?;
    writer.write_all(&16u32.to_le_bytes())?;
    writer.write_all(&1u16.to_le_bytes())?;
    writer.write_all(&1u16.to_le_bytes())?;
    writer.write_all(&OUTPUT_HZ.to_le_bytes())?;
    writer.write_all(&(OUTPUT_HZ * 2).to_le_bytes())?;
    writer.write_all(&2u16.to_le_bytes())?;
    writer.write_all(&16u16.to_le_bytes())?;
    writer.write_all(b"data")?;
    writer.write_all(&pcm_bytes.to_le_bytes())?;
    for _ in 0..REPEATS {
        for &sample in loop_samples {
            let pcm = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
            writer.write_all(&pcm.to_le_bytes())?;
        }
    }
    writer.flush()
}
