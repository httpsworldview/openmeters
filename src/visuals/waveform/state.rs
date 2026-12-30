// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::processor::{
    BAND_COUNT, WAVEFORM_CHANNELS, WaveFrame, WaveformPreview, WaveformProcessor, WaveformUpdate,
};
use super::render::{WaveHistory, WaveformParams, column_count};
use crate::persistence::settings::WaveformSettings;
use crate::util::{color::color_to_rgba, unpoison};
use crate::visuals::Processor;
use crate::visuals::palettes;
use crate::visuals::registry::VisualState;
use crate::visuals::render::common::{LoopCursor, lane_bounds};
use iced::Color;
use std::sync::{Arc, Mutex};

const INITIAL_VIEW_COLUMNS: usize = 512;

crate::macros::default_struct! {
    pub(crate) struct WaveformState {
        data: Arc<Mutex<WaveHistory>>,
        preview: WaveformPreview,
        pub(in crate::visuals) offset_frames: f64,
        view_columns: usize = INITIAL_VIEW_COLUMNS,
        quiescent_columns: usize,
        looping: LoopCursor,
        palette: [Color; BAND_COUNT] = palettes::waveform::COLORS,
        settings: WaveformSettings,
        keys: [u64; 2] = std::array::from_fn(|_| crate::visuals::next_key()),
    }
}

impl VisualState<WaveformProcessor> for WaveformState {
    type Settings = WaveformSettings;
    crate::visuals::palette_setter!(waveform);

    fn configure(&mut self, processor: &mut WaveformProcessor, settings: &WaveformSettings) {
        processor.update_config(settings.applied_to(processor.config()));
        self.settings = *settings;
    }

    fn reset_audio(&mut self) {
        unpoison(self.data.lock()).frames.clear();
        self.preview = WaveformPreview::default();
        self.offset_frames = 0.0;
        self.quiescent_columns = 0;
        self.looping.position = 0.0;
    }

    fn is_quiescent(&self) -> bool {
        let needed = self.retained_columns();
        self.quiescent_columns >= needed
            && unpoison(self.data.lock()).frames.len() >= needed
            && self.preview.columns.unwrap_or_default() == WaveFrame::default()
    }

    fn apply_snapshot(&mut self, update: WaveformUpdate<'_>) {
        if update.reset {
            self.reset_audio();
        }
        self.preview = update.preview;
        let columns = update.columns;
        if columns.is_empty() {
            return;
        }
        let limit = self.retained_columns();
        let data = &mut unpoison(self.data.lock()).frames;
        self.looping.position += columns.len() as f64;
        data.retain_back(limit.saturating_sub(columns.len()));
        if data.capacity() > 2 * limit {
            data.shrink_to(limit);
        }
        data.reserve(limit - data.len());
        for &frame in &columns[columns.len().saturating_sub(limit)..] {
            self.quiescent_columns = if frame == WaveFrame::default() {
                self.quiescent_columns.saturating_add(1)
            } else {
                0
            };
            data.push_back((frame, None));
        }
    }
}

impl WaveformState {
    fn retained_columns(&self) -> usize {
        self.view_columns + self.preview.scroll_margin
    }

    pub fn visual_params(
        &mut self,
        bounds: iced::Rectangle,
    ) -> impl Iterator<Item = WaveformParams> {
        let mut scroll_offset = self.preview.progress;
        if !self.settings.looping {
            scroll_offset += (self.offset_frames * self.preview.pixels_per_frame) as f32;
        }
        if bounds.width > 0.0 {
            self.view_columns = column_count(bounds.width);
        }
        let held = unpoison(self.data.lock()).frames.len() as f64;
        let period = self.view_columns as f64;
        self.looping.anchor(self.settings.looping, period, held);

        let lane = |channel| {
            WAVEFORM_CHANNELS
                .iter()
                .position(|&source| source == channel)
        };
        let lanes = [self.settings.channel_1, self.settings.channel_2]
            .into_iter()
            .filter_map(lane);
        let count = lanes.clone().count();
        lanes.enumerate().filter_map(move |(ch, lane)| {
            Some(WaveformParams {
                bounds: lane_bounds(bounds, count, ch)?,
                lane,
                data: Arc::clone(&self.data),
                preview: self.preview.columns,
                scroll_offset,
                color_mode: self.settings.color_mode,
                history_mode: self.settings.history_mode,
                looping: self.settings.looping.then_some(self.looping),
                band_db_floor: self.settings.band_db_floor.get(),
                palette: self.palette.map(color_to_rgba),
                key: self.keys[ch],
            })
        })
    }
}

crate::visuals::visualization_widget!(Waveform, WaveformState);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::{AudioBlock, AudioFormat, SampleRate};
    use crate::visuals::options::ScrollSpeed;
    use crate::visuals::waveform::processor::{Bands, WaveformConfig, WaveformProcessor};

    #[test]
    fn faster_scroll_retains_the_left_edge_before_presentation() {
        use crate::domain::visuals::VisualKind;
        use crate::persistence::settings::VisualConfig;
        use crate::visuals::registry::{VisualContent, VisualManager};
        let bounds = iced::Rectangle::with_size(iced::Size::new(4.0, 10.0));
        let mut manager = VisualManager::default();
        let VisualContent::Waveform(state) = manager.set_enabled(VisualKind::Waveform, true) else {
            unreachable!()
        };
        state.borrow_mut().visual_params(bounds).next().unwrap();
        let format = AudioFormat::fallback(1, SampleRate::DEFAULT);
        // After filling the view, 2/3 then 5 1/3 columns force a six-column margin.
        let fast = (1000.0, 1, 16.0 / 3.0, 10);
        for (speed, count, lag, held) in [(187.5, 6, 1.0, 5), (125.0, 1, 0.0, 5), fast] {
            manager.apply_config(VisualConfig::Waveform(WaveformSettings {
                scroll_speed: ScrollSpeed::must(speed),
                ..Default::default()
            }));
            manager.ingest_samples(&vec![0.5; count * 256], format);
            manager.present(-256.0);
            let params = state.borrow_mut().visual_params(bounds).next().unwrap();
            assert_eq!(params.scroll_offset, -lag);
            assert_eq!(unpoison(params.data.lock()).frames.len(), held);
        }
    }

    #[test]
    fn loop_edge_follows_audio_from_the_first_partial_column() {
        let bounds = iced::Rectangle::with_size(iced::Size::new(4.0, 10.0));
        for batch in [1, 5, 17, 39] {
            let mut state = WaveformState::default();
            state.settings.looping = true;
            state.settings.scroll_speed = ScrollSpeed::must(500.0);
            state.visual_params(bounds).next().unwrap();
            let mut processor = WaveformProcessor::new(WaveformConfig {
                scroll_speed: state.settings.scroll_speed,
                bands: Bands::Off,
                ..Default::default()
            });
            let mut elapsed = 0;
            for samples in [0.0; 39].chunks(batch) {
                let block = AudioBlock::fallback(samples, 1, SampleRate::must(1_000));
                state.apply_snapshot(processor.process_block(&block));
                state.offset_frames = -1.0;
                elapsed += samples.len();
                let params = state.visual_params(bounds).next().unwrap();
                let edge = params.looping.unwrap().column() + f64::from(params.scroll_offset);
                assert_eq!(edge, elapsed as f64 * 0.5 % 4.0, "batch={batch}");
            }
        }
    }
}
