// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

mod loudness;
mod oscilloscope;
mod spectrogram;
mod spectrum;
mod stereometer;
mod waveform;

use crate::domain::visuals::VisualKind;
use crate::dsp::SampleRate;
use crate::persistence::settings::{SettingsHandle, VisualConfig};
use crate::ui::theme::Palette;
use crate::ui::widgets::palette_editor::{PaletteChange, PaletteEditor, PaletteEvent};
use crate::ui::widgets::{SliderRange, toggle};
use crate::util::audio::{DB_FLOOR, NegativeDb};
use crate::util::set_if_changed as set;
use crate::visuals::options::ScrollSpeed;
use crate::visuals::registry::VisualManagerHandle;
use iced::Element;

const FFT_OPTIONS: [usize; 5] = [1024, 2048, 4096, 8192, 16384];
const QUARTER_TURNS: SliderRange = SliderRange::new(-1.0, 2.0, 1.0);
const DB_FLOOR_RANGE: SliderRange = SliderRange::new(DB_FLOOR, NegativeDb::MAX, 1.0);
const TILT_RANGE: SliderRange = SliderRange::new(-6.0, 6.0, 0.5);
const SCROLL_SPEED_RANGE: SliderRange = SliderRange::new(10.0, 1000.0, 0.5);

fn quarter_turn_label(rotation: i8) -> String {
    format!("{}\u{00b0}", i32::from(rotation) * 90)
}

fn quarter_turn_slider<'a, M: Clone + 'a>(
    rotation: i8,
    on_change: impl Fn(i8) -> M + 'a,
) -> iced::widget::Row<'a, M> {
    slider!(
        "Rotation",
        f32::from(rotation),
        QUARTER_TURNS,
        move |value| on_change(value.round() as i8),
        quarter_turn_label(rotation)
    )
}

fn tilt_slider<'a, M: Clone + 'a>(
    tilt_db: f32,
    on_change: impl Fn(f32) -> M + 'a,
) -> iced::widget::Row<'a, M> {
    let label = if tilt_db == 0.0 {
        "Off".to_string()
    } else {
        format!("{tilt_db:+.1} dB/oct")
    };
    slider!("Spectral tilt", tilt_db, TILT_RANGE, on_change, label)
}

#[derive(Debug, Clone)]
pub(super) enum ScrollEdit {
    Slide(f32),
    Link(bool),
}

impl ScrollEdit {
    fn apply(self, speed: &mut ScrollSpeed) -> Change {
        match self {
            Self::Slide(value) => Change::Config(speed.set(value)),
            Self::Link(linked) => Change::Link(linked.then_some(*speed)),
        }
    }
}

fn scroll_controls<'a>(speed: ScrollSpeed, linked: bool) -> Element<'a, ScrollEdit> {
    form!(
        slider!("Scroll speed", speed.get(), SCROLL_SPEED_RANGE, ScrollEdit::Slide, "{} px/s");
        toggle("Link speeds", linked, ScrollEdit::Link);
    )
    .into()
}

fn fmt_ms(seconds: f32, decimals: usize) -> String {
    format!("{:.decimals$} ms", seconds * 1000.0)
}

#[derive(Clone, Copy)]
struct ViewContext {
    speeds_linked: bool,
    rate: Option<SampleRate>,
}

enum Change {
    Config(bool),
    Link(Option<ScrollSpeed>),
    Palette(PaletteEvent),
}

impl From<bool> for Change {
    fn from(changed: bool) -> Self {
        Self::Config(changed)
    }
}

impl Change {
    fn apply(
        self,
        config: VisualConfig,
        editor: &mut PaletteEditor,
        manager: &VisualManagerHandle,
        settings: &SettingsHandle,
    ) {
        let change = match self {
            Self::Palette(event) => editor.update(event),
            Self::Config(false) => return,
            Self::Config(true) => {
                settings.edit(|s| s.visuals.set_config(config));
                // Saving settings also saves a drag whose release was lost.
                editor.save_changes()
            }
            Self::Link(speed) => {
                if settings.borrow().data.visuals.speeds_linked() == speed.is_some() {
                    return;
                }
                settings.edit(|s| s.visuals.link_speeds(speed));
                editor.save_changes()
            }
        };
        let kind = config.kind();
        let show = |palette| manager.borrow_mut().apply_palette(kind, palette);
        match change {
            None => {}
            Some(PaletteChange::Preview) => show(editor.settings().as_ref()),
            Some(PaletteChange::Save) => {
                let saved = editor.saved();
                show(saved);
                settings.edit_theme(|theme| {
                    match saved {
                        Some(palette) => theme.palettes.insert(kind, palette.clone()),
                        None => theme.palettes.remove(&kind),
                    };
                });
            }
        }
    }
}

