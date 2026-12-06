// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use crate::dsp::{AudioBlock, SampleRate};
use crate::util::Finite;
use crate::util::audio::{
    Channel, DcHistory, FftSize, HopQueue, NegativeDb, Seconds, WindowKind, WindowedFft,
    db_to_power, power_to_db, smoothing_weight,
};
use serde::{Deserialize, Serialize};
use std::num::NonZeroUsize;

const DEFAULT_SPECTRUM_DB_FLOOR: f32 = -120.0;

const DEFAULT_SPECTRUM_FFT_SIZE: usize = 16_384;
const DEFAULT_SPECTRUM_HOP_SIZE: NonZeroUsize =
    NonZeroUsize::new(DEFAULT_SPECTRUM_FFT_SIZE / 16).unwrap();
pub const DEFAULT_SPECTRUM_TIME_CONSTANT: Seconds = Seconds::must(0.03);
pub const DEFAULT_SPECTRUM_PEAK_DECAY: Finite = Finite::must(12.0);
const TRACE_COUNT: usize = 2;
const WEIGHTING_COUNT: usize = 2;
const TILT_PIVOT_HZ: f32 = 1_000.0;

pub type SpectrumTraceSnapshot = [Vec<f32>; WEIGHTING_COUNT];

#[derive(Debug, Clone, Default)]
pub struct SpectrumSnapshot {
    // The floor used when these traces were captured.
    pub floor_db: f32,
    pub elapsed: f32,
    pub frequency_bins: Vec<f32>,
    pub traces: [SpectrumTraceSnapshot; TRACE_COUNT],
}

