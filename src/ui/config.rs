// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use crate::domain::routing::{CaptureConfig, CaptureMode, StreamIdentity};
use crate::domain::visuals::VisualKind;
use crate::infra::pipewire::{CaptureControl, CaptureView};
use crate::persistence::settings::{
    BUILTIN_THEME, BarAlignment, BarHeight, SettingsHandle, ThemeChoice, ThemeName,
    VisualFrameRate, clamp_bar_height,
};
use crate::ui::outputs::{BarMonitorOption, BarOutputs};
use crate::ui::theme;
use crate::ui::widgets::palette_editor::{PaletteChange, PaletteEditor, PaletteEvent};
use crate::ui::widgets::scroll_glow::{Axis, ScrollEvent, ScrollGlow};
use crate::ui::widgets::{
    Disclosure, SliderRange, action_button, card, chip, dropdown, field, input, pick,
    selectable_button, toggle,
};
use crate::visuals::registry::VisualManager;
use iced::widget::text::IntoFragment;
use iced::widget::{Grid, Text, column, container, row, text};
use iced::{Color, Element, Length};
use std::sync::Arc;

const GRID_COLUMNS: usize = 2;
const MAX_DEVICE_NAME_LEN: usize = 40;
const REGISTRY_UNAVAILABLE_MESSAGE: &str = "PipeWire unavailable; reconnecting...";

#[derive(Clone, PartialEq, Eq)]
struct DeviceOption {
    label: Arc<str>,
    selection: Option<Arc<str>>,
}

impl std::fmt::Display for DeviceOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.label.chars().nth(MAX_DEVICE_NAME_LEN).is_some() {
            write!(f, "{:.1$}...", self.label, MAX_DEVICE_NAME_LEN - 3)
        } else {
            f.write_str(&self.label)
        }
    }
}

#[derive(Debug, Clone)]
pub enum ConfigMessage {
    ToggleChanged {
        identity: StreamIdentity,
        enabled: bool,
    },
    ToggleSection(&'static str),
    VisualToggled {
        kind: VisualKind,
        enabled: bool,
    },
    CaptureModeChanged(CaptureMode),
    CaptureDeviceChanged(Option<Arc<str>>),
    BgPalette(PaletteEvent),
    VisualFrameRateChanged(VisualFrameRate),
    DecorationsToggled(bool),
    BarModeToggled(bool),
    BarAlignmentChanged(BarAlignment),
    BarHeightChanged(u32),
    BarMonitorChanged(Option<String>),
    ThemeChanged(Option<ThemeName>),
    SaveTheme(ThemeName),
    ThemeNameInput(String),
    Scrolled(ScrollEvent),
}

pub struct ConfigPage {
    capture: CaptureControl,
    // None while PipeWire is unreachable. Refreshed before the page is shown.
    capture_view: Option<Arc<CaptureView>>,
    settings: SettingsHandle,
    disclosure: Disclosure,
    bg_palette: PaletteEditor,
    scroll: ScrollGlow,
    theme_choices: Vec<ThemeChoice>,
    save_theme_name: String,
    pub(super) window_themes: [iced::Theme; 3],
}

fn load_background(settings: &SettingsHandle, palette: &mut PaletteEditor) -> [iced::Theme; 3] {
    let background = settings
        .borrow()
        .theme
        .background
        .map_or(theme::BG_BASE, Color::from);
    palette.set_colors([background]);
    theme::window_themes(background)
}

impl ConfigPage {
    pub fn new(capture: CaptureControl, settings: SettingsHandle) -> Self {
        let theme_choices = settings.themes();
        let mut bg_palette = PaletteEditor::new(theme::background::PALETTE);
        let window_themes = load_background(&settings, &mut bg_palette);
        Self {
            capture,
            capture_view: None,
            settings,
            disclosure: Disclosure::default(),
            bg_palette,
            scroll: ScrollGlow::default(),
            theme_choices,
            save_theme_name: String::new(),
            window_themes,
        }
    }

    /// The page outlives its window, so closing it commits unfinished edits.
    pub(in crate::ui) fn commit_edits(&mut self) {
        self.update(ConfigMessage::BgPalette(PaletteEvent::Commit));
    }

    pub(in crate::ui) fn sample_rate(&self) -> Option<crate::dsp::SampleRate> {
        self.capture.view().sample_rate
    }

    pub(in crate::ui) fn refresh_registry(&mut self) {
        let next = self.capture.is_alive().then(|| self.capture.view());
        if let Some(view) = &next
            && let Some(selected) = &view.selected_device
            && self
                .capture_view
                .as_ref()
                .is_none_or(|old| !Arc::ptr_eq(old, view))
        {
            self.settings
                .observe(|s| s.capture.device = Some(Arc::clone(selected)));
        }
        self.capture_view = next;
    }

