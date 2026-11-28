use crate::{
    commands::{Face, Project, Units},
    geometry::{cut_axes, dot, Profile},
    intersection::RayIndex,
    model::{mat_inverse, mat_mul, mat_vec, normal, Kind, Mesh, Part, V3},
    scene::{add, scale, sub, Camera},
    surface,
    theme::Theme,
};
use eframe::egui::{self, Align2, FontId, Pos2, Rect, Stroke};
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Mode {
    Visible,
    Object,
    Face,
    Radii,
    Distances,
    Thickness,
}

#[derive(Default)]
pub struct Dimensions {
    pub options: Options,
    index: HashMap<usize, RayIndex>,
}

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Options {
    pub enabled: bool,
    mode: Mode,
    axes: [bool; 3],
    face_sizes: bool,
    edges: bool,
    angles: bool,
    coordinates: bool,
    object_distance: bool,
    face_distance: bool,
    face_thickness: bool,
    wall: bool,
    interior_wall: bool,
    bottom_wall: bool,
    minimum_wall: bool,
    remaining: bool,
    diameters: bool,
    profile_size: bool,
    radii: bool,
    inner_radii: bool,
    outer_radii: bool,
    chamfers: bool,
    depth: bool,
    sides: bool,
    edge_clearance: bool,
    spacing: bool,
    distances: bool,
    font: f32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: Mode::Visible,
            axes: [true; 3],
            face_sizes: true,
            edges: false,
            angles: true,
            coordinates: false,
            object_distance: false,
            face_distance: true,
            face_thickness: true,
            wall: true,
            interior_wall: true,
            bottom_wall: true,
            minimum_wall: false,
            remaining: true,
            diameters: true,
            profile_size: true,
            radii: true,
            inner_radii: true,
            outer_radii: true,
            chamfers: true,
            depth: true,
            sides: true,
            edge_clearance: true,
            spacing: true,
            distances: true,
            font: 12.,
        }
    }
}

impl Dimensions {
    pub fn controls(&mut self, ui: &mut egui::Ui) {
        let options = &mut self.options;
        ui.toggle_value(&mut options.enabled, "Показать размеры");
        for (mode, title) in [
            (Mode::Visible, "Все видимые"),
            (Mode::Object, "Выбранные детали"),
            (Mode::Face, "Выбранные поверхности"),
            (Mode::Radii, "Только размеры отверстий"),
            (Mode::Thickness, "Только толщина"),
            (Mode::Distances, "Только расстояния"),
        ] {
            ui.selectable_value(&mut options.mode, mode, title);
        }
        ui.collapsing("Габариты", |ui| {
            for (axis, label) in options
                .axes
                .iter_mut()
                .zip(["Длина X", "Ширина Y", "Высота Z"])
            {
                ui.checkbox(axis, label);
            }
            ui.checkbox(&mut options.face_sizes, "Размеры отдельных поверхностей");
        });
        ui.collapsing("Толщина", |ui| {
            ui.checkbox(&mut options.wall, "Наружные стенки");
            ui.checkbox(&mut options.interior_wall, "Внутренние стенки");
            ui.checkbox(&mut options.bottom_wall, "Днище детали");
            ui.checkbox(&mut options.face_thickness, "Толщина в выбранных точках");
            ui.checkbox(&mut options.remaining, "Остаток под вырезом");
            ui.checkbox(&mut options.sides, "Боковые стенки вырезов");
            ui.checkbox(&mut options.minimum_wall, "Минимум среди измеренных стенок");
        });
        ui.collapsing("Отверстия", |ui| {
            ui.checkbox(&mut options.diameters, "Диаметры");
            ui.checkbox(&mut options.profile_size, "Ширина и высота");
            ui.checkbox(&mut options.radii, "Радиусы и скругления");
            ui.checkbox(&mut options.depth, "Глубина");
            ui.checkbox(&mut options.edge_clearance, "От контура до краёв детали");
            ui.checkbox(&mut options.spacing, "Между отверстиями");
        });
        ui.collapsing("Геометрия", |ui| {
            ui.checkbox(&mut options.inner_radii, "Внутренние радиусы");
            ui.checkbox(&mut options.outer_radii, "Внешние радиусы");
            ui.checkbox(&mut options.chamfers, "Фаски");
            ui.checkbox(&mut options.edges, "Длины рёбер выделенных поверхностей");
            ui.checkbox(&mut options.angles, "Углы между выбранными поверхностями");
        });
        ui.collapsing("Расположение", |ui| {
            ui.checkbox(&mut options.coordinates, "Координаты деталей X/Y/Z");
            ui.checkbox(&mut options.object_distance, "Расстояния между деталями");
            ui.checkbox(&mut options.face_distance, "Расстояния между поверхностями");
            ui.checkbox(&mut options.distances, "Ручные измерения");
        });
        ui.add(
            egui::DragValue::new(&mut options.font)
                .range(9. ..=22.)
                .prefix("Подписи "),
        );
    }

