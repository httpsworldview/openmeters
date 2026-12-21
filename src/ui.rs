// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

macro_rules! form {
    ($($control:expr;)*) => {
        iced::widget::column![$($control),*].spacing($crate::ui::theme::CONTROL_GAP)
    };
}

macro_rules! slider {
    (integer $label:expr, $value:expr, $range:expr, $on_change:expr) => {{
        let value = $value;
        slider!(integer $label, value, $range, $on_change, value.to_string())
    }};
    (integer $label:expr, $value:expr, $range:expr, $on_change:expr, $display:expr) => {
        $crate::ui::widgets::slide($label, $value as f32, $display, $range, move |next| {
            $on_change(next.round() as _)
        })
    };
    ($label:expr, $value:expr, $range:expr, $on_change:expr, $fmt:literal) => {{
        let (label, value) = ($label, $value);
        $crate::ui::widgets::slide(label, value, format!($fmt, value), $range, $on_change)
    }};
    ($label:expr, $value:expr, $range:expr, $on_change:expr, $display:expr) => {
        $crate::ui::widgets::slide($label, $value, $display, $range, $on_change)
    };
}

fn timer<T: Send + 'static>(
    name: &'static str,
    run: impl FnOnce(async_channel::Sender<T>) + Send + 'static,
) -> async_channel::Receiver<T> {
    let (sender, receiver) = async_channel::bounded(1);
    if let Err(err) = std::thread::Builder::new()
        .name(format!("openmeters-ui-{name}"))
        .spawn(move || run(sender))
    {
        tracing::error!("[ui] failed to start {name} timer: {err}");
    }
    receiver
}

pub mod app;
pub mod config;
mod outputs;
pub mod settings;
pub mod theme;
pub mod visuals;
mod widgets;

pub(crate) use app::{UiConfig, run};
