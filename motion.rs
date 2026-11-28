use crate::{commands::Project, import::Asset, scene::Camera};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

pub type Edits = BTreeMap<usize, ClipEdit>;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipEdit {
    start: f32,
    end: Option<f32>,
    speed: f32,
    reverse: bool,
    repeat: bool,
    muted_layers: Vec<usize>,
}

impl Default for ClipEdit {
    fn default() -> Self {
        Self { start: 0., end: None, speed: 1., reverse: false, repeat: true, muted_layers: Vec::new() }
    }
}

impl ClipEdit {
    fn bounds(&self, duration: f32) -> (f32, f32) {
        let end = self.end.unwrap_or(duration).clamp(0., duration);
        (self.start.clamp(0., end), end)
    }
}

enum Response {
    Loaded(Vec<crate::import::Clip>, Project),
    Frame(Project),
    Error(String),
}

#[derive(Clone, PartialEq)]
struct Sample {
    clip: usize,
    time: f32,
    layers: Vec<bool>,
}

pub struct Motion {
    label: String,
    sender: mpsc::SyncSender<Sample>,
    receiver: mpsc::Receiver<Response>,
    clips: Vec<crate::import::Clip>,
    sample: Sample,
    sent: Option<Sample>,
    last_tick: Instant,
    busy: bool,
    playing: bool,
    project: Option<Project>,
    frame_on_load: bool,
    targets: Vec<u32>,
    edits: Edits,
    saved: Edits,
    editing: bool,
    apply: bool,
    autoplay: bool,
    error: Option<String>,
}

impl Motion {
    pub fn open(
        path: PathBuf,
        textures: crate::import::TextureSources,
        ctx: egui::Context,
    ) -> Self {
        let (send, receiver) = mpsc::channel();
        let (sender, requests) = mpsc::sync_channel::<Sample>(1);
        let label = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let name = label.clone();
        std::thread::spawn(move || {
            let post = |response| {
                let result = send.send(response).is_ok();
                ctx.request_repaint();
                result
            };
            let build = |asset: &Asset, sample: Option<&Sample>| {
                let mut project = Project::default();
                asset.append(
                    &mut project,
                    &name,
                    sample.map(|sample| sample.clip),
                    sample.map_or(0., |sample| sample.time),
                    sample.map_or(&[][..], |sample| &sample.layers),
                )?;
                anyhow::Ok(project)
            };
            let asset = match Asset::load_with_textures(&path, &textures).and_then(|asset| {
                let project = build(&asset, None)?;
                Ok((project, asset))
            }) {
                Ok((project, asset)) => {
                    if !post(Response::Loaded(asset.clips(), project)) {
                        return;
                    }
                    asset
                }
                Err(error) => {
                    post(Response::Error(format!("{error:#}")));
                    return;
                }
            };
            while let Ok(sample) = requests.recv() {
                let response = match build(&asset, Some(&sample)) {
                    Ok(project) => Response::Frame(project),
                    Err(error) => Response::Error(format!("{error:#}")),
                };
                if !post(response) {
                    return;
                }
            }
        });
        Self {
            label,
            sender,
            receiver,
            clips: Vec::new(),
            sample: Sample {
                clip: 0,
                time: 0.,
                layers: Vec::new(),
            },
            sent: None,
            last_tick: Instant::now(),
            busy: true,
            playing: false,
            project: None,
            frame_on_load: false,
            targets: Vec::new(),
            edits: Edits::new(),
            saved: Edits::new(),
            editing: false,
            apply: false,
            autoplay: false,
            error: None,
        }
    }

