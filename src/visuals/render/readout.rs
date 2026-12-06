// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::common::{fill_rect, text};
use crate::util::audio::fmt_freq;
use crate::util::audio::musical::NoteInfo;
use crate::util::color::with_alpha;
use iced::advanced::graphics::text::Paragraph;
use iced::advanced::text::{LineHeight, Renderer as _, Text, paragraph::Plain};
use iced::advanced::{Renderer as _, mouse};
use iced::{Event, Font, Pixels, Point, Rectangle, Renderer, Size, Theme, font};

const TEXT_SIZE: f32 = 11.0;
const LINE_HEIGHT: f32 = 14.0;
const PADDING: f32 = 4.0;
const PANE_ALPHA: f32 = 0.9;
const TOOLTIP_OFFSET: f32 = 12.0;
const FONT: Font = Font {
    weight: font::Weight::Bold,
    ..Font::MONOSPACE
};

pub(in crate::visuals) type Lines = [String; 3];

#[derive(Default)]
pub(in crate::visuals) struct Readout([Plain<Paragraph>; 2]);

impl Readout {
    pub(in crate::visuals) fn update(&mut self, [note, frequency, value]: &Lines) {
        let shapes = [
            format!("{note} | {frequency:>8} | {value:>11}"),
            format!("{note}\n{frequency}\n{value:<11}"),
        ];
        for (paragraph, lines) in self.0.iter_mut().zip(&shapes) {
            paragraph.update(Text {
                font: FONT,
                line_height: LineHeight::Absolute(Pixels(LINE_HEIGHT)),
                ..text(lines.as_str(), TEXT_SIZE, Size::INFINITE)
            });
        }
    }

    pub(in crate::visuals) fn size(&self, stacked: bool) -> Size {
        let text = self.0[usize::from(stacked)].min_bounds();
        Size::new(text.width.ceil(), text.height).expand([PADDING * 2.0; 2])
    }

    pub(in crate::visuals) fn draw(
        &self,
        renderer: &mut Renderer,
        theme: &Theme,
        origin: Point,
        stacked: bool,
        opacity: f32,
    ) {
        let palette = theme.extended_palette();
        let pane = Rectangle::new(
            Point::new(origin.x.round(), origin.y.round()),
            self.size(stacked),
        );
        let fill = palette.background.strong.color;
        fill_rect(renderer, pane, with_alpha(fill, PANE_ALPHA * opacity));
        renderer.fill_paragraph(
            self.0[usize::from(stacked)].raw(),
            Point::new(pane.x + PADDING, pane.y + PADDING),
            palette.background.base.text.scale_alpha(opacity),
            pane,
        );
    }

    // A crosshair through `cursor` with `lines` beside it, inside `preferred` when they fit.
    pub(in crate::visuals) fn draw_inspection(
        &mut self,
        renderer: &mut Renderer,
        theme: &Theme,
        lines: Option<Lines>,
        bounds: Rectangle,
        preferred: Rectangle,
        cursor: Point,
    ) {
        renderer.with_layer(bounds, |renderer| {
            let color = theme.extended_palette().background.base.text;
            // wlroots truncates the pointer position, but quad snapping would round it.
            let (x, y) = (cursor.x.floor(), cursor.y.floor());
            for rect in [
                Rectangle::new(Point::new(x, bounds.y), Size::new(1.0, bounds.height)),
                Rectangle::new(Point::new(bounds.x, y), Size::new(bounds.width, 1.0)),
            ] {
                fill_rect(renderer, rect, color);
            }
            let Some(lines) = lines else {
                return;
            };
            self.update(&lines);
            let (area, stacked) = [
                (preferred, true),
                (preferred, false),
                (bounds, true),
                (bounds, false),
            ]
            .into_iter()
            .find(|&(area, stacked)| {
                let size = self.size(stacked);
                size.width <= area.width && size.height <= area.height
            })
            .unwrap_or((bounds, true));
            let origin = place_tooltip(area, cursor, self.size(stacked));
            self.draw(renderer, theme, origin, stacked, 1.0);
        });
    }

    #[cfg(test)]
    pub(in crate::visuals) fn content(&self) -> String {
        self.0[0].content().to_owned()
    }
}

// The left button held over a visual, to read out the point under the cursor.
#[derive(Default)]
pub(in crate::visuals) struct Inspect(bool);

impl Inspect {
    // Whether the event changes what is drawn.
    pub(in crate::visuals) fn update(
        &mut self,
        event: &Event,
        cursor: mouse::Cursor,
        bounds: Rectangle,
    ) -> bool {
        let held = self.0;
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if cursor.is_over(bounds) =>
            {
                self.0 = true;
            }
            Event::Mouse(
                mouse::Event::ButtonReleased(mouse::Button::Left) | mouse::Event::CursorLeft,
            ) => self.0 = false,
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {}
            _ => return false,
        }
        held || self.0
    }

    pub(in crate::visuals) fn position(
        &self,
        cursor: mouse::Cursor,
        bounds: Rectangle,
    ) -> Option<Point> {
        cursor.position_over(bounds).filter(|_| self.0)
    }

    pub(in crate::visuals) fn interaction(
        &self,
        cursor: mouse::Cursor,
        bounds: Rectangle,
    ) -> mouse::Interaction {
        match (cursor.is_over(bounds), self.0) {
            (false, _) => mouse::Interaction::default(),
            (true, true) => mouse::Interaction::Hidden,
            (true, false) => mouse::Interaction::Crosshair,
        }
    }
}

pub(in crate::visuals) fn lines(frequency: f32, value: String) -> Option<Lines> {
    let note = NoteInfo::from_frequency(frequency)?.fmt_note_cents();
    Some([note, fmt_freq(frequency, " "), value])
}

fn place_tooltip(area: Rectangle, cursor: Point, size: Size) -> Point {
    let place = |cursor: f32, size: f32, start: f32, extent: f32| {
        let end = start + extent;
        let (after, before) = (cursor + TOOLTIP_OFFSET, cursor - TOOLTIP_OFFSET - size);
        if after + size <= end {
            after.max(start)
        } else if before >= start {
            before.min(end - size)
        } else if end - cursor > cursor - start {
            (end - size).max(start)
        } else {
            start
        }
    };
    Point::new(
        place(cursor.x, size.width, area.x, area.width),
        place(cursor.y, size.height, area.y, area.height),
    )
}
