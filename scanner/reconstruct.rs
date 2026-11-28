use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
        Arc,
    },
    time::Duration,
};

const COLMAP_URL: &str =
    "https://github.com/colmap/colmap/releases/download/4.2.1/colmap-x64-windows-cuda.zip";
const COLMAP_SIZE: u64 = 414_666_626;
const COLMAP_SHA256: &str = "e9c5cbd84c2ea986d2e970a2473fc2d2e6b34a2cdcf5d3df2765c319a63af881";
const CACHE_NAME: &str = "colmap-4.2.1-cuda";

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Quality {
    Fast,
    #[default]
    Balanced,
    Fine,
}

impl Quality {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fast => "Быстро",
            Self::Balanced => "Сбалансировано",
            Self::Fine => "Детально",
        }
    }
    fn arg(self) -> &'static str {
        match self {
            Self::Fast => "LOW",
            Self::Balanced => "MEDIUM",
            Self::Fine => "HIGH",
        }
    }
    fn face_ratio(self) -> &'static str {
        match self {
            Self::Fast => "0.35",
            Self::Balanced => "0.65",
            Self::Fine => "1",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum Mesher {
    #[default]
    Poisson,
    Delaunay,
}

impl Mesher {
    pub fn label(self) -> &'static str {
        match self {
            Self::Poisson => "Пуассон",
            Self::Delaunay => "Делоне",
        }
    }
    fn args(self) -> (&'static str, &'static str) {
        match self {
            Self::Poisson => ("POISSON", "meshed-poisson.ply"),
            Self::Delaunay => ("DELAUNAY", "meshed-delaunay.ply"),
        }
    }
}

pub(super) enum Event {
    Status(String),
    Installed(Result<PathBuf, String>),
    Finished(Result<PathBuf, String>),
}

fn notify(send: &Sender<Event>, ctx: &eframe::egui::Context, event: Event) {
    let _ = send.send(event);
    ctx.request_repaint();
}

fn installed() -> PathBuf {
    crate::project_file::data_dir()
        .join("cache")
        .join(CACHE_NAME)
}

pub(super) fn engine() -> Option<PathBuf> {
    let marker = fs::read_to_string(installed().join("engine.relative")).ok()?;
    let path = installed().join(marker.trim());
    (path.is_file()
        && path.starts_with(installed())
        && path.file_name().and_then(|n| n.to_str()) == Some("colmap.exe"))
    .then_some(path)
}

pub(super) fn install(send: Sender<Event>, ctx: eframe::egui::Context, cancelled: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let status = |text| notify(&send, &ctx, Event::Status(text));
        let result = prepare_engine(&status, &cancelled).map_err(|e| format!("{e:#}"));
        notify(&send, &ctx, Event::Installed(result));
    });
}

