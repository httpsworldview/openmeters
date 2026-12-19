// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use std::collections::VecDeque;
use std::ops::Range;
use std::rc::Rc;

#[derive(Clone, Copy)]
struct Segment {
    frame: u64,
    tick: i64,
    step: i64,
}

impl Segment {
    fn at(self, frame: u64) -> i64 {
        self.tick + (frame - self.frame) as i64 * self.step
    }
}

#[derive(Clone, Default)]
pub(super) struct TimeAxis {
    pub frame: u64,
    pub columns: u64,
    width: i64,
    segments: Rc<VecDeque<Segment>>,
}

#[derive(Clone, Copy)]
pub(super) struct ColumnTime<'a> {
    axis: &'a TimeAxis,
    index: u64,
    segment: usize,
    pub frame: u64,
}

impl TimeAxis {
    pub fn reset(&mut self) {
        // Quadrature caches by absolute frame, including across discontinuities.
        self.columns = 0;
        self.segments = Rc::default();
    }

    pub fn push(&mut self, frames: usize, (step, width): (u32, u32)) {
        let step = i64::from(step);
        self.width = i64::from(width);
        let last = self.segments.back();
        if last.is_none_or(|s| s.step != step) {
            let frame = self.frame;
            let tick = last.map_or(0, |s| s.at(frame));
            Rc::make_mut(&mut self.segments).push_back(Segment { frame, tick, step });
        }
        self.frame += frames as u64;
    }

    // Rebase column zero without losing speed changes in the retained audio.
    pub fn restart_at(&mut self, frame: u64) {
        self.columns = 0;
        let origin = self.segment_at(frame).at(frame);
        for segment in Rc::make_mut(&mut self.segments) {
            segment.tick -= origin;
        }
    }

    pub fn advance(&mut self, end: u64, capacity: u32, available: usize) -> Range<u64> {
        let previous = self.columns;
        self.columns = (self.segment_at(end).at(end) / self.width) as u64 + 1;
        let oldest = self.columns.saturating_sub(u64::from(capacity));
        // Keep the speed changes needed to date both the oldest window and a replacement FFT.
        if let Some(next) = self.segments.get(1)
            && next.tick <= oldest as i64 * self.width
        {
            let first = self.column(oldest).frame.saturating_sub(available as u64);
            while self.segments.get(1).is_some_and(|s| s.frame <= first) {
                Rc::make_mut(&mut self.segments).pop_front();
            }
        }
        previous.max(oldest)..self.columns
    }

    fn segment_at(&self, frame: u64) -> Segment {
        let end = self.segments.partition_point(|s| s.frame <= frame);
        self.segments[end.saturating_sub(1)]
    }

    pub fn column(&self, index: u64) -> ColumnTime<'_> {
        let tick = index as i64 * self.width;
        let end = self.segments.partition_point(|s| s.tick <= tick);
        let s = self.segments[end - 1];
        let frames = ((tick - s.tick) as u64).div_ceil(s.step as u64);
        ColumnTime {
            axis: self,
            index,
            segment: end - 1,
            frame: s.frame + frames,
        }
    }

    pub fn frame_at_age(&self, age: f64) -> f64 {
        let latest = (self.columns - 1) as i64 * self.width;
        let ticks = age * self.width as f64;
        let end = self
            .segments
            .partition_point(|s| (latest - s.tick) as f64 >= ticks);
        let s = self.segments[end.saturating_sub(1)];
        s.frame as f64 + ((latest - s.tick) as f64 - ticks) / s.step as f64
    }

    pub fn display_offset(&self, offset_frames: f64) -> f64 {
        self.segments.back().map_or(0.0, |s| {
            let ticks = s.at(self.frame) - (self.columns - 1) as i64 * self.width;
            (ticks as f64 + offset_frames * s.step as f64) / self.width as f64
        })
    }
}

impl ColumnTime<'_> {
    // Convert samples relative to the window center into pixels relative to the
    // exact column tick, not the first sample past it or the Hilbert lookahead.
    fn offsets(self, len: usize, s: Segment) -> impl Fn(f32) -> f32 {
        let tick = self.index as i64 * self.axis.width;
        let center = (s.at(self.frame) - tick) as f64 - len as f64 * 0.5 * s.step as f64;
        let scale = (self.axis.width as f64).recip();
        move |t| ((center + f64::from(t) * s.step as f64) * scale) as f32
    }

    pub fn linear_offsets(self, len: usize) -> Option<impl Fn(f32) -> f32> {
        let s = self.axis.segments[self.segment];
        // The first tap's support extends half a sample before it.
        (self.segment == 0 || self.frame - s.frame > len as u64).then(|| self.offsets(len, s))
    }

    pub fn offset(self, len: usize, t: f32) -> f32 {
        let age = (len as f64 * 0.5 - f64::from(t)).ceil() as u64;
        let s = self.axis.segment_at(self.frame.saturating_sub(age));
        self.offsets(len, s)(t)
    }
}
