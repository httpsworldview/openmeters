// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use bytemuck::{Pod, Zeroable};
use iced::Rectangle;
use iced::advanced::graphics::Viewport;
use iced_wgpu::primitive::{self, Primitive};
use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::sync::{Arc, Mutex, Weak};
use wgpu::util::DeviceExt as _;

use crate::visuals::render::common::{
    LoopCursor, QuarterTurn, RenderPipelineSpec, begin_pass, create_buffer, create_render_pipeline,
};

use super::processor::{
    ColumnKind, SpectrogramColumn, SpectrogramPoint, col_byte_stride, pack_classic_db,
};
use crate::util::audio::{DB_FLOOR, FrequencyScale};

pub const SPECTROGRAM_PALETTE_SIZE: usize = crate::visuals::palettes::spectrogram::SIZE;

const ACCUM_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;
const PAGE_COLUMNS: usize = 64;
const PAGE_SNAP: u32 = 8;
// Columns kept right of the view in the accumulation ring, so that a scroll of up to this many
// columns clears only texels no splat reaches.
const RING_MARGIN_COLUMNS: f32 = 16.0;
const SPLAT_STRIDE: usize = 64;
// Instanced column runs pad at most 1/RUN_PADDING of their points and span at most RUN_QUADS
// quads, past which one draw measured slower than several.
const RUN_PADDING: u64 = 8;
const RUN_QUADS: u64 = 1 << 16;
const NO_SPAN: [f32; 2] = [f32::INFINITY, f32::NEG_INFINITY];
// Set in a draw's instance indices to splat one texture width left, onto the wrapped part
// of the ring.
const WRAP_BIT: u32 = 1 << 31;
// Points per indexed draw: a 2^14 + 1 bin column, so longer 2^k + 1 bin columns split into
// whole draws with no one-point remainder.
const QUAD_BATCH: u32 = (1 << 14) + 1;

// Work not yet on the GPU. Shared with the state and drained by prepare, so a frame that is
// drawn but never prepared loses nothing: its work joins the next one, and copy plans compose.
#[derive(Debug, Default)]
pub struct PendingColumns {
    pub uploads: VecDeque<SpectrogramColumn>,
    // Old GPU slot -> new slot; u32::MAX discards.
    pub copy_plan: Option<Vec<u32>>,
}

#[derive(Debug)]
pub struct SpectrogramParams {
    pub key: u64,
    pub bounds: Rectangle,
    pub ring_capacity: u32,
    pub points_per_column: u32,
    pub col_count: u32,
    pub write_slot: u32,
    pub pending: Arc<Mutex<PendingColumns>>,
    pub slot_counts: Arc<[u32]>,
    pub(super) col_kind: ColumnKind,
    pub freq_min: f32,
    pub freq_max: f32,
    pub bin_hz: f32,
    pub reassigned_power_scale: f32,
    pub freq_scale: FrequencyScale,
    pub palette: [[f32; 4]; SPECTROGRAM_PALETTE_SIZE],
    pub stop_positions: [f32; SPECTROGRAM_PALETTE_SIZE],
    pub stop_spreads: [f32; SPECTROGRAM_PALETTE_SIZE],
    pub floor_db: f32,
    pub tilt_db: f32,
    pub uv_y_range: [f32; 2],
    pub turn: QuarterTurn,
    pub looping: Option<LoopCursor>,
}

impl SpectrogramParams {
    // Ring slots of the newest `count` columns, oldest first.
    pub(super) fn newest_slots(&self, count: usize) -> impl Iterator<Item = usize> + use<> {
        let capacity = self.ring_capacity;
        let first = (self.write_slot + capacity - count as u32) % capacity;
        (0..count as u32).map(move |offset| ((first + offset) % capacity) as usize)
    }
}

impl Primitive for SpectrogramParams {
    type Pipeline = Pipeline;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _: &Rectangle,
        vp: &Viewport,
    ) {
        let scale_factor = vp.scale_factor();
        let layouts = &pipeline.layouts;
        let res = pipeline
            .instances
            .entry(self.key)
            .or_insert_with(|| Resources::new(device, layouts, self));
        if res.ring.layout.kind != self.col_kind {
            *res = Resources::new(device, layouts, self);
        }
        res.history = Arc::downgrade(&self.pending);
        let pending = std::mem::take(&mut *crate::util::unpoison(self.pending.lock()));
        res.resize_ring(device, queue, layouts, self, &pending);
        res.resize_accum(device, &layouts.resolve, self, scale_factor);
        res.upload_pending(queue, self, &pending.uploads);
        let mut uniforms = Uniforms::from_params(self, vp.logical_size().into(), scale_factor);
        uniforms.page_slot_mask = (res.ring.layout.page_columns as u32).next_power_of_two() - 1;
        let (old, hl) = (&res.uniform_cache, uniforms.history_length);
        let columns = pending.uploads.len() as u32;
        let appended = pending.copy_plan.is_none()
            && uniforms.accumulation_key() == old.accumulation_key()
            && uniforms.col_count == (old.col_count + columns).min(hl)
            && uniforms.newest_col == (old.newest_col + columns) % hl;
        res.columns += u64::from(columns);
        res.plan(&mut uniforms, appended);
        if let Some(cursor) = self.looping {
            uniforms.set_loop(self.col_kind, cursor);
        }
        if crate::util::set_if_changed(&mut res.uniform_cache, uniforms) {
            queue.write_buffer(&res.uniform_buf, 0, bytemuck::bytes_of(&uniforms));
        }
    }

    fn render(
        &self,
        pipeline: &Self::Pipeline,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        clip: &Rectangle<u32>,
    ) {
        let Some(r) = pipeline.instances.get(&self.key) else {
            return;
        };
        let (draw, bg) = match &r.ring.storage {
            RingStorage::Reassigned { .. } => {
                let Some(accum) = r.accum.as_ref() else {
                    return;
                };
                let counts = &self.slot_counts;
                let live = r.uniform_cache.live_columns() as usize;
                if counts.iter().take(live).all(|&count| count == 0) {
                    return;
                }
                let state = &mut *crate::util::unpoison(accum.state.lock());
                match std::mem::replace(&mut state.pending, Pending::Idle) {
                    Pending::Idle => {}
                    Pending::Redraw => r.accumulate(pipeline, encoder, accum, None, counts),
                    Pending::Scroll(scroll) => {
                        r.accumulate(pipeline, encoder, accum, Some(&scroll), counts);
                    }
                }
                (state.origin, state.columns) = (r.uniform_cache.ring_origin, r.columns);
                (&pipeline.resolve, &accum.bg)
            }
            RingStorage::Classic { .. } if self.points_per_column < 2 => return,
            RingStorage::Classic { bg, .. } => (&pipeline.classic, bg),
        };
        let mut pass = begin_pass(
            encoder,
            target,
            Some(clip),
            "Spectrogram pass",
            wgpu::LoadOp::Load,
        );
        pass.set_pipeline(draw);
        pass.set_bind_group(0, bg, &[]);
        pass.draw(0..4, 0..1);
    }
}

