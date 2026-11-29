use anyhow::{bail, ensure, Context, Result};
use glam::{Mat4, Vec3, Vec4};
use serde::{Deserialize, Serialize};
use std::io::Read;

const MAGIC: &[u8; 4] = b"THS1";
const HEADER: usize = 24;
pub const MAX_MESSAGE: usize = 8 * 1024 * 1024;
const MAX_PIXELS: usize = 1024 * 1024;
const MAX_VERTICES: usize = 65_536;
const MAX_TRIANGLES: usize = 131_072;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Hello = 1,
    Pose,
    Depth,
    Keyframe,
    MeshChunk,
    Control,
    Ack,
    Heartbeat,
    Resume,
    Status,
}

const KINDS: [Kind; 10] = [
    Kind::Hello,
    Kind::Pose,
    Kind::Depth,
    Kind::Keyframe,
    Kind::MeshChunk,
    Kind::Control,
    Kind::Ack,
    Kind::Heartbeat,
    Kind::Resume,
    Kind::Status,
];

pub struct Packet<'a> {
    pub kind: Kind,
    pub seq: u64,
    pub payload: &'a [u8],
}

impl<'a> Packet<'a> {
    pub fn decode(bytes: &'a [u8]) -> Result<Self> {
        ensure!(
            (HEADER..=MAX_MESSAGE).contains(&bytes.len()),
            "Недопустимый размер сообщения"
        );
        ensure!(
            &bytes[..4] == MAGIC && bytes[5..8] == [0; 3],
            "Неизвестный протокол"
        );
        let kind = KINDS
            .get((bytes[4] as usize).wrapping_sub(1))
            .context("Неизвестный тип сообщения")?;
        let seq = u64::from_le_bytes(bytes[8..16].try_into()?);
        let length = u32::from_le_bytes(bytes[16..20].try_into()?) as usize;
        let payload = &bytes[HEADER..];
        ensure!(length == payload.len(), "Размер сообщения не совпал");
        ensure!(
            bytes[20..24] == checksum(&bytes[..20], payload).to_le_bytes(),
            "Неверный CRC32"
        );
        Ok(Self {
            kind: *kind,
            seq,
            payload,
        })
    }

    pub fn encode(kind: Kind, seq: u64, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(HEADER + payload.len());
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&[kind as u8, 0, 0, 0]);
        bytes.extend_from_slice(&seq.to_le_bytes());
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&checksum(&bytes, payload).to_le_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }
}

fn checksum(header: &[u8], payload: &[u8]) -> u32 {
    let mut crc = crc32fast::Hasher::new();
    crc.update(header);
    crc.update(payload);
    crc.finalize()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Hello {
    pub device_id: String,
    pub device: String,
    pub platform: String,
    pub depth: bool,
    pub mesh: bool,
    pub camera: bool,
}

impl Hello {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            valid_device_id(&self.device_id),
            "Недопустимый идентификатор телефона"
        );
        ensure!(
            !self.device.trim().is_empty()
                && self.device.len() <= 96
                && !self.device.chars().any(char::is_control)
                && matches!(self.platform.as_str(), "ios" | "android" | "simulator"),
            "Неизвестное устройство"
        );
        Ok(())
    }
}

pub fn valid_device_id(id: &str) -> bool {
    id.len() == 40 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Deserialize, Serialize)]
pub struct Resume {
    pub device_id: String,
    pub last_seq: u64,
}

#[derive(Serialize, Deserialize)]
pub struct Ack {
    pub last_seq: u64,
    pub next_seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Pause,
    Continue,
    Finish,
    Cancel,
}

#[derive(Clone, Copy)]
pub struct Pose {
    pub camera_to_world: Mat4,
    pub intrinsics: [f32; 4],
    pub width: u32,
    pub height: u32,
    pub timestamp_us: u64,
}

impl Pose {
    pub fn decode(mut bytes: &[u8]) -> Result<Self> {
        let timestamp_us = u64::from_le_bytes(read(&mut bytes)?);
        let width = u32::from_le_bytes(read(&mut bytes)?);
        let height = u32::from_le_bytes(read(&mut bytes)?);
        let intrinsics = floats(&mut bytes)?;
        let [fx, fy, cx, cy] = intrinsics;
        ensure!(
            (1..=8192).contains(&width)
                && (1..=8192).contains(&height)
                && (0.01..=32768.).contains(&fx)
                && (0.01..=32768.).contains(&fy)
                && (-1. ..=width as f32).contains(&cx)
                && (-1. ..=height as f32).contains(&cy),
            "Недопустимые интринсики"
        );
        let camera_to_world = transform(&mut bytes)?;
        ensure!(bytes.is_empty(), "Неверный размер позы");
        Ok(Self {
            camera_to_world,
            intrinsics,
            width,
            height,
            timestamp_us,
        })
    }

    pub fn origin(self) -> Vec3 {
        self.camera_to_world.w_axis.truncate()
    }

    pub fn ray(self, x: usize, y: usize, width: usize, height: usize) -> Vec3 {
        let [fx, fy, cx, cy] = self.intrinsics;
        let u = (x as f32 + 0.5) * self.width as f32 / width as f32;
        let v = (y as f32 + 0.5) * self.height as f32 / height as f32;
        self.camera_to_world
            .transform_vector3(Vec3::new((u - cx) / fx, (cy - v) / fy, -1.))
    }
}

pub struct Depth {
    pub pose_seq: u64,
    pub width: usize,
    pub height: usize,
    pub metres: Vec<f32>,
    pub confidence: Option<Vec<u8>>,
}

