// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::{
    DB_FLOOR_RANGE, FFT_OPTIONS, HOP_DIVISORS, get_closest_hop_divisor, quarter_turn_slider, set,
    settings_messages, settings_pane, settings_view, tilt_slider, update_fft_size,
    update_hop_divisor,
};
use crate::persistence::settings::SpectrogramSettings;
use crate::ui::widgets::{chip, pick, toggle};
use crate::util::audio::{Channel, FrequencyScale, WindowKind};
use crate::visuals::options::PianoRollOverlay;

settings_pane!(SpectrogramSettings);

settings_messages!(pane, settings, value {
    FftSize(usize) => update_fft_size(&mut settings.fft_size, &mut settings.hop_size, value);
    HopDivisor(usize) => update_hop_divisor(settings.fft_size, &mut settings.hop_size, value);
    Window(WindowKind) => set(&mut settings.window, value);
    Source(Channel) => set(&mut settings.source, value);
    Scale(FrequencyScale) => set(&mut settings.frequency_scale, value);
    UseReassignment(bool) => set(&mut settings.use_reassignment, value);
    UseHilbert(bool) => set(&mut settings.use_hilbert, value);
    FloorDb(f32) => settings.floor_db.set(value);
    TiltDb(f32) => settings.tilt_db.set(value);
    Rotation(i8) => set(&mut settings.rotation, value);
    Looping(bool) => set(&mut settings.looping, value);
    PianoRoll(PianoRollOverlay) => set(&mut settings.piano_roll_overlay, value);
});

settings_view! {
    pane as settings {
        let hop_divisor = get_closest_hop_divisor(settings.fft_size.get(), settings.hop_size.get());
    }
    "Display" => form!(
        pick("Source", Channel::ALL, settings.source, Source);
        pick("Frequency scale", FrequencyScale::ALL, settings.frequency_scale, Scale);
        pick(
            "Piano roll overlay", PianoRollOverlay::ALL,
            settings.piano_roll_overlay, PianoRoll
        );
        slider!("Floor", settings.floor_db.get(), DB_FLOOR_RANGE, FloorDb, "{:.0} dB");
        tilt_slider(settings.tilt_db.get(), TiltDb);
        quarter_turn_slider(settings.rotation, Rotation);
        toggle("Loop", settings.looping, Looping);
    );
    "Analysis" [[
        Some(chip(format!("FFT {}", settings.fft_size.get()))),
        Some(chip(settings.window.label())),
        settings.use_reassignment.then(|| chip(if settings.use_hilbert {
            "Reassign + Hilbert"
        } else {
            "Reassign"
        })),
    ].into_iter().flatten()] => form!(
        pick("FFT size", &FFT_OPTIONS[..], settings.fft_size.get(), FftSize);
        pick("Hop divisor", &HOP_DIVISORS[..], hop_divisor, HopDivisor);
        pick("Window", WindowKind::ALL, settings.window, Window);
        toggle("Reassignment", settings.use_reassignment, UseReassignment);
        settings.use_reassignment.then(|| toggle("Hilbert transform", settings.use_hilbert, UseHilbert));
    );
}
