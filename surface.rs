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
}

pub struct Knife {
    pub face: crate::commands::Face,
    pub center: V3,
    pub inward: V3,
    pub depth: f32,
    pub angle: f32,
    pub azimuth: f32,
}

impl Knife {
    pub fn plane(&self, part: &Part) -> anyhow::Result<(V3, V3)> {
        let [u, _, axis] = geometry::cut_axes(self.inward, self.azimuth)?;
        let (s, c) = self.angle.to_radians().sin_cos();
        let normal = std::array::from_fn(|i| c * axis[i] + s * u[i]);
        let center = scene::add(
            scene::add(self.center, part.pos),
            scene::scale(axis, self.depth),
        );
        Ok((center, normal))
    }

    pub fn call(
        &self,
        project: &crate::commands::Project,
    ) -> anyhow::Result<crate::commands::Call> {
        let part = project.part(self.face.id)?;
        anyhow::ensure!(part.visible && !part.locked, "Деталь недоступна");
        let (center, normal) = self.plane(part)?;
        Ok(crate::command(
            "separate_face",
            serde_json::json!({
                "id":part.id,"normal":normal,"offset":geometry::dot(center,normal)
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
        let Ok([u, v, _]) = geometry::cut_axes(normal, self.azimuth) else {
            return;
        };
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
        let point = camera.project(rect, scene::add(part.pos, self.center)).0;
        let below = camera.project(rect, center).0;
        painter.arrow(point, below - point, Stroke::new(2_f32, Color32::GOLD));
    }
}

pub fn patch(part: &Part, triangle: usize) -> Option<Patch> {
    use std::collections::{HashMap, HashSet};
    let triangles = &part.mesh.tris;
    let origin = triangles.get(triangle)?[0];
    let [u, v, n] = geometry::cut_axes(normal(triangles.get(triangle)?), 0.).ok()?;
    let mut edges = HashMap::<_, Vec<usize>>::new();
    let keys = |tri: &[V3; 3]| {
        let ids = tri.map(geometry::vertex_key);
        std::array::from_fn::<_, 3, _>(|i| {
            let mut edge = [ids[i], ids[(i + 1) % 3]];
            edge.sort_unstable();
            edge
        })
    };
    for (i, tri) in triangles.iter().enumerate() {
        if geometry::dot(normal(tri), n).abs() >= 0.9999
            && tri
                .iter()
                .all(|&p| geometry::dot(scene::sub(p, origin), n).abs() < 0.001)
        {
            for edge in keys(tri) {
                edges.entry(edge).or_default().push(i);
            }
        }
    }
    let mut seen = HashSet::new();
    let mut pending = vec![triangle];
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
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
        for edge in keys(tri) {
            if let Some(neighbors) = edges.remove(&edge) {
                pending.extend(neighbors);
            }
        }
    }
    let [x, y] = std::array::from_fn(|i| (min[i] + max[i]) * 0.5);
    let mut triangles: Vec<_> = seen.into_iter().collect();
    triangles.sort_unstable();
    Some(Patch {
        mesh: part.mesh.clone(),
        triangles,
        center: std::array::from_fn(|i| origin[i] + x * u[i] + y * v[i]),
    })
}
