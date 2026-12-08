// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

pub mod musical;

mod frequency;
mod level;
mod window;

pub use self::{
    frequency::{DISPLAY_MIN_HZ, FrequencyScale, TILT_PIVOT_HZ},
    level::{DB_FLOOR, db_to_power, power_to_db},
    window::{DcHistory, HopQueue, RealFftPair, WindowKind, WindowedFft, dc_power_scale},
};
#[cfg(test)]
pub(crate) use self::{
    frequency::{ERB_KNEE_HZ, ERB_SCALE, LOG_KNEE_HZ},
    level::{DB_TO_LOG2, LN_TO_DB},
};
pub(crate) use self::{
    level::{flush_denormal_f32, flush_denormal_f64},
    window::{kaiser, mean_f32, normalized_blackman_harris, weighted_mean},
};

// Caps configured FFT lengths and retained oscilloscope/stereometer frames.
pub const MAX_DSP_BUFFER_LEN: usize = 1 << 20;
pub const BAND_SPLITS_HZ: [f32; 2] = [200.0, 2000.0];
pub const BAND_COUNT: usize = BAND_SPLITS_HZ.len() + 1;

crate::macros::bounded! {
    pub struct FftSize(usize) in 2..=MAX_DSP_BUFFER_LEN;
    // dB floors. Renderers divide by the span up to 0 dB, which this keeps >= 1 dB.
    pub struct NegativeDb(f32) in f32::MIN..=-1.0;
    // Smoothing time constants. The cap keeps hand-edited settings responsive.
    pub struct Seconds(f32) in 0.0..=10.0;
}

crate::macros::choice_enum!(pub enum Channel {
    Left => "Left",
    Right => "Right",
    Mid => "Mid",
    Side => "Side",
    None => "None",
});

impl Channel {
    pub(crate) fn project(self, [left, right]: [f32; 2]) -> f32 {
        match self {
            Self::Left => left,
            Self::Right => right,
            Self::Mid => left.midpoint(right),
            Self::Side => left.midpoint(-right),
            Self::None => 0.0,
        }
    }
}

pub fn smoothing_weight(elapsed: f32, time_constant: f32) -> f32 {
    if time_constant > 0.0 {
        -(-elapsed / time_constant).exp_m1()
    } else {
        1.0
    }
}

pub fn fmt_freq(frequency: f32, gap: &str) -> String {
    let (value, decimals, unit) = match frequency {
        99_950.0.. => (frequency / 1_000.0, 0, "kHz"),
        9_995.0.. => (frequency / 1_000.0, 1, "kHz"),
        999.5.. => (frequency / 1_000.0, 2, "kHz"),
        99.95.. => (frequency, 0, "Hz"),
        9.995.. => (frequency, 1, "Hz"),
        _ => (frequency, 2, "Hz"),
    };
    format!("{value:.decimals$}{gap}{unit}")
}

pub fn fmt_duration(seconds: f32) -> String {
    // Anything that would print as 60.00 s takes the minute form.
    if seconds < 59.995 {
        return format!("{seconds:.2} s");
    }
    let seconds = seconds.round() as u64;
    format!("{} min {} s", seconds / 60, seconds % 60)
}

#[cfg(test)]
pub fn sine_wave(frequency: f32, sample_rate: f32, count: usize, amplitude: f32) -> Vec<f32> {
    Vec::from_fn(count, |i| {
        (core::f32::consts::TAU * frequency * i as f32 / sample_rate).sin() * amplitude
    })
}

#[cfg(test)]
pub fn white_noise(count: usize) -> Vec<f32> {
    let mut seed = 1_u32;
    Vec::from_fn(count, |_| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed as f32 / u32::MAX as f32) * 2.0 - 1.0
    })
}
