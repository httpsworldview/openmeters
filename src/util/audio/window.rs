// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use realfft::{ComplexToReal, RealFftPlanner, RealToComplex, num_complex::Complex32};
use std::{collections::VecDeque, num::NonZeroUsize, sync::Arc};

crate::macros::choice_enum!(pub enum WindowKind {
    Rectangular => "Rectangular",
    Hann => "Hann",
    Hamming => "Hamming",
    Blackman => "Blackman",
    BlackmanHarris => "Blackman-Harris",
});

impl WindowKind {
    // Periodic window: sum of terms[k] * cos(2 pi k n / len).
    const fn cosine_terms(self) -> &'static [f64] {
        match self {
            Self::Rectangular => &[1.0],
            Self::Hann => &[0.5, -0.5],
            Self::Hamming => &[25.0 / 46.0, -21.0 / 46.0],
            Self::Blackman => &[0.42, -0.5, 0.08],
            Self::BlackmanHarris => &[0.35875, -0.48829, 0.14128, -0.01168],
        }
    }

    // Bins from the main lobe's peak to its first null.
    pub(crate) const fn main_lobe_half_width(self) -> usize {
        self.cosine_terms().len()
    }

    // |W(offset) / W(0)| for a tone `offset` bins away, in the large-length limit.
    pub(crate) fn response(self, offset: f64) -> f64 {
        let (c0, terms) = self.cosine_terms().split_first().unwrap();
        let x = core::f64::consts::PI * offset;
        let sinc = if x == 0.0 { 1.0 } else { x.sin() / x };
        let d2 = offset * offset;
        let shape: f64 = (1..)
            .zip(terms)
            .map(|(k, term)| term / c0 * d2 / (d2 - f64::from(k * k)))
            .sum();
        (sinc * (1.0 + shape)).abs()
    }

    pub(crate) fn coefficients(self, len: usize) -> Vec<f32> {
        if len <= 1 {
            return vec![1.0; len];
        }
        let mut window = vec![0.0; len];
        for n in 0..=len / 2 {
            let phi = core::f64::consts::TAU * n as f64 / len as f64;
            let value = self
                .cosine_terms()
                .iter()
                .enumerate()
                .fold(0.0, |sum, (k, &c)| c.mul_add((phi * k as f64).cos(), sum))
                as f32;
            window[n] = value;
            window[(len - n) % len] = value;
        }
        window
    }
}

// Kaiser window at `z` in [-1, 1].
pub(crate) fn kaiser(beta: f64, z: f64) -> f64 {
    let bessel_i0 = |x: f64| {
        let (mut term, mut sum) = (1.0, 1.0);
        for k in 1..40 {
            term *= x * x / (4.0 * f64::from(k * k));
            sum += term;
        }
        sum
    };
    bessel_i0(beta * (1.0 - z * z).max(0.0).sqrt()) / bessel_i0(beta)
}

// Wider sums reduce DC-removal error.
pub(crate) fn mean_f32(samples: &[f32]) -> f32 {
    let (chunks, remainder) = samples.as_chunks::<4>();
    let mut sums = [0.0_f64; 4];
    for &[a, b, c, d] in chunks {
        sums[0] += f64::from(a);
        sums[1] += f64::from(b);
        sums[2] += f64::from(c);
        sums[3] += f64::from(d);
    }
    let tail: f64 = remainder.iter().map(|&sample| f64::from(sample)).sum();
    let sum = (sums[0] + sums[1]) + (sums[2] + sums[3]) + tail;
    (sum / samples.len() as f64) as f32
}

// A window's own weighted mean zeroes its DC bin but also takes tones in its main lobe, so
// callers with a longer view of the stream pass their own estimate.
fn copy_dc_removed_windowed(dst: &mut [f32], src: &[f32], window: &[f32], dc: Option<f32>) {
    for ((sample, &source), &weight) in dst.iter_mut().zip(src).zip(window) {
        *sample = source * weight;
    }
    let mean = dc.unwrap_or_else(|| mean_f32(dst) / mean_f32(window));
    for (sample, &weight) in dst.iter_mut().zip(window) {
        *sample -= mean * weight;
    }
}

// Eight running sums let the compiler vectorize a sum it may not reorder. Offsets from a sample
// of the signal keep the mean of a constant signal exact.
fn weighted_offsets(weights: &[f32], samples: &[f32], center: f32) -> f32 {
    let (weights, weight_tail) = weights.as_chunks::<8>();
    let (samples, sample_tail) = samples.as_chunks::<8>();
    let mut sums = [0.0_f32; 8];
    for (weights, samples) in weights.iter().zip(samples) {
        sums = std::array::from_fn(|i| sums[i] + weights[i] * (samples[i] - center));
    }
    let tail = std::iter::zip(weight_tail, sample_tail).map(|(w, x)| w * (x - center));
    sums.into_iter().chain(tail).sum()
}

