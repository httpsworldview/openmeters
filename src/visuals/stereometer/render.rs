// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use iced::Rectangle;
use std::ops::Deref;
use std::sync::Arc;

use super::processor::{BAND_COUNT, FULL_BAND};
use crate::util::{color::rgba_scale_alpha, lerp};
use crate::visuals::options::{CorrelationMeterMode, StereometerMode, StereometerScale};
use crate::visuals::palettes::stereometer::{SIZE as PALETTE_SIZE, slot};
use crate::visuals::render::common::{
    ClipTransform, RadialDotTemplate, SdfInstance, amplitude_y, bounds_fingerprint,
    gradient_quad_instance, line_instance, quad_instance, sdf_primitive,
};

// For length >= f32::EPSILON: radius = min((0.66834 * length)^0.3, 1).
const SCALED_MODE_MIN_SQUARED: f32 = f32::EPSILON * f32::EPSILON;
const SCALED_MODE_SATURATION_SQUARED: f32 = 2.238_747_4;
const SCALED_MODE_SCALE: f32 = 0.886_133_7;
const SCALED_MODE_EXPONENT: f32 = -0.35;
const LINEAR_GUIDE_LEVELS: [f32; 3] = [1.0 / 3.0, 2.0 / 3.0, 1.0];
// -48, -24, -12, and 0 dBFS.
const SCALED_GUIDE_LEVELS: [f32; 4] = [0.0039810717, 0.06309573, 0.25118864, 1.0];
const GRID_SEGMENTS: usize = 16;
const GRID_LINE_WIDTH: f32 = 1.0;
const GRID_CORNERS: [(f32, f32); 4] = [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)];
const GRID_AXES: [((f32, f32), (f32, f32)); 2] =
    [((1.0, 1.0), (-1.0, -1.0)), ((1.0, -1.0), (-1.0, 1.0))];

const CORR_TRAIL_LEN: usize = 32;

