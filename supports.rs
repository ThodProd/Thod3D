use anyhow::{ensure, Result};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    commands::Project,
    intersection::RayIndex,
    model::{normal, Mesh, V3},
    scene,
};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Options {
    pub ids: Vec<u32>,
    pub overhang: f32,
    pub spacing: f32,
    pub radius: f32,
    pub gap: f32,
    pub from_model: bool,
}

struct Target {
    p: V3,
    index: RayIndex,
    selected: bool,
}

const EPSILON: f32 = 0.001;
const Z: V3 = [0., 0., 1.];

fn next_hit(targets: &[Target], x: f32, y: f32, z: f32) -> Option<(f32, bool, f32)> {
    let mut distance = f32::INFINITY;
    let mut hit = None;
    for target in targets {
        let start = scene::sub([x, y, z], target.p);
        if let Some(tri) = target
            .index
            .hit_triangle(start, Z, EPSILON * 0.25, &mut distance)
        {
            let face = normal(&target.index.mesh.tris[tri]);
            hit = Some((z + distance, target.selected, face[2]));
        }
    }
    hit
}

pub fn build(project: &Project, options: &Options) -> Result<(Mesh, usize)> {
    ensure!(
        !options.ids.is_empty(),
        "Выберите детали, для которых нужны опоры."
    );
    ensure!(
        (1. ..=89.).contains(&options.overhang),
        "Угол свеса должен быть от 1° до 89°."
    );
    ensure!(
        (0.2..=25.).contains(&options.radius)
            && (0.5..=100.).contains(&options.spacing)
            && options.spacing >= 2.5 * options.radius,
        "Шаг опор должен быть не менее 2,5 радиусов."
    );
    ensure!(
        (0. ..=5.).contains(&options.gap),
        "Зазор должен быть от 0 до 5 мм."
    );
    let mut lower = [f32::INFINITY; 2];
    let mut upper = [f32::NEG_INFINITY; 2];
    for &id in &options.ids {
        let part = project.part(id)?;
        ensure!(
            project.is_visible(part) && part.support_for.is_empty(),
            "Выберите видимую модель для печати."
        );
        let (lo, hi) = part.mesh.bounds();
        for axis in 0..2 {
            lower[axis] = lower[axis].min(lo[axis] + part.pos[axis]);
            upper[axis] = upper[axis].max(hi[axis] + part.pos[axis]);
        }
    }
    let counts =
        [0, 1].map(|axis| (((upper[axis] - lower[axis]) / options.spacing).ceil() as usize).max(1));
    ensure!(
        counts[0].saturating_mul(counts[1]) <= 20_000,
        "Слишком много точек опор. Увеличьте шаг или выберите меньше деталей."
    );
    let targets: Vec<_> = project
        .parts
        .iter()
        .filter(|part| {
            project.is_visible(part)
                && (part.support_for.is_empty() || part.support_for != options.ids)
        })
        .map(|part| Target {
            p: part.pos,
            index: RayIndex::new(part.mesh.clone()),
            selected: options.ids.contains(&part.id),
        })
        .collect();
    let threshold = options.overhang.to_radians().sin();
    let mut mesh = Mesh::default();
    let mut columns = 0;
    let bucket = |x: f32, y: f32| {
        (
            (x / options.spacing).floor() as i32,
            (y / options.spacing).floor() as i32,
        )
    };
    let mut covered = std::collections::HashMap::<(i32, i32), Vec<[f32; 2]>>::new();
    let distance = (options.spacing * 0.75).max(options.radius * 2.1);
    let mut add_at = |x, y| {
        let before = columns;
        let mut start = -EPSILON;
        let mut base = 0.;
        let mut solids = 0_u32;
        for _ in 0..128 {
            let Some((height, selected, nz)) = next_hit(&targets, x, y, start) else {
                break;
            };
            if solids == 0 && nz < -threshold && selected && base < height - options.gap - 0.4 {
                if columns == 40_000 {
                    return None;
                }
                let top = height - options.gap;
                // A tapered tip contacts the underside. The wider shaft is
                // checked separately so it won't run through nearby geometry.
                let clear = |r, end| {
                    (0..8).all(|i| {
                        let (s, c) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                        next_hit(&targets, x + c * r, y + s * r, base + EPSILON)
                            .is_none_or(|(z, _, normal_z)| normal_z <= 0.01 && z + EPSILON >= end)
                    })
                };
                let taper = options.radius.min((top - base) * 0.4);
                if clear(options.radius, top - taper) && clear(options.radius * 0.55, top) {
                    post(&mut mesh, [x, y], [base, top - taper, top], options.radius);
                    columns += 1;
                }
            }
            if !options.from_model {
                break;
            }
            if nz < -0.01 {
                solids += 1;
            } else if nz > 0.01 {
                solids = solids.saturating_sub(1);
                if solids == 0 {
                    base = height + options.gap;
                }
            }
            start = height + EPSILON;
        }
        Some(columns > before)
    };
    for ix in 0..counts[0] {
        for iy in 0..counts[1] {
            let [x, y] = [ix, iy].map(|i| i as f32);
            let at = |axis, step| {
                (lower[axis] + upper[axis]) * 0.5
                    + (step - (counts[axis] - 1) as f32 * 0.5) * options.spacing
            };
            let x = at(0, x);
            let y = at(1, y);
            if add_at(x, y).ok_or_else(|| anyhow::anyhow!("Получилось слишком много опор"))?
            {
                covered.entry(bucket(x, y)).or_default().push([x, y]);
            }
        }
    }
    // Small disconnected overhangs can fit entirely between grid samples.
    let mut extra_samples = 0;
    'targets: for target in targets.iter().filter(|target| target.selected) {
        for tri in target.index.mesh.tris.iter() {
            if normal(tri)[2] >= -threshold {
                continue;
            }
            let mid = scene::add(
                target.p,
                scene::scale(scene::add(scene::add(tri[0], tri[1]), tri[2]), 1. / 3.),
            );
            let [x, y, z] = mid;
            if z <= options.gap + 0.4 {
                continue;
            }
            let (bx, by) = bucket(x, y);
            if (-1..=1).any(|dx| {
                (-1..=1).any(|dy| {
                    covered.get(&(bx + dx, by + dy)).is_some_and(|points| {
                        points
                            .iter()
                            .any(|&[sx, sy]| (sx - x).hypot(sy - y) < distance)
                    })
                })
            }) {
                continue;
            }
            if extra_samples >= 2048 {
                break 'targets;
            }
            extra_samples += 1;
            if add_at(x, y).ok_or_else(|| anyhow::anyhow!("Получилось слишком много опор"))?
            {
                covered.entry((bx, by)).or_default().push([x, y]);
            }
        }
    }
    Ok((mesh, columns))
}

fn post(mesh: &mut Mesh, [x, y]: [f32; 2], heights: [f32; 3], radius: f32) {
    const SIDES: usize = 12;
    let rings = heights.map(|z| -> [V3; SIDES] {
        let r = if z == heights[2] {
            radius * 0.55
        } else {
            radius
        };
        std::array::from_fn(|i| {
            let (s, c) = (std::f32::consts::TAU * i as f32 / SIDES as f32).sin_cos();
            [x + c * r, y + s * r, z]
        })
    });
    for i in 0..SIDES {
        let j = (i + 1) % SIDES;
        for pair in rings.windows(2) {
            mesh.tris.push([pair[0][i], pair[0][j], pair[1][j]]);
            mesh.tris.push([pair[0][i], pair[1][j], pair[1][i]]);
        }
        mesh.tris
            .push([[x, y, heights[0]], rings[0][j], rings[0][i]]);
        mesh.tris
            .push([[x, y, heights[2]], rings[2][i], rings[2][j]]);
    }
}
