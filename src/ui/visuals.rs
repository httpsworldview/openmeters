// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use crate::domain::visuals::VisualKind;
use crate::persistence::settings::{SettingsHandle, VisualSettings, WidthBasis};
use crate::ui::widgets::pane_grid::{Pane, PaneGrid, ResizeWidths};
use crate::util::set_if_changed;
use crate::visuals::registry::{CATALOG, VisualStates};
use iced::widget::{MouseArea, container, mouse_area, text};
use iced::{Element, Length};
use std::cell::Cell;

#[derive(Debug, Clone)]
pub enum VisualsMessage {
    PaneMoved(VisualKind, usize),
    PaneResized(ResizeWidths),
    SettingsRequested(VisualKind),
}

pub(super) fn visual_area(
    states: &VisualStates,
    kind: VisualKind,
) -> MouseArea<'_, VisualsMessage> {
    mouse_area(states.render(kind)).on_right_press(VisualsMessage::SettingsRequested(kind))
}

#[derive(PartialEq)]
struct VisiblePane {
    kind: VisualKind,
    basis: WidthBasis,
    min_width: f32,
}

fn visible_pane(kind: VisualKind, settings: &VisualSettings) -> Option<VisiblePane> {
    use VisualKind::*;
    if !settings.is_enabled(kind) || settings.popped_out(kind) {
        return None;
    }
    let saved = settings.width_basis.get(&kind).copied();
    let pane = |basis, min_width| VisiblePane {
        kind,
        basis: saved.unwrap_or(WidthBasis::must(basis)),
        min_width,
    };
    Some(match kind {
        Spectrogram => pane(320.0, 300.0),
        Spectrum => pane(400.0, 100.0),
        Waveform => pane(220.0, 220.0),
        Oscilloscope | Stereometer => pane(150.0, 100.0),
        Loudness => pane(140.0, 140.0),
    })
}

crate::macros::default_struct! {
    pub struct VisualsPage {
        order: [VisualKind; CATALOG.len()] = CATALOG,
        panes: Vec<VisiblePane>,
        pub(super) hovered: Cell<Option<VisualKind>>,
    }
}

impl VisualsPage {
    pub(super) fn order(&self) -> [VisualKind; CATALOG.len()] {
        self.order
    }

    pub(super) fn sync(&mut self, settings: &VisualSettings) {
        let saved = &settings.order;
        self.order = CATALOG;
        self.order
            .sort_by_key(|kind| saved.iter().position(|k| k == kind).unwrap_or(saved.len()));
        let panes = self
            .order
            .into_iter()
            .filter_map(|kind| visible_pane(kind, settings));
        if set_if_changed(&mut self.panes, panes.collect()) {
            self.hovered.set(None);
        }
    }

    pub fn update(&self, message: VisualsMessage, settings: &SettingsHandle) {
        match message {
            VisualsMessage::PaneResized(widths) => {
                let bases = widths.into_iter().filter_map(|(kind, width)| {
                    let visible = self.panes.iter().any(|pane| pane.kind == kind);
                    visible.then_some((kind, WidthBasis::new(width)?))
                });
                settings.edit(|s| s.visuals.width_basis.extend(bases));
            }
            VisualsMessage::PaneMoved(pane, to) => {
                let mut visible: Vec<_> = self.panes.iter().map(|p| p.kind).collect();
                let Some(from) = visible.iter().position(|&kind| kind == pane) else {
                    return;
                };
                if from == to || to >= visible.len() {
                    return;
                }
                visible.remove(from);
                visible.insert(to, pane);
                let mut order = self.order;
                // Shown visuals trade slots; hidden ones keep theirs.
                let slots = order.iter_mut().filter(|kind| visible.contains(kind));
                for (slot, &kind) in slots.zip(&visible) {
                    *slot = kind;
                }
                settings.edit(|s| order.as_slice().clone_into(&mut s.visuals.order));
            }
            VisualsMessage::SettingsRequested(_) => {}
        }
    }

    pub fn view<'a>(
        &'a self,
        states: &'a VisualStates,
        reorder_enabled: bool,
    ) -> Element<'a, VisualsMessage> {
        if self.panes.is_empty() {
            return container(text("enable some visuals to see them here (Ctrl+Shift+H)"))
                .center(Length::Fill)
                .into();
        }

        Element::new(self.grid(states, reorder_enabled))
    }

    pub(super) fn grid<'a>(
        &'a self,
        states: &'a VisualStates,
        reorder: bool,
    ) -> PaneGrid<'a, VisualsMessage> {
        let panes = self.panes.iter().map(|pane| Pane {
            kind: pane.kind,
            min_width: pane.min_width,
            width_basis: pane.basis.get(),
            body: visual_area(states, pane.kind).into(),
        });
        PaneGrid {
            panes: panes.collect(),
            on_drag: reorder.then_some(VisualsMessage::PaneMoved),
            on_resize: VisualsMessage::PaneResized,
            hovered: &self.hovered,
        }
    }
}