macro_rules! settings_modules {
    ($($module:ident => $variant:ident),+ $(,)?) => {
        #[derive(Debug, Clone)]
        pub(in crate::ui) enum SettingsMessage { $($variant($module::Message),)+ }

        pub(in crate::ui) enum ActiveSettings { $($variant($module::Pane),)+ }

        impl ActiveSettings {
            pub(in crate::ui) fn open(kind: VisualKind, settings: &SettingsHandle) -> Self {
                let settings = settings.borrow();
                let mut palette = PaletteEditor::new(Palette::for_kind(kind));
                if let Some(stored) = settings.theme.palettes.get(&kind) {
                    palette.load(stored);
                }
                match settings.data.visuals.config(kind) {
                    $(VisualConfig::$variant(config) => Self::$variant($module::create(config, palette)),)+
                }
            }

            pub(in crate::ui) fn kind(&self) -> VisualKind {
                match self { $(Self::$variant(_) => VisualKind::$variant,)+ }
            }

            pub(in crate::ui) fn config(&self) -> VisualConfig {
                match self { $(Self::$variant(pane) => VisualConfig::$variant(pane.settings),)+ }
            }

            pub(in crate::ui) fn view(
                &self,
                settings: &SettingsHandle,
                rate: Option<SampleRate>,
            ) -> Element<'_, SettingsMessage> {
                let context = ViewContext {
                    speeds_linked: settings.borrow().data.visuals.speeds_linked(),
                    rate,
                };
                match self {
                    $(Self::$variant(pane) => pane.view(context).map(SettingsMessage::$variant),)+
                }
            }

            pub(in crate::ui) fn commit_edits(
                &mut self,
                manager: &VisualManagerHandle,
                settings: &SettingsHandle,
            ) {
                let config = self.config();
                let editor = match self { $(Self::$variant(pane) => &mut pane.palette,)+ };
                Change::Palette(PaletteEvent::Commit).apply(config, editor, manager, settings);
            }

            pub(in crate::ui) fn handle(
                &mut self,
                message: SettingsMessage,
                manager: &VisualManagerHandle,
                settings: &SettingsHandle,
            ) {
                let (change, config, palette) = match (self, message) {
                    $((Self::$variant(pane), SettingsMessage::$variant(message)) => {
                        (pane.handle(message), VisualConfig::$variant(pane.settings), &mut pane.palette)
                    })+
                    _ => return,
                };
                change.apply(config, palette, manager, settings);
            }
        }
    };
}

settings_modules! {
    loudness => Loudness,
    oscilloscope => Oscilloscope,
    spectrogram => Spectrogram,
    spectrum => Spectrum,
    stereometer => Stereometer,
    waveform => Waveform,
}

macro_rules! settings_pane {
    (
        $settings_ty:ty
        $(, extra_from_settings($source:ident) {
            $($field:ident: $ty:ty = $init:expr),* $(,)?
        })?
        $(, init_palette($editor:ident, $palette_source:ident) $init_body:block)?
        $(,)?
    ) => {
        pub(in crate::ui) struct Pane {
            pub(super) settings: $settings_ty,
            pub(super) palette: $crate::ui::widgets::palette_editor::PaletteEditor,
            disclosure: $crate::ui::widgets::Disclosure,
            $($($field: $ty,)*)?
        }

        pub(super) fn create(
            loaded_settings: $settings_ty,
            palette: $crate::ui::widgets::palette_editor::PaletteEditor,
        ) -> Pane {
            $(let $source = &loaded_settings;)?
            $(
                let mut palette = palette;
                let $editor = &mut palette;
                let $palette_source = &loaded_settings;
                $init_body
            )?
            Pane {
                settings: loaded_settings,
                palette,
                disclosure: Default::default(),
                $($($field: $init,)*)?
            }
        }
    };
}

macro_rules! settings_messages {
    ($pane:ident, $settings:ident, $value:ident {
        $($variant:ident($ty:ty) => $handler:expr;)+
    }) => {
        #[derive(Debug, Clone)]
        pub enum Message {
            $($variant($ty),)+
            Palette($crate::ui::widgets::palette_editor::PaletteEvent),
            Toggle(&'static str),
        }

        impl Pane {
            pub(super) fn handle(&mut self, message: Message) -> super::Change {
                let $pane = self;
                let $settings = &mut $pane.settings;
                match message {
                    $(Message::$variant($value) => super::Change::from($handler),)+
                    Message::Palette(event) => super::Change::Palette(event),
                    Message::Toggle(title) => {
                        $pane.disclosure.toggle(title);
                        super::Change::Config(false)
                    }
                }
            }
        }
    };
}

/// Cards are `"Title" => content;`, or collapsible as
/// `"Title" [summary] => content;`. Colors always come last, collapsible.
/// A collapsible card evaluates only the one of its two expressions it shows.
macro_rules! settings_view {
    (
        $pane:ident as $settings:ident $(, $context:ident)? { $($body:tt)* }
        $($label:literal $([$summary:expr])? => $content:expr;)*
    ) => {
        impl Pane {
            pub(super) fn view(&self, _context: super::ViewContext) -> iced::Element<'_, Message> {
                use Message::*;
                $(let $context = _context;)?
                let $pane = self;
                let $settings = &$pane.settings;
                $($body)*
                iced::widget::Column::new()
                    .spacing($crate::ui::theme::SECTION_GAP)
                    $(.push(settings_view!(@card $pane, $label $(, $summary)?, $content)))*
                    .push($pane.disclosure.card(
                        "Colors",
                        || [$pane.palette.preview()],
                        Toggle,
                        || $pane.palette.view().map(Palette),
                    ))
                    .into()
            }
        }
    };
    (@card $pane:ident, $label:literal, $content:expr) => {
        $crate::ui::widgets::card($label, $content)
    };
    (@card $pane:ident, $label:literal, $summary:expr, $content:expr) => {
        $pane.disclosure.card($label, || $summary, Toggle, || $content)
    };
}

