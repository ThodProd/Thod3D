use crate::{
    commands::Project,
    model::{Mesh, V3},
};
use anyhow::{ensure, Context, Result};
use openusd::{
    ar::{self, Resolver},
    gf, sdf, usd,
};
use openusd_schemas::geom::{self, GprimSchema, ImageableExt, MeshSchema, PointBasedSchema};
use std::{
    fs, io,
    path::{Path, PathBuf},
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

pub(super) fn read(project: &mut Project, path: &Path, name: &str) -> Result<()> {
    let path = fs::canonicalize(path)?;
    let base = path.parent().context("Нет папки модели USD")?.to_owned();
    let stage = usd::Stage::builder()
        .schema_registry(openusd_schemas::schema_registry())
        .resolver(LocalAssets {
            base,
            fallback: ar::DefaultResolver::new(),
        })
        .open(path.to_str().context("Путь USD не читается")?)?;
    let scale = geom::stage_meters_per_unit(&stage)? * 1000.;
    ensure!(
        scale.is_finite() && scale > 0.,
        "Неверный масштаб модели USD"
    );
    let y_up = geom::stage_up_axis(&stage)? == geom::UpAxis::Y;
    let time = usd::TimeCode::new(stage.start_time_code());
    let mut transforms = geom::XformCache::new(time);
    let root = stage.prim(sdf::Path::abs_root())?;
    let assembly = project.add_group(name, None);
    let mut pending: Vec<_> = root
        .children()?
        .into_iter()
        .map(|p| (p, assembly))
        .collect();
    let mut nodes = 0;
    let mut triangles = 0usize;
    while let Some((prim, parent)) = pending.pop() {
        nodes += 1;
        ensure!(nodes <= 20_000, "Слишком много объектов USD");
        let children = prim.children()?;
        let name = prim.path().name().unwrap_or("Объект USD");
        let group = if children.is_empty() {
            parent
        } else {
            project.add_group(name, Some(parent))
        };
        pending.extend(children.into_iter().map(|child| (child, group)));
        let Some(mesh) = geom::Mesh::get(&stage, prim.path().clone())? else {
            continue;
        };
        if mesh.compute_visibility(time)? == geom::Visibility::Invisible {
            continue;
        }
        let matrix = transforms.local_to_world_transform(&prim)?;
        let flip = (matrix.determinant3() < 0.)
            ^ (mesh.orientation_attr().get::<geom::Orientation>()?
                == Some(geom::Orientation::LeftHanded));
        let Some(points) = mesh.points_at(time)? else {
            continue;
        };
        let vertices: Vec<V3> = points
            .iter()
            .map(|p| {
                let p = matrix.transform_affine(gf::Vec3d {
                    x: p.x as f64,
                    y: p.y as f64,
                    z: p.z as f64,
                });
                let raw = if y_up {
                    [p.x, -p.z, p.y]
                } else {
                    [p.x, p.y, p.z]
                };
                raw.map(|v| (v * scale) as f32)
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
        let mut offset = 0;
        let mut tris = Vec::new();
        for (face, count) in counts.iter().copied().enumerate() {
            let count = usize::try_from(count).context("Неверное число вершин грани USD")?;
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
                tris.push(tri);
                triangles += 1;
                ensure!(triangles <= 2_000_000, "Слишком много треугольников USD");
            }
        }
        if !tris.is_empty() {
            let color = mesh
                .display_color_attr()
                .get::<Vec<gf::Vec3f>>()?
                .and_then(|colors| {
                    colors.first().map(|color| {
                        [color.x, color.y, color.z]
                            .map(|v| (v.clamp(0., 1.).powf(1. / 2.2) * 255.) as u8)
                    })
                });
            super::insert(project, name, Mesh { tris }, Some(group), color)?;
        }
    }
    Ok(())
}
