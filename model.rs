//! Геометрия: меши, параметрические детали, STL.
use serde::{Deserialize, Serialize};
use std::{io::Write, path::PathBuf, sync::Arc};

pub type V3 = [f32; 3];
pub type Tri = [V3; 3];

/// Линейное преобразование 3×3 (поворот, отражение, масштаб); применяется к сетке после сборки.
pub type M3 = [[f32; 3]; 3];
pub const IDENTITY: M3 = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
pub fn identity_xf() -> M3 {
    IDENTITY
}
pub fn mat_vec(m: &M3, v: V3) -> V3 {
    std::array::from_fn(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

pub fn axis_rotation(axis: usize, degrees: f32) -> M3 {
    let (i, j) = ((axis + 1) % 3, (axis + 2) % 3);
    let (s, c) = degrees.to_radians().sin_cos();
    let snap = |value: f32| if value.abs() < 1e-6 { 0. } else { value };
    let (s, c) = (snap(s), snap(c));
    let mut rotation = IDENTITY;
    rotation[i][i] = c;
    rotation[i][j] = -s;
    rotation[j][i] = s;
    rotation[j][j] = c;
    rotation
}
pub fn mat_mul(a: &M3, b: &M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}
pub fn mat_det(m: &M3) -> f32 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}
pub fn mat_inverse(m: &M3) -> Option<M3> {
    let det = mat_det(m);
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let c = [
        [
            m[1][1] * m[2][2] - m[1][2] * m[2][1],
            m[1][2] * m[2][0] - m[1][0] * m[2][2],
            m[1][0] * m[2][1] - m[1][1] * m[2][0],
        ],
        [
            m[0][2] * m[2][1] - m[0][1] * m[2][2],
            m[0][0] * m[2][2] - m[0][2] * m[2][0],
            m[0][1] * m[2][0] - m[0][0] * m[2][1],
        ],
        [
            m[0][1] * m[1][2] - m[0][2] * m[1][1],
            m[0][2] * m[1][0] - m[0][0] * m[1][2],
            m[0][0] * m[1][1] - m[0][1] * m[1][0],
        ],
    ];
    Some(std::array::from_fn(|i| {
        std::array::from_fn(|j| c[j][i] / det)
    }))
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Mesh {
    pub tris: Vec<Tri>,
}

impl Mesh {
    pub(crate) fn transform(&mut self, matrix: &M3) {
        if *matrix == IDENTITY {
            return;
        }
        let flip = mat_det(matrix) < 0.;
        for triangle in &mut self.tris {
            for point in triangle.iter_mut() {
                *point = mat_vec(matrix, *point);
            }
            if flip {
                triangle.swap(1, 2);
            }
        }
    }
    pub fn ensure_finite(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.tris.is_empty(), "Сетка пуста");
        anyhow::ensure!(
            self.tris
                .iter()
                .flatten()
                .flatten()
                .all(|x| x.is_finite() && x.abs() <= 1e8),
            "Сетка содержит недопустимые координаты"
        );
        Ok(())
    }

    pub fn topology(&self) -> (usize, usize, usize, usize) {
        use std::collections::HashMap;
        let mut edges = HashMap::<_, (usize, isize)>::new();
        let mut degenerate = 0;
        for tri in &self.tris {
            let key = tri.map(crate::geometry::vertex_key);
            if key[0] == key[1] || key[1] == key[2] || key[0] == key[2] || normal(tri) == [0.; 3] {
                degenerate += 1;
            }
            for i in 0..3 {
                let (a, b) = (key[i], key[(i + 1) % 3]);
                let (pair, sign) = if a < b { ((a, b), 1) } else { ((b, a), -1) };
                let edge = edges.entry(pair).or_default();
                edge.0 += 1;
                edge.1 += sign;
            }
        }
        (
            edges.values().filter(|e| e.0 == 1).count(),
            edges.values().filter(|e| e.0 > 2).count(),
            edges.values().filter(|e| e.0 == 2 && e.1 != 0).count(),
            degenerate,
        )
    }

    pub fn bounds(&self) -> (V3, V3) {
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        for t in &self.tris {
            for p in t {
                for i in 0..3 {
                    lo[i] = lo[i].min(p[i]);
                    hi[i] = hi[i].max(p[i]);
                }
            }
        }
        if self.tris.is_empty() {
            return ([0.0; 3], [0.0; 3]);
        }
        (lo, hi)
    }
    pub fn size(&self) -> V3 {
        let (a, b) = self.bounds();
        [b[0] - a[0], b[1] - a[1], b[2] - a[2]]
    }
    fn quad(&mut self, a: V3, b: V3, c: V3, d: V3, flip: bool) {
        if flip {
            self.tris.push([a, c, b]);
            self.tris.push([a, d, c]);
        } else {
            self.tris.push([a, b, c]);
            self.tris.push([a, c, d]);
        }
    }
    /// Параллелепипед; `skip_top` — без верхней грани, `flip` — нормали внутрь.
    pub fn add_box(&mut self, lo: V3, hi: V3, skip_top: bool, flip: bool) {
        let [x0, y0, z0] = lo;
        let [x1, y1, z1] = hi;
        self.quad([x0, y0, z0], [x0, y1, z0], [x1, y1, z0], [x1, y0, z0], flip);
        if !skip_top {
            self.quad([x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1], flip);
        }
        self.quad([x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1], flip);
        self.quad([x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1], flip);
        self.quad([x1, y1, z0], [x0, y1, z0], [x0, y1, z1], [x1, y1, z1], flip);
        self.quad([x0, y1, z0], [x0, y0, z0], [x0, y0, z1], [x0, y1, z1], flip);
    }
    /// Цилиндр вдоль Z с основанием в начале координат (центр — в (r, r)).
    pub fn add_cylinder(&mut self, r: f32, h: f32, seg: u32) {
        let seg = seg.max(8);
        let p = |i: u32, z: f32| {
            let a = i as f32 / seg as f32 * std::f32::consts::TAU;
            [r + r * a.cos(), r + r * a.sin(), z]
        };
        let (c0, c1) = ([r, r, 0.0], [r, r, h]);
        for i in 0..seg {
            let j = (i + 1) % seg;
            self.tris.push([c0, p(j, 0.0), p(i, 0.0)]);
            self.tris.push([c1, p(i, h), p(j, h)]);
            self.tris.push([p(i, 0.0), p(j, 0.0), p(j, h)]);
            self.tris.push([p(i, 0.0), p(j, h), p(i, h)]);
        }
    }
    pub fn write_stl(&self, name: &str, path: &std::path::Path) -> anyhow::Result<()> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut head = [0u8; 80];
        let n = name.as_bytes();
        head[..n.len().min(80)].copy_from_slice(&n[..n.len().min(80)]);
        f.write_all(&head)?;
        f.write_all(&(self.tris.len() as u32).to_le_bytes())?;
        for t in &self.tris {
            let nrm = normal(t);
            for v in nrm
                .iter()
                .chain(t[0].iter())
                .chain(t[1].iter())
                .chain(t[2].iter())
            {
                f.write_all(&v.to_le_bytes())?;
            }
            f.write_all(&[0, 0])?;
        }
        Ok(())
    }
    fn read_ascii_stl(s: &str) -> anyhow::Result<Mesh> {
        let vs: Vec<V3> = s
            .lines()
            .filter_map(|l| {
                let l = l.trim();
                let r = l.strip_prefix("vertex")?;
                let c: Vec<f32> = r
                    .split_whitespace()
                    .filter_map(|x| x.parse().ok())
                    .collect();
                (c.len() == 3).then(|| [c[0], c[1], c[2]])
            })
            .collect();
        anyhow::ensure!(
            !vs.is_empty() && vs.len() % 3 == 0,
            "не удалось разобрать STL"
        );
        Ok(Mesh {
            tris: vs.chunks(3).map(|c| [c[0], c[1], c[2]]).collect(),
        })
    }
    pub fn scale(&mut self, f: V3) {
        for t in &mut self.tris {
            for v in t.iter_mut() {
                for k in 0..3 {
                    v[k] *= f[k];
                }
            }
        }
    }
    pub fn read_stl(path: &std::path::Path) -> anyhow::Result<Mesh> {
        let d = std::fs::read(path)?;
        if d.len() < 84 {
            return Self::read_ascii_stl(&String::from_utf8_lossy(&d));
        }
        let n = u32::from_le_bytes(d[80..84].try_into()?) as usize;
        if d.len() != 84 + n * 50 {
            return Self::read_ascii_stl(&String::from_utf8_lossy(&d));
        }
        let f = |o: usize| f32::from_le_bytes(d[o..o + 4].try_into().unwrap());
        let tris = (0..n)
            .map(|i| {
                let o = 84 + i * 50 + 12;
                let v = |k: usize| [f(o + k * 12), f(o + k * 12 + 4), f(o + k * 12 + 8)];
                [v(0), v(1), v(2)]
            })
            .collect();
        Ok(Mesh { tris })
    }
}

