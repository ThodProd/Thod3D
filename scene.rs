use crate::{
    commands::{Face, Project, Units},
    geometry::{cross, dot},
    model::{normal, Part, V3},
    theme::Theme,
};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Stroke, Vec2};

pub struct Camera {
    pub center: V3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub ortho: bool,
}
impl Default for Camera {
    fn default() -> Self {
        Self {
            center: [0.; 3],
            yaw: 0.7,
            pitch: -0.55,
            distance: 180.,
            ortho: false,
        }
    }
}
pub fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] + b[i])
}
pub fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}
pub fn scale(v: V3, f: f32) -> V3 {
    v.map(|n| n * f)
}
impl Camera {
    pub fn reset(&mut self, project: &Project) {
        *self = Self::default();
        self.frame(project, false);
    }
    pub fn orbit(&mut self, delta: Vec2, invert_y: bool) {
        self.yaw = (self.yaw + delta.x * 0.008).rem_euclid(std::f32::consts::TAU);
        let vertical = if invert_y { delta.y } else { -delta.y };
        let pole = std::f32::consts::FRAC_PI_2;
        self.pitch = (self.pitch + vertical * 0.008).clamp(-pole, pole);
    }
    pub fn pan(&mut self, rect: Rect, delta: Vec2) {
        self.center = sub(self.center, self.drag(rect, delta));
    }
    fn axes(&self) -> (V3, V3, V3) {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        (
            [cy, -sy, 0.],
            [-sy * sp, -cy * sp, cp],
            [sy * cp, cy * cp, sp],
        )
    }
    fn focal(&self, rect: Rect) -> f32 {
        rect.height().min(rect.width()).max(1.) * 1.25
    }
    pub fn project(&self, rect: Rect, p: V3) -> (Pos2, f32) {
        let (right, up, forward) = self.axes();
        let rel = sub(p, self.center);
        let depth = self.distance + dot(rel, forward);
        let k = self.focal(rect)
            / if self.ortho {
                self.distance
            } else {
                depth.max(0.01)
            };
        (
            rect.center() + egui::vec2(dot(rel, right) * k, -dot(rel, up) * k),
            depth,
        )
    }
    pub fn ray(&self, rect: Rect, mouse: Pos2) -> (V3, V3) {
        let (right, up, forward) = self.axes();
        let screen = (mouse - rect.center()) / self.focal(rect);
        let offset = sub(scale(right, screen.x), scale(up, screen.y));
        let eye = sub(self.center, scale(forward, self.distance));
        if self.ortho {
            (add(eye, scale(offset, self.distance)), forward)
        } else {
            (eye, add(forward, offset))
        }
    }
    pub fn plane_point(&self, rect: Rect, mouse: Pos2, point: V3, normal: V3) -> Option<V3> {
        let (eye, ray) = self.ray(rect, mouse);
        let alignment = dot(ray, normal);
        if alignment.abs() < 1e-5 {
            return None;
        }
        let t = dot(sub(point, eye), normal) / alignment;
        (t.is_finite() && t > 0.).then(|| add(eye, scale(ray, t)))
    }
    pub fn bed_point(&self, rect: Rect, mouse: Pos2) -> Option<V3> {
        self.plane_point(rect, mouse, [0.; 3], [0., 0., 1.])
            .map(|[x, y, _]| [x, y, 0.])
    }
    pub fn drag(&self, rect: Rect, delta: Vec2) -> V3 {
        let (right, up, _) = self.axes();
        scale(
            sub(scale(right, delta.x), scale(up, delta.y)),
            self.distance / self.focal(rect),
        )
    }
    pub fn frame(&mut self, project: &Project, selection: bool) {
        let mut lower = [f32::INFINITY; 3];
        let mut upper = [f32::NEG_INFINITY; 3];
        for p in &project.parts {
            if project.is_visible(p) && (!selection || project.selection.contains(&p.id)) {
                let (lo, hi) = p.mesh.bounds();
                for i in 0..3 {
                    lower[i] = lower[i].min(lo[i] + p.pos[i]);
                    upper[i] = upper[i].max(hi[i] + p.pos[i]);
                }
            }
        }
        if lower[0].is_finite() {
            self.center = scale(add(lower, upper), 0.5);
            self.center[2] = self.center[2].max(0.);
            let span = sub(upper, lower);
            self.distance = (dot(span, span).sqrt() * 1.8).max(1.);
        }
    }
}
pub fn triangle_depth(origin: V3, ray: V3, tri: [V3; 3]) -> Option<f32> {
    triangle_depth_after(origin, ray, tri, 0.01)
}
pub fn triangle_depth_after(origin: V3, ray: V3, tri: [V3; 3], minimum: f32) -> Option<f32> {
    let a = sub(tri[1], tri[0]);
    let b = sub(tri[2], tri[0]);
    let h = cross(ray, b);
    let det = dot(a, h);
    if det.abs() < 1e-8 {
        return None;
    }
    let s = sub(origin, tri[0]);
    let u = dot(s, h) / det;
    let q = cross(s, a);
    let v = dot(ray, q) / det;
    let d = dot(b, q) / det;
    (u >= -1e-6 && v >= -1e-6 && u + v <= 1. + 1e-6 && d > minimum).then_some(d)
}
#[derive(Default)]
pub struct Picker {
    indexes: std::collections::HashMap<usize, crate::intersection::RayIndex>,
}

