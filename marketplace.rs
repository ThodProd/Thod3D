use anyhow::{ensure, Context, Result};
use eframe::egui::{self, Sense};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

use crate::{commands::Project, scene::Camera, theme::Theme};

mod sources;
use sources::{Choice, Filters, Search, Source, LICENSES};
#[cfg(windows)]
mod browser;

const API: &str = "https://commons.wikimedia.org/w/api.php";
const AGENT: &str = "Thod3D (https://github.com/ThodProd/Thod3D)";
const MAX_FILE: u64 = 80 * 1024 * 1024;
const MARKET_TITLE: &str = "Маркет моделей · Thod3D";

#[derive(Clone, Serialize, Deserialize)]
pub struct Credit {
    pub source: String,
    pub author: String,
    pub license: String,
}
impl Credit {
    pub fn author_caption(&self) -> String {
        let mut name: String = self.author.chars().take(44).collect();
        if self.author.chars().count() > 44 {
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
    faces: Option<u64>,
    downloadable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Continuation {
    Commons(String, u64),
    Sketchfab(String),
}

struct Page {
    entries: Vec<Entry>,
    next: Option<Continuation>,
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
                faces: None,
                downloadable: bytes <= MAX_FILE,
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
        .map(|(token, offset)| Continuation::Commons(token.to_owned(), offset));
    Page { entries, next }
}

fn search_commons(search: &Search, next: Option<Continuation>) -> Result<Page> {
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
            ("gsrlimit", "24"),
            ("prop", "imageinfo"),
            ("iiprop", "url|size|sha1|extmetadata"),
            ("iiurlwidth", "220"),
            ("iiextmetadatafilter", "LicenseShortName|Artist"),
        ])
        .query("gsrsearch", search.commons_terms())
        .query("gsrsort", search.sort.key);
    if let Some(Continuation::Commons(token, offset)) = next {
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

fn thumbnail(url: &str, agent: &ureq::Agent) -> Option<egui::ColorImage> {
    let mut response = agent.get(url).header("User-Agent", AGENT).call().ok()?;
    let mut data = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(2 * 1024 * 1024)
        .read_to_end(&mut data)
        .ok()?;
    let mut image = image::ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1200);
    limits.max_image_height = Some(1200);
    limits.max_alloc = Some(8 * 1024 * 1024);
    image.limits(limits);
    let decoded = image.decode().ok()?.thumbnail(256, 256).into_rgba8();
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

pub enum Action {
    Preview(Entry, f32),
    Import,
    #[cfg(windows)]
    ImportPath(PathBuf),
    Add,
}

enum CardAction {
    Preview,
    Website,
}

struct ImageJob {
    url: String,
    result: Receiver<Option<egui::ColorImage>>,
}

#[derive(Default)]
pub struct Market {
    pub open: bool,
    source: Source,
    query: String,
    filters: Filters,
    sort: Option<Choice>,
    submitted: Option<Search>,
    results: Vec<Entry>,
    seen: HashSet<u64>,
    cursors: HashSet<Continuation>,
    next: Option<Continuation>,
    pending: Option<Receiver<Result<Page>>>,
    error: Option<String>,
    status: String,
    scroll_version: u64,
    images: HashMap<usize, egui::TextureHandle>,
    missing_images: HashSet<usize>,
    image_jobs: Vec<ImageJob>,
    pub model: Option<(Project, PathBuf)>,
    camera: Camera,
    units: usize,
    #[cfg(windows)]
    browser: browser::Browser,
}

impl Market {
    fn reset(&mut self, ctx: &egui::Context) {
        self.submitted = self.source.sorts().first().map(|default| Search {
            source: self.source,
            text: self.query.trim().to_owned(),
            sort: self.sort.unwrap_or(*default),
            filters: self.filters.clone(),
        });
        self.results.clear();
        self.seen.clear();
        self.cursors.clear();
        self.images.clear();
        self.missing_images.clear();
        self.pending = None;
        self.next = None;
        self.error = None;
        self.status.clear();
        self.scroll_version = self.scroll_version.wrapping_add(1);
        self.request(ctx);
    }

    fn request(&mut self, ctx: &egui::Context) {
        let Some(search) = self.submitted.clone() else {
            return;
        };
        let next = self.next.clone();
        let (sender, receiver) = mpsc::channel();
        self.pending = Some(receiver);
        self.error = None;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = sender.send(search.page(next));
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        let Some(receiver) = &self.pending else {
            return;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!("Поиск прервался")),
        };
        self.pending = None;
        match result {
            Ok(page) => {
                self.next = page
                    .next
                    .filter(|cursor| self.cursors.insert(cursor.clone()));
                self.results.extend(
                    page.entries
                        .into_iter()
                        .filter(|entry| self.seen.insert(entry.id)),
                );
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn load_images(&mut self, ctx: &egui::Context, visible: std::ops::Range<usize>) {
        let nearby = visible.start.saturating_sub(18)..(visible.end + 18).min(self.results.len());
        self.images.retain(|row, _| nearby.contains(row));
        self.image_jobs.retain(|job| {
            let image = match job.result.try_recv() {
                Ok(image) => image,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => None,
            };
            let rows = nearby
                .clone()
                .filter(|&row| self.results[row].thumbnail.as_ref() == Some(&job.url));
            if let Some(image) = image {
                let texture = ctx.load_texture(&job.url, image, egui::TextureOptions::LINEAR);
                for row in rows {
                    self.images.insert(row, texture.clone());
                }
            } else {
                self.missing_images.extend(rows);
            }
            false
        });
        for row in visible.start..(visible.end + 3).min(self.results.len()) {
            if self.image_jobs.len() >= 4 {
                break;
            }
            if self.images.contains_key(&row) || self.missing_images.contains(&row) {
                continue;
            }
            let Some(url) = self.results[row].thumbnail.as_ref() else {
                continue;
            };
            if self.image_jobs.iter().any(|job| &job.url == url) {
                continue;
            }
            let (sender, result) = mpsc::channel();
            self.image_jobs.push(ImageJob {
                url: url.clone(),
                result,
            });
            let url = url.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = sender.send(thumbnail(&url, &agent(10)));
                ctx.request_repaint();
            });
        }
    }

    pub fn set_model(&mut self, project: Project, path: PathBuf) {
        self.camera = Camera::default();
        self.camera.frame(&project, false);
        self.camera.distance *= 0.78;
        self.model = Some((project, path));
    }

    fn browse(&mut self, ui: &mut egui::Ui, theme: Theme, ready: bool) -> Option<Action> {
        let before = self.source;
        let mut import = false;
        ui.horizontal_wrapped(|ui| {
            ui.label("Источник");
            egui::ComboBox::from_id_salt("market-source")
                .selected_text(self.source.name())
                .width(210.)
                .height((ui.ctx().screen_rect().height() - 160.).clamp(240., 580.))
                .show_ui(ui, |ui| {
                    ui.weak("Прямое скачивание в Thod3D");
                    ui.selectable_value(&mut self.source, Source::Commons, Source::Commons.name());
                    ui.separator();
                    ui.weak("Карточки из API · скачивание на сайте");
                    ui.selectable_value(
                        &mut self.source,
                        Source::Sketchfab,
                        Source::Sketchfab.name(),
                    );
                    ui.separator();
                    ui.weak("Поиск на сайте");
                    for source in Source::websites() {
                        ui.selectable_value(&mut self.source, source, source.name());
                    }
                });
            if self.source != Source::Commons
                && ui
                    .add_enabled(ready, egui::Button::new("Импортировать файл…"))
                    .on_hover_text("Добавить скачанный STL, OBJ или 3MF в текущий проект")
                    .clicked()
            {
                import = true;
            }
        });
        if import {
            return Some(Action::Import);
        }
        let source_changed = before != self.source;
        if source_changed {
            self.sort = None;
            self.filters = Filters::default();
            #[cfg(windows)]
            self.browser.hide();
        }
        let external = self.source.is_website();
        let mut submit = false;
        ui.horizontal(|ui| {
            let search = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .desired_width(
                        (ui.available_width() - if external { 145. } else { 82. }).max(96.),
                    )
                    .char_limit(180)
                    .hint_text("Название модели на любом языке"),
            );
            submit = ui
                .add(crate::chrome::primary(
                    if external && self.query.trim().is_empty() {
                        "Открыть сайт ↗"
                    } else if external {
                        "Найти на сайте ↗"
                    } else {
                        "Найти"
                    },
                    theme,
                ))
                .clicked()
                || search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        });
        if external {
            if source_changed {
                self.reset(ui.ctx());
            }
            if submit {
                if let Some(url) = self.source.web_search(self.query.trim()) {
                    self.open_site(ui.ctx(), url);
                }
            }
            #[cfg(windows)]
            if self.browser.active() {
                return self.browser.show(ui, ready);
            }
            ui.separator();
            ui.label("Результаты, фильтры и скачивание на оригинальном сайте.");
            return None;
        }

        #[cfg(windows)]
        if self.browser.active() {
            if ui.button("← К результатам API").clicked() {
                self.browser.hide();
            } else {
                return self.browser.show(ui, ready);
            }
        }
        let old_filters = self.filters.clone();
        let old_sort = self.sort;
        ui.horizontal_wrapped(|ui| {
            let sorts = self.source.sorts();
            let mut sort = self.sort.unwrap_or(sorts[0]);
            select_choice(ui, "market-sort", None, &mut sort, sorts);
            self.sort = (sort != sorts[0]).then_some(sort);
            select_choice(
                ui,
                "market-category",
                Some(if self.source == Source::Commons {
                    "Любая тема"
                } else {
                    "Все категории"
                }),
                &mut self.filters.category,
                self.source.categories(),
            );
            if self.source == Source::Commons {
                ui.weak("STL");
            }
        });
        egui::CollapsingHeader::new("Фильтры поиска")
            .id_salt("market-filters")
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    select_choice(
                        ui,
                        "market-license",
                        Some("Любая лицензия"),
                        &mut self.filters.license,
                        LICENSES,
                    );
                    if self.source == Source::Commons {
                        egui::ComboBox::from_id_salt("market-size")
                            .selected_text(if self.filters.limit == 0 {
                                "Любой размер".to_owned()
                            } else {
                                format!("До {} МиБ", self.filters.limit)
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.filters.limit, 0, "Любой размер");
                                for limit in [1, 5, 10, 25, 50, 80] {
                                    ui.selectable_value(
                                        &mut self.filters.limit,
                                        limit,
                                        format!("До {limit} МиБ"),
                                    );
                                }
                            });
                    } else {
                        egui::ComboBox::from_id_salt("market-faces")
                            .selected_text(if self.filters.max_faces == 0 {
                                "Любое число полигонов".to_owned()
                            } else {
                                format!("До {} полигонов", self.filters.max_faces)
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.filters.max_faces,
                                    0,
                                    "Любое число полигонов",
                                );
                                for limit in [1_000, 10_000, 50_000, 100_000, 500_000] {
                                    ui.selectable_value(
                                        &mut self.filters.max_faces,
                                        limit,
                                        format!("До {limit} полигонов"),
                                    );
                                }
                            });
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.filters.exact, "Точная фраза в названии");
                    ui.checkbox(&mut self.filters.thumbnail, "С миниатюрой");
                    let label = if self.source == Source::Commons {
                        "Можно импортировать"
                    } else {
                        "Можно скачать на сайте"
                    };
                    ui.checkbox(&mut self.filters.downloadable, label);
                    if self.filters != Filters::default() || self.sort.is_some() {
                        if ui.button("Сбросить").clicked() {
                            self.filters = Filters::default();
                            self.sort = None;
                        }
                    }
                });
            });
        if submit || source_changed || self.filters != old_filters || self.sort != old_sort {
            self.reset(ui.ctx());
        }
        if self.source == Source::Commons {
            ui.horizontal(|ui| {
                ui.label("Единицы STL при импорте");
                egui::ComboBox::from_id_salt("market-units")
                    .selected_text(["мм", "см", "дюймы", "м"][self.units])
                    .show_ui(ui, |ui| {
                        for (index, label) in ["мм", "см", "дюймы", "м"].into_iter().enumerate()
                        {
                            ui.selectable_value(&mut self.units, index, label);
                        }
                    });
            });
        }
        ui.separator();
        if let Some(error) = &self.error {
            let retry = ui
                .button("Повторить загрузку")
                .on_hover_text(error)
                .clicked();
            ui.weak("Не удалось загрузить страницу каталога.");
            if retry {
                self.request(ui.ctx());
            }
        }
        if !self.results.is_empty() {
            ui.weak(format!("Загружено моделей · {}", self.results.len()));
        }

        let list_height = (ui.available_height() - 29.).max(85.);
        let scroll = egui::ScrollArea::vertical()
            .id_salt(("market-results", self.scroll_version))
            .max_height(list_height)
            .auto_shrink([false, true])
            .show_rows(ui, 106., self.results.len(), |ui, rows| {
                let mut action = None;
                for row in rows.clone() {
                    let entry = &self.results[row];
                    match card(ui, theme, self.source, entry, self.images.get(&row), ready) {
                        Some(CardAction::Preview) => {
                            action = Some(Ok(Action::Preview(
                                entry.clone(),
                                [1., 10., 25.4, 1000.][self.units],
                            )))
                        }
                        Some(CardAction::Website) => {
                            action = Some(Err(entry.credit.source.clone()))
                        }
                        None => {}
                    }
                }
                (rows, action)
            });
        let (visible, action) = scroll.inner;
        self.load_images(ui.ctx(), visible);
        if self.pending.is_none()
            && self.error.is_none()
            && self.next.is_some()
            && scroll.state.offset.y + scroll.inner_rect.height() + 240. >= scroll.content_size.y
        {
            self.request(ui.ctx());
        }
        if self.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak(if self.results.is_empty() {
                    "Поиск моделей…"
                } else {
                    "Загрузка следующих моделей…"
                });
            });
        } else if self.error.is_none() && self.next.is_none() {
            ui.weak(if self.results.is_empty() {
                "Модели не найдены. Попробуйте другой запрос или сбросьте фильтры."
            } else {
                "Вы дошли до конца выдачи."
            });
        }
        match action {
            Some(Ok(action)) => Some(action),
            Some(Err(url)) => {
                self.open_site(ui.ctx(), url);
                None
            }
            None => None,
        }
    }

    fn open_site(&mut self, ctx: &egui::Context, url: String) {
        #[cfg(windows)]
        if ctx.viewport_id() != egui::ViewportId::ROOT {
            self.browser.navigate(url);
            ctx.request_repaint();
            return;
        }
        ctx.open_url(egui::OpenUrl::new_tab(url));
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        theme: Theme,
        ready: bool,
        renderer: Option<&crate::gpu::Renderer>,
    ) -> Option<Action> {
        if !self.open {
            #[cfg(windows)]
            if self.browser.active() {
                self.browser = browser::Browser::default();
            }
            return None;
        }
        if self.submitted.is_none() && !self.source.is_website() {
            self.reset(ctx);
        }
        self.poll();
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("thod3d-market"),
            egui::ViewportBuilder::default()
                .with_title(MARKET_TITLE)
                .with_inner_size([1060., 740.])
                .with_min_inner_size([620., 420.]),
            |ctx, class| {
                let mut action = None;
                if class == egui::ViewportClass::Embedded {
                    let mut open = self.open;
                    egui::Window::new("Маркет моделей")
                        .open(&mut open)
                        .show(ctx, |ui| {
                            action = self.content(ui, theme, ready, renderer);
                        });
                    self.open = open;
                } else {
                    if ctx.input(|input| input.viewport().close_requested()) {
                        #[cfg(windows)]
                        {
                            self.browser = browser::Browser::default();
                        }
                        self.open = false;
                        return None;
                    }
                    let fullscreen =
                        ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
                    egui::TopBottomPanel::top("market-window-bar")
                        .frame(
                            egui::Frame::none()
                                .fill(theme.main)
                                .inner_margin(egui::Margin::symmetric(16., 8.)),
                        )
                        .show(ctx, |ui| {
                            ui.horizontal(|ui| {
                                ui.heading("Маркет моделей");
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .button(if fullscreen {
                                                "Выйти из полноэкранного"
                                            } else {
                                                "Во весь экран"
                                            })
                                            .on_hover_text("F11")
                                            .clicked()
                                        {
                                            ctx.send_viewport_cmd(
                                                egui::ViewportCommand::Fullscreen(!fullscreen),
                                            );
                                        }
                                    },
                                );
                            });
                        });
                    if ctx.input(|input| input.key_pressed(egui::Key::F11)) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
                    }
                    egui::CentralPanel::default()
                        .frame(egui::Frame::none().fill(theme.main).inner_margin(14.))
                        .show(ctx, |ui| {
                            action = self.content(ui, theme, ready, renderer);
                        });
                }
                action
            },
        )
    }

    fn content(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        ready: bool,
        renderer: Option<&crate::gpu::Renderer>,
    ) -> Option<Action> {
        let mut action = None;
        let mut back = false;
        if !self.status.is_empty() {
            ui.label(&self.status);
        }
        if let Some((project, path)) = &self.model {
            if let Some(part) = project.parts.first() {
                ui.separator();
                ui.heading(&part.name);
                let [x, y, z] = part.mesh.size();
                ui.label(format!("{x:.2} × {y:.2} × {z:.2} мм"));
                let (response, painter) = ui.allocate_painter(
                    egui::vec2(
                        ui.available_width(),
                        (ui.available_height() - 47.).max(160.),
                    ),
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
                        .add_enabled(ready, crate::chrome::primary("Добавить в проект", theme))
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
            action = self.browse(ui, theme, ready);
        }
        if back {
            self.status.clear();
            self.model = None;
        }
        action
    }
}

fn select_choice(
    ui: &mut egui::Ui,
    id: &'static str,
    default_label: Option<&str>,
    current: &mut Choice,
    choices: &[Choice],
) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(if current.label.is_empty() {
            default_label.unwrap_or("")
        } else {
            current.label
        })
        .show_ui(ui, |ui| {
            if let Some(label) = default_label {
                ui.selectable_value(current, Choice::default(), label);
            }
            for choice in choices {
                ui.selectable_value(current, *choice, choice.label);
            }
        });
}

