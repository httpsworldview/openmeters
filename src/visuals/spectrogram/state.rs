// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::processor::{
    ColumnKind, SpectrogramColumn, SpectrogramConfig, SpectrogramUpdate, history_columns,
};
use super::render::{PendingColumns, SPECTROGRAM_PALETTE_SIZE, SpectrogramParams};
use super::time::TimeAxis;
use crate::persistence::settings::SpectrogramSettings;
use crate::util::{
    audio::musical::MusicalNote,
    audio::{DISPLAY_MIN_HZ, FrequencyScale, fmt_duration},
    color::{color_to_rgba, lerp_color, rgba_scale_alpha, with_alpha},
    lerp, unpoison,
};
use crate::visuals::options::PianoRollOverlay;
use crate::visuals::palettes;
use crate::visuals::render::common::{
    LoopCursor, QuarterTurn, fill_bordered_rect, fill_rect, paragraph, scroll_delta_lines,
};
use crate::visuals::render::readout::{self, Inspect, Readout};
use iced::advanced::graphics::text::Paragraph;
use iced::advanced::text::{Paragraph as _, Renderer as _};
use iced::advanced::{Renderer as _, mouse};
use iced::{Color, Point, Rectangle, Size, Vector, keyboard};
use iced_wgpu::primitive::Renderer as _;
use std::sync::{Arc, Mutex};

const SPECTROGRAM_OPACITY: f32 = 0.95;
const PIANO_ROLL_WIDTH: f32 = 18.0;
const PIANO_STRIP_WIDTH: f32 = 24.0;
const PIANO_STRIP_ALPHA: f32 = 0.55;
const PIANO_SELECTED_COLOR: Color = Color::from_rgb(1.0, 0.9, 0.0);
const PIANO_BLACK_KEY_RATIO: f32 = 0.6;
const PIANO_LABEL_SIZE: f32 = 9.0;
const PIANO_MIDI_LO: i32 = 21; // A0
const PIANO_MIDI_HI: i32 = 119; // B8

// Frequency ratios from a key's pitch to its lower and upper edges.
fn key_edges(note: MusicalNote) -> (f32, f32) {
    let semi = (0.5_f32 / 12.0).exp2();
    let (inv_s, whole, inv_w) = (1.0 / semi, semi * semi, 1.0 / (semi * semi));
    if note.is_black() {
        (inv_s, semi)
    } else {
        match note.midi_number % 12 {
            0 | 5 => (inv_s, whole),
            4 | 11 => (inv_w, semi),
            _ => (inv_w, whole),
        }
    }
}

fn display_axis(sample_rate: f32) -> (f32, f32) {
    let nyq = (sample_rate / 2.0).max(1.0);
    (DISPLAY_MIN_HZ.min(nyq * 0.5), nyq)
}

crate::macros::default_struct! {
    struct SpectrogramHistory {
        key: u64 = crate::visuals::next_key(),
        col_kind: ColumnKind = ColumnKind::Reassigned,
        ring_capacity: u32 = 0,
        write_slot: u32 = 0,
        col_count: u32 = 0,
        points_per_column: u32 = 0,
        slot_counts: Arc<[u32]> = Arc::from([]),
        pending: Arc<Mutex<PendingColumns>> = Arc::default(),
        quiescent_columns: u32 = 0,
        looping: LoopCursor = LoopCursor::default(),
        time: TimeAxis = TimeAxis::default(),
    }
}

impl SpectrogramHistory {
    fn apply_update(&mut self, snap: SpectrogramUpdate) {
        if snap.reset {
            *self = Self {
                col_kind: snap.new_columns[0].kind(),
                points_per_column: snap.points_per_column as u32,
                ..Default::default()
            };
        }
        self.looping.position += (snap.time.columns - self.time.columns) as f64;
        self.time = snap.time;
        let capacity = snap.ring_capacity;
        let resized = capacity != self.ring_capacity;
        if snap.new_columns.is_empty() && !resized {
            return;
        }
        if resized {
            self.resize(capacity);
        }
        let mut pending = unpoison(self.pending.lock());
        pending.resized |= resized && self.col_count != 0;
        pending
            .uploads
            .retain_back(capacity as usize - snap.new_columns.len());
        for column in snap.new_columns {
            self.quiescent_columns = if column.is_quiescent() {
                self.quiescent_columns.saturating_add(1)
            } else {
                0
            };
            let slot = self.write_slot;
            if let SpectrogramColumn::Reassigned(points) = &column {
                Arc::make_mut(&mut self.slot_counts)[slot as usize] = points.len() as u32;
            }
            pending.uploads.push_back(column);
            self.write_slot = (slot + 1) % capacity;
            self.col_count = (self.col_count + 1).min(capacity);
        }
    }