impl Picker {
    pub fn pick(
        &mut self,
        camera: &Camera,
        rect: Rect,
        mouse: Pos2,
        project: &Project,
    ) -> Option<Face> {
        let key = |p: &Part| std::sync::Arc::as_ptr(&p.mesh) as usize;
        self.indexes.retain(|&address, _| {
            project
                .parts
                .iter()
                .any(|p| project.is_visible(p) && key(p) == address)
        });
        let (origin, ray) = camera.ray(rect, mouse);
        let mut hit = None;
        let mut nearest = f32::INFINITY;
        for part in project.parts.iter().filter(|p| project.is_visible(p)) {
            let local = sub(origin, part.pos);
            let index = self
                .indexes
                .entry(key(part))
                .or_insert_with(|| crate::intersection::RayIndex::new(part.mesh.clone()));
            if let Some(triangle) = index.hit_triangle(local, ray, 0.01, &mut nearest) {
                hit = Some(Face {
                    id: part.id,
                    triangle,
                    point: add(local, scale(ray, nearest)),
                });
            }
        }
        hit
    }
}

pub struct Handle {
    pub axis: usize,
    pub side: i32,
    pub start: Pos2,
    pub end: Pos2,
    pub pixels_per_mm: Vec2,
}

pub fn handles(camera: &Camera, rect: Rect, part: &Part, offset: V3) -> Vec<Handle> {
    let (lo, hi) = part.mesh.bounds();
    let center = scale(add(lo, hi), 0.5);
    let world = add(part.pos, offset);
    let probe = (camera.distance * 0.03).max(0.001);
    let mut handles = Vec::new();
    for axis in 0..3 {
        for side in [-1, 1] {
            let mut origin = add(center, world);
            origin[axis] = world[axis] + if side > 0 { hi[axis] } else { lo[axis] };
            let mut tip = origin;
            tip[axis] += probe * side as f32;
            let (start, depth) = camera.project(rect, origin);
            let (end, end_depth) = camera.project(rect, tip);
            let displacement = end - start;
            if depth <= 0.01 || end_depth <= 0.01 || displacement.length() < 1.2 {
                continue;
            }
            handles.push(Handle {
                axis,
                side,
                start,
                end: start + displacement.normalized() * 32.,
                pixels_per_mm: displacement / (probe * side as f32),
            });
        }
    }
    handles
}

