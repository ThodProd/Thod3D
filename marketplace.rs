use anyhow::{ensure, Context, Result};
use eframe::egui::{self, Sense};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

use crate::{commands::Project, scene::Camera, theme::Theme};

const API: &str = "https://commons.wikimedia.org/w/api.php";
const AGENT: &str = "Thod3D (https://github.com/ThodProd/Thod3D)";
const MAX_FILE: u64 = 80 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
pub struct Credit {
    pub source: String,
    pub author: String,
    pub license: String,
}
impl Credit {
    pub fn author_caption(&self) -> String {
        let mut name: String = self.author.chars().take(44).collect();
        if name.len() < self.author.len() {
            name.push('…');
        }
        name
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    id: u64,
    pub name: String,
    file: String,
    thumbnail: Option<String>,
    bytes: u64,
    revision: String,
    pub credit: Credit,
}

struct Page {
    entries: Vec<Entry>,
    next: Option<(String, u64)>,
}

fn agent(seconds: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(seconds)))
        .max_redirects(0)
        .build()
        .into()
}

fn text_without_html(value: &str) -> String {
    let mut tag = false;
    value
        .chars()
        .filter(|&c| match c {
            '<' => {
                tag = true;
                false
            }
            '>' => {
                tag = false;
                false
            }
            _ => !tag,
        })
        .collect::<String>()
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .trim()
        .chars()
        .take(180)
        .collect()
}

fn upload_url(url: &str) -> bool {
    url.starts_with("https://upload.wikimedia.org/wikipedia/commons/")
}

fn thumbnail_url(url: &str) -> bool {
    upload_url(url) || url.starts_with("https://thumb.wikimedia.org/wikipedia/commons/")
}

fn parse_page(response: &Value) -> Page {
    let mut pages: Vec<_> = response["query"]["pages"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    pages.sort_by_key(|page| page["index"].as_u64().unwrap_or(u64::MAX));
    let entries = pages
        .into_iter()
        .filter_map(|page| {
            let info = page["imageinfo"].as_array()?.first()?;
            let title = page["title"].as_str()?.strip_prefix("File:")?;
            let name = title.get(..title.len().checked_sub(4)?)?;
            let file = info["url"].as_str()?;
            let source = info["descriptionurl"].as_str()?;
            let bytes = info["size"].as_u64()?;
            let revision = info["sha1"].as_str()?;
            if !title.to_ascii_lowercase().ends_with(".stl")
                || name.is_empty()
                || !upload_url(file)
                || !source.starts_with("https://commons.wikimedia.org/wiki/File:")
                || bytes == 0
                || !revision.chars().all(|c| c.is_ascii_alphanumeric())
                || !(20..=45).contains(&revision.len())
            {
                return None;
            }
            let meta = |key| {
                text_without_html(
                    info["extmetadata"][key]["value"]
                        .as_str()
                        .unwrap_or_default(),
                )
            };
            Some(Entry {
                id: page["pageid"].as_u64()?,
                name: name.chars().take(160).collect(),
                file: file.into(),
                thumbnail: info["thumburl"]
                    .as_str()
                    .filter(|url| thumbnail_url(url))
                    .map(str::to_owned),
                bytes,
                revision: revision.into(),
                credit: Credit {
                    source: source.into(),
                    author: meta("Artist"),
                    license: meta("LicenseShortName"),
                },
            })
        })
        .collect();
    let next = response["continue"]["continue"]
        .as_str()
        .zip(response["continue"]["gsroffset"].as_u64())
        .map(|(token, offset)| (token.to_owned(), offset));
    Page { entries, next }
}

fn search(query: &str, next: Option<(String, u64)>) -> Result<Page> {
    let agent = agent(18);
    let mut request = agent
        .get(API)
        .header("User-Agent", AGENT)
        .query_pairs([
            ("action", "query"),
            ("format", "json"),
            ("formatversion", "2"),
            ("generator", "search"),
            ("gsrnamespace", "6"),
            ("gsrlimit", "12"),
            ("prop", "imageinfo"),
            ("iiprop", "url|size|sha1|extmetadata"),
            ("iiurlwidth", "220"),
            ("iiextmetadatafilter", "LicenseShortName|Artist"),
        ])
        .query("gsrsearch", format!("{} filetype:3d", query.trim()));
    if let Some((token, offset)) = next {
        request = request
            .query("continue", token)
            .query("gsroffset", offset.to_string());
    }
    let mut response = request
        .call()
        .context("Не удалось найти модели на Wikimedia Commons")?;
    let value: Value =
        serde_json::from_reader(response.body_mut().as_reader().take(2 * 1024 * 1024))
            .context("Каталог вернул некорректный ответ")?;
    ensure!(
        value["error"].is_null(),
        "Wikimedia Commons не выполнил поиск"
    );
    Ok(parse_page(&value))
}

fn thumbnail(entry: &Entry, agent: &ureq::Agent) -> Option<egui::ColorImage> {
    let url = entry.thumbnail.as_deref()?;
    let mut response = agent.get(url).header("User-Agent", AGENT).call().ok()?;
    let mut data = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(2 * 1024 * 1024)
        .read_to_end(&mut data)
        .ok()?;
    let mut image = image::ImageReader::with_format(Cursor::new(data), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1200);
    limits.max_image_height = Some(1200);
    limits.max_alloc = Some(8 * 1024 * 1024);
    image.limits(limits);
    let decoded = image.decode().ok()?.into_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [decoded.width() as usize, decoded.height() as usize],
        &decoded,
    ))
}

