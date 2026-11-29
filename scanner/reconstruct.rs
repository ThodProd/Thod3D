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
    fn mesh_budget(self, faces: usize) -> usize {
        match self {
            Self::Fast => faces.saturating_mul(35).div_ceil(100).min(300_000),
            Self::Balanced => faces.saturating_mul(65).div_ceil(100).min(600_000),
            Self::Fine => faces.min(950_000),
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
        .join("scanner-engines")
        .join(CACHE_NAME)
}

pub(super) fn engine() -> Option<PathBuf> {
    let data = crate::project_file::data_dir();
    let selected = fs::read(data.join("scanner-engines/selected.json"))
        .ok()
        .and_then(|value| serde_json::from_slice::<PathBuf>(&value).ok());
    selected
        .filter(|path| is_engine(path))
        .or_else(|| portable_engine(&installed()))
        .or_else(|| portable_engine(&data.join("cache").join(CACHE_NAME)))
        .or_else(|| {
            let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
                .join("ThodHUB/Data/thod3d");
            portable_engine(&local.join("scanner-engines").join(CACHE_NAME))
                .or_else(|| portable_engine(&local.join("cache").join(CACHE_NAME)))
        })
        .or_else(|| {
            let search = std::env::var_os("PATH")?;
            std::env::split_paths(&search)
                .map(|dir| dir.join("colmap.exe"))
                .find(|path| is_engine(path))
        })
}

fn is_engine(path: &Path) -> bool {
    path.is_absolute()
        && path.file_name().is_some_and(|name| name.eq_ignore_ascii_case("colmap.exe"))
        && path.is_file()
}

fn portable_engine(folder: &Path) -> Option<PathBuf> {
    let marked = fs::read_to_string(folder.join("engine.relative")).ok();
    let path = marked.as_deref()
        .map(str::trim)
        .filter(|value| Path::new(value).components().all(|c| matches!(c, std::path::Component::Normal(_))))
        .into_iter()
        .chain(["bin/colmap.exe", "colmap.exe"])
        .map(|relative| folder.join(relative))
        .find(|path| is_engine(path));
    path
}

pub(super) fn remember_engine(path: &Path) -> Result<()> {
    ensure!(is_engine(path), "Выберите существующий файл colmap.exe");
    let folder = crate::project_file::data_dir().join("scanner-engines");
    fs::create_dir_all(&folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(&folder)?;
    serde_json::to_writer(&mut temp, path)?;
    temp.persist(folder.join("selected.json"))?;
    Ok(())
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
                "Загрузка COLMAP · {}/{}",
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
    let staged = tempfile::Builder::new().prefix("colmap-").tempdir_in(parent)?;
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
    let path = if target.exists() {
        if let Some(path) = engine() {
            return Ok(path);
        }
        staged.keep().join(exe)
    } else {
        if let Err(error) = fs::rename(staged.path(), &target) {
            return engine().with_context(|| format!("Не удалось сохранить проверенный COLMAP: {error}"));
        }
        target.join(exe)
    };
    remember_engine(&path)?;
    Ok(path)
}

pub(super) struct Job {
    pub folder: PathBuf,
    pub source_photos: Vec<PathBuf>,
    pub source_videos: Vec<PathBuf>,
    pub engine: PathBuf,
    pub ffmpeg: Option<PathBuf>,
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

    pub fn rebuild(
        self,
        source: PathBuf,
        send: Sender<Event>,
        ctx: eframe::egui::Context,
        cancelled: Arc<AtomicBool>,
    ) {
        std::thread::spawn(move || {
            let status = |text| notify(&send, &ctx, Event::Status(text));
            let result = (|| {
                let work = tempfile::Builder::new().prefix("reconstruction-").tempdir_in(&self.folder)?.keep();
                self.finish_mesh(&source.join("scene/dense"), &work, self.mesher.args().1, &status, &cancelled)
                    .with_context(|| format!("Журнал: {}", work.join("colmap.log").display()))
            })().map_err(|e| format!("{e:#}"));
            notify(&send, &ctx, Event::Finished(result));
        });
    }

    fn run(&self, status: &impl Fn(String), cancelled: &AtomicBool) -> Result<PathBuf> {
        let work = tempfile::Builder::new()
            .prefix("reconstruction-")
            .tempdir_in(&self.folder)?
            .keep();
        let photos = work.join("images");
        let workspace = work.join("scene");
        let log = work.join("colmap.log");
        fs::create_dir_all(&photos)?;
        fs::create_dir_all(&workspace)?;
        status("Подготовка исходных фотографий…".into());
        for (index, photo) in self.source_photos.iter().enumerate() {
            ensure!(!cancelled.load(Ordering::Acquire), "Обработка отменена");
            let ext = photo.extension().and_then(|ext| ext.to_str()).unwrap_or_default();
            ensure!(["jpg", "jpeg", "png"].iter().any(|v| ext.eq_ignore_ascii_case(v)), "Поддерживаются фото JPEG и PNG");
            let target = photos.join(format!("photo-{index:04}.{ext}"));
            if fs::hard_link(photo, &target).is_err() {
                fs::copy(photo, &target)?;
            }
        }
        let mut count = self.source_photos.len();
        if !self.source_videos.is_empty() {
            let ffmpeg = self.ffmpeg.as_deref().filter(|path| path.is_file())
                .context("FFmpeg отсутствует в папке программы. Обновите Thod3D через хаб.")?;
            for (index, video) in self.source_videos.iter().enumerate() {
                count += extract_frames(ffmpeg, video, &work, &photos, index, self.quality, status, cancelled)?;
            }
        }
        ensure!(count >= super::server::MIN_PHOTOS,
            "Подготовлено {count} кадров. Нужно хотя бы {} разных ракурсов. Добавьте фото или снимите объект при хорошем свете, плавно двигаясь вокруг него.",
            super::server::MIN_PHOTOS);
        status(format!("Подготовлено {count} кадров для COLMAP"));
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
                // Exhaustive matching stays local. COLMAP's VIDEO preset downloads a vocabulary tree.
                "--data_type",
                "INDIVIDUAL",
                "--mesher",
                mesher,
                "--dense",
                "1",
                "--use_gpu",
                "1",
            ]);
        let automatic = run(
            &mut command,
            &log,
            cancelled,
            status,
            "Восстановление положения камер, облака точек и сетки",
        );
        let dense = workspace.join("dense");
        ensure!(!cancelled.load(Ordering::Acquire), "Обработка отменена");
        if !dense.is_dir() { automatic?; }
        self.finish_mesh(&dense, &work, mesh_name, status, cancelled).with_context(|| {
            format!("COLMAP · {count} кадров. Журнал: {}", log.display())
        })
    }

    fn finish_mesh(
        &self,
        dense: &Path,
        work: &Path,
        mesh_name: &str,
        status: &impl Fn(String),
        cancelled: &AtomicBool,
    ) -> Result<PathBuf> {
        let log = work.join("colmap.log");
        let mut models = fs::read_dir(dense)
            .context("COLMAP не сопоставил ракурсы. Снимите объект с перекрытием соседних кадров")?
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path())
            .filter(|dir| dir.is_dir())
            .collect::<Vec<_>>();
        let alternate = if mesh_name == "meshed-delaunay.ply" { "meshed-poisson.ply" } else { "meshed-delaunay.ply" };
        let find = |name| models.iter().map(|dir| dir.join(name))
            .filter_map(|path| ply_counts(&path).and_then(|(_, faces)| (faces > 0).then_some((faces, path))))
            .max_by_key(|(faces, _)| *faces)
            .map(|(_, path)| path);
        let mesh = find(mesh_name).or_else(|| find(alternate));
        let (mesh, reconstruction) = if let Some(mesh) = mesh {
            let folder = mesh.parent().context("Нет папки поверхности")?.to_owned();
            (mesh, folder)
        } else {
            models.sort_by_cached_key(|dir| std::cmp::Reverse(ply_counts(&dir.join("fused.ply")).map_or(0, |(points, _)| points)));
            let mut fallback = None;
            for reconstruction in models.iter().take(3) {
                let cloud = reconstruction.join("fused.ply");
                if !ply_counts(&cloud).is_some_and(|(points, _)| points >= 20) { continue; }
                let recovered = work.join("recovered.ply");
                let mut command = self.command("poisson_mesher");
                command.arg("--input_path").arg(&cloud).arg("--output_path").arg(&recovered)
                    .args(["--PoissonMeshing.trim", "0", "--PoissonMeshing.depth", "9"]);
                let mesh = run(&mut command, &log, cancelled, status, "Восстановление поверхности из облака точек");
                ensure!(!cancelled.load(Ordering::Acquire), "Обработка отменена");
                if mesh.is_ok() && ply_counts(&recovered).is_some_and(|(_, faces)| faces > 0) {
                    fallback = Some((recovered, reconstruction.clone()));
                    break;
                }
            }
            fallback.context("Облако точек слишком разрежено для поверхности. Снимите объект ближе и с большим перекрытием ракурсов")?
        };
        let (vertices, faces) = ply_counts(&mesh).context("Не удалось прочитать сетку скана")?;
        let target = self.quality.mesh_budget(faces).max(faces.min(16));
        let mut source = mesh;
        if faces > target || vertices > 1_500_000 {
            let mut simplified = None;
            for goal in [target, target / 2] {
            let reduced = work.join(format!("reduced-{goal}.ply"));
            let mut command = self.command("mesh_simplifier");
            command
                .arg("--input_path")
                .arg(&source)
                .arg("--output_path")
                .arg(&reduced)
                .arg("--MeshSimplification.target_face_ratio")
                .arg(format!("{:.9}", goal.max(1) as f64 / faces as f64));
            let reduced_ok = run(&mut command, &log, cancelled, status, "Оптимизация сетки");
            ensure!(!cancelled.load(Ordering::Acquire), "Обработка отменена");
            if reduced_ok.is_ok() && usable_mesh(&reduced) {
                simplified = Some(reduced);
                break;
            }
            }
            source = simplified.or_else(|| usable_mesh(&source).then_some(source))
                .context("Не удалось упростить сетку для редактора. Исходная поверхность сохранена в папке скана")?;
        }
        for (folder, scale, visibility) in [("result", "1", "3"), ("result-retry", "0.5", "1")] {
            let textured = work.join(folder);
            let mut command = self.command("mesh_texturer");
            command.arg("--workspace_path").arg(&reconstruction)
                .arg("--input_path").arg(&source).arg("--output_path").arg(&textured)
                .args(["--MeshTextureMapping.texture_scale_factor", scale, "--MeshTextureMapping.min_visible_vertices", visibility]);
            let result = run(&mut command, &log, cancelled, status, "UV-развёртка и проекция фотографий");
            ensure!(!cancelled.load(Ordering::Acquire), "Обработка отменена");
            let output = textured.join("mesh.ply");
            if result.is_ok() && usable_mesh(&output)
                && image::ImageReader::open(textured.join("texture.png")).ok().and_then(|reader| reader.into_dimensions().ok()).is_some()
            {
                return Ok(output);
            }
        }
        let output = work.join("mesh.ply");
        fs::copy(source, &output)?;
        Ok(output)
    }

    fn command(&self, name: &str) -> Command {
        let mut command = crate::process::hidden(&self.engine);
        if let Some(cwd) = self.engine.parent() {
            command.current_dir(cwd);
        }
        command.arg(name);
        command
    }
}