pub fn draw(
    painter: &egui::Painter,
    rect: Rect,
    project: &Project,
    theme: Theme,
    camera: &Camera,
    hit: Option<Face>,
    moving: Option<(u32, V3)>,
    gpu: Option<&crate::gpu::Renderer>,
    highlighted: Option<(u32, &[usize])>,
) {
    let units = project.units;
    let step = units.mm() * 10_f32.powf((camera.distance / (30. * units.mm())).log10().floor());
    let center = camera.center;
    let grid_start = (center[0] / step).floor() * step;
    let grid_left = (center[1] / step).floor() * step;
    for i in -20..=20 {
        let offset = i as f32 * step;
        let x = grid_start + offset;
        let y = grid_left + offset;
        for ends in [
            [
                [x, grid_left - 20. * step, 0.],
                [x, grid_left + 20. * step, 0.],
            ],
            [
                [grid_start - 20. * step, y, 0.],
                [grid_start + 20. * step, y, 0.],
            ],
        ] {
            let [a, b] = ends.map(|p| camera.project(rect, p));
            if a.1 > 0.01 && b.1 > 0.01 {
                painter.line_segment(
                    [a.0, b.0],
                    Stroke::new(
                        if i % 5 == 0 { 0.85 } else { 0.50_f32 },
                        theme
                            .border
                            .gamma_multiply(if i % 5 == 0 { 0.55 } else { 0.32 }),
                    ),
                );
            }
        }
    }
    rulers(
        painter, rect, theme, camera, step, grid_start, grid_left, units,
    );
    if let Some(gpu) = gpu {
        gpu.draw(
            painter,
            rect,
            project,
            theme,
            camera,
            hit,
            moving,
            highlighted,
        );
    } else {
        let mut faces = Vec::new();
        for p in project.parts.iter().filter(|p| project.is_visible(p)) {
            let selected = project.selection.contains(&p.id);
            let hovered = hit.is_some_and(|h| h.id == p.id);
            let base = if !p.support_for.is_empty() {
                Color32::from_rgb(218, 152, 76)
            } else if selected {
                theme.accent
            } else if hovered {
                Color32::from_rgb(104, 159, 210)
            } else if let Some([r, g, b]) = p.color {
                Color32::from_rgb(r, g, b)
            } else {
                Color32::from_rgb(153, 164, 181)
            };
            let pos = moving
                .filter(|m| m.0 == p.id)
                .map_or(p.pos, |m| add(p.pos, m.1));
            for (index, t) in p.mesh.tris.iter().enumerate() {
                let projected = t.map(|v| camera.project(rect, add(v, pos)));
                if projected.iter().any(|p| p.1 <= 0.01) {
                    continue;
                }
                let light = (0.48 + 0.52 * dot(normal(t), [-0.3, -0.45, 0.84]).abs()).min(1.);
                let active = highlighted.is_some_and(|(id, triangles)| {
                    id == p.id && triangles.binary_search(&index).is_ok()
                });
                let color = if active {
                    Color32::from_rgb(245, 182, 78)
                } else {
                    base.gamma_multiply(light)
                };
                faces.push((
                    projected.iter().map(|p| p.1).sum::<f32>(),
                    projected.map(|p| p.0),
                    color,
                ));
            }
        }
        faces.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        let mut mesh = egui::Mesh::default();
        for (_, screen, color) in faces {
            let index = mesh.vertices.len() as u32;
            for pos in screen {
                mesh.colored_vertex(pos, color);
            }
            mesh.add_triangle(index, index + 1, index + 2);
        }
        painter.add(egui::Shape::mesh(mesh));
    }
    if let Some(f) = project.face {
        if let Ok(p) = project.part(f.id) {
            if project.is_visible(p) {
                let px = camera.project(rect, add(f.point, p.pos)).0;
                painter.circle_filled(px, 4., Color32::from_rgb(245, 182, 78));
                painter.circle_stroke(px, 6., Stroke::new(1.0_f32, theme.text));
            }
        }
    }
    if let Some(point) = project.bed_target {
        let (center, depth) = camera.project(rect, point);
        if depth > 0.01 {
            painter.circle_stroke(center, 8., Stroke::new(1.5_f32, theme.accent));
            painter.line_segment(
                [center - egui::vec2(11., 0.), center + egui::vec2(11., 0.)],
                Stroke::new(1.5_f32, theme.accent),
            );
            painter.line_segment(
                [center - egui::vec2(0., 11.), center + egui::vec2(0., 11.)],
                Stroke::new(1.5_f32, theme.accent),
            );
        }
    }
    axis_triad(painter, camera, rect, theme);
    painter.text(
        rect.left_bottom() + egui::vec2(12., -8.),
        Align2::LEFT_BOTTOM,
        format!("Сетка {} {}", fmt_mm(step / units.mm()), units.label()),
        FontId::proportional(12.),
        theme.muted,
    );
}