    fn resize(&mut self, capacity: u32) {
        let keep = self.col_count.min(capacity);
        if self.col_kind == ColumnKind::Reassigned {
            let old = self.ring_capacity;
            let first = (self.write_slot + old - keep) % old.max(1);
            let mut counts = self.slot_counts.to_vec();
            counts.rotate_left(first as usize);
            counts.resize(capacity as usize, 0);
            self.slot_counts = counts.into();
        }
        self.write_slot = keep % capacity;
        self.col_count = keep;
        self.ring_capacity = capacity;
    }
}

crate::macros::default_struct! {
    pub(crate) struct SpectrogramState {
        palette: [Color; SPECTROGRAM_PALETTE_SIZE] = palettes::spectrogram::COLORS,
        stop_positions: [f32; SPECTROGRAM_PALETTE_SIZE] = palettes::spectrogram::DEFAULT_POSITIONS,
        stop_spreads: [f32; SPECTROGRAM_PALETTE_SIZE] = [1.0; SPECTROGRAM_PALETTE_SIZE],
        settings: SpectrogramSettings = SpectrogramSettings::default(),
        sample_rate: f32 = SpectrogramConfig::default().sample_rate.hz(),
        pub(in crate::visuals) offset_frames: f64 = 0.0,
        scroll_margin: usize = 0,
        bin_hz: f32 = 0.0,
        reassigned_power_scale: f32 = 1.0,
        reassigned_window: usize = 0,
        zoom: f32 = 1.0,
        pan: f32 = 0.5,
        pub(in crate::visuals) view_width: usize = 0,
        piano_labels: [Paragraph; 8] = std::array::from_fn(|octave| {
            let text = format!("C{}", octave + 1);
            let mut label = paragraph(&text, PIANO_LABEL_SIZE, Size::INFINITE);
            label.resize(label.min_bounds());
            label
        }),
        piano_keys: PianoKeys = PianoKeys::default(),
        tooltip: Readout = Readout::default(),
        history: SpectrogramHistory = SpectrogramHistory::default(),
    }
}

impl SpectrogramState {
    crate::visuals::palette_setter!(spectrogram, ramp);

    pub fn update_view_settings(&mut self, settings: &SpectrogramSettings) {
        self.settings = *settings;
    }

    pub fn reset_audio(&mut self) {
        self.history = SpectrogramHistory::default();
        self.offset_frames = 0.0;
    }

    pub fn apply_snapshot(&mut self, snap: SpectrogramUpdate) {
        self.sample_rate = snap.sample_rate.hz();
        self.bin_hz = self.sample_rate / snap.fft_size as f32;
        self.reassigned_power_scale = snap.reassigned_power_scale;
        self.reassigned_window = snap.reassigned_window;
        self.scroll_margin = snap.scroll_margin;
        self.history.apply_update(snap);
    }

    pub(in crate::visuals) fn is_quiescent(&self) -> bool {
        let capacity = history_columns(
            self.history.col_kind,
            self.history.points_per_column,
            self.view_width + self.scroll_margin,
        );
        self.view_width > 0
            && self.history.ring_capacity == capacity
            && self.history.col_count == capacity
            && self.history.quiescent_columns >= capacity
    }

    pub fn visual_params(
        &self,
        bounds: Rectangle,
        uv_y_range: [f32; 2],
    ) -> Option<SpectrogramParams> {
        let history = &self.history;
        let to_rgba = |c: Color| rgba_scale_alpha(color_to_rgba(c), SPECTROGRAM_OPACITY);
        let (freq_min, freq_max) = display_axis(self.sample_rate);

        (history.col_count > 0).then(|| SpectrogramParams {
            key: history.key,
            bounds,
            ring_capacity: history.ring_capacity,
            points_per_column: history.points_per_column,
            col_count: history.col_count,
            elapsed_columns: history.time.columns,
            scroll_offset: history.time.display_offset(self.offset_frames) as f32,
            scroll_margin: self.scroll_margin,
            write_slot: history.write_slot,
            pending: Arc::clone(&history.pending),
            slot_counts: Arc::clone(&history.slot_counts),
            col_kind: history.col_kind,
            freq_min,
            freq_max,
            bin_hz: self.bin_hz,
            reassigned_power_scale: self.reassigned_power_scale,
            freq_scale: self.settings.frequency_scale,
            palette: self.palette.map(to_rgba),
            stop_positions: self.stop_positions,
            stop_spreads: self.stop_spreads,
            floor_db: self.settings.floor_db.get(),
            tilt_db: self.settings.tilt_db.get(),
            uv_y_range,
            turn: self.turn(),
            looping: self.settings.looping.then_some(history.looping),
        })
    }