    pub(in crate::ui) fn update(&mut self, message: ConfigMessage) {
        use ConfigMessage::*;
        let settings = &self.settings;
        match message {
            ToggleChanged { identity, enabled } => {
                settings.edit(|s| s.capture.set_stream_enabled(identity, enabled))
            }
            ToggleSection(title) => self.disclosure.toggle(title),
            VisualToggled { kind, enabled } => {
                settings.edit(|s| s.visuals.set_enabled(kind, enabled))
            }
            CaptureModeChanged(mode) => settings.edit(|s| s.capture.mode = mode),
            CaptureDeviceChanged(token) => settings.edit(|s| s.capture.device = token),
            BgPalette(event) => {
                let Some(change) = self.bg_palette.update(event) else {
                    return;
                };
                let color = self.bg_palette.colors()[0];
                self.window_themes = theme::window_themes(color);
                if change == PaletteChange::Save {
                    // Stored only while it differs from the default.
                    let background = self.bg_palette.saved().map(|_| color.into());
                    settings.edit_theme(|theme| theme.background = background);
                }
            }
            VisualFrameRateChanged(rate) => settings.edit(|s| s.visual_frame_rate = rate),
            DecorationsToggled(value) => settings.edit(|s| s.decorations = value),
            BarModeToggled(value) => settings.edit(|s| s.bar.enabled = value),
            BarAlignmentChanged(value) => settings.edit(|s| s.bar.alignment = value),
            BarHeightChanged(value) => settings.edit(|s| s.bar.height = clamp_bar_height(value)),
            BarMonitorChanged(value) => settings.edit(|s| s.bar.monitor = value),
            ThemeChanged(name) => settings.edit(|s| s.theme = name),
            SaveTheme(name) => {
                settings.save_theme_as(name);
                self.save_theme_name.clear();
            }
            ThemeNameInput(val) => self.save_theme_name = val,
            Scrolled(event) => self.scroll.update(event),
        }
    }

    pub(in crate::ui) fn view(
        &self,
        manager: &VisualManager,
        bar_outputs: Option<&BarOutputs>,
    ) -> Element<'_, ConfigMessage> {
        let mode = self.settings.borrow().data.capture.mode;
        let content = column![
            self.render_capture_card(mode),
            (mode == CaptureMode::Applications).then(|| self.render_applications_card()),
            self.render_visuals_card(manager),
            self.render_global_card(),
            bar_outputs.map(|outputs| self.render_bar_card(outputs)),
            self.render_appearance_card(),
        ]
        .spacing(theme::SECTION_GAP);
        self.scroll
            .view(Axis::Vertical, content, ConfigMessage::Scrolled)
    }

