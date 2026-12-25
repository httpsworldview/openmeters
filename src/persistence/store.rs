// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::{
    document::Document,
    schema::UiSettings,
    theme::{ThemeChoice, ThemeFile, ThemeName, ThemeStore},
    watch,
};
use crate::util::Notifier;
use std::{
    cell::{Ref, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
};
use tracing::warn;

fn config_dir() -> PathBuf {
    // XDG: an empty or relative value is invalid and means unset.
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("openmeters")
}

#[derive(Clone)]
pub struct Snapshot {
    pub data: Rc<UiSettings>,
    pub theme: Rc<ThemeFile>,
}

struct SettingsManager {
    current: Snapshot,
    applied: Option<Snapshot>,
    document: Document<UiSettings>,
    theme_document: Option<Document<ThemeFile>>,
    theme_store: ThemeStore,
    file_changes: Notifier,
}

fn edited<T: Clone + PartialEq>(current: &T, edit: impl FnOnce(&mut T)) -> Option<T> {
    let mut next = current.clone();
    edit(&mut next);
    (&next != current).then_some(next)
}

fn open_theme(
    path: Option<PathBuf>,
    changes: &Notifier,
) -> (Option<Document<ThemeFile>>, ThemeFile) {
    let Some(path) = path else {
        return (None, ThemeFile::default());
    };
    let (document, theme) = Document::open(path, changes);
    if theme.is_none() {
        let path = document.path();
        warn!("[settings] showing built-in colors for {path:?}");
    }
    (Some(document), theme.unwrap_or_default())
}

impl SettingsManager {
    fn load_from_dir(dir: &Path) -> Self {
        let theme_store = ThemeStore::new(dir);
        let file_changes = Notifier::default();
        let (document, data) = Document::open(dir.join("settings.json"), &file_changes);
        let data: UiSettings = data.unwrap_or_default();
        let path = data.theme.as_ref().map(|name| theme_store.path(name));
        let (theme_document, theme) = open_theme(path, &file_changes);
        Self {
            current: Snapshot {
                data: Rc::new(data),
                theme: Rc::new(theme),
            },
            applied: None,
            document,
            theme_document,
            theme_store,
            file_changes,
        }
    }

    fn pending(&mut self) -> &mut Snapshot {
        self.applied.get_or_insert_with(|| self.current.clone());
        &mut self.current
    }

    fn edit(&mut self, edit: impl FnOnce(&mut UiSettings)) {
        if let Some(data) = edited(self.current.data.as_ref(), edit) {
            self.document.save(&data, true);
            self.set_data(data);
        }
    }

    fn observe(&mut self, observe: impl Fn(&mut UiSettings)) {
        if let Some(applied) = &mut self.applied {
            observe(Rc::make_mut(&mut applied.data));
        }
        if let Some(data) = edited(self.current.data.as_ref(), observe) {
            self.document.save(&data, false);
            self.current.data = Rc::new(data);
        }
    }

    fn edit_theme(&mut self, edit: impl Fn(&mut ThemeFile)) {
        let Some(theme) = edited(self.current.theme.as_ref(), &edit) else {
            return;
        };
        self.current.theme = Rc::new(theme);
        if let Some(applied) = &mut self.applied {
            edit(Rc::make_mut(&mut applied.theme));
        }
        if let Some(document) = &mut self.theme_document {
            // An edit is not consent to replace a theme file that failed to load.
            document.save(&self.current.theme, false);
            return;
        }
        // Edits to the built-in theme start a new one once it is saved.
        let name = self.theme_store.next_auto_name();
        let theme = Rc::make_mut(&mut self.current.theme);
        theme.name = Some(name.to_string());
        let path = self.theme_store.path(&name);
        let document = match Document::create(path, &self.file_changes, theme) {
            Ok(document) => document,
            Err(err) => {
                warn!("[settings] cannot create theme {name:?}: {err}");
                theme.name = None;
                return;
            }
        };
        if let Some(applied) = &mut self.applied {
            Rc::make_mut(&mut applied.theme).name = theme.name.clone();
        }
        self.theme_document = Some(document);
        self.edit(|data| data.theme = Some(name));
    }

    fn save_theme_as(&mut self, name: ThemeName) {
        let path = self.theme_store.path(&name);
        let mut opened = None;
        let mut theme = (*self.current.theme).clone();
        // The active file may hold outside edits not reloaded yet; they must not become the base.
        let document = match &mut self.theme_document {
            Some(active) if active.path() == path => active,
            _ => {
                let (document, stored) = Document::<ThemeFile>::open(path, &self.file_changes);
                let replaced = stored.unwrap_or_default();
                (theme.name, theme.author) = (replaced.name, replaced.author);
                opened.insert(document)
            }
        };
        theme.name.get_or_insert_with(|| name.to_string());
        // Naming the file is consent to replace contents that failed to load.
        if !document.write(&theme) {
            return;
        }
        if let Some(document) = opened {
            self.theme_document = Some(document);
        }
        self.set_theme(theme);
        self.edit(|data| data.theme = Some(name));
    }

    fn set_theme(&mut self, theme: ThemeFile) {
        if theme != *self.current.theme {
            self.pending().theme = Rc::new(theme);
        }
    }

    fn set_data(&mut self, data: UiSettings) {
        self.pending().data = Rc::new(data);
        let name = self.current.data.theme.as_ref();
        let path = name.map(|name| self.theme_store.path(name));
        if self.theme_document.as_ref().map(Document::path) == path.as_deref() {
            return;
        }
        let (document, theme) = open_theme(path, &self.file_changes);
        self.theme_document = document;
        self.set_theme(theme);
    }

    fn reload(&mut self) {
        if let Some(data) = self.document.reload()
            && data != *self.current.data
        {
            self.set_data(data);
        }
        if let Some(theme) = self.theme_document.as_mut().and_then(Document::reload) {
            self.set_theme(theme);
        }
    }

    fn take_change(&mut self) -> Option<(Snapshot, Snapshot)> {
        Some((self.applied.take()?, self.current.clone()))
    }
}

#[derive(Clone)]
pub struct SettingsHandle(Rc<RefCell<SettingsManager>>);

impl SettingsHandle {
    pub fn load_and_watch() -> Self {
        let dir = config_dir();
        let handle = Self::load_from(&dir);
        let themes = handle.0.borrow().theme_store.dir.clone();
        watch::start([dir, themes], handle.file_changes());
        handle
    }

    pub(crate) fn load_from(dir: &Path) -> Self {
        Self(Rc::new(RefCell::new(SettingsManager::load_from_dir(dir))))
    }

    pub fn borrow(&self) -> Ref<'_, Snapshot> {
        Ref::map(self.0.borrow(), |manager| &manager.current)
    }

    pub fn themes(&self) -> Vec<ThemeChoice> {
        self.0.borrow().theme_store.list()
    }

    pub fn edit(&self, edit: impl FnOnce(&mut UiSettings)) {
        self.0.borrow_mut().edit(edit);
    }

    /// Records what the running app already shows, like a window's size.
    pub fn observe(&self, observe: impl Fn(&mut UiSettings)) {
        self.0.borrow_mut().observe(observe);
    }

    /// Saves an edit the app already shows to the active theme, starting a new theme if it
    /// is built in.
    pub fn edit_theme(&self, edit: impl Fn(&mut ThemeFile)) {
        self.0.borrow_mut().edit_theme(edit);
    }

    /// Saves the active theme's colors as theme `name`, keeping that file's name and author,
    /// and makes it active.
    pub fn save_theme_as(&self, name: ThemeName) {
        self.0.borrow_mut().save_theme_as(name);
    }

    /// Adopts edits made outside since the last reload or save.
    pub fn reload(&self) {
        self.0.borrow_mut().reload();
    }

    /// What the app last applied and what it should show now, after any change.
    pub fn take_change(&self) -> Option<(Snapshot, Snapshot)> {
        self.0.borrow_mut().take_change()
    }

    pub fn file_changes(&self) -> Notifier {
        self.0.borrow().file_changes.clone()
    }

    pub fn flush(&self) {
        let mut manager = self.0.borrow_mut();
        manager.document.flush();
        manager.theme_document.iter_mut().for_each(Document::flush);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistence::{document::Stored, schema::VisualFrameRate};
    use std::fs;

    fn json(path: &Path) -> serde_json::Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn theme_file(path: &Path) -> ThemeFile {
        ThemeFile::from_json_lossy(&fs::read(path).unwrap()).unwrap()
    }

    fn active(manager: &SettingsManager) -> Option<&str> {
        manager.current.data.theme.as_ref().map(ThemeName::as_str)
    }

    fn theme_changed(manager: &mut SettingsManager) -> bool {
        manager.reload();
        let change = manager.take_change();
        change.is_some_and(|(old, new)| old.theme != new.theme)
    }

    #[test]
    fn theme_edits_start_auto_themes_and_outside_edits_win() {
        let dir = tempfile::tempdir().unwrap();
        let themes = dir.path().join("themes");
        let path = themes.join("default-custom-2.json");
        let mut manager = SettingsManager::load_from_dir(dir.path());

        // A theme that cannot be saved does not become active.
        fs::write(&themes, "").unwrap();
        manager.edit_theme(|theme| theme.author = Some("Unsaved".into()));
        assert_eq!(active(&manager), None);
        fs::remove_file(&themes).unwrap();
        fs::create_dir(&themes).unwrap();
        fs::write(themes.join("default-custom.json"), "{}").unwrap();

        // An edit that changes nothing starts no theme.
        manager.edit_theme(|theme| theme.background = None);
        assert_eq!(active(&manager), None);
        manager.edit_theme(|theme| theme.author = Some("OpenMeters".into()));
        assert_eq!(active(&manager), Some("default-custom-2"));
        assert_eq!(theme_file(&path), *manager.current.theme);
        let conflict = Document::create(path.clone(), &manager.file_changes, &ThemeFile::default());
        assert_eq!(
            conflict.err().unwrap().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(theme_file(&path), *manager.current.theme);
        assert!(!theme_changed(&mut manager));

        // An outside edit wins over an app edit saved before the reload.
        let mut outside = json(&path);
        outside["name"] = "External".into();
        fs::write(&path, outside.to_string()).unwrap();
        manager.edit_theme(|theme| theme.author = Some("Edited".into()));
        manager.theme_document.as_mut().unwrap().flush();
        assert_eq!(json(&path), outside);
        // The refused save asks for a reload, even without a file watcher.
        assert!(manager.file_changes.receiver().try_recv().is_ok());
        assert!(theme_changed(&mut manager));
        assert_eq!(manager.current.theme.name.as_deref(), Some("External"));
        assert_eq!(manager.current.theme.author.as_deref(), Some("OpenMeters"));
        assert!(!theme_changed(&mut manager));

        // Edits never replace invalid contents; they stay until fixed or removed.
        fs::write(&path, "{ \"name\": ").unwrap();
        assert!(!theme_changed(&mut manager));
        assert_eq!(manager.current.theme.name.as_deref(), Some("External"));
        manager.edit_theme(|theme| theme.author = Some("Unsaved".into()));
        assert_eq!(fs::read(&path).unwrap(), b"{ \"name\": ");

        fs::remove_file(&path).unwrap();
        assert!(!theme_changed(&mut manager));
        manager.edit_theme(|theme| theme.author = Some("Recreated".into()));
        manager.theme_document.as_mut().unwrap().flush();
        assert_eq!(theme_file(&path), *manager.current.theme);
        assert_eq!(manager.current.theme.name.as_deref(), Some("External"));
    }

    #[test]
    fn broken_themes_show_built_in_colors_and_save_as_keeps_the_target_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let themes = dir.path().join("themes");
        fs::create_dir_all(&themes).unwrap();
        fs::write(themes.join("broken.json"), "{").unwrap();
        fs::create_dir(themes.join("unwritable.json")).unwrap();
        let kept = themes.join("kept.json");
        fs::write(&kept, r#"{"name":"Kept","author":"Someone"}"#).unwrap();
        let mut manager = SettingsManager::load_from_dir(dir.path());

        manager.edit(|s| s.theme = ThemeName::new("broken"));
        assert_eq!(*manager.current.theme, ThemeFile::default());
        manager.edit_theme(|theme| theme.background = Some(iced::Color::WHITE.into()));
        assert_eq!(fs::read(themes.join("broken.json")).unwrap(), b"{");
        manager.save_theme_as(ThemeName::new("unwritable").unwrap());
        assert_eq!(active(&manager), Some("broken"));
        manager.save_theme_as(ThemeName::new(" kept ").unwrap());
        assert_eq!(active(&manager), Some("kept"));
        let saved = theme_file(&kept);
        assert_eq!(saved.name.as_deref(), Some("Kept"));
        assert_eq!(saved.author.as_deref(), Some("Someone"));
        assert_eq!(saved.background, Some(iced::Color::WHITE.into()));
        assert_eq!(saved, *manager.current.theme);

        let document = manager.theme_document.as_mut().unwrap();
        fs::remove_file(&kept).unwrap();
        std::os::unix::fs::symlink("linked/theme.json", &kept).unwrap();
        assert!(document.write(&saved));
        assert!(kept.is_symlink());
        assert_eq!(theme_file(&kept), saved);
        fs::write(&kept, "{}").unwrap();
        assert!(!document.write(&saved));
        assert_eq!(fs::read(&kept).unwrap(), b"{}");
        assert!(manager.file_changes.receiver().try_recv().is_ok());
    }

    #[test]
    fn saving_requires_a_valid_load_or_explicit_change() {
        let window = serde_json::json!({"width":949,"height":514});
        for (original, can_save, decorations) in [
            (None, true, false),
            (Some(br#"{"decorations":true}"#.as_slice()), true, true),
            (Some(b"{ malformed settings"), false, false),
            (Some(b"\xff\xfe"), false, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("settings.json");
            if let Some(original) = original {
                fs::write(&path, original).unwrap();
            }
            let handle = SettingsHandle::load_from(dir.path());
            handle.edit(|s| s.decorations = decorations);
            assert!(handle.take_change().is_none());
            handle.observe(|s| s.main_window.width = 949);
            handle.observe(|s| s.main_window.height = 514);
            handle.flush();
            if can_save {
                assert_eq!(json(&path)["main_window"], window);
            } else {
                assert_eq!(fs::read(&path).unwrap(), original.unwrap());
            }

            handle.edit(|s| s.decorations = !decorations);
            handle.flush();
            assert_eq!(json(&path)["decorations"], !decorations);
            assert_eq!(json(&path)["main_window"], window);

            handle.observe(|s| s.main_window.height = 515);
            handle.flush();
            assert_eq!(json(&path)["main_window"]["height"], 515);
        }
    }

    #[test]
    fn outside_edits_win_over_unsaved_changes_and_pending_saves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut manager = SettingsManager::load_from_dir(dir.path());
        manager.edit(|s| s.decorations = true);
        assert!(manager.take_change().is_some());
        manager.document.flush();
        manager.reload();
        assert!(manager.take_change().is_none());

        let theme = ThemeFile {
            author: Some("Elsewhere".into()),
            ..Default::default()
        };
        fs::create_dir_all(dir.path().join("themes")).unwrap();
        let theme_json = serde_json::to_string(&theme).unwrap();
        fs::write(dir.path().join("themes/elsewhere.json"), theme_json).unwrap();
        let mut outside = json(&path);
        outside["visual_frame_rate"] = "fps30".into();
        outside["theme"] = "elsewhere".into();
        manager.edit(|s| s.bar.enabled = false);
        fs::write(&path, outside.to_string()).unwrap();
        manager.document.flush();
        assert_eq!(json(&path), outside);
        assert!(theme_changed(&mut manager));
        assert_eq!(*manager.current.theme, theme);
        assert_eq!(
            manager.current.data.visual_frame_rate,
            VisualFrameRate::Fps30
        );
        assert!(manager.current.data.bar.enabled);

        outside["visual_frame_rate"] = "fps120".into();
        manager.edit(|s| s.visual_frame_rate = VisualFrameRate::Fps60);
        fs::write(&path, outside.to_string()).unwrap();
        manager.reload();
        manager.document.flush();
        assert_eq!(
            manager.current.data.visual_frame_rate,
            VisualFrameRate::Fps120
        );
        assert_eq!(json(&path), outside);

        // Saves requested before invalid contents arrived must not replace them either.
        manager.observe(|s| s.main_window.height = 300);
        fs::write(&path, "{").unwrap();
        manager.reload();
        manager.document.flush();
        assert_eq!(fs::read(&path).unwrap(), b"{");
        assert_eq!(
            manager.current.data.visual_frame_rate,
            VisualFrameRate::Fps120
        );
        manager.observe(|s| s.main_window.width = 640);
        manager.document.flush();
        assert_eq!(fs::read(&path).unwrap(), b"{");
        manager.edit(|s| s.decorations = false);
        manager.document.flush();
        assert_eq!(json(&path)["main_window"]["width"], 640);

        manager.edit(|s| s.decorations = true);
        fs::remove_file(&path).unwrap();
        manager.document.flush();
        assert_eq!(json(&path)["decorations"], true);
    }
}
