use crate::{
    geometry,
    model::{normal, Mesh, Part, V3},
    scene,
};
use std::sync::Arc;

pub struct Patch {
    pub mesh: Arc<Mesh>,
    pub triangles: Vec<usize>,
    pub center: V3,
    pub boundary: Vec<[V3; 2]>,
}

impl Patch {
    pub fn anchor(&self, inward: V3) -> V3 {
        if self.triangles.iter().any(|&i| {
            scene::triangle_depth_after(
                scene::sub(self.center, scene::scale(inward, 1.)),
                inward,
                self.mesh.tris[i],
                0.,
            )
            .is_some()
        }) {
            return self.center;
        }
        self.triangles
            .iter()
            .map(|&i| self.mesh.tris[i])
            .max_by(|a, b| {
                let area = |tri: &[V3; 3]| {
                    let cross =
                        geometry::cross(scene::sub(tri[1], tri[0]), scene::sub(tri[2], tri[0]));
                    geometry::dot(cross, cross)
                };
                area(a).total_cmp(&area(b))
            })
            .map_or(self.center, |tri| {
                scene::scale(scene::add(scene::add(tri[0], tri[1]), tri[2]), 1. / 3.)
            })
    }
}

pub struct Knife {
    pub face: crate::commands::Face,
    pub center: V3,
    pub inward: V3,
    pub depth: f32,
    pub rotation: glam::Quat,
    pub offset: V3,
    pub keep_positive: Option<bool>,
}

impl Knife {
    pub fn plane(&self, part: &Part) -> anyhow::Result<(V3, V3)> {
        let axis = geometry::unit(self.inward)?;
        let normal = (self.rotation * glam::Vec3::from_array(axis)).to_array();
        let center = scene::add(
            self.offset,
            scene::add(
                scene::add(self.center, part.pos),
                scene::scale(axis, self.depth),
            ),
        );
        Ok((center, normal))
    }

    pub fn angles(&self) -> V3 {
        let (x, y, z) = self.rotation.to_euler(glam::EulerRot::XYZ);
        [x, y, z].map(f32::to_degrees)
    }

    pub fn set_angles(&mut self, angles: V3) {
        let [x, y, z] = angles.map(f32::to_radians);
        self.rotation = glam::Quat::from_euler(glam::EulerRot::XYZ, x, y, z);
    }

    pub fn turn(&mut self, axis: usize, degrees: f32) {
        let axis = [glam::Vec3::X, glam::Vec3::Y, glam::Vec3::Z][axis];
        self.rotation = (glam::Quat::from_axis_angle(axis, degrees.to_radians()) * self.rotation).normalize();
    }

    pub fn call(
        &self,
        project: &crate::commands::Project,
    ) -> anyhow::Result<crate::commands::Call> {
        let part = project.part(self.face.id)?;
        anyhow::ensure!(
            project.is_visible(part) && !part.locked,
            "Деталь недоступна"
        );
        let (center, normal) = self.plane(part)?;
        Ok(crate::command(
            "separate_face",
            serde_json::json!({
                "id":part.id,"normal":normal,"offset":geometry::dot(center,normal),"keep_positive":self.keep_positive
            }),
        ))
    }

