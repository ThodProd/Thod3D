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

const RING_SEGMENTS: usize = 72;

pub(crate) fn rotation_rings(camera: &Camera, rect: Rect, part: &Part) -> [Vec<Pos2>; 3] {
    let (lo, hi) = part.mesh.bounds();
    let center = add(scale(add(lo, hi), 0.5), part.pos);
    let size = sub(hi, lo);
    let mm_per_point = glam::Vec3::from(camera.drag(rect, Vec2::new(1., 0.))).length();
    std::array::from_fn(|axis| {
        let span = size[(axis + 1) % 3].hypot(size[(axis + 2) % 3]);
        let radius = (span * 0.48).clamp(mm_per_point * 29., mm_per_point * 96.);
        (0..=RING_SEGMENTS)
            .map(|i| {
                let angle = i as f32 * std::f32::consts::TAU / RING_SEGMENTS as f32;
                let (sin, cos) = angle.sin_cos();
                let mut p = center;
                p[(axis + 1) % 3] += radius * cos;
                p[(axis + 2) % 3] += radius * sin;
                camera.project(rect, p).0
            })
            .collect()
    })
}

pub(crate) fn rotation_hit(rings: &[Vec<Pos2>; 3], point: Pos2) -> Option<(usize, Vec2, f32)> {
    let mut best = None;
    let mut nearest = 7_f32;
    for (axis, ring) in rings.iter().enumerate() {
        for segment in ring.windows(2) {
            let edge = segment[1] - segment[0];
            let length = edge.length();
            if length < 0.5 { continue; }
            let direction = edge / length;
            let closest = segment[0] + direction * ((point - segment[0]).dot(direction).clamp(0., length));
            let distance = closest.distance(point);
            if distance <= nearest {
                nearest = distance;
                best = Some((axis, direction, (360. / RING_SEGMENTS as f32 / length).min(5.)));
            }
        }
    }
    best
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
