use crate::{
    commands::Project,
    model::{Kind, Mesh, V3},
};
use anyhow::{bail, ensure, Context, Result};
use std::{collections::HashMap, fs, io::Read, path::Path};

mod archive;
pub mod blender;
mod esx;
mod obj;
mod ply;
mod scene_formats;
mod usd;
pub use scene_formats::{Asset, Clip};

#[derive(Clone, Default, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct TextureSources {
    pub directory: Option<std::path::PathBuf>,
    #[serde(default)]
    pub files: Vec<std::path::PathBuf>,
}

impl TextureSources {
    pub fn is_empty(&self) -> bool {
        self.directory.is_none() && self.files.is_empty()
    }

    fn find(&self, name: &str) -> Option<std::path::PathBuf> {
        let decoded = urlencoding::decode(name).ok()?;
        let path = Path::new(decoded.as_ref());
        let filename = path.file_name()?.to_str()?;
        let stem = path.file_stem()?.to_str()?;
        let fits = |path: &Path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(filename))
                || path
                    .file_stem()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(stem))
        };
        if let Some(path) = self.files.iter().find(|path| fits(path)) {
            return Some(path.clone());
        }
        let directory = fs::canonicalize(self.directory.as_ref()?).ok()?;
        if let Some(path) = local_reference(&directory, &directory, path) {
            return Some(path);
        }
        fs::read_dir(&directory)
            .ok()?
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path())
            .find(|path| fits(path) && path.is_file())
            .and_then(|path| fs::canonicalize(path).ok())
            .filter(|path| path.starts_with(directory))
    }
}

pub const NATIVE_FORMATS: &[&str] = &[
    "stl", "obj", "3mf", "glb", "gltf", "fbx", "usd", "usda", "usdc", "usdz", "esx", "ply",
];
pub const FILE_FORMATS: &[&str] = &[
    "stl", "obj", "3mf", "glb", "gltf", "fbx", "usd", "usda", "usdc", "usdz", "esx", "ply",
    "blend", "abc", "dae", "bvh", "svg", "x3d", "wrl", "3ds", "dxf", "ifc",
];
pub const OPEN_FORMATS: &[&str] = &[
    "thod3d", "stl", "obj", "3mf", "glb", "gltf", "fbx", "usd", "usda", "usdc", "usdz", "esx",
    "ply", "blend", "abc", "dae", "bvh", "svg", "x3d", "wrl", "3ds", "dxf", "ifc",
];

pub fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub fn is_model_file(path: &Path) -> bool {
    FILE_FORMATS.contains(&extension(path).as_str())
}

pub fn uses_blender(path: &Path) -> bool {
    let ext = extension(path);
    !NATIVE_FORMATS.contains(&ext.as_str()) && !matches!(ext.as_str(), "zip" | "thod3d")
}

pub fn can_animate(path: &Path) -> bool {
    matches!(
        extension(path).as_str(),
        "glb" | "gltf" | "fbx" | "usd" | "usda" | "usdc" | "usdz"
    )
}

pub fn has_units(path: &Path) -> bool {
    !matches!(extension(path).as_str(), "stl" | "obj" | "ply")
}

fn local_reference(root: &Path, directory: &Path, path: &Path) -> Option<std::path::PathBuf> {
    use std::path::Component;
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|part| matches!(part, Component::RootDir | Component::Prefix(_)))
    {
        return None;
    }
    let path = fs::canonicalize(directory.join(path)).ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}

fn texture_from_path(path: &Path) -> Option<crate::model::TextureImage> {
    if path.metadata().ok()?.len() > 64 * 1024 * 1024 {
        return None;
    }
    crate::model::TextureImage::read(&fs::read(path).ok()?).ok()
}

fn rgb(color: [f32; 3]) -> [u8; 3] {
    color.map(|v| (v.clamp(0., 1.) * 255.).round() as u8)
}

type Transform = [f32; 12];
const IDENTITY: Transform = [1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0.];

fn apply(m: Transform, p: V3) -> V3 {
    std::array::from_fn(|i| m[i] * p[0] + m[i + 3] * p[1] + m[i + 6] * p[2] + m[i + 9])
}

fn compose(a: Transform, b: Transform) -> Transform {
    let mut result = [0.; 12];
    let origin = apply(a, [b[9], b[10], b[11]]);
    for col in 0..3 {
        for row in 0..3 {
            result[col * 3 + row] = (0..3).map(|i| a[i * 3 + row] * b[col * 3 + i]).sum();
        }
    }
    result[9..].copy_from_slice(&origin);
    result
}

