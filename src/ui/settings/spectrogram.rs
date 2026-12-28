// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::{
    DB_FLOOR_RANGE, FFT_OPTIONS, ScrollEdit, fmt_ms, quarter_turn_slider, scroll_controls,
    settings_messages, settings_view, tilt_slider,
};
use crate::persistence::settings::SpectrogramSettings;
use crate::ui::widgets::{chip, pick, pick_from, toggle};
use crate::util::audio::{Channel, FrequencyScale, WindowKind};
use crate::visuals::options::PianoRollOverlay;
use crate::visuals::spectrogram::processor::hilbert_reach;

pub(super) type Pane = super::Pane<SpectrogramSettings>;

settings_messages! {
    pane, settings, value;
    set {
        Window(WindowKind) => window,
        Source(Channel) => source,
        Scale(FrequencyScale) => frequency_scale,
        UseReassignment(bool) => use_reassignment,
        UseHilbert(bool) => use_hilbert,
        Rotation(i8) => rotation,
        Looping(bool) => looping,
        PianoRoll(PianoRollOverlay) => piano_roll_overlay,
        ExtendPianoRoll(bool) => extend_piano_roll,
    }
    FftSize(usize) => settings.fft_size.set(value);
    Speed(ScrollEdit) => value.apply(&mut settings.scroll_speed);
    FloorDb(f32) => settings.floor_db.set(value);
    TiltDb(f32) => settings.tilt_db.set(value);
}

settings_view! {
    pane as settings, context {}
    "Display" => form!(
        pick("Source", settings.source, Source);
        pick("Frequency scale", settings.frequency_scale, Scale);
        pick("Piano roll overlay", settings.piano_roll_overlay, PianoRoll);
        (settings.piano_roll_overlay != PianoRollOverlay::Off).then(|| {
            let extended = settings.extend_piano_roll;
            toggle("Extend piano roll", extended, ExtendPianoRoll)
                .push(chip(if extended { "Full range" } else { "A0-B8" }))
        });
        slider!("Floor", settings.floor_db.get(), DB_FLOOR_RANGE, FloorDb, "{:.0} dB");
        tilt_slider(settings.tilt_db.get(), TiltDb);
        quarter_turn_slider(settings.rotation, Rotation);
        scroll_controls(settings.scroll_speed, context.speeds_linked).map(Speed);
        toggle("Loop", settings.looping, Looping);
    );
    "Analysis" [[
        Some(chip(format!("FFT {}", settings.fft_size.get()))),
        context.rate.map(|rate| {
            let hop = rate.hz() / settings.scroll_speed.at(rate);
            let window = settings.fft_size.get() as f32;
            if hop > window {
                chip(format!("{} gap", fmt_ms((hop - window) / rate.hz(), 1)))
            } else {
                chip(format!("{:.1}% overlap", (1.0 - hop / window) * 100.0))
            }
        }),
        Some(chip(settings.window.label())),
        settings.use_reassignment.then(|| chip(if settings.use_hilbert {
            "Reassign + Hilbert"
        } else {
            "Reassign"
        })),
    ].into_iter().flatten()] => form!(
        pick_from("FFT size", &FFT_OPTIONS[..], settings.fft_size.get(), FftSize);
        pick("Window", settings.window, Window);
        toggle("Reassignment", settings.use_reassignment, UseReassignment);
        settings.use_reassignment.then(|| {
            let cost = context.rate.map(|rate| {
                let reach = hilbert_reach(settings.fft_size, rate);
                chip(format!("+{} lookahead", fmt_ms(reach as f32 / rate.hz(), 2)))
            });
            toggle("Hilbert transform", settings.use_hilbert, UseHilbert).push(cost)
        });
    );
}
