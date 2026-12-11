// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use crate::domain::visuals::VisualKind;
use iced::Color;

pub const BG_BASE: Color = Color::BLACK;

const HEAT_RAMP: [Color; 5] = [
    Color::TRANSPARENT,
    Color::from_rgb8(0x38, 0x00, 0xAD),
    Color::from_rgb8(0xFF, 0x00, 0x00),
    Color::from_rgb8(0xFF, 0xFF, 0x21),
    Color::from_rgb8(0xFF, 0xFF, 0xFF),
];
const HEAT_POSITIONS: [f32; 5] = [0.0, 0.402_523_83, 0.679_189_3, 0.869_322_26, 1.0];

#[derive(Clone, Copy)]
pub struct Palette {
    pub defaults: &'static [Color],
    /// Stop positions of the ramp that the leading colors form; empty without one.
    pub default_positions: &'static [f32],
    pub labels: &'static [&'static str],
}

impl Palette {
    pub const fn for_kind(kind: VisualKind) -> Self {
        match kind {
            VisualKind::Spectrogram => spectrogram::PALETTE,
            VisualKind::Spectrum => spectrum::PALETTE,
            VisualKind::Waveform => waveform::PALETTE,
            VisualKind::Oscilloscope => oscilloscope::PALETTE,
            VisualKind::Stereometer => stereometer::PALETTE,
            VisualKind::Loudness => loudness::PALETTE,
        }
    }
}

// `as SLOT` names a color's index as `slot::SLOT`.
macro_rules! palette {
    (@positions) => { &[] };
    (@positions $positions:expr) => { &DEFAULT_POSITIONS };
    (@slots $index:expr;) => {};
    (@slots $index:expr; $($slot:ident)?, $($rest:tt)*) => {
        $(pub const $slot: usize = $index;)?
        palette!(@slots $index + 1; $($rest)*);
    };
    ($name:ident {
        $($color:expr => $label:literal $(as $slot:ident)?),+ $(,)?
    } $(=> $positions:expr)?) => {
        pub mod $name {
            use super::Color;
            pub mod slot {
                palette!(@slots 0; $($($slot)?,)+);
            }
            pub const LABELS: &[&str] = &[$($label),+];
            pub const SIZE: usize = LABELS.len();
            pub const COLORS: [Color; SIZE] = [$($color),+];
            $(
                pub const DEFAULT_POSITIONS: [f32; $positions.len()] = $positions;
                const _: () = assert!(matches!(DEFAULT_POSITIONS.len(), 2..=SIZE));
            )?
            pub const PALETTE: super::Palette = super::Palette {
                defaults: &COLORS,
                default_positions: palette!(@positions $($positions)?),
                labels: LABELS,
            };
        }
    };
}

palette!(spectrogram {
    super::HEAT_RAMP[0] => "Quietest",
    super::HEAT_RAMP[1] => "->",
    super::HEAT_RAMP[2] => "->",
    super::HEAT_RAMP[3] => "->",
    super::HEAT_RAMP[4] => "Loud",
} => super::HEAT_POSITIONS);

palette!(spectrum {
    super::HEAT_RAMP[0] => "Quietest",
    super::HEAT_RAMP[1] => "->",
    super::HEAT_RAMP[2] => "->",
    super::HEAT_RAMP[3] => "->",
    super::HEAT_RAMP[4] => "Loud",
    Color::WHITE => "Peak" as PEAK,
} => super::HEAT_POSITIONS);

palette!(waveform {
    Color::from_rgb8(0xFF, 0x00, 0x00) => "Low",
    Color::from_rgb8(0x00, 0xFF, 0x00) => "Mid",
    Color::from_rgb8(0x00, 0x00, 0xFF) => "High",
});

palette!(oscilloscope {
    Color::from_rgb8(0xFF, 0xFF, 0xFF) => "Channel 1",
    Color::from_rgb8(0xFF, 0xFF, 0xFF) => "Channel 2",
});

palette!(stereometer {
    Color::from_rgb8(0xFF, 0xFF, 0xFF) => "Trace" as TRACE,
    Color::from_rgb8(0x1A, 0x1A, 0x1A) => "Corr BG" as CORR_BACKGROUND,
    Color::from_rgb8(0x80, 0x80, 0x80) => "Corr Center" as CORR_CENTER,
    Color::from_rgb8(0x73, 0xA6, 0x80) => "Corr +" as CORR_POSITIVE,
    Color::from_rgb8(0xB3, 0x59, 0x59) => "Corr -" as CORR_NEGATIVE,
    Color::from_rgb8(0xFF, 0x00, 0x00) => "Low" as BANDS,
    Color::from_rgb8(0x00, 0xFF, 0x00) => "Mid",
    Color::from_rgb8(0x00, 0x00, 0xFF) => "High",
    Color::from_rgba8(0x80, 0x80, 0x80, 64.0 / 255.0) => "Grid" as GRID,
});

palette!(loudness {
    Color::from_rgb8(0x29, 0x29, 0x29) => "Background" as BACKGROUND,
    Color::from_rgb8(0xA0, 0xAA, 0xAD) => "Low" as ZONES,
    Color::from_rgb8(0xAB, 0xCF, 0xAD) => "Mid",
    Color::from_rgb8(0xFF, 0xB7, 0x54) => "High",
    Color::from_rgb8(0xFF, 0x5C, 0x4F) => "Danger" as DANGER,
    Color::from_rgb8(0xF5, 0xED, 0xC4) => "Peak" as PEAK,
    Color::from_rgba8(0xB7, 0xC2, 0xC9, 224.0 / 255.0) => "Guide" as GUIDE,
});

palette!(background { super::BG_BASE => "Background" });
