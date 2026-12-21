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

fn weighted_mean(weights: &[f32], samples: &[f32]) -> f32 {
    let center = samples[0];
    let (weights, weight_tail) = weights.as_chunks::<8>();
    let (samples, sample_tail) = samples.as_chunks::<8>();
    let mut sums = [0.0_f32; 8];
    for (weights, samples) in weights.iter().zip(samples) {
        sums = std::array::from_fn(|i| sums[i] + weights[i] * (samples[i] - center));
    }
    let tail = std::iter::zip(weight_tail, sample_tail).map(|(w, x)| w * (x - center));
    center + sums.into_iter().chain(tail).sum::<f32>()
}

fn normalized_blackman_harris(len: usize) -> Arc<Vec<f32>> {
    let mut weights = WindowKind::BlackmanHarris.coefficients(len);
    let sum: f64 = weights.iter().map(|&weight| f64::from(weight)).sum();
    for weight in &mut weights {
        *weight = (f64::from(*weight) / sum) as f32;
    }
    Arc::new(weights)
}

#[derive(Clone, Default)]
pub struct HopQueue {
    samples: VecDeque<f32>,
    head: usize,
    signal_end: usize,
    dc_weights: Arc<Vec<f32>>,
}

impl HopQueue {
    pub fn new(window_len: usize) -> Self {
        Self {
            dc_weights: normalized_blackman_harris(4 * window_len),
            ..Self::default()
        }
    }

    pub fn clear(&mut self) {
        self.samples.clear();
        self.head = 0;
        self.signal_end = 0;
    }

    pub fn retune(&mut self, pending: usize, dc_len: usize) {
        self.keep_last(pending);
        if self.dc_weights.len() != dc_len {
            self.dc_weights = normalized_blackman_harris(dc_len);
        }
    }

    pub fn len(&self) -> usize {
        self.samples.len().saturating_sub(self.head)
    }

    pub fn ready_windows(&self, window_len: usize, hop: NonZeroUsize) -> usize {
        self.len()
            .checked_sub(window_len)
            .map_or(0, |extra| extra / hop + 1)
    }

    pub fn has_signal(&self) -> bool {
        self.signal_end > self.head
    }

    pub fn push(&mut self, samples: impl Iterator<Item = f32>) {
        if self.samples.capacity() == 0 {
            self.samples.reserve(self.dc_weights.len() * 5 / 4);
        }
        self.push_retaining(samples, 0);
    }

    pub fn push_retaining(&mut self, samples: impl Iterator<Item = f32>, history: usize) -> usize {
        let keep = history.max(self.dc_weights.len() / 4 * 3);
        let discard = self.head.saturating_sub(keep).min(self.samples.len());
        self.samples.drain(..discard);
        self.head -= discard;
        self.signal_end = self.signal_end.saturating_sub(discard);
        let start = self.samples.len();
        self.samples.extend(samples);
        if let Some(index) = self
            .samples
            .range(start..)
            .rposition(|&sample| sample != 0.0)
        {
            self.signal_end = start + index + 1;
        }
        self.samples.len()
    }

    pub fn advance(&mut self, count: usize) {
        self.head = self.head.saturating_add(count);
    }

    pub fn keep_last(&mut self, count: usize) {
        self.head = self.samples.len().saturating_sub(count);
    }

    pub fn window(&mut self, len: usize) -> (&[f32], Option<f32>) {
        let samples = &*self.samples.make_contiguous();
        let (queued, end) = (&samples[self.head..], self.head + len);
        let dc = end
            .checked_sub(self.dc_weights.len())
            .filter(|_| queued[..len].iter().any(|&x| x != 0.0))
            .map(|start| weighted_mean(&self.dc_weights, &samples[start..end]));
        (queued, dc)
    }
}

// Scales a windowed transform's |X|^2 so that a constant of one reads one at DC.
pub fn dc_power_scale(window: &[f32]) -> f32 {
    let sum: f64 = window.iter().map(|&weight| f64::from(weight)).sum();
    sum.recip().powi(2) as f32
}

fn fft_bin_normalization(window: &[f32]) -> Vec<f32> {
    let bins = window.len() / 2 + 1;
    let dc_scale = dc_power_scale(window);
    let mut norms = vec![4.0 * dc_scale; bins];
    norms[0] = dc_scale;
    if window.len().is_multiple_of(2) {
        norms[bins - 1] = dc_scale;
    }
    norms
}

// Normalized bin powers of DC-removed, windowed audio.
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
    pub fn new(kind: WindowKind, len: usize) -> Self {
        let fft = RealFftPlanner::new().plan_fft_forward(len);
        let window = kind.coefficients(len);
        Self {
            normalization: fft_bin_normalization(&window),
            window,
            buffer: fft.make_input_vec(),
            spectrum: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            fft,
        }
    }

    pub fn powers(&mut self, queue: &mut HopQueue) -> &mut [f32] {
        let (samples, dc) = queue.window(self.window.len());
        copy_dc_removed_windowed(&mut self.buffer, samples, &self.window, dc);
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
