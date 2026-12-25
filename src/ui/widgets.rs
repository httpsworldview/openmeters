// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

pub(super) mod frame_clock;
pub(super) mod palette_editor;
pub(super) mod pane_grid;
pub(super) mod scroll_glow;

use crate::ui::theme;
use crate::visuals::render::common::fill_bordered_rect;
use iced::{
    Color, Element,
    Length::{Fill, Shrink},
    Padding, Rectangle, Renderer, Theme,
    advanced::Widget,
    alignment::{Horizontal, Vertical},
    mouse, padding,
    widget::{
        Button, Container, PickList, Row, Space, Text, TextInput, button, column, container,
        mouse_area, pick_list, responsive, row, slider, stack, text,
        text::{Fragment, IntoFragment, Wrapping},
        text_input, toggler,
    },
};
use std::{borrow::Cow, collections::BTreeSet, fmt};

#[derive(Debug, Clone, Copy)]
pub(super) enum DragEvent {
    Press,
    Move(iced::Point),
    Release,
}

impl DragEvent {
    pub(super) fn from_event(event: &iced::Event) -> Option<Self> {
        use iced::{Event, touch};
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerPressed { .. }) => Some(Self::Press),
            Event::Mouse(mouse::Event::CursorMoved { position })
            | Event::Touch(touch::Event::FingerMoved { position, .. }) => {
                Some(Self::Move(*position))
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. }) => {
                Some(Self::Release)
            }
            _ => None,
        }
    }
}

const LABEL_WIDTH: f32 = 132.0;
const MIN_CONTROL_WIDTH: f32 = 160.0;
const MIN_LABEL_SHARE: f32 = 0.35;
const VALUE_WIDTH: f32 = 64.0;
const CONTROL_HEIGHT: f32 = 26.0;
const CONTROL_PADDING: [u16; 2] = [5, 8];
const HEADER_PADDING: [u16; 2] = [4, 6];
const MARK_SIZE: f32 = 7.0;
const LANTERN_GAP: f32 = 6.0;

#[derive(Clone, Copy)]
pub(super) struct SliderRange {
    pub(super) min: f32,
    pub(super) max: f32,
    pub(super) step: f32,
}

impl SliderRange {
    pub(super) const fn new(min: f32, max: f32, step: f32) -> Self {
        Self { min, max, step }
    }
}

pub(super) fn fill<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Container<'a, M> {
    container(content).width(Fill).height(Fill)
}

pub(super) fn page<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Container<'a, M> {
    fill(content).padding(16).style(theme::page)
}

pub(super) fn clipped_text<'a, M: 'a>(
    content: impl IntoFragment<'a>,
    size: f32,
) -> Container<'a, M> {
    container(text(content).size(size).wrapping(Wrapping::None)).clip(true)
}

fn field_label<'a>(label: &Fragment<'a>, width: f32) -> Text<'a> {
    text(label.clone())
        .size(theme::BODY_TEXT_SIZE)
        .width(width)
        .wrapping(Wrapping::WordOrGlyph)
}

fn labeled<'a, M: 'a>(
    label: impl Fn(f32) -> Element<'a, M> + 'a,
    control: impl Into<Element<'a, M>>,
) -> Row<'a, M> {
    let label = responsive(move |size| {
        let room = size.width - theme::CONTROL_GAP;
        let width = (room - MIN_CONTROL_WIDTH).max(room * MIN_LABEL_SHARE);
        container(label(width.min(LABEL_WIDTH)))
            .padding(padding::right(theme::CONTROL_GAP))
            .clip(true)
            .into()
    });
    let control = container(control)
        .width(Fill)
        .height(CONTROL_HEIGHT)
        .align_y(Vertical::Center);
    row![label.width(Shrink).height(Shrink), control]
        .align_y(Vertical::Center)
        .width(Fill)
}

pub(super) fn field<'a, M: 'a>(
    label: impl IntoFragment<'a>,
    control: impl Into<Element<'a, M>>,
) -> Row<'a, M> {
    let label = label.into_fragment();
    labeled(move |width| field_label(&label, width).into(), control)
}

