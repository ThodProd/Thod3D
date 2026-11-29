use super::{
    mesh::{self, Chunk, ChunkId, NEUTRAL},
    protocol::{Depth, Pose},
};
use glam::{IVec3, Vec3};
use image::RgbImage;
use marching_cubes::tables::TRI_TABLE;
use std::collections::{HashMap, HashSet};

const SIDE: i32 = 8;
const BLOCK_VOXELS: usize = 512;
const BLOCK_COST: usize = size_of::<Block>() + 192;
const DIRECTIONS: usize = 26;
const CORNERS: [IVec3; 8] = [
    IVec3::ZERO,
    IVec3::X,
    IVec3::new(1, 1, 0),
    IVec3::Y,
    IVec3::Z,
    IVec3::new(1, 0, 1),
    IVec3::ONE,
    IVec3::new(0, 1, 1),
];
const EDGES: [(usize, usize); 12] = [
    (0, 1),
    (1, 2),
    (2, 3),
    (3, 0),
    (4, 5),
    (5, 6),
    (6, 7),
    (7, 4),
    (0, 4),
    (1, 5),
    (2, 6),
    (3, 7),
];

#[derive(Clone, Copy, Default)]
struct Voxel {
    distance: f32,
    weight: u16,
    observations: u8,
    rgb: [u8; 3],
    color_weight: u8,
}

type Block = [Voxel; BLOCK_VOXELS];

#[derive(Clone, Copy, serde::Serialize)]
pub struct Coverage {
    pub observed: usize,
    pub seen_twice: usize,
    pub sectors: [bool; DIRECTIONS],
    pub hint: &'static str,
}

pub struct Fusion {
    blocks: HashMap<IVec3, Box<Block>>,
    dirty: HashSet<IVec3>,
    center: Option<Vec3>,
    half_extent: f32,
    voxel_m: f32,
    block_limit: usize,
    memory_limited: bool,
    sectors: [bool; DIRECTIONS],
    observed: usize,
    seen_twice: usize,
}

impl Fusion {
    pub fn new(roi_mm: f32, bytes: usize) -> Self {
        let voxel_mm = if roi_mm <= 450. {
            (roi_mm / 110.).clamp(2., 4.)
        } else {
            (roi_mm / 110.).clamp(5., 10.)
        };
        Self {
            blocks: HashMap::new(),
            dirty: HashSet::new(),
            center: None,
            half_extent: roi_mm * 0.0005,
            voxel_m: voxel_mm * 0.001,
            block_limit: bytes / BLOCK_COST,
            memory_limited: false,
            sectors: [false; DIRECTIONS],
            observed: 0,
            seen_twice: 0,
        }
    }

    pub fn voxel_mm(&self) -> f32 {
        self.voxel_m * 1000.
    }

    pub fn center(&self) -> Option<Vec3> {
        self.center
    }

    pub fn memory_limited(&self) -> bool {
        self.memory_limited
    }

    pub fn coverage(&self) -> Coverage {
        let hint = match self.sectors.iter().filter(|&&seen| seen).count() {
            0 => "Наведите камеру на объект",
            DIRECTIONS => "Обойдите участки с редкими измерениями",
            _ if !self.sectors[25] => "Снимите объект выше",
            _ if !self.sectors[0] => "Снимите объект ниже",
            _ => "Обойдите объект с другой стороны",
        };
        Coverage {
            observed: self.observed,
            seen_twice: self.seen_twice,
            sectors: self.sectors,
            hint,
        }
    }