    pub fn draw(
        &mut self,
        painter: &egui::Painter,
        rect: Rect,
        camera: &Camera,
        project: &Project,
        selected: &[(Face, &surface::Patch)],
        moving: Option<(u32, V3)>,
        theme: Theme,
    ) {
        let options = self.options;
        if !options.enabled {
            self.index.clear();
            return;
        }
        let scope = |part: &Part| match options.mode {
            Mode::Object => project.selection.contains(&part.id),
            Mode::Face => project.face.is_some_and(|face| face.id == part.id),
            _ => true,
        };
        let key = |mesh: &Arc<Mesh>| Arc::as_ptr(mesh) as usize;
        self.index.retain(|id, _| {
            project
                .parts
                .iter()
                .any(|p| project.is_visible(p) && key(&p.mesh) == *id)
        });
        let position = |p: &Part| {
            moving
                .filter(|(id, _)| *id == p.id)
                .map_or(p.pos, |(_, v)| add(p.pos, v))
        };
        let mut occluders = Vec::new();
        for part in project.parts.iter().filter(|part| project.is_visible(part)) {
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
            font: options.font,
            units: project.units,
            blocked: &occlusion,
            occupied: Vec::new(),
        };
        if options.mode == Mode::Face {
            let mut reference = None;
            for &(face, patch) in selected {
                let Ok(part) = project.part(face.id) else {
                    continue;
                };
                if !project.is_visible(part) || !Arc::ptr_eq(&patch.mesh, &part.mesh) {
                    continue;
                }
                let pos = position(part);
                let outward = normal(&part.mesh.tris[face.triangle]);
                if options.face_sizes || options.edges {
                    face_dimensions(&mut draw, part, pos, face.triangle, patch, options);
                }
                let anchor = add(pos, face.point);
                if options.face_thickness {
                    let mut thickness = f32::INFINITY;
                    self.index[&key(&part.mesh)].hit_after(
                        face.point,
                        scale(outward, -1.),
                        0.0001,
                        &mut thickness,
                    );
                    if thickness.is_finite() {
                        draw.leader(anchor, thickness, "Толщина");
                    }
                }
                if let Some((first, direction)) = reference {
                    if options.angles {
                        let degrees = dot(outward, direction).clamp(-1., 1.).acos().to_degrees();
                        draw.callout(anchor, format!("{degrees:.1}°"));
                    }
                    if options.face_distance {
                        draw.line(first, anchor, "Между точками ");
                    }
                } else {
                    reference = Some((anchor, outward));
                    if options.face_distance && selected.len() == 1 {
                        parallel_distance(&mut draw, project, part, pos, face, position);
                    }
                }
            }
            return;
        }
        if options.distances
            && matches!(options.mode, Mode::Distances | Mode::Visible | Mode::Object)
        {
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
        let mut centers = Vec::new();
        for part in project
            .parts
            .iter()
            .filter(|p| project.is_visible(p) && scope(p))
        {
            if draw.occupied.len() >= 32 {
                break;
            }
            let pos = position(part);
            features(&mut draw, part, pos, &self.index[&key(&part.mesh)], options);
            if matches!(options.mode, Mode::Visible | Mode::Object) {
                let (lo, hi) = part.mesh.bounds();
                bounds(
                    &mut draw,
                    add(lo, pos),
                    add(hi, pos),
                    ["X ", "Y ", "Z "],
                    options.axes,
                );
                if options.coordinates {
                    let [x, y, z] = pos.map(|value| value / project.units.mm());
                    draw.callout(
                        add(lo, pos),
                        format!("X {x:.2}  Y {y:.2}  Z {z:.2} {}", project.units.label()),
                    );
                }
            }
            if options.object_distance
                && options.mode != Mode::Thickness
                && options.mode != Mode::Radii
            {
                let (lo, hi) = part.mesh.bounds();
                centers.push(add(pos, scale(add(lo, hi), 0.5)));
            }
            round_features(&mut draw, part, pos, &self.index[&key(&part.mesh)], options);
        }
        if options.object_distance {
            for pair in centers.windows(2) {
                draw.line(pair[0], pair[1], "Между центрами ");
            }
        }
        if options.axes.into_iter().any(|show| show)
            && options.mode == Mode::Visible
            && occluders.len() > 1
        {
            let mut lo = [f32::INFINITY; 3];
            let mut hi = [f32::NEG_INFINITY; 3];
            for part in project.parts.iter().filter(|part| project.is_visible(part)) {
                let (a, b) = part.mesh.bounds();
                let pos = position(part);
                for i in 0..3 {
                    lo[i] = lo[i].min(a[i] + pos[i]);
                    hi[i] = hi[i].max(b[i] + pos[i]);
                }
            }
            bounds(&mut draw, lo, hi, ["Σ X ", "Σ Y ", "Σ Z "], options.axes);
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
    fn clearance(&mut self, a: V3, b: V3, plane_normal: V3, draw_label: bool) -> bool {
        let (start, da) = self.camera.project(self.rect, a);
        let (end, db) = self.camera.project(self.rect, b);
        if da <= 0.01 || db <= 0.01 || start.distance(end) < 5. {
            return false;
        }
        let obstructed = |pixel| {
            self.camera
                .plane_point(self.rect, pixel, a, plane_normal)
                .is_none_or(|world| (self.blocked)(pixel, self.camera.project(self.rect, world).1))
        };
        if (0..=12).any(|i| {
            let p = start.lerp(end, i as f32 / 12.);
            !self.rect.contains(p) || obstructed(p)
        }) {
            return false;
        }
        let normal = (end - start).normalized().rot90();
        let stroke = Stroke::new(1.4_f32, self.theme.text);
        self.painter
            .line_segment([start, end], Stroke::new(3_f32, self.theme.main));
        self.painter.line_segment([start, end], stroke);
        for pixel in [start, end] {
            self.painter
                .line_segment([pixel - normal * 4., pixel + normal * 4.], stroke);
        }
        if !draw_label || self.occupied.len() >= 32 {
            return true;
        }
        let delta = sub(b, a);
        let value = dot(delta, delta).sqrt() / self.units.mm();
        let galley = self.painter.layout_no_wrap(
            format!("{value:.2} {}", self.units.label()),
            FontId::proportional(self.font),
            self.theme.text,
        );
        let room = galley.size() * 0.5;
        let side = normal.x.abs() * room.x + normal.y.abs() * room.y + 5.;
        for t in [0.5, 0.3, 0.7, 0.1, 0.9] {
            for offset in [side, -side, side + 15., -side - 15.] {
                let center = start.lerp(end, t) + normal * offset;
                let label = Rect::from_center_size(center, galley.size()).expand(3.);
                if !self.rect.contains_rect(label)
                    || self.occupied.iter().any(|r| r.intersects(label))
                    || [
                        label.center(),
                        label.min,
                        label.max,
                        label.left_bottom(),
                        label.right_top(),
                    ]
                    .into_iter()
                    .any(obstructed)
                {
                    continue;
                }
                self.painter.rect_filled(label, 3., self.theme.main);
                self.painter.galley(center - room, galley, self.theme.text);
                self.occupied.push(label);
                return true;
            }
        }
        true
    }

    fn leader(&mut self, anchor: V3, value: f32, prefix: &str) {
        self.callout(
            anchor,
            format!(
                "{prefix} {:.2} {}",
                value / self.units.mm(),
                self.units.label()
            ),
        );
    }

    fn callout(&mut self, anchor: V3, text: String) {
        const OFFSETS: [[f32; 2]; 8] = [
            [24., -20.],
            [-24., -20.],
            [24., 20.],
            [-24., 20.],
            [42., -32.],
            [-42., -32.],
            [42., 32.],
            [-42., 32.],
        ];
        let (pixel, depth) = self.camera.project(self.rect, anchor);
        if depth <= 0.01 || self.occupied.len() >= 32 || (self.blocked)(pixel, depth) {
            return;
        }
        let galley =
            self.painter
                .layout_no_wrap(text, FontId::proportional(self.font), self.theme.text);
        for [x, y] in OFFSETS {
            let elbow = pixel + egui::vec2(x, y);
            let center = elbow + egui::vec2(x.signum() * galley.size().x * 0.5, 0.);
            let label = Rect::from_center_size(center, galley.size()).expand(3.);
            if !self.rect.contains_rect(label)
                || self.occupied.iter().any(|r| r.intersects(label))
                || [
                    label.min,
                    label.center(),
                    label.max,
                    label.left_bottom(),
                    label.right_top(),
                ]
                .into_iter()
                .any(|p| (self.blocked)(p, depth))
            {
                continue;
            }
            self.painter
                .line_segment([pixel, elbow], Stroke::new(1_f32, self.theme.muted));
            self.painter.rect_filled(label, 3., self.theme.main);
            self.painter
                .galley(center - galley.size() * 0.5, galley, self.theme.text);
            self.occupied.push(label);
            return;
        }
    }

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

fn bounds(draw: &mut Labels, lo: V3, hi: V3, prefixes: [&str; 3], axes: [bool; 3]) {
    for axis in 0..3 {
        if !axes[axis] {
            continue;
        }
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
        for other in project.parts.iter().filter(|p| project.is_visible(p)) {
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

fn face_dimensions(
    draw: &mut Labels,
    part: &Part,
    pos: V3,
    triangle: usize,
    patch: &surface::Patch,
    options: Options,
) {
    if options.edges {
        for &[a, b] in patch.boundary.iter().take(32) {
            draw.line(add(pos, a), add(pos, b), "");
        }
    }
    if !options.face_sizes {
        return;
    }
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

fn features(draw: &mut Labels, part: &Part, pos: V3, index: &RayIndex, options: Options) {
    let show_shape = matches!(options.mode, Mode::Visible | Mode::Object | Mode::Radii);
    let show_thickness = options.mode != Mode::Distances;
    let show_spacing = options.spacing && options.mode != Mode::Thickness;
    let show_clearance = ((options.sides || options.minimum_wall) && show_thickness)
        || (options.edge_clearance && options.mode != Mode::Thickness);
    let mut centers = Vec::new();
    let mut wall_samples = Vec::new();
    for hole in part.holes.iter().filter(|hole| hole.enabled).take(64) {
        if hole.profile.as_ref().is_some_and(|p| p.pull.is_some()) {
            continue;
        }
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
        let local = |v| mat_vec(&frame, v);
        let point = |v| add(pos, local(v));
        let center = point(hole.point);
        let circular = hole.profile.as_ref().is_none_or(
            |p| matches!(p.profile,Profile::Ellipse{width,height} if (width-height).abs()<1e-5),
        );
        if show_shape
            && if circular {
                options.diameters
            } else {
                options.profile_size
            }
        {
            for (i, axis) in [u, v].into_iter().enumerate() {
                let a = point(add(hole.point, scale(axis, -sides[i] * 0.5)));
                let b = point(add(hole.point, scale(axis, sides[i] * 0.5)));
                if draw.line(a, b, if circular { "Ø " } else { "" }) && circular {
                    break;
                }
            }
        }
        if show_shape && options.radii {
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
        let toward_bottom = |p, distance| add(p, scale(hole.inward, distance));
        if let Some(depth) = hole.depth {
            let floor = local(toward_bottom(hole.point, depth));
            let rim = local(hole.point);
            let span = sub(floor, rim);
            if let Ok(axis) = crate::geometry::unit(span) {
                if show_shape && options.depth {
                    draw.leader(add(pos, floor), dot(span, span).sqrt(), "Глубина");
                }
                if show_thickness && (options.remaining || options.minimum_wall) {
                    let mut thickness = f32::INFINITY;
                    index.hit_after(floor, axis, 0.0001, &mut thickness);
                    if thickness.is_finite() {
                        let anchor = add(pos, floor);
                        wall_samples.push((anchor, thickness));
                        if options.remaining {
                            draw.leader(anchor, thickness, "Дно");
                        }
                    }
                }
            }
        }
        if show_clearance {
            let entry = toward_bottom(
                hole.point,
                hole.depth.map_or(0.01, |depth| depth.min(0.02) * 0.5),
            );
            let local_entry = local(entry);
            let plane_normal = crate::geometry::cross(local(u), local(v));
            for tangent in [u, scale(u, -1.), v, scale(v, -1.)] {
                let Ok(direction) = crate::geometry::unit(local(tangent)) else {
                    continue;
                };
                let mut rim = f32::INFINITY;
                index.hit_after(local_entry, direction, 0.0001, &mut rim);
                if !rim.is_finite() {
                    continue;
                }
                let wall_start = add(local_entry, scale(direction, rim));
                let mut wall = f32::INFINITY;
                index.hit_after(wall_start, direction, 0.0001, &mut wall);
                if wall.is_finite() {
                    let start = add(center, scale(direction, rim));
                    let end = add(start, scale(direction, wall));
                    wall_samples.push((start, wall));
                    if ((options.sides && show_thickness)
                        || (options.edge_clearance && options.mode != Mode::Thickness))
                        && !draw.clearance(start, end, plane_normal, true)
                    {
                        // The projected span can be too short to draw near edge-on.
                        draw.leader(start, wall, "Стенка");
                    }
                }
            }
        }
        centers.push(center);
    }
    if options.minimum_wall && show_thickness {
        if let Some((anchor, wall)) = wall_samples.into_iter().min_by(|a, b| a.1.total_cmp(&b.1)) {
            draw.leader(anchor, wall, "Мин. стенка");
        }
    }
    if show_spacing {
        for (i, &center) in centers.iter().enumerate() {
            if let Some(&other) = centers[i + 1..].iter().min_by(|a, b| {
                let distance = |p| {
                    let d = sub(p, center);
                    dot(d, d)
                };
                distance(**a).total_cmp(&distance(**b))
            }) {
                draw.line(center, other, "Шаг ");
            }
        }
    }
}

fn round_features(draw: &mut Labels, part: &Part, pos: V3, index: &RayIndex, options: Options) {
    let geometry = matches!(options.mode, Mode::Visible | Mode::Object);
    let thickness = geometry || options.mode == Mode::Thickness;
    let local = |point| mat_vec(&part.xf, point);
    let world = |point| add(pos, local(point));
    let length = |a, b| {
        let span = sub(local(a), local(b));
        dot(span, span).sqrt()
    };
    if geometry {
        for treatment in &part.edge_finishes {
            if treatment.rounded && !options.outer_radii || !treatment.rounded && !options.chamfers
            {
                continue;
            }
            let values = treatment
                .directions
                .map(|axis| length(scale(axis, treatment.size), [0.; 3]) / draw.units.mm());
            let prefix = if treatment.rounded { "R" } else { "Фаска" };
            let [a, b] = values;
            let label = if (a - b).abs() < 0.005 {
                format!("{prefix} {a:.2} {}", draw.units.label())
            } else {
                format!("{prefix} {a:.2} × {b:.2} {}", draw.units.label())
            };
            draw.callout(world(treatment.anchor), label);
        }
    }
    match part.kind {
        Kind::Tube { r_out, r_in, h } => {
            let center = [r_out, r_out, h];
            for (enabled, radius, prefix) in [
                (options.outer_radii, r_out, "R нар. "),
                (options.inner_radii, r_in, "R вн. "),
            ] {
                if geometry && enabled {
                    draw.line(world(center), world([r_out + radius, r_out, h]), prefix);
                }
            }
            let outside = [r_out * 2., r_out, h];
            let inside = [r_out + r_in, r_out, h];
            if thickness && options.wall {
                draw.leader(world(outside), length(outside, inside), "Нар. стенка");
            }
            if thickness && options.interior_wall {
                draw.leader(world(inside), length(outside, inside), "Внутр. стенка");
            }
        }
        Kind::Cylinder { r, h, seg } if geometry && options.outer_radii && seg >= 12 => {
            draw.line(world([r, r, h]), world([r * 2., r, h]), "R ");
        }
        Kind::Body { w, d, h, wall } if thickness => {
            for (outside, inside) in [
                ([0., d * 0.5, h], [wall, d * 0.5, h]),
                ([w, d * 0.5, h], [w - wall, d * 0.5, h]),
                ([w * 0.5, 0., h], [w * 0.5, wall, h]),
                ([w * 0.5, d, h], [w * 0.5, d - wall, h]),
            ] {
                if options.wall {
                    draw.leader(world(outside), length(outside, inside), "Нар. стенка");
                }
                if options.interior_wall {
                    draw.leader(world(inside), length(outside, inside), "Внутр. стенка");
                }
            }
            if options.bottom_wall {
                let entry = local([w * 0.5, d * 0.5, h]);
                if let Ok(axis) = crate::geometry::unit(local([0., 0., -1.])) {
                    let mut floor = f32::INFINITY;
                    index.hit_after(entry, axis, 0.0001, &mut floor);
                    if floor.is_finite() {
                        let anchor = add(entry, scale(axis, floor));
                        let mut depth = f32::INFINITY;
                        index.hit_after(anchor, axis, 0.0001, &mut depth);
                        if depth.is_finite() {
                            draw.leader(add(pos, anchor), depth, "Днище");
                        }
                    }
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
    fn round_cut_shows_clearance_on_all_four_sides() -> anyhow::Result<()> {
        let mut project = Project::default();
        commands::call(
            &mut project,
            &command("create_box", json!({"w":30,"d":22,"h":7})),
        )?;
        commands::call(
            &mut project,
            &command(
                "drill",
                json!({
                    "id":1,"point":[10,9,7],"inward":[0,0,-1],"diameter":6,"depth":5,
                }),
            ),
        )?;
        let camera = Camera {
            center: [15., 11., 3.5],
            yaw: 0.2,
            pitch: -1.05,
            distance: 44.,
            ortho: false,
        };
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(900., 670.));
        let ctx = egui::Context::default();
        let mut dimensions = Dimensions {
            options: Options {
                enabled: true,
                axes: [false; 3],
                diameters: false,
                depth: false,
                remaining: false,
                radii: false,
                spacing: false,
                ..Options::default()
            },
            ..Dimensions::default()
        };
        let result = ctx.run(
            egui::RawInput {
                screen_rect: Some(rect),
                ..Default::default()
            },
            |ctx| {
                dimensions.draw(
                    &ctx.layer_painter(egui::LayerId::background()),
                    rect,
                    &camera,
                    &project,
                    &[],
                    None,
                    Theme::new(true),
                );
            },
        );
        let labels: Vec<_> = result
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        for value in ["7.00 мм", "17.00 мм", "6.00 мм", "10.00 мм"] {
            assert!(
                labels.contains(&value),
                "missing {value}; labels: {labels:?}"
            );
        }
        Ok(())
    }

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
            options: Options {
                enabled: true,
                mode: Mode::Object,
                ..Options::default()
            },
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
                    dimensions.draw(
                        &painter,
                        rect,
                        camera,
                        project,
                        &[],
                        None,
                        Theme::new(false),
                    );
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
