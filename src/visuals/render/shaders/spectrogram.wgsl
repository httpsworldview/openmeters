// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

const LOG10_E: f32 = 0.4342944819;
const LN_TO_DB: f32 = 4.342944819;
const DB_TO_LOG2: f32 = 0.3321928095;
// Rg16Float cannot hold -140 dB power in one channel; G is a scaled fallback.
const LOW_POWER_SCALE: f32 = 16777216.0;
const INV_LOW_POWER_SCALE: f32 = 1.0 / LOW_POWER_SCALE;
const F16_MAX: f32 = 65504.0;
const LOG_KNEE_HZ: f32 = 20.0;
// Glasberg & Moore (1990).
const ERB_SCALE: f32 = 21.4;
const ERB_KNEE_HZ: f32 = 228.8;
const TILT_PIVOT_HZ: f32 = 1000.0;
const SCALE_LOGARITHMIC: u32 = 1u;
const SCALE_ERB: u32 = 2u;

const DB_STORE_LO: f32 = -144.0;
const DB_STORE_HI: f32 = 12.0;
const DB_STORE_RANGE: f32 = DB_STORE_HI - DB_STORE_LO;

const DB_ANALYSIS_FLOOR: f32 = -140.0;
const DB_FLOOR_EPS: f32 = 0.01;
const ANALYSIS_POWER_EPS: f32 = exp2((DB_ANALYSIS_FLOOR + DB_FLOOR_EPS) * DB_TO_LOG2);

struct Uniforms {
    freq_axis: vec2<f32>,           // (scaled_min, inverse scaled display span)
    freq_scale: u32,                // SCALE_LOGARITHMIC, SCALE_ERB, or linear
    points_per_col: u32,

    history_length: u32,
    col_count: u32,
    rotation: u32,
    ring_origin: u32,               // reassigned: scrolled x is stored at texel (x + ring_origin) % ring_width

    bounds: vec4<f32>,              // (x, y, w, h) physical pixels
    clip_scale: vec2<f32>,          // (2/viewport_w, 2/viewport_h)
    uv_y_range: vec2<f32>,          // zoom/pan window into [0,1] freq axis
    scale_factor: f32,

    floor_db: f32,
    tilt_db: f32,

    newest_col: u32,
    inv_uv_range: f32,
    bin_hz: f32,
    reassigned_power_scale: f32,
    page_slot_mask: u32,
    scroll_phase: f32,              // reassigned: splat x offset that keeps scrolls whole-pixel
    ring_width: u32,                // reassigned: accumulation width, the view plus a margin
    image_start: f32,               // reassigned: scrolled x where the accumulation starts showing
    page_shift: u32,                // reassigned: where a page tag's stride begins
    time_offsets: vec2<f32>,        // physical scroll offset, split at the loop cursor when looping
    loop_columns: vec2<u32>,        // classic: (the loop cursor's column, period); period 0 scrolls

    // (pos1, pos2, pos3, spread0), (spread1, spread2, spread3, spread4).
    // Stops 0 and 4 are constant 0.0 / 1.0
    stops: array<vec4<f32>, 2>,
    palette: array<vec4<f32>, 5>,
}

struct AccumOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) power: f32,
    @location(1) @interpolate(flat) freq_hz: f32,
}

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var accum_tex: texture_2d<f32>;
@group(0) @binding(2) var<storage, read> mags: array<u32>;
struct ReassignedPoint { time_offset: f32, freq_hz: f32, power: f32 }
@group(0) @binding(3) var<storage, read> points: array<ReassignedPoint>;

fn freq_to_norm(hz: f32) -> f32 {
    var scaled: f32;
    switch u.freq_scale {
        case SCALE_LOGARITHMIC: { scaled = asinh(hz / LOG_KNEE_HZ); }
        case SCALE_ERB: { scaled = ERB_SCALE * log(1.0 + hz / ERB_KNEE_HZ) * LOG10_E; }
        default: { scaled = hz; }
    }
    return (scaled - u.freq_axis.x) * u.freq_axis.y;
}

fn palette_color(t: f32) -> vec4<f32> {
    let tc = clamp(t, 0.0, 1.0);
    let segment = select(0u, 1u, tc > u.stops[0].x)
        + select(0u, 1u, tc > u.stops[0].y)
        + select(0u, 1u, tc > u.stops[0].z);
    let i = select(3u, segment, tc <= 1.0);
    let lo_positions = vec4<f32>(0.0, u.stops[0].xyz);
    let hi_positions = vec4<f32>(u.stops[0].xyz, 1.0);
    let left_spreads = vec4<f32>(u.stops[0].w, u.stops[1].xyz);
    let linear_t = clamp(
        (tc - lo_positions[i]) / max(hi_positions[i] - lo_positions[i], 1e-6),
        0.0,
        1.0,
    );
    let sl = left_spreads[i];
    let sr = u.stops[1][i];
    var blend = linear_t;
    if !(abs(sl - 1.0) < 1e-4 && abs(sr - 1.0) < 1e-4) {
        blend = clamp(pow(linear_t, sl / sr), 0.0, 1.0);
    }
    return mix(u.palette[i], u.palette[i + 1u], blend);
}

