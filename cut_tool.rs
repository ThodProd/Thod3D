use crate::{
    geometry::{self, Profile, ProfileCut},
    model::{normal, Part, V3},
    scene::{self, Camera},
    theme::Theme,
};
use eframe::egui::{self, Color32, Pos2, Rect, Stroke};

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
    Next,
    Opposite,
    Center,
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

pub struct CutTool {
    pub shape: Shape,
    pub width: f32,
    pub height: f32,
    pub radius: f32,
    pub angle: f32,
    pub depth: Depth,
    pub distance: f32,
    pub proportional: bool,
    pub mirror_axis: Option<usize>,
    pub snap_step: f32,
    pub snap_radius: f32,
    pub snap_active: bool,
    pub contour: Vec<[f32; 2]>,
    pub placement: Option<Placement>,
    drag: Option<(usize, Placement, f32, f32, f32)>,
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
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 118.), egui::Sense::hover());
    let pen = ui.painter_at(rect);
    pen.rect_filled(rect, 8., palette.field);
    let Ok(cut) = tool.profile() else { return };
    let Ok(profile) = cut.profile.contour() else {
        return;
    };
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
            angle: 0.,
            depth: Depth::Through,
            distance: 3.,
            proportional: false,
            mirror_axis: None,
            snap_step: 0.,
            snap_radius: 12.,
            snap_active: false,
            contour: vec![[-5., -3.], [5., -3.], [0., 3.]],
            placement: None,
            drag: None,
        }
    }
}

impl CutTool {
    fn equal_sides(&self) -> bool {
        matches!(self.shape, Shape::Circle | Shape::Square)
    }

