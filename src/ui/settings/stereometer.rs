// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::{fmt_ms, settings_messages, settings_view};
use crate::persistence::settings::StereometerSettings;
use crate::ui::widgets::{SliderRange, chip, pick, toggle};
use crate::visuals::options::{
    self, CorrelationMeterMode, CorrelationMeterSide, StereometerMode, StereometerScale,
};

const ROTATION_RANGE: SliderRange = SliderRange::new(
    options::EighthTurns::MIN as f32,
    options::EighthTurns::MAX as f32,
    1.0,
);
const DURATION_RANGE: SliderRange = SliderRange::new(0.005, 0.2, 0.001);
const SAMPLE_COUNT_RANGE: SliderRange = SliderRange::new(100.0, 2000.0, 50.0);
const CORRELATION_RANGE: SliderRange = SliderRange::new(0.05, 1.0, 0.01);
const DOT_RANGE: SliderRange =
    SliderRange::new(options::DotRadius::MIN, options::DotRadius::MAX, 0.1);

pub(super) type Pane = super::Pane<StereometerSettings>;

settings_messages! {
    pane, settings, value;
    set {
        SampleCount(usize) => target_sample_count,
        Flip(bool) => flip,
        Unipolar(bool) => unipolar,
        Mode(StereometerMode) => mode,
        Scale(StereometerScale) => scale,
        CorrelationMeter(CorrelationMeterMode) => correlation_meter,
        CorrelationSide(CorrelationMeterSide) => correlation_meter_side,
    }
    SegmentDuration(f32) => settings.segment_duration.set(value);
    CorrelationWindow(f32) => settings.correlation_window.set(value);
    DotRadius(f32) => settings.dot_radius.set(value);
    Rotation(i8) => settings.rotation.set(value);
}

settings_view! {
    pane as settings {
        let dot_mode = settings.mode != StereometerMode::Lissajous;
        let meter = form!(
            pick("Mode", settings.mode, Mode);
            slider!(
                "Segment duration", settings.segment_duration.get(), DURATION_RANGE,
                SegmentDuration, fmt_ms(settings.segment_duration.get(), 1)
            );
            slider!(integer "Sample count", settings.target_sample_count, SAMPLE_COUNT_RANGE, SampleCount);
            dot_mode.then(|| pick("Scale", settings.scale, Scale));
        );

        let display = form!(
            slider!(integer "Rotation", settings.rotation.get(), ROTATION_RANGE, Rotation);
            toggle("Flip", settings.flip, Flip);
            dot_mode.then(|| toggle("Unipolar", settings.unipolar, Unipolar));
            dot_mode.then(|| slider!(
                "Dot size", settings.dot_radius.get(), DOT_RANGE, DotRadius, "{:.1} px"
            ));
        );

        let metered = settings.correlation_meter != CorrelationMeterMode::Off;
    }
    "Meter" => meter;
    "Display" => display;
    "Phase Correlation" [[chip(settings.correlation_meter.label())]] => form!(
        pick("Meter", settings.correlation_meter, CorrelationMeter);
        metered.then(|| pick("Side", settings.correlation_meter_side, CorrelationSide));
        metered.then(|| slider!(
            "Window", settings.correlation_window.get(), CORRELATION_RANGE,
            CorrelationWindow, fmt_ms(settings.correlation_window.get(), 0)
        ));
    );
}