    pub fn observe(&mut self, pose: Pose, depth: &Depth, rgb: Option<&RgbImage>) -> usize {
        let width = depth.width;
        let height = depth.height;
        let origin = pose.origin();
        let eligible = |index: usize| {
            let metres = depth.metres[index];
            ((0.04..=8.).contains(&metres)
                && depth.confidence.as_ref().is_none_or(|c| c[index] > 0))
            .then_some(metres)
        };
        let stride = ((width * height) as f32 / 24_000.).sqrt().ceil().max(1.) as usize;
        if self.center.is_none() {
            let mut front = Vec::new();
            let radius_x = (width / 8).max(1);
            let radius_y = (height / 8).max(1);
            for y in height.saturating_sub(2 * radius_y) / 2..(height / 2 + radius_y).min(height) {
                for x in width.saturating_sub(2 * radius_x) / 2..(width / 2 + radius_x).min(width) {
                    if let Some(metres) = eligible(y * width + x) {
                        front.push((x, y, metres));
                    }
                }
            }
            let center = if front.is_empty() {
                // The center ray can pass through a hole. Use the centroid of
                // the nearest depth layer in the rest of the frame.
                for y in (0..height).step_by(stride) {
                    for x in (0..width).step_by(stride) {
                        if let Some(metres) = eligible(y * width + x) {
                            front.push((x, y, metres));
                        }
                    }
                }
                if front.is_empty() {
                    return 0;
                }
                let quartile = front.len() / 4;
                let (_, point, _) =
                    front.select_nth_unstable_by(quartile, |a, b| a.2.total_cmp(&b.2));
                let near = point.2;
                let mut sum = Vec3::ZERO;
                let mut count = 0;
                for (x, y, distance) in front {
                    if (distance - near).abs() <= self.half_extent {
                        sum += pose.ray(x, y, width, height) * distance;
                        count += 1;
                    }
                }
                origin + sum / count as f32
            } else {
                let mid = front.len() / 2;
                let (_, median, _) = front.select_nth_unstable_by(mid, |a, b| a.2.total_cmp(&b.2));
                let (x, y, distance) = *median;
                origin + pose.ray(x, y, width, height) * distance
            };
            self.center = Some(center);
        }
        let Some(center) = self.center else {
            return 0;
        };
        let voxel = self.voxel_m;
        let trunc = 4. * voxel;
        let mut touched = HashSet::new();
        let mut valid_rays = 0;
        // All samples in a frame share one observation count per voxel.
        let mut seen = HashSet::new();
        for y in (0..height).step_by(stride) {
            for x in (0..width).step_by(stride) {
                let Some(metres) = eligible(y * width + x) else {
                    continue;
                };
                let ray = pose.ray(x, y, width, height);
                let surface = origin + ray * metres;
                if (surface - center).abs().max_element() > self.half_extent {
                    continue;
                }
                let Some((normal, weight)) =
                    surface_normal(pose, &eligible, x, y, width, height, ray, trunc)
                else {
                    continue;
                };
                valid_rays += 1;
                let color = rgb.map(|image| {
                    let ix = (x * image.width() as usize / width) as u32;
                    let iy = (y * image.height() as usize / height) as u32;
                    image.get_pixel(ix, iy).0
                });
                let step = voxel * 0.7 / ray.abs().max_element();
                let mut distance = (metres - trunc).max(0.);
                while distance <= metres + trunc {
                    let point = origin + ray * distance;
                    distance += step;
                    if (point - center).abs().max_element() > self.half_extent {
                        continue;
                    }
                    let slot = (point / voxel).floor().as_ivec3();
                    let block = slot.div_euclid(IVec3::splat(SIDE));
                    let index = block_index(slot.rem_euclid(IVec3::splat(SIDE)));
                    let sample = center_of(slot, voxel);
                    let sdf = ((sample - surface).dot(normal) / trunc).clamp(-1., 1.);
                    if !seen.insert(slot) {
                        continue;
                    }
                    self.update(
                        block,
                        index,
                        sdf,
                        weight,
                        color.filter(|_| sdf.abs() < 0.45),
                        &mut touched,
                    );
                }
            }
        }
        if valid_rays > 0 {
            self.sectors[sector(origin - center)] = true;
        }
        for changed in touched {
            for z in -1..=1 {
                for y in -1..=1 {
                    for x in -1..=1 {
                        let neighbor = changed + IVec3::new(x, y, z);
                        if self.blocks.contains_key(&neighbor) {
                            self.dirty.insert(neighbor);
                        }
                    }
                }
            }
        }
        valid_rays
    }

    fn update(
        &mut self,
        block: IVec3,
        index: usize,
        sdf: f32,
        sample_weight: u16,
        color: Option<[u8; 3]>,
        touched: &mut HashSet<IVec3>,
    ) {
        if self.blocks.len() >= self.block_limit && !self.blocks.contains_key(&block) {
            self.memory_limited = true;
            return;
        }
        let cells = self
            .blocks
            .entry(block)
            .or_insert_with(|| Box::new([Voxel::default(); BLOCK_VOXELS]));
        let cell = &mut cells[index];
        match cell.observations {
            0 => self.observed += 1,
            1 => self.seen_twice += 1,
            _ => {}
        }
        let weight = f32::from(cell.weight);
        let contribution = f32::from(sample_weight);
        cell.distance = (cell.distance * weight + sdf * contribution) / (weight + contribution);
        cell.weight = (cell.weight + sample_weight).min(1024);
        cell.observations = cell.observations.saturating_add(1);
        if let Some(rgb) = color {
            let weight = u16::from(cell.color_weight);
            cell.rgb = std::array::from_fn(|i| {
                ((u16::from(cell.rgb[i]) * weight + u16::from(rgb[i])) / (weight + 1)) as u8
            });
            cell.color_weight = (cell.color_weight + 1).min(32);
        }
        touched.insert(block);
    }

    pub fn updates(&mut self, limit: usize) -> Vec<(ChunkId, Option<Chunk>)> {
        let keys = self.dirty.iter().take(limit).copied().collect::<Vec<_>>();
        keys.into_iter()
            .map(|block| {
                self.dirty.remove(&block);
                (ChunkId::Block(block.to_array()), self.march(block))
            })
            .collect()
    }

    fn get(&self, world: IVec3) -> Option<Voxel> {
        let key = world.div_euclid(IVec3::splat(SIDE));
        let index = block_index(world.rem_euclid(IVec3::splat(SIDE)));
        self.blocks
            .get(&key)
            .map(|block| block[index])
            .filter(|cell| cell.weight > 0)
    }

