#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ai;
mod chrome;
mod commands;
mod export3mf;
mod geometry;
mod gpu;
mod import;
mod intersection;
mod model;
mod project_file;
mod scene;
#[cfg(test)]
mod tests;
mod theme;
mod worker;

use chrome::Icon;
use commands::{Call, Effect, Project};
use eframe::egui::{self, Align2, FontId, RichText, Sense};
use model::V3;
use scene::Camera;
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use theme::Theme;
use worker::{Job, Output, Preview, Process};

fn command(name: &str, args: Value) -> Call {
    Call {
        name: name.into(),
        args,
    }
}
fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1);
    let mut path = args.next().map(PathBuf::from);
    if path.as_deref() == Some(Path::new("--worker")) {
        let result = args
            .next()
            .ok_or_else(|| anyhow::anyhow!("Папка рабочего процесса не задана"))
            .and_then(|dir| worker::run(Path::new(&dir)));
        if let Err(e) = result {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if path.as_deref() == Some(Path::new("--target")) {
        path = args.next().map(PathBuf::from);
    }
    let icon = egui::IconData {
        rgba: include_bytes!("assets/icon.rgba").to_vec(),
        width: 64,
        height: 64,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1350., 840.])
            .with_min_inner_size([720., 560.])
            .with_icon(icon),
        depth_buffer: 24,
        multisampling: 4,
        ..Default::default()
    };
    eframe::run_native(
        "Thod3D",
        options,
        Box::new(|cc| {
            theme::load_font(&cc.egui_ctx);
            let mut app = App::new();
            app.logo = Some(cc.egui_ctx.load_texture(
                "thod3d-logo",
                egui::ColorImage::from_rgba_unmultiplied(
                    [64, 64],
                    include_bytes!("assets/icon.rgba"),
                ),
                egui::TextureOptions::LINEAR,
            ));
            if let Some(gl) = cc.gl.as_deref() {
                match gpu::Renderer::new(gl) {
                    Ok(gpu) => app.renderer = Some(gpu),
                    Err(e) => app.set_status(format!("Резервная отрисовка: {e}")),
                }
            }
            if let Some(path) = path {
                app.open(path);
            }
            Ok(Box::new(app))
        }),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JobMode {
    Edit,
    Review,
    File,
    Open,
    Recover,
    Download,
    Save,
}
enum Decision {
    Open(PathBuf),
    New,
    Close,
}
enum DragItem {
    Parts(Vec<u32>),
    Group(u32),
}
struct Review {
    preview: Preview,
    plan: Option<ai::Plan>,
}
struct Tool {
    name: String,
    title: String,
    args: Value,
    review: bool,
}

struct PositionInput {
    id: u32,
    position: V3,
    values: [String; 3],
}

struct HoleInput {
    diameter: f32,
    depth: f32,
    through: bool,
    width: f32,
    height: f32,
}

impl Default for HoleInput {
    fn default() -> Self {
        Self {
            diameter: 5.,
            depth: 3.,
            through: true,
            width: 20.,
            height: 10.,
        }
    }
}

struct AxisDrag {
    axis: usize,
    pixels_per_mm: egui::Vec2,
}

struct App {
    project: Project,
    history: Vec<Project>,
    redo: Vec<Project>,
    path: Option<PathBuf>,
    dirty: bool,
    recovery: bool,
    decision: Option<Decision>,
    allow_close: bool,
    camera: Camera,
    renderer: Option<gpu::Renderer>,
    settings: ai::Settings,
    dark: Option<bool>,
    properties: bool,
    logo: Option<egui::TextureHandle>,
    narrow_tree: bool,
    move_mode: bool,
    fullscreen: bool,
    tree: bool,
    chat_open: bool,
    chat: Vec<(bool, String, Option<u32>)>,
    input: String,
    refine: Option<String>,
    filter: String,
    status: String,
    last_auto: Instant,
    active: Option<(Process, JobMode)>,
    autosave: Option<Process>,
    review: Option<Review>,
    queued_files: VecDeque<Call>,
    plan_text: Option<String>,
    export: Option<(Call, String)>,
    import: Option<(PathBuf, f32)>,
    file_info: bool,
    tool: Option<Tool>,
    moving: Option<(u32, V3)>,
    axis_drag: Option<AxisDrag>,
    position_input: Option<PositionInput>,
    hole_mode: bool,
    hole_input: HoleInput,
    face_mode: bool,
    measure_mode: bool,
    measure_start: Option<V3>,
    snap: f32,
    fit_preview: bool,
    size_input: Option<PositionInput>,
    size_lock: bool,
}

impl App {
    fn new() -> Self {
        Self {
            project: Project::default(),
            history: Vec::new(),
            redo: Vec::new(),
            path: None,
            dirty: false,
            recovery: Self::recovery_path().is_file(),
            decision: None,
            allow_close: false,
            camera: Camera::default(),
            renderer: None,
            settings: ai::Settings::load(),
            dark: None,
            properties: true,
            tree: true,
            chat_open: false,
            logo: None,
            narrow_tree: false,
            move_mode: false,
            fullscreen: false,
            chat: Vec::new(),
            input: String::new(),
            refine: None,
            filter: String::new(),
            status: "Готово".into(),
            last_auto: Instant::now(),
            active: None,
            autosave: None,
            review: None,
            queued_files: VecDeque::new(),
            plan_text: None,
            export: None,
            import: None,
            file_info: false,
            tool: None,
            moving: None,
            axis_drag: None,
            position_input: None,
            hole_mode: false,
            hole_input: HoleInput::default(),
            face_mode: false,
            measure_mode: false,
            measure_start: None,
            snap: 0.,
            fit_preview: false,
            size_input: None,
            size_lock: true,
        }
    }

    fn recovery_path() -> PathBuf {
        project_file::data_dir().join("autosave.thod3d")
    }
    fn set_status(&mut self, text: impl Into<String>) {
        self.status = text.into();
    }
    fn settings_changed(&mut self) {
        if let Err(e) = self.settings.save() {
            self.set_status(format!("Настройки не сохранены: {e:#}"));
        }
    }
    fn first(&self) -> Option<u32> {
        self.project.selection.first().copied()
    }
    fn replace(&mut self, p: Project) {
        self.history.push(std::mem::replace(&mut self.project, p));
        if self.history.len() > 40 {
            self.history.remove(0);
        }
        self.redo.clear();
        self.dirty = true;
    }
    fn undo(&mut self) {
        if let Some(p) = self.history.pop() {
            self.redo.push(std::mem::replace(&mut self.project, p));
            self.dirty = true;
        }
    }
    fn redo(&mut self) {
        if let Some(p) = self.redo.pop() {
            self.history.push(std::mem::replace(&mut self.project, p));
            self.dirty = true;
        }
    }
    fn run(&mut self, call: Call) {
        let result = commands::effect(&call.name).and_then(|effect| {
            let mut p = self.project.clone();
            let note = commands::call(&mut p, &call)?;
            match effect {
                Effect::Edit => self.replace(p),
                Effect::Selection => self.project = p,
                _ => {}
            }
            Ok(note)
        });
        match result {
            Ok(s) => self.set_status(s),
            Err(e) => self.set_status(format!("Ошибка: {e:#}")),
        }
    }
    fn start(&mut self, job: Job, mode: JobMode) {
        if self.active.is_some() {
            return;
        }
        match Process::start(job) {
            Ok(child) => self.active = Some((child, mode)),
            Err(e) => self.set_status(format!("Ошибка рабочего процесса: {e:#}")),
        }
    }
    fn preview(&mut self, calls: Vec<Call>, confirm: bool) {
        self.start(
            Job::Preview {
                project: self.project.clone(),
                calls,
            },
            if confirm {
                JobMode::Review
            } else {
                JobMode::Edit
            },
        );
    }
    fn open(&mut self, path: PathBuf) {
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("thod3d"))
        {
            self.decide(Decision::Open(path));
        } else {
            self.import = Some((path, 1.));
        }
    }
    fn decide(&mut self, decision: Decision) {
        if self.dirty {
            self.decision = Some(decision);
        } else {
            self.perform(decision);
        }
    }
    fn perform(&mut self, decision: Decision) {
        match decision {
            Decision::Open(path) => self.start(Job::Open { path }, JobMode::Open),
            Decision::New => {
                self.clear();
                self.project = Project::default();
                self.path = None;
                self.set_status("Новый проект");
            }
            Decision::Close => {
                self.allow_close = true;
            }
        }
    }
    fn clear(&mut self) {
        self.history.clear();
        self.redo.clear();
        self.dirty = false;
        self.autosave = None;
        if !self.recovery {
            let _ = std::fs::remove_file(Self::recovery_path());
        }
    }
    fn choose_open(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Модели и проекты", &["thod3d", "stl", "obj", "3mf"])
            .add_filter("Проект Thod3D", &["thod3d"])
            .pick_file()
        {
            self.open(path);
        }
    }
    fn save(&mut self, as_new: bool) {
        let existing = if as_new { None } else { self.path.clone() };
        let path = existing.or_else(|| {
            rfd::FileDialog::new()
                .add_filter("Проект Thod3D", &["thod3d"])
                .set_file_name("Проект.thod3d")
                .save_file()
        });
        if let Some(path) = path {
            let path = with_extension(path, "thod3d");
            let call = command("save_project", json!({"path":path}));
            self.start(
                Job::File {
                    project: self.project.clone(),
                    call,
                },
                JobMode::Save,
            );
            self.path = Some(path);
        }
    }
    fn ask(&mut self) {
        let input = std::mem::take(&mut self.input);
        if input.trim().is_empty() {
            return;
        }
        let Some(model) = self
            .settings
            .model_path()
            .filter(|_| !self.settings.disabled)
        else {
            self.input = input;
            return;
        };
        self.chat.push((true, input.clone(), None));
        let prompt = self.refine.take().map_or_else(
            || input.clone(),
            |plan| format!("Уточни предыдущий план: {plan}\nНовые требования: {input}"),
        );
        self.start(
            Job::Infer {
                project: self.project.clone(),
                model,
                prompt,
            },
            JobMode::Review,
        );
    }
    fn accept(&mut self) {
        if let Some(review) = self.review.take() {
            self.plan_text = None;
            self.accept_preview(review.preview);
        }
    }
    fn accept_preview(&mut self, preview: Preview) {
        if preview.edited {
            self.replace(preview.project);
        } else if preview.selection_changed {
            self.project = preview.project;
        }
        if !preview.notes.is_empty() {
            self.set_status(preview.notes.join("\n"));
        }
        self.queued_files = preview.files.into();
    }
    fn tick(&mut self, ctx: &egui::Context) {
        if self.autosave.is_some() {
            if let Some(result) = self.autosave.as_mut().map(Process::poll) {
                match result {
                    Ok(None) => {}
                    Ok(Some(Ok(_))) => {
                        self.autosave = None;
                    }
                    Ok(Some(Err(e))) => {
                        self.autosave = None;
                        self.set_status(format!("Ошибка автосохранения: {e}"));
                    }
                    Err(e) => {
                        self.autosave = None;
                        self.set_status(format!("Ошибка автосохранения: {e:#}"));
                    }
                }
            }
        }
        if self.active.is_none() {
            if let Some(call) = self.queued_files.pop_front() {
                self.start(
                    Job::File {
                        project: self.project.clone(),
                        call,
                    },
                    JobMode::File,
                );
            }
        }
        if let Some((process, mode)) = self.active.as_mut() {
            let mode = *mode;
            match process.poll() {
                Ok(None) => ctx.request_repaint_after(Duration::from_millis(120)),
                result => {
                    self.active = None;
                    match result {
                        Ok(Some(Ok(Output::Preview(preview)))) => {
                            if mode == JobMode::Review {
                                self.review = Some(Review {
                                    preview,
                                    plan: None,
                                });
                                self.fit_preview = true;
                            } else {
                                let empty = self.project.parts.is_empty();
                                self.accept_preview(preview);
                                if empty {
                                    self.camera.frame(&self.project, false);
                                }
                            }
                        }
                        Ok(Some(Ok(Output::Inferred(plan, preview)))) => {
                            let id = preview.project.selection.first().copied();
                            let message = format!("{}\n{}", plan.message, preview.notes.join("\n"));
                            self.chat.push((false, message, id));
                            if preview.edited || !preview.files.is_empty() {
                                self.review = Some(Review {
                                    preview,
                                    plan: Some(plan),
                                });
                                self.fit_preview = true;
                            } else {
                                self.accept_preview(preview);
                            }
                        }
                        Ok(Some(Ok(Output::Open(project, path)))) => {
                            self.clear();
                            self.project = project;
                            self.path = (mode != JobMode::Recover).then_some(path);
                            self.dirty = mode == JobMode::Recover;
                            self.recovery = false;
                            self.camera.frame(&self.project, false);
                            self.set_status(if self.dirty {
                                "Автосохранение восстановлено. Сохраните проект"
                            } else {
                                "Проект открыт"
                            });
                        }
                        Ok(Some(Ok(Output::Model(path)))) => {
                            self.settings.model = Some(path);
                            self.settings_changed();
                            self.set_status("Локальная модель готова");
                        }
                        Ok(Some(Ok(Output::Note(note)))) => {
                            if mode == JobMode::Save {
                                self.dirty = false;
                                self.autosave = None;
                                if !self.recovery {
                                    let _ = std::fs::remove_file(Self::recovery_path());
                                }
                            }
                            self.set_status(note);
                        }
                        Ok(Some(Ok(Output::ExportCheck(call, mut notes)))) => {
                            if !call.args["separate"].as_bool().unwrap_or_default()
                                && call.args["path"]
                                    .as_str()
                                    .is_some_and(|path| Path::new(path).exists())
                            {
                                notes.push_str("\nСуществующий файл будет заменён.");
                            }
                            self.export = Some((call, notes));
                        }
                        Ok(Some(Ok(Output::Autosaved))) => {}
                        Err(e) => {
                            self.queued_files.clear();
                            self.set_status(format!("Ошибка: {e:#}"));
                        }
                        Ok(Some(Err(e))) => {
                            self.queued_files.clear();
                            self.set_status(format!("Ошибка: {e}"));
                            if mode == JobMode::Review {
                                self.chat.push((
                                    false,
                                    format!("Не удалось подготовить запрос: {e}"),
                                    None,
                                ));
                            }
                        }
                        Ok(None) => {}
                    }
                }
            }
        }
        if self.dirty
            && !self.recovery
            && self.autosave.is_none()
            && self.last_auto.elapsed() >= Duration::from_secs(30)
        {
            self.last_auto = Instant::now();
            match Process::start(Job::Autosave {
                project: self.project.clone(),
                target: Self::recovery_path(),
            }) {
                Ok(p) => self.autosave = Some(p),
                Err(e) => self.set_status(format!("Ошибка автосохранения: {e:#}")),
            }
        }
        ctx.request_repaint_after(Duration::from_secs(1));
    }
    fn format_export(&mut self, format: &str, separate: bool, selection: bool) {
        let call = if separate {
            rfd::FileDialog::new().pick_folder()
        } else {
            rfd::FileDialog::new()
                .add_filter(format.to_uppercase(), &[format])
                .set_file_name(format!("Модель.{format}"))
                .save_file()
        };
        if let Some(mut path) = call {
            if !separate {
                path = with_extension(path, format);
            }
            let ids: Vec<_> = if selection {
                self.project.selection.clone()
            } else {
                self.project
                    .parts
                    .iter()
                    .filter(|p| p.visible)
                    .map(|p| p.id)
                    .collect()
            };
            self.start(
                Job::CheckExport {
                    project: self.project.clone(),
                    call: command(
                        "export",
                        json!({"path":path,"ids":ids,"format":format,"separate":separate}),
                    ),
                },
                JobMode::Edit,
            );
        }
    }
    fn open_tool(&mut self, name: &str, title: &str, confirm: bool) {
        if let Some(spec) = commands::registry().into_iter().find(|c| c.name == name) {
            let mut args = spec
                .defaults
                .map_or_else(|| json!({}), |defaults| defaults(self.first()));
            if matches!(name, "merge_bodies" | "subtract_bodies") {
                args["tool"] = json!(self.project.selection.get(1));
            }
            if let Some(part) = self.first().and_then(|id| self.project.part(id).ok()) {
                match name {
                    "set_position" => {
                        args = json!({"id":part.id,"x":part.pos[0],"y":part.pos[1],"z":part.pos[2]})
                    }
                    "rename_part" => args = json!({"id":part.id,"name":part.name}),
                    "set_wall" => {
                        if let model::Kind::Body { wall, .. } = part.kind {
                            args["wall"] = json!(wall);
                        }
                    }
                    "edit_hole" => {
                        if let Some(h) = part.holes.first() {
                            args = json!({"id":part.id,"index":0,"diameter":h.diameter,"depth":h.depth,"point":h.point});
                        }
                    }
                    "align" => args = json!({"ids":self.project.selection,"axis":0,"anchor":"min"}),
                    _ => {}
                }
            }
            if name == "group" {
                args = json!({"ids":self.project.selection,"name":"Группа"});
            }
            self.tool = Some(Tool {
                name: name.into(),
                title: title.into(),
                args,
                review: confirm,
            });
        }
    }
    fn menu_tool(&mut self, ui: &mut egui::Ui, title: &str, name: &str, confirm: bool) {
        if ui.button(title).clicked() {
            self.open_tool(name, title, confirm);
            ui.close_menu();
        }
    }
    fn select(&mut self, id: u32, multi: bool) {
        let mut ids = if multi {
            self.project.selection.clone()
        } else {
            Vec::new()
        };
        if ids.contains(&id) {
            ids.retain(|x| *x != id);
        } else {
            ids.push(id);
        }
        self.run(command("select_part", json!({"ids":ids})));
    }
    fn delete_selection(&mut self) {
        self.preview(
            self.project
                .selection
                .iter()
                .map(|id| command("delete_part", json!({"id":id})))
                .collect(),
            false,
        );
    }
    fn toolbar(&mut self, ui: &mut egui::Ui, palette: Theme, enabled: bool) {
        let compact = ui.available_width() < 850.;
        ui.horizontal(|ui| {
            ui.set_min_height(40.);
            if let Some(logo) = &self.logo {
                ui.image(egui::load::SizedTexture::new(logo.id(), [28., 28.]));
            }
            if !compact {
                ui.label(RichText::new("Thod3D").strong().size(16.));
                ui.separator();
            }
            ui.add_enabled_ui(enabled, |ui| {
                if ui
                    .button("Открыть")
                    .on_hover_text("Открыть проект или модель · Ctrl+O")
                    .clicked()
                {
                    self.choose_open();
                }
                if ui
                    .button("Новый")
                    .on_hover_text("Создать пустой проект")
                    .clicked()
                {
                    self.decide(Decision::New);
                }
            });
            if !compact && ui.available_width() > 585. {
                let file = self
                    .path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|name| name.to_string_lossy())
                    .unwrap_or_else(|| "Без названия".into());
                let label = if self.dirty {
                    format!("{file}  •")
                } else {
                    file.into_owned()
                };
                ui.add_sized(
                    [150., 22.],
                    egui::Label::new(RichText::new(&label).size(12.).color(palette.muted))
                        .truncate(),
                )
                .on_hover_text(label);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if chrome::icon_button(
                    ui,
                    Icon::Fullscreen,
                    "Полноэкранный режим · F11",
                    self.fullscreen,
                    palette,
                )
                .clicked()
                {
                    self.toggle_fullscreen(ui.ctx());
                }
                ui.add_enabled_ui(enabled && !self.project.parts.is_empty(), |ui| {
                    ui.scope(|ui| {
                        let ink = if palette.dark {
                            egui::Color32::from_rgb(16, 19, 26)
                        } else {
                            egui::Color32::WHITE
                        };
                        let button = &mut ui.visuals_mut().widgets.inactive;
                        button.bg_fill = palette.accent;
                        button.weak_bg_fill = palette.accent;
                        button.fg_stroke.color = ink;
                        ui.menu_button(RichText::new("Экспорт").strong().color(ink), |ui| {
                            palette.apply_to_ui(ui);
                            let selection = !self.project.selection.is_empty();
                            ui.label(if selection {
                                format!("Выделено: {}", self.project.selection.len())
                            } else {
                                "Все видимые детали".into()
                            });
                            for (format, label) in [("stl", "STL"), ("3mf", "3MF")] {
                                if ui.button(format!("Один {label}")).clicked() {
                                    self.format_export(format, false, selection);
                                    ui.close_menu();
                                }
                                if ui.button(format!("По деталям · {label}")).clicked() {
                                    self.format_export(format, true, selection);
                                    ui.close_menu();
                                }
                            }
                        });
                    });
                });
                ui.add_enabled_ui(
                    enabled && (!self.project.parts.is_empty() || self.path.is_some()),
                    |ui| {
                        let save = ui
                            .button("Сохранить")
                            .on_hover_text("Ctrl+S · сохранить, Ctrl+Shift+S · сохранить как");
                        if save.clicked() {
                            self.save(false);
                        }
                        save.context_menu(|ui| {
                            if ui.button("Сохранить как…").clicked() {
                                self.save(true);
                                ui.close_menu();
                            }
                        });
                    },
                );
                ui.menu_button("Вид", |ui| {
                    ui.checkbox(&mut self.camera.ortho, "Ортографический вид");
                    ui.add(
                        egui::DragValue::new(&mut self.snap)
                            .range(0.0..=1000.)
                            .speed(0.5)
                            .prefix("Шаг привязки ")
                            .suffix(" мм"),
                    );
                    if ui.button("Форматы файлов").clicked() {
                        self.file_info = true;
                        ui.close_menu();
                    }
                    ui.separator();
                    for (label, value) in [
                        ("Как в Windows", None),
                        ("Светлая", Some(false)),
                        ("Тёмная", Some(true)),
                    ] {
                        if ui
                            .selectable_label(self.settings.theme == value, label)
                            .clicked()
                        {
                            self.settings.theme = value;
                            self.settings_changed();
                            ui.close_menu();
                        }
                    }
                });
            });
        });
    }

    fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        self.fullscreen = !self.fullscreen;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
    }

    fn tools(&mut self, ui: &mut egui::Ui, palette: Theme, narrow: bool, enabled: bool) {
        use chrome::icon_button;
        ui.vertical_centered(|ui| {
            let show_tree = if narrow { self.narrow_tree } else { self.tree };
            if icon_button(ui, Icon::Tree, "Дерево деталей", show_tree, palette).clicked()
            {
                if narrow {
                    self.narrow_tree = !self.narrow_tree;
                    if self.narrow_tree {
                        self.properties = false;
                        self.chat_open = false;
                    }
                } else {
                    self.tree = !self.tree;
                }
            }
            ui.separator();
            ui.add_enabled_ui(enabled, |ui| {
                if icon_button(
                    ui,
                    Icon::Pointer,
                    "Выбрать деталь",
                    !self.face_mode && !self.measure_mode && !self.move_mode && !self.hole_mode,
                    palette,
                )
                .clicked()
                {
                    self.face_mode = false;
                    self.measure_mode = false;
                    self.move_mode = false;
                    self.hole_mode = false;
                }
                if icon_button(
                    ui,
                    Icon::Move,
                    "Переместить выделенную деталь",
                    self.move_mode,
                    palette,
                )
                .clicked()
                {
                    self.move_mode = !self.move_mode;
                    self.face_mode = false;
                    self.measure_mode = false;
                    self.hole_mode = false;
                }
                if icon_button(
                    ui,
                    Icon::Face,
                    "Указать место на грани или сетке",
                    self.face_mode,
                    palette,
                )
                .clicked()
                {
                    self.face_mode = !self.face_mode;
                    self.measure_mode = false;
                    self.move_mode = false;
                    self.hole_mode = false;
                }
                if icon_button(
                    ui,
                    Icon::Hole,
                    "Вырезать отверстие",
                    self.hole_mode,
                    palette,
                )
                .clicked()
                {
                    self.start_hole();
                }
                if icon_button(
                    ui,
                    Icon::Measure,
                    "Измерить расстояние между точками",
                    self.measure_mode,
                    palette,
                )
                .clicked()
                {
                    self.measure_mode = !self.measure_mode;
                    self.measure_start = None;
                    self.face_mode = false;
                    self.move_mode = false;
                    self.hole_mode = false;
                }
            });
            ui.separator();
            ui.add_enabled_ui(enabled && !self.history.is_empty(), |ui| {
                if icon_button(ui, Icon::Undo, "Отменить · Ctrl+Z", false, palette).clicked()
                {
                    self.undo();
                }
            });
            ui.add_enabled_ui(enabled && !self.redo.is_empty(), |ui| {
                if icon_button(ui, Icon::Redo, "Повторить · Ctrl+Shift+Z", false, palette).clicked()
                {
                    self.redo();
                }
            });
            ui.separator();
            if icon_button(
                ui,
                Icon::Properties,
                "Свойства детали",
                self.properties,
                palette,
            )
            .clicked()
            {
                self.properties = !self.properties;
                self.chat_open = false;
                if self.properties && narrow {
                    self.narrow_tree = false;
                }
            }
            if icon_button(
                ui,
                Icon::Sparkles,
                "Локальный ассистент",
                self.chat_open,
                palette,
            )
            .clicked()
            {
                self.chat_open = !self.chat_open;
                self.properties = false;
                if self.chat_open && narrow {
                    self.narrow_tree = false;
                }
            }
        });
    }
    fn tree_items(&mut self, ui: &mut egui::Ui, snapshot: &Project, group: Option<u32>) {
        for g in snapshot.groups.iter().filter(|g| g.parent == group) {
            let label = egui::CollapsingHeader::new(&g.name)
                .id_salt(g.id)
                .default_open(true)
                .show(ui, |ui| {
                    self.tree_items(ui, snapshot, Some(g.id));
                })
                .header_response;
            label.dnd_set_drag_payload(DragItem::Group(g.id));
            self.drop_target(&label, Some(g.id));
            label.context_menu(|ui| {
                if ui.button("Разгруппировать").clicked() {
                    self.run(command("ungroup", json!({"id":g.id})));
                    ui.close_menu();
                }
            });
        }
        let filter = self.filter.to_lowercase();
        for p in snapshot
            .parts
            .iter()
            .filter(|p| p.group == group && p.name.to_lowercase().contains(&filter))
        {
            ui.horizontal(|ui| {
                let label = if p.visible { "◉" } else { "○" };
                if ui
                    .small_button(label)
                    .on_hover_text(if p.visible {
                        "Скрыть"
                    } else {
                        "Показать"
                    })
                    .clicked()
                {
                    self.run(command(
                        "set_visible",
                        json!({"id":p.id,"visible":!p.visible}),
                    ));
                }
                let selected = snapshot.selection.contains(&p.id);
                let hit = ui.selectable_label(selected, &p.name);
                if hit.clicked() {
                    self.select(p.id, ui.input(|i| i.modifiers.command || i.modifiers.shift));
                }
                if hit.double_clicked() {
                    self.open_tool("rename_part", "Переименовать", false);
                }
                let payload = if selected {
                    snapshot.selection.clone()
                } else {
                    vec![p.id]
                };
                hit.dnd_set_drag_payload(DragItem::Parts(payload));
                hit.context_menu(|ui| {
                    if !selected {
                        self.select(p.id, false);
                    }
                    if ui
                        .button(if p.locked {
                            "Разблокировать"
                        } else {
                            "Заблокировать"
                        })
                        .clicked()
                    {
                        self.run(command("set_locked", json!({"id":p.id,"locked":!p.locked})));
                        ui.close_menu();
                    }
                    if ui.button("Переименовать").clicked() {
                        self.open_tool("rename_part", "Переименовать", false);
                        ui.close_menu();
                    }
                    if ui.button("Создать копию").clicked() {
                        self.run(command("duplicate_part", json!({"id":p.id})));
                        ui.close_menu();
                    }
                    if ui.button("Удалить из проекта").clicked() {
                        self.delete_selection();
                        ui.close_menu();
                    }
                });
                if p.locked {
                    ui.label("Блок.");
                }
            });
        }
    }
    fn drop_target(&mut self, hit: &egui::Response, group: Option<u32>) {
        if let Some(item) = hit.dnd_release_payload::<DragItem>() {
            let call = match item.as_ref() {
                DragItem::Parts(ids) => command("move_to_group", json!({"ids":ids,"group":group})),
                DragItem::Group(id) => command("move_group", json!({"id":id,"parent":group})),
            };
            self.run(call);
        }
    }
    fn tree_panel(&mut self, ui: &mut egui::Ui) {
        let header = ui.heading("Детали");
        self.drop_target(&header, None);
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Найти деталь"));
        ui.horizontal_wrapped(|ui| {
            if ui.button("Сгруппировать").clicked() {
                self.open_tool("group", "Создать группу", false);
            }
            if ui.button("Показать все").clicked() {
                self.run(command("show_all", json!({})));
            }
        });
        if self.project.parts.is_empty() {
            ui.label("Откройте модель или создайте деталь.");
        }
        let snapshot = self.project.clone();
        egui::ScrollArea::vertical()
            .id_salt("tree-scroll")
            .show(ui, |ui| self.tree_items(ui, &snapshot, None));
    }
    fn start_hole(&mut self) {
        self.hole_mode = true;
        self.face_mode = false;
        self.move_mode = false;
        self.measure_mode = false;
        self.properties = true;
        self.chat_open = false;
        self.narrow_tree = false;
        if self.project.face.is_none() {
            self.set_status("Щёлкните по детали в том месте, где нужно отверстие");
        }
    }

    fn position_fields(&mut self, ui: &mut egui::Ui, id: u32, pos: V3) {
        if self
            .position_input
            .as_ref()
            .is_none_or(|field| field.id != id || field.position != pos)
        {
            self.position_input = Some(PositionInput {
                id,
                position: pos,
                values: pos.map(|v| v.to_string()),
            });
        }
        let field = self.position_input.as_mut().expect("position initialized");
        ui.label("Положение, мм");
        let mut commit = false;
        egui::Grid::new("position-fields")
            .spacing([8., 6.])
            .show(ui, |ui| {
                for (axis, value) in ["X", "Y", "Z"].into_iter().zip(&mut field.values) {
                    let label = ui.label(axis);
                    let input = ui
                        .add(egui::TextEdit::singleline(value).desired_width(116.))
                        .labelled_by(label.id);
                    if input.lost_focus()
                        || input.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    {
                        commit = true;
                    }
                    if input.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        commit = false;
                    }
                    ui.end_row();
                }
            });
        if commit && field.values != pos.map(|v| v.to_string()) {
            match field
                .values
                .iter()
                .map(|text| text.trim().replace(',', ".").parse::<f32>())
                .collect::<Result<Vec<_>, _>>()
            {
                Ok(values) if values.iter().all(|x| x.is_finite() && x.abs() <= 1e8) => {
                    self.position_input = None;
                    self.run(command(
                        "set_position",
                        json!({"id":id,"x":values[0],"y":values[1],"z":values[2]}),
                    ));
                }
                _ => {
                    self.position_input = None;
                    self.set_status("Введите координаты числом в миллиметрах");
                }
            }
        }
    }

    fn size_fields(&mut self, ui: &mut egui::Ui, id: u32, size: V3) {
        let shown = size.map(|v| format!("{v:.2}"));
        if self
            .size_input
            .as_ref()
            .is_none_or(|field| field.id != id || field.position != size)
        {
            self.size_input = Some(PositionInput {
                id,
                position: size,
                values: shown.clone(),
            });
        }
        let field = self.size_input.as_mut().expect("size initialized");
        ui.add_space(4.);
        ui.label("Размер, мм");
        let mut commit = false;
        egui::Grid::new("size-fields")
            .spacing([8., 6.])
            .show(ui, |ui| {
                for (name, value) in ["X · ширина", "Y · глубина", "Z · высота"]
                    .into_iter()
                    .zip(&mut field.values)
                {
                    let label = ui.label(name);
                    let input = ui
                        .add(egui::TextEdit::singleline(value).desired_width(96.))
                        .labelled_by(label.id);
                    if input.lost_focus()
                        || input.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    {
                        commit = true;
                    }
                    if input.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        commit = false;
                    }
                    ui.end_row();
                }
            });
        let texts = field.values.clone();
        ui.checkbox(&mut self.size_lock, "Сохранять пропорции");
        if commit && texts != shown {
            let parsed = texts
                .iter()
                .map(|text| text.trim().replace(',', ".").parse::<f32>())
                .collect::<Result<Vec<_>, _>>();
            self.size_input = None;
            match parsed {
                Ok(values) if values.iter().all(|x| x.is_finite() && *x > 0. && *x <= 1e6) => {
                    let mut args = json!({"id": id, "proportional": self.size_lock});
                    for (k, key) in ["w", "d", "h"].into_iter().enumerate() {
                        if texts[k] != shown[k] {
                            args[key] = json!(values[k]);
                        }
                    }
                    self.run(command("resize_part", args));
                }
                _ => self.set_status("Введите размеры положительным числом в миллиметрах"),
            }
        }
    }

    fn hole_panel(&mut self, ui: &mut egui::Ui, palette: Theme, enabled: bool) {
        ui.label(RichText::new("Отверстие и вырез").strong().size(17.));
        let face = self.project.face;
        let editable = face.is_some_and(|f| {
            self.project
                .part(f.id)
                .is_ok_and(|p| !p.locked && p.visible)
        });
        if face.is_none() {
            ui.label("1. Наведите на деталь — кольцо покажет будущее отверстие.");
            ui.label("2. Щёлкните, чтобы отметить центр.");
        } else if !editable {
            ui.label("Выберите видимую разблокированную деталь.");
        } else {
            ui.label("✚ Центр отмечен. Выберите размер и нажмите «Просверлить».");
        }
        ui.add_enabled_ui(enabled, |ui| {
            ui.label("Стандартные диаметры под винт");
            ui.horizontal_wrapped(|ui| {
                for (label, d) in [
                    ("M3", 3.4_f32),
                    ("M4", 4.5),
                    ("M5", 5.5),
                    ("M6", 6.6),
                    ("Ø8", 8.),
                    ("Ø10", 10.),
                    ("Ø12", 12.),
                ] {
                    if ui
                        .small_button(label)
                        .on_hover_text(format!("Диаметр {d} мм"))
                        .clicked()
                    {
                        self.hole_input.diameter = d;
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("Диаметр");
                ui.add(
                    egui::DragValue::new(&mut self.hole_input.diameter)
                        .range(0.1..=100000.)
                        .speed(0.2)
                        .suffix(" мм"),
                );
            });
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.hole_input.through, true, "Сквозное");
                ui.selectable_value(&mut self.hole_input.through, false, "Глухое");
            });
            if !self.hole_input.through {
                ui.horizontal(|ui| {
                    ui.label("Глубина");
                    ui.add(
                        egui::DragValue::new(&mut self.hole_input.depth)
                            .range(0.1..=100000.)
                            .speed(0.2)
                            .suffix(" мм"),
                    );
                });
            }
            let depth = (!self.hole_input.through).then_some(self.hole_input.depth);
            let apply = ui
                .add_enabled(editable, chrome::primary("Просверлить", palette))
                .on_hover_text("Сразу сделать отверстие. Отменить можно через Ctrl+Z")
                .clicked();
            let want_preview = ui
                .add_enabled(editable, egui::Button::new("Предпросмотр"))
                .clicked();
            if let Some(face) = face.filter(|_| apply || want_preview) {
                let call = command(
                    "drill",
                    json!({"id":face.id,"diameter":self.hole_input.diameter,"depth":depth}),
                );
                if apply {
                    self.run(call);
                } else {
                    self.preview(vec![call], true);
                }
            }
            ui.separator();
            ui.label(RichText::new("Прямоугольный вырез").strong());
            ui.horizontal(|ui| {
                ui.label("Ширина");
                ui.add(
                    egui::DragValue::new(&mut self.hole_input.width)
                        .range(0.1..=100000.)
                        .speed(0.2)
                        .suffix(" мм"),
                );
            });
            ui.horizontal(|ui| {
                ui.label("Высота");
                ui.add(
                    egui::DragValue::new(&mut self.hole_input.height)
                        .range(0.1..=100000.)
                        .speed(0.2)
                        .suffix(" мм"),
                );
            });
            ui.label(
                RichText::new("Глубина берётся из настроек выше (сквозной или глухой).")
                    .color(palette.muted),
            );
            if ui
                .add_enabled(editable, egui::Button::new("Вырезать прямоугольник"))
                .clicked()
            {
                if let Some(face) = face {
                    self.run(command(
                        "cut_pocket",
                        json!({"id":face.id,"width":self.hole_input.width,
                               "height":self.hole_input.height,"depth":depth}),
                    ));
                }
            }
            ui.add_space(4.);
            if ui.button("Закрыть инструмент").clicked() {
                self.hole_mode = false;
            }
        });
        ui.separator();
    }

    fn show_properties(&mut self, ui: &mut egui::Ui, palette: Theme, enabled: bool) {
        if self.hole_mode {
            self.hole_panel(ui, palette, enabled);
        }
        let Some(id) = self.first() else {
            if !self.hole_mode {
                ui.label("Выберите деталь на сцене или в дереве.");
            }
            return;
        };
        let Ok(p) = self.project.part(id) else {
            return;
        };
        let [w, d, h] = p.mesh.size();
        let pos = p.pos;
        let bottom = pos[2] + p.mesh.bounds().0[2];
        let body = matches!(p.kind, model::Kind::Body { .. });
        let has_holes = !p.holes.is_empty();
        let locked = p.locked;
        ui.label(RichText::new(&p.name).strong().size(17.));
        ui.label(RichText::new(format!("{w:.2} × {d:.2} × {h:.2} мм")).color(palette.muted));
        ui.add_enabled_ui(enabled && !locked, |ui| self.position_fields(ui, id, pos));
        ui.add_enabled_ui(enabled && !locked, |ui| self.size_fields(ui, id, [w, d, h]));
        if let Some(face) = self.project.face.filter(|face| face.id == id) {
            let [a, b, c] = scene::add(face.point, pos);
            ui.label(
                RichText::new(format!("Точка на грани  {a:.2}, {b:.2}, {c:.2} мм"))
                    .color(palette.muted),
            );
        }
        ui.add_enabled_ui(enabled, |ui| {
            ui.add_enabled_ui(!locked, |ui| {
                if ui
                    .add_enabled(
                        bottom.abs() > 0.0001,
                        egui::Button::new("Опустить на сетку"),
                    )
                    .clicked()
                {
                    self.run(command("drop_to_bed", json!({"id":id})));
                }
                if self.project.bed_target.is_some() && ui.button("Поставить на отметку").clicked()
                {
                    self.run(command("place_at_target", json!({"id":id})));
                }
                if !self.hole_mode && ui.button("Вырезать отверстие").clicked() {
                    self.start_hole();
                }
                if body && ui.button("Толщина стенки").clicked() {
                    self.open_tool("set_wall", "Толщина стенки", true);
                }
                if has_holes && ui.button("Параметры отверстия").clicked() {
                    self.open_tool("edit_hole", "Изменить отверстие", true);
                }
            });
            ui.menu_button("Ещё", |ui| {
                if ui.button("Измерить").clicked() {
                    self.preview(vec![command("measure", json!({"id":id}))], false);
                    ui.close_menu();
                }
                if ui.button("Изолировать").clicked() {
                    self.run(command("isolate", json!({"ids":self.project.selection})));
                    ui.close_menu();
                }
                if ui
                    .button(if locked {
                        "Разблокировать"
                    } else {
                        "Блокировать"
                    })
                    .clicked()
                {
                    self.run(command("set_locked", json!({"id":id,"locked":!locked})));
                    ui.close_menu();
                }
                ui.add_enabled_ui(!locked, |ui| {
                    for (title, name) in [
                        ("Повернуть", "rotate_part"),
                        ("Масштабировать", "scale_part"),
                        ("Отразить", "mirror_part"),
                        ("Повторить по шагу", "array_part"),
                        ("Выровнять", "align"),
                        ("Разбить оболочки", "split_loose_shells"),
                        ("Разрезать плоскостью", "cut_by_plane"),
                        ("Объединить", "merge_bodies"),
                        ("Вычесть", "subtract_bodies"),
                        ("Исправить сетку", "repair_mesh"),
                    ] {
                        self.menu_tool(ui, title, name, true);
                    }
                });
            });
        });
    }
    fn chat(&mut self, ui: &mut egui::Ui, palette: Theme) {
        ui.heading("Локальный ИИ");
        ui.add_enabled_ui(self.active.is_none() && self.review.is_none(), |ui| {
            let toggle = ui.checkbox(&mut self.settings.disabled, "Отключить ассистента");
            if toggle.changed() {
                self.settings_changed();
            }
            if self.settings.disabled {
                return;
            }
            let ready = self.settings.model_path();
            if let Some(path) = &ready {
                ui.label(RichText::new("Модель готова · локально").strong())
                    .on_hover_text(path.display().to_string());
            } else {
                ui.label("Для первого запуска нужна Qwen2.5.");
                if ui
                    .add(chrome::primary("Скачать модель · 1,12 ГБ", palette))
                    .clicked()
                {
                    let target = project_file::data_dir().join("models").join(ai::MODEL_NAME);
                    self.start(Job::Download { target }, JobMode::Download);
                }
            }
            ui.collapsing("Настройки модели", |ui| {
                if ui
                    .button(if ready.is_some() {
                        "Заменить GGUF"
                    } else {
                        "Подключить свой GGUF"
                    })
                    .clicked()
                {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Локальная модель", &["gguf"])
                        .pick_file()
                    {
                        match ai::validate_model(&path) {
                            Ok(()) => {
                                self.settings.model = Some(path);
                                self.settings_changed();
                            }
                            Err(e) => {
                                self.set_status(format!("Модель недоступна: {e:#}"));
                            }
                        }
                    }
                }
                ui.hyperlink_to(
                    "Страница модели",
                    "https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF",
                );
            });
            ui.separator();
            if ui
                .selectable_label(self.face_mode, "Указать место на сцене")
                .clicked()
            {
                self.face_mode = !self.face_mode;
                self.hole_mode = false;
                self.measure_mode = false;
                self.move_mode = false;
            }
            if let Some(face) = self.project.face {
                if let Ok(part) = self.project.part(face.id) {
                    let [x, y, z] = scene::add(face.point, part.pos);
                    ui.label(
                        RichText::new(format!("{} · X {x:.1}, Y {y:.1}, Z {z:.1} мм", part.name))
                            .color(palette.muted),
                    );
                    if self.input.is_empty() && ui.link("Отверстие Ø5 мм здесь").clicked()
                    {
                        self.input = "Сделай сквозное отверстие диаметром 5 мм здесь.".into();
                    }
                }
            } else if let Some([x, y, _]) = self.project.bed_target {
                ui.label(
                    RichText::new(format!("Точка сетки · X {x:.1}, Y {y:.1} мм"))
                        .color(palette.muted),
                );
            } else if self.face_mode {
                ui.label("Щёлкните по грани детали или по сетке.");
            }
        });
        if self.settings.disabled {
            return;
        }
        let mut focus = None;
        let height = (ui.available_height() - 105.).clamp(55., 400.);
        egui::ScrollArea::vertical()
            .id_salt("chat")
            .max_height(height)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if self.chat.is_empty() {
                    ui.label(
                        "Например: «Создай коробку 80 × 50 × 25 мм со стенкой 2 мм и крышкой».",
                    );
                }
                for (user, message, id) in &self.chat {
                    egui::Frame::none()
                        .fill(if *user {
                            palette.selection
                        } else {
                            palette.field
                        })
                        .rounding(8.)
                        .inner_margin(8.)
                        .show(ui, |ui| {
                            ui.label(if *user { "Вы" } else { "Ассистент" });
                            ui.label(message);
                            if let Some(id) = id.filter(|id| self.project.part(*id).is_ok()) {
                                if ui.small_button(format!("К детали #{id}")).clicked() {
                                    focus = Some(id);
                                }
                            }
                        });
                }
            });
        if let Some(id) = focus.filter(|_| self.active.is_none() && self.review.is_none()) {
            self.select(id, false);
            self.camera.frame(&self.project, true);
        }
        ui.add_enabled_ui(
            self.active.is_none() && self.review.is_none() && self.settings.model_path().is_some(),
            |ui| {
                let field = ui.add(
                    egui::TextEdit::multiline(&mut self.input)
                        .hint_text("Что сделать с моделью?")
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                );
                if ui.add(chrome::primary("Отправить", palette)).clicked()
                    || (field.has_focus()
                        && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter)))
                {
                    self.ask();
                }
            },
        );
    }
    /// Плавающая панель над сценой: поворот, отражение и частые действия одним щелчком.
    fn quick_bar(&mut self, ui: &mut egui::Ui, rect: egui::Rect, id: u32, palette: Theme) {
        let mut call: Option<Call> = None;
        egui::Area::new(egui::Id::new("quick-bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.left_top() + egui::vec2(12., 12.))
            .show(ui.ctx(), |ui| {
                egui::Frame::none()
                    .fill(palette.main)
                    .rounding(10.)
                    .stroke(egui::Stroke::new(1.0_f32, palette.border))
                    .inner_margin(10.)
                    .show(ui, |ui| {
                        ui.collapsing(
                            RichText::new("Быстрые действия").strong(),
                            |ui| {
                                egui::Grid::new("quick-grid").spacing([6., 6.]).show(ui, |ui| {
                                ui.label("");
                                ui.label(RichText::new("Повернуть").color(palette.muted));
                                ui.label("");
                                ui.label(RichText::new("Отразить").color(palette.muted));
                                ui.end_row();
                                for (axis, name, hint) in [
                                    (0, "X", "вправо"),
                                    (1, "Y", "вглубь"),
                                    (2, "Z", "вверх"),
                                ] {
                                    ui.label(format!("{name} · {hint}"));
                                    for degrees in [-90, 90] {
                                        if ui
                                            .button(format!("{degrees:+}°"))
                                            .on_hover_text(format!(
                                                "Повернуть вокруг оси {name} на {degrees}°"
                                            ))
                                            .clicked()
                                        {
                                            call = Some(command(
                                                "rotate_part",
                                                json!({"id":id,"axis":axis,"degrees":degrees}),
                                            ));
                                        }
                                    }
                                    if ui
                                        .button(format!("Зеркало {name}"))
                                        .on_hover_text(format!(
                                            "Отразить деталь зеркально по оси {name}"
                                        ))
                                        .clicked()
                                    {
                                        call = Some(command(
                                            "mirror_part",
                                            json!({"id":id,"axis":axis}),
                                        ));
                                    }
                                    ui.end_row();
                                }
                            });
                                ui.add_space(4.);
                                ui.horizontal(|ui| {
                                    if ui
                                        .button("На стол")
                                        .on_hover_text("Опустить деталь на сетку (Z = 0)")
                                        .clicked()
                                    {
                                        call = Some(command("drop_to_bed", json!({"id":id})));
                                    }
                                    if ui.button("Копия").clicked() {
                                        call = Some(command("duplicate_part", json!({"id":id})));
                                    }
                                    if ui.button("Удалить").clicked() {
                                        call = Some(command("delete_part", json!({"id":id})));
                                    }
                                });
                            },
                        );
                    });
            });
        if let Some(call) = call {
            self.run(call);
        }
    }

    fn viewport(&mut self, ui: &mut egui::Ui, palette: Theme, enabled: bool) {
        egui::Frame::none()
            .fill(palette.main)
            .inner_margin(egui::Margin::symmetric(12., 7.))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add_enabled_ui(enabled, |ui| {
                        ui.menu_button("Добавить деталь", |ui| {
                            for (label, name) in [
                                ("Бокс", "create_box"),
                                ("Цилиндр", "create_cylinder"),
                                ("Сфера", "create_sphere"),
                                ("Корпус и крышка", "make_enclosure"),
                                ("Конус", "create_cone"),
                                ("Труба", "create_tube"),
                                ("Клин (пандус)", "create_wedge"),
                                ("Эскиз с выдавливанием", "extrude_sketch"),
                            ] {
                                self.menu_tool(ui, label, name, false);
                            }
                        });
                    });
                    ui.separator();
                    let view = if self.camera.ortho {
                        "Ортография"
                    } else {
                        "Перспектива"
                    };
                    ui.menu_button(view, |ui| {
                        for (label, y, p) in [
                            ("Спереди", 0., 0.),
                            ("Сверху", 0., -std::f32::consts::FRAC_PI_2),
                            ("Слева", std::f32::consts::FRAC_PI_2, 0.),
                            ("Справа", std::f32::consts::PI * 1.5, 0.),
                            ("Сзади", std::f32::consts::PI, 0.),
                            ("Снизу", 0., std::f32::consts::FRAC_PI_2),
                            ("Изометрия", 0.7, -0.55),
                        ] {
                            if ui.button(label).clicked() {
                                self.camera.yaw = y;
                                self.camera.pitch = p;
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        ui.checkbox(&mut self.camera.ortho, "Ортографический вид");
                    });
                    if ui
                        .button("Вписать")
                        .on_hover_text("Показать все видимые детали")
                        .clicked()
                    {
                        self.camera.frame(
                            self.review
                                .as_ref()
                                .map(|r| &r.preview.project)
                                .unwrap_or(&self.project),
                            false,
                        );
                    }
                    if ui
                        .button("Сбросить камеру")
                        .on_hover_text("Вернуть исходный ракурс и вписать модель")
                        .clicked()
                    {
                        self.camera.reset(
                            self.review
                                .as_ref()
                                .map(|r| &r.preview.project)
                                .unwrap_or(&self.project),
                        );
                    }
                });
            });
        let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
        let rect = response.rect;
        let preview = self.review.as_ref().map(|d| &d.preview.project);
        if self.fit_preview {
            self.fit_preview = false;
            self.camera.frame(preview.unwrap_or(&self.project), false);
        }
        let scene = preview.unwrap_or(&self.project);
        let movement = ui.input(|i| i.pointer.delta());
        let modifiers = ui.input(|i| i.modifiers);
        let hand = ui.input(|i| i.key_down(egui::Key::Space));
        if hand && (response.hovered() || response.dragged()) {
            ui.ctx().set_cursor_icon(if response.dragged() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
        }
        if response.dragged_by(egui::PointerButton::Secondary)
            || response.dragged_by(egui::PointerButton::Middle)
            || hand && response.dragged_by(egui::PointerButton::Primary) && self.axis_drag.is_none()
        {
            self.camera.pan(rect, movement);
        } else if response.dragged_by(egui::PointerButton::Primary) && self.axis_drag.is_none() {
            if (self.moving.is_some() || modifiers.shift || self.move_mode) && enabled {
                if self.moving.is_none() {
                    if let Some(id) = self
                        .first()
                        .filter(|id| self.project.part(*id).is_ok_and(|p| !p.locked))
                    {
                        self.moving = Some((id, [0.; 3]));
                    }
                }
                if let Some((_, delta)) = &mut self.moving {
                    *delta = scene::add(*delta, self.camera.drag(rect, movement));
                }
            } else {
                self.camera.orbit(movement);
            }
        }
        let mut final_drag = None;
        if response.drag_stopped() && self.axis_drag.is_none() {
            final_drag = self.moving.take();
        }
        let snap_step = self.snap;
        let snap = |id: u32, v: V3| {
            let mut v = if snap_step > 0. {
                v.map(|n| (n / snap_step).round() * snap_step)
            } else {
                v
            };
            if let Ok(part) = scene.part(id) {
                if v[2] != 0. {
                    v[2] = v[2].max(-part.mesh.bounds().0[2] - part.pos[2]);
                }
            }
            v
        };
        if response.hovered() {
            let sc = ui.input(|i| i.smooth_scroll_delta.y);
            self.camera.distance = (self.camera.distance * (-sc * 0.002).exp()).clamp(0.1, 1e8);
        }
        let handles =
            if enabled && !hand && !self.face_mode && !self.hole_mode && !self.measure_mode {
                self.first()
                    .and_then(|id| scene.part(id).ok())
                    .filter(|p| p.visible && !p.locked)
                    .map(|p| {
                        (
                            p.id,
                            scene::handles(
                                &self.camera,
                                rect,
                                p,
                                self.moving
                                    .filter(|m| m.0 == p.id)
                                    .map_or([0.; 3], |m| snap(m.0, m.1)),
                            ),
                        )
                    })
            } else {
                None
            };
        let mut hovered_handle = None;
        if let Some((id, handles)) = &handles {
            for handle in handles {
                let h = ui.interact(
                    egui::Rect::from_center_size(handle.end, egui::vec2(24., 24.)),
                    response.id.with((id, handle.axis, handle.side)),
                    Sense::drag(),
                );
                if h.drag_started() && self.axis_drag.is_none() {
                    self.axis_drag = Some(AxisDrag {
                        axis: handle.axis,
                        pixels_per_mm: handle.pixels_per_mm,
                    });
                    self.moving = Some((*id, [0.; 3]));
                }
                if h.hovered() {
                    hovered_handle = Some((handle.axis, handle.side));
                }
                h.on_hover_text(format!("Переместить по {}", ["X", "Y", "Z"][handle.axis]));
            }
        }
        if let Some(axis) = &self.axis_drag {
            if ui.input(|i| i.pointer.primary_down()) {
                if let Some((_, v)) = &mut self.moving {
                    v[axis.axis] +=
                        movement.dot(axis.pixels_per_mm) / axis.pixels_per_mm.length_sq();
                }
            } else {
                self.axis_drag = None;
                final_drag = self.moving.take();
            }
        }
        let hit = response
            .hover_pos()
            .and_then(|point| scene::pick(&self.camera, rect, point, scene));
        scene::draw(
            &painter,
            rect,
            scene,
            palette,
            &self.camera,
            hit,
            self.moving.map(|(id, v)| (id, snap(id, v))),
            self.renderer.as_ref(),
        );
        let cursor = response.hover_pos().and_then(|mouse| {
            hit.and_then(|f| scene.part(f.id).ok().map(|p| scene::add(f.point, p.pos)))
                .or_else(|| self.camera.bed_point(rect, mouse))
        });
        if let Some([x, y, z]) = cursor {
            painter.text(
                rect.left_bottom() + egui::vec2(12., -26.),
                Align2::LEFT_BOTTOM,
                format!("Курсор: X {x:.1}   Y {y:.1}   Z {z:.1} мм"),
                FontId::proportional(12.),
                palette.muted,
            );
        }
        if let Some((_, handles)) = handles {
            for handle in handles {
                let color = [
                    egui::Color32::from_rgb(197, 68, 69),
                    egui::Color32::from_rgb(37, 138, 90),
                    palette.accent,
                ][handle.axis];
                let width = if hovered_handle == Some((handle.axis, handle.side)) {
                    3.5_f32
                } else {
                    2.2_f32
                };
                painter.arrow(
                    handle.start,
                    handle.end - handle.start,
                    egui::Stroke::new(width, color),
                );
                painter.circle_filled(handle.end, 8.5, palette.main);
                painter.circle_stroke(handle.end, 8.5, egui::Stroke::new(1.4_f32, color));
                painter.text(
                    handle.end,
                    Align2::CENTER_CENTER,
                    ["X", "Y", "Z"][handle.axis],
                    FontId::proportional(10.),
                    palette.text,
                );
            }
        }
        if self.hole_mode && preview.is_none() {
            let depth = (!self.hole_input.through).then_some(self.hole_input.depth);
            if let Some(face) = hit {
                if let Ok(part) = self.project.part(face.id) {
                    scene::hole_guide(
                        &painter,
                        &self.camera,
                        rect,
                        part,
                        face,
                        self.hole_input.diameter,
                        depth,
                        palette.accent.gamma_multiply(0.55),
                    );
                }
            }
            if let Some(face) = self.project.face {
                if let Ok(part) = self.project.part(face.id) {
                    scene::hole_guide(
                        &painter,
                        &self.camera,
                        rect,
                        part,
                        face,
                        self.hole_input.diameter,
                        depth,
                        palette.accent,
                    );
                }
            }
        }
        let empty = scene.parts.is_empty() && preview.is_none();
        if preview.is_some() {
            painter.text(
                rect.left_top() + egui::vec2(12., 10.),
                Align2::LEFT_TOP,
                "Предпросмотр",
                FontId::proportional(15.),
                palette.accent,
            );
        }
        if enabled {
            if let Some((id, v)) = final_drag {
                let [dx, dy, dz] = snap(id, v);
                if [dx, dy, dz] != [0.; 3] {
                    self.run(command(
                        "move_part",
                        json!({"id":id,"dx":dx,"dy":dy,"dz":dz}),
                    ));
                }
            }
            if response.clicked() && !hand && hovered_handle.is_none() {
                if let Some(face) = hit {
                    if self.measure_mode {
                        let point = scene::add(face.point, self.project.part(face.id).unwrap().pos);
                        if let Some(a) = self.measure_start.take() {
                            self.run(command("measure_distance", json!({"a":a,"b":point})));
                        } else {
                            self.measure_start = Some(point);
                            self.set_status("Выберите вторую точку");
                        }
                    } else if self.face_mode || self.hole_mode {
                        self.run(command(
                            "select_face",
                            json!({"id":face.id,"triangle":face.triangle,"point":face.point}),
                        ));
                        self.set_status("Точка на грани отмечена");
                    } else {
                        self.select(face.id, modifiers.command || modifiers.shift);
                    }
                } else if self.face_mode {
                    if let Some(point) = response
                        .interact_pointer_pos()
                        .and_then(|mouse| self.camera.bed_point(rect, mouse))
                    {
                        self.run(command("set_bed_target", json!({"point":point})));
                        self.set_status("Точка на сетке отмечена");
                    }
                } else if !self.hole_mode && !modifiers.command && !modifiers.shift {
                    self.run(command("select_part", json!({"ids":[]})));
                }
            }
        }
        if enabled && self.review.is_none() && !self.hole_mode && !self.measure_mode {
            if let Some(id) = self
                .first()
                .filter(|id| self.project.part(*id).is_ok_and(|p| p.visible && !p.locked))
            {
                self.quick_bar(ui, rect, id, palette);
            }
        }
        if empty {
            let width = (rect.width() - 28.).clamp(180., 380.);
            let content = egui::Rect::from_center_size(rect.center(), egui::vec2(width, 218.));
            ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| {
                egui::Frame::none()
                    .fill(palette.main)
                    .rounding(14.)
                    .stroke(egui::Stroke::new(1.0_f32, palette.border))
                    .inner_margin(20.)
                    .show(ui, |ui| {
                        ui.set_width((width - 42.).max(1.));
                        ui.vertical_centered(|ui| {
                            if let Some(logo) = &self.logo {
                                ui.image(egui::load::SizedTexture::new(logo.id(), [44., 44.]));
                            }
                            ui.label(RichText::new("Откройте 3D-модель").size(22.).strong());
                            ui.label(
                                RichText::new("Перетащите STL, OBJ или 3MF в окно")
                                    .color(palette.muted),
                            );
                            ui.add_space(6.);
                            if ui
                                .add_enabled(enabled, chrome::primary("Выбрать файл", palette))
                                .clicked()
                            {
                                self.choose_open();
                            }
                            if ui.link("Описать деталь ассистенту").clicked()
                            {
                                self.chat_open = true;
                                self.properties = false;
                                self.narrow_tree = false;
                            }
                        });
                    });
            });
        }
    }
    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(mut tool) = self.tool.take() {
            let mut action = false;
            let mut open = true;
            egui::Window::new(&tool.title).open(&mut open).collapsible(false).anchor(Align2::CENTER_CENTER,[0.,0.]).show(ctx,|ui|{
                if tool.name=="drill" {
                    ui.label("Если точка не задана, используется выбранная грань. Глубина не задана — сквозное отверстие.");
                    if ui.button("Указать точку и ось").clicked(){tool.args["point"]=json!([0,0,0]);tool.args["inward"]=json!([0,0,1]);}
                }
                if tool.name=="extrude_sketch" {ui.label("Точки контура XY идут по порядку обхода. Высота задаётся вдоль Z.");}
                if !tool.args.is_null() {
                    if let Some(args)=tool.args.as_object_mut() {
                        for (key,value) in args {
                            ui.horizontal_wrapped(|ui|{
                                ui.label(argument_label(key));
                                edit_value(ui,value,key);
                            });
                        }
                    }
                }
                if ui.button(if tool.review {"Показать результат"} else {"Применить"}).clicked(){action=true;}
            });
            if action {
                self.preview(vec![command(&tool.name, tool.args)], tool.review);
            } else if open {
                self.tool = Some(tool);
            }
        }
        if let Some((path, mut scale)) = self.import.take() {
            let mut open = true;
            let mut go = false;
            let mf = path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("3mf"));
            egui::Window::new("Импорт модели")
                .open(&mut open)
                .collapsible(false)
                .anchor(Align2::CENTER_CENTER, [0., 0.])
                .show(ctx, |ui| {
                    ui.label(path.display().to_string());
                    if mf {
                        ui.label("Единицы и расположение берутся из файла 3MF.");
                    } else {
                        ui.label("В формате нет единиц. Укажите единицы исходного файла.");
                        ui.horizontal(|ui| {
                            for (label, value) in
                                [("мм", 1.), ("см", 10.), ("дюймы", 25.4), ("м", 1000.)]
                            {
                                ui.selectable_value(&mut scale, value, label);
                            }
                        });
                    }
                    if ui.button("Импортировать").clicked() {
                        go = true;
                    }
                });
            if go {
                self.preview(
                    vec![command("import", json!({"path":path,"scale":scale}))],
                    false,
                );
            } else if open {
                self.import = Some((path, scale));
            }
        }
        if let Some((call, notes)) = self.export.take() {
            let mut go = false;
            let mut open = true;
            egui::Window::new("Проверка перед экспортом")
                .open(&mut open)
                .collapsible(false)
                .anchor(Align2::CENTER_CENTER, [0., 0.])
                .show(ctx, |ui| {
                    ui.label(call.args["path"].as_str().unwrap_or_default());
                    egui::ScrollArea::vertical()
                        .max_height(240.)
                        .show(ui, |ui| {
                            ui.label(&notes);
                        });
                    ui.label("Сверьте габариты с рабочей областью принтера.");
                    if ui.button("Экспортировать").clicked() {
                        go = true;
                    }
                });
            if go {
                self.start(
                    Job::File {
                        project: self.project.clone(),
                        call,
                    },
                    JobMode::File,
                );
            } else if open {
                self.export = Some((call, notes));
            }
        }
        if self.review.is_some() {
            let mut open = true;
            let mut accept = false;
            let mut cancel = false;
            let mut make_changes = false;
            let mut replan = false;
            let preview = self.review.as_ref().unwrap();
            egui::Window::new("Предпросмотр")
                .open(&mut open)
                .anchor(Align2::LEFT_BOTTOM, [12., -48.])
                .default_width(320.)
                .show(ctx, |ui| {
                    if let Some(plan) = &preview.plan {
                        ui.label(&plan.message);
                        if ui.button("Изменить команды").clicked() {
                            self.plan_text = serde_json::to_string_pretty(&plan.commands).ok();
                        }
                    }
                    egui::ScrollArea::vertical()
                        .max_height(150.)
                        .show(ui, |ui| {
                            for note in &preview.preview.notes {
                                ui.label(note);
                            }
                        });
                    if let Some(plan) = &mut self.plan_text {
                        ui.add(
                            egui::TextEdit::multiline(plan)
                                .desired_rows(6)
                                .code_editor(),
                        );
                        if ui.button("Обновить предпросмотр").clicked() {
                            replan = true;
                        }
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Применить").clicked() {
                            accept = true;
                        }
                        if preview.plan.is_some() && ui.button("Уточнить").clicked() {
                            make_changes = true;
                        }
                        if ui.button("Отменить").clicked() {
                            cancel = true;
                        }
                    });
                });
            if replan {
                match serde_json::from_str::<Vec<Call>>(self.plan_text.as_deref().unwrap_or("[]")) {
                    Ok(calls) => {
                        self.review = None;
                        self.plan_text = None;
                        self.preview(calls, true);
                    }
                    Err(e) => self.set_status(format!("Проверьте список команд: {e}")),
                }
            } else if accept {
                self.accept();
            } else if make_changes || cancel || !open {
                if make_changes {
                    self.refine = preview
                        .plan
                        .as_ref()
                        .and_then(|plan| serde_json::to_string(plan).ok());
                    self.chat_open = true;
                    self.properties = false;
                    self.narrow_tree = false;
                }
                self.review = None;
                self.plan_text = None;
            }
        }
        if self.recovery && self.active.is_none() {
            egui::Window::new("Восстановление проекта")
                .collapsible(false)
                .anchor(Align2::CENTER_CENTER, [0., 0.])
                .show(ctx, |ui| {
                    ui.label("Доступна копия предыдущего сеанса.");
                    if ui.button("Восстановить").clicked() {
                        self.start(
                            Job::Open {
                                path: Self::recovery_path(),
                            },
                            JobMode::Recover,
                        );
                    }
                    if ui.button("Начать без восстановления").clicked() {
                        let target =
                            Self::recovery_path().with_file_name("previous-autosave.thod3d");
                        if std::fs::rename(Self::recovery_path(), &target).is_ok() {
                            self.recovery = false;
                            self.set_status(format!("Предыдущая копия: {}", target.display()));
                        } else {
                            self.set_status(
                                "Не удалось переместить копию; выберите «Восстановить»",
                            );
                        }
                    }
                });
        }
        if self.decision.is_some() {
            egui::Window::new("Несохранённые изменения").collapsible(false).anchor(Align2::CENTER_CENTER,[0.,0.]).show(ctx,|ui|{
                ui.label("Вернитесь к проекту, чтобы сохранить изменения, или продолжите без сохранения.");
                if ui.button("Вернуться к проекту").clicked(){self.decision=None;}
                if ui.button("Продолжить без сохранения").clicked(){
                    if let Some(decision)=self.decision.take(){self.perform(decision);}
                }
            });
        }
        if self.file_info {
            egui::Window::new("Форматы файлов").open(&mut self.file_info).show(ctx,|ui|{
                ui.label("STL — бинарные и текстовые сетки, единицы задаются при импорте.");
                ui.label("OBJ — сетки, группы объектов и имена, единицы задаются при импорте.");
                ui.label("3MF — сетки, сборки, имена, единицы, расположение и базовые цвета объектов.");
                ui.label("Экспорт: бинарный STL или 3MF. Проект .thod3d хранит дерево, редактируемые параметры и сетки.");
            });
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.tick(ctx);
        let dark = self
            .settings
            .theme
            .or_else(|| ctx.system_theme().map(|theme| theme == egui::Theme::Dark))
            .unwrap_or(true);
        let palette = Theme::new(dark);
        if self.dark != Some(dark) {
            palette.apply(ctx);
            self.dark = Some(dark);
        }
        let enabled = self.active.is_none()
            && self.review.is_none()
            && !self.recovery
            && self.decision.is_none()
            && self.import.is_none()
            && self.tool.is_none()
            && self.export.is_none();
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close && self.dirty {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.decide(Decision::Close);
        }
        if self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.tool = None;
            self.import = None;
            self.export = None;
            self.review = None;
            self.plan_text = None;
            self.decision = None;
            self.axis_drag = None;
            self.moving = None;
            self.hole_mode = false;
            self.face_mode = false;
        }
        if enabled && !ctx.wants_keyboard_input() {
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Z)) {
                if ctx.input(|i| i.modifiers.shift) {
                    self.redo();
                } else {
                    self.undo();
                }
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S)) {
                self.save(ctx.input(|i| i.modifiers.shift));
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::O)) {
                self.choose_open();
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Delete)) && self.first().is_some() {
                self.delete_selection();
            }
            if ctx.input(|i| i.key_pressed(egui::Key::F)) {
                self.camera.frame(&self.project, self.first().is_some());
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
            self.toggle_fullscreen(ctx);
        }
        egui::TopBottomPanel::top("toolbar")
            .frame(
                egui::Frame::none()
                    .fill(palette.main)
                    .inner_margin(egui::Margin::symmetric(16., 8.)),
            )
            .show(ctx, |ui| {
                self.toolbar(ui, palette, enabled);
            });
        egui::TopBottomPanel::bottom("status")
            .frame(egui::Frame::none().fill(palette.main).inner_margin(6.))
            .show(ctx, |ui| {
                if let Some((process, mode)) = &self.active {
                    let progress = process.progress();
                    let can_cancel = !matches!(mode, JobMode::File | JobMode::Save);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(progress);
                        if ui
                            .add_enabled(can_cancel, egui::Button::new("Отменить"))
                            .clicked()
                        {
                            self.active = None;
                            self.queued_files.clear();
                            self.set_status("Операция отменена");
                        }
                    });
                } else {
                    let line = self.status.lines().next().unwrap_or_default();
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(RichText::new(line).size(12.)).truncate())
                            .on_hover_text(&self.status);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Детали: {} · Выделено: {}",
                                    self.project.parts.len(),
                                    self.project.selection.len()
                                ))
                                .size(12.)
                                .color(palette.muted),
                            );
                        });
                    });
                }
            });
        let screen_width = ctx.screen_rect().width();
        let narrow = screen_width < 980.;
        egui::SidePanel::left("tool-rail")
            .exact_width(56.)
            .resizable(false)
            .frame(
                egui::Frame::none()
                    .fill(palette.panel)
                    .inner_margin(egui::Margin::symmetric(7., 8.)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.tools(ui, palette, narrow, enabled);
                    });
            });
        if if narrow { self.narrow_tree } else { self.tree } {
            egui::SidePanel::left("tree")
                .default_width(218.)
                .min_width(155.)
                .max_width((screen_width * 0.26).clamp(185., 350.))
                .resizable(true)
                .frame(egui::Frame::none().fill(palette.panel).inner_margin(12.))
                .show(ctx, |ui| {
                    ui.add_enabled_ui(enabled, |ui| self.tree_panel(ui));
                });
        }
        if self.properties || self.chat_open {
            egui::SidePanel::right("tools")
                .default_width(304.)
                .min_width(224.)
                .max_width((screen_width * 0.36).clamp(250., 470.))
                .resizable(true)
                .frame(egui::Frame::none().fill(palette.main).inner_margin(16.))
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        if ui.selectable_label(self.properties, "Свойства").clicked() {
                            self.properties = true;
                            self.chat_open = false;
                        }
                        if ui.selectable_label(self.chat_open, "Ассистент").clicked() {
                            self.chat_open = true;
                            self.properties = false;
                        }
                    });
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .id_salt("tools-scroll")
                        .show(ui, |ui| {
                            if self.properties {
                                self.show_properties(ui, palette, enabled);
                            }
                            if self.chat_open {
                                self.chat(ui, palette);
                            }
                        });
                });
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(palette.scene))
            .show(ctx, |ui| self.viewport(ui, palette, enabled));
        if enabled {
            if let Some(path) =
                ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone()))
            {
                self.open(path);
            }
        }
        self.dialogs(ctx);
    }
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let (Some(renderer), Some(gl)) = (&self.renderer, gl) {
            renderer.destroy(gl);
        }
    }
}

