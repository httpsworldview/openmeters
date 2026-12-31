// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::Processor;
use crate::domain::visuals::VisualKind;
use crate::dsp::{AudioBlock, AudioFormat};
use crate::persistence::settings::{PaletteSettings, ThemeFile, VisualConfig, VisualSettings};
use crate::util::set_if_changed;
use iced::Element;
use std::cell::RefCell;
use std::rc::Rc;

pub(super) trait VisualState<P: Processor> {
    type Settings;
    fn configure(&mut self, processor: &mut P, settings: &Self::Settings);
    fn set_palette(&mut self, palette: Option<&PaletteSettings>);
    fn apply_snapshot(&mut self, snapshot: P::Snapshot<'_>);
    fn reset_audio(&mut self);
    fn is_quiescent(&self) -> bool;
    fn prepare(&mut self, _processor: &mut P) {}
    fn discard_measurement(&mut self) {}
    fn ignores_audio(&self) -> bool {
        false
    }
}

struct Visual<P> {
    enabled: bool,
    pending_audio: bool,
    processor: P,
}

impl<P: Processor> Visual<P> {
    fn apply<S: VisualState<P>>(
        &mut self,
        state: &mut S,
        settings: Option<&S::Settings>,
        enabled: bool,
    ) -> bool {
        if let Some(settings) = settings {
            state.configure(&mut self.processor, settings);
            self.pending_audio = true;
        }
        let toggled = set_if_changed(&mut self.enabled, enabled);
        if toggled {
            self.reset(state);
            state.discard_measurement();
        }
        toggled
    }

    fn reset(&mut self, state: &mut impl VisualState<P>) {
        self.processor.reset_audio();
        state.reset_audio();
        self.pending_audio = true;
    }

    fn ingest(&mut self, state: &mut impl VisualState<P>, block: &AudioBlock<'_>, signal: bool) {
        state.prepare(&mut self.processor);
        self.pending_audio |= signal;
        let Some(snapshot) = self.processor.process_block(block).into() else {
            return;
        };
        state.apply_snapshot(snapshot);
        self.pending_audio = signal || self.processor.has_buffered_signal();
    }

    fn is_quiescent(&self, state: &impl VisualState<P>) -> bool {
        (!self.pending_audio || state.ignores_audio()) && state.is_quiescent()
    }
}

macro_rules! visuals {
    ($($module:ident => $variant:ident($processor:ident, $state:ident, $settings:ident)),+) => {
        $(use super::$module::{processor::$processor, state::$state};)+

        pub(crate) const CATALOG: [VisualKind; VisualKind::ALL.len()] = [$(VisualKind::$variant),+];

        #[derive(Default)]
        pub(crate) struct VisualStates {
            $(pub(crate) $module: RefCell<$state>,)+
        }

        impl VisualStates {
            pub fn render<M: 'static>(&self, kind: VisualKind) -> Element<'_, M> {
                match kind { $(VisualKind::$variant => super::$module::state::widget(&self.$module),)+ }
            }

            pub fn apply_palette(&self, kind: VisualKind, palette: Option<&PaletteSettings>) {
                match kind { $(VisualKind::$variant => self.$module.borrow_mut().set_palette(palette),)+ }
            }
        }

        crate::macros::default_struct! {
            pub(crate) struct VisualManager {
                pub states: Rc<VisualStates>,
                $($module: Visual<$processor> = Visual {
                    enabled: false,
                    pending_audio: false,
                    processor: $processor::new(Default::default()),
                },)+
                format_generation: Option<u64>,
            }
        }

        impl VisualManager {
            fn apply(&mut self, config: VisualConfig, changed: bool, enabled: bool) -> bool {
                match config { $(VisualConfig::$variant(value) => self.$module.apply(
                    &mut *self.states.$module.borrow_mut(), changed.then_some(&value), enabled,
                ),)+ }
            }

            fn is_enabled(&self, kind: VisualKind) -> bool {
                match kind { $(VisualKind::$variant => self.$module.enabled,)+ }
            }

            pub fn has_enabled(&self) -> bool {
                $(self.$module.enabled)||+
            }

            pub fn is_quiescent(&self) -> bool {
                $((!self.$module.enabled || self.$module.is_quiescent(&*self.states.$module.borrow())))&&+
            }

            pub fn reset_audio(&mut self) {
                self.format_generation = None;
                $(self.$module.reset(&mut *self.states.$module.borrow_mut());)+
            }

            fn ingest(&mut self, block: &AudioBlock<'_>, signal: bool) {
                $(if self.$module.enabled {
                    self.$module.ingest(&mut *self.states.$module.borrow_mut(), block, signal);
                })+
            }
        }
    };
}

super::for_each_visual!(visuals);

impl VisualStates {
    /// Palettes equal in `previous` are kept, so a drag previewed elsewhere stays shown.
    pub fn apply_palettes(&self, theme: &ThemeFile, previous: Option<&ThemeFile>) {
        for &kind in VisualKind::ALL {
            let palette = theme.palettes.get(&kind);
            if previous.is_none_or(|previous| previous.palettes.get(&kind) != palette) {
                self.apply_palette(kind, palette);
            }
        }
    }
}

impl VisualManager {
    #[cfg(test)]
    pub(crate) fn enable(&mut self, config: VisualConfig) {
        self.apply(config, true, true);
    }

