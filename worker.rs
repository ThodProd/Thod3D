use crate::{
    ai,
    commands::{self, Call, Effect, Project},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufReader, BufWriter},
    path::{Path, PathBuf},
    process::{Child, Stdio},
};

#[derive(Serialize, Deserialize)]
pub enum Job {
    Preview {
        project: Project,
        calls: Vec<Call>,
    },
    LivePreview {
        project: Project,
        calls: Vec<Call>,
    },
    Infer {
        project: Project,
        model: PathBuf,
        prompt: String,
    },
    Download {
        model: crate::model_catalog::Model,
    },
    CatalogPreview {
        entry: crate::marketplace::Entry,
        scale: f32,
    },
    File {
        project: Project,
        call: Call,
    },
    CheckExport {
        project: Project,
        call: Call,
    },
    Open {
        path: PathBuf,
    },
    Save {
        project: Project,
        path: PathBuf,
    },
    Import {
        project: Project,
        path: PathBuf,
        scale: f32,
        center: bool,
        #[serde(default)]
        textures: crate::import::TextureSources,
    },
    Autosave {
        project: Project,
        target: PathBuf,
    },
}
#[derive(Serialize, Deserialize)]
pub struct Preview {
    pub project: Project,
    pub notes: Vec<String>,
    pub edited: bool,
    pub selection_changed: bool,
    pub files: Vec<Call>,
}
#[derive(Serialize, Deserialize)]
pub enum Output {
    Preview(Preview),
    LivePreview(Option<Preview>),
    Inferred(ai::Plan, Preview),
    Model(PathBuf),
    CatalogModel(Project, PathBuf),
    Note(String),
    ExportCheck(Call, String),
    Open(Project, PathBuf),
    Saved(PathBuf),
    Imported(Preview, PathBuf),
    Autosaved,
}
pub fn live_preview(project: Project, calls: &[Call], progress: &Path) -> Result<Option<Preview>> {
    match preview(project, calls, progress) {
        Err(err) if err.is::<crate::geometry::MissedCut>() => Ok(None),
        result => result.map(Some),
    }
}

pub fn preview(mut project: Project, calls: &[Call], progress: &Path) -> Result<Preview> {
    ensure!(calls.len() <= 256, "В последовательности больше 256 команд");
    let mut result = Preview {
        project: Project::default(),
        notes: Vec::new(),
        edited: false,
        selection_changed: false,
        files: Vec::new(),
    };
    let mut deferred = false;
    for (i, call) in calls.iter().enumerate() {
        match ai::allowed(call)? {
            Effect::File => {
                deferred = true;
                result.notes.push(format!(
                    "После подтверждения: {} → {}",
                    call.name, call.args["path"]
                ));
                result.files.push(call.clone());
            }
            effect => {
                ensure!(
                    !deferred,
                    "Файловые команды должны идти после правок и проверок"
                );
                let progress_text = match (call.name.as_str(), call.args["path"].as_str()) {
                    ("import", Some(path)) if crate::import::uses_blender(Path::new(path)) => "Импорт геометрии через Blender…".into(),
                    _ => format!("Операция {} из {} · {}", i + 1, calls.len(), call.name),
                };
                let _ = fs::write(progress, progress_text);
                let note = commands::call(&mut project, call)
                    .with_context(|| format!("{}: ошибка команды {}", i + 1, call.name))?;
                result.notes.push(note);
                result.edited |= effect == Effect::Edit;
                result.selection_changed |= effect == Effect::Selection;
            }
        }
    }
    result.project = project;
    Ok(result)
}
pub fn run(dir: &Path) -> Result<()> {
    let input = BufReader::new(fs::File::open(dir.join("job.json"))?);
    let progress = dir.join("progress.txt");
    let result = (|| -> Result<Output> {
        match serde_json::from_reader(input)? {
            Job::Preview { project, calls } => {
                Ok(Output::Preview(preview(project, &calls, &progress)?))
            }
            Job::LivePreview { project, calls } => Ok(Output::LivePreview(live_preview(
                project, &calls, &progress,
            )?)),
            Job::Infer {
                project,
                model,
                prompt,
            } => {
                let plan = ai::plan(&model, &project, &prompt, &progress)?;
                let output = preview(project, &plan.commands, &progress)?;
                Ok(Output::Inferred(plan, output))
            }
            Job::Download { model } => Ok(Output::Model(ai::download(model, &progress)?)),
            Job::CatalogPreview { entry, scale } => {
                let (project, path) = crate::marketplace::prepare(&entry, scale, &progress)?;
                Ok(Output::CatalogModel(project, path))
            }
            Job::File { mut project, call } => {
                ensure!(
                    commands::effect(&call.name)? == Effect::File,
                    "Ожидалась файловая команда"
                );
                Ok(Output::Note(commands::call(&mut project, &call)?))
            }
            Job::CheckExport { mut project, call } => {
                let _ = fs::write(&progress, "Проверка геометрии перед экспортом");
                let validation = Call {
                    name: "validate_for_print".into(),
                    args: serde_json::json!({"ids": call.args["ids"]}),
                };
                Ok(Output::ExportCheck(
                    call,
                    commands::call(&mut project, &validation)?,
                ))
            }
            Job::Open { path } => Ok(Output::Open(crate::project_file::load(&path)?, path)),
            Job::Save { project, path } => {
                crate::project_file::save(&path, &project)?;
                Ok(Output::Saved(path))
            }
            Job::Import {
                project,
                path,
                scale,
                center,
                textures,
            } => {
                let call = Call {
                    name: "import".into(),
                    args: serde_json::json!({"path":path,"scale":scale,"center":center,"textures":textures}),
                };
                Ok(Output::Imported(
                    preview(project, &[call], &progress)?,
                    path,
                ))
            }
            Job::Autosave { project, target } => {
                crate::project_file::save(&target, &project)?;
                Ok(Output::Autosaved)
            }
        }
    })()
    .map_err(|e| format!("{e:#}"));
    serde_json::to_writer(
        BufWriter::new(fs::File::create(dir.join("result.json"))?),
        &result,
    )?;
    if result.is_err() && dir.join("progress.llama.log").exists() {
        let logs = crate::project_file::data_dir().join("logs");
        let _ = fs::create_dir_all(&logs);
        let _ = fs::copy(dir.join("progress.llama.log"), logs.join("llama.log"));
    }
    Ok(())
}