fn usable_mesh(path: &Path) -> bool {
    ply_counts(path).is_some_and(|(vertices, faces)| (1..=1_500_000).contains(&vertices) && (1..=1_100_000).contains(&faces))
}

fn ply_counts(path: &Path) -> Option<(usize, usize)> {
    use std::io::{BufRead, BufReader};
    let mut reader = BufReader::new(fs::File::open(path).ok()?.take(64 * 1024));
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    if line.trim() != "ply" { return None; }
    let mut vertices = 0;
    let mut faces = 0;
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 { return None; }
        let row = line.trim();
        if row == "end_header" { return Some((vertices, faces)); }
        if let Some(count) = row.strip_prefix("element vertex ") { vertices = count.parse().ok()?; }
        if let Some(count) = row.strip_prefix("element face ") { faces = count.parse().ok()?; }
    }
}

fn extract_frames(
    ffmpeg: &Path,
    video: &Path,
    work: &Path,
    output: &Path,
    index: usize,
    quality: Quality,
    status: &impl Fn(String),
    cancelled: &AtomicBool,
) -> Result<usize> {
    const FORMATS: &str = "mov,matroska,webm,avi,mpegts,mpeg,flv,asf";
    let source = fs::metadata(video)?;
    ensure!(source.is_file() && (1..=512 * 1024 * 1024).contains(&source.len()),
        "Выберите непустое видео до 512 МиБ");
    let probe_log = work.join(format!("video-{index}-probe.log"));
    let mut probe = crate::process::hidden(&ffmpeg.with_file_name("ffprobe.exe"));
    probe.args([
        "-v", "error", "-protocol_whitelist", "file", "-format_whitelist", FORMATS,
        "-select_streams", "v:0", "-show_entries", "stream=duration:format=duration",
        "-of", "default=noprint_wrappers=1:nokey=1", "-i",
    ]).arg(video);
    run(&mut probe, &probe_log, cancelled, status, "Чтение исходного видео на ПК")
        .context("Не удалось прочитать видео. Поддерживаются MP4, MOV, WebM и MKV")?;
    let duration = fs::read_to_string(&probe_log)?.lines()
        .filter_map(|line| line.trim().parse::<f64>().ok())
        .find(|value| value.is_finite() && *value > 0.);
    ensure!(!duration.is_some_and(|seconds| seconds > 180.5), "Выберите видео до 3 минут. Обычно достаточно 25–45 секунд.");
    let fps = duration.map_or(2., |seconds| (120. / seconds).clamp(0.65, 8.));
    let size = match quality {
        Quality::Fast => 1280,
        Quality::Balanced => 1920,
        Quality::Fine => 2560,
    };
    let samples = tempfile::tempdir_in(work)?;
    let mut decode = crate::process::hidden(ffmpeg);
    decode.args([
        "-hide_banner", "-nostdin", "-v", "error", "-filter_threads", "2", "-threads", "4",
        "-protocol_whitelist", "file", "-format_whitelist", FORMATS, "-i",
    ]).arg(video)
        .args(["-map", "0:V:0", "-an", "-sn", "-dn", "-t", "180", "-frames:v", "121", "-vf"])
        .arg(format!("fps={fps:.5},scale=w='min(iw,{size})':h='min(ih,{size})':force_original_aspect_ratio=decrease"))
        .args(["-c:v", "mjpeg", "-threads", "2", "-q:v", "2", "-stats", "-stats_period", "0.5"])
        .arg(samples.path().join("%05d.jpg"));
    run(&mut decode, &work.join(format!("video-{index}-decode.log")), cancelled, status, "Извлечение кадров из видео на ПК")?;

    let mut files = fs::read_dir(samples.path())?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.sort_unstable();
    status(format!("Отбор разных ракурсов · {} кадров из видео", files.len()));
    let group = if files.len() >= 30 { 2 } else { 1 };
    let mut previous: Option<image::GrayImage> = None;
    let mut count = 0;
    let groups = files.len().div_ceil(group);
    for (index, candidates) in files.chunks(group).enumerate() {
        if index % 4 == 0 {
            status(format!("Отбор кадров · {index}/{groups}"));
        }
        ensure!(!cancelled.load(Ordering::Acquire), "Обработка отменена");
        let mut best = None;
        for path in candidates {
            let preview = image::open(path)?
                .resize_exact(80, 60, image::imageops::FilterType::Triangle)
                .into_luma8();
            let pixels = preview.as_raw();
            let sum: u32 = pixels.iter().map(|&pixel| u32::from(pixel)).sum();
            if sum < pixels.len() as u32 * 6 {
                continue;
            }
            if let Some(previous) = &previous {
                let distance: u32 = pixels.iter().zip(previous.as_raw())
                    .map(|(&a, &b)| u32::from(a.abs_diff(b))).sum();
                if distance < pixels.len() as u32 {
                    continue;
                }
            }
            let mut sharpness = 0;
            for y in 1..59 {
                for x in 1..79 {
                    let at = y * 80 + x;
                    let edge = 4 * i32::from(pixels[at])
                        - [at - 1, at + 1, at - 80, at + 80]
                            .into_iter().map(|i| i32::from(pixels[i])).sum::<i32>();
                    sharpness += i64::from(edge * edge);
                }
            }
            if best.as_ref().is_none_or(|(_, _, score)| sharpness > *score) {
                best = Some((path, preview, sharpness));
            }
        }
        if let Some((path, preview, _)) = best {
            fs::rename(path, output.join(format!("video-{index:02}-{count:04}.jpg")))?;
            previous = Some(preview);
            count += 1;
        }
    }
    Ok(count)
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
                "Этап «{label}» завершился с ошибкой {result}. Журнал: {}",
                log.display()
            );
            return Ok(());
        }
        if let Ok(line) = progress_line(log, &mut seen) {
            if let Some(line) = line {
                status(line);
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
            .find_map(super::progress::colmap_status));
    }
    Ok(None)
}

