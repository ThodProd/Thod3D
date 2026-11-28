use crate::{
    geometry::{self, Profile, ProfileCut},
    model::{axis_rotation, mat_vec, normal, Part, V3},
    scene::{self, Camera},
    theme::Theme,
};
use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Circle,
    Ellipse,
    Square,
    Rectangle,
    Rounded,
    Polygon,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    Through,
    Blind,
    RemainingMm,
    RemainingPercent,
    Next,
    Opposite,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorPlane {
    Object(usize),
    World(usize),
    Surface,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorMode {
    Placement,
    Copy,
    Linked,
    Once,
}

#[derive(Clone, Copy)]
pub struct Placement {
    pub point: V3,
    pub inward: V3,
}

impl Placement {
    pub fn new(part: &Part, triangle: usize, point: V3) -> Option<Self> {
        let inward = normal(part.mesh.tris.get(triangle)?).map(|v| -v);
        geometry::unit(inward).ok()?;
        Some(Self { point, inward })
    }
}

#[derive(Clone)]
pub struct CutTool {
    pub shape: Shape,
    pub width: f32,
    pub height: f32,
    pub radius: f32,
    pub rotation: V3,
    pub gizmo: Gizmo,
    pub depth: Depth,
    pub distance: f32,
    pub remaining_mm: f32,
    pub remaining_percent: f32,
    pub proportional: bool,
    pub mirror_plane: Option<MirrorPlane>,
    pub mirror_mode: MirrorMode,
    pub snap_step: f32,
    pub snap_radius: f32,
    pub snap_geometry: bool,
    pub snap_enabled: bool,
    pub snap: Option<Snap>,
    pub contour: Vec<[f32; 2]>,
    pub placement: Option<Placement>,
    pub pull: Option<geometry::Pull>,
    pub sketch: Sketch,
    pub selected_vertex: Option<usize>,
    pub smooth: bool,
    drag: Option<(Pos2, DragStart)>,
}

#[derive(Clone, Copy)]
struct DragStart {
    handle: Handle,
    placement: Placement,
    size: [f32; 2],
    rotation: V3,
    distance: f32,
    screen_axis: Vec2,
}

#[derive(Clone, Copy)]
pub struct Snap {
    pub from: V3,
    pub target: V3,
    pub name: &'static str,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Sketch {
    #[default]
    Edit,
    Insert,
    Draw,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Gizmo {
    Move,
    Rotate,
    #[default]
    Both,
}

#[derive(Clone, Copy, PartialEq)]
enum Handle {
    Center,
    Size(i8, i8),
    MoveAxis(usize),
    RotateAxis(usize),
    Vertex(usize),
    Pull,
}
pub fn shape_tile(
    ui: &mut egui::Ui,
    shape: Shape,
    selected: bool,
    palette: Theme,
    label: &str,
) -> egui::Response {
    let response = ui
        .add_sized([34., 34.], egui::Button::new("").selected(selected))
        .on_hover_text(label);
    let stroke = Stroke::new(
        1.6_f32,
        if selected {
            palette.accent
        } else {
            palette.text
        },
    );
    let painter = ui.painter();
    let p = response.rect.center();
    match shape {
        Shape::Circle => {
            painter.circle_stroke(p, 8., stroke);
        }
        Shape::Ellipse => {
            painter.add(egui::Shape::ellipse_stroke(p, egui::vec2(11., 6.), stroke));
        }
        Shape::Square | Shape::Rectangle | Shape::Rounded => {
            let (w, h) = if shape == Shape::Square {
                (15., 15.)
            } else {
                (20., 13.)
            };
            painter.rect_stroke(
                Rect::from_center_size(p, egui::vec2(w, h)),
                if shape == Shape::Rounded { 4. } else { 0. },
                stroke,
            );
        }
        Shape::Polygon => {
            let points = [(0., -9.), (10., -3.), (6., 8.), (-8., 7.), (-11., -3.)]
                .map(|(x, y)| p + egui::vec2(x, y));
            painter.add(egui::Shape::closed_line(points.to_vec(), stroke));
        }
    }
    response
}

pub fn section_diagram(
    ui: &mut egui::Ui,
    palette: Theme,
    title: &str,
    fraction: f32,
    slope: f32,
    through: bool,
    slice: bool,
) {
    use egui::{Align2, FontId};
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 104.), egui::Sense::hover());
    let pen = ui.painter_at(rect);
    pen.rect_filled(rect, 8., palette.field);
    let center = rect.center_top() + egui::vec2(0., 38.);
    let stock = Rect::from_center_size(
        center + egui::vec2(0., 25.),
        egui::vec2((rect.width() - 46.).max(52.), 50.),
    );
    pen.rect_filled(stock, 3., palette.accent.gamma_multiply(0.18));
    pen.rect_stroke(
        stock,
        3.,
        Stroke::new(1_f32, palette.accent.gamma_multiply(0.70)),
    );
    let y = stock.top() + fraction.clamp(0.1, 1.) * stock.height();
    let color = Color32::from_rgb(25, 163, 161);
    let a = egui::pos2(stock.center().x - 13., y - slope);
    let b = egui::pos2(stock.center().x + 13., y + slope);
    if !slice {
        pen.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(a.x, stock.top() - 5.),
                egui::pos2(b.x, stock.top() - 5.),
                b,
                a,
            ],
            palette.field,
            Stroke::new(1.5_f32, color),
        ));
    } else {
        pen.line_segment(
            [
                egui::pos2(stock.left(), y - slope),
                egui::pos2(stock.right(), y + slope),
            ],
            Stroke::new(2_f32, color),
        );
    }
    let x = stock.right() + 9.;
    pen.arrow(
        egui::pos2(x, stock.top() - 4.),
        egui::vec2(0., (y - stock.top()) + if through { 8. } else { 4. }),
        Stroke::new(1.4_f32, color),
    );
    pen.text(
        rect.center_top() + egui::vec2(0., 13.),
        Align2::CENTER_CENTER,
        title,
        FontId::proportional(12.),
        palette.text,
    );
}

