// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

//! Feeds audio and silence to visuals in timeline order.
//!
//! Capture stays at its negotiated PipeWire quantum. DSP work is amortized into
//! sample-rate-scaled batches so compositor cadence does not become DSP cadence.

use crate::dsp::{AudioFormat, MAX_AUDIO_CHANNELS, SampleRate};
use crate::infra::pipewire::{AudioReader, CapturedSpan};
use crate::persistence::settings::VisualSettings;
use crate::visuals::registry::VisualManager;
use std::time::Instant;

const SILENCE_CHUNK_FRAMES: usize = 4_096;
// Per-span limit; longer silence resets audio state.
const MAX_SILENCE_SECONDS: u64 = 4;
static SILENCE: [f32; SILENCE_CHUNK_FRAMES * MAX_AUDIO_CHANNELS] =
    [0.0; SILENCE_CHUNK_FRAMES * MAX_AUDIO_CHANNELS];

crate::macros::default_struct! {
    struct DspBatcher {
        samples: Vec<f32> = Vec::with_capacity(
            SILENCE.len() + SampleRate::must(SampleRate::MAX).batch_frames() * MAX_AUDIO_CHANNELS,
        ),
        format: Option<AudioFormat>,
        last_frame: Option<Instant>,
        lag_frames: f64,
    }
}

impl DspBatcher {
    fn push(&mut self, manager: &mut VisualManager, samples: &[f32], format: AudioFormat) {
        if self.format != Some(format) {
            self.clear();
            self.format = Some(format);
        }
        let batch = format.sample_rate().batch_frames() * format.channels();
        let ready = (self.samples.len() + samples.len()) / batch * batch;
        if ready == 0 {
            self.samples.extend_from_slice(samples);
            return;
        }
        let (mut input, tail) = samples.split_at(ready - self.samples.len());
        if !self.samples.is_empty() {
            self.samples.extend_from_slice(input);
            input = &self.samples;
        }
        self.lag_frames += (ready / format.channels()) as f64;
        for chunk in input.chunks(batch * 4) {
            manager.ingest_samples(chunk, format);
        }
        self.samples.clear();
        self.samples.extend_from_slice(tail);
    }

    // Ingest immediately, but display within the last complete batch. A speed
    // change on the next batch can never move already presented audio backward.
    fn present(&mut self, manager: &VisualManager, now: Instant) {
        let Some(format) = self.format else { return };
        // Keep the paused frame until the first new batch reaches the visuals.
        if self.last_frame.is_none() && self.lag_frames == 0.0 {
            return;
        }
        let rate = format.sample_rate();
        if let Some(last) = self.last_frame.replace(now) {
            self.lag_frames -=
                now.saturating_duration_since(last).as_secs_f64() * f64::from(rate.get());
        }
        self.lag_frames = self.lag_frames.clamp(0.0, rate.batch_frames() as f64);
        manager.present(-self.lag_frames);
    }

    fn push_silence(&mut self, manager: &mut VisualManager, frames: u64, format: AudioFormat) {
        if frames > MAX_SILENCE_SECONDS * format.rate() {
            self.reset(manager);
            return;
        }
        let capacity = SILENCE.len() / format.channels();
        for start in (0..frames).step_by(capacity) {
            let chunk = (frames - start).min(capacity as u64) as usize;
            self.push(manager, &SILENCE[..chunk * format.channels()], format);
        }
    }

    fn reset(&mut self, manager: &mut VisualManager) {
        self.clear();
        manager.reset_audio();
    }

    fn clear(&mut self) {
        self.samples.clear();
        self.format = None;
        self.last_frame = None;
        self.lag_frames = 0.0;
    }
}

pub(crate) struct MeterEngine {
    audio: AudioReader,
    batcher: DspBatcher,
    visuals: VisualManager,
    paused: bool,
}

impl MeterEngine {
    pub fn new(mut audio: AudioReader, visuals: VisualManager) -> Self {
        audio.set_active(visuals.has_enabled());
        Self {
            audio,
            batcher: DspBatcher::default(),
            visuals,
            paused: false,
        }
    }