macro_rules! mirrored_struct {
    ($(#[$attr:meta])* struct $name:ident { $($field:ident: $ty:ty),* $(,)? }) => {
        $(#[$attr])*
        struct $name { $($field: $ty,)* }

        #[cfg(test)]
        impl $name {
            const FIELD_OFFSETS: &[(&str, usize)] =
                &[$((stringify!($field), std::mem::offset_of!($name, $field))),*];
        }
    };
}

mirrored_struct! {
    #[repr(C)]
    #[derive(Clone, Copy, Pod, Zeroable, PartialEq)]
    struct Uniforms {
        freq_axis: [f32; 2],
        freq_scale: u32,
        points_per_col: u32,
        history_length: u32,
        col_count: u32,
        rotation: u32,
        ring_origin: u32,
        bounds: [f32; 4],
        clip_scale: [f32; 2],
        uv_y_range: [f32; 2],
        scale_factor: f32,
        floor_db: f32,
        tilt_db: f32,
        newest_col: u32,
        inv_uv_range: f32,
        bin_hz: f32,
        reassigned_power_scale: f32,
        page_slot_mask: u32,
        scroll_phase: f32,
        ring_width: u32,
        image_start: f32,
        page_shift: u32,
        loop_offsets: [f32; 2],
        loop_columns: [u32; 2],
        stops: [[f32; 4]; 2],
        palette: [[f32; 4]; SPECTROGRAM_PALETTE_SIZE],
    }
}

impl Uniforms {
    // Unrotated frame size.
    fn extents(&self) -> [f32; 2] {
        let size = [self.bounds[2], self.bounds[3]];
        if self.rotation.is_multiple_of(2) {
            size
        } else {
            [size[1], size[0]]
        }
    }

    fn live_columns(&self) -> u32 {
        self.col_count.min(self.history_length)
    }

    fn accumulation_key(&self) -> impl PartialEq {
        (
            self.freq_axis,
            self.freq_scale,
            self.history_length,
            self.extents(),
            self.uv_y_range,
            self.scale_factor,
            self.tilt_db,
        )
    }

    fn set_loop(&mut self, kind: ColumnKind, looping: LoopCursor) {
        match kind {
            ColumnKind::Classic => {
                self.loop_columns = [looping.column() as u32, looping.period as u32];
            }
            ColumnKind::Reassigned => {
                let width = f64::from(self.extents()[0]);
                let sf = f64::from(self.scale_factor);
                let phase = f64::from(self.scroll_phase);
                let cursor = (looping.position * sf + phase).rem_euclid(width);
                let wrapped = cursor - phase < f64::from(self.live_columns()) * sf;
                let right = if wrapped { -cursor } else { -2.0 * width };
                self.loop_offsets = [width - cursor, right].map(|x| (x + 0.5).floor() as f32);
            }
        }
    }

    fn from_params(p: &SpectrogramParams, viewport: [f32; 2], sf: f32) -> Self {
        let freq_lo = p.freq_scale.scale(p.freq_min);
        let freq_hi = p.freq_scale.scale(p.freq_max);
        let hl = p.ring_capacity;
        let [_, pos1, pos2, pos3, _] = p.stop_positions;
        let [spread0, spread1, spread2, spread3, spread4] = p.stop_spreads;
        Self {
            freq_axis: [freq_lo, 1.0 / (freq_hi - freq_lo)],
            freq_scale: p.freq_scale as u32,
            points_per_col: p.points_per_column,
            history_length: hl,
            col_count: p.col_count,
            rotation: u32::from(p.turn.turns()),
            ring_origin: 0,
            bounds: [
                p.bounds.x * sf,
                p.bounds.y * sf,
                p.bounds.width.max(1.0) * sf,
                p.bounds.height.max(1.0) * sf,
            ],
            clip_scale: viewport.map(|extent| 2.0 / (extent * sf).max(1.0)),
            uv_y_range: p.uv_y_range,
            scale_factor: sf,
            floor_db: p.floor_db,
            tilt_db: p.tilt_db,
            newest_col: (p.write_slot + hl - 1) % hl,
            inv_uv_range: 1.0 / (p.uv_y_range[1] - p.uv_y_range[0]).max(1e-12),
            bin_hz: p.bin_hz,
            reassigned_power_scale: p.reassigned_power_scale,
            page_slot_mask: 0,
            scroll_phase: 0.0,
            ring_width: 0,
            image_start: 0.0,
            page_shift: hl.next_power_of_two().trailing_zeros(),
            loop_offsets: [0.0; 2],
            loop_columns: [0; 2],
            stops: [
                [pos1, pos2, pos3, spread0],
                [spread1, spread2, spread3, spread4],
            ],
            palette: p.palette,
        }
    }
}

pub struct Pipeline {
    accum: wgpu::RenderPipeline,
    clear: wgpu::RenderPipeline,
    resolve: wgpu::RenderPipeline,
    classic: wgpu::RenderPipeline,
    quads: wgpu::Buffer,
    layouts: Layouts,
    instances: HashMap<u64, Resources>,
}

impl primitive::Pipeline for Pipeline {
    fn new(device: &wgpu::Device, _: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let shader =
            device.create_shader_module(wgpu::include_wgsl!("../render/shaders/spectrogram.wgsl"));
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty,
            count: None,
        };
        let buffer = |ty| wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let stages = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let storage = buffer(wgpu::BufferBindingType::Storage { read_only: true });
        let accum = wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let uniform_entry = entry(0, stages, buffer(wgpu::BufferBindingType::Uniform));
        let data_layout = |binding, visibility, ty| DataLayout {
            layout: device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Spectrogram BGL"),
                entries: &[uniform_entry, entry(binding, visibility, ty)],
            }),
            binding,
        };
        let layouts = Layouts {
            resolve: data_layout(1, stages, accum),
            classic: data_layout(2, stages, storage),
            points: data_layout(3, wgpu::ShaderStages::VERTEX, storage),
        };

        let additive = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let accum_spec = RenderPipelineSpec {
            label: "Spectrogram accumulation pipeline",
            shader: &shader,
            vertex_entry: "vs_accum",
            topology: wgpu::PrimitiveTopology::TriangleList,
            fragment_entry: "fs_accum",
            buffers: &[],
            bind_group_layouts: &[&layouts.points.layout],
            blend: Some(wgpu::BlendState {
                color: additive,
                alpha: additive,
            }),
            write_mask: wgpu::ColorWrites::RED | wgpu::ColorWrites::GREEN,
        };
        let clear_spec = RenderPipelineSpec {
            label: "Spectrogram accumulation clear",
            vertex_entry: "vs_fill",
            fragment_entry: "fs_clear",
            bind_group_layouts: &[],
            blend: None,
            ..accum_spec
        };
        let indices: Vec<u32> = (0..QUAD_BATCH)
            .flat_map(|quad| [0, 1, 2, 2, 1, 3].map(|corner| quad * 4 + corner))
            .collect();
        let quads = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Spectrogram quad indices"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let pipeline = |label, fragment_entry, data: &DataLayout| {
            create_render_pipeline(
                device,
                format,
                RenderPipelineSpec {
                    label,
                    shader: &shader,
                    vertex_entry: "vs_bounds",
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    fragment_entry,
                    buffers: &[],
                    bind_group_layouts: &[&data.layout],
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                },
            )
        };
        Self {
            resolve: pipeline(
                "Spectrogram resolve pipeline",
                "fs_resolve",
                &layouts.resolve,
            ),
            classic: pipeline(
                "Spectrogram classic pipeline",
                "fs_classic",
                &layouts.classic,
            ),
            clear: create_render_pipeline(device, ACCUM_FORMAT, clear_spec),
            accum: create_render_pipeline(device, ACCUM_FORMAT, accum_spec),
            quads,
            layouts,
            instances: HashMap::new(),
        }
    }

    // The GPU ring is the only copy of uploaded columns, so it lives as long as its history,
    // even while its window does not present; disabling the spectrogram drops it.
    fn trim(&mut self) {
        self.instances
            .retain(|_, instance| instance.history.strong_count() > 0);
    }
}

