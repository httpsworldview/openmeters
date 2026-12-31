// SPDX-License-Identifier: GPL-3.0-or-later AND MIT
// Copyright (C) 2026 Maika Namuo
// Copyright 2019 Hector Ramon, Iced contributors
//
// Adapted from iced_widget v0.13.4 pane_grid.
// See docs/licenses/iced_widget_pane_grid.md for the MIT notice.

use iced::advanced::widget::{self, tree::Tree};
use iced::advanced::{Layout, Renderer as _, Shell, Widget, layout, mouse};
use iced::{Element, Event, Length, Point, Rectangle, Size, keyboard};
use std::cell::Cell;

use crate::domain::visuals::VisualKind;
use crate::util::color::with_alpha;
use crate::visuals::render::common::{fill_bordered_rect, fill_rect};

const DIVIDER_HIT_WIDTH: f32 = 8.0;
const EPS: f32 = 0.001;

struct ResizeState {
    panes: Vec<VisualKind>,
    divider: usize,
    origin_x: f32,
    start: Vec<f32>,
    min: Vec<f32>,
    current: Vec<f32>,
}

#[derive(Default)]
enum Gesture {
    #[default]
    Idle,
    // A pane picked up at `origin`; `last_x` tells which way it is moving.
    Dragging {
        pane: VisualKind,
        origin: Point,
        last_x: f32,
    },
    Resizing(ResizeState),
}

#[derive(Default)]
struct Interaction {
    gesture: Gesture,
    modifiers: keyboard::Modifiers,
}

pub type ResizeWidths = Vec<(VisualKind, f32)>;

pub struct Pane<'a, Message> {
    pub kind: VisualKind,
    pub min_width: f32,
    pub width_basis: f32,
    pub body: Element<'a, Message>,
}

pub struct PaneGrid<'a, Message> {
    pub panes: Vec<Pane<'a, Message>>,
    // Moves a pane to an index; repeats of one crossing in an event batch are then no-ops.
    pub on_drag: Option<fn(VisualKind, usize) -> Message>,
    pub on_resize: fn(ResizeWidths) -> Message,
    pub hovered: &'a Cell<Option<VisualKind>>,
}

impl<Message> PaneGrid<'_, Message> {
    fn pane_kinds(&self) -> impl Iterator<Item = VisualKind> + '_ {
        self.panes.iter().map(|pane| pane.kind)
    }

    fn pane_at(&self, layout: Layout<'_>, cursor: Point) -> Option<VisualKind> {
        self.pane_kinds()
            .zip(layout.children())
            .find_map(|(pane, child)| child.bounds().contains(cursor).then_some(pane))
    }

    fn divider_at(&self, layout: Layout<'_>, cursor: Point) -> Option<usize> {
        if !layout.bounds().contains(cursor) {
            return None;
        }
        let half = DIVIDER_HIT_WIDTH / 2.0;
        layout
            .children()
            .take(self.panes.len().saturating_sub(1))
            .enumerate()
            .find_map(|(i, child)| {
                let x = child.bounds().x + child.bounds().width;
                ((cursor.x - x).abs() <= half).then_some(i)
            })
    }

    /// The pane a press at `position` drags, unless Ctrl makes it a spectrogram pan.
    fn draggable_at(
        &self,
        layout: Layout<'_>,
        position: Point,
        control: bool,
    ) -> Option<VisualKind> {
        self.on_drag?;
        let pane = self.pane_at(layout, position)?;
        (pane != VisualKind::Spectrogram || !control).then_some(pane)
    }

    fn width_specs(&self) -> impl Iterator<Item = (f32, f32)> + '_ {
        self.panes
            .iter()
            .map(|pane| (pane.min_width, pane.width_basis))
    }
}

impl<Message: 'static> Widget<Message, iced::Theme, iced::Renderer> for PaneGrid<'_, Message> {
    crate::macros::widget_method!(state Interaction);

