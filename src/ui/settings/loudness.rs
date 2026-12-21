// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::{settings_messages, settings_view};
use crate::persistence::settings::LoudnessSettings;
use crate::ui::widgets::pick;
use crate::visuals::options::MeterMode;

pub(super) type Pane = super::Pane<LoudnessSettings>;

settings_messages! {
    pane, settings, value;
    set {
        LeftMode(MeterMode) => left_mode,
        RightMode(MeterMode) => right_mode,
    }
}

settings_view! {
    pane as settings {}
    "Meters" => form!(
        pick("Left meter mode", settings.left_mode, LeftMode);
        pick("Right meter mode", settings.right_mode, RightMode);
    );
}
