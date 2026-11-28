use crate::{commands::Project, gpu::Renderer, import::Asset, scene::Camera, theme::Theme};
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
    camera: Camera,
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
            camera: Camera::default(),
            error: None,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, theme: Theme, renderer: Option<&Renderer>) -> bool {
        for response in self.receiver.try_iter() {
            self.busy = false;
            match response {
                Response::Loaded(clips, project) => {
                    self.camera.frame(&project, false);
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
        egui::Window::new("Анимация модели")
            .open(&mut open)
            .default_width(760.)
            .min_width(420.)
            .show(ctx, |ui| {
                ui.heading(&self.label);
                if let Some(error) = &self.error {
                    ui.label(error);
                }
                if let Some(project) = &self.project {
                    let (response, painter) = ui.allocate_painter(
                        egui::vec2(
                            ui.available_width(),
                            (ctx.screen_rect().height() * 0.48).clamp(180., 520.),
                        ),
                        egui::Sense::drag(),
                    );
                    if response.dragged() {
                        self.camera
                            .orbit(ui.input(|input| input.pointer.delta()), false);
                    }
                    if response.hovered() {
                        let scroll = ui.input(|input| input.smooth_scroll_delta.y);
                        self.camera.distance =
                            (self.camera.distance * (-scroll * 0.002).exp()).clamp(0.1, 1e7);
                    }
                    painter.rect_filled(response.rect, 9., theme.scene);
                    crate::scene::draw(
                        &painter,
                        response.rect,
                        project,
                        theme,
                        &self.camera,
                        None,
                        None,
                        renderer,
                        None,
                    );
                    if self.clips.is_empty() {
                        ui.weak("Файл содержит статическую сцену без клипов.");
                    }
                } else if self.busy {
                    ui.spinner();
                    ui.label("Читается сцена и анимация…");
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
            });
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
}