fn extents() -> vec2<f32> {
    return select(u.bounds.zw, u.bounds.wz, u.rotation % 2u == 1u);
}

fn unpack_mag(slot: u32, bin_in_col: u32) -> f32 {
    let idx = slot * ((u.points_per_col + 1u) & ~1u) + bin_in_col;
    let pair = unpack2x16unorm(mags[idx / 2u]);
    return select(pair.y, pair.x, (idx & 1u) == 0u) * DB_STORE_RANGE + DB_STORE_LO;
}

const WRAPPED: u32 = 0x80000000u;
const CULL_POS: vec4<f32> = vec4<f32>(0.0, 0.0, 2.0, 1.0);

fn quad_corner(vertex: u32) -> vec2<f32> {
    return vec2<f32>(f32(vertex / 2u) - 0.5, 0.5 - f32(vertex % 2u));
}

fn quad_clip(local: vec2<f32>) -> vec4<f32> {
    let px = u.bounds.xy + local;
    return vec4<f32>(px.x * u.clip_scale.x - 1.0, 1.0 - px.y * u.clip_scale.y, 0.0, 1.0);
}

// Instances are page tags (stride << page_shift | slot), maybe WRAPPED.
@vertex
fn vs_accum(
    @builtin(vertex_index) vertex: u32,
    @builtin(instance_index) instance: u32,
) -> AccumOutput {
    let tag = instance & ~WRAPPED;
    let point = points[(tag & u.page_slot_mask) * (tag >> u.page_shift) + vertex / 4u];
    let zoomed = (freq_to_norm(point.freq_hz) - u.uv_y_range.x) * u.inv_uv_range;
    if !(point.power > 0.0) || zoomed < -0.01 || zoomed > 1.01 {
        return AccumOutput(CULL_POS, point.power, point.freq_hz);
    }
    let ext = extents();
    let slot = tag & ((1u << u.page_shift) - 1u);
    let hl = u.history_length;
    let age = (u.newest_col + hl - slot) % hl;
    let pos = vec2<f32>(
        ext.x - u.scroll_phase - (f32(age) - point.time_offset) * u.scale_factor,
        (1.0 - zoomed) * ext.y,
    ) + quad_corner(vertex % 4u) * u.scale_factor;
    let size = vec2<f32>(f32(u.ring_width), ceil(max(ext.y, 1.0)));
    let x = pos.x + f32(u.ring_origin) - select(0.0, size.x, instance >= WRAPPED);
    let clip = vec4<f32>(x / size.x * 2.0 - 1.0, 1.0 - pos.y / size.y * 2.0, 0.0, 1.0);
    return AccumOutput(clip, point.power, point.freq_hz);
}

