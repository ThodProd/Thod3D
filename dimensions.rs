use crate::{
    commands::{Project, Units},
    geometry::{cut_axes, dot, Profile},
    intersection::RayIndex,
    model::{mat_inverse, mat_mul, mat_vec, normal, Kind, Mesh, Part, V3},
    scene::{add, scale, sub, Camera},
    surface,
    theme::Theme,
};
use eframe::egui::{self, Align2, FontId, Pos2, Rect, Stroke};
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Visible,
    Object,
    Face,
    Radii,
    Distances,
}

pub struct Dimensions {
    pub enabled: bool,
    mode: Mode,
    sizes: bool,
    features: bool,
    distances: bool,
    font: f32,
    index: HashMap<usize, RayIndex>,
}

impl Default for Dimensions {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: Mode::Visible,
            sizes: true,
            features: true,
            distances: true,
            font: 12.,
            index: HashMap::new(),
        }
    }
}

impl Dimensions {
    pub fn controls(&mut self, ui: &mut egui::Ui) {
        ui.toggle_value(&mut self.enabled, "Показать размеры");
        ui.add_enabled_ui(self.enabled, |ui| {
            ui.menu_button("…", |ui| {
                for (mode, title) in [
                    (Mode::Visible, "Все видимые"),
                    (Mode::Object, "Выбранная деталь"),
                    (Mode::Face, "Выбранная поверхность"),
                    (Mode::Radii, "Отверстия и радиусы"),
                    (Mode::Distances, "Расстояния"),
                ] {
                    ui.selectable_value(&mut self.mode, mode, title);
                }
                ui.separator();
                ui.checkbox(&mut self.sizes, "Габариты и стенки");
                ui.checkbox(&mut self.features, "Отверстия, профили и радиусы");
                ui.checkbox(&mut self.distances, "Расстояния");
                ui.add(
                    egui::DragValue::new(&mut self.font)
                        .range(9. ..=22.)
                        .prefix("Подписи "),
                );
            })
            .response
            .on_hover_text("Настройки размеров");
        });
    }

    pub fn draw(
        &mut self,
        painter: &egui::Painter,
        rect: Rect,
        camera: &Camera,
        project: &Project,
        moving: Option<(u32, V3)>,
        theme: Theme,
    ) {
        if !self.enabled {
            self.index.clear();
            return;
        }
        let scope = |part: &Part| match self.mode {
            Mode::Object => project.selection.contains(&part.id),
            Mode::Face => project.face.is_some_and(|face| face.id == part.id),
            _ => true,
        };
        let key = |mesh: &Arc<Mesh>| Arc::as_ptr(mesh) as usize;
        self.index.retain(|id, _| {
            project
                .parts
                .iter()
                .any(|p| p.visible && key(&p.mesh) == *id)
        });
        let position = |p: &Part| {
            moving
                .filter(|(id, _)| *id == p.id)
                .map_or(p.pos, |(_, v)| add(p.pos, v))
        };
        let mut occluders = Vec::new();
        for part in project.parts.iter().filter(|part| part.visible) {
            self.index
                .entry(key(&part.mesh))
                .or_insert_with(|| RayIndex::new(part.mesh.clone()));
            occluders.push((key(&part.mesh), position(part)));
        }
        let occlusion = |pixel: Pos2, depth: f32| {
            let (eye, ray) = camera.ray(rect, pixel);
            let bias = (depth * 0.0001).max(0.002);
            let limit = depth - bias;
            let mut nearest = limit;
            for &(id, pos) in &occluders {
                self.index[&id].hit(sub(eye, pos), ray, &mut nearest);
            }
            nearest < limit
        };
        let mut draw = Labels {
            painter,
            rect,
            camera,
            theme,
            font: self.font,
            units: project.units,
            blocked: &occlusion,
            occupied: Vec::new(),
        };
        if self.distances && matches!(self.mode, Mode::Distances | Mode::Visible | Mode::Object) {
            for anchors in &project.measurements {
                if !anchors.iter().all(|a| project.part(a.id).is_ok_and(scope)) {
                    continue;
                }
                let [a, b] = anchors.map(|anchor| {
                    let point = anchor.world(project)?;
                    Some(
                        moving
                            .filter(|(id, _)| *id == anchor.id)
                            .map_or(point, |(_, v)| add(point, v)),
                    )
                });
                if let (Some(a), Some(b)) = (a, b) {
                    draw.line(a, b, "");
                }
            }
        }
        for part in project.parts.iter().filter(|p| p.visible && scope(p)) {
            if draw.occupied.len() >= 32 {
                break;
            }
            let pos = position(part);
            if self.mode == Mode::Face {
                if self.sizes {
                    if let Some(face) = project.face {
                        face_dimensions(&mut draw, part, pos, face.triangle);
                    }
                }
                if self.distances {
                    if let Some(face) = project.face {
                        parallel_distance(&mut draw, project, part, pos, face, position);
                    }
                }
                continue;
            }
            if self.features && self.mode != Mode::Distances {
                if self.mode == Mode::Radii {
                    round_features(&mut draw, part, pos, true, false);
                }
                features(
                    &mut draw,
                    part,
                    pos,
                    self.mode != Mode::Radii && self.distances,
                    self.mode == Mode::Distances,
                );
            } else if self.distances
                && matches!(self.mode, Mode::Visible | Mode::Object | Mode::Distances)
            {
                features(&mut draw, part, pos, true, true);
            }
            if matches!(self.mode, Mode::Visible | Mode::Object) {
                if self.sizes {
                    let (lo, hi) = part.mesh.bounds();
                    bounds(&mut draw, add(lo, pos), add(hi, pos), ["X ", "Y ", "Z "]);
                }
                round_features(&mut draw, part, pos, self.features, self.sizes);
            }
        }
        if self.sizes && self.mode == Mode::Visible && occluders.len() > 1 {
            let mut lo = [f32::INFINITY; 3];
            let mut hi = [f32::NEG_INFINITY; 3];
            for part in project.parts.iter().filter(|part| part.visible) {
                let (a, b) = part.mesh.bounds();
                let pos = position(part);
                for i in 0..3 {
                    lo[i] = lo[i].min(a[i] + pos[i]);
                    hi[i] = hi[i].max(b[i] + pos[i]);
                }
            }
            bounds(&mut draw, lo, hi, ["Σ X ", "Σ Y ", "Σ Z "]);
        }
    }
}

