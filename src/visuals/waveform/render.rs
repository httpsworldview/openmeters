// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use iced::Rectangle;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crate::util::{
    audio::{DB_FLOOR, power_to_db},
    color::{lerp_rgba, ramp_segment, rgba_scale_alpha},
};
use crate::visuals::options::{WaveformColorMode, WaveformHistoryMode};
use crate::visuals::render::common::sdf_primitive;
use crate::visuals::render::common::{
    ClipTransform, GeometryScratch, LoopCursor, amplitude_y, column_pair_instance,
    extend_filled_line, quad_instance,
};
use crate::visuals::waveform::processor::{
    BAND_COUNT, DERIVED_CHANNELS, WAVEFORM_SILENCE_AMPLITUDE, WaveColumn, WaveFrame,
};

const MAX_COLUMN_CAPACITY: usize = 8_192;

const BAND_LINE_WIDTH: f32 = 1.5;
const BAND_FILL_ALPHA: f32 = 0.15;
const MIN_COLUMN_HEIGHT_PIXELS: f32 = 1.0;
const LOUDNESS_QUIET_DB: f32 = -36.0;
// Where the palette's colors sit between quiet and full scale.
const LOUDNESS_STOPS: [f32; BAND_COUNT] = [0.0, 0.5, 1.0];

#[derive(Debug)]
pub struct WaveformParams {
    pub bounds: Rectangle,
    pub lane: usize,
    pub data: Arc<Mutex<WaveHistory>>,
    pub preview: Option<WaveFrame>,
    // From the newest complete column to the live edge, in logical pixels.
    pub scroll_offset: f32,
    pub color_mode: WaveformColorMode,
    pub history_mode: WaveformHistoryMode,
    pub looping: Option<LoopCursor>,
    pub band_db_floor: f32,
    pub palette: [[f32; 4]; BAND_COUNT],
    pub key: u64,
}

// Frames, oldest first, each with its lanes' column colors once drawn. A column's color depends
// only on it, the palette and the color mode, so it is kept until they change.
#[derive(Debug, Default)]
pub struct WaveHistory {
    pub(super) frames: VecDeque<(WaveFrame, Option<[[f32; 4]; DERIVED_CHANNELS]>)>,
    colored_with: Option<(WaveformColorMode, [[f32; 4]; BAND_COUNT])>,
}

impl WaveformParams {
    fn column_color(&self, column: WaveColumn) -> [f32; 4] {
        match self.color_mode {
            WaveformColorMode::Frequency => self.band_mix_color(column.color_bands),
            WaveformColorMode::Loudness => {
                let peak = column.min.abs().max(column.max.abs());
                let db = power_to_db(peak * peak, DB_FLOOR);
                let t = (db - LOUDNESS_QUIET_DB) / -LOUDNESS_QUIET_DB;
                let (lo, hi, blend) = ramp_segment(&LOUDNESS_STOPS, &[1.0; BAND_COUNT], t);
                lerp_rgba(self.palette[lo], self.palette[hi], blend)
            }
            WaveformColorMode::Static => self.palette[0],
        }
    }

    fn band_mix_color(&self, bands: [f32; BAND_COUNT]) -> [f32; 4] {
        let mut out = [0.0; 4];
        let mut total = 0.0;
        for (&band, color) in bands.iter().zip(&self.palette) {
            let weight = crate::util::finite_positive(band).unwrap_or(0.0);
            total += weight;
            for i in 0..4 {
                out[i] += color[i] * weight;
            }
        }
        let brightness = out[0].max(out[1]).max(out[2]);
        if total <= f32::EPSILON || brightness <= WAVEFORM_SILENCE_AMPLITUDE {
            return [0.0; 4];
        }
        let inv_brightness = brightness.recip();
        let mut color = out.map(|channel| (channel * inv_brightness).clamp(0.0, 1.0));
        color[3] = (out[3] / total).clamp(0.0, 1.0);
        color
    }
}

pub(super) fn column_count(width: f32) -> usize {
    (width.ceil() as usize).clamp(1, MAX_COLUMN_CAPACITY)
}

struct Columns {
    count: usize,
    wrapped: usize,
    lap: f32,
    end: f32,
    edge: f32,
}

impl Columns {
    fn new(bounds: Rectangle, looping: Option<LoopCursor>, offset: f32, available: usize) -> Self {
        let hidden = (-offset).ceil() as usize;
        let period = column_count(bounds.width);
        let count = available.min(period + hidden);
        let (end, wrapped) = match looping {
            Some(cursor) => {
                let column = cursor.column() as usize;
                (bounds.x + column as f32, count.saturating_sub(column))
            }
            None => (bounds.x + bounds.width - offset, 0),
        };
        Self {
            count,
            wrapped,
            lap: period as f32,
            end,
            edge: end + offset.max(0.0),
        }
    }

    fn span(&self, i: usize) -> (f32, f32) {
        if i == self.count {
            return (self.end, self.edge);
        }
        let right = self.end - (self.count - 1 - i) as f32;
        if i < self.wrapped {
            ((right - 1.0 + self.lap).max(self.edge), right + self.lap)
        } else {
            (right - 1.0, right)
        }
    }
}

