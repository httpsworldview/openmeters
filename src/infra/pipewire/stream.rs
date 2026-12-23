// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::DynError;
use super::transport::{CaptureWriter, StreamStatus, pcm_chunk};
use crate::dsp::{AudioFormat, ChannelLayout, ChannelPosition, SampleRate};
use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use spa::buffer::ChunkFlags;
use spa::buffer::meta::{MetaHeader, MetaHeaderFlags};
use spa::pod::Pod;
use std::cell::{Cell, RefCell};
use std::io::Cursor;
use std::rc::Rc;
use tracing::{error, info};

const DESCRIPTION: &str = "OpenMeters Audio Tap";
// Requested latency at SampleRate::DEFAULT.
const LATENCY_FRAMES: u32 = 256;
const EMPTY: i32 = spa::sys::SPA_CHUNK_FLAG_EMPTY as i32;
const NATIVE_F32: spa::param::audio::AudioFormat =
    spa::param::audio::AudioFormat(spa::sys::SPA_AUDIO_FORMAT_F32);

pub(super) fn tap_name() -> String {
    format!("openmeters.tap.{}", std::process::id())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StreamConfig {
    pub layout: ChannelLayout,
    pub target: Option<u64>,
    pub passive: bool,
}

pub(super) struct TapStream {
    core: pw::core::CoreRc,
    writer: Rc<RefCell<CaptureWriter>>,
    dirty: Rc<Cell<bool>>,
    active: Option<Session>,
}

impl TapStream {
    pub(super) fn new(
        core: pw::core::CoreRc,
        writer: Rc<RefCell<CaptureWriter>>,
        dirty: Rc<Cell<bool>>,
    ) -> Self {
        Self {
            core,
            writer,
            dirty,
            active: None,
        }
    }

    pub(super) fn configure(&mut self, config: StreamConfig) -> Result<(), DynError> {
        self.active = None;
        let mut writer = self.writer.borrow_mut();
        writer.clear_format();
        writer.publish_layout(config.layout);
        writer.set_status(StreamStatus::Starting);
        drop(writer);
        self.active = Some(Session::new(self, config)?);
        self.writer.borrow().mark_reconnect();
        Ok(())
    }

    pub(super) fn node_id(&self) -> Option<u32> {
        let id = self.active.as_ref()?.stream.node_id();
        (id != pw::constants::ID_ANY).then_some(id)
    }

    pub(super) fn config(&self) -> Option<&StreamConfig> {
        Some(&self.active.as_ref()?.config)
    }

    pub(super) fn status(&self) -> Option<StreamStatus> {
        self.active.as_ref().map(|_| self.writer.borrow().status())
    }

    pub(super) fn sample_rate(&self) -> Option<SampleRate> {
        self.writer.borrow().format.map(AudioFormat::sample_rate)
    }

    pub(super) fn clear_failed(&mut self) {
        self.active = None;
        self.writer.borrow_mut().disconnect();
    }
}

struct Session {
    _listener: pw::stream::StreamListener<Rc<RefCell<CaptureWriter>>>,
    stream: pw::stream::StreamRc,
    config: StreamConfig,
}

impl Session {
    fn new(tap: &TapStream, config: StreamConfig) -> Result<Self, DynError> {
        let boolean = |value| if value { "true" } else { "false" };
        let mut props = properties! {
            *pw::keys::MEDIA_CLASS => "Stream/Input/Audio",
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Production",
            *pw::keys::NODE_NAME => tap_name(),
            *pw::keys::NODE_DESCRIPTION => DESCRIPTION,
            *pw::keys::NODE_VIRTUAL => "true",
            *pw::keys::NODE_LATENCY => format!("{LATENCY_FRAMES}/{}", SampleRate::DEFAULT.get()),
            *pw::keys::NODE_ALWAYS_PROCESS => boolean(!config.passive && config.target.is_none()),
            *pw::keys::NODE_PASSIVE => if config.passive { "in" } else { "false" },
            *pw::keys::NODE_AUTOCONNECT => boolean(config.target.is_some()),
            *pw::keys::APP_NAME => "OpenMeters",
        };
        if let Some(target) = config.target {
            props.insert(*pw::keys::TARGET_OBJECT, target.to_string());
            props.insert(*pw::keys::NODE_DONT_RECONNECT, "true");
            props.insert("node.dont-fallback", "true");
            props.insert("node.dont-move", "true");
            props.insert(*pw::keys::STREAM_CAPTURE_SINK, boolean(config.passive));
        }

        let stream = pw::stream::StreamRc::new(tap.core.clone(), DESCRIPTION, props)?;
        let state_dirty = Rc::clone(&tap.dirty);
        let format_dirty = Rc::clone(&tap.dirty);
        let listener = stream
            .add_local_listener_with_user_data(Rc::clone(&tap.writer))
            .state_changed(move |_, writer, old, new| {
                let status = match &new {
                    pw::stream::StreamState::Streaming => StreamStatus::Streaming,
                    pw::stream::StreamState::Paused => StreamStatus::Paused,
                    pw::stream::StreamState::Error(_) => StreamStatus::Failed,
                    pw::stream::StreamState::Unconnected => StreamStatus::Stopped,
                    pw::stream::StreamState::Connecting => StreamStatus::Starting,
                };
                writer.borrow_mut().set_status(status);
                state_dirty.set(true);
                if let pw::stream::StreamState::Error(message) = &new {
                    error!("[capture] stream error after {old:?}: {message}");
                } else {
                    info!("[capture] stream state {old:?} -> {new:?}");
                }
            })
            .param_changed(move |_, writer, id, param| {
                if id != spa::param::ParamType::Format.as_raw() {
                    return;
                }
                format_dirty.set(true);
                handle_format_change(&mut writer.borrow_mut(), param);
            })
            .process(|stream, writer| process(stream, &mut writer.borrow_mut()))
            .register()?;

        let format = format_pod(config.layout.positions())?;
        let mut params = [Pod::from_bytes(&format).ok_or("invalid format pod")?];
        let flags = pw::stream::StreamFlags::MAP_BUFFERS;
        stream.connect(spa::utils::Direction::Input, None, flags, &mut params)?;
        stream.set_active(true)?;
        Ok(Self {
            _listener: listener,
            stream,
            config,
        })
    }
}

fn handle_format_change(writer: &mut CaptureWriter, param: Option<&Pod>) {
    let Some(param) = param else {
        writer.clear_format();
        return;
    };
    let mut info = spa::param::audio::AudioInfoRaw::new();
    let format = info.parse(param).ok().and_then(|_| {
        if info.format() != NATIVE_F32 {
            return None;
        }
        let rate = SampleRate::new(info.rate())?;
        let negotiated = info.position();
        let positions = std::array::from_fn(|i| ChannelPosition::from_spa_id(negotiated[i]));
        AudioFormat::new(info.channels() as usize, rate, positions)
    });
    let Some(format) = format else {
        writer.clear_format();
        writer.set_status(StreamStatus::Failed);
        error!("[capture] rejected negotiated format: {info:?}");
        return;
    };
    let format = writer.set_format(format);
    info!(
        "[capture] F32NE {} Hz, {} channel(s), generation {}",
        format.sample_rate().get(),
        format.channels(),
        format.generation
    );
}

fn process(stream: &pw::stream::Stream, writer: &mut CaptureWriter) {
    let Some(mut buffer) = stream.dequeue_buffer() else {
        return;
    };
    let header = buffer
        .find_meta::<MetaHeader>()
        .map_or_else(MetaHeaderFlags::empty, MetaHeader::flags);
    let Some(format) = writer.format else {
        return;
    };
    let data = buffer.datas_mut().first_mut();
    let Some(data) = data.filter(|data| !data.as_raw().chunk.is_null()) else {
        return writer.push_fault(0);
    };
    let frame_bytes = format.channels() * size_of::<f32>();
    let chunk = data.chunk();
    let max = data.as_raw().maxsize as usize;
    let pcm = pcm_chunk(max, chunk.offset(), chunk.size(), frame_bytes);
    let kind = if chunk.stride() != 0 && chunk.stride() != frame_bytes as i32 {
        BufferKind::Fault
    } else {
        classify(chunk.flags(), header)
    };
    match (kind, pcm) {
        (BufferKind::Fault, chunk) => writer.push_fault(chunk.map_or(0, |chunk| chunk.frames)),
        (_, None) => {}
        (BufferKind::Silence, Some(chunk)) => writer.push_silence(chunk.frames),
        (BufferKind::Pcm, Some(chunk)) => match data.data() {
            Some(bytes) => writer.push_pcm(bytes, &chunk),
            None => writer.push_fault(chunk.frames),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BufferKind {
    Pcm,
    Silence,
    Fault,
}

fn classify(chunk: ChunkFlags, header: MetaHeaderFlags) -> BufferKind {
    if chunk.contains(ChunkFlags::CORRUPTED)
        || header.intersects(MetaHeaderFlags::CORRUPTED | MetaHeaderFlags::DISCONT)
    {
        BufferKind::Fault
    } else if chunk.bits() & EMPTY != 0 || header.contains(MetaHeaderFlags::GAP) {
        BufferKind::Silence
    } else {
        BufferKind::Pcm
    }
}

fn format_pod(layout: &[ChannelPosition]) -> Result<Vec<u8>, DynError> {
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(NATIVE_F32);
    info.set_channels(layout.len() as u32);
    info.set_position(std::array::from_fn(|index| {
        layout.get(index).map_or(0, |channel| channel.spa_id())
    }));
    let object = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    Ok(spa::pod::serialize::PodSerializer::serialize(
        Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )?
    .0
    .into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_metadata_distinguishes_pcm_silence_and_faults() {
        use BufferKind::*;
        use MetaHeaderFlags as Header;
        let empty = ChunkFlags::empty();
        for (chunk, header, expected) in [
            (empty, Header::empty(), Pcm),
            (empty, Header::GAP, Silence),
            (
                ChunkFlags::from_bits_retain(EMPTY),
                Header::empty(),
                Silence,
            ),
            (empty, Header::DISCONT, Fault),
            (ChunkFlags::CORRUPTED, Header::GAP, Fault),
        ] {
            assert_eq!(classify(chunk, header), expected);
        }
    }
}