pub(super) fn with_value<'a, M: 'a>(
    control: impl Into<Element<'a, M>>,
    value: impl IntoFragment<'a>,
) -> Row<'a, M> {
    let value = clipped_text(value, theme::SMALL_TEXT_SIZE)
        .width(VALUE_WIDTH)
        .align_x(Horizontal::Right);
    row![control.into(), value]
        .spacing(theme::CONTROL_GAP)
        .align_y(Vertical::Center)
}

pub(super) fn slide<'a, M: Clone + 'a>(
    label: impl IntoFragment<'a>,
    value: f32,
    formatted: impl IntoFragment<'a>,
    range: SliderRange,
    on_change: impl Fn(f32) -> M + 'a,
) -> Row<'a, M> {
    let slider = slider::Slider::new(range.min..=range.max, value, on_change)
        .step(range.step)
        .style(theme::slider_style);
    field(label, with_value(slider, formatted))
}

fn legend<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Container<'a, M> {
    container(content).padding([0, 6]).style(theme::page)
}

fn heading<'a, M: 'a>(label: impl IntoFragment<'a>) -> Container<'a, M> {
    legend(clipped_text(label, theme::TITLE_TEXT_SIZE))
}

struct Frame<'a, M> {
    content: Element<'a, M>,
    open: bool,
    toggles: bool,
}

impl<M> Widget<M, Theme, Renderer> for Frame<'_, M> {
    crate::macros::delegate_widget!(content, M);

    crate::macros::widget_method!(update M; this; tree, event, layout, cursor, renderer, clipboard, shell, viewport => {
        this.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    });

    crate::macros::widget_method!(draw this; tree, renderer, theme, style, layout, cursor, viewport => {
        let (bounds, header) = (layout.bounds(), layout.child(0).bounds());
        let top = header.center_y().round();
        let height = if this.open { bounds.y + bounds.height - top } else { 1.0 };
        let color = theme::frame_line(theme, this.toggles && cursor.is_over(header));
        let line = Rectangle { y: top, height, ..bounds };
        let border = iced::border::color(color).width(1);
        fill_bordered_rect(renderer, line, Color::TRANSPARENT, border, true);
        this.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
    });
}

fn framed<'a, M: 'a>(
    header: impl Into<Element<'a, M>>,
    body: Option<Element<'a, M>>,
    toggles: bool,
) -> Element<'a, M> {
    let open = body.is_some();
    let body = body.map(|body| {
        container(body)
            .padding(Padding::new(12.0).top(4.0))
            .width(Fill)
    });
    Element::new(Frame {
        content: column![header.into(), body].into(),
        open,
        toggles,
    })
}

pub(super) fn card<'a, M: 'a>(
    label: impl IntoFragment<'a>,
    content: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    let header = container(heading(label))
        .padding(HEADER_PADDING)
        .width(Fill);
    framed(header, Some(content.into()), false)
}

#[derive(Debug, Default)]
pub(super) struct Disclosure(BTreeSet<&'static str>);

impl Disclosure {
    pub(super) fn toggle(&mut self, title: &'static str) {
        if !self.0.remove(title) {
            self.0.insert(title);
        }
    }

    /// Builds `summary` only while collapsed, and `body` only while expanded.
    pub(super) fn card<'a, M, S, B>(
        &self,
        title: &'static str,
        summary: impl FnOnce() -> S,
        on_toggle: impl Fn(&'static str) -> M,
        body: impl FnOnce() -> B,
    ) -> Element<'a, M>
    where
        M: Clone + 'a,
        S: IntoIterator<Item = Element<'a, M>>,
        B: Into<Element<'a, M>>,
    {
        let expanded = self.0.contains(&title);
        let summary = (!expanded).then(|| {
            let chips = Row::with_children(summary())
                .spacing(4)
                .align_y(Vertical::Center);
            legend(chips).padding(padding::left(6.0).right(2.0))
        });
        let header = button(
            row![
                heading(title),
                container(summary).align_right(Fill).clip(true),
                legend(section_mark(expanded)),
            ]
            .align_y(Vertical::Center),
        )
        .padding(HEADER_PADDING)
        .width(Fill)
        .style(button::text)
        .on_press(on_toggle(title));
        framed(header, expanded.then(|| body().into()), true)
    }
}

// Marks are drawn rather than glyphs, so they render the same in any font.
fn section_mark<'a, M: 'a>(expanded: bool) -> Element<'a, M> {
    const STROKE: f32 = 1.0;
    let bar = |width, height| {
        let bar = container(Space::new().width(width).height(height))
            .style(move |theme| theme::section_mark(theme, expanded));
        container(bar).center(MARK_SIZE)
    };
    stack![
        bar(MARK_SIZE, STROKE),
        (!expanded).then(|| bar(STROKE, MARK_SIZE))
    ]
    .into()
}