    fn anchor_loop(&mut self, frame_width: f32) {
        let history = &mut self.history;
        // Classic columns tile from the frame's left edge, and splats wrap at its right edge.
        let period = f64::from(match history.col_kind {
            ColumnKind::Classic => frame_width.ceil(),
            ColumnKind::Reassigned => frame_width,
        });
        let held = f64::from(history.col_count);
        history.looping.anchor(self.settings.looping, period, held);
    }

    fn frequency_at_cursor(&self, cursor: Point, bounds: Rectangle, uv_range: [f32; 2]) -> f32 {
        let [min, max] = uv_range;
        let uv = lerp(min, max, self.freq_axis_norm(cursor, bounds));
        let (min_f, nyq) = display_axis(self.sample_rate);
        self.settings.frequency_scale.freq_at(min_f, nyq, uv)
    }

    fn turn(&self) -> QuarterTurn {
        QuarterTurn::new(self.settings.rotation)
    }

    // Cursor offset in the unturned frame, and the frame size. `cursor` must be over `bounds`.
    fn frame_cursor(&self, cursor: Point, bounds: Rectangle) -> (Vector, Size) {
        let turn = self.turn();
        let offset = turn.to_frame(bounds, cursor) - bounds.position();
        (offset, turn.frame_size(bounds.size()))
    }

    // Pre-zoom/pan frequency UV [0, 1].
    fn freq_axis_norm(&self, cursor: Point, bounds: Rectangle) -> f32 {
        let (offset, size) = self.frame_cursor(cursor, bounds);
        (1.0 - offset.y / size.height).clamp(0.0, 1.0)
    }

    fn seconds_ago(&self, x: f32, width: f32) -> Option<f32> {
        let history = &self.history;
        if history.col_count == 0 {
            return None;
        }
        let time = &history.time;
        let x = f64::from(x);
        let count = f64::from(history.col_count);
        let (age, offset) = if self.settings.looping {
            let cursor = history.looping.column();
            let period = history.looping.period;
            if history.col_kind == ColumnKind::Classic {
                let age = (cursor - 1.0 - x.floor()).rem_euclid(period);
                return (age < count).then(|| {
                    let frame = time.column(time.columns - 1 - age as u64).frame;
                    (time.frame - frame) as f32 / self.sample_rate
                });
            }
            if x >= cursor && cursor >= count {
                return None;
            }
            ((cursor - x).rem_euclid(period), 0.0)
        } else {
            let live = f64::from(width) - time.display_offset(self.offset_frames);
            (live - x, self.offset_frames)
        };
        // Reassigned points can reach back a whole window before the oldest column.
        if age >= count - 0.5 {
            let oldest = time.column(time.columns - u64::from(history.col_count));
            let first = oldest.frame - self.reassigned_window as u64;
            if time.frame_at_age(age - 0.5) <= first as f64 {
                return None;
            }
        }
        let frames = time.frame as f64 + offset - time.frame_at_age(age);
        Some((frames.max(0.0) / f64::from(self.sample_rate)) as f32)
    }

    fn inspection_lines(
        &self,
        cursor: Point,
        bounds: Rectangle,
        uv_range: [f32; 2],
    ) -> Option<readout::Lines> {
        let freq = self.frequency_at_cursor(cursor, bounds, uv_range);
        // The pointer cannot reach the exclusive edge of the pane. Let the
        // one-pixel crosshair touch zero even at slow scroll speeds.
        let center = Point::new(cursor.x.floor() + 0.5, cursor.y.floor() + 0.5);
        let (offset, size) = self.frame_cursor(center, bounds);
        let x = if !self.settings.looping && offset.x + 0.5 >= size.width {
            size.width
        } else {
            offset.x.clamp(0.0, size.width.next_down().max(0.0))
        };
        let age = self.seconds_ago(x, size.width).map_or_else(
            || String::from("--"),
            |seconds| format!("{} ago", fmt_duration(seconds)),
        );
        readout::lines(freq, age)
    }
}