fn prepare_engine(status: &impl Fn(String), cancelled: &AtomicBool) -> Result<PathBuf> {
    if let Some(path) = engine() {
        return Ok(path);
    }
    let target = installed();
    let parent = target.parent().context("Нет папки движка")?;
    fs::create_dir_all(parent)?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(1800)))
        .timeout_recv_body(Some(Duration::from_secs(1600)))
        .build()
        .into();
    let mut response = agent
        .get(COLMAP_URL)
        .header("User-Agent", "Thod3D")
        .call()?;
    let mut zip = tempfile::NamedTempFile::new_in(parent)?;
    let mut reader = response.body_mut().as_reader().take(COLMAP_SIZE + 1);
    let mut sha = Sha256::new();
    let mut block = vec![0; 128 * 1024];
    let mut total = 0;
    let mut reported = 0;
    loop {
        ensure!(!cancelled.load(Ordering::Acquire), "Установка отменена");
        let count = reader.read(&mut block)?;
        if count == 0 {
            break;
        }
        zip.write_all(&block[..count])?;
        sha.update(&block[..count]);
        total += count as u64;
        if total - reported >= 4 * 1024 * 1024 {
            reported = total;
            status(format!(
                "COLMAP · {} из {} МиБ",
                total / 1048576,
                COLMAP_SIZE / 1048576
            ));
        }
    }
    ensure!(
        total == COLMAP_SIZE && format!("{:x}", sha.finalize()) == COLMAP_SHA256,
        "Скачанный COLMAP не прошёл проверку SHA-256"
    );
    status("Проверка и распаковка COLMAP…".into());
    let staged = tempfile::tempdir_in(parent)?;
    let mut archive = zip::ZipArchive::new(zip.reopen()?)?;
    ensure!(archive.len() <= 20_000, "Слишком много файлов COLMAP");
    let mut remaining = 2_200_000_000u64;
    let mut exe = None;
    for index in 0..archive.len() {
        ensure!(!cancelled.load(Ordering::Acquire), "Установка отменена");
        let entry = archive.by_index(index)?;
        let relative = entry
            .enclosed_name()
            .context("Повреждённый путь в ZIP COLMAP")?
            .to_owned();
        let path = staged.path().join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&path)?;
            continue;
        }
        let length = entry.size();
        ensure!(
            !entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000),
            "Ссылка в архиве COLMAP"
        );
        remaining = remaining
            .checked_sub(length)
            .context("Пакет COLMAP слишком большой")?;
        fs::create_dir_all(path.parent().context("Путь файла COLMAP повреждён")?)?;
        let mut output = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)?;
        let copied = std::io::copy(&mut entry.take(length + 1), &mut output)?;
        ensure!(copied == length, "Размер файла COLMAP не совпал");
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("colmap.exe"))
        {
            exe = Some(relative);
        }
    }
    let exe = exe.context("В архиве COLMAP нет исполняемого файла")?;
    fs::write(
        staged.path().join("engine.relative"),
        exe.to_str().context("Неверный путь к COLMAP")?,
    )?;
    fs::rename(staged.path(), &target)
        .context("Не удалось переместить проверенный движок в кэш")?;
    Ok(target.join(exe))
}

pub(super) struct Job {
    pub folder: PathBuf,
    pub source_photos: Vec<PathBuf>,
    pub engine: PathBuf,
    pub quality: Quality,
    pub mesher: Mesher,
}

impl Job {
    pub fn start(
        self,
        send: Sender<Event>,
        ctx: eframe::egui::Context,
        cancelled: Arc<AtomicBool>,
    ) {
        std::thread::spawn(move || {
            let status = |text| notify(&send, &ctx, Event::Status(text));
            let result = self.run(&status, &cancelled).map_err(|e| format!("{e:#}"));
            notify(&send, &ctx, Event::Finished(result));
        });
    }

