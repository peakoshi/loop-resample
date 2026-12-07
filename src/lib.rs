#![no_std]
#![forbid(unsafe_code)]

//! Offline conversion of interleaved `f32` PCM with optional loop markers.
//!
//! ```
//! use core::num::{NonZeroU16, NonZeroU32};
//! use loop_resample::{resample, Budget, Clip, LoopFrames};
//!
//! let clip = Clip {
//!     samples: &[0.5; 160],
//!     rate_hz: NonZeroU32::new(48_000).unwrap(),
//!     channels: NonZeroU16::MIN,
//!     loop_frames: Some(LoopFrames { start: 0, end: 160 }),
//! };
//! let result = resample(clip, NonZeroU32::new(44_100).unwrap(), Budget::default())?;
//! assert_eq!(result.samples.len(), 147);
//! assert_eq!(result.loop_frames, Some(LoopFrames { start: 0, end: 147 }));
//! assert!(result.samples.iter().all(|&sample| (sample - 0.5).abs() < 0.00001));
//! # Ok::<(), loop_resample::ResampleError>(())
//! ```

extern crate alloc;

mod filter;

use alloc::vec::Vec;
use core::fmt;
use core::mem::size_of;
use core::num::{NonZeroU16, NonZeroU32};

use filter::Kernel;

const MAX_RATE_HZ: u32 = 384_000;
const MAX_CHANNELS: u16 = 8;

/// Loop boundaries in PCM frames. The end is exclusive.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LoopFrames {
    pub start: u64,
    pub end: u64,
}

/// Borrowed PCM, with channels interleaved in frame order.
#[derive(Clone, Copy, Debug)]
pub struct Clip<'a> {
    pub samples: &'a [f32],
    pub rate_hz: NonZeroU32,
    pub channels: NonZeroU16,
    pub loop_frames: Option<LoopFrames>,
}

/// Upper bounds for one conversion.
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    /// Maximum output length in samples, including all channels.
    pub max_output_samples: usize,
    /// Maximum coefficient cache size in bytes. Zero computes coefficients on demand.
    pub max_phase_bytes: usize,
    /// Maximum tap work. Each coefficient and each tap per output sample counts once.
    pub max_tap_operations: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            max_output_samples: 16 * 1024 * 1024,
            max_phase_bytes: 8 * 1024 * 1024,
            max_tap_operations: 100_000_000,
        }
    }
}

/// Converted PCM, with loop boundaries in output frames.
#[derive(Debug, PartialEq)]
pub struct Resampled {
    pub samples: Vec<f32>,
    pub rate_hz: NonZeroU32,
    pub channels: NonZeroU16,
    pub loop_frames: Option<LoopFrames>,
}

/// Input or resource errors from [`resample`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ResampleError {
    UnsupportedRate,
    UnsupportedChannels,
    MisalignedInput,
    NonFiniteSample,
    InvalidLoop,
    CollapsedLoop,
    SampleOverflow,
    Limit,
}

impl fmt::Display for ResampleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::UnsupportedRate => "sample rates must be at most 384000 Hz",
            Self::UnsupportedChannels => "PCM must have at most eight channels",
            Self::MisalignedInput => "PCM length is not a whole number of frames",
            Self::NonFiniteSample => "PCM contains a non-finite sample",
            Self::InvalidLoop => "loop start must precede its end within the clip",
            Self::CollapsedLoop => "loop boundaries map to the same output frame",
            Self::SampleOverflow => "filtered sample exceeds the finite f32 range",
            Self::Limit => "conversion exceeds a resource limit",
        })
    }
}

impl core::error::Error for ResampleError {}

