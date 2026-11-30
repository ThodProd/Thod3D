use crate::{chrome, gpu::Renderer, scene::Camera, theme::Theme};
use eframe::egui;
use std::{net::Ipv4Addr, path::PathBuf};

mod camera_tls;
mod receive;
mod transport;

#[derive(Default)]
pub struct Scanner {
    pub open: bool,
    ip: Option<Ipv4Addr>,
    session: Option<receive::Session>,
    qr: Option<egui::TextureHandle>,
    large_qr: bool,
    incoming: Option<receive::Model>,
    camera: Camera,
    status: String,
}

impl Scanner {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        if !self.open {
            self.reset();
        }
    }

    fn reset(&mut self) {
        self.session = None;
        self.qr = None;
        self.large_qr = false;
        self.incoming = None;
        self.status.clear();
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        theme: Theme,
        ready: bool,
        renderer: Option<&Renderer>,
    ) -> Option<PathBuf> {
        if !self.open {
            return None;
        }
        if let Some(model) = self.session.as_ref().and_then(receive::Session::take) {
            self.camera = Camera::default();
            self.camera.frame(&model.preview, false);
            self.incoming = Some(model);
            self.large_qr = false;
        }

        if self.large_qr {
            self.show_large_qr(ctx);
            return None;
        }

        let mut open = self.open;
        let result = egui::Window::new("Модель с iPhone")
            .open(&mut open)
            .default_width(440.)
            .resizable(true)
            .show(ctx, |ui| {
                if self.incoming.is_some() {
                    self.preview(ui, theme, ready, renderer)
                } else {
                    self.connection(ui, theme);
                    None
                }
            })
            .and_then(|window| window.inner.flatten());
        self.open = open && result.is_none();
        if !self.open {
            self.reset();
        }
        result
    }

    fn connection(&mut self, ui: &mut egui::Ui, theme: Theme) {
        if let (Some(qr), Some(session)) = (&self.qr, &self.session) {
            ui.label("В ThodScanner откройте «Отправить в редактор», выберите файл и наведите камеру на QR-код.");
            ui.weak("iPhone и компьютер должны быть в одной локальной сети.");
            let display = ui.ctx().screen_rect().size().min_elem();
            let side = (display - 140.).clamp(100., 420.);
            ui.vertical_centered(|ui| draw_qr(ui, qr, side));
            let (large_qr, cancel) = ui
                .horizontal_wrapped(|ui| {
                    let large_qr = ui.button("Увеличить QR-код").clicked();
                    if ui.button("Копировать ссылку").clicked() {
                        ui.ctx().copy_text(session.link().to_owned());
                    }
                    (large_qr, ui.button("Отменить").clicked())
                })
                .inner;
            self.large_qr = large_qr;
            if cancel {
                self.reset();
            }
            return;
        }

        let addresses = receive::addresses();
        if self.ip.is_none_or(|ip| !addresses.contains(&ip)) {
            self.ip = addresses.first().copied();
        }
        egui::ComboBox::from_label("Адрес компьютера")
            .selected_text(
                self.ip
                    .map_or_else(|| "Нет локального адреса".into(), |ip| ip.to_string()),
            )
            .show_ui(ui, |ui| {
                for ip in addresses {
                    ui.selectable_value(&mut self.ip, Some(ip), ip.to_string());
                }
            });
        if let Some(ip) = self.ip {
            if ui
                .add(chrome::primary("Принять модель с iPhone", theme))
                .clicked()
            {
                match receive::Session::start(ip, ui.ctx().clone()).and_then(|session| {
                    let qr = qr(ui.ctx(), session.link())?;
                    Ok((session, qr))
                }) {
                    Ok((session, qr)) => {
                        self.session = Some(session);
                        self.qr = Some(qr);
                        self.status.clear();
                    }
                    Err(error) => self.status = format!("{error:#}"),
                }
            }
        }
        if !self.status.is_empty() {
            ui.label(&self.status);
        }
    }

    fn show_large_qr(&mut self, ctx: &egui::Context) {
        let Some(qr) = &self.qr else {
            self.large_qr = false;
            return;
        };
        let mut open = true;
        let side = (ctx.screen_rect().size().min_elem() - 100.).clamp(100., 1000.);
        let close = egui::Window::new("QR-код для ThodScanner")
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    draw_qr(ui, qr, side);
                    ui.button("Свернуть QR-код").clicked()
                })
                .inner
            })
            .and_then(|window| window.inner)
            .unwrap_or(false);
        self.large_qr = open && !close && !ctx.input(|input| input.key_pressed(egui::Key::Escape));
    }

    fn preview(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        ready: bool,
        renderer: Option<&Renderer>,
    ) -> Option<PathBuf> {
        let model = self.incoming.as_ref()?;
        ui.heading("Модель получена");
        ui.label(model.name());
        let height = (ui.ctx().screen_rect().height() * 0.32).clamp(180., 320.);
        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), height),
            egui::Sense::drag(),
        );
        if response.dragged() {
            self.camera.orbit(ui.input(|i| i.pointer.delta()), false);
        }
        if response.hovered() {
            let delta = ui.input(|i| i.smooth_scroll_delta.y);
            self.camera.distance = (self.camera.distance * (-delta * 0.002).exp()).clamp(0.1, 1e7);
        }
        painter.rect_filled(response.rect, 7., theme.scene);
        crate::scene::draw(
            &painter,
            response.rect,
            &model.preview,
            theme,
            &self.camera,
            None,
            None,
            renderer,
            None,
        );
        ui.horizontal(|ui| {
            if ui
                .add_enabled(ready, chrome::primary("Добавить на сцену", theme))
                .clicked()
            {
                return self.incoming.take().map(receive::Model::keep);
            }
            if ui.button("Отклонить").clicked() {
                self.reset();
            }
            None
        })
        .inner
    }
}
fn draw_qr(ui: &mut egui::Ui, qr: &egui::TextureHandle, target: f32) {
    let density = ui.ctx().pixels_per_point();
    let modules = qr.size()[0] as f32;
    let pixels_per_module = (target * density / modules).floor().max(1.);
    let side = modules * pixels_per_module / density;
    ui.add(egui::Image::new(qr).fit_to_exact_size(egui::Vec2::splat(side)));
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