fn scaled_point(x: f32, y: f32) -> (f32, f32) {
    let squared = x * x + y * y;
    if squared < SCALED_MODE_MIN_SQUARED {
        return (0.0, 0.0);
    }
    let scale = if squared < SCALED_MODE_SATURATION_SQUARED {
        SCALED_MODE_SCALE * squared.powf(SCALED_MODE_EXPONENT)
    } else if squared.is_finite() {
        squared.sqrt().recip()
    } else {
        let len = x.hypot(y);
        return (x / len, y / len);
    };
    (x * scale, y * scale)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FixedTrail([f32; CORR_TRAIL_LEN], usize);

impl FixedTrail {
    pub(super) fn advance(&mut self, value: f32, steps: usize) {
        let steps = steps.min(CORR_TRAIL_LEN);
        self.1 = (self.1 + steps).clamp(1, CORR_TRAIL_LEN);
        self.0.copy_within(..self.1 - steps, steps);
        self.0[..steps.max(1)].fill(value);
    }

    fn paint(&self, alpha: &mut Vec<f32>, bounds: Rectangle) {
        alpha.clear();
        if self.len() < 2 {
            return;
        }
        let height = bounds.height as i32 + 1;
        let row = |y: f32, end: i32| (y as i32 - bounds.y as i32 + end).clamp(0, height) as usize;
        alpha.resize(height as usize, 0.0);
        for (age, &[newer, older]) in self.array_windows().enumerate().rev() {
            let [a, b] = [newer, older].map(|v| amplitude_y(bounds, v));
            let opacity = (1.0 - (age + 1) as f32 / self.len() as f32).powf(2.4);
            alpha[row(a.min(b), 0)..row(a.max(b) + 2.0, 1)].fill(opacity);
        }
    }
}

impl Deref for FixedTrail {
    type Target = [f32];
    fn deref(&self) -> &Self::Target {
        &self.0[..self.1]
    }
}

#[derive(Debug, Clone)]
pub struct StereometerParams {
    pub geometry: crate::visuals::GeometryKey,
    pub grid: crate::visuals::GeometryKey,
    pub bounds: Rectangle,
    pub points: [Arc<[(f32, f32)]>; BAND_COUNT + 1],
    pub palette: [[f32; 4]; PALETTE_SIZE],
    pub mode: StereometerMode,
    pub dot_radius: f32,
    pub(super) projection: Projection,
    pub meter: Option<Rectangle>,
    pub correlation_meter: CorrelationMeterMode,
    pub trails: [FixedTrail; BAND_COUNT + 1],
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Projection {
    cx: f32,
    cy: f32,
    sin_t: f32,
    cos_t: f32,
    fit: f32,
    radius: f32,
    flip: bool,
    unipolar: bool,
    scale: StereometerScale,
}

impl Projection {
    pub(super) fn new(
        scale: StereometerScale,
        rotation: i8,
        flip: bool,
        unipolar: bool,
        bounds: Rectangle,
    ) -> Self {
        let half_w = bounds.width * 0.5;
        let half_h = bounds.height * 0.5;
        let cx = bounds.x + half_w;
        let (cy, extent) = if unipolar {
            (bounds.y + bounds.height, half_w.min(bounds.height))
        } else {
            (bounds.y + half_h, half_w.min(half_h))
        };
        let (sin_t, cos_t) = (f32::from(rotation) * std::f32::consts::FRAC_PI_4).sin_cos();
        let fit = match scale {
            StereometerScale::Linear => (cos_t.abs() + sin_t.abs()).recip(),
            StereometerScale::Scaled => 1.0,
        };
        Self {
            cx,
            cy,
            sin_t,
            cos_t,
            fit,
            radius: (extent - 2.0).max(0.0),
            flip,
            unipolar,
            scale,
        }
    }

    fn project(self, l: f32, r: f32) -> (f32, f32) {
        self.to_screen(self.visible(self.unit(l, r)))
    }

    fn visible(self, (x, y): (f32, f32)) -> (f32, f32) {
        if self.unipolar && y > 0.0 {
            (-x, -y)
        } else {
            (x, y)
        }
    }

    fn segment(self, a: (f32, f32), b: (f32, f32)) -> Option<((f32, f32), (f32, f32))> {
        let (a, b) = (self.unit(a.0, a.1), self.unit(b.0, b.1));
        let (a, b) = if self.unipolar {
            clip_segment_to_visible_unipolar_half(a, b)?
        } else {
            (a, b)
        };
        Some((self.to_screen(a), self.to_screen(b)))
    }

    fn rotated(self, l: f32, r: f32) -> (f32, f32) {
        let (l, r) = if self.flip { (r, l) } else { (l, r) };
        (
            l * self.cos_t + r * self.sin_t,
            l * self.sin_t - r * self.cos_t,
        )
    }

    fn unit(self, l: f32, r: f32) -> (f32, f32) {
        let (x, y) = self.rotated(l, r);
        match self.scale {
            StereometerScale::Linear => (x * self.fit, y * self.fit),
            StereometerScale::Scaled => scaled_point(x, y),
        }
    }

    fn to_screen(self, (x, y): (f32, f32)) -> (f32, f32) {
        (self.cx + x * self.radius, self.cy + y * self.radius)
    }
}

fn clip_segment_to_visible_unipolar_half(
    a: (f32, f32),
    b: (f32, f32),
) -> Option<((f32, f32), (f32, f32))> {
    let boundary = || (lerp(a.0, b.0, a.1 / (a.1 - b.1)), 0.0);
    match (a.1 > 0.0, b.1 > 0.0) {
        (true, true) => None,
        (true, false) => Some((boundary(), b)),
        (false, true) => Some((a, boundary())),
        (false, false) => Some((a, b)),
    }
}

// Each point with its opacity; the newest is the most opaque.
fn fading(points: &[(f32, f32)], alpha: f32) -> impl Iterator<Item = (f32, f32, f32)> + '_ {
    let count = points.len() as f32;
    points
        .iter()
        .zip(1..)
        .map(move |(&(l, r), age)| (l, r, alpha * age as f32 / count))
}

impl StereometerParams {
    fn add_grid_vertices(&self, vertices: &mut Vec<SdfInstance>) {
        let projection = self.projection;
        let clip = ClipTransform::from_bounds(self.bounds);
        let color = self.palette[slot::GRID];
        if color[3] < f32::EPSILON {
            return;
        }

        let levels: &[f32] = match projection.scale {
            StereometerScale::Linear => &LINEAR_GUIDE_LEVELS,
            StereometerScale::Scaled => &SCALED_GUIDE_LEVELS,
        };
        let mut add_line = |a: (f32, f32), b: (f32, f32)| {
            for seg in 0..GRID_SEGMENTS {
                let t0 = seg as f32 / GRID_SEGMENTS as f32;
                let t1 = (seg + 1) as f32 / GRID_SEGMENTS as f32;
                if let Some((p0, p1)) = projection.segment(
                    (lerp(a.0, b.0, t0), lerp(a.1, b.1, t0)),
                    (lerp(a.0, b.0, t1), lerp(a.1, b.1, t1)),
                ) {
                    vertices.push(line_instance(p0, p1, color, color, GRID_LINE_WIDTH, clip));
                }
            }
        };
        for &radius in levels {
            for (edge, &(x, y)) in GRID_CORNERS.iter().enumerate() {
                let (nx, ny) = GRID_CORNERS[(edge + 1) % GRID_CORNERS.len()];
                add_line((x * radius, y * radius), (nx * radius, ny * radius));
            }
        }

        let axes = 1 + usize::from(self.mode != StereometerMode::Lissajous);
        GRID_AXES[..axes].iter().for_each(|&(a, b)| add_line(a, b));
    }

    fn add_trace_vertices(&self, out: &mut Vec<SdfInstance>, clip: ClipTransform) {
        let projection = self.projection;
        let [cr, cg, cb, ca] = self.palette[slot::TRACE];
        let radial_scale = match projection.scale {
            StereometerScale::Linear => projection.fit,
            StereometerScale::Scaled => -1.0,
        };
        let dots = RadialDotTemplate::new(
            [projection.cx, projection.cy, projection.radius],
            radial_scale,
            self.dot_radius,
            clip,
            self.mode == StereometerMode::DotCloudBands,
        );
        let dot = |l, r, color| dots.instance(projection.visible(projection.rotated(l, r)), color);

        let points = &self.points[FULL_BAND];
        match self.mode {
            StereometerMode::DotCloud => {
                out.extend(fading(points, ca).map(|(l, r, alpha)| dot(l, r, [cr, cg, cb, alpha])));
            }
            StereometerMode::Lissajous => {
                let Some((&(l, r), rest)) = points.split_first() else {
                    return;
                };
                let mut previous = (projection.project(l, r), [cr, cg, cb, 0.0]);
                out.extend(rest.iter().enumerate().map(|(i, &(l, r))| {
                    let alpha = ca * ((i + 1) as f32 / rest.len() as f32);
                    let next = (projection.project(l, r), [cr, cg, cb, alpha]);
                    let (point, color) = std::mem::replace(&mut previous, next);
                    line_instance(point, next.0, color, next.1, 1.5, clip)
                }));
            }
            StereometerMode::DotCloudBands => {
                let bands = &self.palette[slot::BANDS..];
                for (points, [r, g, b, a]) in self.points[1..].iter().zip(bands) {
                    out.extend(fading(points, *a).map(|(left, right, factor)| {
                        dot(left, right, [r * factor, g * factor, b * factor, 0.0])
                    }));
                }
            }
        }
    }

    fn add_correlation_vertices(
        &self,
        out: &mut Vec<SdfInstance>,
        alpha: &mut Vec<f32>,
        bounds: Rectangle,
        clip: ClipTransform,
    ) {
        let val_y = |value| amplitude_y(bounds, value);
        let center = val_y(0.0);
        let marker_h = (self.bounds.height / 128.0).clamp(1.0, 3.0) * 0.5;
        let y_min = bounds.y as i32;

        let (trails, palette) = (&self.trails, &self.palette);

        let quad =
            |y0, y1, color| quad_instance(bounds.x, y0, bounds.x + bounds.width, y1, clip, color);
        out.push(quad(
            bounds.y,
            bounds.y + bounds.height,
            palette[slot::CORR_BACKGROUND],
        ));
        for y in [val_y(1.0), center, val_y(-1.0)] {
            out.push(quad(y - 0.5, y + 0.5, palette[slot::CORR_CENTER]));
        }

        let mut draw_trail =
            |x: f32, width: f32, trail: &FixedTrail, positive: [f32; 4], negative: [f32; 4]| {
                let Some(&current) = trail.first() else {
                    return;
                };
                let inset = (width * 0.5).min(0.25);
                let (x0, x1) = (x + inset, x + width - inset);
                let color = |is_negative| if is_negative { negative } else { positive };
                trail.paint(alpha, bounds);
                for (index, &[top_alpha, bottom_alpha]) in alpha.array_windows().enumerate() {
                    if top_alpha > 0.0 || bottom_alpha > 0.0 {
                        let y0 = (y_min + index as i32) as f32;
                        let y1 = y0 + 1.0;
                        let top = rgba_scale_alpha(color(y0 > center), top_alpha);
                        let bottom = rgba_scale_alpha(color(y1 > center), bottom_alpha);
                        out.push(gradient_quad_instance(x0, y0, x1, y1, clip, top, bottom));
                    }
                }
                let y = val_y(current);
                let (top, bottom) = (y - marker_h, y + marker_h);
                out.push(quad_instance(
                    x0,
                    top,
                    x1,
                    bottom,
                    clip,
                    color(current < 0.0),
                ));
            };

        let full = &trails[FULL_BAND];
        if self.correlation_meter == CorrelationMeterMode::MultiBand {
            let color = rgba_scale_alpha(palette[slot::CORR_CENTER], 0.25);
            draw_trail(bounds.x, bounds.width, full, color, color);
            let width = bounds.width / BAND_COUNT as f32;
            for band in 0..BAND_COUNT {
                let (x, color) = (bounds.x + band as f32 * width, palette[slot::BANDS + band]);
                draw_trail(x, width, &trails[band + 1], color, color);
            }
        } else {
            let (positive, negative) = (palette[slot::CORR_POSITIVE], palette[slot::CORR_NEGATIVE]);
            draw_trail(bounds.x, bounds.width, full, positive, negative);
        }
    }
}

sdf_primitive!(
    StereometerParams,
    "Stereometer",
    layers |self, scratch| {
        (self.grid.id, Some(bounds_fingerprint(self.grid.revision, self.bounds))) => {
            self.add_grid_vertices(&mut scratch.instances);
        },
        (self.geometry.id, Some(bounds_fingerprint(self.geometry.revision, self.bounds))) => {
            let clip = ClipTransform::from_bounds(self.bounds);
            self.add_trace_vertices(&mut scratch.instances, clip);
            if let Some(meter) = self.meter {
                self.add_correlation_vertices(
                    &mut scratch.instances, &mut scratch.scalars, meter, clip,
                );
            }
        },
    }
);

#[cfg(test)]
mod tests {
    use super::*;
    use StereometerScale::{Linear, Scaled};

    #[test]
    fn sdf_shader_mirrors_the_scaled_curve() {
        use crate::visuals::render::common::{shader_constant, shader_module};
        let module = shader_module(include_str!("../render/shaders/sdf.wgsl"));
        for (name, value) in [
            ("SCALED_MODE_MIN_SQUARED", SCALED_MODE_MIN_SQUARED),
            (
                "SCALED_MODE_SATURATION_SQUARED",
                SCALED_MODE_SATURATION_SQUARED,
            ),
            ("SCALED_MODE_SCALE", SCALED_MODE_SCALE),
            ("SCALED_MODE_EXPONENT", SCALED_MODE_EXPONENT),
        ] {
            let mirrored = shader_constant(&module, name);
            assert_eq!(mirrored, wgpu::naga::Literal::F32(value), "{name}");
        }
    }

    const EPS: f32 = 1e-4;
    const BOUNDS: Rectangle = Rectangle {
        x: 0.0,
        y: 0.0,
        width: 200.0,
        height: 100.0,
    };
    const FULL_SCALE: [(f32, f32); 6] = [
        (-1.0, -1.0),
        (-1.0, 1.0),
        (1.0, -1.0),
        (1.0, 1.0),
        (1.0, 0.0),
        (0.0, 1.0),
    ];

    fn assert_close((ax, ay): (f32, f32), (bx, by): (f32, f32)) {
        assert!(
            (ax - bx).abs() <= EPS && (ay - by).abs() <= EPS,
            "({ax}, {ay}) != ({bx}, {by})"
        );
    }

    fn assert_inside((x, y): (f32, f32)) {
        assert!(
            (-EPS..=BOUNDS.width + EPS).contains(&x) && (-EPS..=BOUNDS.height + EPS).contains(&y),
            "({x}, {y}) outside {BOUNDS:?}"
        );
    }

    #[test]
    fn fixed_trail_is_newest_first_and_bounded() {
        let mut trail = FixedTrail::default();
        for value in 0..CORR_TRAIL_LEN + 2 {
            trail.advance(value as f32, 1);
        }
        assert_eq!(trail.len(), CORR_TRAIL_LEN);
        assert_eq!((trail[0], trail[CORR_TRAIL_LEN - 1]), (33.0, 2.0));
        trail.advance(40.0, 0);
        trail.advance(41.0, 2);
        assert_eq!(trail[..4], [41.0, 41.0, 40.0, 32.0]);
    }

    #[test]
    fn projection_centers_fits_and_flips() {
        for scale in [Linear, Scaled] {
            for rotation in -4_i8..=4 {
                for unipolar in [false, true] {
                    let normal = Projection::new(scale, rotation, false, unipolar, BOUNDS);
                    let flipped = Projection::new(scale, rotation, true, unipolar, BOUNDS);

                    for p in [normal, flipped] {
                        assert_close(p.project(0.0, 0.0), (p.cx, p.cy));
                        for (l, r) in FULL_SCALE {
                            assert_inside(p.project(l, r));
                        }
                    }

                    for (l, r) in [(-0.75, 0.25), (0.2, -0.9), (1.0, 0.0)] {
                        assert_close(flipped.project(l, r), normal.project(r, l));
                    }
                }
            }
        }
    }

    #[test]
    fn scaled_projection_matches_radial_definition() {
        let reference = |x: f32, y: f32| {
            let len = x.hypot(y);
            if len < f32::EPSILON {
                return (0.0, 0.0);
            }
            let radius = (len * 0.66834).powf(0.3).min(1.0);
            (x * radius / len, y * radius / len)
        };
        for x in -32..=32 {
            for y in -32..=32 {
                let point = (x as f32 / 16.0, y as f32 / 16.0);
                assert_close(scaled_point(point.0, point.1), reference(point.0, point.1));
            }
        }
    }

    #[test]
    fn unipolar_clip_rejects_hidden_segments_and_trims_crossings() {
        assert!(clip_segment_to_visible_unipolar_half((-1.0, 1.0), (1.0, 1.0)).is_none());

        for (input, expected) in [
            (((-1.0, -1.0), (1.0, 1.0)), ((-1.0, -1.0), (0.0, 0.0))),
            (((-1.0, 1.0), (1.0, -1.0)), ((0.0, 0.0), (1.0, -1.0))),
        ] {
            let got = clip_segment_to_visible_unipolar_half(input.0, input.1).unwrap();
            assert_close(got.0, expected.0);
            assert_close(got.1, expected.1);
        }
    }
}
