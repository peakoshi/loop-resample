use std::f64::consts::TAU;
use std::num::{NonZeroU16, NonZeroU32};

use loop_resample::{resample, Budget, Clip, LoopFrames, ResampleError};

fn rate(hz: u32) -> NonZeroU32 {
    NonZeroU32::new(hz).unwrap()
}

fn clip(samples: &[f32], hz: u32) -> Clip<'_> {
    Clip {
        samples,
        rate_hz: rate(hz),
        channels: NonZeroU16::MIN,
        loop_frames: None,
    }
}

fn tone(frames: usize, hz: u32, frequency: f64) -> Vec<f32> {
    (0..frames)
        .map(|frame| (TAU * frequency * frame as f64 / f64::from(hz)).cos() as f32)
        .collect()
}

fn rms(samples: &[f32]) -> f64 {
    let energy: f64 = samples
        .iter()
        .map(|&sample| f64::from(sample).powi(2))
        .sum();
    (energy / samples.len() as f64).sqrt()
}

#[test]
fn passband_preserves_gain() {
    for frequency in [1_000.0, 12_000.0] {
        let input = tone(3_000, 48_000, frequency);
        let output = resample(clip(&input, 48_000), rate(32_000), Budget::default()).unwrap();
        let reference = tone(output.samples.len(), 32_000, frequency);
        let interior = 48..output.samples.len() - 48;
        let gain = rms(&output.samples[interior.clone()]) / rms(&reference[interior]);
        assert!((gain - 1.0).abs() < 0.001, "{frequency} Hz gain: {gain}");
    }
}

#[test]
fn stopband_rejects_a_tone_above_the_destination_nyquist() {
    let input = tone(3_000, 48_000, 12_000.0);
    let output = resample(clip(&input, 48_000), rate(16_000), Budget::default()).unwrap();
    let interior = &output.samples[48..output.samples.len() - 48];
    let attenuation_db = 20.0 * (rms(interior) / rms(&input)).log10();
    assert!(
        attenuation_db < -80.0,
        "attenuation: {attenuation_db:.2} dB"
    );
}

#[test]
fn severe_downsampling_preserves_low_tones_and_rejects_aliases() {
    let low = tone(48_000, 192_000, 100.0);
    let high = tone(48_000, 192_000, 6_170.0);
    let input: Vec<f32> = low
        .iter()
        .zip(high)
        .map(|(a, b)| 0.45 * a + 0.4 * b)
        .collect();
    let output = resample(clip(&input, 192_000), rate(1_000), Budget::default()).unwrap();
    let reference = tone(250, 1_000, 100.0);
    assert_eq!(output.samples.len(), reference.len());
    for (index, (&actual, &expected)) in output
        .samples
        .iter()
        .zip(&reference)
        .enumerate()
        .take(210)
        .skip(40)
    {
        assert!((actual - 0.45 * expected).abs() < 0.00005, "frame {index}");
    }
}

#[test]
fn coprime_rates_match_a_stereo_sine_reference() {
    let from = 48_001;
    let to = 44_117;
    let stereo = |frame: usize, hz: u32| {
        let time = frame as f64 / f64::from(hz);
        [
            (0.8 * (TAU * 1_703.0 * time + 0.3).sin()) as f32,
            (0.3 * (TAU * 4_009.0 * time - 0.7).sin()) as f32,
        ]
    };
    let input: Vec<f32> = (0..521).flat_map(|frame| stereo(frame, from)).collect();
    let output = resample(
        Clip {
            channels: NonZeroU16::new(2).unwrap(),
            ..clip(&input, from)
        },
        rate(to),
        Budget::default(),
    )
    .unwrap();
    assert_eq!(output.samples.len(), 479 * 2);
    assert_eq!(output.channels.get(), 2);
    assert_eq!(output.rate_hz.get(), to);
    for (frame, actual) in output
        .samples
        .chunks_exact(2)
        .enumerate()
        .take(434)
        .skip(45)
    {
        let expected = stereo(frame, to);
        for (lhs, rhs) in actual.iter().zip(expected) {
            assert!((lhs - rhs).abs() < 0.00005, "frame {frame}: {lhs} vs {rhs}");
        }
    }
}

#[test]
fn identical_rates_copy_every_bit_with_no_tap_budget() {
    let input = [0.0, -0.0, f32::from_bits(1), -f32::MAX, 0.2, -0.9];
    let loop_frames = Some(LoopFrames { start: 1, end: 3 });
    let clip = Clip {
        channels: NonZeroU16::new(2).unwrap(),
        loop_frames,
        ..clip(&input, 384_000)
    };
    let output = resample(
        clip,
        rate(384_000),
        Budget {
            max_output_samples: input.len(),
            max_phase_bytes: 0,
            max_tap_operations: 0,
        },
    )
    .unwrap();
    assert_eq!(output.loop_frames, loop_frames);
    assert_eq!(output.rate_hz, clip.rate_hz);
    assert_eq!(output.channels, clip.channels);
    assert_eq!(output.samples.len(), input.len());
    for (lhs, rhs) in output.samples.iter().zip(input) {
        assert_eq!(lhs.to_bits(), rhs.to_bits());
    }
}

