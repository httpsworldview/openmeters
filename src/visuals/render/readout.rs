// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::common::{fill_rect, text};
use crate::util::color::with_alpha;
use iced::advanced::graphics::text::Paragraph;
use iced::advanced::text::{LineHeight, Renderer as _, Text, paragraph::Plain};
use iced::{Font, Pixels, Point, Rectangle, Renderer, Size, Theme, font};

const TEXT_SIZE: f32 = 11.0;
const LINE_HEIGHT: f32 = 14.0;
const PADDING: f32 = 4.0;
const PANE_ALPHA: f32 = 0.9;
const FONT: Font = Font {
    weight: font::Weight::Bold,
    ..Font::MONOSPACE
};

#[derive(Default)]
pub(in crate::visuals) struct Readout([Plain<Paragraph>; 2]);

impl Readout {
    pub(in crate::visuals) fn update(&mut self, [note, frequency, value]: &[String; 3]) {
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

    #[cfg(test)]
    pub(in crate::visuals) fn content(&self) -> String {
        self.0[0].content().to_owned()
    }
}
