# loop-resample

[![crates.io](https://img.shields.io/crates/v/loop-resample.svg)](https://crates.io/crates/loop-resample)
[![docs.rs](https://img.shields.io/docsrs/loop-resample)](https://docs.rs/loop-resample)
[![CI](https://github.com/peakoshi/loop-resample/actions/workflows/ci.yml/badge.svg)](https://github.com/peakoshi/loop-resample/actions/workflows/ci.yml)

Resample short, interleaved `f32` PCM clips while wrapping windowed-sinc filter taps across game audio loop boundaries. Frames outside the output loop use the original clip and zero padding. The library uses `no_std` with `alloc` and depends only on `libm`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/loop-seam-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/loop-seam-light.png">
  <img alt="Zero-padded versus loop-wrapped waveform across the loop repeat seam in loop-resample" src="docs/loop-seam-light.png" width="100%">
</picture>

## Hear the loop seam

Run the example from the root of a clone. The second command also writes WAV files.

```sh
cargo run --example seamless_loop
cargo run --example seamless_loop -- --wav
```

The demo converts a whole-clip loop of a 1 kHz tone from 48 kHz to 44.1 kHz using the same Kaiser-windowed sinc filter twice: once with zero padding and once with loop wrapping. For the first and last 40 frames of the output loop, it reports the peak absolute sample error against the ideal uninterrupted tone (not perceived loudness) and the reduction in that peak sample error from wrapping:

```text
48,000 Hz -> 44,100 Hz, mono 1,000 Hz tone
Input loop [0..4800) -> output loop [0..4410)
Loop start (40 frames): zero-padded 0.05087535, loop-wrapped 0.00000165, reduction 89.8 dB
Loop end (40 frames): zero-padded 0.01390123, loop-wrapped 0.00000165, reduction 78.5 dB
Samples near the repeat (last four | first four)
 Zero-padded   0.687  0.715  0.779  0.785 |  0.749  0.822  0.744  0.749
Loop-wrapped   0.674  0.728  0.768  0.792 |  0.800  0.792  0.768  0.728
```

The `--wav` option writes `zero-padded.wav` and `wrapped.wav` in the current directory, each repeating the converted loop twelve times so you can A/B the seam directly.

## Usage

```toml
[dependencies]
loop-resample = "0.1"
```

```rust
use core::num::{NonZeroU16, NonZeroU32};
use loop_resample::{resample, Budget, Clip, LoopFrames};

let result = resample(
    Clip {
        samples: &[0.5; 160],
        rate_hz: NonZeroU32::new(48_000).unwrap(),
        channels: NonZeroU16::MIN,
        loop_frames: Some(LoopFrames { start: 0, end: 160 }),
    },
    NonZeroU32::new(44_100).unwrap(),
    Budget::default(),
)?;
assert_eq!(result.samples.len(), 147);
assert_eq!(result.loop_frames, Some(LoopFrames { start: 0, end: 147 }));
assert!(result.samples.iter().all(|&sample| (sample - 0.5).abs() < 0.00001));
```

Rates range from 1 to 384,000 Hz and channels from 1 to 8. Output length rounds up. Loop markers are in frames, with an exclusive end, and round to the nearest frame (ties round up). Loop periods that require fractional frame rounding can still produce a phase mismatch when repeated. Use `Budget` to cap output samples, coefficient cache bytes, and tap work.

## Filter and license

The filter uses 32 sinc zero crossings per side, Kaiser beta 9, and a cutoff at 95% of the lower Nyquist frequency, following Julius O. Smith III's bandlimited interpolation method. [Digital Audio Resampling, CCRMA](https://ccrma.stanford.edu/~jos/resample/)

Licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