#[test]
fn whole_clip_constant_stays_flat_at_both_loop_edges() {
    let input = [0.5; 160];
    let looped = Clip {
        loop_frames: Some(LoopFrames { start: 0, end: 160 }),
        ..clip(&input, 48_000)
    };
    let output = resample(looped, rate(44_100), Budget::default()).unwrap();

    assert_eq!(output.loop_frames, Some(LoopFrames { start: 0, end: 147 }));
    assert_eq!(output.samples.len(), 147);
    for (frame, &sample) in output.samples.iter().enumerate() {
        assert!((sample - 0.5).abs() < 0.00001, "frame {frame}: {sample}");
    }
}

#[test]
fn whole_clip_tone_has_comparable_error_on_both_loop_edges() {
    let input = tone(4_800, 48_000, 1_000.0);
    let looped = Clip {
        loop_frames: Some(LoopFrames {
            start: 0,
            end: 4_800,
        }),
        ..clip(&input, 48_000)
    };
    let output = resample(looped, rate(44_100), Budget::default()).unwrap();
    assert_eq!(
        output.loop_frames,
        Some(LoopFrames {
            start: 0,
            end: 4_410
        })
    );
    let reference = tone(4_410, 44_100, 1_000.0);
    let peak_error = |frames: std::ops::Range<usize>| {
        frames
            .map(|frame| (output.samples[frame] - reference[frame]).abs())
            .fold(0.0, f32::max)
    };

    let start_error = peak_error(0..40);
    let end_error = peak_error(4_370..4_410);
    assert!(start_error < 0.000005, "loop start error: {start_error}");
    assert!(end_error < 0.000005, "loop end error: {end_error}");
    assert!(
        (start_error - end_error).abs() < 0.000001,
        "loop start error: {start_error}, loop end error: {end_error}"
    );
}

#[test]
fn repeat_matches_the_uninterrupted_tone_after_a_silent_intro() {
    let mut input = tone(1_920, 48_000, 1_200.0);
    input[..160].fill(0.0);
    let plain = clip(&input, 48_000);
    let looped = Clip {
        loop_frames: Some(LoopFrames {
            start: 160,
            end: 1_920,
        }),
        ..plain
    };
    let convert = |clip| resample(clip, rate(44_100), Budget::default()).unwrap();
    let zero_padded = convert(plain);
    let wrapped = convert(looped);
    assert_eq!(
        wrapped.loop_frames,
        Some(LoopFrames {
            start: 147,
            end: 1_764
        })
    );
    let reference = tone(1_765, 44_100, 1_200.0);

    for frame in (147..171).chain(1_740..1_764) {
        let actual = wrapped.samples[frame];
        let expected = reference[frame];
        assert!(
            (actual - expected).abs() < 0.00001,
            "loop edge frame {frame}: {actual} vs {expected}"
        );
    }
    let ideal_step = reference[1_764] - reference[1_763];
    let seam_error = |samples: &[f32]| (samples[147] - samples[1_763] - ideal_step).abs();
    assert!(seam_error(&wrapped.samples) < 0.00001);
    let unwrapped_error = seam_error(&zero_padded.samples);
    assert!(
        unwrapped_error > 0.003,
        "zero-padded seam error: {unwrapped_error}"
    );
}

#[test]
fn short_loop_wraps_multiple_times_at_rounded_boundaries() {
    let periodic: Vec<f32> = [0.41, -0.26].into_iter().cycle().take(96).collect();
    let mut input = periodic.clone();
    input[..46].fill(0.0);
    input[48..].fill(0.9);

    let range = LoopFrames { start: 46, end: 48 };
    let plain = clip(&input, 48_000);
    let convert = |clip| resample(clip, rate(67_200), Budget::default()).unwrap();
    let original = convert(plain);
    let oracle = convert(clip(&periodic, 48_000));
    let wrapped = convert(Clip {
        loop_frames: Some(range),
        ..plain
    });

    assert_eq!(wrapped.loop_frames, Some(LoopFrames { start: 64, end: 67 }));
    assert_eq!(wrapped.samples[..64], original.samples[..64]);
    assert_eq!(wrapped.samples[64..67], oracle.samples[64..67]);
    assert_eq!(wrapped.samples[67..], original.samples[67..]);
}