struct DataLayout {
    layout: wgpu::BindGroupLayout,
    binding: u32,
}

struct Layouts {
    resolve: DataLayout,
    classic: DataLayout,
    points: DataLayout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RingLayout {
    kind: ColumnKind,
    stride: u64,
    slots: u64,
    page_columns: usize,
}

fn point_page_columns(
    maxima: impl IntoIterator<Item = u32>,
    slots: usize,
    points_per_column: u32,
    was_paged: bool,
    binding: u64,
) -> usize {
    let (mut maximum, mut paged) = (0, 0_u64);
    for (index, max) in maxima.into_iter().enumerate() {
        maximum = maximum.max(max);
        paged += u64::from(max) * PAGE_COLUMNS.min(slots - index * PAGE_COLUMNS) as u64;
    }
    let flat = u64::from(maximum) * slots as u64;
    // Avoid extra bindings for dense data and repeated repacking near the threshold.
    let saves_enough = if was_paged {
        paged * 8 < flat * 7
    } else {
        paged * 4 < flat * 3
    };
    // Full columns per storage binding, so any page stays bindable whatever arrives.
    let fit = binding / col_byte_stride(ColumnKind::Reassigned, points_per_column).max(1);
    if !saves_enough && slots as u64 <= fit {
        return slots.max(1);
    }
    let columns = PAGE_COLUMNS.min(slots).max(1);
    if columns as u64 <= fit {
        columns
    } else {
        // page_slot_mask addresses slots within power-of-two pages.
        fit.max(1).isolate_highest_one() as usize
    }
}

fn ring_layout(p: &SpectrogramParams, was_paged: bool, binding: u64) -> RingLayout {
    let maxima = p
        .slot_counts
        .chunks(PAGE_COLUMNS)
        .map(|counts| counts.iter().copied().max().unwrap_or(0));
    RingLayout {
        kind: p.col_kind,
        stride: col_byte_stride(p.col_kind, p.points_per_column),
        slots: u64::from(p.ring_capacity),
        page_columns: point_page_columns(
            maxima,
            p.slot_counts.len(),
            p.points_per_column,
            was_paged,
            binding,
        ),
    }
}

enum RingUpdate<'a> {
    Unchanged,
    ResizePages,
    Replace {
        layout: RingLayout,
        copies: Option<Cow<'a, [u32]>>,
    },
}

impl RingLayout {
    fn plan_update<'a>(
        self,
        p: &SpectrogramParams,
        pending: &'a PendingColumns,
        previous_count: u32,
        binding: u64,
    ) -> RingUpdate<'a> {
        let stride = col_byte_stride(p.col_kind, p.points_per_column);
        let same_shape = (self.kind, self.stride, self.slots)
            == (p.col_kind, stride, u64::from(p.ring_capacity));
        let reset = p.col_count < previous_count;
        if same_shape
            && pending.copy_plan.is_none()
            && (p.col_kind == ColumnKind::Classic
                || (pending.uploads.is_empty() && p.col_count == previous_count))
        {
            return RingUpdate::Unchanged;
        }
        let layout = ring_layout(p, self.page_columns < self.slots as usize, binding);
        let copies = match &pending.copy_plan {
            Some(copies) => Some(Cow::Borrowed(copies.as_slice())),
            None if self.page_columns != layout.page_columns
                && same_shape
                && !reset
                && pending.uploads.len() < p.col_count as usize =>
            {
                Some(Cow::Owned((0..p.ring_capacity).collect()))
            }
            None => None,
        }
        .filter(|copies| copies.iter().any(|&dst| dst < p.ring_capacity));
        if self == layout && copies.is_none() && !reset {
            RingUpdate::ResizePages
        } else {
            RingUpdate::Replace { layout, copies }
        }
    }
}

// Carry page addressing in instance_index without per-page uniform bindings.
fn page_tag(first_slot: u32, stride: u32, shift: u32) -> u32 {
    let tag = (u64::from(stride) << shift) | u64::from(first_slot);
    u32::try_from(tag)
        .ok()
        .filter(|&tag| tag < WRAP_BIT)
        .expect("history budget bounds the page tag")
}

// Indexed draws as (columns, quads): runs of columns drawn at their largest point count, the
// shader culling the zeroed padding past each column's points, split at QUAD_BATCH. Longer
// columns draw alone, so each column's points stay in order.
fn quad_draws(counts: &[u32], limit: u32) -> impl Iterator<Item = (Range<u32>, Range<u32>)> + '_ {
    column_runs(counts, limit).flat_map(|(columns, count)| {
        (0..count)
            .step_by(QUAD_BATCH as usize)
            .map(move |first| (columns.clone(), first..count.min(first + QUAD_BATCH)))
    })
}

