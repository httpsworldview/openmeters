// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::{fmt_ms, settings_messages, settings_view};
use crate::persistence::settings::OscilloscopeSettings;
use crate::ui::widgets::{SliderRange, pick, pick_from, toggle};
use crate::util::{audio::Channel, set_if_changed as set};
use crate::visuals::oscilloscope::processor::{DEFAULT_STABLE_CYCLES, TriggerMode};
use std::fmt;

const DURATION_RANGE: SliderRange = SliderRange::new(0.005, 0.1, 0.001);
const PERSISTENCE_RANGE: SliderRange = SliderRange::new(0.0, 1.0, 0.01);
const CYCLES_RANGE: SliderRange = SliderRange::new(1.0, 4.0, 1.0);

#[derive(Clone, Copy, PartialEq)]
struct TriggerSourceChoice(Channel);

impl fmt::Display for TriggerSourceChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            Channel::None => "Channel-dependent",
            channel => channel.label(),
        })
    }
}

pub(super) type Pane = super::Pane<OscilloscopeSettings, Option<usize>>;

settings_messages! {
    pane, settings, value;
    set {
        TriggerSource(Channel) => trigger_source,
        Channel1(Channel) => channel_1,
        Channel2(Channel) => channel_2,
        Stacked(bool) => stacked,
    }
    SegmentDuration(f32) => settings.segment_duration.set(value);
    Persistence(f32) => settings.persistence_time_constant.set(value);
    Preset(TriggerPreset) => {
        if let TriggerMode::Stable { num_cycles } = settings.trigger_mode {
            pane.remembered = Some(num_cycles);
        }
        let mode = match value {
            TriggerPreset::Stable => TriggerMode::Stable {
                num_cycles: pane.remembered.unwrap_or(DEFAULT_STABLE_CYCLES),
            },
            TriggerPreset::ZeroCrossing => TriggerMode::ZeroCrossing,
        };
        set(&mut settings.trigger_mode, mode)
    };
    NumCycles(usize) => match &mut settings.trigger_mode {
        TriggerMode::Stable { num_cycles } => set(num_cycles, value),
        TriggerMode::ZeroCrossing => false,
    };
}

settings_view! {
    pane as settings {
        let (preset, duration_label, cycles) = match settings.trigger_mode {
            TriggerMode::ZeroCrossing => (TriggerPreset::ZeroCrossing, "Segment duration", None),
            TriggerMode::Stable { num_cycles } => (
                TriggerPreset::Stable,
                "Fallback duration",
                Some(slider!(integer "Cycles", num_cycles, CYCLES_RANGE, NumCycles)),
            ),
        };
        let channels = Channel::ALL.iter().copied().filter(|&channel| channel != Channel::None);
        let sources: Vec<_> = [Channel::None].into_iter().chain(channels).map(TriggerSourceChoice).collect();
        let trigger = form!(
            pick("Mode", preset, Preset);
            pick_from(
                "Trigger source", sources, TriggerSourceChoice(settings.trigger_source),
                |choice| TriggerSource(choice.0)
            );
            cycles;
            slider!(
                duration_label, settings.segment_duration.get(), DURATION_RANGE, SegmentDuration,
                fmt_ms(settings.segment_duration.get(), 1)
            );
        );
    }
    "Signal" => form!(
        pick("Channel 1", settings.channel_1, Channel1);
        pick("Channel 2", settings.channel_2, Channel2);
    );
    "Trigger" => trigger;
    "Display" => form!(
        toggle("Stacked", settings.stacked, Stacked);
        slider!(
            "Persistence", settings.persistence_time_constant.get(), PERSISTENCE_RANGE,
            Persistence, fmt_ms(settings.persistence_time_constant.get(), 0)
        );
    );
}

crate::macros::choice_enum!(pub(in crate::ui) enum TriggerPreset {
    ZeroCrossing => "Zero-crossing",
    Stable => "Stable",
});
