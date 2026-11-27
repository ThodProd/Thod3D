use crate::{
    commands::Project,
    model::{Kind, Mesh, V3},
};
use anyhow::{bail, ensure, Context, Result};
use std::{collections::HashMap, fs, io::Read, path::Path};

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

impl Model<'_, '_> {
    fn add(
        &self,
        p: &mut Project,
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
        let node = *self.objects.get(&obj).context("Не найден компонент 3MF")?;
        let fallback = format!("Деталь {obj}");
        let name = node
            .attribute("name")
            .filter(|s| !s.is_empty())
            .unwrap_or(&fallback);
        if let Some(components) = children(node, "components").next() {
            let parent = p.add_group(name, group);
            for item in children(components, "component") {
                ensure!(
                    !item.attributes().any(|a| a.name() == "path"),
                    "Внешние компоненты 3MF пока не поддерживаются"
                );
                self.add(
                    p,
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
            for t in children(triangles, "triangle") {
                let get = |key| -> Result<V3> {
                    vertices
                        .get(attr::<usize>(t, key)?)
                        .copied()
                        .context("Индекс вершины вне диапазона")
                };
                let mut tri = [get("v1")?, get("v2")?, get("v3")?];
                if determinant < 0. {
                    tri.swap(1, 2);
                }
                tris.push(tri);
            }
            insert(p, name, Mesh { tris }, group, color(self.resources, node))?;
        } else {
            bail!("Объект 3MF не содержит сетку или компоненты");
        }
        Ok(())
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
        .find(|n| n.attribute("Type").is_some_and(|s| s.ends_with("/3dmodel")))
        .and_then(|n| n.attribute("Target"))
        .context("В 3MF нет ссылки на модель")?;
    let mut xml = String::new();
    let mut entry = archive.by_name(target.trim_start_matches('/'))?;
    ensure!(
        entry.size() <= 256 * 1024 * 1024,
        "XML 3MF превышает 256 МБ"
    );
    entry.read_to_string(&mut xml)?;
    let doc = roxmltree::Document::parse(&xml)?;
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
    let resources = children(root, "resources")
        .next()
        .context("В 3MF нет ресурсов")?;
    let objects = children(resources, "object")
        .map(|n| Ok((attr(n, "id")?, n)))
        .collect::<Result<_>>()?;
    let model = Model {
        objects,
        resources,
        scale,
    };
    let build = children(root, "build")
        .next()
        .context("В 3MF нет списка деталей")?;
    for item in children(build, "item") {
        model.add(p, attr(item, "objectid")?, transform(item)?, None, 0)?;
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

pub fn import(p: &mut Project, path: &Path, unit_scale: f32) -> Result<String> {
    ensure!(
        path.metadata()?.len() <= 256 * 1024 * 1024,
        "Файл превышает 256 МБ"
    );
    ensure!(
        unit_scale.is_finite() && unit_scale > 0.,
        "Масштаб единиц должен быть положительным"
    );
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Деталь");
    let before = p.parts.len();
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "3mf" => read_3mf(p, path)?,
        "stl" => {
            let mut mesh = Mesh::read_stl(path)?;
            mesh.scale([unit_scale; 3]);
            insert(p, name, mesh, None, None)?;
        }
        "obj" => {
            let mut stream = std::io::BufReader::new(fs::File::open(path)?);
            let (objects, _) = tobj::load_obj_buf(
                &mut stream,
                &tobj::LoadOptions {
                    triangulate: true,
                    single_index: true,
                    ignore_points: true,
                    ignore_lines: true,
                    ..Default::default()
                },
                |_| Ok((Vec::new(), Default::default())),
            )?;
            let group = (objects.len() > 1).then(|| p.add_group(name, None));
            for object in objects {
                let vertices: Vec<_> = object
                    .mesh
                    .positions
                    .chunks_exact(3)
                    .map(|v| [v[0] * unit_scale, v[1] * unit_scale, v[2] * unit_scale])
                    .collect();
                let tris = object
                    .mesh
                    .indices
                    .chunks_exact(3)
                    .map(|t| {
                        let get = |i| {
                            vertices
                                .get(i as usize)
                                .copied()
                                .context("Неверный индекс в OBJ")
                        };
                        Ok([get(t[0])?, get(t[1])?, get(t[2])?])
                    })
                    .collect::<Result<_>>()?;
                insert(p, &object.name, Mesh { tris }, group, None)?;
            }
        }
        ext => bail!("Формат .{ext} не поддерживается. Доступны STL, OBJ и 3MF"),
    }
    ensure!(p.parts.len() > before, "В файле нет деталей");
    let source = std::fs::canonicalize(path)?;
    for part in &mut p.parts[before..] {
        part.source = Some(source.clone());
    }
    p.selection = p.parts[before..].iter().map(|part| part.id).collect();
    Ok(format!(
        "Импортировано деталей — {}",
        p.parts.len() - before
    ))
}