struct Labels<'a> {
    painter: &'a egui::Painter,
    rect: Rect,
    camera: &'a Camera,
    theme: Theme,
    font: f32,
    units: Units,
    blocked: &'a dyn Fn(Pos2, f32) -> bool,
    occupied: Vec<Rect>,
}

impl Labels<'_> {
    fn line(&mut self, a: V3, b: V3, prefix: &str) -> bool {
        if self.occupied.len() >= 32 {
            return false;
        }
        let (pa, da) = self.camera.project(self.rect, a);
        let (pb, db) = self.camera.project(self.rect, b);
        if da <= 0.01 || db <= 0.01 || pa.distance(pb) < 13. {
            return false;
        }
        let span = sub(b, a);
        let value = dot(span, span).sqrt() / self.units.mm();
        let value = format!("{value:.3}");
        let value = value.trim_end_matches('0').trim_end_matches('.');
        let galley = self.painter.layout_no_wrap(
            format!("{prefix}{value} {}", self.units.label()),
            FontId::proportional(self.font),
            self.theme.text,
        );
        let side = (pb - pa).normalized().rot90();
        for sign in [1., -1.] {
            let offset = side * sign * (self.font + 4.);
            let start = pa + offset;
            let end = pb + offset;
            let center = start.lerp(end, 0.5);
            let label = Rect::from_center_size(
                center + side * sign * (self.font * 0.65 + 4.),
                galley.size(),
            )
            .expand(3.);
            if !self.rect.contains_rect(label)
                || self.occupied.iter().any(|other| other.intersects(label))
            {
                continue;
            }
            let depth_at = |t: f32| {
                if self.camera.ortho {
                    da + (db - da) * t
                } else {
                    1. / (da.recip() * (1. - t) + db.recip() * t)
                }
            };
            let samples = (pa.distance(pb).ceil() as usize).clamp(4, 1600);
            let obstructed = (0..=samples).any(|i| {
                let t = i as f32 / samples as f32;
                let pixel = pa.lerp(pb, t);
                let depth = depth_at(t);
                !self.rect.contains(pixel)
                    || (self.blocked)(pixel, depth)
                    || (self.blocked)(pixel + offset, depth)
            });
            let label_depth = depth_at(0.5);
            let extensions = [(pa, da), (pb, db)].into_iter().any(|(p, d)| {
                let length = offset.length().ceil() as usize;
                (1..length).any(|i| (self.blocked)(p + offset * (i as f32 / length as f32), d))
            });
            if obstructed
                || extensions
                || (0..=label.height().ceil() as usize).step_by(3).any(|y| {
                    (0..=label.width().ceil() as usize).step_by(3).any(|x| {
                        (self.blocked)(label.min + egui::vec2(x as f32, y as f32), label_depth)
                    })
                })
            {
                continue;
            }
            let ink = Stroke::new(1_f32, self.theme.text);
            let ext = Stroke::new(0.7_f32, self.theme.muted);
            self.painter
                .line_segment([pa, start + side * sign * 3.], ext);
            self.painter.line_segment([pb, end + side * sign * 3.], ext);
            self.painter.line_segment([start, end], ink);
            let tick = (side + (end - start).normalized()) * 2.8;
            for p in [start, end] {
                self.painter.line_segment([p - tick, p + tick], ink);
            }
            self.painter.rect_filled(label, 3., self.theme.main);
            self.painter.galley(
                Align2::CENTER_CENTER
                    .anchor_size(label.center(), galley.size())
                    .min,
                galley.clone(),
                self.theme.text,
            );
            self.occupied
                .push(label.union(Rect::from_two_pos(start, end).expand(2.)));
            return true;
        }
        false
    }
}

