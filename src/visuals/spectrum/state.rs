// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::processor::{
    SpectrumSnapshot, SpectrumTraceSnapshot, a_weight, tilt_octaves, tilt_span, trace_slots,
};
use super::render::{
    MIN_TRACE_POINTS, RAMP_SIZE, SpectrumParams, cartesian_to_normalized, normalized_to_cartesian,
};
use crate::persistence::settings::SpectrumSettings;
use crate::util::audio::{
    Channel, DISPLAY_MIN_HZ, FrequencyScale, WindowKind, fmt_freq, smoothing_weight,
};
use crate::util::color::{color_to_rgba, with_alpha};
use crate::util::lerp;
use crate::visuals::options::{PeakLabelMode, SpectrumDisplayMode, SpectrumWeightingMode};
use crate::visuals::palettes::{self, spectrum::SIZE as PALETTE_SIZE};
use crate::visuals::render::common::{QuarterTurn, fill_rect, text as raw_text};
use crate::visuals::render::readout::{self, Inspect, Readout};
use iced::advanced::graphics::text::Paragraph;
use iced::advanced::text::{Paragraph as _, Renderer as _};
use iced::advanced::widget::Tree;
use iced::advanced::{Layout, Renderer as _, Widget, mouse};
use iced::theme::palette::is_dark;
use iced::{Color, Element, Length, Point, Rectangle, Size};
use iced_wgpu::primitive::Renderer as _;
use std::cell::RefCell;
use std::ops::Range;
use std::sync::{Arc, LazyLock};

const EPSILON: f32 = 1e-6;
const MAX_DB: f32 = 0.0;
// Lower ticks crowd together, and a tick at the 1 Hz edge reads as a bound.
const MIN_GRID_HZ: f32 = 10.0;
const GRID_LABEL_SIZE: f32 = 10.0;
const GRID_LABEL_GAP: f32 = 6.0;
const GRID_LABEL_PADDING_X: f32 = 4.0;
const GRID_LABEL_PADDING_Y: f32 = 2.0;
const PEAK_PALETTE_INDEX: usize = PALETTE_SIZE - 1;
const MIN_PEAK_OPACITY: f32 = 0.01;
const PEAK_CARET_HEIGHT: f32 = 5.0;
const PEAK_CARET_GAP: f32 = 3.0;
const PEAK_READOUT_INSET: f32 = 6.0;
const PEAK_FOLLOW_OFFSET: f32 = PEAK_CARET_HEIGHT + 6.0;

#[derive(Default)]
struct PeakLabel {
    readout: Readout,
    marker_pos: [f32; 2],
    label_pos: [f32; 2],
    opacity: f32,
    on_left: bool,
    stacked: bool,
}

type PeakUpdate = (readout::Lines, [f32; 2]);
type GridTick = (f32, bool, Option<Paragraph>);
#[derive(Clone, Copy)]
struct GridLabelLayout {
    tick_index: usize,
    // In the unturned frame.
    bounds: Rectangle,
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct GridLayoutKey {
    bounds: [u32; 4],
    range: [u32; 2],
    scale: FrequencyScale,
    reverse: bool,
    turn: QuarterTurn,
}
type SharedPoints = Arc<Vec<[f32; 2]>>;
static EMPTY_POINTS: LazyLock<SharedPoints> = LazyLock::new(|| Arc::new(Vec::new()));

crate::macros::default_struct! {
    pub(crate) struct SpectrumState {
        settings: SpectrumSettings = SpectrumSettings::default(),
        palette: [Color; PALETTE_SIZE] = palettes::spectrum::COLORS,
        stop_positions: [f32; RAMP_SIZE] = palettes::spectrum::DEFAULT_POSITIONS,
        stop_spreads: [f32; RAMP_SIZE] = [1.0; RAMP_SIZE],
        points: [SharedPoints; 2] = std::array::repeat(Arc::clone(&EMPTY_POINTS)),
        // The buffers shown before `points`, free to refill once their frame is gone.
        spare_points: [SharedPoints; 2] = std::array::repeat(Arc::clone(&EMPTY_POINTS)),
        geometry: crate::visuals::GeometryKey = crate::visuals::GeometryKey::new(),
        peak: Option<PeakLabel> = None,
        tooltip: Readout = Readout::default(),
        pub(in crate::visuals) inspected: bool = false,
        effective_range: Option<(f32, f32)> = None,
        x_cache_key: (usize, u32, FrequencyScale, bool) = (0, 0, FrequencyScale::default(), false),
        x_cache: Vec<f32> = Vec::new(),
        bin_octaves: Vec<f32> = Vec::new(),
        tilt_span: [f32; 2] = [0.0; 2],
        grid_ticks: Vec<GridTick> = Vec::new(),
        grid_labels: Vec<GridLabelLayout> = Vec::new(),
        grid_layout_key: Option<GridLayoutKey> = None,
    }
}

impl SpectrumState {
    pub fn update_view_settings(
        &mut self,
        settings: &SpectrumSettings,
        snapshot: &SpectrumSnapshot,
    ) {
        self.settings = *settings;
        self.peak = None;
        self.apply_snapshot(snapshot);
    }

    crate::visuals::palette_setter!(spectrum, ramp => geometry);

    fn turn(&self) -> QuarterTurn {
        QuarterTurn::new(self.settings.rotation)
    }

    fn tilt_at(&self, frequency: f32) -> f32 {
        self.settings.tilt_db.get() * tilt_octaves(self.tilt_span, frequency)
    }

    pub fn reset_audio(&mut self) {
        for points in self.points.iter_mut().chain(&mut self.spare_points) {
            *points = Arc::clone(&EMPTY_POINTS);
        }
        self.effective_range = None;
        self.peak = None;
        self.geometry.invalidate();
    }