pub(crate) fn weighted_mean(weights: &[f32], samples: &[f32]) -> f32 {
    samples[0] + weighted_offsets(weights, samples, samples[0])
}

pub(crate) fn normalized_blackman_harris(len: usize) -> Vec<f32> {
    let mut weights = WindowKind::BlackmanHarris.coefficients(len);
    let sum: f64 = weights.iter().map(|&weight| f64::from(weight)).sum();
    for weight in &mut weights {
        *weight = (f64::from(*weight) / sum) as f32;
    }
    weights
}

// Up to three windows of samples a spectrum has moved past. A Blackman-Harris mean over four
// windows takes in only tones within a bin of DC.
#[derive(Debug, Default)]
pub struct DcHistory {
    samples: VecDeque<f32>,
    weights: Vec<f32>,
}

impl DcHistory {
    pub fn new(window_len: usize) -> Self {
        Self {
            samples: VecDeque::new(),
            weights: normalized_blackman_harris(4 * window_len),
        }
    }

    pub fn clear(&mut self) {
        self.samples.clear();
    }

    pub fn extend(&mut self, samples: impl IntoIterator<Item = f32>) {
        self.samples.extend(samples);
        self.samples.retain_back(self.weights.len() / 4 * 3);
    }

    // None leaves the window's own mean: until the history is full, and in a silent window, so
    // an earlier offset never shows there.
    pub fn dc(&mut self, window: &[f32]) -> Option<f32> {
        if window.iter().all(|&sample| sample == 0.0) {
            return None;
        }
        let history = &*self.samples.make_contiguous();
        let (past, current) = self.weights.split_at(history.len());
        let center = *history.first()?;
        (current.len() == window.len()).then(|| {
            let past = weighted_offsets(past, history, center);
            center + past + weighted_offsets(current, window, center)
        })
    }
}

// Samples awaiting analysis, in stream order. Hops drain them into the DC history; a hop past the
// buffered audio leaves a debt that later samples pay before any is buffered.
#[derive(Default)]
pub struct HopQueue {
    samples: VecDeque<f32>,
    dc: DcHistory,
    debt: usize,
    last_nonzero: Option<usize>,
    position: u64,
}

impl HopQueue {
    pub fn new(dc: DcHistory) -> Self {
        Self {
            dc,
            ..Self::default()
        }
    }

    pub fn clear(&mut self) {
        self.position += self.samples.len() as u64;
        self.samples.clear();
        self.dc.clear();
        self.debt = 0;
        self.last_nonzero = None;
    }

    // Moves the queued samples to a new DC history, keeping only the newest `len` buffered.
    pub fn retune(&mut self, dc: DcHistory, len: usize) {
        self.dc = dc;
        self.advance(self.samples.len().saturating_sub(len));
        self.samples.shrink_to(len);
        self.debt = 0;
    }

    pub fn clear_debt(&mut self) {
        self.debt = 0;
    }

    #[cfg(test)]
    pub fn debt(&self) -> usize {
        self.debt
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn ready_windows(&self, window_len: usize, hop: NonZeroUsize) -> usize {
        self.samples
            .len()
            .checked_sub(window_len)
            .map_or(0, |extra| extra / hop + 1)
    }

    pub fn has_signal(&self) -> bool {
        self.last_nonzero.is_some()
    }

    pub fn push(&mut self, mut samples: impl ExactSizeIterator<Item = f32>) {
        // Skipped frames still belong to the stream the DC estimate spans.
        let skip = self.debt.min(samples.len());
        self.debt -= skip;
        self.dc.extend(samples.by_ref().take(skip));
        let start = self.samples.len();
        self.samples.extend(samples);
        if let Some(index) = self
            .samples
            .range(start..)
            .rposition(|&sample| sample != 0.0)
        {
            self.last_nonzero = Some(start + index);
        }
    }

    pub fn advance(&mut self, count: usize) {
        let drained = count.min(self.samples.len());
        self.dc.extend(self.samples.drain(..drained));
        self.last_nonzero = self
            .last_nonzero
            .and_then(|index| index.checked_sub(drained));
        self.debt = self.debt.saturating_add(count - drained);
        self.position += count as u64;
    }

    pub fn position(&self) -> u64 {
        self.position
    }

    pub fn samples(&mut self) -> &[f32] {
        self.samples.make_contiguous()
    }

    // The oldest `len` samples and the DC estimate for them.
    pub fn window(&mut self, len: usize) -> (&[f32], Option<f32>) {
        let samples = &self.samples.make_contiguous()[..len];
        (samples, self.dc.dc(samples))
    }
}

// Scales a windowed transform's |X|^2 so that a constant of one reads one at DC.
pub fn dc_power_scale(window: &[f32]) -> f32 {
    let sum: f64 = window.iter().map(|&weight| f64::from(weight)).sum();
    sum.recip().powi(2) as f32
}

fn fft_bin_normalization(window: &[f32], fft_size: usize) -> Vec<f32> {
    let bins = fft_size / 2 + 1;
    let dc_scale = dc_power_scale(window);
    let mut norms = vec![4.0 * dc_scale; bins];
    norms[0] = dc_scale;
    if fft_size.is_multiple_of(2) {
        norms[bins - 1] = dc_scale;
    }
    norms
}

// Normalized bin powers of DC-removed, windowed audio. A transform longer than the window
// zero-pads it.
pub struct WindowedFft {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    // The transform's input, and then its powers.
    buffer: Vec<f32>,
    spectrum: Vec<Complex32>,
    scratch: Vec<Complex32>,
    normalization: Vec<f32>,
}

impl WindowedFft {
    pub fn new(kind: WindowKind, window_len: usize, fft_len: usize) -> Self {
        let fft = RealFftPlanner::new().plan_fft_forward(fft_len);
        let window = kind.coefficients(window_len);
        Self {
            normalization: fft_bin_normalization(&window, fft_len),
            window,
            buffer: fft.make_input_vec(),
            spectrum: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            fft,
        }
    }