    pub fn running(&self) -> bool {
        !self.paused && self.visuals.has_enabled()
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn advance(&mut self, now: Instant, allow_quiescence: bool) -> bool {
        if !self.running() {
            return false;
        }
        let (batcher, visuals) = (&mut self.batcher, &mut self.visuals);
        self.audio.drain(now, |span| match span {
            CapturedSpan::Pcm { samples, format } => batcher.push(visuals, samples, format),
            CapturedSpan::Silence { frames, format } => {
                batcher.push_silence(visuals, frames, format)
            }
            CapturedSpan::Reset => batcher.reset(visuals),
        });
        batcher.present(visuals, now);
        allow_quiescence
            && visuals.is_quiescent()
            && batcher.samples.iter().all(|&sample| sample == 0.0)
            && self.audio.sleep_until_signal()
    }

    pub fn wake(&mut self) -> bool {
        let running = self.running();
        if running && self.audio.set_active(true) {
            self.batcher.clear();
        }
        running
    }

    pub fn apply_visual_settings(
        &mut self,
        settings: &VisualSettings,
        previous: &VisualSettings,
    ) -> bool {
        let was_active = self.visuals.has_enabled();
        let toggled = self.visuals.apply_visual_settings(settings, Some(previous));
        if was_active != self.visuals.has_enabled() {
            self.sync_capture();
        }
        toggled
    }

    pub fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        self.sync_capture();
    }

