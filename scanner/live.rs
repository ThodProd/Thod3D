mod fusion;
mod mesh;
mod protocol;
mod session;
mod worker;

#[cfg(test)]
mod simulation;

use super::{camera_tls::LocalCertificate, qr, server};
use crate::{chrome, gpu::Renderer, scene::Camera, theme::Theme};
use eframe::egui;
use protocol::Control;
use session::Session;
use std::net::Ipv4Addr;
use worker::Phase;

pub(super) struct Panel {
    ip: Option<Ipv4Addr>,
    session: Option<Session>,
    qr: Option<egui::TextureHandle>,
    iphone_qr: Option<egui::TextureHandle>,
    show_iphone: bool,
    roi_mm: f32,
    memory_mib: usize,
    camera: Camera,
    fitted: bool,
    wire: bool,
    anchors: bool,
    message: String,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            ip: None,
            session: None,
            qr: None,
            iphone_qr: None,
            show_iphone: true,
            roi_mm: 600.,
            memory_mib: 192,
            camera: Camera::default(),
            fitted: false,
            wire: false,
            anchors: false,
            message: String::new(),
        }
    }
}

impl Panel {
    pub fn show(&mut self, ui: &mut egui::Ui, theme: Theme, renderer: Option<&Renderer>) {
        if self.session.is_none() {
            self.settings(ui, theme);
        } else {
            self.capture(ui, theme, renderer);
        }
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui, theme: Theme) {
        let addresses = server::addresses();
        if self.ip.is_none_or(|ip| !addresses.contains(&ip)) {
            self.ip = addresses.first().copied();
        }
        egui::ComboBox::from_id_salt("live-scan-address")
            .selected_text(
                self.ip
                    .map_or_else(|| "Нет локального адреса".into(), |ip| ip.to_string()),
            )
            .show_ui(ui, |ui| {
                for ip in addresses {
                    ui.selectable_value(&mut self.ip, Some(ip), ip.to_string());
                }
            });
        ui.add(
            egui::Slider::new(&mut self.roi_mm, 80.0..=3000.)
                .logarithmic(true)
                .suffix(" мм")
                .text("Сторона области захвата"),
        );
        ui.add(
            egui::Slider::new(&mut self.memory_mib, 32..=512)
                .suffix(" МиБ")
                .text("Лимит данных скана"),
        );
        if ui
            .add_enabled(
                self.ip.is_some(),
                chrome::primary("Начать сканирование", theme),
            )
            .clicked()
        {
            self.message.clear();
            if let Err(error) = self.start(ui.ctx()) {
                self.message = format!("{error:#}");
            }
        }
    }

    fn start(&mut self, ctx: &egui::Context) -> anyhow::Result<()> {
        let ip = self
            .ip
            .ok_or_else(|| anyhow::anyhow!("Нет локального адреса"))?;
        let tls = LocalCertificate::prepare(ip)?.tls(ip);
        let session = Session::start(ip, tls, self.roi_mm, self.memory_mib, ctx.clone())?;
        self.qr = Some(qr(ctx, session.address())?);
        self.iphone_qr = Some(qr(ctx, &session.iphone_link())?);
        self.session = Some(session);
        self.fitted = false;
        Ok(())
    }

