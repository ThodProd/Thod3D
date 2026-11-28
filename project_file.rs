use crate::commands::Project;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
struct Document<T> {
    schema: u32,
    project: T,
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("THODHUB_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("ThodHUB/Data/thod3d"))
        })
        .unwrap_or_else(|| std::env::temp_dir().join("Thod3D"))
}

pub fn save(path: &Path, project: &Project) -> Result<()> {
    let folder = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    let schema = if project.parts.iter().any(|part| {
        part.holes
            .iter()
            .any(|hole| hole.profile.as_ref().is_some_and(|cut| cut.pull.is_some()))
    }) {
        3
    } else if project.parts.iter().any(|part| {
        matches!(
            part.kind,
            crate::model::Kind::Torus { .. }
                | crate::model::Kind::Sphere {
                    segments: Some(_),
                    ..
                }
        ) || part
            .holes
            .iter()
            .any(|hole| hole.profile.is_some() || !hole.enabled)
    }) {
        2
    } else {
        1
    };
    serde_json::to_writer(temp.as_file_mut(), &Document { schema, project })?;
    temp.as_file().sync_all()?;
    temp.persist(path)
        .context("Не удалось заменить файл проекта")?;
    Ok(())
}

pub fn load(path: &Path) -> Result<Project> {
    let mut raw: serde_json::Value =
        serde_json::from_reader(std::io::BufReader::new(fs::File::open(path)?))?;
    if let Some(schema) = raw.get("schema") {
        ensure!(
            matches!(schema.as_u64(), Some(1 | 2 | 3)),
            "Эта версия формата проекта не поддерживается"
        );
        raw = raw
            .get_mut("project")
            .context("В файле нет проекта")?
            .take();
    }
    let project: Project = serde_json::from_value(raw)?;
    project.validate()?;
    Ok(project)
}
