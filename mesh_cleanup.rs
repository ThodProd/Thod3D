use crate::{
    commands::Project,
    geometry,
    model::{Kind, Mesh, Part, TextureMap, IDENTITY},
    scene::{self, Camera, Picker},
    theme::Theme,
};
use anyhow::{ensure, Result};
use eframe::egui::{self, Pos2, Rect, Response, Vec2};
use std::{
    collections::{BTreeSet, HashSet},
    sync::{mpsc, Arc},
};

const MARK: egui::Color32 = egui::Color32::from_rgb(255, 190, 83);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Brush,
    Frame,
}

pub(crate) struct Selection {
    id: u32,
    mesh: Arc<Mesh>,
    faces: BTreeSet<usize>,
    highlight: Vec<usize>,
    radius: f32,
    fragment_percent: f32,
    mode: Mode,
    stroke_from: Option<Pos2>,
    pending: Option<mpsc::Receiver<Vec<usize>>>,
    notice: String,
}

#[derive(PartialEq, Eq)]
pub(crate) enum Action {
    Keep,
    Close,
    Remove,
}

impl Selection {
    pub(crate) fn new(part: &Part) -> Self {
        Self {
            id: part.id,
            mesh: part.mesh.clone(),
            faces: BTreeSet::new(),
            highlight: Vec::new(),
            radius: 23.,
            fragment_percent: 1.,
            mode: Mode::Brush,
            stroke_from: None,
            pending: None,
            notice: String::new(),
        }
    }

    pub(crate) fn matches(&self, part: &Part) -> bool {
        self.id == part.id && !part.locked && Arc::ptr_eq(&self.mesh, &part.mesh)
    }

    pub(crate) fn rebind(&mut self, part: &Part) {
        self.mesh = part.mesh.clone();
        self.faces.clear();
        self.refresh_highlight();
        self.stroke_from = None;
        self.pending = None;
        self.notice.clear();
    }

    pub(crate) fn highlight(&self) -> (u32, &[usize]) {
        (self.id, &self.highlight)
    }

