use crate::model::{Mesh, V3};
use anyhow::{ensure, Context, Result};
use manifold_csg::{CrossSection, Manifold};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Serialize, Deserialize)]
pub struct Hole {
    pub point: V3,
    pub inward: V3,
    pub diameter: f32,
    pub depth: Option<f32>,
    #[serde(default = "crate::model::identity_xf")]
    pub frame: crate::model::M3,
}

pub fn vertex_key(p: V3) -> [i64; 3] {
    p.map(|x| (f64::from(x) * 100_000.).round() as i64)
}

pub fn solid(mesh: &Mesh) -> Result<Manifold> {
    mesh.ensure_finite()?;
    let mut points = HashMap::new();
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for tri in &mesh.tris {
        for &v in tri {
            let i = *points.entry(vertex_key(v)).or_insert_with(|| {
                let i = vertices.len() as u64 / 3;
                vertices.extend(v.map(f64::from));
                i
            });
            indices.push(i);
        }
    }
    // Some STL files use consistently inward normals.
    let signed_volume: f64 = mesh
        .tris
        .iter()
        .map(|[a, b, c]| {
            let [a, b, c] = [a.map(f64::from), b.map(f64::from), c.map(f64::from)];
            a[0] * (b[1] * c[2] - b[2] * c[1])
                + a[1] * (b[2] * c[0] - b[0] * c[2])
                + a[2] * (b[0] * c[1] - b[1] * c[0])
        })
        .sum();
    if signed_volume < 0. {
        for tri in indices.chunks_exact_mut(3) {
            tri.swap(1, 2);
        }
    }
    Manifold::from_mesh_f64(&vertices, 3, &indices)
        .context("Нужна замкнутая сетка с согласованными нормалями")
}

pub fn mesh(solid: &Manifold) -> Result<Mesh> {
    solid
        .status()
        .context("Геометрическое ядро не смогло построить тело")?;
    let (vertices, stride, indices) = solid.to_mesh_f64();
    ensure!(!indices.is_empty(), "Операция оставила пустую сетку");
    let get = |i| {
        let i = i as usize * stride;
        [
            vertices[i] as f32,
            vertices[i + 1] as f32,
            vertices[i + 2] as f32,
        ]
    };
    let mesh = Mesh {
        tris: indices
            .chunks_exact(3)
            .map(|t| [get(t[0]), get(t[1]), get(t[2])])
            .collect(),
    };
    mesh.ensure_finite()?;
    Ok(mesh)
}

pub fn dot(a: V3, b: V3) -> f32 {
    (0..3).map(|i| a[i] * b[i]).sum()
}
pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub fn unit(v: V3) -> Result<V3> {
    let length = dot(v, v).sqrt();
    ensure!(
        length.is_finite() && length > 1e-8,
        "Задайте ненулевое направление"
    );
    Ok(v.map(|x| x / length))
}

pub fn drill(input: &Mesh, hole: &Hole) -> Result<Mesh> {
    ensure!(
        hole.diameter.is_finite() && hole.diameter > 0.,
        "Диаметр должен быть положительным"
    );
    let axis = unit(hole.inward)?;
    let u = unit(cross(
        if axis[2].abs() > 0.9 {
            [1., 0., 0.]
        } else {
            [0., 0., 1.]
        },
        axis,
    ))?;
    let v = cross(axis, u);
    let [lo, hi] = [input.bounds().0, input.bounds().1];
    let projections = (0..8)
        .map(|i| {
            dot(
                std::array::from_fn(|k| {
                    (if i & (1 << k) == 0 { lo[k] } else { hi[k] }) - hole.point[k]
                }),
                axis,
            )
        })
        .collect::<Vec<_>>();
    let (start, end) = match hole.depth {
        Some(d) => {
            ensure!(d.is_finite() && d > 0., "Глубина должна быть положительной");
            (-0.05, d)
        }
        None => (
            projections.iter().fold(0., |a, b| b.min(a)) - 0.05,
            projections.iter().fold(0., |a, b| b.max(a)) + 0.05,
        ),
    };
    let origin: V3 = std::array::from_fn(|i| hole.point[i] + start * axis[i]);
    let r = f64::from(hole.diameter) / 2.;
    let tool = Manifold::cylinder(f64::from(end - start), r, r, 64, false).transform(&[
        f64::from(u[0]),
        f64::from(u[1]),
        f64::from(u[2]),
        f64::from(v[0]),
        f64::from(v[1]),
        f64::from(v[2]),
        f64::from(axis[0]),
        f64::from(axis[1]),
        f64::from(axis[2]),
        f64::from(origin[0]),
        f64::from(origin[1]),
        f64::from(origin[2]),
    ]);
    let base = solid(input)?;
    let out = base.difference(&tool);
    out.status()?;
    ensure!(
        out.volume() < base.volume() - 1e-5,
        "Отверстие не пересекает выбранную деталь"
    );
    mesh(&out)
}

