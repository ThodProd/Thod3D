use super::{
    fusion::{Coverage, Fusion},
    mesh::{self, Chunk, ChunkId, LiveMesh, Stats, NEUTRAL},
    protocol::{Anchor, Control, Depth, Kind, Pose},
};
use anyhow::{bail, ensure, Context, Result};
use axum::body::Bytes;
use eframe::egui;
use glam::Vec3;
use image::{ImageFormat, ImageReader, RgbImage};
use std::{
    collections::{HashMap, VecDeque},
    io::Cursor,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender, TrySendError},
        Arc, RwLock,
    },
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

const REFRESH: Duration = Duration::from_millis(85);
const IDLE: Duration = Duration::from_secs(120);
const POSES: usize = 64;
const KEYS: usize = 150;
const ANCHORS: usize = 4096;
const TRAJECTORY: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Capturing,
    Paused,
    Finished,
    Cancelled,
}

#[derive(Clone, Copy, serde::Serialize)]
pub struct Status {
    pub phase: Phase,
    pub last_seq: u64,
    pub mesh: Stats,
    pub depth_mesh: Stats,
    pub anchor_mesh: Stats,
    pub coverage: Coverage,
    pub voxel_mm: f32,
    pub depth_frames: usize,
    pub valid_rays: usize,
    pub keyframes: usize,
    pub colored: bool,
}

pub type Buffers = (Arc<[f32]>, Arc<[u32]>);

pub struct Preview {
    pub status: Status,
    pub buffers: Vec<Buffers>,
    pub center: Option<[f32; 3]>,
    pub trajectory: Vec<[f32; 3]>,
}

struct Published {
    status: Status,
    mesh: LiveMesh,
    trajectory: VecDeque<[f32; 3]>,
}

enum Command {
    Packet {
        kind: Kind,
        seq: u64,
        data: Bytes,
        reply: oneshot::Sender<Result<()>>,
    },
    Control(Control),
}

pub struct Worker {
    sender: SyncSender<Command>,
    published: Arc<RwLock<Published>>,
    stop: Arc<AtomicBool>,
}

impl Worker {
    pub fn start(roi_mm: f32, bytes: usize, ctx: egui::Context) -> Result<Self> {
        let capture = Capture::new(roi_mm, bytes);
        let published = Arc::new(RwLock::new(Published {
            status: capture.status,
            mesh: LiveMesh::new(bytes / 3),
            trajectory: VecDeque::new(),
        }));
        let (sender, receiver) = mpsc::sync_channel(4);
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let view = published.clone();
        std::thread::Builder::new()
            .name("thodscan-fusion".into())
            .spawn(move || {
                capture.run(receiver, view, thread_stop, ctx);
            })?;
        Ok(Self {
            sender,
            published,
            stop,
        })
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub fn status(&self) -> Status {
        self.published.read().unwrap().status
    }

    pub fn preview(&self, anchors: bool) -> Preview {
        let published = self.published.read().unwrap();
        let (_, center) = published.mesh.summary(anchors);
        Preview {
            status: published.status,
            buffers: published.mesh.view(anchors).map(Chunk::buffers).collect(),
            center: center.map(|v| v.to_array()),
            trajectory: published.trajectory.iter().copied().collect(),
        }
    }

    pub fn control(&self, control: Control) -> Result<()> {
        self.send(Command::Control(control))
    }

    pub async fn packet(&self, kind: Kind, seq: u64, data: Bytes) -> Result<()> {
        let (reply, receive) = oneshot::channel();
        self.send(Command::Packet {
            kind,
            seq,
            data,
            reply,
        })?;
        receive.await.context("Сессия остановлена")?
    }

    fn send(&self, command: Command) -> Result<()> {
        self.sender.try_send(command).map_err(|error| match error {
            TrySendError::Full(_) => anyhow::anyhow!("Очередь сканирования занята"),
            TrySendError::Disconnected(_) => anyhow::anyhow!("Сессия остановлена"),
        })
    }
}

struct Capture {
    fusion: Fusion,
    status: Status,
    poses: VecDeque<(u64, Pose)>,
    keyframes: Vec<(u64, Pose, Bytes)>,
    recent_color: Option<(u64, RgbImage)>,
    key_bytes: usize,
    key_limit: usize,
    anchor_versions: HashMap<[u8; 16], u32>,
    anchor_center: Option<Vec3>,
    roi_mm: f32,
    last_seen: Instant,
    last_preview: Instant,
}

impl Capture {
    fn new(roi_mm: f32, bytes: usize) -> Self {
        let fusion = Fusion::new(roi_mm, bytes / 2);
        let status = Status {
            phase: Phase::Capturing,
            last_seq: 0,
            mesh: Stats::default(),
            anchor_mesh: Stats::default(),
            depth_mesh: Stats::default(),
            coverage: fusion.coverage(),
            voxel_mm: fusion.voxel_mm(),
            depth_frames: 0,
            valid_rays: 0,
            keyframes: 0,
            colored: false,
        };
        Self {
            fusion,
            status,
            poses: VecDeque::new(),
            keyframes: Vec::new(),
            recent_color: None,
            key_bytes: 0,
            key_limit: bytes / 8,
            anchor_versions: HashMap::new(),
            anchor_center: None,
            roi_mm,
            last_seen: Instant::now(),
            last_preview: Instant::now(),
        }
    }

