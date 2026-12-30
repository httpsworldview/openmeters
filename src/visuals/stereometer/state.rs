// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::processor::{BAND_COUNT, FULL_BAND, StereometerProcessor, StereometerSnapshot};
use super::render::{FixedTrail, Projection, StereometerParams};
use crate::persistence::settings::StereometerSettings;
use crate::util::color::color_to_rgba;
use crate::visuals::{
    Processor,
    options::{CorrelationMeterMode, CorrelationMeterSide, StereometerMode, StereometerScale},
    palettes::{self, stereometer::SIZE as PALETTE_SIZE},
    registry::VisualState,
    render::common::{amplitude_y, paragraph},
};
use iced::advanced::text::Paragraph as _;
use iced::advanced::{graphics::text::Paragraph, text};
use iced::{Color, Point, Rectangle, Size};
use std::sync::Arc;

const CORR_TRAIL_STEP: f32 = 1.0 / 60.0;
const CORR_LABEL_SIZE: Size = Size::new(16.0, 12.0);
const CORR_LABEL_GAP: f32 = 5.0;
const CORR_W: f32 = 28.0;
const CORR_PAD: f32 = 4.0;
const CORR_EDGE: f32 = 6.0;
const CORR_VPAD_RATIO: f32 = 5.0 / 64.0;

crate::macros::default_struct! {
    pub(crate) struct StereometerState {
        points: [Arc<[(f32, f32)]>; BAND_COUNT + 1],
        trails: [FixedTrail; BAND_COUNT + 1],
        trail_clock: f32,
        palette: [Color; PALETTE_SIZE] = palettes::stereometer::COLORS,
        settings: StereometerSettings,
        labels: [Paragraph; 3] = ["+1", "0", "-1"].map(|label| paragraph(label, 10.0, CORR_LABEL_SIZE)),
        geometry: crate::visuals::GeometryKey = crate::visuals::GeometryKey::new(),
        grid: crate::visuals::GeometryKey = crate::visuals::GeometryKey::new(),
    }
}

impl VisualState<StereometerProcessor> for StereometerState {
    type Settings = StereometerSettings;
    crate::visuals::palette_setter!(stereometer => geometry, grid);

    fn configure(&mut self, processor: &mut StereometerProcessor, s: &StereometerSettings) {
        processor.update_config(s.applied_to(processor.config()));
        if self.settings.bands().analyzed() != s.bands().analyzed() {
            self.trails[1..].fill(FixedTrail::default());
        }
        self.settings = *s;
        self.geometry.invalidate();
        self.grid.invalidate();
    }

    fn reset_audio(&mut self) {
        self.points = Default::default();
        (self.trails, self.trail_clock) = Default::default();
        self.geometry.invalidate();
    }

    fn is_quiescent(&self) -> bool {
        let bands =
            1 + BAND_COUNT * usize::from(self.settings.mode == StereometerMode::DotCloudBands);
        let trails = match self.settings.correlation_meter {
            CorrelationMeterMode::Off => 0,
            CorrelationMeterMode::SingleBand => 1,
            CorrelationMeterMode::MultiBand => BAND_COUNT + 1,
        };
        self.points[..bands].iter().all(|points| {
            !points.is_empty()
                && points
                    .iter()
                    .all(|&(left, right)| left == 0.0 && right == 0.0)
        }) && self.trails[..trails]
            .iter()
            .all(|trail| !trail.is_empty() && trail.iter().all(|value| *value == 0.0))
    }

    fn apply_snapshot(&mut self, snap: StereometerSnapshot) {
        self.geometry.invalidate();
        self.points = snap.points;
        let clock = self.trail_clock + snap.elapsed / CORR_TRAIL_STEP;
        self.trail_clock = clock.fract();
        let bands = 1 + BAND_COUNT * usize::from(self.settings.bands().analyzed());
        for (trail, &value) in self.trails[..bands].iter_mut().zip(&snap.correlations) {
            trail.advance(value, clock as usize);
        }
    }
}

impl StereometerState {
    fn meter_layout(&self, bounds: Rectangle) -> (Rectangle, Option<Rectangle>) {
        let factor = match self.settings.correlation_meter {
            CorrelationMeterMode::Off => return (bounds, None),
            CorrelationMeterMode::SingleBand => 0.5,
            CorrelationMeterMode::MultiBand => 1.0,
        };
        let left = self.settings.correlation_meter_side == CorrelationMeterSide::Left;
        let height = bounds.height.max(0.0);
        let width = (height * 5.0 / 32.0).min(CORR_W) * factor;
        let margin = CORR_EDGE + width + CORR_LABEL_GAP + CORR_LABEL_SIZE.width + CORR_PAD;
        let vector = Rectangle {
            x: bounds.x + if left { margin } else { 0.0 },
            width: (bounds.width - margin).max(0.0),
            ..bounds
        };
        let vpad = (height * CORR_VPAD_RATIO)
            .max(CORR_LABEL_SIZE.height * 0.5)
            .min(height * 0.5);
        let meter = Rectangle {
            x: if left {
                bounds.x + CORR_EDGE
            } else {
                (bounds.x + bounds.width - width - CORR_EDGE).max(bounds.x)
            },
            y: bounds.y + vpad,
            width,
            height: height - 2.0 * vpad,
        };
        (vector, (meter.height > 0.0).then_some(meter))
    }

    fn visual_params(&self, bounds: Rectangle) -> Option<StereometerParams> {
        if self.points[FULL_BAND].is_empty() {
            return None;
        }
        let s = &self.settings;
        let (vector, meter) = self.meter_layout(bounds);
        let (scale, unipolar) = match s.mode {
            StereometerMode::Lissajous => (StereometerScale::Linear, false),
            _ => (s.scale, s.unipolar),
        };
        Some(StereometerParams {
            geometry: self.geometry,
            grid: self.grid,
            bounds,
            points: self.points.clone(),
            palette: self.palette.map(color_to_rgba),
            mode: s.mode,
            dot_radius: s.dot_radius.get(),
            projection: Projection::new(scale, s.rotation.get(), s.flip, unipolar, vector),
            meter,
            correlation_meter: s.correlation_meter,
            trails: self.trails,
        })
    }
}

crate::visuals::visualization_widget!(
    Stereometer,
    StereometerState,
    |this, renderer, theme, bounds| {
        let state = this.state.borrow();
        let Some(params) = state.visual_params(bounds) else {
            return;
        };
        let meter = params.meter;
        renderer.draw_primitive(bounds, params);

        if let Some(meter) = meter {
            let left = state.settings.correlation_meter_side == CorrelationMeterSide::Left;
            let x = if left {
                meter.x + meter.width + CORR_LABEL_GAP
            } else {
                meter.x - CORR_LABEL_GAP
            };
            let color = theme.extended_palette().background.base.text;
            for (label, value) in state.labels.iter().zip([1.0, 0.0, -1.0]) {
                let size = label.min_bounds();
                let x = if left { x } else { x - size.width };
                let y = amplitude_y(meter, value) - size.height * 0.5;
                text::Renderer::fill_paragraph(renderer, label, Point::new(x, y), color, bounds);
            }
        }
    }
);
