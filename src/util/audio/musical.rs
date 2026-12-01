// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

const A440_HZ: f32 = 440.0;
const A440_MIDI: i32 = 69;
const SEMITONES_PER_OCTAVE: i32 = 12;
const MIDI_OCTAVE_OFFSET: i32 = 1;

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MusicalNote {
    pub midi_number: i32,
}

impl MusicalNote {
    pub fn from_frequency(freq_hz: f32) -> Option<Self> {
        NoteInfo::from_frequency(freq_hz).map(|info| info.note)
    }

    pub fn from_midi(midi_number: i32) -> Self {
        Self { midi_number }
    }

    fn name(self) -> &'static str {
        NOTE_NAMES[self.midi_number.rem_euclid(SEMITONES_PER_OCTAVE) as usize]
    }

    pub fn octave(self) -> i32 {
        self.midi_number.div_euclid(SEMITONES_PER_OCTAVE) - MIDI_OCTAVE_OFFSET
    }

    pub fn to_frequency(self) -> f32 {
        A440_HZ * ((self.midi_number - A440_MIDI) as f32 / SEMITONES_PER_OCTAVE as f32).exp2()
    }

    pub fn is_black(self) -> bool {
        self.name().len() == 2
    }
}

impl std::fmt::Display for MusicalNote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(&format!("{}{}", self.name(), self.octave()))
    }
}

pub struct NoteInfo {
    pub note: MusicalNote,
    pub cents: i32,
}

impl NoteInfo {
    pub fn from_frequency(freq_hz: f32) -> Option<Self> {
        let freq_hz = crate::util::finite_positive(freq_hz)?;
        let midi = A440_MIDI as f32 + SEMITONES_PER_OCTAVE as f32 * (freq_hz / A440_HZ).log2();
        midi.is_finite().then(|| Self {
            note: MusicalNote::from_midi(midi.round() as i32),
            cents: ((midi - midi.round()) * 100.0).round() as i32,
        })
    }

    pub fn fmt_note_cents(self) -> String {
        format!("{:<3} {:<+3}", self.note, self.cents)
    }
}