/// Resamples PCM at rates from 1 to 384,000 Hz and with 1 to 8 channels.
///
/// Output frame `n` samples input position `n * input_rate / output_rate`.
/// Output length rounds up and loop boundaries round to the nearest frame,
/// with ties rounding up. For frames inside the output loop, taps before the
/// input loop start or at or beyond its end wrap into the input loop.
/// Frames outside the output loop use the original clip and zero padding.
/// A rounded loop can still have a phase mismatch when played on repeat.
///
/// Equal rates copy validated PCM bit for bit. Filtering can overshoot the
/// input amplitude. Results that overflow `f32` return an error.
///
/// # Errors
///
/// Returns a [`ResampleError`] for unsupported rates or channel counts,
/// malformed PCM or loop boundaries, collapsed output loops, sample overflow,
/// or exceeded resource limits.
pub fn resample(
    input: Clip<'_>,
    rate_hz: NonZeroU32,
    budget: Budget,
) -> Result<Resampled, ResampleError> {
    let from = input.rate_hz.get();
    let to = rate_hz.get();
    if from.max(to) > MAX_RATE_HZ {
        return Err(ResampleError::UnsupportedRate);
    }
    if input.channels.get() > MAX_CHANNELS {
        return Err(ResampleError::UnsupportedChannels);
    }
    let channels = usize::from(input.channels.get());
    if input.samples.len() % channels != 0 {
        return Err(ResampleError::MisalignedInput);
    }
    let input_frames = (input.samples.len() / channels) as u64;
    if input
        .loop_frames
        .is_some_and(|range| range.start >= range.end || range.end > input_frames)
    {
        return Err(ResampleError::InvalidLoop);
    }
    if input.samples.iter().any(|sample| !sample.is_finite()) {
        return Err(ResampleError::NonFiniteSample);
    }

    let ratio = Ratio::new(from, to);
    let output_frames = u128::from(input_frames) * u128::from(ratio.up);
    let output_frames = output_frames.div_ceil(u128::from(ratio.down));
    let output_samples = output_frames * channels as u128;
    let sample_limit = budget
        .max_output_samples
        .min(isize::MAX as usize / size_of::<f32>());
    if output_samples > sample_limit as u128 {
        return Err(ResampleError::Limit);
    }
    let output_samples = output_samples as usize;
    let loop_frames = input.loop_frames.map(|range| LoopFrames {
        start: ratio.convert_boundary(range.start),
        end: ratio.convert_boundary(range.end),
    });
    if loop_frames.is_some_and(|range| range.start == range.end) {
        return Err(ResampleError::CollapsedLoop);
    }

    let samples = if from == to || output_samples == 0 {
        let mut samples = reserve(output_samples)?;
        samples.extend_from_slice(input.samples);
        samples
    } else {
        convert(input, ratio, output_samples, loop_frames, budget)?
    };

    Ok(Resampled {
        samples,
        rate_hz,
        channels: input.channels,
        loop_frames,
    })
}

fn convert(
    input: Clip<'_>,
    ratio: Ratio,
    output_samples: usize,
    output_loop: Option<LoopFrames>,
    budget: Budget,
) -> Result<Vec<f32>, ResampleError> {
    let channels = usize::from(input.channels.get());
    let input_frames = (input.samples.len() / channels) as i64;
    let output_frames = output_samples / channels;
    let kernel = Kernel::new(ratio.up, ratio.down);
    let taps = kernel.tap_count();
    let cache_len = u64::from(ratio.up) * u64::from(taps);
    let cache_limit = budget.max_phase_bytes.min(isize::MAX as usize) / size_of::<f64>();
    let cache_len = usize::try_from(cache_len)
        .ok()
        .filter(|&len| len <= cache_limit && ratio.up as usize <= output_frames);
    let coefficient_count =
        cache_len.map_or(output_frames as u128 * u128::from(taps), |len| len as u128);
    let work = output_samples as u128 * u128::from(taps) + coefficient_count;
    if work > u128::from(budget.max_tap_operations) {
        return Err(ResampleError::Limit);
    }
    let cache = match cache_len {
        Some(len) => {
            let mut weights = reserve(len)?;
            for phase in 0..ratio.up {
                let fraction = f64::from(phase) / f64::from(ratio.up);
                weights.extend((0..taps).map(|tap| kernel.weight(tap, fraction)));
            }
            Some(weights)
        }
        None => None,
    };
    let mut samples = reserve(output_samples)?;
    let mut clock = FrameClock::new(ratio);
    let loop_ranges = output_loop.zip(input.loop_frames).map(|(output, input)| {
        (
            output.start as usize..output.end as usize,
            input.start as i64..input.end as i64,
        )
    });
    for frame in 0..output_frames {
        let active_loop = loop_ranges
            .as_ref()
            .filter(|(output, _)| output.contains(&frame))
            .map(|(_, input)| input);
        // A slice of f32 fits within isize::MAX bytes, leaving room for signed tap offsets.
        let first_tap = clock.frame as i64 + i64::from(kernel.first_offset());
        let (tap_range, mut source, wrap_start, wrap_end) = match active_loop {
            Some(range) => (
                0..taps,
                range.start + (first_tap - range.start).rem_euclid(range.end - range.start),
                range.start,
                range.end,
            ),
            None => {
                let start = (-first_tap).clamp(0, i64::from(taps));
                let end = (input_frames - first_tap).clamp(start, i64::from(taps));
                (start as u32..end as u32, first_tap + start, 0, input_frames)
            }
        };
        let fraction = f64::from(clock.phase) / f64::from(ratio.up);
        let phase_row = cache.as_ref().map(|weights| {
            let row_start = clock.phase as usize * taps as usize;
            &weights[row_start..row_start + taps as usize]
        });

        let mut accumulators = [0.0; MAX_CHANNELS as usize];
        for tap in tap_range {
            let weight = match phase_row {
                Some(row) => row[tap as usize],
                None => kernel.weight(tap, fraction),
            };
            let base = source as usize * channels;
            for (sum, sample) in accumulators
                .iter_mut()
                .zip(&input.samples[base..base + channels])
            {
                *sum += f64::from(*sample) * weight;
            }
            source += 1;
            if source == wrap_end {
                source = wrap_start;
            }
        }
        for &sum in &accumulators[..channels] {
            let sample = sum as f32;
            if !sample.is_finite() {
                return Err(ResampleError::SampleOverflow);
            }
            samples.push(sample);
        }
        clock.advance();
    }
    Ok(samples)
}

