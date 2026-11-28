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

mod camera_tls;
mod export;
mod reconstruct;
mod server;

#[derive(Default)]
pub struct Scanner {
    pub open: bool,
    ip: Option<Ipv4Addr>,
    session: Option<server::Session>,
    qr: Option<egui::TextureHandle>,
    live_qr: Option<egui::TextureHandle>,
    show_live_qr: bool,
    secure: bool,
    custom_tls: bool,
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
    started_revision: u64,
    local_photos: Vec<PathBuf>,
    local_videos: Vec<PathBuf>,
    reconstruct_local: bool,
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
        let session = server::Session::start(ip, None, ctx.clone())?;
        self.qr = Some(qr(ctx, session.address())?);
        self.live_qr = None;
        self.show_live_qr = false;
        self.session = Some(session);
        self.result = None;
        self.preview = None;
        self.preview_pending = None;
        self.auto_started = false;
        self.started_revision = 0;
        self.imported = false;
        self.status = "Откройте QR-код камерой телефона в той же сети Wi-Fi.".into();
        if self.secure {
            self.enable_browser_camera(ctx)?;
        }
        Ok(())
    }

    fn enable_browser_camera(&mut self, ctx: &egui::Context) -> anyhow::Result<()> {
        let ip = self.ip.ok_or_else(|| anyhow::anyhow!("Не найден адрес локальной сети"))?;
        let tls = if self.custom_tls {
                let cert = self
                    .cert
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Выберите сертификат TLS в PEM"))?;
                let key = self
                    .key
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Выберите ключ TLS в PEM"))?;
                server::Tls {
                    domain: self.host.trim().to_owned(),
                    cert: fs::read(cert)?,
                    key: fs::read(key)?,
                }
        } else {
            camera_tls::LocalCertificate::prepare(ip)?.tls(ip)
        };
        let session = self.session.as_mut().ok_or_else(|| anyhow::anyhow!("Сначала запустите сессию"))?;
        session.enable_tls(tls, ctx.clone())?;
        if let Some(address) = session.browser_camera() {
            self.live_qr = Some(qr(ctx, address)?);
            self.show_live_qr = true;
        }
        Ok(())
    }

    fn job(&mut self) -> (mpsc::Sender<Event>, Arc<AtomicBool>) {
        let (send, receive) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.job = Some((receive, cancel.clone()));
        (send, cancel)
    }

    fn start_reconstruction(&mut self, ctx: &egui::Context, local: bool) {
        let Some(engine) = self.engine.as_ref().filter(|path| path.is_file()).cloned() else {
            self.engine = None;
            return;
        };
        let (folder, source_photos, source_videos) = if let Some(session) = self.session.as_ref().filter(|_| !local) {
            let (folder, photos, videos, revision) = session.reconstruction_inputs();
            self.started_revision = revision;
            (folder, photos, videos)
        } else {
            (
                crate::project_file::data_dir().join("scan").join("local"),
                self.local_photos.clone(),
                self.local_videos.clone(),
            )
        };
        if let Err(error) = fs::create_dir_all(&folder) {
            self.status = format!("Не удалось открыть папку сканера: {error}");
            self.reconstruct_local = false;
            return;
        }
        let work = reconstruct::Job {
            folder,
            source_photos,
            source_videos,
            engine,
            ffmpeg: std::env::current_exe().ok().map(|path| path.with_file_name("ffmpeg").join("ffmpeg.exe")),
            quality: self.quality,
            mesher: self.mesher,
        };
        let (send, cancel) = self.job();
        self.auto_started = true;
        if local {
            self.reconstruct_local = false;
        }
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
                                self.status = if path.with_file_name("texture.png").is_file() {
                                    "Построены полигональная сетка и текстура.".into()
                                } else {
                                    "Полигональная сетка готова. COLMAP не создал текстурный атлас.".into()
                                };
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
        if self.engine.is_some() && self.job.is_none() {
            let mobile = self.session.as_ref().is_some_and(|session| session.received_new_scan(self.started_revision));
            if mobile || self.reconstruct_local {
                self.start_reconstruction(ctx, !mobile);
            }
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
        if self.engine.as_ref().is_none_or(|path| !path.is_file()) {
            self.engine = reconstruct::engine();
        }
        let mut open = self.open;
        egui::Window::new("3D-сканирование")
            .open(&mut open)
            .default_width(690.)
            .min_width(480.)
            .default_height(515.)
            .min_height(260.)
            .max_height((ctx.screen_rect().height() * 0.82).max(280.))
            .resizable(true)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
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
            let state = session.status();
            let mut close = false;
            let mut enable = false;
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.show_live_qr, false, "Видео и фото");
                if session.browser_camera().is_some() {
                    ui.selectable_value(&mut self.show_live_qr, true, "Живая камера · HTTPS");
                } else {
                    enable = ui.button("Подключить живую камеру…").clicked();
                }
            });
            ui.horizontal_top(|ui| {
                let texture = if self.show_live_qr { &self.live_qr } else { &self.qr };
                if let Some(qr) = texture {
                    ui.add(egui::Image::new(qr).fit_to_exact_size(egui::vec2(150., 150.)));
                }
                ui.vertical(|ui| {
                    let address = if self.show_live_qr { session.browser_camera().unwrap_or_else(|| session.address()) } else { session.address() };
                    ui.add(egui::Label::new(address).truncate())
                        .on_hover_text(address);
                    ui.horizontal(|ui| {
                        if ui.button("Копировать ссылку").clicked() {
                            ui.ctx().copy_text(address.to_owned());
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
                    for video in state.videos.values() {
                        ui.label(format!("{} · {:.1} МиБ",
                            if video.complete { "Видео принято" } else { "Принимается видео" },
                            video.bytes as f64 / 1048576.));
                    }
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
            let mut export = None;
            if self.show_live_qr {
                if !self.custom_tls {
                    export = Self::certificate_buttons(ui);
                }
                ui.weak("После установки профиля или сертификата откройте этот QR-код и разрешите доступ к камере.");
            } else {
                ui.weak("Откройте QR-код и нажмите «Снять одно видео» или «Выбрать видео». Для этого режима сертификат не нужен.");
            }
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
            if let Some(ios) = export {
                self.export_camera_certificate(ios);
            }
            if enable {
                match self.enable_browser_camera(ui.ctx()) {
                    Ok(()) => self.status = "Адрес живой камеры готов. Установите профиль iPhone или сертификат Android и откройте QR-код HTTPS.".into(),
                    Err(error) => self.status = format!("Живая камера: {error:#}. Видео и фото доступны по обычному QR-коду."),
                }
            }
            if close {
                self.session = None;
                self.qr = None;
                self.live_qr = None;
                self.show_live_qr = false;
                self.status = "Локальный сервер остановлен. Исходные файлы сохранены.".into();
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
        ui.checkbox(&mut self.secure, "Живая камера в браузере (HTTPS)");
        if self.secure {
            ui.checkbox(&mut self.custom_tls, "Использовать свой сертификат PEM");
            if !self.custom_tls {
                if let Some(ios) = Self::certificate_buttons(ui) {
                    self.export_camera_certificate(ios);
                }
                ui.weak("Установите сохранённый сертификат на телефоне и разрешите доверие к нему. Затем откройте QR-код HTTPS и нажмите «Начать автосъёмку».");
                ui.weak("На iPhone включите доверие в «Настройки → Основные → Об этом устройстве → Доверие сертификатам».");
                return;
            }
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
            ui.weak("По обычному Wi-Fi достаточно одного видео. Thod3D выберет кадры и построит модель на ПК.");
        }
    }

    fn certificate_buttons(ui: &mut egui::Ui) -> Option<bool> {
        let mut export = None;
        ui.horizontal_wrapped(|ui| {
            if ui.button("Профиль iPhone…").clicked() { export = Some(true); }
            if ui.button("Сертификат Android…").clicked() { export = Some(false); }
        });
        export
    }

    fn export_camera_certificate(&mut self, ios: bool) {
        let Some(ip) = self.ip else { return };
        let extension = if ios { "mobileconfig" } else { "cer" };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Thod3D Camera", &[extension])
            .set_file_name(format!("Thod3D-Camera.{extension}"))
            .save_file() else { return };
        let path = crate::with_extension(path, extension);
        self.status = match camera_tls::LocalCertificate::prepare(ip).and_then(|certificate| certificate.export(path, ios)) {
            Ok(()) if ios => "Установите профиль на iPhone, затем включите его доверие в «Настройки → Основные → Об этом устройстве → Доверие сертификатам».".into(),
            Ok(()) => "Сертификат сохранён. Установите его как сертификат CA в настройках Android.".into(),
            Err(error) => format!("Не удалось сохранить сертификат: {error:#}"),
        };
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
        ui.horizontal_wrapped(|ui| {
            if ui.button("Открыть видео…").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Видео", &["mp4", "mov", "m4v", "webm", "mkv", "avi", "mts"])
                    .pick_file()
                {
                    self.local_photos.clear();
                    self.local_videos = vec![path];
                    self.reconstruct_local = true;
                    self.status = if self.engine.is_none() {
                        "Видео выбрано. Укажите или установите COLMAP для запуска.".into()
                    } else {
                        "Подготовка видео…".into()
                    };
                }
            }
            if ui.button("Открыть фотографии…").clicked() {
                if let Some(paths) = rfd::FileDialog::new()
                    .add_filter("Фотографии", &["jpg", "jpeg", "png"]).pick_files()
                {
                    self.local_photos = paths;
                    self.local_videos.clear();
                    self.reconstruct_local = self.local_photos.len() >= server::MIN_PHOTOS;
                    self.status = format!("Выбрано фото: {}. Для построения нужно от {} разных ракурсов.",
                        self.local_photos.len(), server::MIN_PHOTOS);
                }
            }
            if !self.local_videos.is_empty() || !self.local_photos.is_empty() {
                if ui.button("Убрать файлы с ПК").clicked() {
                    self.local_videos.clear();
                    self.local_photos.clear();
                    self.reconstruct_local = false;
                }
                if let Some(name) = self.local_videos.first().and_then(|path| path.file_name()) {
                    ui.weak(name.to_string_lossy());
                } else {
                    ui.weak(format!("Фото с ПК: {}", self.local_photos.len()));
                }
            }
        });
        if let Some(path) = &self.engine {
            ui.weak("COLMAP готов · хранится между обновлениями").on_hover_text(path.display().to_string());
        }
        if ui.button(if self.engine.is_some() { "Сменить COLMAP…" } else { "Выбрать colmap.exe…" }).clicked() {
            if let Some(path) = rfd::FileDialog::new().add_filter("COLMAP", &["exe"]).pick_file() {
                match reconstruct::remember_engine(&path) {
                    Ok(()) => {
                        self.engine = Some(path);
                        self.status = "Путь к COLMAP сохранён.".into();
                    }
                    Err(error) => self.status = format!("Не удалось сохранить путь: {error:#}"),
                }
            }
        }
        if self.engine.is_none() {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Установить COLMAP CUDA · 395 МиБ").clicked() {
                    let (send, cancel) = self.job();
                    self.status = "Загрузка официального COLMAP…".into();
                    reconstruct::install(send, ui.ctx().clone(), cancel);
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
        let local = !self.local_photos.is_empty() || !self.local_videos.is_empty();
        let ready = if local {
            self.local_photos.len() >= server::MIN_PHOTOS || !self.local_videos.is_empty()
        } else {
            self.session.as_ref().is_some_and(server::Session::ready)
        };
        let label = if self.auto_started {
            "Построить заново"
        } else {
            "Построить модель"
        };
        let manual = ui
            .add_enabled(ready, chrome::primary(label, theme))
            .clicked();
        if manual {
            self.start_reconstruction(ui.ctx(), local);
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
