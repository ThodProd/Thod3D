#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ai;
mod chrome;
mod commands;
mod cut_tool;
mod dimensions;
mod export3mf;
mod geometry;
mod gpu;
mod import;
mod import_dialog;
mod intersection;
mod live_edit;
mod marketplace;
mod mesh_cleanup;
mod model;
mod model_catalog;
mod motion;
mod process;
mod project_file;
mod scanner;
mod scene;
#[cfg(windows)]
mod shell;
mod supports;
mod surface;
#[cfg(test)]
mod tests;
mod texture_edit;
mod theme;
mod thumbnail;
mod tool_panel;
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
    #[cfg(windows)]
    if let Some(result) = path.as_deref().and_then(shell::run) {
        if let Err(err) = result {
            eprintln!("{err:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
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
    if path.as_deref() == Some(Path::new("--thumbnail")) {
        let result = (|| -> anyhow::Result<()> {
            let input = args.next().ok_or_else(|| anyhow::anyhow!("Нет исходной модели"))?;
            let output = args.next().ok_or_else(|| anyhow::anyhow!("Нет пути к миниатюре"))?;
            let size = args.next().and_then(|arg| arg.to_str()?.parse().ok())
                .ok_or_else(|| anyhow::anyhow!("Неверный размер миниатюры"))?;
            thumbnail::run(Path::new(&input), Path::new(&output), size)
        })();
        if let Err(error) = result {
            eprintln!("{error:#}");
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
                app.open(path, &cc.egui_ctx);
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
    Catalog,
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
    show_before: bool,
}
impl Review {
    fn display<'a>(&'a self, original: &'a Project) -> &'a Project {
        if self.show_before {
            original
        } else {
            &self.preview.project
        }
    }
}
enum Refinement {
    Plan(String),
    Clarification {
        original: String,
        face: Option<commands::Face>,
    },
}
struct Tool {
    name: String,
    title: String,
    args: Value,
    review: bool,
    pinned: bool,
}

struct PositionInput {
    id: u32,
    position: V3,
    values: V3,
}

struct AxisDrag {
    axis: usize,
    pixels_per_mm: egui::Vec2,
}

struct RotationDrag {
    id: u32,
    axis: usize,
    pivot: egui::Pos2,
    angle: f32,
    direction: f32,
    degrees: f32,
}

enum SurfaceSet {
    Visible,
    Connected,
    Direction,
}

struct App {
    project: Project,
    welcome: bool,
    history: Vec<Project>,
    redo: Vec<Project>,
    path: Option<PathBuf>,
    dirty: bool,
    recovery: bool,
    decision: Option<Decision>,
    after_save: Option<Decision>,
    allow_close: bool,
    camera: Camera,
    picker: scene::Picker,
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
    refine: Option<Refinement>,
    filter: String,
    status: String,
    last_auto: Instant,
    active: Option<(Process, JobMode)>,
    autosave: Option<Process>,
    review: Option<Review>,
    queued_files: VecDeque<Call>,
    plan_text: Option<String>,
    export: Option<(Call, String)>,
    import: Option<import_dialog::Request>,
    show_open: bool,
    file_info: bool,
    tool_windows: Vec<Tool>,
    moving: Option<(u32, V3)>,
    axis_drag: Option<AxisDrag>,
    rotation_drag: Option<RotationDrag>,
    cleanup_mesh: Option<mesh_cleanup::Selection>,
    rotation_input: Option<PositionInput>,
    position_input: Option<PositionInput>,
    hole_mode: bool,
    profile_mode: bool,
    pick_profile_target: bool,
    dimensions: dimensions::Dimensions,
    market: marketplace::Market,
    motion: Option<motion::Motion>,
    textures_visible: bool,
    texture_edit: Option<texture_edit::Editor>,
    scanner: scanner::Scanner,
    cut: cut_tool::CutTool,
    live_edit: live_edit::LiveEdit,
    face_mode: bool,
    measure_mode: bool,
    measure_start: Option<commands::MeasureAnchor>,
    snap: f32,
    fit_preview: bool,
    size_input: Option<PositionInput>,
    size_lock: bool,
    show_history: bool,
    model_filter: String,
    show_models: bool,
    models_installed_only: bool,
    model_removal: Option<(PathBuf, String)>,
    surface: Option<surface::Patch>,
    extra_faces: Vec<(commands::Face, surface::Patch, Option<[f32; 3]>)>,
    add_surfaces: bool,
    individual_surfaces: bool,
    viewport_rect: Option<egui::Rect>,
    knife: Option<surface::Knife>,
    parked_knife: Option<surface::Knife>,
    context_face: Option<commands::Face>,
}

impl App {
    fn new() -> Self {
        let settings = ai::Settings::load();
        let mut dimensions = dimensions::Dimensions::default();
        dimensions.options = settings.dimensions;
        Self {
            project: Project::default(),
            welcome: true,
            history: Vec::new(),
            redo: Vec::new(),
            path: None,
            dirty: false,
            recovery: Self::recovery_path().is_file(),
            decision: None,
            after_save: None,
            allow_close: false,
            camera: Camera::default(),
            picker: scene::Picker::default(),
            renderer: None,
            settings,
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
            show_open: false,
            file_info: false,
            tool_windows: Vec::new(),
            moving: None,
            axis_drag: None,
            rotation_drag: None,
            cleanup_mesh: None,
            rotation_input: None,
            position_input: None,
            hole_mode: false,
            profile_mode: false,
            pick_profile_target: false,
            dimensions,
            market: marketplace::Market::default(),
            motion: None,
            textures_visible: true,
            texture_edit: None,
            scanner: scanner::Scanner::default(),
            cut: cut_tool::CutTool::default(),
            live_edit: live_edit::LiveEdit::default(),
            face_mode: false,
            measure_mode: false,
            measure_start: None,
            snap: 0.,
            fit_preview: false,
            size_input: None,
            size_lock: true,
            show_history: false,
            model_filter: String::new(),
            show_models: false,
            models_installed_only: false,
            model_removal: None,
            surface: None,
            extra_faces: Vec::new(),
            add_surfaces: false,
            individual_surfaces: false,
            viewport_rect: None,
            knife: None,
            parked_knife: None,
            context_face: None,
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
        self.cleanup_mesh = None;
        self.motion = None;
        self.live_edit.invalidate();
        self.extra_faces.clear();
        self.knife = None;
        self.parked_knife = None;
        self.history.push(std::mem::replace(&mut self.project, p));
        if self.history.len() > 40 {
            self.history.remove(0);
        }
        self.redo.clear();
        self.dirty = true;
    }
    fn undo(&mut self) {
        self.cleanup_mesh = None;
        self.live_edit.invalidate();
        self.extra_faces.clear();
        self.knife = None;
        self.parked_knife = None;
        if let Some(p) = self.history.pop() {
            self.motion = None;
            self.redo.push(std::mem::replace(&mut self.project, p));
            self.dirty = true;
        }
    }
    fn redo(&mut self) {
        self.cleanup_mesh = None;
        self.live_edit.invalidate();
        self.extra_faces.clear();
        self.knife = None;
        self.parked_knife = None;
        if let Some(p) = self.redo.pop() {
            self.motion = None;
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
                Effect::Selection => {
                    if matches!(
                        call.name.as_str(),
                        "select_part" | "select_face" | "set_bed_target"
                    ) {
                        self.extra_faces.clear();
                        self.cut.placement = None;
                        self.live_edit.invalidate();
                    }
                    self.project = p;
                }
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
    fn open(&mut self, path: PathBuf, ctx: &egui::Context) {
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("thod3d"))
        {
            self.decide(Decision::Open(path));
        } else {
            self.import = Some(import_dialog::Request::new(path, ctx));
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
                self.camera = Camera::default();
                self.welcome = false;
                self.set_status("Новый проект");
            }
            Decision::Close => {
                self.allow_close = true;
            }
        }
    }
    fn clear(&mut self) {
        self.cleanup_mesh = None;
        self.motion = None;
        self.texture_edit = None;
        self.live_edit.invalidate();
        self.knife = None;
        self.parked_knife = None;
        self.extra_faces.clear();
        self.surface = None;
        self.picker = scene::Picker::default();
        self.tool_windows.clear();
        self.refine = None;
        self.history.clear();
        self.redo.clear();
        self.dirty = false;
        self.autosave = None;
        self.hole_mode = false;
        self.cut.placement = None;
        self.face_mode = false;
        self.measure_mode = false;
        self.measure_start = None;
        self.moving = None;
        self.axis_drag = None;
        self.rotation_drag = None;
        if !self.recovery {
            let _ = std::fs::remove_file(Self::recovery_path());
        }
    }
    fn choose_open(&mut self, ctx: &egui::Context) {
        if let Some(path) = import_dialog::pick(false) {
            self.open(path, ctx);
        }
    }

    fn open_window(&mut self, ctx: &egui::Context, theme: Theme) {
        if !self.show_open { return; }
        let mut selected = None;
        let mut pick = None;
        egui::Window::new("Открыть и импортировать")
            .open(&mut self.show_open)
            .collapsible(false)
            .resizable(true)
            .default_size([486., 300.])
            .min_size([405., 197.])
            .default_pos(ctx.screen_rect().center() - egui::vec2(260., 169.))
            .frame(import_dialog::window_frame(theme))
            .show(ctx, |ui| {
                theme.apply_to_ui(ui);
                ui.label(RichText::new("Откройте модель или проект").size(20.).strong());
                ui.add_space(10.);
                ui.horizontal_wrapped(|ui| {
                    if ui.add(chrome::primary("Выбрать файл…", theme)).clicked() { pick = Some(false); }
                    if ui.button("Только проекты…").clicked() { pick = Some(true); }
                });
                ui.add_space(14.);
                if !self.settings.recent_projects.is_empty() {
                    ui.label(RichText::new("Недавние файлы").strong());
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        for file in &self.settings.recent_projects {
                            ui.horizontal(|ui| {
                                let format = import::extension(&file.path).to_ascii_uppercase();
                                ui.add_sized([62., 26.], egui::Label::new(RichText::new(format).color(theme.muted)).truncate());
                                if ui.add_sized([ui.available_width(), 30.],
                                    egui::Button::new(import_dialog::label(&file.path)).truncate())
                                    .on_hover_text(file.path.display().to_string()).clicked()
                                {
                                    selected = Some(file.path.clone());
                                }
                            });
                        }
                    });
                } else {
                    ui.weak("Недавно открытые файлы появятся здесь.");
                }
            });
        if let Some(project_only) = pick {
            selected = import_dialog::pick(project_only);
        }
        if let Some(path) = selected {
            self.show_open = false;
            self.open(path, ctx);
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
            self.start(
                Job::Save {
                    project: self.project.clone(),
                    path,
                },
                JobMode::Save,
            );
        }
    }

    fn save_before_decision(&mut self) {
        let decision = self.decision.take();
        self.save(false);
        if self
            .active
            .as_ref()
            .is_some_and(|(_, mode)| *mode == JobMode::Save)
        {
            self.after_save = decision;
        } else {
            self.decision = decision;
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
        let prompt = match self.refine.take() {
            Some(Refinement::Plan(plan)) => {
                format!("Уточни предыдущий план: {plan}\nНовые требования: {input}")
            }
            Some(Refinement::Clarification { original, face })
                if face == self.project.face
                    && !input.to_lowercase().starts_with("новый запрос") =>
            {
                format!("{original}\nУточнение: {input}")
            }
            _ => input,
        };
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
            if !self.project.parts.is_empty() {
                self.welcome = false;
            }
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
                                    show_before: false,
                                });
                                self.fit_preview = !self.hole_mode;
                            } else {
                                let empty = self.project.parts.is_empty();
                                self.accept_preview(preview);
                                if empty {
                                    self.camera.frame(&self.project, false);
                                }
                                if !self.project.parts.is_empty() {
                                    self.welcome = false;
                                }
                            }
                        }
                        Ok(Some(Ok(Output::Inferred(plan, preview)))) => {
                            if plan.commands.is_empty() && plan.message.contains('?') {
                                if let Some((_, original, _)) =
                                    self.chat.iter().rev().find(|(user, _, _)| *user)
                                {
                                    self.refine = Some(Refinement::Clarification {
                                        original: original.clone(),
                                        face: self.project.face,
                                    });
                                }
                            }
                            let id = preview.project.selection.first().copied();
                            let message = format!("{}\n{}", plan.message, preview.notes.join("\n"));
                            self.chat.push((false, message, id));
                            if preview.edited || !preview.files.is_empty() {
                                self.review = Some(Review {
                                    preview,
                                    plan: Some(plan),
                                    show_before: false,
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
                            self.welcome = false;
                            if let Some(path) = self.path.clone() {
                                self.remember_file(path, commands::bounds_of(&self.project.parts));
                            }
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
                        Ok(Some(Ok(Output::CatalogModel(project, path)))) => {
                            self.market.set_model(project, path);
                            self.set_status("3D-предпросмотр модели готов");
                        }
                        Ok(Some(Ok(Output::Saved(path)))) => {
                            self.remember_file(
                                path.clone(),
                                commands::bounds_of(&self.project.parts),
                            );
                            self.path = Some(path);
                            self.dirty = false;
                            self.autosave = None;
                            if !self.recovery {
                                let _ = std::fs::remove_file(Self::recovery_path());
                            }
                            self.set_status("Проект сохранён");
                            if let Some(decision) = self.after_save.take() {
                                self.perform(decision);
                            }
                        }
                        Ok(Some(Ok(Output::Imported(preview, path)))) => {
                            let bounds = commands::bounds_of(
                                &preview.project.parts[self.project.parts.len()..],
                            );
                            self.accept_preview(preview);
                            self.welcome = false;
                            self.camera.frame(&self.project, true);
                            self.remember_file(path, bounds);
                        }
                        Ok(Some(Ok(Output::Note(note)))) => self.set_status(note),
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
                        Ok(Some(Ok(Output::Autosaved | Output::LivePreview(_)))) => {}
                        Err(e) => {
                            self.queued_files.clear();
                            self.set_status(format!("Ошибка: {e:#}"));
                            if mode == JobMode::Save && self.after_save.is_some() {
                                self.decision = self.after_save.take();
                            }
                        }
                        Ok(Some(Err(e))) => {
                            self.queued_files.clear();
                            self.set_status(format!("Ошибка: {e}"));
                            if mode == JobMode::Save && self.after_save.is_some() {
                                self.decision = self.after_save.take();
                            }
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
    fn remember_file(&mut self, path: PathBuf, bounds: Option<(V3, V3)>) {
        self.settings
            .recent_projects
            .retain(|item| item.path != path);
        self.settings.recent_projects.insert(
            0,
            ai::RecentFile {
                size: bounds.map(|(lo, hi)| scene::sub(hi, lo)),
                modified: path.metadata().ok().and_then(|m| m.modified().ok()),
                path,
            },
        );
        self.settings.recent_projects.truncate(8);
        self.settings_changed();
    }

    fn format_export(
        &mut self,
        format: &str,
        separate: bool,
        selection: bool,
        units: commands::Units,
    ) {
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
                let mut ids = self.project.selection.clone();
                ids.extend(
                    self.project
                        .parts
                        .iter()
                        .filter(|part| {
                            self.project.is_visible(part)
                                && !part.support_for.is_empty()
                                && !self.project.selection.contains(&part.id)
                                && part
                                    .support_for
                                    .iter()
                                    .all(|id| self.project.selection.contains(id))
                        })
                        .map(|part| part.id),
                );
                ids
            } else {
                self.project
                    .parts
                    .iter()
                    .filter(|p| self.project.is_visible(p))
                    .map(|p| p.id)
                    .collect()
            };
            self.start(
                Job::CheckExport {
                    project: self.project.clone(),
                    call: command(
                        "export",
                        json!({"path":path,"ids":ids,"format":format,"separate":separate,"units":units}),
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
            if matches!(
                name,
                "merge_bodies" | "subtract_bodies" | "intersect_bodies"
            ) {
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
            if name == "generate_supports" {
                args["ids"] = json!(self
                    .project
                    .selection
                    .iter()
                    .filter(|&&id| {
                        self.project
                            .part(id)
                            .is_ok_and(|part| part.support_for.is_empty())
                    })
                    .collect::<Vec<_>>());
            }
            self.show_tool(Tool {
                name: name.into(),
                title: title.into(),
                args,
                review: confirm,
                pinned: false,
            });
        }
    }
    fn show_tool(&mut self, tool: Tool) {
        if !self
            .tool_windows
            .iter()
            .any(|open| open.name == tool.name && open.title == tool.title)
        {
            self.tool_windows.push(tool);
        }
    }

    fn open_edge_tool(&mut self, rounded: bool) {
        let Some(face) = self.project.face else {
            return;
        };
        let mut triangles = vec![face.triangle];
        triangles.extend(
            self.extra_faces
                .iter()
                .filter(|(extra, _, _)| extra.id == face.id)
                .map(|(extra, _, _)| extra.triangle),
        );
        let size = self.project.part(face.id).map_or(1., |part| {
            (part.mesh.size().into_iter().reduce(f32::min).unwrap_or(10.) * 0.1).min(1.)
        });
        self.show_tool(Tool {
            name: "finish_edges".into(),
            title: if rounded {
                "Скругление рёбер"
            } else {
                "Фаска"
            }
            .into(),
            args: json!({"id":face.id, "triangles":triangles, "size":size, "rounded":rounded}),
            review: true,
            pinned: false,
        });
    }

    fn menu_tool(
        &mut self,
        ui: &mut egui::Ui,
        palette: Theme,
        title: &str,
        name: &str,
        confirm: bool,
    ) {
        let (icon, help) = tool_panel::info(name);
        if chrome::tool_button(ui, icon, title, false, palette)
            .on_hover_text(help)
            .clicked()
        {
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
                    self.show_open = true;
                }
                if ui
                    .button("Новый")
                    .on_hover_text("Создать пустой проект")
                    .clicked()
                {
                    self.decide(Decision::New);
                }
                let animated = self.first().filter(|&id| self.animation_source(id).is_some())
                    .or_else(|| self.project.parts.iter().find(|part| self.project.is_visible(part)
                        && self.animation_source(part.id).is_some()).map(|part| part.id));
                if animated.is_some() || self.motion.is_some() {
                    if chrome::icon_button(ui, Icon::Animation, "Просмотреть анимацию", self.motion.is_some(), palette).clicked() {
                        if self.motion.is_some() {
                            self.motion = None;
                        } else if let Some(id) = animated {
                            self.open_animation(id, ui.ctx());
                        }
                    }
                }
                if !self.welcome {
                    chrome::icon_menu(ui, Icon::Texture, "Текстуры", palette, |ui| {
                        self.texture_toggle(ui);
                        let selected = self.first().and_then(|id| self.project.part(id).ok()
                            .and_then(|part| part.render_texture().map(|texture| (id, texture.clone()))));
                        if ui.add_enabled(selected.is_some(), egui::Button::new("Просмотр и правка текстуры…")).clicked() {
                            if let Some((id, texture)) = selected {
                                self.texture_edit = Some(texture_edit::Editor::new(id, texture));
                                ui.close_menu();
                            }
                        }
                    });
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
                            for (format, label) in [("stl", "STL"), ("obj", "OBJ"), ("3mf", "3MF")]
                            {
                                ui.menu_button(label, |ui| {
                                    for separate in [false, true] {
                                        ui.menu_button(
                                            if separate {
                                                "По деталям"
                                            } else {
                                                "Один файл"
                                            },
                                            |ui| {
                                                for units in [
                                                    commands::Units::Mm,
                                                    commands::Units::Cm,
                                                    commands::Units::Inch,
                                                ] {
                                                    if ui.button(units.label()).clicked() {
                                                        self.format_export(
                                                            format, separate, selection, units,
                                                        );
                                                        ui.close_menu();
                                                    }
                                                }
                                            },
                                        );
                                    }
                                });
                            }
                        });
                    });
                });
                ui.add_enabled_ui(enabled && !self.welcome, |ui| {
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
                });
                ui.menu_button("Вид", |ui| {
                    if ui.button("История операций").clicked() {
                        self.show_history = true;
                        ui.close_menu();
                    }
                    if ui
                        .add_enabled(
                            enabled && !self.project.measurements.is_empty(),
                            egui::Button::new("Снять измерения"),
                        )
                        .clicked()
                    {
                        self.run(command("clear_measurements", json!({})));
                        ui.close_menu();
                    }
                    ui.checkbox(&mut self.camera.ortho, "Ортографический вид");
                    if ui
                        .checkbox(
                            &mut self.settings.invert_orbit_y,
                            "Инверсия вертикального вращения",
                        )
                        .changed()
                    {
                        self.settings_changed();
                    }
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
                ui.add_enabled_ui(enabled, |ui| {
                    ui.menu_button(self.project.units.label(), |ui| {
                        for units in [
                            commands::Units::Mm,
                            commands::Units::Cm,
                            commands::Units::Inch,
                        ] {
                            if ui
                                .selectable_label(self.project.units == units, units.label())
                                .clicked()
                            {
                                if self.project.units != units {
                                    self.run(command("set_units", json!({"units":units})));
                                }
                                ui.close_menu();
                            }
                        }
                    });
                });
            });
        });
    }

    fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        self.fullscreen = !self.fullscreen;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
    }

    fn tools(&mut self, ui: &mut egui::Ui, palette: Theme, narrow: bool, enabled: bool) {
        let button = |ui: &mut egui::Ui, icon, title, active| {
            chrome::tool_button(ui, icon, title, active, palette)
        };
        ui.vertical(|ui| {
            let show_tree = if narrow { self.narrow_tree } else { self.tree };
            if button(ui, Icon::Tree, "Дерево деталей", show_tree).clicked() {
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
                if button(
                    ui,
                    Icon::Profile,
                    "Профиль",
                    self.hole_mode && self.profile_mode,
                )
                .on_hover_text("Нарисуйте контур на грани и выдавите его наружу или внутрь.")
                .clicked()
                {
                    self.start_profile();
                }
                if ui
                    .add_enabled_ui(
                        self.project
                            .parts
                            .iter()
                            .any(|p| self.project.is_visible(p) && !p.locked),
                        |ui| {
                            button(ui, Icon::Plane, "Срез плоскостью", self.knife.is_some())
                                .on_hover_text(
                                "Разделяет деталь движущейся плоскостью или удаляет одну сторону.",
                            )
                        },
                    )
                    .inner
                    .clicked()
                {
                    self.start_knife();
                }
                chrome::tool_menu(ui, Icon::Create, "Создать", palette, |ui| {
                    for (label, name) in [
                        ("Бокс", "create_box"),
                        ("Цилиндр", "create_cylinder"),
                        ("Сфера", "create_sphere"),
                        ("Тор", "create_torus"),
                        ("Призма", "create_prism"),
                        ("Корпус и крышка", "make_enclosure"),
                        ("Конус", "create_cone"),
                        ("Труба", "create_tube"),
                        ("Клин (пандус)", "create_wedge"),
                        ("Эскиз с выдавливанием", "extrude_sketch"),
                    ] {
                        self.menu_tool(ui, palette, label, name, true);
                    }
                });
                if button(ui, Icon::Catalog, "Маркет моделей", self.market.open)
                    .on_hover_text("Поиск и скачивание моделей из онлайн-каталогов.")
                    .clicked()
                {
                    self.market.open = !self.market.open;
                }
                if button(ui, Icon::Face, "Модель с iPhone", self.scanner.open)
                    .on_hover_text(
                        "Принять готовую 3D-модель из ThodScanner по QR-коду.",
                    )
                    .clicked()
                {
                    self.scanner.toggle();
                }
                if ui
                    .add_enabled_ui(
                        self.project.parts.iter().any(|part| {
                            self.project.is_visible(part) && part.support_for.is_empty()
                        }),
                        |ui| {
                            button(ui, Icon::Supports, "Опоры печати", false).on_hover_text(
                                "Построить опоры под нависающими поверхностями модели.",
                            )
                        },
                    )
                    .inner
                    .clicked()
                {
                    self.open_tool("generate_supports", "Опоры для печати", true);
                }
                ui.add_enabled_ui(
                    self.project
                        .parts
                        .iter()
                        .any(|p| self.project.is_visible(p)),
                    |ui| {
                        chrome::tool_menu(ui, Icon::Edit, "Правка", palette, |ui| {
                            let edge_ready = self
                                .project
                                .face
                                .and_then(|face| self.project.part(face.id).ok())
                                .is_some_and(|part| {
                                    matches!(part.kind, model::Kind::Box { .. })
                                        && part.holes.is_empty()
                                        && self.project.is_visible(part)
                                        && !part.locked
                                });
                            ui.add_enabled_ui(edge_ready, |ui| {
                                for (icon, title, rounded) in [
                                    (Icon::Chamfer, "Фаска", false),
                                    (Icon::Fillet, "Скругление рёбер", true),
                                ] {
                                    if button(ui, icon, title, false).clicked() {
                                        self.open_edge_tool(rounded);
                                        ui.close_menu();
                                    }
                                }
                            })
                            .response
                            .on_disabled_hover_text(
                                "Выберите поверхности параллелепипеда без вырезов",
                            );
                            for (label, name) in [
                                ("Повернуть", "rotate_part"),
                                ("Масштабировать", "scale_part"),
                                ("Отразить", "mirror_part"),
                                ("Повторить по шагу", "array_part"),
                                ("Разбить оболочки", "split_loose_shells"),
                                ("Объединить", "merge_bodies"),
                                ("Вычесть", "subtract_bodies"),
                                ("Оставить общий объём", "intersect_bodies"),
                            ] {
                                self.menu_tool(ui, palette, label, name, true);
                            }
                            self.menu_tool(ui, palette, "Анализ геометрии", "measure", false);
                            self.menu_tool(ui, palette, "Исправить сетку", "repair_mesh", true);
                        });
                    },
                );
            });
            ui.add_enabled_ui(enabled, |ui| {
                if button(
                    ui,
                    Icon::Pointer,
                    "Выбрать деталь",
                    !self.face_mode && !self.measure_mode && !self.move_mode && !self.hole_mode,
                )
                .clicked()
                {
                    self.face_mode = false;
                    self.measure_mode = false;
                    self.move_mode = false;
                    self.hole_mode = false;
                }
                if button(ui, Icon::Move, "Перемещение", self.move_mode).clicked() {
                    self.move_mode = !self.move_mode;
                    self.face_mode = false;
                    self.measure_mode = false;
                    self.hole_mode = false;
                }
                let transform_id = self.first().filter(|&id| {
                    self.project.part(id).is_ok_and(|part| !part.locked && self.project.is_visible(part))
                });
                ui.add_enabled_ui(transform_id.is_some(), |ui| {
                    if button(ui, Icon::Align, "Уложить и центрировать", false)
                        .on_hover_text("Уложить опорной плоскостью на стол и центрировать по X и Y")
                        .clicked()
                    {
                        if let Some(id) = transform_id {
                            self.run(command("lay_flat_center", json!({"id":id})));
                        }
                    }
                });
                if button(ui, Icon::Face, "Выбор грани", self.face_mode).clicked() {
                    self.face_mode = !self.face_mode;
                    self.measure_mode = false;
                    self.move_mode = false;
                    self.hole_mode = false;
                }
                if button(ui, Icon::Hole, "Вырез", self.hole_mode).clicked() {
                    self.start_hole();
                }
                if button(ui, Icon::Measure, "Линейка", self.settings.ruler_panel).clicked()
                {
                    self.settings.ruler_panel = !self.settings.ruler_panel;
                    self.settings_changed();
                }
                if button(ui, Icon::Snap, "Привязки", self.settings.snap_panel).clicked() {
                    self.settings.snap_panel = !self.settings.snap_panel;
                    self.settings_changed();
                }
            });
            ui.separator();
            ui.add_enabled_ui(enabled && !self.history.is_empty(), |ui| {
                if button(ui, Icon::Undo, "Отменить", false).clicked() {
                    self.undo();
                }
            });
            ui.add_enabled_ui(enabled && !self.redo.is_empty(), |ui| {
                if button(ui, Icon::Redo, "Повторить", false).clicked() {
                    self.redo();
                }
            });
            ui.separator();
            if button(ui, Icon::Properties, "Свойства детали", self.properties).clicked()
            {
                self.properties = !self.properties;
                self.chat_open = false;
                if self.properties && narrow {
                    self.narrow_tree = false;
                }
            }
            if button(ui, Icon::Sparkles, "AI-ассистент", self.chat_open).clicked() {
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
            let id = ui.make_persistent_id(("scene-group", g.id));
            let (_, label, _) = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                id,
                true,
            )
            .show_header(ui, |ui| {
                let visible = snapshot.group_visible(Some(g.id));
                if ui
                    .add_enabled_ui(snapshot.group_visible(g.parent), |ui| {
                        chrome::visibility_button(ui, visible)
                    })
                    .inner
                    .clicked()
                {
                    self.run(command(
                        "set_group_visible",
                        json!({"id":g.id,"visible":g.hidden}),
                    ));
                }
                let title = RichText::new(&g.name);
                ui.label(if visible { title } else { title.weak() })
            })
            .body(|ui| self.tree_items(ui, snapshot, Some(g.id)));
            let label = label.inner;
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
                if ui
                    .add_enabled_ui(snapshot.group_visible(p.group), |ui| {
                        chrome::visibility_button(ui, snapshot.is_visible(p))
                    })
                    .inner
                    .clicked()
                {
                    self.run(command(
                        "set_visible",
                        json!({"id":p.id,"visible":!p.visible}),
                    ));
                }
                let selected = snapshot.selection.contains(&p.id);
                let mut title = RichText::new(&p.name);
                if !snapshot.is_visible(p) {
                    title = title.weak();
                }
                let hit = ui
                    .selectable_label(selected, title)
                    .on_hover_text(format!("{} · деталь №{}", p.name, p.id));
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
            if snapshot.selection.contains(&p.id) && !p.holes.is_empty() {
                ui.indent(("layers", p.id), |ui| {
                    ui.collapsing(
                        format!("Слои профилей · {}", p.holes.len()),
                        |ui| {
                            for (index, cut) in p.holes.iter().enumerate() {
                                let mut enabled = cut.enabled;
                                ui.add_enabled_ui(!p.locked, |ui| {
                                    if ui
                                        .checkbox(
                                            &mut enabled,
                                            format!("{} {}", cut.title(), index + 1),
                                        )
                                        .changed()
                                    {
                                        self.preview(
                                            vec![command(
                                                "set_cut_layer",
                                                json!({"id":p.id,"index":index,"enabled":enabled}),
                                            )],
                                            false,
                                        );
                                    }
                                });
                            }
                        },
                    );
                });
            }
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
            if ui
                .add_enabled(
                    !self.project.selection.is_empty(),
                    egui::Button::new("Изолировать"),
                )
                .clicked()
            {
                self.run(command("isolate", json!({"ids":self.project.selection})));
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
        self.activate_cut();
        self.profile_mode = false;
        self.pick_profile_target = false;
        self.cut.pull = None;
        self.cut.sketch = cut_tool::Sketch::Edit;
    }

    fn activate_cut(&mut self) {
        self.live_edit.invalidate();
        if let Some(knife) = self.knife.take() {
            self.parked_knife = Some(knife);
        }
        if !self.settings.cut_panel {
            self.settings.cut_panel = true;
            self.settings_changed();
        }
        self.hole_mode = true;
        self.face_mode = false;
        self.move_mode = false;
        self.measure_mode = false;
        if self.cut.placement.is_none() {
            self.cut.placement = self.project.face.and_then(|face| {
                cut_tool::Placement::new(
                    self.project.part(face.id).ok()?,
                    face.triangle,
                    face.point,
                )
            });
        }
        if self.project.face.is_none() {
            self.set_status("Щёлкните по детали в том месте, где нужно отверстие");
        }
    }

    fn select_surface(&mut self, face: commands::Face, extend: bool) {
        if extend
            && self
                .project
                .face
                .is_some_and(|primary| primary.id == face.id)
        {
            let Ok(part) = self.project.part(face.id) else {
                return;
            };
            if let Some(index) = self
                .extra_faces
                .iter()
                .position(|(_, patch, _)| patch.triangles.binary_search(&face.triangle).is_ok())
            {
                self.extra_faces.remove(index);
            } else if let Some(patch) = surface::patch(part, face.triangle) {
                let primary = self.project.face.unwrap();
                if patch.triangles.binary_search(&primary.triangle).is_ok() {
                    if let Some((next, _, _)) = self.extra_faces.first() {
                        let next = *next;
                        let remaining = self.extra_faces.split_off(1);
                        self.select_surface(next, false);
                        self.extra_faces = remaining;
                    } else {
                        self.project.face = None;
                        self.cut.placement = None;
                    }
                } else if self.extra_faces.len() < 127 {
                    self.extra_faces.push((face, patch, None));
                }
            }
            self.live_edit.invalidate();
        } else {
            self.run(command(
                "select_face",
                json!({"id":face.id,"triangle":face.triangle,"point":face.point}),
            ));
            self.cut.placement = self
                .project
                .part(face.id)
                .ok()
                .filter(|part| !part.locked)
                .and_then(|part| cut_tool::Placement::new(part, face.triangle, face.point));
        }
        self.set_status(format!(
            "Выбрано поверхностей: {}",
            usize::from(self.project.face.is_some()) + self.extra_faces.len()
        ));
    }

    fn select_surface_set(&mut self, mode: SurfaceSet) {
        let result = (|| -> anyhow::Result<_> {
            let face = self
                .project
                .face
                .ok_or_else(|| anyhow::anyhow!("Выберите исходную грань"))?;
            let part = self.project.part(face.id)?;
            let topology = surface::Topology::new(part);
            let normal = model::normal(
                part.mesh
                    .tris
                    .get(face.triangle)
                    .ok_or_else(|| anyhow::anyhow!("Поверхность изменилась"))?,
            );
            let connected =
                matches!(mode, SurfaceSet::Connected).then(|| topology.connected(face.triangle));
            let rect = self.viewport_rect.unwrap_or(egui::Rect::NOTHING);
            let occluders: Vec<_> = if matches!(mode, SurfaceSet::Visible) {
                self.project
                    .parts
                    .iter()
                    .filter(|part| self.project.is_visible(part))
                    .map(|part| (part.pos, intersection::RayIndex::new(part.mesh.clone())))
                    .collect()
            } else {
                Vec::new()
            };
            let mut seen = std::collections::HashSet::new();
            if let Some(patch) = topology.patch(face.triangle) {
                seen.extend(patch.triangles);
            }
            let mut selected = Vec::new();
            for (triangle, tri) in part.mesh.tris.iter().enumerate() {
                if seen.contains(&triangle)
                    || connected
                        .as_ref()
                        .is_some_and(|ids| !ids.contains(&triangle))
                {
                    continue;
                }
                let outward = model::normal(tri);
                if matches!(mode, SurfaceSet::Direction) && geometry::dot(outward, normal) < 0.996 {
                    continue;
                }
                let Some(patch) = topology.patch(triangle) else {
                    continue;
                };
                seen.extend(patch.triangles.iter().copied());
                let point = patch.anchor(outward.map(|x| -x));
                if matches!(mode, SurfaceSet::Visible) {
                    let world = scene::add(part.pos, point);
                    let (pixel, depth) = self.camera.project(rect, world);
                    if depth <= 0.01 || !rect.contains(pixel) {
                        continue;
                    }
                    let (eye, ray) = self.camera.ray(rect, pixel);
                    let limit = geometry::dot(scene::sub(world, eye), ray) - 0.001;
                    let mut nearest = limit;
                    if geometry::dot(outward, ray) >= 0.
                        || occluders.iter().any(|(pos, index)| {
                            index.hit(scene::sub(eye, *pos), ray, &mut nearest);
                            nearest < limit
                        })
                    {
                        continue;
                    }
                }
                anyhow::ensure!(selected.len() < 127, "В одной операции доступно до 128 поверхностей. Сузьте выделение по направлению.");
                selected.push((
                    commands::Face {
                        id: face.id,
                        triangle,
                        point,
                    },
                    patch,
                    None,
                ));
            }
            Ok(selected)
        })();
        match result {
            Ok(selected) => {
                self.extra_faces = selected;
                self.live_edit.invalidate();
                self.set_status(format!(
                    "Выбрано поверхностей: {}",
                    self.extra_faces.len() + 1
                ));
            }
            Err(err) => self.set_status(err.to_string()),
        }
    }

    fn start_profile(&mut self) {
        self.start_hole();
        self.profile_mode = true;
        self.cut.pull = Some(geometry::Pull {
            distance: 3.,
            symmetric: false,
            taper: 0.,
        });
        self.cut.start_sketch();
    }

    fn position_fields(&mut self, ui: &mut egui::Ui, id: u32, pos: V3) {
        let units = self.project.units;
        if let Some([x, y, z]) = vector_fields(
            ui,
            "Положение",
            ["X", "Y", "Z"],
            &mut self.position_input,
            id,
            pos,
            (units.mm(), units.label()),
            -1e8..=1e8,
        ) {
            self.run(command("set_position", json!({"id":id,"x":x,"y":y,"z":z})));
        }
    }

    fn rotation_fields(&mut self, ui: &mut egui::Ui, id: u32) {
        let Ok(part) = self.project.part(id) else { return };
        let angles = commands::part_angles(part);
        if let Some([x, y, z]) = vector_fields(
            ui, "Поворот", ["X", "Y", "Z"], &mut self.rotation_input, id,
            angles, (1., "°"), -360. ..=360.,
        ) {
            self.run(command("set_part_rotation", json!({"id":id,"x":x,"y":y,"z":z})));
        }
    }

    fn size_fields(&mut self, ui: &mut egui::Ui, id: u32, size: V3) {
        let units = self.project.units;
        let values = vector_fields(
            ui,
            "Габариты",
            ["X", "Y", "Z"],
            &mut self.size_input,
            id,
            size,
            (units.mm(), units.label()),
            0.0001..=1e6,
        );
        ui.checkbox(&mut self.size_lock, "Сохранять пропорции");
        if let Some(values) = values {
            let mut args = json!({"id": id, "proportional": self.size_lock});
            for (i, key) in ["w", "d", "h"].into_iter().enumerate() {
                if values[i] != size[i] {
                    args[key] = json!(values[i]);
                }
            }
            self.preview(vec![command("resize_part", args)], false);
        }
    }

    fn hole_panel(&mut self, ui: &mut egui::Ui, palette: Theme, enabled: bool) {
        use cut_tool::{Depth, Shape, Sketch};
        ui.heading(if self.profile_mode {
            "Профиль"
        } else {
            "Вырез"
        });
        if self.cut.placement.is_none() {
            ui.label("Выберите грань детали.");
        }
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal_wrapped(|ui| {
                for shape in [
                    Shape::Circle,
                    Shape::Ellipse,
                    Shape::Square,
                    Shape::Rectangle,
                    Shape::Rounded,
                    Shape::Polygon,
                ] {
                    if cut_tool::shape_tile(
                        ui,
                        shape,
                        self.cut.shape == shape,
                        palette,
                        format_cut_shape(shape),
                    )
                    .clicked()
                    {
                        self.cut.select_shape(shape);
                    }
                }
            });
            let units = self.project.units;
            ui.horizontal_wrapped(|ui| {
                if self.profile_mode && ui.button("Рисовать").clicked() {
                    self.cut.start_sketch();
                }
                if self.cut.placement.is_some() {
                    if self.cut.sketch == Sketch::Draw {
                        if ui
                            .add_enabled(self.cut.contour.len() >= 3, egui::Button::new("Замкнуть"))
                            .clicked()
                        {
                            self.cut.sketch = Sketch::Edit;
                        }
                    } else if ui
                        .selectable_label(self.cut.sketch == Sketch::Insert, "+ Точка на контуре")
                        .clicked()
                    {
                        self.cut.sketch = if self.cut.sketch == Sketch::Insert {
                            Sketch::Edit
                        } else {
                            Sketch::Insert
                        };
                    }
                    if self.cut.selected_vertex.is_some()
                        && ui
                            .small_button("×")
                            .on_hover_text("Удалить выбранную точку")
                            .clicked()
                    {
                        self.cut.remove_vertex();
                    }
                }
            });
            if self.cut.placement.is_some() {
                if self.cut.sketch == Sketch::Draw {
                    ui.label("Щёлкайте по плоскости. Замкните контур на первой точке.");
                }
                if self.cut.sketch == Sketch::Insert {
                    ui.label("Щёлкните рядом с ребром контура.");
                }
            }
            if self.cut.shape == Shape::Polygon {
                if self.cut.sketch != Sketch::Draw {
                    let [mut width, mut height] = self.cut.sizes();
                    if length_field(ui, "Ширина", &mut width, units, 0.01..=1e6) {
                        self.cut.set_size(0, width);
                    }
                    if length_field(ui, "Высота", &mut height, units, 0.01..=1e6) {
                        self.cut.set_size(1, height);
                    }
                    ui.checkbox(&mut self.cut.proportional, "Сохранять пропорции");
                }
                ui.checkbox(&mut self.cut.smooth, "Сгладить контур");
                ui.collapsing("Вершины профиля", |ui| {
                    let mut remove = None;
                    let can_remove = self.cut.contour.len() > 3;
                    for (index, vertex) in self.cut.contour.iter_mut().enumerate() {
                        ui.push_id(index, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                for (coord, label) in vertex.iter_mut().zip(["U", "V"]) {
                                    ui.push_id(label, |ui| {
                                        length_field(ui, label, coord, units, -1e6..=1e6)
                                    });
                                }
                                if ui
                                    .add_enabled(can_remove, egui::Button::new("×"))
                                    .on_hover_text("Убрать вершину")
                                    .clicked()
                                {
                                    remove = Some(index);
                                }
                            })
                        });
                    }
                    if let Some(index) = remove {
                        self.cut.contour.remove(index);
                    }
                });
            } else {
                let [mut w, mut h] = self.cut.sizes();
                let title = match self.cut.shape {
                    Shape::Circle => "Диаметр",
                    Shape::Square if self.cut.proportional => "Сторона",
                    _ => "Ширина",
                };
                if length_field(ui, title, &mut w, units, 0.01..=1e6) {
                    self.cut.set_size(0, w);
                }
                if self.cut.shape != Shape::Circle {
                    if length_field(ui, "Высота", &mut h, units, 0.01..=1e6) {
                        self.cut.set_size(1, h);
                    }
                    if ui
                        .checkbox(&mut self.cut.proportional, "Сохранять пропорции")
                        .changed()
                        && self.cut.shape == Shape::Square
                    {
                        self.cut.height = self.cut.width;
                    }
                }
                if self.cut.shape == Shape::Rounded {
                    let max = self.cut.width.min(self.cut.height) * 0.5;
                    length_field(ui, "Радиус углов", &mut self.cut.radius, units, 0. ..=max);
                }
            }
            cut_tool::profile_diagram(ui, &self.cut, palette, units);
            if self.profile_mode {
                let pull_mode = self.cut.pull.is_some();
                ui.horizontal_wrapped(|ui| {
                    if ui.selectable_label(pull_mode, "По стрелке").clicked() && !pull_mode
                    {
                        self.cut.pull = Some(geometry::Pull {
                            distance: 3.,
                            symmetric: false,
                            taper: 0.,
                        });
                    }
                    for (depth, label) in
                        [(Depth::Through, "Сквозной"), (Depth::Next, "До следующей")]
                    {
                        if ui
                            .selectable_label(!pull_mode && self.cut.depth == depth, label)
                            .clicked()
                        {
                            self.cut.pull = None;
                            self.cut.depth = depth;
                        }
                    }
                });
                if let Some(pull) = &mut self.cut.pull {
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .selectable_label(pull.distance >= 0., "Выдавить")
                            .clicked()
                        {
                            pull.distance = pull.distance.abs().max(0.01);
                        }
                        if ui.selectable_label(pull.distance < 0., "Вдавить").clicked() {
                            pull.distance = -pull.distance.abs().max(0.01);
                        }
                    });
                    length_field(ui, "Ход", &mut pull.distance, units, -1e6..=1e6);
                    ui.checkbox(&mut pull.symmetric, "Симметрично от плоскости");
                    ui.add(
                        egui::DragValue::new(&mut pull.taper)
                            .range(-45. ..=45.)
                            .prefix("Уклон ")
                            .suffix("°"),
                    );
                    if self.cut.placement.is_some()
                        && ui
                            .toggle_value(&mut self.pick_profile_target, "До выбранной грани")
                            .changed()
                        && self.pick_profile_target
                    {
                        self.set_status("Щёлкните по параллельной грани на высоте выступа");
                    }
                }
                if self.cut.placement.is_some() && ui.button("Другая поверхность").clicked()
                {
                    self.cut.placement = None;
                    self.pick_profile_target = false;
                    self.live_edit.invalidate();
                }
            } else {
                egui::ComboBox::from_id_salt("cut-depth")
                    .selected_text(format_cut_depth(self.cut.depth))
                    .show_ui(ui, |ui| {
                        for depth in [
                            Depth::Through,
                            Depth::Blind,
                            Depth::RemainingMm,
                            Depth::RemainingPercent,
                            Depth::Next,
                            Depth::Opposite,
                            Depth::Center,
                        ] {
                            ui.selectable_value(
                                &mut self.cut.depth,
                                depth,
                                format_cut_depth(depth),
                            );
                        }
                    });
                if matches!(self.cut.depth, Depth::Blind | Depth::Center) {
                    let (label, minimum) = if self.cut.depth == Depth::Blind {
                        ("Глубина", 0.01)
                    } else {
                        ("Смещение от центра вдоль оси", -1e6)
                    };
                    length_field(ui, label, &mut self.cut.distance, units, minimum..=1e6);
                }
                if self.cut.depth == Depth::RemainingMm {
                    length_field(
                        ui,
                        "Остаток материала",
                        &mut self.cut.remaining_mm,
                        units,
                        0.001..=1e6,
                    );
                }
                if self.cut.depth == Depth::RemainingPercent {
                    ui.add(
                        egui::DragValue::new(&mut self.cut.remaining_percent)
                            .range(0.01..=99.99)
                            .speed(0.1)
                            .prefix("Остаток ")
                            .suffix(" %"),
                    );
                }
                let through = self.cut.depth == Depth::Through;
                let resolved = self
                    .project
                    .face
                    .and_then(|face| self.project.part(face.id).ok())
                    .zip(self.cut.placement)
                    .and_then(|(part, place)| {
                        let (place, _) = self.cut.oriented(place).ok()?;
                        let (_, span) =
                            geometry::cut_range(&part.mesh, place.point, place.inward, None)
                                .ok()?;
                        let depth = self.cut.cut_depth(part, place).ok().flatten()?;
                        Some((depth, span))
                    });
                let (readout, fraction) = if through {
                    ("Сквозь деталь".into(), 1.)
                } else if let Some((depth, span)) = resolved {
                    (
                        format!("{:.3} {} внутрь", depth / units.mm(), units.label()),
                        depth / span.max(0.01),
                    )
                } else {
                    ("Глубина внутрь детали".into(), 0.5)
                };
                cut_tool::section_diagram(ui, palette, &readout, fraction, 0., through, false);
            }
            let face = self.project.face;
            let part = face
                .and_then(|face| self.project.part(face.id).ok())
                .filter(|p| self.project.is_visible(p) && !p.locked);
            let mut placement = self.cut.placement;
            egui::CollapsingHeader::new("Положение и поворот")
                .default_open(true)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (mode, label) in [
                            (cut_tool::Gizmo::Both, "Все стрелки"),
                            (cut_tool::Gizmo::Move, "Сдвиг"),
                            (cut_tool::Gizmo::Rotate, "Поворот"),
                        ] {
                            ui.selectable_value(&mut self.cut.gizmo, mode, label);
                        }
                    });
                    egui::Grid::new("cut-pose").num_columns(3).show(ui, |ui| {
                        ui.label("Ось");
                        ui.label(format!("Центр, {}", units.label()));
                        ui.label("Поворот");
                        ui.end_row();
                        for (axis, label) in ["X", "Y", "Z"].into_iter().enumerate() {
                            ui.label(label);
                            if let Some((part, place)) = part.zip(placement.as_mut()) {
                                let mut world = (place.point[axis] + part.pos[axis]) / units.mm();
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut world)
                                            .speed(0.1)
                                            .range(-1e7..=1e7),
                                    )
                                    .changed()
                                {
                                    place.point[axis] = world * units.mm() - part.pos[axis];
                                }
                            } else {
                                ui.weak("—");
                            }
                            ui.add(
                                egui::DragValue::new(&mut self.cut.rotation[axis])
                                    .speed(0.5)
                                    .range(-360. ..=360.)
                                    .suffix("°"),
                            );
                            ui.end_row();
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if let Some((part, place)) = part.zip(placement.as_mut()) {
                            if ui.button("Центр грани").clicked() {
                                if let Some(patch) = surface::patch(part, face.unwrap().triangle) {
                                    place.point = patch.center;
                                }
                            }
                        }
                        if ui.button("Сбросить углы").clicked() {
                            self.cut.rotation = [0.; 3];
                        }
                    });
                });
            self.cut.placement = placement;
            ui.collapsing("Выбор поверхностей", |ui| {
                ui.checkbox(&mut self.add_surfaces, "Добавлять и снимать грани");
                ui.label("Ctrl + щелчок по грани");
                ui.add_enabled_ui(self.project.face.is_some(), |ui| {
                    for (label, mode) in [
                        ("Видимые", SurfaceSet::Visible),
                        ("Связанные", SurfaceSet::Connected),
                        ("По нормали", SurfaceSet::Direction),
                    ] {
                        if ui.button(label).clicked() {
                            self.select_surface_set(mode);
                        }
                    }
                });
                if ui.button("Очистить выделение").clicked() {
                    self.project.face = None;
                    self.extra_faces.clear();
                    self.cut.placement = None;
                    self.live_edit.invalidate();
                }
                if !self.extra_faces.is_empty() {
                    ui.checkbox(&mut self.individual_surfaces, "Отдельные параметры");
                    if self.individual_surfaces {
                        for (i, (_, _, values)) in self.extra_faces.iter_mut().enumerate() {
                            ui.push_id(i, |ui| {
                                ui.collapsing(format!("Поверхность {}", i + 2), |ui| {
                                    let [w, h] = self.cut.sizes();
                                    let [width, height, depth] =
                                        values.get_or_insert([w, h, self.cut.distance]);
                                    length_field(ui, "Ширина", width, units, 0.01..=1e6);
                                    length_field(ui, "Высота", height, units, 0.01..=1e6);
                                    length_field(ui, "Глубина", depth, units, 0.01..=1e6);
                                });
                            });
                        }
                    }
                }
            });
            if ui.small_button("Сбросить параметры").clicked() {
                self.cut.reset_parameters();
            }
        });
    }

    fn snap_controls(&mut self, ui: &mut egui::Ui, palette: Theme) {
        let mut magnet = self.cut.snap_is_active();
        if ui.toggle_value(&mut magnet, "Магнит выреза").changed() {
            self.cut.snap_enabled = magnet;
            if magnet && !self.cut.snap_geometry && self.cut.snap_step <= 0. {
                self.cut.snap_geometry = true;
            }
            self.cut.snap = None;
        }
        ui.label(
            "Перетащите центр выреза. Магнит притянет его к подсвеченной точке в пределах радиуса.",
        );
        ui.add_enabled_ui(self.cut.snap_enabled, |ui| {
            ui.checkbox(
                &mut self.cut.snap_geometry,
                "К центру, вершинам и рёбрам грани",
            );
            if length_field(
                ui,
                "Шаг сетки выреза",
                &mut self.cut.snap_step,
                self.project.units,
                0. ..=1e4,
            ) {
                self.cut.snap = None;
            }
            ui.add(
                egui::DragValue::new(&mut self.cut.snap_radius)
                    .range(1. ..=60.)
                    .prefix("Радиус ")
                    .suffix(" px"),
            );
            ui.weak("Alt временно отключает магнит во время перетаскивания.");
        });
        ui.separator();
        length_field(
            ui,
            "Шаг перемещения детали",
            &mut self.snap,
            self.project.units,
            0. ..=1e4,
        );
        ui.weak("Положительный шаг округляет сдвиг детали по X/Y/Z. Ноль отключает округление.");
        ui.separator();
        ui.collapsing("Симметрия выреза", |ui| {
            use cut_tool::{MirrorMode, MirrorPlane};
            ui.selectable_value(&mut self.cut.mirror_plane, None, "Выключена");
            for (axis, label) in ["X", "Y", "Z"].into_iter().enumerate() {
                ui.selectable_value(
                    &mut self.cut.mirror_plane,
                    Some(MirrorPlane::Object(axis)),
                    format!("{label} через центр детали"),
                );
                ui.selectable_value(
                    &mut self.cut.mirror_plane,
                    Some(MirrorPlane::World(axis)),
                    format!("{label} через начало координат"),
                );
            }
            if ui
                .selectable_value(
                    &mut self.cut.mirror_plane,
                    Some(MirrorPlane::Surface),
                    "По выделенной поверхности",
                )
                .clicked()
            {
                self.cut.mirror_mode = MirrorMode::Placement;
            }
            ui.add_enabled_ui(
                self.cut
                    .mirror_plane
                    .is_some_and(|plane| plane != MirrorPlane::Surface),
                |ui| {
                    for (mode, title) in [
                        (MirrorMode::Placement, "Только симметричное размещение"),
                        (MirrorMode::Copy, "Автоматически создавать копию"),
                        (MirrorMode::Linked, "Связанные профили"),
                        (MirrorMode::Once, "Разовая зеркальная копия"),
                    ] {
                        ui.selectable_value(&mut self.cut.mirror_mode, mode, title);
                    }
                },
            );
        });
        ui.add_enabled_ui(
            self.project
                .parts
                .iter()
                .filter(|p| self.project.is_visible(p) && !p.locked)
                .take(2)
                .count()
                == 2,
            |ui| {
                self.menu_tool(ui, palette, "Выровнять детали", "align", true);
            },
        );
    }

    fn cut_calls(&self) -> anyhow::Result<Vec<Call>> {
        if self.cut.sketch == cut_tool::Sketch::Draw {
            return Ok(Vec::new());
        }
        let face = self
            .project
            .face
            .ok_or_else(|| anyhow::anyhow!("Выберите грань"))?;
        let part = self.project.part(face.id)?;
        anyhow::ensure!(
            self.project.is_visible(part) && !part.locked,
            "Выберите видимую разблокированную деталь"
        );
        let place = self
            .cut
            .placement
            .ok_or_else(|| anyhow::anyhow!("Укажите центр выреза"))?;
        let make_call = |tool: &cut_tool::CutTool,
                         place: cut_tool::Placement,
                         cut: geometry::ProfileCut,
                         surface: V3|
         -> anyhow::Result<Call> {
            let surface_inward =
                (geometry::dot(place.inward, surface) < 0.99999).then_some(surface);
            Ok(command(
                "cut_profile",
                json!({
                    "id":part.id,"point":place.point,"inward":place.inward,
                    "surface_inward":surface_inward,
                    "depth":if cut.pull.is_some() {None} else {tool.cut_depth(part, place)?},
                    "limit":if cut.pull.is_some() {None} else {tool.limit()},
                    "cut":cut
                }),
            ))
        };
        let mut calls = Vec::new();
        let mut place_cut =
            |tool: &cut_tool::CutTool, place: cut_tool::Placement| -> anyhow::Result<()> {
                let place = tool.constrain(part, place);
                let (oriented, profile) = tool.oriented(place)?;
                calls.push(make_call(tool, oriented, profile, place.inward)?);
                if let Some(plane) = tool
                    .mirror_plane
                    .filter(|_| tool.mirror_mode != cut_tool::MirrorMode::Placement)
                {
                    let (mirror, profile, surface) = tool.mirrored(part, place, plane)?;
                    let separation =
                        geometry::cross(scene::sub(mirror.point, oriented.point), oriented.inward);
                    let same_bore = tool.shape == cut_tool::Shape::Circle
                        && tool.depth == cut_tool::Depth::Through
                        && geometry::dot(mirror.inward, oriented.inward).abs() > 0.9999
                        && geometry::dot(separation, separation) <= 1e-6;
                    if !same_bore {
                        calls.push(make_call(tool, mirror, profile, surface)?);
                        if tool.mirror_mode == cut_tool::MirrorMode::Linked {
                            calls.push(command("link_profile_cuts", json!({"id":part.id})));
                        }
                    }
                }
                Ok(())
            };
        place_cut(&self.cut, place)?;
        for (face, patch, values) in &self.extra_faces {
            if face.id != part.id || !std::sync::Arc::ptr_eq(&part.mesh, &patch.mesh) {
                continue;
            }
            let place = cut_tool::Placement::new(part, face.triangle, face.point)
                .ok_or_else(|| anyhow::anyhow!("Одна из поверхностей изменилась"))?;
            let mut tool = self.cut.clone();
            if let Some([width, height, depth]) = values.filter(|_| self.individual_surfaces) {
                tool.proportional = false;
                tool.set_size(0, width);
                if tool.shape != cut_tool::Shape::Circle {
                    tool.set_size(1, height);
                }
                tool.depth = cut_tool::Depth::Blind;
                tool.distance = depth;
                if let Some(pull) = &mut tool.pull {
                    pull.distance = depth.copysign(pull.distance);
                }
            }
            place_cut(&tool, place)?;
        }
        anyhow::ensure!(
            calls.len() <= 256,
            "Слишком много операций за один раз. Сузьте выделение."
        );
        Ok(calls)
    }

    fn set_profile_target(&mut self, face: commands::Face) {
        let target = (|| -> anyhow::Result<f32> {
            let original = self
                .project
                .face
                .ok_or_else(|| anyhow::anyhow!("Выберите начальную поверхность"))?;
            let place = self
                .cut
                .placement
                .ok_or_else(|| anyhow::anyhow!("Разместите профиль"))?;
            let (place, _) = self.cut.oriented(place)?;
            let start = scene::add(self.project.part(original.id)?.pos, place.point);
            let part = self.project.part(face.id)?;
            let triangle = part
                .mesh
                .tris
                .get(face.triangle)
                .ok_or_else(|| anyhow::anyhow!("Грань недоступна"))?;
            let outward = place.inward.map(|x| -x);
            let normal = model::normal(triangle);
            anyhow::ensure!(
                geometry::dot(outward, normal).abs() >= 0.9999,
                "Выберите параллельную грань"
            );
            let distance =
                geometry::dot(scene::sub(scene::add(part.pos, face.point), start), outward);
            anyhow::ensure!(
                distance > 0.001,
                "Целевая грань должна быть снаружи по направлению стрелки"
            );
            Ok(distance)
        })();
        match target {
            Ok(distance) => {
                if let Some(pull) = &mut self.cut.pull {
                    pull.distance = distance;
                    pull.symmetric = false;
                }
                self.pick_profile_target = false;
                self.set_status("Высота профиля задана по грани");
            }
            Err(err) => self.set_status(err.to_string()),
        }
    }

    fn begin_separation(&mut self, face: commands::Face) {
        let Some((part, place)) = self
            .project
            .part(face.id)
            .ok()
            .filter(|part| self.project.is_visible(part) && !part.locked)
            .and_then(|part| {
                cut_tool::Placement::new(part, face.triangle, face.point).map(|place| (part, place))
            })
        else {
            return;
        };
        let center = surface::patch(part, face.triangle).map_or(face.point, |patch| patch.center);
        let depth = geometry::cut_range(&part.mesh, center, place.inward, None)
            .map_or(3., |(_, end)| (end * 0.20).clamp(0.001, 3.));
        self.live_edit.invalidate();
        self.show_knife_panel();
        self.hole_mode = false;
        self.move_mode = false;
        self.measure_mode = false;
        self.face_mode = false;
        self.knife = Some(surface::Knife {
            face,
            center,
            inward: place.inward,
            depth,
            rotation: glam::Quat::IDENTITY,
            offset: [0.; 3],
            keep_positive: None,
        });
    }

    fn show_knife_panel(&mut self) {
        if !self.settings.knife_panel {
            self.settings.knife_panel = true;
            self.settings_changed();
        }
    }

    fn start_knife(&mut self) {
        self.show_knife_panel();
        if self.knife.is_some() {
            return;
        }
        if let Some(knife) = self
            .parked_knife
            .take()
            .filter(|knife| knife.call(&self.project).is_ok())
        {
            self.live_edit.invalidate();
            self.hole_mode = false;
            self.move_mode = false;
            self.measure_mode = false;
            self.face_mode = false;
            self.knife = Some(knife);
            return;
        }
        if let Some(face) = self.project.face {
            self.begin_separation(face);
            return;
        }
        if let Some(id) = self.first() {
            self.start_knife_on_part(id);
        }
    }

    fn start_knife_on_part(&mut self, id: u32) {
        let Some(part) = self
            .project
            .part(id)
            .ok()
            .filter(|p| self.project.is_visible(p) && !p.locked)
        else {
            return;
        };
        let (lo, hi) = part.mesh.bounds();
        let center = scene::scale(scene::add(lo, hi), 0.5);
        self.live_edit.invalidate();
        self.parked_knife = None;
        self.hole_mode = false;
        self.move_mode = false;
        self.measure_mode = false;
        self.face_mode = false;
        self.knife = Some(surface::Knife {
            face: commands::Face {
                id: part.id,
                triangle: 0,
                point: center,
            },
            center,
            inward: [0., 0., -1.],
            depth: 0.,
            rotation: glam::Quat::IDENTITY,
            offset: [0.; 3],
            keep_positive: None,
        });
    }

    fn knife_panel(&mut self, ui: &mut egui::Ui, palette: Theme, enabled: bool) {
        let target = self
            .knife
            .as_ref()
            .or(self.parked_knife.as_ref())
            .map(|knife| knife.face.id);
        let mut selected = target;
        ui.add_enabled_ui(enabled, |ui| {
            ui.label("Деталь для среза");
            egui::ComboBox::from_id_salt("knife-part")
                .selected_text(
                    target
                        .and_then(|id| self.project.part(id).ok())
                        .map_or_else(
                            || "Выберите деталь".into(),
                            |part| tool_panel::part_name(&self.project, part),
                        ),
                )
                .show_ui(ui, |ui| {
                    for part in self
                        .project
                        .parts
                        .iter()
                        .filter(|p| self.project.is_visible(p) && !p.locked)
                    {
                        ui.selectable_value(
                            &mut selected,
                            Some(part.id),
                            tool_panel::part_name(&self.project, part),
                        );
                    }
                });
        });
        if let Some(id) = selected.filter(|_| selected != target) {
            self.start_knife_on_part(id);
        }
        let Some(knife) = self.knife.as_mut().or(self.parked_knife.as_mut()) else {
            return;
        };
        ui.add_enabled_ui(enabled, |ui| {
            ui.label("Что сохранить");
            for (setting, icon, label) in [
                (None, Icon::Split, "Обе стороны"),
                (Some(true), Icon::Subtract, "Сторона по нормали"),
                (Some(false), Icon::Subtract, "Противоположная сторона"),
            ] {
                if chrome::tool_button(ui, icon, label, knife.keep_positive == setting, palette)
                    .clicked()
                {
                    knife.keep_positive = setting;
                }
            }
            ui.weak("Красная стрелка на сцене показывает сторону, которая будет удалена.");
            ui.weak("Для открытой сетки края среза останутся открытыми.");
            let units = self.project.units;
            let reach = self
                .project
                .part(knife.face.id)
                .ok()
                .and_then(|part| {
                    geometry::cut_range(&part.mesh, knife.center, knife.inward, None).ok()
                })
                .map_or(knife.depth * 2., |(_, end)| end);
            let tilt = self.project.part(knife.face.id).ok()
                .and_then(|part| knife.plane(part).ok())
                .map_or(0., |(_, normal)| geometry::dot(normal, knife.inward).clamp(-1., 1.).acos().to_degrees());
            cut_tool::section_diagram(
                ui,
                palette,
                &format!(
                    "{:.3} {}   ·   {:.0}°",
                    knife.depth / units.mm(),
                    units.label(),
                    tilt
                ),
                knife.depth / reach.max(0.001),
                tilt / 5.,
                false,
                true,
            );
            length_field(ui, "Вдоль нормали", &mut knife.depth, units, -1e6..=1e6);
            ui.collapsing("Положение плоскости", |ui| {
                for (axis, offset) in ["X", "Y", "Z"].into_iter().zip(&mut knife.offset) {
                    length_field(ui, axis, offset, units, -1e6..=1e6);
                }
            });
            ui.label("Поворот плоскости");
            for (axis, label) in ["X", "Y", "Z"].into_iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.strong(label);
                    if ui.button("−15°").on_hover_text(format!("Повернуть вокруг {label} на −15°")).clicked() {
                        knife.turn(axis, -15.);
                    }
                    let mut angles = knife.angles();
                    if ui.add(egui::DragValue::new(&mut angles[axis]).range(-180. ..=180.).speed(0.4).suffix("°")).changed() {
                        knife.set_angles(angles);
                    }
                    if ui.button("+15°").on_hover_text(format!("Повернуть вокруг {label} на +15°")).clicked() {
                        knife.turn(axis, 15.);
                    }
                });
            }
            if ui.button("Сбросить поворот").clicked() {
                knife.rotation = glam::Quat::IDENTITY;
            }
        });
    }

    fn operation_footer(&mut self, ui: &mut egui::Ui, palette: Theme, enabled: bool) {
        let cut_ready = self.hole_mode
            && self.cut.placement.is_some()
            && self.cut.sketch != cut_tool::Sketch::Draw
            && self.cut.profile().is_ok()
            && self
                .project
                .face
                .and_then(|face| self.project.part(face.id).ok())
                .is_some_and(|part| self.project.is_visible(part) && !part.locked);
        let knife_ready = self
            .knife
            .as_ref()
            .and_then(|knife| self.project.part(knife.face.id).ok())
            .is_some_and(|part| self.project.is_visible(part) && !part.locked);
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.live_edit.visible, "Живой предпросмотр");
                if self.live_edit.calculating() {
                    ui.spinner().on_hover_text("Пересчёт сетки");
                }
            });
            ui.horizontal_wrapped(|ui| {
                let ready = cut_ready || knife_ready;
                let reviewed = self.live_edit.ready();
                let cutting_plane = self.knife.is_some();
                let apply = ui
                    .add_enabled(
                        ready && !self.live_edit.commit
                            && (cutting_plane || (!self.live_edit.calculating() && !self.live_edit.missed())),
                        chrome::primary(
                            if cutting_plane {
                                "Применить срез"
                            } else if reviewed {
                                "Применить"
                            } else {
                                "Предпросмотр"
                            },
                            palette,
                        ),
                    )
                    .clicked();
                let enter = !ui.ctx().wants_keyboard_input()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ready && (cutting_plane || !self.live_edit.missed()) && (apply || enter) {
                    self.live_edit.error = None;
                    self.live_edit.visible = true;
                    if cutting_plane {
                        self.live_edit.request_apply();
                    } else {
                        self.live_edit.commit = reviewed;
                    }
                    ui.ctx().request_repaint();
                }
                if ui.button("Отменить").clicked() {
                    self.knife = None;
                    self.hole_mode = false;
                    self.cut.placement = None;
                    self.live_edit.invalidate();
                }
            });
            if let Some(err) = &self.live_edit.error {
                ui.add(
                    egui::Label::new(RichText::new(err).color(ui.visuals().error_fg_color))
                        .truncate(),
                )
                .on_hover_text(err);
            }
        });
    }

    fn show_properties(&mut self, ui: &mut egui::Ui, palette: Theme, enabled: bool) {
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
        let units = self.project.units;
        let [display_w, display_d, display_h] = [w, d, h].map(|value| value / units.mm());
        let pos = p.pos;
        let bottom = pos[2] + p.mesh.bounds().0[2];
        let body = matches!(p.kind, model::Kind::Body { .. });
        let holes = p.holes.clone();
        let gizmos = p.gizmos;
        let locked = p.locked;
        ui.label(RichText::new(&p.name).strong().size(17.));
        if enabled && self.cleanup_mesh.as_ref().is_some_and(|tool| tool.matches(p)) {
            self.cleanup_panel(ui, palette, id);
            return;
        }
        if !p.support_for.is_empty() {
            ui.weak("Опоры печати. После изменения положения модели постройте их заново.");
        }
        if let Some(credit) = p.credit.as_ref().filter(|credit| {
            credit
                .source
                .starts_with("https://commons.wikimedia.org/wiki/File:")
        }) {
            ui.horizontal_wrapped(|ui| {
                if !credit.author.is_empty() {
                    ui.weak(credit.author_caption())
                        .on_hover_text(&credit.author);
                }
                ui.hyperlink_to(
                    if credit.license.is_empty() {
                        "Источник модели"
                    } else {
                        &credit.license
                    },
                    &credit.source,
                );
            });
        }
        ui.label(
            RichText::new(format!(
                "{display_w:.3} × {display_d:.3} × {display_h:.3} {}",
                units.label()
            ))
            .color(palette.muted),
        );
        ui.add_enabled_ui(enabled && !locked, |ui| self.position_fields(ui, id, pos));
        ui.add_enabled_ui(enabled && !locked, |ui| self.rotation_fields(ui, id));
        let mut rotation = !gizmos.hide_rotation;
        let mut arrows = !gizmos.hide_arrows;
        let changed = ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal_wrapped(|ui| {
                let rotation = ui.checkbox(&mut rotation, "Дуги поворота").changed();
                let arrows = ui.checkbox(&mut arrows, "Стрелки перемещения").changed();
                rotation || arrows
            }).inner
        }).inner;
        if changed {
            let mut project = self.project.clone();
            if let Ok(part) = project.get(id) {
                part.gizmos = model::TransformGizmos {
                    hide_rotation: !rotation,
                    hide_arrows: !arrows,
                };
                self.replace(project);
            }
        }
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
                if body && ui.button("Толщина стенки").clicked() {
                    self.open_tool("set_wall", "Толщина стенки", true);
                }
                if !holes.is_empty() {
                    ui.collapsing("Отверстия и вырезы", |ui| {
                        for (index, entry) in holes.iter().enumerate() {
                            let title = entry.title();
                            if ui.button(format!("{title} {}", index + 1)).clicked() {
                                let (name, args) = if let Some(cut) = &entry.profile {
                                    ("edit_profile_cut", json!({"id":id,"index":index,"depth":entry.depth,"cut":cut}))
                                } else {
                                    ("edit_hole", json!({"id":id,"index":index,"depth":entry.depth,"diameter":entry.diameter,"point":entry.point}))
                                };
                                self.show_tool(Tool { name:name.into(), title:format!("{title} {}", index + 1), args, review:true, pinned:false });
                            }
                        }
                    });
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

            });
        });
        if enabled && !locked {
            self.cleanup_panel(ui, palette, id);
        }
    }
    fn cleanup_panel(&mut self, ui: &mut egui::Ui, palette: Theme, id: u32) {
        let Ok(part) = self.project.part(id) else { return };
        if let Some(tool) = self.cleanup_mesh.as_mut().filter(|tool| tool.matches(part)) {
            match tool.panel(ui, palette) {
                mesh_cleanup::Action::Keep => {}
                mesh_cleanup::Action::Close => self.cleanup_mesh = None,
                mesh_cleanup::Action::Remove => self.apply_cleanup(),
            }
        } else if ui.button("Очистить сетку…").clicked() {
            self.cleanup_mesh = Some(mesh_cleanup::Selection::new(part));
            self.hole_mode = false;
            self.measure_mode = false;
            self.face_mode = false;
            self.move_mode = false;
            self.knife = None;
            self.project.face = None;
            self.rotation_drag = None;
            self.axis_drag = None;
            self.moving = None;
        }
    }

    fn apply_cleanup(&mut self) {
        let Some(mut cleanup) = self.cleanup_mesh.take() else { return };
        if !self.first().and_then(|id| self.project.part(id).ok())
            .is_some_and(|part| cleanup.matches(part) && self.project.is_visible(part)) {
            return;
        }
        let mut project = self.project.clone();
        match cleanup.delete(&mut project) {
            Ok(count) => {
                let id = cleanup.highlight().0;
                if let Ok(part) = project.part(id) {
                    cleanup.rebind(part);
                }
                self.replace(project);
                self.set_status(format!("Удалено граней: {count}"));
            }
            Err(error) => self.set_status(format!("{error:#}")),
        }
        self.cleanup_mesh = Some(cleanup);
    }
    fn model_manager(&mut self, ui: &mut egui::Ui, ready: Option<&Path>) {
        let data = project_file::data_dir();
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.model_filter).hint_text("Найти модель"));
            ui.checkbox(&mut self.models_installed_only, "Установленные");
            if ui.button("Добавить GGUF").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Локальная модель", &["gguf"])
                    .pick_file()
                {
                    match ai::validate_model(&path) {
                        Ok(()) => {
                            if !self.settings.local_models.contains(&path) {
                                self.settings.local_models.push(path.clone());
                            }
                            self.settings.model = Some(path);
                            self.settings_changed();
                        }
                        Err(err) => self.set_status(format!("Модель недоступна: {err:#}")),
                    }
                }
            }
        });
        let query = self.model_filter.to_lowercase();
        let ram = model_catalog::available_ram();
        let enabled = self.active.is_none() && self.review.is_none();
        let mut local = self.settings.local_models.clone();
        if let Some(path) = ready {
            if !local.iter().any(|item| item == path) {
                local.push(path.to_owned());
            }
        }
        egui::ScrollArea::vertical()
            .max_height(310.)
            .show(ui, |ui| {
                egui::Grid::new("models-list")
                    .striped(true)
                    .min_col_width(56.)
                    .show(ui, |ui| {
                        for model in model_catalog::Model::ALL {
                            let spec = model.spec();
                            let installed = model.installed(&data);
                            if !spec.name.to_lowercase().contains(&query)
                                || self.models_installed_only && installed.is_none()
                            {
                                continue;
                            }
                            let target = model.path(&data);
                            let partial = target.with_extension("gguf.part");
                            let downloaded = partial.metadata().map_or(0, |meta| meta.len());
                            let active = ready == Some(target.as_path());
                            model_active_marker(ui, active);
                            ui.label(spec.name).on_hover_text(spec.use_case);
                            ui.label(format!("{:.2} ГБ", spec.bytes as f64 / 1e9));
                            let status = if installed.is_some() {
                                "Готова".into()
                            } else if downloaded > 0 {
                                format!("{:.0}%", 100. * downloaded as f64 / spec.bytes as f64)
                            } else {
                                "Доступна".into()
                            };
                            let label = ui.label(status);
                            if ram.is_some_and(|bytes| bytes < spec.bytes + 512 * 1024 * 1024) {
                                label.on_hover_text("Мало свободной оперативной памяти");
                            }
                            ui.add_enabled_ui(enabled, |ui| {
                                if let Some(path) = installed {
                                    if ui
                                        .add_enabled(!active, egui::Button::new("Выбрать"))
                                        .clicked()
                                    {
                                        self.settings.model = Some(path);
                                        self.settings_changed();
                                    }
                                    if ui
                                        .small_button("×")
                                        .on_hover_text("Удалить файл модели")
                                        .clicked()
                                    {
                                        self.model_removal = Some((target, spec.name.into()));
                                    }
                                } else if ui
                                    .button(if downloaded > 0 {
                                        "Продолжить"
                                    } else {
                                        "Скачать"
                                    })
                                    .clicked()
                                {
                                    self.start(Job::Download { model }, JobMode::Download);
                                }
                            });
                            ui.end_row();
                        }
                        for path in local.iter().filter(|path| {
                            !model_catalog::Model::ALL
                                .iter()
                                .any(|model| model.path(&data) == **path)
                        }) {
                            let name = path
                                .file_name()
                                .unwrap_or(path.as_os_str())
                                .to_string_lossy();
                            if !name.to_lowercase().contains(&query) {
                                continue;
                            }
                            let active = ready == Some(path.as_path());
                            let metadata = path
                                .metadata()
                                .ok()
                                .filter(|_| ai::validate_model(path).is_ok());
                            if self.models_installed_only && metadata.is_none() {
                                continue;
                            }
                            model_active_marker(ui, active);
                            ui.label(name.as_ref())
                                .on_hover_text(path.display().to_string());
                            ui.label(metadata.as_ref().map_or("—".into(), |info| {
                                format!("{:.2} ГБ", info.len() as f64 / 1e9)
                            }));
                            ui.label(if metadata.is_some() {
                                "Готова"
                            } else {
                                "Файл недоступен"
                            });
                            if ui
                                .add_enabled(
                                    enabled && !active && metadata.is_some(),
                                    egui::Button::new("Выбрать"),
                                )
                                .clicked()
                            {
                                self.settings.model = Some(path.clone());
                                self.settings_changed();
                            }
                            ui.end_row();
                        }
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
    fn viewport(&mut self, ui: &mut egui::Ui, palette: Theme, enabled: bool) {
        if self.motion.is_some() && self.animation_viewport(ui, palette) {
            return;
        }
        egui::Frame::none()
            .fill(palette.main)
            .inner_margin(egui::Margin::symmetric(12., 7.))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let ready = self.settings.model_path();
                    let model = ready.as_ref().map_or("Не выбрана".into(), |path| {
                        model_catalog::Model::ALL
                            .iter()
                            .find(|model| {
                                path.file_name()
                                    .is_some_and(|name| name == model.spec().file)
                            })
                            .map_or_else(
                                || {
                                    path.file_stem()
                                        .unwrap_or(path.as_os_str())
                                        .to_string_lossy()
                                },
                                |model| model.spec().name.into(),
                            )
                    });
                    let button = ui
                        .scope(|ui| {
                            ui.spacing_mut().button_padding.x += 10.;
                            ui.add(egui::Button::new(format!("AI-модель: {model}")).truncate())
                        })
                        .inner;
                    let caret = button.rect.right_center() - egui::vec2(8., 0.);
                    ui.painter().add(egui::Shape::line(
                        vec![
                            caret + egui::vec2(-3., -1.5),
                            caret + egui::vec2(0., 1.5),
                            caret + egui::vec2(3., -1.5),
                        ],
                        egui::Stroke::new(1.3_f32, palette.text),
                    ));
                    if button.clicked() {
                        self.show_models = true;
                    }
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
                                .map(|r| r.display(&self.project))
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
                                .map(|r| r.display(&self.project))
                                .unwrap_or(&self.project),
                        );
                    }
                });
            });
        let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
        let rect = response.rect;
        self.viewport_rect = Some(rect);
        let preview = self.review.as_ref().map(|r| r.display(&self.project));
        if self.fit_preview {
            self.fit_preview = false;
            self.camera.frame(preview.unwrap_or(&self.project), false);
        }
        let scene = preview.unwrap_or(&self.project);
        let display = preview
            .or_else(|| {
                (self.hole_mode || self.knife.is_some())
                    .then(|| self.live_edit.project())
                    .flatten()
            })
            .unwrap_or(&self.project);
        let cleaning = enabled && preview.is_none() && self.cleanup_mesh.as_ref().is_some_and(|cleanup| {
            self.first()
                .and_then(|id| self.project.part(id).ok())
                .is_some_and(|part| cleanup.matches(part) && self.project.is_visible(part))
        });
        let movement = ui.input(|i| i.pointer.delta());
        let modifiers = ui.input(|i| i.modifiers);
        let hand = ui.input(|i| i.key_down(egui::Key::Space));
        let rotation_arcs = if enabled && !cleaning && preview.is_none() && !hand && !self.move_mode
            && !self.hole_mode && !self.face_mode && !self.measure_mode && self.knife.is_none()
            && self.axis_drag.is_none() && self.moving.is_none()
        {
            self.first()
                .and_then(|id| scene.part(id).ok())
                .filter(|part| self.project.is_visible(part) && !part.locked && !part.gizmos.hide_rotation)
                .and_then(|part| scene::RotationArcs::for_part(&self.camera, rect, part).map(|arcs| (part.id, arcs)))
        } else { None };
        let rotation_hit = rotation_arcs.as_ref().and_then(|(id, arcs)| {
            let position = response.hover_pos().or_else(|| ui.input(|i| i.pointer.interact_pos())
                .filter(|point| response.contains_pointer() && rect.contains(*point)))?;
            let axis = arcs.hit(position)?;
            let pivot = arcs.pivot();
            Some((*id, axis, pivot, scene::rotation_angle(pivot, position)?, arcs.direction(axis)))
        });
        if self.rotation_drag.is_none() && ui.input(|i| i.pointer.primary_pressed()) {
            if let Some((id, axis, pivot, angle, direction)) = rotation_hit {
                self.rotation_drag = Some(RotationDrag { id, axis, pivot, angle, direction, degrees: 0. });
            }
        }
        let mut final_rotation = None;
        if let Some(drag) = &mut self.rotation_drag {
            let pointer = ui.input(|i| i.pointer.interact_pos());
            if let Some(angle) = pointer.and_then(|pointer| scene::rotation_angle(drag.pivot, pointer)) {
                drag.degrees = (drag.degrees + scene::rotation_delta(drag.angle, angle) * drag.direction) % 360.;
                drag.angle = angle;
            }
            if !ui.input(|i| i.pointer.primary_down()) {
                final_rotation = self.rotation_drag.take();
            }
        }
        let rotating = self.rotation_drag.is_some() || final_rotation.is_some();
        let cut_interacting =
            if enabled && !hand && self.hole_mode && preview.is_none() && !self.measure_mode {
                if let Some((face, part)) = self.project.face.and_then(|face| {
                    let part = self.project.part(face.id).ok()?;
                    (self.project.is_visible(part) && !part.locked).then_some((face, part))
                }) {
                    let patch = self.surface.as_ref().filter(|patch| {
                        std::sync::Arc::ptr_eq(&patch.mesh, &part.mesh)
                            && patch.triangles.binary_search(&face.triangle).is_ok()
                    });
                    let overlay = ui
                        .ctx()
                        .layer_painter(egui::LayerId::new(
                            egui::Order::Foreground,
                            ui.id().with("cut-handles"),
                        ))
                        .with_clip_rect(rect);
                    self.cut
                        .handles(ui, &overlay, &self.camera, rect, part, patch, palette)
                } else {
                    false
                }
            } else {
                false
            };
        if hand && (response.hovered() || response.dragged()) {
            ui.ctx().set_cursor_icon(if response.dragged() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
        }
        if !rotating && !cut_interacting
            && !self.cut.dragging()
            && (response.dragged_by(egui::PointerButton::Secondary)
                || response.dragged_by(egui::PointerButton::Middle)
                || hand
                    && response.dragged_by(egui::PointerButton::Primary)
                    && self.axis_drag.is_none())
        {
            self.camera.pan(rect, movement);
        } else if response.dragged_by(egui::PointerButton::Primary)
            && (!cleaning || modifiers.alt)
            && !rotating
            && self.axis_drag.is_none()
            && !cut_interacting
            && !self.cut.dragging()
        {
            if !cleaning && (self.moving.is_some() || modifiers.shift || self.move_mode) && enabled {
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
                self.camera.orbit(movement, self.settings.invert_orbit_y);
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
        let handles = if enabled
            && !cleaning
            && !hand
            && !self.face_mode
            && !self.hole_mode
            && !self.measure_mode
            && self.knife.is_none()
        {
            self.first()
                .and_then(|id| scene.part(id).ok())
                .filter(|p| self.project.is_visible(p) && !p.locked && !p.gizmos.hide_arrows)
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
        if let Some((id, handles)) = handles.as_ref().filter(|_| !rotating && rotation_hit.is_none()) {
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
            .and_then(|point| self.picker.pick(&self.camera, rect, point, scene));
        let mut separate = None;
        if enabled && !hand && !cleaning {
            if response.secondary_clicked() {
                self.context_face = hit;
            }
            response.context_menu(|ui| {
                let surface = self.context_face.filter(|face| {
                    self.project
                        .part(face.id)
                        .is_ok_and(|part| self.project.is_visible(part) && !part.locked)
                });
                if ui
                    .add_enabled(surface.is_some(), egui::Button::new("Отделить сторону…"))
                    .clicked()
                {
                    separate = surface;
                    ui.close_menu();
                }
            });
        }
        let rotation_preview = self.rotation_drag.as_ref().filter(|drag| drag.degrees.abs() > 0.001)
            .and_then(|drag| commands::rotation_preview(scene, drag.id, drag.axis, drag.degrees));
        let display = rotation_preview.as_ref().unwrap_or(display);
        let active_face = display.face.or_else(|| {
            (std::ptr::eq(display, scene) && (self.hole_mode || self.face_mode))
                .then_some(hit)
                .flatten()
        });
        if let Some((part, face)) = active_face.and_then(|face| {
            let part = display.part(face.id).ok()?;
            (display.face.is_some() || part.mesh.tris.len() < 70_000).then_some((part, face))
        }) {
            if self.surface.as_ref().is_none_or(|patch| {
                !std::sync::Arc::ptr_eq(&patch.mesh, &part.mesh)
                    || patch.triangles.binary_search(&face.triangle).is_err()
            }) {
                self.surface = surface::patch(part, face.triangle);
            }
        }
        let highlighted = active_face.and_then(|face| {
            self.surface
                .as_ref()
                .filter(|patch| {
                    display
                        .part(face.id)
                        .is_ok_and(|part| std::sync::Arc::ptr_eq(&patch.mesh, &part.mesh))
                        && patch.triangles.binary_search(&face.triangle).is_ok()
                })
                .map(|patch| (face.id, patch.triangles.as_slice()))
        });
        let mut triangles = Vec::new();
        if let Some((id, primary)) = highlighted {
            triangles.extend_from_slice(primary);
            for (face, patch, _) in &self.extra_faces {
                if face.id == id
                    && display
                        .part(id)
                        .is_ok_and(|part| std::sync::Arc::ptr_eq(&patch.mesh, &part.mesh))
                {
                    triangles.extend_from_slice(&patch.triangles);
                }
            }
            triangles.sort_unstable();
            triangles.dedup();
        }
        let cleanup_highlight = if cleaning {
            let overlay = ui.ctx().layer_painter(egui::LayerId::new(
                egui::Order::Foreground, response.id.with("mesh-cleanup-brush"),
            )).with_clip_rect(rect);
            self.cleanup_mesh.as_mut().map(|tool| {
                tool.viewport(ui, &response, &overlay, &self.camera, &mut self.picker, scene);
                tool.highlight()
            })
        } else { None };
        scene::draw(
            &painter,
            rect,
            display,
            palette,
            &self.camera,
            hit,
            self.moving.map(|(id, v)| (id, snap(id, v))),
            self.renderer.as_ref(),
            cleanup_highlight.or_else(|| highlighted.map(|(id, _)| (id, triangles.as_slice()))),
        );
        if let Some((_, arcs)) = rotation_arcs {
            let drag = self.rotation_drag.as_ref();
            let active = drag.map(|drag| drag.axis).or(rotation_hit.map(|(_, axis, ..)| axis));
            arcs.draw(&painter, palette, active, drag.map(|drag| drag.degrees));
            if let Some(axis) = active {
                ui.ctx().set_cursor_icon(if rotating {
                    egui::CursorIcon::Grabbing
                } else {
                    egui::CursorIcon::Grab
                });
                response.clone().on_hover_text(format!("Поворот вокруг {}", ["X", "Y", "Z"][axis]));
            }
        }
        if preview.is_none() {
            if let Some(tool) = self
                .tool_windows
                .iter()
                .rev()
                .find(|tool| tool_panel::pair(tool).is_some())
            {
                tool_panel::draw_operands(tool, &self.project, &painter, rect, &self.camera);
            }
            let snap_status = if self.hole_mode && self.cut.snap_is_active() {
                Some(if modifiers.alt {
                    "Магнит временно отключён".into()
                } else {
                    let targets = match (self.cut.snap_geometry, self.cut.snap_step > 0.) {
                        (true, true) => "грани и сетка",
                        (true, false) => "точки на грани",
                        _ => "сетка",
                    };
                    format!("Магнит выреза · {targets}")
                })
            } else if self.move_mode && self.snap > 0. {
                let units = self.project.units;
                Some(format!(
                    "Шаг сдвига детали · {:.2} {}",
                    self.snap / units.mm(),
                    units.label()
                ))
            } else if self.cut.snap_is_active() {
                Some("Магнит включён · выберите «Вырез»".into())
            } else {
                None
            };
            if let Some(text) = snap_status {
                let label = painter.layout_no_wrap(text, FontId::proportional(12.), palette.text);
                let pos = rect.right_top() - egui::vec2(label.size().x + 16., -12.);
                painter.rect_filled(
                    egui::Rect::from_min_size(pos, label.size()).expand(5.),
                    5.,
                    palette.main,
                );
                painter.galley(pos, label, palette.text);
            }
        }
        let mut dimension_faces = Vec::new();
        if let Some((face, patch)) = display.face.zip(self.surface.as_ref()) {
            dimension_faces.push((face, patch));
            dimension_faces.extend(
                self.extra_faces
                    .iter()
                    .map(|(face, patch, _)| (*face, patch)),
            );
        }
        self.dimensions.draw(
            &painter,
            rect,
            &self.camera,
            display,
            &dimension_faces,
            self.moving.map(|(id, v)| (id, snap(id, v))),
            palette,
        );
        if let Some(knife) = &mut self.knife {
            if let Ok(part) = self.project.part(knife.face.id) {
                knife.draw(part, &painter, &self.camera, rect);
                if enabled && !hand {
                    knife.handles(ui, &painter, &self.camera, rect, part);
                }
            }
        }
        let cursor = response.hover_pos().and_then(|mouse| {
            hit.and_then(|f| scene.part(f.id).ok().map(|p| scene::add(f.point, p.pos)))
                .or_else(|| self.camera.bed_point(rect, mouse))
        });
        if let Some([x, y, z]) = cursor {
            let units = scene.units;
            let [x, y, z] = [x, y, z].map(|value| value / units.mm());
            painter.text(
                rect.left_bottom() + egui::vec2(12., -26.),
                Align2::LEFT_BOTTOM,
                format!("Курсор: X {x:.3}   Y {y:.3}   Z {z:.3} {}", units.label()),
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
            let guide_color = egui::Color32::from_rgb(62, 218, 215);
            if let Some((part, place)) = self
                .project
                .face
                .and_then(|face| self.project.part(face.id).ok())
                .filter(|part| self.project.is_visible(part) && !part.locked)
                .zip(self.cut.placement)
            {
                self.cut
                    .guide(&painter, &self.camera, rect, part, place, guide_color);
                for (face, patch, values) in &self.extra_faces {
                    if !std::sync::Arc::ptr_eq(&part.mesh, &patch.mesh) {
                        continue;
                    }
                    if let Some(place) = cut_tool::Placement::new(part, face.triangle, face.point) {
                        let mut tool = self.cut.clone();
                        if let Some([width, height, _]) =
                            values.filter(|_| self.individual_surfaces)
                        {
                            tool.proportional = false;
                            tool.set_size(0, width);
                            if tool.shape != cut_tool::Shape::Circle {
                                tool.set_size(1, height);
                            }
                        }
                        tool.guide(&painter, &self.camera, rect, part, place, guide_color);
                    }
                }
                if let Some(snap) = self.cut.snap {
                    let target = self.camera.project(rect, snap.target).0;
                    let from = self.camera.project(rect, snap.from).0;
                    let units = self.project.units;
                    let difference = scene::sub(snap.from, snap.target);
                    let correction = geometry::dot(difference, difference).sqrt() / units.mm();
                    let [x, y, z] = snap.target.map(|value| value / units.mm());
                    painter.line_segment([from, target], egui::Stroke::new(1_f32, guide_color));
                    painter.circle_stroke(target, 8., egui::Stroke::new(1.5_f32, guide_color));
                    painter.text(
                        target + egui::vec2(12., 10.),
                        Align2::LEFT_TOP,
                        format!(
                            "{} · Δ {:.2} {}\nX {x:.2}  Y {y:.2}  Z {z:.2}",
                            snap.name,
                            correction,
                            units.label()
                        ),
                        FontId::proportional(13.),
                        guide_color,
                    );
                }
            } else if let Some(face) = hit {
                if let Some(part) = scene.part(face.id).ok().filter(|part| !part.locked) {
                    if let Some(place) = cut_tool::Placement::new(part, face.triangle, face.point) {
                        self.cut.guide(
                            &painter,
                            &self.camera,
                            rect,
                            part,
                            place,
                            guide_color.gamma_multiply(0.65),
                        );
                    }
                }
            }
        }
        let welcome = self.welcome && scene.parts.is_empty() && preview.is_none();
        if preview.is_some() {
            painter.text(
                rect.left_top() + egui::vec2(12., 10.),
                Align2::LEFT_TOP,
                if self
                    .review
                    .as_ref()
                    .is_some_and(|review| review.show_before)
                {
                    "До операции"
                } else {
                    "Результат операции"
                },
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
            if let Some(drag) = final_rotation.filter(|drag| drag.degrees.abs() > 0.001) {
                self.run(command("rotate_part", json!({"id":drag.id,"axis":drag.axis,"degrees":drag.degrees,"centered":true})));
            }
            if let Some(face) = separate {
                self.begin_separation(face);
            }
            if response.clicked()
                && !cleaning
                && !hand
                && hovered_handle.is_none()
                && rotation_hit.is_none() && !rotating
                && !cut_interacting
                && self.knife.is_none()
            {
                let editing_vertex = self.hole_mode
                    && self.cut.placement.is_some()
                    && self.cut.sketch != cut_tool::Sketch::Edit;
                if self.hole_mode
                    && self.profile_mode
                    && self.pick_profile_target
                    && self.cut.pull.is_some()
                {
                    if let Some(face) = hit {
                        self.set_profile_target(face);
                    }
                } else if editing_vertex {
                    if let Some((part, mouse)) = self
                        .project
                        .face
                        .and_then(|face| self.project.part(face.id).ok())
                        .zip(response.interact_pointer_pos())
                    {
                        self.cut.place_vertex(part, &self.camera, rect, mouse);
                        ui.ctx().request_repaint();
                    }
                } else if self.hole_mode
                    && self.profile_mode
                    && self.cut.placement.is_some()
                    && !modifiers.command
                    && !self.add_surfaces
                {
                    // Keep the sketch attached until the surface is explicitly changed.
                } else if let Some(face) = hit {
                    if self.measure_mode {
                        if let Some(point) = commands::MeasureAnchor::from_face(&self.project, face)
                        {
                            if let Some(a) = self.measure_start.take() {
                                self.run(command("pin_measurement", json!({"anchors":[a,point]})));
                            } else {
                                self.measure_start = Some(point);
                                self.set_status("Выберите вторую точку");
                            }
                        }
                    } else if self.face_mode || self.hole_mode {
                        self.select_surface(face, modifiers.command || self.add_surfaces);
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
        if welcome {
            let width = (rect.width() - 28.).clamp(180., 380.);
            let item_count = self.settings.recent_projects.len().min(4);
            let height = 182. + item_count as f32 * 44.;
            let content = egui::Rect::from_center_size(rect.center(), egui::vec2(width, height));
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
                            ui.label(
                                RichText::new("Перетащите 3D-модель или архив в окно")
                                    .color(palette.muted),
                            );
                            ui.add_space(6.);
                            ui.add_enabled_ui(enabled, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .add(chrome::primary("Открыть 3D-модель", palette))
                                        .clicked()
                                    {
                                        self.show_open = true;
                                    }
                                    if ui.button("Создать").clicked() {
                                        self.decide(Decision::New);
                                    }
                                });
                                if item_count > 0 {
                                    ui.separator();
                                    ui.label("Недавние проекты");
                                    for file in self
                                        .settings
                                        .recent_projects
                                        .clone()
                                        .into_iter()
                                        .take(item_count)
                                    {
                                        let path = file.path;
                                        let name = path
                                            .file_name()
                                            .unwrap_or(path.as_os_str())
                                            .to_string_lossy();
                                        let dimensions =
                                            file.size.map_or_else(String::new, |[x, y, z]| {
                                                format!("  ·  {x:.2} × {y:.2} × {z:.2} мм")
                                            });
                                        let date =
                                            file.modified.map_or_else(String::new, |stamp| {
                                                let date = time::OffsetDateTime::from(stamp).date();
                                                format!(
                                                    "  ·  {:02}.{:02}.{}",
                                                    date.day(),
                                                    u8::from(date.month()),
                                                    date.year()
                                                )
                                            });
                                        let label = format!(
                                            "{name}\n{}{}{}",
                                            path.extension()
                                                .unwrap_or_default()
                                                .to_string_lossy()
                                                .to_uppercase(),
                                            dimensions,
                                            date
                                        );
                                        if ui
                                            .add(egui::Button::new(label).truncate())
                                            .on_hover_text(path.display().to_string())
                                            .clicked()
                                        {
                                            self.open(path, ui.ctx());
                                        }
                                    }
                                }
                            });
                        });
                    });
            });
        }
    }

    fn texture_toggle(&mut self, ui: &mut egui::Ui) {
        if ui
            .button(if self.textures_visible {
                "Скрыть текстуры"
            } else {
                "Показать текстуры"
            })
            .on_hover_text("Показать или скрыть текстуры на сцене")
            .clicked()
        {
            self.textures_visible = !self.textures_visible;
            if let Some(renderer) = &self.renderer {
                renderer.set_textures_visible(self.textures_visible);
            }
        }
    }

    fn animation_source(&self, id: u32) -> Option<(&Path, import::TextureSources)> {
        let part = self.project.part(id).ok()?;
        let path = part.source.as_deref()?;
        (part.has_animation != Some(false) && import::can_animate(path))
            .then(|| (path, part.texture_sources.clone().unwrap_or_default()))
    }

    fn open_animation(&mut self, id: u32, ctx: &egui::Context) {
        if let Some((path, textures)) = self.animation_source(id) {
            let mut motion = motion::Motion::open(path.to_owned(), textures, ctx.clone());
            motion.attach(&self.project, id);
            self.motion = Some(motion);
        }
    }

    fn animation_viewport(&mut self, ui: &mut egui::Ui, palette: Theme) -> bool {
        let mut open = true;
        egui::TopBottomPanel::bottom("animation-timeline")
            .frame(egui::Frame::none().fill(palette.main).inner_margin(10.))
            .show_inside(ui, |ui| {
                open = self.motion.as_mut().unwrap().controls(ui);
            });
        if !open {
            self.motion = None;
            return false;
        }
        if let Some((targets, edits)) = self.motion.as_mut().and_then(motion::Motion::take_edits) {
            let mut project = self.project.clone();
            for id in targets {
                if let Ok(part) = project.get(id) {
                    part.animation_edits = edits.clone();
                }
            }
            let motion = self.motion.take();
            self.replace(project);
            self.motion = motion;
            self.set_status("Изменения клипов применены к проекту");
        }
        let mut fit = false;
        ui.horizontal(|ui| {
            fit = ui.button("Вписать").clicked();
        });
        let motion = self.motion.as_mut().unwrap();
        fit |= motion.take_fit();
        let display = motion.display(&self.project);
        if fit {
            motion.fit_camera(&mut self.camera, &display);
        }
        let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::drag());
        self.viewport_rect = Some(response.rect);
        let movement = ui.input(|input| input.pointer.delta());
        let hand = ui.input(|input| input.key_down(egui::Key::Space));
        if response.dragged_by(egui::PointerButton::Secondary)
            || response.dragged_by(egui::PointerButton::Middle)
            || hand && response.dragged_by(egui::PointerButton::Primary)
        {
            self.camera.pan(response.rect, movement);
        } else if response.dragged_by(egui::PointerButton::Primary) {
            self.camera.orbit(movement, self.settings.invert_orbit_y);
        }
        if response.hovered() {
            let scroll = ui.input(|input| input.smooth_scroll_delta.y);
            self.camera.distance = (self.camera.distance * (-scroll * 0.002).exp()).clamp(0.1, 1e8);
        }
        scene::draw(
            &painter,
            response.rect,
            &display,
            palette,
            &self.camera,
            None,
            None,
            self.renderer.as_ref(),
            None,
        );
        true
    }
    fn operation_panels(&mut self, ctx: &egui::Context, palette: Theme, enabled: bool) {
        let previous = [
            self.settings.cut_panel,
            self.settings.knife_panel,
            self.settings.cut_pinned,
            self.settings.knife_pinned,
        ];
        let [mut cut_open, mut knife_open, cut_pinned, knife_pinned] = previous;
        let available_height = (ctx.screen_rect().height() * 0.64).clamp(230., 560.);
        egui::Window::new("Вырез и профиль")
            .id(egui::Id::new("cut-context"))
            .open(&mut cut_open)
            .movable(!cut_pinned)
            .default_pos([173., 63.])
            .default_width(255.)
            .default_height(420.)
            .min_height(180.)
            .max_height(available_height)
            .resizable(true)
            .show(ctx, |ui| {
                ui.checkbox(&mut self.settings.cut_pinned, "Закрепить окно");
                if !self.hole_mode
                    && ui
                        .add_enabled(enabled, egui::Button::new("Продолжить вырез"))
                        .clicked()
                {
                    self.activate_cut();
                }
                egui::ScrollArea::vertical()
                    .max_height((ui.available_height() - 91.).max(95.))
                    .show(ui, |ui| self.hole_panel(ui, palette, enabled));
                if self.hole_mode {
                    ui.separator();
                    self.operation_footer(ui, palette, enabled);
                }
            });
        egui::Window::new("Срез плоскостью")
            .id(egui::Id::new("knife-context"))
            .open(&mut knife_open)
            .movable(!knife_pinned)
            .default_pos([455., 63.])
            .default_width(240.)
            .default_height(420.)
            .min_height(180.)
            .max_height(available_height)
            .resizable(true)
            .show(ctx, |ui| {
                ui.checkbox(&mut self.settings.knife_pinned, "Закрепить окно");
                if self.knife.is_none()
                    && ui
                        .add_enabled(
                            enabled && (self.parked_knife.is_some() || self.first().is_some()),
                            egui::Button::new("Продолжить срез"),
                        )
                        .clicked()
                {
                    self.start_knife();
                }
                egui::ScrollArea::vertical()
                    .max_height((ui.available_height() - 91.).max(95.))
                    .show(ui, |ui| self.knife_panel(ui, palette, enabled));
                if self.knife.is_some() {
                    ui.separator();
                    self.operation_footer(ui, palette, enabled);
                }
            });
        if !cut_open && self.hole_mode {
            self.hole_mode = false;
            self.live_edit.invalidate();
        }
        if !knife_open {
            self.parked_knife = None;
            if self.knife.take().is_some() {
                self.live_edit.invalidate();
            }
        }
        self.settings.cut_panel = cut_open;
        self.settings.knife_panel = knife_open;
        if previous
            != [
                cut_open,
                knife_open,
                self.settings.cut_pinned,
                self.settings.knife_pinned,
            ]
        {
            self.settings_changed();
        }
    }

    fn market_panel(&mut self, ctx: &egui::Context, palette: Theme, enabled: bool) {
        match self
            .market
            .show(ctx, palette, enabled, self.renderer.as_ref())
        {
            Some(marketplace::Action::Preview(entry, scale)) => {
                self.start(Job::CatalogPreview { entry, scale }, JobMode::Catalog);
            }
            Some(marketplace::Action::Import) => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Модели для импорта", import::FILE_FORMATS)
                    .add_filter("Архив модели", &["zip"])
                    .pick_file()
                {
                    self.open(path, ctx);
                    self.market.open = false;
                }
            }
            #[cfg(windows)]
            Some(marketplace::Action::ImportPath(path)) => {
                self.open(path, ctx);
                self.market.open = false;
            }
            Some(marketplace::Action::Add) => {
                let Some((catalog, _)) = &self.market.model else {
                    return;
                };
                let mut project = self.project.clone();
                let offset = commands::bounds_of(&project.parts).map_or(0., |(_, hi)| hi[0] + 5.);
                let mut selection = Vec::new();
                for part in &catalog.parts {
                    let local_min = part.mesh.bounds().0[0];
                    let id = project.add(&part.name, model::Kind::Imported, [0.; 3]);
                    if let Ok(new_part) = project.get(id) {
                        *new_part = part.clone();
                        new_part.id = id;
                        new_part.pos[0] += offset - local_min;
                        selection.push(id);
                    }
                }
                project.selection = selection;
                project.face = None;
                if let Err(err) = project.validate() {
                    self.set_status(format!("Не удалось добавить модель: {err:#}"));
                    return;
                }
                self.replace(project);
                self.welcome = false;
                self.market.open = false;
                self.camera.frame(&self.project, true);
                self.set_status("Модель добавлена в проект");
            }
            None => {}
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context, theme: Theme) {
        self.open_window(ctx, theme);
        let previous = (
            self.settings.ruler_panel,
            self.settings.snap_panel,
            self.settings.ruler_pinned,
            self.settings.snap_pinned,
            self.dimensions.options,
        );
        let mut ruler_open = self.settings.ruler_panel;
        egui::Window::new("Линейка")
            .id(egui::Id::new("ruler-settings"))
            .open(&mut ruler_open)
            .movable(!self.settings.ruler_pinned)
            .default_width(238.)
            .show(ctx, |ui| {
                ui.checkbox(&mut self.settings.ruler_pinned, "Закрепить окно");
                self.dimensions.controls(ui);
                if ui
                    .toggle_value(&mut self.measure_mode, "Измерить расстояние между точками")
                    .changed()
                {
                    self.measure_start = None;
                    self.face_mode = false;
                    self.move_mode = false;
                }
            });
        self.settings.ruler_panel = ruler_open;
        let mut snaps_open = self.settings.snap_panel;
        egui::Window::new("Привязки")
            .id(egui::Id::new("snap-settings"))
            .open(&mut snaps_open)
            .movable(!self.settings.snap_pinned)
            .default_width(215.)
            .show(ctx, |ui| {
                ui.checkbox(&mut self.settings.snap_pinned, "Закрепить окно");
                self.snap_controls(ui, Theme::new(ui.visuals().dark_mode));
            });
        self.settings.snap_panel = snaps_open;
        if previous
            != (
                ruler_open,
                snaps_open,
                self.settings.ruler_pinned,
                self.settings.snap_pinned,
                self.dimensions.options,
            )
        {
            self.settings.dimensions = self.dimensions.options;
            self.settings_changed();
        }
        if self.show_models {
            let mut open = true;
            let ready = self.settings.model_path();
            egui::Window::new("Модели")
                .open(&mut open)
                .default_width(550.)
                .show(ctx, |ui| {
                    self.model_manager(ui, ready.as_deref());
                });
            self.show_models = open;
        }
        if let Some((path, label)) = self.model_removal.take() {
            let mut open = true;
            let mut remove = false;
            egui::Window::new("Удалить файл модели")
                .open(&mut open)
                .anchor(Align2::CENTER_CENTER, [0., 0.])
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.label(&label);
                    remove = ui.button("Удалить").clicked();
                });
            if remove {
                match std::fs::remove_file(&path) {
                    Ok(()) => {
                        if self.settings.model.as_ref() == Some(&path) {
                            self.settings.model = None;
                            self.settings_changed();
                        }
                        self.set_status("Файл модели удалён");
                    }
                    Err(err) => self.set_status(format!("Не удалось удалить модель: {err}")),
                }
            } else if open {
                self.model_removal = Some((path, label));
            }
        }
        if self.show_history {
            egui::Window::new("История операций")
                .open(&mut self.show_history)
                .default_width(360.)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(380.)
                        .show(ui, |ui| {
                            if self.project.operations.is_empty() {
                                ui.label("В проекте ещё нет записанных операций.");
                            }
                            for entry in self.project.operations.iter().rev() {
                                ui.label(entry);
                            }
                        });
                });
        }
        for mut tool in std::mem::take(&mut self.tool_windows) {
            let mut action = false;
            let mut open = true;
            let editable = self.active.is_none() && self.review.is_none();
            egui::Window::new(&tool.title)
                .id(egui::Id::new((&tool.name, &tool.title)))
                .open(&mut open)
                .movable(!tool.pinned)
                .default_width(290.)
                .show(ctx, |ui| {
                    ui.checkbox(&mut tool.pinned, "Закрепить окно");
                    ui.add_enabled_ui(editable, |ui| {
                        let palette = Theme::new(ui.visuals().dark_mode);
                        let ready = tool_panel::fields(ui, &mut tool, &self.project, palette);
                        action = ui
                            .add_enabled(
                                ready,
                                chrome::primary(
                                    if tool.review {
                                        "Показать результат"
                                    } else {
                                        "Применить"
                                    },
                                    palette,
                                ),
                            )
                            .clicked();
                    });
                });
            if action {
                self.preview(vec![command(&tool.name, tool.args.clone())], tool.review);
            }
            if open && (!action || tool.review) {
                self.tool_windows.push(tool);
            }
        }
        if let Some(mut dialog) = self.import.take() {
            match dialog.show(ctx, theme) {
                import_dialog::Choice::Pending => self.import = Some(dialog),
                import_dialog::Choice::Import => {
                    self.motion = None;
                    self.start(dialog.into_job(self.project.clone()), JobMode::Edit);
                }
                import_dialog::Choice::Cancel => {}
            }
        }
        if let Some((call, notes)) = self.export.take() {
            let mut go = false;
            let mut open = true;
            let mut discard_export = false;
            egui::Window::new("Проверка перед экспортом")
                .open(&mut open)
                .collapsible(false)
                .default_size([460., 305.])
                .min_size([344., 195.])
                .default_pos(ctx.screen_rect().center() - egui::vec2(240., 172.))
                .resizable(true)
                .frame(import_dialog::window_frame(theme))
                .show(ctx, |ui| {
                    let path = Path::new(call.args["path"].as_str().unwrap_or_default());
                    ui.add(egui::Label::new(RichText::new(import_dialog::label(path)).size(18.).strong()).truncate())
                        .on_hover_text(path.display().to_string());
                    ui.add_space(8.);
                    ui.weak("Сверьте габариты с рабочей областью принтера.");
                    egui::ScrollArea::vertical()
                        .max_height((ui.available_height() - 48.).max(64.))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.label(&notes);
                        });
                    ui.separator();
                    let mut cancel = false;
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        go = ui.add(chrome::primary("Экспортировать", theme)).clicked();
                        cancel = ui.button("Отмена").clicked();
                    });
                    if cancel { discard_export = true; }
                });
            if go {
                self.start(
                    Job::File {
                        project: self.project.clone(),
                        call,
                    },
                    JobMode::File,
                );
            } else if open && !discard_export {
                self.export = Some((call, notes));
            }
        }
        if self.review.is_some() {
            let mut open = true;
            let mut accept =
                !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Enter));
            let mut cancel = false;
            let mut make_changes = false;
            let mut replan = false;
            let preview = self.review.as_mut().unwrap();
            egui::Window::new("Предпросмотр")
                .open(&mut open)
                .anchor(Align2::LEFT_BOTTOM, [12., -48.])
                .default_width(320.)
                .show(ctx, |ui| {
                    if preview.preview.edited {
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut preview.show_before, true, "До операции");
                            ui.selectable_value(&mut preview.show_before, false, "Результат");
                        });
                    }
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
                        .and_then(|plan| serde_json::to_string(plan).ok())
                        .map(Refinement::Plan);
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
            egui::Window::new("Несохранённые изменения")
                .collapsible(false)
                .anchor(Align2::CENTER_CENTER, [0., 0.])
                .show(ctx, |ui| {
                    ui.label("Сохранить изменения текущего проекта?");
                    let palette = Theme::new(ui.visuals().dark_mode);
                    if ui
                        .add_enabled(
                            self.active.is_none(),
                            chrome::primary("Сохранить и продолжить", palette),
                        )
                        .clicked()
                    {
                        self.save_before_decision();
                    }
                    if ui.button("Остаться в проекте").clicked() {
                        self.decision = None;
                    }
                    if ui
                        .add_enabled(
                            self.active.is_none(),
                            egui::Button::new("Продолжить без сохранения"),
                        )
                        .clicked()
                    {
                        if let Some(decision) = self.decision.take() {
                            self.perform(decision);
                        }
                    }
                });
        }
        if self.file_info {
            egui::Window::new("Форматы файлов").open(&mut self.file_info).show(ctx,|ui|{
                ui.label("STL — бинарные и текстовые сетки, единицы задаются при импорте.");
                ui.label("OBJ — сетки, группы объектов и имена, единицы задаются при импорте.");
                ui.label("3MF — сетки, сборки, имена, единицы, расположение и базовые цвета объектов.");
                ui.label("glTF и GLB — геометрия, базовые материалы и текстуры, клипы с деформацией меша.");
                ui.label("FBX — иерархия, геометрия, клипы и слои анимации.");
                ui.label("USD и USDZ — полигоны, базовые текстуры, иерархия и скелетные клипы.");
                ui.label("PLY — полигональные сетки. ESX из Polycam — стены, проёмы и полы.");
                ui.label("Экспорт проекта — STL, OBJ или 3MF. Панель сканирования добавляет GLB, glTF и текстурированный PLY.");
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
            && self.export.is_none()
            && self.motion.is_none();
        if ctx.input(|i| i.viewport().close_requested())
            && !self.allow_close
            && (self.dirty || self.after_save.is_some())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.after_save.is_none() {
                self.decide(Decision::Close);
            }
        }
        if self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && self.motion.is_some() {
            self.motion = None;
        } else if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && self.cleanup_mesh.is_some() {
            self.cleanup_mesh = None;
        } else if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.live_edit.invalidate();
            self.knife = None;
            self.tool_windows.clear();
            self.import = None;
            self.show_open = false;
            self.export = None;
            self.review = None;
            self.plan_text = None;
            self.decision = None;
            self.model_removal = None;
            self.axis_drag = None;
            self.rotation_drag = None;
            self.moving = None;
            self.hole_mode = false;
            self.cut.placement = None;
            self.face_mode = false;
        }
        if self.cleanup_mesh.as_ref().is_some_and(|tool| {
            !self.first().and_then(|id| self.project.part(id).ok())
                .is_some_and(|part| tool.matches(part) && self.project.is_visible(part))
        }) {
            self.cleanup_mesh = None;
        }
        if enabled && !ctx.wants_keyboard_input() {
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Z)) {
                if ctx.input(|i| i.modifiers.shift) {
                    self.redo();
                } else {
                    self.undo();
                }
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Y)) {
                self.redo();
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S)) {
                self.save(ctx.input(|i| i.modifiers.shift));
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::O)) {
                self.choose_open(ctx);
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Delete)) && self.first().is_some() {
                if self.cleanup_mesh.is_some() {
                    self.apply_cleanup();
                } else if self.hole_mode && self.cut.selected_vertex.is_some() {
                    self.cut.remove_vertex();
                } else if !self.hole_mode && self.knife.is_none() {
                    self.delete_selection();
                }
            }
            if ctx.input(|i| i.key_pressed(egui::Key::F)) {
                self.camera.frame(&self.project, self.first().is_some());
            }
            if self.cleanup_mesh.is_none() && !self.hole_mode && self.knife.is_none() && self.first().is_some() {
                let pressed = |key| {
                    ctx.input(|i| !i.modifiers.command && !i.modifiers.alt && i.key_pressed(key))
                };
                if pressed(egui::Key::G) {
                    self.move_mode = !self.move_mode;
                    self.face_mode = false;
                    self.measure_mode = false;
                } else if pressed(egui::Key::R) {
                    self.properties = true;
                    self.move_mode = false;
                    self.face_mode = false;
                    self.measure_mode = false;
                } else if pressed(egui::Key::S) {
                    self.open_tool("scale_part", "Масштаб", true);
                }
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
                    let downloading = *mode == JobMode::Download;
                    let can_cancel = !matches!(mode, JobMode::File | JobMode::Save);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(progress);
                        if ui
                            .add_enabled(
                                can_cancel,
                                egui::Button::new(if downloading {
                                    "Пауза"
                                } else {
                                    "Отменить"
                                }),
                            )
                            .clicked()
                        {
                            self.active = None;
                            self.queued_files.clear();
                            self.set_status(if downloading {
                                "Загрузка приостановлена"
                            } else {
                                "Операция отменена"
                            });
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
            .exact_width(if narrow { 142. } else { 158. })
            .resizable(false)
            .frame(
                egui::Frame::none()
                    .fill(palette.panel)
                    .inner_margin(egui::Margin::symmetric(7., 8.)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().interact_size.y = 28.;
                ui.spacing_mut().item_spacing.y = 4.;
                ui.spacing_mut().button_padding.y = 3.;
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.tools(ui, palette, narrow, enabled);
                    });
            });
        if !self.welcome && if narrow { self.narrow_tree } else { self.tree } {
            egui::SidePanel::right("tree")
                .default_width(218.)
                .min_width(155.)
                .max_width((screen_width * 0.26).clamp(185., 350.))
                .resizable(true)
                .frame(egui::Frame::none().fill(palette.panel).inner_margin(12.))
                .show(ctx, |ui| {
                    ui.add_enabled_ui(enabled, |ui| self.tree_panel(ui));
                });
        }
        if !self.welcome && (self.properties || self.chat_open) {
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
                self.open(path, ctx);
            }
        }
        self.dialogs(ctx, palette);
        self.operation_panels(ctx, palette, enabled);
        self.market_panel(ctx, palette, enabled);
        if let Some(path) = self.scanner.show(
            ctx,
            palette,
            enabled && self.active.is_none(),
            self.renderer.as_ref(),
        ) {
            self.start(
                Job::Import {
                    project: self.project.clone(),
                    path,
                    scale: 1.,
                    center: true,
                    textures: import::TextureSources::default(),
                },
                JobMode::Edit,
            );
        }
        if let Some(mut editor) = self.texture_edit.take() {
            let (open, texture) = editor.show(ctx);
            if let Some(texture) = texture {
                let mut project = self.project.clone();
                if let Ok(part) = project.get(editor.id) {
                    if part
                        .render_texture()
                        .is_some_and(|old| std::sync::Arc::ptr_eq(old, &editor.original))
                    {
                        part.texture = Some(texture);
                        self.replace(project);
                        self.set_status("Текстура обновлена");
                    }
                }
            } else if open {
                self.texture_edit = Some(editor);
            }
        }
        let calls = if enabled
            && (self.hole_mode || self.knife.is_some())
            && (self.live_edit.visible || self.live_edit.commit)
        {
            let calls = if let Some(knife) = &self.knife {
                knife.call(&self.project).map(|call| vec![call])
            } else {
                self.cut_calls()
            };
            match calls {
                Ok(calls) => calls,
                Err(err) => {
                    if !err.is::<geometry::MissedCut>()
                        && (self.cut.placement.is_some() || self.knife.is_some())
                    {
                        self.set_status(format!("Вырез: {err:#}"));
                    }
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        if let Some(result) = self.live_edit.update(ctx, &self.project, calls) {
            self.cut.placement = None;
            if self.hole_mode && self.cut.mirror_mode == cut_tool::MirrorMode::Once {
                self.cut.mirror_plane = None;
            }
            self.accept_preview(result);
        }
    }
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let (Some(renderer), Some(gl)) = (&self.renderer, gl) {
            renderer.destroy(gl);
        }
    }
}