fn cancel(process: &mut Child) {
    #[cfg(windows)]
    let _ = crate::process::hidden(Path::new("taskkill.exe"))
        .args(["/PID", &process.id().to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = process.kill();
    let _ = process.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_quality_caps_dense_meshes_before_texturing() {
        assert_eq!(Quality::Balanced.mesh_budget(3_483_992), 600_000);
        assert_eq!(Quality::Fine.mesh_budget(3_483_992), 950_000);
        assert_eq!(Quality::Fast.mesh_budget(3_483_992), 300_000);
        assert_eq!(Quality::Balanced.mesh_budget(20_000), 13_000);
    }

    #[test]
    #[ignore = "requires the recovered dense PLY fixture"]
    fn optimized_photo_scan_can_be_applied_with_texture() -> Result<()> {
        let file = PathBuf::from(std::env::var_os("THOD3D_TEST_OPTIMIZED_SCAN").context("Missing PLY")?);
        let (_, faces) = ply_counts(&file).context("Missing face count")?;
        assert_eq!(faces, 599_942);
        assert!(usable_mesh(&file));
        let mut project = crate::commands::Project::default();
        crate::import::import(&mut project, &file, 1.)?;
        assert_eq!(project.parts[0].mesh.tris.len(), faces);
        assert!(project.parts[0].render_texture().is_some());
        Ok(())
    }

    #[test]
    #[ignore = "requires COLMAP and a dense workspace with an empty Poisson result"]
    fn recovers_the_surface_before_texturing_when_poisson_trim_cleared_the_mesh() -> Result<()> {
        let dense = PathBuf::from(std::env::var_os("THOD3D_TEST_RECOVER_SCAN").context("Missing dense scan fixture")?);
        let engine = PathBuf::from(std::env::var_os("THOD3D_TEST_COLMAP").context("Missing COLMAP")?);
        let folder = tempfile::tempdir()?;
        let job = Job { folder: folder.path().to_owned(), source_photos: vec![], source_videos: vec![],
            engine, ffmpeg: None, quality: Quality::Balanced, mesher: Mesher::Poisson };
        let recovered = job.finish_mesh(&dense, folder.path(), "meshed-poisson.ply", &|step| println!("{step}"), &AtomicBool::new(false))?;
        assert!(ply_counts(&recovered).is_some_and(|(_, faces)| faces > 0));
        let mut project = crate::commands::Project::default();
        crate::import::import(&mut project, &recovered, 1.)?;
        assert!(project.parts[0].render_texture().is_some());
        Ok(())
    }

    #[test]
    #[ignore = "requires packaged FFmpeg and a real video fixture"]
    fn extracts_video_frames_on_pc() -> Result<()> {
        let ffmpeg = PathBuf::from(std::env::var_os("THOD3D_TEST_FFMPEG").context("FFmpeg fixture")?);
        let video = PathBuf::from(std::env::var_os("THOD3D_TEST_SCAN_VIDEO").context("Video fixture")?);
        let folder = tempfile::tempdir()?;
        let output = folder.path().join("selected");
        fs::create_dir(&output)?;
        let count = extract_frames(&ffmpeg, &video, folder.path(), &output, 0, Quality::Fast,
            &|message| println!("{message}"), &AtomicBool::new(false))?;
        println!("Selected {count} distinct frames");
        assert!(count >= crate::scanner::server::MIN_PHOTOS);
        assert_eq!(fs::read_dir(output)?.count(), count);
        Ok(())
    }

    #[test]
    #[ignore = "requires CUDA COLMAP, FFmpeg and a photogrammetry video fixture"]
    fn reconstructs_mesh_and_texture_from_video() -> Result<()> {
        let from_env = |name| -> Result<PathBuf> {
            Ok(PathBuf::from(std::env::var_os(name).with_context(|| format!("Missing {name}"))?))
        };
        let work = tempfile::tempdir()?;
        let job = Job {
            folder: work.path().to_owned(),
            source_photos: Vec::new(),
            source_videos: vec![from_env("THOD3D_TEST_RECONSTRUCT_VIDEO")?],
            engine: from_env("THOD3D_TEST_COLMAP")?,
            ffmpeg: Some(from_env("THOD3D_TEST_FFMPEG")?),
            quality: Quality::Fast,
            mesher: Mesher::Poisson,
        };
        let mesh = job.run(&|message| println!("{message}"), &AtomicBool::new(false))
            .inspect_err(|_| { eprintln!("Workspace: {}", work.path().display()); })?;
        let mut project = crate::commands::Project::default();
        crate::import::import(&mut project, &mesh, 1.)?;
        assert!(!project.parts[0].mesh.tris.is_empty());
        assert!(project.parts[0].render_texture().is_some());
        Ok(())
    }
}
