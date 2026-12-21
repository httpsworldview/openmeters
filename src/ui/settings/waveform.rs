// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::{ScrollEdit, scroll_controls, settings_messages, settings_view};
use crate::persistence::settings::WaveformSettings;
use crate::ui::widgets::{SliderRange, palette_editor::PaletteEditor, pick, toggle};
use crate::util::audio::Channel;
use crate::visuals::options::{WaveformColorMode, WaveformHistoryMode};

const FLOOR_RANGE: SliderRange = SliderRange::new(-96.0, -12.0, 1.0);

pub(super) fn configure_palette_for_mode(palette: &mut PaletteEditor, mode: WaveformColorMode) {
    palette.set_labels(match mode {
        WaveformColorMode::Static => &["Color"],
        WaveformColorMode::Loudness => &["Quiet", "->", "Loud"],
        WaveformColorMode::Frequency => crate::visuals::palettes::waveform::LABELS,
    });
}

pub(super) type Pane = super::Pane<WaveformSettings>;

settings_messages! {
    pane, settings, value;
    set {
        Channel1(Channel) => channel_1,
        Channel2(Channel) => channel_2,
        HistoryMode(WaveformHistoryMode) => history_mode,
        Looping(bool) => looping,
    }
    Speed(ScrollEdit) => value.apply(&mut settings.scroll_speed);
    BandDbFloor(f32) => settings.band_db_floor.set(value);
    ColorMode(WaveformColorMode) => {
        configure_palette_for_mode(&mut pane.palette, value);
        crate::util::set_if_changed(&mut settings.color_mode, value)
    };
}

settings_view! {
    pane as settings, context {}
    "Signal" => form!(
        pick("Channel 1", settings.channel_1, Channel1);
        pick("Channel 2", settings.channel_2, Channel2);
    );
    "Display" => form!(
        scroll_controls(settings.scroll_speed, context.speeds_linked).map(Speed);
        toggle("Loop", settings.looping, Looping);
        pick("Color mode", settings.color_mode, ColorMode);
        pick("History", settings.history_mode, HistoryMode);
        (settings.history_mode != WaveformHistoryMode::Off).then(|| slider!(
            "History floor", settings.band_db_floor.get(), FLOOR_RANGE, BandDbFloor, "{:.0} dB"
        ));
    );
}