    pub fn apply_snapshot(&mut self, snap: &SpectrumSnapshot) {
        const MIN_DISPLAY_RANGE_FACTOR: f32 = 1.02;
        let bins = snap.frequency_bins.as_slice();
        let Some(&max_f) = bins.last() else {
            self.reset_audio();
            return;
        };
        let slots = trace_slots(self.settings.source, self.settings.secondary_source);
        let min_f = DISPLAY_MIN_HZ;
        let max_f = max_f.max(min_f * MIN_DISPLAY_RANGE_FACTOR);
        self.ensure_x_cache(min_f, max_f, bins);
        let settings = &self.settings;

        for (((points, spare), trace), weighting) in self
            .points
            .iter_mut()
            .zip(&mut self.spare_points)
            .zip(slots)
            .zip([settings.weighting_mode, settings.secondary_weighting_mode])
        {
            let Some(trace) = trace else {
                *points = Arc::clone(&EMPTY_POINTS);
                continue;
            };
            // The frame last drawn still holds the points it shows.
            if Arc::strong_count(points) != 1 {
                std::mem::swap(points, spare);
            }
            if Arc::strong_count(points) != 1 || points.capacity() != self.x_cache.len() {
                *points = Arc::new(Vec::with_capacity(self.x_cache.len()));
            }
            let points = Arc::get_mut(points).expect("unshared spectrum geometry");
            points.clear();
            build_single_points_into(
                points,
                settings,
                (min_f, max_f),
                snap,
                trace_db(&snap.traces[trace], weighting),
                &self.x_cache,
                &self.bin_octaves,
            );
        }
        let peak = slots[0]
            .filter(|_| settings.peak_label != PeakLabelMode::Off)
            .and_then(|trace| self.build_peak(snap, &snap.traces[trace], min_f, max_f));
        self.effective_range = Some((min_f, max_f));
        self.fade_peak(peak, snap.elapsed);
        self.geometry.invalidate();
    }

    fn ensure_x_cache(&mut self, min_f: f32, max_f: f32, bins: &[f32]) {
        let settings = &self.settings;
        let key = (
            bins.len(),
            max_f.to_bits(),
            settings.frequency_scale,
            settings.reverse_frequency,
        );
        if self.x_cache_key == key {
            return;
        }

        let range = (min_f, max_f);
        let interior = bins[interior_bins(bins, range)].iter().copied();
        self.x_cache.clear();
        self.x_cache.extend(
            std::iter::once(min_f)
                .chain(interior)
                .chain([max_f])
                .map(view_x(settings, range)),
        );
        self.tilt_span = tilt_span(bins);
        self.bin_octaves.clear();
        self.bin_octaves
            .extend(bins.iter().map(|&bin| tilt_octaves(self.tilt_span, bin)));
        self.grid_ticks.clear();
        let exponents = MIN_GRID_HZ.log10().floor() as i32..=max_f.log10().ceil() as i32;
        self.grid_ticks.extend(
            exponents
                .flat_map(|exponent| {
                    let base = 10f32.powi(exponent);
                    (1..10).map(move |multiplier| (base * multiplier as f32, multiplier))
                })
                .filter(|(frequency, _)| (MIN_GRID_HZ..=max_f).contains(frequency))
                .map(|(frequency, multiplier)| {
                    let label = matches!(multiplier, 1 | 2 | 5).then(|| {
                        let freq = fmt_freq(frequency, "");
                        let text = raw_text(freq, GRID_LABEL_SIZE, Size::INFINITE);
                        Paragraph::with_text(text.as_ref())
                    });
                    (frequency, multiplier == 1, label)
                }),
        );
        self.x_cache_key = key;
    }

    fn layout_grid_labels(&mut self, bounds: Rectangle, range: (f32, f32)) {
        let key = GridLayoutKey {
            bounds: [bounds.x, bounds.y, bounds.width, bounds.height].map(f32::to_bits),
            range: [range.0.to_bits(), range.1.to_bits()],
            scale: self.settings.frequency_scale,
            reverse: self.settings.reverse_frequency,
            turn: self.turn(),
        };
        if self.grid_layout_key == Some(key) {
            return;
        }
        self.grid_layout_key = Some(key);
        self.grid_labels.clear();
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            return;
        }

        // Labels are laid out in the unturned frame and turned when drawn.
        let turn = self.turn();
        let settings = &self.settings;
        let frame = turn.frame(bounds);
        let label_y = frame.y + GRID_LABEL_GAP;
        let min_label_x = frame.x + GRID_LABEL_GAP;
        let ticks = &self.grid_ticks;
        let labels = &mut self.grid_labels;
        let tick_x = grid_tick_x(frame, range, settings);
        let mut layout_tick = |(tick_index, tick): (usize, &GridTick)| {
            let (frequency, major, Some(text)) = tick else {
                return;
            };
            let Some(x) = tick_x(*frequency) else {
                return;
            };
            let text_bounds = text.min_bounds();
            let label_size = turn.frame_size(Size::new(
                text_bounds.width + GRID_LABEL_PADDING_X * 2.0,
                text_bounds.height + GRID_LABEL_PADDING_Y * 2.0,
            ));
            let max_label_x =
                (frame.x + frame.width - GRID_LABEL_GAP - label_size.width).max(min_label_x);
            let label_x = (x - label_size.width * 0.5).clamp(min_label_x, max_label_x);
            // Placed labels are in frame order, so only a suffix can overlap.
            let keep = labels.partition_point(|placed| {
                placed.bounds.x + placed.bounds.width + GRID_LABEL_GAP <= label_x
            });
            // Decade labels evict overlapping 2x/5x labels; anything else yields.
            let overlapped = &labels[keep..];
            if !overlapped.is_empty()
                && (!major || overlapped.iter().any(|placed| ticks[placed.tick_index].1))
            {
                return;
            }
            labels.truncate(keep);
            labels.push(GridLabelLayout {
                tick_index,
                bounds: Rectangle::new(Point::new(label_x, label_y), label_size),
            });
        };
        if settings.reverse_frequency {
            ticks.iter().enumerate().rev().for_each(&mut layout_tick);
        } else {
            ticks.iter().enumerate().for_each(layout_tick);
        }
    }

    fn build_peak(
        &self,
        snap: &SpectrumSnapshot,
        trace: &SpectrumTraceSnapshot,
        min_f: f32,
        max_f: f32,
    ) -> Option<PeakUpdate> {
        const MIN_NORMALIZED_LEVEL: f32 = 0.08;
        let bins = &snap.frequency_bins;
        let weighting = self.settings.weighting_mode;
        let db = trace_db(trace, weighting);
        let (bin, range) = peak_bin(bins, db, min_f, max_f)?;
        if db[bin] <= snap.floor_db {
            return None;
        }
        // Weighting would skew the window's shape, so interpolate the raw trace and weight after.
        let raw = trace_db(trace, SpectrumWeightingMode::Raw);
        let (f, mut m) = interpolated_peak(bins, raw, bin, range, self.settings.window);
        if weighting == SpectrumWeightingMode::AWeighted {
            m += a_weight(f);
        }
        let x = view_x(&self.settings, (min_f, max_f))(f);
        // peak and level are measured un-tilted on purpose.
        let y = level(m + self.tilt_at(f), self.settings.floor_db.get());
        if y < MIN_NORMALIZED_LEVEL {
            return None;
        }
        Some((level_lines(f, m, weighting)?, [x, y]))
    }

