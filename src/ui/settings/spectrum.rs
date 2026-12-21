// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::{
    DB_FLOOR_RANGE, FFT_OPTIONS, fmt_ms, quarter_turn_label, quarter_turn_slider,
    settings_messages, settings_view, tilt_slider,
};
use crate::persistence::settings::SpectrumSettings;
use crate::ui::widgets::{SliderRange, chip, pick, pick_from, toggle};
use crate::util::audio::{Channel, FrequencyScale, Seconds};
use crate::util::{Finite, set_if_changed as set};
use crate::visuals::options::{
    self, PeakLabelMode, SpectrumDisplayMode, SpectrumWeightingMode as WeightingMode,
};
use crate::visuals::spectrum::processor::{
    AveragingMode, DEFAULT_SPECTRUM_PEAK_DECAY, DEFAULT_SPECTRUM_TIME_CONSTANT,
};
use std::num::NonZeroUsize;

const HOP_DIVISORS: [usize; 7] = [4, 6, 8, 16, 32, 64, 128];
const TIME_CONSTANT_RANGE: SliderRange = SliderRange::new(0.0, 1.0, 0.005);
const DECAY_RANGE: SliderRange = SliderRange::new(0.0, 120.0, 0.5);
const BARS_RANGE: SliderRange = SliderRange::new(8.0, 128.0, 1.0);
const GAP_RANGE: SliderRange = SliderRange::new(options::BarGap::MIN, options::BarGap::MAX, 0.05);

crate::macros::choice_enum!(pub(in crate::ui) enum AvgMode {
    None => "None",
    Exponential => "Exponential",
    PeakHold => "Peak hold",
});

crate::macros::choice_enum!(pub(in crate::ui) enum FrequencyDirection {
    LowToHigh => "Low -> High",
    HighToLow => "High -> Low",
});

fn hop_divisor(settings: &SpectrumSettings) -> usize {
    let ratio = settings.fft_size.get() as f32 / settings.hop_size.get() as f32;
    let distance = |d: usize| (ratio - d as f32).abs();
    HOP_DIVISORS
        .into_iter()
        .min_by(|&a, &b| distance(a).total_cmp(&distance(b)))
        .unwrap()
}

fn set_hop(settings: &mut SpectrumSettings, divisor: usize) -> bool {
    let hop = NonZeroUsize::new(settings.fft_size.get() / divisor).unwrap_or(NonZeroUsize::MIN);
    set(&mut settings.hop_size, hop)
}

// The pane remembers each mode's parameter while another mode is active.
crate::macros::default_struct! {
    pub(in crate::ui) struct Averaging {
        time_constant: Seconds = DEFAULT_SPECTRUM_TIME_CONSTANT,
        peak_decay: Finite = DEFAULT_SPECTRUM_PEAK_DECAY,
    }
}

pub(super) type Pane = super::Pane<SpectrumSettings, Averaging>;

settings_messages! {
    pane, settings, value;
    set {
        Source(Channel) => source,
        SecondarySource(Channel) => secondary_source,
        Scale(FrequencyScale) => frequency_scale,
        Rotation(i8) => rotation,
        Display(SpectrumDisplayMode) => display_mode,
        Weighting(WeightingMode) => weighting_mode,
        SecondaryWeighting(WeightingMode) => secondary_weighting_mode,
        ShowGrid(bool) => show_grid,
        PeakLabel(PeakLabelMode) => peak_label,
        BarCount(usize) => bar_count,
    }
    FftSize(usize) => {
        let divisor = hop_divisor(settings);
        let changed = settings.fft_size.set(value);
        if changed {
            set_hop(settings, divisor);
        }
        changed
    };
    HopDivisor(usize) => set_hop(settings, value);
    Direction(FrequencyDirection) => {
        set(&mut settings.reverse_frequency, value == FrequencyDirection::HighToLow)
    };
    Averaging(AvgMode) => {
        match settings.averaging {
            AveragingMode::None => {}
            AveragingMode::Exponential { time_constant } => pane.remembered.time_constant = time_constant,
            AveragingMode::PeakHold { decay_per_second } => pane.remembered.peak_decay = decay_per_second,
        }
        let next = match value {
            AvgMode::None => AveragingMode::None,
            AvgMode::Exponential => AveragingMode::Exponential { time_constant: pane.remembered.time_constant },
            AvgMode::PeakHold => AveragingMode::PeakHold { decay_per_second: pane.remembered.peak_decay },
        };
        set(&mut settings.averaging, next)
    };
    AvgTimeConstant(f32) => match &mut settings.averaging {
        AveragingMode::Exponential { time_constant } => time_constant.set(value),
        _ => false,
    };
    PeakDecay(f32) => match &mut settings.averaging {
        AveragingMode::PeakHold { decay_per_second } => decay_per_second.set(value),
        _ => false,
    };
    FloorDb(f32) => settings.floor_db.set(value);
    TiltDb(f32) => settings.tilt_db.set(value);
    BarGap(f32) => settings.bar_gap.set(value);
}