// Runs of non-empty columns as (columns, largest count), within RUN_PADDING and RUN_QUADS.
fn column_runs(counts: &[u32], limit: u32) -> impl Iterator<Item = (Range<u32>, u32)> + '_ {
    let mut slot = 0;
    std::iter::from_fn(move || {
        while slot < counts.len() && counts[slot] == 0 {
            slot += 1;
        }
        if slot == counts.len() || limit == 0 {
            return None;
        }
        let first = slot;
        let mut longest = counts[slot].min(limit);
        let mut points = u64::from(longest);
        slot += 1;
        while longest <= QUAD_BATCH && slot < counts.len() {
            let count = counts[slot].min(limit);
            let (wider, total) = (longest.max(count), points + u64::from(count));
            let drawn = u64::from(wider) * (slot - first + 1) as u64;
            let padded = (drawn - total) * RUN_PADDING > total;
            if count == 0 || wider > QUAD_BATCH || padded || drawn > RUN_QUADS {
                break;
            }
            (longest, points) = (wider, total);
            slot += 1;
        }
        Some((first as u32..slot as u32, longest))
    })
}

struct PointPage {
    stride: u32,
    // Per slot bound on the points it holds; past them it holds zeros.
    stored: Vec<u32>,
    buf: wgpu::Buffer,
    bg: wgpu::BindGroup,
}

impl PointPage {
    fn column_bytes(&self) -> u64 {
        col_byte_stride(ColumnKind::Reassigned, self.stride)
    }

    // A page for columns of `counts` points, of `full` possible, holding at most `counts`;
    // None when none has points. Strides within 1/PAGE_SNAP of full snap to it: dense columns
    // vary just below full, so exact strides would keep growing, and each growth reallocates
    // and copies the page.
    fn new(
        device: &wgpu::Device,
        layout: &DataLayout,
        ub: &wgpu::Buffer,
        counts: &[u32],
        full: u32,
    ) -> Option<Self> {
        let max = counts.iter().copied().max().filter(|&n| n > 0)?;
        let stride = if max >= full - full / PAGE_SNAP {
            full.max(max)
        } else {
            max
        };
        let buf = create_buffer(
            device,
            "Spectrogram point page",
            col_byte_stride(ColumnKind::Reassigned, stride) * counts.len() as u64,
            wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
        );
        let bg = make_bind_group(device, layout, ub, buf.as_entire_binding());
        Some(Self {
            stride,
            stored: counts.to_vec(),
            buf,
            bg,
        })
    }

    // Stores a column's points in sweeps of every SPLAT_STRIDE-th one, then zeroes what earlier
    // columns left past them: instanced runs draw that padding and the shader culls it.
    // Neighbouring bins often share a pixel, and blending into one pixel serializes, most on
    // short views.
    fn write(&mut self, queue: &wgpu::Queue, slot: usize, points: &[SpectrogramPoint]) {
        const POINT_BYTES: usize = size_of::<SpectrogramPoint>();
        let count = points.len().min(self.stride as usize);
        let len = count.max(self.stored[slot] as usize) * POINT_BYTES;
        let offset = slot as u64 * self.column_bytes();
        let Some(size) = wgpu::BufferSize::new(len as u64) else {
            return;
        };
        let Some(mut view) = queue.write_buffer_with(&self.buf, offset, size) else {
            return;
        };
        // Reading the view warns and reads mapped memory, so size it from the count instead.
        let (filled, stale) = view.split_at_mut(count * POINT_BYTES);
        // Whole-array stores, as a slice copy per point compiled to a call in some builds.
        let filled: &mut [[u8; POINT_BYTES]] = bytemuck::cast_slice_mut(filled);
        // Index loops: an iterator chain here measured 2-3x slower.
        let mut dst = 0;
        for first in 0..SPLAT_STRIDE {
            let mut index = first;
            while index < points.len() && dst < filled.len() {
                filled[dst] = bytemuck::cast(points[index]);
                dst += 1;
                index += SPLAT_STRIDE;
            }
        }
        stale.fill(0);
        self.stored[slot] = count as u32;
    }
}

enum RingStorage {
    Reassigned {
        pages: Vec<Option<PointPage>>,
    },
    Classic {
        buf: wgpu::Buffer,
        bg: wgpu::BindGroup,
    },
}

struct ColumnRing {
    layout: RingLayout,
    storage: RingStorage,
}

impl ColumnRing {
    fn column(&self, slot: usize) -> Option<(&wgpu::Buffer, u64, u64)> {
        match &self.storage {
            RingStorage::Classic { buf, .. } => {
                Some((buf, slot as u64 * self.layout.stride, self.layout.stride))
            }
            RingStorage::Reassigned { pages } => {
                let page = pages[slot / self.layout.page_columns].as_ref()?;
                let stride = page.column_bytes();
                Some((
                    &page.buf,
                    (slot % self.layout.page_columns) as u64 * stride,
                    stride,
                ))
            }
        }
    }
}

#[derive(Default)]
enum Pending {
    Idle,
    #[default]
    Redraw,
    Scroll(Scroll),
}

// Moves the origin to `origin`, clears the right strip, then splats each piece in its scissor.
struct Scroll {
    origin: u32,
    pieces: Vec<Piece>,
}

struct Piece {
    // Scrolled pixel columns, stored one texture width left when `wrapped`.
    px: Range<u32>,
    wrapped: bool,
    // The right strip is cleared; the rest of the image keeps its scrolled content.
    clear: bool,
    // Slot runs, oldest first.
    runs: Vec<Range<u32>>,
}

#[derive(Default)]
struct Accumulation {
    pending: Pending,
    // Ring origin left by the last accumulation, and the columns uploaded by then.
    origin: u32,
    columns: u64,
}

struct AccumTarget {
    state: Mutex<Accumulation>,
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    bg: wgpu::BindGroup,
}

struct Resources {
    history: Weak<Mutex<PendingColumns>>,
    uniform_buf: wgpu::Buffer,
    uniform_cache: Uniforms,
    ring: ColumnRing,
    accum: Option<AccumTarget>,
    columns: u64,
    classic_upload_scratch: Vec<u16>,
    // Per slot splat x extent in columns, and the farthest right edge among them.
    spans: Vec<[f32; 2]>,
    reach: f32,
}