fn card(
    ui: &mut egui::Ui,
    theme: Theme,
    source: Source,
    entry: &Entry,
    image: Option<&egui::TextureHandle>,
    ready: bool,
) -> Option<CardAction> {
    let width = ui.available_width();
    egui::Frame::none()
        .fill(theme.field)
        .rounding(9.)
        .inner_margin(8.)
        .show(ui, |ui| {
            ui.set_min_width((width - 16.).max(0.));
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(108., 76.), Sense::hover());
                let painter = ui.painter();
                painter.rect_filled(rect, 5., theme.scene);
                if let Some(image) = image {
                    let size = image.size_vec2();
                    let scale = (rect.width() / size.x).min(rect.height() / size.y);
                    painter.image(
                        image.id(),
                        egui::Rect::from_center_size(rect.center(), size * scale),
                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                        egui::Color32::WHITE,
                    );
                } else {
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        if source == Source::Commons {
                            "STL"
                        } else {
                            "3D"
                        },
                        egui::FontId::proportional(16.),
                        theme.muted,
                    );
                }
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(egui::RichText::new(&entry.name).strong()).truncate())
                        .on_hover_text(&entry.name);
                    let author = if entry.credit.author.is_empty() {
                        "Автор не указан".to_owned()
                    } else {
                        entry.credit.author_caption()
                    };
                    let info = if source == Source::Commons {
                        format!("STL · {:.2} МиБ", entry.bytes as f64 / 1048576.)
                    } else if let Some(faces) = entry.faces {
                        format!("{faces} полигонов")
                    } else {
                        String::new()
                    };
                    let attribution = [info.as_str(), author.as_str(), &entry.credit.license]
                        .into_iter()
                        .filter(|part| !part.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ");
                    ui.add(egui::Label::new(egui::RichText::new(&attribution).weak()).truncate())
                        .on_hover_text(&attribution);
                    if source == Source::Commons {
                        ui.horizontal(|ui| {
                            let result = ui
                                .add_enabled(
                                    ready && entry.downloadable,
                                    egui::Button::new("Посмотреть в 3D"),
                                )
                                .on_disabled_hover_text(if entry.downloadable {
                                    "Дождитесь завершения текущей операции"
                                } else {
                                    "Встроенный импорт поддерживает STL размером до 80 МиБ"
                                })
                                .clicked();
                            ui.hyperlink_to("Источник ↗", &entry.credit.source);
                            result.then_some(CardAction::Preview)
                        })
                        .inner
                    } else {
                        ui.link(if entry.downloadable {
                            "Модель и скачивание ↗"
                        } else {
                            "Открыть модель ↗"
                        })
                        .on_hover_text(&entry.credit.source)
                        .clicked()
                        .then_some(CardAction::Website)
                    }
                })
                .inner
            })
            .inner
        })
        .inner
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
        assert_eq!(
            parsed.next,
            Some(Continuation::Commons("gsroffset||".into(), 12))
        );
    }

    #[test]
    fn feed_keeps_loading_past_old_cap_and_ignores_duplicate_entries() {
        let mut market = Market::default();
        for page in 0..8 {
            let start = page * 24;
            let cursor = Continuation::Commons("continue".into(), start);
            let (sender, receiver) = mpsc::channel();
            market.pending = Some(receiver);
            let entries = (start.saturating_sub(1)..start + 24)
                .map(|id| Entry {
                    id,
                    name: id.to_string(),
                    file: String::new(),
                    thumbnail: None,
                    bytes: 0,
                    revision: String::new(),
                    credit: Credit {
                        source: String::new(),
                        author: String::new(),
                        license: String::new(),
                    },
                    faces: None,
                    downloadable: false,
                })
                .collect();
            sender
                .send(Ok(Page {
                    entries,
                    next: Some(cursor.clone()),
                }))
                .unwrap();
            market.poll();
            assert_eq!(market.next.as_ref(), Some(&cursor));
        }
        assert_eq!(market.results.len(), 192);
        let (sender, receiver) = mpsc::channel();
        market.pending = Some(receiver);
        sender
            .send(Ok(Page {
                entries: Vec::new(),
                next: None,
            }))
            .unwrap();
        market.poll();
        assert!(market.next.is_none());
    }

    #[test]
    #[ignore = "downloads a model from the live Wikimedia Commons API"]
    fn commons_search_thumbnail_and_download_work() -> Result<()> {
        let content = Search {
            text: "Kalpis".into(),
            source: Source::Commons,
            sort: Source::Commons.sorts()[0],
            filters: Filters::default(),
        }
        .page(None)?;
        let entry = content
            .entries
            .iter()
            .find(|entry| entry.name.to_lowercase().contains("kalpis"))
            .context("В поиске Commons нет тестовой модели")?;
        assert!(thumbnail(entry.thumbnail.as_deref().unwrap(), &agent(15)).is_some());
        let temp = tempfile::tempdir()?;
        let (model, path) = prepare(entry, 1., &temp.path().join("progress.txt"))?;
        let part = model.parts.first().context("Модель не импортировалась")?;
        assert!(path.is_file() && !part.mesh.tris.is_empty());
        assert_eq!(part.credit.as_ref().unwrap().source, entry.credit.source);
        Ok(())
    }
}
