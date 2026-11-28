use crate::{
    commands::Project,
    model::{Mesh, TextureImage, TextureMap},
};
use anyhow::{ensure, Context, Result};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::Path,
    sync::Arc,
};

mod gltf_scene;

pub enum Asset {
    Gltf(gltf_scene::GltfScene),
    Fbx(ufbx::SceneRoot, HashMap<u32, Arc<TextureImage>>),
    Usd(super::usd::UsdScene),
}

#[derive(Clone)]
pub struct Clip {
    pub name: String,
    pub duration: f32,
    pub layers: Vec<String>,
}

fn fbx_error(error: ufbx::Error) -> anyhow::Error {
    anyhow::anyhow!("FBX: {}", error.description)
}

impl Asset {
    pub fn load(path: &Path) -> Result<Self> {
        Self::load_with_textures(path, &super::TextureSources::default())
    }

    pub fn load_with_textures(path: &Path, textures: &super::TextureSources) -> Result<Self> {
        ensure!(
            path.metadata()?.len() <= 256 * 1024 * 1024,
            "Файл превышает 256 МиБ"
        );
        let extension = super::extension(path);
        if matches!(extension.as_str(), "usd" | "usda" | "usdc" | "usdz") {
            return Ok(Self::Usd(super::usd::UsdScene::load(
                path,
                textures.clone(),
            )?));
        }
        if extension == "fbx" {
            let data = fs::read(path)?;
            let scene = ufbx::load_memory(
                &data,
                ufbx::LoadOpts {
                    ignore_embedded: false,
                    load_external_files: false,
                    target_axes: ufbx::CoordinateAxes::right_handed_z_up(),
                    target_unit_meters: 0.001,
                    node_depth_limit: 256,
                    ..Default::default()
                },
            )
            .map_err(fbx_error)?;
            let images = fbx_images(&scene, path, textures);
            return Ok(Self::Fbx(scene, images));
        }
        Ok(Self::Gltf(gltf_scene::GltfScene::load(path, textures)?))
    }

    pub fn clips(&self) -> Vec<Clip> {
        match self {
            Self::Gltf(scene) => scene.clips(),
            Self::Usd(scene) => scene.clips(),
            Self::Fbx(scene, _) => scene
                .anim_stacks
                .iter()
                .enumerate()
                .map(|(i, stack)| Clip {
                    name: if stack.element.name.is_empty() {
                        format!("Клип {}", i + 1)
                    } else {
                        stack.element.name.to_string()
                    },
                    duration: ((stack.time_end - stack.time_begin) as f32).max(0.),
                    layers: stack
                        .layers
                        .iter()
                        .map(|layer| layer.element.name.to_string())
                        .collect(),
                })
                .collect(),
        }
    }

    pub fn append(
        &self,
        project: &mut Project,
        name: &str,
        clip: Option<usize>,
        time: f32,
        layers: &[bool],
    ) -> Result<()> {
        let first = project.parts.len();
        match self {
            Self::Gltf(scene) => scene.append(project, name, clip, time)?,
            Self::Usd(scene) => scene.append(project, name, time)?,
            Self::Fbx(scene, images) => {
                if let Some(index) = clip {
                    let stack = scene
                        .anim_stacks
                        .get(index)
                        .context("Клип FBX отсутствует")?;
                    let selected: Vec<_> = stack
                        .layers
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| layers.get(*index).copied().unwrap_or(true))
                        .map(|(_, layer)| layer.element.typed_id)
                        .collect();
                    let overrides = (selected.len() < stack.layers.len() && !selected.is_empty())
                        .then(|| {
                            ufbx::create_anim(
                                scene,
                                ufbx::AnimOpts {
                                    layer_ids: selected.as_slice().into(),
                                    ..Default::default()
                                },
                            )
                            .map_err(fbx_error)
                        })
                        .transpose()?;
                    if selected.is_empty() && !stack.layers.is_empty() {
                        append_fbx(project, name, scene, images)?;
                    } else {
                        let anim = overrides.as_deref().unwrap_or(&stack.anim);
                        let time = (stack.time_begin + f64::from(time))
                            .clamp(stack.time_begin, stack.time_end.max(stack.time_begin));
                        let evaluated = ufbx::evaluate_scene(
                            scene,
                            anim,
                            time,
                            ufbx::EvaluateOpts {
                                evaluate_skinning: true,
                                ..Default::default()
                            },
                        )
                        .map_err(fbx_error)?;
                        append_fbx(project, name, &evaluated, images)?;
                    }
                } else {
                    append_fbx(project, name, scene, images)?;
                }
            }
        }
        ensure!(
            project.parts.len() > first,
            "В сцене нет полигональных моделей"
        );
        Ok(())
    }
}

fn base_texture(material: &ufbx::Material) -> Option<&ufbx::Texture> {
    material
        .pbr
        .base_color
        .texture
        .as_deref()
        .or(material.fbx.diffuse_color.texture.as_deref())
}