impl Resources {
    fn new(device: &wgpu::Device, layouts: &Layouts, p: &SpectrogramParams) -> Self {
        let uniform_buf = create_buffer(
            device,
            "Spectrogram UB",
            size_of::<Uniforms>() as u64,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let binding = u64::from(device.limits().max_storage_buffer_binding_size);
        let layout = ring_layout(p, false, binding);
        let ring = create_ring(device, layouts, &uniform_buf, p, layout);

        Self {
            history: Arc::downgrade(&p.pending),
            uniform_buf,
            uniform_cache: Uniforms::zeroed(),
            ring,
            accum: None,
            columns: 0,
            classic_upload_scratch: Vec::new(),
            spans: vec![NO_SPAN; p.ring_capacity as usize],
            reach: f32::NEG_INFINITY,
        }
    }

    fn plan(&mut self, u: &mut Uniforms, appended: bool) {
        let (spans, Some(accum)) = (&self.spans, &mut self.accum) else {
            return;
        };
        let (s, width) = (
            crate::util::unpoison(accum.state.get_mut()),
            accum.tex.width(),
        );
        u.scroll_phase = scroll_pixels(self.columns, u.scale_factor).1 as f32;
        let scrollable = appended && !matches!(s.pending, Pending::Redraw);
        s.pending = match scrollable.then_some(self.columns - s.columns) {
            None => Pending::Redraw,
            Some(0) => Pending::Idle,
            Some(_) => plan_scroll(spans, self.reach, u, s, width, self.columns)
                .map_or(Pending::Redraw, Pending::Scroll),
        };
        if matches!(s.pending, Pending::Redraw) {
            // Uploads only extend the reach; a redraw is the time to tighten it.
            self.reach = spans
                .iter()
                .map(|span| span[1])
                .fold(f32::NEG_INFINITY, f32::max);
        }
        u.ring_origin = match &s.pending {
            Pending::Idle => s.origin,
            Pending::Redraw => 0,
            Pending::Scroll(scroll) => scroll.origin,
        };
        u.ring_width = width;
        u.image_start = image_start(u, self.reach);
    }

    // Splats in age order, so a scroll leaves each pixel the sum a full redraw would.
    fn accumulate(
        &self,
        pipeline: &Pipeline,
        encoder: &mut wgpu::CommandEncoder,
        accum: &AccumTarget,
        scroll: Option<&Scroll>,
        counts: &[u32],
    ) {
        let label = "Spectrogram accumulation pass";
        let Some(scroll) = scroll else {
            let u = &self.uniform_cache;
            let (hl, live) = (u.history_length, u.live_columns());
            let oldest = (u.newest_col + 1 + hl - live) % hl;
            let all = [
                oldest..hl.min(oldest + live),
                0..(oldest + live).saturating_sub(hl),
            ];
            let clear = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
            let mut pass = begin_pass(encoder, &accum.view, None, label, clear);
            return self.draw_slots(pipeline, &mut pass, &all, counts, false);
        };
        let (width, height) = (accum.tex.width(), accum.tex.height());
        let scissor = |pass: &mut wgpu::RenderPass<'_>, piece: &Piece| {
            let x = piece.px.start + scroll.origin - if piece.wrapped { width } else { 0 };
            pass.set_scissor_rect(x, 0, piece.px.len() as u32, height);
        };
        // Clear the strip in its own pass: RADV may reorder it with later blending.
        let mut pass = begin_pass(encoder, &accum.view, None, label, wgpu::LoadOp::Load);
        pass.set_pipeline(&pipeline.clear);
        for piece in scroll.pieces.iter().filter(|piece| piece.clear) {
            scissor(&mut pass, piece);
            pass.draw(0..3, 0..1);
        }
        drop(pass);
        let mut pass = begin_pass(encoder, &accum.view, None, label, wgpu::LoadOp::Load);
        for piece in scroll.pieces.iter().filter(|piece| !piece.runs.is_empty()) {
            scissor(&mut pass, piece);
            self.draw_slots(pipeline, &mut pass, &piece.runs, counts, piece.wrapped);
        }
    }

    fn draw_slots(
        &self,
        pipeline: &Pipeline,
        pass: &mut wgpu::RenderPass<'_>,
        runs: &[Range<u32>],
        counts: &[u32],
        wrapped: bool,
    ) {
        let RingStorage::Reassigned { pages } = &self.ring.storage else {
            return;
        };
        let per_page = self.ring.layout.page_columns as u32;
        let shift = self.uniform_cache.page_shift;
        let wrap = if wrapped { WRAP_BIT } else { 0 };
        pass.set_pipeline(&pipeline.accum);
        pass.set_index_buffer(pipeline.quads.slice(..), wgpu::IndexFormat::Uint32);
        let mut bound = None;
        for run in runs {
            let mut slot = run.start;
            while slot < run.end {
                let (index, offset) = (slot / per_page, slot % per_page);
                let end = run.end.min((index + 1) * per_page);
                let counts = &counts[slot as usize..end as usize];
                slot = end;
                let Some(page) = &pages[index as usize] else {
                    continue;
                };
                if bound.replace(index) != Some(index) {
                    pass.set_bind_group(0, &page.bg, &[]);
                }
                let tag = (page_tag(index * per_page, page.stride, shift) + offset) | wrap;
                for (columns, quads) in quad_draws(counts, page.stride) {
                    // base_vertex selects the column's first point of this draw.
                    let base = (quads.start * 4) as i32;
                    let instances = tag + columns.start..tag + columns.end;
                    pass.draw_indexed(0..quads.len() as u32 * 6, base, instances);
                }
            }
        }
    }

    fn resize_ring(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layouts: &Layouts,
        p: &SpectrogramParams,
        pending: &PendingColumns,
    ) {
        let binding = u64::from(device.limits().max_storage_buffer_binding_size);
        let previous = self.uniform_cache.col_count;
        match self.ring.layout.plan_update(p, pending, previous, binding) {
            RingUpdate::Unchanged => {}
            RingUpdate::ResizePages => {
                self.resize_point_pages(device, queue, &layouts.points, p, pending);
            }
            RingUpdate::Replace { layout, copies } => {
                // Spans may not survive the replace, and scrolls need them to clear evicted
                // splats.
                if let Some(accum) = &mut self.accum {
                    crate::util::unpoison(accum.state.get_mut()).pending = Pending::Redraw;
                }
                let new_ring = create_ring(device, layouts, &self.uniform_buf, p, layout);
                let spans =
                    std::mem::replace(&mut self.spans, vec![NO_SPAN; p.ring_capacity as usize]);
                if let Some(copies) = copies {
                    let mut encoder = device.create_command_encoder(&Default::default());
                    for (src, &dst) in copies
                        .iter()
                        .enumerate()
                        .filter(|(_, dst)| **dst < p.ring_capacity)
                    {
                        self.spans[dst as usize] = spans.get(src).copied().unwrap_or(NO_SPAN);
                        let (
                            Some((src_buf, src_offset, src_stride)),
                            Some((dst_buf, dst_offset, dst_stride)),
                        ) = (self.ring.column(src), new_ring.column(dst as usize))
                        else {
                            continue;
                        };
                        let bytes = match layout.kind {
                            ColumnKind::Reassigned => {
                                col_byte_stride(layout.kind, p.slot_counts[dst as usize])
                            }
                            ColumnKind::Classic => layout.stride,
                        }
                        .min(src_stride)
                        .min(dst_stride);
                        if bytes > 0 {
                            encoder.copy_buffer_to_buffer(
                                src_buf, src_offset, dst_buf, dst_offset, bytes,
                            );
                        }
                    }
                    queue.submit([encoder.finish()]);
                }
                self.ring = new_ring;
            }
        }
    }

