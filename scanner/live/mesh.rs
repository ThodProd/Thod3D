use glam::Vec3;
use std::{collections::HashMap, sync::Arc};

pub const STRIDE: usize = 11;
pub const NEUTRAL: [u8; 3] = [153, 164, 181];

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub enum ChunkId {
    Block([i32; 3]),
    Anchor([u8; 16]),
}

pub struct Chunk {
    vertices: Arc<[f32]>,
    indices: Arc<[u32]>,
    min: Vec3,
    max: Vec3,
}

impl Chunk {
    pub fn new(vertices: Vec<f32>, indices: Vec<u32>) -> Option<Self> {
        if indices.is_empty() {
            return None;
        }
        let (mut min, mut max) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        for vertex in vertices.chunks_exact(STRIDE) {
            let p = Vec3::from_slice(vertex);
            min = min.min(p);
            max = max.max(p);
        }
        Some(Self {
            vertices: vertices.into(),
            indices: indices.into(),
            min,
            max,
        })
    }

    pub fn buffers(&self) -> (Arc<[f32]>, Arc<[u32]>) {
        (self.vertices.clone(), self.indices.clone())
    }

    fn bytes(&self) -> usize {
        self.vertices.len() * size_of::<f32>() + self.indices.len() * size_of::<u32>()
    }
}

pub fn to_editor([x, y, z]: [f32; 3]) -> [f32; 3] {
    [x * 1000., -z * 1000., y * 1000.]
}

pub fn vertex(out: &mut Vec<f32>, p: Vec3, n: Vec3, color: [u8; 3]) {
    out.extend(to_editor(p.to_array()));
    out.extend([n.x, -n.z, n.y]);
    out.extend([0., 0.]);
    out.extend(color.map(|v| f32::from(v) / 255.));
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct Stats {
    pub vertices: usize,
    pub triangles: usize,
    pub chunks: usize,
    pub size_mm: [f32; 3],
    pub memory_limited: bool,
}

pub struct LiveMesh {
    chunks: HashMap<ChunkId, Chunk>,
    bytes: usize,
    limit: usize,
    memory_limited: bool,
}

impl LiveMesh {
    pub fn new(limit: usize) -> Self {
        Self {
            chunks: HashMap::new(),
            bytes: 0,
            limit,
            memory_limited: false,
        }
    }

    pub fn replace(&mut self, id: ChunkId, chunk: Option<Chunk>) {
        let before = self.chunks.get(&id).map_or(0, Chunk::bytes);
        let after = chunk.as_ref().map_or(0, Chunk::bytes);
        let next = self.bytes - before + after;
        if next > self.limit {
            self.memory_limited = true;
            return;
        }
        self.bytes = next;
        if let Some(chunk) = chunk {
            self.chunks.insert(id, chunk);
        } else {
            self.chunks.remove(&id);
        }
    }

    pub fn view(&self, anchors: bool) -> impl Iterator<Item = &Chunk> {
        self.chunks.iter().filter_map(move |(id, chunk)| {
            (matches!(id, ChunkId::Anchor(_)) == anchors).then_some(chunk)
        })
    }

    pub fn has_anchors(&self) -> bool {
        self.chunks
            .keys()
            .any(|id| matches!(id, ChunkId::Anchor(_)))
    }

    pub fn summary(&self, anchors: bool) -> (Stats, Option<Vec3>) {
        let mut stats = Stats {
            memory_limited: self.memory_limited,
            ..Stats::default()
        };
        let (mut min, mut max) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        for chunk in self.view(anchors) {
            stats.chunks += 1;
            stats.vertices += chunk.vertices.len() / STRIDE;
            stats.triangles += chunk.indices.len() / 3;
            min = min.min(chunk.min);
            max = max.max(chunk.max);
        }
        let center = (stats.chunks > 0).then(|| {
            stats.size_mm = (max - min).to_array();
            (max + min) * 0.5
        });
        (stats, center)
    }
}