pub fn prepare(item: &Entry, scale: f32, progress: &Path) -> Result<(Project, PathBuf)> {
    ensure!(
        upload_url(&item.file)
            && item.bytes <= MAX_FILE
            && item.bytes > 0
            && item.revision.chars().all(|c| c.is_ascii_alphanumeric()),
        "Файл каталога недоступен или превышает 80 МиБ"
    );
    let folder = crate::project_file::data_dir().join("downloads/commons");
    fs::create_dir_all(&folder)?;
    let path = folder.join(format!("{}-{}.stl", item.id, item.revision));
    if !path.metadata().is_ok_and(|file| file.len() == item.bytes) {
        let _ = fs::write(progress, "Скачивается STL из Wikimedia Commons");
        let mut response = agent(65)
            .get(&item.file)
            .header("User-Agent", AGENT)
            .call()?;
        let mut temp = tempfile::NamedTempFile::new_in(&folder)?;
        let length = std::io::copy(
            &mut response.body_mut().as_reader().take(item.bytes + 1),
            &mut temp,
        )?;
        ensure!(
            length == item.bytes,
            "Размер скачанного файла не совпадает с каталогом"
        );
        temp.flush()?;
        temp.persist(&path)?;
    }
    let _ = fs::write(progress, "Готовится 3D-предпросмотр");
    let mut project = Project::default();
    crate::import::import(&mut project, &path, scale)?;
    for part in &mut project.parts {
        part.name = item.name.clone();
        part.credit = Some(item.credit.clone());
        part.pos[2] -= part.mesh.bounds().0[2];
    }
    Ok((project, path))
}

enum Update {
    Results(Page),
    Image(u64, egui::ColorImage),
    Error(String),
}

struct Card {
    entry: Entry,
    image: Option<egui::TextureHandle>,
}

pub enum Action {
    Preview(Entry, f32),
    Add,
}

#[derive(Default)]
pub struct Market {
    pub open: bool,
    query: String,
    submitted: Option<String>,
    results: Vec<Card>,
    offset: Option<(String, u64)>,
    pending: Option<Receiver<Update>>,
    status: String,
    pub model: Option<(Project, PathBuf)>,
    camera: Camera,
    units: usize,
}