    fn resize_point_pages(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &DataLayout,
        p: &SpectrogramParams,
        pending: &PendingColumns,
    ) {
        let RingStorage::Reassigned { pages } = &mut self.ring.storage else {
            return;
        };
        let columns = self.ring.layout.page_columns;
        let slots = p.newest_slots(pending.uploads.len()).enumerate();
        let pending_pages = slots.filter_map(|(offset, slot)| {
            (offset == 0 || slot.is_multiple_of(columns)).then_some(slot / columns)
        });
        let mut encoder = None;
        for index in pending_pages {
            let page = &mut pages[index];
            let start = index * columns;
            let counts = &p.slot_counts[start..(start + columns).min(p.slot_counts.len())];
            let needed = counts.iter().copied().max().unwrap_or(0);
            let current = page.as_ref().map_or(0, |page| page.stride);
            if needed <= current && current <= needed.saturating_mul(4) {
                continue;
            }
            let new_page = PointPage::new(
                device,
                layout,
                &self.uniform_buf,
                counts,
                p.points_per_column,
            );
            if let (Some(old), Some(new)) = (page.as_ref(), new_page.as_ref()) {
                let encoder = encoder
                    .get_or_insert_with(|| device.create_command_encoder(&Default::default()));
                for (slot, &count) in counts.iter().enumerate() {
                    let bytes = col_byte_stride(ColumnKind::Reassigned, count.min(old.stride));
                    if bytes > 0 {
                        encoder.copy_buffer_to_buffer(
                            &old.buf,
                            slot as u64 * old.column_bytes(),
                            &new.buf,
                            slot as u64 * new.column_bytes(),
                            bytes,
                        );
                    }
                }
            }
            *page = new_page;
        }
        if let Some(encoder) = encoder {
            queue.submit([encoder.finish()]);
        }
    }

    fn resize_accum(
        &mut self,
        device: &wgpu::Device,
        layout: &DataLayout,
        p: &SpectrogramParams,
        scale_factor: f32,
    ) {
        if p.col_kind != ColumnKind::Reassigned {
            self.accum = None;
            return;
        }
        let [width, height] = <[f32; 2]>::from(p.turn.frame_size(p.bounds.size()))
            .map(|value| (value.max(1.0) * scale_factor).ceil() as u32);
        // Room to scroll that many columns past the newest splats, which overhang the view by
        // up to half a column, and the phase.
        let margin = ((RING_MARGIN_COLUMNS + 0.5) * scale_factor).ceil() as u32 + 2;
        let max = device.limits().max_texture_dimension_2d;
        let size = wgpu::Extent3d {
            width: (width + margin).min(max),
            height: height.min(max),
            depth_or_array_layers: 1,
        };
        if self.accum.as_ref().is_some_and(|a| a.tex.size() == size) {
            return;
        }
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Spectrogram power accumulation texture"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: ACCUM_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let resource = wgpu::BindingResource::TextureView(&view);
        let bg = make_bind_group(device, layout, &self.uniform_buf, resource);
        self.accum = Some(AccumTarget {
            state: Mutex::default(),
            tex,
            view,
            bg,
        });
    }

    fn upload_pending(
        &mut self,
        queue: &wgpu::Queue,
        p: &SpectrogramParams,
        uploads: &VecDeque<SpectrogramColumn>,
    ) {
        if p.col_kind == ColumnKind::Classic {
            self.classic_upload_scratch
                .resize((self.ring.layout.stride / 2) as usize, 0);
        }
        for (slot, column) in p.newest_slots(uploads.len()).zip(uploads) {
            if let SpectrogramColumn::Reassigned(points) = column {
                let [lo, hi] = time_span(points);
                self.spans[slot] = [lo - 0.5, hi + 0.5];
                self.reach = self.reach.max(hi + 0.5);
            }
            match (&mut self.ring.storage, column) {
                // Runs skip empty columns, so their slots need no zeroing.
                (RingStorage::Reassigned { pages }, SpectrogramColumn::Reassigned(points))
                    if !points.is_empty() =>
                {
                    let columns = self.ring.layout.page_columns;
                    if let Some(page) = &mut pages[slot / columns] {
                        page.write(queue, slot % columns, points);
                    }
                }
                (RingStorage::Classic { buf, .. }, SpectrogramColumn::Classic(mags)) => {
                    let packed = &mut self.classic_upload_scratch;
                    let written = mags.len().min(packed.len());
                    packed[..written].copy_from_slice(&mags[..written]);
                    packed[written..].fill(pack_classic_db(DB_FLOOR));
                    let offset = slot as u64 * self.ring.layout.stride;
                    queue.write_buffer(buf, offset, bytemuck::cast_slice(packed));
                }
                _ => {}
            }
        }
    }
}

// Lanes keep the comparisons off one long dependency chain.
fn time_span(points: &[SpectrogramPoint]) -> [f32; 2] {
    let merge = |[lo, hi]: [f32; 2], [a, b]: [f32; 2]| [lo.min(a), hi.max(b)];
    let (chunks, rest) = points.as_chunks::<8>();
    let mut lanes = [NO_SPAN; 8];
    for chunk in chunks {
        lanes = std::array::from_fn(|lane| merge(lanes[lane], [chunk[lane].time_offset; 2]));
    }
    let times = rest.iter().map(|point| [point.time_offset; 2]);
    lanes.into_iter().chain(times).fold(NO_SPAN, merge)
}

// First scrolled column of the image, where the resolve starts showing it: evicted columns
// splat only left of it. It is past zero only when the history budget keeps fewer columns than
// the view spans, and it never decreases between redraws, as the reach only grows.
fn image_start(u: &Uniforms, reach: f32) -> f32 {
    // Rightmost evicted splat edge at any phase.
    let edge = u.extents()[0] + 0.5 - (u.history_length as f32 - reach) * u.scale_factor;
    edge.ceil().max(0.0)
}

// Whole pixels that `columns` uploaded columns scroll, and the phase that carries the remainder,
// within half a pixel. In f64, as f32 loses the fraction once the columns run long.
fn scroll_pixels(columns: u64, sf: f32) -> (f64, f64) {
    let exact = columns as f64 * f64::from(sf);
    (exact.round(), exact.round() - exact)
}

