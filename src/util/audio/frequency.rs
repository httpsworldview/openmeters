// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use crate::util::lerp;

crate::macros::choice_enum!(#[derive(Default)] #[repr(u32)] pub enum FrequencyScale {
    Linear => "Linear",
    #[default] Logarithmic => "Logarithmic",
    #[serde(alias = "mel")] Erb => "Erb",
});

pub const LOG_KNEE_HZ: f32 = 20.0;
// Glasberg & Moore (1990).
pub const ERB_SCALE: f32 = 21.4;
pub const ERB_KNEE_HZ: f32 = 228.8;
pub const TILT_PIVOT_HZ: f32 = 1_000.0;
// Lower display bound, independent of FFT bin spacing.
pub const DISPLAY_MIN_HZ: f32 = 1.0;

impl FrequencyScale {
    pub fn freq_at(self, min: f32, max: f32, t: f32) -> f32 {
        self.unscale(lerp(self.scale(min), self.scale(max), t))
    }

    pub fn positioner(self, min: f32, max: f32) -> impl Fn(f32) -> f32 + Copy {
        let (lo, hi) = (self.scale(min), self.scale(max));
        let span = (hi - lo).max(1e-6);
        move |freq| (self.scale(freq) - lo) / span
    }

    pub(crate) fn scale(self, hz: f32) -> f32 {
        match self {
            Self::Linear => hz,
            Self::Logarithmic => (hz / LOG_KNEE_HZ).asinh(),
            Self::Erb => ERB_SCALE * (1.0 + hz / ERB_KNEE_HZ).log10(),
        }
    }

    fn unscale(self, x: f32) -> f32 {
        match self {
            Self::Linear => x,
            Self::Logarithmic => LOG_KNEE_HZ * x.sinh(),
            Self::Erb => ERB_KNEE_HZ * (10.0f32.powf(x / ERB_SCALE) - 1.0),
        }
    }
}
