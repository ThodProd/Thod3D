use super::Clip;
use crate::{
    commands::Project,
    model::{Mesh, TextureImage, TextureMap},
};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use glam::{Mat4, Quat, Vec3};
use gltf::{
    animation::{util::ReadOutputs, Interpolation, Property},
    mesh::Mode,
};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

pub struct GltfScene {
    document: gltf::Document,
    buffers: Vec<gltf::buffer::Data>,
    clips: Vec<Animation>,
    images: Vec<Option<Arc<TextureImage>>>,
}

struct Animation {
    clip: Clip,
    channels: Vec<Channel>,
}

struct Channel {
    node: usize,
    property: Property,
    interpolation: Interpolation,
    keys: Vec<f32>,
    values: Vec<f32>,
    stride: usize,
}

impl GltfScene {
    pub fn load(path: &Path, textures: &super::super::TextureSources) -> Result<Self> {
        let file = gltf::Gltf::open(path).context("Не удалось прочитать glTF/GLB")?;
        let base = fs::canonicalize(
            path.parent()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )?;
        let mut remaining: u64 = 320 * 1024 * 1024;
        for buffer in file.buffers() {
            let length = match buffer.source() {
                gltf::buffer::Source::Bin => file.blob.as_ref().map_or(0, Vec::len) as u64,
                gltf::buffer::Source::Uri(uri) if uri.starts_with("data:") => uri.len() as u64,
                gltf::buffer::Source::Uri(uri) => texture_path(&base, uri)?.metadata()?.len(),
            };
            remaining = remaining
                .checked_sub(length)
                .context("Буферы glTF превышают 320 МиБ")?;
        }
        ensure!(file.nodes().len() <= 20_000, "Слишком много объектов glTF");
        let buffers = gltf::import_buffers(&file.document, Some(&base), file.blob)?;
        let clips = file
            .document
            .animations()
            .enumerate()
            .map(|(index, animation)| {
                let mut duration = 0.0_f32;
                let channels = animation
                    .channels()
                    .map(|channel| {
                        let reader = channel
                            .reader(|buffer| buffers.get(buffer.index()).map(|data| &data.0[..]));
                        let keys = reader
                            .read_inputs()
                            .context("В клипе glTF отсутствуют ключи")?
                            .collect::<Vec<_>>();
                        ensure!(
                            !keys.is_empty()
                                && keys.iter().all(|t| t.is_finite() && *t >= 0.)
                                && keys.windows(2).all(|p| p[0] < p[1]),
                            "Повреждённые ключи анимации glTF"
                        );
                        duration = duration.max(*keys.last().unwrap());
                        let interpolation = channel.sampler().interpolation();
                        let output = reader
                            .read_outputs()
                            .context("В клипе glTF отсутствуют значения")?;
                        let values: Vec<f32> = match output {
                            ReadOutputs::Translations(v) => v.flatten().collect(),
                            ReadOutputs::Scales(v) => v.flatten().collect(),
                            ReadOutputs::Rotations(v) => v.into_f32().flatten().collect(),
                            ReadOutputs::MorphTargetWeights(v) => v.into_f32().collect(),
                        };
                        let samples = keys.len()
                            * if interpolation == Interpolation::CubicSpline {
                                3
                            } else {
                                1
                            };
                        let stride = values.len() / samples;
                        let property = channel.target().property();
                        ensure!(
                            stride > 0
                                && values.len() == samples * stride
                                && match property {
                                    Property::Translation | Property::Scale => stride == 3,
                                    Property::Rotation => stride == 4,
                                    Property::MorphTargetWeights => stride <= 1024,
                                }
                                && values.iter().all(|v| v.is_finite()),
                            "Повреждённый трек glTF"
                        );
                        Ok(Channel {
                            node: channel.target().node().index(),
                            property,
                            interpolation,
                            keys,
                            values,
                            stride,
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                let clip = Clip {
                    name: animation
                        .name()
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("Клип {}", index + 1)),
                    duration,
                    layers: Vec::new(),
                };
                Ok(Animation { clip, channels })
            })
            .collect::<Result<_>>()?;
        let mut images = vec![None; file.document.images().len()];
        let mut texture_memory = 0usize;
        for material in file.document.materials() {
            let Some(info) = material.pbr_metallic_roughness().base_color_texture() else {
                continue;
            };
            let image = info.texture().source();
            if images[image.index()].is_some() {
                continue;
            }
            let native = format!("gltf_embedded_{}", image.index());
            let key = match image.source() {
                gltf::image::Source::Uri { uri, .. } if !uri.starts_with("data:") => uri,
                _ => image.name().unwrap_or(&native),
            };
            let override_texture = textures
                .find(key)
                .or_else(|| {
                    textures
                        .files
                        .first()
                        .filter(|_| {
                            textures.files.len() == 1 && file.document.materials().len() == 1
                        })
                        .cloned()
                })
                .and_then(|path| super::super::texture_from_path(&path));
            if let Ok(texture) = override_texture
                .map(Ok)
                .unwrap_or_else(|| read_texture(image.clone(), &base, &buffers))
            {
                texture_memory += texture.rgba.len();
                ensure!(
                    texture_memory <= 384 * 1024 * 1024,
                    "Текстуры glTF превышают 384 МиБ"
                );
                images[image.index()] = Some(Arc::new(texture));
            }
        }
        Ok(Self {
            document: file.document,
            buffers,
            clips,
            images,
        })
    }

    pub fn clips(&self) -> Vec<Clip> {
        self.clips
            .iter()
            .map(|animation| animation.clip.clone())
            .collect()
    }

    fn worlds(&self, clip: Option<usize>, time: f32) -> Result<(Vec<Mat4>, Vec<Vec<f32>>)> {
        let nodes = self.document.nodes().collect::<Vec<_>>();
        let mut parents = vec![None; nodes.len()];
        for node in &nodes {
            for child in node.children() {
                ensure!(
                    parents[child.index()].replace(node.index()).is_none(),
                    "У узла glTF несколько родителей"
                );
            }
        }
        let mut trs = nodes
            .iter()
            .map(|node| node.transform().decomposed())
            .collect::<Vec<_>>();
        let mut changed = vec![false; nodes.len()];
        let mut weights: Vec<_> = nodes
            .iter()
            .map(|node| {
                node.weights()
                    .map(<[f32]>::to_vec)
                    .or_else(|| {
                        node.mesh()
                            .and_then(|mesh| mesh.weights().map(<[f32]>::to_vec))
                    })
                    .unwrap_or_default()
            })
            .collect();
        if let Some(animation) = clip.and_then(|index| self.clips.get(index)) {
            for channel in &animation.channels {
                let v = channel.sample(time);
                let (t, r, s) = &mut trs[channel.node];
                changed[channel.node] = true;
                match channel.property {
                    Property::Translation => t.copy_from_slice(&v),
                    Property::Rotation => r.copy_from_slice(&v),
                    Property::Scale => s.copy_from_slice(&v),
                    Property::MorphTargetWeights => {
                        weights[channel.node] = v;
                        continue;
                    }
                }
            }
        }
        let local: Vec<_> = nodes
            .iter()
            .zip(trs)
            .zip(changed)
            .map(|((node, (t, r, s)), changed)| {
                if changed {
                    Mat4::from_scale_rotation_translation(
                        Vec3::from_array(s),
                        normalized_quat(&r),
                        Vec3::from_array(t),
                    )
                } else {
                    Mat4::from_cols_array_2d(&node.transform().matrix())
                }
            })
            .collect();
        let mut worlds = vec![None; local.len()];
        for index in 0..local.len() {
            let mut current = index;
            let mut chain = Vec::new();
            let root = loop {
                if let Some(matrix) = worlds[current] {
                    break matrix;
                }
                chain.push(current);
                ensure!(
                    chain.len() <= 256,
                    "Слишком глубокая или циклическая сцена glTF"
                );
                if let Some(parent) = parents[current] {
                    current = parent;
                } else {
                    break Mat4::IDENTITY;
                }
            };
            let mut matrix = root;
            for i in chain.into_iter().rev() {
                matrix *= local[i];
                worlds[i] = Some(matrix);
            }
        }
        Ok((worlds.into_iter().map(Option::unwrap).collect(), weights))
    }

    pub fn append(
        &self,
        project: &mut Project,
        name: &str,
        clip: Option<usize>,
        time: f32,
    ) -> Result<()> {
        let scene = self
            .document
            .default_scene()
            .or_else(|| self.document.scenes().next())
            .context("В glTF нет сцены")?;
        let (worlds, weights) = self.worlds(clip, time)?;
        let assembly = project.add_group(scene.name().unwrap_or(name), None);
        let mut pending: Vec<_> = scene.nodes().map(|node| (node, assembly)).collect();
        let mut triangles = 0usize;
        let mut visited = std::collections::HashSet::new();
        while let Some((node, parent)) = pending.pop() {
            ensure!(visited.insert(node.index()), "Циклическая сцена glTF");
            let label = node
                .name()
                .or_else(|| node.mesh().and_then(|mesh| mesh.name()))
                .unwrap_or("Объект glTF");
            let group = if node.children().len() > 0 {
                project.add_group(label, Some(parent))
            } else {
                parent
            };
            pending.extend(node.children().map(|node| (node, group)));
            let Some(mesh) = node.mesh() else { continue };
            let world = worlds[node.index()];
            let mesh_weights = &weights[node.index()];
            let read =
                |buffer: gltf::Buffer<'_>| self.buffers.get(buffer.index()).map(|data| &data.0[..]);
            let skin = node.skin().map(|skin| {
                let inverse = skin
                    .reader(read)
                    .read_inverse_bind_matrices()
                    .map(|data| data.collect::<Vec<_>>())
                    .unwrap_or_default();
                skin.joints()
                    .enumerate()
                    .map(|(index, joint)| {
                        worlds[joint.index()]
                            * inverse
                                .get(index)
                                .map(Mat4::from_cols_array_2d)
                                .unwrap_or(Mat4::IDENTITY)
                    })
                    .collect::<Vec<_>>()
            });
            for primitive in mesh.primitives() {
                if !matches!(
                    primitive.mode(),
                    Mode::Triangles | Mode::TriangleStrip | Mode::TriangleFan
                ) {
                    continue;
                }
                let reader = primitive.reader(read);
                let mut vertices: Vec<_> = reader
                    .read_positions()
                    .context("Отсутствуют вершины glTF")?
                    .map(Vec3::from_array)
                    .collect();
                for (target, (positions, _, _)) in reader.read_morph_targets().enumerate() {
                    let weight = mesh_weights.get(target).copied().unwrap_or_default();
                    if let Some(positions) = positions.filter(|_| weight != 0.) {
                        for (vertex, offset) in vertices.iter_mut().zip(positions) {
                            *vertex += weight * Vec3::from_array(offset);
                        }
                    }
                }
                let mut local = vec![(Vec3::ZERO, 0.0_f32); vertices.len()];
                if let Some(skin) = &skin {
                    for set in 0..2 {
                        if let (Some(joints), Some(weights)) =
                            (reader.read_joints(set), reader.read_weights(set))
                        {
                            for ((out, weight_sum), (point, (js, ws))) in local.iter_mut().zip(
                                vertices
                                    .iter()
                                    .zip(joints.into_u16().zip(weights.into_f32())),
                            ) {
                                for (joint, weight) in js.into_iter().zip(ws) {
                                    if let Some(matrix) =
                                        skin.get(joint as usize).filter(|_| weight > 0.)
                                    {
                                        *out += matrix.transform_point3(*point) * weight;
                                        *weight_sum += weight;
                                    }
                                }
                            }
                        }
                    }
                }
                let vertices: Vec<_> = vertices
                    .into_iter()
                    .zip(local)
                    .map(|(point, (weighted, sum))| {
                        let p = if sum > 0. {
                            weighted / sum
                        } else {
                            world.transform_point3(point)
                        };
                        [1000. * p.x, -1000. * p.z, 1000. * p.y]
                    })
                    .collect();
                let indices = reader
                    .read_indices()
                    .map(|indices| indices.into_u32().collect::<Vec<_>>())
                    .unwrap_or_else(|| (0..vertices.len() as u32).collect());
                let material = primitive.material();
                let texture = material
                    .pbr_metallic_roughness()
                    .base_color_texture()
                    .and_then(|info| {
                        let image = self.images.get(info.texture().source().index())?.as_ref()?;
                        let uvs = reader
                            .read_tex_coords(info.tex_coord())?
                            .into_f32()
                            .collect::<Vec<_>>();
                        (uvs.len() == vertices.len() && uvs.iter().flatten().all(|v| v.is_finite()))
                            .then_some((image.clone(), uvs))
                    });
                let mut face_uvs = Vec::new();
                let vertex_colors = reader
                    .read_colors(0)
                    .map(|colors| {
                        colors
                            .into_rgb_f32()
                            .map(|rgb| {
                                super::super::rgb(rgb.map(|v| v.clamp(0., 1.).powf(1. / 2.2)))
                            })
                            .collect::<Vec<_>>()
                    })
                    .filter(|colors| colors.len() == vertices.len());
                let mut face_colors = Vec::new();
                let flip_winding = world.determinant() < 0.;
                let mut tris = Vec::new();
                let mut add = |mut face: [u32; 3]| -> Result<()> {
                    if face[0] == face[1] || face[0] == face[2] || face[1] == face[2] {
                        return Ok(());
                    }
                    let get = |index| {
                        vertices
                            .get(index as usize)
                            .copied()
                            .context("Неверный индекс вершины glTF")
                    };
                    if flip_winding {
                        face.swap(1, 2);
                    }
                    let points = [get(face[0])?, get(face[1])?, get(face[2])?];
                    if let Some((_, coordinates)) = &texture {
                        face_uvs.push(face.map(|index| coordinates[index as usize]));
                    }
                    if let Some(colors) = &vertex_colors {
                        face_colors.push(face.map(|index| colors[index as usize]));
                    }
                    triangles += 1;
                    ensure!(triangles <= 2_000_000, "Слишком много треугольников glTF");
                    tris.push(points);
                    Ok(())
                };
                match primitive.mode() {
                    Mode::Triangles => {
                        for face in indices.chunks_exact(3) {
                            add([face[0], face[1], face[2]])?;
                        }
                    }
                    Mode::TriangleStrip => {
                        for (index, face) in indices.windows(3).enumerate() {
                            let flip = index % 2;
                            add([face[flip], face[1 - flip], face[2]])?;
                        }
                    }
                    Mode::TriangleFan => {
                        for face in indices.get(1..).unwrap_or_default().windows(2) {
                            add([indices[0], face[0], face[1]])?;
                        }
                    }
                    _ => {}
                }
                if !tris.is_empty() {
                    let name = if mesh.primitives().len() > 1 {
                        material
                            .name()
                            .map(|mat| format!("{label} · {mat}"))
                            .unwrap_or_else(|| format!("{label} · {}", primitive.index() + 1))
                    } else {
                        label.into()
                    };
                    let [r, g, b, _] = material.pbr_metallic_roughness().base_color_factor();
                    let color = [r, g, b].map(|v| (v.clamp(0., 1.).powf(1. / 2.2) * 255.) as u8);
                    super::super::insert(project, &name, Mesh { tris }, Some(group), Some(color))?;
                    if let Some((image, _)) = texture {
                        project.parts.last_mut().unwrap().texture = Some(Arc::new(TextureMap {
                            image,
                            faces: face_uvs,
                        }));
                    }
                    if vertex_colors.is_some() {
                        project.parts.last_mut().unwrap().face_colors = Some(Arc::new(face_colors));
                    }
                }
            }
        }
        Ok(())
    }
}

fn texture_path(base: &Path, uri: &str) -> Result<PathBuf> {
    let filename = urlencoding::decode(uri)?;
    let relative = Path::new(filename.as_ref());
    ensure!(
        relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
            && !filename.contains([':', '\\']),
        "Ресурс glTF должен находиться внутри папки модели"
    );
    let resource = fs::canonicalize(base.join(relative)).context("Не найден файл данных glTF")?;
    ensure!(
        resource.starts_with(base) && resource.is_file(),
        "Ресурс glTF находится за пределами папки модели"
    );
    Ok(resource)
}

fn read_texture(
    image: gltf::Image<'_>,
    base: &Path,
    buffers: &[gltf::buffer::Data],
) -> Result<TextureImage> {
    match image.source() {
        gltf::image::Source::View { view, .. } => {
            let data = buffers[view.buffer().index()]
                .0
                .get(view.offset()..view.offset() + view.length())
                .context("Текстура glTF за пределами буфера")?;
            TextureImage::read(data)
        }
        gltf::image::Source::Uri { uri, .. } => {
            let bytes = if uri.starts_with("data:") {
                let (_, body) = uri
                    .split_once(";base64,")
                    .context("Неизвестный формат текстуры glTF")?;
                ensure!(
                    body.len() <= 80 * 1024 * 1024,
                    "Текстура glTF слишком большая"
                );
                STANDARD.decode(body)?
            } else {
                let path = texture_path(base, uri)?;
                ensure!(
                    path.metadata()?.len() <= 64 * 1024 * 1024,
                    "Текстура glTF слишком большая"
                );
                fs::read(path)?
            };
            TextureImage::read(&bytes)
        }
    }
}

fn normalized_quat(values: &[f32]) -> Quat {
    let rotation = Quat::from_slice(values);
    if rotation.length_squared() > 0. {
        rotation.normalize()
    } else {
        Quat::IDENTITY
    }
}

impl Channel {
    fn sample(&self, time: f32) -> Vec<f32> {
        let cubic = self.interpolation == Interpolation::CubicSpline;
        let values = |index: usize, slot: usize| {
            let start = (if cubic { index * 3 + slot } else { index }) * self.stride;
            &self.values[start..start + self.stride]
        };
        let right = self.keys.partition_point(|key| *key <= time);
        let left = right.saturating_sub(1);
        let a = values(left, 1);
        if right == 0 || right == self.keys.len() || self.interpolation == Interpolation::Step {
            return a.to_vec();
        }
        let b = values(right, 1);
        let span = self.keys[right] - self.keys[left];
        let t = (time - self.keys[left]) / span;
        if !cubic && self.property == Property::Rotation {
            return normalized_quat(a)
                .slerp(normalized_quat(b), t)
                .to_array()
                .to_vec();
        }
        if cubic {
            let t2 = t * t;
            let t3 = t2 * t;
            let leaving = values(left, 2);
            let entering = values(right, 0);
            return (0..self.stride)
                .map(|i| {
                    (2. * t3 - 3. * t2 + 1.) * a[i]
                        + (t3 - 2. * t2 + t) * span * leaving[i]
                        + (-2. * t3 + 3. * t2) * b[i]
                        + (t3 - t2) * span * entering[i]
                })
                .collect();
        }
        a.iter()
            .zip(b)
            .map(|(from, to)| from + (to - from) * t)
            .collect()
    }
}