settings_view! {
    pane as settings {
        use FrequencyDirection::{HighToLow, LowToHigh};
        let primary = settings.source != Channel::None;
        let secondary = settings.secondary_source != Channel::None;
        let bars = settings.display_mode == SpectrumDisplayMode::Bar;
        let hop_divisor = hop_divisor(settings);
        let direction = if settings.reverse_frequency { HighToLow } else { LowToHigh };

        let (avg_mode, averaging) = match settings.averaging {
            AveragingMode::None => (AvgMode::None, None),
            AveragingMode::Exponential { time_constant } => (AvgMode::Exponential, Some(slider!(
                "Time constant", time_constant.get(), TIME_CONSTANT_RANGE, AvgTimeConstant,
                fmt_ms(time_constant.get(), 0)
            ))),
            AveragingMode::PeakHold { decay_per_second } => (AvgMode::PeakHold, Some(slider!(
                "Peak decay", decay_per_second.get(), DECAY_RANGE, PeakDecay, "{:.1} dB/s"
            ))),
        };
    }
    "Sources" => form!(
        pick("Primary source", settings.source, Source);
        primary.then(|| pick("Primary weighting", settings.weighting_mode, Weighting));
        pick("Secondary source", settings.secondary_source, SecondarySource);
        secondary.then(|| pick("Secondary weighting", settings.secondary_weighting_mode, SecondaryWeighting));
    );
    "View" => form!(
        pick("Frequency scale", settings.frequency_scale, Scale);
        pick("Display", settings.display_mode, Display);
        pick("Averaging", avg_mode, Averaging);
        averaging;
        slider!("Noise floor", settings.floor_db.get(), DB_FLOOR_RANGE, FloorDb, "{:.0} dB");
        tilt_slider(settings.tilt_db.get(), TiltDb);
    );
    "Analysis" [[
        chip(format!("FFT {}", settings.fft_size.get())),
        chip(format!("Hop 1/{hop_divisor}")),
    ]] => form!(
        pick_from("FFT size", &FFT_OPTIONS[..], settings.fft_size.get(), FftSize);
        pick_from("Hop divisor", &HOP_DIVISORS[..], hop_divisor, HopDivisor);
    );
    "Details" [[
        bars.then(|| format!("{} bars", settings.bar_count)),
        settings.reverse_frequency.then(|| "Reversed".into()),
        (settings.rotation != 0).then(|| quarter_turn_label(settings.rotation)),
        settings.show_grid.then(|| "Grid".into()),
        (primary && settings.peak_label != PeakLabelMode::Off).then(|| "Peak label".into()),
    ].into_iter().flatten().map(chip)] => form!(
        pick("Direction", direction, Direction);
        quarter_turn_slider(settings.rotation, Rotation);
        toggle("Frequency grid", settings.show_grid, ShowGrid);
        primary.then(|| pick("Peak label", settings.peak_label, PeakLabel));
        bars.then(|| slider!(integer "Bar count", settings.bar_count, BARS_RANGE, BarCount));
        bars.then(|| slider!(
            "Bar gap", settings.bar_gap.get(), GAP_RANGE, BarGap,
            format!("{:.0}%", settings.bar_gap.get() * 100.0)
        ));
    );
}
