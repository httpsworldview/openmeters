// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use crate::util::Notifier;
use rustix::fs::inotify::{self, CreateFlags, WatchFlags as W};
use rustix::io::Errno;
use std::ffi::OsString;
use std::iter;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fs, io, thread};
use tracing::{debug, warn};

// so that several steps can finish before a reload
const SETTLE: Duration = Duration::from_millis(100);

pub(super) fn start(dirs: [PathBuf; 2], changes: Notifier) {
    if let Err(err) = thread::Builder::new()
        .name("openmeters-settings-watch".into())
        .spawn(move || {
            let Err(err) = watch_loop(&dirs, &changes);
            warn!("[settings] live reload unavailable: {err}");
        })
    {
        warn!("[settings] failed to start watcher: {err}");
    }
}

fn watch_loop(dirs: &[PathBuf], changes: &Notifier) -> io::Result<!> {
    // Reads shouldn't wake the watcher
    let mask = W::CLOSE_WRITE | W::MOVE | W::MOVE_SELF | W::CREATE | W::DELETE | W::ONLYDIR;
    let mut buf = [MaybeUninit::uninit(); 4096];
    let mut warned = false;
    loop {
        let inotify = inotify::init(CreateFlags::CLOEXEC)?;
        let mut watched = Vec::new();
        let mut watch_dir = |dir: &Path, mut entry: Option<OsString>| {
            for path in dir.ancestors() {
                match inotify::add_watch(&inotify, path, mask) {
                    Ok(wd) => {
                        watched.push((wd, entry));
                        return Ok(());
                    }
                    Err(Errno::NOENT) => entry = path.file_name().map(Into::into),
                    Err(err) => return Err(err),
                }
            }
            Err(Errno::NOENT)
        };
        for dir in dirs {
            if let Err(err) = watch_dir(dir, None)
                && !std::mem::replace(&mut warned, true)
            {
                warn!("[settings] cannot watch {dir:?}: {err}");
            }
            for link in link_entries(dir) {
                if let Some(parent) = link.parent()
                    && let Err(err) = watch_dir(parent, link.file_name().map(Into::into))
                {
                    debug!("[settings] cannot watch {link:?}: {err}");
                }
            }
        }
        changes.notify();
        let mut events = inotify::Reader::new(&inotify, &mut buf);
        loop {
            match events.next() {
                Ok(event) if concerns(&watched, &event) => break,
                Ok(_) | Err(Errno::INTR) => {}
                Err(err) => return Err(err.into()),
            }
        }
        thread::sleep(SETTLE);
    }
}

fn concerns(watched: &[(i32, Option<OsString>)], event: &inotify::Event<'_>) -> bool {
    event.file_name().is_none_or(|name| {
        watched.iter().any(|(wd, entry)| {
            *wd == event.wd()
                && entry
                    .as_deref()
                    .is_none_or(|entry| entry.as_bytes() == name.to_bytes())
        })
    })
}

fn link_entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    iter::once(dir.to_owned())
        .chain(entries.map(|entry| entry.path()))
        .flat_map(|path| {
            let (links, target) = super::resolve_links(&path);
            let linked = !links.is_empty();
            links.into_iter().chain(linked.then_some(target))
        })
}