crate::macros::default_struct! {
    #[derive(Debug, Clone, Copy)]
    pub struct SpectrumConfig {
        pub sample_rate: SampleRate = SampleRate::DEFAULT,
        pub fft_size: FftSize = FftSize::must(DEFAULT_SPECTRUM_FFT_SIZE),
        pub hop_size: NonZeroUsize = DEFAULT_SPECTRUM_HOP_SIZE,
        pub window: WindowKind = WindowKind::Hann,
        pub averaging: AveragingMode = AveragingMode::None,
        // Keeps every peak, whatever the averaging, while the traces are inspected.
        pub hold: bool = false,
        pub source: Channel = Channel::Mid,
        pub secondary_source: Channel = Channel::Side,
        pub floor_db: NegativeDb = NegativeDb::must(DEFAULT_SPECTRUM_DB_FLOOR),
        // dB per octave, applied when the traces are shown.
        pub tilt_db: Finite = Finite::must(0.0),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum AveragingMode {
    None,
    Exponential {
        #[serde(default = "default_time_constant")]
        time_constant: Seconds,
    },
    // dB per audio second, applied per FFT hop.
    PeakHold {
        decay_per_second: Finite,
    },
}

fn default_time_constant() -> Seconds {
    DEFAULT_SPECTRUM_TIME_CONSTANT
}

// The trace each source shows on, if any. A secondary equal to the primary shares its trace.
pub(super) fn trace_slots(primary: Channel, secondary: Channel) -> [Option<usize>; TRACE_COUNT] {
    [
        (primary != Channel::None).then_some(0),
        (secondary != Channel::None).then_some(usize::from(secondary != primary)),
    ]
}

#[derive(Default)]
pub struct SpectrumProcessor {
    config: SpectrumConfig,
    snapshot: SpectrumSnapshot,
    fft: Option<WindowedFft>,
    queues: [HopQueue; TRACE_COUNT],
    levels: [SpectrumLevelBuffers; TRACE_COUNT],
    a_weighting_db: Vec<f32>,
}

impl SpectrumProcessor {
    pub fn new(config: SpectrumConfig) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    pub fn config(&self) -> SpectrumConfig {
        self.config
    }

    pub(in crate::visuals) fn snapshot(&self) -> &SpectrumSnapshot {
        &self.snapshot
    }

    pub fn reset_audio(&mut self) {
        if self.fft.is_some() {
            self.reset_level_buffers();
        }
        self.queues.iter_mut().for_each(HopQueue::clear);
    }

    fn prepare(&mut self) {
        if self.fft.is_none() {
            self.rebuild_fft();
        }
    }

    pub(in crate::visuals) fn has_buffered_signal(&self) -> bool {
        self.queues.iter().any(HopQueue::has_signal)
    }

    fn rebuild_fft(&mut self) {
        let fft_size = self.config.fft_size.get();
        self.fft = Some(WindowedFft::new(self.config.window, fft_size, fft_size));
        self.queues = std::array::from_fn(|_| HopQueue::new(DcHistory::new(fft_size)));
        self.reset_buffers();
    }

    fn reset_buffers(&mut self) {
        let fft_size = self.config.fft_size.get();
        let bins = fft_size / 2 + 1;
        let bin_hz = self.config.sample_rate.hz() / fft_size as f32;
        (self.snapshot.frequency_bins, self.a_weighting_db) = (0..bins)
            .map(|bin| {
                let frequency = bin as f32 * bin_hz;
                (frequency, a_weight(frequency))
            })
            .unzip();
        self.reset_audio();
    }

    // Tilt lifts levels from below the floor into view, so capture reaches that far under it.
    fn capture_floor(&self) -> f32 {
        let span = tilt_span(&self.snapshot.frequency_bins);
        let tilt = self.config.tilt_db.get();
        let lift = span
            .map(|frequency| tilt * tilt_octaves(span, frequency))
            .into_iter()
            .fold(0.0, f32::max);
        (self.config.floor_db.get() - lift).max(f32::MIN)
    }

    fn reset_level_buffers(&mut self) {
        let bins = self.config.fft_size.get() / 2 + 1;
        let floor = self.capture_floor();
        self.snapshot.floor_db = floor;
        for db in self.snapshot.traces.iter_mut().flatten() {
            db.clear();
            db.resize(bins, floor);
        }
        self.levels = Default::default();
        self.update_state_floor();
    }

    fn update_state_floor(&mut self) {
        let state_floor = smoothing_state_floor(&self.a_weighting_db, self.capture_floor());
        for levels in &mut self.levels {
            levels.state_floor = state_floor;
        }
    }

    fn averaging(&self) -> AveragingMode {
        if self.config.hold {
            AveragingMode::PeakHold {
                decay_per_second: Finite::must(0.0),
            }
        } else {
            self.config.averaging
        }
    }

    fn sources(&self) -> [Channel; TRACE_COUNT] {
        [self.config.source, self.config.secondary_source]
    }

    fn active_traces(&self) -> [bool; TRACE_COUNT] {
        let [primary, secondary] = self.sources();
        let slots = trace_slots(primary, secondary);
        std::array::from_fn(|trace| slots.contains(&Some(trace)))
    }

    fn process_ready_windows(&mut self) -> bool {
        let fft_size = self.config.fft_size.get();
        let hop = self.config.hop_size.get();
        let bins = fft_size / 2 + 1;
        let floor = self.capture_floor();
        let dt_seconds = hop as f32 / self.config.sample_rate.hz();
        let active = self.active_traces();
        debug_assert_eq!(self.a_weighting_db.len(), bins);

        let traces = || (0..TRACE_COUNT).filter(|&trace| active[trace]);
        let windows = traces()
            .map(|trace| {
                self.queues[trace]
                    .len()
                    .checked_sub(fft_size)
                    .map_or(0, |extra| extra / hop + 1)
            })
            .min()
            .unwrap_or(0);
        let mut skipped = 0;
        // Without averaging only the newest window shows.
        if self.averaging() == AveragingMode::None {
            skipped = windows.saturating_sub(1);
            traces().for_each(|trace| self.queues[trace].advance(skipped * hop));
        }
        for remaining in (0..windows - skipped).rev() {
            traces().for_each(|trace| {
                self.process_trace_window(trace, dt_seconds, floor, remaining == 0);
            });
        }

        if windows > 0 {
            self.snapshot.floor_db = floor;
            self.snapshot.elapsed = windows as f32 * dt_seconds;
        }
        windows > 0
    }

    fn process_trace_window(&mut self, trace: usize, dt_seconds: f32, floor: f32, publish: bool) {
        let mode = self.averaging();
        let fft = self.fft.as_mut().expect("spectrum FFT prepared");
        self.levels[trace].update_outputs(
            mode,
            fft.powers(&mut self.queues[trace]),
            publish.then_some(&mut self.snapshot.traces[trace]),
            &self.a_weighting_db,
            dt_seconds,
            floor,
        );
        self.queues[trace].advance(self.config.hop_size.get());
    }

    pub fn process_block(&mut self, block: &AudioBlock<'_>) -> Option<&SpectrumSnapshot> {
        if block.sample_rate != self.config.sample_rate {
            self.update_config(SpectrumConfig {
                sample_rate: block.sample_rate,
                ..self.config
            });
        }

        self.prepare();
        self.push_sources(block);

        self.process_ready_windows().then_some(&self.snapshot)
    }

    fn push_sources(&mut self, block: &AudioBlock<'_>) {
        let (sources, active) = (self.sources(), self.active_traces());
        for ((queue, source), active) in self.queues.iter_mut().zip(sources).zip(active) {
            if active {
                queue.push(block.projected_frames(source));
            }
        }
    }

    pub fn update_config(&mut self, config: SpectrumConfig) {
        let old = self.config;
        self.config = config;
        if self.fft.is_none() {
            return;
        }
        if old.fft_size != config.fft_size || old.window != config.window {
            self.rebuild_fft();
        } else if old.sample_rate != config.sample_rate
            || old.hop_size != config.hop_size
            || old.source != config.source
            || old.secondary_source != config.secondary_source
        {
            self.reset_buffers();
        } else if std::mem::discriminant(&old.averaging)
            != std::mem::discriminant(&config.averaging)
        {
            self.reset_level_buffers();
        } else if old.floor_db != config.floor_db || old.tilt_db != config.tilt_db {
            self.update_state_floor();
        }
    }
}

#[derive(Default)]
struct SpectrumLevelBuffers {
    // An f32 average stalls short of its target once each step falls under half an ulp.
    smoothed_power: Vec<f64>,
    state_floor: f32,
}

fn smoothing_state_floor(weighting_db: &[f32], floor: f32) -> f32 {
    // Positive weighting can lift raw power from below the floor into view.
    let headroom_db = weighting_db.iter().copied().fold(0.0_f32, f32::max);
    db_to_power(floor - headroom_db).max(f32::MIN_POSITIVE)
}

impl SpectrumLevelBuffers {
    fn update_outputs(
        &mut self,
        mode: AveragingMode,
        powers: &mut [f32],
        outputs: Option<&mut [Vec<f32>; WEIGHTING_COUNT]>,
        weighting_db: &[f32],
        dt_seconds: f32,
        floor: f32,
    ) {
        debug_assert_eq!(weighting_db.len(), powers.len());
        // The first hop after a reset seeds the state.
        if self.smoothed_power.is_empty() && mode != AveragingMode::None {
            self.smoothed_power
                .extend(powers.iter().map(|&power| f64::from(power)));
        }
        let state_floor = f64::from(self.state_floor);
        match mode {
            // A released hold leaves peaks that the next one must not start from.
            AveragingMode::None => self.smoothed_power.clear(),
            AveragingMode::Exponential { time_constant } => {
                let weight = f64::from(smoothing_weight(dt_seconds, time_constant.get()));
                for (avg, power) in self.smoothed_power.iter_mut().zip(powers.iter_mut()) {
                    let target = f64::from(*power);
                    *avg += weight * (target - *avg);
                    if *avg < state_floor && target < state_floor {
                        *avg = 0.0;
                    }
                    *power = *avg as f32;
                }
            }
            AveragingMode::PeakHold { decay_per_second } => {
                let decay = f64::from(db_to_power(-decay_per_second.get().max(0.0) * dt_seconds));
                for (hold, power) in self.smoothed_power.iter_mut().zip(powers.iter_mut()) {
                    *hold = (*hold * decay).max(f64::from(*power));
                    if *hold < state_floor {
                        *hold = 0.0;
                    }
                    *power = *hold as f32;
                }
            }
        }
        let Some([weighted_out, raw_out]) = outputs else {
            return;
        };
        debug_assert!(weighted_out.len() == powers.len() && raw_out.len() == powers.len());
        let bins = powers
            .iter()
            .zip(weighting_db)
            .zip(raw_out)
            .zip(weighted_out);
        for (((&power, &weight), raw), weighted) in bins {
            let db = power_to_db(power, f32::NEG_INFINITY);
            (*raw, *weighted) = (db.max(floor), (db + weight).max(floor));
        }
    }
}

// The lowest and highest non-DC bins.
pub(super) fn tilt_span(bins: &[f32]) -> [f32; 2] {
    [bins[1], bins[bins.len() - 1]]
}

// Octaves above the tilt's pivot. Frequencies outside the span tilt as its nearest end does.
pub(super) fn tilt_octaves([lowest, highest]: [f32; 2], frequency: f32) -> f32 {
    (frequency.clamp(lowest, highest) / TILT_PIVOT_HZ).log2()
}

pub(super) fn a_weight(freq_hz: f32) -> f32 {
    const C1: f64 = 20.598_997 * 20.598_997;
    const C2: f64 = 107.652_65 * 107.652_65;
    const C3: f64 = 737.862_23 * 737.862_23;
    const C4: f64 = 12_194.217 * 12_194.217;

    if freq_hz <= 0.0 {
        return f32::NEG_INFINITY;
    }

    let f = f64::from(freq_hz);
    let f2 = f * f;
    let denom = (f2 + C1) * ((f2 + C2) * (f2 + C3)).sqrt() * (f2 + C4);
    (20.0 * (C4 * f2 * f2 / denom).log10() + 2.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::audio::sine_wave;

    #[test]
    fn config_changes_preserve_snapshots_and_rebuild_fft_only_when_needed() {
        let mut processor = SpectrumProcessor::new(SpectrumConfig {
            fft_size: FftSize::must(128),
            hop_size: NonZeroUsize::new(128).unwrap(),
            floor_db: NegativeDb::must(-1.0),
            secondary_source: Channel::None,
            ..Default::default()
        });
        processor.prepare();
        for resize in [false, true] {
            processor.queues[0].push([0.25, -0.25].into_iter());
            let previous = processor.snapshot.clone();
            let mut config = processor.config();
            if resize {
                config.fft_size = FftSize::must(config.fft_size.get() * 2);
                config.hop_size = config
                    .hop_size
                    .saturating_mul(NonZeroUsize::new(2).unwrap());
                config.tilt_db = Finite::must(-1.0);
            } else {
                config.floor_db = NegativeDb::must(config.floor_db.get().next_down());
                config.tilt_db = Finite::must(1.0);
            }
            processor.update_config(config);
            let tilt = config.tilt_db.get();
            let sample_rate = config.sample_rate.hz();
            let lifted_hz = if tilt > 0.0 {
                sample_rate / 2.0
            } else {
                sample_rate / config.fft_size.get() as f32
            };
            let floor = config.floor_db.get() - tilt * (lifted_hz / 1_000.0).log2();
            assert_eq!(processor.queues[0].len(), if resize { 0 } else { 2 });
            let bins = config.fft_size.get() / 2 + 1;
            if resize {
                assert_eq!(processor.snapshot.floor_db, floor);
                assert!(
                    processor
                        .snapshot
                        .traces
                        .iter()
                        .flatten()
                        .all(|trace| trace.len() == bins && trace.iter().all(|&db| db == floor))
                );
            } else {
                assert_eq!(processor.snapshot.floor_db, previous.floor_db);
                assert_eq!(processor.snapshot.frequency_bins, previous.frequency_bins);
                assert_eq!(processor.snapshot.traces, previous.traces);
            }
            assert_eq!(
                processor.levels[0].state_floor,
                smoothing_state_floor(&processor.a_weighting_db, floor),
            );
            assert!(
                processor
                    .levels
                    .iter()
                    .all(|level| level.smoothed_power.is_empty())
            );
            let snapshot = processor
                .process_block(&AudioBlock::fallback(
                    &vec![0.0; config.fft_size.get()],
                    1,
                    config.sample_rate,
                ))
                .unwrap();
            assert_eq!(snapshot.frequency_bins.len(), bins);
            assert_eq!(snapshot.floor_db, floor);
            assert!(
                snapshot
                    .traces
                    .iter()
                    .flatten()
                    .all(|trace| trace.len() == bins)
            );
        }
    }

    #[test]
    fn configured_sources_drive_their_fft_traces() {
        let sample_rate = SampleRate::must(8);
        let samples: Vec<_> = sine_wave(1.0, 8.0, 8, 1.0)
            .into_iter()
            .zip(sine_wave(2.0, 8.0, 8, 1.0))
            .flat_map(|(left, side)| [left, left - 2.0 * side])
            .collect();

        for (source, expected_bins) in [
            (Channel::Left, [Some(1), Some(2)]),
            (Channel::None, [None, Some(2)]),
        ] {
            let config = SpectrumConfig {
                sample_rate,
                fft_size: FftSize::must(8),
                hop_size: NonZeroUsize::new(8).unwrap(),
                window: WindowKind::Rectangular,
                source,
                secondary_source: Channel::Side,
                ..Default::default()
            };
            let mut processor = SpectrumProcessor::new(config);
            let snapshot = processor
                .process_block(&AudioBlock::fallback(&samples, 2, sample_rate))
                .expect("expected spectrum");

            for (trace, expected_bin) in snapshot.traces.iter().zip(expected_bins) {
                assert_eq!(trace[1].len(), 5);
                for (bin, &actual) in trace[1].iter().enumerate() {
                    let expected = if Some(bin) == expected_bin {
                        0.0
                    } else {
                        config.floor_db.get()
                    };
                    assert!(
                        actual == expected
                            || expected_bin.is_some() && (actual - expected).abs() < 0.01,
                        "{source:?}, bin {bin}: {actual} vs {expected} dBFS"
                    );
                }
            }
        }
    }

    #[test]
    fn averaging_follows_each_audio_hop_and_resets_only_on_mode_changes() {
        use AveragingMode::*;
        let exponential = |retention_per_second: f32| Exponential {
            time_constant: Seconds::must(-1.0 / retention_per_second.ln()),
        };
        let rate = SampleRate::must(8);
        let mut processor = SpectrumProcessor::new(SpectrumConfig {
            sample_rate: rate,
            fft_size: FftSize::must(8),
            hop_size: NonZeroUsize::new(8).unwrap(),
            window: WindowKind::Rectangular,
            floor_db: NegativeDb::must(-100.0),
            ..Default::default()
        });
        let samples: Vec<_> = [1.0, 0.0, 0.5, 0.0]
            .into_iter()
            .flat_map(|amplitude| sine_wave(1.0, 8.0, 8, amplitude))
            .collect();
        for (mode, powers) in [
            (
                PeakHold {
                    decay_per_second: Finite::must(24.0),
                },
                [1.0, 0.0039810717, 0.25, 0.0009952679],
            ),
            (exponential(0.5), [1.0, 0.5, 0.375, 0.1875]),
            (None, [1.0, 0.0, 0.25, 0.0]),
            (exponential(0.75), [1.0, 0.75, 0.625, 0.46875]),
        ] {
            processor.update_config(SpectrumConfig {
                averaging: mode,
                hold: false,
                ..processor.config()
            });
            let reset = processor
                .process_block(&AudioBlock::fallback(&[0.0; 8], 1, rate))
                .unwrap();
            assert_eq!(reset.traces[0][1][1], -100.0, "mode change to {mode:?}");
            for hops in [1, 4] {
                processor.reset_audio();
                for (chunk, expected) in samples.chunks(hops * 8).zip(powers.chunks(hops)) {
                    // Positive tilt keeps the floor of bins below the pivot.
                    processor.update_config(SpectrumConfig {
                        tilt_db: Finite::must(processor.config().tilt_db.get() + 1.0),
                        ..processor.config()
                    });
                    let snapshot = processor
                        .process_block(&AudioBlock::fallback(chunk, 1, rate))
                        .unwrap();
                    let expected = (10.0 * f32::log10(*expected.last().unwrap())).max(-100.0);
                    let actual = snapshot.traces[0][1][1];
                    assert!(
                        (actual - expected).abs() < 1.0e-5,
                        "{mode:?}, {hops} hops: {actual} vs {expected} dB"
                    );
                }
            }
            // A hold keeps every hop's peak, and its release resumes the mode from them.
            processor.reset_audio();
            for (hold, chunk, expected) in [
                (true, &samples[..16], 1.0),
                (false, &samples[8..16], powers[1]),
                (true, &samples[16..], powers[1].max(0.25)),
            ] {
                processor.update_config(SpectrumConfig {
                    hold,
                    ..processor.config()
                });
                let snapshot = processor
                    .process_block(&AudioBlock::fallback(chunk, 1, rate))
                    .unwrap();
                let expected = (10.0 * f32::log10(expected)).max(-100.0);
                let actual = snapshot.traces[0][1][1];
                assert!(
                    (actual - expected).abs() < 1.0e-5,
                    "{mode:?}, hold {hold}: {actual} vs {expected} dB"
                );
            }
            processor.process_block(&AudioBlock::fallback(&samples[..8], 1, rate));
        }
    }

    #[test]
    fn overrange_power_is_finite_and_recovers() {
        for averaging in [
            AveragingMode::None,
            AveragingMode::Exponential {
                time_constant: Seconds::must(0.0),
            },
            AveragingMode::Exponential {
                time_constant: Seconds::must(0.01),
            },
            AveragingMode::PeakHold {
                decay_per_second: Finite::must(1000.0),
            },
        ] {
            for amplitude in [1.0e18, 1.0e20, f32::MAX] {
                let config = SpectrumConfig {
                    fft_size: FftSize::must(128),
                    hop_size: NonZeroUsize::new(128).unwrap(),
                    window: WindowKind::Rectangular,
                    source: Channel::Left,
                    secondary_source: Channel::Right,
                    averaging,
                    ..Default::default()
                };
                let mut processor = SpectrumProcessor::new(config);
                let burst = [amplitude, amplitude, -amplitude, -amplitude].repeat(32);
                let expected_power = 2.0 * f64::from(amplitude).powi(2);
                for _ in 0..2 {
                    let snapshot = processor
                        .process_block(&AudioBlock::fallback(&burst, 1, config.sample_rate))
                        .unwrap();
                    assert!(
                        snapshot
                            .traces
                            .iter()
                            .flatten()
                            .flatten()
                            .all(|db| db.is_finite()),
                        "{averaging:?}, amplitude {amplitude}: non-finite levels"
                    );
                    if expected_power <= f64::from(f32::MAX) {
                        let expected = (10.0 * expected_power.log10()) as f32;
                        for trace in &snapshot.traces {
                            let actual = trace[1][32];
                            assert!(
                                (actual - expected).abs() < 1.0e-4,
                                "{averaging:?}, amplitude {amplitude}: {actual} vs {expected} dB"
                            );
                        }
                    }
                }
                let silence = vec![0.0; config.hop_size.get() * 500];
                let snapshot = processor
                    .process_block(&AudioBlock::fallback(&silence, 1, config.sample_rate))
                    .unwrap();
                assert!(
                    snapshot
                        .traces
                        .iter()
                        .flatten()
                        .flatten()
                        .all(|&db| db == config.floor_db.get()),
                    "{averaging:?}, amplitude {amplitude}: failed to return to the floor"
                );
            }
        }
    }

    #[test]
    fn hops_larger_than_the_fft_are_block_partition_independent() {
        for (channels, source, secondary_source) in [
            (1, Channel::Left, Channel::Side),
            (2, Channel::Left, Channel::Right),
            (2, Channel::None, Channel::Right),
            (2, Channel::Left, Channel::None),
            (2, Channel::Left, Channel::Left),
        ] {
            let samples: Vec<_> = (0..29)
                .flat_map(|i| {
                    [(i as f32 * 0.73).sin(), (i as f32 * 0.37).cos()]
                        .into_iter()
                        .take(channels)
                })
                .collect();
            let config = SpectrumConfig {
                sample_rate: SampleRate::must(32),
                fft_size: FftSize::must(8),
                hop_size: NonZeroUsize::new(16).unwrap(),
                window: WindowKind::Rectangular,
                source,
                secondary_source,
                ..Default::default()
            };
            let mut whole_processor = SpectrumProcessor::new(config);
            let whole = whole_processor
                .process_block(&AudioBlock::fallback(
                    &samples,
                    channels,
                    config.sample_rate,
                ))
                .unwrap();

            let mut partitioned_processor = SpectrumProcessor::new(config);
            let mut partitioned = None;
            for chunk in samples.chunks(channels * 8) {
                partitioned = partitioned_processor
                    .process_block(&AudioBlock::fallback(chunk, channels, config.sample_rate))
                    .cloned()
                    .or(partitioned);
            }
            let partitioned = partitioned.unwrap();

            assert_eq!(
                whole.traces, partitioned.traces,
                "{source:?}/{secondary_source:?}"
            );
        }
    }

    #[test]
    fn smoothing_keeps_only_power_visible_after_weighting() {
        for mode in [
            AveragingMode::Exponential {
                time_constant: Seconds::must(1.0),
            },
            AveragingMode::PeakHold {
                decay_per_second: Finite::must(12.0),
            },
        ] {
            let mut buffers = SpectrumLevelBuffers {
                smoothed_power: vec![f64::from(db_to_power(-101.0)), 0.0],
                state_floor: smoothing_state_floor(&[0.0, 1.2], -100.0),
            };
            let mut outputs = [vec![-100.0; 2], vec![-100.0; 2]];
            for _ in 0..20 {
                buffers.update_outputs(
                    mode,
                    &mut [0.0, db_to_power(-100.5)],
                    Some(&mut outputs),
                    &[0.0, 1.2],
                    1.0,
                    -100.0,
                );
            }
            assert_eq!(buffers.smoothed_power[0], 0.0);
            assert_eq!(outputs[1], [-100.0; 2]);
            assert_eq!(outputs[0][0], -100.0);
            assert!(
                (outputs[0][1] + 99.3).abs() < 1.0e-5,
                "{mode:?}: {outputs:?}"
            );
        }
    }

    #[test]
    fn a_weight_matches_iec_reference_points() {
        let reference_points: &[(f32, f32)] = &[
            (1.0, -148.6),
            (5.0, -93.1),
            (31.5, -39.4),
            (63.0, -26.2),
            (100.0, -19.1),
            (200.0, -10.9),
            (500.0, -3.2),
            (1000.0, 0.0),
            (2000.0, 1.2),
            (4000.0, 1.0),
            (8000.0, -1.1),
            (16000.0, -6.6),
        ];

        for &(freq, expected_db) in reference_points {
            let actual = a_weight(freq);
            let delta = (actual - expected_db).abs();
            assert!(
                delta <= 0.15,
                "A-weight mismatch at {freq} Hz: expected {expected_db} dB, got {actual} dB (delta={delta})"
            );
        }
    }
}