fn bounds(draw: &mut Labels, lo: V3, hi: V3, prefixes: [&str; 3]) {
    for axis in 0..3 {
        let mut candidates = Vec::new();
        for corner in 0..8 {
            if corner & (1 << axis) != 0 {
                continue;
            }
            let a = std::array::from_fn(|i| if corner & (1 << i) != 0 { hi[i] } else { lo[i] });
            let mut b = a;
            b[axis] = hi[axis];
            let d = draw.camera.project(draw.rect, scale(add(a, b), 0.5)).1;
            candidates.push((d, a, b));
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, a, b) in candidates {
            if draw.line(a, b, prefixes[axis]) {
                break;
            }
        }
    }
}

fn parallel_distance(
    draw: &mut Labels,
    project: &Project,
    part: &Part,
    pos: V3,
    face: crate::commands::Face,
    position: impl Fn(&Part) -> V3,
) {
    let Some(tri) = part.mesh.tris.get(face.triangle) else {
        return;
    };
    let axis = normal(tri);
    let anchor = add(face.point, pos);
    for direction in [axis, axis.map(|x| -x)] {
        let mut nearest = None::<(f32, bool)>;
        for other in project.parts.iter().filter(|p| p.visible) {
            let origin = sub(anchor, position(other));
            for tri in &other.mesh.tris {
                if let Some(depth) = crate::scene::triangle_depth(origin, direction, *tri) {
                    if nearest.is_none_or(|(previous, _)| depth < previous) {
                        nearest = Some((depth, dot(normal(tri), axis).abs() > 0.9999));
                    }
                }
            }
        }
        if let Some((depth, true)) = nearest {
            if draw.line(anchor, add(anchor, scale(direction, depth)), "↔ ") {
                return;
            }
        }
    }
}

fn face_dimensions(draw: &mut Labels, part: &Part, pos: V3, triangle: usize) {
    let Some(patch) = surface::patch(part, triangle) else {
        return;
    };
    let Ok([u, v, _]) = cut_axes(normal(&part.mesh.tris[triangle]), 0.) else {
        return;
    };
    let mut lo = [f32::INFINITY; 2];
    let mut hi = [f32::NEG_INFINITY; 2];
    for &i in &patch.triangles {
        for p in part.mesh.tris[i] {
            for (i, axis) in [u, v].into_iter().enumerate() {
                let x = dot(sub(p, patch.center), axis);
                lo[i] = lo[i].min(x);
                hi[i] = hi[i].max(x);
            }
        }
    }
    let world = |x, y| add(add(pos, patch.center), add(scale(u, x), scale(v, y)));
    for y in [lo[1], hi[1]] {
        if draw.line(world(lo[0], y), world(hi[0], y), "") {
            break;
        }
    }
    for x in [lo[0], hi[0]] {
        if draw.line(world(x, lo[1]), world(x, hi[1]), "") {
            break;
        }
    }
}