fn vector_fields(
    ui: &mut egui::Ui,
    label: &str,
    axes: [&str; 3],
    state: &mut Option<PositionInput>,
    id: u32,
    reference: V3,
    (scale, unit_label): (f32, &str),
    range: std::ops::RangeInclusive<f32>,
) -> Option<V3> {
    let field = state.get_or_insert(PositionInput {
        id,
        position: reference,
        values: reference,
    });
    if field.id != id || field.position != reference {
        *field = PositionInput {
            id,
            position: reference,
            values: reference,
        };
    }
    ui.label(label);
    let mut commit = false;
    ui.push_id(label, |ui| {
        ui.horizontal_wrapped(|ui| {
            for (axis, value) in axes.into_iter().zip(&mut field.values) {
                ui.push_id(axis, |ui| {
                    let color = match axis {
                        "X" => egui::Color32::from_rgb(206, 87, 86),
                        "Y" => egui::Color32::from_rgb(47, 152, 103),
                        _ => egui::Color32::from_rgb(83, 134, 222),
                    };
                    ui.colored_label(color, axis);
                    let mut scaled = *value / scale;
                    let response = ui
                        .add(
                            egui::DragValue::new(&mut scaled)
                                .range(*range.start() / scale..=*range.end() / scale)
                                .speed(0.2 / scale)
                                .custom_parser(|input| input.trim().replace(',', ".").parse().ok()),
                        )
                        .on_hover_text(format!("{unit_label} · тяните или нажмите для ввода"));
                    if response.changed() {
                        *value = scaled * scale;
                        commit |= !response.dragged();
                    }
                    commit |= response.drag_stopped();
                });
            }
            ui.weak(unit_label);
        });
    });
    (commit && field.values != reference).then_some(field.values)
}