pub fn profile_diagram(
    ui: &mut egui::Ui,
    tool: &CutTool,
    palette: Theme,
    units: crate::commands::Units,
) {
    use egui::{Align2, FontId};
    let Ok(cut) = tool.profile() else { return };
    let Ok(profile) = cut.profile.contour() else {
        return;
    };
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 118.), egui::Sense::hover());
    let pen = ui.painter_at(rect);
    pen.rect_filled(rect, 8., palette.field);
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    for p in &profile {
        for i in 0..2 {
            min[i] = min[i].min(p[i]);
            max[i] = max[i].max(p[i]);
        }
    }
    let [width, height] = std::array::from_fn(|i| (max[i] - min[i]) as f32);
    let ratio = ((rect.width() - 72.) / width.max(0.001)).min(60. / height.max(0.001));
    let center = rect.center() + egui::vec2(-14., -7.);
    let px = |p: [f64; 2]| {
        center
            + egui::vec2(
                (p[0] - (min[0] + max[0]) * 0.5) as f32 * ratio,
                -(p[1] - (min[1] + max[1]) * 0.5) as f32 * ratio,
            )
    };
    pen.add(egui::Shape::closed_line(
        profile.into_iter().map(px).collect(),
        Stroke::new(2_f32, palette.accent),
    ));
    let half = egui::vec2(width * ratio * 0.5, height * ratio * 0.5);
    let y = center.y + half.y + 11.;
    let x = center.x + half.x + 13.;
    let ink = Stroke::new(1.3_f32, palette.muted);
    for (start, end) in [
        (
            egui::pos2(center.x - half.x, y),
            egui::pos2(center.x + half.x, y),
        ),
        (
            egui::pos2(x, center.y - half.y),
            egui::pos2(x, center.y + half.y),
        ),
    ]
    .into_iter()
    .take(if tool.equal_sides() { 1 } else { 2 })
    {
        let delta = end - start;
        pen.arrow(start + delta * 0.5, delta * 0.5, ink);
        pen.arrow(start + delta * 0.5, -delta * 0.5, ink);
    }
    pen.text(
        egui::pos2(center.x, y + 4.),
        Align2::CENTER_TOP,
        format!(
            "{}{:.3} {}",
            if tool.shape == Shape::Circle {
                "⌀ "
            } else {
                ""
            },
            width / units.mm(),
            units.label()
        ),
        FontId::proportional(11.),
        palette.text,
    );
    if !tool.equal_sides() {
        pen.text(
            egui::pos2(x + 4., center.y),
            Align2::LEFT_CENTER,
            format!("{:.3}", height / units.mm()),
            FontId::proportional(11.),
            palette.text,
        );
    }
}

impl Default for CutTool {
    fn default() -> Self {
        Self {
            shape: Shape::Circle,
            width: 8.,
            height: 5.,
            radius: 1.,
            rotation: [0.; 3],
            gizmo: Gizmo::Both,
            depth: Depth::Through,
            distance: 3.,
            remaining_mm: 0.5,
            remaining_percent: 10.,
            proportional: false,
            mirror_plane: None,
            mirror_mode: MirrorMode::Copy,
            snap_step: 0.,
            snap_radius: 12.,
            snap_geometry: false,
            snap_enabled: true,
            snap: None,
            contour: vec![[-5., -3.], [5., -3.], [0., 3.]],
            placement: None,
            pull: None,
            sketch: Sketch::Edit,
            selected_vertex: None,
            smooth: false,
            drag: None,
        }
    }
}