pub fn normal(t: &Tri) -> V3 {
    let u = [t[1][0] - t[0][0], t[1][1] - t[0][1], t[1][2] - t[0][2]];
    let v = [t[2][0] - t[0][0], t[2][1] - t[0][1], t[2][2] - t[0][2]];
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-9);
    [n[0] / l, n[1] / l, n[2] / l]
}

/// Параметры хранятся, чтобы позже менять стенку/размер без потери истории.
#[derive(Clone, Serialize, Deserialize)]
pub enum Kind {
    Box {
        w: f32,
        d: f32,
        h: f32,
    },
    Body {
        w: f32,
        d: f32,
        h: f32,
        wall: f32,
    },
    Lid {
        w: f32,
        d: f32,
        wall: f32,
    },
    Cylinder {
        r: f32,
        h: f32,
        seg: u32,
    },
    Cap {
        w: f32,
        d: f32,
        thickness: f32,
        wall: f32,
        gap: f32,
        lip: f32,
        body: u32,
    },
    Sphere {
        radius: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        segments: Option<u32>,
    },
    Torus {
        major: f32,
        minor: f32,
        segments: u32,
    },
    /// Конус или усечённый конус: r1 — нижний радиус, r2 — верхний.
    Cone {
        r1: f32,
        r2: f32,
        h: f32,
    },
    /// Труба: внешний и внутренний радиус, высота.
    Tube {
        r_out: f32,
        r_in: f32,
        h: f32,
    },
    /// Клин (пандус): прямоугольный треугольник в плоскости XZ, выдавлен по Y.
    Wedge {
        w: f32,
        d: f32,
        h: f32,
    },
    Extrusion {
        points: Vec<[f64; 2]>,
        height: f32,
    },
    Imported,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct TextureImage {
    pub width: u32,
    pub height: u32,
    #[serde(with = "texture_bytes")]
    pub rgba: Vec<u8>,
}

impl TextureImage {
    pub fn read(data: &[u8]) -> anyhow::Result<Self> {
        use image::ImageReader;
        let mut reader = ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(12_000);
        limits.max_image_height = Some(12_000);
        limits.max_alloc = Some(384 * 1024 * 1024);
        reader.limits(limits);
        let image = reader.decode()?;
        let image = if image.width() > 4096 || image.height() > 4096 {
            image.thumbnail(4096, 4096)
        } else {
            image
        }
        .into_rgba8();
        Ok(Self {
            width: image.width(),
            height: image.height(),
            rgba: image.into_raw(),
        })
    }