    // The frequency and un-tilted level drawn at `cursor`.
    fn point_at(&self, cursor: Point, bounds: Rectangle) -> Option<(f32, f32)> {
        let (min_f, max_f) = self.effective_range?;
        let (settings, turn) = (&self.settings, self.turn());
        let [x, y] = cartesian_to_normalized(turn.frame(bounds), turn.to_frame(bounds, cursor));
        let x = orient(settings, x);
        let frequency = settings.frequency_scale.freq_at(min_f, max_f, x);
        let db = lerp(settings.floor_db.get(), MAX_DB, y) - self.tilt_at(frequency);
        Some((frequency, db))
    }

    fn inspection_lines(&self, cursor: Point, bounds: Rectangle) -> Option<readout::Lines> {
        let (frequency, db) = self.point_at(cursor, bounds)?;
        let settings = &self.settings;
        // In the unit the peak label uses, or the secondary trace's when it is the only one.
        let weighting = if settings.source != Channel::None {
            settings.weighting_mode
        } else {
            settings.secondary_weighting_mode
        };
        level_lines(frequency, db, weighting)
    }

    fn fade_peak(&mut self, incoming: Option<PeakUpdate>, elapsed: f32) {
        const POSITION_TRACKING: f32 = 0.1;
        const FADE_IN: f32 = 0.05;
        const FADE_OUT: f32 = 0.17;
        match (incoming, &mut self.peak) {
            (Some((text, position)), peak) => {
                let peak = peak.get_or_insert_with(|| PeakLabel {
                    label_pos: position,
                    opacity: 1.0,
                    ..Default::default()
                });
                peak.readout.update(&text);
                let tracking = smoothing_weight(elapsed, POSITION_TRACKING);
                peak.label_pos =
                    std::array::from_fn(|i| lerp(peak.label_pos[i], position[i], tracking));
                peak.marker_pos = position;
                peak.opacity = lerp(peak.opacity, 1.0, smoothing_weight(elapsed, FADE_IN)).min(1.0);
            }
            (None, Some(peak)) => {
                peak.opacity *= 1.0 - smoothing_weight(elapsed, FADE_OUT);
                if peak.opacity < MIN_PEAK_OPACITY {
                    self.peak = None;
                }
            }
            (None, None) => {}
        }
    }

    fn grid_label_band(&self) -> f32 {
        let labels = self.grid_labels.iter().filter(|_| self.settings.show_grid);
        labels
            .map(|label| GRID_LABEL_GAP + label.bounds.height)
            .fold(0.0, f32::max)
    }

    fn place_peak(&mut self, bounds: Rectangle) -> Option<PeakLayout> {
        const MIN_VIEW_SIZE: f32 = 8.0;
        let (turn, band) = (self.turn(), self.grid_label_band());
        let follows = self.settings.peak_label == PeakLabelMode::Follow;
        let shown = self.points[0].len() >= MIN_TRACE_POINTS
            && bounds.width.min(bounds.height) >= MIN_VIEW_SIZE;
        let peak = self.peak.as_mut().filter(|_| shown)?;
        let frame = turn.frame(bounds);
        let (x, y) = normalized_to_cartesian(frame, peak.marker_pos);
        let top = (y - PEAK_CARET_GAP - PEAK_CARET_HEIGHT).floor();
        let caret = Point::new(x.floor(), top.max(frame.y + 1.0));
        let pane = if follows {
            peak.follow(bounds, turn)
        } else {
            peak.dock(bounds, turn, band, caret)
        };
        Some(PeakLayout { pane, caret })
    }

    pub(in crate::visuals) fn ignores_audio(&self) -> bool {
        trace_slots(self.settings.source, self.settings.secondary_source) == [None; 2]
    }

    pub(in crate::visuals) fn is_quiescent(&self) -> bool {
        let quiet = self
            .points
            .iter()
            .all(|points| points.iter().all(|point| point[1] == 0.0));
        self.ignores_audio() || (self.effective_range.is_some() && self.peak.is_none() && quiet)
    }

    fn visual_params(&self, bounds: Rectangle, theme: &iced::Theme) -> Option<SpectrumParams> {
        const AUXILIARY_LINE_ALPHA: f32 = 0.32;
        let settings = &self.settings;
        let [mut primary, mut secondary] = self.points.each_ref().map(|points| {
            let visible = points.len() >= MIN_TRACE_POINTS;
            Arc::clone(if visible { points } else { &EMPTY_POINTS })
        });
        if primary.is_empty() && secondary.is_empty() {
            return None;
        }
        if settings.display_mode == SpectrumDisplayMode::Bar && primary.is_empty() {
            std::mem::swap(&mut primary, &mut secondary);
        }

        let theme_palette = theme.extended_palette();
        let primary_color = theme_palette.background.base.text;
        let secondary_color = theme_palette.secondary.weak.text;

        Some(SpectrumParams {
            bounds,
            normalized_points: primary,
            secondary_points: secondary,
            geometry: self.geometry,
            line_color: color_to_rgba(with_alpha(primary_color, 0.92)),
            secondary_line_color: color_to_rgba(with_alpha(secondary_color, AUXILIARY_LINE_ALPHA)),
            ramp: std::array::from_fn(|i| color_to_rgba(self.palette[i])),
            stop_positions: self.stop_positions,
            stop_spreads: self.stop_spreads,
            display_mode: settings.display_mode,
            turn: self.turn(),
            bar_count: settings.bar_count,
            bar_gap: settings.bar_gap.get(),
        })
    }
}

