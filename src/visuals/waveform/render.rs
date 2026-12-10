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
    ClipTransform, GeometryScratch, LoopCursor, amplitude_y, extend_filled_line, quad_instance,
};
use crate::visuals::waveform::processor::{
    BAND_COUNT, DERIVED_CHANNELS, MAX_COLUMN_CAPACITY, WAVEFORM_SILENCE_AMPLITUDE, WaveColumn,
    WaveFrame, WaveformPreview,
};

const COLUMN_WIDTH_PIXELS: f32 = 1.0;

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
    pub preview: WaveformPreview,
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
    ((width / COLUMN_WIDTH_PIXELS).ceil() as usize).clamp(1, MAX_COLUMN_CAPACITY)
}

fn sample_y_span(lane: Rectangle, min: f32, max: f32) -> Option<(f32, f32)> {
    let (lo, hi) = (min.min(max), min.max(max));
    let (min, max) = (lo.clamp(-1.0, 1.0), hi.clamp(-1.0, 1.0));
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
        let colored_with = Some((self.color_mode, self.palette));
        if std::mem::replace(&mut stored.colored_with, colored_with) != colored_with {
            for (_, colors) in &mut stored.frames {
                *colors = None;
            }
        }
        let data = &mut stored.frames;
        let period = self.looping.map_or_else(
            || column_count(self.bounds.width),
            |cursor| cursor.period as usize,
        );
        let columns = period.min(data.len());
        let start = data.len().saturating_sub(columns);
        let preview_columns = self.preview.columns.filter(|_| self.preview.progress > 0.0);

        let clip = ClipTransform::from_bounds(self.bounds);
        let col_width = COLUMN_WIDTH_PIXELS;

        let history = match self.history_mode {
            WaveformHistoryMode::Off => None,
            WaveformHistoryMode::RmsFast => Some(0),
            WaveformHistoryMode::RmsSlow => Some(1),
        }
        .filter(|_| columns >= 2);
        let floor = self.band_db_floor;

        let vertices = &mut scratch.instances;

        let scroll_offset = preview_columns.map_or(0.0, |_| self.preview.progress * col_width);

        let (edge, wrapped) = match self.looping.map(|cursor| cursor.column() as usize) {
            Some(column) => (
                self.bounds.x + column as f32 * col_width + scroll_offset,
                columns.saturating_sub(column),
            ),
            None => (self.bounds.x + self.bounds.width, 0),
        };
        let lap = period as f32 * col_width;

        let column_x = |i: usize| -> (f32, f32) {
            let x1 = edge - scroll_offset - (columns - 1 - i) as f32 * col_width;
            if i >= wrapped {
                (x1 - col_width, x1)
            } else {
                ((x1 - col_width + lap).max(edge), x1 + lap)
            }
        };
        let push_column = |vertices: &mut Vec<_>, (x0, x1), column: WaveColumn, color| {
            if x0 < x1
                && let Some((y0, y1)) = sample_y_span(self.bounds, column.min, column.max)
            {
                vertices.push(quad_instance(x0, y0, x1, y1, clip, color));
            }
        };

        for (i, (frame, colors)) in data.range_mut(start..start + columns).enumerate() {
            let colors =
                colors.get_or_insert_with(|| frame.map(|column| self.column_color(column)));
            let column = frame[self.lane];
            push_column(vertices, column_x(i), column, colors[self.lane]);
        }

        if let Some(preview_columns) = preview_columns {
            let column = preview_columns[self.lane];
            let color = self.column_color(column);
            push_column(vertices, (edge - scroll_offset, edge), column, color);
        }

        if let Some(history) = history {
            // Put the floor, including its antialias fringe, below the lane's clip edge.
            let band_height = self.bounds.height + BAND_LINE_WIDTH * 0.5 + 1.0;
            let baseline = self.bounds.y + band_height;
            let pts = &mut scratch.points;
            for (band, &color) in self.palette.iter().enumerate() {
                let fill_color = rgba_scale_alpha(color, BAND_FILL_ALPHA);
                let point = |i: usize| {
                    let db = data[start + i].0[self.lane].rms_db[history][band];
                    let level = ((db - floor) / -floor).clamp(0.0, 1.0);
                    (column_x(i).0, baseline - level * band_height)
                };
                // The wrapped columns, out to the lap's end, then the rest, out to the preview's.
                for (run, end) in [(0..wrapped, self.bounds.x + lap), (wrapped..columns, edge)] {
                    let Some(last) = run.end.checked_sub(1) else {
                        continue;
                    };
                    let last_y = point(last).1;
                    pts.clear();
                    pts.extend(run.map(point));
                    if pts.is_empty() && scroll_offset > 0.0 {
                        // The preview alone has started the lap.
                        pts.push((edge - scroll_offset, last_y));
                    }
                    pts.push((end, last_y));
                    extend_filled_line(
                        vertices,
                        pts,
                        baseline,
                        BAND_LINE_WIDTH,
                        color,
                        [fill_color; 2],
                        clip,
                    );
                }
            }
        }
    }
}

sdf_primitive!(WaveformParams, "Waveform", |self| self.key, None);