impl Depth {
    pub fn decode(mut bytes: &[u8]) -> Result<Self> {
        let pose_seq = u64::from_le_bytes(read(&mut bytes)?);
        let width = u16::from_le_bytes(read(&mut bytes)?) as usize;
        let height = u16::from_le_bytes(read(&mut bytes)?) as usize;
        let [format, confidence, reserved1, reserved2] = read(&mut bytes)?;
        let pixel_bytes = match format {
            1 => 2,
            2 => 4,
            _ => bail!("Неизвестный формат глубины"),
        };
        let count = width * height;
        ensure!(
            (1..=MAX_PIXELS).contains(&count)
                && width <= 2048
                && height <= 2048
                && confidence <= 1
                && reserved1 == 0
                && reserved2 == 0,
            "Недопустимые размеры глубины"
        );
        let expected = count * (pixel_bytes + usize::from(confidence));
        let mut decoder = zstd::stream::read::Decoder::new(bytes)?;
        decoder.window_log_max(23)?;
        let mut raw = Vec::with_capacity(expected);
        decoder.take((expected + 1) as u64).read_to_end(&mut raw)?;
        ensure!(
            raw.len() == expected,
            "Неверный размер распакованной глубины"
        );
        let (pixels, certainty) = raw.split_at(count * pixel_bytes);
        let metres = pixels
            .chunks_exact(pixel_bytes)
            .map(|pixel| {
                if pixel_bytes == 2 {
                    f32::from(u16::from_le_bytes(pixel.try_into().unwrap())) * 0.001
                } else {
                    f32::from_le_bytes(pixel.try_into().unwrap())
                }
            })
            .collect();
        if confidence == 1 {
            ensure!(
                certainty.iter().all(|&v| v <= 2),
                "Неизвестный уровень уверенности глубины"
            );
        }
        Ok(Self {
            pose_seq,
            width,
            height,
            metres,
            confidence: (confidence == 1).then(|| certainty.to_vec()),
        })
    }
}

pub struct Anchor {
    pub id: [u8; 16],
    pub version: u32,
    pub vertices: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
}

impl Anchor {
    pub fn decode(mut bytes: &[u8]) -> Result<Self> {
        let id = read(&mut bytes)?;
        let version = u32::from_le_bytes(read(&mut bytes)?);
        let vertices = u32::from_le_bytes(read(&mut bytes)?) as usize;
        let faces = u32::from_le_bytes(read(&mut bytes)?) as usize;
        let model_to_world = transform(&mut bytes)?;
        ensure!(
            version > 0
                && vertices <= MAX_VERTICES
                && faces <= MAX_TRIANGLES
                && (vertices == 0) == (faces == 0)
                && bytes.len() == vertices * 24 + faces * 12,
            "Недопустимый размер чанка"
        );
        let vertices = (0..vertices)
            .map(|_| {
                let local = Vec3::from(floats(&mut bytes)?);
                ensure!(
                    local.abs().max_element() <= 100.,
                    "Вершина за пределами чанка"
                );
                Ok(model_to_world.transform_point3(local).to_array())
            })
            .collect::<Result<Vec<_>>>()?;
        let normals = (0..vertices.len())
            .map(|_| {
                let local = Vec3::from(floats(&mut bytes)?);
                ensure!(local.length_squared() <= 4., "Недопустимая нормаль");
                Ok(model_to_world
                    .transform_vector3(local)
                    .normalize_or_zero()
                    .to_array())
            })
            .collect::<Result<Vec<_>>>()?;
        let indices = (0..faces * 3)
            .map(|_| {
                let index = u32::from_le_bytes(read(&mut bytes)?);
                ensure!(
                    (index as usize) < vertices.len(),
                    "Индекс вершины вне чанка"
                );
                Ok(index)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            id,
            version,
            vertices,
            normals,
            indices,
        })
    }
}

fn transform(bytes: &mut &[u8]) -> Result<Mat4> {
    let matrix = Mat4::from_cols_array(&floats(bytes)?);
    let axes = [matrix.x_axis, matrix.y_axis, matrix.z_axis];
    ensure!(
        axes.iter()
            .all(|v| v.w.abs() < 0.001 && (v.length_squared() - 1.).abs() < 0.03)
            && (axes[0].dot(axes[1])).abs() < 0.025
            && (axes[0].dot(axes[2])).abs() < 0.025
            && (axes[1].dot(axes[2])).abs() < 0.025
            && (matrix.determinant() - 1.).abs() < 0.05
            && matrix.w_axis.truncate().abs().max_element() <= 10_000.
            && (matrix.w_axis.w - Vec4::W.w).abs() < 0.001,
        "Недопустимая матрица положения"
    );
    Ok(matrix)
}

fn floats<const N: usize>(bytes: &mut &[u8]) -> Result<[f32; N]> {
    let mut values = [0.; N];
    for value in values.iter_mut() {
        *value = f32::from_le_bytes(read(bytes)?);
        ensure!(value.is_finite(), "Некорректное число");
    }
    Ok(values)
}

fn read<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N]> {
    let value = bytes.get(..N).context("Сообщение оборвано")?.try_into()?;
    *bytes = &bytes[N..];
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_covers_sequence_and_payload() {
        let bytes = Packet::encode(Kind::Pose, 128, b"pose");
        let packet = Packet::decode(&bytes).unwrap();
        assert_eq!(
            (packet.kind, packet.seq, packet.payload),
            (Kind::Pose, 128, b"pose".as_slice())
        );
        for offset in [8, 16, 20, 24] {
            let mut corrupt = bytes.clone();
            corrupt[offset] ^= 1;
            assert!(Packet::decode(&corrupt).is_err());
        }
        assert!(Packet::decode(&bytes[..23]).is_err());
    }
}