    pub fn fft_len(&self) -> usize {
        self.buffer.len()
    }

    pub fn bins(&self) -> usize {
        self.spectrum.len()
    }

    // One power per bin for the oldest window in `queue`.
    pub fn powers(&mut self, queue: &mut HopQueue) -> &mut [f32] {
        let (samples, dc) = queue.window(self.window.len());
        let (windowed, padding) = self.buffer.split_at_mut(self.window.len());
        copy_dc_removed_windowed(windowed, samples, &self.window, dc);
        padding.fill(0.0);
        self.fft
            .process_with_scratch(&mut self.buffer, &mut self.spectrum, &mut self.scratch)
            .expect("internally sized FFT buffers");

        let powers = &mut self.buffer[..self.spectrum.len()];
        for ((power, bin), norm) in powers
            .iter_mut()
            .zip(&self.spectrum)
            .zip(&self.normalization)
        {
            let (re, im) = (f64::from(bin.re), f64::from(bin.im));
            // Saturate overflow and invalid bins before they can poison what consumes them.
            *power = ((re * re + im * im) * f64::from(*norm)).min(f64::from(f32::MAX)) as f32;
        }
        powers
    }
}

// A real transform and its unnormalized inverse over one pair of buffers. Each direction
// leaves its input clobbered.
pub struct RealFftPair {
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    signal: Vec<f32>,
    spectrum: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl RealFftPair {
    pub fn new(len: usize) -> Self {
        let mut planner = RealFftPlanner::new();
        let (forward, inverse) = (planner.plan_fft_forward(len), planner.plan_fft_inverse(len));
        let scratch_len = forward.get_scratch_len().max(inverse.get_scratch_len());
        Self {
            signal: forward.make_input_vec(),
            spectrum: forward.make_output_vec(),
            scratch: vec![Complex32::ZERO; scratch_len],
            forward,
            inverse,
        }
    }

    pub fn len(&self) -> usize {
        self.signal.len()
    }

    pub fn signal(&mut self) -> &mut [f32] {
        &mut self.signal
    }

    pub fn forward(&mut self) -> &mut [Complex32] {
        self.forward
            .process_with_scratch(&mut self.signal, &mut self.spectrum, &mut self.scratch)
            .expect("internally sized FFT buffers");
        &mut self.spectrum
    }

    pub fn inverse(&mut self) -> &[f32] {
        self.inverse
            .process_with_scratch(&mut self.spectrum, &mut self.signal, &mut self.scratch)
            .expect("internally sized FFT buffers and real DC and Nyquist bins");
        &self.signal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_window_math_is_precise_and_periodic() {
        let samples = vec![0.1; 16_384];
        let mut output = vec![0.0; samples.len()];
        copy_dc_removed_windowed(&mut output, &samples, &vec![1.0; samples.len()], None);
        assert!(output.iter().all(|&sample| sample == 0.0));
        let hann = WindowKind::Hann.coefficients(8);
        assert_eq!(hann[1], hann[7]);
        assert_eq!(hann[0], 0.0);
        assert!((hann[4] - 1.0).abs() < 1.0e-6);
        assert!((hann[7] - 0.146_446_5).abs() < 1.0e-6);
    }
}
