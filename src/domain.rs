// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

pub mod routing {
    use serde::{Deserialize, Serialize};
    use std::{collections::BTreeSet, sync::Arc};

    /// Shared stream key for persisted capture policy.
    #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
    #[serde(transparent)]
    pub struct StreamIdentity(pub(crate) Arc<str>);

    crate::macros::choice_enum!(#[derive(Default)] pub enum CaptureMode { #[default] Applications => "Applications", Device => "Devices" });

    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct CaptureConfig {
        pub mode: CaptureMode,
        pub device: Option<Arc<str>>,
        pub disabled_streams: BTreeSet<StreamIdentity>,
    }

    impl CaptureConfig {
        pub fn stream_enabled(&self, identity: &StreamIdentity) -> bool {
            !self.disabled_streams.contains(identity)
        }

        pub fn set_stream_enabled(&mut self, identity: StreamIdentity, enabled: bool) {
            if enabled {
                self.disabled_streams.remove(&identity);
            } else {
                self.disabled_streams.insert(identity);
            }
        }
    }
}

pub mod visuals {
    crate::macros::choice_enum!(
        #[derive(PartialOrd, Ord)]
        pub enum VisualKind {
            Loudness => "Loudness",
            Oscilloscope => "Oscilloscope",
            Waveform => "Waveform",
            Spectrogram => "Spectrogram",
            Spectrum => "Spectrum analyzer",
            Stereometer => "Stereometer",
        }
    );
}
