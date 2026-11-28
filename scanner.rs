use crate::{chrome, commands::Project, gpu::Renderer, scene::Camera, theme::Theme};
use eframe::egui;
use reconstruct::{Event, Mesher, Quality};
use std::{
    fs,
    net::Ipv4Addr,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
};

mod export;
mod reconstruct;
mod server;

#[derive(Default)]
pub struct Scanner {
    pub open: bool,
    ip: Option<Ipv4Addr>,
    session: Option<server::Session>,
    qr: Option<egui::TextureHandle>,
    secure: bool,
    host: String,
    cert: Option<PathBuf>,
    key: Option<PathBuf>,
    engine: Option<PathBuf>,
    quality: Quality,
    mesher: Mesher,
    status: String,
    job: Option<(mpsc::Receiver<Event>, Arc<AtomicBool>)>,
    result: Option<PathBuf>,
    preview: Option<Project>,
    preview_pending: Option<mpsc::Receiver<anyhow::Result<Project>>>,
    camera: Camera,
    auto_started: bool,
    imported: bool,
    export_format: usize,
    exporting: Option<mpsc::Receiver<anyhow::Result<()>>>,
}

impl Drop for Scanner {
    fn drop(&mut self) {
        if let Some((_, cancel)) = &self.job {
            cancel.store(true, Ordering::Release);
        }
    }
}

impl Scanner {
    pub fn toggle(&mut self, ctx: &egui::Context) {
        self.open = !self.open;
        if self.open && self.session.is_none() && !self.secure {
            self.ip = self.ip.or_else(|| server::addresses().first().copied());
            if let Err(error) = self.start_session(ctx) {
                self.status = format!("{error:#}");
            }
        }
    }

    fn start_session(&mut self, ctx: &egui::Context) -> anyhow::Result<()> {
        let ip = self
            .ip
            .ok_or_else(|| anyhow::anyhow!("Не найден адрес локальной сети"))?;
        let tls = self
            .secure
            .then(|| {
                let cert = self
                    .cert
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Выберите сертификат TLS в PEM"))?;
                let key = self
                    .key
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Выберите ключ TLS в PEM"))?;
                anyhow::Ok(server::Tls {
                    domain: self.host.trim().to_owned(),
                    cert: fs::read(cert)?,
                    key: fs::read(key)?,
                })
            })
            .transpose()?;
        let session = server::Session::start(ip, tls, ctx.clone())?;
        self.qr = Some(qr(ctx, &session.address)?);
        self.session = Some(session);
        self.result = None;
        self.preview = None;
        self.preview_pending = None;
        self.auto_started = false;
        self.imported = false;
        self.status = "Откройте QR-код камерой телефона в той же сети Wi-Fi.".into();
        Ok(())
    }

    fn job(&mut self) -> (mpsc::Sender<Event>, Arc<AtomicBool>) {
        let (send, receive) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.job = Some((receive, cancel.clone()));
        (send, cancel)
    }

