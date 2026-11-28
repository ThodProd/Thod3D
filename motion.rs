use crate::{commands::Project, import::Asset, scene::Camera};
use eframe::egui;
use std::{
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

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
            error: None,
        }
    }

    pub fn controls(&mut self, ui: &mut egui::Ui) -> bool {
        let ctx = ui.ctx().clone();
        for response in self.receiver.try_iter() {
            self.busy = false;
            match response {
                Response::Loaded(clips, project) => {
                    self.frame_on_load = true;
                    self.project = Some(project);
                    self.sample.layers = clips
                        .first()
                        .map_or_else(Vec::new, |clip| vec![true; clip.layers.len()]);
                    self.clips = clips;
                }
                Response::Frame(project) => self.project = Some(project),
                Response::Error(error) => {
                    self.playing = false;
                    self.error = Some(error);
                }
            }
        }
        let now = Instant::now();
        let delta = now.saturating_duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;
        if self.playing {
            let duration = self.clips[self.sample.clip].duration;
            self.sample.time = (self.sample.time + delta).rem_euclid(duration.max(0.001));
            ctx.request_repaint_after(Duration::from_millis(32));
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
                }
                if ui.button("Сначала").clicked() {
                    self.sample.time = 0.;
                }
                egui::ComboBox::from_id_salt("motion-clip")
                    .selected_text(&self.clips[self.sample.clip].name)
                    .show_ui(ui, |ui| {
                        for (index, clip) in self.clips.iter().enumerate() {
                            ui.selectable_value(&mut self.sample.clip, index, &clip.name);
                        }
                    });
            });
            let clip = &self.clips[self.sample.clip];
            if before != self.sample.clip {
                self.sample.layers = vec![true; clip.layers.len()];
                self.sample.time = 0.;
            }
            let timeline = ui.add(
                egui::Slider::new(&mut self.sample.time, 0.0..=clip.duration.max(0.001))
                    .suffix(" с")
                    .fixed_decimals(2)
                    .text("Время"),
            );
            if timeline.dragged() {
                self.playing = false;
            }
            if !clip.layers.is_empty() {
                ui.collapsing("Слои анимации FBX", |ui| {
                    for (index, (active, name)) in self
                        .sample
                        .layers
                        .iter_mut()
                        .zip(clip.layers.iter())
                        .enumerate()
                    {
                        ui.checkbox(
                            active,
                            if name.is_empty() {
                                format!("Слой {}", index + 1)
                            } else {
                                name.clone()
                            },
                        );
                    }
                });
            }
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
                    entry.source == part.source && entry.group.is_some_and(|id| root(id) == group)
                })
                .map(|entry| entry.id)
                .collect()
        } else {
            vec![id]
        };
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
