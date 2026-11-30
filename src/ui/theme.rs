// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use iced::border::Border;
use iced::theme::palette::{self, Extended};
use iced::widget::overlay::menu;
use iced::widget::{button, container, pick_list, slider, text, text_input, toggler};
use iced::{Background, Color, Shadow, Theme};

use crate::util::color::{lerp_color, with_alpha};

pub use crate::visuals::palettes::{BG_BASE, Palette, background};

pub const SMALL_TEXT_SIZE: f32 = 11.0;
pub const BODY_TEXT_SIZE: f32 = 12.0;
pub const TITLE_TEXT_SIZE: f32 = 14.0;
pub const CONTROL_GAP: f32 = 8.0;
pub const SECTION_GAP: f32 = 12.0;

const TEXT_PRIMARY: Color = Color::from_rgba(0.902, 0.910, 0.925, 1.0);
const TEXT_DARK: Color = Color::from_rgba(0.10, 0.10, 0.10, 1.0);

const ACCENT_PRIMARY: Color = Color::from_rgba(0.157, 0.157, 0.157, 1.0);
const ACCENT_SUCCESS: Color = Color::from_rgba(0.478, 0.557, 0.502, 1.0);
const ACCENT_DANGER: Color = Color::from_rgba(0.557, 0.478, 0.478, 1.0);

pub fn window_themes(background: Color) -> [Theme; 3] {
    [BG_BASE, background, with_alpha(background, 1.0)].map(theme)
}

fn theme(background: Color) -> Theme {
    Theme::custom_with_fn("OpenMeters Monochrome", palette(background), |base| {
        let mut extended = Extended::generate(base);
        extended.background.weak = extended.background.neutral;
        extended
    })
}

fn readable_text(background: Color) -> Color {
    if palette::is_dark(background) {
        TEXT_PRIMARY
    } else {
        TEXT_DARK
    }
}

fn palette(background: Color) -> palette::Palette {
    palette::Palette {
        background,
        text: readable_text(background),
        primary: ACCENT_PRIMARY,
        success: ACCENT_SUCCESS,
        warning: ACCENT_SUCCESS,
        danger: ACCENT_DANGER,
    }
}

const STRUCTURE_LINE: f32 = 0.18;
const CONTROL_LINE: f32 = 0.32;
const ACTIVE_LINE: f32 = 0.58;
const CONTROL_TONE: f32 = 0.12;
const DISABLED_TONE: f32 = 0.06;
const HOVER_LIFT: f32 = 0.05;
const PRESS_LIFT: f32 = 0.10;
const WEAK_TEXT_TONE: f32 = 0.8;
const DISABLED_TEXT_TONE: f32 = 0.6;

fn tone(theme: &Theme, mix: f32) -> Color {
    let palette = theme.extended_palette();
    let page = palette.background.weak.color;
    with_alpha(lerp_color(page, palette.background.base.text, mix), 1.0)
}

pub fn border(theme: &Theme, emphasized: bool) -> Border {
    let mix = if emphasized {
        ACTIVE_LINE
    } else {
        CONTROL_LINE
    };
    iced::border::color(tone(theme, mix)).width(1)
}

fn text_color(theme: &Theme) -> Color {
    theme.extended_palette().background.base.text
}

fn weak_text(theme: &Theme) -> Color {
    tone(theme, WEAK_TEXT_TONE)
}

pub fn page(theme: &Theme) -> container::Style {
    container::Style::default()
        .background(theme.extended_palette().background.weak.color)
        .color(text_color(theme))
}

pub fn toast(theme: &Theme) -> container::Style {
    page(theme).border(iced::border::color(tone(theme, STRUCTURE_LINE)).width(1))
}

pub fn divider(theme: &Theme) -> container::Style {
    container::Style::default().background(tone(theme, STRUCTURE_LINE))
}

pub fn chip(theme: &Theme) -> container::Style {
    container::Style::default()
        .background(tone(theme, 0.08))
        .color(weak_text(theme))
}

fn placeholder(theme: &Theme) -> Color {
    tone(theme, DISABLED_TEXT_TONE)
}

// Hover and press lift a control from its own resting tone, so the state it rests in still shows.
fn fill(theme: &Theme, rest: f32, lift: f32) -> Background {
    tone(theme, rest + lift).into()
}

pub fn button_style(theme: &Theme, status: button::Status) -> button::Style {
    selectable_style(theme, true, status)
}

