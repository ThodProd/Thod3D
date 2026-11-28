use crate::{
    commands::Project,
    model::{Mesh, TextureImage, TextureMap, V3},
};
use anyhow::{bail, ensure, Context, Result};
use ply_rs::{
    parser::Parser,
    ply::{DefaultElement, Property},
};
use std::{
    fs::{self, File},
    io::BufReader,
    path::{Component, Path},
    sync::Arc,
};

pub(super) fn read(project: &mut Project, path: &Path, name: &str, scale: f32) -> Result<()> {
    let mut stream = BufReader::new(File::open(path)?);
    let parser = Parser::<DefaultElement>::new();
    let header = parser.read_header(&mut stream)?;
    let expected = header
        .elements
        .get("vertex")
        .context("В PLY отсутствуют вершины")?
        .count;
    ensure!(
        expected <= 2_000_000
            && header
                .elements
                .get("face")
                .is_some_and(|face| face.count <= 2_000_000),
        "Для импорта PLY нужна полигональная сетка не более чем из 2 млн граней"
    );
    ensure!(
        header
            .elements
            .values()
            .all(|element| element.count <= 2_000_000),
        "Слишком много элементов PLY"
    );
    let texture = header
        .comments
        .iter()
        .find_map(|line| line.strip_prefix("TextureFile "))
        .and_then(|name| {
            let relative = Path::new(name.trim());
            if !relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
            {
                return None;
            }
            let base = fs::canonicalize(path.parent().unwrap_or(Path::new("."))).ok()?;
            let image = fs::canonicalize(base.join(relative)).ok()?;
            if !image.starts_with(&base) || image.metadata().ok()?.len() > 64 * 1024 * 1024 {
                return None;
            }
            TextureImage::read(&fs::read(&image).ok()?)
                .ok()
                .map(Arc::new)
        });
    let data = parser.read_payload(&mut stream, &header)?;
    let vertex_colors = texture
        .is_none()
        .then(|| {
            data.get("vertex")?
                .iter()
                .map(|point| {
                    let channel = |short, full| match point.get(full).or_else(|| point.get(short)) {
                        Some(Property::UChar(value)) => Some(*value),
                        Some(Property::UShort(value)) => Some((value >> 8) as u8),
                        Some(Property::Float(value)) => Some((value.clamp(0., 1.) * 255.) as u8),
                        _ => None,
                    };
                    Some([
                        channel("r", "red")?,
                        channel("g", "green")?,
                        channel("b", "blue")?,
                    ])
                })
                .collect::<Option<Vec<_>>>()
        })
        .flatten();
    let vertices = data
        .get("vertex")
        .context("Нет вершин PLY")?
        .iter()
        .map(|point| {
            let coordinate = |key| match point.get(key) {
                Some(Property::Float(v)) => Ok(*v * scale),
                Some(Property::Double(v)) => Ok(*v as f32 * scale),
                Some(Property::Int(v)) => Ok(*v as f32 * scale),
                _ => bail!("Некорректная координата PLY"),
            };
            anyhow::Ok([coordinate("x")?, coordinate("y")?, coordinate("z")?])
        })
        .collect::<Result<Vec<V3>>>()?;
    let mut tris = Vec::new();
    let mut uvs = Vec::new();
    let mut face_colors = Vec::new();
    for face in data
        .get("face")
        .context("PLY содержит только облако точек")?
    {
        let indices: Vec<usize> = match face
            .get("vertex_indices")
            .or_else(|| face.get("vertex_index"))
        {
            Some(Property::ListInt(v)) => v.iter().map(|i| *i as usize).collect(),
            Some(Property::ListUInt(v)) => v.iter().map(|i| *i as usize).collect(),
            Some(Property::ListUShort(v)) => v.iter().map(|i| *i as usize).collect(),
            Some(Property::ListUChar(v)) => v.iter().map(|i| *i as usize).collect(),
            _ => bail!("Неизвестное описание граней PLY"),
        };
        if indices.len() < 3 {
            continue;
        }
        let polygon = indices
            .iter()
            .map(|&i| vertices.get(i).copied().context("Индекс PLY вне диапазона"))
            .collect::<Result<Vec<_>>>()?;
        let triangles = super::triangulate_face(&polygon)?;
        if texture.is_some() {
            let uv = match face.get("texcoord") {
                Some(Property::ListFloat(list))
                    if list.len() == polygon.len() * 2 && list.iter().all(|v| v.is_finite()) =>
                {
                    Some(list)
                }
                _ => None,
            };
            for face in &triangles {
                uvs.push(face.map(|point| {
                    uv.and_then(|uv| {
                        polygon
                            .iter()
                            .position(|p| *p == point)
                            .map(|index| [uv[index * 2], 1. - uv[index * 2 + 1]])
                    })
                    .unwrap_or([0.; 2])
                }));
            }
        }
        if let Some(colors) = &vertex_colors {
            for face in &triangles {
                face_colors.push(face.map(|point| {
                    colors[indices[polygon.iter().position(|p| *p == point).unwrap_or(0)]]
                }));
            }
        }
        tris.extend(triangles);
        ensure!(tris.len() <= 2_000_000, "Слишком много треугольников PLY");
    }
    super::insert(project, name, Mesh { tris }, None, None)?;
    if let Some(image) = texture.filter(|_| !uvs.is_empty()) {
        project.parts.last_mut().unwrap().texture =
            Some(Arc::new(TextureMap { image, faces: uvs }));
    }
    if vertex_colors.is_some() {
        project.parts.last_mut().unwrap().face_colors = Some(Arc::new(face_colors));
    }
    Ok(())
}