pub(crate) const AXIS_COLORS: [Color32; 3] = [
    Color32::from_rgb(197, 68, 69),
    Color32::from_rgb(37, 138, 90),
    Color32::from_rgb(70, 120, 215),
];

pub(crate) struct RotationArcs {
    center: Pos2,
    radius: f32,
    directions: [f32; 3],
}

impl RotationArcs {
    const SECTORS: [f32; 3] = [-148., -32., 90.];
    const HALF_ARC: f32 = 24.;
    const AXES: [&'static str; 3] = ["X", "Y", "Z"];

    pub(crate) fn for_part(camera: &Camera, rect: Rect, part: &Part) -> Option<Self> {
        let (lo, hi) = part.mesh.bounds();
        let pivot = add(scale(add(lo, hi), 0.5), part.pos);
        let (projected, depth) = camera.project(rect, pivot);
        let available = rect.width().min(rect.height());
        if available < 100. || depth <= 0.01 || !rect.expand(8.).contains(projected) {
            return None;
        }
        let projected_size = glam::Vec3::from(sub(hi, lo)).length() * camera.focal(rect)
            / if camera.ortho { camera.distance } else { depth };
        let radius = (projected_size * 0.43 + 18.)
            .clamp(39., 85.)
            .min(available * 0.36);
        let safe = rect.shrink(radius + 12.);
        let center = egui::pos2(
            projected.x.clamp(safe.left(), safe.right()),
            projected.y.clamp(safe.top(), safe.bottom()),
        );
        let (_, ray) = camera.ray(rect, projected);
        let directions = ray.map(|value| if value < -0.10 { -1. } else { 1. });
        Some(Self {
            center,
            radius,
            directions,
        })
    }

    fn point(&self, degrees: f32) -> Pos2 {
        let (sin, cos) = degrees.to_radians().sin_cos();
        self.center + Vec2::new(cos, sin) * self.radius
    }

    pub(crate) fn hit(&self, pointer: Pos2) -> Option<usize> {
        let radial = pointer - self.center;
        if (radial.length() - self.radius).abs() > 10. {
            return None;
        }
        let angle = radial.y.atan2(radial.x).to_degrees();
        Self::SECTORS
            .iter()
            .position(|middle| rotation_delta(*middle, angle).abs() <= Self::HALF_ARC + 7.)
    }

    pub(crate) fn pivot(&self) -> Pos2 {
        self.center
    }

    pub(crate) fn direction(&self, axis: usize) -> f32 {
        self.directions[axis]
    }

    pub(crate) fn draw(
        &self,
        painter: &egui::Painter,
        theme: Theme,
        active: Option<usize>,
        degrees: Option<f32>,
    ) {
        const COLORS: [Color32; 3] = [
            Color32::from_rgb(246, 105, 111),
            Color32::from_rgb(99, 205, 152),
            Color32::from_rgb(107, 163, 248),
        ];
        for (axis, middle) in Self::SECTORS.into_iter().enumerate() {
            let chosen = active == Some(axis);
            let color =
                COLORS[axis].gamma_multiply(if active.is_none() || chosen { 1. } else { 0.64 });
            let direction = self.directions[axis];
            let positions = (0..=18)
                .map(|i| {
                    self.point(
                        middle + direction * (-Self::HALF_ARC + i as f32 * Self::HALF_ARC / 9.),
                    )
                })
                .collect::<Vec<_>>();
            let tip = positions[18];
            let tangent = (tip - positions[17]).normalized();
            let normal = Vec2::new(-tangent.y, tangent.x);
            let head = tip - tangent * 9.;
            painter.add(egui::Shape::line(
                positions.clone(),
                Stroke::new(5.5_f32, theme.scene),
            ));
            painter.add(egui::Shape::line(
                positions,
                Stroke::new(if chosen { 2.75_f32 } else { 1.7_f32 }, color),
            ));
            painter.add(egui::Shape::convex_polygon(
                vec![tip + tangent * 2., head + normal * 4., head - normal * 4.],
                color,
                Stroke::new(1.2_f32, theme.scene),
            ));
            let label = self.point(middle);
            painter.circle_filled(label, 9., if chosen { color } else { theme.panel });
            painter.circle_stroke(label, 9., Stroke::new(1.2_f32, color));
            painter.text(
                label,
                Align2::CENTER_CENTER,
                Self::AXES[axis],
                FontId::proportional(10.),
                if chosen {
                    Color32::from_rgb(19, 24, 32)
                } else {
                    color
                },
            );
        }
        if let Some((axis, degrees)) = active.zip(degrees) {
            let label = painter.layout_no_wrap(
                format!("{}  {degrees:+.1}°", Self::AXES[axis]),
                FontId::monospace(12.),
                theme.text,
            );
            let background = Rect::from_center_size(self.center, label.size() + Vec2::new(14., 8.));
            painter.rect_filled(background, 6., theme.panel);
            painter.galley(self.center - label.size() / 2., label, theme.text);
        }
    }
}

pub(crate) fn rotation_angle(pivot: Pos2, pointer: Pos2) -> Option<f32> {
    let relative = pointer - pivot;
    (relative.length_sq() >= 64.).then(|| relative.y.atan2(relative.x).to_degrees())
}

pub(crate) fn rotation_delta(before: f32, after: f32) -> f32 {
    (after - before + 180.).rem_euclid(360.) - 180.
}

/// Число в мм без хвостовых нулей: 12, 0.5, 0.005.
fn fmt_mm(v: f32) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-" || s == "-0" {
        "0".into()
    } else {
        s.into()
    }
}

