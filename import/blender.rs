use anyhow::{bail, ensure, Context, Result};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

fn setting() -> PathBuf {
    crate::project_file::data_dir().join("blender-path.txt")
}

fn is_blender(path: &Path) -> bool {
    path.is_absolute()
        && path.is_file()
        && path.file_name().is_some_and(|name| {
            name.eq_ignore_ascii_case("blender.exe") || name.eq_ignore_ascii_case("blender")
        })
}

pub fn remember(path: &Path) -> Result<()> {
    ensure!(is_blender(path), "Выберите установленный blender.exe");
    let path = path.to_str().context("Путь к Blender не читается")?;
    let target = setting();
    let folder = target
        .parent()
        .context("Папка настроек Blender не найдена")?;
    fs::create_dir_all(folder)?;
    let file = tempfile::NamedTempFile::new_in(folder)?;
    fs::write(file.path(), path)?;
    file.persist(target)?;
    Ok(())
}

pub fn locate() -> Option<PathBuf> {
    let selected = fs::read_to_string(setting()).ok().map(PathBuf::from);
    for candidate in [
        selected,
        std::env::var_os("THOD3D_BLENDER").map(PathBuf::from),
    ]
    .into_iter()
    .flatten()
    {
        if is_blender(&candidate) {
            return Some(candidate);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        if let Some(found) = std::env::split_paths(&path)
            .map(|folder| {
                folder.join(if cfg!(windows) {
                    "blender.exe"
                } else {
                    "blender"
                })
            })
            .find(|candidate| is_blender(candidate))
        {
            return Some(found);
        }
    }
    #[cfg(windows)]
    {
        use winreg::{enums::HKEY_CLASSES_ROOT, RegKey};
        for class in ["blendfile", "Applications\\blender.exe"] {
            if let Some(command) = RegKey::predef(HKEY_CLASSES_ROOT)
                .open_subkey(format!(r"{class}\shell\open\command"))
                .ok()
                .and_then(|key| key.get_value::<String, _>("").ok())
            {
                if let Some(exe) = command
                    .strip_prefix('"')
                    .and_then(|value| value.split_once('"'))
                {
                    let path = PathBuf::from(exe.0);
                    if is_blender(&path) {
                        return Some(path);
                    }
                }
            }
        }
        let mut installed = Vec::new();
        for root in ["ProgramFiles", "ProgramW6432"] {
            if let Some(root) = std::env::var_os(root) {
                let root = PathBuf::from(root).join("Blender Foundation");
                if let Ok(entries) = fs::read_dir(root) {
                    installed.extend(
                        entries
                            .flatten()
                            .map(|entry| entry.path().join("blender.exe")),
                    );
                }
            }
        }
        installed.sort_unstable();
        return installed
            .into_iter()
            .rev()
            .find(|candidate| is_blender(candidate));
    }
    #[cfg(not(windows))]
    None
}

pub(super) fn convert(input: &Path) -> Result<PathBuf> {
    let exe =
        locate().context("Для этого формата нужен Blender. Укажите blender.exe в окне импорта")?;
    let cache = crate::project_file::data_dir().join("cache/blender-imports");
    fs::create_dir_all(&cache)?;
    let folder = tempfile::Builder::new()
        .prefix("model-")
        .tempdir_in(&cache)?;
    let script = folder.path().join("import.py");
    let log = folder.path().join("blender.log");
    let output = folder.path().join("model.glb");
    fs::write(&script, include_str!("blender_import.py"))?;
    let output_log = fs::File::create(&log)?;
    let input = std::path::absolute(input)?;
    let mut child = crate::process::hidden(&exe)
        .args([
            "--background",
            "--disable-autoexec",
            "--python-exit-code",
            "7",
            "--python",
        ])
        .arg(&script)
        .arg("--")
        .arg(&input)
        .arg(&output)
        .stdin(Stdio::null())
        .stdout(Stdio::from(output_log.try_clone()?))
        .stderr(Stdio::from(output_log))
        .spawn()
        .context("Не удалось запустить Blender")?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(150) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Blender не завершил импорт за 150 секунд");
        }
        std::thread::sleep(Duration::from_millis(120));
    };
    if !status.success() || !output.is_file() {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = fs::File::open(&log)?;
        file.seek(SeekFrom::Start(file.metadata()?.len().saturating_sub(4096)))?;
        let mut bytes = Vec::new();
        file.take(4096).read_to_end(&mut bytes)?;
        let tail = String::from_utf8_lossy(&bytes);
        let message = tail
            .lines()
            .rev()
            .find_map(|line| line.split_once("THOD3D: ").map(|(_, message)| message));
        bail!(
            "Blender не смог импортировать файл. {}",
            message.unwrap_or("Проверьте формат и доступность расширения в Blender.")
        );
    }
    ensure!(
        output.metadata()?.len() <= 256 * 1024 * 1024,
        "Результат Blender превышает 256 МиБ"
    );
    let _ = fs::remove_file(script);
    let _ = fs::remove_file(log);
    Ok(folder.keep().join("model.glb"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires Blender and model fixtures"]
    fn blender_formats_import_to_editable_meshes_and_preserve_supported_clips() -> Result<()> {
        let fixture = PathBuf::from(
            std::env::var_os("THOD3D_TEST_BLENDER_FILES").context("Missing Blender fixtures")?,
        );
        for (file, animated) in [
            ("animated.blend", true),
            ("cube.abc", false),
            ("cube.dae", false),
            ("curve.svg", false),
            ("motion.bvh", true),
        ] {
            let mut project = crate::commands::Project::default();
            crate::import::import(&mut project, &fixture.join(file), 1.)
                .with_context(|| file.to_owned())?;
            anyhow::ensure!(
                project.parts.iter().any(|part| !part.mesh.tris.is_empty()),
                "{file} produced no geometry"
            );
            if animated {
                assert!(
                    project
                        .parts
                        .iter()
                        .any(|part| part.has_animation == Some(true)),
                    "{file} lost its animation"
                );
            }
        }
        Ok(())
    }
}