const MIN_ZOOM: f32 = 1.0;
// Past this, f32 view coordinates collapse the visible range.
const MAX_ZOOM: f32 = 1024.0;
const ZOOM_STEP: f32 = 1.15;

#[derive(Default)]
struct InteractionState {
    modifiers: keyboard::Modifiers,
    gesture: Gesture,
}

enum Gesture {
    Inspect(Inspect),
    Pan {
        button: mouse::Button,
        origin: f32,
        start_pan: f32,
    },
}

impl Default for Gesture {
    fn default() -> Self {
        Self::Inspect(Inspect::default())
    }
}

impl SpectrogramState {
    fn uv_y_range(&self) -> [f32; 2] {
        let h = 0.5 / self.zoom;
        [self.pan - h, self.pan + h]
    }

    fn zoom_at(&mut self, y_norm: f32, factor: f32) {
        let [min, max] = self.uv_y_range();
        let cursor_uv = lerp(min, max, y_norm);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.set_pan(cursor_uv - 0.5 / self.zoom * (2.0 * y_norm - 1.0));
    }

    fn set_pan(&mut self, pan: f32) {
        let h = 0.5 / self.zoom;
        self.pan = pan.clamp(h, 1.0 - h);
    }
}

#[derive(Clone, Copy, PartialEq)]
struct PianoAxis {
    sample_rate: f32,
    scale: FrequencyScale,
    uv_range: [f32; 2],
    origin: f32,
    extent: f32,
    ascending: bool,
}

#[derive(Default)]
struct PianoKeys {
    axis: Option<PianoAxis>,
    spans: [Vec<(MusicalNote, [f32; 2])>; 2],
}

impl PianoKeys {
    fn layout(&mut self, axis: PianoAxis) -> &[Vec<(MusicalNote, [f32; 2])>; 2] {
        if self.axis != Some(axis) {
            for (spans, keys) in self.spans.iter_mut().zip(piano_key_spans(axis)) {
                spans.clear();
                spans.extend(keys);
            }
            self.axis = Some(axis);
        }
        &self.spans
    }
}

fn piano_key_spans(
    PianoAxis {
        sample_rate,
        scale,
        uv_range,
        origin,
        extent,
        ascending,
    }: PianoAxis,
) -> [impl Iterator<Item = (MusicalNote, [f32; 2])>; 2] {
    let (min_f, nyq) = display_axis(sample_rate);
    let midi_lo = MusicalNote::from_frequency(scale.freq_at(min_f, nyq, uv_range[0]))
        .map_or(PIANO_MIDI_LO, |n| (n.midi_number - 1).max(PIANO_MIDI_LO));
    let midi_hi = MusicalNote::from_frequency(scale.freq_at(min_f, nyq, uv_range[1]))
        .map_or(PIANO_MIDI_HI, |n| (n.midi_number + 1).min(PIANO_MIDI_HI));
    let pos_of = scale.positioner(min_f, nyq);
    let position = move |freq| {
        let t = (pos_of(freq) - uv_range[0]) / (uv_range[1] - uv_range[0]);
        origin + extent * if ascending { t } else { 1.0 - t }
    };
    // White and black key spans, in paint order.
    [false, true].map(move |black| {
        (midi_lo..=midi_hi).filter_map(move |midi| {
            let note = MusicalNote::from_midi(midi);
            if note.is_black() != black {
                return None;
            }
            let (lower, upper) = key_edges(note);
            let [a, b] = [upper, lower].map(|edge| position(note.to_frequency() * edge));
            let (lo, hi) = if a < b { (a, b) } else { (b, a) };
            if hi <= origin || lo >= origin + extent {
                return None;
            }
            Some((note, [lo.max(origin), hi.min(origin + extent)]))
        })
    })
}