// Plans scrolling the accumulation `last` left to hold `columns` uploaded columns; None when the
// image would not span the scroll, or a full redraw would splat no more columns.
fn plan_scroll(
    spans: &[[f32; 2]],
    reach: f32,
    u: &Uniforms,
    last: &Accumulation,
    width: u32,
    columns: u64,
) -> Option<Scroll> {
    let (hl, sf, live) = (u.history_length, u.scale_factor, u.live_columns());
    let shift = (scroll_pixels(columns, sf).0 - scroll_pixels(last.columns, sf).0) as u32;
    let ext_x = u.extents()[0] - u.scroll_phase;
    let start = image_start(u, reach) as u32;
    if start >= width.saturating_sub(shift) {
        return None;
    }
    let (origin, right) = ((last.origin + shift) % width, width - shift);
    // Scrolled columns from `cut` on wrap past the texture edge.
    let cut = width - origin;
    let mut pieces: Vec<Piece> = [(start..right, false), (right..width, true)]
        .into_iter()
        .flat_map(|(px, clear)| {
            [
                (px.start..px.end.min(cut), false),
                (px.start.max(cut)..px.end, true),
            ]
            .map(|(px, wrapped)| Piece {
                px,
                wrapped,
                clear,
                runs: Vec::new(),
            })
        })
        .filter(|piece| !piece.px.is_empty())
        .collect();
    // Only new columns: the ring margin keeps the right strip past older splats.
    let new = (columns - last.columns).min(u64::from(live)) as u32;
    for age in (0..new).rev() {
        let slot = (u.newest_col + hl - age) % hl;
        let [lo, hi] = spans[slot as usize].map(|edge| ext_x - (age as f32 - edge) * sf);
        for piece in &mut pieces {
            if lo <= piece.px.end as f32 && hi >= piece.px.start as f32 {
                match piece.runs.last_mut() {
                    Some(run) if run.end == slot => run.end += 1,
                    _ => piece.runs.push(slot..slot + 1),
                }
            }
        }
    }
    let drawn: usize = pieces
        .iter()
        .flat_map(|piece| &piece.runs)
        .map(|run| run.len())
        .sum();
    (drawn < live as usize).then_some(Scroll { origin, pieces })
}

fn create_ring(
    device: &wgpu::Device,
    layouts: &Layouts,
    uniform_buf: &wgpu::Buffer,
    p: &SpectrogramParams,
    layout: RingLayout,
) -> ColumnRing {
    let copy = wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
    let storage = match layout.kind {
        ColumnKind::Reassigned => {
            let pages: Vec<_> = p
                .slot_counts
                .chunks(layout.page_columns)
                .map(|counts| {
                    let layout = &layouts.points;
                    PointPage::new(device, layout, uniform_buf, counts, p.points_per_column)
                })
                .collect();
            RingStorage::Reassigned { pages }
        }
        ColumnKind::Classic => {
            let buf = create_buffer(
                device,
                "Spectrogram mag ring",
                layout.stride * layout.slots,
                copy | wgpu::BufferUsages::STORAGE,
            );
            let bg = make_bind_group(
                device,
                &layouts.classic,
                uniform_buf,
                buf.as_entire_binding(),
            );
            RingStorage::Classic { buf, bg }
        }
    };
    ColumnRing { layout, storage }
}