    fn sync_capture(&mut self) {
        self.audio.set_active(self.running());
        self.batcher.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::visuals::VisualKind;
    use crate::dsp::AudioBlock;
    use crate::persistence::settings::{SpectrogramSettings, VisualConfig};
    use crate::util::audio::sine_wave;
    use crate::visuals::Processor;
    use crate::visuals::loudness::processor::{LoudnessProcessor, LoudnessSnapshot, Programme};
    use crate::visuals::registry::single_visual;

    fn loudness() -> VisualManager {
        let mut manager = VisualManager::default();
        manager.enable(VisualConfig::Loudness(Default::default()));
        manager
    }

    fn snapshot(manager: &VisualManager) -> (LoudnessSnapshot, Programme) {
        manager.states.loudness.borrow().snapshot()
    }

    #[test]
    fn pause_gates_capture_and_holds_the_last_presented_batch() {
        use crate::visuals::options::ScrollSpeed;
        use std::time::Duration;
        let mut manager = VisualManager::default();
        manager.enable(VisualConfig::Spectrogram(Default::default()));
        let mut meter = MeterEngine::new(crate::infra::pipewire::test_audio_reader(), manager);
        let format = AudioFormat::fallback(1, SampleRate::DEFAULT);
        let now = Instant::now();
        assert!(meter.audio.is_active());
        meter.advance(now, false); // Drain the test reader's initial disconnect.
        let config = |speed| {
            VisualConfig::Spectrogram(SpectrogramSettings {
                scroll_speed: ScrollSpeed::must(speed),
                use_reassignment: false,
                ..Default::default()
            })
        };
        let show = |m: &mut MeterEngine, speed, frames, ms| {
            m.visuals.enable(config(speed));
            m.batcher
                .push(&mut m.visuals, &[0.5; 4096][..frames], format);
            m.advance(now + Duration::from_millis(ms), false);
            let state = m.visuals.states.spectrogram.borrow();
            let p = state.visual_params(Default::default(), [0.0, 1.0]).unwrap();
            p.elapsed_columns as f64 + f64::from(p.scroll_offset)
        };
        // At 750 px/s, 2 ms advances 1.5 px and a full batch spans 4 px.
        let start = show(&mut meter, 750.0, 4096, 0);
        assert_eq!(show(&mut meter, 750.0, 0, 2), start + 1.5);
        assert_eq!(show(&mut meter, 750.0, 0, 6), start + 4.0);
        let paused = show(&mut meter, 187.5, 256, 7);
        assert_eq!(paused, start + 4.1875);
        meter.toggle_pause();
        assert!(!meter.audio.is_active());
        meter.toggle_pause();
        assert!(meter.audio.is_active());
        assert_eq!(show(&mut meter, 187.5, 100, 8), paused);

        let mut settings = single_visual(VisualKind::Spectrogram);
        settings.set_config(config(187.5));
        let mut both = settings.clone();
        both.set_enabled(VisualKind::Loudness, true);
        assert!(meter.apply_visual_settings(&both, &settings));
        assert_eq!(meter.batcher.samples, [0.5; 100]);
        settings.set_enabled(VisualKind::Spectrogram, false);
        assert!(meter.apply_visual_settings(&settings, &both));
        assert!(!meter.audio.is_active());
        assert!(meter.batcher.samples.is_empty());
    }

    #[test]
    fn batches_deliver_audio_without_mixing_generations_or_reallocating() {
        let mut manager = loudness();
        let mut batcher = DspBatcher::default();
        let storage = (batcher.samples.as_ptr(), batcher.samples.capacity());
        for (rate, generation) in [(48_000, 1), (48_000, 2), (96_000, 3)] {
            let mut format = AudioFormat::fallback(2, SampleRate::must(rate));
            format.generation = generation;
            let batch = rate as usize / 48_000 * 256 * 2;
            let samples: Vec<_> = sine_wave(1_000.0, rate as f32, batch, 0.5)
                .into_iter()
                .flat_map(|sample| [sample, -sample * 0.5])
                .collect();
            let mut reference = LoudnessProcessor::new(Default::default());
            let before = snapshot(&manager);
            batcher.push(&mut manager, &samples[..batch - 2], format);
            assert_eq!(snapshot(&manager), before);
            for (start, end) in [(batch - 2, batch), (batch, batch * 2)] {
                batcher.push(&mut manager, &samples[start..end], format);
                assert_eq!(
                    snapshot(&manager),
                    reference.process_block(&AudioBlock::new(&samples[end - batch..end], format))
                );
            }
            assert!(batcher.samples.is_empty());
            batcher.push(&mut manager, &[9.0; 2], format);
            assert_eq!(
                (batcher.samples.as_ptr(), batcher.samples.capacity()),
                storage
            );
        }
    }

    #[test]
    fn full_silence_chunks_fit_after_partial_high_rate_batches() {
        let mut manager = VisualManager::default();
        let mut batcher = DspBatcher::default();
        let capacity = batcher.samples.capacity();
        let format = AudioFormat::fallback(MAX_AUDIO_CHANNELS, SampleRate::must(SampleRate::MAX));
        let partial = format.sample_rate().batch_frames() - 1;
        batcher.push_silence(&mut manager, partial as u64, format);
        batcher.push_silence(&mut manager, SILENCE_CHUNK_FRAMES as u64, format);
        assert_eq!(batcher.samples.capacity(), capacity);
        assert_eq!(batcher.samples.len(), partial * MAX_AUDIO_CHANNELS);
    }

    #[test]
    fn reenabled_visuals_discard_audio_from_before_the_gap() {
        let mut manager = loudness();
        let enabled = single_visual(VisualKind::Loudness);
        let mut disabled = enabled.clone();
        disabled.set_enabled(VisualKind::Loudness, false);
        let reset = snapshot(&manager);
        let format = AudioFormat::fallback(1, SampleRate::DEFAULT);
        let signal = sine_wave(1_000.0, 48_000.0, 48_000, 0.5);
        for bulk in [false, true] {
            manager.ingest_samples(&signal, format);
            let before = snapshot(&manager);
            assert!(before.0.momentary_loudness > reset.0.momentary_loudness);
            assert!(!manager.apply_visual_settings(&enabled, Some(&enabled)));
            assert_eq!(snapshot(&manager), before);
            assert!(manager.apply_visual_settings(&disabled, Some(&enabled)));
            manager.ingest_samples(&vec![0.0; 4 * 48_000], format);
            assert_eq!(snapshot(&manager), reset);
            if bulk {
                manager.apply_visual_settings(&Default::default(), None);
            } else {
                assert!(manager.apply_visual_settings(&enabled, Some(&disabled)));
            }
            assert_eq!(snapshot(&manager), reset, "bulk={bulk}");
            let silence = AudioBlock::new(&[0.0; 256], format);
            manager.ingest_samples(silence.samples, format);
            let mut reference = LoudnessProcessor::new(Default::default());
            assert_eq!(snapshot(&manager), reference.process_block(&silence));
        }
    }

    #[test]
    fn silence_preserves_loudness_history_before_the_hard_reset() {
        let mut manager = loudness();
        let mut batcher = DspBatcher::default();
        let format = AudioFormat::fallback(1, SampleRate::DEFAULT);
        let signal = sine_wave(1_000.0, 48_000.0, 256 * 80, 0.5);
        let reset_level = snapshot(&manager).0.short_term_loudness;
        for frames in [48_000, 144_001, 192_000, 192_001] {
            batcher.reset(&mut manager);
            batcher.push(&mut manager, &signal, format);
            let (before, programme) = snapshot(&manager);
            assert!(before.short_term_loudness > reset_level);
            assert!(programme.integrated.is_some());
            let mut reference = LoudnessProcessor::new(Default::default());
            reference.process_block(&AudioBlock::new(&signal, format));
            batcher.push(&mut manager, &[0.0], format);
            batcher.push_silence(&mut manager, frames, format);
            let (after, after_programme) = snapshot(&manager);
            let expected = if frames > 192_000 {
                assert!(batcher.samples.is_empty());
                assert_eq!(after_programme, programme);
                reset_level
            } else {
                reference
                    .process_block(&AudioBlock::new(
                        &vec![0.0; (frames as usize + 1) / 256 * 256],
                        format,
                    ))
                    .0
                    .short_term_loudness
            };
            assert_eq!(after.short_term_loudness, expected, "frames={frames}");
            assert_eq!(batcher.format.is_none(), frames > 192_000);
        }
    }
}