fn draw_piano_roll(
    state: &mut SpectrogramState,
    renderer: &mut iced::Renderer,
    theme: &iced::Theme,
    bounds: Rectangle,
    overlay: PianoRollOverlay,
    uv_range: [f32; 2],
    cursor: Option<Point>,
) -> Rectangle {
    if bounds.width <= 0.0 || bounds.height <= 0.0 {
        return bounds;
    }
    let horizontal = state.turn().swaps_axes();
    let (freq_org, freq_ext, time_org, time_ext) = if horizontal {
        (bounds.x, bounds.width, bounds.y, bounds.height)
    } else {
        (bounds.y, bounds.height, bounds.x, bounds.width)
    };
    let screen_rect = |pos, len, cross, width| {
        if horizontal {
            Rectangle::new(Point::new(pos, cross), Size::new(len, width))
        } else {
            Rectangle::new(Point::new(cross, pos), Size::new(width, len))
        }
    };
    let roll_width = PIANO_ROLL_WIDTH.min(time_ext);
    let black_width = roll_width * PIANO_BLACK_KEY_RATIO;
    let strip_width = PIANO_STRIP_WIDTH.min(time_ext);
    let right = overlay == PianoRollOverlay::Right;
    let (strip, backing, tooltip) = if right {
        let end = time_org + time_ext;
        (end - roll_width, end - strip_width, time_org)
    } else {
        (time_org, time_org, time_org + strip_width)
    };
    let selected = cursor
        .map(|c| state.frequency_at_cursor(c, bounds, uv_range))
        .and_then(MusicalNote::from_frequency);
    let pal = theme.extended_palette();
    let white = lerp_color(pal.background.weak.color, Color::WHITE, 0.5);
    let black = Color::from_rgb(0.1, 0.1, 0.1);
    let borderless = iced::Border::default();
    let white_border = iced::border::color(with_alpha(black, 0.4)).width(0.5);
    fill_rect(
        renderer,
        screen_rect(freq_org, freq_ext, backing, strip_width),
        with_alpha(pal.background.base.color, PIANO_STRIP_ALPHA),
    );

    let [white_keys, black_keys] = state.piano_keys.layout(PianoAxis {
        sample_rate: state.sample_rate,
        scale: state.settings.frequency_scale,
        uv_range,
        origin: freq_org,
        extent: freq_ext,
        ascending: state.turn().flips_y(),
    });
    let black_anchor = if right {
        strip + roll_width - black_width
    } else {
        strip
    };
    let mut compact_highlight = None;
    for (keys, color, width, anchor, border) in [
        (white_keys, white, roll_width, strip, white_border),
        (black_keys, black, black_width, black_anchor, borderless),
    ] {
        for &(note, [lo, hi]) in keys {
            let is_selected = selected == Some(note);
            let key_len = hi - lo;
            let fill = if is_selected {
                PIANO_SELECTED_COLOR
            } else {
                color
            };
            let border = if key_len >= 4.0 { border } else { borderless };
            let key_rect = screen_rect(lo, key_len, anchor, width);
            fill_bordered_rect(renderer, key_rect, fill, border, false);
            if is_selected && key_len < 2.0 {
                let len = 2.0_f32.min(freq_ext);
                let pos = ((lo + hi - len) * 0.5).clamp(freq_org, freq_org + freq_ext - len);
                compact_highlight = Some(screen_rect(pos, len, anchor, width));
            }
            if note.midi_number % 12 == 0 && key_len >= PIANO_LABEL_SIZE {
                let label = &state.piano_labels[(note.octave() - 1) as usize];
                let size = label.min_bounds();
                let position = key_rect.anchor(size, iced::Center, iced::Center);
                let label_rect = Rectangle::new(position, size);
                if label_rect.is_within(&key_rect) {
                    renderer.fill_paragraph(label, position, black, label_rect);
                }
            }
        }
    }
    if let Some(rect) = compact_highlight {
        fill_bordered_rect(renderer, rect, PIANO_SELECTED_COLOR, borderless, false);
    }
    screen_rect(freq_org, freq_ext, tooltip, time_ext - strip_width)
}