fn reserve<T>(len: usize) -> Result<Vec<T>, ResampleError> {
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(len)
        .map_err(|_| ResampleError::Limit)?;
    Ok(buffer)
}

#[derive(Clone, Copy)]
struct Ratio {
    up: u32,
    down: u32,
}

impl Ratio {
    fn new(from: u32, to: u32) -> Self {
        let (mut divisor, mut remainder) = (from, to);
        while remainder != 0 {
            (divisor, remainder) = (remainder, divisor % remainder);
        }
        Self {
            up: to / divisor,
            down: from / divisor,
        }
    }

    fn convert_boundary(self, frame: u64) -> u64 {
        let scaled = u128::from(frame) * u128::from(self.up);
        let denominator = u128::from(self.down);
        // Rounded boundaries are at most the size of the validated output.
        ((scaled + denominator / 2) / denominator) as u64
    }
}

struct FrameClock {
    ratio: Ratio,
    frame: u64,
    phase: u32,
}

impl FrameClock {
    fn new(ratio: Ratio) -> Self {
        Self {
            ratio,
            frame: 0,
            phase: 0,
        }
    }

    fn advance(&mut self) {
        let phase = self.phase + self.ratio.down;
        self.frame += u64::from(phase / self.ratio.up);
        self.phase = phase % self.ratio.up;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipped_and_wrapped_taps_match_independent_indexing() {
        for len in 1..=9_i64 {
            let samples: Vec<_> = (0..len * 2)
                .map(|i| ((i * 13) % 11 - 5) as f32 / 8.0)
                .collect();
            let middle = (len > 2).then_some(LoopFrames {
                start: 1,
                end: (len - 1) as u64,
            });
            let whole = Some(LoopFrames {
                start: 0,
                end: len as u64,
            });
            for input_loop in [None, middle, whole] {
                for (from, to) in [(2, 1), (3, 2), (2, 3), (1, 4)] {
                    let ratio = Ratio::new(from, to);
                    let clip = Clip {
                        samples: &samples,
                        rate_hz: NonZeroU32::new(from).unwrap(),
                        channels: NonZeroU16::new(2).unwrap(),
                        loop_frames: input_loop,
                    };
                    let convert = |max_phase_bytes| {
                        resample(
                            clip,
                            NonZeroU32::new(to).unwrap(),
                            Budget {
                                max_phase_bytes,
                                ..Budget::default()
                            },
                        )
                    };
                    let direct = convert(0);
                    let cached = convert(Budget::default().max_phase_bytes);
                    assert_eq!(direct, cached);
                    let output = match direct {
                        Err(ResampleError::CollapsedLoop) => continue,
                        result => result.unwrap(),
                    };
                    let kernel = Kernel::new(ratio.up, ratio.down);
                    for (frame, stereo) in output.samples.chunks_exact(2).enumerate() {
                        let position = frame as i64 * i64::from(ratio.down);
                        let center = position / i64::from(ratio.up);
                        let fraction =
                            (position % i64::from(ratio.up)) as f64 / f64::from(ratio.up);
                        let active = output.loop_frames.zip(input_loop).filter(|(range, _)| {
                            (range.start..range.end).contains(&(frame as u64))
                        });
                        let mut expected = [0.0; 2];
                        for tap in 0..kernel.tap_count() {
                            let mut source =
                                center + i64::from(kernel.first_offset()) + i64::from(tap);
                            if let Some((_, range)) = active {
                                let start = range.start as i64;
                                source =
                                    start + (source - start).rem_euclid(range.end as i64 - start);
                            }
                            if (0..len).contains(&source) {
                                let weight = kernel.weight(tap, fraction);
                                for (channel, sum) in expected.iter_mut().enumerate() {
                                    *sum +=
                                        f64::from(samples[source as usize * 2 + channel]) * weight;
                                }
                            }
                        }
                        for (&sample, sum) in stereo.iter().zip(expected) {
                            assert_eq!(
                                sample.to_bits(),
                                (sum as f32).to_bits(),
                                "length {len}, rates {from}->{to}, loop {input_loop:?}, frame {frame}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn clock_matches_exact_index_for_a_million_frames() {
        let mut clock = FrameClock::new(Ratio::new(48_000, 44_100));
        for frame in 0..=1_000_000 {
            let position = frame * 48_000;
            assert_eq!(clock.frame, position / 44_100, "output frame {frame}");
            assert_eq!(
                clock.phase,
                ((position % 44_100) / 300) as u32,
                "output frame {frame}",
            );
            clock.advance();
        }
    }
}