    pub fn draw(
        &self,
        part: &Part,
        painter: &eframe::egui::Painter,
        camera: &scene::Camera,
        rect: eframe::egui::Rect,
    ) {
        use eframe::egui::{Color32, Shape, Stroke};
        let Ok((center, normal)) = self.plane(part) else {
            return;
        };
        let Ok([u, v, _]) = geometry::cut_axes(self.inward, 0.) else {
            return;
        };
        let [u, v] = [u, v].map(|axis| (self.rotation * glam::Vec3::from_array(axis)).to_array());
        let size = part.mesh.size();
        let reach = geometry::dot(size, size).sqrt() * 0.55;
        let points: Vec<_> = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)]
            .into_iter()
            .map(|(x, y)| {
                camera.project(
                    rect,
                    std::array::from_fn(|i| center[i] + reach * (x * u[i] + y * v[i])),
                )
            })
            .collect();
        if points.iter().all(|(_, depth)| *depth > 0.01) {
            painter.add(Shape::convex_polygon(
                points.into_iter().map(|(p, _)| p).collect(),
                Color32::from_rgba_unmultiplied(255, 181, 70, 42),
                Stroke::new(1.5_f32, Color32::from_rgb(255, 181, 70)),
            ));
        }
        let plane = scene::sub(center, part.pos);
        for triangle in &part.mesh.tris {
            if let Some([a, b]) = section_segment(*triangle, plane, normal) {
                let (a, da) = camera.project(rect, scene::add(a, part.pos));
                let (b, db) = camera.project(rect, scene::add(b, part.pos));
                if da > 0.01 && db > 0.01 {
                    painter.line_segment(
                        [a, b],
                        Stroke::new(1.7_f32, Color32::from_rgb(255, 185, 70)),
                    );
                }
            }
        }
        if let Some(positive) = self.keep_positive {
            let start = camera.project(rect, center).0;
            let tip = camera
                .project(
                    rect,
                    scene::add(
                        center,
                        scene::scale(normal, if positive { -reach * 0.3 } else { reach * 0.3 }),
                    ),
                )
                .0;
            painter.arrow(
                start,
                tip - start,
                Stroke::new(2.5_f32, Color32::from_rgb(240, 90, 70)),
            );
            painter.text(
                tip + eframe::egui::vec2(8., 7.),
                eframe::egui::Align2::LEFT_TOP,
                "Будет удалено",
                eframe::egui::FontId::proportional(12.),
                Color32::from_rgb(240, 90, 70),
            );
        }
        let point = camera.project(rect, scene::add(part.pos, self.center)).0;
        let below = camera.project(rect, center).0;
        painter.arrow(point, below - point, Stroke::new(2_f32, Color32::GOLD));
    }

    pub fn handles(
        &mut self,
        ui: &eframe::egui::Ui,
        painter: &eframe::egui::Painter,
        camera: &scene::Camera,
        rect: eframe::egui::Rect,
        part: &Part,
    ) {
        use eframe::egui::{self, Color32, Stroke};
        let Ok((center, _)) = self.plane(part) else {
            return;
        };
        let (start, depth) = camera.project(rect, center);
        if depth <= 0.01 {
            return;
        }
        for (axis, color) in [
            Color32::LIGHT_RED,
            Color32::LIGHT_GREEN,
            Color32::LIGHT_BLUE,
        ]
        .into_iter()
        .enumerate()
        {
            let mut next = center;
            next[axis] += 1.;
            let step = camera.project(rect, next).0 - start;
            if step.length_sq() >= 0.04 {
                let tip = start + step.normalized() * 47.;
                if rect.contains(tip) {
                    let handle = ui.interact(
                        egui::Rect::from_center_size(tip, egui::vec2(21., 21.)),
                        ui.id().with(("knife-axis", axis)), egui::Sense::drag(),
                    ).on_hover_text(format!("Сместить плоскость по {}", ["X", "Y", "Z"][axis]));
                    if handle.dragged() {
                        let delta = ui.input(|i| i.pointer.delta());
                        self.offset[axis] =
                            (self.offset[axis] + delta.dot(step) / step.length_sq()).clamp(-1e6, 1e6);
                    }
                    painter.arrow(start, tip - start, Stroke::new(2_f32, color));
                }
            }
            let [x, y] = [[-68., -48.], [0., -76.], [68., -48.]][axis];
            let position = start + egui::vec2(x, y);
            if rect.shrink(15.).contains(position) {
                let name = ["X", "Y", "Z"][axis];
                let grip = ui.interact(
                    egui::Rect::from_center_size(position, egui::vec2(29., 29.)),
                    ui.id().with(("knife-rotation", axis)), egui::Sense::click_and_drag(),
                ).on_hover_text(format!("Поворот вокруг {name} · перетащите или нажмите для шага 15°"));
                if grip.dragged() {
                    let delta = ui.input(|i| i.pointer.delta());
                    self.turn(axis, (delta.x - delta.y) * 0.75);
                } else if grip.clicked() {
                    let dir = if ui.input(|i| i.modifiers.shift) { -1. } else { 1. };
                    self.turn(axis, dir * 15.);
                }
                painter.circle_filled(position, 14., Color32::from_rgba_unmultiplied(24, 29, 37, 230));
                let stroke = Stroke::new(if grip.hovered() { 2. } else { 1.3_f32 }, color);
                let arc = (0..=16).map(|i| {
                    let angle = -1.3 + i as f32 * 0.34;
                    position + egui::vec2(angle.cos(), angle.sin()) * 11.
                }).collect::<Vec<_>>();
                let end = arc[16];
                let tangent = (end - arc[15]).normalized();
                painter.add(egui::Shape::line(arc, stroke));
                painter.arrow(end - tangent * 4., tangent * 4., stroke);
                painter.text(position, egui::Align2::CENTER_CENTER, name, egui::FontId::proportional(10.), color);
            }
        }
    }
}

