use crate::model::{TextureImage, TextureMap};
use eframe::egui;
use std::sync::Arc;

#[derive(Clone, Copy, Default, PartialEq)]
struct Adjustments {
    brightness: i32,
    contrast: i32,
    saturation: i32,
    horizontal: bool,
    vertical: bool,
}

pub struct Editor {
    pub id: u32,
    pub original: Arc<TextureMap>,
    image: Arc<TextureImage>,
    adjustments: Adjustments,
    preview: Option<egui::TextureHandle>,
    notice: String,
}

impl Editor {
    pub fn new(id: u32, original: Arc<TextureMap>) -> Self {
        Self {
            id,
            image: original.image.clone(),
            original,
            adjustments: Adjustments::default(),
            preview: None,
            notice: String::new(),
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> (bool, Option<Arc<TextureMap>>) {
        let mut open = true;
        let mut apply = None;
        egui::Window::new("Текстура детали")
            .open(&mut open)
            .resizable(true)
            .default_width(460.)
            .default_height(510.)
            .min_height(295.)
            .show(ctx, |ui| {
                ui.label(format!(
                    "{} × {} пикселей",
                    self.image.width, self.image.height
                ));
                let preview = self.preview.get_or_insert_with(|| {
                    let sampled = egui::vec2(self.image.width as f32, self.image.height as f32);
                    let scale = (512. / sampled.x.max(sampled.y)).min(1.);
                    let width = (sampled.x * scale).round().max(1.) as u32;
                    let height = (sampled.y * scale).round().max(1.) as u32;
                    let map = process(&self.image, self.adjustments, width, height);
                    ui.ctx().load_texture(
                        "material-editor",
                        egui::ColorImage::from_rgba_unmultiplied(
                            [width as usize, height as usize],
                            &map.rgba,
                        ),
                        egui::TextureOptions::LINEAR,
                    )
                });
                ui.add(
                    egui::Image::new(&*preview)
                        .max_width(ui.available_width())
                        .max_height((ui.available_height() - 190.).max(92.)),
                );
                let before = self.adjustments;
                ui.add(
                    egui::Slider::new(&mut self.adjustments.brightness, -100..=100).text("Яркость"),
                );
                ui.add(
                    egui::Slider::new(&mut self.adjustments.contrast, -100..=100).text("Контраст"),
                );
                ui.add(
                    egui::Slider::new(&mut self.adjustments.saturation, -100..=100)
                        .text("Насыщенность"),
                );
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.adjustments.horizontal, "Отразить по горизонтали");
                    ui.checkbox(&mut self.adjustments.vertical, "Отразить по вертикали");
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Заменить изображение…").clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Изображения", &["png", "jpg", "jpeg"])
                            .pick_file()
                        {
                            let loaded = (|| {
                                anyhow::ensure!(
                                    path.metadata()?.len() <= 64 * 1024 * 1024,
                                    "Изображение больше 64 МиБ"
                                );
                                TextureImage::read(&std::fs::read(path)?)
                            })();
                            match loaded {
                                Ok(image) => {
                                    self.image = Arc::new(image);
                                    self.preview = None;
                                    ctx.request_repaint();
                                    self.notice.clear();
                                }
                                Err(error) => {
                                    self.notice = format!("Изображение не открыто. {error}")
                                }
                            }
                        }
                    }
                    if ui.button("Сбросить").clicked() {
                        self.image = self.original.image.clone();
                        self.adjustments = Adjustments::default();
                        self.preview = None;
                        ctx.request_repaint();
                        self.notice.clear();
                    }
                    let changed = before != self.adjustments;
                    if changed {
                        self.preview = None;
                        ctx.request_repaint();
                    }
                    if ui
                        .add_enabled(
                            (!Arc::ptr_eq(&self.image, &self.original.image))
                                || self.adjustments != Adjustments::default(),
                            egui::Button::new("Применить"),
                        )
                        .clicked()
                    {
                        let image = if self.adjustments == Adjustments::default() {
                            self.image.clone()
                        } else {
                            Arc::new(process(
                                &self.image,
                                self.adjustments,
                                self.image.width,
                                self.image.height,
                            ))
                        };
                        apply = Some(Arc::new(TextureMap {
                            image,
                            faces: self.original.faces.clone(),
                        }));
                    }
                });
                if !self.notice.is_empty() {
                    ui.label(&self.notice);
                }
            });
        (open, apply)
    }
}

fn process(image: &TextureImage, edit: Adjustments, width: u32, height: u32) -> TextureImage {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    let brightness = edit.brightness as f32 * 0.01;
    let contrast = 2_f32.powf(edit.contrast as f32 * 0.02);
    let saturation = 1. + edit.saturation as f32 * 0.01;
    for row in 0..height {
        let row = row * image.height / height;
        let y = if edit.vertical {
            image.height - 1 - row
        } else {
            row
        };
        for column in 0..width {
            let column = column * image.width / width;
            let x = if edit.horizontal {
                image.width - 1 - column
            } else {
                column
            };
            let index = ((y * image.width + x) * 4) as usize;
            let [r, g, b, a]: [u8; 4] = image.rgba[index..index + 4].try_into().unwrap();
            let [r, g, b] = [r, g, b].map(|value| f32::from(value) / 255.);
            let gray = r * 0.2126 + g * 0.7152 + b * 0.0722;
            rgba.extend([r, g, b].map(|channel| {
                let channel = gray + (channel - gray) * saturation;
                (((channel - 0.5) * contrast + 0.5 + brightness).clamp(0., 1.) * 255.).round() as u8
            }));
            rgba.push(a);
        }
    }
    TextureImage {
        width,
        height,
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjustments_flip_pixels_and_preserve_transparency() {
        let image = TextureImage {
            width: 2,
            height: 1,
            rgba: vec![255, 0, 0, 32, 0, 255, 0, 128],
        };
        let edit = Adjustments {
            saturation: -100,
            horizontal: true,
            ..Adjustments::default()
        };
        let result = process(&image, edit, 2, 1);
        assert_eq!(result.rgba, vec![182, 182, 182, 128, 54, 54, 54, 32]);
    }
}
