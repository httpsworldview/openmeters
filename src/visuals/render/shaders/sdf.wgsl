// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

// Primitive tags, plus TURN per clockwise quarter turn.
const BASELINE: u32 = 1u;
const LINE: u32 = 2u;
const RADIAL_DOT: u32 = 3u;
const COLUMNS: u32 = 4u;
const TURN: u32 = 8u;

const SCALED_MODE_MIN_SQUARED: f32 = 1.4210855e-14;
const SCALED_MODE_SATURATION_SQUARED: f32 = 2.2387474;
const SCALED_MODE_SCALE: f32 = 0.8861337;
const SCALED_MODE_EXPONENT: f32 = -0.35;

struct InstanceInput {
    @location(0) p0: vec2<f32>,
    @location(1) p1: vec2<f32>,
    @location(2) color0: vec4<f32>,
    @location(3) color1: vec4<f32>,
    @location(4) params: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) params: vec4<f32>,
    @location(2) @interpolate(flat) right: vec4<f32>,
};

@vertex
fn vs_main(input: InstanceInput, @builtin(vertex_index) vertex: u32) -> VertexOutput {
    let endpoint = f32(vertex / 2u);
    let parity = f32(vertex % 2u);
    var position = input.p0;
    var color = input.color0;
    var output: VertexOutput;
    var sdf = vec4<f32>(0.0, 0.0, 1000.0, 0.0);

    let tag = u32(input.params.w);
    switch tag % TURN {
        case 0u: {
            let corner = vec2<f32>(endpoint, 1.0 - parity);
            position = mix(input.p0, input.p1, corner);
            color = mix(input.color0, input.color1, corner.y);
        }
        case BASELINE: {
            let top_y = mix(max(input.p0.y, input.params.x), max(input.p1.y, input.params.x), endpoint);
            let bottom_y = mix(min(input.p0.y, input.params.x), min(input.p1.y, input.params.x), endpoint);
            position = vec2<f32>(mix(input.p0.x, input.p1.x, endpoint), mix(top_y, bottom_y, 1.0 - parity));
            if input.params.y > 0.5 {
                // Fade from color0 on the trace to color1 on the baseline.
                let trace_y = mix(input.p0.y, input.p1.y, endpoint);
                let on_trace = select(trace_y < input.params.x, trace_y > input.params.x, parity > 0.5);
                color = select(input.color1, input.color0, on_trace);
            } else {
                color = mix(input.color0, input.color1, endpoint);
            }
        }
        case LINE: {
            let side = 1.0 - 2.0 * parity;
            position = mix(input.p0, input.p1, endpoint) + input.params.xy * side;
            color = mix(input.color0, input.color1, endpoint);
            sdf = vec4<f32>(side * (input.params.z + 1.0), 0.0, input.params.z, 0.0);
        }
        case RADIAL_DOT: {
            let corner = vec2<f32>(endpoint, parity) * 2.0 - 1.0;
            var point = input.p0;
            if input.params.z < 0.0 {
                let squared = dot(point, point);
                if squared < SCALED_MODE_MIN_SQUARED {
                    point = vec2<f32>(0.0);
                } else if squared < SCALED_MODE_SATURATION_SQUARED {
                    point *= SCALED_MODE_SCALE * pow(squared, SCALED_MODE_EXPONENT);
                } else {
                    point *= inverseSqrt(squared);
                }
            } else {
                point *= input.params.z;
            }
            position = input.color1.xy + point * input.color1.zw
                + input.p1 * corner * (input.params.x + 1.0);
            sdf = vec4<f32>(corner * (input.params.x + 1.0), input.params.x, input.params.y);
        }
        case COLUMNS: {
            let x = mix(input.params.x, input.params.z, endpoint);
            let y = mix(min(input.p0.y, input.p1.y), max(input.p0.x, input.p1.x), parity);
            position = vec2<f32>(x, y);
            // Each column's span runs from -1 at its bottom to 1 at its top.
            let tops = vec2<f32>(input.p0.x, input.p1.x);
            let bottoms = vec2<f32>(input.p0.y, input.p1.y);
            sdf = vec4<f32>(x - input.params.y, (2.0 * y - tops - bottoms) / (tops - bottoms), -1.0);
            output.right = vec4<f32>(input.color1.rgb * input.color1.a, input.color1.a);
        }
        default: {}
    }

    // Whole turn steps turn the expanded primitive clockwise.
    switch tag / TURN {
        case 1u: { position = vec2<f32>(position.y, -position.x); }
        case 2u: { position = -position; }
        case 3u: { position = vec2<f32>(-position.y, position.x); }
        default: {}
    }

    output.position = vec4<f32>(position, 0.0, 1.0);
    output.color = select(vec4<f32>(color.rgb * color.a, color.a), color, sdf.w > 0.5);
    output.params = sdf;
    return output;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    let d = input.params.xy;
    let width = fwidth(d);
    if input.params.w < 0.0 {
        let span = input.params.yz;
        let inside = (span <= vec2<f32>(1.0)) & (span > vec2<f32>(-1.0));
        let t = clamp(d.x / max(width.x, 1e-8) + 0.5, 0.0, 1.0);
        return mix(select(vec4<f32>(0.0), input.color, inside.x),
                   select(vec4<f32>(0.0), input.right, inside.y), t);
    }
    let dist = length(d);
    let radius = input.params.z;
    let aa = max(length(width), 1e-4);
    let coverage = clamp((radius - dist) / aa + 0.5, 0.0, 1.0);
    return input.color * coverage;
}