crate::visuals::visualization_widget!(Spectrogram<Message>, SpectrogramState, {
    crate::macros::widget_method!(state InteractionState);

    crate::macros::widget_method!(update Message; this; tree, event, layout, cursor, _, _, shell, _ => {
        let st = tree.state.downcast_mut::<InteractionState>();
        let b = layout.bounds();
        match event {
            iced::Event::Mouse(mouse::Event::CursorMoved { position })
                if let Gesture::Pan { origin, start_pan, .. } = st.gesture => {
                let state = &mut *this.state.borrow_mut();
                let turn = state.turn();
                let moved = turn.to_frame(b, *position).y - origin;
                state.set_pan(start_pan + moved / turn.frame(b).height / state.zoom);
                shell.request_redraw();
            }
            iced::Event::Mouse(mouse::Event::CursorLeft)
                if matches!(st.gesture, Gesture::Pan { .. }) => st.gesture = Gesture::default(),
            iced::Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => st.modifiers = *m,
            iced::Event::Mouse(mouse::Event::WheelScrolled { delta }) if st.modifiers.control() => {
                if let Some(pos) = cursor.position_over(b) {
                    let mut state = this.state.borrow_mut();
                    let freq_norm = state.freq_axis_norm(pos, b);
                    state.zoom_at(freq_norm, ZOOM_STEP.powf(scroll_delta_lines(*delta)));
                    // Re-anchor a drag in progress, or its next move would undo the zoom.
                    if let Gesture::Pan { origin, start_pan, .. } = &mut st.gesture {
                        (*origin, *start_pan) = (state.turn().to_frame(b, pos).y, state.pan);
                    }
                    shell.request_redraw();
                    shell.capture_event();
                }
            }
            iced::Event::Mouse(mouse::Event::ButtonPressed(button))
                if *button == mouse::Button::Middle
                    || (*button == mouse::Button::Left && st.modifiers.control()) => {
                let state = this.state.borrow();
                let panning = matches!(st.gesture, Gesture::Pan { .. });
                if state.zoom > MIN_ZOOM && !panning && let Some(pos) = cursor.position_over(b) {
                    st.gesture = Gesture::Pan {
                        button: *button,
                        origin: state.turn().to_frame(b, pos).y,
                        start_pan: state.pan,
                    };
                    shell.capture_event();
                }
            }
            iced::Event::Mouse(mouse::Event::ButtonReleased(released))
                if matches!(st.gesture, Gesture::Pan { button, .. } if button == *released) => {
                st.gesture = Gesture::default();
            }
            _ if let Gesture::Inspect(inspect) = &mut st.gesture
                && inspect.update(event, cursor, b) => {
                shell.request_redraw();
            }
            _ => {}
        }
    });

    crate::macros::widget_method!(draw this; tree, renderer, theme, _, layout, cursor, _ => {
        let bounds = layout.bounds();
        let mut state = this.state.borrow_mut();
        let time_extent = state.turn().frame(bounds).width.max(1.0);
        state.view_width = time_extent.ceil() as usize;
        state.anchor_loop(time_extent);
        let uv_y_range = state.uv_y_range();
        let piano_roll = state.settings.piano_roll_overlay;
        let interaction = tree.state.downcast_ref::<InteractionState>();
        let inspection = match &interaction.gesture {
            Gesture::Inspect(inspect) => inspect.position(cursor, bounds),
            Gesture::Pan { .. } => None,
        };
        if let Some(p) = state.visual_params(bounds, uv_y_range) {
            renderer.draw_primitive(bounds, p);
        }
        let mut tooltip_bounds = bounds;
        if piano_roll != PianoRollOverlay::Off {
            renderer.with_layer(bounds, |r| {
                tooltip_bounds = draw_piano_roll(
                    &mut state, r, theme, bounds, piano_roll, uv_y_range, inspection,
                );
            });
        }
        if let Some(c) = inspection {
            let lines = state.inspection_lines(c, bounds, uv_y_range);
            state.tooltip.draw_inspection(renderer, theme, lines, bounds, tooltip_bounds, c);
        }
    });

    crate::macros::widget_method!(mouse_interaction _this; tree, layout, cursor, _, _ => {
        let interaction = tree.state.downcast_ref::<InteractionState>();
        match &interaction.gesture {
            Gesture::Inspect(inspect) => inspect.interaction(cursor, layout.bounds()),
            Gesture::Pan { .. } => mouse::Interaction::Grabbing,
        }
    });
});

#[cfg(test)]
mod tests {
    use super::super::processor::{
        SpectrogramProcessor,
        tests::{feed, modes, process_samples, reassigned_points},
    };
    use super::*;
    use crate::dsp::SampleRate;
    use crate::util::audio::{DB_FLOOR, WindowKind, white_noise};
    use crate::visuals::Configurable;
    use crate::visuals::options::ScrollSpeed;

    fn frames_ago(state: &SpectrogramState, x: f32, width: f32) -> Option<usize> {
        let seconds = state.seconds_ago(x, width)?;
        Some((seconds * SampleRate::DEFAULT.hz()).round() as usize)
    }