/// Оси X/Y на столе и подписи делений в мм вдоль них.
fn rulers(
    painter: &egui::Painter,
    rect: Rect,
    theme: Theme,
    camera: &Camera,
    step: f32,
    start: f32,
    left: f32,
    units: Units,
) {
    let reach = 20. * step;
    let center = camera.center;
    for (a, b, color, visible) in [
        (
            [start - reach, 0., 0.],
            [start + reach, 0., 0.],
            AXIS_COLORS[0],
            left.abs() <= reach,
        ),
        (
            [0., left - reach, 0.],
            [0., left + reach, 0.],
            AXIS_COLORS[1],
            start.abs() <= reach,
        ),
    ] {
        let [pa, pb] = [a, b].map(|p| camera.project(rect, p));
        if visible && pa.1 > 0.01 && pb.1 > 0.01 {
            painter.line_segment(
                [pa.0, pb.0],
                Stroke::new(1.6_f32, color.gamma_multiply(0.85)),
            );
        }
    }
    // Подписи идут вдоль осей, а если оси далеко от центра вида — вдоль края сетки.
    let axis_y = if center[1].abs() < 12. * step {
        0.
    } else {
        left
    };
    let axis_x = if center[0].abs() < 12. * step {
        0.
    } else {
        start
    };
    for i in -20..=20 {
        if i % 5 != 0 {
            continue;
        }
        let x = start + i as f32 * step;
        let y = left + i as f32 * step;
        for (p, text) in [
            ([x, axis_y, 0.], fmt_mm(x / units.mm())),
            ([axis_x, y, 0.], fmt_mm(y / units.mm())),
        ] {
            let (pos, depth) = camera.project(rect, p);
            if depth > 0.01 && rect.contains(pos) {
                painter.text(
                    pos + egui::vec2(0., 8.),
                    Align2::CENTER_TOP,
                    text,
                    FontId::proportional(10.),
                    theme.muted,
                );
            }
        }
    }
}