    pub fn apply_visual_settings(
        &mut self,
        settings: &VisualSettings,
        previous: Option<&VisualSettings>,
    ) -> bool {
        let mut toggled = false;
        for &kind in VisualKind::ALL {
            let config = settings.config(kind);
            let enabled = settings.is_enabled(kind);
            let changed = previous.is_none_or(|old| old.config(kind) != config);
            if changed || self.is_enabled(kind) != enabled {
                toggled |= self.apply(config, changed, enabled);
            }
        }
        toggled
    }

    pub fn present(&self, offset_frames: f64) {
        if self.spectrogram.enabled {
            self.states.spectrogram.borrow_mut().offset_frames = offset_frames;
        }
        if self.waveform.enabled {
            self.states.waveform.borrow_mut().offset_frames = offset_frames;
        }
    }

    pub fn ingest_samples(&mut self, samples: &[f32], format: AudioFormat) {
        if self
            .format_generation
            .is_some_and(|old| old != format.generation)
        {
            self.reset_audio();
        }
        self.format_generation = Some(format.generation);
        let signal = samples.iter().any(|&sample| sample != 0.0);
        self.ingest(&AudioBlock::new(samples, format), signal);
    }
}

pub(crate) type VisualManagerHandle = Rc<RefCell<VisualManager>>;

#[cfg(test)]
pub(crate) fn single_visual(kind: VisualKind) -> VisualSettings {
    let mut settings = VisualSettings::default();
    for &other in VisualKind::ALL {
        settings.set_enabled(other, other == kind);
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::SampleRate;
    use crate::visuals::options::{
        CorrelationMeterMode, StereometerMode, WaveformColorMode, WaveformHistoryMode,
    };
    use crate::visuals::stereometer::processor::Bands as StereometerBands;
    use crate::visuals::waveform::processor::Bands as WaveformBands;

    #[test]
    fn typed_updates_follow_the_variant_and_keep_enablement() {
        use crate::persistence::settings::*;
        let mut manager = VisualManager::default();
        let previous = single_visual(VisualKind::Spectrum);
        assert!(manager.apply_visual_settings(&previous, None));
        let rate = SampleRate::must(96_000);
        manager.ingest_samples(&[0.0; 256], AudioFormat::fallback(1, rate));
        let mut settings = previous.clone();
        for config in [
            VisualConfig::Loudness(LoudnessSettings {
                left_mode: crate::visuals::options::MeterMode::RmsFast,
                ..Default::default()
            }),
            VisualConfig::Oscilloscope(OscilloscopeSettings {
                stacked: true,
                persistence_time_constant: crate::util::audio::Seconds::must(0.25),
                ..Default::default()
            }),
            VisualConfig::Waveform(WaveformSettings {
                scroll_speed: crate::visuals::options::ScrollSpeed::must(72.0),
                color_mode: WaveformColorMode::Static,
                history_mode: WaveformHistoryMode::Off,
                ..Default::default()
            }),
            VisualConfig::Spectrogram(SpectrogramSettings {
                fft_size: crate::util::audio::FftSize::must(2048),
                source: crate::util::audio::Channel::Right,
                rotation: -1,
                ..Default::default()
            }),
            VisualConfig::Spectrum(SpectrumSettings {
                fft_size: crate::util::audio::FftSize::must(4096),
                show_grid: false,
                ..Default::default()
            }),
            VisualConfig::Stereometer(StereometerSettings {
                target_sample_count: 800,
                mode: StereometerMode::Lissajous,
                correlation_meter: CorrelationMeterMode::MultiBand,
                flip: false,
                ..Default::default()
            }),
        ] {
            settings.set_config(config);
        }
        assert!(!manager.apply_visual_settings(&settings, Some(&previous)));
        let spectrum = manager.spectrum.processor.config();
        let spectrogram = manager.spectrogram.processor.config();
        let waveform = manager.waveform.processor.config();
        let stereometer = manager.stereometer.processor.config();
        assert_eq!(waveform.bands, WaveformBands::Off);
        assert_eq!(stereometer.bands, StereometerBands::Correlations);
        assert_eq!(spectrum.sample_rate, rate);
        assert_eq!(spectrum.fft_size.get(), 4096);
        assert_eq!(spectrogram.fft_size.get(), 2048);
        assert_eq!(spectrogram.source, crate::util::audio::Channel::Right);
        for &kind in VisualKind::ALL {
            assert_eq!(manager.is_enabled(kind), kind == VisualKind::Spectrum);
        }
    }

    #[test]
    fn visuals_go_quiet_after_signal_and_wake_on_buffered_signal() {
        let format = AudioFormat::fallback(2, SampleRate::DEFAULT);
        let tone = crate::util::audio::sine_wave(440.0, 48_000.0, 96_000, 0.5);
        for &kind in VisualKind::ALL {
            let mut manager = VisualManager::default();
            manager.enable(VisualConfig::default_for(kind));
            manager.states.spectrogram.borrow_mut().view_width = 400;
            for chunk in tone
                .chunks(512)
                .chain(std::iter::repeat_n(&[0.0; 512][..], 2_000))
            {
                manager.ingest_samples(chunk, format);
            }
            assert!(manager.is_quiescent(), "{kind:?}");
            manager.ingest_samples(&[0.25; 2], format);
            assert!(!manager.is_quiescent(), "{kind:?}");
        }
    }
}
