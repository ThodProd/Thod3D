use crate::{
    commands::Project,
    model::{Mesh, TextureImage, TextureMap},
};
use anyhow::{Context, Result};
use std::{collections::HashMap, fs, io::BufReader, path::Path, sync::Arc};

pub(super) fn read(
    project: &mut Project,
    path: &Path,
    title: &str,
    scale: f32,
    textures: &super::TextureSources,
) -> Result<()> {
    let root = fs::canonicalize(path)?
        .parent()
        .context("Нет папки модели OBJ")?
        .to_owned();
    let mut stream = BufReader::new(fs::File::open(path)?);
    let options = tobj::LoadOptions {
        triangulate: true,
        single_index: true,
        ignore_points: true,
        ignore_lines: true,
        ..Default::default()
    };
    let (objects, materials) = tobj::load_obj_buf(&mut stream, &options, |mtl| {
        let Some(path) = super::local_reference(&root, &root, mtl) else {
            return Ok((Vec::new(), Default::default()));
        };
        if path
            .metadata()
            .is_ok_and(|file| file.len() > 4 * 1024 * 1024)
        {
            return Ok((Vec::new(), Default::default()));
        }
        let (mut materials, names) = tobj::load_mtl(&path)?;
        let directory = path.parent().unwrap_or(&root);
        for material in &mut materials {
            material.diffuse_texture = material
                .diffuse_texture
                .as_ref()
                .and_then(|texture| {
                    textures
                        .find(texture)
                        .or_else(|| super::local_reference(&root, directory, Path::new(texture)))
                })
                .map(|path| path.to_string_lossy().into_owned());
        }
        Ok((materials, names))
    })?;
    let materials = materials.unwrap_or_default();
    let group = (objects.len() > 1).then(|| project.add_group(title, None));
    let mut images = HashMap::<&str, Option<Arc<TextureImage>>>::new();
    let mut memory = 0;
    for object in objects {
        let mesh = object.mesh;
        let vertices: Vec<_> = mesh
            .positions
            .chunks_exact(3)
            .map(|v| [v[0] * scale, v[1] * scale, v[2] * scale])
            .collect();
        let texture = mesh
            .material_id
            .and_then(|id| materials.get(id))
            .and_then(|material| material.diffuse_texture.as_deref())
            .or_else(|| {
                textures
                    .files
                    .first()
                    .filter(|_| textures.files.len() == 1)
                    .and_then(|path| path.to_str())
            });
        let image = texture
            .and_then(|path| {
                images
                    .entry(path)
                    .or_insert_with(|| {
                        super::texture_from_path(Path::new(path))
                            .filter(|image| {
                                memory += image.rgba.len();
                                memory <= 384 * 1024 * 1024
                            })
                            .map(Arc::new)
                    })
                    .clone()
            })
            .filter(|_| mesh.texcoords.len() == vertices.len() * 2);
        let with_colors = mesh.vertex_color.len() == vertices.len() * 3;
        let mut tris = Vec::new();
        let mut coordinates = Vec::new();
        let mut colors = Vec::new();
        for corners in mesh.indices.chunks_exact(3) {
            let [a, b, c] = [
                corners[0] as usize,
                corners[1] as usize,
                corners[2] as usize,
            ];
            let get = |index: usize| {
                vertices
                    .get(index)
                    .copied()
                    .context("Неверный индекс в OBJ")
            };
            tris.push([get(a)?, get(b)?, get(c)?]);
            if image.is_some() {
                coordinates.push(
                    [a, b, c].map(|i| [mesh.texcoords[i * 2], 1. - mesh.texcoords[i * 2 + 1]]),
                );
            }
            if with_colors {
                colors.push([a, b, c].map(|i| {
                    super::rgb([
                        mesh.vertex_color[3 * i],
                        mesh.vertex_color[3 * i + 1],
                        mesh.vertex_color[3 * i + 2],
                    ])
                }));
            }
        }
        if tris.is_empty() {
            continue;
        }
        let color = mesh
            .material_id
            .and_then(|id| materials.get(id))
            .and_then(|material| material.diffuse)
            .map(super::rgb);
        let name = if object.name.is_empty() {
            title
        } else {
            &object.name
        };
        super::insert(project, name, Mesh { tris }, group, color)?;
        let part = project.parts.last_mut().unwrap();
        if let Some(image) = image {
            part.texture = Some(Arc::new(TextureMap {
                image,
                faces: coordinates,
            }));
        }
        if with_colors {
            part.face_colors = Some(Arc::new(colors));
        }
    }
    Ok(())
}