struct Spectrum<'a> {
    state: &'a RefCell<SpectrumState>,
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for Spectrum<'_> {
    crate::macros::widget_method!(state Inspect);
    crate::macros::widget_method!(layout
        Size::new(Length::Fill, Length::Fill),
        |limits| limits.resolve(Length::Fill, Length::Fill, Size::ZERO)
    );

    crate::macros::widget_method!(update Message; _this; tree, event, layout, cursor, _, _, shell, _ => {
        if tree.state.downcast_mut::<Inspect>().update(event, cursor, layout.bounds()) {
            shell.request_redraw();
        }
    });

    crate::macros::widget_method!(draw this; tree, r, th, _, layout, cursor, _ => {
        let b = layout.bounds();
        let inspection = tree.state.downcast_ref::<Inspect>().position(cursor, b);
        let mut state = this.state.borrow_mut();
        state.inspected = inspection.is_some();
        let grid_range = state.effective_range.filter(|_| state.settings.show_grid);
        if let Some(range) = grid_range {
            state.layout_grid_labels(b, range);
        }

        if let Some(params) = state.visual_params(b, th) {
            let peak_layout = state.place_peak(b).filter(|_| inspection.is_none());
            if let Some(range) = grid_range {
                r.with_layer(b, |r| {
                    draw_grid_lines(r, th, b, range, &state);
                    draw_grid_labels(r, th, b, &state);
                });
            }
            r.with_layer(b, |r| r.draw_primitive(b, params));
            if let Some((peak, layout)) = state.peak.as_ref().zip(peak_layout) {
                let peak_color = state.palette[PEAK_PALETTE_INDEX];
                let turn = state.turn();
                r.with_layer(b, |r| draw_peak(r, th, b, turn, peak, layout, peak_color));
            }
        }
        if let Some(point) = inspection {
            let lines = state.inspection_lines(point, b);
            state.tooltip.draw_inspection(r, th, lines, b, b, point);
        }
    });

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
        _: &iced::Renderer,
    ) -> mouse::Interaction {
        tree.state
            .downcast_ref::<Inspect>()
            .interaction(cursor, layout.bounds())
    }
}

pub(in crate::visuals) fn widget<'a, Message: 'a>(
    state: &'a RefCell<SpectrumState>,
) -> Element<'a, Message> {
    Element::new(Spectrum { state })
}

fn value_at(bins: &[f32], mags: &[f32], f: f32) -> f32 {
    let i = bins.partition_point(|&bin| bin < f);
    if i == 0 || i >= bins.len() {
        return mags[i.min(bins.len() - 1)];
    }
    lerp(
        mags[i - 1],
        mags[i],
        (f - bins[i - 1]) / (bins[i] - bins[i - 1]).max(EPSILON),
    )
}

fn peak_bin(bins: &[f32], db: &[f32], min_f: f32, max_f: f32) -> Option<(usize, Range<usize>)> {
    let range = bins.partition_point(|&f| f < min_f).max(1)
        ..bins.partition_point(|&f| f <= max_f).min(bins.len() - 1);
    let bin = range
        .clone()
        .filter(|&i| db[i].is_finite())
        .max_by(|&a, &b| db[a].total_cmp(&db[b]))?;
    Some((bin, range))
}