    fn children(&self) -> Vec<Tree> {
        self.panes
            .iter()
            .map(|pane| Tree::new(&pane.body))
            .collect()
    }

    fn diff(&self, tree: &mut Tree) {
        let interaction = tree.state.downcast_mut::<Interaction>();
        if let Gesture::Resizing(resize) = &interaction.gesture
            && !resize.panes.iter().copied().eq(self.pane_kinds())
        {
            interaction.gesture = Gesture::Idle;
        }
        tree.diff_children_custom(
            &self.panes,
            |tree, pane| tree.diff(&pane.body),
            |pane| Tree::new(&pane.body),
        );
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.resolve(Length::Fill, Length::Fill, Size::ZERO);
        let available = size.width.max(0.0);
        let widths = match &tree.state.downcast_ref::<Interaction>().gesture {
            Gesture::Resizing(r)
                if r.current.len() == self.panes.len()
                    && (r.current.iter().sum::<f32>() - available).abs() < 0.5 =>
            {
                fit_sum(r.current.clone(), available)
            }
            _ => solve_widths(self.width_specs(), available),
        };

        let mut x = 0.0;
        let children = self
            .panes
            .iter_mut()
            .zip(&mut tree.children)
            .zip(widths)
            .map(|((pane, child), width)| {
                let width = width.max(0.0);
                let child_size = Size::new(width, size.height);
                let limits = layout::Limits::new(child_size, child_size);
                let node = pane
                    .body
                    .as_widget_mut()
                    .layout(child, renderer, &limits)
                    .move_to(Point::new(x, 0.0));
                x += width;
                node
            })
            .collect();
        layout::Node::with_children(size, children)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        let panes = self.panes.iter_mut().zip(&mut tree.children);
        for ((pane, child), layout) in panes.zip(layout.children()) {
            pane.body
                .as_widget_mut()
                .operate(child, layout, renderer, operation);
        }
    }

    crate::macros::widget_method!(update Message; this; tree, event, layout, cursor, renderer, clipboard, shell, viewport => {
        let interaction = tree.state.downcast_mut::<Interaction>();
        if let Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) = event {
            interaction.modifiers = *modifiers;
            shell.request_redraw();
        }
        if this.update_interaction(interaction, event, layout, cursor, shell) {
            return;
        }

        let panes = this.panes.iter_mut().zip(&mut tree.children);
        for ((pane, child), layout) in panes.zip(layout.children()) {
            pane.body.as_widget_mut().update(child, event, layout, cursor, renderer, clipboard, shell, viewport);
        }
    });

    crate::macros::widget_method!(mouse_interaction this; tree, layout, cursor, viewport, renderer => {
        let interaction = tree.state.downcast_ref::<Interaction>();
        match interaction.gesture {
            Gesture::Dragging { .. } => return mouse::Interaction::Grabbing,
            Gesture::Resizing(_) => return mouse::Interaction::ResizingHorizontally,
            Gesture::Idle => {}
        }
        let child_interaction = this.panes.iter().zip(&tree.children).zip(layout.children())
            .map(|((pane, child), layout)| {
                pane.body.as_widget().mouse_interaction(child, layout, cursor, viewport, renderer)
            })
            .max()
            .unwrap_or_default();
        if child_interaction == mouse::Interaction::Grabbing {
            return child_interaction;
        }
        let Some(position) = cursor.position() else {
            return child_interaction;
        };
        if this.divider_at(layout, position).is_some() {
            return mouse::Interaction::ResizingHorizontally;
        }
        let control = interaction.modifiers.control();
        if this.draggable_at(layout, position, control).is_some() {
            return mouse::Interaction::Grab;
        }
        child_interaction
    });

    crate::macros::widget_method!(draw this; tree, renderer, theme, defaults, layout, cursor, viewport => {
        let interaction = tree.state.downcast_ref::<Interaction>();
        let accent = || theme.extended_palette().primary.base.color;
        let panes = this.panes.iter().zip(&tree.children);
        for ((pane, child), layout) in panes.zip(layout.children()) {
            renderer.with_layer(layout.bounds(), |renderer| {
                pane.body.as_widget().draw(child, renderer, theme, defaults, layout, cursor, viewport);
            });
            if matches!(interaction.gesture, Gesture::Dragging { pane: dragged, .. } if dragged == pane.kind) {
                let border = iced::border::color(with_alpha(accent(), 0.9)).width(2);
                let fill = with_alpha(accent(), 0.4);
                fill_bordered_rect(renderer, layout.bounds(), fill, border, true);
            }
        }
        if let Gesture::Resizing(r) = &interaction.gesture
            && let Some(child) = layout.children().nth(r.divider)
        {
            let b = layout.bounds();
            let x = child.bounds().x + child.bounds().width - 1.0;
            let divider = Rectangle::new(Point::new(x, b.y), Size::new(2.0, b.height));
            fill_rect(renderer, divider, with_alpha(accent(), 0.75));
        }
    });
}

