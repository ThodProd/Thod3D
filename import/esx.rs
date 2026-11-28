use crate::{
    commands::Project,
    model::{Mesh, V3},
};
use anyhow::{bail, ensure, Context, Result};
use glam::Vec2;
use std::{collections::HashMap, fs::File, io::Read, path::Path};

const UNITS: f32 = 0.2;
const POLYCAM: &str = "http://polycam.ai/fif-extensions";
const MAX_XML: u64 = 16 * 1024 * 1024;

pub(super) fn read(project: &mut Project, path: &Path, name: &str) -> Result<()> {
    let mut zip = zip::ZipArchive::new(File::open(path)?)?;
    ensure!(zip.len() <= 512, "Слишком много вложений в ESX");
    for index in 0..zip.len() {
        let entry = zip.by_index(index)?;
        if !entry.name().to_ascii_lowercase().ends_with(".xml") || entry.size() > MAX_XML {
            continue;
        }
        let mut xml = String::new();
        if entry.take(MAX_XML + 1).read_to_string(&mut xml).is_err() || xml.len() as u64 > MAX_XML {
            continue;
        }
        let Ok(doc) = roxmltree::Document::parse(&xml) else {
            continue;
        };
        let Some(sketch) = doc
            .descendants()
            .find(|node| node.has_tag_name("SKETCHDOCUMENT"))
        else {
            continue;
        };
        if sketch
            .descendants()
            .any(|node| node.has_tag_name("COORDINATE3"))
        {
            return read_sketch(project, sketch, name);
        }
    }
    bail!("В ESX нет открытого плана помещений FIF. Поддерживаются планы, экспортированные из Polycam")
}

fn value(node: roxmltree::Node<'_, '_>, attr: &str) -> Option<f32> {
    node.attribute(attr)?
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
}

fn read_sketch(project: &mut Project, sketch: roxmltree::Node<'_, '_>, name: &str) -> Result<()> {
    let text = sketch
        .descendants()
        .find(|node| node.has_tag_name("COORDINATE3"))
        .and_then(|node| node.text())
        .context("Координаты плана ESX отсутствуют")?;
    let coordinates = text
        .split_whitespace()
        .map(str::parse::<f32>)
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(
        coordinates.len() % 3 == 0 && coordinates.iter().all(|f| f.is_finite()),
        "Координаты плана ESX повреждены"
    );
    let vertices: Vec<V3> = coordinates
        .chunks_exact(3)
        .map(|p| [p[0] * UNITS, p[1] * UNITS, p[2] * UNITS])
        .collect();
    let levels: Vec<_> = sketch
        .descendants()
        .filter(|node| node.has_tag_name("SKETCHLEVEL"))
        .collect();
    let ground = levels
        .iter()
        .filter_map(|level| value(*level, "floorElevation"))
        .reduce(f32::min)
        .unwrap_or_default()
        * UNITS;
    let building = project.add_group(name, None);
    for (index, level) in levels.into_iter().enumerate() {
        let level_group = project.add_group(&format!("Этаж {}", index + 1), Some(building));
        let walls = project.add_group("Стены и проёмы", Some(level_group));
        let floors = project.add_group("Полы", Some(level_group));
        let base = value(level, "floorElevation").unwrap_or_default() * UNITS;
        let rooms: HashMap<_, _> = level
            .children()
            .filter(|node| node.has_tag_name("SKETCHROOM"))
            .filter_map(|room| Some((room.attribute("id")?.trim_start_matches("SKT"), room)))
            .collect();
        let corners: HashMap<_, _> = level
            .children()
            .filter(|node| node.has_tag_name("SKETCHLEVELVERTEX"))
            .filter_map(|point| {
                let index = point.attribute("vertex")?.parse::<usize>().ok()?;
                Some((
                    point.attribute("id")?.trim_start_matches("SKT"),
                    *vertices.get(index)?,
                ))
            })
            .collect();
        for wall in level
            .children()
            .filter(|node| node.has_tag_name("SKETCHWALL"))
        {
            let [a, b] = wall
                .attribute("vertexIDs")
                .unwrap_or("")
                .split_whitespace()
                .filter_map(|id| corners.get(id).copied())
                .collect::<Vec<_>>()
                .try_into()
                .map_err(|_| anyhow::anyhow!("У стены ESX отсутствуют две вершины"))?;
            let p = Vec2::new(a[0], a[1]);
            let delta = Vec2::new(b[0], b[1]) - p;
            let length = delta.length();
            if length < 0.01 {
                continue;
            }
            let axis = delta / length;
            let height = wall
                .attribute("roomIDs")
                .unwrap_or("")
                .split_whitespace()
                .filter_map(|id| rooms.get(id))
                .filter_map(|room| value(*room, "ceilingHeight"))
                .reduce(f32::max)
                .map_or(2700., |height| height * UNITS);
            let width = value(wall, "thickness").map_or(100., |width| width * UNITS);
            if height <= 0. || width <= 0. {
                continue;
            }
            let openings = wall
                .children()
                .filter(|node| node.has_tag_name("SKETCHWALLOPENING"))
                .filter_map(|opening| {
                    let corners: Vec<_> = opening
                        .attribute("coordIndex")?
                        .split_whitespace()
                        .filter_map(|index| vertices.get(index.parse::<usize>().ok()?))
                        .collect();
                    if corners.len() < 2 {
                        return None;
                    }
                    let mut lo = Vec2::splat(f32::INFINITY);
                    let mut hi = Vec2::splat(f32::NEG_INFINITY);
                    for &[x, y, z] in corners {
                        let point = Vec2::new((Vec2::new(x, y) - p).dot(axis), z - base);
                        lo = lo.min(point);
                        hi = hi.max(point);
                    }
                    lo = lo.clamp(Vec2::ZERO, Vec2::new(length, height));
                    hi = hi.clamp(Vec2::ZERO, Vec2::new(length, height));
                    ((hi - lo).min_element() > 0.05).then_some((lo, hi))
                })
                .collect::<Vec<_>>();
            ensure!(openings.len() <= 128, "Слишком много проёмов в стене ESX");
            let mut mesh = wall_mesh(length, width, height, &openings);
            for point in mesh.tris.iter_mut().flatten() {
                let world = p + axis * point[0] + axis.perp() * point[1];
                *point = [world.x, world.y, point[2] + base - ground];
            }
            if !mesh.tris.is_empty() {
                let label = format!("Стена {}", wall.attribute("id").unwrap_or(""));
                super::insert(
                    project,
                    label.trim_end(),
                    mesh,
                    Some(walls),
                    Some([221, 223, 222]),
                )?;
            }
        }
        for room in rooms.values() {
            let Some(text) = room.attribute((POLYCAM, "polygon")) else {
                continue;
            };
            let polygon: Vec<_> = text
                .split_whitespace()
                .filter_map(|pair| {
                    let mut values = pair.split(',');
                    let x = values.next()?.parse::<f32>().ok()?;
                    let y = values.next()?.parse::<f32>().ok()?;
                    (x.is_finite() && y.is_finite()).then_some([x * UNITS, y * UNITS])
                })
                .collect();
            if polygon.len() < 3 {
                continue;
            }
            let mesh = floor_mesh(&polygon, base - ground)?;
            let name = room
                .descendants()
                .find(|node| node.has_tag_name("SKETCHLABEL"))
                .and_then(|node| node.text())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Пол помещения");
            super::insert(project, name, mesh, Some(floors), Some([169, 159, 143]))?;
        }
    }
    Ok(())
}

