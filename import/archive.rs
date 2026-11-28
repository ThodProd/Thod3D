use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub(super) fn unpack(path: &Path) -> Result<PathBuf> {
    let mut stream = fs::File::open(path)?;
    let mut sha = Sha256::new();
    std::io::copy(&mut stream, &mut sha)?;
    let cache = crate::project_file::data_dir().join("cache/model-archives");
    fs::create_dir_all(&cache)?;
    let destination = cache.join(format!("{:x}", sha.finalize()));
    if let Some(path) = existing_model(&destination) {
        return Ok(path);
    }
    let mut zip = zip::ZipArchive::new(fs::File::open(path)?)?;
    ensure!(zip.len() <= 4096, "В архиве слишком много файлов");
    let temp = tempfile::tempdir_in(cache)?;
    let mut remaining = 768_u64 * 1024 * 1024;
    let mut models = Vec::new();
    for index in 0..zip.len() {
        let file = zip.by_index(index)?;
        let relative = file
            .enclosed_name()
            .context("Небезопасный путь в архиве модели")?
            .to_owned();
        ensure!(
            relative.components().all(|part| match part {
                std::path::Component::Normal(name) => name.to_str().is_some_and(safe_name),
                _ => false,
            }) && !file
                .unix_mode()
                .is_some_and(|mode| mode & 0o170000 == 0o120000),
            "Архив модели содержит неподдерживаемый путь или ссылку"
        );
        let path = temp.path().join(&relative);
        if file.is_dir() {
            fs::create_dir_all(path)?;
            continue;
        }
        let expected = file.size();
        remaining = remaining
            .checked_sub(expected)
            .context("Архив модели превышает 768 МиБ")?;
        fs::create_dir_all(path.parent().context("Нет папки для распаковки")?)?;
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let amount = std::io::copy(&mut file.take(expected + 1), &mut output)?;
        ensure!(amount == expected, "Размер файла в архиве не совпал");
        if super::is_model_file(&relative) && expected <= 256 * 1024 * 1024 {
            models.push(relative);
        }
    }
    let priorities = [
        "glb", "gltf", "fbx", "3mf", "usdz", "usd", "obj", "stl", "ply", "usda", "usdc", "esx",
    ];
    models.sort_by_key(|path| {
        (
            priorities
                .iter()
                .position(|ext| *ext == super::extension(path))
                .unwrap_or(usize::MAX),
            path.clone(),
        )
    });
    let model = models
        .first()
        .context("В ZIP нет поддерживаемой 3D-модели")?;
    fs::write(
        temp.path().join(".thod3d-model"),
        model.to_str().context("Имя модели не читается")?,
    )?;
    match fs::rename(temp.path(), &destination) {
        Ok(()) => Ok(destination.join(model)),
        Err(error) => existing_model(&destination).ok_or_else(|| error.into()),
    }
}

fn existing_model(folder: &Path) -> Option<PathBuf> {
    let name = fs::read_to_string(folder.join(".thod3d-model")).ok()?;
    let path = fs::canonicalize(folder.join(name)).ok()?;
    (path.starts_with(fs::canonicalize(folder).ok()?)
        && path.is_file()
        && super::is_model_file(&path))
    .then_some(path)
}

fn safe_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|c| c.is_control() || ":<>|\"?*\\/".contains(c))
        && !["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str())
        && !stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
}