impl<Message> PaneGrid<'_, Message> {
    fn begin_gesture(&self, layout: Layout<'_>, origin: Point, control: bool) -> Option<Gesture> {
        if let Some(divider) = self.divider_at(layout, origin) {
            let start: Vec<_> = layout
                .children()
                .map(|c| c.bounds().width.max(0.0))
                .collect();
            return Some(Gesture::Resizing(ResizeState {
                panes: self.pane_kinds().collect(),
                divider,
                origin_x: origin.x,
                min: fit_mins(self.width_specs(), start.iter().sum()),
                current: start.clone(),
                start,
            }));
        }
        Some(Gesture::Dragging {
            pane: self.draggable_at(layout, origin, control)?,
            origin,
            last_x: origin.x,
        })
    }

    fn crossed_neighbor(
        &self,
        layout: Layout<'_>,
        pane: VisualKind,
        last_x: f32,
        x: f32,
    ) -> Option<usize> {
        use std::cmp::Ordering;
        let direction = x.partial_cmp(&last_x)?;
        let index = self.pane_kinds().position(|kind| kind == pane)?;
        let neighbor = match direction {
            Ordering::Less => index.checked_sub(1)?,
            Ordering::Greater => index + 1,
            Ordering::Equal => return None,
        };
        let middle = layout.children().nth(neighbor)?.bounds().center_x();
        (x.partial_cmp(&middle) == Some(direction)).then_some(neighbor)
    }

    fn update_interaction(
        &self,
        interaction: &mut Interaction,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        shell: &mut Shell<'_, Message>,
    ) -> bool {
        use mouse::{Button::Left, Event::*};
        if matches!(event, Event::Mouse(CursorLeft)) {
            self.hovered.set(None);
        } else if matches!(interaction.gesture, Gesture::Idle) {
            self.hovered
                .set(cursor.position().and_then(|p| self.pane_at(layout, p)));
        }
        let Event::Mouse(event) = event else {
            return false;
        };
        match (&mut interaction.gesture, event) {
            (Gesture::Idle, ButtonPressed(Left)) => {
                let control = interaction.modifiers.control();
                let Some(gesture) = cursor
                    .position()
                    .and_then(|p| self.begin_gesture(layout, p, control))
                else {
                    return false;
                };
                interaction.gesture = gesture;
                shell.request_redraw();
            }
            (Gesture::Idle, _) => return false,
            (
                Gesture::Dragging {
                    pane,
                    origin,
                    last_x,
                },
                CursorMoved { position },
            ) => {
                if position.distance(*origin) > 5.0
                    && let Some(on_drag) = self.on_drag
                    && let Some(to) = self.crossed_neighbor(layout, *pane, *last_x, position.x)
                {
                    shell.publish(on_drag(*pane, to));
                }
                *last_x = position.x;
            }
            (Gesture::Resizing(r), CursorMoved { position }) => {
                let next = resize_widths(&r.start, &r.min, r.divider, position.x - r.origin_x);
                if !widths_equal(&next, &r.current) {
                    r.current = next;
                    shell.invalidate_layout();
                    shell.request_redraw();
                }
            }
            (gesture, ButtonReleased(Left) | CursorLeft) => {
                if let Gesture::Resizing(r) = std::mem::take(gesture)
                    && !widths_equal(&r.current, &r.start)
                {
                    if matches!(event, ButtonReleased(Left)) {
                        let widths = r.panes.into_iter().zip(r.current).collect();
                        shell.publish((self.on_resize)(widths));
                    }
                    shell.invalidate_layout();
                }
                shell.request_redraw();
            }
            _ => {}
        }
        shell.capture_event();
        true
    }
}