impl Market {
    fn request(&mut self, ctx: &egui::Context, append: bool) {
        if !append {
            self.results.clear();
            self.offset = None;
            self.submitted = Some(self.query.trim().chars().take(120).collect());
            self.model = None;
        }
        let query = self.submitted.clone().unwrap_or_default();
        let next = if append { self.offset.take() } else { None };
        let (sender, receiver) = mpsc::channel();
        self.pending = Some(receiver);
        self.status = "Поиск моделей…".into();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            match search(&query, next) {
                Ok(page) => {
                    let images = page.entries.clone();
                    if sender.send(Update::Results(page)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                    let agent = agent(6);
                    for item in images {
                        if let Some(image) = thumbnail(&item, &agent) {
                            if sender.send(Update::Image(item.id, image)).is_err() {
                                return;
                            }
                            ctx.request_repaint();
                        }
                    }
                }
                Err(err) => {
                    let _ = sender.send(Update::Error(format!("{err:#}")));
                }
            }
            ctx.request_repaint();
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Some(receiver) = &self.pending {
            match receiver.try_recv() {
                Ok(Update::Results(page)) => {
                    self.offset = page.next;
                    self.results.extend(
                        page.entries
                            .into_iter()
                            .map(|entry| Card { entry, image: None }),
                    );
                    self.status = if self.results.is_empty() {
                        "Модели не найдены. Попробуйте другое название.".into()
                    } else {
                        String::new()
                    };
                }
                Ok(Update::Image(id, image)) => {
                    if let Some(card) = self.results.iter_mut().find(|card| card.entry.id == id) {
                        card.image = Some(ctx.load_texture(
                            format!("commons-{id}"),
                            image,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                }
                Ok(Update::Error(message)) => self.status = message,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.pending = None;
                    break;
                }
            }
        }
    }

    pub fn set_model(&mut self, project: Project, path: PathBuf) {
        self.camera = Camera::default();
        self.camera.frame(&project, false);
        self.camera.distance *= 0.78;
        self.model = Some((project, path));
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        theme: Theme,
        ready: bool,
        renderer: Option<&crate::gpu::Renderer>,
    ) -> Option<Action> {
        if !self.open {
            return None;
        }
        if self.submitted.is_none() {
            self.request(ctx, false);
        }
        self.poll(ctx);
        let mut open = self.open;
        let mut action = None;
        let mut back = false;
        egui::Window::new("Маркет моделей")
            .open(&mut open)
            .default_width(680.)
            .min_width(340.)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let search_width = (ui.available_width() - 220.).max(130.);
                    let query = ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .desired_width(search_width)
                            .hint_text("Название модели, например car или vase"),
                    );
                    if ui.button("Найти").clicked()
                        || query.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    {
                        self.request(ctx, false);
                    }
                    ui.hyperlink_to(
                        "Wikimedia Commons",
                        "https://commons.wikimedia.org/wiki/Category:STL_files",
                    );
                });
                if !self.status.is_empty() {
                    ui.label(&self.status);
                }
                if !ready {
                    ui.weak("Выполняется операция. Параметры проекта пока недоступны.");
                }
                if let Some((project, path)) = &self.model {
                    if let Some(part) = project.parts.first() {
                        ui.separator();
                        ui.heading(&part.name);
                        let [x, y, z] = part.mesh.size();
                        ui.label(format!("{x:.2} × {y:.2} × {z:.2} мм"));
                        let (response, painter) = ui.allocate_painter(
                            egui::vec2(ui.available_width(), 275.),
                            Sense::drag(),
                        );
                        if response.dragged() {
                            self.camera.orbit(ui.input(|i| i.pointer.delta()), false);
                        }
                        if response.hovered() {
                            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                            self.camera.distance =
                                (self.camera.distance * (-scroll * 0.002).exp()).clamp(0.1, 1e7);
                        }
                        painter.rect_filled(response.rect, 8., theme.scene);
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
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    ready,
                                    crate::chrome::primary("Добавить в проект", theme),
                                )
                                .clicked()
                            {
                                action = Some(Action::Add);
                            }
                            if ui.button("Сохранить STL…").clicked() {
                                if let Some(target) = rfd::FileDialog::new()
                                    .add_filter("Модель STL", &["stl"])
                                    .set_file_name("Модель.stl")
                                    .save_file()
                                {
                                    self.status = match save_download(path, &target) {
                                        Ok(()) => "STL сохранён".into(),
                                        Err(err) => format!("Не удалось сохранить STL: {err:#}"),
                                    };
                                }
                            }
                            if ui.button("К результатам").clicked() {
                                back = true;
                            }
                        });
                    }
                } else {
                    ui.horizontal(|ui| {
                        ui.label("Единицы STL");
                        egui::ComboBox::from_id_salt("market-units")
                            .selected_text(["мм", "см", "дюймы"][self.units])
                            .show_ui(ui, |ui| {
                                for (i, text) in ["мм", "см", "дюймы"].into_iter().enumerate()
                                {
                                    ui.selectable_value(&mut self.units, i, text);
                                }
                            });
                    });
                    egui::ScrollArea::vertical()
                        .max_height((ctx.screen_rect().height() * 0.66).clamp(200., 570.))
                        .show(ui, |ui| {
                            for card in &self.results {
                                let card_width = ui.available_width();
                                egui::Frame::none()
                                    .fill(theme.field)
                                    .rounding(8.)
                                    .inner_margin(9.)
                                    .show(ui, |ui| {
                                        ui.set_min_width((card_width - 18.).max(0.));
                                        ui.horizontal(|ui| {
                                            if let Some(image) = &card.image {
                                                ui.add(
                                                    egui::Image::new(image)
                                                        .fit_to_exact_size(egui::vec2(112., 76.)),
                                                );
                                            } else {
                                                let (rect, _) = ui.allocate_exact_size(
                                                    egui::vec2(112., 76.),
                                                    Sense::hover(),
                                                );
                                                ui.painter().rect_filled(rect, 6., theme.scene);
                                                ui.painter().text(
                                                    rect.center(),
                                                    egui::Align2::CENTER_CENTER,
                                                    "STL",
                                                    egui::FontId::proportional(16.),
                                                    theme.muted,
                                                );
                                            }
                                            ui.vertical(|ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&card.entry.name)
                                                            .strong(),
                                                    )
                                                    .truncate(),
                                                )
                                                .on_hover_text(&card.entry.name);
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.weak(format!(
                                                        "{:.2} МиБ",
                                                        card.entry.bytes as f64 / 1048576.
                                                    ));
                                                    if !card.entry.credit.author.is_empty() {
                                                        ui.weak(card.entry.credit.author_caption())
                                                            .on_hover_text(
                                                                &card.entry.credit.author,
                                                            );
                                                    }
                                                    ui.hyperlink_to(
                                                        if card.entry.credit.license.is_empty() {
                                                            "Лицензия и автор"
                                                        } else {
                                                            &card.entry.credit.license
                                                        },
                                                        &card.entry.credit.source,
                                                    );
                                                });
                                                if ui
                                                    .add_enabled(
                                                        ready && card.entry.bytes <= MAX_FILE,
                                                        egui::Button::new(
                                                            "Скачать и посмотреть в 3D",
                                                        ),
                                                    )
                                                    .clicked()
                                                {
                                                    action = Some(Action::Preview(
                                                        card.entry.clone(),
                                                        [1., 10., 25.4][self.units],
                                                    ));
                                                }
                                            });
                                        });
                                    });
                            }
                        });
                    if ui
                        .add_enabled(
                            self.pending.is_none()
                                && self.offset.is_some()
                                && self.results.len() < 120,
                            egui::Button::new("Показать ещё"),
                        )
                        .clicked()
                    {
                        self.request(ctx, true);
                    }
                }
            });
        self.open = open;
        if back {
            self.model = None;
        }
        action
    }
}