    #[test]
    fn crosshair_tracks_a_speed_change_halfway_through_a_column() {
        let [classic, real, analytic] = modes(64, 20.0);
        for (mut cfg, len, delay) in [(classic, 64, 32), (real, 66, 0), (analytic, 512, 127)] {
            cfg.history_length = 3;
            let mut p = SpectrogramProcessor::new(cfg);
            let mut state = SpectrogramState::default();
            let mut advance = |state: &mut SpectrogramState, speed, n| {
                p.set_config_field(|c| &mut c.scroll_speed, ScrollSpeed::must(speed));
                let snap = feed(&mut p, &white_noise(n));
                assert!(snap.new_columns.iter().all(|column| !column.is_quiescent()));
                let count = snap.new_columns.len();
                state.apply_snapshot(snap);
                state.anchor_loop(3.0);
                count
            };
            assert_eq!(advance(&mut state, 20.0, len + 1200 - delay), 1);
            assert_eq!(frames_ago(&state, 2.5, 3.0), Some(1200));
            assert_eq!(advance(&mut state, 200.0, 119 + delay), 0);
            assert_eq!(frames_ago(&state, 2.75, 3.0), Some(60));
            assert_eq!(advance(&mut state, 200.0, 1), 1);
            let newest = 3.0 - delay as f32 / 240.0;
            let ages =
                [3.0, newest, newest - 0.5, newest - 1.0].map(|x| frames_ago(&state, x, 3.0));
            assert_eq!(ages, [0, delay, delay + 120, delay + 1320].map(Some));
            if !cfg.use_reassignment {
                assert_eq!(frames_ago(&state, 0.0, 3.0), None);
                state.settings.looping = true;
                advance(&mut state, 200.0, 480);
                let ages = [0.0, 1.0, 2.0].map(|x| frames_ago(&state, x, 3.0));
                assert_eq!(ages, [32, 512, 272].map(Some));
            }
        }
    }

    #[test]
    fn inspection_snaps_to_the_live_edge_without_wrapping_loop_edges() {
        let mut state = SpectrogramState::default();
        let [classic, ..] = modes(64, 10.0);
        state.apply_snapshot(process_samples(classic, &white_noise(48_000)));
        for (looping, origin, x, expected) in [
            (true, 0.25, 4.20, "0.10 s ago"),
            (true, 0.55, 0.55, "0.40 s ago"),
            (false, 0.0, 3.0, "0.00 s ago"),
        ] {
            state.settings.looping = looping;
            state.anchor_loop(4.0);
            let bounds = Rectangle::new(Point::new(origin, origin), Size::new(4.0, 4.0));
            for (rotation, cursor) in [(0, Point::new(x, 1.0)), (1, Point::new(1.0, x))] {
                state.settings.rotation = rotation;
                assert_eq!(
                    state.inspection_lines(cursor, bounds, [0.0, 1.0]).unwrap()[2],
                    expected
                );
            }
        }
    }

    #[test]
    fn crosshair_dates_an_impulse_in_the_first_reassigned_window() {
        let [_, real, analytic] = modes(4096, 187.5);
        for (mut config, len, delay) in [(real, 4098, 0), (analytic, 8192, 2047)] {
            let mut state = SpectrogramState::default();
            config.window = WindowKind::Rectangular;
            let mut samples = vec![0.0; len];
            let age = delay + 2049 + 128;
            let center = len - age;
            samples[center - 1..=center + 1].copy_from_slice(&[-0.5, 1.0, -0.5]);
            let snap = process_samples(config, &samples);
            let points = reassigned_points(&snap.new_columns[0]);
            let impulse = points[points.len() / 2].time_offset;
            state.apply_snapshot(snap);
            state.offset_frames = -144.0;
            let pixels = visual_params(&state).0.scroll_offset - impulse;
            assert!((pixels * 256.0 - (age - 144) as f32).abs() < 0.01);
            assert_eq!(frames_ago(&state, 32.0 - pixels, 32.0), Some(age - 144));
            assert_eq!(frames_ago(&state, 0.5, 32.0), None);
        }
    }

    impl SpectrogramState {
        fn append(&mut self, width: usize, new_columns: Vec<SpectrogramColumn>) {
            let kind = new_columns[0].kind();
            let (points_per_column, reassigned_power_scale) = match kind {
                ColumnKind::Reassigned => (8, 0.25),
                ColumnKind::Classic => (2, 1.0),
            };
            let capacity = history_columns(kind, points_per_column as u32, width);
            let mut time = self.history.time.clone();
            let reset = time.columns == 0;
            time.push(new_columns.len(), (1, 1));
            if reset {
                time.restart_at(1);
            }
            time.advance(time.frame, capacity, 0);
            self.apply_snapshot(SpectrogramUpdate {
                fft_size: (points_per_column - 1) * 2,
                points_per_column,
                time,
                sample_rate: SampleRate::DEFAULT,
                ring_capacity: capacity,
                scroll_margin: 0,
                reset,
                reassigned_power_scale,
                reassigned_window: 0,
                new_columns,
            });
        }

