use crate::model::{Mesh, V3};
use anyhow::{ensure, Context, Result};
use manifold_csg::{CrossSection, Manifold};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug)]
pub struct MissedCut(pub &'static str);

impl std::fmt::Display for MissedCut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for MissedCut {}

#[derive(Clone, Serialize, Deserialize)]
pub struct Hole {
    pub point: V3,
    pub inward: V3,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_inward: Option<V3>,
    pub diameter: f32,
    pub depth: Option<f32>,
    #[serde(default = "crate::model::identity_xf")]
    pub frame: crate::model::M3,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileCut>,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror_peer: Option<usize>,
}

impl Hole {
    pub fn title(&self) -> &'static str {
        match &self.profile {
            Some(cut) if cut.pull.as_ref().is_some_and(|pull| pull.distance > 0.) => "Выдавливание",
            Some(_) => "Вырез",
            None => "Отверстие",
        }
    }
}

fn enabled_by_default() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum Profile {
    Ellipse {
        width: f32,
        height: f32,
    },
    Rectangle {
        width: f32,
        height: f32,
        radius: f32,
    },
    Polygon {
        points: Vec<[f64; 2]>,
    },
}

impl Profile {
    pub fn contour(&self) -> Result<Vec<[f64; 2]>> {
        let dimensions = |width: f32, height: f32| {
            ensure!(
                [width, height]
                    .into_iter()
                    .all(|v| (0.0001..=1e6).contains(&v)),
                "Введите положительные размеры профиля"
            );
            Ok((f64::from(width) / 2., f64::from(height) / 2.))
        };
        Ok(match self {
            Self::Ellipse { width, height } => {
                let (x, y) = dimensions(*width, *height)?;
                (0..64)
                    .map(|i| {
                        let (sin, cos) = (f64::from(i) * std::f64::consts::TAU / 64.).sin_cos();
                        [x * cos, y * sin]
                    })
                    .collect()
            }
            Self::Rectangle {
                width,
                height,
                radius,
            } => {
                let (x, y) = dimensions(*width, *height)?;
                let r = f64::from(*radius);
                ensure!(
                    (0. ..=x.min(y)).contains(&r),
                    "Радиус превышает половину стороны выреза"
                );
                if r == 0. {
                    vec![[x, y], [-x, y], [-x, -y], [x, -y]]
                } else {
                    [
                        [x - r, y - r],
                        [r - x, y - r],
                        [r - x, r - y],
                        [x - r, r - y],
                    ]
                    .into_iter()
                    .enumerate()
                    .flat_map(|(corner, [cx, cy])| {
                        (0..=16).map(move |step| {
                            let angle = (corner as f64 + f64::from(step) / 16.)
                                * std::f64::consts::FRAC_PI_2;
                            [cx + r * angle.cos(), cy + r * angle.sin()]
                        })
                    })
                    .collect()
                }
            }
            Self::Polygon { points } => {
                let area: f64 = points
                    .iter()
                    .zip(points.iter().cycle().skip(1))
                    .map(|(a, b)| a[0] * b[1] - a[1] * b[0])
                    .sum();
                ensure!(
                    (3..=1024).contains(&points.len())
                        && points
                            .iter()
                            .flatten()
                            .all(|x| x.is_finite() && x.abs() <= 1e6)
                        && area.abs() > 1e-8,
                    "Нужен замкнутый контур из 3–1024 точек ненулевой площади"
                );
                let mut points = points.clone();
                if area < 0. {
                    points.reverse();
                }
                points
            }
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ProfileCut {
    pub profile: Profile,
    #[serde(default)]
    pub angle: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<Pull>,
}

impl ProfileCut {
    pub fn reflected(&self, angle: f32) -> Self {
        let mut cut = self.clone();
        cut.angle = angle;
        if let Profile::Polygon { points } = &mut cut.profile {
            for point in points {
                point[1] = -point[1];
            }
        }
        cut
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Pull {
    pub distance: f32,
    #[serde(default)]
    pub symmetric: bool,
    #[serde(default)]
    pub taper: f32,
}

pub fn cut_axes(inward: V3, angle: f32) -> Result<[V3; 3]> {
    ensure!(angle.is_finite(), "Некорректный угол");
    let axis = unit(inward)?;
    let seed = if axis[2].abs() > 0.9 {
        [0., 1., 0.]
    } else {
        [0., 0., 1.]
    };
    let u = unit(cross(seed, axis))?;
    let v = cross(axis, u);
    let (s, c) = angle.to_radians().sin_cos();
    Ok([
        std::array::from_fn(|i| c * u[i] + s * v[i]),
        std::array::from_fn(|i| c * v[i] - s * u[i]),
        axis,
    ])
}

#[derive(Clone, Serialize, Deserialize)]
pub struct EdgeFinish {
    pub anchor: V3,
    pub directions: [V3; 2],
    pub size: f32,
    pub rounded: bool,
}

pub fn finish_box_edges(
    input: &Mesh,
    faces: &[usize],
    size: f32,
    rounded: bool,
) -> Result<(Mesh, Vec<EdgeFinish>)> {
    ensure!(!faces.is_empty(), "Выберите поверхности детали");
    ensure!(
        size.is_finite() && size > 0.,
        "Размер обработки должен быть положительным"
    );
    let mut planes: Vec<(V3, f32)> = Vec::new();
    for tri in &input.tris {
        let outward = unit(crate::model::normal(tri))?;
        let offset = dot(tri[0], outward);
        if !planes
            .iter()
            .any(|&(n, d)| dot(n, outward) > 0.9999 && (d - offset).abs() < 0.001)
        {
            planes.push((outward, offset));
        }
    }
    let box_planes = planes.len() == 6
        && planes.iter().enumerate().all(|(i, &(a, _))| {
            planes[i + 1..].iter().all(|&(b, _)| {
                let relation = dot(a, b);
                relation < -0.9999 || relation.abs() < 0.0001
            })
        });
    ensure!(box_planes, "Нужен прямоугольный параллелепипед");
    let mut active = [false; 6];
    for &index in faces {
        let tri = input
            .tris
            .get(index)
            .context("Выбранная поверхность изменилась")?;
        let outward = crate::model::normal(tri);
        let index = planes
            .iter()
            .position(|&(normal, _)| dot(normal, outward) > 0.9999)
            .context("Не найдена плоскость выбранной грани")?;
        active[index] = true;
    }
    for &(normal, offset) in &planes {
        let opposite = planes
            .iter()
            .find(|&&(other, _)| dot(normal, other) < -0.9999)
            .context("Не найдена противоположная грань")?;
        ensure!(
            size * 2. < offset + opposite.1,
            "Размер должен быть меньше половины толщины детали"
        );
    }
    let mut result = solid(input)?;
    let (lo, hi) = input.bounds();
    let center = crate::scene::scale(crate::scene::add(lo, hi), 0.5);
    let mut marks = Vec::new();
    for (i, &(a, da)) in planes.iter().enumerate() {
        for (j, &(b, db)) in planes.iter().enumerate().skip(i + 1) {
            if (!active[i] && !active[j]) || dot(a, b).abs() >= 0.0001 {
                continue;
            }
            let inset = size
                * if rounded {
                    1. - std::f32::consts::FRAC_1_SQRT_2
                } else {
                    0.5
                };
            let anchor = std::array::from_fn(|axis| {
                center[axis]
                    + (da - dot(a, center) - inset) * a[axis]
                    + (db - dot(b, center) - inset) * b[axis]
            });
            marks.push(EdgeFinish {
                anchor,
                directions: [a, b],
                size,
                rounded,
            });
            let steps = if rounded { 12 } else { 2 };
            for step in 1..steps {
                let angle = std::f64::consts::FRAC_PI_2 * f64::from(step) / f64::from(steps);
                let (s, c) = angle.sin_cos();
                let normal =
                    std::array::from_fn(|axis| f64::from(a[axis]) * c + f64::from(b[axis]) * s);
                let offset = if rounded {
                    f64::from(da - size) * c + f64::from(db - size) * s + f64::from(size)
                } else {
                    f64::from(da) * c + f64::from(db - size) * s
                };
                let (_, keep) = result.split_by_plane(normal, offset);
                result = keep;
            }
        }
    }
    result.status()?;
    Ok((mesh(&result)?, marks))
}

pub fn cut_range(input: &Mesh, point: V3, axis: V3, depth: Option<f32>) -> Result<(f32, f32)> {
    ensure!(
        point.into_iter().all(f32::is_finite),
        "Некорректный центр выреза"
    );
    let [lo, hi] = [input.bounds().0, input.bounds().1];
    let (mut start, mut end) = (0_f32, 0_f32);
    for corner in 0..8 {
        let vertex = std::array::from_fn(|i| if corner & (1 << i) == 0 { lo[i] } else { hi[i] });
        let projection = dot(crate::scene::sub(vertex, point), axis);
        start = start.min(projection);
        end = end.max(projection);
    }
    if let Some(depth) = depth {
        ensure!(
            depth.is_finite() && depth > 0.,
            "Глубина должна быть положительной"
        );
        return Ok((-0.05, depth));
    }
    Ok((start - 0.05, end + 0.05))
}

fn entry_slopes([u, v, axis]: [V3; 3], surface: V3) -> Option<[f64; 2]> {
    let alignment = dot(axis, surface);
    (alignment > 0.1).then(|| [u, v].map(|tangent| f64::from(-dot(tangent, surface) / alignment)))
}

fn entry_offset([x, y]: [f64; 2], [sx, sy]: [f64; 2]) -> f32 {
    (x * sx + y * sy) as f32
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum CutLimit {
    RemainingMm(f32),
    RemainingPercent(f32),
    ToOpposite,
}

impl CutLimit {
    pub fn resolve(
        self,
        input: std::sync::Arc<Mesh>,
        point: V3,
        inward: V3,
        surface_inward: Option<V3>,
        cut: &ProfileCut,
    ) -> Result<f32> {
        use crate::scene::{add, scale};
        ensure!(
            cut.pull.is_none(),
            "Ограничение глубины применяется только к вырезу"
        );
        let reserve = match self {
            Self::RemainingMm(mm) => {
                ensure!(
                    mm.is_finite() && mm > 0.,
                    "Остаток в мм должен быть положительным"
                );
                mm
            }
            Self::RemainingPercent(percent) => {
                ensure!(
                    percent > 0. && percent < 100.,
                    "Остаток должен быть между 0 и 100%"
                );
                percent
            }
            Self::ToOpposite => 0.,
        };
        let [u, v, axis] = cut_axes(inward, cut.angle)?;
        let slopes = match surface_inward {
            Some(surface) => entry_slopes([u, v, axis], unit(surface)?)
                .ok_or(MissedCut("Вырез направлен вдоль поверхности или наружу"))?,
            None => [0.; 2],
        };
        let contour = cut.profile.contour()?;
        let index = crate::intersection::RayIndex::new(input.clone());
        let mut minimum = f32::INFINITY;
        let mut maximum = 0_f32;
        const BIAS: f32 = 0.0001;
        // Validate entry across the footprint before using any measured exit.
        let interior = std::iter::once([0., 0.]).filter(|&point| inside_profile(point, &contour));
        for [x, y] in interior.chain(contour.iter().enumerate().flat_map(|(i, &[x, y])| {
            let [nx, ny] = contour[(i + 1) % contour.len()];
            [[x, y], [(x + nx) * 0.5, (y + ny) * 0.5]]
        })) {
            let sample = add(point, add(scale(u, x as f32), scale(v, y as f32)));
            let surface = entry_offset([x, y], slopes);
            let origin = add(sample, scale(axis, surface + BIAS));
            let mut entry = f32::INFINITY;
            index.hit_after(origin, scale(axis, -1.), 0., &mut entry);
            if (entry - BIAS).abs() > BIAS {
                return Err(MissedCut("Профиль выходит за пределы начальной поверхности").into());
            }
            let mut exit = f32::INFINITY;
            index.hit_after(origin, axis, 0., &mut exit);
            if !exit.is_finite() {
                return Err(
                    MissedCut("Под профилем не найдена противоположная поверхность").into(),
                );
            }
            let exit = surface + exit + BIAS;
            minimum = minimum.min(self.end_at(surface, exit, reserve));
            maximum = maximum.max(exit);
        }
        if !matches!(self, Self::ToOpposite) {
            // On each exit triangle, axial distance is affine in the plane of
            // the profile. The closest point is at a clipped triangle vertex.
            minimum = minimum.min(closest_exit(
                &input,
                point,
                [u, v, axis],
                &contour,
                |p, exit| {
                    let entry = entry_offset(p, slopes);
                    (exit > entry).then(|| self.end_at(entry, exit, reserve))
                },
            ));
        }
        let depth = match self {
            Self::RemainingMm(_) | Self::RemainingPercent(_) => minimum,
            Self::ToOpposite => maximum + BIAS,
        };
        ensure!(
            depth > BIAS,
            "Заданный остаток превышает доступную толщину материала"
        );
        Ok(depth)
    }

    fn end_at(self, entry: f32, exit: f32, reserve: f32) -> f32 {
        match self {
            Self::RemainingMm(_) => exit - reserve,
            Self::RemainingPercent(_) => entry + (exit - entry) * (1. - reserve / 100.),
            Self::ToOpposite => exit,
        }
    }
}

fn inside_profile([x, y]: [f64; 2], contour: &[[f64; 2]]) -> bool {
    contour.iter().zip(contour.iter().cycle().skip(1)).fold(
        false,
        |inside, (&[ax, ay], &[bx, by])| {
            inside ^ ((ay > y) != (by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax)
        },
    )
}

fn closest_exit(
    input: &Mesh,
    point: V3,
    basis: [V3; 3],
    contour: &[[f64; 2]],
    constraint: impl Fn([f64; 2], f32) -> Option<f32>,
) -> f32 {
    let [u, v, axis] = basis;
    let project = |vertex| {
        let local = crate::scene::sub(vertex, point);
        [u, v, axis].map(|direction| f64::from(dot(local, direction)))
    };
    let cross2 = |[ax, ay]: [f64; 2], [bx, by]: [f64; 2]| ax * by - ay * bx;
    let bounds = [0, 1].map(|axis| {
        contour
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), point| {
                (lo.min(point[axis]), hi.max(point[axis]))
            })
    });
    let mut nearest = f32::INFINITY;
    for tri in &input.tris {
        if dot(crate::model::normal(tri), axis) <= 1e-6 {
            continue;
        }
        let projected = tri.map(project);
        if bounds.iter().enumerate().any(|(axis, &(lo, hi))| {
            projected.iter().all(|p| p[axis] < lo) || projected.iter().all(|p| p[axis] > hi)
        }) {
            continue;
        }
        for (i, &[x, y, z]) in projected.iter().enumerate() {
            if inside_profile([x, y], contour) {
                if let Some(end) = constraint([x, y], z as f32) {
                    nearest = nearest.min(end);
                }
            }
            let [tx, ty, tz] = projected[(i + 1) % 3];
            let direction = [tx - x, ty - y];
            for (&[ax, ay], &[bx, by]) in contour.iter().zip(contour.iter().cycle().skip(1)) {
                let edge = [bx - ax, by - ay];
                let det = cross2(direction, edge);
                if det.abs() < 1e-10 {
                    continue;
                }
                let delta = [ax - x, ay - y];
                let p = cross2(delta, edge) / det;
                let q = cross2(delta, direction) / det;
                if (0. ..=1.).contains(&p) && (0. ..=1.).contains(&q) {
                    let depth = (z + p * (tz - z)) as f32;
                    if let Some(end) =
                        constraint([x + p * direction[0], y + p * direction[1]], depth)
                    {
                        nearest = nearest.min(end);
                    }
                }
            }
        }
    }
    nearest
}

pub fn cut_profile(
    input: &Mesh,
    point: V3,
    inward: V3,
    depth: Option<f32>,
    surface_inward: Option<V3>,
    cut: &ProfileCut,
) -> Result<Mesh> {
    if let Some(pull) = &cut.pull {
        return pull_profile(input, point, inward, cut, pull);
    }
    let [u, v, axis] = cut_axes(inward, cut.angle)?;
    let (mut start, end) = cut_range(input, point, axis, depth)?;
    let contour = cut.profile.contour()?;
    if depth.is_some() {
        if let Some(surface) = surface_inward {
            if let Some(slopes) = entry_slopes([u, v, axis], unit(surface)?) {
                start = contour
                    .iter()
                    .map(|&p| entry_offset(p, slopes))
                    .fold(0., f32::min)
                    + start;
            }
        }
    }
    let origin: V3 = std::array::from_fn(|i| point[i] + axis[i] * start);
    let tool = CrossSection::from_polygons(&[contour])
        .extrude(f64::from(end - start))
        .transform(&std::array::from_fn(|i| {
            f64::from([u, v, axis, origin][i / 3][i % 3])
        }));
    tool.status()?;
    let base = solid(input)?;
    let result = base.difference(&tool);
    result.status()?;
    if result.volume() >= base.volume() - 1e-5 {
        return Err(MissedCut("Вырез не пересекает выбранную деталь").into());
    }
    mesh(&result)
}

fn pull_profile(
    input: &Mesh,
    point: V3,
    inward: V3,
    cut: &ProfileCut,
    pull: &Pull,
) -> Result<Mesh> {
    let distance = pull.distance.abs();
    ensure!(
        (0.0001..=1e6).contains(&distance),
        "Задайте ненулевую высоту профиля"
    );
    ensure!(
        (-45. ..=45.).contains(&pull.taper),
        "Допустимый уклон от −45° до 45°"
    );
    ensure!(
        point.iter().all(|x| x.is_finite()),
        "Некорректное положение профиля"
    );
    let [u, v, inward] = cut_axes(inward, cut.angle)?;
    let contour = cut.profile.contour()?;
    let profile = CrossSection::from_polygons(&[contour.clone()]);
    let base = solid(input)?;
    let additive = pull.distance > 0.;
    let direction = if additive { -1. } else { 1. };
    let extent = if pull.symmetric {
        distance * 0.5
    } else {
        distance
    };
    let taper = f64::from(extent) * f64::from(pull.taper).to_radians().tan();
    let mut end_scale = [1.; 2];
    for i in 0..2 {
        let radius = contour.iter().map(|p| p[i].abs()).fold(0., f64::max);
        end_scale[i] = 1. - taper / radius;
    }
    ensure!(
        end_scale.iter().all(|&s| s.is_finite() && s > 0.001),
        "Уклон схлопывает профиль"
    );
    let overlap = (extent * 0.01).clamp(0.00001, 0.02);
    let build = |sign: f32| {
        let axis = inward.map(|x| x * sign);
        let origin = std::array::from_fn(|i| point[i] - axis[i] * overlap);
        let transform = [u, v, axis, origin];
        Manifold::extrude_with_options(
            &profile,
            f64::from(extent + overlap),
            0,
            0.,
            end_scale[0],
            end_scale[1],
        )
        .transform(&std::array::from_fn(|i| f64::from(transform[i / 3][i % 3])))
    };
    let tool = build(direction);
    let tool = if pull.symmetric {
        tool.union(&build(-direction))
    } else {
        tool
    };
    tool.status()?;
    let result = if additive {
        if base.intersection(&tool).volume() <= 0. {
            return Err(MissedCut("Профиль не примыкает к материалу").into());
        }
        base.union(&tool)
    } else {
        base.difference(&tool)
    };
    result.status()?;
    if (result.volume() - base.volume()).abs() <= 1e-8 {
        return Err(MissedCut("Профиль не меняет объём детали").into());
    }
    mesh(&result)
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

pub fn split_surface(input: &Mesh, normal: V3, offset: f32) -> Result<(Mesh, Mesh)> {
    input.ensure_finite()?;
    let mut positive = Mesh::default();
    let mut negative = Mesh::default();
    let mut both_sides = [false; 2];
    for &triangle in &input.tris {
        let distances = triangle.map(|point| dot(normal, point) - offset);
        let above = distances.iter().any(|&distance| distance > 0.);
        let below = distances.iter().any(|&distance| distance < 0.);
        both_sides[0] |= above;
        both_sides[1] |= below;
        if !(above && below) {
            if above || (!below && dot(normal, crate::model::normal(&triangle)) >= 0.) {
                positive.tris.push(triangle);
            } else {
                negative.tris.push(triangle);
            }
            continue;
        }
        for (keep, output) in [(true, &mut positive), (false, &mut negative)] {
            let mut polygon = Vec::with_capacity(4);
            for i in 0..3 {
                let j = (i + 1) % 3;
                if distances[i] == 0. || (distances[i] > 0.) == keep {
                    polygon.push(triangle[i]);
                }
                if (distances[i] > 0. && distances[j] < 0.) || (distances[i] < 0. && distances[j] > 0.) {
                    let (a, b) = if distances[i] > 0. { (i, j) } else { (j, i) };
                    let fraction = f64::from(distances[a]) / (f64::from(distances[a]) - f64::from(distances[b]));
                    polygon.push(std::array::from_fn(|k| {
                        let start = f64::from(triangle[a][k]);
                        (f64::from(triangle[b][k]) - start).mul_add(fraction, start) as f32
                    }));
                }
            }
            for edge in polygon[1..].windows(2) {
                let face = [polygon[0], edge[0], edge[1]];
                if crate::model::normal(&face) != [0.; 3] {
                    output.tris.push(face);
                }
            }
        }
    }
    ensure!(both_sides == [true; 2] && !positive.tris.is_empty() && !negative.tris.is_empty(),
        "Плоскость должна проходить сквозь деталь");
    positive.ensure_finite()?;
    negative.ensure_finite()?;
    Ok((positive, negative))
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
    if let Some(profile) = &hole.profile {
        return cut_profile(
            input,
            hole.point,
            hole.inward,
            hole.depth,
            hole.surface_inward,
            profile,
        );
    }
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

pub(crate) fn shell_roots(mesh: &Mesh) -> Vec<usize> {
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
    (0..mesh.tris.len()).map(|index| root(&mut parents, index)).collect()
}

pub fn shells(mesh: &Mesh) -> Vec<Mesh> {
    let mut groups = std::collections::BTreeMap::<_, Mesh>::new();
    for (root, &tri) in shell_roots(mesh).into_iter().zip(&mesh.tris) {
        groups
            .entry(root)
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