    pub fn sizes(&self) -> [f32; 2] {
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
                points: self.contour.iter().map(|p| p.map(f64::from)).collect(),
            },
        };
        profile.contour()?;
        Ok(ProfileCut {
            profile,
            angle: self.angle,
        })
    }

    pub fn cut_depth(&self, part: &Part, place: Placement) -> anyhow::Result<Option<f32>> {
        let depth = match self.depth {
            Depth::Through => return Ok(None),
            Depth::Blind => self.distance,
            Depth::Next | Depth::Opposite => {
                let crossings = part
                    .mesh
                    .tris
                    .iter()
                    .filter_map(|tri| scene::triangle_depth(place.point, place.inward, *tri))
                    .filter(|t| *t > 0.001);
                let distance = if self.depth == Depth::Next {
                    crossings.reduce(f32::min)
                } else {
                    crossings.reduce(f32::max)
                };
                distance.ok_or_else(|| anyhow::anyhow!("На оси выреза нет второй поверхности"))?
                    + 0.01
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

    pub fn set_size(&mut self, axis: usize, size: f32) {
        let size = size.clamp(0.01, 1e6);
        if self.equal_sides() {
            self.width = size;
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
        self.radius = self.radius.min(self.width.min(self.height) * 0.5);
    }

    pub fn reset_parameters(&mut self) {
        *self = Self {
            placement: self.placement,
            shape: self.shape,
            ..Self::default()
        };
    }

    pub fn mirrored(
        &self,
        part: &Part,
        place: Placement,
        axis: usize,
    ) -> anyhow::Result<(Placement, ProfileCut)> {
        let (lo, hi) = part.mesh.bounds();
        let reflect = |mut vector: V3| {
            vector[axis] = -vector[axis];
            vector
        };
        let mut point = reflect(place.point);
        point[axis] += lo[axis] + hi[axis];
        let inward = reflect(place.inward);
        let [old_u, _, _] = geometry::cut_axes(place.inward, self.angle)?;
        let [u, v, _] = geometry::cut_axes(inward, 0.)?;
        let reflected = reflect(old_u);
        let mut cut = self.profile()?;
        cut.angle = geometry::dot(reflected, v)
            .atan2(geometry::dot(reflected, u))
            .to_degrees();
        if let Profile::Polygon { points } = &mut cut.profile {
            for point in points {
                point[1] = -point[1];
            }
        }
        Ok((Placement { point, inward }, cut))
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
        let Ok(profile) = self.profile() else { return };
        self.guide_profile(painter, camera, rect, part, place, &profile, color);
        if let Some(axis) = self.mirror_axis {
            if let Ok((mirror, profile)) = self.mirrored(part, place, axis) {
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
        let ring = |depth| {
            contour
                .iter()
                .map(|&[x, y]| {
                    let p = std::array::from_fn(|i| {
                        center[i] + u[i] * x as f32 + v[i] * y as f32 + n[i] * depth
                    });
                    camera.project(rect, p)
                })
                .collect::<Vec<_>>()
        };
        let front = ring(0.);
        if front.iter().all(|&(_, z)| z > 0.01) {
            let front_points: Vec<_> = front.iter().map(|&(p, _)| p).collect();
            painter.add(egui::Shape::closed_line(
                front_points,
                Stroke::new(2_f32, color),
            ));
        }
        let Ok(depth) = self.cut_depth(part, place) else {
            return;
        };
        let Ok((_, end)) = geometry::cut_range(&part.mesh, place.point, n, depth) else {
            return;
        };
        let back = ring(end);
        if front.iter().chain(&back).any(|&(_, z)| z <= 0.01) {
            return;
        }
        let thin = Stroke::new(1_f32, color.gamma_multiply(0.65));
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

    pub fn handles(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        camera: &Camera,
        rect: Rect,
        part: &Part,
        palette: Theme,
    ) -> bool {
        let Some(place) = self.placement else {
            return false;
        };
        let Ok([u, v, normal]) = geometry::cut_axes(place.inward, self.angle) else {
            return false;
        };
        let center = scene::add(part.pos, place.point);
        let [width, height] = self.sizes();
        let [x, y] = [width * 0.5, height * 0.5];
        let points = [
            (0., 0.),
            (x, 0.),
            (0., y),
            (-x, 0.),
            (0., -y),
            (x * 1.5, y * 1.5),
        ];
        let mut interacting = false;
        for (i, (x, y)) in points.into_iter().enumerate() {
            if self.shape == Shape::Polygon && (1..5).contains(&i) {
                continue;
            }
            let world = std::array::from_fn(|k| center[k] + x * u[k] + y * v[k]);
            let (pixel, depth) = camera.project(rect, world);
            if depth <= 0.01 || !rect.contains(pixel) {
                continue;
            }
            let response = ui
                .interact(
                    Rect::from_center_size(pixel, egui::vec2(18., 18.)),
                    ui.id().with(("cut-handle", part.id, i)),
                    egui::Sense::drag(),
                )
                .on_hover_text(
                    [
                        "Переместить центр",
                        "Изменить ширину",
                        "Изменить высоту",
                        "Изменить ширину",
                        "Изменить высоту",
                        "Повернуть профиль",
                    ][i],
                );
            if response.drag_started() {
                self.drag = Some((i, place, self.width, self.height, self.angle));
            }
            interacting |= response.hovered() || response.dragged();
            painter.circle_filled(
                pixel,
                if response.hovered() { 7. } else { 5. },
                palette.main,
            );
            painter.circle_stroke(pixel, 6., Stroke::new(1.5_f32, palette.accent));
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            self.drag = None;
        }
        if let Some((handle, initial, w, h, angle)) = self.drag {
            interacting = true;
            if let Some(mouse) = ui.input(|i| i.pointer.interact_pos()) {
                let origin = scene::add(part.pos, initial.point);
                let start = ui.input(|i| i.pointer.press_origin()).unwrap_or(mouse);
                self.drag_handle(
                    camera,
                    rect,
                    (start, mouse),
                    origin,
                    normal,
                    (handle, initial, w, h, angle),
                );
            }
        }
        interacting
    }

    fn drag_handle(
        &mut self,
        camera: &Camera,
        rect: Rect,
        (start, mouse): (Pos2, Pos2),
        origin: V3,
        normal: V3,
        (handle, initial, width, height, angle): (usize, Placement, f32, f32, f32),
    ) {
        let Some(start) = camera.plane_point(rect, start, origin, normal) else {
            return;
        };
        let Some(now) = camera.plane_point(rect, mouse, origin, normal) else {
            return;
        };
        let Ok([u, v, _]) = geometry::cut_axes(initial.inward, angle) else {
            return;
        };
        let delta = scene::sub(now, start);
        match handle {
            0 => {
                let mut point = scene::add(initial.point, delta);
                self.snap_active = false;
                if self.snap_step > 0. {
                    let part_origin = scene::sub(origin, initial.point);
                    let target = scene::add(part_origin, point);
                    let rounded = target.map(|v| (v / self.snap_step).round() * self.snap_step);
                    let off_plane = geometry::dot(scene::sub(rounded, origin), normal);
                    let snapped = scene::sub(rounded, scene::scale(normal, off_plane));
                    let pixels = camera
                        .project(rect, snapped)
                        .0
                        .distance(camera.project(rect, target).0);
                    if pixels <= self.snap_radius {
                        self.snap_active = true;
                        point = scene::sub(snapped, part_origin);
                    }
                }
                self.placement = Some(Placement { point, ..initial });
            }
            1..=4 => {
                self.width = width;
                self.height = height;
                let axis = usize::from(handle % 2 == 0);
                let sign = if handle >= 3 { -1. } else { 1. };
                let amount = geometry::dot(delta, [u, v][axis]) * 2. * sign;
                self.set_size(
                    axis,
                    [width, if self.equal_sides() { width } else { height }][axis] + amount,
                );
            }
            _ => {
                let bearing = |p| {
                    let radial = scene::sub(p, origin);
                    geometry::dot(radial, v).atan2(geometry::dot(radial, u))
                };
                self.angle =
                    (angle + (bearing(now) - bearing(start)).to_degrees()).rem_euclid(360.);
            }
        }
    }
}