fn features(draw: &mut Labels, part: &Part, pos: V3, distances: bool, distances_only: bool) {
    let mut centers = Vec::new();
    for hole in part.holes.iter().filter(|hole| hole.enabled).take(64) {
        let Some(inverse) = mat_inverse(&hole.frame) else {
            continue;
        };
        let frame = mat_mul(&part.xf, &inverse);
        let (angle, sides) = match hole.profile.as_ref() {
            None => (0., [hole.diameter; 2]),
            Some(cut) => {
                let Ok(contour) = cut.profile.contour() else {
                    continue;
                };
                let span = std::array::from_fn(|i| {
                    let (min, max) = contour
                        .iter()
                        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| {
                            (a.min(p[i]), b.max(p[i]))
                        });
                    (max - min) as f32
                });
                (cut.angle, span)
            }
        };
        let Ok([u, v, _]) = cut_axes(hole.inward, angle) else {
            continue;
        };
        let point = |v| add(pos, mat_vec(&frame, v));
        let center = point(hole.point);
        let circular = hole.profile.as_ref().is_none_or(
            |p| matches!(p.profile,Profile::Ellipse{width,height} if (width-height).abs()<1e-5),
        );
        if !distances_only {
            for (i, axis) in [u, v].into_iter().enumerate() {
                let a = point(add(hole.point, scale(axis, -sides[i] * 0.5)));
                let b = point(add(hole.point, scale(axis, sides[i] * 0.5)));
                if draw.line(a, b, if circular { "⌀ " } else { "" }) && circular {
                    break;
                }
            }
            if let Some(Profile::Rectangle {
                width,
                height,
                radius,
            }) = hole.profile.as_ref().map(|cut| &cut.profile)
            {
                if *radius > 0. {
                    let corner = add(
                        hole.point,
                        add(
                            scale(u, *width * 0.5 - *radius),
                            scale(v, *height * 0.5 - *radius),
                        ),
                    );
                    draw.line(point(corner), point(add(corner, scale(u, *radius))), "R ");
                }
            }
        }
        centers.push(center);
    }
    if distances {
        for pair in centers.windows(2) {
            draw.line(pair[0], pair[1], "↔ ");
        }
        let (lo, hi) = part.mesh.bounds();
        for point in centers {
            let local = sub(point, pos);
            let closest = (0..3)
                .flat_map(|i| [(i, lo[i]), (i, hi[i])])
                .filter_map(|(i, x)| {
                    let d = (x - local[i]).abs();
                    (d > 0.002).then_some((d, i, x))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, i, x)) = closest {
                let mut edge = point;
                edge[i] = pos[i] + x;
                draw.line(point, edge, "↔ ");
            }
        }
    }
}

fn round_features(draw: &mut Labels, part: &Part, pos: V3, radii: bool, thickness: bool) {
    let world = |p| add(pos, mat_vec(&part.xf, p));
    match part.kind {
        Kind::Tube { r_out, r_in, h } => {
            for radius in [r_out, r_in].into_iter().filter(|_| radii) {
                draw.line(
                    world([r_out, r_out, h]),
                    world([r_out + radius, r_out, h]),
                    "R ",
                );
            }
            if thickness {
                draw.line(
                    world([r_out + r_in, r_out, h]),
                    world([r_out * 2., r_out, h]),
                    "t ",
                );
            }
        }
        Kind::Cylinder { r, h, seg } if radii && seg >= 12 => {
            draw.line(world([r, r, h]), world([r * 2., r, h]), "R ");
        }
        Kind::Body { w, d, h, wall } if thickness => {
            for (a, b) in [
                ([0., d * 0.5, h], [wall, d * 0.5, h]),
                ([w - wall, d * 0.5, h], [w, d * 0.5, h]),
                ([w * 0.5, 0., h], [w * 0.5, wall, h]),
                ([w * 0.5, d - wall, h], [w * 0.5, d, h]),
            ] {
                if draw.line(world(a), world(b), "t ") {
                    break;
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{command, commands, scene};
    use serde_json::json;

    #[test]
    fn model_dimensions_disappear_behind_another_part() -> anyhow::Result<()> {
        let mut project = Project::default();
        for side in [30, 10] {
            commands::call(
                &mut project,
                &command("create_box", json!({"w":side,"d":4,"h":side})),
            )?;
        }
        project.parts[1].pos = [10., 20., 10.];
        let camera = Camera {
            center: [15., 10., 15.],
            yaw: 0.,
            pitch: 0.,
            distance: 75.,
            ortho: true,
        };
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(800., 600.));
        let mut dimensions = Dimensions {
            enabled: true,
            mode: Mode::Object,
            ..Dimensions::default()
        };
        let draw = |dimensions: &mut Dimensions, project: &Project, camera: &Camera| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(rect),
                    ..Default::default()
                },
                |ctx| {
                    let painter = ctx.layer_painter(egui::LayerId::background());
                    dimensions.draw(&painter, rect, camera, project, None, Theme::new(false));
                },
            )
            .shapes
            .into_iter()
            .filter(|shape| matches!(shape.shape, egui::Shape::Text(_)))
            .count()
        };
        assert_eq!(draw(&mut dimensions, &project, &camera), 0);
        let rear = Camera {
            yaw: std::f32::consts::PI,
            ..camera
        };
        assert!(draw(&mut dimensions, &project, &rear) > 0);
        project.parts[0].visible = false;
        assert!(draw(&mut dimensions, &project, &camera) > 0);
        let point = [15., 20., 15.];
        let (pixel, depth) = camera.project(rect, point);
        let (origin, ray) = camera.ray(rect, pixel);
        let mut nearest = f32::INFINITY;
        RayIndex::new(project.parts[1].mesh.clone()).hit(
            scene::sub(origin, project.parts[1].pos),
            ray,
            &mut nearest,
        );
        assert!((nearest - depth).abs() < 0.001);
        Ok(())
    }
}