fn wall_mesh(length: f32, width: f32, height: f32, openings: &[(Vec2, Vec2)]) -> Mesh {
    let crosses = |end, axis| {
        let mut values = vec![0., end];
        values.extend(openings.iter().flat_map(|(lo, hi)| [lo[axis], hi[axis]]));
        values.sort_by(f32::total_cmp);
        values.dedup_by(|x, y| (*x - *y).abs() < 0.005);
        values
    };
    let x = crosses(length, 0);
    let z = crosses(height, 1);
    let nx = x.len() - 1;
    let nz = z.len() - 1;
    let solid = |i: usize, j: usize| {
        if i >= nx || j >= nz {
            return false;
        }
        let center = Vec2::new((x[i] + x[i + 1]) * 0.5, (z[j] + z[j + 1]) * 0.5);
        !openings
            .iter()
            .any(|(lo, hi)| center.cmpgt(*lo).all() && center.cmplt(*hi).all())
    };
    let mut tris = Vec::new();
    for i in 0..nx {
        for j in 0..nz {
            if !solid(i, j) {
                continue;
            }
            let [x0, x1, y0, y1, z0, z1] =
                [x[i], x[i + 1], -width * 0.5, width * 0.5, z[j], z[j + 1]];
            let [a, b, c, d, e, f, g, h] = [
                [x0, y0, z0],
                [x1, y0, z0],
                [x1, y1, z0],
                [x0, y1, z0],
                [x0, y0, z1],
                [x1, y0, z1],
                [x1, y1, z1],
                [x0, y1, z1],
            ];
            let mut quad = |a, b, c, d| tris.extend([[a, b, c], [a, c, d]]);
            quad(a, b, f, e);
            quad(c, d, h, g);
            if !solid(i.wrapping_sub(1), j) {
                quad(d, a, e, h);
            }
            if !solid(i + 1, j) {
                quad(b, c, g, f);
            }
            if !solid(i, j.wrapping_sub(1)) {
                quad(a, d, c, b);
            }
            if !solid(i, j + 1) {
                quad(e, f, g, h);
            }
        }
    }
    Mesh { tris }
}

fn floor_mesh(polygon: &[[f32; 2]], z: f32) -> Result<Mesh> {
    let ordinates: Vec<_> = polygon.iter().flatten().map(|v| f64::from(*v)).collect();
    let indices = earcutr::earcut(&ordinates, &[], 2)
        .map_err(|_| anyhow::anyhow!("Неверный контур комнаты ESX"))?;
    let mut tris = Vec::new();
    // The room outline bounds a shallow slab below the wall base.
    let vertex = |index: usize, offset: f32| [polygon[index][0], polygon[index][1], z + offset];
    for face in indices.chunks_exact(3) {
        let mut top = [
            vertex(face[0], 0.),
            vertex(face[1], 0.),
            vertex(face[2], 0.),
        ];
        if crate::model::normal(&top)[2] < 0. {
            top.swap(1, 2);
        }
        tris.push(top);
        let [a, b, c] = top.map(|[x, y, z]| [x, y, z - 30.]);
        tris.push([a, c, b]);
    }
    let edge = |i| (i + 1) % polygon.len();
    let area = (0..polygon.len())
        .map(|i| {
            let [x, y] = polygon[i];
            let [nx, ny] = polygon[edge(i)];
            x * ny - y * nx
        })
        .sum::<f32>();
    for i in 0..polygon.len() {
        let (a, b) = if area >= 0. {
            (i, edge(i))
        } else {
            (edge(i), i)
        };
        tris.push([vertex(a, -30.), vertex(b, -30.), vertex(b, 0.)]);
        tris.push([vertex(a, -30.), vertex(b, 0.), vertex(a, 0.)]);
    }
    Ok(Mesh { tris })
}