    pub(crate) fn panel(&mut self, ui: &mut egui::Ui, theme: Theme) -> Action {
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(faces) => {
                    self.pending = None;
                    self.notice = if faces.is_empty() {
                        "Мелкие отдельные фрагменты не найдены.".into()
                    } else {
                        format!("Автовыделение отметило граней: {}", faces.len())
                    };
                    self.faces.extend(faces);
                    self.refresh_highlight();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.notice = "Не удалось выполнить автовыделение.".into();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        ui.separator();
        ui.strong("Очистка сетки");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.mode, Mode::Brush, "Кисть");
            ui.selectable_value(&mut self.mode, Mode::Frame, "Рамка");
        });
        if self.mode == Mode::Brush {
            ui.add(egui::Slider::new(&mut self.radius, 4.0..=65.).text("Радиус кисти"));
            ui.weak("Кисть отмечает видимые грани.");
        } else {
            ui.weak("Рамка выделяет грани по центру, сквозь всю модель.");
        }
        ui.weak("Shift снимает выделение. Alt + ЛКМ вращает вид.");
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(self.pending.is_none(), egui::Button::new("Автовыделение"))
                .clicked()
            {
                let (send, receive) = mpsc::channel();
                let mesh = self.mesh.clone();
                let threshold = self.fragment_percent;
                let ctx = ui.ctx().clone();
                match std::thread::Builder::new()
                    .name("thod3d-mesh-cleanup".into())
                    .spawn(move || {
                        let _ = send.send(suggest(&mesh, threshold));
                        ctx.request_repaint();
                    }) {
                    Ok(_) => {
                        self.pending = Some(receive);
                        self.notice.clear();
                    }
                    Err(error) => self.notice = format!("Автовыделение недоступно: {error}"),
                }
            }
            if self.pending.is_some() {
                ui.spinner();
            }
        });
        ui.add(
            egui::Slider::new(&mut self.fragment_percent, 0.1..=30.)
                .logarithmic(true)
                .suffix(" %")
                .text("Размер фрагмента"),
        )
        .on_hover_text("Удаляемые фрагменты сравниваются по площади с крупной частью модели.");
        if !self.notice.is_empty() {
            ui.weak(&self.notice);
        }
        ui.label(format!("Выделено граней: {}", self.faces.len()));
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!self.faces.is_empty(), egui::Button::new("Сбросить"))
                .clicked()
            {
                self.faces.clear();
                self.notice.clear();
                self.refresh_highlight();
            }
            if ui.button("Закрыть").clicked() {
                return Action::Close;
            }
            if ui
                .add_enabled(
                    !self.faces.is_empty(),
                    crate::chrome::primary("Удалить выделенное", theme),
                )
                .clicked()
            {
                return Action::Remove;
            }
            Action::Keep
        })
        .inner
    }

    pub(crate) fn viewport(
        &mut self,
        ui: &egui::Ui,
        response: &Response,
        painter: &egui::Painter,
        camera: &Camera,
        picker: &mut Picker,
        project: &Project,
    ) {
        let rect = response.rect;
        let (modifiers, pressed, down, released, pointer) = ui.input(|input| {
            (
                input.modifiers,
                input.pointer.primary_pressed(),
                input.pointer.primary_down(),
                input.pointer.primary_released(),
                input.pointer.interact_pos(),
            )
        });
        if modifiers.alt || ui.input(|input| input.key_down(egui::Key::Space)) {
            self.stroke_from = None;
            return;
        }
        let eligible = response.contains_pointer() || self.stroke_from.is_some();
        let Some(pointer) = pointer.filter(|_| eligible) else {
            return;
        };
        let pointer = rect.clamp(pointer);
        let erasing = modifiers.shift;
        if self.mode == Mode::Frame {
            if pressed && response.contains_pointer() {
                self.stroke_from = Some(pointer);
            }
            if let Some(start) = self.stroke_from {
                let area = Rect::from_two_pos(start, pointer);
                if !released && down {
                    painter.rect_filled(area, 0., MARK.gamma_multiply(0.16));
                    painter.rect_stroke(area, 0., egui::Stroke::new(1.2_f32, MARK));
                } else {
                    self.stroke_from = None;
                    let mut changed = false;
                    if area.size().length() < 4. {
                        changed = self.paint(picker, camera, rect, pointer, project, erasing);
                    } else if let Ok(part) = project.part(self.id) {
                        for (index, face) in part.mesh.tris.iter().enumerate() {
                            let position = scene::scale(
                                scene::add(scene::add(face[0], face[1]), face[2]),
                                1. / 3.,
                            );
                            let (point, depth) =
                                camera.project(rect, scene::add(position, part.pos));
                            if depth > 0.01 && area.contains(point) {
                                changed |= self.mark(index, erasing);
                            }
                        }
                    }
                    if changed {
                        self.refresh_highlight();
                    }
                }
            }
        } else {
            if response.contains_pointer() {
                painter.circle_stroke(pointer, self.radius, egui::Stroke::new(1.3_f32, MARK));
            }
            if down
                && (self.stroke_from.is_some()
                    || pressed && response.contains_pointer()
                    || response.dragged_by(egui::PointerButton::Primary))
            {
                let before = self.stroke_from.replace(pointer).unwrap_or(pointer);
                let steps = ((pointer - before).length() / (self.radius * 0.5))
                    .ceil()
                    .clamp(1., 6.) as usize;
                let mut changed = false;
                for step in 1..=steps {
                    let center = before + (pointer - before) * (step as f32 / steps as f32);
                    for y in -3..=3 {
                        for x in -3..=3 {
                            if x * x + y * y > 9 {
                                continue;
                            }
                            let point = center + Vec2::new(x as f32, y as f32) * (self.radius / 3.);
                            if rect.contains(point) {
                                changed |=
                                    self.paint(picker, camera, rect, point, project, erasing);
                            }
                        }
                    }
                }
                if changed {
                    self.refresh_highlight();
                }
            } else if !down {
                let was_painting = self.stroke_from.take().is_some();
                if !was_painting
                    && response.clicked_by(egui::PointerButton::Primary)
                    && self.paint(picker, camera, rect, pointer, project, erasing)
                {
                    self.refresh_highlight();
                }
            }
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
    }

    fn paint(
        &mut self,
        picker: &mut Picker,
        camera: &Camera,
        rect: Rect,
        point: Pos2,
        project: &Project,
        erasing: bool,
    ) -> bool {
        picker
            .pick(camera, rect, point, project)
            .filter(|face| face.id == self.id)
            .is_some_and(|face| self.mark(face.triangle, erasing))
    }

    fn mark(&mut self, index: usize, erasing: bool) -> bool {
        if erasing {
            self.faces.remove(&index)
        } else {
            self.faces.insert(index)
        }
    }

    fn refresh_highlight(&mut self) {
        self.highlight.clear();
        self.highlight.extend(self.faces.iter().copied());
    }

    pub(crate) fn delete(&self, project: &mut Project) -> Result<usize> {
        let part = project.get(self.id)?;
        ensure!(
            self.matches(part),
            "Сетка изменилась. Выделите грани заново."
        );
        let removed = remove_faces(part, &self.faces)?;
        project.face = None;
        Ok(removed)
    }
}