    fn start_reconstruction(&mut self, ctx: &egui::Context) {
        let (Some(engine), Some(session)) = (&self.engine, &self.session) else {
            return;
        };
        let work = reconstruct::Job {
            folder: session.folder.clone(),
            source_photos: session
                .state
                .lock()
                .unwrap()
                .photos
                .values()
                .map(|photo| {
                    session.folder.join("photos").join(format!(
                        "{}.{}",
                        photo.id,
                        if photo.mime == "image/jpeg" {
                            "jpg"
                        } else {
                            "png"
                        }
                    ))
                })
                .collect(),
            engine: engine.clone(),
            quality: self.quality,
            mesher: self.mesher,
        };
        let (send, cancel) = self.job();
        self.auto_started = true;
        self.result = None;
        self.preview = None;
        self.preview_pending = None;
        self.imported = false;
        self.status = "Запускается 3D-реконструкция…".into();
        work.start(send, ctx.clone(), cancel);
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(export) = &self.exporting {
            if let Ok(result) = export.try_recv() {
                self.exporting = None;
                self.status = match result {
                    Ok(()) => "Модель экспортирована.".into(),
                    Err(error) => format!("Не удалось экспортировать: {error:#}"),
                };
            }
        }
        if let Some((receiver, _)) = &self.job {
            let mut keep = true;
            for event in receiver.try_iter() {
                match event {
                    Event::Status(status) => self.status = status,
                    Event::Installed(result) => {
                        keep = false;
                        match result {
                            Ok(path) => {
                                self.engine = Some(path);
                                self.status =
                                    "COLMAP установлен. Обработка выполняется локально.".into();
                            }
                            Err(error) => self.status = error,
                        }
                    }
                    Event::Finished(result) => {
                        keep = false;
                        match result {
                            Ok(path) => {
                                self.result = Some(path.clone());
                                self.status = "Построены полигональная сетка и текстура.".into();
                                let (send, recv) = mpsc::channel();
                                self.preview_pending = Some(recv);
                                let ctx = ctx.clone();
                                std::thread::spawn(move || {
                                    let mut project = Project::default();
                                    let result = crate::import::import(&mut project, &path, 1.)
                                        .map(|_| {
                                            project.selection.clear();
                                            project
                                        });
                                    let _ = send.send(result);
                                    ctx.request_repaint();
                                });
                            }
                            Err(error) => self.status = error,
                        }
                    }
                }
            }
            if !keep {
                self.job = None;
            }
        }
        if let Some(recv) = &self.preview_pending {
            match recv.try_recv() {
                Ok(Ok(project)) => {
                    self.camera = Camera::default();
                    self.camera.frame(&project, false);
                    self.preview = Some(project);
                    self.preview_pending = None;
                }
                Ok(Err(error)) => {
                    self.status = format!("Сетка сохранена, предпросмотр недоступен: {error:#}");
                    self.preview_pending = None;
                    self.imported = true;
                }
                Err(_) => {}
            }
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        theme: Theme,
        ready: bool,
        renderer: Option<&Renderer>,
    ) -> Option<PathBuf> {
        self.poll(ctx);
        if self.engine.is_some()
            && self.job.is_none()
            && !self.auto_started
            && self
                .session
                .as_ref()
                .is_some_and(|session| session.state.lock().unwrap().finished)
        {
            self.start_reconstruction(ctx);
        }
        let mut import = if !self.imported && ready && self.preview.is_some() {
            self.imported = true;
            self.result.clone()
        } else {
            None
        };
        if !self.open {
            return import;
        }
        if self.engine.is_none() {
            self.engine = reconstruct::engine();
        }
        let mut open = self.open;
        egui::Window::new("3D-сканирование")
            .open(&mut open)
            .default_width(690.)
            .min_width(480.)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().max_height((ctx.screen_rect().height() * 0.79).max(280.)).show(ui, |ui| {
                    ui.heading("Сканирование телефоном");
                    self.connection(ui, theme);
                    ui.separator();
                    self.reconstruction(ui, theme);
                    if let (Some(path), Some(project)) = (&self.result, &self.preview) {
                        ui.separator();
                        ui.heading("Результат");
                        let (response, painter) = ui.allocate_painter(egui::vec2(ui.available_width(), 260.), egui::Sense::drag());
                        if response.dragged() { self.camera.orbit(ui.input(|i| i.pointer.delta()), false); }
                        if response.hovered() {
                            let delta = ui.input(|i| i.smooth_scroll_delta.y);
                            self.camera.distance = (self.camera.distance * (-delta * 0.002).exp()).clamp(0.1, 1e7);
                        }
                        painter.rect_filled(response.rect, 7., theme.scene);
                        crate::scene::draw(&painter, response.rect, project, theme, &self.camera, None, None, renderer, None);
                        ui.horizontal_wrapped(|ui| {
                            if ui.add_enabled(ready && import.is_none(), egui::Button::new("Импортировать ещё раз…")).clicked() {
                                import = Some(path.clone());
                            }
                            egui::ComboBox::from_id_salt("scan-export-format")
                                .selected_text(export::FORMATS[self.export_format].1)
                                .show_ui(ui, |ui| {
                                    for (index, (_, label)) in export::FORMATS.iter().enumerate() {
                                        ui.selectable_value(&mut self.export_format, index, *label);
                                    }
                                });
                            if ui.add_enabled(self.exporting.is_none(), egui::Button::new("Экспорт…")).clicked() {
                                let (extension, label) = export::FORMATS[self.export_format];
                                if let (Some(part), Some(output)) = (project.parts.first(), rfd::FileDialog::new()
                                    .add_filter(label, &[extension]).set_file_name(format!("Скан.{extension}")).save_file())
                                {
                                    let output = crate::with_extension(output, extension);
                                    let (send, receive) = mpsc::channel();
                                    self.exporting = Some(receive);
                                    self.status = "Экспортируется 3D-модель…".into();
                                    let part = part.clone();
                                    let path = path.clone();
                                    let ctx = ctx.clone();
                                    std::thread::spawn(move || {
                                        let _ = send.send(export::save(&part, &path, &output, extension));
                                        ctx.request_repaint();
                                    });
                                }
                            }
                        });
                        ui.weak("Масштаб фотограмметрии условный. После импорта откалибруйте его по известному размеру.");
                    }
                    if !self.status.is_empty() { ui.label(&self.status); }
                });
            });
        self.open = open;
        import
    }

    fn connection(&mut self, ui: &mut egui::Ui, theme: Theme) {
        if let Some(session) = &self.session {
            let state = session.state.lock().unwrap();
            let mut close = false;
            ui.horizontal_top(|ui| {
                if let Some(qr) = &self.qr {
                    ui.add(egui::Image::new(qr).fit_to_exact_size(egui::vec2(150., 150.)));
                }
                ui.vertical(|ui| {
                    let address = &session.address;
                    ui.add(egui::Label::new(address).truncate())
                        .on_hover_text(address);
                    ui.horizontal(|ui| {
                        if ui.button("Копировать ссылку").clicked() {
                            ui.ctx().copy_text(address.clone());
                        }
                        close = ui
                            .add_enabled(self.job.is_none(), egui::Button::new("Завершить сессию"))
                            .clicked();
                    });
                    if state.device.is_empty() {
                        ui.weak("Ожидается подключение телефона");
                    } else {
                        let device = if state.device.contains("Android") {
                            "Android"
                        } else if state.device.contains("iPhone") {
                            "iPhone"
                        } else if state.device.contains("iPad") {
                            "iPad"
                        } else {
                            "Браузер"
                        };
                        ui.label(format!("Устройство · {device}"))
                            .on_hover_text(&state.device);
                    }
                    ui.label(format!(
                        "{} кадров · {:.1} МиБ",
                        state.photos.len(),
                        state.bytes as f64 / 1048576.
                    ));
                    if state.pending > 0 {
                        ui.label("Принимается кадр…");
                    }
                    if state.finished {
                        ui.label("Телефон завершил съёмку.");
                    }
                    if !state.mode.is_empty() {
                        let mode = match state.mode.as_str() {
                            "small" => "маленький объект",
                            "large" => "крупный объект",
                            "detail" => "детальный",
                            "levels" => "несколько уровней",
                            "free" => "свободный",
                            _ => "ручная съёмка",
                        };
                        ui.weak(format!("Режим · {mode}"));
                    }
                });
            });
            ui.collapsing("Принятые кадры", |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("scan-photos")
                    .max_height(105.)
                    .show(ui, |ui| {
                        for (index, photo) in state.photos.values().rev().enumerate() {
                            ui.label(format!(
                                "{} · {} · {} КБ",
                                state.photos.len() - index,
                                photo.id,
                                photo.bytes / 1024
                            ));
                        }
                    });
            });
            drop(state);
            if close {
                self.session = None;
                self.qr = None;
                self.status = "Локальный сервер остановлен. Исходные фото сохранены.".into();
            }
            return;
        }
        let addresses = server::addresses();
        if self.ip.is_none() {
            self.ip = addresses.first().copied();
        }
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_label("Локальный адрес")
                .selected_text(
                    self.ip
                        .map_or("Нет адреса Wi-Fi".into(), |ip| ip.to_string()),
                )
                .show_ui(ui, |ui| {
                    for ip in addresses {
                        ui.selectable_value(&mut self.ip, Some(ip), ip.to_string());
                    }
                });
            if ui
                .add_enabled(self.ip.is_some(), chrome::primary("Начать сессию", theme))
                .clicked()
            {
                if let Err(error) = self.start_session(ui.ctx()) {
                    self.status = format!("{error:#}");
                }
            }
        });
        ui.checkbox(&mut self.secure, "Доверенный HTTPS для автосъёмки");
        if self.secure {
            ui.add(
                egui::TextEdit::singleline(&mut self.host).hint_text("Имя хоста из сертификата"),
            );
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(if self.cert.is_some() {
                        "Сертификат выбран"
                    } else {
                        "Сертификат PEM…"
                    })
                    .clicked()
                {
                    self.cert = rfd::FileDialog::new()
                        .add_filter("Сертификат", &["pem", "crt"])
                        .pick_file();
                }
                if ui
                    .button(if self.key.is_some() {
                        "Ключ выбран"
                    } else {
                        "Ключ PEM…"
                    })
                    .clicked()
                {
                    self.key = rfd::FileDialog::new()
                        .add_filter("Ключ", &["pem", "key"])
                        .pick_file();
                }
            });
            ui.weak("Имя хоста должно вести на выбранный IP, а сертификат должен быть доверенным на телефоне.");
        } else {
            ui.weak("По обычному Wi-Fi достаточно одного видео. Сканер сам выберет кадры. Для живой камеры на странице нужен доверенный HTTPS.");
        }
    }

    fn reconstruction(&mut self, ui: &mut egui::Ui, theme: Theme) {
        ui.heading("Реконструкция");
        if let Some((_, cancel)) = &self.job {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button("Отменить").clicked() {
                    cancel.store(true, Ordering::Release);
                }
            });
            return;
        }
        if self.engine.is_none() {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Установить COLMAP CUDA · 395 МиБ").clicked() {
                    let (send, cancel) = self.job();
                    self.status = "Загрузка официального COLMAP…".into();
                    reconstruct::install(send, ui.ctx().clone(), cancel);
                }
                if ui.button("Выбрать colmap.exe…").clicked() {
                    self.engine = rfd::FileDialog::new()
                        .add_filter("COLMAP", &["exe"])
                        .pick_file()
                        .filter(|path| {
                            path.file_name()
                                .is_some_and(|name| name.eq_ignore_ascii_case("colmap.exe"))
                        });
                }
            });
            ui.weak("Плотное построение использует сборку COLMAP с CUDA и видеокарту NVIDIA.");
            return;
        }
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_label("Качество")
                .selected_text(self.quality.label())
                .show_ui(ui, |ui| {
                    for quality in [Quality::Fast, Quality::Balanced, Quality::Fine] {
                        ui.selectable_value(&mut self.quality, quality, quality.label());
                    }
                });
            egui::ComboBox::from_label("Поверхность")
                .selected_text(self.mesher.label())
                .show_ui(ui, |ui| {
                    for mesher in [Mesher::Poisson, Mesher::Delaunay] {
                        ui.selectable_value(&mut self.mesher, mesher, mesher.label());
                    }
                });
        });
        let (count, finished) = self.session.as_ref().map_or((0, false), |session| {
            let state = session.state.lock().unwrap();
            (state.photos.len(), state.finished)
        });
        let label = if self.auto_started {
            "Построить заново"
        } else {
            "Построить модель"
        };
        let manual = ui
            .add_enabled(count >= 12, chrome::primary(label, theme))
            .clicked();
        if manual || (finished && !self.auto_started) {
            self.start_reconstruction(ui.ctx());
        }
    }
}

fn qr(ctx: &egui::Context, url: &str) -> anyhow::Result<egui::TextureHandle> {
    let qr = qrcode::QrCode::new(url.as_bytes())?;
    let width = qr.width();
    let size = width + 8;
    let mut pixels = vec![egui::Color32::WHITE; size * size];
    for y in 0..width {
        for x in 0..width {
            if qr[(x, y)] == qrcode::Color::Dark {
                pixels[(y + 4) * size + x + 4] = egui::Color32::BLACK;
            }
        }
    }
    Ok(ctx.load_texture(
        "scan-qr",
        egui::ColorImage {
            size: [size, size],
            pixels,
        },
        egui::TextureOptions::NEAREST,
    ))
}