fn transform(node: roxmltree::Node<'_, '_>) -> Result<Transform> {
    match node.attribute("transform") {
        None => Ok(IDENTITY),
        Some(s) => s
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<Vec<f32>, _>>()?
            .try_into()
            .map_err(|_| anyhow::anyhow!("Неверная матрица 3MF")),
    }
}

struct Model<'a, 'input> {
    objects: HashMap<u32, roxmltree::Node<'a, 'input>>,
    resources: roxmltree::Node<'a, 'input>,
}

struct Assembly<'a, 'input> {
    parts: HashMap<&'a str, Model<'a, 'input>>,
    root: &'a str,
    scale: f32,
}

fn children<'a, 'input: 'a>(
    node: roxmltree::Node<'a, 'input>,
    name: &'static str,
) -> impl Iterator<Item = roxmltree::Node<'a, 'input>> {
    node.children().filter(move |n| n.has_tag_name(name))
}

fn attr<T: std::str::FromStr>(node: roxmltree::Node<'_, '_>, name: &str) -> Result<T> {
    node.attribute(name)
        .with_context(|| format!("В 3MF отсутствует {name}"))?
        .parse()
        .map_err(|_| anyhow::anyhow!("Неверное значение {name} в 3MF"))
}

fn color(resources: roxmltree::Node<'_, '_>, object: roxmltree::Node<'_, '_>) -> Option<[u8; 3]> {
    let id = object.attribute("pid")?;
    let index = object
        .attribute("pindex")
        .unwrap_or("0")
        .parse::<usize>()
        .ok()?;
    property_color(resources, id, index)
}

fn property_color(resources: roxmltree::Node<'_, '_>, id: &str, index: usize) -> Option<[u8; 3]> {
    let palette = resources
        .children()
        .find(|n| n.attribute("id") == Some(id))?;
    let swatch = palette.children().filter(|n| n.is_element()).nth(index)?;
    let hex = swatch
        .attribute("displaycolor")
        .or_else(|| swatch.attribute("color"))?
        .strip_prefix('#')?;
    let number = u32::from_str_radix(hex, 16).ok()?;
    let rgb = if hex.len() == 8 { number >> 8 } else { number };
    Some([(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8])
}

const PRODUCTION: &str = "http://schemas.microsoft.com/3dmanufacturing/production/2015/06";

fn package_model_path(path: &str) -> Result<String> {
    let path = path.strip_prefix('/').unwrap_or(path);
    let mut decoded = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let mut hex = || {
                bytes
                    .next()
                    .and_then(|b| char::from(b).to_digit(16))
                    .context("Неверное кодирование пути внутри 3MF")
            };
            decoded.push((hex()? * 16 + hex()?) as u8);
        } else {
            decoded.push(byte);
        }
    }
    let path = String::from_utf8(decoded)?;
    ensure!(
        !path
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':' | '?' | '#'))
            && path
                .split('/')
                .all(|segment| !matches!(segment, "" | "." | ".."))
            && path.to_ascii_lowercase().ends_with(".model"),
        "Неверный путь к компоненту внутри 3MF"
    );
    Ok(path)
}