    fn render_capture_card(&self, mode: CaptureMode) -> Element<'_, ConfigMessage> {
        let content = form!(
            pick("Mode", CaptureMode::ALL, mode, ConfigMessage::CaptureModeChanged);
            (mode == CaptureMode::Device).then(|| self.render_device_section());
        );
        card("Audio Capture", content)
    }

    fn render_applications_card(&self) -> Element<'_, ConfigMessage> {
        let applications = self
            .capture_view
            .as_ref()
            .map_or_default(|view| view.applications.as_slice());
        let settings = self.settings.borrow();
        let capture = &settings.data.capture;
        let (empty_status, empty_message) = if self.capture_view.is_some() {
            (
                "none detected",
                "No audio applications detected. Launch something to see it here.",
            )
        } else {
            ("unavailable", REGISTRY_UNAVAILABLE_MESSAGE)
        };
        let summary = || {
            if applications.is_empty() {
                return [chip(empty_status)];
            }
            let enabled = applications
                .iter()
                .filter(|application| capture.stream_enabled(&application.identity))
                .count();
            [chip(format!("{enabled} of {} enabled", applications.len()))]
        };
        let body = || -> Element<'_, _> {
            if applications.is_empty() {
                return note(empty_message).into();
            }
            toggle_grid(applications.iter().map(|application| {
                let enabled = capture.stream_enabled(&application.identity);
                let paused = if application.active { "" } else { " (paused)" };
                let message = ConfigMessage::ToggleChanged {
                    identity: application.identity.clone(),
                    enabled: !enabled,
                };
                (format!("{}{paused}", application.label), enabled, message)
            }))
            .into()
        };
        self.disclosure
            .card("Applications", summary, ConfigMessage::ToggleSection, body)
    }

    fn render_device_section(&self) -> Element<'_, ConfigMessage> {
        let Some(view) = &self.capture_view else {
            return note(REGISTRY_UNAVAILABLE_MESSAGE).into();
        };
        let default = view.default_sink.as_deref().unwrap_or("(none)");
        let mut choices = vec![DeviceOption {
            label: format!("Default sink - {default}").into(),
            selection: None,
        }];
        choices.extend(view.devices.iter().map(|token| DeviceOption {
            label: Arc::clone(token),
            selection: Some(Arc::clone(token)),
        }));
        let device = &self.settings.borrow().data.capture.device;
        let selected = choices
            .iter()
            .find(|opt| opt.selection == *device)
            .cloned()
            .or_else(|| {
                let token = device.as_ref()?;
                let missing = DeviceOption {
                    label: format!("{token} (unavailable)").into(),
                    selection: Some(Arc::clone(token)),
                };
                choices.push(missing.clone());
                Some(missing)
            });
        let picker = dropdown(choices, selected, |opt| {
            ConfigMessage::CaptureDeviceChanged(opt.selection)
        });
        field("Device", container(picker).clip(true)).into()
    }

    fn render_appearance_card(&self) -> Element<'_, ConfigMessage> {
        let active = self.settings.borrow().data.theme.clone();
        let summary = || {
            let name = active.as_ref().map_or(BUILTIN_THEME, ThemeName::as_str);
            [chip(name.to_owned()), self.bg_palette.preview()]
        };
        let body = || {
            let selected = ThemeChoice(active.clone());
            let picker = dropdown(self.theme_choices.as_slice(), Some(selected), |choice| {
                ConfigMessage::ThemeChanged(choice.0)
            });

            let save = active.clone().map(ConfigMessage::SaveTheme);
            let save_btn = action_button("Save", save);

            let save_as_input = input("New theme name...", &self.save_theme_name)
                .on_input(ConfigMessage::ThemeNameInput);
            let save_as = ThemeName::new(&self.save_theme_name).map(ConfigMessage::SaveTheme);
            let save_as_btn = action_button("Save as", save_as);

            form!(
                row![picker, save_btn].spacing(theme::CONTROL_GAP);
                row![save_as_input, save_as_btn].spacing(theme::CONTROL_GAP);
                self.bg_palette.view().map(ConfigMessage::BgPalette);
            )
        };
        self.disclosure
            .card("Appearance", summary, ConfigMessage::ToggleSection, body)
    }

    fn render_global_card(&self) -> Element<'_, ConfigMessage> {
        use ConfigMessage::{
            DecorationsToggled as Decorations, VisualFrameRateChanged as FrameRate,
        };
        let data = &self.settings.borrow().data;
        let content = form!(
            pick("Frame rate", VisualFrameRate::ALL, data.visual_frame_rate, FrameRate);
            toggle("Window decorations", data.decorations, Decorations);
        );
        card("Global", content)
    }

    pub(in crate::ui) fn show_background(&mut self) {
        self.window_themes = load_background(&self.settings, &mut self.bg_palette);
    }

    pub(in crate::ui) fn refresh_theme_choices(&mut self) {
        self.theme_choices = self.settings.themes();
    }

    fn render_bar_card(&self, outputs: &BarOutputs) -> Element<'_, ConfigMessage> {
        use ConfigMessage::{
            BarAlignmentChanged as Alignment, BarHeightChanged, BarModeToggled, BarMonitorChanged,
        };
        let bar = &self.settings.borrow().data.bar;
        let mut content = form!(toggle("Enabled", bar.enabled, BarModeToggled););
        if bar.enabled {
            let height = bar.height.get();
            let (monitors, selected) = outputs.choices(bar.monitor.as_deref());
            let status = matches!(selected, BarMonitorOption::Disconnected(_)).then(|| {
                outputs.current_name().map_or_else(
                    || "Finding a fallback...".into(),
                    |current| format!("Fallback: {current}"),
                )
            });
            let monitor = pick("Monitor", monitors, selected, |choice| {
                BarMonitorChanged(choice.monitor())
            });
            let alignment = pick("Alignment", BarAlignment::ALL, bar.alignment, Alignment);
            let height_range = SliderRange::new(BarHeight::MIN as f32, BarHeight::MAX as f32, 1.0);
            let height_slider = slider!(
                "Height",
                height as f32,
                height_range,
                |value| BarHeightChanged(value.round() as u32),
                format!("{height} px")
            );
            content = content
                .push(monitor)
                .push(status.map(|status| note(status).width(Length::Fill)))
                .push(alignment)
                .push(height_slider);
        }
        card("Bar Mode", content)
    }

    fn render_visuals_card(&self, manager: &VisualManager) -> Element<'_, ConfigMessage> {
        let summary = || {
            let enabled = manager.slots().filter(|slot| slot.enabled).count();
            let total = manager.slots().count();
            [chip(format!("{enabled} of {total} enabled"))]
        };
        let body = || {
            toggle_grid(manager.slots().map(|slot| {
                let message = ConfigMessage::VisualToggled {
                    kind: slot.kind(),
                    enabled: !slot.enabled,
                };
                (slot.kind().label().to_owned(), slot.enabled, message)
            }))
        };
        self.disclosure
            .card("Visuals", summary, ConfigMessage::ToggleSection, body)
    }

    pub(in crate::ui) fn dispatch_capture_config(&self, config: CaptureConfig) {
        if !self.capture.configure(config) {
            tracing::error!("[ui] PipeWire capture backend is unavailable");
        }
    }
}

fn note<'a>(content: impl IntoFragment<'a>) -> Text<'a> {
    text(content)
        .size(theme::BODY_TEXT_SIZE)
        .style(theme::weak_text_style)
}

fn toggle_grid<'a>(
    items: impl Iterator<Item = (String, bool, ConfigMessage)>,
) -> Grid<'a, ConfigMessage> {
    let buttons =
        items.map(|(name, enabled, message)| selectable_button(name, enabled, message).into());
    Grid::with_children(buttons)
        .columns(GRID_COLUMNS)
        .spacing(theme::CONTROL_GAP)
        .height(Length::Shrink)
}