    fn gradient(&self, index: IVec3, center: f32) -> Vec3 {
        let difference = |axis| {
            self.get(index + axis).map_or(center, |v| v.distance)
                - self.get(index - axis).map_or(center, |v| v.distance)
        };
        Vec3::new(
            difference(IVec3::X),
            difference(IVec3::Y),
            difference(IVec3::Z),
        )
    }

    fn march(&self, block: IVec3) -> Option<Chunk> {
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        let mut index_by_edge = HashMap::new();
        let base = block * SIDE;
        for z in 0..SIDE {
            for y in 0..SIDE {
                for x in 0..SIDE {
                    let cell = base + IVec3::new(x, y, z);
                    let corners = CORNERS.map(|offset| self.get(cell + offset));
                    if corners.iter().any(Option::is_none) {
                        continue;
                    }
                    let corners = corners.map(Option::unwrap);
                    let mask = corners
                        .iter()
                        .enumerate()
                        .fold(0, |mask, (i, v)| mask | (usize::from(v.distance < 0.) << i));
                    for &edge in TRI_TABLE[mask].iter().take_while(|&&edge| edge >= 0) {
                        let (i, j) = EDGES[edge as usize];
                        let (i, j) = if CORNERS[i].element_sum() < CORNERS[j].element_sum() {
                            (i, j)
                        } else {
                            (j, i)
                        };
                        let a = cell + CORNERS[i];
                        let b = cell + CORNERS[j];
                        let key = (a.min(b), (a - b).abs());
                        let index = index_by_edge.entry(key).or_insert_with(|| {
                            let index = (vertices.len() / mesh::STRIDE) as u32;
                            let d0 = corners[i].distance;
                            let d1 = corners[j].distance;
                            let t = (d0 / (d0 - d1)).clamp(0., 1.);
                            let point =
                                center_of(a, self.voxel_m).lerp(center_of(b, self.voxel_m), t);
                            let normal = self
                                .gradient(a, d0)
                                .lerp(self.gradient(b, d1), t)
                                .normalize_or_zero();
                            let color =
                                match (corners[i].color_weight > 0, corners[j].color_weight > 0) {
                                    (true, true) => std::array::from_fn(|c| {
                                        (f32::from(corners[i].rgb[c]) * (1. - t)
                                            + f32::from(corners[j].rgb[c]) * t)
                                            .round() as u8
                                    }),
                                    (true, false) => corners[i].rgb,
                                    (false, true) => corners[j].rgb,
                                    _ => NEUTRAL,
                                };
                            mesh::vertex(&mut vertices, point, normal, color);
                            index
                        });
                        indices.push(*index);
                    }
                }
            }
        }
        for tri in indices.chunks_exact_mut(3) {
            let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| i as usize * mesh::STRIDE);
            let p = |i| Vec3::from_slice(&vertices[i..]);
            let n = Vec3::from_slice(&vertices[a + 3..])
                + Vec3::from_slice(&vertices[b + 3..])
                + Vec3::from_slice(&vertices[c + 3..]);
            if (p(b) - p(a)).cross(p(c) - p(a)).dot(n) < 0. {
                tri.swap(1, 2);
            }
        }
        Chunk::new(vertices, indices)
    }
}

#[allow(clippy::too_many_arguments)]
fn surface_normal(
    pose: Pose,
    eligible: &impl Fn(usize) -> Option<f32>,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    ray: Vec3,
    trunc: f32,
) -> Option<(Vec3, u16)> {
    if x == 0 || y == 0 || x + 1 >= width || y + 1 >= height {
        return None;
    }
    let point = |u, v| eligible(v * width + u).map(|metres| pose.ray(u, v, width, height) * metres);
    let du = point(x + 1, y)? - point(x - 1, y)?;
    let dv = point(x, y + 1)? - point(x, y - 1)?;
    // Avoid extending planes across silhouettes, depth gaps and grazing views.
    if du.length().max(dv.length()) > trunc * 2. {
        return None;
    }
    let normal = du.cross(dv).normalize_or_zero();
    let angle = normal.dot(ray.normalize_or_zero());
    (angle.abs() > 0.2).then(|| {
        let toward_camera = -angle.signum() * normal;
        let weight = (angle * angle * 16.).ceil() as u16;
        (toward_camera, weight)
    })
}

fn block_index(local: IVec3) -> usize {
    (local.x + SIDE * (local.y + SIDE * local.z)) as usize
}

fn center_of(voxel: IVec3, size: f32) -> Vec3 {
    (voxel.as_vec3() + Vec3::splat(0.5)) * size
}

fn sector(direction: Vec3) -> usize {
    let direction = direction.normalize_or_zero();
    if direction.y < -0.85 {
        return 0;
    }
    if direction.y > 0.85 {
        return 25;
    }
    let longitude = direction
        .z
        .atan2(direction.x)
        .rem_euclid(std::f32::consts::TAU);
    let azimuth = (longitude * (8. / std::f32::consts::TAU)) as usize % 8;
    let latitude = usize::from(direction.y > -0.32) + usize::from(direction.y > 0.32);
    1 + latitude * 8 + azimuth
}