impl Assembly<'_, '_> {
    fn add(
        &self,
        p: &mut Project,
        stream: &str,
        obj: u32,
        matrix: Transform,
        group: Option<u32>,
        depth: usize,
    ) -> Result<()> {
        ensure!(depth < 32, "Слишком глубокая или циклическая сборка 3MF");
        ensure!(
            p.parts.len() + p.groups.len() < 20000,
            "Слишком много объектов в 3MF"
        );
        let model = self
            .parts
            .get(stream)
            .context("Не найден файл компонента 3MF")?;
        let node = *model.objects.get(&obj).context("Не найден компонент 3MF")?;
        let fallback = format!("Деталь {obj}");
        let name = node
            .attribute("name")
            .filter(|s| !s.is_empty())
            .unwrap_or(&fallback);
        if let Some(components) = children(node, "components").next() {
            let parent = p.add_group(name, group);
            for item in children(components, "component") {
                let part = self.referenced_stream(item, stream)?;
                self.add(
                    p,
                    &part,
                    attr(item, "objectid")?,
                    compose(matrix, transform(item)?),
                    Some(parent),
                    depth + 1,
                )?;
            }
        } else if let Some(mesh) = children(node, "mesh").next() {
            let vertices = children(mesh, "vertices")
                .next()
                .context("В 3MF нет вершин")?;
            let vertices = children(vertices, "vertex")
                .map(|v| {
                    let pt = apply(matrix, [attr(v, "x")?, attr(v, "y")?, attr(v, "z")?])
                        .map(|x| x * self.scale);
                    Ok(pt)
                })
                .collect::<Result<Vec<_>>>()?;
            let triangles = children(mesh, "triangles")
                .next()
                .context("В 3MF нет треугольников")?;
            let determinant = matrix[0] * (matrix[4] * matrix[8] - matrix[5] * matrix[7])
                - matrix[3] * (matrix[1] * matrix[8] - matrix[2] * matrix[7])
                + matrix[6] * (matrix[1] * matrix[5] - matrix[2] * matrix[4]);
            let mut tris = Vec::new();
            let mut colors = Vec::new();
            let default = color(model.resources, node);
            let mut has_face_colors = false;
            for t in children(triangles, "triangle") {
                let get = |key| -> Result<V3> {
                    vertices
                        .get(attr::<usize>(t, key)?)
                        .copied()
                        .context("Индекс вершины вне диапазона")
                };
                let mut tri = [get("v1")?, get("v2")?, get("v3")?];
                let first = t
                    .attribute("p1")
                    .or_else(|| node.attribute("pindex"))
                    .unwrap_or("0");
                let colors_for_face = t
                    .attribute("pid")
                    .or_else(|| node.attribute("pid"))
                    .filter(|_| t.attribute("p1").is_some() || t.attribute("pid").is_some())
                    .map(|pid| {
                        [
                            first,
                            t.attribute("p2").unwrap_or(first),
                            t.attribute("p3").unwrap_or(first),
                        ]
                        .map(|index| {
                            index
                                .parse::<usize>()
                                .ok()
                                .and_then(|i| property_color(model.resources, pid, i))
                        })
                    });
                let mut face_color = colors_for_face.unwrap_or([None; 3]);
                has_face_colors |= face_color.iter().any(Option::is_some);
                if determinant < 0. {
                    tri.swap(1, 2);
                    face_color.swap(1, 2);
                }
                tris.push(tri);
                colors.push(face_color.map(|color| color.or(default).unwrap_or([255; 3])));
            }
            insert(
                p,
                name,
                Mesh { tris },
                group,
                default.filter(|_| !has_face_colors),
            )?;
            if has_face_colors {
                p.parts.last_mut().unwrap().face_colors = Some(std::sync::Arc::new(colors));
            }
        } else {
            bail!("Объект 3MF не содержит сетку или компоненты");
        }
        Ok(())
    }

    fn referenced_stream<'s>(
        &self,
        node: roxmltree::Node<'_, '_>,
        current: &'s str,
    ) -> Result<std::borrow::Cow<'s, str>> {
        let Some(path) = node.attribute((PRODUCTION, "path")) else {
            return Ok(std::borrow::Cow::Borrowed(current));
        };
        ensure!(
            current == self.root,
            "Ссылка на модель за пределами корневой сборки 3MF"
        );
        Ok(std::borrow::Cow::Owned(package_model_path(path)?))
    }
}