/// Прямоугольный вырез width × height мм вокруг точки грани; inward — внутрь детали.
pub fn pocket(
    input: &Mesh,
    point: V3,
    inward: V3,
    width: f32,
    height: f32,
    depth: Option<f32>,
) -> Result<Mesh> {
    ensure!(
        width.is_finite() && width > 0. && height.is_finite() && height > 0.,
        "Ширина и высота выреза должны быть положительными"
    );
    let axis = unit(inward)?;
    // Для верхних и нижних граней ширина идёт вдоль X, для стенок — по горизонтали.
    let u = unit(cross(
        if axis[2].abs() > 0.9 {
            [0., 1., 0.]
        } else {
            [0., 0., 1.]
        },
        axis,
    ))?;
    let v = cross(axis, u);
    let [lo, hi] = [input.bounds().0, input.bounds().1];
    let reach = (0..8)
        .map(|i| {
            dot(
                std::array::from_fn(|k| (if i & (1 << k) == 0 { lo[k] } else { hi[k] }) - point[k]),
                axis,
            )
        })
        .collect::<Vec<_>>();
    let (start, end) = match depth {
        Some(d) => {
            ensure!(d.is_finite() && d > 0., "Глубина должна быть положительной");
            (-0.05, d)
        }
        None => (
            reach.iter().fold(0., |a, b| b.min(a)) - 0.05,
            reach.iter().fold(0., |a, b| b.max(a)) + 0.05,
        ),
    };
    let mut tool = Mesh::default();
    tool.add_box(
        [-width / 2., -height / 2., start],
        [width / 2., height / 2., end],
        false,
        false,
    );
    for tri in &mut tool.tris {
        for p in tri.iter_mut() {
            let [x, y, z] = *p;
            *p = std::array::from_fn(|i| point[i] + u[i] * x + v[i] * y + axis[i] * z);
        }
    }
    let base = solid(input)?;
    let out = base.difference(&solid(&tool)?);
    out.status()?;
    ensure!(
        out.volume() < base.volume() - 1e-5,
        "Вырез не пересекает выбранную деталь"
    );
    mesh(&out)
}

pub fn extrusion(points: &[[f64; 2]], height: f32) -> Result<Mesh> {
    ensure!(
        (3..=1024).contains(&points.len()) && points.iter().flatten().all(|v| v.is_finite()),
        "Нужен замкнутый контур из 3–1024 точек"
    );
    ensure!(height > 0., "Высота должна быть положительной");
    let mut contour = points.to_vec();
    let area: f64 = points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .map(|(a, b)| a[0] * b[1] - a[1] * b[0])
        .sum();
    if area < 0. {
        contour.reverse();
    }
    mesh(&CrossSection::from_polygons(&[contour]).extrude(f64::from(height)))
}

pub fn shells(mesh: &Mesh) -> Vec<Mesh> {
    let mut links = HashMap::new();
    let mut parents: Vec<usize> = (0..mesh.tris.len()).collect();
    fn root(parents: &mut [usize], mut i: usize) -> usize {
        while parents[i] != i {
            parents[i] = parents[parents[i]];
            i = parents[i];
        }
        i
    }
    for (i, tri) in mesh.tris.iter().enumerate() {
        for &v in tri {
            let previous = *links.entry(vertex_key(v)).or_insert(i);
            let a = root(&mut parents, i);
            let b = root(&mut parents, previous);
            parents[a] = b;
        }
    }
    let mut groups = std::collections::BTreeMap::<_, Mesh>::new();
    for (i, &tri) in mesh.tris.iter().enumerate() {
        groups
            .entry(root(&mut parents, i))
            .or_default()
            .tris
            .push(tri);
    }
    groups.into_values().collect()
}

pub fn repair(input: &Mesh) -> Result<Mesh> {
    let mut seen = std::collections::HashSet::new();
    let mut output = Mesh::default();
    for &tri in &input.tris {
        let mut key = tri.map(vertex_key);
        key.sort_unstable();
        if key[0] != key[1]
            && key[1] != key[2]
            && crate::model::normal(&tri) != [0.; 3]
            && seen.insert(key)
        {
            output.tris.push(tri);
        }
    }
    output.ensure_finite()?;
    ensure!(
        output.tris.len() != input.tris.len(),
        "Дублированные и вырожденные грани не найдены"
    );
    Ok(output)
}