@vertex
fn vs_bounds(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {
    return quad_clip((quad_corner(vertex) + vec2<f32>(0.5)) * u.bounds.zw);
}

@vertex
fn vs_fill(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(vec2<f32>(f32(vertex & 1u), f32(vertex >> 1u)) * 4.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_clear() -> @location(0) vec2<f32> {
    return vec2<f32>(0.0);
}

fn norm_to_freq(norm: f32) -> f32 {
    let scaled = u.freq_axis.x + norm / u.freq_axis.y;
    switch u.freq_scale {
        case SCALE_LOGARITHMIC: { return LOG_KNEE_HZ * sinh(scaled); }
        case SCALE_ERB: { return ERB_KNEE_HZ * (pow(10.0, scaled / ERB_SCALE) - 1.0); }
        default: { return scaled; }
    }
}

fn unrotate(local: vec2<f32>, ext: vec2<f32>) -> vec2<f32> {
    switch u.rotation {
        case 1u: { return vec2<f32>(local.y, ext.y - local.x); }
        case 2u: { return vec2<f32>(ext.x - local.x, ext.y - local.y); }
        case 3u: { return vec2<f32>(ext.x - local.y, local.x); }
        default: { return local; }
    }
}

fn classic_color(age: i32, bin_f: f32, freq_hz: f32) -> vec4<f32> {
    if age < 0 || u32(age) >= u.col_count {
        return vec4<f32>(0.0);
    }
    let hl = u.history_length;
    let slot = (u.newest_col + hl - u32(age)) % hl;

    let max_bin = u.points_per_col - 1u;
    let bin0 = u32(floor(bin_f));
    let bin1 = min(bin0 + 1u, max_bin);
    var mag = mix(unpack_mag(slot, bin0), unpack_mag(slot, bin1), fract(bin_f));
    // dB/octave tilt about the pivot. Do not lift floor bins.
    if u.tilt_db != 0.0 {
        if !(mag > DB_ANALYSIS_FLOOR + DB_FLOOR_EPS) {
            return vec4<f32>(0.0);
        }
        mag += u.tilt_db * log2(freq_hz / TILT_PIVOT_HZ);
    }
    return shade_db(mag);
}

@fragment
fn fs_classic(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let ext = extents();
    let pos = unrotate(position.xy - u.bounds.xy, ext);
    let period = u.loop_columns.y;
    // Each FFT is centered at its timestamp. Leave the part of the window
    // that still needs future samples empty.
    var age = (ext.x - pos.x - u.time_offsets.x) / u.scale_factor;
    if period != 0u {
        let column = u32(pos.x / u.scale_factor) % period;
        age = f32((u.loop_columns.x + period - 1u - column) % period);
    }
    if age <= -1.0 || age >= f32(u.col_count) {
        return vec4<f32>(0.0);
    }
    let zoomed = 1.0 - pos.y / ext.y;
    let freq_hz = norm_to_freq(u.uv_y_range.x + zoomed / u.inv_uv_range);
    let bin_f = freq_hz / u.bin_hz;
    if bin_f > f32(u.points_per_col - 1u) {
        return vec4<f32>(0.0);
    }
    let column = i32(floor(age));
    let coverage = clamp((fract(age) - 0.5) * max(1.0, u.scale_factor) + 0.5, 0.0, 1.0);
    if coverage == 1.0 {
        return classic_color(column + 1, bin_f, freq_hz);
    }
    let color = classic_color(column, bin_f, freq_hz);
    if coverage == 0.0 {
        return color;
    }
    return mix(color, classic_color(column + 1, bin_f, freq_hz), coverage);
}

fn shade_db(mag: f32) -> vec4<f32> {
    let range = -u.floor_db;
    let level = clamp((mag - u.floor_db) / range, 0.0, 1.0);

    // Mix palette stops in sRGB space (web-colors pipeline).
    let color = palette_color(level);

    // iced expects premultiplied alpha
    return vec4<f32>(color.rgb * color.a, color.a);
}

@fragment
fn fs_accum(in: AccumOutput) -> @location(0) vec2<f32> {
    var power = in.power;
    if u.tilt_db != 0.0 {
        if !(power > ANALYSIS_POWER_EPS) {
            return vec2<f32>(0.0);
        }
        power *= exp2(u.tilt_db * log2(in.freq_hz / TILT_PIVOT_HZ) * DB_TO_LOG2);
    }
    return vec2<f32>(power, power * LOW_POWER_SCALE);
}

fn resolved_color(scrolled: f32, y: f32) -> vec4<f32> {
    // Show only the image: texels left of it may hold splats of evicted columns.
    if scrolled < u.image_start || scrolled >= f32(u.ring_width) {
        return vec4<f32>(0.0);
    }
    let x = scrolled + f32(u.ring_origin);
    let width = f32(u.ring_width);
    let texel = vec2<i32>(vec2<f32>(select(x, x - width, x >= width), y));
    let scaled = textureLoad(accum_tex, texel, 0).rg;
    let scaled_low_power = scaled.g > 0.0 && scaled.g < F16_MAX;
    let power = select(scaled.r, scaled.g * INV_LOW_POWER_SCALE, scaled_low_power)
        * u.reassigned_power_scale;
    if power <= 0.0 {
        return vec4<f32>(0.0);
    }
    return shade_db(max(log(power) * LN_TO_DB, DB_ANALYSIS_FLOOR));
}

@fragment
fn fs_resolve(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let ext = extents();
    let pos = unrotate(position.xy - u.bounds.xy, ext);
    // Loop offsets are integral, keeping already painted pixels on their texels.
    let offset = select(u.time_offsets.x, u.time_offsets.y, pos.x + u.time_offsets.x >= ceil(ext.x));
    let x = floor(pos.x) + floor(offset);
    let color = resolved_color(x, pos.y);
    if fract(offset) == 0.0 {
        return color;
    }
    return mix(color, resolved_color(x + 1.0, pos.y), fract(offset));
}
