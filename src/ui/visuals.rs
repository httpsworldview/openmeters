// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use crate::domain::visuals::VisualKind;
use crate::persistence::settings::{SettingsHandle, WidthBasis};
use crate::ui::widgets::pane_grid::{Pane, PaneGrid, ResizeWidths};
use crate::visuals::registry::{VisualContent, VisualManagerHandle, VisualSlot};
use iced::widget::{MouseArea, container, mouse_area, text};
use iced::{Element, Length};
use std::cell::Cell;

#[derive(Debug, Clone)]
pub enum VisualsMessage {
    PaneMoved(VisualKind, usize),
    PaneResized(ResizeWidths),
    SettingsRequested(VisualKind),
}

pub(in crate::ui) fn visual_area(content: &VisualContent) -> MouseArea<'_, VisualsMessage> {
    mouse_area(content.render()).on_right_press(VisualsMessage::SettingsRequested(content.kind()))
}

pub(in crate::ui) fn visual_grid<'a>(
    slots: impl IntoIterator<Item = &'a VisualSlot>,
    hovered: &'a Cell<Option<VisualKind>>,
    reorder: bool,
) -> PaneGrid<'a, VisualsMessage> {
    let panes = slots.into_iter().map(|slot| Pane {
        kind: slot.kind(),
        min_width: slot.min_width,
        width_basis: slot.width_basis.get(),
        body: visual_area(&slot.content).into(),
    });
    PaneGrid {
        panes: panes.collect(),
        on_drag: reorder.then_some(VisualsMessage::PaneMoved),
        on_resize: VisualsMessage::PaneResized,
        hovered,
    }
}

#[derive(Default)]
pub struct VisualsPage {
    panes: Vec<VisualSlot>,
    pub(super) hovered: Cell<Option<VisualKind>>,
}

impl VisualsPage {
    pub fn update(
        &self,
        message: VisualsMessage,
        manager: &VisualManagerHandle,
        settings: &SettingsHandle,
    ) {
        match message {
            VisualsMessage::PaneResized(widths) => {
                let bases = widths.into_iter().filter_map(|(pane, basis)| {
                    let shown = self.panes.iter().any(|visual| visual.kind() == pane);
                    shown.then_some((pane, WidthBasis::new(basis)?))
                });
                settings.edit(|s| s.visuals.width_basis.extend(bases));
            }
            VisualsMessage::PaneMoved(pane, to) => {
                let mut shown: Vec<_> = self.panes.iter().map(VisualSlot::kind).collect();
                let Some(from) = shown.iter().position(|&kind| kind == pane) else {
                    return;
                };
                if from == to || to >= shown.len() {
                    return;
                }
                let moved = shown.remove(from);
                shown.insert(to, moved);
                let mut order = manager.borrow().order();
                // Shown visuals trade slots; hidden ones keep theirs.
                let slots = order.iter_mut().filter(|kind| shown.contains(kind));
                for (slot, &kind) in slots.zip(&shown) {
                    *slot = kind;
                }
                settings.edit(|s| s.visuals.order = order);
            }
            VisualsMessage::SettingsRequested(_) => {}
        }
    }

    pub fn view(&self, reorder_enabled: bool) -> Element<'_, VisualsMessage> {
        if self.panes.is_empty() {
            return container(text("enable some visuals to see them here (Ctrl+Shift+H)"))
                .center(Length::Fill)
                .into();
        }

        Element::new(visual_grid(&self.panes, &self.hovered, reorder_enabled))
    }

    pub(in crate::ui) fn show_slots<'a>(
        &mut self,
        slots: impl Iterator<Item = &'a VisualSlot> + Clone,
        exclude: impl Fn(VisualKind) -> bool,
    ) {
        let shown = slots.filter(|slot| slot.enabled && !exclude(slot.kind()));
        let geometry = |slot: &VisualSlot| (slot.kind(), slot.width_basis);
        let previous = self.panes.iter().map(geometry);
        if self.hovered.get().is_some() && !previous.eq(shown.clone().map(geometry)) {
            self.hovered.set(None);
        }
        self.panes.clear();
        self.panes.extend(shown.cloned());
    }
}