    fn run(&self, status: &impl Fn(String), cancelled: &AtomicBool) -> Result<PathBuf> {
        ensure!(
            self.source_photos.len() >= 12,
            "Требуется не менее 12 фотографий"
        );
        let work = tempfile::Builder::new()
            .prefix("reconstruction-")
            .tempdir_in(&self.folder)?
            .keep();
        let photos = work.join("images");
        let workspace = work.join("scene");
        let textured = work.join("result");
        let log = work.join("colmap.log");
        fs::create_dir_all(&photos)?;
        fs::create_dir_all(&workspace)?;
        status("Подготовка исходных фотографий…".into());
        for photo in &self.source_photos {
            ensure!(!cancelled.load(Ordering::Acquire), "Обработка отменена");
            let target = photos.join(photo.file_name().context("Кадр без имени")?);
            if fs::hard_link(photo, &target).is_err() {
                fs::copy(photo, &target)?;
            }
        }
        let (mesher, mesh_name) = self.mesher.args();
        let mut command = self.command("automatic_reconstructor");
        command
            .arg("--image_path")
            .arg(&photos)
            .arg("--workspace_path")
            .arg(&workspace)
            .args([
                "--quality",
                self.quality.arg(),
                "--mesher",
                mesher,
                "--dense",
                "1",
                "--use_gpu",
                "1",
            ]);
        run(
            &mut command,
            &log,
            cancelled,
            status,
            "Восстановление положения камер, облака точек и сетки",
        )?;
        let dense = workspace.join("dense");
        let mut models = fs::read_dir(&dense)?
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path().join(mesh_name))
            .filter(|p| p.is_file())
            .collect::<Vec<_>>();
        models.sort_by_key(|p| p.metadata().map_or(0, |m| m.len()));
        let mesh = models.pop().with_context(|| {
            format!("COLMAP не построил поверхность. Журнал: {}", log.display())
        })?;
        let source = if self.quality != Quality::Fine {
            let reduced = work.join("reduced.ply");
            let mut command = self.command("mesh_simplifier");
            command
                .arg("--input_path")
                .arg(&mesh)
                .arg("--output_path")
                .arg(&reduced)
                .args([
                    "--MeshSimplification.target_face_ratio",
                    self.quality.face_ratio(),
                ]);
            run(&mut command, &log, cancelled, status, "Оптимизация сетки")?;
            reduced
        } else {
            mesh.clone()
        };
        let mut command = self.command("mesh_texturer");
        command
            .arg("--workspace_path")
            .arg(mesh.parent().context("Нет папки поверхности")?)
            .arg("--input_path")
            .arg(&source)
            .arg("--output_path")
            .arg(&textured);
        run(
            &mut command,
            &log,
            cancelled,
            status,
            "UV-развёртка и проекция фотографий",
        )?;
        let output = textured.join("mesh.ply");
        ensure!(
            output.is_file() && textured.join("texture.png").is_file(),
            "COLMAP не сохранил сетку и текстуру"
        );
        Ok(output)
    }

    fn command(&self, name: &str) -> Command {
        let mut command = crate::worker::hidden(&self.engine);
        if let Some(cwd) = self.engine.parent() {
            command.current_dir(cwd);
        }
        command.arg(name);
        command
    }
}

fn run(
    command: &mut Command,
    log: &Path,
    cancelled: &AtomicBool,
    status: &impl Fn(String),
    label: &str,
) -> Result<()> {
    ensure!(!cancelled.load(Ordering::Acquire), "Обработка отменена");
    status(label.into());
    let out = fs::OpenOptions::new().create(true).append(true).open(log)?;
    let start = out.metadata()?.len();
    let mut process = command
        .stdout(Stdio::from(out.try_clone()?))
        .stderr(Stdio::from(out))
        .spawn()?;
    let mut seen = start;
    loop {
        if cancelled.load(Ordering::Acquire) {
            cancel(&mut process);
            bail!("Обработка отменена");
        }
        if let Some(result) = process.try_wait()? {
            ensure!(
                result.success(),
                "COLMAP завершился с ошибкой {result}. Журнал: {}",
                log.display()
            );
            return Ok(());
        }
        if let Ok(line) = progress_line(log, &mut seen) {
            if let Some(line) = line {
                status(format!("{label} · {line}"));
            }
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

fn progress_line(path: &Path, seen: &mut u64) -> Result<Option<String>> {
    use std::io::{Seek, SeekFrom};
    let mut file = fs::File::open(path)?;
    let end = file.metadata()?.len();
    if end <= *seen {
        return Ok(None);
    }
    file.seek(SeekFrom::Start((*seen).max(end.saturating_sub(4096))))?;
    let mut buffer = Vec::new();
    file.take(4096).read_to_end(&mut buffer)?;
    if let Some(index) = buffer.iter().rposition(|b| *b == b'\n') {
        *seen = end - (buffer.len() - index - 1) as u64;
        let text = String::from_utf8_lossy(&buffer[..index]);
        return Ok(text
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map(|line| line.trim().chars().take(140).collect()));
    }
    Ok(None)
}

fn cancel(process: &mut Child) {
    #[cfg(windows)]
    let _ = crate::worker::hidden(Path::new("taskkill.exe"))
        .args(["/PID", &process.id().to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = process.kill();
    let _ = process.wait();
}