pub(crate) fn suggest(mesh: &Mesh, percent: f32) -> Vec<usize> {
    let roots = geometry::shell_roots(mesh);
    let mut areas = vec![0.; mesh.tris.len()];
    let mut broken = vec![false; mesh.tris.len()];
    let mut seen = HashSet::new();
    for (index, (triangle, &root)) in mesh.tris.iter().zip(&roots).enumerate() {
        let mut key = triangle.map(geometry::vertex_key);
        key.sort_unstable();
        let normal = geometry::cross(
            scene::sub(triangle[1], triangle[0]),
            scene::sub(triangle[2], triangle[0]),
        );
        let area = f64::from(geometry::dot(normal, normal)).sqrt() * 0.5;
        if !area.is_finite() || area <= 1e-10 || !seen.insert(key) {
            broken[index] = true;
        } else {
            areas[root] += area;
        }
    }
    let largest = areas.iter().copied().fold(0.0_f64, f64::max);
    let limit = largest * f64::from(percent.clamp(0., 30.)) / 100.;
    roots
        .into_iter()
        .enumerate()
        .filter_map(|(index, root)| {
            (broken[index] || largest > 0. && areas[root] < limit).then_some(index)
        })
        .collect()
}

pub(crate) fn remove_faces(part: &mut Part, faces: &BTreeSet<usize>) -> Result<usize> {
    let before = part.mesh.tris.len();
    ensure!(
        !faces.is_empty() && faces.last().is_some_and(|&index| index < before),
        "Грани не выбраны"
    );
    ensure!(
        faces.len() < before,
        "Нельзя удалить все грани детали. Снимите часть выделения."
    );
    let keep: Vec<_> = (0..before).filter(|index| !faces.contains(index)).collect();
    let texture = part.render_texture().map(|texture| {
        Arc::new(TextureMap {
            image: texture.image.clone(),
            faces: keep.iter().map(|&index| texture.faces[index]).collect(),
        })
    });
    let colors = part
        .render_face_colors()
        .map(|colors| Arc::new(keep.iter().map(|&index| colors[index]).collect()));
    part.mesh = Arc::new(Mesh {
        tris: keep.iter().map(|&index| part.mesh.tris[index]).collect(),
    });
    part.kind = Kind::Imported;
    part.base = None;
    part.holes.clear();
    part.edge_finishes.clear();
    part.xf = IDENTITY;
    part.source = None;
    part.texture_sources = None;
    part.has_animation = Some(false);
    part.animation_edits.clear();
    part.texture = texture;
    part.face_colors = colors;
    Ok(faces.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TextureImage;

    #[test]
    fn suggests_small_shells_and_keeps_remaining_texture_coordinates() {
        let main = [[0., 0., 0.], [10., 0., 0.], [0., 10., 0.]];
        let attached = [[10., 0., 0.], [10., 10., 0.], [0., 10., 0.]];
        let scrap = [[35., 0., 0.], [35.5, 0., 0.], [35., 0.5, 0.]];
        let mut project = Project::default();
        let id = project.add("Скан", Kind::Imported, [0.; 3]);
        let part = project.get(id).unwrap();
        part.mesh = Arc::new(Mesh {
            tris: vec![main, scrap, attached, main],
        });
        assert_eq!(suggest(&part.mesh, 1.), vec![1, 3]);
        let uvs = vec![[[0.; 2]; 3], [[0.1; 2]; 3], [[0.4; 2]; 3], [[0.7; 2]; 3]];
        part.texture = Some(Arc::new(TextureMap {
            image: Arc::new(TextureImage {
                width: 1,
                height: 1,
                rgba: vec![20, 40, 60, 255],
            }),
            faces: uvs.clone(),
        }));
        part.face_colors = Some(Arc::new(vec![[[50; 3]; 3]; 4]));
        assert!(remove_faces(part, &BTreeSet::from([0, 1, 2, 3])).is_err());
        assert_eq!(remove_faces(part, &BTreeSet::from([1, 3])).unwrap(), 2);
        assert_eq!(part.mesh.tris, vec![main, attached]);
        assert_eq!(part.render_texture().unwrap().faces, vec![uvs[0], uvs[2]]);
        assert_eq!(part.render_face_colors().unwrap().len(), 2);
    }
}