fn solve_widths(specs: impl IntoIterator<Item = (f32, f32)>, available: f32) -> Vec<f32> {
    let available = finite_nonnegative(available);
    let mut free: Vec<_> = specs.into_iter().enumerate().collect();
    let mut min = fit_mins(free.iter().map(|&(_, spec)| spec), available);
    if min.iter().sum::<f32>() >= available - EPS {
        return fit_sum(min, available);
    }

    let mut remaining = available;
    while !free.is_empty() {
        let basis_sum: f64 = free
            .iter()
            .map(|&(i, spec)| width_basis(spec, min[i]))
            .sum();
        let available = f64::from(remaining.max(0.0));
        let mut fixed = false;
        free.retain(|&(i, spec)| {
            let keep = (available * width_basis(spec, min[i]) / basis_sum) as f32 >= min[i] - EPS;
            if !keep {
                remaining -= min[i];
                fixed = true;
            }
            keep
        });
        if !fixed {
            for (i, spec) in free {
                min[i] = (available * width_basis(spec, min[i]) / basis_sum) as f32;
            }
            break;
        }
    }
    fit_sum(min, available)
}

fn fit_mins(specs: impl IntoIterator<Item = (f32, f32)>, available: f32) -> Vec<f32> {
    let mut min: Vec<_> = specs
        .into_iter()
        .map(|(min, _)| finite_nonnegative(min))
        .collect();
    let sum = min.iter().sum::<f32>();
    if sum > available {
        for w in &mut min {
            *w *= available / sum;
        }
    }
    min
}

fn width_basis(spec: (f32, f32), min: f32) -> f64 {
    f64::from(finite_nonnegative(spec.1).max(min).max(1.0))
}

fn finite_nonnegative(value: f32) -> f32 {
    crate::util::finite_positive(value).unwrap_or(0.0)
}

fn fit_sum(mut widths: Vec<f32>, available: f32) -> Vec<f32> {
    let delta = available - widths.iter().sum::<f32>();
    if let Some(last) = widths.last_mut() {
        *last = (*last + delta).max(0.0);
    }
    widths
}

fn widths_equal(a: &[f32], b: &[f32]) -> bool {
    std::iter::zip(a, b).all(|(a, b)| (a - b).abs() <= EPS)
}

fn resize_widths(start: &[f32], min: &[f32], divider: usize, delta: f32) -> Vec<f32> {
    if delta.abs() <= EPS {
        return start.to_vec();
    }
    let mut widths = start.to_vec();
    if delta > 0.0 {
        transfer_width(&mut widths, min, divider, divider + 1..start.len(), delta);
    } else {
        transfer_width(&mut widths, min, divider + 1, (0..=divider).rev(), -delta);
    }
    fit_sum(widths, start.iter().sum())
}