    fn run(
        mut self,
        rx: mpsc::Receiver<Command>,
        view: Arc<RwLock<Published>>,
        stop: Arc<AtomicBool>,
        ctx: egui::Context,
    ) {
        while !stop.load(Ordering::Acquire) {
            match rx.recv_timeout(REFRESH) {
                Ok(Command::Packet {
                    kind,
                    seq,
                    data,
                    reply,
                }) => {
                    let result = self.accept(kind, seq, data, &view);
                    if result.is_ok() {
                        self.last_seen = Instant::now();
                        self.status.last_seq = seq.max(self.status.last_seq);
                        view.write().unwrap().status.last_seq = self.status.last_seq;
                    }
                    let _ = reply.send(result);
                }
                Ok(Command::Control(control)) => self.control(control, &view),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if self.last_seen.elapsed() >= IDLE
                && matches!(self.status.phase, Phase::Capturing | Phase::Paused)
            {
                self.control(Control::Finish, &view);
            }
            if self.last_preview.elapsed() >= REFRESH {
                self.publish(&view);
                self.last_preview = Instant::now();
                ctx.request_repaint();
            }
        }
    }

    fn publish(&mut self, view: &RwLock<Published>) {
        let batch = if self.status.phase == Phase::Finished {
            96
        } else {
            32
        };
        let updates = self.fusion.updates(batch);
        let mut view = view.write().unwrap();
        for (id, chunk) in updates {
            view.mesh.replace(id, chunk);
        }
        self.status.depth_mesh = view.mesh.summary(false).0;
        self.status.anchor_mesh = view.mesh.summary(true).0;
        self.status.mesh = if view.mesh.has_anchors() {
            self.status.anchor_mesh
        } else {
            self.status.depth_mesh
        };
        self.status.mesh.memory_limited |= self.fusion.memory_limited();
        self.status.coverage = self.fusion.coverage();
        view.status = self.status;
    }

    fn control(&mut self, control: Control, view: &RwLock<Published>) {
        self.status.phase = match (self.status.phase, control) {
            (Phase::Capturing, Control::Pause) => Phase::Paused,
            (Phase::Paused, Control::Continue) => {
                self.last_seen = Instant::now();
                Phase::Capturing
            }
            (Phase::Capturing | Phase::Paused, Control::Finish) => Phase::Finished,
            (_, Control::Cancel) => Phase::Cancelled,
            (phase, _) => phase,
        };
        view.write().unwrap().status.phase = self.status.phase;
    }

    fn accept(
        &mut self,
        kind: Kind,
        seq: u64,
        data: Bytes,
        view: &RwLock<Published>,
    ) -> Result<()> {
        if seq <= self.status.last_seq {
            return Ok(());
        }
        ensure!(
            self.status.last_seq.checked_add(1) == Some(seq),
            "Пропущено сообщение"
        );
        if kind == Kind::Heartbeat {
            ensure!(data.is_empty(), "Неверный heartbeat");
            return Ok(());
        }
        if kind == Kind::Control {
            self.control(serde_json::from_slice(&data)?, view);
            return Ok(());
        }
        ensure!(
            matches!(self.status.phase, Phase::Capturing | Phase::Paused),
            "Сессия завершена"
        );
        if self.status.phase == Phase::Paused {
            return Ok(());
        }
        match kind {
            Kind::Pose => {
                let pose = Pose::decode(&data)?;
                ensure!(
                    self.poses
                        .back()
                        .is_none_or(|(_, old)| pose.timestamp_us >= old.timestamp_us),
                    "Время положения камеры пошло назад"
                );
                self.poses.push_back((seq, pose));
                if self.poses.len() > POSES {
                    self.poses.pop_front();
                }
                let point = mesh::to_editor(pose.origin().to_array());
                let mut view = view.write().unwrap();
                if view
                    .trajectory
                    .back()
                    .is_none_or(|previous| Vec3::from(*previous).distance(Vec3::from(point)) > 3.)
                {
                    view.trajectory.push_back(point);
                    if view.trajectory.len() > TRAJECTORY {
                        view.trajectory.pop_front();
                    }
                }
            }
            Kind::Depth => {
                let depth = Depth::decode(&data)?;
                let pose = self.pose(depth.pose_seq)?;
                let color = self
                    .recent_color
                    .as_ref()
                    .filter(|(seq, _)| *seq == depth.pose_seq)
                    .map(|(_, rgb)| rgb);
                self.status.valid_rays = self.fusion.observe(pose, &depth, color);
                self.status.depth_frames += 1;
                self.status.colored |= self.status.valid_rays > 0 && color.is_some();
            }
            Kind::Keyframe => self.keyframe(data)?,
            Kind::MeshChunk => self.anchor(Anchor::decode(&data)?, view)?,
            _ => bail!("Недопустимый тип сообщения от телефона"),
        }
        Ok(())
    }

    fn pose(&self, seq: u64) -> Result<Pose> {
        self.poses
            .iter()
            .find(|(id, _)| *id == seq)
            .map(|(_, pose)| *pose)
            .context("Положение кадра отсутствует")
    }

    fn keyframe(&mut self, data: Bytes) -> Result<()> {
        ensure!(
            (12..=2 * 1024 * 1024).contains(&data.len()),
            "Недопустимый размер ключевого кадра"
        );
        let sequence = u64::from_le_bytes(data[..8].try_into()?);
        let pose = self.pose(sequence)?;
        if self.keyframes.len() >= KEYS || self.key_bytes + data.len() > self.key_limit {
            return Ok(());
        }
        let jpeg = data.slice(8..);
        let mut reader = ImageReader::with_format(Cursor::new(jpeg.clone()), ImageFormat::Jpeg);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(96 * 1024 * 1024);
        reader.limits(limits);
        let image = reader.decode()?.thumbnail(640, 640).into_rgb8();
        self.key_bytes += jpeg.len();
        self.keyframes.push((sequence, pose, jpeg));
        self.recent_color = Some((sequence, image));
        self.status.keyframes = self.keyframes.len();
        Ok(())
    }

    fn anchor(&mut self, anchor: Anchor, view: &RwLock<Published>) -> Result<()> {
        if self
            .anchor_versions
            .get(&anchor.id)
            .is_some_and(|version| *version >= anchor.version)
        {
            return Ok(());
        }
        ensure!(
            self.anchor_versions.contains_key(&anchor.id) || self.anchor_versions.len() < ANCHORS,
            "Достигнут лимит якорей"
        );
        if self.anchor_center.is_none() && !anchor.vertices.is_empty() {
            self.anchor_center = self.fusion.center().or_else(|| {
                let sum = anchor
                    .vertices
                    .iter()
                    .copied()
                    .map(Vec3::from)
                    .sum::<Vec3>();
                Some(sum / anchor.vertices.len() as f32)
            });
        }
        let origin = self.anchor_center;
        let visible = anchor
            .indices
            .chunks_exact(3)
            .filter(|tri| {
                origin.is_none_or(|origin| {
                    tri.iter().all(|&i| {
                        (Vec3::from(anchor.vertices[i as usize]) - origin)
                            .abs()
                            .max_element()
                            <= self.roi_mm * 0.0005
                    })
                })
            })
            .flatten()
            .copied();
        let mut remap = vec![None; anchor.vertices.len()];
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        for index in visible {
            let index = index as usize;
            let mapped = remap[index].get_or_insert_with(|| {
                let next = (vertices.len() / mesh::STRIDE) as u32;
                mesh::vertex(
                    &mut vertices,
                    Vec3::from(anchor.vertices[index]),
                    Vec3::from(anchor.normals[index]),
                    NEUTRAL,
                );
                next
            });
            indices.push(*mapped);
        }
        view.write()
            .unwrap()
            .mesh
            .replace(ChunkId::Anchor(anchor.id), Chunk::new(vertices, indices));
        self.anchor_versions.insert(anchor.id, anchor.version);
        Ok(())
    }
}
