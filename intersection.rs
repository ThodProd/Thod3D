use crate::{
    geometry::{cross, dot, vertex_key},
    model::{Mesh, Tri, V3},
    scene::sub,
};

#[derive(Clone, Copy)]
struct Bounds {
    lo: V3,
    hi: V3,
}

impl Bounds {
    fn empty() -> Self {
        Self {
            lo: [f32::INFINITY; 3],
            hi: [f32::NEG_INFINITY; 3],
        }
    }
    fn extend(&mut self, p: V3) {
        for (i, x) in p.into_iter().enumerate() {
            self.lo[i] = self.lo[i].min(x);
            self.hi[i] = self.hi[i].max(x);
        }
    }
    fn overlaps(self, b: Self) -> bool {
        (0..3).all(|i| self.lo[i] <= b.hi[i] && self.hi[i] >= b.lo[i])
    }
}
struct Node {
    bounds: Bounds,
    range: std::ops::Range<usize>,
    children: Option<Box<[Node; 2]>>,
}
fn build(triangles: &[Bounds], ids: &mut [usize], offset: usize) -> Node {
    let mut bounds = Bounds::empty();
    for &i in ids.iter() {
        bounds.extend(triangles[i].lo);
        bounds.extend(triangles[i].hi);
    }
    let len = ids.len();
    let children = (len > 12).then(|| {
        let axis = (0..3)
            .max_by(|&a, &b| {
                (bounds.hi[a] - bounds.lo[a]).total_cmp(&(bounds.hi[b] - bounds.lo[b]))
            })
            .unwrap();
        let middle = len / 2;
        ids.select_nth_unstable_by(middle, |&a, &b| {
            (triangles[a].lo[axis] + triangles[a].hi[axis])
                .total_cmp(&(triangles[b].lo[axis] + triangles[b].hi[axis]))
        });
        let (left, right) = ids.split_at_mut(middle);
        Box::new([
            build(triangles, left, offset),
            build(triangles, right, offset + middle),
        ])
    });
    Node {
        bounds,
        range: offset..offset + len,
        children,
    }
}

pub struct RayIndex {
    pub mesh: std::sync::Arc<Mesh>,
    root: Node,
    ids: Vec<usize>,
}

impl RayIndex {
    pub fn new(mesh: std::sync::Arc<Mesh>) -> Self {
        let bounds: Vec<_> = mesh
            .tris
            .iter()
            .map(|tri| {
                let mut bounds = Bounds::empty();
                for &p in tri {
                    bounds.extend(p);
                }
                bounds
            })
            .collect();
        let mut ids: Vec<_> = (0..bounds.len()).collect();
        let root = build(&bounds, &mut ids, 0);
        Self { mesh, root, ids }
    }

    pub fn hit(&self, origin: V3, ray: V3, nearest: &mut f32) {
        self.hit_after(origin, ray, 0.01, nearest);
    }

    pub fn hit_after(&self, origin: V3, ray: V3, minimum: f32, nearest: &mut f32) {
        self.hit_triangle(origin, ray, minimum, nearest);
    }

    pub fn hit_triangle(
        &self,
        origin: V3,
        ray: V3,
        minimum: f32,
        nearest: &mut f32,
    ) -> Option<usize> {
        self.search(&self.root, origin, ray, minimum, nearest)
    }

    fn search(
        &self,
        node: &Node,
        origin: V3,
        ray: V3,
        minimum: f32,
        nearest: &mut f32,
    ) -> Option<usize> {
        let (mut start, mut end) = (minimum, *nearest);
        for i in 0..3 {
            if ray[i].abs() < 1e-9 {
                if origin[i] < node.bounds.lo[i] || origin[i] > node.bounds.hi[i] {
                    return None;
                }
            } else {
                let a = (node.bounds.lo[i] - origin[i]) / ray[i];
                let b = (node.bounds.hi[i] - origin[i]) / ray[i];
                start = start.max(a.min(b));
                end = end.min(a.max(b));
                if start > end {
                    return None;
                }
            }
        }
        let mut hit = None;
        if let Some(children) = &node.children {
            for child in children.iter() {
                hit = self.search(child, origin, ray, minimum, nearest).or(hit);
            }
        } else {
            for &i in &self.ids[node.range.clone()] {
                if let Some(depth) =
                    crate::scene::triangle_depth_after(origin, ray, self.mesh.tris[i], minimum)
                {
                    if depth < *nearest
                        || (depth == *nearest && hit.is_some_and(|previous| i < previous))
                    {
                        *nearest = depth;
                        hit = Some(i);
                    }
                }
            }
        }
        hit
    }
}