pub struct Process {
    dir: tempfile::TempDir,
    child: Child,
    reading: Option<std::sync::mpsc::Receiver<Result<Result<Output, String>>>>,
}
impl Process {
    pub fn start(job: Job) -> Result<Self> {
        let cache = crate::project_file::data_dir().join("runtime");
        fs::create_dir_all(&cache)?;
        let dir = tempfile::tempdir_in(&cache)?;
        serde_json::to_writer(
            BufWriter::new(fs::File::create(dir.path().join("job.json"))?),
            &job,
        )?;
        let child = crate::process::hidden(&std::env::current_exe()?)
            .arg("--worker")
            .arg(dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(dir.path().join("error.log"))?)
            .spawn()?;
        Ok(Self {
            dir,
            child,
            reading: None,
        })
    }
    pub fn progress(&self) -> String {
        if self.reading.is_some() {
            return "Загрузка результата…".into();
        }
        fs::read_to_string(self.dir.path().join("progress.txt"))
            .unwrap_or_else(|_| "Подготовка…".into())
    }
    pub fn poll(&mut self) -> Result<Option<Result<Output, String>>> {
        if let Some(reader) = &self.reading {
            return match reader.try_recv() {
                Ok(result) => result.map(Some),
                Err(std::sync::mpsc::TryRecvError::Empty) => Ok(None),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    anyhow::bail!("Чтение результата прервалось")
                }
            };
        }
        let Some(exit) = self.child.try_wait()? else {
            return Ok(None);
        };
        let error = || fs::read_to_string(self.dir.path().join("error.log")).unwrap_or_default();
        ensure!(
            exit.success(),
            "Рабочий процесс завершился: {exit}. {}",
            error()
        );
        let reader = BufReader::new(fs::File::open(self.dir.path().join("result.json"))?);
        let (send, receive) = std::sync::mpsc::channel();
        self.reading = Some(receive);
        std::thread::spawn(move || {
            let _ = send.send(
                serde_json::from_reader(reader)
                    .context("Не удалось прочитать результат рабочего процесса"),
            );
        });
        Ok(None)
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            #[cfg(windows)]
            {
                let taskkill = std::env::var_os("SystemRoot")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("C:/Windows"))
                    .join("System32/taskkill.exe");
                let _ = crate::process::hidden(&taskkill)
                    .args(["/PID", &self.child.id().to_string(), "/T", "/F"])
                    .output();
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