fn length_field(
    ui: &mut egui::Ui,
    title: &str,
    mm: &mut f32,
    units: commands::Units,
    range: std::ops::RangeInclusive<f32>,
) -> bool {
    let scale = units.mm();
    let mut value = *mm / scale;
    let changed = ui
        .horizontal(|ui| {
            ui.label(title);
            ui.add(
                egui::DragValue::new(&mut value)
                    .range(*range.start() / scale..=*range.end() / scale)
                    .speed(0.2 / scale)
                    .suffix(format!(" {}", units.label()))
                    .custom_parser(|input| input.trim().replace(',', ".").parse().ok()),
            )
            .changed()
        })
        .inner;
    if changed {
        *mm = value * scale;
    }
    changed
}

fn format_cut_shape(shape: cut_tool::Shape) -> &'static str {
    use cut_tool::Shape::*;
    match shape {
        Circle => "Круг",
        Ellipse => "Эллипс",
        Square => "Квадрат",
        Rectangle => "Прямоугольник",
        Rounded => "Скруглённый прямоугольник",
        Polygon => "Контур по координатам",
    }
}

fn format_cut_depth(depth: cut_tool::Depth) -> &'static str {
    use cut_tool::Depth::*;
    match depth {
        Through => "Сквозной",
        Blind => "Заданная глубина",
        RemainingMm => "Остаток в единицах проекта",
        RemainingPercent => "Остаток в процентах",
        Next => "До следующей поверхности",
        Opposite => "До противоположной поверхности",
        Center => "От центра детали",
    }
}