fn fbx_images(
    scene: &ufbx::Scene,
    path: &Path,
    textures: &super::TextureSources,
) -> HashMap<u32, Arc<TextureImage>> {
    let mut images = HashMap::new();
    let Ok(path) = fs::canonicalize(path) else {
        return images;
    };
    let Some(root) = path.parent() else {
        return images;
    };
    let mut bytes = 0usize;
    for material in scene.materials.iter() {
        let Some(texture) = base_texture(material) else {
            continue;
        };
        let id = texture.element.element_id;
        if images.contains_key(&id) {
            continue;
        }
        let file = texture
            .file_textures
            .get(0)
            .map(|file| &**file)
            .unwrap_or(texture);
        let relative = file.relative_filename.as_ref();
        let filename = file.filename.as_ref();
        let selected = textures
            .find(relative)
            .or_else(|| textures.find(filename))
            .or_else(|| {
                textures
                    .files
                    .first()
                    .filter(|_| scene.materials.len() == 1 && textures.files.len() == 1)
                    .cloned()
            });
        let local = [relative, filename].into_iter().find_map(|name| {
            let path = Path::new(name);
            super::local_reference(root, root, path)
                .or_else(|| super::local_reference(root, root, Path::new(path.file_name()?)))
        });
        let image = selected
            .as_deref()
            .and_then(super::texture_from_path)
            .or_else(|| {
                (!file.content.is_empty())
                    .then(|| TextureImage::read(&file.content).ok())
                    .flatten()
            })
            .or_else(|| local.as_deref().and_then(super::texture_from_path));
        if let Some(image) = image {
            if bytes + image.rgba.len() > 384 * 1024 * 1024 {
                continue;
            }
            bytes += image.rgba.len();
            images.insert(id, Arc::new(image));
        }
    }
    images
}

#[derive(Default)]
struct FbxFaces {
    triangles: Vec<crate::model::Tri>,
    uv: Vec<[[f32; 2]; 3]>,
    colors: crate::model::FaceColors,
}

fn append_fbx(
    project: &mut Project,
    name: &str,
    scene: &ufbx::Scene,
    images: &HashMap<u32, Arc<TextureImage>>,
) -> Result<()> {
    ensure!(scene.nodes.len() <= 20_000, "Слишком много объектов FBX");
    let assembly = project.add_group(name, None);
    let mut scratch = Vec::new();
    let mut triangles = 0usize;
    let mut groups = std::collections::HashMap::new();
    for node in scene.nodes.iter() {
        let parent = node
            .parent
            .as_ref()
            .and_then(|parent| groups.get(&parent.element.element_id))
            .copied()
            .unwrap_or(assembly);
        let title = if node.element.name.is_empty() {
            "Объект FBX"
        } else {
            node.element.name.as_ref()
        };
        let group = if !node.children.is_empty() && !node.is_root {
            let group = project.add_group(title, Some(parent));
            groups.insert(node.element.element_id, group);
            group
        } else {
            parent
        };
        let Some(source) = node.mesh.as_ref() else {
            continue;
        };
        if source.num_triangles == 0 {
            continue;
        }
        triangles = triangles.saturating_add(source.num_triangles);
        ensure!(triangles <= 2_000_000, "Слишком много треугольников FBX");
        scratch.resize(source.max_face_triangles * 3, 0);
        let skinned = &source.skinned_position;
        let positions = if skinned.exists {
            skinned
        } else {
            &source.vertex_position
        };
        let world = !skinned.exists || source.skinned_is_local;
        let flip = world && ufbx::matrix_determinant(&node.geometry_to_world) < 0.;
        let mut surfaces = BTreeMap::<u32, FbxFaces>::new();
        let get = |i: u32| {
            let point = ufbx::get_vertex_vec3(positions, i as usize);
            let point = if world {
                ufbx::transform_position(&node.geometry_to_world, point)
            } else {
                point
            };
            [point.x as f32, point.y as f32, point.z as f32]
        };
        for (index, &face) in source.faces.iter().enumerate() {
            let surface = surfaces
                .entry(source.face_material.get(index).copied().unwrap_or(0))
                .or_default();
            let count = ufbx::triangulate_face(&mut scratch, source, face) as usize;
            for face in scratch[..count * 3].chunks_exact(3) {
                let mut indices = [face[0], face[1], face[2]];
                if flip {
                    indices.swap(1, 2);
                }
                surface.triangles.push(indices.map(get));
                if source.vertex_uv.exists {
                    surface.uv.push(indices.map(|i| {
                        let uv = ufbx::get_vertex_vec2(&source.vertex_uv, i as usize);
                        [uv.x as f32, 1.0 - uv.y as f32]
                    }));
                }
                if source.vertex_color.exists {
                    surface.colors.push(indices.map(|i| {
                        let color = ufbx::get_vertex_vec4(&source.vertex_color, i as usize);
                        super::rgb([color.x as f32, color.y as f32, color.z as f32])
                    }));
                }
            }
        }
        let multiple = surfaces.len() > 1;
        let group = if multiple {
            project.add_group(title, Some(group))
        } else {
            group
        };
        for (index, surface) in surfaces {
            if surface.triangles.is_empty() {
                continue;
            }
            let material = node.materials.get(index as usize);
            let color = material.and_then(|material| {
                [&material.pbr.base_color, &material.fbx.diffuse_color]
                    .into_iter()
                    .find(|base| base.has_value)
                    .map(|base| {
                        [base.value_vec4.x, base.value_vec4.y, base.value_vec4.z]
                            .map(|v| (v.clamp(0., 1.).powf(1. / 2.2) * 255.) as u8)
                    })
            });
            let label = if multiple {
                material.map_or(title, |mat| mat.element.name.as_ref())
            } else {
                title
            };
            super::insert(
                project,
                label,
                Mesh {
                    tris: surface.triangles,
                },
                Some(group),
                color,
            )?;
            let part = project.parts.last_mut().unwrap();
            if !surface.uv.is_empty() {
                if let Some(image) = material
                    .and_then(|mat| base_texture(mat))
                    .and_then(|tex| images.get(&tex.element.element_id))
                {
                    part.texture = Some(Arc::new(TextureMap {
                        image: image.clone(),
                        faces: surface.uv,
                    }));
                }
            }
            if !surface.colors.is_empty() {
                part.face_colors = Some(Arc::new(surface.colors));
            }
        }
    }
    Ok(())
}