fn with_extension(path: PathBuf, extension: &str) -> PathBuf {
    if path.extension().is_none() {
        path.with_extension(extension)
    } else {
        path
    }
}
fn argument_label(key: &str) -> &str {
    match key {
        "id" => "Деталь №",
        "tool" => "Инструмент №",
        "ids" => "Номера деталей",
        "w" => "Ширина, мм",
        "d" => "Длина, мм",
        "h" | "height" => "Высота, мм",
        "wall" => "Стенка, мм",
        "gap" => "Зазор, мм",
        "r" => "Радиус, мм",
        "dx" => "Сдвиг X, мм",
        "dy" => "Сдвиг Y, мм",
        "dz" => "Сдвиг Z, мм",
        "name" => "Имя",
        "points" => "Точки XY",
        "diameter" => "Диаметр, мм",
        "depth" => "Глубина, мм",
        "point" => "Локальная точка XYZ",
        "axis" => "Ось",
        "inward" => "Направление XYZ",
        "count" => "Количество",
        "step" => "Шаг, мм",
        "degrees" => "Угол, °",
        "factor" => "Коэффициент",
        "anchor" => "Опора",
        "normal" => "Нормаль XYZ",
        "offset" => "Отступ, мм",
        "index" => "Номер отверстия (с 0)",
        _ => key,
    }
}
fn edit_value(ui: &mut egui::Ui, value: &mut Value, key: &str) {
    match value {
        Value::Number(n) if matches!(key, "id" | "tool" | "index" | "count" | "ids") => {
            let mut v = n.as_u64().unwrap_or_default();
            if ui.add(egui::DragValue::new(&mut v)).changed() {
                *value = json!(v);
            }
        }
        Value::Number(n) if key == "axis" => {
            let mut v = n.as_u64().unwrap_or_default();
            for (x, label) in ["X", "Y", "Z"].iter().enumerate() {
                ui.selectable_value(&mut v, x as u64, *label);
            }
            *value = json!(v);
        }
        Value::Number(n) => {
            let mut v = n.as_f64().unwrap_or_default();
            if ui
                .add(egui::DragValue::new(&mut v).speed(0.25).max_decimals(4))
                .changed()
            {
                *value = json!(v);
            }
        }
        Value::String(s) if key == "anchor" => {
            for (val, label) in [("min", "Минимум"), ("center", "Центр"), ("max", "Максимум")]
            {
                ui.selectable_value(s, val.to_owned(), label);
            }
        }
        Value::String(s) => {
            ui.text_edit_singleline(s);
        }
        Value::Array(values) if key == "points" => {
            ui.vertical(|ui| {
                let mut remove = None;
                for (i, point) in values.iter_mut().enumerate() {
                    ui.push_id(i, |ui| {
                        ui.horizontal(|ui| {
                            if let Some(point) = point.as_array_mut() {
                                for coord in point {
                                    edit_value(ui, coord, "coord");
                                }
                            }
                            if ui.small_button("×").clicked() {
                                remove = Some(i);
                            }
                        });
                    });
                }
                if let Some(i) = remove {
                    values.remove(i);
                }
                if ui.small_button("Добавить точку").clicked() {
                    values.push(json!([0, 0]));
                }
            });
        }
        Value::Array(values) => {
            for v in values {
                edit_value(ui, v, key);
            }
        }
        Value::Null if key == "depth" => {
            if ui.small_button("Задать глубину").clicked() {
                *value = json!(3.);
            } else {
                ui.label("Сквозное");
            }
        }
        Value::Null if key == "tool" => {
            if ui.small_button("Задать номер").clicked() {
                *value = json!(1);
            }
        }
        _ => {}
    }
}