fn lantern<'a, M: 'a>(lit: bool) -> Container<'a, M> {
    container(Space::new().width(MARK_SIZE).height(MARK_SIZE))
        .style(move |theme| theme::lantern(theme, lit))
}

pub(super) fn chip<'a, M: 'a>(label: impl IntoFragment<'a>) -> Element<'a, M> {
    container(
        text(label)
            .size(theme::SMALL_TEXT_SIZE)
            .wrapping(Wrapping::None),
    )
    .padding([1, 6])
    .style(theme::chip)
    .into()
}

pub(super) fn dropdown<'a, T, M>(
    options: impl Into<Cow<'a, [T]>>,
    selected: Option<T>,
    on_select: impl Fn(T) -> M + 'a,
) -> PickList<'a, T, Cow<'a, [T]>, T, M>
where
    T: Clone + PartialEq + ToString + 'a,
    M: Clone + 'a,
{
    pick_list(options.into(), selected, on_select)
        .text_size(theme::BODY_TEXT_SIZE)
        .padding(CONTROL_PADDING)
        .width(Fill)
        .style(theme::pick_list_style)
        .menu_style(theme::menu_style)
}

pub(super) fn pick<'a, T: crate::util::Choice, M: Clone + 'a>(
    label: impl IntoFragment<'a>,
    selected: T,
    on_select: impl Fn(T) -> M + 'a,
) -> Row<'a, M> {
    pick_from(label, T::ALL, selected, on_select)
}

pub(super) fn pick_from<'a, T, M>(
    label: impl IntoFragment<'a>,
    options: impl Into<Cow<'a, [T]>>,
    selected: T,
    on_select: impl Fn(T) -> M + 'a,
) -> Row<'a, M>
where
    T: Clone + PartialEq + fmt::Display + 'static,
    M: Clone + 'a,
{
    field(label, dropdown(options, Some(selected), on_select))
}

pub(super) fn input<'a, M: Clone + 'a>(placeholder: &str, value: &str) -> TextInput<'a, M> {
    text_input(placeholder, value)
        .size(theme::BODY_TEXT_SIZE)
        .padding(CONTROL_PADDING)
        .style(theme::text_input_style)
}

pub(super) fn toggle<'a, M: Clone + 'a>(
    label: impl IntoFragment<'a>,
    value: bool,
    on_toggle: impl Fn(bool) -> M + 'a,
) -> Row<'a, M> {
    let (label, press) = (label.into_fragment(), on_toggle(!value));
    let label = move |width| {
        mouse_area(field_label(&label, width))
            .on_press(press.clone())
            .interaction(mouse::Interaction::Pointer)
            .into()
    };
    let switch = toggler(value)
        .style(theme::toggler_style)
        .on_toggle(on_toggle);
    labeled(label, switch)
}

pub(super) fn action_button<'a, M: Clone + 'a>(
    label: impl IntoFragment<'a>,
    message: Option<M>,
) -> Button<'a, M> {
    button(clipped_text(label, theme::BODY_TEXT_SIZE))
        .padding(CONTROL_PADDING)
        .style(theme::button_style)
        .on_press_maybe(message)
}

pub(super) fn selectable_button<'a, M: Clone + 'a>(
    label: String,
    selected: bool,
    message: M,
) -> Button<'a, M> {
    let content = row![
        lantern(selected),
        clipped_text(label, theme::BODY_TEXT_SIZE).width(Fill),
    ]
    .spacing(LANTERN_GAP)
    .align_y(Vertical::Center);
    button(content)
        .padding(CONTROL_PADDING)
        .width(Fill)
        .style(move |theme, status| theme::selectable_style(theme, selected, status))
        .on_press(message)
}
