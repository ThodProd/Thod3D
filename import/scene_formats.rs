use crate::{commands::Project, model::Mesh};
use anyhow::{ensure, Context, Result};
use std::{fs, path::Path};

mod gltf_scene;

pub enum Asset {
    Gltf(gltf_scene::GltfScene),
    Fbx(ufbx::SceneRoot),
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
        ensure!(
            path.metadata()?.len() <= 256 * 1024 * 1024,
            "Файл превышает 256 МиБ"
        );
        if super::extension(path) == "fbx" {
            let data = fs::read(path)?;
            return Ok(Self::Fbx(
                ufbx::load_memory(
                    &data,
                    ufbx::LoadOpts {
                        ignore_embedded: true,
                        load_external_files: false,
                        target_axes: ufbx::CoordinateAxes::right_handed_z_up(),
                        target_unit_meters: 0.001,
                        node_depth_limit: 256,
                        ..Default::default()
                    },
                )
                .map_err(fbx_error)?,
            ));
        }
        Ok(Self::Gltf(gltf_scene::GltfScene::load(path)?))
    }

    pub fn clips(&self) -> Vec<Clip> {
        match self {
            Self::Gltf(scene) => scene.clips(),
            Self::Fbx(scene) => scene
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
            Self::Fbx(scene) => {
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
                        append_fbx(project, name, scene)?;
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
                        append_fbx(project, name, &evaluated)?;
                    }
                } else {
                    append_fbx(project, name, scene)?;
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

fn append_fbx(project: &mut Project, name: &str, scene: &ufbx::Scene) -> Result<()> {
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
        let mut tris = Vec::with_capacity(source.num_triangles);
        let get = |i: u32| {
            let point = ufbx::get_vertex_vec3(positions, i as usize);
            let point = if world {
                ufbx::transform_position(&node.geometry_to_world, point)
            } else {
                point
            };
            [point.x as f32, point.y as f32, point.z as f32]
        };
        for &face in source.faces.iter() {
            let count = ufbx::triangulate_face(&mut scratch, source, face) as usize;
            for face in scratch[..count * 3].chunks_exact(3) {
                let mut points = [get(face[0]), get(face[1]), get(face[2])];
                if flip {
                    points.swap(1, 2);
                }
                tris.push(points);
            }
        }
        if !tris.is_empty() {
            let color = node.materials.get(0).and_then(|mat| {
                let base = &mat.pbr.base_color;
                base.has_value.then(|| {
                    [base.value_vec4.x, base.value_vec4.y, base.value_vec4.z]
                        .map(|v| (v.clamp(0., 1.).powf(1. / 2.2) * 255.) as u8)
                })
            });
            super::insert(project, title, Mesh { tris }, Some(group), color)?;
        }
    }
    Ok(())
}