/// Маленький индикатор осей в правом нижнем углу: X красная, Y зелёная, Z синяя (вверх).
fn axis_triad(painter: &egui::Painter, camera: &Camera, rect: Rect, theme: Theme) {
    let (right, up, _) = camera.axes();
    let origin = rect.right_bottom() + egui::vec2(-58., -54.);
    for (k, name) in ["X", "Y", "Z"].into_iter().enumerate() {
        let mut axis = [0.; 3];
        axis[k] = 1.;
        let d = egui::vec2(dot(axis, right), -dot(axis, up)) * 30.;
        painter.line_segment([origin, origin + d], Stroke::new(2.2_f32, AXIS_COLORS[k]));
        painter.text(
            origin + d + d.normalized() * 9.,
            Align2::CENTER_CENTER,
            name,
            FontId::proportional(12.),
            AXIS_COLORS[k],
        );
    }
    painter.circle_filled(origin, 2.5, theme.text);
}

pub fn view_projection(camera: &Camera, rect: Rect) -> [[f32; 4]; 4] {
    let (right, up, forward) = camera.axes();
    let focal = camera.focal(rect);
    let (sx, sy) = (
        2. * focal / rect.width().max(1.),
        2. * focal / rect.height().max(1.),
    );
    let eye = sub(camera.center, scale(forward, camera.distance));
    let near = (camera.distance * 0.0001).max(0.001);
    let far = (camera.distance * 100.).max(1000.);
    let az = (far + near) / (far - near);
    let bz = -2. * near * far / (far - near);
    let z = -dot(forward, eye);
    let (az, bz, w) = if camera.ortho {
        (
            2. / (far - near),
            -(far + near) / (far - near),
            [0., 0., 0., 1.],
        )
    } else {
        (az, bz, [forward[0], forward[1], forward[2], z])
    };
    let scale = if camera.ortho {
        1. / camera.distance
    } else {
        1.
    };
    let r = scale * sx;
    let u = scale * sy;
    let rows = [
        [
            r * right[0],
            r * right[1],
            r * right[2],
            -r * dot(right, eye),
        ],
        [u * up[0], u * up[1], u * up[2], -u * dot(up, eye)],
        [
            az * forward[0],
            az * forward[1],
            az * forward[2],
            az * z + bz,
        ],
        w,
    ];
    std::array::from_fn(|column| std::array::from_fn(|row| rows[row][column]))
}

#[cfg(test)]
mod rotation_control_tests {
    use super::*;

    #[test]
    fn arrows_have_separate_hit_regions_and_rotation_wraps_at_half_turn() {
        let arcs = RotationArcs {
            center: Pos2::new(150., 150.),
            radius: 60.,
            directions: [1., -1., 1.],
        };
        for (axis, middle) in RotationArcs::SECTORS.into_iter().enumerate() {
            assert_eq!(arcs.hit(arcs.point(middle)), Some(axis));
        }
        assert_eq!(arcs.hit(arcs.point(30.)), None);
        assert_eq!(arcs.hit(arcs.pivot()), None);
        assert_eq!(rotation_delta(179., -177.), 4.);
        assert_eq!(rotation_delta(-177., 179.), -4.);
    }
}