#[test]
fn cached_and_on_demand_phases_are_bitwise_identical() {
    let input = tone(600, 44_100, 975.0);
    let clip = Clip {
        loop_frames: Some(LoopFrames {
            start: 177,
            end: 546,
        }),
        ..clip(&input, 44_100)
    };
    let cached = resample(clip, rate(48_000), Budget::default()).unwrap();
    let direct = resample(
        clip,
        rate(48_000),
        Budget {
            max_phase_bytes: 0,
            ..Budget::default()
        },
    )
    .unwrap();
    assert_eq!(cached.samples.len(), direct.samples.len());
    assert_eq!(cached.loop_frames, direct.loop_frames);
    for (a, b) in cached.samples.iter().zip(direct.samples) {
        assert_eq!(a.to_bits(), b.to_bits());
    }
}

#[test]
fn rejects_invalid_input_before_the_identity_copy() {
    let input = [0.2, -0.2];
    let valid = clip(&input, 48_000);
    let convert = |clip| resample(clip, rate(48_000), Budget::default());

    for range in [
        LoopFrames { start: 0, end: 3 },
        LoopFrames { start: 2, end: 1 },
        LoopFrames { start: 1, end: 1 },
        LoopFrames {
            start: 1,
            end: u64::MAX,
        },
    ] {
        assert_eq!(
            convert(Clip {
                loop_frames: Some(range),
                ..valid
            }),
            Err(ResampleError::InvalidLoop)
        );
    }
    assert_eq!(
        convert(Clip {
            channels: NonZeroU16::new(9).unwrap(),
            ..valid
        }),
        Err(ResampleError::UnsupportedChannels)
    );
    assert_eq!(
        convert(Clip {
            channels: NonZeroU16::new(3).unwrap(),
            ..valid
        }),
        Err(ResampleError::MisalignedInput)
    );
    for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(
            resample(clip(&[invalid], 48_000), rate(48_000), Budget::default()),
            Err(ResampleError::NonFiniteSample)
        );
    }
}

#[test]
fn checks_both_rates_and_rejects_collapsed_loop_markers() {
    let input = [0.2, -0.2, 0.4, -0.4];
    let budget = Budget::default();
    assert_eq!(
        resample(clip(&input, 384_001), rate(8_000), budget),
        Err(ResampleError::UnsupportedRate),
    );
    assert_eq!(
        resample(clip(&input, 48_000), rate(u32::MAX), budget),
        Err(ResampleError::UnsupportedRate),
    );
    let clip = Clip {
        loop_frames: Some(LoopFrames { start: 1, end: 2 }),
        ..clip(&input, 48_000)
    };
    assert_eq!(
        resample(clip, rate(8_000), budget),
        Err(ResampleError::CollapsedLoop)
    );
    let converted = resample(clip, rate(72_000), budget).unwrap();
    assert_eq!(converted.loop_frames, Some(LoopFrames { start: 2, end: 3 }));
}

#[test]
fn empty_pcm_uses_no_budget() {
    let output = resample(
        clip(&[], 1),
        rate(384_000),
        Budget {
            max_output_samples: 0,
            max_phase_bytes: 0,
            max_tap_operations: 0,
        },
    )
    .unwrap();
    assert!(output.samples.is_empty());
    assert_eq!(output.loop_frames, None);
    assert_eq!(output.rate_hz.get(), 384_000);
}

#[test]
fn output_and_tap_budgets_are_enforced() {
    let clip = clip(&[0.2, -0.2, 0.4, -0.4], 48_000);
    let twice = rate(96_000);
    let budget = Budget {
        max_output_samples: 8,
        max_phase_bytes: 1_088,
        max_tap_operations: 680,
    };
    assert!(resample(clip, twice, budget).is_ok());
    assert_eq!(
        resample(
            clip,
            twice,
            Budget {
                max_tap_operations: 679,
                ..budget
            }
        ),
        Err(ResampleError::Limit),
    );
    assert_eq!(
        resample(
            clip,
            twice,
            Budget {
                max_phase_bytes: 1_087,
                ..budget
            }
        ),
        Err(ResampleError::Limit),
    );
    assert!(resample(
        clip,
        twice,
        Budget {
            max_phase_bytes: 1_087,
            max_tap_operations: 1_088,
            ..budget
        }
    )
    .is_ok());
    assert_eq!(
        resample(
            clip,
            twice,
            Budget {
                max_output_samples: 7,
                ..budget
            }
        ),
        Err(ResampleError::Limit),
    );
    assert_eq!(
        resample(
            clip,
            clip.rate_hz,
            Budget {
                max_output_samples: 3,
                ..budget
            }
        ),
        Err(ResampleError::Limit),
    );
    assert_eq!(resample(clip, rate(1), budget), Err(ResampleError::Limit));
}

#[test]
fn reports_sample_overflow_from_filter_overshoot() {
    let input = [f32::MAX; 64];
    assert_eq!(
        resample(clip(&input, 48_000), rate(96_000), Budget::default()),
        Err(ResampleError::SampleOverflow),
    );
}