impl CutTool {
    pub fn snap_is_active(&self) -> bool {
        self.snap_enabled && (self.snap_geometry || self.snap_step > 0.)
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    fn equal_sides(&self) -> bool {
        self.shape == Shape::Circle || self.shape == Shape::Square && self.proportional
    }

    pub fn sizes(&self) -> [f32; 2] {
        if self.shape == Shape::Polygon && !self.contour.is_empty() {
            return std::array::from_fn(|axis| {
                let (lo, hi) = self
                    .contour
                    .iter()
                    .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), point| {
                        (lo.min(point[axis]), hi.max(point[axis]))
                    });
                (hi - lo).max(0.01)
            });
        }
        [
            self.width,
            if self.equal_sides() {
                self.width
            } else {
                self.height
            },
        ]
    }

    pub fn profile(&self) -> anyhow::Result<ProfileCut> {
        let [width, height] = self.sizes();
        let profile = match self.shape {
            Shape::Circle | Shape::Ellipse => Profile::Ellipse { width, height },
            Shape::Square | Shape::Rectangle | Shape::Rounded => Profile::Rectangle {
                width,
                height,
                radius: if self.shape == Shape::Rounded {
                    self.radius
                } else {
                    0.
                },
            },
            Shape::Polygon => Profile::Polygon {
                points: self.profile_points(),
            },
        };
        profile.contour()?;
        Ok(ProfileCut {
            profile,
            angle: 0.,
            pull: self.pull.clone(),
        })
    }

    fn basis(inward: V3, rotation: V3) -> anyhow::Result<[V3; 3]> {
        let mut basis = geometry::cut_axes(inward, 0.)?;
        for (axis, degrees) in rotation.into_iter().enumerate() {
            anyhow::ensure!(degrees.is_finite(), "Некорректный угол");
            let matrix = axis_rotation(axis, degrees);
            basis = basis.map(|direction| mat_vec(&matrix, direction));
        }
        Ok(basis)
    }

    fn rotation_axis(rotation: V3, axis: usize) -> V3 {
        let mut direction = std::array::from_fn(|i| if i == axis { 1. } else { 0. });
        for (i, degrees) in rotation.into_iter().enumerate().skip(axis + 1) {
            direction = mat_vec(&axis_rotation(i, degrees), direction);
        }
        direction
    }

    pub fn oriented(&self, mut place: Placement) -> anyhow::Result<(Placement, ProfileCut)> {
        let [u, _, inward] = Self::basis(place.inward, self.rotation)?;
        let [reference_u, reference_v, _] = geometry::cut_axes(inward, 0.)?;
        let mut cut = self.profile()?;
        cut.angle = geometry::dot(u, reference_v)
            .atan2(geometry::dot(u, reference_u))
            .to_degrees();
        place.inward = inward;
        Ok((place, cut))
    }

    fn profile_points(&self) -> Vec<[f64; 2]> {
        let points: Vec<_> = self.contour.iter().map(|p| p.map(f64::from)).collect();
        if !self.smooth || points.len() < 3 {
            return points;
        }
        let count = points.len();
        let steps = (1024 / count).clamp(1, 8);
        (0..count)
            .flat_map(|i| {
                let [p, a, b, q] = [i + count - 1, i, i + 1, i + 2].map(|k| points[k % count]);
                (0..steps).map(move |j| {
                    let t = j as f64 / steps as f64;
                    std::array::from_fn(|k| {
                        0.5 * ((2. * a[k])
                            + (-p[k] + b[k]) * t
                            + (2. * p[k] - 5. * a[k] + 4. * b[k] - q[k]) * t * t
                            + (-p[k] + 3. * a[k] - 3. * b[k] + q[k]) * t * t * t)
                    })
                })
            })
            .collect()
    }

    pub fn select_shape(&mut self, shape: Shape) {
        if matches!(shape, Shape::Square | Shape::Circle) || self.shape == Shape::Circle {
            self.height = self.width;
        }
        self.shape = shape;
        self.selected_vertex = None;
        self.sketch = Sketch::Edit;
    }

    pub fn start_sketch(&mut self) {
        self.select_shape(Shape::Polygon);
        self.sketch = Sketch::Draw;
        self.contour.clear();
    }

    pub fn remove_vertex(&mut self) -> bool {
        if let Some(index) = self
            .selected_vertex
            .take()
            .filter(|_| self.contour.len() > 3)
        {
            if index < self.contour.len() {
                self.contour.remove(index);
                return true;
            }
        }
        false
    }

    pub fn place_vertex(&mut self, part: &Part, camera: &Camera, rect: Rect, mouse: Pos2) -> bool {
        let Some(place) = self.placement else {
            return false;
        };
        if self.sketch == Sketch::Edit {
            return false;
        }
        let Ok([u, v, n]) = Self::basis(place.inward, self.rotation) else {
            return false;
        };
        let origin = scene::add(part.pos, place.point);
        let Some(point) = camera.plane_point(rect, mouse, origin, n) else {
            return false;
        };
        let offset = scene::sub(point, origin);
        let local = [geometry::dot(offset, u), geometry::dot(offset, v)];
        let project = |[x, y]: [f32; 2]| {
            camera
                .project(
                    rect,
                    std::array::from_fn(|i| origin[i] + u[i] * x + v[i] * y),
                )
                .0
        };
        if self.sketch == Sketch::Draw {
            if self.contour.len() >= 3 && project(self.contour[0]).distance(mouse) < 12. {
                self.sketch = Sketch::Edit;
            } else if self.contour.len() < 1024 {
                self.contour.push(local);
            }
            return true;
        }
        let points = if self.shape == Shape::Polygon {
            self.contour.clone()
        } else {
            let Ok(points) = self.profile().and_then(|cut| cut.profile.contour()) else {
                return false;
            };
            points.into_iter().map(|p| p.map(|p| p as f32)).collect()
        };
        if points.len() >= 1024 {
            return true;
        }
        let nearest = (0..points.len())
            .filter_map(|i| {
                let a = egui::vec2(points[i][0], points[i][1]);
                let b = points[(i + 1) % points.len()];
                let direction = egui::vec2(b[0], b[1]) - a;
                if direction.length_sq() < 1e-8 {
                    return None;
                }
                let t = ((egui::vec2(local[0], local[1]) - a).dot(direction)
                    / direction.length_sq())
                .clamp(0.001, 0.999);
                let p = a + t * direction;
                let p = [p.x, p.y];
                Some((project(p).distance(mouse), i + 1, p))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((distance, index, point)) = nearest.filter(|entry| entry.0 < 16.) {
            let _ = distance;
            self.shape = Shape::Polygon;
            self.contour = points;
            self.sketch = Sketch::Edit;
            self.contour.insert(index, point);
            self.selected_vertex = Some(index);
            self.sketch = Sketch::Edit;
        }
        true
    }

    pub fn cut_depth(&self, part: &Part, place: Placement) -> anyhow::Result<Option<f32>> {
        let depth = match self.depth {
            Depth::Through | Depth::RemainingMm | Depth::RemainingPercent | Depth::Opposite => {
                return Ok(None);
            }
            Depth::Blind => self.distance,
            Depth::Next => {
                let crossings = part
                    .mesh
                    .tris
                    .iter()
                    .filter_map(|tri| scene::triangle_depth(place.point, place.inward, *tri))
                    .filter(|t| *t > 0.001);
                let distance = crossings.reduce(f32::min);
                distance.ok_or(geometry::MissedCut("На оси выреза нет второй поверхности"))? + 0.01
            }
            Depth::Center => {
                let (lo, hi) = part.mesh.bounds();
                let center = scene::scale(scene::add(lo, hi), 0.5);
                geometry::dot(scene::sub(center, place.point), place.inward) + self.distance
            }
        };
        anyhow::ensure!(
            depth.is_finite() && depth > 0.,
            "Глубина должна быть положительной"
        );
        Ok(Some(depth))
    }

    pub fn limit(&self) -> Option<geometry::CutLimit> {
        match self.depth {
            Depth::RemainingMm => Some(geometry::CutLimit::RemainingMm(self.remaining_mm)),
            Depth::RemainingPercent => {
                Some(geometry::CutLimit::RemainingPercent(self.remaining_percent))
            }
            Depth::Opposite => Some(geometry::CutLimit::ToOpposite),
            _ => None,
        }
    }

    pub fn set_size(&mut self, axis: usize, size: f32) {
        let size = size.clamp(0.01, 1e6);
        if self.shape == Shape::Polygon {
            let factor = size / self.sizes()[axis];
            for point in &mut self.contour {
                if self.proportional {
                    *point = point.map(|v| v * factor);
                } else {
                    point[axis] *= factor;
                }
            }
            return;
        }
        if self.equal_sides() {
            self.width = size;
            self.height = size;
        } else if axis == 0 {
            if self.proportional {
                self.height = (self.height * size / self.width).clamp(0.01, 1e6);
            }
            self.width = size;
        } else {
            if self.proportional {
                self.width = (self.width * size / self.height).clamp(0.01, 1e6);
            }
            self.height = size;
        }
        if self.shape == Shape::Square && (self.width - self.height).abs() > 1e-5 {
            self.shape = Shape::Rectangle;
        }
        self.radius = self.radius.min(self.width.min(self.height) * 0.5);
    }

    pub fn reset_parameters(&mut self) {
        *self = Self {
            placement: self.placement,
            shape: self.shape,
            snap_step: self.snap_step,
            snap_radius: self.snap_radius,
            snap_geometry: self.snap_geometry,
            snap_enabled: self.snap_enabled,
            mirror_plane: self.mirror_plane,
            mirror_mode: self.mirror_mode,
            gizmo: self.gizmo,
            pull: self.pull.as_ref().map(|_| geometry::Pull {
                distance: 3.,
                symmetric: false,
                taper: 0.,
            }),
            ..Self::default()
        };
        if self.shape == Shape::Square {
            self.height = self.width;
        }
    }

    pub fn mirrored(
        &self,
        part: &Part,
        place: Placement,
        plane: MirrorPlane,
    ) -> anyhow::Result<(Placement, ProfileCut, V3)> {
        let (origin, normal) = self.mirror_frame(part, place, plane);
        let reflect = |vector| {
            scene::sub(
                vector,
                scene::scale(normal, 2. * geometry::dot(vector, normal)),
            )
        };
        let point = scene::add(origin, reflect(scene::sub(place.point, origin)));
        let ([old_u, _, old_inward], cut) =
            (Self::basis(place.inward, self.rotation)?, self.profile()?);
        let inward = reflect(old_inward);
        let [u, v, _] = geometry::cut_axes(inward, 0.)?;
        let reflected = reflect(old_u);
        let angle = geometry::dot(reflected, v)
            .atan2(geometry::dot(reflected, u))
            .to_degrees();
        Ok((
            Placement { point, inward },
            cut.reflected(angle),
            reflect(place.inward),
        ))
    }

    fn mirror_frame(&self, part: &Part, place: Placement, plane: MirrorPlane) -> (V3, V3) {
        let (lo, hi) = part.mesh.bounds();
        let center = scene::scale(scene::add(lo, hi), 0.5);
        let normal = |axis| std::array::from_fn(|i| if i == axis { 1. } else { 0. });
        match plane {
            MirrorPlane::Object(axis) => (center, normal(axis)),
            MirrorPlane::World(axis) => {
                let mut origin = center;
                origin[axis] = -part.pos[axis];
                (origin, normal(axis))
            }
            MirrorPlane::Surface => (place.point, place.inward),
        }
    }

    pub fn constrain(&self, part: &Part, mut place: Placement) -> Placement {
        let Some(plane) = self
            .mirror_plane
            .filter(|_| self.mirror_mode == MirrorMode::Placement)
        else {
            return place;
        };
        let (origin, normal) = self.mirror_frame(part, place, plane);
        let tangent = scene::sub(
            normal,
            scene::scale(place.inward, geometry::dot(normal, place.inward)),
        );
        let squared = geometry::dot(tangent, tangent);
        if squared > 1e-6 {
            let offset = geometry::dot(scene::sub(place.point, origin), normal);
            place.point = scene::sub(place.point, scene::scale(tangent, offset / squared));
        }
        place
    }

    fn guide_mirror_plane(
        &self,
        painter: &egui::Painter,
        camera: &Camera,
        rect: Rect,
        part: &Part,
        place: Placement,
        plane: MirrorPlane,
        color: Color32,
    ) {
        let (origin, normal) = self.mirror_frame(part, place, plane);
        let Ok([u, v, _]) = geometry::cut_axes(normal, 0.) else {
            return;
        };
        let size = part.mesh.size();
        let reach = geometry::dot(size, size).sqrt() * 0.45;
        let corners = [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]].map(|[x, y]| {
            let world = scene::add(
                scene::add(part.pos, origin),
                scene::add(scene::scale(u, x * reach), scene::scale(v, y * reach)),
            );
            camera.project(rect, world)
        });
        if corners.iter().all(|&(_, z)| z > 0.01) {
            painter.add(egui::Shape::convex_polygon(
                corners.iter().map(|&(point, _)| point).collect(),
                color.gamma_multiply(0.10),
                Stroke::new(1_f32, color.gamma_multiply(0.5)),
            ));
        }
    }

    pub fn guide(
        &self,
        painter: &egui::Painter,
        camera: &Camera,
        rect: Rect,
        part: &Part,
        place: Placement,
        color: Color32,
    ) {
        let place = self.constrain(part, place);
        let Ok((oriented, profile)) = self.oriented(place) else {
            return;
        };
        self.guide_profile(painter, camera, rect, part, oriented, &profile, color);
        if let Some(plane) = self.mirror_plane {
            self.guide_mirror_plane(painter, camera, rect, part, place, plane, color);
            if let Some((mirror, profile, _)) = (self.mirror_mode != MirrorMode::Placement)
                .then(|| self.mirrored(part, place, plane).ok())
                .flatten()
            {
                self.guide_profile(
                    painter,
                    camera,
                    rect,
                    part,
                    mirror,
                    &profile,
                    color.gamma_multiply(0.65),
                );
            }
        }
    }

    fn guide_profile(
        &self,
        painter: &egui::Painter,
        camera: &Camera,
        rect: Rect,
        part: &Part,
        place: Placement,
        profile: &ProfileCut,
        color: Color32,
    ) {
        let Ok([u, v, n]) = geometry::cut_axes(place.inward, profile.angle) else {
            return;
        };
        let Ok(contour) = profile.profile.contour() else {
            return;
        };
        let center = scene::add(part.pos, place.point);
        let ring = |depth, taper: [f64; 2]| {
            contour
                .iter()
                .map(|&[x, y]| {
                    let p = std::array::from_fn(|i| {
                        center[i]
                            + u[i] * (x * taper[0]) as f32
                            + v[i] * (y * taper[1]) as f32
                            + n[i] * depth
                    });
                    camera.project(rect, p)
                })
                .collect::<Vec<_>>()
        };
        let front = ring(0., [1.; 2]);
        if front.iter().all(|&(_, z)| z > 0.01) {
            let front_points: Vec<_> = front.iter().map(|&(p, _)| p).collect();
            painter.add(egui::Shape::closed_line(
                front_points,
                Stroke::new(2_f32, color),
            ));
        }
        let (end, taper) = if let Some(pull) = &profile.pull {
            let end = -pull.distance * if pull.symmetric { 0.5 } else { 1. };
            let inset = f64::from(end.abs()) * f64::from(pull.taper).to_radians().tan();
            (
                end,
                std::array::from_fn(|i| {
                    let radius = contour.iter().map(|p| p[i].abs()).fold(0., f64::max);
                    (1. - inset / radius).max(0.001)
                }),
            )
        } else {
            let Ok(depth) = self.cut_depth(part, place) else {
                return;
            };
            if self.limit().is_some() {
                return; // The worker preview shows the resolved cut on the actual mesh.
            }
            let Ok((_, end)) = geometry::cut_range(&part.mesh, place.point, n, depth) else {
                return;
            };
            (end, [1.; 2])
        };
        let back = ring(end, taper);
        if front.iter().chain(&back).any(|&(_, z)| z <= 0.01) {
            return;
        }
        let thin = Stroke::new(1_f32, color.gamma_multiply(0.65));
        if profile.pull.is_some() {
            for i in 0..back.len() {
                let j = (i + 1) % back.len();
                painter.add(egui::Shape::convex_polygon(
                    vec![front[i].0, front[j].0, back[j].0, back[i].0],
                    color.gamma_multiply(0.16),
                    Stroke::NONE,
                ));
            }
        }
        for i in (0..contour.len()).step_by((contour.len() / 4).max(1)) {
            painter.line_segment([front[i].0, back[i].0], thin);
        }
        painter.add(egui::Shape::closed_line(
            back.iter().map(|&(p, _)| p).collect(),
            thin,
        ));
        let start = camera.project(rect, center).0;
        let end = camera
            .project(rect, scene::add(center, scene::scale(n, end)))
            .0;
        painter.arrow(start, end - start, Stroke::new(1.5_f32, color));
    }

    fn gizmo_handles(
        &self,
        painter: &egui::Painter,
        camera: &Camera,
        rect: Rect,
        center: V3,
        handles: &mut Vec<(Handle, Pos2, Vec2)>,
    ) {
        let (origin, depth) = camera.project(rect, center);
        let right = camera.drag(rect, egui::vec2(1., 0.));
        let pixel_per_mm = camera
            .project(rect, scene::add(center, right))
            .0
            .distance(origin)
            / geometry::dot(right, right).sqrt();
        if depth <= 0.01 || !pixel_per_mm.is_finite() || pixel_per_mm <= 0. {
            return;
        }
        for (axis, (label, color)) in [
            ("X", Color32::from_rgb(242, 105, 100)),
            ("Y", Color32::from_rgb(101, 213, 141)),
            ("Z", Color32::from_rgb(99, 173, 250)),
        ]
        .into_iter()
        .enumerate()
        {
            let stroke = Stroke::new(2_f32, color);
            let unit = std::array::from_fn(|i| if i == axis { 1. } else { 0. });
            if self.gizmo != Gizmo::Rotate {
                let projected = camera.project(rect, scene::add(center, unit)).0 - origin;
                let screen_axis = if projected.length() >= pixel_per_mm * 0.12 {
                    projected
                } else {
                    [
                        egui::vec2(1., 0.55),
                        egui::vec2(-1., 0.55),
                        egui::vec2(0., -1.),
                    ][axis]
                        .normalized()
                        * pixel_per_mm
                };
                let direction = screen_axis.normalized();
                let tip = origin + direction * 53.;
                painter.arrow(origin + direction * 13., direction * 40., stroke);
                painter.text(
                    tip + direction * 10.,
                    egui::Align2::CENTER_CENTER,
                    label,
                    egui::FontId::proportional(12.),
                    color,
                );
                handles.push((Handle::MoveAxis(axis), tip, screen_axis));
            }
            if self.gizmo != Gizmo::Move {
                let direction = Self::rotation_axis(self.rotation, axis);
                let Ok([u, v, _]) = geometry::cut_axes(direction, 0.) else {
                    continue;
                };
                let radius = (69. + axis as f32 * 10.) / pixel_per_mm;
                let start_angle = [-0.8_f32, 0.55, 2.55][axis];
                let mut arc: Vec<_> = (0..=24)
                    .map(|step| {
                        let angle = start_angle + (step as f32 / 24.) * 1.35;
                        let (s, c) = angle.sin_cos();
                        let point = scene::add(
                            center,
                            scene::add(scene::scale(u, c * radius), scene::scale(v, s * radius)),
                        );
                        camera.project(rect, point).0
                    })
                    .collect();
                let screen_only = arc[0].distance(arc[24]) < 18. || arc[24].distance(origin) < 59.;
                if screen_only {
                    let screen_radius = 69. + axis as f32 * 10.;
                    for (step, point) in arc.iter_mut().enumerate() {
                        let angle = start_angle + step as f32 / 24. * 1.35;
                        *point = origin + egui::vec2(angle.cos(), angle.sin()) * screen_radius;
                    }
                }
                let tip = arc[24];
                let tangent = (tip - arc[23]).normalized();
                painter.add(egui::Shape::line(arc, stroke));
                painter.arrow(tip - tangent * 11., tangent * 11., stroke);
                painter.text(
                    tip + (tip - origin).normalized() * 11.,
                    egui::Align2::CENTER_CENTER,
                    label,
                    egui::FontId::proportional(12.),
                    color,
                );
                handles.push((
                    Handle::RotateAxis(axis),
                    tip,
                    if screen_only { tangent } else { Vec2::ZERO },
                ));
            }
        }
    }

    pub fn handles(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        camera: &Camera,
        rect: Rect,
        part: &Part,
        patch: Option<&crate::surface::Patch>,
        palette: Theme,
    ) -> bool {
        let Some(place) = self.placement else {
            return false;
        };
        let place = self.constrain(part, place);
        let Ok([u, v, normal]) = Self::basis(place.inward, self.rotation) else {
            return false;
        };
        let center = scene::add(part.pos, place.point);
        if self.snap_is_active() && !ui.input(|i| i.modifiers.alt) {
            let ink = Color32::from_rgb(83, 223, 204);
            if let Some(patch) = patch.filter(|_| self.snap_geometry) {
                let marker = |point, radius| {
                    let (pixel, depth) = camera.project(rect, scene::add(part.pos, point));
                    if depth > 0.01 && rect.contains(pixel) {
                        painter.circle_filled(pixel, radius, palette.main);
                        painter.circle_stroke(pixel, radius, Stroke::new(1.3_f32, ink));
                    }
                };
                marker(patch.center, 5.);
                for &[a, b] in patch.boundary.iter().take(64) {
                    marker(a, 3.);
                    marker(scene::scale(scene::add(a, b), 0.5), 2.5);
                }
            }
            if self
                .drag
                .is_some_and(|(_, state)| state.handle == Handle::Center)
            {
                if let Some(pointer) = ui.input(|i| i.pointer.interact_pos()) {
                    painter.circle_stroke(
                        pointer,
                        self.snap_radius,
                        Stroke::new(1_f32, ink.gamma_multiply(0.55)),
                    );
                }
            }
        }
        let [width, height] = self.sizes();
        let [x, y] = [width * 0.5, height * 0.5];
        let point = |x: f32, y: f32| std::array::from_fn(|i| center[i] + x * u[i] + y * v[i]);
        let mut handles = Vec::new();
        if self.sketch != Sketch::Draw {
            handles.push((Handle::Center, center));
        }
        if self.shape == Shape::Polygon {
            let vertices: Vec<_> = self
                .contour
                .iter()
                .enumerate()
                .map(|(i, &[x, y])| (Handle::Vertex(i), point(x, y)))
                .collect();
            if self.sketch == Sketch::Draw {
                let line: Vec<_> = vertices
                    .iter()
                    .map(|(_, point)| camera.project(rect, *point).0)
                    .collect();
                if line.len() > 1 {
                    painter.add(egui::Shape::line(
                        line,
                        Stroke::new(1.5_f32, palette.accent),
                    ));
                }
                for (_, point) in vertices {
                    painter.circle_filled(camera.project(rect, point).0, 4., palette.accent);
                }
            } else {
                handles.extend(vertices);
            }
        }
        if self.sketch == Sketch::Edit {
            let separation = if self.shape == Shape::Polygon {
                1.3
            } else {
                1.
            };
            let mut axes = vec![(1, 0), (-1, 0), (0, 1), (0, -1)];
            if matches!(
                self.shape,
                Shape::Square | Shape::Rectangle | Shape::Rounded
            ) {
                axes.extend([(1, 1), (1, -1), (-1, 1), (-1, -1)]);
            }
            handles.extend(axes.into_iter().map(|(sx, sy)| {
                (
                    Handle::Size(sx, sy),
                    point(
                        x * f32::from(sx) * separation,
                        y * f32::from(sy) * separation,
                    ),
                )
            }));
        }
        if let Some(pull) = self.pull.as_ref().filter(|_| self.sketch == Sketch::Edit) {
            let tip = scene::sub(center, scene::scale(normal, pull.distance));
            handles.push((Handle::Pull, tip));
        }
        let mut screen_handles = Vec::new();
        for (handle, world) in handles {
            let (mut pixel, depth) = camera.project(rect, world);
            if handle == Handle::Pull {
                let start = camera.project(rect, center).0;
                if start.distance(pixel) < 24. {
                    pixel = start + egui::vec2(0., -32.);
                }
                painter.arrow(start, pixel - start, Stroke::new(2_f32, palette.accent));
            }
            if depth > 0.01 {
                screen_handles.push((handle, pixel, Vec2::ZERO));
            }
        }
        if self.sketch == Sketch::Edit {
            self.gizmo_handles(painter, camera, rect, center, &mut screen_handles);
        }
        let mut interacting = false;
        for (i, (handle, pixel, screen_axis)) in screen_handles.into_iter().enumerate() {
            if !rect.contains(pixel) {
                continue;
            }
            let title = match handle {
                Handle::Center => "Переместить профиль",
                Handle::MoveAxis(axis) => {
                    ["Переместить по X", "Переместить по Y", "Переместить по Z"][axis]
                }
                Handle::RotateAxis(axis) => [
                    "Повернуть вокруг X",
                    "Повернуть вокруг Y",
                    "Повернуть вокруг Z",
                ][axis],
                Handle::Size(_, 0) => "Изменить ширину",
                Handle::Size(0, _) => "Изменить высоту",
                Handle::Size(..) => "Изменить обе стороны",
                Handle::Vertex(_) => "Переместить вершину",
                Handle::Pull => "Тяните наружу или внутрь",
            };
            let response = ui
                .interact(
                    Rect::from_center_size(pixel, egui::vec2(16., 16.)),
                    ui.id().with(("profile-handle", part.id, i)),
                    egui::Sense::click_and_drag(),
                )
                .on_hover_text(title);
            if response.drag_started() || response.clicked() {
                if let Handle::Vertex(index) = handle {
                    self.selected_vertex = Some(index);
                }
            }
            if response.drag_started_by(egui::PointerButton::Primary) {
                if let Some(start) = ui.input(|i| i.pointer.press_origin()) {
                    self.drag = Some((start, self.drag_state(handle, place, screen_axis)));
                }
            }
            interacting |= response.hovered() || response.dragged() || response.clicked();
            if matches!(handle, Handle::MoveAxis(_) | Handle::RotateAxis(_)) {
                if response.hovered() || response.dragged() {
                    painter.circle_stroke(pixel, 9., Stroke::new(1.5_f32, palette.text));
                }
                continue;
            }
            let selected = matches!(handle,Handle::Vertex(i) if self.selected_vertex==Some(i));
            painter.circle_filled(
                pixel,
                if response.hovered() { 6. } else { 4.5 },
                if selected {
                    palette.accent
                } else {
                    palette.main
                },
            );
            painter.circle_stroke(pixel, 5., Stroke::new(1.5_f32, palette.accent));
        }
        if let Some((start, state)) = self.drag {
            interacting = true;
            if let Some(mouse) = ui.input(|i| i.pointer.interact_pos()) {
                let origin = scene::add(part.pos, state.placement.point);
                let snap = self.snap_is_active() && !ui.input(|i| i.modifiers.alt);
                self.drag_handle(camera, rect, (start, mouse), origin, state, patch, snap);
            }
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            self.drag = None;
            self.snap = None;
        }
        interacting
    }

    fn drag_state(&self, handle: Handle, placement: Placement, screen_axis: Vec2) -> DragStart {
        DragStart {
            handle,
            placement,
            screen_axis,
            size: self.sizes(),
            rotation: self.rotation,
            distance: self.pull.as_ref().map_or(0., |pull| pull.distance),
        }
    }

    fn drag_handle(
        &mut self,
        camera: &Camera,
        rect: Rect,
        (start, mouse): (Pos2, Pos2),
        origin: V3,
        DragStart {
            handle,
            placement: initial,
            size: [width, height],
            rotation,
            distance,
            screen_axis,
        }: DragStart,
        patch: Option<&crate::surface::Patch>,
        snap_enabled: bool,
    ) {
        if let Handle::MoveAxis(axis) = handle {
            let amount =
                (mouse - start).dot(screen_axis) / screen_axis.length_sq().max(f32::EPSILON);
            let mut point = initial.point;
            point[axis] = (point[axis] + amount).clamp(-1e7, 1e7);
            self.placement = Some(Placement { point, ..initial });
            self.snap = None;
            return;
        }
        if let Handle::RotateAxis(axis) = handle {
            let direction = Self::rotation_axis(rotation, axis);
            let project = |pixel| {
                camera
                    .plane_point(rect, pixel, origin, direction)
                    .map(|p| scene::sub(p, origin))
            };
            let amount = if screen_axis != Vec2::ZERO {
                (mouse - start).dot(screen_axis) * 0.85
            } else if let (Some(from), Some(to)) = (project(start), project(mouse)) {
                let cross = geometry::cross(from, to);
                geometry::dot(direction, cross)
                    .atan2(geometry::dot(from, to))
                    .to_degrees()
            } else {
                0.
            };
            self.rotation[axis] = (rotation[axis] + amount + 180.).rem_euclid(360.) - 180.;
            return;
        }
        let Ok([u, v, profile_normal]) = Self::basis(initial.inward, rotation) else {
            return;
        };
        if handle == Handle::Pull {
            let outside = profile_normal.map(|value| -value);
            let tip = scene::add(origin, scene::scale(outside, distance));
            let from = camera.project(rect, tip).0;
            let axis = camera.project(rect, scene::add(tip, outside)).0 - from;
            let amount = if axis.length_sq() > 0.36 {
                (mouse - start).dot(axis) / axis.length_sq()
            } else {
                -(mouse.y - start.y) / 4.
            };
            if let Some(pull) = &mut self.pull {
                pull.distance = (distance + amount).clamp(-1e6, 1e6);
            }
            return;
        }
        let normal = if handle == Handle::Center {
            initial.inward
        } else {
            profile_normal
        };
        let Some(start) = camera.plane_point(rect, start, origin, normal) else {
            return;
        };
        let Some(now) = camera.plane_point(rect, mouse, origin, normal) else {
            return;
        };
        let delta = scene::sub(now, start);
        match handle {
            Handle::Center => {
                let mut point = scene::add(initial.point, delta);
                self.snap = None;
                if snap_enabled {
                    let part_origin = scene::sub(origin, initial.point);
                    let from = scene::add(part_origin, point);
                    let pixel = camera.project(rect, from).0;
                    let mut closest = self.snap_radius;
                    let mut candidate = |raw, name, tolerance: f32| {
                        let off_plane = geometry::dot(scene::sub(raw, origin), normal);
                        let target = scene::sub(raw, scene::scale(normal, off_plane));
                        let (position, depth) = camera.project(rect, target);
                        let distance = position.distance(pixel);
                        if depth > 0.01 && distance < closest && distance <= tolerance {
                            closest = distance;
                            self.snap = Some(Snap { from, target, name });
                        }
                    };
                    if let Some(patch) = patch.filter(|_| self.snap_geometry) {
                        candidate(
                            scene::add(part_origin, patch.center),
                            "Центр грани",
                            self.snap_radius,
                        );
                        for [a, b] in &patch.boundary {
                            let edge = scene::sub(*b, *a);
                            let length = geometry::dot(edge, edge);
                            if length > 1e-8 {
                                let t = (geometry::dot(scene::sub(point, *a), edge) / length)
                                    .clamp(0., 1.);
                                candidate(
                                    scene::add(part_origin, scene::add(*a, scene::scale(edge, t))),
                                    "Ребро",
                                    self.snap_radius * 0.35,
                                );
                                candidate(
                                    scene::add(
                                        part_origin,
                                        scene::add(*a, scene::scale(edge, 0.5)),
                                    ),
                                    "Середина ребра",
                                    self.snap_radius,
                                );
                            }
                            candidate(scene::add(part_origin, *a), "Вершина", self.snap_radius);
                            candidate(scene::add(part_origin, *b), "Вершина", self.snap_radius);
                        }
                    }
                    if self.snap_step > 0. && self.snap.is_none() {
                        let rounded = from.map(|v| (v / self.snap_step).round() * self.snap_step);
                        let off_plane = geometry::dot(scene::sub(rounded, origin), normal);
                        let target = scene::sub(rounded, scene::scale(normal, off_plane));
                        if camera.project(rect, target).0.distance(pixel) <= self.snap_radius {
                            self.snap = Some(Snap {
                                from,
                                target,
                                name: "Сетка",
                            });
                        }
                    }
                    if let Some(snap) = self.snap {
                        point = scene::sub(snap.target, part_origin);
                    }
                }
                self.placement = Some(Placement { point, ..initial });
            }
            Handle::Size(sx, sy) => {
                let w = width + 2. * f32::from(sx) * geometry::dot(delta, u);
                let h = height + 2. * f32::from(sy) * geometry::dot(delta, v);
                if self.shape != Shape::Polygon {
                    self.width = width;
                    self.height = height;
                }
                if self.proportional || self.equal_sides() {
                    let use_height = sx == 0
                        || sy != 0 && ((h - height) / height).abs() > ((w - width) / width).abs();
                    self.set_size(usize::from(use_height), if use_height { h } else { w });
                } else {
                    if sx != 0 {
                        self.set_size(0, w);
                    }
                    if sy != 0 {
                        self.set_size(1, h);
                    }
                }
            }
            Handle::Vertex(index) => {
                if let Some(point) = self.contour.get_mut(index) {
                    let delta = scene::sub(now, origin);
                    *point = [geometry::dot(delta, u), geometry::dot(delta, v)];
                }
            }
            Handle::Pull | Handle::MoveAxis(_) | Handle::RotateAxis(_) => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{command, commands};
    use serde_json::json;

    #[test]
    fn gizmo_moves_and_rotates_about_each_axis() -> anyhow::Result<()> {
        let place = Placement {
            point: [10., 10., 20.],
            inward: [0., 0., -1.],
        };
        let camera = Camera {
            center: place.point,
            yaw: 0.63,
            pitch: -0.66,
            distance: 65.,
            ortho: true,
        };
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(700., 560.));
        let ctx = egui::Context::default();
        let mut handles = Vec::new();
        let tool = CutTool {
            placement: Some(place),
            ..CutTool::default()
        };
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(rect),
                ..Default::default()
            },
            |ctx| {
                tool.gizmo_handles(
                    &ctx.layer_painter(egui::LayerId::background()),
                    &camera,
                    rect,
                    place.point,
                    &mut handles,
                );
            },
        );
        assert_eq!(handles.len(), 6);
        for (handle, start, screen_axis) in handles {
            let mut tool = tool.clone();
            let (axis, end) = match handle {
                Handle::MoveAxis(axis) => (axis, start + screen_axis * 3.),
                Handle::RotateAxis(axis) => {
                    let end = if screen_axis != Vec2::ZERO {
                        start + screen_axis * (24. / 0.85)
                    } else {
                        let direction = CutTool::rotation_axis([0.; 3], axis);
                        let from = camera
                            .plane_point(rect, start, place.point, direction)
                            .unwrap();
                        let displacement =
                            mat_vec(&axis_rotation(axis, 24.), scene::sub(from, place.point));
                        camera
                            .project(rect, scene::add(place.point, displacement))
                            .0
                    };
                    (axis, end)
                }
                _ => unreachable!(),
            };
            tool.drag_handle(
                &camera,
                rect,
                (start, end),
                place.point,
                tool.drag_state(handle, place, screen_axis),
                None,
                false,
            );
            if matches!(handle, Handle::MoveAxis(_)) {
                let moved = tool.placement.unwrap().point;
                for (i, value) in moved.into_iter().enumerate() {
                    let expected = place.point[i] + if i == axis { 3. } else { 0. };
                    assert!(
                        (value - expected).abs() < 0.001,
                        "axis={axis}, moved={moved:?}"
                    );
                }
            } else {
                assert!(
                    (tool.rotation[axis] - 24.).abs() < 0.001,
                    "axis={axis}, rotation={:?}",
                    tool.rotation
                );
                let (oriented, profile) = tool.oriented(place)?;
                let actual = geometry::cut_axes(oriented.inward, profile.angle)?;
                let expected = geometry::cut_axes(place.inward, 0.)?
                    .map(|direction| mat_vec(&axis_rotation(axis, 24.), direction));
                for (basis, expected) in actual.into_iter().zip(expected) {
                    let difference = scene::sub(basis, expected);
                    assert!(geometry::dot(difference, difference) < 0.0001);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn releasing_the_center_handle_keeps_the_cut_on_each_surface() -> anyhow::Result<()> {
        let mut project = crate::commands::Project::default();
        commands::call(
            &mut project,
            &command("create_box", json!({"w":20,"d":20,"h":20})),
        )?;
        let part = project.part(1)?;
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(700., 560.));
        for (inward, point, yaw, pitch) in [
            ([0., 0., -1.], [10., 10., 20.], 0., -1.25),
            ([0., 1., 0.], [10., 0., 10.], 0., -0.2),
            (
                [-1., 0., 0.],
                [20., 10., 10.],
                std::f32::consts::FRAC_PI_2,
                -0.2,
            ),
        ] {
            let placement = Placement { point, inward };
            let camera = Camera {
                center: [10.; 3],
                yaw,
                pitch,
                distance: 60.,
                ortho: true,
            };
            let [u, v, _] = geometry::cut_axes(inward, 0.)?;
            for delta in [
                scene::add(scene::scale(u, 3.), scene::scale(v, 2.)),
                scene::scale(v, -3.),
            ] {
                let mut tool = CutTool {
                    placement: Some(placement),
                    ..CutTool::default()
                };
                let target = scene::add(point, delta);
                let start = camera.project(rect, point).0;
                let end = camera.project(rect, target).0;
                let ctx = egui::Context::default();
                let mut frame = |events| {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(rect),
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default()
                                .frame(egui::Frame::none())
                                .show(ctx, |ui| {
                                    let (response, painter) = ui.allocate_painter(
                                        ui.available_size(),
                                        egui::Sense::click_and_drag(),
                                    );
                                    tool.handles(
                                        ui,
                                        &painter,
                                        &camera,
                                        response.rect,
                                        part,
                                        None,
                                        Theme::new(false),
                                    );
                                });
                        },
                    );
                };
                let button = |pos, pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                frame(vec![egui::Event::PointerMoved(start)]);
                frame(vec![button(start, true)]);
                frame(vec![egui::Event::PointerMoved(end)]);
                frame(vec![button(end, false)]);
                frame(vec![]);
                let error = scene::sub(tool.placement.unwrap().point, target);
                assert!(
                    geometry::dot(error, error) < 0.001,
                    "inward={inward:?}, error={error:?}"
                );
                assert!(!tool.dragging());
            }
        }
        Ok(())
    }

    #[test]
    fn corner_resize_and_inserted_vertex_change_the_real_contour() -> anyhow::Result<()> {
        let mut project = commands::Project::default();
        commands::call(
            &mut project,
            &command("create_box", json!({"w":30,"d":30,"h":10})),
        )?;
        let part = project.part(1)?;
        let point = [15., 15., 10.];
        let place = Placement {
            point,
            inward: [0., 0., -1.],
        };
        let mut tool = CutTool {
            placement: Some(place),
            ..CutTool::default()
        };
        tool.select_shape(Shape::Square);
        let camera = Camera {
            center: point,
            yaw: 0.,
            pitch: -std::f32::consts::FRAC_PI_2,
            distance: 55.,
            ortho: true,
        };
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(600., 500.));
        let [u, v, _] = geometry::cut_axes(place.inward, 0.)?;
        let world = |x, y| scene::add(point, scene::add(scene::scale(u, x), scene::scale(v, y)));
        let screen = |x, y| camera.project(rect, world(x, y)).0;
        tool.drag_handle(
            &camera,
            rect,
            (screen(4., 4.), screen(6., 5.)),
            point,
            tool.drag_state(Handle::Size(1, 1), place, Vec2::ZERO),
            None,
            false,
        );
        assert_eq!(tool.shape, Shape::Rectangle);
        assert!((tool.width - 12.).abs() < 0.001 && (tool.height - 10.).abs() < 0.001);
        tool.proportional = true;
        tool.drag_handle(
            &camera,
            rect,
            (screen(6., 0.), screen(8., 0.)),
            point,
            tool.drag_state(Handle::Size(1, 0), place, Vec2::ZERO),
            None,
            false,
        );
        assert!((tool.width / tool.height - 1.2).abs() < 0.001);
        let contour = tool.profile()?.profile.contour()?;
        let middle = [0, 1].map(|i| ((contour[0][i] + contour[1][i]) * 0.5) as f32);
        tool.sketch = Sketch::Insert;
        assert!(tool.place_vertex(part, &camera, rect, screen(middle[0], middle[1])));
        assert_eq!(tool.shape, Shape::Polygon);
        assert_eq!(tool.contour.len(), 5);
        let index = tool.selected_vertex.unwrap();
        tool.drag_handle(
            &camera,
            rect,
            (
                screen(middle[0], middle[1]),
                screen(middle[0], middle[1] + 2.),
            ),
            point,
            tool.drag_state(Handle::Vertex(index), place, Vec2::ZERO),
            None,
            false,
        );
        assert!(
            (tool.profile()?.profile.contour()?[index][1] - f64::from(middle[1] + 2.)).abs()
                < 0.001
        );
        tool.smooth = true;
        assert_eq!(tool.profile()?.profile.contour()?.len(), 40);
        assert!(tool.remove_vertex());
        assert_eq!(tool.contour.len(), 4);
        Ok(())
    }
}