fn section_segment(triangle: [V3; 3], center: V3, normal: V3) -> Option<[V3; 2]> {
    let depth = triangle.map(|p| geometry::dot(scene::sub(p, center), normal));
    if depth.iter().all(|d| d.abs() < 1e-5) {
        return None;
    }
    let mut points = Vec::new();
    for i in 0..3 {
        let j = (i + 1) % 3;
        if depth[i].abs() < 1e-5 {
            points.push(triangle[i]);
        }
        if depth[i] * depth[j] < 0. && depth[i].abs() >= 1e-5 && depth[j].abs() >= 1e-5 {
            let t = depth[i] / (depth[i] - depth[j]);
            points.push(scene::add(
                triangle[i],
                scene::scale(scene::sub(triangle[j], triangle[i]), t),
            ));
        }
    }
    points.try_into().ok()
}

type Edge = [[i64; 3]; 2];

fn edges(triangle: &[V3; 3]) -> [Edge; 3] {
    let vertices = triangle.map(geometry::vertex_key);
    std::array::from_fn(|i| {
        let mut edge = [vertices[i], vertices[(i + 1) % 3]];
        edge.sort_unstable();
        edge
    })
}

pub struct Topology<'a> {
    part: &'a Part,
    normals: Vec<V3>,
    adjacency: std::collections::HashMap<Edge, Vec<usize>>,
}

impl<'a> Topology<'a> {
    pub fn new(part: &'a Part) -> Self {
        let mut adjacency = std::collections::HashMap::<_, Vec<_>>::new();
        let normals = part
            .mesh
            .tris
            .iter()
            .enumerate()
            .map(|(i, triangle)| {
                for edge in edges(triangle) {
                    adjacency.entry(edge).or_default().push(i);
                }
                normal(triangle)
            })
            .collect();
        Self {
            part,
            normals,
            adjacency,
        }
    }

    pub fn connected(&self, seed: usize) -> std::collections::HashSet<usize> {
        let mut seen = std::collections::HashSet::new();
        let mut pending = vec![seed];
        while let Some(i) = pending.pop() {
            if seen.insert(i) {
                pending.extend(
                    edges(&self.part.mesh.tris[i])
                        .iter()
                        .flat_map(|edge| &self.adjacency[edge])
                        .copied(),
                );
            }
        }
        seen
    }

    pub fn patch(&self, triangle: usize) -> Option<Patch> {
        let triangles = &self.part.mesh.tris;
        let origin = triangles.get(triangle)?[0];
        let [u, v, n] = geometry::cut_axes(self.normals[triangle], 0.).ok()?;
        let same_plane = |i: usize| {
            geometry::dot(self.normals[i], n) >= 0.9999
                && triangles[i]
                    .iter()
                    .all(|&p| geometry::dot(scene::sub(p, origin), n).abs() < 0.001)
        };
        let mut seen = std::collections::HashSet::new();
        let mut pending = vec![triangle];
        let mut min = [f32::INFINITY; 2];
        let mut max = [f32::NEG_INFINITY; 2];
        let mut boundary = Vec::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            let tri = &triangles[id];
            for &p in tri {
                let rel = scene::sub(p, origin);
                for (i, tangent) in [u, v].into_iter().enumerate() {
                    let value = geometry::dot(rel, tangent);
                    min[i] = min[i].min(value);
                    max[i] = max[i].max(value);
                }
            }
            for (i, edge) in edges(tri).into_iter().enumerate() {
                let mut boundary_edge = true;
                for &neighbor in &self.adjacency[&edge] {
                    if neighbor != id && same_plane(neighbor) {
                        pending.push(neighbor);
                        boundary_edge = false;
                    }
                }
                if boundary_edge {
                    boundary.push([tri[i], tri[(i + 1) % 3]]);
                }
            }
        }
        let [x, y] = std::array::from_fn(|i| (min[i] + max[i]) * 0.5);
        let mut triangles: Vec<_> = seen.into_iter().collect();
        triangles.sort_unstable();
        Some(Patch {
            mesh: self.part.mesh.clone(),
            triangles,
            boundary,
            center: std::array::from_fn(|i| origin[i] + x * u[i] + y * v[i]),
        })
    }
}

pub fn patch(part: &Part, triangle: usize) -> Option<Patch> {
    Topology::new(part).patch(triangle)
}