    pub fn valid(&self) -> bool {
        self.width > 0
            && self.height > 0
            && self.width <= 4096
            && self.height <= 4096
            && (self.width as usize) * (self.height as usize) * 4 == self.rgba.len()
    }
}

mod texture_bytes {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let encoding = String::deserialize(deserializer)?;
        if encoding.len() > 90_000_000 {
            return Err(serde::de::Error::custom("Текстура слишком большая"));
        }
        STANDARD.decode(encoding).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct TextureMap {
    pub image: Arc<TextureImage>,
    pub faces: Vec<[[f32; 2]; 3]>,
}

pub type FaceColors = Vec<[[u8; 3]; 3]>;

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TransformGizmos {
    pub hide_rotation: bool,
    pub hide_arrows: bool,
}

impl TransformGizmos {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Part {
    pub id: u32,
    pub name: String,
    pub kind: Kind,
    pub pos: V3,
    pub visible: bool,
    pub locked: bool,
    #[serde(default, skip_serializing_if = "TransformGizmos::is_default")]
    pub gizmos: TransformGizmos,
    pub mesh: Arc<Mesh>,
    #[serde(default)]
    pub group: Option<u32>,
    #[serde(default)]
    pub color: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<Arc<TextureMap>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face_colors: Option<Arc<FaceColors>>,
    #[serde(default)]
    pub source: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_sources: Option<crate::import::TextureSources>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_animation: Option<bool>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub animation_edits: crate::motion::Edits,
    #[serde(default)]
    pub base: Option<Arc<Mesh>>,
    #[serde(default)]
    pub holes: Vec<crate::geometry::Hole>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edge_finishes: Vec<crate::geometry::EdgeFinish>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub support_for: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit: Option<crate::marketplace::Credit>,
    /// Поворот / отражение / масштаб поверх параметров детали. Параметры и отверстия сохраняются.
    #[serde(default = "identity_xf")]
    pub xf: M3,
}

impl Part {
    pub fn render_texture(&self) -> Option<&Arc<TextureMap>> {
        self.texture.as_ref().filter(|map| {
            map.faces.len() == self.mesh.tris.len() && self.holes.is_empty() && map.image.valid()
        })
    }

    pub fn render_face_colors(&self) -> Option<&Arc<FaceColors>> {
        self.face_colors
            .as_ref()
            .filter(|colors| colors.len() == self.mesh.tris.len() && self.holes.is_empty())
    }