fn make_bind_group(
    device: &wgpu::Device,
    data: &DataLayout,
    ub: &wgpu::Buffer,
    resource: wgpu::BindingResource<'_>,
) -> wgpu::BindGroup {
    let entries = [(0, ub.as_entire_binding()), (data.binding, resource)]
        .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Spectrogram BG"),
        layout: &data.layout,
        entries: &entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_mirrors_the_constants_and_uniform_layout() {
        use super::super::processor::{CLASSIC_DB_STORE_HI, CLASSIC_DB_STORE_LO};
        use crate::util::audio::{
            DB_FLOOR, DB_TO_LOG2, ERB_KNEE_HZ, ERB_SCALE, FrequencyScale, LN_TO_DB, LOG_KNEE_HZ,
            TILT_PIVOT_HZ,
        };
        use crate::visuals::render::common::{shader_constant, shader_module};
        use wgpu::naga::Literal::{F32, U32};

        let module = shader_module(include_str!("../render/shaders/spectrogram.wgsl"));
        for (name, value) in [
            ("LOG_KNEE_HZ", F32(LOG_KNEE_HZ)),
            ("ERB_SCALE", F32(ERB_SCALE)),
            ("ERB_KNEE_HZ", F32(ERB_KNEE_HZ)),
            ("TILT_PIVOT_HZ", F32(TILT_PIVOT_HZ)),
            ("SCALE_LOGARITHMIC", U32(FrequencyScale::Logarithmic as u32)),
            ("SCALE_ERB", U32(FrequencyScale::Erb as u32)),
            ("LN_TO_DB", F32(LN_TO_DB)),
            ("DB_TO_LOG2", F32(DB_TO_LOG2)),
            ("DB_STORE_LO", F32(CLASSIC_DB_STORE_LO)),
            ("DB_STORE_HI", F32(CLASSIC_DB_STORE_HI)),
            ("DB_ANALYSIS_FLOOR", F32(DB_FLOOR)),
            ("WRAPPED", U32(WRAP_BIT)),
        ] {
            assert_eq!(shader_constant(&module, name), value, "{name}");
        }

        let uniforms = module.types.iter().find_map(|(_, ty)| match &ty.inner {
            wgpu::naga::TypeInner::Struct { members, span }
                if ty.name.as_deref() == Some("Uniforms") =>
            {
                Some((members, *span))
            }
            _ => None,
        });
        let (members, size) = uniforms.expect("the shader's Uniforms");
        let layout: Vec<_> = members
            .iter()
            .map(|member| (member.name.as_deref().unwrap(), member.offset as usize))
            .collect();
        assert_eq!(layout, Uniforms::FIELD_OFFSETS);
        assert_eq!(size as usize, size_of::<Uniforms>());
    }

    #[test]
    fn pages_and_tags_fit_the_history_budget() {
        use super::super::processor::history_columns;
        for bins in 1..=crate::util::audio::MAX_DSP_BUFFER_LEN as u32 {
            let capacity = history_columns(ColumnKind::Reassigned, bins, u32::MAX as usize) as u32;
            let shift = capacity.next_power_of_two().trailing_zeros();
            let mask = capacity.next_power_of_two() - 1;
            let tag = page_tag(capacity - 1, bins, shift);
            assert_eq!(tag & mask, capacity - 1);
            assert_eq!(tag >> shift, bins);
            let binding = u64::from(wgpu::Limits::default().max_storage_buffer_binding_size);
            let pages = (capacity as usize).div_ceil(PAGE_COLUMNS);
            let mut sparse = vec![0; pages];
            sparse[0] = bins;
            for maxima in [vec![bins; pages], sparse] {
                let columns = point_page_columns(maxima, capacity as usize, bins, false, binding);
                assert!(
                    col_byte_stride(ColumnKind::Reassigned, bins) * columns as u64 <= binding
                        && (columns == capacity as usize || columns.is_power_of_two()),
                    "{bins} bins, {capacity} slots: {columns} columns per page"
                );
            }
        }
    }

    #[test]
    fn history_margin_keeps_the_whole_view_shown() {
        use super::super::processor::history_columns;
        // Reassigned splats end at most half a column right of their own (processor
        // time_support).
        let reach = 0.5;
        for sf in [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0] {
            for tenths in 10..20_000 {
                let width = tenths as f32 / 10.0;
                let requested = width.ceil() as usize;
                let u = Uniforms {
                    bounds: [0.0, 0.0, width * sf, sf],
                    history_length: history_columns(ColumnKind::Reassigned, 1, requested) as u32,
                    scale_factor: sf,
                    ..Uniforms::zeroed()
                };
                assert_eq!(image_start(&u, reach), 0.0, "{width} wide at scale {sf}");
            }
        }
    }

    #[test]
    fn looping_keeps_drawn_pixels_on_their_texels() {
        let hl = 1024;
        let spans = vec![NO_SPAN; hl as usize];
        for sf in [1.0, 1.1, 1.25, 4.0 / 3.0, 1.5, 1.75, 2.0] {
            // The first begins empty, and 102 columns leave its cursor a fraction of a pixel from
            // the far edge: at some scales the phase carries it around before they span the frame.
            for (width, edge, start) in [(102.2, 0.0, 0.0), (333.3, 0.3, 1e6 + 57.37)] {
                let ext: f32 = width * sf;
                // The frame plus a margin that holds any scroll below.
                let ring = ext.ceil() as u32 + 32;
                let mut u = Uniforms {
                    bounds: [0.0, 0.0, ext, sf],
                    history_length: hl,
                    col_count: (start as u32).min(hl),
                    scale_factor: sf,
                    ..Uniforms::zeroed()
                };
                // Pixel centers in the frame, as fs_resolve reads them.
                let pixels: Vec<f32> = (0..=ext.ceil() as u32)
                    .map(|px| px as f32 + 0.5 - edge)
                    .filter(|x| (0.0..ext).contains(x))
                    .collect();
                let texels = |u: &Uniforms, origin: u32| -> Vec<Option<u32>> {
                    let [left, right] = u.loop_offsets;
                    let read = |x: f32| {
                        let shifted = x + left;
                        let scrolled = if shifted >= ext.ceil() {
                            x + right
                        } else {
                            shifted
                        };
                        (scrolled >= 0.0).then(|| (scrolled + origin as f32) as u32 % ring)
                    };
                    pixels.iter().map(|&x| read(x)).collect()
                };
                let cursor = |position: f64, columns: u64| {
                    position * f64::from(sf) + scroll_pixels(columns, sf).1
                };
                let looping = |position| LoopCursor {
                    period: f64::from(width),
                    position,
                };
                let (mut last, mut position) = (Accumulation::default(), start);
                u.set_loop(ColumnKind::Reassigned, looping(position));
                let mut before = texels(&u, last.origin);
                for columns in [1_u32, 2, 3, 1, 5].into_iter().cycle().take(600) {
                    let from = cursor(position, last.columns);
                    position += f64::from(columns);
                    let columns = last.columns + u64::from(columns);
                    u.col_count = (position as u32).min(hl);
                    u.scroll_phase = scroll_pixels(columns, sf).1 as f32;
                    let scroll = plan_scroll(&spans, f32::NEG_INFINITY, &u, &last, ring, columns)
                        .expect("a scroll");
                    u.set_loop(ColumnKind::Reassigned, looping(position));
                    let after = texels(&u, scroll.origin);
                    let to = cursor(position, columns);
                    let swept = to - from;
                    // Past the first lap, give or take a column, every pixel shows the image.
                    assert!(
                        position < f64::from(width) + 1.0 || after.iter().all(Option::is_some),
                        "{width} wide at scale {sf}, position {position}: a pixel shows nothing"
                    );
                    // Pixels the cursor did not pass keep their texels. The offsets round, and wrap
                    // at the frame's last texel, so its pass reaches from half a pixel behind it to
                    // a pixel and a half ahead.
                    for ((&x, old), new) in pixels.iter().zip(&before).zip(&after) {
                        let past = (f64::from(x) - from + 0.5).rem_euclid(f64::from(ext));
                        assert!(
                            past <= swept + 2.0 || old == new,
                            "{width} wide at scale {sf}, position {position}: x {x} moved"
                        );
                        // In the first lap, give or take a column, those ahead of it show nothing.
                        assert!(
                            position + 1.0 >= f64::from(width)
                                || f64::from(x) < to + 1.5
                                || new.is_none(),
                            "{width} wide at scale {sf}, position {position}: x {x} shows"
                        );
                    }
                    (last.origin, last.columns, before) = (scroll.origin, columns, after);
                }
            }
        }
    }

    #[test]
    fn quad_draws_cover_live_points_in_column_order() {
        let long = QUAD_BATCH + 2;
        let small = (0..=7).flat_map(|len| {
            (0..5_usize.pow(len)).map(move |mut code| {
                (0..len)
                    .map(|_| {
                        let n = code % 5;
                        code /= 5;
                        n as u32
                    })
                    .collect::<Vec<u32>>()
            })
        });
        let edge = [long, long, 3, 3, 0, QUAD_BATCH, QUAD_BATCH - 1, long];
        for counts in small.chain([edge.to_vec()]) {
            // A draw splats its instances in turn, each over the draw's quads; the shader
            // culls quads past a column's count.
            let draws: Vec<_> = quad_draws(&counts, u32::MAX).collect();
            let actual: Vec<_> = draws
                .iter()
                .flat_map(|(columns, quads)| {
                    columns
                        .clone()
                        .flat_map(move |c| quads.clone().map(move |q| (c, q)))
                })
                .filter(|&(c, q)| q < counts[c as usize])
                .collect();
            let expected: Vec<_> = (0..counts.len() as u32)
                .flat_map(|c| (0..counts[c as usize]).map(move |q| (c, q)))
                .collect();
            assert!(actual == expected, "{:?}", &counts[..counts.len().min(8)]);
            let drawn: u64 = draws
                .iter()
                .map(|(columns, quads)| u64::from(columns.len() as u32 * quads.len() as u32))
                .sum();
            let points: u64 = counts.iter().map(|&count| u64::from(count)).sum();
            assert!((drawn - points) * RUN_PADDING <= points, "{counts:?}");
        }
        assert_eq!(
            quad_draws(&[4, 4, 0, 2, 4, 4, 5, 4, 5], u32::MAX).collect::<Vec<_>>(),
            [(0..2, 0..4), (3..4, 0..2), (4..6, 0..4), (6..9, 0..5)]
        );
    }
}
