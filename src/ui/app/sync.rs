// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::{Message, UiApp};
use crate::persistence::settings::Snapshot;
use crate::ui::settings::ActiveSettings;
use iced::{Task, window};

impl UiApp {
    pub(super) fn apply_settings_changes(&mut self) -> Option<Task<Message>> {
        let mut tasks = Vec::new();
        // Committing a closing panel's palette can start a theme: a change applied in turn.
        while let Some((old, new)) = self.settings_handle.take_change() {
            tasks.push(self.apply_settings(&old, &new));
        }
        (!tasks.is_empty()).then(|| Task::batch(tasks))
    }

    fn apply_settings(&mut self, old: &Snapshot, new: &Snapshot) -> Task<Message> {
        let (was, now) = (&old.data, &new.data);
        if was.capture != now.capture {
            self.config_page
                .dispatch_capture_config(now.capture.clone());
        }
        if was.visual_frame_rate != now.visual_frame_rate {
            self.frames.borrow_mut().set_rate(now.visual_frame_rate);
        }
        if was.theme != now.theme {
            self.config_page.refresh_theme_choices();
        }
        if old.theme.background != new.theme.background {
            self.config_page.show_background();
        }
        let visuals_changed = was.visuals != now.visuals;
        if visuals_changed {
            let mut manager = self.visual_manager.borrow_mut();
            if manager.apply_visual_settings(&now.visuals, Some(&was.visuals)) {
                self.frames.borrow_mut().set_active(manager.has_enabled());
            }
        }
        if old.theme.palettes != new.theme.palettes {
            self.visual_manager
                .borrow_mut()
                .apply_palettes(&new.theme, Some(&old.theme));
        }
        let main = self.sync_main_window(was, now);
        let windows = if visuals_changed || was.decorations != now.decorations {
            self.sync_visual_windows(was, now)
        } else {
            Task::none()
        };
        Task::batch([main, windows, self.sync_settings_panel(old, new)])
    }

    fn sync_settings_panel(&mut self, old: &Snapshot, new: &Snapshot) -> Task<Message> {
        let Some((id, panel)) = &mut self.settings_window else {
            return Task::none();
        };
        let visuals = &new.data.visuals;
        let kind = panel.kind();
        let enabled = visuals.is_enabled(kind);
        // Outside palette changes win over unfinished panel edits
        if old.theme.palettes.get(&kind) == new.theme.palettes.get(&kind) {
            if enabled && panel.config() == visuals.config(kind) {
                return Task::none();
            }
            panel.commit_edits(&self.visual_manager, &self.settings_handle);
        }
        if !enabled {
            let close = window::close(*id);
            self.settings_window = None;
            return close;
        }
        *panel = ActiveSettings::open(kind, &self.settings_handle);
        Task::none()
    }
}