fn save_download(source: &Path, target: &Path) -> Result<()> {
    let folder = target.parent().context("Папка назначения не задана")?;
    let mut artifact = tempfile::NamedTempFile::new_in(folder)?;
    std::io::copy(&mut fs::File::open(source)?, artifact.as_file_mut())?;
    artifact.as_file().sync_all()?;
    artifact.persist(crate::with_extension(target.to_owned(), "stl"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_uses_stl_files_and_rejects_foreign_downloads() {
        let page = |id, title, url| {
            json!({"pageid":id,"title":title,"index":id,"imageinfo":[{
                "url":url,"size":112,"sha1":"0123456789abcdef0123456789abcdef01234567",
                "descriptionurl":"https://commons.wikimedia.org/wiki/File:Example.stl",
                "thumburl":"https://thumb.wikimedia.org/wikipedia/commons/thumb/Example.png",
                "extmetadata":{"Artist":{"value":"<a>Alex</a> &amp; Co."},"LicenseShortName":{"value":"CC BY 4.0"}}
            }]})
        };
        let data = json!({"query":{"pages":[
            page(2, "File:Rejected.stl", "https://upload.wikimedia.org.example.com/rejected.stl"),
            page(1, "File:Example.stl", "https://upload.wikimedia.org/wikipedia/commons/c/d/Example.stl")
        ]},"continue":{"continue":"gsroffset||","gsroffset":12}});
        let parsed = parse_page(&data);
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].credit.author, "Alex & Co.");
        assert_eq!(parsed.entries[0].credit.license, "CC BY 4.0");
        assert_eq!(parsed.next.unwrap().1, 12);
    }

    #[test]
    #[ignore = "downloads a model from the live Wikimedia Commons API"]
    fn commons_search_thumbnail_and_download_work() -> Result<()> {
        let content = search("Kalpis", None)?;
        let entry = content
            .entries
            .iter()
            .find(|entry| entry.name.to_lowercase().contains("kalpis"))
            .context("В поиске Commons нет тестовой модели")?;
        assert!(thumbnail(entry, &agent(15)).is_some());
        let temp = tempfile::tempdir()?;
        let (model, path) = prepare(entry, 1., &temp.path().join("progress.txt"))?;
        let part = model.parts.first().context("Модель не импортировалась")?;
        assert!(path.is_file() && !part.mesh.tris.is_empty());
        assert_eq!(part.credit.as_ref().unwrap().source, entry.credit.source);
        Ok(())
    }
}
