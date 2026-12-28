// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::time::{ColumnTime, TimeAxis};
use crate::dsp::{AudioBlock, SampleRate};
use crate::util::audio::{
    Channel, DB_FLOOR, DcEstimator, FftSize, HopQueue, RealFftPair, WindowKind, WindowedFft,
    dc_power_scale, kaiser, mean_f32, power_to_db,
};
use crate::visuals::Configurable;
use crate::visuals::options::ScrollSpeed;
use bytemuck::{Pod, Zeroable};
use realfft::{RealFftPlanner, RealToComplex};
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::ops::{AddAssign, Mul, Range};
use std::sync::Arc;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct SpectrogramPoint {
    pub time_offset: f32,
    pub freq_hz: f32,
    pub power: f32,
}

crate::macros::default_struct! {
    #[derive(Debug, Clone, Copy)]
    pub struct SpectrogramConfig {
        pub sample_rate: SampleRate = SampleRate::DEFAULT,
        pub fft_size: FftSize = FftSize::must(DEFAULT_SPECTROGRAM_FFT_SIZE),
        pub scroll_speed: ScrollSpeed = ScrollSpeed::must(187.5),
        pub window: WindowKind = WindowKind::Hann,
        pub source: Channel = Channel::Mid,
        pub history_length: usize,
        pub use_reassignment: bool = true,
        pub use_hilbert: bool,
    }
}

const DEFAULT_SPECTROGRAM_FFT_SIZE: usize = 4096;
// Enough mono samples for the largest preset, including Hilbert up to 192 kHz.
const REBUILD_HISTORY: usize = 32_768;
// Full-column payload budget: classic 1x, reassigned 2x; minimum one column.
pub(super) const SPECTROGRAM_HISTORY_BYTE_BUDGET: usize = 128 * 1024 * 1024;

// Fixed shader-mirrored dB domain; u16 gives ~0.0024 dB/step and permits live history recoloring.
pub(super) const CLASSIC_DB_STORE_LO: f32 = -144.0;
pub(super) const CLASSIC_DB_STORE_HI: f32 = 12.0;
pub(super) const CLASSIC_DB_STORE_RANGE: f32 = CLASSIC_DB_STORE_HI - CLASSIC_DB_STORE_LO;
// Linear-power equivalent of util::audio::DB_FLOOR.
const ANALYSIS_FLOOR_POWER: f32 = 1e-14;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Classic,
    Real,
    Analytic,
}

#[derive(Clone, Copy, PartialEq)]
struct Layout {
    mode: Mode,
    window: WindowKind,
    fft_size: usize,
    edge_bins: usize,
    read_len: usize,
    lookahead: usize,
}

impl SpectrogramConfig {
    fn layout(self) -> Layout {
        let fft_size = self.fft_size.get();
        let (mode, read_len, lookahead) = if !self.use_reassignment {
            (Mode::Classic, fft_size, fft_size / 2)
        } else if self.use_hilbert {
            let reach = hilbert_reach(self.fft_size, self.sample_rate);
            (Mode::Analytic, 4 * (reach + 1), reach)
        } else {
            (Mode::Real, fft_size + 2, 0)
        };
        let edge_bins = if mode == Mode::Analytic {
            self.window.main_lobe_half_width().min((fft_size - 2) / 4)
        } else {
            0
        };
        Layout {
            mode,
            window: self.window,
            fft_size,
            edge_bins,
            read_len,
            lookahead,
        }
    }
}

enum Analysis {
    Classic(WindowedFft),
    Reassigned(Box<Reassignment>),
}

enum ReassignmentFft {
    Real {
        fft: Arc<dyn RealToComplex<f32>>,
        input: Vec<f32>,
    },
    Analytic {
        fft: Arc<dyn Fft<f32>>,
        quadrature: Quadrature,
    },
}

struct Reassignment {
    transform: ReassignmentFft,
    read_len: usize,
    fft_size: usize,
    edge_bins: usize,
    base_window: Vec<f32>,
    derivative_window: Vec<f32>,
    time_weighted_window: Vec<f32>,
    time_support: [f32; 2],
    spectra: Vec<Complex32>,
    scratch: Vec<Complex32>,
    bin_scale: f32,
    power_scale: f32,
}

pub(super) fn pack_classic_db(db: f32) -> u16 {
    const SCALE: f32 = 65535.0 / CLASSIC_DB_STORE_RANGE;
    ((db - CLASSIC_DB_STORE_LO) * SCALE + 0.5) as u16
}

// Correct coherent-gain power for ENBW after splat accumulation.
fn reassigned_power_scale(window: &[f32], fft_size: usize) -> f32 {
    let (sum, sum_squares) = window.iter().fold((0.0, 0.0), |(sum, squares), &x| {
        let x = f64::from(x);
        (sum + x, squares + x * x)
    });
    (sum * sum / (fft_size as f64 * sum_squares)) as f32
}