fn meets(a: &Tri, b: &Tri) -> bool {
    let ea = [sub(a[1], a[0]), sub(a[2], a[1]), sub(a[0], a[2])];
    let eb = [sub(b[1], b[0]), sub(b[2], b[1]), sub(b[0], b[2])];
    let na = cross(ea[0], ea[1]);
    let nb = cross(eb[0], eb[1]);
    let separates = |axis: V3| {
        let length = dot(axis, axis).sqrt();
        if length <= 1e-9 {
            return false;
        }
        let axis = axis.map(|v| v / length);
        let interval = |t: &Tri| {
            let v = t.map(|p| dot(sub(p, a[0]), axis));
            (v[0].min(v[1]).min(v[2]), v[0].max(v[1]).max(v[2]))
        };
        let (al, ah) = interval(a);
        let (bl, bh) = interval(b);
        ah < bl - 0.00001 || bh < al - 0.00001
    };
    if separates(na) || separates(nb) {
        return false;
    }
    for x in ea {
        if separates(cross(na, x)) {
            return false;
        }
        for y in eb {
            if separates(cross(x, y)) {
                return false;
            }
        }
    }
    !eb.into_iter().any(|y| separates(cross(nb, y)))
}
#[derive(PartialEq, Eq, Debug)]
pub enum Diagnostic {
    Found,
    Clear,
    Limit,
}

struct Scan<'a> {
    tris: &'a [Tri],
    bounds: Vec<Bounds>,
    ids: Vec<usize>,
    budget: usize,
}
impl Scan<'_> {
    fn query(&mut self, node: &Node, i: usize) -> Diagnostic {
        if !self.bounds[i].overlaps(node.bounds) {
            return Diagnostic::Clear;
        }
        if let Some(children) = &node.children {
            for child in children.iter() {
                let result = self.query(child, i);
                if result != Diagnostic::Clear {
                    return result;
                }
            }
        } else {
            for idx in node.range.clone() {
                let j = self.ids[idx];
                if j <= i || !self.bounds[i].overlaps(self.bounds[j]) {
                    continue;
                }
                if self.budget == 0 {
                    return Diagnostic::Limit;
                }
                self.budget -= 1;
                let a = &self.tris[i];
                let b = &self.tris[j];
                let key = a.map(vertex_key);
                if b.iter().any(|&v| key.contains(&vertex_key(v))) {
                    continue;
                }
                if meets(a, b) {
                    return Diagnostic::Found;
                }
            }
        }
        Diagnostic::Clear
    }
}

pub fn check(mesh: &Mesh) -> Diagnostic {
    if mesh.tris.len() > 1_000_000 {
        return Diagnostic::Limit;
    }
    let bounds: Vec<_> = mesh
        .tris
        .iter()
        .map(|tri| {
            let mut bound = Bounds::empty();
            for &v in tri {
                bound.extend(v);
            }
            bound
        })
        .collect();
    let mut ids: Vec<_> = (0..mesh.tris.len()).collect();
    let root = build(&bounds, &mut ids, 0);
    let mut scan = Scan {
        tris: &mesh.tris,
        bounds,
        ids,
        budget: 500_000,
    };
    for i in 0..mesh.tris.len() {
        let result = scan.query(&root, i);
        if result != Diagnostic::Clear {
            return result;
        }
    }
    Diagnostic::Clear
}