        fn classic(&mut self, width: usize, values: &[f32]) {
            use super::super::processor::pack_classic_db;
            let column = |&db| SpectrogramColumn::Classic(vec![pack_classic_db(db); 2]);
            self.append(width, values.iter().map(column).collect());
        }

        fn reassigned(&mut self, width: usize, counts: &[usize]) {
            let point = super::super::processor::SpectrogramPoint {
                time_offset: 0.0,
                freq_hz: 100.0,
                power: 0.01,
            };
            let column = |&n| SpectrogramColumn::Reassigned(vec![point; n]);
            self.append(width, counts.iter().map(column).collect());
        }
    }

    // Drains the pending work, as prepare does.
    fn visual_params(state: &SpectrogramState) -> (SpectrogramParams, PendingColumns) {
        let params = state
            .visual_params(Rectangle::with_size(Size::new(10.0, 10.0)), [0.0, 1.0])
            .expect("expected spectrogram params");
        let pending = std::mem::take(&mut *unpoison(params.pending.lock()));
        (params, pending)
    }

    fn upload_slots((params, pending): &(SpectrogramParams, PendingColumns)) -> Vec<usize> {
        params.newest_slots(pending.uploads.len()).collect()
    }

    fn seeded_ring() -> SpectrogramState {
        let mut state = SpectrogramState::default();
        state.classic(4, &[0.0, 1.0, 2.0, 3.0]);
        assert_eq!(upload_slots(&visual_params(&state)), vec![0, 1, 2, 3]);
        state
    }

    #[test]
    fn quiet_history_settles_only_after_filling_the_visible_time_axis() {
        let mut state = SpectrogramState {
            view_width: 4,
            ..Default::default()
        };
        state.classic(4, &[DB_FLOOR; 3]);
        assert!(!state.is_quiescent());

        state.classic(4, &[DB_FLOOR]);
        assert!(state.is_quiescent());

        state.classic(4, &[0.0]);
        assert!(!state.is_quiescent());
    }

    #[test]
    fn resize_copy_plans_preserve_visible_columns() {
        let resize = |mut state: SpectrogramState, width| {
            let old = state.history.write_slot;
            state.classic(width, &[6.0]);
            let frame = visual_params(&state);
            let (p, pending) = &frame;
            assert_eq!(p.ring_capacity, width as u32);
            assert!(p.slot_counts.is_empty() && pending.resized);
            let copies: Vec<_> = p.retained_slots(4, old, pending.uploads.len()).collect();
            (p.col_count, p.write_slot, upload_slots(&frame), copies)
        };
        let mut wrapped = seeded_ring();
        wrapped.classic(4, &[4.0, 5.0]);
        assert_eq!(upload_slots(&visual_params(&wrapped)), [0, 1]);
        let (count, write, uploads, copies) = resize(wrapped, 6);
        assert_eq!((count, write, uploads), (5, 5, vec![4]));
        assert_eq!(copies, [(2, 0), (3, 1), (0, 2), (1, 3)]);
        let (count, write, uploads, copies) = resize(seeded_ring(), 2);
        assert_eq!((count, write, uploads), (2, 1, vec![0]));
        assert_eq!(copies, [(3, 1)]);
    }

    #[test]
    fn reassigned_params_track_sparse_slot_counts() {
        let mut state = SpectrogramState::default();
        state.reassigned(4, &[0, 2, 1]);

        let (params, pending) = visual_params(&state);

        assert_eq!(params.reassigned_power_scale, 0.25);
        assert_eq!(&params.slot_counts[..4], &[0, 2, 1, 0]);
        let counts = pending.uploads.iter().map(|c| reassigned_points(c).len());
        assert!(counts.eq([0, 2, 1]));

        let mut retained = std::collections::VecDeque::from([0, 2, 1]);
        for (capacity, incoming) in [(2, 3), (6, 4), (4, 5), (4, 0), (8, 7), (1, 2)] {
            // Keep updates pending across resizes, while an older snapshot is still shared.
            state.reassigned(capacity, &[incoming]);
            retained.push_back(incoming as u32);
            let kept = history_columns(ColumnKind::Reassigned, 8, capacity);
            retained.retain_back(kept as usize);
            let p = state.visual_params(Default::default(), [0.0, 1.0]).unwrap();
            let slots = p.newest_slots(p.col_count as usize);
            assert!(slots.map(|i| p.slot_counts[i]).eq(retained.iter().copied()));
        }
        assert_eq!(&params.slot_counts[..4], &[0, 2, 1, 0]);
    }
}