use {settings_messages, settings_pane, settings_view};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::widgets::palette_editor::{HsvEdit::Alpha, PaletteEvent::*};
    use waveform::Message::{Looping, Palette};

    #[test]
    fn either_panel_can_link_speeds_without_linking_loops() {
        use ScrollEdit::{Link, Slide};
        use VisualKind::{Spectrogram, Waveform};

        let dir = tempfile::tempdir().unwrap();
        let settings = SettingsHandle::load_from(dir.path());
        let manager = VisualManagerHandle::default();
        let edit = |kind, message| {
            ActiveSettings::open(kind, &settings).handle(message, &manager, &settings);
            let settings = settings.borrow();
            let configs = [Waveform, Spectrogram].map(|kind| settings.data.visuals.config(kind));
            let [VisualConfig::Waveform(w), VisualConfig::Spectrogram(s)] = configs else {
                unreachable!()
            };
            assert!(w.looping && !s.looping);
            [w.scroll_speed.get(), s.scroll_speed.get()]
        };
        let wave = |e| SettingsMessage::Waveform(waveform::Message::Speed(e));
        let spec = |e| SettingsMessage::Spectrogram(spectrogram::Message::Speed(e));
        let looping = SettingsMessage::Waveform(Looping(true));
        assert_eq!(edit(Waveform, looping), [200.0, 187.5]);
        assert_eq!(edit(Spectrogram, spec(Link(true))), [187.5; 2]);
        assert_eq!(edit(Waveform, wave(Slide(600.5))), [600.5; 2]);
        assert_eq!(edit(Spectrogram, spec(Link(false))), [600.5; 2]);
        assert_eq!(edit(Waveform, wave(Slide(180.0))), [180.0, 600.5]);
        assert_eq!(edit(Waveform, wave(Link(true))), [180.0; 2]);
        assert_eq!(edit(Spectrogram, spec(Slide(100.5))), [100.5; 2]);
    }

    #[test]
    fn palette_drags_save_with_settings_and_only_when_changed() {
        let dir = tempfile::tempdir().unwrap();
        let settings = SettingsHandle::load_from(dir.path());
        let manager = VisualManagerHandle::default();
        let mut pane = ActiveSettings::open(VisualKind::Waveform, &settings);
        let mut send =
            |message| pane.handle(SettingsMessage::Waveform(message), &manager, &settings);
        let theme = || {
            let settings = settings.borrow();
            let palette = settings.theme.palettes.get(&VisualKind::Waveform);
            palette.cloned()
        };
        send(Palette(Select(Some(0))));
        for alpha in [0.5, 1.0] {
            send(Palette(Adjust(Alpha(alpha))));
        }
        send(Palette(Commit));
        assert_eq!(settings.borrow().data.theme, None);
        send(Palette(Adjust(Alpha(0.5))));
        send(Palette(EditHex(Some("#123".into()))));
        assert!(theme().is_none());
        send(waveform::Message::Speed(ScrollEdit::Link(false)));
        assert!(theme().is_none());
        send(waveform::Message::Speed(ScrollEdit::Link(true)));
        assert!(theme().unwrap().stops().next().unwrap().a < 1.0);
        send(Palette(Adjust(Alpha(0.25))));
        send(Looping(true));
        assert_eq!(theme().unwrap().stops().next().unwrap().a, 64.0 / 255.0);
    }

    #[test]
    fn toggling_sections_and_typing_hex_neither_apply_nor_save() {
        use spectrum::Message;
        let dir = tempfile::tempdir().unwrap();
        let settings = SettingsHandle::load_from(dir.path());
        let manager = VisualManagerHandle::default();
        let config = || {
            let settings = settings.borrow();
            let kind = VisualKind::Spectrum;
            let palette = settings.theme.palettes.get(&kind).cloned();
            (settings.data.visuals.config(kind), palette)
        };
        let before = config();
        let mut pane = ActiveSettings::open(VisualKind::Spectrum, &settings);
        let toggles = ["Analysis", "Details", "Colors"]
            .into_iter()
            .flat_map(|title| [Message::Toggle(title), Message::Toggle(title)]);
        let draft = [Select(Some(0)), EditHex(Some("#123".into()))].map(Message::Palette);
        for message in toggles.chain(draft) {
            pane.handle(SettingsMessage::Spectrum(message), &manager, &settings);
        }
        assert_eq!(config(), before);
        settings.flush();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
