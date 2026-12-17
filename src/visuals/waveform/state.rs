// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::processor::{BAND_COUNT, WAVEFORM_CHANNELS, WaveFrame, WaveformPreview, WaveformUpdate};
use super::render::{WaveHistory, WaveformParams, column_count};
use crate::persistence::settings::WaveformSettings;
use crate::util::{color::color_to_rgba, unpoison};
use crate::visuals::palettes;
use crate::visuals::render::common::{LoopCursor, lane_bounds};
use iced::Color;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const INITIAL_VIEW_COLUMNS: usize = 512;
const SCROLL_CLOCK_TIMEOUT: Duration = Duration::from_millis(100);

crate::macros::default_struct! {
    pub(crate) struct WaveformState {
        data: Arc<Mutex<WaveHistory>> = Arc::default(),
        preview: WaveformPreview = WaveformPreview::default(),
        scroll: (Instant, f32) = (Instant::now(), 0.0),
        snapshot_at: Instant = Instant::now(),
        view_columns: usize = INITIAL_VIEW_COLUMNS,
        quiescent_columns: usize = 0,
        looping: LoopCursor = LoopCursor::default(),
        palette: [Color; BAND_COUNT] = palettes::waveform::COLORS,
        settings: WaveformSettings = WaveformSettings::default(),
        keys: [u64; 2] = std::array::from_fn(|_| crate::visuals::next_key()),
    }
}

impl WaveformState {
    pub fn reset_audio(&mut self) {
        unpoison(self.data.lock()).frames.clear();
        self.preview = WaveformPreview::default();
        let now = Instant::now();
        self.scroll = (now, 0.0);
        self.snapshot_at = now;
        self.quiescent_columns = 0;
        self.looping.position = 0.0;
    }

    pub fn apply_snapshot(&mut self, update: WaveformUpdate<'_>) {
        let now = Instant::now();
        if update.reset || self.stalled(now) {
            self.scroll = (now, update.preview.progress);
        } else {
            self.scroll.1 -= update.columns.len() as f32;
        }
        self.snapshot_at = now;
        self.preview = update.preview;
        if !update.reset && update.columns.is_empty() {
            return;
        }
        let max_columns = self.view_columns;
        let data = &mut unpoison(self.data.lock()).frames;
        if update.reset {
            data.clear();
            self.quiescent_columns = 0;
            self.looping.position = 0.0;
        }
        self.looping.position += update.columns.len() as f64;
        data.retain_back(max_columns);
        if data.capacity() < max_columns {
            data.reserve(max_columns.saturating_sub(data.len()));
        } else if data.capacity() > max_columns.saturating_mul(2) {
            data.shrink_to(max_columns);
        }
        for &columns in update.columns {
            self.quiescent_columns = if columns == WaveFrame::default() {
                self.quiescent_columns.saturating_add(1)
            } else {
                0
            };
            if data.len() == max_columns {
                data.pop_front();
            }
            data.push_back((columns, None));
        }
    }

    // No snapshot has arrived for long enough that audio is paused or stalled.
    fn stalled(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.snapshot_at) > SCROLL_CLOCK_TIMEOUT
    }

    pub(in crate::visuals) fn is_quiescent(&self) -> bool {
        let needed = self.view_columns;
        self.quiescent_columns >= needed
            && unpoison(self.data.lock()).frames.len() >= needed
            && self.preview.columns.unwrap_or_default() == WaveFrame::default()
    }

    pub fn update_view_settings(&mut self, settings: &WaveformSettings) {
        self.settings = *settings;
    }

    crate::visuals::palette_setter!(waveform);

    pub fn visual_params(
        &mut self,
        bounds: iced::Rectangle,
    ) -> impl Iterator<Item = WaveformParams> {
        let now = Instant::now();
        let (last, offset) = self.scroll;
        let elapsed = now.saturating_duration_since(last);
        let stopped = self.stalled(now);
        let speed = self.settings.scroll_speed.get();
        // A loop ends at the newest sample. Scrolling runs on between snapshots, and once audio
        // stops (paused or stalled), redraws keep the image where it was drawn.
        let scroll_offset = if self.settings.looping {
            self.preview.progress
        } else if stopped {
            offset
        } else if elapsed <= SCROLL_CLOCK_TIMEOUT {
            offset + elapsed.as_secs_f32() * speed
        } else {
            self.preview.progress
        }
        .clamp(0.0, 1.0);
        self.scroll = (now, scroll_offset);

        if bounds.width > 0.0 {
            self.view_columns = column_count(bounds.width);
        }
        let held = unpoison(self.data.lock()).frames.len() as f64;
        let period = self.view_columns as f64;
        self.looping.anchor(self.settings.looping, period, held);

        let lanes = [self.settings.channel_1, self.settings.channel_2]
            .into_iter()
            .filter_map(|channel| {
                WAVEFORM_CHANNELS
                    .iter()
                    .position(|&source| source == channel)
            });
        let count = lanes.clone().count();
        lanes.enumerate().filter_map(move |(ch, lane)| {
            Some(WaveformParams {
                bounds: lane_bounds(bounds, count, ch)?,
                lane,
                data: Arc::clone(&self.data),
                preview: WaveformPreview {
                    progress: scroll_offset,
                    ..self.preview
                },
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
    use crate::dsp::{AudioBlock, SampleRate};
    use crate::visuals::options::ScrollSpeed;
    use crate::visuals::waveform::processor::{Bands, WaveformConfig, WaveformProcessor};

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
                elapsed += samples.len();
                let params = state.visual_params(bounds).next().unwrap();
                let edge = params.looping.unwrap().column() + f64::from(params.preview.progress);
                assert_eq!(edge, elapsed as f64 * 0.5 % 4.0, "batch={batch}");
            }
        }
    }
}