    pub fn rebuild(&mut self) -> anyhow::Result<()> {
        let mut m = Mesh::default();
        match self.kind {
            Kind::Box { w, d, h } => m.add_box([0.0; 3], [w, d, h], false, false),
            Kind::Body { w, d, h, wall: t } => {
                m.add_box([0.0; 3], [w, d, h], true, false);
                m.add_box([t, t, t], [w - t, d - t, h], true, true);
                let (a, b) = ([0.0, 0.0, h], [w, d, h]);
                let (c, e) = ([t, t, h], [w - t, d - t, h]);
                m.quad(
                    [a[0], a[1], h],
                    [b[0], a[1], h],
                    [e[0], c[1], h],
                    [c[0], c[1], h],
                    false,
                );
                m.quad(
                    [b[0], a[1], h],
                    [b[0], b[1], h],
                    [e[0], e[1], h],
                    [e[0], c[1], h],
                    false,
                );
                m.quad(
                    [b[0], b[1], h],
                    [a[0], b[1], h],
                    [c[0], e[1], h],
                    [e[0], e[1], h],
                    false,
                );
                m.quad(
                    [a[0], b[1], h],
                    [a[0], a[1], h],
                    [c[0], c[1], h],
                    [c[0], e[1], h],
                    false,
                );
            }
            Kind::Lid { w, d, wall } => m.add_box([0.0; 3], [w, d, wall], false, false),
            Kind::Cylinder { r, h, seg } => m.add_cylinder(r, h, seg),
            Kind::Cap {
                w,
                d,
                thickness,
                wall,
                gap,
                lip,
                ..
            } => {
                m.add_box([0.; 3], [w, d, thickness], false, false);
                let mut guide = Mesh::default();
                let inset = wall + gap;
                guide.add_box(
                    [inset, inset, thickness],
                    [w - inset, d - inset, thickness + lip],
                    false,
                    false,
                );
                m = crate::geometry::mesh(
                    &crate::geometry::solid(&m)?.union(&crate::geometry::solid(&guide)?),
                )?;
            }
            Kind::Sphere { radius, segments } => {
                m = crate::geometry::mesh(&manifold_csg::Manifold::sphere(
                    f64::from(radius),
                    segments.unwrap_or(48) as i32,
                ))?
            }
            Kind::Torus {
                major,
                minor,
                segments,
            } => {
                let (major, minor) = (f64::from(major), f64::from(minor));
                let profile = manifold_csg::CrossSection::circle(minor, 48).translate(major, 0.);
                let solid = manifold_csg::Manifold::revolve(&profile, segments as i32, 360.);
                let outer = major + minor;
                m = crate::geometry::mesh(&solid.translate(outer, outer, minor))?;
            }
            Kind::Extrusion { ref points, height } => {
                m = crate::geometry::extrusion(points, height)?
            }
            Kind::Cone { r1, r2, h } => {
                let big = f64::from(r1.max(r2));
                m = crate::geometry::mesh(
                    &manifold_csg::Manifold::cylinder(
                        f64::from(h),
                        f64::from(r1),
                        f64::from(r2),
                        64,
                        false,
                    )
                    .translate(big, big, 0.),
                )?
            }
            Kind::Tube { r_out, r_in, h } => {
                let (o, i, h) = (f64::from(r_out), f64::from(r_in), f64::from(h));
                let outer =
                    manifold_csg::Manifold::cylinder(h, o, o, 64, false).translate(o, o, 0.);
                let inner = manifold_csg::Manifold::cylinder(h + 0.2, i, i, 64, false)
                    .translate(o, o, -0.1);
                m = crate::geometry::mesh(&outer.difference(&inner))?
            }
            Kind::Wedge { w, d, h } => {
                let profile = crate::geometry::extrusion(
                    &[[0., 0.], [f64::from(w), 0.], [0., f64::from(h)]],
                    d,
                )?;
                let swap = |v: V3| [v[0], v[2], v[1]];
                m = Mesh {
                    tris: profile
                        .tris
                        .iter()
                        .map(|t| [swap(t[0]), swap(t[2]), swap(t[1])])
                        .collect(),
                };
            }
            Kind::Imported => {
                m = self.base.as_ref().unwrap_or(&self.mesh).as_ref().clone();
            }
        }
        let mut frame = IDENTITY;
        for hole in self.holes.iter().filter(|hole| hole.enabled) {
            if frame != hole.frame {
                let inverse = mat_inverse(&frame)
                    .ok_or_else(|| anyhow::anyhow!("Некорректное преобразование отверстия"))?;
                m.transform(&mat_mul(&hole.frame, &inverse));
                frame = hole.frame;
            }
            m = crate::geometry::drill(&m, hole)?;
        }
        if frame != self.xf {
            let inverse = mat_inverse(&frame)
                .ok_or_else(|| anyhow::anyhow!("Некорректное преобразование отверстия"))?;
            m.transform(&mat_mul(&self.xf, &inverse));
        }
        self.mesh = m.into();
        Ok(())
    }
}