    pub fn controls(&mut self, ui: &mut egui::Ui) -> bool {
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        for response in self.receiver.try_iter() {
            self.busy = false;
            match response {
                Response::Loaded(clips, project) => {
                    self.last_tick = now;
                    self.frame_on_load = true;
                    self.project = Some(project);
                    self.sample.layers = clips
                        .first()
                        .map_or_else(Vec::new, |clip| vec![true; clip.layers.len()]);
                    self.clips = clips;
                    if let Some(clip) = self.clips.first() {
                        let edit = self.edits.get(&0).cloned().unwrap_or_default();
                        let (start, end) = edit.bounds(clip.duration);
                        self.sample.time = if edit.reverse { end } else { start };
                        self.playing = self.autoplay && end > start;
                    }
                }
                Response::Frame(project) => self.project = Some(project),
                Response::Error(error) => {
                    self.playing = false;
                    self.error = Some(error);
                }
            }
        }
        let delta = now.saturating_duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;
        if self.playing {
            let duration = self.clips[self.sample.clip].duration;
            let edit = self.edits.get(&self.sample.clip).cloned().unwrap_or_default();
            let (start, end) = edit.bounds(duration);
            let direction = if edit.reverse { -1. } else { 1. };
            let next = self.sample.time + delta * edit.speed.clamp(0.1, 4.) * direction;
            if edit.repeat && end > start {
                self.sample.time = start + (next - start).rem_euclid(end - start);
            } else {
                self.sample.time = next.clamp(start, end);
                self.playing = next > start && next < end;
            }
            if self.playing {
                ctx.request_repaint_after(Duration::from_millis(32));
            }
        }
        let mut open = true;
        ui.horizontal(|ui| {
            ui.strong("Анимация");
            ui.add(egui::Label::new(&self.label).truncate());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                open = !ui.button("Закрыть").on_hover_text("Esc").clicked();
            });
        });
        if let Some(error) = &self.error {
            ui.label(error);
        } else if self.project.is_none() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Читается сцена и анимация…");
            });
        } else if self.clips.is_empty() {
            ui.weak("Файл содержит статическую сцену без клипов.");
        }
        if !self.clips.is_empty() {
            let before = self.sample.clip;
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(if self.playing {
                        "Пауза"
                    } else {
                        "Воспроизвести"
                    })
                    .clicked()
                {
                    self.playing = !self.playing;
                    if self.playing {
                        let clip = &self.clips[self.sample.clip];
                        let edit = self.edits.get(&self.sample.clip).cloned().unwrap_or_default();
                        let (start, end) = edit.bounds(clip.duration);
                        if edit.reverse && self.sample.time <= start {
                            self.sample.time = end;
                        } else if !edit.reverse && self.sample.time >= end {
                            self.sample.time = start;
                        }
                    }
                }
                if ui.button("Сначала").clicked() {
                    let clip = &self.clips[self.sample.clip];
                    let edit = self.edits.get(&self.sample.clip).cloned().unwrap_or_default();
                    let (start, end) = edit.bounds(clip.duration);
                    self.sample.time = if edit.reverse { end } else { start };
                }
                egui::ComboBox::from_id_salt("motion-clip")
                    .selected_text(&self.clips[self.sample.clip].name)
                    .show_ui(ui, |ui| {
                        for (index, clip) in self.clips.iter().enumerate() {
                            ui.selectable_value(&mut self.sample.clip, index, &clip.name);
                        }
                    });
                ui.toggle_value(&mut self.editing, "Редактировать клип");
            });
            let clip = &self.clips[self.sample.clip];
            let mut edit = self.edits.get(&self.sample.clip).cloned().unwrap_or_default();
            let (start, end) = edit.bounds(clip.duration);
            if before != self.sample.clip {
                self.sample.time = if edit.reverse { end } else { start };
            }
            self.sample.time = self.sample.time.clamp(start, end);
            let timeline = ui.add(
                egui::Slider::new(&mut self.sample.time, start..=end)
                    .suffix(" с")
                    .custom_formatter(|value, _| format!("{value:.2}"))
                    .text("Время"),
            );
            if timeline.changed() {
                self.playing = false;
            }
            if self.editing {
                ui.horizontal_wrapped(|ui| {
                    let mut start = start;
                    let mut end = end;
                    ui.label("Начало");
                    if ui.add(egui::DragValue::new(&mut start).range(0. ..=end).speed(0.02).suffix(" с")).changed() {
                        edit.start = start;
                    }
                    ui.label("Конец");
                    if ui.add(egui::DragValue::new(&mut end).range(start..=clip.duration).speed(0.02).suffix(" с")).changed() {
                        edit.end = (end != clip.duration).then_some(end);
                    }
                    ui.label("Скорость");
                    ui.add(egui::DragValue::new(&mut edit.speed).range(0.1..=4.).speed(0.01).suffix("×"));
                    ui.checkbox(&mut edit.reverse, "Обратный ход");
                    ui.checkbox(&mut edit.repeat, "Повторять");
                });
                if !clip.layers.is_empty() {
                    ui.collapsing("Слои анимации FBX", |ui| {
                        for (index, name) in clip.layers.iter().enumerate() {
                            let mut active = !edit.muted_layers.contains(&index);
                            let label = if name.is_empty() { format!("Слой {}", index + 1) } else { name.clone() };
                            if ui.checkbox(&mut active, label).changed() {
                                if active {
                                    edit.muted_layers.retain(|&item| item != index);
                                } else {
                                    edit.muted_layers.push(index);
                                    edit.muted_layers.sort_unstable();
                                }
                            }
                        }
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Сбросить клип").clicked() {
                        edit = ClipEdit::default();
                    }
                    if edit == ClipEdit::default() {
                        self.edits.remove(&self.sample.clip);
                    } else {
                        self.edits.insert(self.sample.clip, edit.clone());
                    }
                    if self.targets.is_empty() {
                        ui.weak("Чтобы сохранить правки, сначала импортируйте модель.");
                    } else if ui.add_enabled(self.saved != self.edits, egui::Button::new("Применить к проекту")).clicked() {
                        self.apply = true;
                    }
                });
            }
            let (start, end) = edit.bounds(clip.duration);
            self.sample.time = self.sample.time.clamp(start, end);
            self.sample.layers = (0..clip.layers.len()).map(|index| !edit.muted_layers.contains(&index)).collect();
        }
        if open && !self.clips.is_empty() && !self.busy && self.sent.as_ref() != Some(&self.sample)
        {
            if self.sender.try_send(self.sample.clone()).is_ok() {
                self.sent = Some(self.sample.clone());
                self.error = None;
                self.busy = true;
            }
        }
        open
    }
    pub fn attach(&mut self, project: &Project, id: u32) {
        let Ok(part) = project.part(id) else { return };
        let root = |mut group: u32| {
            for _ in 0..32 {
                let Some(parent) = project
                    .groups
                    .iter()
                    .find(|entry| entry.id == group)
                    .and_then(|entry| entry.parent)
                else {
                    break;
                };
                group = parent;
            }
            group
        };
        self.targets = if let Some(group) = part.group {
            let group = root(group);
            project
                .parts
                .iter()
                .filter(|entry| {
                    entry.has_animation != Some(false)
                        && entry.source == part.source
                        && entry.group.is_some_and(|id| root(id) == group)
                })
                .map(|entry| entry.id)
                .collect()
        } else {
            vec![id]
        };
        self.edits = self.targets.iter().filter_map(|id| project.part(*id).ok())
            .find(|part| !part.animation_edits.is_empty()).map_or_else(Edits::new, |part| part.animation_edits.clone());
        self.saved = self.edits.clone();
        self.autoplay = true;
    }

    pub fn take_edits(&mut self) -> Option<(Vec<u32>, Edits)> {
        if std::mem::take(&mut self.apply) {
            self.saved = self.edits.clone();
            Some((self.targets.clone(), self.saved.clone()))
        } else {
            None
        }
    }

    pub fn take_fit(&mut self) -> bool {
        std::mem::take(&mut self.frame_on_load)
    }

    pub fn display<'a>(&'a self, project: &'a Project) -> std::borrow::Cow<'a, Project> {
        use std::borrow::Cow;
        let Some(frame) = &self.project else {
            return Cow::Borrowed(project);
        };
        if self.targets.is_empty() {
            return Cow::Borrowed(frame);
        }
        let mut display = project.clone();
        display.selection.retain(|id| !self.targets.contains(id));
        let mut by_name = std::collections::HashMap::<_, std::collections::VecDeque<_>>::new();
        for part in &frame.parts {
            by_name
                .entry(part.name.as_str())
                .or_default()
                .push_back(part);
        }
        for (index, id) in self.targets.iter().enumerate() {
            let Ok(part) = display.get(*id) else { continue };
            let pose = by_name
                .get_mut(part.name.as_str())
                .and_then(|parts| parts.pop_front())
                .or_else(|| (frame.parts.len() == self.targets.len()).then(|| &frame.parts[index]));
            if let Some(pose) = pose {
                part.mesh = pose.mesh.clone();
                if part.xf != crate::model::IDENTITY {
                    std::sync::Arc::make_mut(&mut part.mesh).transform(&part.xf);
                }
            } else {
                part.visible = false;
            }
        }
        Cow::Owned(display)
    }

    pub fn fit_camera(&self, camera: &mut Camera, display: &Project) {
        let mut focus = display.clone();
        focus.selection = self.targets.clone();
        camera.frame(&focus, !self.targets.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an animated USDZ fixture"]
    fn geometry_keeps_animating_while_playback_controls_are_visible() -> anyhow::Result<()> {
        let source = PathBuf::from(std::env::var_os("THOD3D_TEST_USDZ")
            .ok_or_else(|| anyhow::anyhow!("Missing animated USDZ fixture"))?);
        let ctx = egui::Context::default();
        let mut project = Project::default();
        crate::import::import(&mut project, &source, 1.)?;
        let mut motion = Motion::open(source, Default::default(), ctx.clone());
        motion.attach(&project, project.parts[0].id);
        let deadline = Instant::now() + Duration::from_secs(25);
        let mut first = None;
        while Instant::now() < deadline {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| { motion.controls(ui); });
            });
            if !motion.clips.is_empty() {
                assert!(motion.playing, "the timeline stopped during playback");
                if let Some(frame) = &motion.project {
                    if let Some(part) = frame.parts.iter().filter(|part| part.mesh.tris.len() >= 200).max_by_key(|part| part.mesh.tris.len()) {
                        let pose: Vec<_> = part.mesh.tris.iter().step_by(19).take(350).copied().collect();
                        let first_pose = first.get_or_insert_with(|| pose.clone());
                        if motion.sample.time > 0.1 && *first_pose != pose {
                            return Ok(());
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(47));
        }
        anyhow::bail!("Animated USDZ never advanced to another pose")
    }

    #[test]
    fn clip_edits_roundtrip_in_the_project() -> anyhow::Result<()> {
        let mut project = Project::default();
        crate::commands::call(&mut project, &crate::command("create_box", serde_json::json!({"w":6,"d":6,"h":6})))?;
        let edit = ClipEdit {
            start: 0.25, end: Some(1.5), speed: 0.75, reverse: true, repeat: false, muted_layers: vec![1],
        };
        project.get(1)?.animation_edits.insert(0, edit.clone());
        let folder = tempfile::tempdir()?;
        let file = folder.path().join("clip.thod3d");
        crate::project_file::save(&file, &project)?;
        let loaded = crate::project_file::load(&file)?;
        let restored = &loaded.part(1)?.animation_edits[&0];
        assert!(restored == &edit);
        assert_eq!(restored.bounds(1.), (0.25, 1.));
        Ok(())
    }
}