fn transfer_width(
    widths: &mut [f32],
    min: &[f32],
    grow: usize,
    shrink: impl Iterator<Item = usize> + Clone,
    requested: f32,
) {
    let mut amount = requested.min(shrink.clone().map(|i| (widths[i] - min[i]).max(0.0)).sum());
    widths[grow] += amount;
    for i in shrink {
        let taken = (widths[i] - min[i]).max(0.0).min(amount);
        widths[i] -= taken;
        amount -= taken;
        if amount <= EPS {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::visuals::VisualsPage;
    use crate::visuals::registry::VisualStates;

    #[test]
    fn solve_widths_uses_basis_and_minimums() {
        assert_eq!(
            solve_widths([(0.0, 1.0), (0.0, 3.0)], 800.0),
            [200.0, 600.0]
        );
        assert_eq!(
            solve_widths([(300.0, 1.0), (0.0, 100.0)], 400.0),
            [300.0, 100.0]
        );
    }

    #[test]
    fn default_window_has_room_for_loudness_labels() {
        let states = VisualStates::default();
        let mut page = VisualsPage::default();
        page.sync(&Default::default());
        let grid = page.grid(&states, false);
        let width = crate::persistence::settings::MainWindowSettings::default().width;
        let widths = solve_widths(grid.width_specs(), width as f32);
        let loudness = grid
            .pane_kinds()
            .position(|k| k == VisualKind::Loudness)
            .unwrap();
        assert!(
            widths[loudness] >= crate::visuals::loudness::render::MIN_LABELED_WIDTH,
            "room for meters and their value label"
        );
    }

    #[test]
    fn hover_and_resize_follow_the_current_pane_layout() {
        let states = VisualStates::default();
        let mut page = VisualsPage::default();
        page.sync(&Default::default());
        let grid = || {
            let mut grid = page.grid(&states, false);
            grid.panes.truncate(3);
            grid
        };
        let mut tree = Tree::new(Element::new(grid()));
        let original = grid();
        let layout = |width| {
            let pane = |x| layout::Node::new(Size::new(width, 200.0)).move_to(Point::new(x, 0.0));
            layout::Node::with_children(
                Size::new(3.0 * width, 200.0),
                vec![pane(0.0), pane(width), pane(2.0 * width)],
            )
        };
        let mut hover = |width, cursor, event: &Event| {
            original.diff(&mut tree);
            let mut messages = Vec::new();
            original.update_interaction(
                tree.state.downcast_mut(),
                event,
                Layout::new(&layout(width)),
                cursor,
                &mut Shell::new(&mut messages),
            );
            assert!(messages.is_empty());
            page.hovered.get()
        };
        let cursor = mouse::Cursor::Available(Point::new(350.0, 100.0));
        let enter = Event::Mouse(mouse::Event::CursorEntered);
        let redraw = Event::Window(iced::window::Event::RedrawRequested(
            std::time::Instant::now(),
        ));
        assert_eq!(hover(300.0, cursor, &enter), Some(original.panes[1].kind));
        page.hovered.set(None);
        assert_eq!(hover(300.0, cursor, &redraw), Some(original.panes[1].kind));
        assert_eq!(hover(400.0, cursor, &redraw), Some(original.panes[0].kind));
        assert_eq!(hover(400.0, mouse::Cursor::Unavailable, &redraw), None);

        let mut resize_survives = |next| {
            let origin = Point::new(300.0, 100.0);
            tree.state.downcast_mut::<Interaction>().gesture = original
                .begin_gesture(Layout::new(&layout(300.0)), origin, false)
                .unwrap();
            tree.diff(Element::new(next));
            let interaction = tree.state.downcast_ref::<Interaction>();
            matches!(interaction.gesture, Gesture::Resizing(_))
        };
        assert!(resize_survives(grid()));
        let mut reordered = grid();
        reordered.panes.swap(1, 2);
        assert!(!resize_survives(reordered));
        let mut fewer = grid();
        fewer.panes.pop();
        assert!(!resize_survives(fewer));
    }

    #[test]
    fn resize_widths_takes_from_nearest_pane_first() {
        assert_eq!(
            resize_widths(&[200.0, 300.0, 500.0], &[100.0, 250.0, 100.0], 0, 200.0),
            [400.0, 250.0, 350.0],
        );
    }
}