fn sample_y_span(lane: Rectangle, min: f32, max: f32) -> Option<(f32, f32)> {
    let (min, max) = (min.clamp(-1.0, 1.0), max.clamp(-1.0, 1.0));
    if min.abs().max(max.abs()) < WAVEFORM_SILENCE_AMPLITUDE {
        return None;
    }

    // Cover both extrema, including fractional pixels at a lane's clip edge.
    let half_pixel = MIN_COLUMN_HEIGHT_PIXELS * 0.5;
    Some((
        amplitude_y(lane, max) - half_pixel,
        amplitude_y(lane, min) + half_pixel,
    ))
}

impl WaveformParams {
    fn build_vertices(&self, scratch: &mut GeometryScratch) {
        let mut stored = crate::util::unpoison(self.data.lock());
        if crate::util::set_if_changed(
            &mut stored.colored_with,
            Some((self.color_mode, self.palette)),
        ) {
            for (_, colors) in &mut stored.frames {
                *colors = None;
            }
        }
        let data = &mut stored.frames;
        let columns = Columns::new(self.bounds, self.looping, self.scroll_offset, data.len());
        let start = data.len() - columns.count;
        let clip = ClipTransform::from_bounds(self.bounds);
        let vertices = &mut scratch.instances;
        let mut previous = None;
        let mut preview = self
            .preview
            .filter(|_| columns.edge > columns.end)
            .map(|frame| (frame, None));
        let frames = data.range_mut(start..).chain(&mut preview);
        for (i, (frame, colors)) in frames.enumerate() {
            let (x0, x1) = columns.span(i);
            let column = frame[self.lane];
            let color =
                colors.get_or_insert_with(|| frame.map(|c| self.column_color(c)))[self.lane];
            let span = sample_y_span(self.bounds, column.min, column.max);
            if self.looping.is_some() {
                if let Some((y0, y1)) = span.filter(|_| x0 < x1) {
                    vertices.push(quad_instance(x0, y0, x1, y1, clip, color));
                }
                continue;
            }
            let current = span.map(|(y0, y1)| ([y0, y1], color));
            let left = std::mem::replace(&mut previous, current);
            if let Some((span, _)) = left.or(current) {
                let pair = [left, current].map(|side| side.unwrap_or((span, [0.0; 4])));
                let right = if x1 == columns.edge { x1 } else { x0 + 0.5 };
                vertices.push(column_pair_instance([x0 - 0.5, x0, right], pair, clip));
            }
        }
        if columns.count >= 2 {
            self.draw_history(&stored, columns, scratch, clip);
        }
    }

    fn draw_history(
        &self,
        data: &WaveHistory,
        columns: Columns,
        scratch: &mut GeometryScratch,
        clip: ClipTransform,
    ) {
        let history = match self.history_mode {
            WaveformHistoryMode::Off => return,
            WaveformHistoryMode::RmsFast => 0,
            WaveformHistoryMode::RmsSlow => 1,
        };
        let start = data.frames.len() - columns.count;
        let wrapped = columns.wrapped;
        let floor = self.band_db_floor;
        // Put the floor, including its antialias fringe, below the lane's clip edge.
        let height = self.bounds.height + BAND_LINE_WIDTH * 0.5 + 1.0;
        let baseline = self.bounds.y + height;
        let pts = &mut scratch.points;
        for (band, &color) in self.palette.iter().enumerate() {
            let fill = rgba_scale_alpha(color, BAND_FILL_ALPHA);
            let point = |i: usize| {
                let db = data.frames[start + i].0[self.lane].rms_db[history][band];
                let level = ((db - floor) / -floor).clamp(0.0, 1.0);
                (columns.span(i).0, baseline - level * height)
            };
            let lap = self.bounds.x + columns.lap;
            for (run, stop) in [(0..wrapped, lap), (wrapped..columns.count, columns.edge)] {
                let Some(last) = run.end.checked_sub(1) else {
                    continue;
                };
                let last_y = point(last).1;
                pts.clear();
                pts.extend(run.map(point));
                if pts.is_empty() && columns.edge > columns.end {
                    // The preview alone has started the lap.
                    pts.push((columns.end, last_y));
                }
                pts.push((stop, last_y));
                let out = &mut scratch.instances;
                extend_filled_line(out, pts, baseline, BAND_LINE_WIDTH, color, [fill; 2], clip);
            }
        }
    }
}

sdf_primitive!(WaveformParams, "Waveform", |self| self.key, None);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_cover_fractional_bounds_and_leave_room_for_the_loop_preview() {
        let bounds = Rectangle::new(iced::Point::new(0.25, 0.0), iced::Size::new(3.5, 5.0));
        for offset in [-5.0, -0.75, 0.0, 0.25] {
            let cols = Columns::new(bounds, None, offset, 10);
            assert!(cols.span(0).0 <= bounds.x);
            assert_eq!(cols.span(cols.count - 1).1, 3.75 - offset);
        }
        let cursor = LoopCursor {
            period: 4.0,
            position: 5.0,
        };
        let cols = Columns::new(bounds, Some(cursor), 0.25, 10);
        assert_eq!(cols.span(0), (1.5, 2.25));
        assert_eq!(cols.span(2), (3.25, 4.25));
        assert_eq!(cols.span(3), (0.25, 1.25));
        assert_eq!(cols.span(4), (1.25, 1.5));
    }
}