// Unselected rests dimmed like a disabled button.
pub fn selectable_style(theme: &Theme, selected: bool, status: button::Status) -> button::Style {
    use button::Status::{Active, Disabled, Hovered, Pressed};
    let (rest, text) = if selected && status != Disabled {
        (CONTROL_TONE, text_color(theme))
    } else {
        (DISABLED_TONE, tone(theme, DISABLED_TEXT_TONE))
    };
    let lift = match status {
        Active | Disabled => 0.0,
        Hovered => HOVER_LIFT,
        Pressed => PRESS_LIFT,
    };
    button::Style {
        background: Some(fill(theme, rest, lift)),
        text_color: text,
        ..button::Style::default()
    }
}

pub fn lantern(theme: &Theme, lit: bool) -> container::Style {
    let mix = if lit { 1.0 } else { CONTROL_LINE };
    container::Style::default().background(tone(theme, mix))
}

pub fn pick_list_style(theme: &Theme, status: pick_list::Status) -> pick_list::Style {
    use pick_list::Status::{Active, Hovered, Opened};
    let lift = match status {
        Active => 0.0,
        Hovered => HOVER_LIFT,
        Opened { .. } => PRESS_LIFT,
    };
    pick_list::Style {
        text_color: text_color(theme),
        placeholder_color: placeholder(theme),
        handle_color: text_color(theme),
        background: fill(theme, CONTROL_TONE, lift),
        border: Border::default(),
    }
}

pub fn menu_style(theme: &Theme) -> menu::Style {
    menu::Style {
        background: fill(theme, CONTROL_TONE, 0.0),
        border: border(theme, false),
        text_color: text_color(theme),
        selected_text_color: text_color(theme),
        selected_background: fill(theme, CONTROL_TONE, PRESS_LIFT),
        shadow: Shadow::default(),
    }
}

pub fn text_input_style(theme: &Theme, status: text_input::Status) -> text_input::Style {
    use text_input::Status::{Active, Disabled, Focused, Hovered};
    let (rest, lift) = match status {
        Active | Focused { is_hovered: false } => (CONTROL_TONE, 0.0),
        Hovered | Focused { is_hovered: true } => (CONTROL_TONE, HOVER_LIFT),
        Disabled => (DISABLED_TONE, 0.0),
    };
    text_input::Style {
        background: fill(theme, rest, lift),
        border: match status {
            Focused { .. } => border(theme, true),
            _ => Border::default(),
        },
        icon: weak_text(theme),
        placeholder: placeholder(theme),
        value: text_color(theme),
        selection: with_alpha(text_color(theme), 0.25),
    }
}

pub fn toggler_style(theme: &Theme, status: toggler::Status) -> toggler::Style {
    use toggler::Status::{Active, Disabled, Hovered};
    let (on, rest, lift) = match status {
        Active { is_toggled } => (is_toggled, CONTROL_TONE, 0.0),
        Hovered { is_toggled } => (is_toggled, CONTROL_TONE, HOVER_LIFT),
        Disabled { is_toggled } => (is_toggled, DISABLED_TONE, 0.0),
    };
    toggler::Style {
        background: fill(theme, rest, lift),
        foreground: tone(theme, if on { 1.0 } else { ACTIVE_LINE }).into(),
        border_radius: Some(0.0.into()),
        padding_ratio: 0.2,
        ..toggler::default(theme, status)
    }
}

pub fn frame_line(theme: &Theme, engaged: bool) -> Color {
    tone(theme, if engaged { ACTIVE_LINE } else { STRUCTURE_LINE })
}

pub fn section_mark(theme: &Theme, expanded: bool) -> container::Style {
    let color = if expanded {
        text_color(theme)
    } else {
        tone(theme, ACTIVE_LINE)
    };
    container::Style::default().background(color)
}

pub fn weak_text_style(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(weak_text(theme)),
    }
}

pub fn resize_overlay(theme: &Theme) -> container::Style {
    let background = theme.extended_palette().background.base;
    container::Style::default()
        .background(with_alpha(background.color, 0.7))
        .color(background.text)
}

pub fn slider_style(theme: &Theme, status: slider::Status) -> slider::Style {
    let handle = if status == slider::Status::Active {
        tone(theme, ACTIVE_LINE)
    } else {
        text_color(theme)
    };
    let rail = |mix| tone(theme, mix).into();
    slider::Style {
        rail: slider::Rail {
            backgrounds: (rail(CONTROL_LINE), rail(STRUCTURE_LINE)),
            border: Border::default(),
            width: 2.0,
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Rectangle {
                width: 6,
                border_radius: 0.0.into(),
            },
            background: handle.into(),
            border_color: Color::TRANSPARENT,
            border_width: 0.0,
        },
    }
}