fn model_active_marker(ui: &mut egui::Ui, active: bool) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(16., 18.), egui::Sense::hover());
    if active {
        let center = rect.center();
        ui.painter().add(egui::Shape::line(
            [
                egui::vec2(-5., 0.),
                egui::vec2(-1.5, 3.5),
                egui::vec2(5., -4.),
            ]
            .map(|offset| center + offset)
            .to_vec(),
            egui::Stroke::new(1.8_f32, ui.visuals().selection.stroke.color),
        ));
        response.on_hover_text("Активная модель");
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
        "major" => "Радиус до оси трубки, мм",
        "minor" => "Радиус трубки, мм",
        "segments" | "sides" => "Число сегментов",
        "keep_positive" => "Оставить сторону по нормали",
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
        "cut" => "Профиль",
        "angle" => "Поворот, °",
        "width" => "Ширина, мм",
        "radius" => "Радиус, мм",
        "size" => "Размер, мм",
        "overhang" => "Угол свеса от вертикали, °",
        "spacing" => "Шаг опор, мм",
        "from_model" => "Разрешить опоры от поверхности модели",
        _ => key,
    }
}
fn edit_value(ui: &mut egui::Ui, value: &mut Value, key: &str) {
    match value {
        Value::Object(fields) => {
            ui.vertical(|ui| {
                for (name, field) in fields {
                    ui.push_id(name, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(argument_label(name));
                            if name == "shape" {
                                ui.label(match field.as_str().unwrap_or_default() {
                                    "ellipse" => "Эллипс",
                                    "rectangle" => "Прямоугольник",
                                    "polygon" => "Контур",
                                    other => other,
                                });
                            } else {
                                edit_value(ui, field, name);
                            }
                        })
                    });
                }
            });
        }
        Value::Bool(flag) => {
            ui.checkbox(flag, "");
        }
        Value::Number(n)
            if matches!(
                key,
                "id" | "tool" | "index" | "count" | "ids" | "segments" | "sides"
            ) =>
        {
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
            if key == "depth" && ui.small_button("Сквозное").clicked() {
                *value = Value::Null;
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
        _ => {}
    }
}