fn read_3mf(p: &mut Project, path: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(fs::File::open(path)?)?;
    let mut rels = String::new();
    archive
        .by_name("_rels/.rels")?
        .take(1_000_000)
        .read_to_string(&mut rels)?;
    let rels = roxmltree::Document::parse(&rels)?;
    let target = children(rels.root_element(), "Relationship")
        .find(|n| {
            n.attribute("Type").is_some_and(|s| s.ends_with("/3dmodel"))
                && n.attribute("TargetMode") != Some("External")
        })
        .and_then(|n| n.attribute("Target"))
        .context("В 3MF нет ссылки на модель")?;
    let target = package_model_path(target)?;
    let mut remaining = 256 * 1024 * 1024;
    let mut read_model = |name: &str| -> Result<String> {
        let entry = archive
            .by_name(name)
            .with_context(|| format!("В 3MF отсутствует {name}"))?;
        ensure!(
            entry.size() <= remaining,
            "Модели в архиве 3MF превышают 256 МиБ после распаковки"
        );
        let mut xml = String::new();
        entry.take(remaining + 1).read_to_string(&mut xml)?;
        remaining = remaining
            .checked_sub(xml.len() as u64)
            .context("Превышен лимит распаковки 3MF")?;
        Ok(xml)
    };
    let root_xml = read_model(&target)?;
    let doc = roxmltree::Document::parse(&root_xml)?;
    let root = doc.root_element();
    let scale = match root.attribute("unit").unwrap_or("millimeter") {
        "micron" => 0.001,
        "millimeter" => 1.,
        "centimeter" => 10.,
        "inch" => 25.4,
        "foot" => 304.8,
        "meter" => 1000.,
        unit => bail!("Неизвестная единица 3MF: {unit}"),
    };
    let mut streams = HashMap::new();
    for node in root
        .descendants()
        .filter(|node| matches!(node.tag_name().name(), "item" | "component"))
    {
        if let Some(path) = node.attribute((PRODUCTION, "path")) {
            let path = package_model_path(path)?;
            if path != target && !streams.contains_key(&path) {
                let xml = read_model(&path)?;
                streams.insert(path, xml);
            }
        }
    }
    let documents = streams
        .iter()
        .map(|(path, xml)| Ok((path.as_str(), roxmltree::Document::parse(xml)?)))
        .collect::<Result<Vec<_>>>()?;
    let parts = std::iter::once((target.as_str(), &doc))
        .chain(documents.iter().map(|(name, doc)| (*name, doc)))
        .map(|(name, doc)| {
            let resources = children(doc.root_element(), "resources")
                .next()
                .context("В 3MF нет ресурсов")?;
            let objects = children(resources, "object")
                .map(|node| Ok((attr(node, "id")?, node)))
                .collect::<Result<_>>()?;
            Ok((name, Model { objects, resources }))
        })
        .collect::<Result<_>>()?;
    let assembly = Assembly {
        parts,
        scale,
        root: &target,
    };
    let build = children(root, "build")
        .next()
        .context("В 3MF нет списка деталей")?;
    for item in children(build, "item") {
        let stream = assembly.referenced_stream(item, &target)?;
        assembly.add(
            p,
            &stream,
            attr(item, "objectid")?,
            transform(item)?,
            None,
            0,
        )?;
    }
    Ok(())
}

fn insert(
    p: &mut Project,
    name: &str,
    mesh: Mesh,
    group: Option<u32>,
    color: Option<[u8; 3]>,
) -> Result<()> {
    mesh.ensure_finite()?;
    let id = p.add(name, Kind::Imported, [0.; 3]);
    let part = p.get(id)?;
    part.mesh = mesh.into();
    part.group = group;
    part.color = color;
    Ok(())
}

fn triangulate_face(points: &[V3]) -> Result<Vec<[V3; 3]>> {
    if let [a, b, c] = points {
        return Ok(vec![[*a, *b, *c]]);
    }
    ensure!(points.len() <= 65_536, "Слишком сложный многоугольник");
    let p: Vec<_> = points.iter().copied().map(glam::Vec3::from_array).collect();
    let normal = p
        .iter()
        .copied()
        .zip(p.iter().copied().cycle().skip(1))
        .map(|(a, b)| a.cross(b))
        .sum::<glam::Vec3>();
    let dominant = normal.abs().max_position();
    let x = (dominant + 1) % 3;
    let y = (dominant + 2) % 3;
    let flattened = points
        .iter()
        .flat_map(|v| [v[x] as f64, v[y] as f64])
        .collect::<Vec<_>>();
    let triangles = earcutr::earcut(&flattened, &[], 2)
        .map_err(|_| anyhow::anyhow!("Не удалось разбить многоугольник"))?;
    Ok(triangles
        .chunks_exact(3)
        .map(|i| {
            let mut face = [points[i[0]], points[i[1]], points[i[2]]];
            let n = glam::Vec3::from_array(crate::model::normal(&face));
            if n.dot(normal) < 0. {
                face.swap(1, 2);
            }
            face
        })
        .collect())
}

pub fn import(p: &mut Project, path: &Path, unit_scale: f32) -> Result<String> {
    import_with_textures(p, path, unit_scale, &TextureSources::default())
}

