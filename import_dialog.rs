use crate::{chrome, commands::Project, import, theme::Theme, worker::Job};
use eframe::egui::{self, Align, Align2, Color32, Frame, RichText, Stroke, Vec2};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

const PREVIEW_SIZE: u32 = 224;

enum Thumbnail {
    Reading(Receiver<Option<Vec<u8>>>),
    Ready(egui::TextureHandle),
    Unavailable,
}

pub struct Request {
    path: PathBuf,
    scale: f32,
    center: bool,
    textures: import::TextureSources,
    thumbnail: Thumbnail,
    blender: Option<PathBuf>,
    needs_blender: bool,
    error: Option<String>,
}

pub enum Choice {
    Pending,
    Import,
    Cancel,
}

impl Request {
    pub fn new(path: PathBuf, ctx: &egui::Context) -> Self {
        let needs_blender = import::uses_blender(&path);
        let extension = import::extension(&path);
        let thumbnail =
            if import::NATIVE_FORMATS.contains(&extension.as_str()) || extension == "blend" {
                let (send, receive) = mpsc::channel();
                let source = path.clone();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let result = crate::thumbnail::preview(&source, PREVIEW_SIZE);
                    let _ = send.send(result.ok());
                    ctx.request_repaint();
                });
                Thumbnail::Reading(receive)
            } else {
                Thumbnail::Unavailable
            };
        Self {
            path,
            scale: 1.,
            center: false,
            textures: import::TextureSources::default(),
            thumbnail,
            blender: needs_blender.then(import::blender::locate).flatten(),
            needs_blender,
            error: None,
        }
    }

    pub fn into_job(self, project: Project) -> Job {
        Job::Import {
            project,
            path: self.path,
            scale: self.scale,
            center: self.center,
            textures: self.textures,
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Thumbnail::Reading(receive) = &self.thumbnail else {
            return;
        };
        let mut bytes = match receive.try_recv() {
            Ok(Some(bytes)) => bytes,
            Ok(None) | Err(TryRecvError::Disconnected) => {
                self.thumbnail = Thumbnail::Unavailable;
                return;
            }
            Err(TryRecvError::Empty) => return,
        };
        for pixel in bytes.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        let size = PREVIEW_SIZE as usize;
        self.thumbnail = Thumbnail::Ready(ctx.load_texture(
            "import-preview",
            egui::ColorImage::from_rgba_premultiplied([size; 2], &bytes),
            egui::TextureOptions::LINEAR,
        ));
    }

    pub fn show(&mut self, ctx: &egui::Context, theme: Theme) -> Choice {
        self.poll(ctx);
        let mut open = true;
        let mut choice = Choice::Pending;
        let extension = import::extension(&self.path);
        egui::Window::new("Импорт модели")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([568., 320.])
            .min_size([488., 290.])
            .default_pos(ctx.screen_rect().center() - egui::vec2(300., 180.))
            .frame(window_frame(theme))
            .show(ctx, |ui| {
                theme.apply_to_ui(ui);
                let title = self
                    .path
                    .file_name()
                    .unwrap_or(self.path.as_os_str())
                    .to_string_lossy();
                ui.add(egui::Label::new(RichText::new(title).size(20.).strong()).truncate())
                    .on_hover_text(self.path.display().to_string());
                let format = if extension.is_empty() {
                    "Файл".into()
                } else {
                    extension.to_uppercase()
                };
                let size = self
                    .path
                    .metadata()
                    .ok()
                    .map(|meta| format!("  ·  {:.1} МиБ", meta.len() as f64 / 1_048_576.))
                    .unwrap_or_default();
                ui.label(RichText::new(format!("{format}{size}")).color(theme.muted));
                ui.add_space(12.);
                let width = ui.available_width();
                let side = (ui.available_height() - 48.).clamp(185., width * 0.44);
                ui.horizontal_top(|ui| {
                    self.preview(ui, theme, &format, side);
                    ui.add_space(12.);
                    ui.vertical(|ui| {
                        ui.set_width((width - side - 28.).max(230.));
                        ui.label(RichText::new("Размещение").strong().color(theme.text));
                        ui.checkbox(&mut self.center, "В центр и на рабочий стол");
                        if !import::has_units(&self.path) {
                            ui.add_space(6.);
                            ui.weak("Единицы в исходной модели");
                            ui.horizontal_wrapped(|ui| {
                                for (label, value) in
                                    [("мм", 1.), ("см", 10.), ("дюймы", 25.4), ("м", 1000.)]
                                {
                                    ui.selectable_value(&mut self.scale, value, label);
                                }
                            });
                        }
                        if matches!(
                            extension.as_str(),
                            "obj"
                                | "glb"
                                | "gltf"
                                | "fbx"
                                | "usd"
                                | "usdz"
                                | "usda"
                                | "usdc"
                                | "zip"
                        ) {
                            ui.add_space(10.);
                            ui.collapsing("Внешние текстуры", |ui| {
                                self.texture_sources(ui)
                            });
                        }
                        if self.needs_blender {
                            ui.add_space(10.);
                            ui.label(RichText::new("Импорт через Blender").strong());
                            if let Some(path) = &self.blender {
                                ui.weak("Blender подключён")
                                    .on_hover_text(path.display().to_string());
                            } else {
                                ui.weak("Укажите Blender, чтобы открыть этот формат.");
                                ui.hyperlink_to(
                                    "Скачать Blender",
                                    "https://www.blender.org/download/",
                                );
                            }
                            if ui
                                .button(if self.blender.is_some() {
                                    "Сменить Blender…"
                                } else {
                                    "Выбрать blender.exe…"
                                })
                                .clicked()
                            {
                                if let Some(path) = rfd::FileDialog::new()
                                    .set_title("Где установлен Blender?")
                                    .add_filter("Blender", &["exe"])
                                    .pick_file()
                                {
                                    match import::blender::remember(&path) {
                                        Ok(()) => {
                                            self.blender = Some(path);
                                            self.error = None;
                                        }
                                        Err(error) => self.error = Some(format!("{error:#}")),
                                    }
                                }
                            }
                            if let Some(message) = &self.error {
                                ui.colored_label(ui.visuals().error_fg_color, message);
                            }
                        }
                    });
                });
                ui.add_space(12.);
                ui.separator();
                ui.add_space(6.);
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            !self.needs_blender || self.blender.is_some(),
                            chrome::primary("Импортировать", theme),
                        )
                        .clicked()
                    {
                        choice = Choice::Import;
                    }
                    if ui.button("Отмена").clicked() {
                        choice = Choice::Cancel;
                    }
                });
            });
        if !open {
            Choice::Cancel
        } else {
            choice
        }
    }

    fn preview(&self, ui: &mut egui::Ui, theme: Theme, format: &str, side: f32) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 12., theme.scene);
        painter.rect_stroke(rect, 12., Stroke::new(1_f32, theme.border));
        match &self.thumbnail {
            Thumbnail::Ready(texture) => {
                painter.image(
                    texture.id(),
                    rect.shrink(8.),
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                    Color32::WHITE,
                );
            }
            state => {
                painter.text(
                    rect.center() - egui::vec2(0., 10.),
                    Align2::CENTER_CENTER,
                    format,
                    egui::FontId::proportional(22.),
                    theme.text,
                );
                painter.text(
                    rect.center() + egui::vec2(0., 18.),
                    Align2::CENTER_CENTER,
                    if matches!(state, Thumbnail::Reading(_)) {
                        "Готовим миниатюру…"
                    } else {
                        "Миниатюра недоступна"
                    },
                    egui::FontId::proportional(12.),
                    theme.muted,
                );
            }
        }
    }

    fn texture_sources(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Папка…").clicked() {
                if let Some(folder) = rfd::FileDialog::new()
                    .set_title("Выберите папку с текстурами")
                    .pick_folder()
                {
                    self.textures.directory = Some(folder);
                }
            }
            if ui.button("Файлы…").clicked() {
                if let Some(files) = rfd::FileDialog::new()
                    .set_title("Выберите файлы текстур")
                    .add_filter("Текстуры", &["png", "jpg", "jpeg"])
                    .pick_files()
                {
                    self.textures.files = files;
                }
            }
            if !self.textures.is_empty() && ui.button("Сбросить").clicked() {
                self.textures = import::TextureSources::default();
            }
        });
        if let Some(path) = &self.textures.directory {
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy();
            ui.add(egui::Label::new(name).truncate())
                .on_hover_text(path.display().to_string());
        }
        if !self.textures.files.is_empty() {
            ui.weak(format!("Файлов: {}", self.textures.files.len()));
        }
    }
}

pub fn window_frame(theme: Theme) -> Frame {
    Frame::window(&egui::Style::default())
        .fill(theme.main)
        .stroke(Stroke::new(1_f32, theme.border))
        .rounding(14.)
        .inner_margin(16.)
}

pub fn pick(project_only: bool) -> Option<PathBuf> {
    if project_only {
        return rfd::FileDialog::new()
            .set_title("Открыть проект Thod3D")
            .add_filter("Проект Thod3D", &["thod3d"])
            .pick_file();
    }
    rfd::FileDialog::new()
        .set_title("Открыть 3D-модель или проект")
        .add_filter("Модели и проекты", import::OPEN_FORMATS)
        .add_filter("Архив модели", &["zip"])
        .add_filter("Все файлы", &["*"])
        .pick_file()
}

pub fn label(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}
