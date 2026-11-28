use crate::{
    commands::Project,
    model::{Mesh, TextureImage, TextureMap, V3},
};
use anyhow::{ensure, Context, Result};
use openusd::{
    ar::{self, Resolver},
    gf, sdf, usd,
    usd::SchemaBase,
};
use openusd_schemas::{
    geom::{self, GprimSchema, ImageableExt, MeshSchema, PointBasedSchema},
    skel,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

struct LocalAssets {
    base: PathBuf,
    fallback: ar::DefaultResolver,
}

impl LocalAssets {
    fn local_path(&self, path: &Path) -> Option<PathBuf> {
        let candidate = if path.is_absolute() {
            if !path.starts_with(&self.base) {
                return None;
            }
            path.to_owned()
        } else {
            self.base.join(path)
        };
        let path = fs::canonicalize(candidate).ok()?;
        let metadata = path.metadata().ok()?;
        (path.starts_with(&self.base) && metadata.is_file() && metadata.len() <= 256 * 1024 * 1024)
            .then_some(path)
    }
}

impl Resolver for LocalAssets {
    fn create_identifier(&self, path: &str, anchor: Option<&ar::ResolvedPath>) -> String {
        self.fallback.create_identifier(path, anchor)
    }

    fn resolve(&self, path: &str) -> Option<ar::ResolvedPath> {
        if let Some((package, inner)) = ar::split_package_relative_path_outer(path) {
            let package = self.local_path(Path::new(&package))?;
            return self
                .fallback
                .resolve(&ar::join_package_relative_path(package.to_str()?, &inner));
        }
        self.local_path(Path::new(path)).map(ar::ResolvedPath::new)
    }

    fn resolve_for_new_asset(&self, _: &str) -> Option<ar::ResolvedPath> {
        None
    }

    fn open_asset(&self, path: &ar::ResolvedPath) -> io::Result<Box<dyn ar::Asset>> {
        if let Some((package, inner)) = path
            .to_str()
            .and_then(ar::split_package_relative_path_outer)
        {
            let package = self.local_path(Path::new(&package)).ok_or_else(|| {
                io::Error::new(io::ErrorKind::PermissionDenied, "USDZ outside model folder")
            })?;
            return self.fallback.open_asset(&ar::ResolvedPath::new(
                ar::join_package_relative_path(&package.to_string_lossy(), &inner),
            ));
        }
        let path = self.local_path(path).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "USD asset outside model folder",
            )
        })?;
        self.fallback.open_asset(&ar::ResolvedPath::new(path))
    }

    fn identity(&self) -> String {
        self.base.to_string_lossy().into_owned()
    }
}

pub(crate) struct UsdScene {
    stage: usd::Stage,
    path: PathBuf,
    assets: LocalAssets,
    textures: super::TextureSources,
    scale: f64,
    y_up: bool,
    start: f64,
    end: f64,
    rate: f64,
    animated: bool,
    skeletons: Vec<SkeletonMotion>,
    bindings: HashMap<sdf::Path, (usize, skel::SkinningQuery)>,
    images: RefCell<HashMap<String, Option<Arc<TextureImage>>>>,
}

struct SkeletonMotion {
    skeleton: skel::SkeletonQuery,
    animation: Option<(skel::AnimQuery, skel::AnimMapper)>,
}

impl SkeletonMotion {
    fn pose(&self, time: usd::TimeCode) -> Result<Option<skel::Pose>> {
        if let Some((animation, mapper)) = &self.animation {
            if let (Some(local), Some(inverse)) = (
                animation.joint_local_transforms(time)?,
                self.skeleton.inverse_bind_transforms(),
            ) {
                let mut joints = self
                    .skeleton
                    .rest_local_transforms()
                    .map(<[_]>::to_vec)
                    .unwrap_or_else(|| {
                        vec![gf::Mat4d::IDENTITY; self.skeleton.joint_order().len()]
                    });
                if mapper.remap_into(&local, &mut joints) {
                    if let Some(composed) = skel::skinning::joint_local_to_skel_space(
                        &joints,
                        self.skeleton.topology(),
                        None,
                    ) {
                        return Ok(skel::skinning::skinning_transforms(&composed, inverse)
                            .map(skel::Pose::from));
                    }
                }
            }
        }
        Ok(self
            .skeleton
            .skinning_transforms(time)?
            .map(skel::Pose::from))
    }
}