    fn capture(&mut self, ui: &mut egui::Ui, theme: Theme, renderer: Option<&Renderer>) {
        let session = self.session.as_ref().unwrap();
        let preview = session.preview(self.anchors);
        let status = preview.status;
        let phase = status.phase;
        ui.horizontal_top(|ui| {
            if let Some(qr) = if self.show_iphone { &self.iphone_qr } else { &self.qr } {
                ui.add(egui::Image::new(qr).fit_to_exact_size(egui::vec2(116., 116.)));
            }
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.show_iphone, true, "iPhone");
                    ui.selectable_value(&mut self.show_iphone, false, "Веб-страница");
                });
                if ui.button("Копировать ссылку").clicked() {
                    ui.ctx().copy_text(if self.show_iphone { session.iphone_link() } else { session.address().into() });
                }
                if let Some(device) = session.device() {
                    ui.label(format!("{} · {}", device.device, device.platform));
                    ui.weak(if session.connected() { "Телефон подключён" } else { "Ожидание переподключения" });
                    if !device.depth && !device.mesh {
                        ui.label("На устройстве нет доступной глубины или сетки. Выберите «По фото (COLMAP)».");
                    }
                } else {
                    ui.label("Ожидается подключение совместимого клиента");
                }
                ui.weak(format!("ROI {:.0} мм · воксель {:.1} мм", self.roi_mm, status.voxel_mm));
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.anchors, false, "Сетка глубины");
            if status.anchor_mesh.chunks > 0 {
                ui.selectable_value(&mut self.anchors, true, "Сетка ARKit");
            }
            ui.checkbox(&mut self.wire, "Каркас");
            if ui.button("Вписать").clicked() {
                self.fitted = false;
            }
        });
        let stats = if self.anchors {
            status.anchor_mesh
        } else {
            status.depth_mesh
        };
        if !self.fitted {
            if let Some(center) = preview.center {
                self.camera.center = center;
                self.camera.distance = (glam::Vec3::from(stats.size_mm).length() * 1.5).max(30.);
                self.fitted = true;
            }
        }
        let height = (ui.ctx().screen_rect().height() * 0.32).clamp(180., 300.);
        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), height),
            egui::Sense::drag(),
        );
        if response.dragged() {
            self.camera.orbit(ui.input(|i| i.pointer.delta()), false);
        }
        if response.hovered() {
            let zoom = ui.input(|i| i.smooth_scroll_delta.y);
            self.camera.distance =
                (self.camera.distance * (-zoom * 0.002).exp()).clamp(5., 100_000.);
        }
        painter.rect_filled(response.rect, 7., theme.scene);
        if let Some(renderer) = renderer {
            renderer.draw_scan(
                &painter,
                response.rect,
                &self.camera,
                preview.buffers,
                self.wire,
            );
            for pair in preview.trajectory.windows(2) {
                let a = self.camera.project(response.rect, pair[0]);
                let b = self.camera.project(response.rect, pair[1]);
                if a.1 > 0.01 && b.1 > 0.01 {
                    painter.line_segment([a.0, b.0], egui::Stroke::new(1.4_f32, theme.accent));
                }
            }
        } else {
            ui.label("GPU-предпросмотр недоступен");
        }
        let [x, y, z] = stats.size_mm;
        ui.label(format!(
            "{} вершин · {} треугольников · {:.1} × {:.1} × {:.1} мм",
            stats.vertices, stats.triangles, x, y, z
        ));
        ui.weak(format!(
            "Кадры глубины {} · измерений в ROI {} · ключевые кадры {}",
            status.depth_frames, status.valid_rays, status.keyframes,
        ));
        if status.depth_frames > 0 {
            let sectors = status.coverage.sectors.iter().filter(|&&seen| seen).count();
            ui.add(
                egui::ProgressBar::new(sectors as f32 / status.coverage.sectors.len() as f32).text(
                    format!("Ракурсы {sectors}/{}", status.coverage.sectors.len()),
                ),
            );
            if status.coverage.observed > 0 {
                ui.weak(format!(
                    "Повторные наблюдения {:.0}% · {}",
                    100. * status.coverage.seen_twice as f32 / status.coverage.observed as f32,
                    status.coverage.hint
                ));
            }
            if !status.colored || self.anchors {
                ui.weak("Предпросмотр без цвета");
            }
        }
        if status.mesh.memory_limited {
            ui.label("Достигнут лимит памяти. Рост сетки ограничен.");
        }
        if phase == Phase::Finished {
            ui.label("Захват завершён");
        }
        let mut discard = phase == Phase::Cancelled;
        ui.horizontal_wrapped(|ui| {
            if matches!(phase, Phase::Capturing | Phase::Paused) {
                let (label, next) = if phase == Phase::Paused {
                    ("Продолжить", Control::Continue)
                } else {
                    ("Пауза", Control::Pause)
                };
                if ui.button(label).clicked() {
                    if let Err(error) = session.control(next) {
                        self.message = error.to_string();
                    }
                }
                if ui.button("Завершить").clicked() {
                    if let Err(error) = session.control(Control::Finish) {
                        self.message = error.to_string();
                    }
                }
            }
            discard |= ui
                .button(if phase == Phase::Finished {
                    "Закрыть сессию"
                } else {
                    "Отменить"
                })
                .clicked();
        });
        if discard {
            self.session = None;
            self.qr = None;
            self.iphone_qr = None;
            self.message.clear();
        }
    }
}
