// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::{lossy, pending_write, resolve_links};
use crate::util::{Notifier, set_if_changed, unpoison};
use serde::Serialize;
use serde_json::Value;
use std::{
    fs, io,
    marker::PhantomData,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};
use tracing::{debug, warn};

const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

pub(super) trait Stored: Serialize + Default + lossy::ReadFields {
    const SCOPE: &'static str;

    // Fails unless `raw` is a JSON object; its invalid fields keep their defaults.
    fn from_json_lossy(raw: &[u8]) -> serde_json::Result<Self> {
        let value = Value::Object(serde_json::from_slice(raw)?);
        Ok(lossy::settings(value, Self::SCOPE))
    }
}

fn read_file(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// The file as this app last read or wrote it.
struct Disk {
    bytes: Option<Vec<u8>>,
    generation: u64,
}

// Shared with the saver thread.
struct File {
    path: PathBuf,
    disk: Mutex<Disk>,
    changes: Notifier,
}

type SaveRequest = (Vec<u8>, u64);

/// A JSON file that outside programs may edit too.
pub(super) struct Document<T: Stored> {
    file: Arc<File>,
    writable: bool,
    unreadable: bool,
    saver: Option<(mpsc::Sender<SaveRequest>, JoinHandle<()>)>,
    value: PhantomData<fn() -> T>,
}

impl<T: Stored> Document<T> {
    fn new(path: PathBuf, changes: &Notifier, bytes: Option<Vec<u8>>) -> Self {
        Self {
            file: Arc::new(File {
                path,
                disk: Mutex::new(Disk {
                    bytes,
                    generation: 0,
                }),
                changes: changes.clone(),
            }),
            writable: true,
            unreadable: false,
            saver: None,
            value: PhantomData,
        }
    }

    pub(super) fn create(path: PathBuf, changes: &Notifier, value: &T) -> io::Result<Self> {
        let json = serde_json::to_vec_pretty(value)?;
        pending_write(&path, &json)?.persist_noclobber(&path)?;
        Ok(Self::new(path, changes, Some(json)))
    }

    pub(super) fn open(path: PathBuf, changes: &Notifier) -> (Self, Option<T>) {
        let mut document = Self::new(path, changes, None);
        let value = document.reload();
        (document, value)
    }

    pub(super) fn reload(&mut self) -> Option<T> {
        let path = &self.file.path;
        let mut disk = unpoison(self.file.disk.lock());
        let bytes = read_file(path)
            .inspect_err(|err| {
                if !std::mem::replace(&mut self.unreadable, true) {
                    warn!("[settings] cannot read {path:?}: {err}");
                }
            })
            .ok()?;
        self.unreadable = false;
        if !set_if_changed(&mut disk.bytes, bytes) {
            return None;
        }
        self.writable = true;
        let parsed = T::from_json_lossy(disk.bytes.as_deref()?);
        disk.generation += 1;
        self.writable = parsed.is_ok();
        parsed
            .inspect_err(|err| warn!("[settings] ignoring invalid {path:?}: {err}"))
            .ok()
    }

    pub(super) fn save(&mut self, value: &T, explicit: bool) {
        let Some(request) = self.request(value, explicit) else {
            return;
        };
        if self.saver.is_none() {
            let (sender, requests) = mpsc::channel();
            let file = Arc::clone(&self.file);
            match thread::Builder::new()
                .name("openmeters-saver".into())
                .spawn(move || save_loop(&file, &requests))
            {
                Ok(join) => self.saver = Some((sender, join)),
                Err(err) => warn!("[settings] saving without debounce: {err}"),
            }
        }
        if let Some((sender, _)) = &self.saver {
            drop(sender.send(request));
        } else {
            self.file.commit(request);
        }
    }

    /// Saves now, returning whether the file holds `value`.
    pub(super) fn write(&mut self, value: &T) -> bool {
        self.flush(); // older pending save must not land after this
        self.request(value, true)
            .is_some_and(|request| self.file.commit(request))
    }

    fn request(&mut self, value: &T, explicit: bool) -> Option<SaveRequest> {
        self.writable |= explicit;
        if !self.writable {
            return None;
        }
        let json = serde_json::to_vec_pretty(value)
            .inspect_err(|err| warn!("[settings] serialization failed: {err}"))
            .ok()?;
        Some((json, unpoison(self.file.disk.lock()).generation))
    }

    pub(super) fn path(&self) -> &Path {
        &self.file.path
    }

    pub(super) fn flush(&mut self) {
        let Some((sender, join)) = self.saver.take() else {
            return;
        };
        drop(sender);
        if join.join().is_err() {
            warn!("[settings] saver thread panicked");
        }
    }
}

impl<T: Stored> Drop for Document<T> {
    fn drop(&mut self) {
        self.flush();
    }
}

fn save_loop(file: &File, requests: &mpsc::Receiver<SaveRequest>) {
    while let Ok(mut latest) = requests.recv() {
        while let Ok(next) = requests.recv_timeout(SAVE_DEBOUNCE) {
            latest = next;
        }
        file.commit(latest);
    }
}

impl File {
    /// Returns whether the file holds the request's JSON.
    fn commit(&self, request: SaveRequest) -> bool {
        self.try_commit(request).unwrap_or_else(|err| {
            warn!("[settings] cannot save {:?}: {err}", self.path);
            false
        })
    }

    fn try_commit(&self, (json, generation): SaveRequest) -> io::Result<bool> {
        let path = &self.path;
        {
            let disk = unpoison(self.disk.lock());
            if disk.generation != generation {
                return Ok(false);
            }
            if disk.bytes.as_ref() == Some(&json) && read_file(path)? == disk.bytes {
                return Ok(true);
            }
        }
        let (_, target) = resolve_links(path);
        let write = pending_write(&target, &json)?;
        let mut disk = unpoison(self.disk.lock());
        if disk.generation != generation {
            return Ok(false);
        }
        // outside edits take priority
        let found = read_file(path)?;
        if found.is_some() && found != disk.bytes {
            debug!("[settings] {path:?} changed on disk; reloading instead of saving");
            self.changes.notify();
            return Ok(false);
        }
        write.persist(target)?;
        disk.bytes = Some(json);
        Ok(true)
    }
}