// Exact for an isolated tone: inverts the louder neighbor's magnitude ratio through the
// window's response, then removes the scalloping loss at the peak bin. Weighting can move a
// tone's peak bin across its main lobe, so the raw peak is sought that far, within `range`.
fn interpolated_peak(
    bins: &[f32],
    db: &[f32],
    start: usize,
    range: Range<usize>,
    window: WindowKind,
) -> (f32, f32) {
    let reach = window.main_lobe_half_width();
    let first = range.start.max(start.saturating_sub(reach));
    let last = (range.end - 1).min(start + reach);
    let mut bin = start;
    while bin > first && db[bin - 1] > db[bin] {
        bin -= 1;
    }
    while bin < last && db[bin + 1] > db[bin] {
        bin += 1;
    }
    // Still rising at the bound: no tone peaks near the displayed bin (a leakage skirt, or
    // the edge of the view), so label that bin as drawn.
    if (bin == first && db[bin - 1] > db[bin]) || (bin == last && db[bin + 1] > db[bin]) {
        return (bins[start], db[start]);
    }
    let (left, center, right) = (db[bin - 1], db[bin], db[bin + 1]);
    let ratio = 10.0_f64.powf(f64::from(left.max(right) - center) / 20.0);
    let (mut lo, mut hi) = (0.0, 0.5);
    for _ in 0..32 {
        let mid = f64::midpoint(lo, hi);
        if window.response(mid - 1.0) < ratio * window.response(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let offset = f64::midpoint(lo, hi);
    let level = f64::from(center) - 20.0 * window.response(offset).log10();
    let side = if right > left { 1.0 } else { -1.0 };
    let frequency = bins[bin] + side * offset as f32 * (bins[1] - bins[0]);
    (frequency.max(0.0), level as f32)
}

fn level_lines(
    frequency: f32,
    db: f32,
    weighting: SpectrumWeightingMode,
) -> Option<readout::Lines> {
    let unit = match weighting {
        SpectrumWeightingMode::AWeighted => "dBFS(A)",
        SpectrumWeightingMode::Raw => "dBFS",
    };
    readout::lines(frequency, format!("{db:>5.1} {unit}"))
}

fn trace_db(trace: &SpectrumTraceSnapshot, mode: SpectrumWeightingMode) -> &[f32] {
    &trace[match mode {
        SpectrumWeightingMode::AWeighted => 0,
        SpectrumWeightingMode::Raw => 1,
    }]
}

fn build_single_points_into(
    out: &mut Vec<[f32; 2]>,
    settings: &SpectrumSettings,
    range: (f32, f32),
    snap: &SpectrumSnapshot,
    db: &[f32],
    x_cache: &[f32],
    bin_octaves: &[f32],
) {
    let bins = &snap.frequency_bins;
    let floor = settings.floor_db.get();
    let tilt = settings.tilt_db.get();
    // Levels at the captured floor are unknown, so tilt leaves them at rest.
    let mut push = |x, m: f32, octaves: f32| {
        let y = if m <= snap.floor_db {
            0.0
        } else {
            level(m + tilt * octaves, floor)
        };
        if y.is_finite() {
            out.push([x, y]);
        }
    };

    let (interior, span) = (interior_bins(bins, range), tilt_span(bins));
    let end = |frequency| (value_at(bins, db, frequency), tilt_octaves(span, frequency));
    let (m, octaves) = end(range.0);
    push(x_cache[0], m, octaves);
    let inner = x_cache[1..x_cache.len() - 1].iter();
    let levels = db[interior.clone()].iter().zip(&bin_octaves[interior]);
    for (&x, (&m, &octaves)) in inner.zip(levels) {
        push(x, m, octaves);
    }
    let (m, octaves) = end(range.1);
    push(x_cache[x_cache.len() - 1], m, octaves);
    if settings.reverse_frequency {
        out.reverse();
    }
}

// Bins strictly inside the displayed range, whose ends take interpolated levels.
fn interior_bins(bins: &[f32], (min_f, max_f): (f32, f32)) -> Range<usize> {
    bins.partition_point(|&f| f <= min_f)..bins.partition_point(|&f| f < max_f)
}

fn level(db: f32, floor: f32) -> f32 {
    ((db - floor) * (MAX_DB - floor).recip()).clamp(0.0, 1.0)
}

fn view_x(settings: &SpectrumSettings, (min_f, max_f): (f32, f32)) -> impl Fn(f32) -> f32 {
    let pos_of = settings.frequency_scale.positioner(min_f, max_f);
    move |frequency| orient(settings, pos_of(frequency).clamp(0.0, 1.0))
}

fn orient(settings: &SpectrumSettings, t: f32) -> f32 {
    if settings.reverse_frequency {
        1.0 - t
    } else {
        t
    }
}

fn grid_tick_x(
    bounds: Rectangle,
    range: (f32, f32),
    settings: &SpectrumSettings,
) -> impl Fn(f32) -> Option<f32> {
    let x_of = view_x(settings, range);
    move |frequency| {
        let x = x_of(frequency);
        ((range.0..=range.1).contains(&frequency) && x.is_finite())
            .then_some(bounds.x + bounds.width * x)
    }
}

fn draw_grid_lines(
    r: &mut iced::Renderer,
    th: &iced::Theme,
    bounds: Rectangle,
    range: (f32, f32),
    state: &SpectrumState,
) {
    if bounds.width <= 0.0 || bounds.height <= 0.0 {
        return;
    }
    let text_color = th.extended_palette().background.base.text;
    let major_color = with_alpha(text_color, 0.25);
    let minor_color = with_alpha(text_color, 0.10);
    let turn = state.turn();
    let frame = turn.frame(bounds);
    let tick_x = grid_tick_x(frame, range, &state.settings);

    for (frequency, major, _) in &state.grid_ticks {
        let Some(x) = tick_x(*frequency) else {
            continue;
        };
        let x = (x - 0.5).clamp(frame.x, (frame.x + frame.width - 1.0).max(frame.x));
        let bottom = frame.y + frame.height;
        // A line stops at a label rather than run under it.
        let label = state
            .grid_labels
            .iter()
            .map(|label| label.bounds)
            .find(|label| label.x < x + 1.0 && x < label.x + label.width)
            .map_or(bottom..bottom, |label| label.y..label.y + label.height);
        for (top, end) in [(frame.y, label.start), (label.end, bottom)] {
            if top < end {
                let line = Rectangle::new(Point::new(x, top), Size::new(1.0, end - top));
                let color = if *major { major_color } else { minor_color };
                fill_rect(r, turn.to_screen(bounds, line), color);
            }
        }
    }
}

fn draw_grid_labels(
    r: &mut iced::Renderer,
    th: &iced::Theme,
    bounds: Rectangle,
    state: &SpectrumState,
) {
    let text_color = th.extended_palette().background.base.text;
    let major_color = with_alpha(text_color, 0.75);
    let minor_color = with_alpha(text_color, 0.20);
    for layout in &state.grid_labels {
        let (_, major, Some(text)) = &state.grid_ticks[layout.tick_index] else {
            continue;
        };
        let label = state.turn().to_screen(bounds, layout.bounds);
        r.fill_paragraph(
            text,
            Point::new(
                label.x + GRID_LABEL_PADDING_X,
                label.y + GRID_LABEL_PADDING_Y,
            ),
            if *major { major_color } else { minor_color },
            label,
        );
    }
}

struct PeakLayout {
    pane: Rectangle,
    caret: Point,
}

fn settle_side(on_left: &mut bool, blocked: impl Fn(bool) -> bool) {
    *on_left ^= blocked(*on_left) && !blocked(!*on_left);
}

fn keep_inside(rect: Rectangle, area: Rectangle) -> Rectangle {
    let max_x = (area.x + area.width - rect.width).max(area.x);
    let max_y = (area.y + area.height - rect.height).max(area.y);
    Rectangle {
        x: rect.x.clamp(area.x, max_x),
        y: rect.y.clamp(area.y, max_y),
        ..rect
    }
}

impl PeakLabel {
    // `clear` is the widest line that can still step off its peak. Quarter turns step along
    // the other axis, and a short pane cannot hold the stacked readout.
    fn fit(&mut self, bounds: Rectangle, turn: QuarterTurn, clear: f32) -> Size {
        const SPARE: f32 = 48.0;
        let [wide, tall] = [false, true].map(|stacked| self.readout.size(stacked));
        let room = if turn.swaps_axes() || tall.height > bounds.height {
            bounds.width
        } else {
            clear
        };
        let spare = if self.stacked { SPARE } else { 0.0 };
        self.stacked = wide.width + spare > room;
        if self.stacked { tall } else { wide }
    }

    fn dock(
        &mut self,
        bounds: Rectangle,
        turn: QuarterTurn,
        label_band: f32,
        caret: Point,
    ) -> Rectangle {
        let frame = turn.frame(bounds);
        let column = Rectangle {
            x: caret.x - PEAK_CARET_HEIGHT,
            y: caret.y - 1.0,
            width: PEAK_CARET_HEIGHT * 2.0 + 1.0,
            height: frame.y + frame.height - caret.y + 1.0,
        };
        let clear = (frame.width - column.width) / 2.0 - PEAK_READOUT_INSET;
        let size = turn.frame_size(self.fit(bounds, turn, clear));
        let at = |left| {
            let x = if left {
                frame.x + PEAK_READOUT_INSET
            } else {
                frame.x + frame.width - size.width - PEAK_READOUT_INSET
            };
            let y = frame.y + label_band + PEAK_READOUT_INSET;
            keep_inside(Rectangle::new(Point::new(x, y), size), frame)
        };
        settle_side(&mut self.on_left, |left| at(left).intersects(&column));
        turn.to_screen(bounds, at(self.on_left))
    }

    // Rides above its peak, so a side only blocks once the pane would slide over it.
    fn follow(&mut self, bounds: Rectangle, turn: QuarterTurn) -> Rectangle {
        let frame = turn.frame(bounds);
        let clear = frame.width / 2.0 - PEAK_FOLLOW_OFFSET;
        let size = turn.frame_size(self.fit(bounds, turn, clear));
        let (caret, _) = normalized_to_cartesian(frame, self.marker_pos);
        settle_side(&mut self.on_left, |left| {
            if left {
                caret - size.width < frame.x
            } else {
                caret + size.width > frame.x + frame.width
            }
        });
        let (x, y) = normalized_to_cartesian(frame, self.label_pos);
        let x = if self.on_left {
            x - PEAK_FOLLOW_OFFSET - size.width
        } else {
            x + PEAK_FOLLOW_OFFSET
        };
        let pane = Rectangle::new(Point::new(x, y - PEAK_FOLLOW_OFFSET - size.height), size);
        turn.to_screen(bounds, keep_inside(pane, frame))
    }
}

fn draw_peak(
    r: &mut iced::Renderer,
    th: &iced::Theme,
    bounds: Rectangle,
    turn: QuarterTurn,
    peak: &PeakLabel,
    PeakLayout { pane, caret }: PeakLayout,
    peak_color: Color,
) {
    peak.readout
        .draw(r, th, pane.position(), peak.stacked, peak.opacity);
    // Rings the caret against its own color, since a theme background can match it.
    let contrast = if is_dark(peak_color) {
        Color::WHITE
    } else {
        Color::BLACK
    };
    let outline_color = with_alpha(contrast, 0.9 * peak_color.a);
    for (outline, color) in [(1.0, outline_color), (0.0, peak_color)] {
        for row in 0..(PEAK_CARET_HEIGHT + outline * 2.0) as usize {
            let row = row as f32 - outline;
            let half =
                (PEAK_CARET_HEIGHT - 1.0 - row).clamp(0.0, PEAK_CARET_HEIGHT - 1.0) + outline;
            let line = Rectangle::new(
                Point::new(caret.x - half, caret.y + row),
                Size::new(half * 2.0 + 1.0, 1.0),
            );
            let color = color.scale_alpha(peak.opacity);
            fill_rect(r, turn.to_screen(bounds, line), color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::visuals::VisualKind;
    use crate::dsp::{AudioFormat, SampleRate};
    use crate::persistence::settings::VisualConfig;
    use crate::util::Finite;
    use crate::util::audio::{NegativeDb, sine_wave};
    use crate::visuals::registry::{VisualContent, VisualManager};
    use std::rc::Rc;

    #[test]
    fn secondary_trace_renders_without_primary_source() {
        let trace = [vec![-20.0; 3], vec![-20.0; 3]];
        let mut state = SpectrumState::default();
        state.settings.source = Channel::None;
        state.settings.secondary_source = Channel::Left;
        state.apply_snapshot(&SpectrumSnapshot {
            floor_db: state.settings.floor_db.get(),
            frequency_bins: vec![0.0, 20.0, 40.0],
            traces: [SpectrumTraceSnapshot::default(), trace],
            ..Default::default()
        });
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(100.0, 50.0));

        let line = state.visual_params(bounds, &iced::Theme::Dark).unwrap();
        assert!(line.normalized_points.is_empty());
        assert!(line.secondary_points.len() >= 2);
        assert!(state.peak.is_none());

        state.settings.display_mode = SpectrumDisplayMode::Bar;
        let bars = state.visual_params(bounds, &iced::Theme::Dark).unwrap();
        assert!(bars.normalized_points.len() >= 2);
        assert!(bars.secondary_points.is_empty());
    }

    #[test]
    fn view_changes_rebuild_frozen_traces_and_labels() {
        let snapshot = SpectrumSnapshot {
            floor_db: -120.0,
            frequency_bins: vec![0.0, 6_000.0, 12_000.0, 18_000.0, 24_000.0],
            traces: std::array::repeat([
                vec![-120.0, -60.0, -30.0, -90.0, -120.0],
                vec![-120.0, -30.0, -12.0, -60.0, -120.0],
            ]),
            ..Default::default()
        };
        let baseline = SpectrumSettings {
            peak_label: PeakLabelMode::Docked,
            ..Default::default()
        };
        let mut state = SpectrumState {
            settings: baseline,
            ..Default::default()
        };
        state.apply_snapshot(&snapshot);
        let original = state.points.clone();
        let bounds = Rectangle::new(Point::new(5.0, 7.0), Size::new(400.0, 300.0));
        let peak = |s: &SpectrumState| {
            s.peak
                .as_ref()
                .map(|p| (p.readout.content(), p.marker_pos, p.label_pos))
        };
        let changes: [fn(&mut SpectrumSettings); 9] = [
            |s| s.reverse_frequency = true,
            |s| s.rotation = 1,
            |s| s.rotation = -1,
            |s| s.frequency_scale = FrequencyScale::Linear,
            |s| s.frequency_scale = FrequencyScale::Erb,
            |s| s.weighting_mode = SpectrumWeightingMode::Raw,
            |s| s.secondary_weighting_mode = SpectrumWeightingMode::Raw,
            |s| s.peak_label = PeakLabelMode::Off,
            |s| s.tilt_db = Finite::must(4.5),
        ];
        for change in changes {
            let mut settings = baseline;
            change(&mut settings);
            let revision = state.geometry.revision;
            state.update_view_settings(&settings, &snapshot);
            let mut expected = SpectrumState {
                settings,
                ..Default::default()
            };
            expected.apply_snapshot(&snapshot);
            assert_ne!(state.geometry.revision, revision);
            assert_eq!(state.points, expected.points);
            assert_eq!(peak(&state), peak(&expected));
            // A point reads back as the frequency and level drawn there.
            let (frequency, db) = (9_000.0, -40.0);
            let x = view_x(&settings, state.effective_range.unwrap())(frequency);
            let y = level(db + state.tilt_at(frequency), settings.floor_db.get());
            let turn = state.turn();
            let (x, y) = normalized_to_cartesian(turn.frame(bounds), [x, y]);
            let cursor = turn.to_screen(bounds, Rectangle::new(Point::new(x, y), Size::ZERO));
            let read = state.point_at(cursor.position(), bounds).unwrap();
            assert!((read.0 - frequency).abs() < 1.0 && (read.1 - db).abs() < 0.01);
            state.update_view_settings(&baseline, &snapshot);
            assert_eq!(state.points, original);
            assert!(state.peak.is_some());
        }
    }

    #[test]
    fn view_changes_reach_cached_spectrum_without_new_audio() {
        let mut settings = SpectrumSettings {
            peak_label: PeakLabelMode::Docked,
            ..Default::default()
        };
        let original_floor = settings.floor_db.get();
        let mut manager = VisualManager::default();
        manager.apply_config(VisualConfig::Spectrum(settings));
        manager.set_enabled(VisualKind::Spectrum, true);
        let fft_size = settings.fft_size.get();
        let format = AudioFormat::fallback(1, SampleRate::DEFAULT);
        // Tilt draws the quieter 8 kHz tone above the 1 kHz one, but the label stays on the louder.
        let tone = |frequency, amplitude| sine_wave(frequency, 48_000.0, fft_size, amplitude);
        let samples: Vec<f32> = tone(1_000.0, 0.5)
            .into_iter()
            .zip(tone(8_000.0, 0.125))
            .map(|(a, b)| a + b)
            .collect();
        manager.ingest_samples(&samples, format);
        let state = manager
            .slots()
            .find_map(|slot| match &slot.content {
                VisualContent::Spectrum(state) => Some(Rc::clone(state)),
                _ => None,
            })
            .unwrap();
        let original = state.borrow().points.clone();
        let bin_hz = SampleRate::DEFAULT.hz() / fft_size as f32;
        let bins: Vec<f32> = (0..=fft_size / 2).map(|bin| bin as f32 * bin_hz).collect();
        let range = state.borrow().effective_range.unwrap();
        let octaves: Vec<f32> = std::iter::once(range.0)
            .chain(bins[interior_bins(&bins, range)].iter().copied())
            .chain([range.1])
            .map(|frequency| tilt_octaves(tilt_span(&bins), frequency))
            .collect();
        let content = state.borrow().peak.as_ref().unwrap().readout.content();
        assert!(original[0].len() > 2 && original[0].iter().any(|point| point[1] > 0.5));
        assert!(original[0].array_windows().all(|[a, b]| a[0] < b[0]));
        for (floor, peak_visible) in [(-60.0, true), (-3.0, false), (-140.0, true), (-120.0, true)]
        {
            for (reverse, rotation, tilt) in [
                (false, 0, 0.0),
                (true, 1, 6.0),
                (false, 2, -6.0),
                (true, -1, 0.0),
            ] {
                settings.floor_db = NegativeDb::must(floor);
                settings.reverse_frequency = reverse;
                settings.rotation = rotation;
                settings.tilt_db = Finite::must(tilt);
                manager.apply_config(VisualConfig::Spectrum(settings));
                let state = state.borrow();
                for (before, after) in original.iter().zip(&state.points) {
                    let mut expected: Vec<_> = before
                        .iter()
                        .zip(&octaves)
                        .map(|(&[x, y], octaves)| {
                            let db = original_floor + y * -original_floor;
                            let y = if y == 0.0 {
                                0.0
                            } else {
                                ((db + tilt * octaves - floor) / -floor).clamp(0.0, 1.0)
                            };
                            [if reverse { 1.0 - x } else { x }, y]
                        })
                        .collect();
                    if reverse {
                        expected.reverse();
                    }
                    assert_eq!(after.len(), expected.len());
                    for (actual, expected) in after.iter().zip(expected) {
                        assert_eq!(actual[0], expected[0]);
                        assert!(
                            (actual[1] - expected[1]).abs() < 1.0e-6,
                            "floor={floor} tilt={tilt}"
                        );
                    }
                }
                assert_eq!(
                    state.peak.as_ref().map(|peak| peak.readout.content()),
                    peak_visible.then(|| content.clone()),
                );
            }
        }

        manager.ingest_samples(&vec![0.0; settings.fft_size.get()], format);
        settings.floor_db = NegativeDb::must(-140.0);
        manager.apply_config(VisualConfig::Spectrum(settings));
        assert!(state.borrow().is_quiescent());
    }

    #[test]
    fn theme_colors_invalidate_cached_geometry_without_audio_update() {
        let mut state = SpectrumState::default();
        state.points[0] = Arc::new(vec![[0.0, 0.0], [1.0, 1.0]]);
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(100.0, 50.0));
        let [dark, light] = [iced::Theme::Dark, iced::Theme::Light]
            .map(|theme| state.visual_params(bounds, &theme).unwrap());
        assert_eq!(dark.geometry.revision, light.geometry.revision);
        assert_ne!(dark.line_color, light.line_color);
        assert_ne!(dark.geometry_fingerprint(), light.geometry_fingerprint());
    }

    #[test]
    fn grid_labels_stay_in_screen_order_across_projections() {
        let range = (DISPLAY_MIN_HZ, 24_000.0);
        let majors = |state: &SpectrumState| -> Vec<usize> {
            let ticks = &state.grid_ticks;
            let labels = state.grid_labels.iter().map(|label| label.tick_index);
            labels.filter(|&index| ticks[index].1).collect()
        };
        let mut state = SpectrumState::default();
        let mut majors_only = SpectrumState::default();
        for scale in [
            FrequencyScale::Logarithmic,
            FrequencyScale::Linear,
            FrequencyScale::Erb,
        ] {
            for reverse in [false, true] {
                for state in [&mut state, &mut majors_only] {
                    state.settings.frequency_scale = scale;
                    state.settings.reverse_frequency = reverse;
                    state.ensure_x_cache(range.0, range.1, &[0.0, range.1]);
                }
                for tick in majors_only.grid_ticks.iter_mut().filter(|tick| !tick.1) {
                    tick.2 = None;
                }
                assert_eq!(state.grid_ticks.first().map(|tick| tick.0), Some(10.0));
                for width in [150.0, 600.0] {
                    let bounds = Rectangle::new(Point::ORIGIN, Size::new(width, 100.0));
                    state.layout_grid_labels(bounds, range);
                    majors_only.layout_grid_labels(bounds, range);
                    let context = format!("scale={scale:?}, reverse={reverse}, width={width}");
                    assert!(state.grid_labels.len() >= if width > 300.0 { 3 } else { 1 });
                    assert!(
                        state
                            .grid_labels
                            .array_windows()
                            .all(|[a, b]| a.bounds.x + a.bounds.width <= b.bounds.x),
                        "{context}"
                    );
                    assert_eq!(majors(&state), majors(&majors_only), "{context}");

                    // Turned labels stay upright, inside the pane, and in order.
                    let pane = Rectangle::new(Point::ORIGIN, Size::new(100.0, width));
                    state.settings.rotation = 1;
                    state.layout_grid_labels(pane, range);
                    let turned: Vec<_> = state
                        .grid_labels
                        .iter()
                        .map(|label| state.turn().to_screen(pane, label.bounds))
                        .collect();
                    state.settings.rotation = 0;
                    assert!(!turned.is_empty(), "{context}");
                    for (label, on_screen) in state.grid_labels.iter().zip(&turned) {
                        let text = state.grid_ticks[label.tick_index].2.as_ref().unwrap();
                        let text_width = text.min_bounds().width + GRID_LABEL_PADDING_X * 2.0;
                        assert_eq!(on_screen.width, text_width, "{context}");
                        assert!(on_screen.is_within(&pane), "{context}");
                    }
                    assert!(
                        turned.array_windows().all(|[a, b]| a.y + a.height <= b.y),
                        "{context}"
                    );
                }
            }
        }
    }

    #[test]
    fn grid_layout_is_kept_until_its_inputs_change() {
        let mut state = SpectrumState::default();
        state.ensure_x_cache(DISPLAY_MIN_HZ, 24_000.0, &[0.0, 24_000.0]);
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(600.0, 100.0));
        let range = (DISPLAY_MIN_HZ, 24_000.0);
        state.layout_grid_labels(bounds, range);
        assert!(!state.grid_labels.is_empty());

        // Emptied labels show which calls lay them out again.
        state.grid_labels.clear();
        state.layout_grid_labels(bounds, range);
        assert!(state.grid_labels.is_empty());

        state.layout_grid_labels(bounds.expand(1.0), range);
        assert!(!state.grid_labels.is_empty());

        state.grid_labels.clear();
        state.settings.rotation = 1;
        state.layout_grid_labels(bounds.expand(1.0), range);
        assert!(!state.grid_labels.is_empty());
    }

    fn peak_text() -> readout::Lines {
        ["B5 -2", "987 Hz", "-19.3 dB"].map(String::from)
    }

    fn with_peak(follows: bool) -> SpectrumState {
        let mut state = SpectrumState::default();
        state.points[0] = Arc::new(vec![[0.0, 0.0], [1.0, 1.0]]);
        state.settings.peak_label = if follows {
            PeakLabelMode::Follow
        } else {
            PeakLabelMode::Docked
        };
        state.fade_peak(Some((peak_text(), [0.5, 0.5])), 0.0);
        state
    }

    #[test]
    fn turned_peak_label_stays_upright_inside_pane() {
        let range = (DISPLAY_MIN_HZ, 24_000.0);
        let bounds = Rectangle::new(Point::new(5.0, 7.0), Size::new(500.0, 300.0));
        for follows in [false, true] {
            let mut upright = None;
            for rotation in [0, 1, 2, -1] {
                let mut state = with_peak(follows);
                state.settings.rotation = rotation;
                state.ensure_x_cache(range.0, range.1, &[0.0, range.1]);
                state.layout_grid_labels(bounds, range);
                let pane = state.place_peak(bounds).unwrap().pane;
                let context = format!("follows={follows}, rotation={rotation}");
                assert!(pane.is_within(&bounds), "{context}");
                assert_eq!(
                    pane.size(),
                    *upright.get_or_insert(pane.size()),
                    "{context}"
                );
                let turn = state.turn();
                let mut labels = state.grid_labels.iter();
                assert!(
                    follows
                        || labels.all(|label| {
                            !pane.intersects(&turn.to_screen(bounds, label.bounds))
                        }),
                    "{context}"
                );
                let headroom = turn.to_frame(bounds, pane.center()).y;
                assert!(
                    follows || headroom < turn.frame(bounds).center_y(),
                    "{context}"
                );
            }
        }
    }

    #[test]
    fn docked_peak_label_changes_corner_only_to_uncover_its_peak() {
        let bounds = Rectangle::new(Point::new(5.0, 7.0), Size::new(400.0, 300.0));
        let range = (DISPLAY_MIN_HZ, 24_000.0);
        let mut state = with_peak(false);
        state.ensure_x_cache(range.0, range.1, &[0.0, range.1]);
        state.layout_grid_labels(bounds, range);
        let mut dock = |marker_pos| {
            state.peak.as_mut().unwrap().marker_pos = marker_pos;
            state.place_peak(bounds).unwrap().pane
        };
        let right = dock([0.5, 0.5]).x;
        let left = dock([0.9, 0.85]).x;
        assert!(left < right);
        assert_eq!(dock([0.5, 0.5]).x, left);
        assert_eq!(dock([0.1, 0.85]).x, right);
        assert_eq!(dock([0.9, 0.99]).x, left);
        let tall_middle = dock([0.5, 0.99]);
        let peak_x = bounds.center_x();
        assert!(peak_x < tall_middle.x || peak_x > tall_middle.x + tall_middle.width);
    }

    #[test]
    fn following_peak_label_stays_clear_of_its_peak() {
        let bounds = Rectangle::new(Point::new(5.0, 7.0), Size::new(500.0, 300.0));
        let mut state = with_peak(true);
        let mut sides = Vec::new();
        for step in (1..100).chain((1..100).rev()) {
            state.fade_peak(Some((peak_text(), [step as f32 / 100.0, 0.5])), 10.0);
            let PeakLayout { pane, caret } = state.place_peak(bounds).unwrap();
            let ring = Rectangle::new(caret - iced::Vector::new(6.0, 1.0), Size::new(13.0, 7.0));
            assert!(!pane.intersects(&ring), "step={step}");
            sides.push(state.peak.as_ref().unwrap().on_left);
        }
        sides.dedup();
        assert_eq!(sides, [false, true, false]);
    }

    #[test]
    fn point_build_emits_only_finite_coordinates() {
        let mut points = Vec::new();
        build_single_points_into(
            &mut points,
            &SpectrumSettings::default(),
            (20.0, 40.0),
            &SpectrumSnapshot {
                floor_db: -120.0,
                frequency_bins: vec![0.0, 20.0, 30.0, 40.0],
                ..Default::default()
            },
            &[0.0, f32::NAN, -10.0, f32::INFINITY],
            &[0.0, 0.5, 1.0],
            &[0.0; 4],
        );

        assert_eq!(points.len(), 2);
        assert!(points.iter().flatten().all(|value| value.is_finite()));
    }
}