pub fn import_with_textures(
    p: &mut Project,
    path: &Path,
    unit_scale: f32,
    textures: &TextureSources,
) -> Result<String> {
    ensure!(
        path.metadata()?.len() <= 256 * 1024 * 1024,
        "Файл превышает 256 МБ"
    );
    ensure!(
        unit_scale.is_finite() && unit_scale > 0.,
        "Масштаб единиц должен быть положительным"
    );
    if extension(path) == "zip" {
        return import_with_textures(p, &archive::unpack(path)?, unit_scale, textures);
    }
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Деталь");
    let converted = uses_blender(path).then(|| blender::convert(path)).transpose()?;
    let path = converted.as_deref().unwrap_or(path);
    let before = p.parts.len();
    let mut has_animation = false;
    match extension(path).as_str() {
        "3mf" => read_3mf(p, path)?,
        "esx" => esx::read(p, path, name)?,
        "ply" => ply::read(p, path, name, unit_scale)?,
        "glb" | "gltf" | "fbx" | "usd" | "usda" | "usdc" | "usdz" => {
            let asset = Asset::load_with_textures(path, textures)?;
            has_animation = !asset.clips().is_empty();
            asset.append(p, name, None, 0., &[])?;
        }
        "stl" => {
            let mut mesh = Mesh::read_stl(path)?;
            mesh.scale([unit_scale; 3]);
            insert(p, name, mesh, None, None)?;
        }
        "obj" => obj::read(p, path, name, unit_scale, textures)?,
        ext => bail!(
            "Формат .{ext} не поддерживается. Доступны {}",
            FILE_FORMATS.join(", ")
        ),
    }
    ensure!(p.parts.len() > before, "В файле нет деталей");
    let source = std::fs::canonicalize(path)?;
    for part in &mut p.parts[before..] {
        part.source = Some(source.clone());
        part.texture_sources = (!textures.is_empty()).then(|| textures.clone());
        part.has_animation = Some(has_animation);
    }
    p.selection = p.parts[before..].iter().map(|part| part.id).collect();
    Ok(format!(
        "Импортировано деталей — {}",
        p.parts.len() - before
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn production_3mf_resolves_split_models_from_build_and_components() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let file = folder.path().join("assembly.3mf");
        let mut archive = zip::ZipWriter::new(fs::File::create(&file)?);
        let child = r#"<model unit="millimeter">
<resources><object id="1" name="External"><mesh><vertices>
<vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="1" z="0"/>
</vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object></resources>
<build><item objectid="999"/></build></model>"#;
        let root = format!(
            r#"<model xmlns:p="{PRODUCTION}" unit="millimeter">
<resources><object id="1" name="Assembly"><components>
<component objectid="1" p:path="/3D/Objects/external%20part.model" transform="1 0 0 0 1 0 0 0 1 3 0 0"/>
</components></object></resources><build>
<item objectid="1" transform="1 0 0 0 1 0 0 0 1 2 0 0"/>
<item objectid="1" p:path="/3D/Objects/external%20part.model" transform="1 0 0 0 1 0 0 0 1 8 0 0"/>
</build></model>"#
        );
        for (path, data) in [
            (
                "_rels/.rels",
                r#"<Relationships><Relationship Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel" Target="/3D/3dmodel.model"/></Relationships>"#,
            ),
            ("3D/3dmodel.model", root.as_str()),
            ("3D/Objects/external part.model", child),
        ] {
            archive.start_file(path, zip::write::SimpleFileOptions::default())?;
            archive.write_all(data.as_bytes())?;
        }
        archive.finish()?;
        let mut project = Project::default();
        import(&mut project, &file, 1.)?;
        assert_eq!(project.parts.len(), 2);
        assert_eq!(project.parts[0].mesh.bounds().0[0], 5.);
        assert_eq!(project.parts[1].mesh.bounds().0[0], 8.);
        assert!(project.parts[0].group.is_some());
        assert!(package_model_path("/3D/%2e%2e/private.model").is_err());
        Ok(())
    }

    #[test]
    fn usd_mesh_respects_stage_axes_units_and_transform() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("scene.usda");
        fs::write(
            &path,
            r#"#usda 1.0
(
    upAxis = "Y"
    metersPerUnit = 0.01
)
def Xform "Root" {
    double3 xformOp:translate = (2, 3, 5)
    uniform token[] xformOpOrder = ["xformOp:translate"]
    def Mesh "Triangle" {
        point3f[] points = [(0, 0, 0), (1, 0, 0), (0, 1, 0)]
        int[] faceVertexCounts = [3]
        int[] faceVertexIndices = [0, 1, 2]
    }
}"#,
        )?;
        let mut project = Project::default();
        import(&mut project, &path, 1.)?;
        assert_eq!(project.parts[0].mesh.tris[0][0], [20., -50., 30.]);
        let archive = folder.path().join("scene.usdz");
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive)?);
        zip.start_file(
            "scene.usda",
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)
                .with_alignment(64),
        )?;
        zip.write_all(&fs::read(path)?)?;
        zip.finish()?;
        let mut packaged = Project::default();
        import(&mut packaged, &archive, 1.)?;
        assert_eq!(packaged.parts[0].mesh.tris, project.parts[0].mesh.tris);
        Ok(())
    }

    #[test]
    #[ignore = "uses a public GLB or FBX fixture supplied in THOD3D_TEST_GLTF / THOD3D_TEST_FBX"]
    fn animated_model_advances_within_a_clip() -> Result<()> {
        for variable in ["THOD3D_TEST_GLTF", "THOD3D_TEST_FBX"] {
            let path = std::env::var_os(variable).with_context(|| format!("Нет {variable}"))?;
            let asset = Asset::load(Path::new(&path))?;
            let clips = asset.clips();
            let clip = clips
                .first()
                .with_context(|| format!("Нет клипа в {variable}"))?;
            assert!(clip.duration > 0.);
            let mut first = Project::default();
            let mut later = Project::default();
            asset.append(&mut first, "Test", Some(0), 0., &[])?;
            asset.append(&mut later, "Test", Some(0), clip.duration * 0.4, &[])?;
            assert!(
                first
                    .parts
                    .iter()
                    .zip(&later.parts)
                    .any(|(a, b)| a.mesh.tris != b.mesh.tris),
                "{variable}"
            );
            if variable == "THOD3D_TEST_GLTF" {
                assert!(first.parts.iter().any(|p| p.render_texture().is_some()));
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "uses a user-provided sample set by THOD3D_TEST_ESX"]
    fn polycam_plan_imports_walls_and_floors() -> Result<()> {
        let path = std::env::var_os("THOD3D_TEST_ESX").context("Нет THOD3D_TEST_ESX")?;
        let mut project = Project::default();
        import(&mut project, Path::new(&path), 1.)?;
        project.validate()?;
        assert!(
            project
                .parts
                .iter()
                .filter(|part| part.name.starts_with("Стена"))
                .count()
                > 20
        );
        assert!(project.groups.iter().any(|group| group.name == "Полы"));
        Ok(())
    }

    #[test]
    #[ignore = "uses the external animated USDZ in THOD3D_TEST_USDZ"]
    fn animated_usdz_preserves_textures_and_moves_skin() -> Result<()> {
        let path = std::env::var_os("THOD3D_TEST_USDZ").context("Нет THOD3D_TEST_USDZ")?;
        let asset = Asset::load(Path::new(&path))?;
        let clips = asset.clips();
        let clip = clips.first().context("В USDZ нет доступного клипа")?;
        assert!((clip.duration - 22.6333).abs() < 0.1);
        let mut first = Project::default();
        let mut later = Project::default();
        asset.append(&mut first, "USDZ", Some(0), 0., &[])?;
        asset.append(&mut later, "USDZ", Some(0), 3., &[])?;
        let textured = first
            .parts
            .iter()
            .filter(|p| p.render_texture().is_some())
            .count();
        assert!(
            textured >= 15,
            "USDZ textured parts: {textured} of {}",
            first.parts.len()
        );
        let changed = first
            .parts
            .iter()
            .zip(&later.parts)
            .filter(|(a, b)| {
                a.mesh.tris.iter().zip(&b.mesh.tris).any(|(a, b)| {
                    a.iter()
                        .flatten()
                        .zip(b.iter().flatten())
                        .any(|(a, b)| (a - b).abs() > 0.01)
                })
            })
            .count();
        assert!(changed >= 10, "USDZ animated pieces: {changed}");
        Ok(())
    }

    #[test]
    #[ignore = "uses the external large 2M-triangle GLB in THOD3D_TEST_LARGE_GLB"]
    fn large_glb_import_keeps_embedded_color_and_accepts_texture_directory() -> Result<()> {
        let path = std::path::PathBuf::from(
            std::env::var_os("THOD3D_TEST_LARGE_GLB").context("Нет THOD3D_TEST_LARGE_GLB")?,
        );
        let directory = path
            .parent()
            .and_then(Path::parent)
            .map(|p| p.join("textures"))
            .context("Нет папки текстур")?;
        assert!(directory.is_dir());
        let sources = TextureSources {
            directory: Some(directory),
            files: Vec::new(),
        };
        assert!(sources.find("gltf_embedded_1").is_some());
        let mut project = Project::default();
        import_with_textures(&mut project, &path, 1., &sources)?;
        assert_eq!(project.parts[0].mesh.tris.len(), 2_000_000);
        assert!(project.parts[0].render_texture().is_some());
        assert!(project.parts[0].texture_sources.is_some());
        Ok(())
    }
}