// Reassigned: (logical pixel offset, Hz, linear power); omit sub-floor bins.
// Classic: packed dB.
#[derive(Debug, PartialEq)]
pub enum SpectrogramColumn {
    Reassigned(Vec<SpectrogramPoint>),
    Classic(Vec<u16>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ColumnKind {
    Reassigned,
    Classic,
}

impl SpectrogramColumn {
    pub(super) fn kind(&self) -> ColumnKind {
        match self {
            Self::Reassigned(_) => ColumnKind::Reassigned,
            Self::Classic(_) => ColumnKind::Classic,
        }
    }

    pub(super) fn is_quiescent(&self) -> bool {
        match self {
            Self::Reassigned(points) => points.is_empty(),
            Self::Classic(levels) => levels
                .iter()
                .all(|level| *level == pack_classic_db(DB_FLOOR)),
        }
    }
}

pub(super) fn col_byte_stride(kind: ColumnKind, points: u32) -> u64 {
    match kind {
        ColumnKind::Reassigned => u64::from(points) * size_of::<SpectrogramPoint>() as u64,
        ColumnKind::Classic => u64::from(points).div_ceil(2) * 4,
    }
}

// Columns past the view that keep evicted splats off it (render.rs image_start).
const REASSIGNED_HISTORY_MARGIN: usize = 2;

pub(super) fn history_columns(kind: ColumnKind, points: u32, requested: usize) -> u32 {
    let affordable = SPECTROGRAM_HISTORY_BYTE_BUDGET
        * (1 + usize::from(kind == ColumnKind::Reassigned))
        / col_byte_stride(kind, points).max(1) as usize;
    let margin = REASSIGNED_HISTORY_MARGIN * usize::from(kind == ColumnKind::Reassigned);
    let requested = requested.max(1).saturating_add(margin);
    requested.min(affordable.max(1)) as u32
}

pub struct SpectrogramUpdate {
    pub fft_size: usize,
    pub points_per_column: usize,
    pub(super) time: TimeAxis,
    pub sample_rate: SampleRate,
    pub ring_capacity: u32,
    // Columns that delayed presentation can hold past the live edge.
    pub scroll_margin: usize,
    pub reset: bool,
    pub reassigned_power_scale: f32,
    pub reassigned_window: usize,
    pub new_columns: Vec<SpectrogramColumn>,
}

#[derive(Default)]
pub struct SpectrogramProcessor {
    config: SpectrogramConfig,
    analysis: Option<(Layout, Analysis)>,
    dc: DcEstimator,
    audio: HopQueue,
    time: TimeAxis,
}

impl SpectrogramProcessor {
    pub fn new(cfg: SpectrogramConfig) -> Self {
        Self {
            config: cfg,
            ..Self::default()
        }
    }

    pub fn reset_audio(&mut self) {
        self.audio.clear();
        self.time.reset();
    }

    pub(in crate::visuals) fn has_buffered_signal(&self) -> bool {
        self.audio.has_signal()
    }

    fn push_audio(&mut self, block: &AudioBlock<'_>) -> (usize, bool) {
        let config = self.config;
        let frames = block.frame_count();
        self.time
            .push(frames, config.scroll_speed.ticks(block.sample_rate));
        let layout = config.layout();
        let history = REBUILD_HISTORY.max(layout.read_len).max(self.dc.history());
        let available = self
            .audio
            .push(block.projected_frames(config.source), history);

        let switch = self
            .analysis
            .as_ref()
            .is_none_or(|(active, _)| *active != layout)
            && (self.time.columns == 0 || available >= layout.read_len);
        if switch {
            let dc_windows = if layout.mode == Mode::Analytic { 1 } else { 4 };
            self.dc.set_len(dc_windows * layout.read_len);
            self.audio.keep_last(layout.read_len - 1 + frames);
            let analysis = if layout.mode == Mode::Classic {
                Analysis::Classic(WindowedFft::new(layout.window, layout.fft_size))
            } else {
                Analysis::Reassigned(Box::new(Reassignment::new(layout)))
            };
            self.analysis = Some((layout, analysis));
        }
        (available, switch || self.time.columns == 0)
    }

    pub fn process_block(&mut self, block: &AudioBlock<'_>) -> Option<SpectrogramUpdate> {
        self.set_config_field(|config| &mut config.sample_rate, block.sample_rate);
        let (available, reset) = self.push_audio(block);
        let (layout, analysis) = self.analysis.as_mut().unwrap();
        let read_len = layout.read_len;
        let extra = self.audio.len().checked_sub(read_len)?;
        let end = self.time.frame - layout.lookahead as u64;
        let points_per_column = layout.fft_size / 2 + 1 + 2 * layout.edge_bins;
        let (kind, scale, window) = match analysis {
            Analysis::Classic(_) => (ColumnKind::Classic, 1.0, 0),
            Analysis::Reassigned(r) => (ColumnKind::Reassigned, r.power_scale, r.base_window.len()),
        };
        let scroll_margin = self.config.scroll_speed.batch_columns(block.sample_rate);
        let requested = self.config.history_length.saturating_add(scroll_margin);
        let capacity = history_columns(kind, points_per_column as u32, requested);
        if reset {
            self.time.restart_at(end - extra as u64);
        }
        let ready = self.time.advance(end, capacity, available);
        let new_columns = ready
            .map(|index| {
                let time = self.time.column(index);
                self.audio.keep_last(read_len + (end - time.frame) as usize);
                if !self.audio.has_signal() {
                    return match analysis {
                        Analysis::Classic(_) => SpectrogramColumn::Classic(Vec::new()),
                        Analysis::Reassigned(_) => SpectrogramColumn::Reassigned(Vec::new()),
                    };
                }
                let (samples, context) = self.audio.window(read_len);
                let dc = self.dc.estimate(context, read_len);
                match analysis {
                    Analysis::Classic(fft) => SpectrogramColumn::Classic(
                        fft.powers(samples, dc)
                            .iter()
                            .map(|&power| pack_classic_db(power_to_db(power, DB_FLOOR)))
                            .collect(),
                    ),
                    Analysis::Reassigned(r) => {
                        let points = r.column(samples, dc, time, block.sample_rate);
                        SpectrogramColumn::Reassigned(points)
                    }
                }
            })
            .collect();
        // The next endpoint can be just one sample away, even after a long hop.
        self.audio.keep_last(read_len - 1);
        Some(SpectrogramUpdate {
            fft_size: layout.fft_size,
            points_per_column,
            time: self.time.clone(),
            sample_rate: block.sample_rate,
            ring_capacity: capacity,
            scroll_margin,
            reset,
            reassigned_power_scale: scale,
            reassigned_window: window,
            new_columns,
        })
    }
}

impl Configurable for SpectrogramProcessor {
    type Config = SpectrogramConfig;

    fn config(&self) -> SpectrogramConfig {
        self.config
    }

    fn update_config(&mut self, cfg: SpectrogramConfig) {
        if self.config.sample_rate != cfg.sample_rate || self.config.source != cfg.source {
            self.reset_audio();
        }
        self.config = cfg;
    }
}

impl Reassignment {
    fn new(layout: Layout) -> Self {
        let fft_size = layout.fft_size;
        let window = layout.window.coefficients(fft_size);
        let mut bin_scale = dc_power_scale(&window);
        let (transform, bins, scratch_len) = if layout.mode == Mode::Analytic {
            let fft = FftPlanner::new().plan_fft_forward(fft_size);
            let scratch_len = fft.get_inplace_scratch_len();
            let transform = ReassignmentFft::Analytic {
                fft,
                quadrature: Quadrature::new(layout.lookahead),
            };
            (transform, fft_size, scratch_len)
        } else {
            bin_scale *= 4.0;
            let fft = RealFftPlanner::new().plan_fft_forward(fft_size);
            let scratch_len = fft.get_scratch_len();
            let input = fft.make_input_vec();
            (
                ReassignmentFft::Real { fft, input },
                fft_size / 2 + 1,
                scratch_len,
            )
        };
        let h = |tap: usize| window.get(tap.wrapping_sub(2)).copied().unwrap_or(0.0);
        let (base_window, derivative_window): (Vec<_>, Vec<_>) = (0..fft_size + 2)
            .map(|n| {
                let [a, b, c] = [n, n + 1, n + 2].map(h);
                (0.25 * (a + c) + 0.5 * b, 0.5 * (a - c))
            })
            .unzip();
        let (time_weighted_window, time_support) = compute_time_weighted(&base_window);
        Self {
            fft_size,
            read_len: layout.read_len,
            transform,
            edge_bins: layout.edge_bins,
            power_scale: reassigned_power_scale(&base_window, fft_size),
            bin_scale,
            spectra: vec![Complex32::ZERO; bins * 3],
            scratch: vec![Complex32::ZERO; scratch_len],
            base_window,
            derivative_window,
            time_weighted_window,
            time_support,
        }
    }

    fn column(
        &mut self,
        audio: &[f32],
        dc: Option<f32>,
        time: ColumnTime<'_>,
        rate: SampleRate,
    ) -> Vec<SpectrogramPoint> {
        let dc = dc.unwrap_or_else(|| mean_f32(&audio[..self.read_len]));
        self.compute_spectra(audio, dc, time.frame);
        let len = self.base_window.len();
        // Steady scrolling needs no per-bin speed lookup.
        match time.linear_offsets(len) {
            Some(offset) => self.points(rate, offset),
            None => self.points(rate, |t| time.offset(len, t)),
        }
    }

    fn compute_spectra(&mut self, audio: &[f32], dc: f32, frame: u64) {
        let windows = [
            &self.base_window,
            &self.derivative_window,
            &self.time_weighted_window,
        ];
        let bins = self.spectra.len() / 3;
        let outputs = self.spectra.chunks_exact_mut(bins);
        match &mut self.transform {
            ReassignmentFft::Real { fft, input } => {
                for (window, output) in windows.into_iter().zip(outputs) {
                    apply_window(audio.iter().map(|&re| re - dc), window, input);
                    fft.process_with_scratch(input, output, &mut self.scratch)
                        .expect("internally sized FFT buffers");
                }
            }
            ReassignmentFft::Analytic { fft, quadrature } => {
                let end = self.read_len - quadrature.reach;
                let taps = end - self.base_window.len()..end;
                let imag = quadrature.window(audio, frame, taps.clone());
                let analytic = std::iter::zip(&audio[taps], imag)
                    .map(|(&re, &im)| Complex32::new(re - dc, im));
                for (window, output) in windows.into_iter().zip(outputs) {
                    apply_window(analytic.clone(), window, output);
                }
                fft.process_with_scratch(&mut self.spectra, &mut self.scratch);
            }
        }
    }

    fn points(&self, rate: SampleRate, offset: impl Fn(f32) -> f32) -> Vec<SpectrogramPoint> {
        let sample_rate = rate.hz();
        let bin_hz = sample_rate / self.fft_size as f32;
        let max_hz = sample_rate * 0.5;
        let inv_2pi = sample_rate / core::f32::consts::TAU;
        let mut points = Vec::new();
        let bins = self.spectra.len() / 3;
        let (spectrum, auxiliary) = self.spectra.split_at(bins);
        let (derivative, weighted) = auxiliary.split_at(bins);
        let [earliest, latest] = self.time_support;

        let edge = self.edge_bins as isize;
        let nyquist = (self.fft_size / 2) as isize;
        let edge_reach = 2.0 * edge as f32 * bin_hz;
        for k in -edge..=nyquist + edge {
            let i = if k < 0 { k + self.fft_size as isize } else { k } as usize;
            let base = spectrum[i];
            let pow = base.norm_sqr();
            let scaled_power = pow * self.bin_scale;
            if scaled_power < ANALYSIS_FLOOR_POWER {
                continue;
            }

            let inv_pow = 1.0 / pow;
            let time = (weighted[i] * base.conj()).re * inv_pow;
            if !(earliest..=latest).contains(&time) {
                continue;
            }
            let x = 0.5 * (derivative[i] * base.conj()).im * inv_pow;
            let d_omega = 2.0
                * if x.abs() < 0.02 {
                    x - x * x * x * (1.0 / 3.0)
                } else {
                    x.atan()
                };
            let freq_hz = k as f32 * bin_hz + d_omega * inv_2pi;
            if !(freq_hz > 0.0 && max_hz - freq_hz > 0.0)
                || (k < 0 && freq_hz > edge_reach)
                || (k > nyquist && max_hz - freq_hz > edge_reach)
            {
                continue;
            }

            if points.is_empty() {
                points.reserve((nyquist + 2 * edge + 1) as usize);
            }
            points.push(SpectrogramPoint {
                time_offset: offset(time),
                freq_hz,
                power: scaled_power,
            });
        }

        points
    }
}

pub(crate) fn hilbert_reach(fft_size: FftSize, sample_rate: SampleRate) -> usize {
    let window = fft_size.get();
    let target =
        sample_rate.hz() / SampleRate::DEFAULT.hz() * (DEFAULT_SPECTROGRAM_FFT_SIZE / 2) as f32;
    let half = (target as usize).clamp(window.div_ceil(2), 2 * window);
    half - 1
}

struct Quadrature {
    fft: RealFftPair,
    reach: usize,
    gains: Vec<f32>,
    values: Vec<f32>,
    start: u64,
}

impl Quadrature {
    fn new(reach: usize) -> Self {
        let half = reach + 1;
        let needed = 2 * reach + half.div_ceil(8);
        let lengths = [2, 6, 18].map(|n| needed.div_ceil(n).next_power_of_two() * n);
        let len = lengths.into_iter().fold(usize::MAX, usize::min);
        let mut fft = RealFftPair::new(len);
        let kernel = fft.signal();
        for tap in (1..half).step_by(2) {
            let taper = kaiser(8.0, tap as f64 / half as f64);
            let value = (taper / (core::f64::consts::PI * tap as f64)) as f32;
            kernel[tap] = value;
            kernel[len - tap] = -value;
        }
        let gains = fft
            .forward()
            .iter()
            .map(|bin| 2.0 * bin.im / len as f32)
            .collect();
        Self {
            fft,
            reach,
            gains,
            values: Vec::new(),
            start: 0,
        }
    }

    fn window(&mut self, audio: &[f32], frame: u64, taps: Range<usize>) -> &[f32] {
        let first = frame - taps.len() as u64;
        let stale = (first - self.start).min(self.values.len() as u64) as usize;
        let mut next = taps.start + self.values.len() - stale;
        if next >= taps.end {
            return &self.values[stale..][..taps.len()];
        }
        self.values.drain(..stale);
        self.start = first;
        let (fft, end) = (&mut self.fft, audio.len() - self.reach);
        while next < end {
            let count = (end - next).min(fft.len() - 2 * self.reach);
            let input = &audio[next - self.reach..next + count + self.reach];
            let (block, padding) = fft.signal().split_at_mut(input.len());
            block.copy_from_slice(input);
            padding.fill(0.0);
            let spectrum = fft.forward();
            for (bin, &gain) in spectrum.iter_mut().zip(&self.gains) {
                *bin = Complex32::new(-bin.im * gain, bin.re * gain);
            }
            let nyquist = spectrum.len() - 1;
            (spectrum[0], spectrum[nyquist]) = (Complex32::ZERO, Complex32::ZERO);
            self.values
                .extend_from_slice(&fft.inverse()[self.reach..][..count]);
            next += count;
        }
        &self.values[..taps.len()]
    }
}

fn apply_window<T: AddAssign + Mul<f32, Output = T>>(
    samples: impl Iterator<Item = T>,
    window: &[f32],
    output: &mut [T],
) {
    let mut windowed = samples.zip(window).map(|(sample, &weight)| sample * weight);
    for (out, value) in output.iter_mut().zip(windowed.by_ref()) {
        *out = value;
    }
    for (out, value) in output.iter_mut().zip(windowed) {
        *out += value;
    }
}

fn compute_time_weighted(weights: &[f32]) -> (Vec<f32>, [f32; 2]) {
    let center = weights.len() as f32 * 0.5;
    let weighted = weights
        .iter()
        .enumerate()
        .map(|(i, &weight)| (i as f32 - center) * weight)
        .collect();
    let first = weights.iter().position(|&w| w != 0.0).unwrap_or(0) as f32;
    let last = weights.iter().rposition(|&w| w != 0.0).unwrap_or(0) as f32;
    (weighted, [first - center - 0.5, last - center + 0.5])
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::util::audio::{sine_wave, white_noise};
    use std::assert_matches;

    pub fn feed(processor: &mut SpectrogramProcessor, samples: &[f32]) -> SpectrogramUpdate {
        let rate = processor.config().sample_rate;
        processor
            .process_block(&AudioBlock::fallback(samples, 1, rate))
            .expect("expected snapshot")
    }

    pub fn process_samples(cfg: SpectrogramConfig, samples: &[f32]) -> SpectrogramUpdate {
        feed(&mut SpectrogramProcessor::new(cfg), samples)
    }

    fn process_sine(cfg: SpectrogramConfig, freq: f32, samples: usize) -> SpectrogramUpdate {
        process_samples(cfg, &sine_wave(freq, cfg.sample_rate.hz(), samples, 1.0))
    }

    fn cfg(fft_size: usize, speed: f32, use_reassignment: bool) -> SpectrogramConfig {
        SpectrogramConfig {
            fft_size: FftSize::must(fft_size),
            scroll_speed: ScrollSpeed::must(speed),
            history_length: 4,
            use_reassignment,
            ..Default::default()
        }
    }

    pub fn modes(size: usize, speed: f32) -> [SpectrogramConfig; 3] {
        let real = cfg(size, speed, true);
        let mut analytic = real;
        analytic.use_hilbert = true;
        [cfg(size, speed, false), real, analytic]
    }

    fn peak_point(points: &[SpectrogramPoint]) -> &SpectrogramPoint {
        points
            .iter()
            .filter(|p| p.power > ANALYSIS_FLOOR_POWER)
            .max_by(|a, b| a.power.total_cmp(&b.power))
            .expect("expected non-sentinel point")
    }

    fn classic_mags(col: &SpectrogramColumn) -> &[u16] {
        match col {
            SpectrogramColumn::Classic(v) => v,
            SpectrogramColumn::Reassigned(_) => panic!("expected classic column"),
        }
    }

    pub fn reassigned_points(col: &SpectrogramColumn) -> &Vec<SpectrogramPoint> {
        match col {
            SpectrogramColumn::Reassigned(v) => v,
            SpectrogramColumn::Classic(_) => panic!("expected reassigned column"),
        }
    }

    #[test]
    fn classic_db_packing_rounds_to_nearest_code() {
        let step = CLASSIC_DB_STORE_RANGE / 65535.0;
        for (db, expected) in [
            (CLASSIC_DB_STORE_LO + step * 1234.49, 1234),
            (CLASSIC_DB_STORE_LO + step * 1234.50, 1235),
            (CLASSIC_DB_STORE_LO, 0),
            (CLASSIC_DB_STORE_LO - 1.0, 0),
            (CLASSIC_DB_STORE_HI, u16::MAX),
            (CLASSIC_DB_STORE_HI + 1.0, u16::MAX),
            (f32::NEG_INFINITY, 0),
            (f32::INFINITY, u16::MAX),
            (f32::NAN, 0),
        ] {
            assert_eq!(pack_classic_db(db), expected, "{db:?}");
        }
    }

    #[test]
    fn switching_analysis_modes_rebuilds_the_active_buffers() {
        let mut p = SpectrogramProcessor::new(cfg(64, 3000.0, true));
        let samples = sine_wave(6000.0, SampleRate::DEFAULT.hz(), 512, 1.0);
        for (hilbert, audio, delay) in [(false, &samples[..66], 0), (true, &samples[66..], 127)] {
            p.set_config_field(|c| &mut c.use_hilbert, hilbert);
            let update = feed(&mut p, audio);
            assert!(update.reset);
            assert_eq!(update.time.display_offset(0.0), delay as f64 / 16.0);
            let points = reassigned_points(&update.new_columns[0]);
            assert!((peak_point(points).freq_hz - 6000.0).abs() < 0.01);
            let power = points.iter().map(|p| p.power).sum::<f32>() * update.reassigned_power_scale;
            assert!((power - 1.0).abs() < 0.01, "deposited {power} power");
        }
        p.set_config_field(|c| &mut c.use_reassignment, false);
        let classic = feed(&mut p, &samples[..64]);
        assert!(classic.reset);
        assert_matches!(classic.new_columns[0], SpectrogramColumn::Classic(_));
        p.set_config_field(|c| &mut c.use_hilbert, false);
        assert!(!feed(&mut p, &samples[..16]).reset);
    }

    #[test]
    fn detects_sine_frequency_peak() {
        let cfg = cfg(1024, 93.75, false);
        let freq = 200.0 * cfg.sample_rate.hz() / cfg.fft_size.get() as f32;
        let update = process_sine(cfg, freq, 2048);
        let mags = classic_mags(update.new_columns.last().unwrap());
        let (idx, _) = mags.iter().enumerate().max_by_key(|&(_, db)| db).unwrap();

        assert_eq!(mags.len(), cfg.fft_size.get() / 2 + 1);
        assert_eq!(idx, 200);
        assert!(mags[idx] >= pack_classic_db(-0.01));
    }

    #[test]
    fn configured_sources_match_projected_input() {
        let mono = sine_wave(3000.0, SampleRate::DEFAULT.hz(), 640, 1.0);
        let stereo: Vec<_> = mono
            .iter()
            .flat_map(|&sample| [sample, -0.5 * sample])
            .collect();

        for config in modes(64, 3000.0) {
            for (source, mono_gain, stereo_gain) in [
                (Channel::Left, 1.0, 1.0),
                (Channel::Right, 1.0, -0.5),
                (Channel::Mid, 1.0, 0.25),
                (Channel::Side, 0.0, 0.75),
                (Channel::None, 0.0, 0.0),
            ] {
                for (channels, samples, gain) in [
                    (1, mono.as_slice(), mono_gain),
                    (2, stereo.as_slice(), stereo_gain),
                ] {
                    let projected: Vec<_> = mono.iter().map(|sample| sample * gain).collect();
                    let expected = process_samples(config, &projected);
                    let mut processor =
                        SpectrogramProcessor::new(SpectrogramConfig { source, ..config });
                    let actual = processor
                        .process_block(&AudioBlock::fallback(samples, channels, config.sample_rate))
                        .expect("expected snapshot");

                    assert_eq!(
                        actual.new_columns, expected.new_columns,
                        "{source:?}, {channels} channels"
                    );
                }
            }
        }
    }

    #[test]
    fn source_changes_discard_pending_audio_and_reset_history() {
        let samples: Vec<_> = sine_wave(3000.0, SampleRate::DEFAULT.hz(), 640, 1.0)
            .into_iter()
            .flat_map(|sample| [sample, 0.0])
            .collect();
        let block = AudioBlock::fallback(&samples, 2, SampleRate::DEFAULT);

        for speed in [3000.0, 187.5] {
            for mut config in modes(64, speed) {
                let mut processor = SpectrogramProcessor::new(config);
                assert!(processor.process_block(&block).unwrap().reset);
                assert!(processor.has_buffered_signal());

                config.history_length += 1;
                processor.update_config(config);
                assert!(!processor.process_block(&block).unwrap().reset);

                config.source = Channel::Right;
                processor.update_config(config);
                assert_eq!(processor.audio.len(), 0);
                assert!(!processor.has_buffered_signal());

                let update = processor
                    .process_block(&block)
                    .expect("expected new source snapshot");
                assert!(update.reset);
                assert!(
                    update
                        .new_columns
                        .iter()
                        .all(SpectrogramColumn::is_quiescent)
                );
            }
        }
    }

    #[test]
    fn retained_history_matches_full_suffix() {
        let mut config = cfg(64, 3000.0, false);
        let samples = white_noise(512);
        config.history_length = 32;
        let full = process_samples(config, &samples).new_columns;
        config.history_length = 3;
        let mut p = SpectrogramProcessor::new(config);
        let capped = feed(&mut p, &samples);
        // The view, and the 16 columns one audio batch spans.
        let suffix = full.last_chunk::<{ 3 + 16 }>().unwrap();
        assert_eq!(capped.time.columns, 29);
        assert_ne!(full[0], suffix[0]);
        assert_eq!(capped.new_columns, *suffix);

        // Widening past an evicted speed segment must not replay it.
        for (speed, frames) in [(960.0, 40_000), (1000.0, 256)] {
            p.set_config_field(|c| &mut c.scroll_speed, ScrollSpeed::must(speed));
            feed(&mut p, &vec![0.0; frames]);
        }
        p.set_config_field(|c| &mut c.history_length, 4096);
        assert_eq!(feed(&mut p, &[0.0; 480]).new_columns.len(), 10);
    }

    #[test]
    fn fractional_hops_larger_than_the_window_are_block_partition_independent() {
        let cfg = SpectrogramConfig {
            sample_rate: SampleRate::must(44_100),
            ..cfg(64, 200.0, false)
        };
        let samples = white_noise(726);
        let whole = process_samples(cfg, &samples).new_columns;
        let mut processor = SpectrogramProcessor::new(cfg);
        let mut start = 0;
        // A 220.5-frame hop closes on the first whole sample; classic timestamps the center.
        for (i, end) in [64, 285, 505, 726].into_iter().enumerate() {
            let snap = feed(&mut processor, &samples[start..end]);
            assert_eq!(snap.time.column(i as u64).frame + 32, end as u64);
            assert_eq!(snap.new_columns, whole[i..=i]);
            start = end;
        }
    }

    #[test]
    fn classic_retention_budget_uses_packed_column_width() {
        let points = 16_384_u32 / 2 + 1;
        let packed_stride = points.div_ceil(2) as usize * size_of::<u32>();
        assert_eq!(
            history_columns(ColumnKind::Classic, points, u32::MAX as usize),
            (SPECTROGRAM_HISTORY_BYTE_BUDGET / packed_stride) as u32
        );
        assert_eq!(history_columns(ColumnKind::Classic, 100_000_000, 1), 1);
    }

    #[test]
    fn fft_changes_keep_scrolling_and_switch_on_the_first_full_window() {
        for config in modes(1024, 187.5) {
            let mut large = config;
            large.fft_size = FftSize::must(16384);
            let mut p = SpectrogramProcessor::new(config);
            let first = config.layout().read_len;
            let full = large.layout().read_len;
            let samples = white_noise(full + 384);
            feed(&mut p, &samples[..first]);
            p.update_config(large);
            for chunk in samples[first..full - 256].chunks(256) {
                let snap = feed(&mut p, chunk);
                assert!(!snap.reset);
                assert_eq!((snap.fft_size, snap.new_columns.len()), (1024, 1));
            }
            let switched = feed(&mut p, &samples[full - 256..full]);
            assert!(switched.reset);
            assert_eq!(switched.fft_size, 16384);
            let expected = process_samples(p.config(), &samples[..full]);
            assert_eq!(switched.new_columns, expected.new_columns);

            p.update_config(config);
            let small = feed(&mut p, &samples[full..=full]);
            assert_eq!(small.fft_size, 1024);
            if !config.use_reassignment {
                let expected = process_samples(config, &samples[1..=full]).new_columns;
                assert_eq!(small.new_columns, *expected.last_chunk::<1>().unwrap());
            }
            feed(&mut p, &samples[full + 1..full + 256]);
            p.update_config(large);
            p.set_config_field(|c| &mut c.scroll_speed, ScrollSpeed::must(375.0));
            let warm = feed(&mut p, &samples[full + 256..]);
            assert!(warm.reset);
            assert_eq!((warm.fft_size, warm.new_columns.len()), (16384, 1));
            let age = 2.0 - warm.time.display_offset(0.0);
            assert_eq!(warm.time.frame_at_age(age), full as f64);
        }
    }

    #[test]
    fn silent_input_advances_transparent_columns() {
        let [classic, real, analytic] = modes(64, 3000.0);
        let silent = |config| process_samples(config, &[0.0; 1024]).new_columns;
        let columns = silent(classic);
        assert_eq!(columns.len(), 4 + 16);
        assert!(columns.iter().all(|c| classic_mags(c).is_empty()));
        for columns in [silent(real), silent(analytic)] {
            assert_eq!(columns.len(), 4 + 16 + REASSIGNED_HISTORY_MARGIN);
            assert!(columns.iter().all(|c| reassigned_points(c).is_empty()));
        }
    }

    #[test]
    fn reassignment_places_peak_frequency_time_and_power() {
        let [_, _, cfg] = modes(2048, 93.75);
        let len = cfg.layout().read_len;
        let expected_time = -((cfg.fft_size.get() / 2 + 1) as f32) / 512.0;

        for bin in [3.4, 10.25, 50.25, 200.75, 800.4] {
            let freq = bin * cfg.sample_rate.hz() / cfg.fft_size.get() as f32;
            let update = process_sine(cfg, freq, len);
            let points = reassigned_points(update.new_columns.last().unwrap());
            let peak = peak_point(points);

            assert!((peak.freq_hz - freq).abs() < 2.0, "{peak:?} vs {freq} Hz");
            assert!(
                (peak.time_offset - expected_time).abs() < 5.0e-4,
                "{peak:?} vs {expected_time}"
            );
            let accumulated_power = points.iter().map(|point| point.power).sum::<f32>();
            let power = accumulated_power * update.reassigned_power_scale;
            assert!((power - 1.0).abs() < 0.01, "deposited {power} power");
            assert!(points.len() < update.fft_size / 2 + 1);
        }
    }

    #[test]
    fn reassignment_resolves_a_low_fractional_fft_bin() {
        let [_, real, analytic] = modes(2048, 93.75);
        let frequency = 1.37 * real.sample_rate.hz() / real.fft_size.get() as f32;
        let ideal = (frequency, 1.0);
        for (config, startup, steady) in [
            (real, (27.7844, 1.18265), (32.9961, 0.94855)),
            (analytic, ideal, ideal),
        ] {
            let len = config.layout().read_len;
            let samples = sine_wave(frequency, config.sample_rate.hz(), len + 8192, 1.0);
            let mut p = SpectrogramProcessor::new(config);
            for (input, (hz, expected)) in [(&samples[..len], startup), (&samples[len..], steady)] {
                let update = feed(&mut p, input);
                let points = reassigned_points(update.new_columns.last().unwrap());
                let peak = peak_point(points);
                let power =
                    points.iter().map(|p| p.power).sum::<f32>() * update.reassigned_power_scale;
                assert!((peak.freq_hz - hz).abs() < 0.01, "{peak:?} vs {hz} Hz");
                assert!((power - expected).abs() < 0.001, "{power} vs {expected}");
            }
        }
    }

    #[test]
    fn reassignment_removes_constant_dc_without_allocating_points() {
        let [_, real, analytic] = modes(64, 3000.0);
        for config in [real, analytic] {
            let update = process_samples(config, &[0.25; 576]);
            for column in &update.new_columns {
                assert_eq!(reassigned_points(column).capacity(), 0);
            }
        }
    }

    #[test]
    fn reassigned_times_stay_within_the_window() {
        let [_, real, analytic] = modes(256, 1500.0);
        let half = real.fft_size.get() as f32 * 0.5;
        let hops = |samples: f32| (samples - half - 1.0) / 32.0;
        let (earliest, latest) = (hops(-half - 0.5), hops(half + 0.5));

        for mut config in [real, analytic] {
            config.history_length = 512;
            let update = process_samples(config, &white_noise(16_384));
            let points = update.new_columns.iter().flat_map(reassigned_points);
            assert!(points.clone().count() > 10_000);
            for p in points {
                assert!((earliest..=latest).contains(&p.time_offset), "{p:?}");
            }
        }
    }

    #[test]
    fn reassigned_impulses_keep_their_positions_across_speed_changes() {
        // Column zero ends at frame 66. The next 8, 4 and 8 frames cover
        // 1/2, 1/8 and 3/2 columns. The last window ends 1/8 past column 2.
        for (frame, position) in [(70, 0.25), (76, 0.5625), (82, 1.375)] {
            let mut p = SpectrogramProcessor::new(SpectrogramConfig {
                window: WindowKind::Rectangular,
                ..cfg(64, 3000.0, true)
            });
            let mut samples = [0.0; 86];
            samples[frame - 1..=frame + 1].copy_from_slice(&[-0.5, 1.0, -0.5]);
            feed(&mut p, &samples[..74]);
            p.set_config_field(|c| &mut c.scroll_speed, ScrollSpeed::must(1500.0));
            feed(&mut p, &samples[74..78]);
            p.set_config_field(|c| &mut c.scroll_speed, ScrollSpeed::must(9000.0));
            let update = feed(&mut p, &samples[78..]);
            assert_eq!(update.time.columns, 3);
            let peak = peak_point(reassigned_points(update.new_columns.last().unwrap()));
            let actual = 2.0 + peak.time_offset;
            assert!(
                (actual - position).abs() < 1.0e-5,
                "frame {frame}: {actual}"
            );
        }
    }

    #[test]
    fn hilbert_impulses_keep_their_time_before_and_across_a_speed_change() {
        let [_, _, config] = modes(256, 1500.0);
        let layout = config.layout();
        let mut samples = vec![0.0; layout.read_len + 3 * 32];
        samples[layout.read_len - layout.lookahead - layout.fft_size / 2 - 1] = 1.0;
        let mut processor = SpectrogramProcessor::new(config);
        let update = feed(&mut processor, &samples);
        let points = reassigned_points(&update.new_columns[0]);
        let expected = -129.0 / 32.0;

        assert_eq!(update.new_columns.len(), 4);
        assert!(!points.is_empty() && points.capacity() == update.points_per_column);
        assert!(
            points
                .iter()
                .all(|point| (point.time_offset - expected).abs() < 1.0e-4)
        );

        // A second impulse in lookahead, one column before the speed change.
        let mut tail = [0.0; 33];
        tail[1] = 1.0;
        feed(&mut processor, &tail);
        processor.set_config_field(|cfg| &mut cfg.scroll_speed, ScrollSpeed::must(1875.0));
        let next = feed(&mut processor, &vec![0.0; layout.lookahead + 26]);
        let points = reassigned_points(next.new_columns.last().unwrap());
        let middle = points
            .iter()
            .find(|p| (p.freq_hz - 12000.0).abs() < 200.0)
            .unwrap();
        assert!((middle.time_offset + 2.0).abs() < 1.0e-4);
    }
}