impl UsdScene {
    pub fn load(path: &Path, textures: super::TextureSources) -> Result<Self> {
        let path = fs::canonicalize(path)?;
        let base = path.parent().context("Нет папки модели USD")?.to_owned();
        let resolver = || LocalAssets {
            base: base.clone(),
            fallback: ar::DefaultResolver::new(),
        };
        let stage = usd::Stage::builder()
            .schema_registry(openusd_schemas::schema_registry())
            .resolver(resolver())
            .open(path.to_str().context("Путь USD не читается")?)?;
        let scale = geom::stage_meters_per_unit(&stage)? * 1000.;
        ensure!(
            scale.is_finite() && scale > 0.,
            "Неверный масштаб модели USD"
        );
        let y_up = geom::stage_up_axis(&stage)? == geom::UpAxis::Y;
        let start = stage.start_time_code();
        let end = stage.end_time_code();
        let rate = stage.time_codes_per_second();
        ensure!(rate.is_finite() && rate > 0., "Неверная частота кадров USD");
        let root = stage.prim(sdf::Path::abs_root())?;
        let mut pending = root.children()?;
        let mut nodes = 0;
        let mut cache = skel::Cache::new();
        let mut bindings = HashMap::new();
        let mut skeletons = Vec::new();
        let mut poses = HashMap::new();
        let mut animated = false;
        while let Some(prim) = pending.pop() {
            nodes += 1;
            ensure!(nodes <= 20_000, "Слишком много объектов USD");
            pending.extend(prim.children()?);
            if !animated {
                animated = prim.attributes()?.into_iter().any(|attr| {
                    let name = attr.name();
                    (name == "points" || name.starts_with("xformOp:"))
                        && attr.might_be_time_varying().unwrap_or(false)
                });
            }
            let Some(root) = skel::Root::get(&stage, prim.path().clone())? else {
                continue;
            };
            cache.populate(&root, Default::default())?;
            for binding in cache.skel_bindings(&root, Default::default())? {
                let Some(skeleton) = cache.skel_query(binding.skeleton())? else {
                    continue;
                };
                animated |= skeleton.anim_query().is_some();
                for target in binding.skinning_targets() {
                    let animation_path = inherited_target(target.prim(), "skel:animationSource");
                    let key = (
                        binding.skeleton().prim().path().clone(),
                        animation_path.clone(),
                    );
                    let index = if let Some(&index) = poses.get(&key) {
                        index
                    } else {
                        let animation = if let Some(path) = animation_path {
                            if let Some(animation) = skel::Animation::get(&stage, path)? {
                                let query = skel::AnimQuery::new(animation)?;
                                animated = true;
                                let mapper = skel::AnimMapper::new(
                                    query.joint_order(),
                                    skeleton.joint_order(),
                                );
                                Some((query, mapper))
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        let index = skeletons.len();
                        poses.insert(key, index);
                        skeletons.push(SkeletonMotion {
                            skeleton: skeleton.clone(),
                            animation,
                        });
                        index
                    };
                    bindings.insert(target.prim().path().clone(), (index, target.clone()));
                }
            }
        }
        Ok(Self {
            stage,
            textures,
            assets: resolver(),
            path,
            scale,
            y_up,
            start,
            end,
            rate,
            animated,
            skeletons,
            bindings,
            images: RefCell::new(HashMap::new()),
        })
    }

    pub fn clips(&self) -> Vec<super::Clip> {
        let duration = ((self.end - self.start) / self.rate) as f32;
        if !self.animated || !duration.is_finite() || duration <= 0. {
            return Vec::new();
        }
        vec![super::Clip {
            name: "Анимация USD".into(),
            duration,
            layers: Vec::new(),
        }]
    }

    pub fn append(&self, project: &mut Project, name: &str, seconds: f32) -> Result<()> {
        let code = self.start + f64::from(seconds) * self.rate;
        let time = usd::TimeCode::new(code.clamp(self.start, self.end.max(self.start)));
        let mut transforms = geom::XformCache::new(time);
        let poses = self
            .skeletons
            .iter()
            .map(|query| {
                let world =
                    transforms.local_to_world_transform(query.skeleton.skeleton().prim())?;
                let pose = query.pose(time)?;
                anyhow::Ok((world, pose))
            })
            .collect::<Result<Vec<_>>>()?;
        let root = self.stage.prim(sdf::Path::abs_root())?;
        let assembly = project.add_group(name, None);
        let mut pending: Vec<_> = root
            .children()?
            .into_iter()
            .map(|p| (p, assembly))
            .collect();
        let mut triangles = 0usize;
        while let Some((prim, parent)) = pending.pop() {
            let children = prim.children()?;
            let name = prim.path().name().unwrap_or("Объект USD");
            let group = if children.is_empty() {
                parent
            } else {
                project.add_group(name, Some(parent))
            };
            pending.extend(children.into_iter().map(|child| (child, group)));
            let Some(mesh) = geom::Mesh::get(&self.stage, prim.path().clone())? else {
                continue;
            };
            if mesh.compute_visibility(time)? == geom::Visibility::Invisible {
                continue;
            }
            let Some(mut points) = mesh.points_at(time)? else {
                continue;
            };
            let mut matrix = transforms.local_to_world_transform(&prim)?;
            if let Some((index, skin)) = self.bindings.get(prim.path()) {
                let (skeleton_world, pose) = &poses[*index];
                if let Some(pose) = pose {
                    if let Some(skinned) = skin.skinned_points(pose, &points, time)? {
                        points = skinned;
                        matrix = *skeleton_world;
                    }
                }
            }
            let flip = (matrix.determinant3() < 0.)
                ^ (mesh.orientation_attr().get::<geom::Orientation>()?
                    == Some(geom::Orientation::LeftHanded));
            let vertices: Vec<V3> = points
                .iter()
                .map(|p| {
                    let p = matrix.transform_affine((*p).into());
                    let raw = if self.y_up {
                        [p.x, -p.z, p.y]
                    } else {
                        [p.x, p.y, p.z]
                    };
                    raw.map(|v| (v * self.scale) as f32)
                })
                .collect();
            let counts = mesh.face_vertex_counts_at(time)?.unwrap_or_default();
            let indices = mesh.face_vertex_indices_at(time)?.unwrap_or_default();
            geom::Mesh::validate_topology(&indices, &counts, vertices.len())?;
            let holes: std::collections::HashSet<_> = mesh
                .hole_indices_attr()
                .get::<Vec<i32>>()?
                .unwrap_or_default()
                .into_iter()
                .collect();
            let display = mesh
                .display_color_attr()
                .get::<Vec<gf::Vec3f>>()?
                .and_then(|colors| colors.first().copied())
                .map(rgb);
            let material = self.material(&prim, Some(time));
            let texcoords = material
                .image
                .as_ref()
                .and_then(|_| texcoords(&prim, &material.uv_name, Some(time)));
            let mut offset = 0;
            let mut tris = Vec::new();
            let mut uv_faces = Vec::new();
            for (face, count) in counts.iter().copied().enumerate() {
                let count = usize::try_from(count).context("Неверное число вершин грани USD")?;
                let start = offset;
                let range = indices
                    .get(offset..offset + count)
                    .context("Неверные индексы граней USD")?;
                offset += count;
                if count < 3 || holes.contains(&(face as i32)) {
                    continue;
                }
                let polygon: Vec<_> = range
                    .iter()
                    .map(|&index| vertices[index as usize])
                    .collect();
                for mut tri in super::triangulate_face(&polygon)? {
                    if flip {
                        tri.swap(1, 2);
                    }
                    if let Some((coordinates, interpolation)) = &texcoords {
                        uv_faces.push(tri.map(|point| {
                            let corner =
                                polygon.iter().position(|p| *p == point).unwrap_or_default();
                            let index = match interpolation {
                                geom::Interpolation::Constant => 0,
                                geom::Interpolation::Uniform => face,
                                geom::Interpolation::Vertex | geom::Interpolation::Varying => {
                                    range[corner] as usize
                                }
                                geom::Interpolation::FaceVarying => start + corner,
                            };
                            coordinates
                                .get(index)
                                .map_or([0.; 2], |uv| [uv.x, 1. - uv.y])
                        }));
                    }
                    tris.push(tri);
                    triangles += 1;
                    ensure!(triangles <= 2_000_000, "Слишком много треугольников USD");
                }
            }
            if !tris.is_empty() {
                let label = material.label.as_deref().unwrap_or(name);
                super::insert(
                    project,
                    label,
                    Mesh { tris },
                    Some(group),
                    material.color.or(display),
                )?;
                if let Some(image) = material.image.filter(|_| texcoords.is_some()) {
                    project.parts.last_mut().unwrap().texture = Some(Arc::new(TextureMap {
                        image,
                        faces: uv_faces,
                    }));
                }
            }
        }
        Ok(())
    }

    fn material(&self, prim: &usd::Prim, time: Option<usd::TimeCode>) -> Material {
        let Some(material) = self.bound_material(prim) else {
            return Material::default();
        };
        let label = material.path().name().map(str::to_owned);
        let Some(surface) = self.connected(&material, "outputs:surface") else {
            return Material {
                label,
                ..Default::default()
            };
        };
        let color = surface
            .attribute("inputs:diffuseColor")
            .get_at::<gf::Vec3f>(time)
            .ok()
            .flatten()
            .map(rgb);
        let texture = self.connected(&surface, "inputs:diffuseColor");
        let mut uv_name = "st".to_owned();
        let image = texture.and_then(|sampler| {
            if let Some(reader) = self.connected(&sampler, "inputs:st") {
                let attr = reader.attribute("inputs:varname");
                uv_name = attr
                    .get_at::<String>(time)
                    .ok()
                    .flatten()
                    .or_else(|| {
                        attr.get_at::<openusd::tf::Token>(time)
                            .ok()
                            .flatten()
                            .map(|t| t.to_string())
                    })
                    .unwrap_or(uv_name.clone());
            }
            let file = sampler
                .attribute("inputs:file")
                .get_at::<sdf::AssetPath>(time)
                .ok()
                .flatten()?;
            self.texture(&file)
        });
        Material {
            label,
            color,
            image,
            uv_name,
        }
    }

    fn bound_material(&self, prim: &usd::Prim) -> Option<usd::Prim> {
        let mut current = Some(prim.clone());
        while let Some(prim) = current {
            for purpose in ["material:binding", "material:binding:preview"] {
                if let Some(path) = prim.relationship(purpose).targets().ok()?.first() {
                    return self.stage.prim(path.clone()).ok();
                }
            }
            current = prim.parent();
        }
        None
    }

    fn connected(&self, prim: &usd::Prim, name: &str) -> Option<usd::Prim> {
        let path = prim
            .attribute(name)
            .connections()
            .ok()?
            .into_iter()
            .next()?;
        self.stage.prim(path.prim_path()).ok()
    }

    fn texture(&self, file: &sdf::AssetPath) -> Option<Arc<TextureImage>> {
        if let Some(path) = self.textures.find(file.as_str()) {
            let key = path.to_string_lossy().into_owned();
            let mut cache = self.images.borrow_mut();
            return cache
                .entry(key)
                .or_insert_with(|| super::texture_from_path(&path).map(Arc::new))
                .clone();
        }
        let uri = if let Some(resolved) = file.resolved_path() {
            resolved.to_owned()
        } else if super::extension(&self.path) == "usdz" {
            ar::join_package_relative_path(
                self.path.to_str()?,
                file.as_str().trim_start_matches("./"),
            )
        } else {
            self.assets.resolve(file.as_str())?.to_string()
        };
        let mut cached = self.images.borrow_mut();
        if let Some(image) = cached.get(&uri) {
            return image.clone();
        }
        let image = (|| {
            let mut source = self.assets.open_asset(&ar::ResolvedPath::new(&uri)).ok()?;
            let mut bytes = Vec::new();
            let limit = 64 * 1024 * 1024;
            source
                .by_ref()
                .take(limit + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() as u64 > limit {
                return None;
            }
            let image = TextureImage::read(&bytes).ok()?;
            let used = cached
                .values()
                .flatten()
                .map(|image| image.rgba.len())
                .sum::<usize>();
            (used + image.rgba.len() <= 384 * 1024 * 1024).then(|| Arc::new(image))
        })();
        cached.insert(uri, image.clone());
        image
    }
}

#[derive(Default)]
struct Material {
    label: Option<String>,
    color: Option<[u8; 3]>,
    image: Option<Arc<TextureImage>>,
    uv_name: String,
}

fn texcoords(
    prim: &usd::Prim,
    name: &str,
    time: Option<usd::TimeCode>,
) -> Option<(Vec<gf::Vec2f>, geom::Interpolation)> {
    for name in [name, "st", "st0"] {
        let Some(primvar) =
            geom::Primvar::from_attribute(prim.attribute(format!("primvars:{name}")))
        else {
            continue;
        };
        if let Some(values) = primvar.flattened::<Vec<gf::Vec2f>>(time).ok().flatten() {
            return Some((values, primvar.interpolation().ok()?));
        }
    }
    None
}

fn rgb(color: gf::Vec3f) -> [u8; 3] {
    [color.x, color.y, color.z].map(|v| (v.clamp(0., 1.).powf(1. / 2.2) * 255.) as u8)
}

fn inherited_target(prim: &usd::Prim, relationship: &str) -> Option<sdf::Path> {
    let mut current = Some(prim.clone());
    while let Some(prim) = current {
        if let Some(target) = prim
            .relationship(relationship)
            .targets()
            .ok()?
            .into_iter()
            .next()
        {
            return Some(target);
        }
        current = prim.parent();
    }
    None
}
